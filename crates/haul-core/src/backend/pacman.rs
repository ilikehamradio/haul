//! pacman backend (Arch, Artix, Manjaro, EndeavourOS, ...).

use super::{Backend, check_names, score, terms};
use crate::alpmdb::{self, DbPkg, PacmanConf};
use crate::config::Config;
use crate::exec;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::reboot;
use crate::vercmp::vercmp;
use anyhow::{Context, Result, bail};
use std::collections::HashMap;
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
        let sync = alpmdb::read_sync_dbs(&self.conf, &dbpath);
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
                    })
                } else {
                    None
                }
            })
            .collect();
        ups.sort_by(|a, b| a.name.cmp(&b.name));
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
        // Partial upgrades are unsupported on Arch: always a full -Syu.
        exec::privileged(&["upgrade", "pacman"], sink)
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
