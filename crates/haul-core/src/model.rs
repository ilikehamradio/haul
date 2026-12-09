//! Data types shared by every backend and front-end.

use serde::{Deserialize, Serialize};
use std::fmt;

/// Where a package comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, PartialOrd, Ord, Default)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    /// The distribution's native package manager (pacman, apt, dnf, zypper).
    #[default]
    Native,
    /// Arch User Repository, built with paru.
    Aur,
    Flatpak,
    AppImage,
}

impl Source {
    pub const ALL: [Source; 4] = [Source::Native, Source::Aur, Source::Flatpak, Source::AppImage];

    pub fn as_str(self) -> &'static str {
        match self {
            Source::Native => "native",
            Source::Aur => "aur",
            Source::Flatpak => "flatpak",
            Source::AppImage => "appimage",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Some(match s {
            "native" => Source::Native,
            "aur" => Source::Aur,
            "flatpak" => Source::Flatpak,
            "appimage" => Source::AppImage,
            _ => return None,
        })
    }

    /// Human readable label. `native_label` comes from the active distro
    /// backend ("System package", "Repository", ...).
    pub fn label(self) -> &'static str {
        match self {
            Source::Native => "System package",
            Source::Aur => "AUR",
            Source::Flatpak => "Flatpak",
            Source::AppImage => "AppImage",
        }
    }
}

impl fmt::Display for Source {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.label())
    }
}

/// A reference to an icon that a front-end can render.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(tag = "kind", content = "value", rename_all = "lowercase")]
pub enum Icon {
    #[default]
    None,
    /// Icon-theme name (e.g. "firefox").
    Themed(String),
    /// Absolute path to an image on disk.
    File(String),
    /// Remote image.
    Remote(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct Screenshot {
    /// Medium sized image suitable for a carousel.
    pub url: String,
    /// Full size image, when known.
    pub full: Option<String>,
    pub caption: Option<String>,
}

/// One installable or installed thing, from any source.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Package {
    pub source: Source,
    /// Identifier understood by the backend: pacman/apt/rpm name, flatpak
    /// app id, AppImage registry id.
    pub id: String,
    /// Display name (AppStream name when known, otherwise `id`).
    pub name: String,
    pub summary: String,
    /// Plain-text long description (paragraphs separated by blank lines).
    pub description: String,
    /// Available version (for a remote package) or installed version.
    pub version: String,
    pub installed_version: Option<String>,
    /// Repository / remote / origin, e.g. "world", "flathub", "AUR".
    pub origin: String,
    pub icon: Icon,
    pub homepage: Option<String>,
    pub license: Option<String>,
    pub developer: Option<String>,
    /// Installed size in bytes (or best-known size).
    pub installed_size: Option<u64>,
    /// Download size in bytes.
    pub download_size: Option<u64>,
    pub categories: Vec<String>,
    pub screenshots: Vec<Screenshot>,
    /// AppStream component id, used to merge the same app across sources.
    pub appstream_id: Option<String>,
    /// True when this is a graphical application (AppStream desktop-application).
    pub is_app: bool,
    /// Installed explicitly (vs. as a dependency).
    pub explicit: bool,
    /// The same application from other sources (filled by the engine).
    pub alternatives: Vec<PackageRef>,
    /// Extra backend specific key/value rows for the details page
    /// (AUR votes, maintainer, flatpak branch, AppImage path, ...).
    pub extra: Vec<(String, String)>,
}

impl Package {
    pub fn new(source: Source, id: impl Into<String>) -> Self {
        let id = id.into();
        Package {
            source,
            name: id.clone(),
            id,
            summary: String::new(),
            description: String::new(),
            version: String::new(),
            installed_version: None,
            origin: String::new(),
            icon: Icon::None,
            homepage: None,
            license: None,
            developer: None,
            installed_size: None,
            download_size: None,
            categories: Vec::new(),
            screenshots: Vec::new(),
            appstream_id: None,
            is_app: false,
            explicit: true,
            alternatives: Vec::new(),
            extra: Vec::new(),
        }
    }

    pub fn is_installed(&self) -> bool {
        self.installed_version.is_some()
    }

    /// Stable key that uniquely identifies the package across the app.
    pub fn key(&self) -> String {
        format!("{}:{}", self.source.as_str(), self.id)
    }
}

/// Pointer to the same app in another source.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageRef {
    pub source: Source,
    pub id: String,
    pub origin: String,
    pub installed: bool,
}

/// A pending update.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Update {
    pub source: Source,
    pub id: String,
    pub name: String,
    pub current_version: String,
    pub new_version: String,
    pub origin: String,
    pub download_size: Option<u64>,
    pub icon: Icon,
    /// Updating this package typically requires a reboot (kernel, init, libc...).
    pub needs_reboot: bool,
    /// Key of the installed item this update applies to, when `id` alone is
    /// not unique (a Flatpak ref installed per installation and branch).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub state_key: String,
    /// Fingerprint of the installed item when the check ran (see
    /// [`crate::backend::Backend::installed_states`]). When it changes, the
    /// update was applied (or the item removed) and is no longer pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installed_state: Option<String>,
    /// Why this update cannot be applied right now (the repository is in
    /// the middle of a rebuild, or it depends on an update the user
    /// skipped). Updating the source leaves it out; it stays listed until a
    /// later check finds it installable.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub held_back: Option<String>,
}

impl Update {
    pub fn state_key(&self) -> &str {
        if self.state_key.is_empty() { &self.id } else { &self.state_key }
    }

    pub fn is_held(&self) -> bool {
        self.held_back.is_some()
    }
}

/// What a transaction should do.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum Action {
    Install,
    Remove,
    /// Update the listed ids, or everything for this source when the list is empty.
    Update,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Transaction {
    pub source: Source,
    pub action: Action,
    pub ids: Vec<String>,
}

/// Progress events streamed from long-running operations.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum Event {
    /// A line of output from the underlying tool.
    Log(String),
    /// High level status text, optionally with a 0.0-1.0 fraction.
    Status { text: String, fraction: Option<f64> },
    /// Progress of one source in an operation that updates several sources
    /// at once ("Update All"), so front-ends can show a row per source.
    Source { source: Source, state: SourceState },
}

/// State of one source during a multi-source operation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum SourceState {
    /// Will run once the sources it depends on are done.
    Waiting(String),
    Running { text: String, fraction: Option<f64> },
    Done,
    Failed(String),
    /// Nothing to do for this source.
    Skipped,
}

/// Callback used to report progress. Must be cheap; front-ends forward it to
/// their main loop.
pub type Sink<'a> = &'a (dyn Fn(Event) + Send + Sync);

/// A sink that drops everything.
pub fn null_sink() -> &'static (dyn Fn(Event) + Send + Sync) {
    &|_| {}
}

pub fn human_size(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = bytes as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{bytes} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}
