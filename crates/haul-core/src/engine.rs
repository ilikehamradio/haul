//! The engine ties the backends, the AppStream catalog and the configuration
//! together and exposes the operations front-ends need. Every method blocks.

use crate::appstream::{Catalog, Component, SharedCatalog};
use crate::backend::appimage::{AppImage, Duplicate, FileCheck};
use crate::backend::apt::Apt;
use crate::backend::aur::Aur;
use crate::backend::dnf::Dnf;
use crate::backend::flatpak::Flatpak;
use crate::backend::pacman::Pacman;
use crate::backend::zypper::Zypper;
use crate::backend::{Backend, terms};
use crate::config::{Config, PreferredSource, SkippedUpdate};
use crate::distro::{Distro, Family};
use crate::exec;
use crate::model::*;
use crate::oplock::OpLock;
use crate::reboot;
use crate::status::Status;
use crate::util::now_secs;
use anyhow::{Context, Result, bail};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, RwLock};

/// Browse categories, Mint style: (id, label, icon, freedesktop categories).
pub const CATEGORIES: &[(&str, &str, &str, &[&str])] = &[
    ("internet", "Internet", "applications-internet", &["Network", "WebBrowser", "Email", "Chat", "InstantMessaging"]),
    ("office", "Office", "applications-office", &["Office", "WordProcessor", "Spreadsheet", "Presentation"]),
    ("graphics", "Graphics", "applications-graphics", &["Graphics", "Photography", "2DGraphics", "3DGraphics"]),
    ("multimedia", "Sound & Video", "applications-multimedia", &["AudioVideo", "Audio", "Video", "Player"]),
    ("games", "Games", "applications-games", &["Game"]),
    ("development", "Programming", "applications-development", &["Development", "IDE"]),
    ("education", "Science & Education", "applications-science", &["Education", "Science"]),
    ("utilities", "Accessories", "applications-accessories", &["Utility", "Accessibility"]),
    ("system", "System Tools", "applications-system", &["System", "Settings", "Monitor"]),
];

/// Hand-picked apps for the front page. Missing ones are skipped.
const FEATURED: &[&str] = &[
    "org.mozilla.firefox", "org.libreoffice.LibreOffice", "org.gimp.GIMP", "org.videolan.VLC",
    "org.inkscape.Inkscape", "org.kde.krita", "com.obsproject.Studio", "org.blender.Blender",
    "org.mozilla.Thunderbird", "com.valvesoftware.Steam", "org.audacityteam.Audacity",
    "org.kde.kdenlive", "com.spotify.Client", "com.discordapp.Discord", "org.signal.Signal",
    "com.visualstudio.code", "org.telegram.desktop", "io.mpv.Mpv", "org.darktable.Darktable",
    "com.github.tchx84.Flatseal", "org.onlyoffice.desktopeditors", "org.qbittorrent.qBittorrent",
    "net.lutris.Lutris", "org.shotcut.Shotcut", "org.freecad.FreeCAD", "md.obsidian.Obsidian",
];

struct Backends {
    native: Option<Arc<dyn Backend>>,
    pacman: Option<Arc<Pacman>>,
    aur: Option<Arc<Aur>>,
    flatpak: Option<Arc<Flatpak>>,
    appimage: Option<Arc<AppImage>>,
}

/// Lightweight info about an installed desktop entry.
#[derive(Debug, Clone, Default)]
struct DesktopInfo {
    name: String,
    comment: String,
    icon: String,
    categories: Vec<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct UpdateReport {
    pub updates: Vec<Update>,
    pub reboot_required: Option<String>,
    pub errors: Vec<(Source, String)>,
    /// A newer Haul build (reported only; Haul does not install it).
    #[serde(default)]
    pub haul_update: Option<crate::selfupdate::HaulUpdate>,
}

impl UpdateReport {
    pub fn from_status(st: &Status) -> UpdateReport {
        UpdateReport {
            updates: st.updates.clone(),
            reboot_required: st.reboot_required.clone(),
            errors: st.errors.clone(),
            haul_update: st.haul_update().cloned(),
        }
    }
}

/// What the front page shows.
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Home {
    pub featured: Vec<Package>,
    pub recent: Vec<Package>,
}

pub struct Engine {
    cfg: RwLock<Config>,
    pub distro: Distro,
    backends: RwLock<Backends>,
    catalog: SharedCatalog,
    catalog_loaded: Mutex<bool>,
    desktop_cache: Mutex<Option<(i64, Arc<HashMap<String, DesktopInfo>>)>>,
    /// Serializes status-file updates between sources running in parallel
    /// inside one process ("Update All"); other processes use the OpLock.
    publish: Mutex<()>,
}

impl Engine {
    pub fn new(cfg: Config) -> Engine {
        let distro = Distro::detect();
        let catalog: SharedCatalog = Arc::new(RwLock::new(Arc::new(Catalog::default())));
        let backends = Self::build(&cfg, &distro, &catalog);
        Engine {
            cfg: RwLock::new(cfg),
            distro,
            backends: RwLock::new(backends),
            catalog,
            catalog_loaded: Mutex::new(false),
            desktop_cache: Mutex::new(None),
            publish: Mutex::new(()),
        }
    }

    fn build(cfg: &Config, distro: &Distro, catalog: &SharedCatalog) -> Backends {
        let mut b = Backends { native: None, pacman: None, aur: None, flatpak: None, appimage: None };
        match distro.family {
            Family::Arch => {
                let p = Arc::new(Pacman::new(cfg));
                if cfg.aur.enabled {
                    b.aur = Some(Arc::new(Aur::new(cfg, p.clone())));
                }
                b.native = Some(p.clone());
                b.pacman = Some(p);
            }
            Family::Debian => b.native = Some(Arc::new(Apt::new(cfg, catalog.clone()))),
            Family::Fedora => b.native = Some(Arc::new(Dnf::new(cfg))),
            Family::Suse => b.native = Some(Arc::new(Zypper::new(cfg))),
            Family::Unknown => {}
        }
        if cfg.flatpak.enabled && Flatpak::is_supported() {
            b.flatpak = Some(Arc::new(Flatpak::new(cfg, catalog.clone())));
        }
        if cfg.appimage.enabled {
            b.appimage = Some(Arc::new(AppImage::new(cfg)));
        }
        b
    }

    // ------------------------------------------------------------ config

    pub fn config(&self) -> Config {
        self.cfg.read().unwrap().clone()
    }

    /// Apply and persist a new configuration.
    pub fn set_config(&self, cfg: Config) -> Result<()> {
        cfg.save()?;
        crate::autostart::set_enabled(cfg.tray.autostart)?;
        let reload_catalog = {
            let old = self.cfg.read().unwrap();
            old.flatpak.enabled != cfg.flatpak.enabled
        };
        *self.backends.write().unwrap() = Self::build(&cfg, &self.distro, &self.catalog);
        *self.cfg.write().unwrap() = cfg;
        if reload_catalog {
            *self.catalog_loaded.lock().unwrap() = false;
        }
        Ok(())
    }

    /// Apply a configuration that was saved by another process.
    pub fn set_config_in_memory(&self, cfg: Config) -> Result<()> {
        *self.backends.write().unwrap() = Self::build(&cfg, &self.distro, &self.catalog);
        *self.cfg.write().unwrap() = cfg;
        Ok(())
    }

    // ----------------------------------------------------------- sources

    pub fn backend(&self, source: Source) -> Option<Arc<dyn Backend>> {
        let b = self.backends.read().unwrap();
        match source {
            Source::Native => b.native.clone(),
            Source::Aur => b.aur.clone().map(|a| a as Arc<dyn Backend>),
            Source::Flatpak => b.flatpak.clone().map(|a| a as Arc<dyn Backend>),
            Source::AppImage => b.appimage.clone().map(|a| a as Arc<dyn Backend>),
        }
    }

    pub fn enabled_sources(&self) -> Vec<Source> {
        Source::ALL.into_iter().filter(|s| self.backend(*s).is_some()).collect()
    }

    pub fn paru_available(&self) -> bool {
        Aur::paru_available()
    }

    pub fn native_label(&self) -> String {
        match self.distro.family {
            Family::Arch => "Arch repositories".into(),
            Family::Debian => "System package (apt)".into(),
            Family::Fedora => "System package (dnf)".into(),
            Family::Suse => "System package (zypper)".into(),
            Family::Unknown => "System package".into(),
        }
    }

    // ----------------------------------------------------------- catalog

    /// Load AppStream data (slow: call from a worker thread at startup).
    pub fn load_catalog(&self) {
        let mut loaded = self.catalog_loaded.lock().unwrap();
        if *loaded {
            return;
        }
        let flatpak = self.backend(Source::Flatpak).is_some();
        let cat = Catalog::load(true, flatpak);
        *self.catalog.write().unwrap() = Arc::new(cat);
        *loaded = true;
    }

    /// Re-read AppStream data (after installing a catalog package).
    pub fn reload_catalog(&self) {
        *self.catalog_loaded.lock().unwrap() = false;
        self.load_catalog();
    }

    fn catalog(&self) -> Arc<Catalog> {
        self.load_catalog();
        self.catalog.read().unwrap().clone()
    }

    /// False when the distro ships no AppStream catalog for native packages
    /// (e.g. `archlinux-appstream-data` is not installed).
    pub fn native_appstream_available(&self) -> bool {
        self.catalog().native_count() > 0
    }

    /// Package that provides AppStream data for native packages, if any.
    pub fn appstream_data_package(&self) -> Option<&'static str> {
        match self.distro.family {
            Family::Arch => Some("archlinux-appstream-data"),
            Family::Debian => Some("appstream"),
            _ => None,
        }
    }

    fn desktop_index(&self) -> Arc<HashMap<String, DesktopInfo>> {
        let stamp = std::fs::metadata("/usr/share/applications")
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let mut guard = self.desktop_cache.lock().unwrap();
        if let Some((s, idx)) = guard.as_ref()
            && *s == stamp {
                return idx.clone();
            }
        let mut idx = HashMap::new();
        if let Some(native) = self.backend(Source::Native) {
            for (pkg, files) in native.desktop_files() {
                if let Some(info) = files.iter().filter_map(read_desktop).next() {
                    idx.insert(pkg, info);
                }
            }
        }
        let idx = Arc::new(idx);
        *guard = Some((stamp, idx.clone()));
        idx
    }

    /// Fill a native/AUR package with AppStream (or desktop file) metadata.
    fn enrich(&self, p: &mut Package, cat: &Catalog, desktop: &HashMap<String, DesktopInfo>) {
        match p.source {
            Source::Native | Source::Aur => {
                if let Some(c) = cat.for_package(&p.id).filter(|c| c.source == Source::Native) {
                    apply_component(p, c);
                } else if let Some(d) = desktop.get(&p.id) {
                    p.name = d.name.clone();
                    if !d.comment.is_empty() {
                        p.summary = d.comment.clone();
                    }
                    if !d.icon.is_empty() {
                        p.icon = if d.icon.starts_with('/') { Icon::File(d.icon.clone()) } else { Icon::Themed(d.icon.clone()) };
                    }
                    p.categories = d.categories.clone();
                    p.is_app = true;
                }
            }
            Source::Flatpak | Source::AppImage => {}
        }
    }

    fn installed_sets(&self) -> (HashMap<String, String>, HashMap<String, String>) {
        let native: HashMap<String, String> = self
            .backend(Source::Native)
            .and_then(|b| b.installed().ok())
            .unwrap_or_default()
            .into_iter()
            .map(|p| (p.id.clone(), p.installed_version.unwrap_or_default()))
            .collect();
        let flatpak: HashMap<String, String> = if self.backend(Source::Flatpak).is_some() {
            Flatpak::list(true).unwrap_or_default().into_iter().map(|r| (r.id, r.version)).collect()
        } else {
            HashMap::new()
        };
        (native, flatpak)
    }

    fn component_package(
        &self,
        c: &Component,
        native_inst: &HashMap<String, String>,
        flatpak_inst: &HashMap<String, String>,
    ) -> Package {
        let (id, installed) = match c.source {
            Source::Flatpak => {
                let id = c.flatpak_id.clone().unwrap_or_else(|| c.id.clone());
                let inst = flatpak_inst.get(&id).cloned();
                (id, inst)
            }
            _ => {
                let id = c.pkgnames.first().cloned().unwrap_or_else(|| c.id.clone());
                let inst = native_inst.get(&id).cloned();
                (id, inst)
            }
        };
        let mut p = Package::new(c.source, id);
        apply_component(&mut p, c);
        p.version = c.version.clone().unwrap_or_default();
        p.installed_version = installed;
        p.origin = c.origin.clone();
        p
    }

    /// Merge packages that are the same app from different sources into one
    /// entry with `alternatives`, keeping the preferred source as primary.
    fn merge(&self, pkgs: Vec<Package>) -> Vec<Package> {
        let pref = match self.config().general.preferred_source {
            PreferredSource::Native => [Source::Native, Source::Flatpak, Source::Aur, Source::AppImage],
            PreferredSource::Flatpak => [Source::Flatpak, Source::Native, Source::Aur, Source::AppImage],
        };
        let rank = |p: &Package| {
            // An installed copy always wins, then the preferred source.
            (!p.is_installed(), pref.iter().position(|s| *s == p.source).unwrap_or(9))
        };
        let key = |p: &Package| -> Option<String> {
            if !p.is_app {
                return None;
            }
            Some(
                p.appstream_id
                    .as_deref()
                    .map(|i| i.trim_end_matches(".desktop").to_lowercase())
                    .unwrap_or_else(|| p.name.to_lowercase()),
            )
        };
        // Secondary key: display name, so "GIMP" (repo, desktop-file) and
        // "GIMP" (flatpak) merge even without AppStream ids.
        let mut groups: Vec<Vec<Package>> = Vec::new();
        let mut index: HashMap<String, usize> = HashMap::new();
        for p in pkgs {
            let k1 = key(&p);
            // Repo packages without AppStream data still join an app whose
            // name matches their package name ("firefox" ~ "Firefox").
            let k2 = if p.is_app {
                Some(format!("name:{}", p.name.to_lowercase()))
            } else if matches!(p.source, Source::Native | Source::Aur) {
                Some(format!("name:{}", p.id.to_lowercase()))
            } else {
                None
            };
            let slot = k1.as_ref().and_then(|k| index.get(k)).or_else(|| k2.as_ref().and_then(|k| index.get(k))).copied();
            match slot {
                Some(i) if !groups[i].iter().any(|q| q.source == p.source) => {
                    groups[i].push(p);
                    for k in [k1, k2].into_iter().flatten() {
                        index.entry(k).or_insert(i);
                    }
                }
                _ => {
                    let i = groups.len();
                    for k in [k1, k2].into_iter().flatten() {
                        index.entry(k).or_insert(i);
                    }
                    groups.push(vec![p]);
                }
            }
        }
        groups
            .into_iter()
            .map(|mut g| {
                g.sort_by_key(|p| rank(p));
                let mut primary = g.remove(0);
                for other in &g {
                    if !primary.is_app && other.is_app {
                        // Borrow the app's presentation for the bare repo package.
                        primary.name = other.name.clone();
                        primary.summary = other.summary.clone();
                        primary.categories = other.categories.clone();
                        primary.developer = primary.developer.take().or(other.developer.clone());
                        primary.appstream_id = other.appstream_id.clone();
                        primary.icon = other.icon.clone();
                        primary.is_app = true;
                    }
                    primary.alternatives.push(PackageRef {
                        source: other.source,
                        id: other.id.clone(),
                        origin: other.origin.clone(),
                        installed: other.is_installed(),
                    });
                    if primary.screenshots.is_empty() {
                        primary.screenshots = other.screenshots.clone();
                    }
                    if primary.icon == Icon::None || matches!(primary.icon, Icon::Themed(_)) && matches!(other.icon, Icon::File(_)) {
                        primary.icon = other.icon.clone();
                    }
                    if primary.description.len() < other.description.len() {
                        primary.description = other.description.clone();
                    }
                }
                primary
            })
            .collect()
    }

    // ------------------------------------------------------------ browse

    pub fn home(&self) -> Home {
        let cat = self.catalog();
        let (ni, fi) = self.installed_sets();
        let mut featured = Vec::new();
        for id in FEATURED {
            let comps = cat.by_id(id);
            if comps.is_empty() {
                continue;
            }
            let pkgs: Vec<Package> = comps.iter().map(|c| self.component_package(c, &ni, &fi)).collect();
            featured.extend(self.merge(pkgs).into_iter().take(1));
        }
        let mut recent: Vec<&Component> = cat
            .components
            .iter()
            .filter(|c| c.is_app() && c.release_date.is_some() && !c.screenshots.is_empty())
            .filter(|c| c.source == Source::Flatpak && (c.verified || c.developer.is_some()))
            .collect();
        recent.sort_by_key(|c| std::cmp::Reverse(c.release_date));
        let recent = recent.into_iter().take(24).map(|c| self.component_package(c, &ni, &fi)).collect();
        let mut featured = featured;
        let mut recent: Vec<Package> = recent;
        crate::icons::prepare_packages(&mut featured);
        crate::icons::prepare_packages(&mut recent);
        Home { featured, recent }
    }

    pub fn category(&self, category_id: &str) -> Vec<Package> {
        let Some((_, _, _, cats)) = CATEGORIES.iter().find(|c| c.0 == category_id) else { return vec![] };
        let cat = self.catalog();
        let (ni, fi) = self.installed_sets();
        let mut comps: Vec<&Component> = cat
            .components
            .iter()
            .filter(|c| c.is_app() && c.categories.iter().any(|x| cats.contains(&x.as_str())))
            .collect();
        // Quality first: apps with screenshots and a developer, then by name.
        comps.sort_by(|a, b| {
            let qa = (!a.screenshots.is_empty()) as u8 + a.verified as u8;
            let qb = (!b.screenshots.is_empty()) as u8 + b.verified as u8;
            qb.cmp(&qa).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
        });
        let pkgs = comps.iter().map(|c| self.component_package(c, &ni, &fi)).collect();
        let mut out = self.merge(pkgs);
        crate::icons::prepare_packages(&mut out);
        out
    }

    /// Search every enabled source. Slow sources (AUR) run in parallel.
    pub fn search(&self, query: &str) -> Vec<Package> {
        let cfg = self.config();
        let limit = cfg.general.max_results;
        let cat = self.catalog();
        let desktop = self.desktop_index();
        let sources = self.enabled_sources();
        let results: Vec<Package> = std::thread::scope(|s| {
            let handles: Vec<_> = sources
                .iter()
                .filter_map(|src| self.backend(*src))
                .map(|b| s.spawn(move || b.search(query, limit)))
                .collect();
            handles
                .into_iter()
                .flat_map(|h| match h.join() {
                    Ok(Ok(v)) => v,
                    Ok(Err(e)) => {
                        log::warn!("search failed: {e:#}");
                        vec![]
                    }
                    Err(_) => vec![],
                })
                .collect()
        });
        // Native AppStream hits whose package name did not match the query
        // (e.g. searching "photo editor").
        let mut results = results;
        let have: HashSet<(Source, String)> = results.iter().map(|p| (p.source, p.id.clone())).collect();
        let (ni, fi) = (HashMap::new(), HashMap::new());
        let mut extra: Vec<(u32, Package)> = cat
            .search(&terms(query))
            .into_iter()
            .filter(|(_, c)| c.source == Source::Native)
            .filter_map(|(sc, c)| {
                let p = self.component_package(c, &ni, &fi);
                (!have.contains(&(p.source, p.id.clone()))).then_some((sc, p))
            })
            .collect();
        extra.sort_by(|a, b| b.0.cmp(&a.0));
        if let Some(native) = self.backend(Source::Native) {
            for (_, mut p) in extra.into_iter().take(50) {
                if let Ok(d) = native.details(&p.id) {
                    p.installed_version = d.installed_version;
                    p.version = d.version;
                    results.push(p);
                }
            }
        }
        for p in results.iter_mut() {
            self.enrich(p, &cat, &desktop);
        }
        let merged = self.merge(results);
        let mut ranked = rank_results(merged, query);
        crate::icons::prepare_packages(&mut ranked);
        ranked
    }

    pub fn installed(&self) -> Vec<Package> {
        let cat = self.catalog();
        let desktop = self.desktop_index();
        let mut out = Vec::new();
        for src in self.enabled_sources() {
            if let Some(b) = self.backend(src) {
                match b.installed() {
                    Ok(v) => out.extend(v),
                    Err(e) => log::warn!("{}: {e:#}", src.label()),
                }
            }
        }
        for p in out.iter_mut() {
            self.enrich(p, &cat, &desktop);
        }
        out.sort_by_key(|p| p.name.to_lowercase());
        crate::icons::prepare_packages(&mut out);
        out
    }

    pub fn details(&self, source: Source, id: &str) -> Result<Package> {
        let Some(b) = self.backend(source) else { bail!("{} support is disabled", source.label()) };
        let mut p = b.details(id)?;
        let cat = self.catalog();
        let desktop = self.desktop_index();
        self.enrich(&mut p, &cat, &desktop);
        // Find the same app elsewhere.
        let mut alts: Vec<PackageRef> = Vec::new();
        if let Some(aid) = p.appstream_id.clone() {
            for c in cat.by_id(&aid) {
                let (src, cid) = match c.source {
                    Source::Flatpak => (Source::Flatpak, c.flatpak_id.clone().unwrap_or_else(|| c.id.clone())),
                    s => (s, c.pkgnames.first().cloned().unwrap_or_default()),
                };
                if (src, cid.as_str()) != (p.source, p.id.as_str()) && self.backend(src).is_some() {
                    let installed = self.backend(src).and_then(|b| b.details(&cid).ok()).is_some_and(|d| d.is_installed());
                    alts.push(PackageRef { source: src, id: cid, origin: c.origin.clone(), installed });
                }
            }
        }
        if p.source == Source::Flatpak && !alts.iter().any(|a| a.source == Source::Native) {
            // Heuristic: a repo package named like the app ("GIMP" -> gimp).
            let guess = p.name.to_lowercase().replace(' ', "-");
            if let Some(n) = self.backend(Source::Native)
                && let Ok(d) = n.details(&guess) {
                    alts.push(PackageRef { source: Source::Native, id: d.id, origin: d.origin, installed: d.installed_version.is_some() });
                }
        }
        if p.source == Source::Native && p.is_app && !alts.iter().any(|a| a.source == Source::Flatpak)
            && let Some(c) = cat.components.iter().find(|c| c.source == Source::Flatpak && c.name.eq_ignore_ascii_case(&p.name))
                && let Some(fid) = &c.flatpak_id {
                    if p.screenshots.is_empty() {
                        p.screenshots = c.screenshots.clone();
                    }
                    if p.description.len() < c.description.len() {
                        p.description = c.description.clone();
                    }
                    if !matches!(p.icon, Icon::File(_)) {
                        p.icon = c.icon.clone();
                    }
                    let installed = Flatpak::list(true).unwrap_or_default().iter().any(|r| &r.id == fid);
                    alts.push(PackageRef { source: Source::Flatpak, id: fid.clone(), origin: c.origin.clone(), installed });
                }
        p.alternatives = alts;
        p.icon = crate::icons::displayable(&p.icon);
        Ok(p)
    }

    pub fn pkgbuild(&self, pkgbase: &str) -> Result<String> {
        Aur::pkgbuild(pkgbase)
    }

    // ----------------------------------------------------------- updates

    /// Check every enabled source for updates, save the shared status file
    /// and return the result.
    /// Check every enabled source for updates and publish the result in the
    /// shared status. If another Haul process is checking or changing
    /// software, waits for it; when that was a check, its fresh result is
    /// used instead of checking again.
    pub fn check_updates(&self, sink: Sink) -> UpdateReport {
        let requested = now_secs();
        let (_lock, waited) = Self::lock_waiting(sink);
        if waited {
            let st = Status::load();
            if st.checked_at >= requested {
                return UpdateReport::from_status(&st);
            }
        }
        self.check_locked(sink)
    }

    /// Like [`Self::check_updates`], but returns `None` right away when
    /// another operation holds the lock (the tray tries again later).
    pub fn try_check_updates(&self, sink: Sink) -> Option<UpdateReport> {
        match OpLock::try_acquire() {
            Ok(Some(_lock)) => Some(self.check_locked(sink)),
            Ok(None) => None,
            Err(e) => {
                log::warn!("status lock unavailable ({e}); checking without it");
                Some(self.check_locked(sink))
            }
        }
    }

    /// The shared-status lock, waiting (and saying so) when it is taken.
    /// Second value: whether we had to wait. Without a usable lock file
    /// (unwritable state directory) work goes ahead unlocked.
    fn lock_waiting(sink: Sink) -> (Option<OpLock>, bool) {
        match OpLock::try_acquire() {
            Ok(Some(l)) => (Some(l), false),
            Ok(None) => {
                sink(Event::Status { text: "Waiting for another Haul operation to finish".into(), fraction: None });
                (OpLock::acquire().ok(), true)
            }
            Err(e) => {
                log::warn!("status lock unavailable: {e}");
                (None, false)
            }
        }
    }

    fn check_locked(&self, sink: Sink) -> UpdateReport {
        let cfg = self.config();
        let previous = Status::load();
        let mut busy = previous.clone();
        busy.busy = true;
        busy.save();

        let mut report = UpdateReport::default();
        let wanted = |s: Source| match s {
            Source::Native => true,
            Source::Aur => cfg.updates.check_aur,
            Source::Flatpak => cfg.updates.check_flatpak,
            Source::AppImage => cfg.updates.check_appimage,
        };
        let mut after: HashMap<Source, Option<HashMap<String, String>>> = HashMap::new();
        for src in self.enabled_sources().into_iter().filter(|s| wanted(*s)) {
            let Some(b) = self.backend(src) else { continue };
            // What is installed when the check starts: anything that changes
            // from here on (a terminal upgrade during the check) is caught
            // by comparing with the state after the check, below.
            let before = b.installed_states();
            match b.check_updates(sink) {
                Ok(mut v) => {
                    if let Some(states) = &before {
                        for u in &mut v {
                            u.installed_state = states.get(u.state_key()).cloned();
                        }
                    }
                    if !v.is_empty() {
                        after.insert(src, b.installed_states());
                    }
                    report.updates.append(&mut v)
                }
                Err(e) => {
                    sink(Event::Log(format!("{}: {e:#}", src.label())));
                    report.errors.push((src, format!("{e:#}")));
                }
            }
        }
        crate::status::prune_updates(&mut report.updates, &after);
        // A source that failed keeps what was known about it.
        crate::status::carry_over_failed(&mut report.updates, &previous.updates, &report.errors);
        // Hide what the user skipped, and forget skips that no longer apply
        // (a newer version came out, or the update was applied elsewhere).
        // Sources that failed to check keep theirs.
        let failed: Vec<Source> = report.errors.iter().map(|(s, _)| *s).collect();
        let checked = |s: Source| wanted(s) && self.backend(s).is_some() && !failed.contains(&s);
        let skipped: Vec<SkippedUpdate> = cfg
            .updates
            .skipped
            .iter()
            .filter(|s| !checked(s.source) || report.updates.iter().any(|u| s.matches(u)))
            .cloned()
            .collect();
        report.updates.retain(|u| !cfg.updates.is_skipped(u));
        if skipped != cfg.updates.skipped {
            let _ = self.store_skipped(|v| v.retain(|s| skipped.contains(s)));
        }
        // Nicer icons for native updates.
        let cat = self.catalog();
        let desktop = self.desktop_index();
        for u in report.updates.iter_mut().filter(|u| matches!(u.source, Source::Native | Source::Aur)) {
            if let Some(c) = cat.for_package(&u.id) {
                u.icon = c.icon.clone();
            } else if let Some(d) = desktop.get(&u.id)
                && !d.icon.is_empty() {
                    u.icon = Icon::Themed(d.icon.clone());
                }
        }
        crate::icons::prepare_updates(&mut report.updates);
        report.haul_update = if cfg.updates.check_haul {
            sink(Event::Status { text: "Checking for a new Haul build".into(), fraction: None });
            match crate::selfupdate::check() {
                Ok(h) => h,
                Err(e) => {
                    // Offline or rate limited: keep what was known.
                    log::warn!("Haul update check failed: {e:#}");
                    sink(Event::Log(format!("Haul: {e:#}")));
                    previous.haul_update().cloned()
                }
            }
        } else {
            None
        };
        report.reboot_required = if cfg.updates.reboot_notifications { reboot::reboot_required(&cfg) } else { None };
        Status {
            checked_at: now_secs(),
            updates: report.updates.clone(),
            reboot_required: report.reboot_required.clone(),
            errors: report.errors.clone(),
            busy: false,
            haul_update: report.haul_update.clone(),
        }
        .save();
        report
    }

    /// Remove an update from the updates list: it stays hidden, and is left
    /// out when its source is updated, until a different version is offered.
    pub fn skip_update(&self, source: Source, key: &str) -> Result<()> {
        // Called from front-end threads: do not wait behind a running update.
        let Ok(Some(_lock)) = OpLock::try_acquire() else { bail!("Haul is busy; try again when the current operation finishes") };
        let mut st = Status::load();
        let Some(u) = st.updates.iter().find(|u| u.source == source && u.state_key() == key).cloned() else {
            bail!("{key} is no longer in the updates list");
        };
        self.store_skipped(|v| {
            let s = SkippedUpdate::of(&u);
            if !v.contains(&s) {
                v.push(s);
            }
        })?;
        st.updates.retain(|x| !(x.source == source && x.state_key() == key));
        st.save();
        Ok(())
    }

    /// Updates currently skipped (see [`Self::skip_update`]).
    pub fn skipped_updates(&self) -> Vec<SkippedUpdate> {
        self.config().updates.skipped
    }

    /// Show every skipped update again. They come back with the next check.
    pub fn restore_skipped(&self) -> Result<()> {
        self.store_skipped(Vec::clear)
    }

    /// Edit the skipped list on the config as saved (another process may
    /// have changed other settings since this one loaded it).
    fn store_skipped(&self, edit: impl FnOnce(&mut Vec<SkippedUpdate>)) -> Result<()> {
        let mut cfg = Config::try_load().unwrap_or_else(|_| self.config());
        edit(&mut cfg.updates.skipped);
        cfg.save()?;
        self.set_config_in_memory(cfg)
    }

    /// Update Haul itself the way it was installed (see
    /// [`crate::selfupdate::install`]). The caller restarts the app after.
    pub fn update_haul(&self, sink: Sink) -> Result<()> {
        use crate::selfupdate::Install;
        // A package update runs the package manager: not alongside another
        // Haul operation that does.
        let _lock = matches!(crate::selfupdate::install_kind(), Install::Deb | Install::Rpm | Install::Pacman)
            .then(|| Self::lock_waiting(sink));
        if crate::selfupdate::install_kind() == Install::AppImage {
            // Integrated (Gear Lever layout): updated like any other
            // integrated AppImage, keeping its menu entry and settings.
            let target = crate::selfupdate::running_appimage().context("cannot tell which AppImage Haul runs from")?;
            let (_tmp, file) = crate::selfupdate::download_appimage(sink)?;
            sink(Event::Status { text: "Installing the new Haul".into(), fraction: None });
            let appimage = self.backends.read().unwrap().appimage.clone();
            if let Some(a) = appimage
                && a.update_file(&target, &file, sink)?
            {
                return Ok(());
            }
            return crate::selfupdate::replace_appimage(&target, &file);
        }
        crate::selfupdate::install(sink)
    }

    /// Run a transaction, then refresh the shared status. Holds the status
    /// lock throughout, so a check cannot publish a result computed before
    /// the transaction finished.
    pub fn run(&self, tx: &Transaction, sink: Sink) -> Result<()> {
        let (_lock, _) = Self::lock_waiting(sink);
        // Ask for the password at most once for the whole transaction.
        let _root = exec::privileged_scope();
        self.run_unlocked(tx, sink)
    }

    /// The ids a transaction acts on. Updating a whole source while some of
    /// its updates are skipped becomes an update of the rest by id; pacman
    /// is the exception, as it always upgrades as a whole and leaves skipped
    /// packages out itself. None when nothing is left to update.
    fn update_targets(&self, tx: &Transaction, before: &Status) -> Option<Vec<String>> {
        if tx.action != Action::Update || !tx.ids.is_empty() {
            return Some(tx.ids.clone());
        }
        let narrow = self.backend(tx.source).is_some_and(|b| b.tool() != "pacman")
            && self.config().updates.skipped.iter().any(|s| s.source == tx.source);
        if !narrow {
            return Some(Vec::new());
        }
        let mut ids: Vec<String> =
            before.updates.iter().filter(|u| u.source == tx.source && !u.is_held()).map(|u| u.id.clone()).collect();
        ids.sort();
        ids.dedup();
        (!ids.is_empty()).then_some(ids)
    }

    /// [`Self::run`] for a caller that already holds the status lock.
    fn run_unlocked(&self, tx: &Transaction, sink: Sink) -> Result<()> {
        let Some(b) = self.backend(tx.source) else { bail!("{} support is disabled", tx.source.label()) };
        let before = Status::load();
        let Some(ids) = self.update_targets(tx, &before) else {
            sink(Event::Log("Nothing to update: every pending update was skipped".into()));
            return Ok(());
        };
        let reboot_pkgs: Vec<String> = before
            .updates
            .iter()
            .filter(|u| u.needs_reboot && u.source == tx.source && !u.is_held())
            .filter(|u| ids.is_empty() || ids.contains(&u.id))
            .map(|u| u.name.clone())
            .collect();
        let text = match tx.action {
            Action::Install => "Installing",
            Action::Remove => "Removing",
            Action::Update => "Updating",
        };
        let label = match tx.source {
            Source::Native => "system packages",
            Source::Aur => "AUR packages",
            Source::Flatpak => "Flatpak apps",
            Source::AppImage => "AppImages",
        };
        sink(Event::Status { text: format!("{text} {label}…"), fraction: None });
        // Name the package being processed in the status line, whatever the tool.
        let expected = match tx.action {
            Action::Update => before
                .updates
                .iter()
                .filter(|u| u.source == tx.source && !u.is_held() && (ids.is_empty() || ids.contains(&u.id)))
                .count(),
            _ => ids.len(),
        };
        let progress = crate::progress::Progress::new(tx.action.clone(), expected);
        let tracked = |e: Event| {
            if let Event::Log(line) = &e
                && let Some(status) = progress.line(line)
            {
                sink(status);
            }
            sink(e);
        };
        let sink: Sink = &tracked;
        let result = match tx.action {
            Action::Install => b.install(&ids, sink),
            Action::Remove => b.remove(&ids, sink),
            Action::Update => b.update(&ids, sink),
        };
        if result.is_ok() && tx.action == Action::Update && !reboot_pkgs.is_empty() {
            reboot::mark_reboot_needed(&format!("Updated: {}", reboot_pkgs.join(", ")));
        }
        // Publish the effect right away, also after a failure (a transaction
        // can fail half-way) and for installs/removals (which can upgrade or
        // remove other packages): the tray and every window update at once.
        // Sources updating in parallel publish one at a time.
        let _publishing = self.publish.lock().unwrap_or_else(|p| p.into_inner());
        let mut st = Status::load();
        if result.is_ok() && tx.action == Action::Update {
            // Held-back updates were left out; they stay listed until a
            // check (or their installed state) says otherwise.
            st.updates.retain(|u| !(u.source == tx.source && !u.is_held() && (ids.is_empty() || ids.contains(&u.id))));
        }
        self.prune_status(&mut st);
        let cfg = self.config();
        st.reboot_required = if cfg.updates.reboot_notifications { reboot::reboot_required(&cfg) } else { None };
        st.save();
        result
    }

    /// Update everything from every source.
    ///
    /// Runs in three parallel lanes: system packages then AUR (sequential:
    /// AUR packages build against the updated system, and are skipped if the
    /// system update fails), Flatpak, and AppImages (both independent of the
    /// system package manager and of each other). Each source reports its
    /// own progress as [`Event::Source`]; log lines are prefixed with the
    /// source name.
    pub fn update_all(&self, sink: Sink) -> Result<()> {
        // One lock for the whole operation; the lanes run unlocked under it.
        let (_lock, _) = Self::lock_waiting(sink);
        // Every source shares one root session: one password prompt in all.
        let _root = exec::privileged_scope();
        let st = Status::load();
        let wanted = |src: Source| self.backend(src).is_some() && !(st.checked_at > 0 && st.actionable(src) == 0);
        let lanes: [&[Source]; 3] = [&[Source::Native, Source::Aur], &[Source::Flatpak], &[Source::AppImage]];

        let mut planned = Vec::new();
        for src in Source::ALL {
            if self.backend(src).is_none() {
                continue;
            }
            let state = if !wanted(src) {
                SourceState::Skipped
            } else if src == Source::Aur && wanted(Source::Native) {
                SourceState::Waiting("Waits for system packages".into())
            } else {
                SourceState::Waiting("Starting…".into())
            };
            if state != SourceState::Skipped {
                planned.push(src);
            }
            sink(Event::Source { source: src, state });
        }
        let n = planned.len();
        sink(Event::Status {
            text: format!("Updating {n} source{}…", if n == 1 { "" } else { "s" }),
            fraction: None,
        });

        let errors: Mutex<Vec<String>> = Mutex::new(Vec::new());
        std::thread::scope(|scope| {
            for lane in lanes {
                let errors = &errors;
                let wanted = &wanted;
                scope.spawn(move || {
                    let mut system_failed = false;
                    for &src in lane {
                        if !wanted(src) {
                            continue;
                        }
                        if src == Source::Aur && system_failed {
                            let msg = "Not started because the system update failed".to_string();
                            sink(Event::Source { source: src, state: SourceState::Failed(msg) });
                            continue;
                        }
                        // Tag this source's output for the shared log and its own row.
                        let lane_sink = move |e: Event| match e {
                            Event::Log(line) => sink(Event::Log(format!("[{}] {line}", src.label()))),
                            Event::Status { text, fraction } => {
                                sink(Event::Source { source: src, state: SourceState::Running { text, fraction } })
                            }
                            other => sink(other),
                        };
                        sink(Event::Source {
                            source: src,
                            state: SourceState::Running { text: "Starting…".into(), fraction: None },
                        });
                        let tx = Transaction { source: src, action: Action::Update, ids: vec![] };
                        match self.run_unlocked(&tx, &lane_sink) {
                            Ok(()) => sink(Event::Source { source: src, state: SourceState::Done }),
                            Err(e) => {
                                let msg = format!("{e:#}");
                                sink(Event::Log(format!("[{}] {msg}", src.label())));
                                sink(Event::Source { source: src, state: SourceState::Failed(msg.clone()) });
                                errors.lock().unwrap_or_else(|p| p.into_inner()).push(format!("{}: {msg}", src.label()));
                                if src == Source::Native {
                                    system_failed = true;
                                }
                            }
                        }
                    }
                });
            }
        });
        let errors = errors.into_inner().unwrap_or_else(|p| p.into_inner());
        if errors.is_empty() { Ok(()) } else { bail!(errors.join("\n")) }
    }

    /// Files whose modification time changes when installed items change,
    /// for every enabled source (package databases, Flatpak installations,
    /// AppImage files). Watched by the tray to call [`Self::prune_applied_updates`].
    pub fn state_paths(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = Vec::new();
        for src in self.enabled_sources() {
            if let Some(b) = self.backend(src) {
                for p in b.state_paths() {
                    if !v.contains(&p) {
                        v.push(p);
                    }
                }
            }
        }
        v
    }

    /// Drop updates that are no longer pending because what they apply to
    /// changed since the check: updated (by Haul or any other tool) or
    /// removed. Works the same for every source: each update carries a
    /// fingerprint of the installed item taken at check time, compared with
    /// the current one. Reads local state only, no network.
    ///
    /// `Some(true)` when the status changed, `Some(false)` when nothing was
    /// stale, `None` when another operation holds the status lock (try
    /// again later: that operation publishes its own result).
    pub fn prune_applied_updates(&self) -> Option<bool> {
        let lock = match OpLock::try_acquire() {
            Ok(Some(l)) => Some(l),
            Ok(None) => return None,
            Err(_) => None,
        };
        let mut st = Status::load();
        let changed = self.prune_status(&mut st);
        if changed {
            st.save();
        }
        drop(lock);
        Some(changed)
    }

    /// See [`Self::prune_applied_updates`]; the caller holds the lock and saves.
    fn prune_status(&self, st: &mut Status) -> bool {
        let mut current: HashMap<Source, Option<HashMap<String, String>>> = HashMap::new();
        for u in st.updates.iter().filter(|u| u.installed_state.is_some()) {
            current.entry(u.source).or_insert_with(|| self.backend(u.source).and_then(|b| b.installed_states()));
        }
        crate::status::prune_updates(&mut st.updates, &current) > 0
    }

    pub fn reboot_required(&self) -> Option<String> {
        reboot::reboot_required(&self.config())
    }

    // ------------------------------------------------------- maintenance

    pub fn orphans(&self) -> Vec<String> {
        let b = self.backends.read().unwrap();
        b.pacman.as_ref().and_then(|p| p.orphans().ok()).unwrap_or_default()
    }

    pub fn remove_orphans(&self, sink: Sink) -> Result<()> {
        exec::privileged(&["remove-orphans", self.distro.native_tool()], sink)
    }

    pub fn clean_cache(&self, sink: Sink) -> Result<()> {
        let keep = self.config().native.cache_keep_versions.to_string();
        exec::privileged(&["clean-cache", self.distro.native_tool(), &keep], sink)?;
        if self.backend(Source::Flatpak).is_some() {
            let mut cmd = std::process::Command::new("flatpak");
            cmd.args(["uninstall", "--unused", "-y", "--noninteractive"]);
            exec::stream(cmd, sink)?;
        }
        Ok(())
    }

    /// Integrate an AppImage. `duplicate` decides what happens when an app
    /// with the same name is already integrated (see [`Self::check_appimage`]).
    pub fn install_appimage(&self, file: &Path, duplicate: Option<Duplicate>, sink: Sink) -> Result<Package> {
        let b = self.backends.read().unwrap().appimage.clone();
        let Some(a) = b else { bail!("AppImage support is disabled") };
        let e = a.integrate(file, duplicate, sink)?;
        a.details(&e.id)
    }

    /// Before integrating: the AppImage's name, and whether it (or an app of
    /// the same name) is already integrated. None for other files.
    pub fn check_appimage(&self, file: &Path) -> Result<Option<FileCheck>> {
        if OpenKind::of(file) != Some(OpenKind::AppImage) {
            return Ok(None);
        }
        let b = self.backends.read().unwrap().appimage.clone();
        let Some(a) = b else { bail!("AppImage support is disabled") };
        a.check(file).map(Some)
    }

    /// Everything the preview screen shows about a file before it is opened:
    /// its details and what opening it would do (install, upgrade, ...).
    pub fn inspect_file(&self, file: &Path) -> Result<crate::fileinfo::FileInfo> {
        let file = file.canonicalize().with_context(|| format!("cannot open {}", file.display()))?;
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(kind) = OpenKind::of(&file) else {
            bail!("{name} is not an AppImage, .deb, .rpm or Arch package")
        };
        match kind {
            OpenKind::AppImage => {
                let b = self.backends.read().unwrap().appimage.clone();
                let Some(a) = b else { bail!("AppImage support is disabled") };
                Ok(crate::fileinfo::appimage_info(&file, a.preview(&file)?))
            }
            OpenKind::Deb => crate::fileinfo::package_info(&file, "deb", &self.distro, None),
            OpenKind::Rpm => crate::fileinfo::package_info(&file, "rpm", &self.distro, None),
            OpenKind::Arch => {
                let db = (self.distro.family == Family::Arch).then(|| crate::alpmdb::PacmanConf::load().db_path);
                crate::fileinfo::package_info(&file, "arch", &self.distro, db.as_deref())
            }
        }
    }

    /// Open a file from the file manager: integrate an AppImage, or install
    /// a .deb, .rpm or Arch package with the system package manager.
    pub fn open_file(&self, file: &Path, duplicate: Option<Duplicate>, sink: Sink) -> Result<()> {
        let file = file.canonicalize().with_context(|| format!("cannot open {}", file.display()))?;
        let name = file.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        let Some(kind) = OpenKind::of(&file) else {
            bail!("{name} is not an AppImage, .deb, .rpm or Arch package")
        };
        let tool = self.distro.native_tool();
        let fits = match kind {
            OpenKind::AppImage => return self.install_appimage(&file, duplicate, sink).map(|_| ()),
            OpenKind::Deb => self.distro.family == Family::Debian,
            OpenKind::Rpm => matches!(self.distro.family, Family::Fedora | Family::Suse),
            OpenKind::Arch => self.distro.family == Family::Arch,
        };
        if !fits {
            bail!(
                "{name} is {} package, which {} cannot install. Look for a version made for {}.",
                kind.label(),
                self.distro.pretty_name,
                self.distro.pretty_name
            );
        }
        let path = file.to_str().context("the file name is not valid UTF-8")?;
        let (_lock, _) = Self::lock_waiting(sink);
        let _root = exec::privileged_scope();
        sink(Event::Status { text: format!("Installing {name}…"), fraction: None });
        let result = exec::privileged(&["install-file", tool, path], sink);
        // Publish what changed (also after a failure part-way).
        let _publishing = self.publish.lock().unwrap_or_else(|p| p.into_inner());
        let mut st = Status::load();
        if self.prune_status(&mut st) {
            st.save();
        }
        result
    }

    pub fn set_appimage_update_source(&self, id: &str, value: Option<String>) -> Result<()> {
        let b = self.backends.read().unwrap().appimage.clone();
        let Some(a) = b else { bail!("AppImage support is disabled") };
        a.set_update_override(id, value)
    }
}

fn apply_component(p: &mut Package, c: &Component) {
    p.name = c.name.clone();
    if !c.summary.is_empty() {
        p.summary = c.summary.clone();
    }
    if !c.description.is_empty() {
        p.description = c.description.clone();
    }
    if c.icon != Icon::None {
        p.icon = c.icon.clone();
    }
    p.homepage = c.homepage.clone().or(p.homepage.take());
    p.license = p.license.take().or(c.license.clone());
    p.developer = c.developer.clone();
    p.categories = c.categories.clone();
    p.screenshots = c.screenshots.clone();
    p.appstream_id = Some(c.id.clone());
    p.is_app = c.is_app();
}

fn read_desktop(path: &PathBuf) -> Option<DesktopInfo> {
    let text = std::fs::read_to_string(path).ok()?;
    let mut d = DesktopInfo::default();
    let mut in_main = false;
    for line in text.lines() {
        let line = line.trim();
        if line.starts_with('[') {
            in_main = line == "[Desktop Entry]";
            continue;
        }
        if !in_main {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else { continue };
        match k.trim() {
            "Name" => d.name = v.trim().to_string(),
            "Comment" => d.comment = v.trim().to_string(),
            "Icon" => d.icon = v.trim().to_string(),
            "Categories" => d.categories = v.split(';').filter(|s| !s.is_empty()).map(String::from).collect(),
            "NoDisplay" | "Hidden" if v.trim() == "true" => return None,
            "Type" if v.trim() != "Application" => return None,
            _ => {}
        }
    }
    (!d.name.is_empty()).then_some(d)
}

/// Final ordering: exact/prefix name matches and apps first.
fn rank_results(mut v: Vec<Package>, query: &str) -> Vec<Package> {
    let q = query.trim().to_lowercase();
    let score = |p: &Package| {
        let n = p.name.to_lowercase();
        let id = p.id.to_lowercase();
        let mut s = 0i32;
        if n == q || id == q {
            s += 1000;
        } else if n.starts_with(&q) || id.starts_with(&q) {
            s += 400;
        } else if n.contains(&q) || id.contains(&q) {
            s += 150;
        }
        if p.is_app {
            s += 120;
        }
        if p.is_installed() {
            s += 10;
        }
        if p.source == Source::Aur {
            s -= 40;
        }
        s - (p.name.len() as i32).min(40)
    };
    v.sort_by_cached_key(|p| std::cmp::Reverse(score(p)));
    v
}

/// Files Haul can open from the file manager.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenKind {
    AppImage,
    Deb,
    Rpm,
    /// An Arch Linux package (`.pkg.tar.zst`, `.pkg.tar.xz`, ...).
    Arch,
}

impl OpenKind {
    /// By extension; anything else that is an AppImage counts too.
    pub fn of(path: &Path) -> Option<OpenKind> {
        let file_name = path.file_name().map(|n| n.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        if is_arch_package_name(&file_name) {
            return Some(OpenKind::Arch);
        }
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).unwrap_or_default();
        match ext.as_str() {
            "deb" => Some(OpenKind::Deb),
            "rpm" => Some(OpenKind::Rpm),
            "appimage" => Some(OpenKind::AppImage),
            _ => crate::backend::appimage::is_appimage(path).then_some(OpenKind::AppImage),
        }
    }

    fn label(self) -> &'static str {
        match self {
            OpenKind::AppImage => "an AppImage",
            OpenKind::Deb => "a Debian (.deb)",
            OpenKind::Rpm => "an RPM (.rpm)",
            OpenKind::Arch => "an Arch Linux (.pkg.tar)",
        }
    }

    /// Title for the progress dialog.
    pub fn title(path: &Path) -> String {
        let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match OpenKind::of(path) {
            Some(OpenKind::AppImage) => format!("Integrating {name}"),
            _ => format!("Installing {name}"),
        }
    }
}

/// `name-1.0-1-x86_64.pkg.tar.zst` and the other compressions makepkg uses.
pub fn is_arch_package_name(lower_file_name: &str) -> bool {
    [".pkg.tar", ".pkg.tar.zst", ".pkg.tar.xz", ".pkg.tar.gz", ".pkg.tar.bz2", ".pkg.tar.lz4", ".pkg.tar.lzo", ".pkg.tar.lrz", ".pkg.tar.z"]
        .iter()
        .any(|ext| lower_file_name.ends_with(ext))
}
