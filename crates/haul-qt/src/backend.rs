//! QObject exposed to QML. Long operations run on worker threads and report
//! back through signals carrying JSON, which QML parses with JSON.parse.

use cxx_qt::Threading;
use cxx_qt_lib::QString;
use haul_core::config::Config;
use haul_core::engine::CATEGORIES;
use haul_core::model::{Action, Event, Icon, Package, Source, SourceState, Transaction, Update};
use haul_core::status::Status;
use haul_core::Engine;
use serde_json::{Value, json};
use std::pin::Pin;
use std::sync::{Arc, OnceLock};

#[cxx_qt::bridge]
pub mod qobject {
    unsafe extern "C++" {
        include!("cxx-qt-lib/qstring.h");
        type QString = cxx_qt_lib::QString;
    }

    extern "RustQt" {
        #[qobject]
        #[qml_element]
        #[qproperty(bool, busy)]
        type Backend = super::BackendRust;

        // ------------------------------------------------ async requests
        #[qinvokable]
        #[cxx_name = "loadHome"]
        fn load_home(self: Pin<&mut Backend>);
        #[qinvokable]
        fn search(self: Pin<&mut Backend>, query: &QString);
        #[qinvokable]
        #[cxx_name = "loadCategory"]
        fn load_category(self: Pin<&mut Backend>, id: &QString);
        #[qinvokable]
        #[cxx_name = "loadInstalled"]
        fn load_installed(self: Pin<&mut Backend>);
        #[qinvokable]
        #[cxx_name = "loadDetails"]
        fn load_details(self: Pin<&mut Backend>, source: &QString, id: &QString);
        #[qinvokable]
        #[cxx_name = "checkUpdates"]
        fn check_updates(self: Pin<&mut Backend>);
        #[qinvokable]
        #[cxx_name = "fetchPkgbuild"]
        fn fetch_pkgbuild(self: Pin<&mut Backend>, base: &QString);
        #[qinvokable]
        #[cxx_name = "loadOrphans"]
        fn load_orphans(self: Pin<&mut Backend>);
        /// Before opening a file: what it is and what opening it would do
        /// (see haul_core::fileinfo). Answers with `fileChecked`.
        #[qinvokable]
        #[cxx_name = "checkFile"]
        fn check_file(self: Pin<&mut Backend>, path: &QString);
        /// kind: install | remove | update | update-all | update-haul |
        /// clean-cache | remove-orphans | open (id = file path; source =
        /// "keep" or "replace" for an AppImage whose name is taken)
        #[qinvokable]
        fn run(self: Pin<&mut Backend>, kind: &QString, source: &QString, id: &QString);

        // ------------------------------------------------- sync helpers
        #[qinvokable]
        fn status(self: &Backend) -> QString;
        /// Cheap token that changes whenever the shared status does (or a
        /// check starts/stops anywhere): poll it, reload `status` on change.
        #[qinvokable]
        #[cxx_name = "statusStamp"]
        fn status_stamp(self: &Backend) -> QString;
        #[qinvokable]
        fn environment(self: &Backend) -> QString;
        #[qinvokable]
        fn categories(self: &Backend) -> QString;
        #[qinvokable]
        #[cxx_name = "getConfig"]
        fn get_config(self: &Backend) -> QString;
        /// Returns an error message, or an empty string on success.
        #[qinvokable]
        #[cxx_name = "setConfig"]
        fn set_config(self: &Backend, json: &QString) -> QString;
        #[qinvokable]
        fn launch(self: &Backend, candidates: &QString) -> bool;
        #[qinvokable]
        #[cxx_name = "setAppImageUpdateSource"]
        fn set_appimage_update_source(self: &Backend, id: &QString, value: &QString) -> QString;
        #[qinvokable]
        #[cxx_name = "isAppImage"]
        fn is_appimage(self: &Backend, path: &QString) -> bool;
        /// Progress dialog title for a file opened from the file manager.
        #[qinvokable]
        #[cxx_name = "openTitle"]
        fn open_title(self: &Backend, path: &QString) -> QString;
        #[qinvokable]
        #[cxx_name = "flatpakRemotes"]
        fn flatpak_remotes(self: &Backend) -> QString;
        /// Remove an update from the list until a newer version comes out.
        /// Returns an error message, or an empty string on success.
        #[qinvokable]
        #[cxx_name = "skipUpdate"]
        fn skip_update(self: &Backend, source: &QString, key: &QString) -> QString;
        /// Show every skipped update again (after the next check).
        #[qinvokable]
        #[cxx_name = "restoreSkipped"]
        fn restore_skipped(self: &Backend) -> QString;
        #[qinvokable]
        #[cxx_name = "defaultRebootPackages"]
        fn default_reboot_packages(self: &Backend) -> QString;
        /// After updating Haul: start the new build once this one quits
        /// (QML quits right after).
        #[qinvokable]
        #[cxx_name = "relaunchAfterExit"]
        fn relaunch_after_exit(self: &Backend);

        // ------------------------------------------------------ signals
        #[qsignal]
        #[cxx_name = "homeLoaded"]
        fn home_loaded(self: Pin<&mut Backend>, json: QString);
        #[qsignal]
        #[cxx_name = "searchFinished"]
        fn search_finished(self: Pin<&mut Backend>, query: QString, json: QString);
        #[qsignal]
        #[cxx_name = "categoryLoaded"]
        fn category_loaded(self: Pin<&mut Backend>, id: QString, json: QString);
        #[qsignal]
        #[cxx_name = "installedLoaded"]
        fn installed_loaded(self: Pin<&mut Backend>, json: QString);
        #[qsignal]
        #[cxx_name = "detailsLoaded"]
        fn details_loaded(self: Pin<&mut Backend>, json: QString);
        #[qsignal]
        #[cxx_name = "detailsFailed"]
        fn details_failed(self: Pin<&mut Backend>, message: QString);
        #[qsignal]
        #[cxx_name = "updatesChecked"]
        fn updates_checked(self: Pin<&mut Backend>, json: QString);
        #[qsignal]
        #[cxx_name = "checkProgress"]
        fn check_progress(self: Pin<&mut Backend>, text: QString);
        #[qsignal]
        #[cxx_name = "pkgbuildLoaded"]
        fn pkgbuild_loaded(self: Pin<&mut Backend>, base: QString, text: QString, ok: bool);
        /// `json`: haul_core::fileinfo::FileInfo plus iconSource, sizes as
        /// text and the main button's label; or {"error": message}.
        #[qsignal]
        #[cxx_name = "fileChecked"]
        fn file_checked(self: Pin<&mut Backend>, path: QString, json: QString);
        #[qsignal]
        #[cxx_name = "orphansLoaded"]
        fn orphans_loaded(self: Pin<&mut Backend>, json: QString);
        #[qsignal]
        #[cxx_name = "jobLog"]
        fn job_log(self: Pin<&mut Backend>, line: QString);
        #[qsignal]
        #[cxx_name = "jobStatus"]
        fn job_status(self: Pin<&mut Backend>, text: QString, fraction: f64);
        /// One source of a multi-source operation: state is waiting, running,
        /// done, failed or skipped; fraction is -1 when unknown.
        #[qsignal]
        #[cxx_name = "jobSource"]
        fn job_source(self: Pin<&mut Backend>, source: QString, state: QString, text: QString, fraction: f64);
        #[qsignal]
        #[cxx_name = "jobFinished"]
        fn job_finished(self: Pin<&mut Backend>, ok: bool, message: QString);
    }

    impl cxx_qt::Threading for Backend {}
}

#[derive(Default)]
pub struct BackendRust {
    busy: bool,
}

fn engine() -> Arc<Engine> {
    static ENGINE: OnceLock<Arc<Engine>> = OnceLock::new();
    ENGINE.get_or_init(|| Arc::new(Engine::new(Config::load()))).clone()
}

/// Turn an icon reference into something `Kirigami.Icon` can show.
fn icon_source(i: &Icon) -> String {
    match i {
        Icon::Themed(n) => n.clone(),
        Icon::File(p) => format!("file://{p}"),
        Icon::Remote(u) => u.clone(),
        Icon::None => String::new(),
    }
}

/// Package -> JSON with QML-friendly extras.
fn pkg_json(p: &Package) -> Value {
    let mut v = serde_json::to_value(p).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert("iconSource".into(), json!(icon_source(&p.icon)));
        o.insert("installed".into(), json!(p.is_installed() || p.alternatives.iter().any(|a| a.installed)));
        o.insert("selfInstalled".into(), json!(p.is_installed()));
        o.insert("sourceLabel".into(), json!(p.source.label()));
        o.insert("installedSize".into(), json!(p.installed_size.map(haul_core::human_size)));
        o.insert("downloadSize".into(), json!(p.download_size.map(haul_core::human_size)));
        o.insert(
            "extraRows".into(),
            json!(p.extra.iter().map(|(k, v)| json!({"key": k, "value": v})).collect::<Vec<_>>()),
        );
    }
    v
}

fn pkgs_json(v: &[Package]) -> QString {
    QString::from(&Value::Array(v.iter().map(pkg_json).collect()).to_string())
}

fn update_json(u: &Update, native_label: &str) -> Value {
    let mut v = serde_json::to_value(u).unwrap_or(Value::Null);
    if let Some(o) = v.as_object_mut() {
        o.insert("iconSource".into(), json!(icon_source(&u.icon)));
        o.insert(
            "sourceLabel".into(),
            json!(if u.source == Source::Native { native_label.to_string() } else { u.source.label().to_string() }),
        );
        o.insert("size".into(), json!(u.download_size.map(haul_core::human_size)));
        o.insert("key".into(), json!(u.state_key()));
    }
    v
}

fn status_json(st: &Status) -> String {
    let e = engine();
    let label = e.native_label();
    let total: u64 = st.updates.iter().filter_map(|u| u.download_size).sum();
    json!({
        "checkedAt": st.checked_at,
        // A check is running in some Haul process (this one or the tray).
        "checking": st.checking(),
        "checkedText": haul_core::util::relative_time(st.checked_at),
        "updates": st.updates.iter().map(|u| update_json(u, &label)).collect::<Vec<_>>(),
        "reboot": st.reboot_required,
        "errors": st.errors.iter().map(|(s, e)| format!("{}: {}", s.label(), e.lines().next().unwrap_or(""))).collect::<Vec<_>>(),
        "downloadSize": if total > 0 { Some(haul_core::human_size(total)) } else { None },
        "total": st.total(),
        "skipped": e.skipped_updates().len(),
        "haulUpdate": st.haul_update().map(|h| json!({
            "title": format!("New Haul build — {}", h.summary()),
            "versions": format!("{} → {}", h.current_version(), h.new_version()),
            "howTo": h.how_to_update(),
            "installable": h.installable(),
            "url": h.url,
        })),
    })
    .to_string()
}

macro_rules! spawn_emit {
    ($self:ident, $work:expr, |$obj:ident, $res:ident| $emit:expr) => {{
        let thread = $self.qt_thread();
        std::thread::spawn(move || {
            let $res = $work;
            let _ = thread.queue(move |mut $obj| $emit);
        });
    }};
}

impl qobject::Backend {
    fn load_home(self: Pin<&mut Self>) {
        spawn_emit!(self, {
            let e = engine();
            e.load_catalog();
            let h = e.home();
            json!({
                "featured": h.featured.iter().map(pkg_json).collect::<Vec<_>>(),
                "recent": h.recent.iter().map(pkg_json).collect::<Vec<_>>(),
            }).to_string()
        }, |obj, s| obj.as_mut().home_loaded(QString::from(&s)));
    }

    fn search(self: Pin<&mut Self>, query: &QString) {
        let q = query.to_string();
        spawn_emit!(self, { let r = engine().search(&q); (q, pkgs_json(&r)) },
            |obj, r| obj.as_mut().search_finished(QString::from(&r.0), r.1));
    }

    fn load_category(self: Pin<&mut Self>, id: &QString) {
        let id = id.to_string();
        spawn_emit!(self, { let r = engine().category(&id); (id, pkgs_json(&r)) },
            |obj, r| obj.as_mut().category_loaded(QString::from(&r.0), r.1));
    }

    fn load_installed(self: Pin<&mut Self>) {
        spawn_emit!(self, pkgs_json(&engine().installed()), |obj, r| obj.as_mut().installed_loaded(r));
    }

    fn load_details(self: Pin<&mut Self>, source: &QString, id: &QString) {
        let (src, id) = (Source::parse(&source.to_string()).unwrap_or(Source::Native), id.to_string());
        spawn_emit!(self, engine().details(src, &id).map(|p| pkg_json(&p).to_string()).map_err(|e| format!("{e:#}")),
            |obj, r| match r {
                Ok(j) => obj.as_mut().details_loaded(QString::from(&j)),
                Err(e) => obj.as_mut().details_failed(QString::from(&e)),
            });
    }

    fn check_updates(self: Pin<&mut Self>) {
        let thread = self.qt_thread();
        std::thread::spawn(move || {
            let t2 = thread.clone();
            let sink = move |e: Event| {
                if let Event::Status { text, .. } = e {
                    let _ = t2.queue(move |mut o| o.as_mut().check_progress(QString::from(&text)));
                }
            };
            engine().check_updates(&sink);
            let st = status_json(&Status::load());
            let _ = thread.queue(move |mut o| o.as_mut().updates_checked(QString::from(&st)));
        });
    }

    fn fetch_pkgbuild(self: Pin<&mut Self>, base: &QString) {
        let base = base.to_string();
        spawn_emit!(self, { let r = engine().pkgbuild(&base); (base, r) }, |obj, r| match r.1 {
            Ok(t) => obj.as_mut().pkgbuild_loaded(QString::from(&r.0), QString::from(&t), true),
            Err(e) => obj.as_mut().pkgbuild_loaded(QString::from(&r.0), QString::from(&format!("{e:#}")), false),
        });
    }

    fn check_file(self: Pin<&mut Self>, path: &QString) {
        let path = path.to_string();
        spawn_emit!(
            self,
            {
                let json = match engine().inspect_file(std::path::Path::new(&path)) {
                    Ok(i) => {
                        let mut v = serde_json::to_value(&i).unwrap_or(Value::Null);
                        if let Some(o) = v.as_object_mut() {
                            o.insert("iconSource".into(), json!(icon_source(&i.icon)));
                            o.insert("fileSizeText".into(), json!(haul_core::human_size(i.file_size)));
                            o.insert("installedSizeText".into(), json!(i.installed_size.map(haul_core::human_size).unwrap_or_default()));
                            o.insert("verb".into(), json!(i.plan.verb()));
                        }
                        v.to_string()
                    }
                    Err(e) => json!({ "error": format!("{e:#}") }).to_string(),
                };
                (path, json)
            },
            |obj, r| obj.as_mut().file_checked(QString::from(&r.0), QString::from(&r.1))
        );
    }

    fn load_orphans(self: Pin<&mut Self>) {
        spawn_emit!(self, json!(engine().orphans()).to_string(), |obj, r| obj.as_mut().orphans_loaded(QString::from(&r)));
    }

    fn run(mut self: Pin<&mut Self>, kind: &QString, source: &QString, id: &QString) {
        if *self.busy() {
            return;
        }
        self.as_mut().set_busy(true);
        let (kind, source, id) = (kind.to_string(), source.to_string(), id.to_string());
        let thread = self.qt_thread();
        std::thread::spawn(move || {
            let t2 = thread.clone();
            // One queued call per batch (see haul_core::batch): queuing every
            // line or progress tick on its own froze the window.
            let deliver = move |b: haul_core::batch::Batch| {
                let log = (!b.log.is_empty()).then(|| b.log.join("\n"));
                let sources: Vec<_> = b
                    .sources
                    .into_iter()
                    .map(|(source, state)| {
                        let (state, text, fraction) = match state {
                            SourceState::Waiting(why) => ("waiting", why, -1.0),
                            SourceState::Running { text, fraction } => ("running", text, fraction.unwrap_or(-1.0)),
                            SourceState::Done => ("done", String::new(), 1.0),
                            SourceState::Failed(e) => ("failed", e, -1.0),
                            SourceState::Skipped => ("skipped", String::new(), -1.0),
                        };
                        (source.as_str(), state, text, fraction)
                    })
                    .collect();
                let status = b.status;
                let _ = t2.queue(move |mut o| {
                    if let Some(l) = log {
                        o.as_mut().job_log(QString::from(&l));
                    }
                    for (source, state, text, fraction) in sources {
                        o.as_mut().job_source(QString::from(source), QString::from(state), QString::from(&text), fraction);
                    }
                    if let Some((text, fraction)) = status {
                        o.as_mut().job_status(QString::from(&text), fraction.unwrap_or(-1.0));
                    }
                });
            };
            let r = haul_core::batch::batched(deliver, |sink| {
                let e = engine();
                let src = Source::parse(&source).unwrap_or(Source::Native);
                let tx = |action| Transaction { source: src, action, ids: if id.is_empty() { vec![] } else { vec![id.clone()] } };
                match kind.as_str() {
                    "install" => e.run(&tx(Action::Install), sink),
                    "remove" => e.run(&tx(Action::Remove), sink),
                    "update" => e.run(&tx(Action::Update), sink),
                    "update-all" => e.update_all(sink),
                    "update-haul" => e.update_haul(sink),
                    "clean-cache" => e.clean_cache(sink),
                    "remove-orphans" => e.remove_orphans(sink),
                    "open" => {
                        use haul_core::backend::appimage::Duplicate;
                        let dup = match source.as_str() {
                            "keep" => Some(Duplicate::Keep),
                            "replace" => Some(Duplicate::Replace),
                            _ => None,
                        };
                        e.open_file(std::path::Path::new(&id), dup, sink)
                    }
                    // Snapshot mode only (renders the progress dialog).
                    "demo" if std::env::var_os("HAUL_SNAPSHOT").is_some() => haul_core::util::demo_job(sink),
                    other => Err(anyhow::anyhow!("unknown operation {other}")),
                }
            });
            let (ok, msg) = match r {
                Ok(()) => (true, String::new()),
                Err(err) => (false, format!("{err:#}")),
            };
            let _ = thread.queue(move |mut o| {
                o.as_mut().set_busy(false);
                o.as_mut().job_finished(ok, QString::from(&msg));
            });
        });
    }

    fn status(&self) -> QString {
        QString::from(&status_json(&Status::load()))
    }

    fn status_stamp(&self) -> QString {
        let m = Status::modified().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0);
        // `busy` alone is not enough: a crashed check leaves it set; the lock tells.
        let checking = Status::load().checking();
        QString::from(&format!("{m}:{checking}"))
    }

    fn environment(&self) -> QString {
        let e = engine();
        QString::from(
            &json!({
                "family": e.distro.family,
                "distro": e.distro.pretty_name,
                "nativeTool": e.distro.native_tool(),
                "nativeLabel": e.native_label(),
                "paru": e.paru_available(),
                "appstreamOk": e.native_appstream_available(),
                "appstreamPackage": e.appstream_data_package(),
                "sources": e.enabled_sources().iter().map(|s| json!({"id": s.as_str(), "label": s.label()})).collect::<Vec<_>>(),
                "reboot": e.reboot_required(),
                "gearleverFolder": haul_core::gearlever::default_folder().display().to_string(),
            })
            .to_string(),
        )
    }

    fn categories(&self) -> QString {
        let v: Vec<Value> = CATEGORIES.iter().map(|(id, label, icon, _)| json!({"id": id, "label": label, "icon": icon})).collect();
        QString::from(&Value::Array(v).to_string())
    }

    fn get_config(&self) -> QString {
        QString::from(&serde_json::to_string(&engine().config()).unwrap_or_default())
    }

    fn set_config(&self, json: &QString) -> QString {
        let r = serde_json::from_str::<Config>(&json.to_string())
            .map_err(anyhow::Error::from)
            .and_then(|c| {
                let autostart = c.tray.autostart;
                engine().set_config(c)?;
                if autostart {
                    haul_core::autostart::start_tray();
                }
                Ok(())
            });
        QString::from(&r.err().map(|e| format!("{e:#}")).unwrap_or_default())
    }

    fn launch(&self, candidates: &QString) -> bool {
        let c: Vec<String> = serde_json::from_str(&candidates.to_string()).unwrap_or_default();
        haul_core::util::launch_desktop(&c)
    }

    fn set_appimage_update_source(&self, id: &QString, value: &QString) -> QString {
        let r = engine().set_appimage_update_source(&id.to_string(), Some(value.to_string()));
        QString::from(&r.err().map(|e| format!("{e:#}")).unwrap_or_default())
    }

    fn is_appimage(&self, path: &QString) -> bool {
        let p = path.to_string();
        let p = p.strip_prefix("file://").unwrap_or(&p);
        haul_core::backend::appimage::is_appimage(std::path::Path::new(p))
    }

    fn open_title(&self, path: &QString) -> QString {
        QString::from(&haul_core::engine::OpenKind::title(std::path::Path::new(&path.to_string())))
    }

    fn default_reboot_packages(&self) -> QString {
        QString::from(&json!(haul_core::reboot::DEFAULT_REBOOT_PACKAGES).to_string())
    }

    fn relaunch_after_exit(&self) {
        haul_core::selfupdate::relaunch_after_exit("updates");
    }

    fn skip_update(&self, source: &QString, key: &QString) -> QString {
        let r = match Source::parse(&source.to_string()) {
            Some(s) => engine().skip_update(s, &key.to_string()),
            None => Err(anyhow::anyhow!("unknown source {source}")),
        };
        QString::from(&r.err().map(|e| format!("{e:#}")).unwrap_or_default())
    }

    fn restore_skipped(&self) -> QString {
        QString::from(&engine().restore_skipped().err().map(|e| format!("{e:#}")).unwrap_or_default())
    }

    fn flatpak_remotes(&self) -> QString {
        QString::from(&json!(haul_core::backend::flatpak::Flatpak::remotes()).to_string())
    }
}

