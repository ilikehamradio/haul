//! "Is a reboot recommended?" detection, for every supported distro.

use crate::alpmdb::glob_match;
use crate::config::{Config, state_dir};
use crate::exec;
use std::path::Path;

/// Packages whose update means the running system is out of date until reboot.
pub const DEFAULT_REBOOT_PACKAGES: &[&str] = &[
    // kernels and microcode
    "linux", "linux-*", "kernel", "kernel-*", "amd-ucode", "intel-ucode", "*-microcode",
    // core runtime
    "glibc", "libc6", "systemd", "systemd-libs", "systemd-sysvcompat", "dbus", "dbus-broker",
    // Artix inits / logind replacement
    "elogind", "openrc", "runit", "s6", "s6-rc", "dinit", "eudev",
    // graphics stack
    "mesa", "nvidia", "nvidia-*", "xorg-server", "wayland",
    // storage / early boot
    "cryptsetup", "lvm2", "mkinitcpio", "dracut", "booster", "grub",
];

pub fn is_reboot_package(cfg: &Config, name: &str) -> bool {
    // linux-firmware matches "linux-*" which is intended.
    cfg.updates.reboot_packages.iter().any(|p| glob_match(p, name))
}

fn boot_id() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok().map(|s| s.trim().to_string())
}

fn boot_time() -> Option<i64> {
    let stat = std::fs::read_to_string("/proc/stat").ok()?;
    stat.lines().find_map(|l| l.strip_prefix("btime ")).and_then(|v| v.trim().parse().ok())
}

fn running_kernel() -> Option<String> {
    std::fs::read_to_string("/proc/sys/kernel/osrelease").ok().map(|s| s.trim().to_string())
}

const MARKER: &str = "reboot-marker";

/// Remember that this boot now has updated core packages (called after a
/// successful transaction that touched reboot packages).
pub fn mark_reboot_needed(reason: &str) {
    if let Some(id) = boot_id() {
        let dir = state_dir();
        let _ = std::fs::create_dir_all(&dir);
        let _ = std::fs::write(dir.join(MARKER), format!("{id}\n{reason}\n"));
    }
}

/// Returns `Some(reason)` when a reboot is recommended.
pub fn reboot_required(cfg: &Config) -> Option<String> {
    // 1. Our own marker from a transaction during this boot.
    if let (Ok(text), Some(id)) = (std::fs::read_to_string(state_dir().join(MARKER)), boot_id()) {
        let mut lines = text.lines();
        if lines.next() == Some(id.as_str()) {
            return Some(lines.next().unwrap_or("Core system packages were updated").to_string());
        }
    }

    // 2. The running kernel's modules were removed by a kernel update.
    if let Some(k) = running_kernel() {
        let usr = Path::new("/usr/lib/modules").join(&k);
        let lib = Path::new("/lib/modules").join(&k);
        if !usr.exists() && !lib.exists() && Path::new("/usr/lib/modules").exists() {
            return Some(format!("The running kernel ({k}) has been updated"));
        }
    }

    // 3. Debian/Ubuntu/Mint.
    if Path::new("/var/run/reboot-required").exists() {
        let pkgs = std::fs::read_to_string("/var/run/reboot-required.pkgs").unwrap_or_default();
        let pkgs: Vec<&str> = pkgs.lines().collect();
        return Some(if pkgs.is_empty() {
            "System updates require a restart".into()
        } else {
            format!("Updated: {}", pkgs.join(", "))
        });
    }

    // 4. Arch family: core packages upgraded since boot (also catches
    //    updates done from a terminal).
    if let Some(reason) = pacman_log_since_boot(cfg) {
        return Some(reason);
    }

    // 5. Fedora / openSUSE helpers.
    if exec::has("dnf")
        && let Ok((1, _)) = exec::capture_status("dnf", &["-q", "needs-restarting", "-r"]) {
            return Some("Core system packages were updated".into());
        }
    if exec::has("zypper")
        && let Ok((102, _)) = exec::capture_status("zypper", &["needs-rebooting"]) {
            return Some("Core system packages were updated".into());
        }
    None
}

fn pacman_log_since_boot(cfg: &Config) -> Option<String> {
    let btime = boot_time()?;
    let log = std::fs::read_to_string("/var/log/pacman.log").ok()?;
    let mut hits: Vec<String> = Vec::new();
    // Only the tail matters; walk backwards until we pass the boot time.
    for line in log.lines().rev() {
        let Some(ts) = parse_log_time(line) else { continue };
        if ts < btime {
            break;
        }
        let Some(rest) = line.split("[ALPM] ").nth(1) else { continue };
        let Some(rest) = rest.strip_prefix("upgraded ").or_else(|| rest.strip_prefix("installed ")) else {
            continue;
        };
        let name = rest.split_whitespace().next().unwrap_or("");
        if is_reboot_package(cfg, name) && !hits.iter().any(|h| h == name) {
            hits.push(name.to_string());
        }
    }
    if hits.is_empty() {
        return None;
    }
    hits.reverse();
    Some(format!("Updated since boot: {}", hits.join(", ")))
}

/// Parse `[2026-11-30T09:06:12-0600] ...` into a unix timestamp.
fn parse_log_time(line: &str) -> Option<i64> {
    let s = line.strip_prefix('[')?;
    let end = s.find(']')?;
    let s = &s[..end];
    if s.len() < 19 {
        return None;
    }
    let num = |r: std::ops::Range<usize>| s.get(r)?.parse::<i64>().ok();
    let (y, mo, d) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (h, mi, se) = (num(11..13)?, num(14..16)?, num(17..19)?);
    let offset = match s.get(19..) {
        Some(o) if o.len() >= 5 && (o.starts_with('+') || o.starts_with('-')) => {
            let sign = if o.starts_with('-') { -1 } else { 1 };
            let oh: i64 = o.get(1..3)?.parse().ok()?;
            let om: i64 = o.get(3..5)?.parse().ok()?;
            sign * (oh * 3600 + om * 60)
        }
        _ => 0,
    };
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + se - offset)
}

fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_time() {
        assert_eq!(parse_log_time("[1970-01-01T01:00:00+0100] [ALPM] x"), Some(0));
        assert_eq!(parse_log_time("[2026-04-19T22:29:04+0000] x"), Some(1_776_637_744));
    }

    #[test]
    fn defaults_match() {
        let cfg = Config::default();
        assert!(is_reboot_package(&cfg, "linux-zen"));
        assert!(is_reboot_package(&cfg, "nvidia-open-dkms"));
        assert!(!is_reboot_package(&cfg, "firefox"));
    }
}
