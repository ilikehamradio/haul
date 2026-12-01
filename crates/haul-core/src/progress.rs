//! Turns package-tool output into per-package status ("Updating ada (12 of 91)").
//!
//! Every backend streams its tool's output as [`Event::Log`] lines. The
//! engine passes those lines through [`Progress`], which recognises the
//! per-package lines of pacman (also run by paru), makepkg, flatpak, apt,
//! dnf and zypper and emits a matching [`Event::Status`], so the progress
//! dialog names the package being processed whatever the source.

use crate::model::{Action, Event};
use regex::Regex;
use std::sync::{LazyLock, Mutex};

pub struct Progress {
    action: Action,
    state: Mutex<State>,
}

struct State {
    /// Packages in the current transaction, when known.
    total: Option<usize>,
    /// Packages processed so far in the current transaction.
    done: usize,
}

macro_rules! re {
    ($name:ident, $pat:expr) => {
        static $name: LazyLock<Regex> = LazyLock::new(|| Regex::new($pat).unwrap());
    };
}

// pacman (non-tty output, also run by paru)
re!(PACMAN_TOTAL, r"^Packages? \((\d+)\)");
re!(PACMAN_OP, r"^(installing|upgrading|reinstalling|downgrading|removing) (\S+)\.\.\.$");
re!(PACMAN_DL, r"^(\S+) downloading\.\.\.$");
// makepkg (paru builds)
re!(MAKEPKG, r"^==> Making package: (\S+) ");
// flatpak --noninteractive
re!(FLATPAK_OP, r"^(Installing|Updating|Uninstalling) (?:app|runtime)/([^/\s]+)/");
// apt with APT::Status-Fd=1 (as the helper runs it):
// "pmstatus:nano:29.4118:Unpacking nano (amd64)", "dlstatus:2:18.4:Retrieving file 2 of 4"
re!(APT_PM, r"^pmstatus:([^:]+):([\d.]+):(.+?)(?: \([^)]*\))?$");
re!(APT_DL, r"^dlstatus:\d+:([\d.]+):Retrieving file (\d+) of (\d+)");
// dnf5 (names are cut to fit when not on a terminal):
// "[ 3/63] Upgrading libzstd-0:1.6.0-1.fc4 100% | ...", download: "[ 2/31] curl-0:8.21.0-9.fc45.x86_64  100% | ..."
re!(DNF5_OP, r"^\[\s*(\d+)/(\d+)\] (Upgrading|Installing|Reinstalling|Downgrading|Removing) (\S+)");
re!(DNF5_DL, r"^\[\s*(\d+)/(\d+)\] (\S+?)-\d+:\S*\s");
// dnf4: "  Upgrading        : glibc-2.39-5.fc40.x86_64     3/12"
re!(DNF4_OP, r"^(Upgrading|Installing|Reinstalling|Downgrading|Erasing)\s*: (\S+)\s+(\d+)/(\d+)$");
// zypper: "( 3/12) Installing: vim-9.1.0-1.1.x86_64 [..done]",
// "Retrieving: nano-9.3-1.1.x86_64 (openSUSE-Tumbleweed-Oss) (5/5), 343.1 KiB"
re!(ZYPPER_OP, r"^\(\s*(\d+)/\s*(\d+)\) (Installing|Removing): (\S+)");
re!(ZYPPER_DL, r"^Retrieving: (\S+) \(.*\) \(\s*(\d+)/\s*(\d+)\)");

fn verb(word: &str) -> &'static str {
    match word.to_ascii_lowercase().as_str() {
        "upgrading" | "updating" => "Updating",
        "installing" => "Installing",
        "reinstalling" => "Reinstalling",
        "downgrading" => "Downgrading",
        _ => "Removing",
    }
}

/// dnf5 "name-epoch:ver..." (possibly cut short) -> "name".
fn dnf5_name(s: &str) -> &str {
    static EPOCH: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"-\d+:").unwrap());
    match EPOCH.find(s) {
        Some(m) => &s[..m.start()],
        None => s, // cut before the version: the (partial) name is all there is
    }
}

/// "name-ver-rel.arch" -> "name".
fn rpm_name(nevra: &str) -> &str {
    let mut parts = nevra.rsplitn(3, '-');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(_), Some(name)) => name,
        _ => nevra,
    }
}

/// "name-ver-rel-arch" (a pacman package file) -> Some("name").
fn pacman_file_name(file: &str) -> Option<&str> {
    let mut parts = file.rsplitn(4, '-');
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(_), Some(_), Some(_), Some(name)) => Some(name),
        _ => None,
    }
}

impl Progress {
    /// `expected`: how many packages the transaction is expected to touch
    /// (0 when unknown); replaced by the tool's own count when it prints one.
    pub fn new(action: Action, expected: usize) -> Self {
        Progress { action, state: Mutex::new(State { total: (expected > 0).then_some(expected), done: 0 }) }
    }

    /// zypper and dnf say "Installing" for new dependencies during an update
    /// too (zypper even for upgrades); call those updates.
    fn rpm_verb(&self, word: &str) -> &'static str {
        match (verb(word), &self.action) {
            ("Installing", Action::Update) => "Updating",
            (v, _) => v,
        }
    }

    fn status(text: String, fraction: Option<f64>) -> Option<Event> {
        Some(Event::Status { text, fraction })
    }

    /// Next package in a transaction whose size the tool may not state.
    fn step(&self, verb: &str, name: &str) -> Option<Event> {
        let mut s = self.state.lock().unwrap();
        s.done += 1;
        match s.total {
            Some(t) if t >= s.done => {
                Self::status(format!("{verb} {name} ({} of {t})", s.done), Some((s.done - 1) as f64 / t as f64))
            }
            _ => Self::status(format!("{verb} {name}"), None),
        }
    }

    /// Next package where the tool states its position.
    fn counted(verb: &str, name: &str, i: usize, n: usize) -> Option<Event> {
        let f = if n > 0 { Some((i.saturating_sub(1)) as f64 / n as f64) } else { None };
        Self::status(format!("{verb} {name} ({i} of {n})"), f)
    }

    fn new_transaction(&self, total: usize) {
        let mut s = self.state.lock().unwrap();
        s.total = (total > 0).then_some(total);
        s.done = 0;
    }

    /// The status a line of tool output stands for, if any.
    pub fn line(&self, raw: &str) -> Option<Event> {
        let line = raw.trim();
        if line.is_empty() {
            return None;
        }
        if let Some(c) = PACMAN_TOTAL.captures(line) {
            self.new_transaction(c[1].parse().unwrap_or(0));
            return None;
        }
        if let Some(c) = PACMAN_OP.captures(line) {
            return self.step(verb(&c[1]), &c[2]);
        }
        if let Some(c) = PACMAN_DL.captures(line) {
            return match pacman_file_name(&c[1]) {
                Some(name) => Self::status(format!("Downloading {name}"), None),
                None => Self::status("Refreshing package databases".into(), None),
            };
        }
        match line {
            ":: Synchronizing package databases..." => return Self::status("Refreshing package databases".into(), None),
            ":: Running post-transaction hooks..." => return Self::status("Finishing up".into(), None),
            _ => {}
        }
        if let Some(c) = MAKEPKG.captures(line) {
            return Self::status(format!("Building {}", &c[1]), None);
        }
        if let Some(c) = FLATPAK_OP.captures(line) {
            return self.step(verb(&c[1]), &c[2]);
        }
        if let Some(c) = APT_PM.captures(line) {
            if &c[1] == "dpkg-exec" {
                return None;
            }
            let pct: f64 = c[2].parse().unwrap_or(0.0);
            return Self::status(c[3].to_string(), Some(pct / 100.0));
        }
        if let Some(c) = APT_DL.captures(line) {
            let pct: f64 = c[1].parse().unwrap_or(0.0);
            return Self::status(format!("Downloading packages ({} of {})", &c[2], &c[3]), Some(pct / 100.0));
        }
        if let Some(c) = DNF5_OP.captures(line) {
            return Self::counted(self.rpm_verb(&c[3]), dnf5_name(&c[4]), c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0));
        }
        if let Some(c) = DNF5_DL.captures(line) {
            return Self::counted("Downloading", &c[3], c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0));
        }
        if let Some(c) = DNF4_OP.captures(line) {
            return Self::counted(self.rpm_verb(&c[1]), rpm_name(&c[2]), c[3].parse().unwrap_or(0), c[4].parse().unwrap_or(0));
        }
        if let Some(c) = ZYPPER_OP.captures(line) {
            return Self::counted(self.rpm_verb(&c[3]), rpm_name(&c[4]), c[1].parse().unwrap_or(0), c[2].parse().unwrap_or(0));
        }
        if let Some(c) = ZYPPER_DL.captures(line) {
            return Self::counted("Downloading", rpm_name(&c[1]), c[2].parse().unwrap_or(0), c[3].parse().unwrap_or(0));
        }
        if line.starts_with("Retrieving repository '") {
            return Self::status("Refreshing repositories".into(), None);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(p: &Progress, l: &str) -> Option<String> {
        match p.line(l) {
            Some(Event::Status { text, .. }) => Some(text),
            _ => None,
        }
    }

    #[test]
    fn pacman() {
        let p = Progress::new(Action::Update, 0);
        assert_eq!(text(&p, "Package (3)  New Version  Net Change  Download Size"), None);
        assert_eq!(text(&p, " nano-9.3-1-x86_64 downloading...").as_deref(), Some("Downloading nano"));
        assert_eq!(text(&p, " less-1:710-1-x86_64 downloading...").as_deref(), Some("Downloading less"));
        assert_eq!(text(&p, " world downloading...").as_deref(), Some("Refreshing package databases"));
        assert_eq!(text(&p, "upgrading nano...").as_deref(), Some("Updating nano (1 of 3)"));
        assert_eq!(text(&p, "installing less...").as_deref(), Some("Installing less (2 of 3)"));
        assert_eq!(text(&p, "(1/1) Arming ConditionNeedsUpdate..."), None);
        assert_eq!(text(&p, "checking package integrity..."), None);
    }

    #[test]
    fn expected_count_without_tool_total() {
        let p = Progress::new(Action::Update, 2);
        assert_eq!(text(&p, "Updating app/org.foo.Bar/x86_64/stable").as_deref(), Some("Updating org.foo.Bar (1 of 2)"));
        assert_eq!(
            text(&p, "Updating runtime/org.freedesktop.Platform/x86_64/26.08").as_deref(),
            Some("Updating org.freedesktop.Platform (2 of 2)")
        );
        // More than expected: drop the count rather than show "3 of 2".
        assert_eq!(text(&p, "Installing runtime/org.x.Y/x86_64/1").as_deref(), Some("Installing org.x.Y"));
    }

    #[test]
    fn makepkg() {
        let p = Progress::new(Action::Update, 0);
        assert_eq!(text(&p, "==> Making package: paru-bin 2.0.4-1 (Tue Dec  1)").as_deref(), Some("Building paru-bin"));
    }

    // Lines below are real output captured from Debian 13, Fedora 45 and
    // openSUSE Tumbleweed, run the way the helper runs them.
    #[test]
    fn apt() {
        let p = Progress::new(Action::Install, 0);
        assert_eq!(text(&p, "dlstatus:2:18.4897:Retrieving file 2 of 4").as_deref(), Some("Downloading packages (2 of 4)"));
        assert_eq!(text(&p, "pmstatus:dpkg-exec:0.0000:Running dpkg"), None);
        assert_eq!(text(&p, "pmstatus:nano:29.4118:Unpacking nano (amd64)").as_deref(), Some("Unpacking nano"));
        assert_eq!(text(&p, "pmstatus:nano:88.2353:Configuring nano (amd64)").as_deref(), Some("Configuring nano"));
        assert!(matches!(p.line("pmstatus:nano:88.2353:Configuring nano (amd64)"), Some(Event::Status { fraction: Some(f), .. }) if (f - 0.882353).abs() < 1e-6));
        // Plain dpkg lines are left to the status-fd ones.
        assert_eq!(text(&p, "Unpacking libncursesw6:amd64 (6.5+20250216-2) ..."), None);
        assert_eq!(text(&p, "0 upgraded, 4 newly installed, 0 to remove and 3 not upgraded."), None);
    }

    #[test]
    fn dnf() {
        let p = Progress::new(Action::Update, 0);
        assert_eq!(text(&p, "[ 2/31] curl-0:8.21.0-9.fc45.x86_64     100% |   1.1 MiB/s | 244.3 KiB |  00m00s").as_deref(), Some("Downloading curl (2 of 31)"));
        assert_eq!(text(&p, "[11/11] Total                           100% |   5.5 MiB/s |  15.2 MiB |  00m03s"), None);
        assert_eq!(text(&p, "[ 1/63] Verify package files            100% | 968.0   B/s |  31.0   B |  00m00s"), None);
        assert_eq!(text(&p, "[ 3/63] Upgrading libzstd-0:1.6.0-1.fc4 100% | 123.0 MiB/s | 756.0 KiB |  00m00s").as_deref(), Some("Updating libzstd (3 of 63)"));
        assert_eq!(text(&p, "[ 4/13] Installing python-pip-wheel-0:2 100% | 311.6 MiB/s |   1.2 MiB |  00m00s").as_deref(), Some("Updating python-pip-wheel (4 of 13)"));
        assert_eq!(text(&p, "[ 6/63] Upgrading redhat-systemd-preset 100% |   1.4 MiB/s |   1.5 KiB |  00m00s").as_deref(), Some("Updating redhat-systemd-preset (6 of 63)"));
        assert_eq!(text(&p, "  Upgrading        : glibc-2.39-5.fc40.x86_64     3/12").as_deref(), Some("Updating glibc (3 of 12)"));
        let i = Progress::new(Action::Install, 0);
        assert_eq!(text(&i, "[13/13] Installing nano-0:9.2-1.fc45.x8 100% |  41.8 MiB/s |   2.9 MiB |  00m00s").as_deref(), Some("Installing nano (13 of 13)"));
    }

    #[test]
    fn zypper() {
        let p = Progress::new(Action::Update, 0);
        assert_eq!(text(&p, "Retrieving repository 'openSUSE-Tumbleweed-Oss' metadata [....").as_deref(), Some("Refreshing repositories"));
        assert_eq!(
            text(&p, "Retrieving: libsasl2-3-2.1.28-15.1.x86_64 (openSUSE-Tumbleweed-Oss) (4/12),  63.8 KiB    ").as_deref(),
            Some("Downloading libsasl2-3 (4 of 12)")
        );
        assert_eq!(text(&p, "( 1/12) Installing: libbrotlicommon1-1.2.1-1.1.x86_64 [..done]").as_deref(), Some("Updating libbrotlicommon1 (1 of 12)"));
        let i = Progress::new(Action::Install, 0);
        assert_eq!(text(&i, "(5/5) Installing: nano-9.3-1.1.x86_64 [..done]").as_deref(), Some("Installing nano (5 of 5)"));
    }
}
