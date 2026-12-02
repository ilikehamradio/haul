//! Package source backends.

pub mod apt;
pub mod appimage;
pub mod aur;
pub mod dnf;
pub mod flatpak;
pub mod pacman;
pub mod zypper;

use crate::model::{Package, Sink, Source, Update};
use anyhow::Result;

/// Common interface implemented by every package source.
///
/// All methods block; front-ends call them from worker threads.
pub trait Backend: Send + Sync {
    fn source(&self) -> Source;

    /// Short tool name for display ("pacman", "apt", "flatpak", ...).
    fn tool(&self) -> &'static str;

    /// Search available packages. Results include installed ones, flagged.
    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>>;

    /// Installed packages from this source.
    fn installed(&self) -> Result<Vec<Package>>;

    /// Full information about one package (installed or not).
    fn details(&self, id: &str) -> Result<Package>;

    /// Refresh metadata as needed and return pending updates.
    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>>;

    fn install(&self, ids: &[String], sink: Sink) -> Result<()>;

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()>;

    /// Update the given ids, or everything from this source when `ids` is empty.
    fn update(&self, ids: &[String], sink: Sink) -> Result<()>;

    /// Files whose modification time changes whenever this source's
    /// installed items change, by Haul or any other tool.
    fn state_paths(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }

    /// Fingerprint of every installed item, keyed like [`Update::state_key`]
    /// (installed version, deployed commit, file identity). Read locally,
    /// no network. None when it cannot be determined.
    fn installed_states(&self) -> Option<std::collections::HashMap<String, String>> {
        None
    }

    /// Map of package name -> desktop files it ships (installed packages only).
    /// Used to present installed apps nicely when no AppStream data exists.
    fn desktop_files(&self) -> std::collections::HashMap<String, Vec<std::path::PathBuf>> {
        Default::default()
    }
}

/// Simple relevance score used by backends that search locally.
/// Returns `None` when not every query term matches.
pub fn score(query_terms: &[String], name: &str, summary: &str) -> Option<u32> {
    if query_terms.is_empty() {
        return Some(0);
    }
    let name_l = name.to_lowercase();
    let summary_l = summary.to_lowercase();
    let mut total = 0;
    for t in query_terms {
        let s = if name_l == *t {
            100
        } else if name_l.starts_with(t.as_str()) {
            50
        } else if name_l.contains(t.as_str()) {
            30
        } else if summary_l.contains(t.as_str()) {
            10
        } else {
            return None;
        };
        total += s;
    }
    // Prefer shorter names among equal matches ("gimp" before "gimp-help-de").
    Some(total * 100 / (1 + name.len() as u32 / 8))
}

pub fn terms(query: &str) -> Vec<String> {
    query.split_whitespace().map(|s| s.to_lowercase()).collect()
}

/// Validate a package name before passing it to a tool, so a crafted name can
/// never be interpreted as an option.
pub fn valid_pkg_name(name: &str) -> bool {
    !name.is_empty()
        && !name.starts_with('-')
        && name.len() < 256
        && name.chars().all(|c| c.is_ascii_alphanumeric() || "@._+-:/=".contains(c))
}

pub fn check_names(ids: &[String]) -> Result<()> {
    for id in ids {
        anyhow::ensure!(valid_pkg_name(id), "invalid package name: {id:?}");
    }
    Ok(())
}
