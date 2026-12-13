//! Small helpers.

use std::time::{SystemTime, UNIX_EPOCH};

/// If this process's working directory has been deleted (it was started
/// from a temporary directory that is gone now), move to the home
/// directory: programs run from a missing directory, git among them,
/// fail before doing anything.
pub fn fix_working_dir() {
    if std::env::current_dir().is_ok_and(|d| d.is_dir()) {
        return;
    }
    let home = dirs::home_dir().filter(|h| h.is_dir()).unwrap_or_else(|| "/".into());
    if let Err(e) = std::env::set_current_dir(&home) {
        log::warn!("could not change to {}: {e}", home.display());
    }
}

pub fn now_secs() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

/// A private directory in the system temp dir ($TMPDIR or /tmp) for
/// downloads, extraction and builds; removed with everything in it when
/// dropped. Created with mode 0700 under a fresh name, so other users can
/// neither read it nor plant files in it.
pub struct TempDir(std::path::PathBuf);

impl TempDir {
    pub fn new(prefix: &str) -> std::io::Result<TempDir> {
        use std::os::unix::fs::DirBuilderExt;
        use std::sync::atomic::{AtomicU32, Ordering};
        static SEQ: AtomicU32 = AtomicU32::new(0);
        let base = std::env::temp_dir();
        loop {
            let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.subsec_nanos()).unwrap_or(0);
            let p = base.join(format!("haul-{prefix}-{}-{nanos:x}{}", std::process::id(), SEQ.fetch_add(1, Ordering::Relaxed)));
            match std::fs::DirBuilder::new().mode(0o700).create(&p) {
                Ok(()) => return Ok(TempDir(p)),
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
    }

    pub fn path(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// Format a unix timestamp as `YYYY-MM-DD` (UTC).
pub fn format_date(ts: i64) -> String {
    let (y, m, d) = civil_from_days(ts.div_euclid(86_400));
    format!("{y:04}-{m:02}-{d:02}")
}

/// "just now", "5 minutes ago", "3 hours ago", "2 days ago".
pub fn relative_time(ts: i64) -> String {
    let delta = now_secs() - ts;
    if ts <= 0 {
        return "never".into();
    }
    let plural = |n: i64, unit: &str| format!("{n} {unit}{} ago", if n == 1 { "" } else { "s" });
    match delta {
        d if d < 60 => "just now".into(),
        d if d < 3600 => plural(d / 60, "minute"),
        d if d < 86_400 => plural(d / 3600, "hour"),
        d => plural(d / 86_400, "day"),
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn dates() {
        assert_eq!(super::format_date(0), "1970-01-01");
        assert_eq!(super::format_date(1_776_637_744), "2026-04-19");
    }
}

/// Launch an installed application by desktop-file id (first match wins).
/// Field codes (%U, %f, ...) are dropped. Returns false when none was found.
pub fn launch_desktop(candidates: &[String]) -> bool {
    let mut dirs: Vec<std::path::PathBuf> = Vec::new();
    if let Some(d) = dirs::data_local_dir() {
        dirs.push(d);
    }
    let sys = std::env::var("XDG_DATA_DIRS").unwrap_or_else(|_| "/usr/local/share:/usr/share".into());
    dirs.extend(std::env::split_paths(&sys));
    dirs.push("/var/lib/flatpak/exports/share".into());
    for c in candidates {
        let id = if c.ends_with(".desktop") { c.clone() } else { format!("{c}.desktop") };
        for d in &dirs {
            let path = d.join("applications").join(&id);
            let Ok(text) = std::fs::read_to_string(&path) else { continue };
            let exec = text
                .lines()
                .skip_while(|l| l.trim() != "[Desktop Entry]")
                .find_map(|l| l.strip_prefix("Exec="));
            if let Some(exec) = exec {
                let args = split_exec(exec);
                if let Some((prog, rest)) = args.split_first()
                    && std::process::Command::new(prog).args(rest).spawn().is_ok() {
                        return true;
                    }
            }
        }
    }
    false
}

/// Split a desktop-entry Exec line into arguments (quotes honoured,
/// field codes removed).
fn split_exec(exec: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quoted = false;
    let mut chars = exec.chars().peekable();
    let mut has = false;
    while let Some(c) = chars.next() {
        match c {
            '"' => {
                quoted = !quoted;
                has = true;
            }
            '\\' if quoted => {
                if let Some(n) = chars.next() {
                    cur.push(n);
                }
            }
            ' ' if !quoted => {
                if has {
                    out.push(std::mem::take(&mut cur));
                    has = false;
                }
            }
            _ => {
                cur.push(c);
                has = true;
            }
        }
    }
    if has {
        out.push(cur);
    }
    out.into_iter()
        .filter(|a| !(a.len() == 2 && a.starts_with('%')))
        .map(|a| a.replace("%%", "%"))
        .collect()
}

#[cfg(test)]
mod exec_tests {
    #[test]
    fn splits() {
        assert_eq!(super::split_exec(r#""/a b/App.AppImage" --x %U"#), ["/a b/App.AppImage", "--x"]);
        assert_eq!(super::split_exec("/usr/bin/flatpak run --branch=stable org.x.Y @@u %U @@"), ["/usr/bin/flatpak", "run", "--branch=stable", "org.x.Y", "@@u", "@@"]);
    }
}

/// Fake "Update All" used only by the GUIs' snapshot mode (HAUL_SNAPSHOT)
/// to render progress dialogs without touching the system: system packages
/// then AUR in one lane, Flatpak in parallel, nothing to do for AppImages.
pub fn demo_job(sink: crate::model::Sink) -> anyhow::Result<()> {
    use crate::model::{Event, Source, SourceState};
    use std::time::Duration;
    let state = |source, state| sink(Event::Source { source, state });
    state(Source::Native, SourceState::Waiting("Starting…".into()));
    state(Source::Aur, SourceState::Waiting("Waits for system packages".into()));
    state(Source::Flatpak, SourceState::Waiting("Starting…".into()));
    state(Source::AppImage, SourceState::Skipped);
    sink(Event::Status { text: "Updating 3 sources…".into(), fraction: None });
    let run = |source: Source, what: &str, total: u32| {
        for i in 1..=total {
            let text = format!("Updating {what}-{i} ({i} of {total})");
            state(source, SourceState::Running { text, fraction: Some(f64::from(i) / f64::from(total)) });
            sink(Event::Log(format!("[{}] upgrading {what}-{i}", source.label())));
            std::thread::sleep(Duration::from_millis(150));
        }
        state(source, SourceState::Done);
    };
    std::thread::scope(|s| {
        s.spawn(|| {
            run(Source::Native, "package", 200);
            run(Source::Aur, "aur-package", 40);
        });
        s.spawn(|| run(Source::Flatpak, "org.example.App", 120));
    });
    Ok(())
}
