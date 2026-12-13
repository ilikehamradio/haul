//! Is a newer Haul build available? Compares the commit this build was
//! made from with the one GitHub's rolling "continuous" release was built
//! from, and installs it the way this Haul was installed (see [`Install`]):
//!
//! - .deb / .rpm package: download the package from the release, check its
//!   SHA-256 against the one GitHub publishes, install it with apt, dnf or
//!   zypper.
//! - Arch package (pacman owns the binary): fetch the release's commit,
//!   build it with makepkg as the user, install it with pacman -U.
//! - Source checkout (scripts/install.sh): build a fresh clone, install it.
//! - AppImage: download the release's AppImage (checked the same way) and
//!   put it in place of the running one; an integrated one is updated like
//!   any other integrated AppImage, keeping its menu entry and settings.

use crate::exec;
use crate::http;
use crate::model::{Event, Sink};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

/// GitHub repository the continuous release is published from.
pub const REPO: &str = "ilikehamradio/haul";
const RELEASE_TAG: &str = "continuous";

/// Commit this build was made from; empty when unknown (no check then).
pub const COMMIT: &str = env!("HAUL_COMMIT");
const BUILT_BY_CI: bool = !env!("HAUL_BUILT_BY_CI").is_empty();
const SOURCE_DIR: &str = env!("HAUL_SOURCE_DIR");
/// Root side of [`install`], with its own polkit action (password every time).
const SELF_INSTALL: &str = "/usr/lib/haul/haul-self-install";

/// A newer Haul build than the one running.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct HaulUpdate {
    /// Commit of the build that found it (so a rebuilt Haul ignores it).
    pub current: String,
    /// Commit the newest release was built from.
    pub latest: String,
    /// Commits the release has that this build does not.
    pub commits: u32,
    /// Release page.
    pub url: String,
}

impl HaulUpdate {
    /// Still news to this build: a result found by an older Haul (before
    /// install.sh replaced it) no longer applies.
    pub fn applies(&self) -> bool {
        self.current == COMMIT
    }

    pub fn current_version(&self) -> String {
        version(&self.current)
    }

    pub fn new_version(&self) -> String {
        version(&self.latest)
    }

    /// "3 new commits".
    pub fn summary(&self) -> String {
        format!("{} new commit{}", self.commits, if self.commits == 1 { "" } else { "s" })
    }

    /// How this update is installed, for the user.
    pub fn how_to_update(&self) -> String {
        how_to_update()
    }

    /// Haul can install it itself (see [`install`]).
    pub fn installable(&self) -> bool {
        can_install()
    }
}

/// How the running Haul was installed, which decides how it updates.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Install {
    AppImage,
    /// dpkg owns the binary.
    Deb,
    /// rpm owns the binary.
    Rpm,
    /// pacman owns the binary.
    Pacman,
    /// Built from a source checkout by scripts/install.sh.
    Checkout,
    Unknown,
}

impl Install {
    pub fn label(self) -> &'static str {
        match self {
            Install::AppImage => "AppImage",
            Install::Deb => ".deb package",
            Install::Rpm => ".rpm package",
            Install::Pacman => "pacman package",
            Install::Checkout => "source checkout (scripts/install.sh)",
            Install::Unknown => "unknown",
        }
    }
}

/// How the running Haul was installed. A package manager that owns the
/// binary wins over the checkout a package may have been built from (a
/// makepkg build remembers its checkout, but pacman owns its files).
pub fn install_kind() -> Install {
    static KIND: std::sync::OnceLock<Install> = std::sync::OnceLock::new();
    *KIND.get_or_init(|| {
        if std::env::var_os("APPIMAGE").is_some() {
            return Install::AppImage;
        }
        if let Ok(exe) = std::env::current_exe() {
            let exe = exe.to_string_lossy();
            if owned_by_haul("dpkg-query", &["-S", &exe]) {
                return Install::Deb;
            }
            if owned_by_haul("rpm", &["-qf", "--queryformat", "%{NAME}", &exe]) {
                return Install::Rpm;
            }
            if owned_by_haul("pacman", &["-Qqo", &exe]) {
                return Install::Pacman;
            }
        }
        if checkout().is_some() { Install::Checkout } else { Install::Unknown }
    })
}

/// The package manager query names the `haul` package as the file's owner.
fn owned_by_haul(program: &str, args: &[&str]) -> bool {
    if !exec::has(program) {
        return false;
    }
    let Ok(out) = Command::new(program).args(args).stdin(Stdio::null()).stderr(Stdio::null()).output() else {
        return false;
    };
    out.status.success() && owner_name(&String::from_utf8_lossy(&out.stdout)) == "haul"
}

/// Package name from an owner query: "haul" (rpm, pacman) or
/// "haul: /usr/bin/haul" / "haul:amd64: /usr/bin/haul" (dpkg-query -S).
fn owner_name(out: &str) -> &str {
    let first = out.lines().next().unwrap_or("").trim();
    let name = first.split(": ").next().unwrap_or("");
    name.split(':').next().unwrap_or("").trim()
}

/// The source checkout this build came from, when it was built there by
/// install.sh (not by CI) and can update itself.
fn checkout() -> Option<&'static Path> {
    let dir = Path::new(SOURCE_DIR);
    (!BUILT_BY_CI && std::env::var_os("APPIMAGE").is_none() && dir.join("scripts/install.sh").is_file()).then_some(dir)
}

/// Haul can download (or build) and install its own update.
pub fn can_install() -> bool {
    match install_kind() {
        Install::Deb | Install::Rpm => exec::has("pkexec") && rpm_or_deb_tool().is_some(),
        Install::Pacman => exec::has("pkexec") && exec::has("git") && exec::has("makepkg"),
        Install::Checkout => Path::new(SELF_INSTALL).is_file(),
        Install::AppImage => running_appimage().is_some(),
        Install::Unknown => false,
    }
}

/// The helper backend that installs this Haul's package file.
fn rpm_or_deb_tool() -> Option<&'static str> {
    match install_kind() {
        Install::Deb => exec::has("apt-get").then_some("apt"),
        Install::Rpm if exec::has("dnf") => Some("dnf"),
        Install::Rpm => exec::has("zypper").then_some("zypper"),
        _ => None,
    }
}

/// Where the checkout pulls from: (remote URL, branch). Falls back to
/// GitHub's master when the checkout tracks no remote branch.
fn upstream(dir: &Path) -> (String, String) {
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("-C")
            .arg(dir)
            .args(args)
            .stdin(Stdio::null())
            .stderr(Stdio::null())
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
    };
    // "origin/master" -> ("origin", "master").
    git(&["rev-parse", "--abbrev-ref", "--symbolic-full-name", "@{u}"])
        .and_then(|u| {
            let (remote, branch) = u.split_once('/')?;
            Some((git(&["remote", "get-url", remote])?, branch.to_string()))
        })
        .unwrap_or_else(|| (format!("https://github.com/{REPO}.git"), "master".into()))
}

/// Update Haul the way it was installed (see [`Install`]). The running app
/// is left open (it restarts itself, see [`relaunch_after_exit`]); the
/// package scripts or install.sh restart the tray.
pub fn install(sink: Sink) -> Result<()> {
    match install_kind() {
        Install::Deb | Install::Rpm => install_release_package(sink),
        Install::Pacman => build_arch_package(sink),
        Install::Checkout => install_from_checkout(sink),
        Install::AppImage => {
            let target = running_appimage().context("cannot tell which AppImage Haul runs from")?;
            let (_tmp, file) = download_appimage(sink)?;
            sink(Event::Status { text: "Installing the new Haul".into(), fraction: None });
            replace_appimage(&target, &file)
        }
        Install::Unknown => bail!("Haul cannot tell how it was installed; download the new version from the release page."),
    }
}

/// .deb / .rpm: download this system's package from the release, check it
/// against the digest GitHub publishes, install it with the package
/// manager (through the helper's install-file, as for a file opened from
/// the file manager).
fn install_release_package(sink: Sink) -> Result<()> {
    let Some(tool) = rpm_or_deb_tool() else { bail!("no package manager found to install the new Haul") };
    if !exec::has("pkexec") {
        bail!("pkexec (polkit) is required to update Haul");
    }
    sink(Event::Status { text: "Looking up the new Haul".into(), fraction: None });
    let rel = release()?;
    let want = match install_kind() {
        Install::Deb => is_deb_asset,
        _ => is_rpm_asset,
    };
    let Some(asset) = rel.assets.iter().find(|a| want(&a.name)) else {
        bail!("the release has no Haul package for {}; it may still be uploading, try again in a few minutes", std::env::consts::ARCH);
    };
    let tmp = crate::util::TempDir::new("update").context("creating a temporary directory")?;
    let file = download_asset(asset, tmp.path(), sink)?;
    sink(Event::Status { text: "Installing the new Haul".into(), fraction: None });
    let path = file.to_str().context("the temporary path is not valid UTF-8")?;
    exec::privileged(&["install-file", tool, path], sink).context("installing the new Haul")
}

/// The AppImage file this Haul runs from.
pub fn running_appimage() -> Option<PathBuf> {
    std::env::var_os("APPIMAGE").map(PathBuf::from).filter(|p| p.is_absolute() && p.is_file())
}

/// "Haul-x86_64.AppImage"
fn is_appimage_asset(name: &str) -> bool {
    name == format!("Haul-{}.AppImage", std::env::consts::ARCH)
}

/// Download the release's AppImage into a temporary directory (kept while
/// the returned guard lives), checked against GitHub's digest.
pub fn download_appimage(sink: Sink) -> Result<(crate::util::TempDir, PathBuf)> {
    sink(Event::Status { text: "Looking up the new Haul".into(), fraction: None });
    let rel = release()?;
    let Some(asset) = rel.assets.iter().find(|a| is_appimage_asset(&a.name)) else {
        bail!("the release has no Haul AppImage for {}; it may still be uploading, try again in a few minutes", std::env::consts::ARCH);
    };
    let tmp = crate::util::TempDir::new("update").context("creating a temporary directory")?;
    let file = download_asset(asset, tmp.path(), sink)?;
    Ok((tmp, file))
}

/// Put `new_file` in place of the AppImage at `target`, atomically (the
/// running one keeps working from the old file until Haul restarts).
pub fn replace_appimage(target: &Path, new_file: &Path) -> Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(new_file, std::fs::Permissions::from_mode(0o755))?;
    crate::backend::appimage::move_into_place(new_file, target)
}

fn deb_arch() -> &'static str {
    match std::env::consts::ARCH {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        a => a,
    }
}

/// "haul_0.1.0+git38.f13831e_amd64.deb"
fn is_deb_asset(name: &str) -> bool {
    name.starts_with("haul_") && name.ends_with(&format!("_{}.deb", deb_arch()))
}

/// "haul-0.1.0-0.git38.f13831e.fc45.x86_64.rpm" (not a -debuginfo one).
fn is_rpm_asset(name: &str) -> bool {
    name.starts_with("haul-")
        && name.ends_with(&format!(".{}.rpm", std::env::consts::ARCH))
        && !name.contains("-debug")
}

/// "haul-0.1.0.r38.gf13831e-1-x86_64.pkg.tar.zst" -> "0.1.0.r38.gf13831e".
fn arch_pkgver(name: &str) -> Option<&str> {
    let rest = name.strip_prefix("haul-")?;
    let rest = &rest[..rest.find(".pkg.tar")?];
    let mut parts = rest.rsplitn(3, '-');
    let (_arch, _rel, ver) = (parts.next()?, parts.next()?, parts.next()?);
    (!ver.is_empty() && ver.chars().all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_')).then_some(ver)
}

/// Download a release asset into `dir` and check it against GitHub's
/// SHA-256 digest (or at least its size, for releases made before GitHub
/// published digests).
fn download_asset(asset: &Asset, dir: &Path, sink: Sink) -> Result<PathBuf> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    if asset.name.is_empty() || asset.name.contains('/') || asset.name.starts_with('.') {
        bail!("unexpected release file name {:?}", asset.name);
    }
    let dest = dir.join(&asset.name);
    let text = format!("Downloading {}", asset.name);
    sink(Event::Status { text: text.clone(), fraction: Some(0.0) });
    http::download(&asset.browser_download_url, &dest, |done, total| {
        let total = total.or((asset.size > 0).then_some(asset.size));
        sink(Event::Status { text: text.clone(), fraction: total.map(|t| done as f64 / t.max(1) as f64) });
    })
    .with_context(|| format!("downloading {}", asset.name))?;

    let mut h = Sha256::new();
    let mut f = std::fs::File::open(&dest)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut size = 0u64;
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        size += n as u64;
        h.update(&buf[..n]);
    }
    let got: String = h.finalize().iter().map(|b| format!("{b:02x}")).collect();
    match asset.digest.as_deref().and_then(|d| d.strip_prefix("sha256:")) {
        Some(want) if !want.eq_ignore_ascii_case(&got) => {
            bail!("{} is damaged or was replaced while downloading (SHA-256 mismatch); try again", asset.name)
        }
        Some(_) => sink(Event::Log(format!("{}: SHA-256 {got} matches the release", asset.name))),
        None if asset.size > 0 && size != asset.size => bail!("{} is incomplete; try again", asset.name),
        None => {}
    }
    Ok(dest)
}

/// Arch package: fetch the commit the release was built from, build the
/// package with makepkg as the user (installing missing build tools
/// first), install it with pacman -U. One password for both root steps.
fn build_arch_package(sink: Sink) -> Result<()> {
    for tool in ["pkexec", "git", "makepkg"] {
        if !exec::has(tool) {
            bail!("{tool} is required to update Haul");
        }
    }
    sink(Event::Status { text: "Looking up the new Haul".into(), fraction: None });
    let rel = release()?;
    let tmp = crate::util::TempDir::new("update").context("creating a temporary directory")?;
    let _root = exec::privileged_scope();
    let pkg = build_arch(&rel, tmp.path(), sink, |missing| {
        sink(Event::Status { text: format!("Installing build tools: {}", missing.join(", ")), fraction: None });
        let mut args = vec!["install", "pacman"];
        args.extend(missing.iter().map(String::as_str));
        exec::privileged(&args, sink).context("installing the tools needed to build Haul")
    })?;
    sink(Event::Status { text: "Installing the new Haul".into(), fraction: None });
    let path = pkg.to_str().context("the temporary path is not valid UTF-8")?;
    exec::privileged(&["pacman-exec", "-U", "--noconfirm", path], sink).context("installing the new Haul")
}

/// The unprivileged part of [`build_arch_package`]: fetch the release's
/// commit into `dir`, give the PKGBUILD the release's version, have
/// `install_missing` install absent dependencies, build with makepkg.
/// Returns the package file.
fn build_arch(rel: &Release, dir: &Path, sink: Sink, install_missing: impl FnOnce(&[String]) -> Result<()>) -> Result<PathBuf> {
    let src = dir.join("haul");
    let url = format!("https://github.com/{REPO}.git");
    sink(Event::Status { text: "Downloading the new Haul".into(), fraction: None });
    let git = |args: &[&str]| {
        let mut c = Command::new("git");
        c.arg("-C").arg(&src).args(args);
        exec::stream(c, sink)
    };
    std::fs::create_dir(&src)?;
    git(&["init", "--quiet"])?;
    // Exactly the release's commit, so the package matches what was offered;
    // master if GitHub will not serve that commit on its own.
    if git(&["fetch", "--quiet", "--depth", "1", &url, &rel.target_commitish]).is_err() {
        git(&["fetch", "--quiet", "--depth", "1", &url, "master"]).context("downloading the new Haul")?;
    }
    git(&["checkout", "--quiet", "FETCH_HEAD"]).context("downloading the new Haul")?;

    let pkgdir = src.join("packaging/arch");
    // The same version CI gives the release's package.
    if let Some(ver) = rel.assets.iter().find_map(|a| arch_pkgver(&a.name)) {
        let pkgbuild = pkgdir.join("PKGBUILD");
        let text = std::fs::read_to_string(&pkgbuild).context("reading the PKGBUILD")?;
        let text: Vec<String> =
            text.lines().map(|l| if l.starts_with("pkgver=") { format!("pkgver={ver}") } else { l.to_string() }).collect();
        std::fs::write(&pkgbuild, text.join("\n") + "\n")?;
    }

    let missing = missing_build_deps(&pkgdir)?;
    if !missing.is_empty() {
        install_missing(&missing)?;
    }

    sink(Event::Status { text: "Building the new Haul (this takes a few minutes)".into(), fraction: None });
    let out = dir.join("out");
    std::fs::create_dir(&out)?;
    let mut build = Command::new("makepkg");
    // CI tested this commit before releasing it.
    build.args(["-f", "--noconfirm", "--nocheck"]).current_dir(&pkgdir).env("PKGDEST", &out);
    add_cargo_to_path(&mut build);
    exec::stream(build, sink).context("building the new Haul")?;
    std::fs::read_dir(&out)?
        .filter_map(|e| e.ok().map(|e| e.path()))
        .find(|p| {
            let n = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            n.starts_with("haul-") && n.contains(".pkg.tar") && !n.contains("-debug-")
        })
        .context("makepkg built no package")
}

/// The PKGBUILD's dependencies and build dependencies pacman does not have.
fn missing_build_deps(pkgdir: &Path) -> Result<Vec<String>> {
    let out = Command::new("makepkg")
        .arg("--printsrcinfo")
        .current_dir(pkgdir)
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .context("reading the PKGBUILD")?;
    if !out.status.success() {
        bail!("makepkg could not read the PKGBUILD");
    }
    let deps = srcinfo_deps(&String::from_utf8_lossy(&out.stdout));
    if deps.is_empty() {
        return Ok(vec![]);
    }
    let args: Vec<&str> = std::iter::once("-T").chain(deps.iter().map(String::as_str)).collect();
    // pacman -T prints what is not satisfied, exiting 127 when anything is.
    let missing = exec::capture("pacman", &args, &[0, 127])?;
    Ok(missing.lines().map(str::trim).filter(|l| !l.is_empty()).map(String::from).collect())
}

/// `depends` and `makedepends` from `makepkg --printsrcinfo` output.
fn srcinfo_deps(srcinfo: &str) -> Vec<String> {
    let mut deps = Vec::new();
    for line in srcinfo.lines() {
        if let Some((k, v)) = line.trim().split_once(" = ")
            && matches!(k, "depends" | "makedepends")
            && !deps.iter().any(|d| d == v)
        {
            deps.push(v.to_string());
        }
    }
    deps
}

/// Started from the desktop menu, PATH may not include rustup's cargo.
fn add_cargo_to_path(c: &mut Command) {
    if let Some(home) = dirs::home_dir() {
        let path = std::env::var("PATH").unwrap_or_default();
        c.env("PATH", format!("{}:{path}", home.join(".cargo/bin").display()));
    }
}

/// Source checkout: clone what the checkout tracks into a private
/// directory in the system temp dir, build it there as the user, then
/// install that build as root through pkexec. The checkout itself is not
/// touched, so uncommitted work or local commits in it never get in the
/// way.
fn install_from_checkout(sink: Sink) -> Result<()> {
    let Some(dir) = checkout() else { bail!("this Haul was not built from a source checkout") };
    if !Path::new(SELF_INSTALL).is_file() {
        bail!("{SELF_INSTALL} is missing; run {}/scripts/install.sh once", dir.display());
    }
    if !exec::has("pkexec") {
        bail!("pkexec (polkit) is required to update Haul");
    }
    if !exec::has("git") {
        bail!("git is required to update Haul");
    }

    let tmp = crate::util::TempDir::new("update").context("creating a temporary directory")?;
    let src = tmp.path().join("haul");
    let (url, branch) = upstream(dir);
    sink(Event::Status { text: "Downloading the new Haul".into(), fraction: None });
    let mut clone = Command::new("git");
    clone.args(["clone", "--quiet", "--depth", "1", "--branch", &branch, &url]).arg(&src);
    exec::stream(clone, sink).context("downloading the new Haul")?;

    sink(Event::Status { text: "Building the new Haul".into(), fraction: None });
    let mut build = Command::new("sh");
    build.arg(src.join("scripts/install.sh")).args(["--no-pull", "--no-install"]);
    // The new build keeps pointing at the checkout, not at this temp dir.
    build.env("HAUL_SOURCE_DIR", dir);
    add_cargo_to_path(&mut build);
    exec::stream(build, sink).context("building the new Haul")?;

    sink(Event::Status { text: "Installing the new Haul".into(), fraction: None });
    let mut inst = Command::new("pkexec");
    inst.arg(SELF_INSTALL).arg(&src);
    exec::stream(inst, sink).context("installing the new Haul")?;
    Ok(())
}

/// Start Haul again on `page` once this process has exited (after it
/// replaced itself). Call, then quit.
pub fn relaunch_after_exit(page: &str) {
    // Inside an AppImage the executable lives on a mount that goes away
    // with this process: start the (new) AppImage file itself.
    let haul = running_appimage().or_else(|| std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("haul")))
        .filter(|p| p.is_file()))
        .unwrap_or_else(|| PathBuf::from("haul"));
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2" --page "$3""#;
    let r = Command::new("setsid")
        .args(["-f", "sh", "-c", script, "sh"])
        .current_dir(dirs::home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| "/".into()))
        .arg(std::process::id().to_string())
        .arg(haul)
        .arg(page)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn();
    if let Err(e) = r {
        log::error!("could not restart Haul: {e}");
    }
}

fn version(commit: &str) -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), &commit[..commit.len().min(7)])
}

/// How an update is installed, for the user.
pub fn how_to_update() -> String {
    let ready = can_install();
    match install_kind() {
        Install::AppImage if ready => "Downloads the new Haul AppImage from the release and puts it in place of this one.".into(),
        Install::Deb if ready => "Downloads the new .deb package from the Haul release and installs it.".into(),
        Install::Rpm if ready => "Downloads the new .rpm package from the Haul release and installs it.".into(),
        Install::Pacman if ready => "Downloads the new source, builds the package with makepkg and installs it with pacman.".into(),
        Install::Pacman => "Install git and makepkg (base-devel) so Haul can build its update.".into(),
        Install::Checkout if ready => "Downloads, builds and installs the latest source in a temporary folder.".into(),
        // Built before Haul could update itself: the first time by hand.
        Install::Checkout => match checkout() {
            Some(dir) => format!("Run {}/scripts/install.sh once; after that Haul updates itself.", dir.display()),
            None => "Download the new version from the release page.".into(),
        },
        _ => "Download the new package from the release page.".into(),
    }
}

#[derive(Deserialize)]
struct Release {
    html_url: String,
    target_commitish: String,
    #[serde(default)]
    assets: Vec<Asset>,
}

#[derive(Deserialize, Clone)]
struct Asset {
    name: String,
    browser_download_url: String,
    #[serde(default)]
    size: u64,
    /// "sha256:<hex>"
    #[serde(default)]
    digest: Option<String>,
}

fn release() -> Result<Release> {
    http::get_json(&format!("https://api.github.com/repos/{REPO}/releases/tags/{RELEASE_TAG}"))
        .context("looking up the latest Haul release (it is replaced after every change; try again in a few minutes)")
}

#[derive(Deserialize)]
struct Compare {
    status: String,
    ahead_by: u32,
}

/// `Ok(None)`: up to date, ahead of the release (built from newer
/// commits), or built from commits GitHub does not have (unpushed). `Err`:
/// GitHub could not be asked (offline, rate limited, release being
/// replaced): what was known before should be kept.
pub fn check() -> Result<Option<HaulUpdate>> {
    check_from(COMMIT)
}

/// [`check`] for a build made from `commit`.
pub fn check_from(commit: &str) -> Result<Option<HaulUpdate>> {
    if commit.is_empty() {
        return Ok(None);
    }
    let rel = release()?;
    if rel.target_commitish == commit {
        return Ok(None);
    }
    let url = format!("https://api.github.com/repos/{REPO}/compare/{commit}...{}", rel.target_commitish);
    let cmp: Compare = match http::get_json(&url) {
        Ok(c) => c,
        // GitHub does not know this build's commit (a local, unpushed one).
        Err(e) if http::is_not_found(&e) => return Ok(None),
        Err(e) => return Err(e.context("comparing with the latest Haul release")),
    };
    Ok(newer(&cmp.status, cmp.ahead_by).then(|| HaulUpdate {
        current: commit.to_string(),
        latest: rel.target_commitish,
        commits: cmp.ahead_by,
        url: rel.html_url,
    }))
}

/// The release has commits this build lacks. "diverged" (a local branch
/// that is not on master) counts: master moved on without it.
fn newer(status: &str, ahead_by: u32) -> bool {
    matches!(status, "ahead" | "diverged") && ahead_by > 0
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_release_with_new_commits_is_newer() {
        assert!(newer("ahead", 3));
        assert!(newer("diverged", 1));
        assert!(!newer("identical", 0));
        assert!(!newer("behind", 0)); // built from commits CI has not released yet
        assert!(!newer("diverged", 0));
    }

    /// Against GitHub: `cargo test -p haul-core -- --ignored selfupdate`.
    #[test]
    #[ignore = "needs the network"]
    fn live_check() {
        // An early commit of the repository: a newer release must exist.
        let old = "315cc6965034fa2ea2d22d02454f3dc0c1e301cf";
        let u = check_from(old).unwrap().expect("a newer build");
        assert!(u.commits >= 1, "{u:?}");
        eprintln!("{u:?} {}", u.how_to_update());
        // Commits GitHub does not know about count as up to date.
        assert_eq!(check_from("0123456789abcdef0123456789abcdef01234567").unwrap(), None);
        // The release's own commit is up to date.
        assert_eq!(check_from(&u.latest).unwrap(), None);
    }

    #[test]
    fn release_assets() {
        assert_eq!(owner_name("haul\n"), "haul");
        assert_eq!(owner_name("haul: /usr/bin/haul\n"), "haul");
        assert_eq!(owner_name("haul:amd64: /usr/bin/haul"), "haul");
        assert_eq!(owner_name("diversion by x from: /usr/bin/haul"), "diversion by x from");
        if std::env::consts::ARCH == "x86_64" {
            assert!(is_deb_asset("haul_0.1.0+git38.f13831e_amd64.deb"));
            assert!(!is_deb_asset("haul_0.1.0+git38.f13831e_arm64.deb"));
            assert!(is_rpm_asset("haul-0.1.0-0.git38.f13831e.fc45.x86_64.rpm"));
            assert!(!is_rpm_asset("haul-debuginfo-0.1.0-0.git38.f13831e.fc45.x86_64.rpm"));
            assert!(!is_rpm_asset("haul-0.1.0.r38.gf13831e-1-x86_64.pkg.tar.zst"));
            assert!(is_appimage_asset("Haul-x86_64.AppImage"));
            assert!(!is_appimage_asset("Haul-x86_64.AppImage.zsync"));
        }
        assert_eq!(arch_pkgver("haul-0.1.0.r38.gf13831e-1-x86_64.pkg.tar.zst"), Some("0.1.0.r38.gf13831e"));
        assert_eq!(arch_pkgver("haul_0.1.0+git38.f13831e_amd64.deb"), None);
        assert_eq!(arch_pkgver("Haul-x86_64.AppImage"), None);
        let info = "pkgbase = haul\n\tpkgver = 1\n\tmakedepends = cargo\n\tmakedepends = lld\n\tdepends = gtk4\n\toptdepends = paru: AUR\n\npkgname = haul\n\tdepends = gtk4\n";
        assert_eq!(srcinfo_deps(info), ["cargo", "lld", "gtk4"]);
    }

    /// Downloads the release's .deb and .rpm and checks their digests, and
    /// that a wrong digest is refused: `cargo test -p haul-core -- --ignored live_release_download`.
    #[test]
    #[ignore = "needs the network"]
    fn live_release_download() {
        let rel = release().unwrap();
        let tmp = crate::util::TempDir::new("test").unwrap();
        for want in [is_deb_asset as fn(&str) -> bool, is_rpm_asset, is_appimage_asset] {
            let a = rel.assets.iter().find(|a| want(&a.name)).expect("asset in the release");
            assert!(a.digest.as_deref().is_some_and(|d| d.starts_with("sha256:")), "{:?}", a.digest);
            let f = download_asset(a, tmp.path(), crate::model::null_sink()).unwrap();
            assert_eq!(std::fs::metadata(&f).unwrap().len(), a.size);
            let bad = Asset { digest: Some(format!("sha256:{}", "0".repeat(64))), ..a.clone() };
            let e = download_asset(&bad, tmp.path(), crate::model::null_sink()).unwrap_err();
            assert!(format!("{e:#}").contains("SHA-256 mismatch"), "{e:#}");
        }
    }

    /// Fetches the release's commit and builds the Arch package with
    /// makepkg (minutes; installs nothing): `HAUL_TEST_ARCH_OUT=<dir> cargo
    /// test -p haul-core -- --ignored live_arch_build --nocapture`.
    #[test]
    #[ignore = "needs the network, makepkg and a few minutes"]
    fn live_arch_build() {
        let rel = release().unwrap();
        let tmp = crate::util::TempDir::new("test").unwrap();
        let sink = |e: Event| {
            if let Event::Status { text, .. } = e {
                eprintln!(":: {text}");
            }
        };
        let pkg = build_arch(&rel, tmp.path(), &sink, |m| panic!("missing build dependencies: {m:?}")).unwrap();
        let name = pkg.file_name().unwrap().to_string_lossy().into_owned();
        eprintln!("built {name}");
        let ver = rel.assets.iter().find_map(|a| arch_pkgver(&a.name)).unwrap();
        assert!(name.starts_with(&format!("haul-{ver}-")), "{name} vs {ver}");
        if let Some(out) = std::env::var_os("HAUL_TEST_ARCH_OUT") {
            std::fs::copy(&pkg, Path::new(&out).join(&name)).unwrap();
        }
    }

    #[test]
    fn a_result_from_another_build_does_not_apply() {
        let u = HaulUpdate { current: "0000000".into(), latest: "1111111".into(), commits: 1, url: String::new() };
        assert_eq!(u.applies(), COMMIT == "0000000");
    }
}
