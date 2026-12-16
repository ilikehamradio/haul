//! AppImage integration, compatible with Gear Lever.
//!
//! Haul stores integrated AppImages exactly the way Gear Lever does (see
//! [`crate::gearlever`]): AppImages integrated by either tool show up in
//! both, can be updated or removed from either, and share update sources
//! through `gearlever.conf`.

use super::{Backend, score, terms};
use crate::config::{Config, cache_dir};
use crate::desktop_entry::{DesktopFile, XdgEntry, exec_parts, shlex_join, shlex_quote};
use crate::exec;
use crate::gearlever::{self, Ini, app_key};
use crate::http;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::util::{TempDir, now_secs};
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

/// What to do when an app with the same name is already integrated
/// (Gear Lever's "Keep both" / "Replace").
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Duplicate {
    Keep,
    Replace,
}

/// See [`AppImage::check`].
#[derive(Debug, Clone)]
pub struct FileCheck {
    /// The app's name from its desktop file ("" when unreadable).
    pub name: String,
    /// This very file (or an identical copy) is already integrated.
    pub integrated: Option<Entry>,
    /// Another integrated AppImage has the same name.
    pub same_name: Option<Entry>,
}

/// See [`AppImage::preview`].
pub struct Preview {
    pub check: FileCheck,
    /// `X-AppImage-Version` ("" when the desktop file has none).
    pub version: String,
    pub summary: String,
    pub categories: Vec<String>,
    pub terminal: bool,
    /// The AppImage's icon, copied to Haul's cache.
    pub icon: Option<PathBuf>,
    /// 1 = ISO 9660, 2 = squashfs.
    pub appimage_type: u8,
    /// Embedded update information, described ("GitHub owner/repo · …").
    pub update: Option<String>,
    /// Where integrated AppImages go.
    pub folder: PathBuf,
}

enum Mode {
    /// A new integration.
    New,
    /// Alongside an app of the same name: "Name (version)".
    Keep,
    /// Replacing an app of the same name (its file goes to the trash).
    Replace(Entry),
    /// A downloaded update of this app.
    Update(Entry),
}

fn md5_hex(path: &Path) -> Result<String> {
    use md5::{Digest as _, Md5};
    let mut h = Md5::new();
    let mut f = File::open(path)?;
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

fn same_content(a: &Path, b: &Path) -> bool {
    let (Ok(mut fa), Ok(mut fb)) = (File::open(a), File::open(b)) else { return false };
    let (mut ba, mut bb) = (vec![0u8; 1 << 16], vec![0u8; 1 << 16]);
    loop {
        let na = fa.read(&mut ba).unwrap_or(0);
        if na == 0 {
            return fb.read(&mut bb).unwrap_or(1) == 0;
        }
        if fb.read_exact(&mut bb[..na]).is_err() || ba[..na] != bb[..na] {
            return false;
        }
    }
}

fn applications_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".local/share")).join("applications")
}

// ------------------------------------------------------ desktop entries

/// Gear Lever's file name cleaning (`remove_special_chars(..).lower()`):
/// everything but word characters, `.` and `_` removed.
fn clean_file_name(s: &str) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[^\w._]+").unwrap());
    re.replace_all(s, "").to_lowercase()
}

/// Pick the file name for a newly integrated AppImage the way Gear Lever
/// does: the app's name, lower-cased with spaces as `_`, cleaned, plus
/// `.appimage` (left off for terminal apps when Gear Lever's
/// "exec-as-name-for-terminal-apps" is on). When taken, the version is
/// appended, then a counter. Returns (file name, desktop/icon stem).
///
/// Unlike Gear Lever, the alternatives are cleaned too and keep the
/// extension in the right place (Gear Lever produced
/// `name.appimage_1_0.appimage`), a name is also taken when a desktop
/// file of that name exists (Gear Lever overwrote it), and a dotted
/// terminal-app name keeps its whole name as the stem.
fn choose_file_name(folder: &Path, base: &str, version: &str, with_ext: bool, source: &Path) -> (String, String) {
    let ext = if with_ext { ".appimage" } else { "" };
    let stem_of = |f: &str| if with_ext { f.strip_suffix(".appimage").unwrap_or(f).to_string() } else { f.to_string() };
    let taken = |f: &str| {
        let p = folder.join(f);
        (p.exists() && p != source) || applications_dir().join(format!("{}.desktop", stem_of(f))).exists()
    };
    let mut name = clean_file_name(&format!("{base}{ext}"));
    let mut i = 0u32;
    while taken(&name) {
        let suffix = if i == 0 && !version.is_empty() { version.replace('.', "_") } else { i.to_string() };
        name = clean_file_name(&format!("{base}_{suffix}{ext}"));
        i += 1;
    }
    let stem = stem_of(&name);
    (name, stem)
}

/// What a file contains, as far as Gear Lever's checks (GIO content
/// types) care.
#[derive(Debug, PartialEq)]
enum Sniff {
    Png,
    Svg,
    Text,
    Other,
}

fn sniff(path: &Path) -> Sniff {
    let mut buf = Vec::new();
    let Ok(f) = File::open(path) else { return Sniff::Other };
    let _ = f.take(4096).read_to_end(&mut buf);
    if buf.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Sniff::Png;
    }
    let text = String::from_utf8_lossy(&buf);
    let head = text.trim_start_matches('\u{feff}').trim_start();
    if head.starts_with('<') && (head.contains("<svg") || head.contains("<!DOCTYPE svg")) {
        return Sniff::Svg;
    }
    let printable = std::str::from_utf8(&buf).is_ok() && !buf.iter().any(|&b| b < 0x20 && !b"\t\n\r".contains(&b));
    if printable && !buf.is_empty() { Sniff::Text } else { Sniff::Other }
}

/// `path` resolved (symlinks followed) when it is a regular file inside
/// `root`. Gear Lever followed links anywhere, even out of the AppImage.
fn file_within(root: &Path, path: &Path) -> Option<PathBuf> {
    let real = std::fs::canonicalize(path).ok()?;
    let root = std::fs::canonicalize(root).ok()?;
    (real.starts_with(&root) && real.is_file()).then_some(real)
}

/// Python's `os.path.splitext(path)[1]`.
fn split_ext(path: &Path) -> String {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let body = name.trim_start_matches('.');
    match body.rfind('.') {
        Some(i) => body[i..].to_string(),
        None => String::new(),
    }
}

/// Move a file to the user's trash (freedesktop.org Trash spec), as Gear
/// Lever does when removing an AppImage. Fails when the file is on another
/// file system than the home trash; callers then delete it, like Gear Lever.
fn trash(path: &Path) -> Result<()> {
    use std::os::unix::fs::MetadataExt;
    let base = dirs::data_local_dir().context("no data directory")?.join("Trash");
    let (files, info) = (base.join("files"), base.join("info"));
    std::fs::create_dir_all(&files)?;
    std::fs::create_dir_all(&info)?;
    let _ = std::fs::set_permissions(&base, std::fs::Permissions::from_mode(0o700));
    let dev = |p: &Path| std::fs::metadata(p).map(|m| m.dev());
    if dev(path.parent().unwrap_or(Path::new("/")))? != dev(&files)? {
        bail!("not on the home file system");
    }
    let name = path.file_name().context("no file name")?.to_string_lossy().into_owned();
    let date = Command::new("date")
        .arg("+%Y-%m-%dT%H:%M:%S")
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| {
            let t = now_secs();
            let s = t.rem_euclid(86_400);
            format!("{}T{:02}:{:02}:{:02}", crate::util::format_date(t), s / 3600, s / 60 % 60, s % 60)
        });
    let encoded: String = path
        .to_string_lossy()
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=:@/".contains(&b) {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    for n in 0..1000 {
        let entry = if n == 0 { name.clone() } else { format!("{name}.{n}") };
        let info_path = info.join(format!("{entry}.trashinfo"));
        let Ok(mut f) = std::fs::OpenOptions::new().write(true).create_new(true).open(&info_path) else { continue };
        if files.join(&entry).exists() {
            let _ = std::fs::remove_file(&info_path);
            continue;
        }
        use std::io::Write;
        f.write_all(format!("[Trash Info]\nPath={encoded}\nDeletionDate={date}\n").as_bytes())?;
        if let Err(e) = std::fs::rename(path, files.join(&entry)) {
            let _ = std::fs::remove_file(&info_path);
            return Err(e.into());
        }
        return Ok(());
    }
    bail!("could not name the trashed file")
}

/// Trash, or delete when the trash cannot take it (Gear Lever's order).
fn trash_or_delete(path: &Path) {
    if trash(path).is_err() {
        let _ = std::fs::remove_file(path);
    }
}

/// An integrated AppImage from its desktop file: one whose TryExec points
/// at an existing AppImage (Gear Lever's discovery rule).
fn entry_from_desktop(desktop_file: &Path) -> Option<Entry> {
    let text = std::fs::read_to_string(desktop_file).ok()?;
    let x = XdgEntry::parse(&text)?;
    let exe = PathBuf::from(x.try_exec());
    if x.try_exec().is_empty() || !exe.is_file() || !is_appimage(&exe) {
        return None;
    }
    let parts = exec_parts(&x.exec());
    let icon = x.icon();
    Some(Entry {
        id: desktop_file.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
        name: x.name(),
        version: x.get("X-AppImage-Version"),
        summary: x.comment(),
        path: exe,
        desktop_file: desktop_file.to_path_buf(),
        icon: (!icon.is_empty()).then_some(icon),
        categories: x.categories(),
        exec_args: parts.arguments,
        env_vars: parts.env_vars,
    })
}

/// Read every integrated AppImage: desktop entries whose TryExec points at
/// an existing AppImage (Gear Lever's own discovery rule).
pub fn entries() -> Vec<Entry> {
    let mut out = Vec::new();
    let Ok(dir) = std::fs::read_dir(applications_dir()) else { return out };
    // Gear Lever can be told to show only AppImages in its folder.
    let outside = gearlever::setting_bool("manage-files-outside-default-folder", true);
    let folder = gearlever::default_folder();
    for e in dir.flatten() {
        let path = e.path();
        if path.extension().is_none_or(|x| x != "desktop") {
            continue;
        }
        let Some(entry) = entry_from_desktop(&path) else { continue };
        if !outside && !entry.path.file_name().is_some_and(|n| folder.join(n).is_file()) {
            continue;
        }
        out.push(entry);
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
    /// The AppImage's desktop file, as text.
    desktop: Option<String>,
    /// Icon to copy, and the extension to store it with ("" for .DirIcon).
    icon: Option<(PathBuf, String)>,
}

/// Files Gear Lever looks at: every PNG, SVG and desktop file, and the
/// top-level `.DirIcon` (its 7-Zip patterns).
const SEVEN_ZIP_PATTERNS: &[&str] =
    &["-ir!*.png", "-ir!*.svg", "-ir!*.desktop", "-xr!*.desktop*/", "-xr!*.svg*/", "-xr!*.png*/", "-ir0!.DirIcon"];

/// The hicolor icons Gear Lever falls back to, best first.
fn hicolor_paths(root: &Path, icon: &str) -> Vec<PathBuf> {
    let h = root.join("usr/share/icons/hicolor");
    vec![
        h.join(format!("scalable/apps/{icon}.svg")),
        h.join(format!("512x512/apps/{icon}.png")),
        h.join(format!("256x256/apps/{icon}.png")),
        h.join(format!("128x128/apps/{icon}.png")),
        h.join(format!("96x96/apps/{icon}.png")),
    ]
}

fn quiet(mut c: Command) -> bool {
    c.stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

/// DwarFS-based AppImages (Gear Lever tries these first).
fn extract_dwarfs(path: &Path, root: &Path) -> bool {
    if !exec::has("dwarfsck") || !exec::has("dwarfsextract") {
        return false;
    }
    let mut check = Command::new("dwarfsck");
    check.arg(format!("--input={}", path.display())).args(["-q", "-detail=0", "--no-check"]);
    if !quiet(check) || std::fs::create_dir_all(root).is_err() {
        return false;
    }
    let mut x = Command::new("dwarfsextract");
    x.arg(format!("--input={}", path.display()))
        .arg(format!("--output={}", root.display()))
        .args(["--pattern=**.png", "--pattern=**.svg", "--pattern=**.desktop", "--pattern=.DirIcon"]);
    quiet(x)
}

/// 7-Zip, with Gear Lever's patterns. Gear Lever accepts a failed run when
/// the needed files came out anyway; so does Haul.
fn extract_7z(path: &Path, dir: &Path, root: &Path) -> bool {
    let Some(prog) = ["7zz", "7z"].into_iter().find(|p| exec::has(p)) else { return false };
    let mut x = Command::new(prog);
    x.arg("x").arg(path).arg(format!("-o{}", root.display())).args(["-y", "-bso0", "-bsp0"]).args(SEVEN_ZIP_PATTERNS).current_dir(dir);
    quiet(x) || find_desktop(root).is_some()
}

/// unsquashfs: the top-level desktop file and .DirIcon first, then the
/// icon files the desktop file names and the targets of any links.
fn extract_unsquashfs(path: &Path, info: &ElfInfo, root: &Path) -> bool {
    if info.appimage_type != 2 || !exec::has("unsquashfs") {
        return false;
    }
    let run = |names: &[String]| {
        let mut c = Command::new("unsquashfs");
        c.args(["-q", "-n", "-f", "-o"]).arg(info.payload_offset.to_string()).arg("-d").arg(root).arg(path).args(names);
        quiet(c);
    };
    run(&["*.desktop".into(), ".DirIcon".into()]);
    if !root.exists() {
        return false;
    }
    let mut wanted: Vec<String> = Vec::new();
    if let Some(icon) = find_desktop(root).as_deref().and_then(XdgEntry::parse).map(|x| icon_stem(&x.icon()))
        && !icon.is_empty()
    {
        wanted.push(format!("{icon}.svg"));
        wanted.push(format!("{icon}.png"));
        for p in hicolor_paths(Path::new(""), &icon) {
            wanted.push(p.to_string_lossy().into_owned());
        }
    }
    // A text .DirIcon naming its image (handled by find_icon).
    if let Ok(t) = std::fs::read_to_string(root.join(".DirIcon")) {
        let t = t.trim().trim_start_matches('/');
        if !t.is_empty() && !t.contains('\n') {
            wanted.push(t.to_string());
        }
    }
    if !wanted.is_empty() {
        run(&wanted);
    }
    // Links (.DirIcon nearly always is one) need their targets too.
    for _ in 0..3 {
        let mut targets = Vec::new();
        for name in std::iter::once(".DirIcon".to_string()).chain(wanted.iter().cloned()) {
            let p = root.join(&name);
            if let Ok(t) = std::fs::read_link(&p)
                && !p.exists()
            {
                let rel = if t.is_absolute() {
                    t.strip_prefix("/").map(Path::to_path_buf).unwrap_or(t)
                } else {
                    Path::new(&name).parent().unwrap_or(Path::new("")).join(t)
                };
                targets.push(rel.to_string_lossy().into_owned());
            }
        }
        if targets.is_empty() {
            break;
        }
        run(&targets);
        wanted.extend(targets);
    }
    true
}

/// `--appimage-extract`: runs code from the AppImage, so only when the
/// user allowed it (Gear Lever's "block unsafe extractor" is on by default
/// too). Runs a copy, never the user's file.
fn extract_by_running(path: &Path, dir: &Path, root: &Path) -> bool {
    let copy = dir.join("app.appimage");
    if std::fs::copy(path, &copy).is_err()
        || std::fs::set_permissions(&copy, std::fs::Permissions::from_mode(0o755)).is_err()
    {
        return false;
    }
    let mut c = Command::new(&copy);
    c.arg("--appimage-extract").current_dir(dir);
    quiet(c);
    root.exists()
}

/// The AppImage's top-level desktop file. Gear Lever takes the first one
/// the directory listing returns; Haul the first by name, so the choice
/// does not depend on the file system.
fn find_desktop(root: &Path) -> Option<String> {
    let mut names: Vec<PathBuf> = std::fs::read_dir(root)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.file_name().is_some_and(|n| n.to_string_lossy().ends_with(".desktop")))
        .collect();
    names.sort();
    names.into_iter().find_map(|p| {
        let real = file_within(root, &p)?;
        let bytes = std::fs::read(real).ok()?;
        (!bytes.iter().take(4096).any(|&b| b == 0)).then(|| String::from_utf8_lossy(&bytes).into_owned())
    })
}

/// The Icon key without a `.png`/`.svg` suffix.
fn icon_stem(icon: &str) -> String {
    icon.strip_suffix(".png").or_else(|| icon.strip_suffix(".svg")).unwrap_or(icon).to_string()
}

/// Gear Lever's icon choice for the Icon key `icon`:
/// 1. `.DirIcon` when it is a PNG or SVG (stored without an extension);
///    Gear Lever also read a text .DirIcon as a path, but on the host
///    instead of inside the AppImage, so it never worked; Haul looks
///    inside the AppImage.
/// 2. `<icon>.svg`, else `<icon>.png` at the top level;
/// 3. unless an SVG was found there, a hicolor icon from inside the
///    AppImage, which then wins over the top-level PNG.
fn find_icon(root: &Path, icon: &str) -> Option<(PathBuf, String)> {
    let icon = icon_stem(icon);
    if icon.is_empty() {
        return None;
    }
    let dir_icon = root.join(".DirIcon");
    if let Some(real) = file_within(root, &dir_icon) {
        match sniff(&real) {
            Sniff::Png | Sniff::Svg => return Some((real, String::new())),
            Sniff::Text => {
                let named = std::fs::read_to_string(&real).unwrap_or_default();
                let named = root.join(named.trim().trim_start_matches('/'));
                if let Some(t) = file_within(root, &named)
                    && matches!(sniff(&t), Sniff::Png | Sniff::Svg)
                {
                    return Some((t, split_ext(&named)));
                }
            }
            Sniff::Other => {}
        }
    }
    let mut found: Option<(PathBuf, String)> = None;
    let mut last = root.join(format!("{icon}.svg"));
    for ext in [".svg", ".png"] {
        last = root.join(format!("{icon}{ext}"));
        if let Some(real) = file_within(root, &last) {
            found = Some((real, ext.to_string()));
            break;
        }
    }
    let svg_found = file_within(root, &last).is_some() && split_ext(&last) == ".svg";
    if !svg_found {
        for p in hicolor_paths(root, &icon) {
            if let Some(real) = file_within(root, &p) {
                found = Some((real, split_ext(&p)));
                break;
            }
        }
    }
    found
}

/// Read the desktop file and icon out of an AppImage, with the tools Gear
/// Lever uses in its order (DwarFS, 7-Zip, unsquashfs, then running the
/// AppImage only when allowed). Fails when none can read it: Haul used to
/// integrate such files with a placeholder name and icon.
fn extract_meta(path: &Path, info: &ElfInfo, allow_self_extract: bool) -> Result<Extracted> {
    let tmp = TempDir::new("appimage")?;
    let root = tmp.path().join("squashfs-root");
    let ok = extract_dwarfs(path, &root)
        || extract_7z(path, tmp.path(), &root)
        || extract_unsquashfs(path, info, &root)
        || (allow_self_extract && extract_by_running(path, tmp.path(), &root));
    if !ok {
        bail!(
            "Haul could not read this AppImage. Install 7-Zip (7zip or p7zip) or squashfs-tools (unsquashfs){}",
            if allow_self_extract { "." } else { ", or allow reading AppImages by running them in Settings." }
        );
    }
    let desktop = find_desktop(&root);
    let icon = desktop.as_deref().and_then(XdgEntry::parse).and_then(|x| find_icon(&root, &x.icon()));
    Ok(Extracted { _dir: tmp, desktop, icon })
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

    /// The integrated AppImage `file` is a copy of, if any (Gear Lever
    /// treats such a file as installed).
    pub fn integrated_copy(file: &Path) -> Option<Entry> {
        let file = std::fs::canonicalize(file).ok()?;
        let size = std::fs::metadata(&file).ok()?.len();
        entries().into_iter().find(|e| {
            e.path == file || (std::fs::metadata(&e.path).is_ok_and(|m| m.len() == size) && same_content(&e.path, &file))
        })
    }

    /// Read an AppImage's name and whether an app of that name is already
    /// integrated (Gear Lever then asks to keep both or replace).
    pub fn check(&self, file: &Path) -> Result<FileCheck> {
        let info = inspect(file)?;
        if let Some(e) = Self::integrated_copy(file) {
            return Ok(FileCheck { name: e.name.clone(), integrated: Some(e), same_name: None });
        }
        let ex = extract_meta(file, &info, self.cfg.appimage.allow_self_extract)?;
        let name = ex.desktop.as_deref().and_then(XdgEntry::parse).map(|x| x.name()).unwrap_or_default();
        let same_name = (!name.is_empty()).then(|| entries().into_iter().find(|e| e.name == name)).flatten();
        Ok(FileCheck { name, integrated: None, same_name })
    }

    /// What the preview screen shows before integrating: everything `check`
    /// finds, plus the desktop file's details, the icon (copied to the cache
    /// so the front-end can show it) and the embedded update information.
    pub fn preview(&self, file: &Path) -> Result<Preview> {
        let file = std::fs::canonicalize(file)?;
        let info = inspect(&file)?;
        let ex = extract_meta(&file, &info, self.cfg.appimage.allow_self_extract)?;
        let xdg = ex.desktop.as_deref().and_then(XdgEntry::parse);
        let name = xdg.as_ref().map(|x| x.name()).unwrap_or_default();
        let integrated = Self::integrated_copy(&file);
        let same_name = match &integrated {
            Some(_) => None,
            None => (!name.is_empty()).then(|| entries().into_iter().find(|e| e.name == name)).flatten(),
        };
        let icon = ex.icon.as_ref().and_then(|(src, ext)| {
            let dir = cache_dir().join("preview-icons");
            std::fs::create_dir_all(&dir).ok()?;
            let key = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                file.hash(&mut h);
                format!("{:016x}", h.finish())
            };
            let dest = dir.join(if ext.is_empty() { key } else { format!("{key}.{ext}") });
            std::fs::copy(src, &dest).ok()?;
            Some(dest)
        });
        Ok(Preview {
            check: FileCheck { name: name.clone(), integrated, same_name },
            version: xdg.as_ref().map(|x| x.get("X-AppImage-Version")).unwrap_or_default(),
            summary: xdg.as_ref().map(|x| x.comment()).unwrap_or_default(),
            categories: xdg.as_ref().map(|x| x.categories()).unwrap_or_default(),
            terminal: xdg.as_ref().is_some_and(|x| x.terminal()),
            icon,
            appimage_type: info.appimage_type,
            update: info.update_info.as_deref().and_then(UpdateSource::from_embedded).map(|s| s.describe()),
            folder: self.folder(),
        })
    }

    /// Integrate an AppImage file the way Gear Lever does. When an app with
    /// the same name is integrated, `duplicate` says what to do (Gear Lever
    /// asks); None integrates alongside it.
    pub fn integrate(&self, file: &Path, duplicate: Option<Duplicate>, sink: Sink) -> Result<Entry> {
        let _g = self.lock.lock().unwrap();
        let file = std::fs::canonicalize(file)?;
        let info = inspect(&file)?;
        if let Some(e) = Self::integrated_copy(&file) {
            bail!("{} is already integrated ({})", e.name, e.path.display());
        }
        sink(Event::Status { text: "Reading AppImage".into(), fraction: None });
        let ex = extract_meta(&file, &info, self.cfg.appimage.allow_self_extract)?;
        let name = ex.desktop.as_deref().and_then(XdgEntry::parse).map(|x| x.name()).unwrap_or_default();
        let same = (!name.is_empty()).then(|| entries().into_iter().find(|e| e.name == name)).flatten();
        let mode = match (same, duplicate) {
            (Some(old), Some(Duplicate::Replace)) => Mode::Replace(old),
            (Some(_), Some(Duplicate::Keep)) => Mode::Keep,
            _ => Mode::New,
        };
        let entry = self.install_file(&file, &ex, mode, sink)?;
        sink(Event::Log(format!("Integrated {} {}", entry.name, entry.version).trim_end().to_string()));
        Ok(entry)
    }

    /// Gear Lever's `install_file`. `source` is the AppImage to integrate;
    /// for [`Mode::Update`] a download next to the old file.
    fn install_file(&self, source: &Path, ex: &Extracted, mode: Mode, sink: Sink) -> Result<Entry> {
        let xdg = ex.desktop.as_deref().and_then(XdgEntry::parse);
        let parsed = ex.desktop.as_deref().and_then(DesktopFile::parse);
        let source_stem = source.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let source_stem = Path::new(&source_stem).file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
        let app_name = xdg.as_ref().map(XdgEntry::name).filter(|n| !n.is_empty()).unwrap_or_else(|| source_stem.clone());
        let version = xdg.as_ref().map(|x| x.get("X-AppImage-Version")).unwrap_or_default();

        // Names: an update or replacement keeps the old ones.
        let (dest, stem) = match &mode {
            Mode::Replace(old) | Mode::Update(old) => (old.path.clone(), old.id.clone()),
            Mode::New | Mode::Keep => {
                let folder = self.folder();
                std::fs::create_dir_all(&folder)?;
                let terminal_name = gearlever::setting_bool("exec-as-name-for-terminal-apps", false)
                    && xdg.as_ref().is_some_and(XdgEntry::terminal);
                let base = match &xdg {
                    Some(x) => x.name().to_lowercase().replace(' ', "_"),
                    None => format!("gearlever_{source_stem}"),
                };
                let (fname, stem) = choose_file_name(&folder, &base, &version, !terminal_name, source);
                (folder.join(fname), stem)
            }
        };

        // Arguments the user changed survive an update or replacement:
        // kept when they differ from the defaults the old build shipped.
        let mut ini = Ini::load();
        let key = format!("app.{}", app_key(&dest));
        let shipped = exec_parts(&xdg.as_ref().map(XdgEntry::exec).unwrap_or_default()).arguments;
        let mut args = shipped.clone();
        let mut env: Vec<String> = Vec::new();
        if let Mode::Replace(old) | Mode::Update(old) = &mode {
            let previous_default = ini.get(&key, "default_exec_arguments").unwrap_or("").to_string();
            if !old.exec_args.is_empty() && old.exec_args.join(" ") != previous_default {
                args = old.exec_args.clone();
            }
            env = old.env_vars.clone();
        }
        if !env.iter().any(|v| v.starts_with("DESKTOPINTEGRATION=")) {
            env.push("DESKTOPINTEGRATION=1".into());
        }

        // Place the file. Gear Lever copies, then deletes the original when
        // moving; Haul links instead of copying where it can. A file that is
        // already in the AppImage folder is moved, not duplicated.
        let moving = match &mode {
            Mode::Update(_) => true,
            _ => self.cfg.appimage.move_on_install || source.parent() == dest.parent(),
        };
        if let Mode::Replace(old) = &mode {
            // Gear Lever removes the old version first; its file goes to the trash.
            sink(Event::Log(format!("Moving the previous {} to the trash", old.name)));
            trash_or_delete(&old.path);
            let _ = std::fs::remove_file(&old.desktop_file);
        }
        if source != dest {
            sink(Event::Log(format!("{} {} -> {}", if moving { "Moving" } else { "Copying" }, source.display(), dest.display())));
            if let Mode::Update(_) = mode {
                move_into_place(source, &dest)?;
            } else {
                let _ = std::fs::remove_file(&dest);
                if std::fs::hard_link(source, &dest).is_err() {
                    std::fs::copy(source, &dest)?;
                }
            }
        }
        std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o755))?;

        // Icon, kept next to the AppImages.
        let folder = dest.parent().unwrap_or(Path::new("/")).to_path_buf();
        let icon = match &ex.icon {
            Some((src, ext)) => {
                let icons = folder.join(".icons");
                std::fs::create_dir_all(&icons)?;
                let target = icons.join(format!("{stem}{ext}"));
                std::fs::copy(src, &target)?;
                target.display().to_string()
            }
            None => "applications-other".to_string(),
        };
        // An update can change the icon type; Gear Lever left the old file.
        if let Mode::Replace(old) | Mode::Update(old) = &mode
            && let Some(i) = &old.icon
            && i.contains("/.icons/")
            && *i != icon
        {
            let _ = std::fs::remove_file(i);
        }

        // The desktop entry: the AppImage's own, re-written by
        // desktop-entry-lib with Gear Lever's changes.
        let mut d = parsed.unwrap_or_else(|| DesktopFile {
            type_: "Application".into(),
            name: crate::desktop_entry::TKey { default: app_name.clone(), ..Default::default() },
            terminal: Some(false),
            categories: vec!["Utility".into()],
            ..Default::default()
        });
        let dest_str = dest.display().to_string();
        d.try_exec = Some(dest_str.clone());
        if let Mode::Keep = mode {
            let v = if version.is_empty() { md5_hex(source)?[..6].to_string() } else { version.clone() };
            d.name.default = format!("{app_name} ({v})");
        }
        d.icon = Some(icon.clone());
        for (_, a) in &mut d.actions {
            a.icon = Some(icon.clone());
            if let Some(e) = &a.exec {
                let mut parts = vec![dest_str.clone()];
                parts.extend(exec_parts(e).arguments);
                a.exec = Some(shlex_join(&parts));
            }
        }
        if !version.is_empty() {
            d.custom.set("X-AppImage-Version", &version);
        }
        d.custom.set("X-AppImage-Name", &app_name);
        // Gear Lever joins the arguments unquoted, which splits any argument
        // with a space in it; Haul quotes them.
        let mut exec = format!("env {} {}", env.join(" "), shlex_quote(&dest_str));
        if !args.is_empty() {
            exec.push(' ');
            exec.push_str(&shlex_join(&args));
        }
        d.exec = Some(exec);
        std::fs::create_dir_all(applications_dir())?;
        let desktop_file = applications_dir().join(format!("{}.desktop", stem.replace(' ', "_")));
        std::fs::write(&desktop_file, d.to_text())?;

        // gearlever.conf: the shipped arguments, the name and the path. A
        // replacement keeps the app's update source (Gear Lever lost it).
        ini.set(&key, "default_exec_arguments", &shipped.join(" "));
        ini.set(&key, "name", &app_name);
        ini.set(&key, "file_path", &dest_str);
        if let Err(e) = ini.save() {
            log::warn!("could not update gearlever.conf: {e:#}");
        }

        if moving && source != dest && source.exists() {
            let _ = std::fs::remove_file(source);
        }
        refresh_desktop_db();
        entry_from_desktop(&desktop_file).context("the new desktop entry could not be read back")
    }

    /// Replace an integrated AppImage with a downloaded build (Gear Lever's
    /// update: names, arguments the user changed and environment kept).
    fn replace_in_place(&self, e: &Entry, new_file: &Path, sink: Sink) -> Result<()> {
        let info = inspect(new_file).context("downloaded file is not a valid AppImage")?;
        let ex = extract_meta(new_file, &info, self.cfg.appimage.allow_self_extract)?;
        let updated = self.install_file(new_file, &ex, Mode::Update(e.clone()), sink)?;
        sink(Event::Log(format!("Updated {} to {}", updated.name, if updated.version.is_empty() { "the latest build" } else { &updated.version })));
        Ok(())
    }

    /// Update the integrated AppImage at `path` with `new_file` the way any
    /// AppImage update is installed (same file, menu entry, icon and
    /// settings). `Ok(false)` when no integrated AppImage is at `path`.
    pub fn update_file(&self, path: &Path, new_file: &Path, sink: Sink) -> Result<bool> {
        let canon = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        let target = canon(path);
        let Some(e) = entries().into_iter().find(|e| canon(&e.path) == target) else { return Ok(false) };
        self.replace_in_place(&e, new_file, sink)?;
        Ok(true)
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

/// Move a file over `dest` atomically. Downloads are made in the system
/// temp dir, which is often another filesystem (tmpfs): then copy it next
/// to `dest` first and rename that.
pub(crate) fn move_into_place(source: &Path, dest: &Path) -> Result<()> {
    if std::fs::rename(source, dest).is_ok() {
        return Ok(());
    }
    let name = dest.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let staged = dest.with_file_name(format!(".{name}.haul-new"));
    let r = std::fs::copy(source, &staged).and_then(|_| std::fs::rename(&staged, dest));
    if r.is_err() {
        let _ = std::fs::remove_file(&staged);
    }
    r.with_context(|| format!("replacing {}", dest.display()))?;
    let _ = std::fs::remove_file(source);
    Ok(())
}

fn refresh_desktop_db() {
    if exec::has("update-desktop-database") {
        let mut c = Command::new("update-desktop-database");
        c.arg(applications_dir()).arg("-q");
        quiet(c);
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
            self.integrate(Path::new(path), None, sink)?;
        }
        Ok(())
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        let _g = self.lock.lock().unwrap();
        let mut ini = Ini::load();
        for id in ids {
            let e = Self::find(id)?;
            sink(Event::Log(format!("Moving {} to the trash", e.path.display())));
            trash_or_delete(&e.path);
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
            let dir = TempDir::new("download")?;
            let tmp = dir.path().join(format!("{}.AppImage", e.id));
            let name = e.name.clone();
            let r = http::download(&rv.download_url, &tmp, |done, total| {
                if let Some(t) = total {
                    sink(Event::Status { text: format!("Downloading {name}"), fraction: Some(done as f64 / t as f64) });
                }
            });
            // The temp dir (and a failed download in it) goes when `dir` drops.
            r.and_then(|_| self.replace_in_place(&e, &tmp, sink))?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gearlever_names() {
        assert_eq!(clean_file_name("sdr++_brown.appimage"), "sdr_brown.appimage");
        assert_eq!(clean_file_name("gearlever_Foo-1.2.appimage"), "gearlever_foo1.2.appimage");
        let dir = std::env::temp_dir().join(format!("haul-names-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("download.AppImage");
        assert_eq!(choose_file_name(&dir, "haul_test_zz_app", "1.2", true, &src), ("haul_test_zz_app.appimage".into(), "haul_test_zz_app".into()));
        std::fs::write(dir.join("haul_test_zz_app.appimage"), "").unwrap();
        assert_eq!(choose_file_name(&dir, "haul_test_zz_app", "1.2", true, &src).0, "haul_test_zz_app_1_2.appimage");
        std::fs::write(dir.join("haul_test_zz_app_1_2.appimage"), "").unwrap();
        assert_eq!(choose_file_name(&dir, "haul_test_zz_app", "1.2", true, &src).0, "haul_test_zz_app_1.appimage");
        assert_eq!(choose_file_name(&dir, "node.js", "", false, &src), ("node.js".into(), "node.js".into()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Apply a downloaded build to an integrated AppImage, as an update
    /// does (used to compare against Gear Lever; needs files, so ignored).
    #[test]
    #[ignore]
    fn update_harness() {
        let (Ok(id), Ok(file)) = (std::env::var("HAUL_TEST_UPDATE_ID"), std::env::var("HAUL_TEST_UPDATE_FILE")) else { return };
        let a = AppImage::new(&Config::default());
        let e = AppImage::find(&id).unwrap();
        // Downloads land in the system temp dir, as in an update.
        let dir = TempDir::new("download").unwrap();
        let tmp = dir.path().join(format!("{id}.AppImage"));
        std::fs::copy(&file, &tmp).unwrap();
        a.replace_in_place(&e, &tmp, &|_| {}).unwrap();
    }

    #[test]
    fn icon_choice() {
        let root = std::env::temp_dir().join(format!("haul-icons-{}", std::process::id()));
        let png = b"\x89PNG\r\n\x1a\nrest";
        std::fs::create_dir_all(root.join("usr/share/icons/hicolor/256x256/apps")).unwrap();
        std::fs::write(root.join("app.png"), png).unwrap();
        // A top-level PNG loses to a hicolor icon (Gear Lever prefers those).
        std::fs::write(root.join("usr/share/icons/hicolor/256x256/apps/app.png"), png).unwrap();
        let (p, ext) = find_icon(&root, "app").unwrap();
        assert!(p.ends_with("256x256/apps/app.png") && ext == ".png");
        // A top-level SVG wins.
        std::fs::write(root.join("app.svg"), "<svg/>").unwrap();
        assert_eq!(find_icon(&root, "app.svg").unwrap().1, ".svg");
        // .DirIcon wins over everything and is stored without an extension.
        std::os::unix::fs::symlink("app.png", root.join(".DirIcon")).unwrap();
        assert_eq!(find_icon(&root, "app").unwrap().1, "");
        // ...but never points out of the AppImage.
        std::fs::remove_file(root.join(".DirIcon")).unwrap();
        std::os::unix::fs::symlink("/etc/hostname", root.join(".DirIcon")).unwrap();
        assert_eq!(find_icon(&root, "app").unwrap().1, ".svg");
        std::fs::remove_dir_all(&root).unwrap();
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
