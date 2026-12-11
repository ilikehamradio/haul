//! XDG autostart for the tray (works on every desktop and without systemd).
//!
//! Packages install `/etc/xdg/autostart/haul-tray.desktop`. A user's choice
//! is stored as `~/.config/autostart/haul-tray.desktop`, which overrides the
//! system entry (`Hidden=true` disables it). AppImages have no system entry:
//! they create the user one on their first run (see [`ensure_tray`]).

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

/// Start the tray in this session, detached. It refuses to run twice, so
/// this is harmless when one is already running.
pub fn start_tray() {
    use std::os::unix::process::CommandExt;
    use std::process::{Command, Stdio};
    let mut c = if let Some(a) = std::env::var_os("APPIMAGE") {
        let mut c = Command::new(a);
        c.arg("tray");
        c
    } else {
        Command::new(tray_command().trim_matches('"'))
    };
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).process_group(0);
    match c.spawn() {
        // Reap it if it exits while we run (e.g. another tray is running).
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(e) => log::warn!("could not start the tray: {e}"),
    }
}

/// Opening Haul brings up the tray when autostart is on: after installing
/// a package the autostart entry only applies from the next login. An
/// AppImage has no system entry, so the first run sets up the user's own
/// (and repoints it when the AppImage was moved).
pub fn ensure_tray(cfg: &crate::Config) {
    // Screenshot runs (scripts/snapshot.sh) use a throwaway session.
    if std::env::var_os("HAUL_SNAPSHOT").is_some() || !cfg.tray.autostart {
        return;
    }
    if std::env::var_os("APPIMAGE").is_some() && !Path::new(SYSTEM_FILE).exists() && hidden(&autostart_file()) != Some(true)
        && let Err(e) = set_enabled(true)
    {
        log::warn!("could not set up the tray autostart: {e}");
    }
    if is_enabled() {
        start_tray();
    }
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

/// Turning it off always leaves a `Hidden=true` entry (rather than no
/// file), so an AppImage does not set autostart up again on its next run.
pub fn set_enabled(enabled: bool) -> Result<()> {
    let f = autostart_file();
    if enabled && Path::new(SYSTEM_FILE).exists() {
        // The system entry already starts it; drop a user override.
        if f.exists() {
            std::fs::remove_file(&f)?;
        }
        return Ok(());
    }
    let want = entry(!enabled);
    if std::fs::read_to_string(&f).ok().as_deref() != Some(want.as_str()) {
        std::fs::create_dir_all(f.parent().unwrap())?;
        std::fs::write(&f, want)?;
    }
    Ok(())
}
