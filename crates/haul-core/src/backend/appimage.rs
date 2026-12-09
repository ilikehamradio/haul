//! AppImage integration, compatible with Gear Lever.
//!
//! Haul stores integrated AppImages exactly the way Gear Lever does (see
//! [`crate::gearlever`]): AppImages integrated by either tool show up in
//! both, can be updated or removed from either, and share update sources
//! through `gearlever.conf`.

use super::{Backend, score, terms};
use crate::config::{Config, cache_dir};
use crate::exec;
use crate::gearlever::{self, Ini, app_key};
use crate::http;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::util::now_secs;
use anyhow::{Context, Result, bail};
use regex::Regex;
use serde::Deserialize;
use sha1::Sha1;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, OnceLock};

/// An integrated AppImage, read from its desktop entry.
#[derive(Debug, Clone, Default)]
pub struct Entry {
    /// Desktop file stem (e.g. `krita`), unique per integrated AppImage.
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub path: PathBuf,
    pub desktop_file: PathBuf,
    pub icon: Option<String>,
    pub categories: Vec<String>,
    /// Arguments after the program in `Exec` (`%U`, `--no-sandbox`, ...).
    pub exec_args: Vec<String>,
    /// `VAR=value` pairs from an `env` prefix in `Exec`.
    pub env_vars: Vec<String>,
}

pub struct AppImage {
    cfg: Config,
    lock: Mutex<()>,
}

fn applications_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".local/share")).join("applications")
}

// ------------------------------------------------------ desktop entries

#[derive(Debug, Default)]
struct DesktopMeta {
    name: String,
    comment: String,
    icon: String,
    version: String,
    categories: Vec<String>,
    exec: String,
    try_exec: String,
}

fn parse_desktop(text: &str) -> DesktopMeta {
    let mut m = DesktopMeta::default();
    let mut in_main = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "Name" => m.name = v,
            "Comment" => m.comment = v,
            "Icon" => m.icon = v,
            "X-AppImage-Version" => m.version = v,
            "Exec" => m.exec = v,
            "TryExec" => m.try_exec = v,
            "Categories" => m.categories = v.split(';').filter(|s| !s.is_empty()).map(String::from).collect(),
            _ => {}
        }
    }
    m
}

/// Split an Exec line like a POSIX shell (single/double quotes, backslash
/// escapes), keeping field codes such as `%U`.
fn split_command(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut has = false;
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '\'' => {
                has = true;
                for c in chars.by_ref() {
                    if c == '\'' {
                        break;
                    }
                    cur.push(c);
                }
            }
            '"' => {
                has = true;
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => {
                            if let Some(n) = chars.next() {
                                cur.push(n);
                            }
                        }
                        _ => cur.push(c),
                    }
                }
            }
            '\\' => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                    has = true;
                }
            }
            c if c.is_whitespace() => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            c => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out
}

/// Python's `shlex.quote`, which Gear Lever uses for Exec lines.
fn shell_quote(s: &str) -> String {
    let safe = !s.is_empty() && s.chars().all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c));
    if safe { s.to_string() } else { format!("'{}'", s.replace('\'', "'\"'\"'")) }
}

/// Split an Exec line into (env vars, program, arguments).
fn parse_exec(exec: &str) -> (Vec<String>, String, Vec<String>) {
    let mut parts = split_command(exec).into_iter().peekable();
    let mut env = Vec::new();
    if parts.peek().map(String::as_str) == Some("env") {
        parts.next();
        while parts.peek().is_some_and(|p| p.contains('=') && !p.starts_with('/')) {
            env.push(parts.next().unwrap());
        }
    }
    let prog = parts.next().unwrap_or_default();
    (env, prog, parts.collect())
}

fn exec_line(env: &[String], exe: &Path, args: &[String]) -> String {
    let mut parts: Vec<String> = Vec::new();
    if !env.is_empty() {
        parts.push("env".into());
        parts.extend(env.iter().cloned());
    }
    parts.push(shell_quote(&exe.display().to_string()));
    parts.extend(args.iter().map(|a| if a.starts_with('%') { a.clone() } else { shell_quote(a) }));
    parts.join(" ")
}

/// Rewrite an AppImage's own desktop file the way Gear Lever does.
fn rewrite_desktop(text: &str, exe: &Path, icon: &str, env: &[String], args: Option<&[String]>, name: &str, version: &str) -> String {
    let mut out = String::new();
    let mut section = String::new();
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            if section == "[Desktop Entry]" {
                out.push_str(&main_extra(exe, version, name));
            }
            section = t.to_string();
            out.push_str(t);
            out.push('\n');
            continue;
        }
        let key = t.split_once('=').map(|(k, _)| k.trim()).unwrap_or("");
        match key {
            "TryExec" | "X-AppImage-Version" | "X-AppImage-Name" if section == "[Desktop Entry]" => continue,
            "Exec" => {
                let (_, _, orig_args) = parse_exec(&t[5..]);
                if section == "[Desktop Entry]" {
                    let a = args.map(<[String]>::to_vec).unwrap_or(orig_args);
                    out.push_str(&format!("Exec={}\n", exec_line(env, exe, &a)));
                } else {
                    out.push_str(&format!("Exec={}\n", exec_line(&[], exe, &orig_args)));
                }
                continue;
            }
            "Icon" => {
                out.push_str(&format!("Icon={icon}\n"));
                continue;
            }
            _ => {}
        }
        out.push_str(line);
        out.push('\n');
    }
    if section == "[Desktop Entry]" {
        out.push_str(&main_extra(exe, version, name));
    }
    out
}

fn main_extra(exe: &Path, version: &str, name: &str) -> String {
    let mut s = format!("TryExec={}\n", exe.display());
    if !version.is_empty() {
        s.push_str(&format!("X-AppImage-Version={version}\n"));
    }
    s.push_str(&format!("X-AppImage-Name={name}\n"));
    s
}

/// Gear Lever's file naming: lower-case name, spaces -> `_`, characters
/// other than word characters, `.` and `_` removed.
fn gearlever_basename(app_name: Option<&str>, file_stem: &str) -> String {
    let base = match app_name.filter(|n| !n.is_empty()) {
        Some(n) => n.to_lowercase().replace(' ', "_"),
        None => format!("gearlever_{file_stem}"),
    };
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[^\w._]+").unwrap());
    let cleaned = re.replace_all(&base, "").to_lowercase();
    if cleaned.is_empty() { "appimage".into() } else { cleaned }
}

/// Read every integrated AppImage: desktop entries whose TryExec points at
/// an existing AppImage (Gear Lever's own discovery rule).
pub fn entries() -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(applications_dir()) else { return out };
    for e in dir.flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "desktop") {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else { continue };
        let m = parse_desktop(&text);
        if m.try_exec.is_empty() {
            continue;
        }
        let exe = PathBuf::from(&m.try_exec);
        if !exe.is_file() || !is_appimage(&exe) {
            continue;
        }
        let (env_vars, _, exec_args) = parse_exec(&m.exec);
        out.push(Entry {
            id: path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            name: m.name,
            version: m.version,
            summary: m.comment,
            path: exe,
            desktop_file: path,
            icon: (!m.icon.is_empty()).then_some(m.icon),
            categories: m.categories,
            exec_args,
            env_vars,
        });
    }
    out.sort_by_key(|e| e.name.to_lowercase());
    out
}

// ---------------------------------------------------------------- ELF bits

pub struct ElfInfo {
    /// AppImage type (1 = ISO 9660, 2 = squashfs).
    pub appimage_type: u8,
    /// Offset of the payload filesystem (end of the ELF runtime).
    pub payload_offset: u64,
    pub update_info: Option<String>,
}

pub fn inspect(path: &Path) -> Result<ElfInfo> {
    let mut f = File::open(path).with_context(|| format!("opening {}", path.display()))?;
    let mut h = [0u8; 64];
    f.read_exact(&mut h).context("file too small to be an AppImage")?;
    if &h[0..4] != b"\x7fELF" {
        bail!("not an ELF executable");
    }
    if &h[8..10] != b"AI" || !(h[10] == 1 || h[10] == 2) {
        bail!("not an AppImage (missing AppImage magic bytes)");
    }
    let is64 = h[4] == 2;
    let le = h[5] == 1;
    let u16_at = |b: &[u8], o: usize| if le { u16::from_le_bytes([b[o], b[o + 1]]) } else { u16::from_be_bytes([b[o], b[o + 1]]) } as u64;
    let u32_at = |b: &[u8], o: usize| {
        let a = [b[o], b[o + 1], b[o + 2], b[o + 3]];
        (if le { u32::from_le_bytes(a) } else { u32::from_be_bytes(a) }) as u64
    };
    let u64_at = |b: &[u8], o: usize| {
        let mut a = [0u8; 8];
        a.copy_from_slice(&b[o..o + 8]);
        if le { u64::from_le_bytes(a) } else { u64::from_be_bytes(a) }
    };
    let (shoff, shentsize, shnum, shstrndx) = if is64 {
        (u64_at(&h, 0x28), u16_at(&h, 0x3A), u16_at(&h, 0x3C), u16_at(&h, 0x3E))
    } else {
        (u32_at(&h, 0x20), u16_at(&h, 0x2E), u16_at(&h, 0x30), u16_at(&h, 0x32))
    };
    let payload_offset = shoff + shentsize * shnum;

    // Section headers -> find ".upd_info".
    let mut update_info = None;
    if shnum > 0 && shnum < 4096 && shentsize >= 40 {
        let mut sh = vec![0u8; (shentsize * shnum) as usize];
        f.seek(SeekFrom::Start(shoff))?;
        if f.read_exact(&mut sh).is_ok() {
            let sec = |i: u64| &sh[(i * shentsize) as usize..((i + 1) * shentsize) as usize];
            let off_of = |s: &[u8]| -> (u64, u64) {
                if is64 { (u64_at(s, 0x18), u64_at(s, 0x20)) } else { (u32_at(s, 0x10), u32_at(s, 0x14)) }
            };
            if shstrndx < shnum {
                let (stroff, strsize) = off_of(sec(shstrndx));
                let mut strtab = vec![0u8; strsize.min(1 << 20) as usize];
                f.seek(SeekFrom::Start(stroff))?;
                f.read_exact(&mut strtab)?;
                for i in 0..shnum {
                    let s = sec(i);
                    let name_off = u32_at(s, 0) as usize;
                    let name = strtab.get(name_off..).and_then(|t| t.split(|&b| b == 0).next()).unwrap_or(&[]);
                    if name == b".upd_info" {
                        let (o, n) = off_of(s);
                        let mut data = vec![0u8; n.min(8192) as usize];
                        f.seek(SeekFrom::Start(o))?;
                        f.read_exact(&mut data)?;
                        let text = String::from_utf8_lossy(&data).trim_matches(char::from(0)).trim().to_string();
                        if !text.is_empty() {
                            update_info = Some(text);
                        }
                    }
                }
            }
        }
    }
    Ok(ElfInfo { appimage_type: h[10], payload_offset, update_info })
}

pub fn is_appimage(path: &Path) -> bool {
    inspect(path).is_ok()
}

struct Extracted {
    _dir: TempDir,
    desktop: Option<String>,
    icon: Option<PathBuf>,
    /// Extension to keep for the stored icon ("" for .DirIcon).
    icon_ext: String,
}

struct TempDir(PathBuf);
impl TempDir {
    fn new(prefix: &str) -> Result<TempDir> {
        let base = crate::config::cache_dir().join("tmp");
        std::fs::create_dir_all(&base)?;
        let p = base.join(format!("{prefix}-{}-{}", std::process::id(), now_secs()));
        let _ = std::fs::remove_dir_all(&p);
        std::fs::create_dir_all(&p)?;
        Ok(TempDir(p))
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Pull the .desktop file and icon out of the AppImage payload.
fn extract_meta(path: &Path, info: &ElfInfo, allow_self_extract: bool) -> Result<Extracted> {
    let tmp = TempDir::new("appimage")?;
    let root = tmp.0.join("root");
    let mut ok = false;
    if info.appimage_type == 2 && exec::has("unsquashfs") {
        let st = Command::new("unsquashfs")
            .args(["-q", "-n", "-f", "-o"])
            .arg(info.payload_offset.to_string())
            .arg("-d")
            .arg(&root)
            .arg(path)
            .args(["*.desktop", ".DirIcon", "*.png", "*.svg", "*.xpm"])
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        ok = st.is_ok() && root.exists();
        // .DirIcon is frequently a symlink into usr/share/icons: extract its target.
        let diricon = root.join(".DirIcon");
        if let Ok(target) = std::fs::read_link(&diricon)
            && target.is_relative() && !root.join(&target).exists() {
                let _ = Command::new("unsquashfs")
                    .args(["-q", "-n", "-f", "-o"])
                    .arg(info.payload_offset.to_string())
                    .arg("-d")
                    .arg(&root)
                    .arg(path)
                    .arg(&target)
                    .stdout(std::process::Stdio::null())
                    .stderr(std::process::Stdio::null())
                    .status();
            }
    }
    if !ok && allow_self_extract {
        // Runs code from the AppImage itself: only when the user allowed it.
        let mut perm = std::fs::metadata(path)?.permissions();
        perm.set_mode(perm.mode() | 0o755);
        std::fs::set_permissions(path, perm)?;
        let st = Command::new(path)
            .arg("--appimage-extract")
            .current_dir(&tmp.0)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status();
        if st.is_ok() {
            let _ = std::fs::rename(tmp.0.join("squashfs-root"), &root);
            ok = root.exists();
        }
    }
    if !ok {
        return Ok(Extracted { _dir: tmp, desktop: None, icon: None, icon_ext: String::new() });
    }
    let desktop = std::fs::read_dir(&root)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "desktop"))
        .and_then(|p| std::fs::read_to_string(p).ok());
    // Same order as Gear Lever: .DirIcon (stored without an extension),
    // then <Icon>.svg, then <Icon>.png.
    let icon_name = desktop.as_deref().map(parse_desktop).map(|m| m.icon).unwrap_or_default();
    let icon_name = icon_name.trim_end_matches(".png").trim_end_matches(".svg").to_string();
    let mut icon = None;
    let mut icon_ext = String::new();
    if let Ok(c) = std::fs::canonicalize(root.join(".DirIcon"))
        && c.starts_with(&root) && c.is_file() {
            icon = Some(c);
        }
    if icon.is_none() && !icon_name.is_empty() {
        for ext in ["svg", "png", "xpm"] {
            let p = root.join(format!("{icon_name}.{ext}"));
            if p.exists() {
                icon = Some(p);
                icon_ext = format!(".{ext}");
                break;
            }
        }
    }
    Ok(Extracted { _dir: tmp, desktop, icon, icon_ext })
}


// --------------------------------------------------------------- hashing

#[derive(Default, serde::Serialize, Deserialize)]
struct HashCache {
    /// path -> (size, mtime, algorithm, hex digest)
    entries: HashMap<String, (u64, i64, String, String)>,
}

fn hash_cache_path() -> PathBuf {
    cache_dir().join("appimage-hashes.json")
}

/// SHA-1 or SHA-256 of a file, cached by size and modification time.
fn file_hash(path: &Path, alg: &str) -> Result<String> {
    let md = std::fs::metadata(path)?;
    let mtime = md
        .modified()
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let key = format!("{}#{alg}", path.display());
    let mut cache: HashCache = std::fs::read_to_string(hash_cache_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if let Some((s, m, _, h)) = cache.entries.get(&key)
        && *s == md.len() && *m == mtime {
            return Ok(h.clone());
        }
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 1 << 20];
    let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
    let digest = if alg == "sha256" {
        let mut h = Sha256::new();
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        hex(&h.finalize())
    } else {
        let mut h = Sha1::new();
        loop {
            let n = f.read(&mut buf)?;
            if n == 0 {
                break;
            }
            h.update(&buf[..n]);
        }
        hex(&h.finalize())
    };
    cache.entries.insert(key, (md.len(), mtime, alg.into(), digest.clone()));
    let _ = std::fs::create_dir_all(cache_dir());
    let _ = std::fs::write(hash_cache_path(), serde_json::to_string(&cache).unwrap_or_default());
    Ok(digest)
}

// --------------------------------------------------------------- updates

/// Where an AppImage gets updates from. Mirrors Gear Lever's update managers.
#[derive(Debug, Clone, PartialEq)]
pub enum UpdateSource {
    /// GithubUpdater. `zsync` when the pattern names a `.zsync` asset
    /// (embedded `gh-releases-zsync|...`).
    Github { owner: String, repo: String, pattern: String, prerelease: bool, zsync: bool },
    Gitlab { host: String, project: String, pattern: String },
    Codeberg { owner: String, repo: String, pattern: String, prerelease: bool },
    Forgejo { host: String, owner: String, repo: String, pattern: String, prerelease: bool },
    /// StaticFileUpdater: a direct download, or an embedded `zsync|URL`.
    Static { url: String, zsync: bool },
    /// FTPUpdater (handled by Gear Lever only).
    Ftp { url: String },
}

impl UpdateSource {
    pub fn describe(&self) -> String {
        match self {
            UpdateSource::Github { owner, repo, pattern, zsync, .. } => {
                format!("GitHub {owner}/{repo} · {pattern}{}", if *zsync { " (embedded)" } else { "" })
            }
            UpdateSource::Gitlab { host, project, pattern } => format!("GitLab {host}/{project} · {pattern}"),
            UpdateSource::Codeberg { owner, repo, pattern, .. } => format!("Codeberg {owner}/{repo} · {pattern}"),
            UpdateSource::Forgejo { host, owner, repo, pattern, .. } => format!("Forgejo {host}/{owner}/{repo} · {pattern}"),
            UpdateSource::Static { url, zsync } => format!("{}{url}", if *zsync { "zsync " } else { "" }),
            UpdateSource::Ftp { url } => format!("FTP {url}"),
        }
    }

    /// The user-editable URL form (what the "Update URL" field shows).
    pub fn to_url(&self) -> String {
        match self {
            UpdateSource::Github { owner, repo, pattern, zsync: false, .. } => {
                format!("https://github.com/{owner}/{repo}/releases/download/latest/{pattern}")
            }
            UpdateSource::Gitlab { host, project, pattern } => format!("https://{host}/{project}/-/releases/download/latest/{pattern}"),
            UpdateSource::Codeberg { owner, repo, pattern, .. } => format!("https://codeberg.org/{owner}/{repo}/releases/download/latest/{pattern}"),
            UpdateSource::Forgejo { host, owner, repo, pattern, .. } => format!("https://{host}/{owner}/{repo}/releases/download/latest/{pattern}"),
            UpdateSource::Static { url, zsync: false } => url.clone(),
            _ => String::new(),
        }
    }

    /// Parse a release download URL into a source, like Gear Lever's
    /// `get_url_data` (GitHub, GitLab, Codeberg; anything else is a static URL).
    pub fn from_url(url: &str) -> Option<UpdateSource> {
        let url = url.trim();
        if url.is_empty() {
            return None;
        }
        let (host, path) = url.strip_prefix("https://").or_else(|| url.strip_prefix("http://"))?.split_once('/')?;
        let p: Vec<&str> = path.split('/').collect();
        let release_dl = |i: usize| p.get(i) == Some(&"releases") && p.get(i + 1) == Some(&"download");
        match host {
            "github.com" if p.len() >= 6 && release_dl(2) => Some(UpdateSource::Github {
                owner: p[0].into(),
                repo: p[1].into(),
                pattern: p[5..].join("/"),
                prerelease: false,
                zsync: false,
            }),
            "codeberg.org" if p.len() >= 6 && release_dl(2) => Some(UpdateSource::Codeberg {
                owner: p[0].into(),
                repo: p[1].into(),
                pattern: p[5..].join("/"),
                prerelease: false,
            }),
            h if h.contains("gitlab") && path.contains("/-/releases/") => {
                let (project, rest) = path.split_once("/-/releases/")?;
                let pattern = rest.splitn(3, '/').nth(2)?.to_string();
                Some(UpdateSource::Gitlab { host: h.into(), project: project.into(), pattern })
            }
            h if p.len() >= 6 && release_dl(2) && h != "github.com" => Some(UpdateSource::Forgejo {
                host: h.into(),
                owner: p[0].into(),
                repo: p[1].into(),
                pattern: p[5..].join("/"),
                prerelease: false,
            }),
            _ => Some(UpdateSource::Static { url: url.into(), zsync: false }),
        }
    }

    /// Gear Lever `update_manager` section for this source.
    fn to_config(&self) -> Vec<(String, String)> {
        let kv = |v: &[(&str, String)]| v.iter().map(|(k, v)| (k.to_string(), v.clone())).collect::<Vec<_>>();
        let pre = |b: bool| if b { "True".to_string() } else { "False".to_string() };
        match self {
            UpdateSource::Github { owner, repo, pattern, prerelease, .. } => kv(&[
                ("allow_prereleases", pre(*prerelease)),
                ("repo", format!("{owner}/{repo}")),
                ("repo_filename", pattern.clone()),
                ("manager", "GithubUpdater".into()),
            ]),
            UpdateSource::Gitlab { host, project, pattern } => kv(&[
                ("repo_url", format!("https://{host}/{project}")),
                ("repo_filename", pattern.clone()),
                ("manager", "GitlabUpdater".into()),
            ]),
            UpdateSource::Codeberg { owner, repo, pattern, prerelease } => kv(&[
                ("allow_prereleases", pre(*prerelease)),
                ("repo", format!("{owner}/{repo}")),
                ("repo_filename", pattern.clone()),
                ("manager", "CodebergUpdater".into()),
            ]),
            UpdateSource::Forgejo { host, owner, repo, pattern, prerelease } => kv(&[
                ("allow_prereleases", pre(*prerelease)),
                ("repo_url", format!("https://{host}/{owner}/{repo}")),
                ("repo_filename", pattern.clone()),
                ("manager", "ForgejoUpdater".into()),
            ]),
            UpdateSource::Static { url, .. } => kv(&[("url", url.clone()), ("manager", "StaticFileUpdater".into())]),
            UpdateSource::Ftp { url } => kv(&[("url", url.clone()), ("manager", "FTPUpdater".into())]),
        }
    }

    fn from_config(c: &[(String, String)]) -> Option<UpdateSource> {
        let get = |k: &str| c.iter().find(|(kk, _)| kk == k).map(|(_, v)| v.clone()).unwrap_or_default();
        let pre = get("allow_prereleases").eq_ignore_ascii_case("true");
        let split_url = |u: &str| -> Option<(String, Vec<String>)> {
            let (h, p) = u.strip_prefix("https://")?.split_once('/')?;
            Some((h.to_string(), p.trim_matches('/').split('/').map(String::from).collect()))
        };
        match get("manager").as_str() {
            "GithubUpdater" => {
                let (o, r) = get("repo").split_once('/').map(|(a, b)| (a.to_string(), b.to_string()))?;
                Some(UpdateSource::Github { owner: o, repo: r, pattern: get("repo_filename"), prerelease: pre, zsync: false })
            }
            "GitlabUpdater" => {
                let (h, p) = split_url(&get("repo_url"))?;
                Some(UpdateSource::Gitlab { host: h, project: p.join("/"), pattern: get("repo_filename") })
            }
            "CodebergUpdater" => {
                let (o, r) = get("repo").split_once('/').map(|(a, b)| (a.to_string(), b.to_string()))?;
                Some(UpdateSource::Codeberg { owner: o, repo: r, pattern: get("repo_filename"), prerelease: pre })
            }
            "ForgejoUpdater" => {
                let (h, p) = split_url(&get("repo_url"))?;
                Some(UpdateSource::Forgejo {
                    host: h,
                    owner: p.first()?.clone(),
                    repo: p.get(1)?.clone(),
                    pattern: get("repo_filename"),
                    prerelease: pre,
                })
            }
            "StaticFileUpdater" => Some(UpdateSource::Static { url: get("url"), zsync: false }),
            "FTPUpdater" => Some(UpdateSource::Ftp { url: get("url") }),
            _ => None,
        }
    }

    /// From the AppImage's embedded `.upd_info` (what Gear Lever falls back to).
    fn from_embedded(info: &str) -> Option<UpdateSource> {
        let parts: Vec<&str> = info.split('|').collect();
        match parts.as_slice() {
            ["gh-releases-zsync", owner, repo, tag, pattern] => Some(UpdateSource::Github {
                owner: owner.to_string(),
                repo: repo.to_string(),
                pattern: pattern.to_string(),
                prerelease: matches!(*tag, "latest-pre" | "latest-all"),
                zsync: true,
            }),
            ["zsync", url] => Some(UpdateSource::Static { url: url.to_string(), zsync: true }),
            _ => None,
        }
    }
}

/// The update source Gear Lever would use for this AppImage: its
/// configured update manager, otherwise the embedded update information.
pub fn update_source(path: &Path) -> Option<UpdateSource> {
    if let Some(c) = gearlever::update_manager(path)
        && let Some(s) = UpdateSource::from_config(&c) {
            return Some(s);
        }
    inspect(path).ok()?.update_info.as_deref().and_then(UpdateSource::from_embedded)
}

#[derive(Debug, Clone)]
pub struct RemoteVersion {
    pub download_url: String,
    pub label: String,
}

/// fnmatch-style glob (`*`, `?`, `[...]`), as Gear Lever uses for asset names.
fn fnmatch(pattern: &str, name: &str) -> bool {
    let mut re = String::from("^");
    let mut chars = pattern.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            '[' => {
                let mut class = String::from("[");
                if chars.peek() == Some(&'!') {
                    chars.next();
                    class.push('^');
                }
                for c in chars.by_ref() {
                    if c == ']' {
                        break;
                    }
                    if c == '\\' {
                        class.push('\\');
                    }
                    class.push(c);
                }
                class.push(']');
                re.push_str(&class);
            }
            c => re.push_str(&regex::escape(&c.to_string())),
        }
    }
    re.push('$');
    Regex::new(&re).is_ok_and(|r| r.is_match(name))
}

/// Gear Lever's pick among several matching assets on x86_64.
fn pick_asset<T>(candidates: Vec<&T>, name: impl Fn(&T) -> &str) -> Option<&T> {
    if candidates.len() <= 1 {
        return candidates.into_iter().next();
    }
    let x86 = Regex::new(r"(\-|_|\.)x86(\-|_|\.)").unwrap();
    let arm = Regex::new(r"(\-|_|\.)(arm64|aarch64|armv7l)(\-|_|\.)").unwrap();
    let want_arm = std::env::consts::ARCH != "x86_64";
    candidates
        .iter()
        .copied()
        .find(|c| if want_arm { arm.is_match(name(c)) } else { x86.is_match(name(c)) || !arm.is_match(name(c)) })
}

/// zsync header: (SHA-1 of the target file, absolute download URL).
fn zsync_header(zsync_url: &str) -> Result<(String, String)> {
    let bytes = http::get_bytes(zsync_url, 64 * 1024 * 1024)?;
    let end = bytes.windows(2).position(|w| w == b"\n\n").unwrap_or(bytes.len().min(8192));
    let text = String::from_utf8_lossy(&bytes[..end]);
    let mut sha = None;
    let mut url = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(':') {
            match k.trim() {
                "SHA-1" => sha = Some(v.trim().to_lowercase()),
                "URL" => url = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    let sha = sha.context("zsync file has no SHA-1")?;
    let target = match url {
        Some(u) if u.contains("://") => u,
        Some(u) => format!("{}/{u}", zsync_url.rsplit_once('/').map(|(b, _)| b).unwrap_or(zsync_url)),
        None => zsync_url.trim_end_matches(".zsync").to_string(),
    };
    Ok((sha, target))
}

#[derive(Deserialize)]
struct Release {
    #[serde(default)]
    tag_name: String,
    #[serde(default)]
    draft: bool,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: serde_json::Value,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    #[serde(default)]
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    digest: Option<String>,
}

fn releases(url_latest: &str, url_all: &str, prerelease: bool) -> Result<Vec<Release>> {
    if prerelease {
        http::get_json::<Vec<Release>>(url_all)
    } else {
        Ok(vec![http::get_json::<Release>(url_latest)?])
    }
}

/// Decide whether a newer build exists, exactly like Gear Lever's updaters.
pub fn check_source(src: &UpdateSource, file: &Path) -> Result<Option<RemoteVersion>> {
    let size = std::fs::metadata(file)?.len();
    match src {
        UpdateSource::Github { owner, repo, pattern, prerelease, zsync } => {
            let base = format!("https://api.github.com/repos/{owner}/{repo}/releases");
            let rels = releases(&format!("{base}/latest"), &base, *prerelease)?;
            for rel in rels.iter().filter(|r| !r.draft && (*prerelease || !r.prerelease)) {
                let assets: Vec<Asset> = serde_json::from_value(rel.assets.clone()).unwrap_or_default();
                let matching: Vec<&Asset> = assets.iter().filter(|a| fnmatch(pattern, &a.name)).collect();
                let Some(hit) = pick_asset(matching, |a| a.name.as_str()) else { continue };
                if *zsync && hit.name.ends_with(".zsync") {
                    let (sha, dl) = zsync_header(&hit.browser_download_url)?;
                    let newer = sha != file_hash(file, "sha1")?;
                    return Ok(newer.then(|| RemoteVersion { download_url: dl, label: rel.tag_name.clone() }));
                }
                let newer = match hit.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
                    Some(d) => d != file_hash(file, "sha256")?,
                    None => hit.size != size,
                };
                return Ok(newer.then(|| RemoteVersion { download_url: hit.browser_download_url.clone(), label: rel.tag_name.clone() }));
            }
            bail!("no release asset matches “{pattern}”")
        }
        UpdateSource::Codeberg { owner, repo, pattern, prerelease } | UpdateSource::Forgejo { owner, repo, pattern, prerelease, .. } => {
            let host = match src {
                UpdateSource::Forgejo { host, .. } => host.as_str(),
                _ => "codeberg.org",
            };
            let base = format!("https://{host}/api/v1/repos/{owner}/{repo}/releases");
            let rels = releases(&format!("{base}/latest"), &base, *prerelease)?;
            for rel in rels.iter().filter(|r| !r.draft) {
                let assets: Vec<Asset> = serde_json::from_value(rel.assets.clone()).unwrap_or_default();
                let matching: Vec<&Asset> = assets.iter().filter(|a| fnmatch(pattern, &a.name)).collect();
                if let Some(hit) = pick_asset(matching, |a| a.name.as_str()) {
                    let newer = hit.size != size;
                    return Ok(newer.then(|| RemoteVersion { download_url: hit.browser_download_url.clone(), label: rel.tag_name.clone() }));
                }
            }
            bail!("no release asset matches “{pattern}”")
        }
        UpdateSource::Gitlab { host, project, pattern } => {
            let url = format!("https://{host}/api/v4/projects/{}/releases", http::encode(project));
            let rels: Vec<Release> = http::get_json(&url)?;
            let rel = rels.first().context("no releases found")?;
            let links: Vec<serde_json::Value> =
                rel.assets.get("links").and_then(|l| l.as_array()).cloned().unwrap_or_default();
            let named: Vec<(String, String)> = links
                .iter()
                .filter_map(|l| {
                    let n = l.get("name")?.as_str()?.to_string();
                    let u = l.get("direct_asset_url").or_else(|| l.get("url"))?.as_str()?.to_string();
                    Some((n, u))
                })
                .collect();
            let matching: Vec<&(String, String)> = named.iter().filter(|(n, _)| fnmatch(pattern, n)).collect();
            let (_, dl) = pick_asset(matching, |a| a.0.as_str()).context("no release asset matches the pattern")?;
            let remote = http::content_length(dl)?;
            Ok(remote.filter(|r| *r != size).map(|_| RemoteVersion { download_url: dl.clone(), label: rel.tag_name.clone() }))
        }
        UpdateSource::Static { url, zsync: true } => {
            let (sha, dl) = zsync_header(url)?;
            let newer = sha != file_hash(file, "sha1")?;
            Ok(newer.then(|| RemoteVersion { download_url: dl, label: "new build".into() }))
        }
        UpdateSource::Static { url, zsync: false } => {
            let remote = http::content_length(url)?.unwrap_or(0);
            Ok((remote != 0 && remote != size).then(|| RemoteVersion { download_url: url.clone(), label: "new build".into() }))
        }
        UpdateSource::Ftp { .. } => bail!("FTP update sources are only supported by Gear Lever"),
    }
}

// ----------------------------------------------------------------- backend

impl AppImage {
    pub fn new(cfg: &Config) -> Self {
        AppImage { cfg: cfg.clone(), lock: Mutex::new(()) }
    }

    /// Folder new AppImages go to: Gear Lever's (when following it) or ours.
    pub fn folder(&self) -> PathBuf {
        if self.cfg.appimage.follow_gearlever_folder {
            gearlever::default_folder()
        } else {
            self.cfg.appimage.directory.clone()
        }
    }

    pub fn entries() -> Vec<Entry> {
        entries()
    }

    fn find(id: &str) -> Result<Entry> {
        entries().into_iter().find(|e| e.id == id).context("AppImage not found")
    }

    fn to_package(&self, e: &Entry) -> Package {
        let mut p = Package::new(Source::AppImage, &e.id);
        p.name = e.name.clone();
        p.summary = if e.summary.is_empty() { "AppImage".into() } else { e.summary.clone() };
        p.description = p.summary.clone();
        p.version = e.version.clone();
        p.installed_version = Some(if e.version.is_empty() { "unknown".into() } else { e.version.clone() });
        p.origin = "AppImage".into();
        p.icon = match &e.icon {
            Some(i) if i.starts_with('/') => Icon::File(i.clone()),
            Some(i) => Icon::Themed(i.clone()),
            None => Icon::Themed("application-x-executable".into()),
        };
        p.installed_size = std::fs::metadata(&e.path).ok().map(|m| m.len());
        p.categories = e.categories.clone();
        p.is_app = true;
        p.extra.push(("File".into(), e.path.display().to_string()));
        let src = update_source(&e.path);
        p.extra.push(("Update source".into(), src.as_ref().map(UpdateSource::describe).unwrap_or_else(|| "none".into())));
        p.extra.push(("Update URL".into(), src.map(|s| s.to_url()).unwrap_or_default()));
        p
    }

    /// Integrate an AppImage file, Gear Lever style.
    pub fn integrate(&self, file: &Path, sink: Sink) -> Result<Entry> {
        let _g = self.lock.lock().unwrap();
        let file = std::fs::canonicalize(file)?;
        let info = inspect(&file)?;
        sink(Event::Status { text: "Reading AppImage".into(), fraction: None });
        let ex = extract_meta(&file, &info, self.cfg.appimage.allow_self_extract)?;
        let meta = ex.desktop.as_deref().map(parse_desktop).unwrap_or_default();
        let file_stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();

        if let Some(existing) = entries().into_iter().find(|e| e.path == file) {
            bail!("{} is already integrated", existing.name);
        }

        let folder = self.folder();
        std::fs::create_dir_all(&folder)?;
        let base = gearlever_basename(Some(meta.name.as_str()), &file_stem);
        let mut stem = base.clone();
        let mut i = 0;
        while folder.join(format!("{stem}.appimage")).exists() && folder.join(format!("{stem}.appimage")) != file {
            stem = if i == 0 && !meta.version.is_empty() {
                format!("{base}_{}", meta.version.replace('.', "_"))
            } else {
                format!("{base}_{i}")
            };
            i += 1;
        }
        let dest = folder.join(format!("{stem}.appimage"));
        if dest != file {
            let verb = if self.cfg.appimage.move_on_install { "Moving" } else { "Copying" };
            sink(Event::Log(format!("{verb} {} -> {}", file.display(), dest.display())));
            if self.cfg.appimage.move_on_install {
                if std::fs::rename(&file, &dest).is_err() {
                    std::fs::copy(&file, &dest)?;
                    std::fs::remove_file(&file)?;
                }
            } else {
                std::fs::copy(&file, &dest)?;
            }
        }
        let mut perm = std::fs::metadata(&dest)?.permissions();
        perm.set_mode(perm.mode() | 0o755);
        std::fs::set_permissions(&dest, perm)?;

        let entry = self.write_integration(&dest, &stem, &ex, &meta, &["DESKTOPINTEGRATION=1".to_string()], None)?;
        // Record the shipped default arguments the way Gear Lever does.
        let mut ini = Ini::load();
        let section = format!("app.{}", app_key(&dest));
        ini.set(&section, "file_path", &dest.display().to_string());
        ini.set(&section, "default_exec_arguments", &entry.exec_args.join(" "));
        if let Err(e) = ini.save() {
            log::warn!("could not update gearlever.conf: {e:#}");
        }
        refresh_desktop_db();
        sink(Event::Log(format!("Integrated {} {}", entry.name, entry.version).trim_end().to_string()));
        Ok(entry)
    }

    /// Write icon + desktop entry for `dest` under the name `stem`.
    fn write_integration(
        &self,
        dest: &Path,
        stem: &str,
        ex: &Extracted,
        meta: &DesktopMeta,
        env: &[String],
        args: Option<&[String]>,
    ) -> Result<Entry> {
        let folder = dest.parent().unwrap_or(Path::new("/")).to_path_buf();
        let icon = match &ex.icon {
            Some(src) => {
                let icons = folder.join(".icons");
                std::fs::create_dir_all(&icons)?;
                // Gear Lever keeps the source extension (none for .DirIcon).
                let target = icons.join(format!("{stem}{}", ex.icon_ext));
                std::fs::copy(src, &target)?;
                target.display().to_string()
            }
            None => "applications-other".to_string(),
        };
        let name = if meta.name.is_empty() { stem.to_string() } else { meta.name.clone() };
        let source = ex.desktop.clone().unwrap_or_else(|| {
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=AppRun %U\nIcon=x\nCategories=Utility;\nTerminal=false\n")
        });
        let text = rewrite_desktop(&source, dest, &icon, env, args, &name, &meta.version);
        let desktop_file = applications_dir().join(format!("{}.desktop", stem.replace(' ', "_")));
        std::fs::create_dir_all(applications_dir())?;
        std::fs::write(&desktop_file, &text)?;
        let m = parse_desktop(&text);
        let (env_vars, _, exec_args) = parse_exec(&m.exec);
        Ok(Entry {
            id: stem.to_string(),
            name: m.name,
            version: m.version,
            summary: m.comment,
            path: dest.to_path_buf(),
            desktop_file,
            icon: Some(icon),
            categories: m.categories,
            exec_args,
            env_vars,
        })
    }

    /// Replace an integrated AppImage with a new build, keeping its name,
    /// arguments and environment (Gear Lever's "replace" update).
    fn replace_in_place(&self, e: &Entry, new_file: &Path, sink: Sink) -> Result<()> {
        let info = inspect(new_file).context("downloaded file is not a valid AppImage")?;
        let ex = extract_meta(new_file, &info, self.cfg.appimage.allow_self_extract)?;
        let meta = ex.desktop.as_deref().map(parse_desktop).unwrap_or_default();
        let mut perm = std::fs::metadata(new_file)?.permissions();
        perm.set_mode(perm.mode() | 0o755);
        std::fs::set_permissions(new_file, perm)?;
        std::fs::rename(new_file, &e.path)?;
        // Icon/desktop entry may have changed with the new version.
        if let Some(i) = &e.icon
            && i.contains("/.icons/") {
                let _ = std::fs::remove_file(i);
            }
        let env = if e.env_vars.is_empty() { vec!["DESKTOPINTEGRATION=1".to_string()] } else { e.env_vars.clone() };
        let updated = self.write_integration(&e.path, &e.id, &ex, &meta, &env, Some(&e.exec_args))?;
        sink(Event::Log(format!("Updated {} to {}", updated.name, if updated.version.is_empty() { "the latest build" } else { &updated.version })));
        Ok(())
    }

    /// Set (Some) or clear (None) the update source; stored in gearlever.conf
    /// so Gear Lever uses the same one.
    pub fn set_update_override(&self, id: &str, value: Option<String>) -> Result<()> {
        let e = Self::find(id)?;
        let section = format!("app.{}.update_manager", app_key(&e.path));
        let mut ini = Ini::load();
        match value.as_deref().and_then(UpdateSource::from_url) {
            Some(src) => ini.replace_section(&section, src.to_config()),
            None => ini.remove_section(&section),
        }
        ini.save()
    }
}

fn refresh_desktop_db() {
    if exec::has("update-desktop-database") {
        let _ = Command::new("update-desktop-database").arg(applications_dir()).status();
    }
}

impl Backend for AppImage {
    fn source(&self) -> Source {
        Source::AppImage
    }

    fn tool(&self) -> &'static str {
        "appimage"
    }

    fn state_paths(&self) -> Vec<PathBuf> {
        // The files themselves (rewritten in place) and their folders
        // (replaced or deleted).
        let mut v: Vec<PathBuf> = Vec::new();
        for e in entries() {
            if let Some(d) = e.path.parent()
                && !v.iter().any(|p| p == d)
            {
                v.push(d.to_path_buf());
            }
            v.push(e.path);
        }
        v
    }

    fn installed_states(&self) -> Option<HashMap<String, String>> {
        use std::os::unix::fs::MetadataExt;
        Some(
            entries()
                .into_iter()
                .filter_map(|e| {
                    let m = std::fs::metadata(&e.path).ok()?;
                    Some((e.id, format!("{}:{}:{}.{}", m.ino(), m.len(), m.mtime(), m.mtime_nsec())))
                })
                .collect(),
        )
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let t = terms(query);
        Ok(entries().iter().filter(|e| score(&t, &e.name, &e.summary).is_some()).take(limit).map(|e| self.to_package(e)).collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        Ok(entries().iter().map(|e| self.to_package(e)).collect())
    }

    fn details(&self, id: &str) -> Result<Package> {
        Ok(self.to_package(&Self::find(id)?))
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        let list = entries();
        let n = list.len().max(1);
        let mut ups = Vec::new();
        for (i, e) in list.iter().enumerate() {
            let Some(src) = update_source(&e.path) else { continue };
            sink(Event::Status { text: format!("Checking {}", e.name), fraction: Some(i as f64 / n as f64) });
            match check_source(&src, &e.path) {
                Ok(Some(rv)) => ups.push(Update {
                    source: Source::AppImage,
                    id: e.id.clone(),
                    name: e.name.clone(),
                    current_version: if e.version.is_empty() { "installed".into() } else { e.version.clone() },
                    new_version: rv.label,
                    origin: "AppImage".into(),
                    download_size: None,
                    icon: e.icon.as_ref().map(|p| if p.starts_with('/') { Icon::File(p.clone()) } else { Icon::Themed(p.clone()) }).unwrap_or_default(),
                    needs_reboot: false,
                    state_key: String::new(),
                    installed_state: None,
                    held_back: None,
                }),
                Ok(None) => {}
                Err(err) => sink(Event::Log(format!("{}: {err:#}", e.name))),
            }
        }
        Ok(ups)
    }

    /// `ids` are paths to AppImage files.
    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        for path in ids {
            self.integrate(Path::new(path), sink)?;
        }
        Ok(())
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        let mut ini = Ini::load();
        for id in ids {
            let e = Self::find(id)?;
            sink(Event::Log(format!("Removing {}", e.path.display())));
            let _ = std::fs::remove_file(&e.path);
            let _ = std::fs::remove_file(&e.desktop_file);
            if let Some(i) = &e.icon
                && i.contains("/.icons/") {
                    let _ = std::fs::remove_file(i);
                }
            let key = app_key(&e.path);
            ini.remove_section(&format!("app.{key}"));
            ini.remove_section(&format!("app.{key}.update_manager"));
        }
        if gearlever::conf_path().exists() {
            ini.save()?;
        }
        refresh_desktop_db();
        Ok(())
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        let targets: Vec<Entry> = entries().into_iter().filter(|e| ids.is_empty() || ids.contains(&e.id)).collect();
        for e in targets {
            let Some(src) = update_source(&e.path) else { continue };
            let Some(rv) = check_source(&src, &e.path)? else {
                sink(Event::Log(format!("{} is up to date", e.name)));
                continue;
            };
            sink(Event::Status { text: format!("Downloading {}", e.name), fraction: Some(0.0) });
            let tmp = e.path.with_file_name(format!(".{}.haul-download", e.id));
            let name = e.name.clone();
            let r = http::download(&rv.download_url, &tmp, |done, total| {
                if let Some(t) = total {
                    sink(Event::Status { text: format!("Downloading {name}"), fraction: Some(done as f64 / t as f64) });
                }
            });
            if let Err(err) = r.and_then(|_| self.replace_in_place(&e, &tmp, sink)) {
                let _ = std::fs::remove_file(&tmp);
                return Err(err);
            }
        }
        refresh_desktop_db();
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gearlever_names() {
        assert_eq!(gearlever_basename(Some("SDR++ Brown"), "x"), "sdr_brown");
        assert_eq!(gearlever_basename(Some("Trezor Suite"), "x"), "trezor_suite");
        assert_eq!(gearlever_basename(None, "Foo-1.2"), "gearlever_foo1.2");
    }

    #[test]
    fn exec_round_trip() {
        let (env, prog, args) = parse_exec("env DESKTOPINTEGRATION=1 /home/u/AppImages/sdr_brown.appimage %U");
        assert_eq!(env, ["DESKTOPINTEGRATION=1"]);
        assert_eq!(prog, "/home/u/AppImages/sdr_brown.appimage");
        assert_eq!(args, ["%U"]);
        let line = exec_line(&env, Path::new("/a b/x.appimage"), &args);
        assert_eq!(line, "env DESKTOPINTEGRATION=1 '/a b/x.appimage' %U");
        assert_eq!(parse_exec(&line).1, "/a b/x.appimage");
    }

    #[test]
    fn desktop_rewrite() {
        let src = "[Desktop Entry]\nName=Foo\nExec=AppRun --x %U\nTryExec=AppRun\nIcon=foo\n\n[Desktop Action New]\nName=New\nExec=AppRun --new\n";
        let out = rewrite_desktop(src, Path::new("/h/AppImages/foo.appimage"), "/h/AppImages/.icons/foo", &["DESKTOPINTEGRATION=1".into()], None, "Foo", "1.2");
        assert!(out.contains("Exec=env DESKTOPINTEGRATION=1 /h/AppImages/foo.appimage --x %U\n"));
        assert!(out.contains("TryExec=/h/AppImages/foo.appimage\n"));
        assert!(out.contains("X-AppImage-Version=1.2\nX-AppImage-Name=Foo\n"));
        assert!(out.contains("Exec=/h/AppImages/foo.appimage --new\n"));
        assert_eq!(out.matches("TryExec").count(), 1);
    }

    #[test]
    fn url_parsing() {
        let gh = UpdateSource::from_url("https://github.com/a/b/releases/download/v1/App-*-x86_64.AppImage").unwrap();
        assert_eq!(gh, UpdateSource::Github { owner: "a".into(), repo: "b".into(), pattern: "App-*-x86_64.AppImage".into(), prerelease: false, zsync: false });
        assert_eq!(UpdateSource::from_config(&gh.to_config()), Some(gh));
        let gl = UpdateSource::from_url("https://gitlab.com/grp/proj/-/releases/download/v1/x.AppImage").unwrap();
        assert_eq!(gl, UpdateSource::Gitlab { host: "gitlab.com".into(), project: "grp/proj".into(), pattern: "x.AppImage".into() });
        assert!(matches!(UpdateSource::from_url("https://example.org/x.AppImage"), Some(UpdateSource::Static { .. })));
        assert!(fnmatch("App-*-x86_64.AppImage", "App-1.2-x86_64.AppImage"));
        assert!(fnmatch("a?c[0-9]", "abc7"));
        assert!(!fnmatch("*.zsync", "x.AppImage"));
    }
}
