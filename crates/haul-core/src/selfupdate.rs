//! Is a newer Haul build available? Compares the commit this build was
//! made from with the one GitHub's rolling "continuous" release was built
//! from. A build made from a source checkout updates itself (pull, build,
//! install: see [`install`]); packages and AppImages point to the release
//! page or their updater.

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

/// The source checkout this build came from, when it was built there by
/// install.sh (not by CI) and can update itself.
fn checkout() -> Option<&'static Path> {
    let dir = Path::new(SOURCE_DIR);
    (!BUILT_BY_CI && std::env::var_os("APPIMAGE").is_none() && dir.join("scripts/install.sh").is_file()).then_some(dir)
}

/// Haul can pull, build and install its own update.
pub fn can_install() -> bool {
    checkout().is_some() && Path::new(SELF_INSTALL).is_file()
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

/// Update Haul: clone what the source checkout tracks into a private
/// directory in the system temp dir, build it there as the user, then
/// install that build as root through pkexec. The checkout itself is not
/// touched, so uncommitted work or local commits in it never get in the
/// way. The running app is left open (it restarts itself, see
/// [`relaunch_after_exit`]); the tray is restarted by install.sh.
pub fn install(sink: Sink) -> Result<()> {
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
    // Started from the desktop menu, PATH may not include rustup's cargo.
    if let Some(home) = dirs::home_dir() {
        let path = std::env::var("PATH").unwrap_or_default();
        build.env("PATH", format!("{}:{path}", home.join(".cargo/bin").display()));
    }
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
    let haul = std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("haul")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("haul"));
    let script = r#"while kill -0 "$1" 2>/dev/null; do sleep 0.2; done; exec "$2" --page "$3""#;
    let r = Command::new("setsid")
        .args(["-f", "sh", "-c", script, "sh"])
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

fn how_to_update() -> String {
    if std::env::var_os("APPIMAGE").is_some() {
        return "Update the Haul AppImage with Gear Lever or AppImageUpdate.".into();
    }
    match checkout() {
        Some(_) if can_install() => "Downloads, builds and installs the latest source in a temporary folder.".into(),
        // Built before Haul could update itself: the first time by hand.
        Some(dir) => format!("Run {}/scripts/install.sh once; after that Haul updates itself.", dir.display()),
        None => "Download the new package from the release page.".into(),
    }
}

#[derive(Deserialize)]
struct Release {
    html_url: String,
    target_commitish: String,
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
    let rel: Release = http::get_json(&format!("https://api.github.com/repos/{REPO}/releases/tags/{RELEASE_TAG}"))
        .context("looking up the latest Haul release")?;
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
    fn a_result_from_another_build_does_not_apply() {
        let u = HaulUpdate { current: "0000000".into(), latest: "1111111".into(), commits: 1, url: String::new() };
        assert_eq!(u.applies(), COMMIT == "0000000");
    }
}
