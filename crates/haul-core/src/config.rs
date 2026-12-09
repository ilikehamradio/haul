//! User configuration, stored as TOML in `$XDG_CONFIG_HOME/haul/config.toml`.

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Toolkit {
    /// Pick from `XDG_CURRENT_DESKTOP`.
    #[default]
    Auto,
    Gtk,
    Qt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum FlatpakScope {
    #[default]
    System,
    User,
}

/// Which source a front-end should pre-select when an app exists in several.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PreferredSource {
    #[default]
    Native,
    Flatpak,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct GeneralConfig {
    pub toolkit: Toolkit,
    pub color_scheme: ColorScheme,
    /// Show only graphical applications in browse/search by default.
    pub apps_only: bool,
    pub preferred_source: PreferredSource,
    /// Load screenshots from the network on the details page.
    pub load_screenshots: bool,
    /// Max search results per source.
    pub max_results: usize,
}

impl Default for GeneralConfig {
    fn default() -> Self {
        Self {
            toolkit: Toolkit::Auto,
            color_scheme: ColorScheme::System,
            apps_only: true,
            preferred_source: PreferredSource::Native,
            load_screenshots: true,
            max_results: 300,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct UpdatesConfig {
    /// Run periodic update checks from the tray.
    pub check_automatically: bool,
    /// Hours between checks.
    pub check_interval_hours: f64,
    /// No longer used: the tray checks as soon as it starts. Kept so
    /// existing config files still load.
    pub startup_delay_minutes: u32,
    /// Show a desktop notification when new updates appear.
    pub notify: bool,
    /// Notify only when the set of updates changes (not on every check).
    pub notify_only_on_change: bool,
    /// Tell the user when a reboot is recommended.
    pub reboot_notifications: bool,
    /// Packages whose update means a reboot is recommended (glob-ish: a
    /// trailing `*` matches any suffix).
    pub reboot_packages: Vec<String>,
    /// Include Flatpak updates in checks.
    pub check_flatpak: bool,
    /// Include AUR updates in checks.
    pub check_aur: bool,
    /// Include AppImage updates in checks (network heavy).
    pub check_appimage: bool,
    /// Ask GitHub whether a newer Haul build is available.
    pub check_haul: bool,
    /// Also check AUR -git/-svn devel packages via `paru -Qua --devel`.
    pub check_aur_devel: bool,
    /// Remove unused flatpak runtimes after updating.
    pub flatpak_remove_unused: bool,
    /// openSUSE: use `zypper dup` instead of `zypper update` (Tumbleweed).
    pub zypper_dist_upgrade: bool,
    /// Updates the user removed from the updates list. Each one is hidden
    /// and left out of updates until a different version is offered.
    pub skipped: Vec<SkippedUpdate>,
}

/// One update the user chose to skip.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SkippedUpdate {
    pub source: crate::model::Source,
    /// [`crate::model::Update::state_key`] of the skipped update.
    pub key: String,
    /// The skipped version; a newer one shows up again.
    pub version: String,
}

impl SkippedUpdate {
    pub fn of(u: &crate::model::Update) -> Self {
        SkippedUpdate { source: u.source, key: u.state_key().to_string(), version: u.new_version.clone() }
    }

    pub fn matches(&self, u: &crate::model::Update) -> bool {
        self.source == u.source && self.key == u.state_key() && self.version == u.new_version
    }
}

impl UpdatesConfig {
    pub fn is_skipped(&self, u: &crate::model::Update) -> bool {
        self.skipped.iter().any(|s| s.matches(u))
    }
}

impl Default for UpdatesConfig {
    fn default() -> Self {
        Self {
            check_automatically: true,
            check_interval_hours: 6.0,
            startup_delay_minutes: 2,
            notify: true,
            notify_only_on_change: true,
            reboot_notifications: true,
            reboot_packages: crate::reboot::DEFAULT_REBOOT_PACKAGES
                .iter()
                .map(|s| s.to_string())
                .collect(),
            check_flatpak: true,
            check_aur: true,
            check_appimage: true,
            check_haul: true,
            check_aur_devel: false,
            flatpak_remove_unused: true,
            zypper_dist_upgrade: false,
            skipped: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TrayConfig {
    /// Start the tray icon when logging in.
    pub autostart: bool,
    /// Hide the tray icon while the system is up to date.
    pub hide_when_up_to_date: bool,
}

impl Default for TrayConfig {
    fn default() -> Self {
        Self { autostart: true, hide_when_up_to_date: false }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct NativeConfig {
    /// pacman: remove with `-Rns` (dependencies + config backups) instead of `-R`.
    /// pacman: install with `-Syu` so new packages never cause a partial upgrade.
    pub sysupgrade_on_install: bool,
    pub remove_recursive: bool,
    /// apt/dnf: autoremove after removal.
    pub autoremove: bool,
    /// pacman: number of package versions `paccache`-style cleaning keeps.
    pub cache_keep_versions: u32,
}

impl Default for NativeConfig {
    fn default() -> Self {
        Self { sysupgrade_on_install: true, remove_recursive: true, autoremove: true, cache_keep_versions: 3 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AurConfig {
    pub enabled: bool,
    /// Show the PKGBUILD for review before building.
    pub review_pkgbuild: bool,
    /// Extra flags appended to every paru invocation.
    pub paru_flags: Vec<String>,
    /// Program paru uses to elevate (pkexec works without a terminal).
    pub sudo_program: String,
}

impl Default for AurConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            review_pkgbuild: true,
            paru_flags: Vec::new(),
            sudo_program: "pkexec".into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FlatpakConfig {
    pub enabled: bool,
    pub default_scope: FlatpakScope,
    /// Remote used for installs found through AppStream.
    pub default_remote: String,
}

impl Default for FlatpakConfig {
    fn default() -> Self {
        Self { enabled: true, default_scope: FlatpakScope::System, default_remote: "flathub".into() }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppImageConfig {
    pub enabled: bool,
    /// Where integrated AppImages are kept.
    pub directory: PathBuf,
    /// Move the file into `directory` (true) or copy it (false).
    pub move_on_install: bool,
    /// Use Gear Lever's configured AppImage folder (default ~/AppImages)
    /// instead of `directory`, so both tools share one place.
    pub follow_gearlever_folder: bool,
    /// Allow running the AppImage itself with `--appimage-extract` when
    /// `unsquashfs` cannot read it. Runs untrusted code, so off by default.
    pub allow_self_extract: bool,
}

impl Default for AppImageConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            directory: dirs::home_dir().unwrap_or_else(|| PathBuf::from("/tmp")).join("AppImages"),
            move_on_install: true,
            follow_gearlever_folder: true,
            allow_self_extract: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub general: GeneralConfig,
    pub updates: UpdatesConfig,
    pub tray: TrayConfig,
    pub native: NativeConfig,
    pub aur: AurConfig,
    pub flatpak: FlatpakConfig,
    pub appimage: AppImageConfig,
}

impl Config {
    pub fn path() -> PathBuf {
        config_dir().join("config.toml")
    }

    /// Load the config, falling back to defaults when it is missing or broken.
    pub fn load() -> Config {
        match Self::try_load() {
            Ok(c) => c,
            Err(e) => {
                log::warn!("using default configuration: {e:#}");
                Config::default()
            }
        }
    }

    pub fn try_load() -> Result<Config> {
        let path = Self::path();
        if !path.exists() {
            return Ok(Config::default());
        }
        let text = std::fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))?;
        toml::from_str(&text).with_context(|| format!("parsing {}", path.display()))
    }

    pub fn save(&self) -> Result<()> {
        let path = Self::path();
        std::fs::create_dir_all(path.parent().unwrap())?;
        let text = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, &path)?;
        Ok(())
    }
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config")).join("haul")
}

pub fn cache_dir() -> PathBuf {
    dirs::cache_dir().unwrap_or_else(|| PathBuf::from(".cache")).join("haul")
}

pub fn state_dir() -> PathBuf {
    dirs::state_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from(".local/state"))
        .join("haul")
}

pub fn data_dir() -> PathBuf {
    dirs::data_local_dir().unwrap_or_else(|| PathBuf::from(".local/share")).join("haul")
}
