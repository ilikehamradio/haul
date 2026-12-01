//! AppImage integration, in the spirit of Gear Lever: AppImages are moved to
//! a managed folder, get a menu entry and icon, and can be updated from the
//! update information embedded in the file (zsync / GitHub releases).

use super::{Backend, score, terms};
use crate::config::{Config, data_dir};
use crate::exec;
use crate::http;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::util::{format_date, now_secs};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Entry {
    pub id: String,
    pub name: String,
    pub version: String,
    pub summary: String,
    pub path: PathBuf,
    pub desktop_file: PathBuf,
    pub icon_file: Option<PathBuf>,
    pub categories: Vec<String>,
    /// Update information embedded in the AppImage.
    pub update_info: Option<String>,
    /// User override for the update source (same syntax as update_info).
    pub update_override: Option<String>,
    pub installed_at: i64,
    /// Cached SHA-1 of the file, keyed by (size, mtime).
    #[serde(default)]
    pub sha1_cache: Option<(u64, i64, String)>,
}

impl Entry {
    fn update_source(&self) -> Option<&str> {
        self.update_override.as_deref().or(self.update_info.as_deref()).filter(|s| !s.is_empty())
    }
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Registry {
    apps: Vec<Entry>,
}

pub struct AppImage {
    cfg: Config,
    lock: Mutex<()>,
}

fn registry_path() -> PathBuf {
    data_dir().join("appimages.json")
}

fn icons_dir() -> PathBuf {
    data_dir().join("appimage-icons")
}

fn applications_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".local/share")).join("applications")
}

fn load_registry() -> Registry {
    std::fs::read_to_string(registry_path())
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default()
}

fn save_registry(r: &Registry) -> Result<()> {
    let p = registry_path();
    std::fs::create_dir_all(p.parent().unwrap())?;
    let tmp = p.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_string_pretty(r)?)?;
    std::fs::rename(tmp, p)?;
    Ok(())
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

// ---------------------------------------------------------- desktop files

#[derive(Debug, Default)]
struct DesktopMeta {
    name: String,
    comment: String,
    icon: String,
    version: String,
    categories: Vec<String>,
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
            "Categories" => m.categories = v.split(';').filter(|s| !s.is_empty()).map(String::from).collect(),
            _ => {}
        }
    }
    m
}

/// Rewrite a desktop file so it launches `exe` and uses `icon`.
fn rewrite_desktop(text: &str, exe: &Path, icon: Option<&Path>, id: &str) -> String {
    let quoted = format!("\"{}\"", exe.display().to_string().replace('"', "\\\""));
    let mut out = String::new();
    let mut in_main = false;
    for line in text.lines() {
        let t = line.trim();
        if t.starts_with('[') {
            in_main = t == "[Desktop Entry]";
            out.push_str(line);
            out.push('\n');
            if in_main {
                out.push_str(&format!("X-Haul-AppImage={id}\n"));
            }
            continue;
        }
        if let Some(rest) = t.strip_prefix("Exec=") {
            // Replace the program, keep arguments (%U, --flags).
            let args = rest.split_once(char::is_whitespace).map(|(_, a)| a).unwrap_or("");
            out.push_str(format!("Exec={quoted} {args}").trim_end());
            out.push('\n');
            continue;
        }
        if t.starts_with("TryExec=") || t.starts_with("X-Haul-AppImage=") {
            continue;
        }
        if in_main && t.starts_with("Icon=")
            && let Some(i) = icon {
                out.push_str(&format!("Icon={}\n", i.display()));
                continue;
            }
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn sanitize_id(name: &str) -> String {
    let s: String = name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' })
        .collect();
    let s = s.trim_matches('-').to_string();
    let mut out = String::new();
    for c in s.chars() {
        if !(c == '-' && out.ends_with('-')) {
            out.push(c);
        }
    }
    if out.is_empty() { "appimage".into() } else { out }
}

struct Extracted {
    _dir: TempDir,
    desktop: Option<String>,
    icon: Option<PathBuf>,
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
        return Ok(Extracted { _dir: tmp, desktop: None, icon: None });
    }
    let desktop = std::fs::read_dir(&root)?
        .flatten()
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|e| e == "desktop"))
        .and_then(|p| std::fs::read_to_string(p).ok());
    let icon_name = desktop.as_deref().map(parse_desktop).map(|m| m.icon).unwrap_or_default();
    let mut icon = None;
    for ext in ["svg", "png", "xpm"] {
        let p = root.join(format!("{icon_name}.{ext}"));
        if !icon_name.is_empty() && p.exists() {
            icon = Some(p);
            break;
        }
    }
    if icon.is_none() {
        let d = root.join(".DirIcon");
        if let Ok(c) = std::fs::canonicalize(&d)
            && c.starts_with(&root) && c.is_file() {
                icon = Some(c);
            }
    }
    Ok(Extracted { _dir: tmp, desktop, icon })
}

/// Detect an image's extension from its magic bytes.
fn image_ext(path: &Path) -> &'static str {
    let mut b = [0u8; 8];
    let _ = File::open(path).and_then(|mut f| f.read(&mut b));
    if b.starts_with(b"\x89PNG") {
        "png"
    } else if b.starts_with(b"/* XPM") {
        "xpm"
    } else {
        "svg"
    }
}

fn file_sha1(path: &Path) -> Result<String> {
    let mut f = File::open(path)?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect())
}

// ----------------------------------------------------------------- updates

#[derive(Debug, Clone)]
pub struct RemoteVersion {
    pub download_url: String,
    pub label: String,
}

/// Parse the zsync header; returns (sha1, absolute download URL).
fn zsync_header(zsync_url: &str) -> Result<(String, String)> {
    let bytes = http::get_bytes(zsync_url, 64 * 1024 * 1024)?;
    let header_end = bytes.windows(2).position(|w| w == b"\n\n").unwrap_or(bytes.len().min(8192));
    let text = String::from_utf8_lossy(&bytes[..header_end]);
    let mut sha = None;
    let mut url = None;
    for line in text.lines() {
        if let Some((k, v)) = line.split_once(": ") {
            match k {
                "SHA-1" => sha = Some(v.trim().to_lowercase()),
                "URL" => url = Some(v.trim().to_string()),
                _ => {}
            }
        }
    }
    let sha = sha.context("zsync file has no SHA-1")?;
    let url = url.context("zsync file has no URL")?;
    let abs = if url.contains("://") {
        url
    } else {
        let base = zsync_url.rsplit_once('/').map(|(b, _)| b).unwrap_or(zsync_url);
        format!("{base}/{url}")
    };
    Ok((sha, abs))
}

#[derive(Deserialize)]
struct GhRelease {
    tag_name: String,
    #[serde(default)]
    prerelease: bool,
    #[serde(default)]
    assets: Vec<GhAsset>,
}

#[derive(Deserialize)]
struct GhAsset {
    name: String,
    browser_download_url: String,
}

fn gh_release(owner: &str, repo: &str, tag: &str) -> Result<GhRelease> {
    let base = format!("https://api.github.com/repos/{owner}/{repo}/releases");
    match tag {
        "latest" => http::get_json(&format!("{base}/latest")),
        "latest-pre" | "latest-all" => {
            let all: Vec<GhRelease> = http::get_json(&base)?;
            all.into_iter()
                .find(|r| tag == "latest-all" || r.prerelease)
                .context("no releases found")
        }
        t => http::get_json(&format!("{base}/tags/{}", http::encode(t))),
    }
}

/// Check whether a newer version is available. Returns None when current.
pub fn check_entry(e: &Entry, current_sha: &str) -> Result<Option<RemoteVersion>> {
    let Some(src) = e.update_source() else { bail!("no update information") };
    let parts: Vec<&str> = src.split('|').collect();
    match parts.as_slice() {
        ["zsync", url] => {
            let (sha, dl) = zsync_header(url)?;
            Ok((sha != current_sha).then(|| RemoteVersion { download_url: dl, label: "new build".into() }))
        }
        ["gh-releases-zsync", owner, repo, tag, pattern] => {
            let rel = gh_release(owner, repo, tag)?;
            let asset = rel
                .assets
                .iter()
                .find(|a| crate::alpmdb::glob_match(pattern, &a.name))
                .context("no matching .zsync asset in the release")?;
            let (sha, dl) = zsync_header(&asset.browser_download_url)?;
            Ok((sha != current_sha).then(|| RemoteVersion { download_url: dl, label: rel.tag_name.clone() }))
        }
        ["gh-releases-direct", owner, repo, tag, pattern] | ["github", owner, repo, tag, pattern] => {
            let rel = gh_release(owner, repo, tag)?;
            let asset = rel
                .assets
                .iter()
                .find(|a| crate::alpmdb::glob_match(pattern, &a.name))
                .context("no matching asset in the release")?;
            let tag_ver = rel.tag_name.trim_start_matches('v');
            let newer = !e.version.is_empty() && crate::vercmp::vercmp(tag_ver, e.version.trim_start_matches('v')).is_gt();
            Ok(newer.then(|| RemoteVersion { download_url: asset.browser_download_url.clone(), label: rel.tag_name.clone() }))
        }
        ["url", url] => {
            // Static URL: compare by content hash.
            Ok(Some(RemoteVersion { download_url: url.to_string(), label: "latest".into() }).filter(|_| {
                // Without a checksum we cannot tell cheaply; treat as current
                // and let the user force an update from the details page.
                false
            }))
        }
        _ => bail!("unsupported update information: {src}"),
    }
}

// ----------------------------------------------------------------- backend

impl AppImage {
    pub fn new(cfg: &Config) -> Self {
        AppImage { cfg: cfg.clone(), lock: Mutex::new(()) }
    }

    pub fn entries() -> Vec<Entry> {
        load_registry().apps
    }

    fn to_package(&self, e: &Entry) -> Package {
        let mut p = Package::new(Source::AppImage, &e.id);
        p.name = e.name.clone();
        p.summary = if e.summary.is_empty() { "AppImage".into() } else { e.summary.clone() };
        p.description = p.summary.clone();
        p.version = e.version.clone();
        p.installed_version = Some(if e.version.is_empty() { "unknown".into() } else { e.version.clone() });
        p.origin = "AppImage".into();
        p.icon = e
            .icon_file
            .as_ref()
            .map(|i| Icon::File(i.display().to_string()))
            .unwrap_or(Icon::Themed("application-x-executable".into()));
        p.installed_size = std::fs::metadata(&e.path).ok().map(|m| m.len());
        p.categories = e.categories.clone();
        p.is_app = true;
        p.extra.push(("File".into(), e.path.display().to_string()));
        p.extra.push(("Integrated".into(), format_date(e.installed_at)));
        p.extra.push((
            "Update source".into(),
            e.update_source().map(str::to_string).unwrap_or_else(|| "none".into()),
        ));
        p
    }

    /// Integrate an AppImage file. Returns the registry entry.
    pub fn integrate(&self, file: &Path, sink: Sink) -> Result<Entry> {
        let _g = self.lock.lock().unwrap();
        let file = std::fs::canonicalize(file)?;
        let info = inspect(&file)?;
        sink(Event::Status { text: "Reading AppImage".into(), fraction: None });
        let ex = extract_meta(&file, &info, self.cfg.appimage.allow_self_extract)?;
        let meta = ex.desktop.as_deref().map(parse_desktop).unwrap_or_default();
        let stem = file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let name = if meta.name.is_empty() { stem.split(['-', '_']).next().unwrap_or(&stem).to_string() } else { meta.name.clone() };
        let id = sanitize_id(&name);

        let mut reg = load_registry();
        if let Some(existing) = reg.apps.iter().find(|a| a.id == id)
            && existing.path != file {
                bail!("{name} is already integrated ({}). Remove it first or update it.", existing.path.display());
            }

        // Move/copy into the managed folder.
        let dir = &self.cfg.appimage.directory;
        std::fs::create_dir_all(dir)?;
        let dest = if file.starts_with(dir) { file.clone() } else { dir.join(format!("{name}.AppImage").replace('/', "_")) };
        if dest != file {
            if dest.exists() {
                bail!("{} already exists", dest.display());
            }
            sink(Event::Log(format!("{} {} -> {}", if self.cfg.appimage.move_on_install { "Moving" } else { "Copying" }, file.display(), dest.display())));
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

        let icon_file = match &ex.icon {
            Some(src) => {
                std::fs::create_dir_all(icons_dir())?;
                let target = icons_dir().join(format!("{id}.{}", image_ext(src)));
                std::fs::copy(src, &target)?;
                Some(target)
            }
            None => None,
        };

        let desktop_text = ex.desktop.clone().unwrap_or_else(|| {
            format!("[Desktop Entry]\nType=Application\nName={name}\nExec=x %U\nIcon=application-x-executable\nCategories=Utility;\nTerminal=false\n")
        });
        let desktop_file = applications_dir().join(format!("haul-appimage-{id}.desktop"));
        std::fs::create_dir_all(applications_dir())?;
        std::fs::write(&desktop_file, rewrite_desktop(&desktop_text, &dest, icon_file.as_deref(), &id))?;
        refresh_desktop_db();

        let entry = Entry {
            id: id.clone(),
            name,
            version: meta.version.clone(),
            summary: meta.comment.clone(),
            path: dest,
            desktop_file,
            icon_file,
            categories: meta.categories.clone(),
            update_info: info.update_info.clone(),
            update_override: reg.apps.iter().find(|a| a.id == id).and_then(|a| a.update_override.clone()),
            installed_at: now_secs(),
            sha1_cache: None,
        };
        reg.apps.retain(|a| a.id != id);
        reg.apps.push(entry.clone());
        save_registry(&reg)?;
        sink(Event::Log(format!("Integrated {} {}", entry.name, entry.version).trim_end().to_string()));
        Ok(entry)
    }

    pub fn set_update_override(&self, id: &str, value: Option<String>) -> Result<()> {
        let mut reg = load_registry();
        let e = reg.apps.iter_mut().find(|a| a.id == id).context("unknown AppImage")?;
        e.update_override = value.filter(|v| !v.trim().is_empty());
        save_registry(&reg)
    }

    fn current_sha(e: &mut Entry) -> Result<String> {
        let md = std::fs::metadata(&e.path)?;
        let mtime = md.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_secs() as i64).unwrap_or(0);
        if let Some((size, mt, sha)) = &e.sha1_cache
            && *size == md.len() && *mt == mtime {
                return Ok(sha.clone());
            }
        let sha = file_sha1(&e.path)?;
        e.sha1_cache = Some((md.len(), mtime, sha.clone()));
        Ok(sha)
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

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let t = terms(query);
        Ok(Self::entries()
            .iter()
            .filter(|e| score(&t, &e.name, &e.summary).is_some())
            .take(limit)
            .map(|e| self.to_package(e))
            .collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let mut v: Vec<Package> = Self::entries().iter().map(|e| self.to_package(e)).collect();
        v.sort_by_key(|p| p.name.to_lowercase());
        Ok(v)
    }

    fn details(&self, id: &str) -> Result<Package> {
        Self::entries()
            .iter()
            .find(|e| e.id == id)
            .map(|e| self.to_package(e))
            .context("AppImage not found")
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        let mut reg = load_registry();
        let mut ups = Vec::new();
        let n = reg.apps.len().max(1);
        for (i, e) in reg.apps.iter_mut().enumerate() {
            if e.update_source().is_none() || !e.path.exists() {
                continue;
            }
            sink(Event::Status { text: format!("Checking {}", e.name), fraction: Some(i as f64 / n as f64) });
            let sha = match Self::current_sha(e) {
                Ok(s) => s,
                Err(_) => continue,
            };
            match check_entry(e, &sha) {
                Ok(Some(rv)) => ups.push(Update {
                    source: Source::AppImage,
                    id: e.id.clone(),
                    name: e.name.clone(),
                    current_version: if e.version.is_empty() { "installed".into() } else { e.version.clone() },
                    new_version: rv.label,
                    origin: "AppImage".into(),
                    download_size: None,
                    icon: e.icon_file.as_ref().map(|p| Icon::File(p.display().to_string())).unwrap_or_default(),
                    needs_reboot: false,
                }),
                Ok(None) => {}
                Err(err) => sink(Event::Log(format!("{}: {err:#}", e.name))),
            }
        }
        let _ = save_registry(&reg); // persist sha cache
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
        let mut reg = load_registry();
        for id in ids {
            let Some(e) = reg.apps.iter().find(|a| &a.id == id).cloned() else { continue };
            sink(Event::Log(format!("Removing {}", e.path.display())));
            let _ = std::fs::remove_file(&e.path);
            let _ = std::fs::remove_file(&e.desktop_file);
            if let Some(i) = &e.icon_file {
                let _ = std::fs::remove_file(i);
            }
            reg.apps.retain(|a| &a.id != id);
        }
        save_registry(&reg)?;
        refresh_desktop_db();
        Ok(())
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        let reg = load_registry();
        let targets: Vec<Entry> =
            reg.apps.iter().filter(|e| ids.is_empty() || ids.contains(&e.id)).cloned().collect();
        for mut e in targets {
            let sha = Self::current_sha(&mut e)?;
            let Some(rv) = check_entry(&e, &sha)? else {
                sink(Event::Log(format!("{} is up to date", e.name)));
                continue;
            };
            sink(Event::Status { text: format!("Downloading {}", e.name), fraction: Some(0.0) });
            let tmp = e.path.with_extension("AppImage.part");
            let name = e.name.clone();
            http::download(&rv.download_url, &tmp, |done, total| {
                if let Some(t) = total {
                    sink(Event::Status { text: format!("Downloading {name}"), fraction: Some(done as f64 / t as f64) });
                }
            })?;
            if let Err(err) = inspect(&tmp) {
                let _ = std::fs::remove_file(&tmp);
                bail!("downloaded file is not a valid AppImage: {err}");
            }
            std::fs::rename(&tmp, &e.path)?;
            // Re-read metadata (version, icon) from the new file.
            self.integrate(&e.path, sink)?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_exec() {
        let d = "[Desktop Entry]\nName=Foo\nExec=AppRun --no-sandbox %U\nTryExec=AppRun\nIcon=foo\n[Desktop Action New]\nExec=AppRun --new\n";
        let out = rewrite_desktop(d, Path::new("/home/u/AppImages/Foo.AppImage"), Some(Path::new("/i/foo.png")), "foo");
        assert!(out.contains("Exec=\"/home/u/AppImages/Foo.AppImage\" --no-sandbox %U\n"));
        assert!(out.contains("Exec=\"/home/u/AppImages/Foo.AppImage\" --new\n"));
        assert!(out.contains("Icon=/i/foo.png\n"));
        assert!(!out.contains("TryExec"));
    }

    #[test]
    fn ids() {
        assert_eq!(sanitize_id("Visual Studio Code!"), "visual-studio-code");
    }
}
