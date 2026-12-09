//! pacman backend (Arch, Artix, Manjaro, EndeavourOS, ...).

use super::{Backend, check_names, score, terms};
use crate::alpmdb::{self, DbPkg, PacmanConf};
use crate::config::Config;
use crate::exec;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::reboot;
use crate::vercmp::vercmp;
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

struct Snapshot {
    stamp: Vec<Option<SystemTime>>,
    sync: Vec<DbPkg>,
    /// name -> index into `sync` of the highest priority repo.
    sync_idx: HashMap<String, usize>,
    local: HashMap<String, DbPkg>,
}

pub struct Pacman {
    conf: PacmanConf,
    cfg: Config,
    cache: Mutex<Option<Arc<Snapshot>>>,
}

impl Pacman {
    pub fn new(cfg: &Config) -> Self {
        Pacman { conf: PacmanConf::load(), cfg: cfg.clone(), cache: Mutex::new(None) }
    }

    pub fn is_supported() -> bool {
        exec::has("pacman") && Path::new("/etc/pacman.conf").exists()
    }

    fn stamps(&self) -> Vec<Option<SystemTime>> {
        let mut paths: Vec<PathBuf> = vec![self.conf.db_path.join("local")];
        for r in &self.conf.repos {
            paths.push(self.conf.db_path.join("sync").join(format!("{r}.db")));
        }
        paths.iter().map(|p| std::fs::metadata(p).and_then(|m| m.modified()).ok()).collect()
    }

    fn snapshot(&self) -> Result<Arc<Snapshot>> {
        let stamp = self.stamps();
        let mut guard = self.cache.lock().unwrap();
        if let Some(s) = guard.as_ref()
            && s.stamp == stamp {
                return Ok(s.clone());
            }
        let sync = alpmdb::read_sync_dbs(&self.conf, &self.conf.db_path);
        let mut sync_idx = HashMap::with_capacity(sync.len());
        for (i, p) in sync.iter().enumerate() {
            sync_idx.entry(p.name.clone()).or_insert(i);
        }
        let local = alpmdb::read_local_db(&self.conf.db_path)?
            .into_iter()
            .map(|p| (p.name.clone(), p))
            .collect();
        let snap = Arc::new(Snapshot { stamp, sync, sync_idx, local });
        *guard = Some(snap.clone());
        Ok(snap)
    }

    /// Names of installed packages not found in any sync repository
    /// (AUR / manually built packages).
    pub fn foreign(&self) -> Result<Vec<DbPkg>> {
        let s = self.snapshot()?;
        Ok(s.local.values().filter(|p| !s.sync_idx.contains_key(&p.name)).cloned().collect())
    }

    /// Installed package lookup (used by the AUR backend).
    pub fn local(&self, name: &str) -> Option<DbPkg> {
        self.snapshot().ok()?.local.get(name).cloned()
    }

    /// Packages installed as dependencies that nothing requires any more.
    pub fn orphans(&self) -> Result<Vec<String>> {
        let out = exec::capture("pacman", &["-Qdtq"], &[0, 1])?;
        Ok(out.lines().map(str::to_string).collect())
    }

    pub fn to_package(&self, p: &DbPkg, local: Option<&DbPkg>) -> Package {
        let mut pkg = Package::new(Source::Native, &p.name);
        pkg.summary = p.desc.clone();
        pkg.description = p.desc.clone();
        pkg.version = p.version.clone();
        pkg.installed_version = local.map(|l| l.version.clone());
        pkg.origin = p.repo.clone();
        pkg.homepage = (!p.url.is_empty()).then(|| p.url.clone());
        pkg.license = (!p.licenses.is_empty()).then(|| p.licenses.join(", "));
        pkg.download_size = p.csize;
        pkg.installed_size = local.and_then(|l| l.isize).or(p.isize);
        pkg.explicit = local.is_none_or(|l| l.reason == 0);
        pkg.icon = Icon::Themed(p.name.clone());
        if !p.packager.is_empty() {
            pkg.extra.push(("Packager".into(), p.packager.clone()));
        }
        if !p.groups.is_empty() {
            pkg.extra.push(("Groups".into(), p.groups.join(", ")));
        }
        if !p.depends.is_empty() {
            pkg.extra.push(("Depends on".into(), p.depends.join(", ")));
        }
        if !p.optdepends.is_empty() {
            pkg.extra.push(("Optional".into(), p.optdepends.join("\n")));
        }
        if let Some(d) = local.and_then(|l| l.installdate) {
            pkg.extra.push(("Installed".into(), crate::util::format_date(d)));
        }
        pkg
    }

    /// Private copy of the databases used to look for updates without
    /// touching (and partially upgrading against) the system databases.
    fn checkup_dbpath() -> PathBuf {
        let base = std::env::var_os("XDG_RUNTIME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        base.join("haul-checkup-db2")
    }

    /// Copy a sync database keeping its modification time. pacman sends
    /// that time to the mirror as If-Modified-Since, so a copy stamped with
    /// the current time would make every later refresh answer "not
    /// modified" and keep stale package lists.
    fn seed_db(src: &Path, dst: &Path, mtime: std::time::SystemTime) -> std::io::Result<()> {
        let part = dst.with_extension("db.haul-seed");
        std::fs::copy(src, &part)?;
        std::fs::File::options().write(true).open(&part)?.set_modified(mtime)?;
        std::fs::rename(&part, dst)
    }

    fn refresh_private_dbs(&self, sink: Sink) -> Result<PathBuf> {
        let tmp = Self::checkup_dbpath();
        // Earlier versions stamped seeded copies with the copy time, which
        // left them stuck on old package lists: discard that directory.
        if let Some(old) = tmp.parent().map(|p| p.join("haul-checkup-db")) {
            let _ = std::fs::remove_dir_all(old);
        }
        let sync = tmp.join("sync");
        std::fs::create_dir_all(&sync)?;
        let local_link = tmp.join("local");
        if std::fs::symlink_metadata(&local_link).is_err() {
            std::os::unix::fs::symlink(self.conf.db_path.join("local"), &local_link)?;
        }
        // Seed from the system databases so pacman only downloads deltas.
        for repo in &self.conf.repos {
            let src = self.conf.db_path.join("sync").join(format!("{repo}.db"));
            let dst = sync.join(format!("{repo}.db"));
            let Ok(src_time) = std::fs::metadata(&src).and_then(|m| m.modified()) else { continue };
            let newer = match std::fs::metadata(&dst).and_then(|m| m.modified()) {
                Ok(dst_time) => src_time > dst_time,
                Err(_) => true,
            };
            if newer {
                let _ = Self::seed_db(&src, &dst, src_time);
            }
        }
        // A stale lock from a crashed run would block the refresh.
        let _ = std::fs::remove_file(tmp.join("db.lck"));

        if !exec::has("fakeroot") {
            sink(Event::Log("fakeroot not installed; using the system package databases as-is".into()));
            return Ok(self.conf.db_path.clone());
        }
        sink(Event::Status { text: "Refreshing package databases".into(), fraction: None });
        let mut cmd = Command::new("fakeroot");
        cmd.args(["--", "pacman", "-Sy", "--dbpath"])
            .arg(&tmp)
            .args(["--logfile", "/dev/null"])
            .env("LC_ALL", "C");
        exec::stream(cmd, sink).context("refreshing package databases")?;
        Ok(tmp)
    }

    /// Pending repository updates according to the databases in `dbpath`.
    fn pending(&self, dbpath: &Path) -> Result<Vec<Update>> {
        let sync = alpmdb::read_sync_dbs(&self.conf, dbpath);
        let mut first: HashMap<&str, &DbPkg> = HashMap::new();
        for p in &sync {
            first.entry(p.name.as_str()).or_insert(p);
        }
        let local = alpmdb::read_local_db(&self.conf.db_path)?;
        let mut ups: Vec<Update> = local
            .iter()
            .filter_map(|l| {
                let r = first.get(l.name.as_str())?;
                if vercmp(&r.version, &l.version).is_gt() && !self.conf.is_ignored(l) {
                    Some(Update {
                        source: Source::Native,
                        id: l.name.clone(),
                        name: l.name.clone(),
                        current_version: l.version.clone(),
                        new_version: r.version.clone(),
                        origin: r.repo.clone(),
                        download_size: r.csize,
                        icon: Icon::Themed(l.name.clone()),
                        needs_reboot: reboot::is_reboot_package(&self.cfg, &l.name),
                        state_key: String::new(),
                        installed_state: None,
                        held_back: None,
                    })
                } else {
                    None
                }
            })
            .collect();
        ups.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(ups)
    }

    /// Pending updates the user skipped, as name -> reason.
    fn skipped(&self, ups: &[Update]) -> BTreeMap<String, String> {
        ups.iter()
            .filter(|u| self.cfg.updates.is_skipped(u))
            .map(|u| (u.name.clone(), "Skipped".to_string()))
            .collect()
    }

    /// Work out which upgrades to leave out so `pacman -Syu` can succeed.
    ///
    /// Repositories are sometimes caught mid-rebuild: a library is updated
    /// before the packages linked against it are rebuilt, and pacman refuses
    /// the whole upgrade ("installing protobuf breaks dependency
    /// 'libprotobuf.so=36.1.0-64' required by libphonenumber"). This asks
    /// pacman for the upgrade plan without root, holds back each package its
    /// errors name, and asks again until the plan resolves. Holding one
    /// package back can strand updates that need it; the next round catches
    /// those too. `initial` (the user's skips) is held from the start.
    ///
    /// Returns name -> reason, including `initial`. Fails when pacman reports
    /// an error that names no pending update, so the caller can let the real
    /// upgrade report it.
    fn plan_holds(
        &self,
        dbpath: &Path,
        ups: &[Update],
        initial: &BTreeMap<String, String>,
        sink: Sink,
    ) -> Result<BTreeMap<String, String>> {
        let targets: HashSet<&str> = ups.iter().map(|u| u.name.as_str()).collect();
        let mut held = initial.clone();
        // Repository versions, read only when something breaks.
        let sync: std::cell::OnceCell<HashMap<String, String>> = std::cell::OnceCell::new();
        let why_broken = |by: &str| {
            let sync = sync.get_or_init(|| {
                let mut m = HashMap::new();
                for p in alpmdb::read_sync_dbs(&self.conf, dbpath) {
                    m.entry(p.name).or_insert(p.version);
                }
                m
            });
            broken_reason(by, self.local(by).map(|l| l.version).as_deref(), sync.get(by).map(String::as_str))
        };
        for _ in 0..16 {
            let mut cmd = Command::new("pacman");
            cmd.args(["-Su", "--print", "--print-format", "%n", "--dbpath"])
                .arg(dbpath)
                .args(["--logfile", "/dev/null"])
                .env("LC_ALL", "C")
                .stdin(std::process::Stdio::null());
            if !held.is_empty() {
                cmd.arg("--ignore").arg(held.keys().cloned().collect::<Vec<_>>().join(","));
            }
            let out = cmd.output().context("running pacman to plan the upgrade")?;
            if out.status.success() {
                for (name, why) in held.iter().filter(|(n, _)| !initial.contains_key(*n)) {
                    sink(Event::Log(format!("Holding back {name}: {why}")));
                }
                return Ok(held);
            }
            // The "error:" line goes to stderr, the ":: ..." details to stdout.
            let err = format!("{}\n{}", String::from_utf8_lossy(&out.stderr), String::from_utf8_lossy(&out.stdout));
            let found = blockers(&err, &targets, &held, initial, &why_broken);
            if found.is_empty() {
                bail!("{}", err.trim());
            }
            held.extend(found);
        }
        bail!("too many packages would have to be held back")
    }

    /// Holds to apply right before upgrading, against freshly refreshed
    /// databases: the repository may have caught up since the last check.
    fn holds_for_update(&self, sink: Sink) -> BTreeMap<String, String> {
        let plan = || -> Result<BTreeMap<String, String>> {
            let dbpath = self.refresh_private_dbs(sink)?;
            let ups = self.pending(&dbpath)?;
            let skipped = self.skipped(&ups);
            self.plan_holds(&dbpath, &ups, &skipped, sink)
        };
        match plan() {
            Ok(h) => h,
            Err(e) => {
                sink(Event::Log(format!("Could not work out which updates to hold back: {e:#}")));
                BTreeMap::new()
            }
        }
    }
}

impl Backend for Pacman {
    fn source(&self) -> Source {
        Source::Native
    }

    fn tool(&self) -> &'static str {
        "pacman"
    }

    fn state_paths(&self) -> Vec<PathBuf> {
        vec![self.conf.db_path.join("local")]
    }

    fn installed_states(&self) -> Option<HashMap<String, String>> {
        let local = alpmdb::read_local_db(&self.conf.db_path).ok()?;
        Some(local.into_iter().map(|p| (p.name, p.version)).collect())
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let s = self.snapshot()?;
        let t = terms(query);
        let mut hits: Vec<(u32, usize)> = s
            .sync_idx
            .values()
            .filter_map(|&i| score(&t, &s.sync[i].name, &s.sync[i].desc).map(|sc| (sc, i)))
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| s.sync[a.1].name.cmp(&s.sync[b.1].name)));
        Ok(hits
            .into_iter()
            .take(limit)
            .map(|(_, i)| {
                let p = &s.sync[i];
                self.to_package(p, s.local.get(&p.name))
            })
            .collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let s = self.snapshot()?;
        let include_foreign = !self.cfg.aur.enabled;
        let mut out: Vec<Package> = s
            .local
            .values()
            .filter_map(|l| match s.sync_idx.get(&l.name) {
                Some(&i) => {
                    let mut p = self.to_package(&s.sync[i], Some(l));
                    // Show what is installed, not what the repo offers.
                    p.version = l.version.clone();
                    Some(p)
                }
                None if include_foreign => {
                    let mut p = self.to_package(l, Some(l));
                    p.origin = "local".into();
                    Some(p)
                }
                None => None,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn details(&self, id: &str) -> Result<Package> {
        let s = self.snapshot()?;
        let local = s.local.get(id);
        match s.sync_idx.get(id) {
            Some(&i) => Ok(self.to_package(&s.sync[i], local)),
            None => match local {
                Some(l) => {
                    let mut p = self.to_package(l, Some(l));
                    p.origin = "local".into();
                    Ok(p)
                }
                None => bail!("package {id} not found"),
            },
        }
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        let dbpath = self.refresh_private_dbs(sink)?;
        let mut ups = self.pending(&dbpath)?;
        if !ups.is_empty() {
            let skipped = self.skipped(&ups);
            match self.plan_holds(&dbpath, &ups, &skipped, sink) {
                Ok(holds) => {
                    for u in &mut ups {
                        if !skipped.contains_key(&u.name) {
                            u.held_back = holds.get(&u.name).cloned();
                        }
                    }
                }
                // The update will report pacman's own error.
                Err(e) => sink(Event::Log(format!("Could not work out which updates to hold back: {e:#}"))),
            }
        }
        Ok(ups)
    }

    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["install", "pacman"];
        if self.cfg.native.sysupgrade_on_install {
            args.push("--sysupgrade");
        }
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["remove", "pacman"];
        if self.cfg.native.remove_recursive {
            args.push("--recursive");
        }
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn update(&self, _ids: &[String], sink: Sink) -> Result<()> {
        // Partial upgrades are unsupported on Arch: always a full -Syu, minus
        // what cannot be upgraded yet (see `plan_holds`) and what the user
        // skipped. pacman's own --ignore keeps the rest consistent.
        let holds = self.holds_for_update(sink);
        let mut args = vec!["upgrade", "pacman"];
        if !holds.is_empty() {
            args.push("--hold");
            args.extend(holds.keys().map(String::as_str));
        }
        exec::privileged(&args, sink)
    }

    fn desktop_files(&self) -> HashMap<String, Vec<PathBuf>> {
        let mut map: HashMap<String, Vec<PathBuf>> = HashMap::new();
        let Ok(dir) = std::fs::read_dir(self.conf.db_path.join("local")) else { return map };
        for e in dir.flatten() {
            let Ok(files) = std::fs::read_to_string(e.path().join("files")) else { continue };
            let desc = std::fs::read_to_string(e.path().join("desc")).unwrap_or_default();
            let Some(name) = desc.lines().skip_while(|l| *l != "%NAME%").nth(1) else { continue };
            for f in files.lines() {
                if f.starts_with("usr/share/applications/") && f.ends_with(".desktop") {
                    map.entry(name.to_string()).or_default().push(PathBuf::from("/").join(f));
                }
            }
        }
        map
    }
}

/// Packages to hold back, with the reason, from pacman's error output.
/// Only names in `targets` (pending updates) not already `held` count.
fn blockers(
    stderr: &str,
    targets: &HashSet<&str>,
    held: &BTreeMap<String, String>,
    skipped: &BTreeMap<String, String>,
    why_broken: &dyn Fn(&str) -> String,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let mut add = |name: &str, why: String| {
        if targets.contains(name) && !held.contains_key(name) {
            out.entry(name.to_string()).or_insert(why);
        }
    };
    for line in stderr.lines() {
        let line = line.trim().trim_start_matches(':').trim();
        // installing NAME (VER) breaks dependency 'DEP' required by PKG
        if let Some(rest) = line.strip_prefix("installing ")
            && let Some((name, rest)) = rest.split_once(' ')
            && let Some((_, by)) = rest.split_once(" required by ")
        {
            add(name, why_broken(by.trim()));
        // unable to satisfy dependency 'DEP' required by PKG
        } else if let Some(rest) = line.strip_prefix("unable to satisfy dependency '")
            && let Some((dep, rest)) = rest.split_once('\'')
            && let Some(by) = rest.trim().strip_prefix("required by ")
        {
            let dep_name = dep.split(['<', '>', '=']).next().unwrap_or(dep);
            let why = if skipped.contains_key(dep_name) {
                format!("Needs {dep}, which you skipped")
            } else if held.contains_key(dep_name) {
                format!("Needs {dep}, which is held back")
            } else {
                format!("Needs {dep}, which is not available yet")
            };
            add(by.trim(), why);
        // A-VER-REL and B-VER-REL are in conflict [(...)]
        } else if let Some((a, rest)) = line.split_once(" and ")
            && let Some((b, _)) = rest.split_once(" are in conflict")
        {
            let (a, b) = (strip_version(a), strip_version(b));
            add(a, format!("Conflicts with {b}"));
            add(b, format!("Conflicts with {a}"));
        }
    }
    out
}

/// Why upgrading would break `by`. Usually its rebuild has not reached the
/// repository yet, which sorts itself out. But when the installed `by`
/// sorts after the repository's (an epoch the repository dropped), pacman
/// never takes the rebuild, and waiting does not help.
fn broken_reason(by: &str, installed: Option<&str>, repo: Option<&str>) -> String {
    match (installed, repo) {
        (Some(l), Some(r)) if vercmp(l, r).is_gt() => format!(
            "Would break {by}: the installed {by} {l} counts as newer than the repository's {r}, \
             which is built for this update. Reinstall {by} from the repository to fix this"
        ),
        _ => format!("Would break {by}, which has not been rebuilt for it yet"),
    }
}

/// "name-1.2-3" -> "name" (pkgver and pkgrel never contain '-').
fn strip_version(s: &str) -> &str {
    let s = s.trim();
    s.rsplitn(3, '-').nth(2).unwrap_or(s)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set<'a>(v: &[&'a str]) -> HashSet<&'a str> {
        v.iter().copied().collect()
    }

    fn plain(by: &str) -> String {
        broken_reason(by, None, None)
    }

    #[test]
    fn dropped_epoch_is_explained() {
        let r = broken_reason("libphonenumber", Some("2:9.0.38-1"), Some("1:9.0.45-2"));
        assert!(r.contains("Reinstall libphonenumber"), "{r}");
        let r = broken_reason("libphonenumber", Some("2:9.0.38-1"), Some("2:9.0.38-1"));
        assert!(r.contains("not been rebuilt"), "{r}");
    }

    #[test]
    fn library_ahead_of_rebuilds_holds_the_library() {
        let err = "error: failed to prepare transaction (could not satisfy dependencies)\n\
                   :: installing protobuf (36.2-1) breaks dependency 'libprotobuf.so=36.1.0-64' required by libphonenumber\n";
        let b = blockers(err, &set(&["protobuf", "vlc"]), &BTreeMap::new(), &BTreeMap::new(), &plain);
        assert_eq!(b.keys().collect::<Vec<_>>(), ["protobuf"]);
        assert!(b["protobuf"].contains("libphonenumber"));
    }

    #[test]
    fn stranded_dependents_are_held_with_the_right_reason() {
        let err = "warning: protobuf: ignoring package upgrade (36.1-1 => 36.2-1)\n\
                   warning: cannot resolve \"protobuf=36.2\", a dependency of \"protobuf-c\"\n\
                   :: unable to satisfy dependency 'protobuf=36.2' required by protobuf-c\n";
        let mut held = BTreeMap::new();
        held.insert("protobuf".to_string(), "x".to_string());
        let b = blockers(err, &set(&["protobuf", "protobuf-c"]), &held, &BTreeMap::new(), &plain);
        assert_eq!(b["protobuf-c"], "Needs protobuf=36.2, which is held back");
        let b = blockers(err, &set(&["protobuf", "protobuf-c"]), &held, &held, &plain);
        assert_eq!(b["protobuf-c"], "Needs protobuf=36.2, which you skipped");
    }

    #[test]
    fn conflicts_hold_only_pending_updates() {
        let err = ":: foo-1.0-1 and bar-git-r10.abc-2 are in conflict (baz)\n";
        let b = blockers(err, &set(&["foo"]), &BTreeMap::new(), &BTreeMap::new(), &plain);
        assert_eq!(b.len(), 1);
        assert_eq!(b["foo"], "Conflicts with bar-git");
    }

    #[test]
    fn unrelated_errors_yield_nothing() {
        let err = "error: failed to synchronize all databases (unable to lock database)\n";
        assert!(blockers(err, &set(&["foo"]), &BTreeMap::new(), &BTreeMap::new(), &plain).is_empty());
    }
}
