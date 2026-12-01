//! XDG autostart for the tray (works on every desktop and without systemd).
//!
//! Packages install `/etc/xdg/autostart/haul-tray.desktop`. A user's choice
//! is stored as `~/.config/autostart/haul-tray.desktop`, which overrides the
//! system entry (`Hidden=true` disables it).

use anyhow::Result;
use std::path::{Path, PathBuf};

pub const SYSTEM_FILE: &str = "/etc/xdg/autostart/haul-tray.desktop";

pub fn autostart_file() -> PathBuf {
    dirs::config_dir().unwrap_or_else(|| PathBuf::from(".config")).join("autostart").join("haul-tray.desktop")
}

/// Command used to start the tray: the installed binary when it is on PATH,
/// otherwise the binary next to the running executable (development builds).
pub fn tray_command() -> String {
    // AppImage: the mount point changes every run, so start through the file.
    if let Some(a) = std::env::var_os("APPIMAGE") {
        return format!("\"{}\" tray", std::path::Path::new(&a).display());
    }
    if crate::exec::has("haul-tray") {
        return "haul-tray".into();
    }
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("haul-tray")))
        .filter(|p| p.is_file())
        .map(|p| format!("\"{}\"", p.display()))
        .unwrap_or_else(|| "haul-tray".into())
}

fn hidden(path: &Path) -> Option<bool> {
    let text = std::fs::read_to_string(path).ok()?;
    Some(text.lines().any(|l| l.trim() == "Hidden=true"))
}

pub fn is_enabled() -> bool {
    match hidden(&autostart_file()) {
        Some(h) => !h,
        None => Path::new(SYSTEM_FILE).exists(),
    }
}

pub fn entry(hidden: bool) -> String {
    format!(
        "[Desktop Entry]\nType=Application\nName=Haul Update Notifier\nComment=Shows available software updates in the system tray\nExec={}\nIcon=haul\nTerminal=false\nCategories=System;\nX-GNOME-Autostart-enabled={}\nX-GNOME-Autostart-Delay=10\nX-KDE-autostart-after=panel\nNoDisplay=true\n{}",
        tray_command(),
        !hidden,
        if hidden { "Hidden=true\n" } else { "" }
    )
}

pub fn set_enabled(enabled: bool) -> Result<()> {
    if enabled == is_enabled() && (enabled || autostart_file().exists() || !Path::new(SYSTEM_FILE).exists()) {
        return Ok(());
    }
    let f = autostart_file();
    std::fs::create_dir_all(f.parent().unwrap())?;
    if enabled && Path::new(SYSTEM_FILE).exists() {
        // The system entry already starts it; drop a user override.
        if f.exists() {
            std::fs::remove_file(&f)?;
        }
    } else if enabled {
        std::fs::write(&f, entry(false))?;
    } else if Path::new(SYSTEM_FILE).exists() {
        std::fs::write(&f, entry(true))?;
    } else if f.exists() {
        std::fs::remove_file(&f)?;
    }
    Ok(())
}
