//! What a file opened from the file manager is, before anything happens to
//! it: the details a preview screen shows (the way GDebi does for .deb
//! files) and what opening it would do. Covers AppImages, .deb, .rpm and
//! Arch packages (.pkg.tar.*). Reading never needs root and never changes
//! anything.

use crate::alpmdb;
use crate::distro::{Distro, Family};
use crate::exec;
use crate::model::Icon;
use crate::vercmp::vercmp;
use anyhow::{Context, Result, bail};
use serde::Serialize;
use std::cmp::Ordering;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

/// What opening the file would do.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Plan {
    /// Not installed yet.
    Install,
    /// An older version is installed.
    Upgrade,
    /// The same version is installed.
    Reinstall,
    /// A newer version is installed.
    Downgrade,
    /// This very AppImage is already integrated: nothing to do.
    Integrated,
    /// An AppImage with the same name is integrated: keep both or replace.
    Conflict,
}

impl Plan {
    /// Label for the main button.
    pub fn verb(self) -> &'static str {
        match self {
            Plan::Install => "Install",
            Plan::Upgrade => "Upgrade",
            Plan::Reinstall => "Reinstall",
            Plan::Downgrade => "Downgrade",
            Plan::Integrated => "Installed",
            Plan::Conflict => "Replace",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct FileInfo {
    pub path: String,
    /// appimage | deb | rpm | arch
    pub kind: &'static str,
    /// "AppImage", "Debian package", ...
    pub kind_label: &'static str,
    /// Display name (the app's name for an AppImage, else the package name).
    pub name: String,
    /// Package name ("" for an AppImage).
    pub package: String,
    pub version: String,
    pub summary: String,
    pub description: String,
    pub icon: Icon,
    pub file_size: u64,
    pub installed_size: Option<u64>,
    /// Version already installed (for an AppImage: the integrated one of
    /// the same name).
    pub installed_version: Option<String>,
    pub plan: Plan,
    /// One sentence saying what will happen.
    pub status: String,
    /// Why this system can't open the file; the main button is disabled.
    pub problem: Option<String>,
    /// Further details as (label, value), in display order.
    pub details: Vec<(String, String)>,
    pub depends: Vec<String>,
    pub homepage: Option<String>,
    /// Desktop file id to start the app with, when it is already installed
    /// (an integrated AppImage).
    pub launch: Option<String>,
}

/// Fields read from a package's metadata.
#[derive(Default)]
struct Meta {
    name: String,
    version: String,
    summary: String,
    description: String,
    arch: String,
    maintainer: String,
    license: String,
    homepage: String,
    installed_size: Option<u64>,
    depends: Vec<String>,
    built: Option<i64>,
}

pub(crate) fn file_size(path: &Path) -> u64 {
    std::fs::metadata(path).map(|m| m.len()).unwrap_or(0)
}

/// The machine architecture in a package format's own words.
fn machine_arch(kind: &str) -> String {
    let a = std::env::consts::ARCH;
    match (kind, a) {
        ("deb", "x86_64") => "amd64".into(),
        ("deb", "aarch64") => "arm64".into(),
        ("deb", "x86") => "i386".into(),
        ("deb", "arm") => "armhf".into(),
        ("rpm" | "arch", "x86") => "i686".into(),
        _ => a.into(),
    }
}

/// None when the package fits this machine; otherwise the problem.
fn arch_problem(kind: &str, arch: &str) -> Option<String> {
    let machine = machine_arch(kind);
    let fits = arch.is_empty() || arch == machine || matches!(arch, "all" | "any" | "noarch");
    (!fits).then(|| format!("This package is built for {arch}, but this computer is {machine}."))
}

/// Install / Upgrade / Reinstall / Downgrade, from the installed version.
fn plan_for(installed: Option<&str>, version: &str, cmp: impl Fn(&str, &str) -> Ordering) -> Plan {
    match installed {
        None => Plan::Install,
        Some(i) => match cmp(version, i) {
            Ordering::Greater => Plan::Upgrade,
            Ordering::Equal => Plan::Reinstall,
            Ordering::Less => Plan::Downgrade,
        },
    }
}

fn status_text(plan: Plan, name: &str, version: &str, installed: Option<&str>) -> String {
    let inst = installed.unwrap_or_default();
    match plan {
        Plan::Install => format!("{name} is not installed."),
        Plan::Upgrade => format!("Upgrades {name} from {inst} to {version}."),
        Plan::Reinstall => format!("{name} {version} is already installed. Installing it again replaces its files."),
        Plan::Downgrade => format!("A newer version ({inst}) is installed. This replaces it with the older {version}."),
        Plan::Integrated => format!("{name} is already installed from this file."),
        Plan::Conflict => format!("Another {name}{} is already installed.", if inst.is_empty() { String::new() } else { format!(" ({inst})") }),
    }
}

fn date(secs: i64) -> String {
    exec::capture("date", &["-d", &format!("@{secs}"), "+%Y-%m-%d"], &[0])
        .map(|s| s.trim().to_string())
        .unwrap_or_else(|_| secs.to_string())
}

/// `program args…` with `input` on stdin; stdout, or None when it fails.
fn pipe(program: &str, args: &[&str], input: &[u8]) -> Option<Vec<u8>> {
    let mut child = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdin = child.stdin.take()?;
    let data = input.to_vec();
    let writer = std::thread::spawn(move || stdin.write_all(&data));
    let out = child.wait_with_output().ok()?;
    let _ = writer.join();
    (!out.stdout.is_empty()).then_some(out.stdout)
}

fn output(program: &str, args: &[&str]) -> Option<Vec<u8>> {
    let out = Command::new(program).args(args).env("LC_ALL", "C").stdin(Stdio::null()).stderr(Stdio::null()).output().ok()?;
    (!out.stdout.is_empty()).then_some(out.stdout)
}

// ------------------------------------------------------------------ Arch

/// `.PKGINFO`: `key = value` lines, repeated keys for lists.
fn parse_pkginfo(text: &str) -> Meta {
    let mut m = Meta::default();
    let mut licenses = Vec::new();
    for line in text.lines() {
        let Some((k, v)) = line.split_once(" = ") else { continue };
        let v = v.trim().to_string();
        match k.trim() {
            "pkgname" => m.name = v,
            "pkgver" => m.version = v,
            "pkgdesc" => m.summary = v,
            "url" => m.homepage = v,
            "arch" => m.arch = v,
            "packager" => m.maintainer = v,
            "size" => m.installed_size = v.parse().ok(),
            "builddate" => m.built = v.parse().ok(),
            "license" => licenses.push(v),
            "depend" => m.depends.push(v),
            _ => {}
        }
    }
    m.license = licenses.join(", ");
    m
}

fn arch_meta(path: &Path) -> Result<Meta> {
    let p = path.to_str().context("the file name is not valid UTF-8")?;
    let raw = output("bsdtar", &["-xOf", p, ".PKGINFO"])
        .context("could not read the package (bsdtar, from libarchive, is needed)")?;
    let m = parse_pkginfo(&String::from_utf8_lossy(&raw));
    if m.name.is_empty() {
        bail!("this file has no package information (.PKGINFO)");
    }
    Ok(m)
}

// ------------------------------------------------------------------- deb

/// A Debian control file. `Description`'s first line is the summary, the
/// indented lines after it the long description.
fn parse_control(text: &str) -> Meta {
    let mut m = Meta::default();
    let mut in_desc = false;
    let mut desc = Vec::new();
    for line in text.lines() {
        if in_desc && line.starts_with(' ') {
            let l = line.trim();
            desc.push(if l == "." { String::new() } else { l.to_string() });
            continue;
        }
        in_desc = false;
        let Some((k, v)) = line.split_once(':') else { continue };
        let v = v.trim().to_string();
        match k {
            "Package" => m.name = v,
            "Version" => m.version = v,
            "Architecture" => m.arch = v,
            "Maintainer" => m.maintainer = v,
            "Homepage" => m.homepage = v,
            "Installed-Size" => m.installed_size = v.parse::<u64>().ok().map(|k| k * 1024),
            "Depends" | "Pre-Depends" => {
                m.depends.extend(v.split(',').map(|d| d.trim().to_string()).filter(|d| !d.is_empty()))
            }
            "Description" => {
                m.summary = v;
                in_desc = true;
            }
            _ => {}
        }
    }
    // Lines within a paragraph are wrapped for 80 columns: join them.
    let mut out = String::new();
    for l in desc {
        if l.is_empty() {
            out.push_str("\n\n");
        } else {
            if !out.is_empty() && !out.ends_with('\n') {
                out.push(' ');
            }
            out.push_str(&l);
        }
    }
    m.description = out.trim().to_string();
    m
}

fn deb_meta(path: &Path) -> Result<Meta> {
    let p = path.to_str().context("the file name is not valid UTF-8")?;
    // dpkg-deb where it exists; elsewhere bsdtar reads the ar archive and
    // then the control tarball inside it.
    let raw = output("dpkg-deb", &["-f", p]).or_else(|| {
        let control_tar = output("bsdtar", &["-xOf", p, "control.tar*"])?;
        pipe("bsdtar", &["-xOf", "-", "./control"], &control_tar).or_else(|| pipe("bsdtar", &["-xOf", "-", "control"], &control_tar))
    });
    let raw = raw.context("could not read the package (dpkg-deb or bsdtar is needed)")?;
    let m = parse_control(&String::from_utf8_lossy(&raw));
    if m.name.is_empty() {
        bail!("this file has no package information (control)");
    }
    Ok(m)
}

fn dpkg_cmp(a: &str, b: &str) -> Ordering {
    let test = |op| Command::new("dpkg").args(["--compare-versions", a, op, b]).status().is_ok_and(|s| s.success());
    if test("gt") {
        Ordering::Greater
    } else if test("lt") {
        Ordering::Less
    } else {
        Ordering::Equal
    }
}

// ------------------------------------------------------------------- rpm

fn rpm_meta(path: &Path) -> Result<Meta> {
    let p = path.to_str().context("the file name is not valid UTF-8")?;
    const SEP: &str = "\u{1f}";
    let qf = ["NAME", "VERSION", "RELEASE", "ARCH", "SUMMARY", "SIZE", "LICENSE", "URL", "PACKAGER", "BUILDTIME", "DESCRIPTION"]
        .map(|t| format!("%{{{t}}}"))
        .join(SEP);
    let raw = output("rpm", &["-qp", "--nosignature", "--nodigest", "--qf", &qf, p])
        .context("could not read the package (rpm is needed)")?;
    let text = String::from_utf8_lossy(&raw);
    let f: Vec<&str> = text.split(SEP).collect();
    let get = |i: usize| f.get(i).map(|s| s.trim()).filter(|s| *s != "(none)").unwrap_or_default().to_string();
    let mut m = Meta {
        name: get(0),
        version: format!("{}-{}", get(1), get(2)),
        arch: get(3),
        summary: get(4),
        installed_size: get(5).parse().ok(),
        license: get(6),
        homepage: get(7),
        maintainer: get(8),
        built: get(9).parse().ok(),
        description: get(10),
        ..Meta::default()
    };
    if let Some(r) = output("rpm", &["-qpR", "--nosignature", "--nodigest", p]) {
        m.depends = String::from_utf8_lossy(&r)
            .lines()
            .map(str::trim)
            .filter(|d| !d.is_empty() && !d.starts_with("rpmlib("))
            .map(String::from)
            .collect();
    }
    if m.name.is_empty() {
        bail!("this file has no package information");
    }
    Ok(m)
}

// --------------------------------------------------------------- packages

/// Name, version and architecture from the usual file names:
/// `name_1.0-1_amd64.deb`, `name-1.0-1.x86_64.rpm`,
/// `name-1.0-1-x86_64.pkg.tar.zst`.
fn meta_from_file_name(path: &Path, kind: &str) -> Meta {
    let file = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut m = Meta::default();
    match kind {
        "deb" => {
            let stem = file.strip_suffix(".deb").unwrap_or(&file);
            let parts: Vec<&str> = stem.split('_').collect();
            m.name = parts.first().copied().unwrap_or(stem).into();
            m.version = parts.get(1).copied().unwrap_or_default().into();
            m.arch = parts.get(2).copied().unwrap_or_default().into();
        }
        "rpm" => {
            let stem = file.strip_suffix(".rpm").unwrap_or(&file);
            let (nvr, arch) = stem.rsplit_once('.').unwrap_or((stem, ""));
            let mut p = nvr.rsplitn(3, '-');
            let (rel, ver, name) = (p.next(), p.next(), p.next());
            match (name, ver, rel) {
                (Some(n), Some(v), Some(r)) => (m.name, m.version) = (n.into(), format!("{v}-{r}")),
                _ => m.name = nvr.into(),
            }
            m.arch = arch.into();
        }
        _ => {
            let stem = file.split(".pkg.tar").next().unwrap_or(&file);
            let mut p = stem.rsplitn(4, '-');
            let (arch, rel, ver, name) = (p.next(), p.next(), p.next(), p.next());
            match (name, ver, rel, arch) {
                (Some(n), Some(v), Some(r), Some(a)) => (m.name, m.version, m.arch) = (n.into(), format!("{v}-{r}"), a.into()),
                _ => m.name = stem.into(),
            }
        }
    }
    m
}

/// A .deb, .rpm or Arch package.
pub(crate) fn package_info(path: &Path, kind: &'static str, distro: &Distro, db_path: Option<&Path>) -> Result<FileInfo> {
    let (meta, kind_label, family, family_name) = match kind {
        "arch" => (arch_meta(path), "Arch Linux package", Family::Arch, "Arch Linux-based systems"),
        "deb" => (deb_meta(path), "Debian package", Family::Debian, "Debian, Ubuntu and Linux Mint"),
        _ => (rpm_meta(path), "RPM package", Family::Fedora, "Fedora and openSUSE"),
    };
    let native = match kind {
        "rpm" => matches!(distro.family, Family::Fedora | Family::Suse),
        _ => distro.family == family,
    };
    // A package for another distribution may not be readable here (no rpm
    // on Arch, say): the file name still says what it is.
    let meta = match meta {
        Ok(m) => m,
        Err(_) if !native => meta_from_file_name(path, kind),
        Err(e) => return Err(e),
    };
    let installed: Option<String> = if !native {
        None
    } else {
        match kind {
            "arch" => db_path
                .and_then(|db| alpmdb::read_local_db(db).ok())
                .and_then(|pkgs| pkgs.into_iter().find(|p| p.name == meta.name))
                .map(|p| p.version),
            "deb" => exec::capture_status("dpkg-query", &["-W", "-f", "${db:Status-Abbrev}${Version}", &meta.name])
                .ok()
                .filter(|(code, out)| *code == 0 && out.starts_with("ii"))
                .map(|(_, out)| out[2..].trim().to_string()),
            _ => exec::capture_status("rpm", &["-q", "--qf", "%{VERSION}-%{RELEASE}", &meta.name])
                .ok()
                .filter(|(code, _)| *code == 0)
                .map(|(_, out)| out.trim().to_string()),
        }
    };
    let plan = match kind {
        "deb" => plan_for(installed.as_deref(), &meta.version, dpkg_cmp),
        _ => plan_for(installed.as_deref(), &meta.version, vercmp),
    };
    let problem = if !native {
        Some(format!("This {kind_label} is made for {family_name}. {} can't install it; look for a version made for it.", distro.pretty_name))
    } else {
        arch_problem(kind, &meta.arch)
    };

    let mut details = vec![("Package".to_string(), meta.name.clone()), ("Version".to_string(), meta.version.clone())];
    if let Some(i) = &installed {
        details.push(("Installed version".into(), i.clone()));
    }
    let mut push = |k: &str, v: &str| {
        if !v.is_empty() {
            details.push((k.into(), v.into()));
        }
    };
    push("Architecture", &meta.arch);
    push(if kind == "arch" { "Packager" } else { "Maintainer" }, &meta.maintainer);
    push("License", &meta.license);
    if let Some(b) = meta.built {
        push("Built", &date(b));
    }
    push("Format", kind_label);
    push("File", &path.display().to_string());

    let status = if native {
        status_text(plan, &meta.name, &meta.version, installed.as_deref())
    } else {
        format!("Can't be installed on {}.", distro.pretty_name)
    };
    Ok(FileInfo {
        path: path.display().to_string(),
        kind,
        kind_label,
        status,
        name: meta.name.clone(),
        package: meta.name.clone(),
        version: meta.version,
        summary: meta.summary,
        description: meta.description,
        icon: Icon::Themed(meta.name),
        file_size: file_size(path),
        installed_size: meta.installed_size,
        installed_version: installed,
        plan,
        problem,
        details,
        depends: meta.depends,
        homepage: (!meta.homepage.is_empty()).then_some(meta.homepage),
        launch: None,
    })
}

// -------------------------------------------------------------- AppImage

/// A version from a file name like `Name-1.2.3-x86_64.AppImage`.
fn version_from_file_name(path: &Path) -> String {
    let stem = path.file_stem().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    stem.split(['-', '_'])
        .find(|part| part.chars().next().is_some_and(|c| c.is_ascii_digit()) && part.contains('.'))
        .map(String::from)
        .unwrap_or_default()
}

pub(crate) fn appimage_info(path: &Path, p: crate::backend::appimage::Preview) -> FileInfo {
    let launch = p.check.integrated.as_ref().map(|e| e.id.clone());
    let mut version = p.version.clone();
    if version.is_empty() {
        version = version_from_file_name(path);
    }
    let name = if p.check.name.is_empty() {
        path.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    } else {
        p.check.name.clone()
    };
    let (plan, installed) = match (&p.check.integrated, &p.check.same_name) {
        (Some(e), _) => (Plan::Integrated, Some(e.version.clone())),
        (None, Some(e)) => (Plan::Conflict, Some(e.version.clone())),
        _ => (Plan::Install, None),
    };
    let installed = installed.filter(|v| !v.is_empty());
    let mut details = Vec::new();
    if !version.is_empty() {
        details.push(("Version".to_string(), version.clone()));
    }
    if let Some(i) = &installed {
        details.push(("Installed version".into(), i.clone()));
    }
    details.push((
        "Updates".into(),
        p.update.clone().unwrap_or_else(|| "No update information (an update source can be set after installing)".into()),
    ));
    if !p.categories.is_empty() {
        details.push(("Categories".into(), p.categories.join(", ")));
    }
    if p.terminal {
        details.push(("Runs in".into(), "a terminal".into()));
    }
    details.push(("Format".into(), format!("AppImage (type {})", p.appimage_type)));
    details.push(("Installs to".into(), p.folder.display().to_string()));
    details.push(("File".into(), path.display().to_string()));
    FileInfo {
        path: path.display().to_string(),
        kind: "appimage",
        kind_label: "AppImage",
        status: status_text(plan, &name, &version, installed.as_deref()),
        name,
        package: String::new(),
        version,
        summary: p.summary,
        description: String::new(),
        icon: p.icon.map(|i| Icon::File(i.display().to_string())).unwrap_or(Icon::Themed("application-x-executable".into())),
        file_size: file_size(path),
        installed_size: None,
        installed_version: installed,
        plan,
        problem: None,
        details,
        depends: Vec::new(),
        homepage: None,
        launch,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkginfo() {
        let m = parse_pkginfo(
            "# Generated by makepkg\npkgname = haul\npkgver = 0.1.0-1\npkgdesc = Software manager\nurl = https://x\n\
             builddate = 1700000000\npackager = Me <me@x>\nsize = 1024\narch = x86_64\nlicense = GPL3\nlicense = MIT\n\
             depend = gtk4\ndepend = pacman\n",
        );
        assert_eq!((m.name.as_str(), m.version.as_str(), m.arch.as_str()), ("haul", "0.1.0-1", "x86_64"));
        assert_eq!(m.license, "GPL3, MIT");
        assert_eq!(m.depends, ["gtk4", "pacman"]);
        assert_eq!(m.installed_size, Some(1024));
    }

    #[test]
    fn control() {
        let m = parse_control(
            "Package: haul\nVersion: 0.1.0\nArchitecture: amd64\nInstalled-Size: 10\nDepends: libgtk-4-1 (>= 4.6), polkitd | policykit-1\n\
             Description: Software manager\n Line one\n continues.\n .\n Line two.\nHomepage: https://x\n",
        );
        assert_eq!(m.summary, "Software manager");
        assert_eq!(m.description, "Line one continues.\n\nLine two.");
        assert_eq!(m.depends, ["libgtk-4-1 (>= 4.6)", "polkitd | policykit-1"]);
        assert_eq!(m.installed_size, Some(10 * 1024));
        assert_eq!(m.homepage, "https://x");
    }

    #[test]
    fn plans() {
        assert_eq!(plan_for(None, "1", vercmp), Plan::Install);
        assert_eq!(plan_for(Some("1.0-1"), "1.1-1", vercmp), Plan::Upgrade);
        assert_eq!(plan_for(Some("1.1-1"), "1.1-1", vercmp), Plan::Reinstall);
        assert_eq!(plan_for(Some("2.0-1"), "1.1-1", vercmp), Plan::Downgrade);
    }

    #[test]
    fn appimage_version_from_name() {
        assert_eq!(version_from_file_name(Path::new("/x/Postnova-0.5.0-x86_64.AppImage")), "0.5.0");
        assert_eq!(version_from_file_name(Path::new("/x/Haul-x86_64.AppImage")), "");
    }

    #[test]
    fn names() {
        let m = meta_from_file_name(Path::new("/x/haul-0.1.0-0.git44.fc45.x86_64.rpm"), "rpm");
        assert_eq!((m.name.as_str(), m.version.as_str(), m.arch.as_str()), ("haul", "0.1.0-0.git44.fc45", "x86_64"));
        let m = meta_from_file_name(Path::new("/x/haul_0.1.0+git44_amd64.deb"), "deb");
        assert_eq!((m.name.as_str(), m.version.as_str(), m.arch.as_str()), ("haul", "0.1.0+git44", "amd64"));
        let m = meta_from_file_name(Path::new("/x/lib32-foo-bar-1.2-3-x86_64.pkg.tar.zst"), "arch");
        assert_eq!((m.name.as_str(), m.version.as_str(), m.arch.as_str()), ("lib32-foo-bar", "1.2-3", "x86_64"));
    }

    #[test]
    fn arches() {
        assert!(arch_problem("arch", "any").is_none());
        assert!(arch_problem("deb", "all").is_none());
        assert!(arch_problem("rpm", "noarch").is_none());
        assert!(arch_problem("arch", "definitely-not-this-machine").is_some());
    }
}
