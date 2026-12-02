//! haul-tray: StatusNotifierItem tray icon that checks for updates every
//! few hours, shows whether updates are available / a reboot is
//! recommended, and opens the GUI.

use haul_core::config::{Config, state_dir};
use haul_core::model::{Source, null_sink};
use haul_core::status::Status;
use haul_core::util::{now_secs, relative_time};
use haul_core::Engine;
use ksni::blocking::TrayMethods;
use ksni::menu::{MenuItem, StandardItem};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant, SystemTime};

enum Cmd {
    CheckNow,
    Quit,
}

struct HaulTray {
    status: Status,
    checking: bool,
    hide_when_current: bool,
    tx: Sender<Cmd>,
    theme_path: String,
}

/// Our icons when installed (or in the source tree), otherwise stock names.
struct Icons {
    available: &'static str,
    current: &'static str,
    reboot: &'static str,
    checking: &'static str,
}

fn icons(theme_path: &str) -> Icons {
    let ours = !theme_path.is_empty() || Path::new("/usr/share/icons/hicolor/scalable/status/haul-updates-available.svg").exists();
    if ours {
        Icons {
            available: "haul-updates-available",
            current: "haul-up-to-date",
            reboot: "haul-reboot-required",
            checking: "haul-checking",
        }
    } else {
        Icons {
            available: "software-update-available",
            current: "update-none",
            reboot: "system-reboot",
            checking: "view-refresh",
        }
    }
}

/// Icon directory for development builds (repo `data/icons`).
fn dev_icon_path() -> String {
    if let Ok(p) = std::env::var("HAUL_ICON_PATH") {
        return p;
    }
    let exe = std::env::current_exe().ok();
    for up in [2, 3] {
        if let Some(root) = exe.as_ref().and_then(|e| e.ancestors().nth(up)) {
            let p = root.join("data/icons");
            if p.join("hicolor").exists() && !Path::new("/usr/share/icons/hicolor/scalable/status/haul-up-to-date.svg").exists() {
                return p.display().to_string();
            }
        }
    }
    String::new()
}

fn haul_binary() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|e| e.parent().map(|d| d.join("haul")))
        .filter(|p| p.is_file())
        .unwrap_or_else(|| PathBuf::from("haul"))
}

fn open_gui(page: Option<&str>) {
    let mut c = Command::new(haul_binary());
    if let Some(p) = page {
        c.args(["--page", p]);
    }
    if let Err(e) = c.spawn() {
        log::error!("could not start haul: {e}");
    }
}

fn summary(st: &Status) -> String {
    let n = st.updates.len();
    if n == 0 {
        return "Your system is up to date".into();
    }
    let parts: Vec<String> = Source::ALL
        .iter()
        .filter_map(|s| {
            let c = st.count(*s);
            (c > 0).then(|| format!("{c} {}", s.label()))
        })
        .collect();
    format!("{n} update{} available ({})", if n == 1 { "" } else { "s" }, parts.join(", "))
}

impl ksni::Tray for HaulTray {
    fn id(&self) -> String {
        "haul-tray".into()
    }

    fn title(&self) -> String {
        "Haul updates".into()
    }

    fn category(&self) -> ksni::Category {
        ksni::Category::SystemServices
    }

    fn icon_theme_path(&self) -> String {
        self.theme_path.clone()
    }

    fn icon_name(&self) -> String {
        let i = icons(&self.theme_path);
        if self.checking {
            i.checking
        } else if self.status.reboot_required.is_some() {
            i.reboot
        } else if !self.status.updates.is_empty() {
            i.available
        } else {
            i.current
        }
        .into()
    }

    fn status(&self) -> ksni::Status {
        let idle = self.status.updates.is_empty() && self.status.reboot_required.is_none() && !self.checking;
        if idle && self.hide_when_current { ksni::Status::Passive } else { ksni::Status::Active }
    }

    fn tool_tip(&self) -> ksni::ToolTip {
        let mut desc = if self.checking { "Checking for updates…".to_string() } else { summary(&self.status) };
        if let Some(r) = &self.status.reboot_required {
            desc.push_str(&format!("\nRestart recommended: {r}"));
        }
        desc.push_str(&format!("\nLast checked {}", relative_time(self.status.checked_at)));
        ksni::ToolTip { title: "Haul".into(), description: desc, icon_name: self.icon_name(), icon_pixmap: vec![] }
    }

    /// Left click: open Haul on Explore, or on Updates when updates are known.
    fn activate(&mut self, _x: i32, _y: i32) {
        open_gui(if self.status.updates.is_empty() { None } else { Some("updates") });
    }

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let headline = if self.checking { "Checking for updates…".to_string() } else { summary(&self.status) };
        let mut items: Vec<MenuItem<Self>> = vec![
            StandardItem { label: headline, enabled: false, ..Default::default() }.into(),
        ];
        if let Some(r) = &self.status.reboot_required {
            items.push(
                StandardItem {
                    label: format!("Restart recommended — {r}"),
                    enabled: false,
                    icon_name: "system-reboot".into(),
                    ..Default::default()
                }
                .into(),
            );
        }
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Show Updates".into(),
                icon_name: "system-software-update".into(),
                activate: Box::new(|_| open_gui(Some("updates"))),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Check Now".into(),
                icon_name: "view-refresh".into(),
                enabled: !self.checking,
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Cmd::CheckNow);
                }),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Open Haul".into(),
                icon_name: "haul".into(),
                activate: Box::new(|_| open_gui(None)),
                ..Default::default()
            }
            .into(),
        );
        items.push(
            StandardItem {
                label: "Settings".into(),
                icon_name: "configure".into(),
                activate: Box::new(|_| open_gui(Some("settings"))),
                ..Default::default()
            }
            .into(),
        );
        items.push(MenuItem::Separator);
        items.push(
            StandardItem {
                label: "Quit".into(),
                icon_name: "application-exit".into(),
                activate: Box::new(|t: &mut Self| {
                    let _ = t.tx.send(Cmd::Quit);
                }),
                ..Default::default()
            }
            .into(),
        );
        items
    }
}

fn notify_updates(st: &Status) {
    let body = summary(st);
    std::thread::spawn(move || {
        let n = notify_rust::Notification::new()
            .appname("Haul")
            .summary("Software updates available")
            .body(&body)
            .icon("system-software-update")
            .action("default", "Show Updates")
            .action("show", "Show Updates")
            .timeout(notify_rust::Timeout::Milliseconds(15_000))
            .show();
        if let Ok(handle) = n {
            handle.wait_for_action(|a| {
                if a == "default" || a == "show" {
                    open_gui(Some("updates"));
                }
            });
        }
    });
}

fn notify_reboot(reason: &str) {
    let body = format!("{reason}. Restart your computer to finish applying updates.");
    std::thread::spawn(move || {
        let _ = notify_rust::Notification::new()
            .appname("Haul")
            .summary("Restart recommended")
            .body(&body)
            .icon("system-reboot")
            .timeout(notify_rust::Timeout::Milliseconds(20_000))
            .show();
    });
}

fn mtime(p: &Path) -> Option<SystemTime> {
    std::fs::metadata(p).and_then(|m| m.modified()).ok()
}

/// Keep a single tray per user.
fn single_instance() -> Option<std::fs::File> {
    let dir = state_dir();
    let _ = std::fs::create_dir_all(&dir);
    let f = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(dir.join("tray.lock")).ok()?;
    f.try_lock().ok()?;
    Some(f)
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();
    let Some(_lock) = single_instance() else {
        log::info!("haul-tray is already running");
        return;
    };

    let mut cfg = Config::load();
    let engine = Engine::new(cfg.clone());
    let (tx, rx) = mpsc::channel();
    let tray = HaulTray {
        status: Status::load(),
        checking: false,
        hide_when_current: cfg.tray.hide_when_up_to_date,
        tx: tx.clone(),
        theme_path: dev_icon_path(),
    };
    // At login the panel may not be up yet: keep running and register as
    // soon as a StatusNotifierWatcher appears.
    let handle = match tray.assume_sni_available(true).spawn() {
        Ok(h) => h,
        Err(e) => {
            log::error!("could not create the tray icon: {e}");
            std::process::exit(1);
        }
    };

    let started = Instant::now();
    // Unix time this session's tray started: the saved status survives
    // reboots, so one check per session is due even when the last one is
    // more recent than the interval. A check by the app counts too.
    let session_start = now_secs();
    let mut last_fingerprint = Status::load().fingerprint();
    let mut last_reboot = Status::load().reboot_required;
    let mut status_mtime = mtime(&Status::path());
    let mut cfg_mtime = mtime(&Config::path());
    // A "Check now" click waiting for the status lock (another Haul process
    // is checking or changing software): Unix time of the click.
    let mut check_requested: Option<i64> = None;
    // Empty at first, so items updated while the tray was not running
    // (e.g. before a reboot) are dropped from the status right away.
    let mut installed_stamp: Vec<(PathBuf, Option<SystemTime>)> = Vec::new();
    let mut shown_checking = false;
    let mut ticks: u32 = 0;

    loop {
        // Installed items changed (by Haul, a terminal, Gear Lever, ...) for
        // any source: drop updates that are no longer pending, without
        // waiting for the next check. When the status is locked, the stamp
        // is not taken, so this runs again on the next tick.
        let stamp: Vec<(PathBuf, Option<SystemTime>)> =
            engine.state_paths().into_iter().map(|p| { let m = mtime(&p); (p, m) }).collect();
        if stamp != installed_stamp {
            match engine.prune_applied_updates() {
                Some(changed) => {
                    installed_stamp = stamp;
                    if changed {
                        log::info!("dropped updates that are no longer pending");
                    }
                }
                None => log::debug!("status busy; pruning later"),
            }
        }
        // Settings changed in the app.
        if mtime(&Config::path()) != cfg_mtime {
            cfg_mtime = mtime(&Config::path());
            cfg = Config::load();
            let _ = engine.set_config_in_memory(cfg.clone());
            let hide = cfg.tray.hide_when_up_to_date;
            handle.update(|t| t.hide_when_current = hide);
        }
        // Status changed by the app, the CLI or the pruning above.
        if mtime(&Status::path()) != status_mtime {
            status_mtime = mtime(&Status::path());
            let st = Status::load();
            last_fingerprint = st.fingerprint();
            last_reboot = st.reboot_required.clone();
            handle.update(|t| t.status = st);
        }

        let st = Status::load();
        // Show "checking" while the app (or CLI) runs a check, too.
        let others_checking = st.checking();
        if others_checking != shown_checking {
            shown_checking = others_checking;
            handle.update(|t| t.checking = others_checking);
        }

        let interval = (cfg.updates.check_interval_hours.max(0.25) * 3600.0) as i64;
        let warmed_up = started.elapsed() >= Duration::from_secs(cfg.updates.startup_delay_minutes as u64 * 60);
        let due = check_due(cfg.updates.check_automatically, warmed_up, st.checked_at, session_start, now_secs(), interval);
        // A click is satisfied by any check that finished after it.
        if let Some(t) = check_requested
            && st.checked_at >= t
        {
            check_requested = None;
        }

        if (check_requested.is_some() || due) && !others_checking {
            handle.update(|t| t.checking = true);
            log::info!("checking for updates");
            match engine.try_check_updates(null_sink()) {
                None => {
                    // Another operation started meanwhile; it publishes its
                    // own result and the check is retried after it.
                    log::debug!("status busy; checking later");
                    handle.update(|t| t.checking = false);
                }
                Some(report) => {
                    check_requested = None;
                    let st = Status::load();
                    status_mtime = mtime(&Status::path());
                    let fp = st.fingerprint();
                    let changed = fp != last_fingerprint;
                    if cfg.updates.notify && !report.updates.is_empty() && (changed || !cfg.updates.notify_only_on_change) {
                        notify_updates(&st);
                    }
                    if cfg.updates.reboot_notifications
                        && let Some(r) = &st.reboot_required
                        && last_reboot.as_ref() != Some(r)
                    {
                        notify_reboot(r);
                    }
                    last_fingerprint = fp;
                    last_reboot = st.reboot_required.clone();
                    shown_checking = false;
                    handle.update(|t| {
                        t.checking = false;
                        t.status = st;
                    });
                }
            }
        }

        // Short tick: changes made elsewhere show within a couple of seconds.
        // Everything above is cheap (file timestamps) unless something changed.
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Cmd::CheckNow) => check_requested = Some(now_secs()),
            Ok(Cmd::Quit) => break,
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        // Refresh the "last checked" tooltip text now and then.
        ticks = ticks.wrapping_add(1);
        if ticks.is_multiple_of(30) {
            handle.update(|_| {});
        }
    }
    handle.shutdown().wait();
}

/// Whether the automatic check is due. `checked_at` is when the last check
/// (by anyone) finished, `session_start` when this tray started.
fn check_due(automatic: bool, warmed_up: bool, checked_at: i64, session_start: i64, now: i64, interval: i64) -> bool {
    automatic
        && warmed_up
        && (checked_at < session_start // not yet checked this session (status survives reboots)
            || now - checked_at >= interval
            || checked_at > now) // clock went backwards: don't wait for it to catch up
}

#[cfg(test)]
mod tests {
    use super::check_due;
    const H: i64 = 3600;

    #[test]
    fn first_check_of_a_session_is_due_even_if_recent() {
        // Checked 10 minutes before this login.
        assert!(check_due(true, true, 1000 - 600, 1000, 1200, 6 * H));
    }

    #[test]
    fn a_check_by_the_app_this_session_counts() {
        assert!(!check_due(true, true, 1100, 1000, 1200, 6 * H));
    }

    #[test]
    fn due_again_after_the_interval() {
        assert!(!check_due(true, true, 2000, 1000, 2000 + 6 * H - 1, 6 * H));
        assert!(check_due(true, true, 2000, 1000, 2000 + 6 * H, 6 * H));
    }

    #[test]
    fn waits_for_the_startup_delay_and_respects_the_setting() {
        assert!(!check_due(true, false, 0, 1000, 1200, 6 * H));
        assert!(!check_due(false, true, 0, 1000, 99 * H, 6 * H));
    }

    #[test]
    fn never_checked_is_due() {
        assert!(check_due(true, true, 0, 1000, 1200, 6 * H));
    }

    #[test]
    fn clock_going_backwards_does_not_stall_checks() {
        // Last check stamped "in the future" (clock was ahead, then corrected).
        assert!(check_due(true, true, 50 * H, 10, 20 * H, 6 * H));
    }
}
