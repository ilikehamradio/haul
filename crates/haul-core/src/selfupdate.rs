//! Is a newer Haul build available? Compares the commit this build was
//! made from with the one GitHub's rolling "continuous" release was built
//! from. Only says so: updating Haul is up to the user (install.sh, their
//! package manager, or the AppImage updater).

use crate::http;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// GitHub repository the continuous release is published from.
pub const REPO: &str = "ilikehamradio/haul";
const RELEASE_TAG: &str = "continuous";

/// Commit this build was made from; empty when unknown (no check then).
pub const COMMIT: &str = env!("HAUL_COMMIT");
const BUILT_BY_CI: bool = !env!("HAUL_BUILT_BY_CI").is_empty();
const SOURCE_DIR: &str = env!("HAUL_SOURCE_DIR");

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

    /// What the user does to update.
    pub fn how_to_update(&self) -> String {
        how_to_update()
    }
}

fn version(commit: &str) -> String {
    format!("{} ({})", env!("CARGO_PKG_VERSION"), &commit[..commit.len().min(7)])
}

fn how_to_update() -> String {
    if std::env::var_os("APPIMAGE").is_some() {
        return "Update the Haul AppImage with Gear Lever or AppImageUpdate.".into();
    }
    let script = std::path::Path::new(SOURCE_DIR).join("scripts/install.sh");
    if !BUILT_BY_CI && script.is_file() {
        return format!("Run {} to update.", script.display());
    }
    "Download the new package from the release page.".into()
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
