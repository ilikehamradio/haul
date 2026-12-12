//! Shared application state and the transaction runner.

use adw::prelude::*;
use gtk::{gio, glib};
use haul_core::batch::Batch;
use haul_core::model::{Action, Event, Source, SourceState, Transaction};
use haul_core::Engine;
use haul_core::backend::appimage::Duplicate;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Characters of job output kept in the progress dialog.
const LOG_LIMIT: i32 = 200_000;

/// Long running operations the GUI can start.
pub enum Job {
    Tx(Transaction),
    UpdateAll,
    /// Haul itself, the way it was installed; the app restarts after.
    UpdateHaul,
    CleanCache,
    RemoveOrphans,
    /// An AppImage, .deb or .rpm to integrate or install; for an AppImage,
    /// what to do when an app of the same name is integrated.
    OpenFile(PathBuf, Option<Duplicate>),
    /// Snapshot mode only: fake progress for rendering the dialog.
    Demo,
}

pub struct App {
    pub engine: Arc<Engine>,
    pub window: adw::ApplicationWindow,
    pub nav: adw::NavigationView,
    pub toasts: adw::ToastOverlay,
    pub stack: adw::ViewStack,
    pub banner: adw::Banner,
    pub busy: Cell<bool>,
    /// A category is being loaded (ignore repeated clicks meanwhile).
    pub loading_category: Cell<bool>,
    /// Called after every finished job so pages can reload.
    pub listeners: RefCell<Vec<Box<dyn Fn()>>>,
}

impl App {
    pub fn toast(&self, text: &str) {
        let t = adw::Toast::new(text);
        t.set_timeout(4);
        self.toasts.add_toast(t);
    }

    /// Where the user is: the current section, then each pushed page title
    /// ("Explore › Programming").
    pub fn trail(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(child) = self.stack.visible_child() {
            parts.push(self.stack.page(&child).title().map(|t| t.to_string()).unwrap_or_default());
        }
        let pages = self.nav.navigation_stack();
        for i in 1..pages.n_items() {
            if let Some(p) = pages.item(i).and_downcast::<adw::NavigationPage>() {
                parts.push(p.title().to_string());
            }
        }
        parts.retain(|p| !p.is_empty());
        parts.join(" › ")
    }

    /// Header for a drill-down page: the page title, with the trail that led
    /// here as its subtitle (GNOME's two-line title; back is the back button).
    /// Call before pushing `page`.
    pub fn drill_header(&self, page: &adw::NavigationPage) -> adw::HeaderBar {
        let title = adw::WindowTitle::new(&page.title(), &self.trail());
        page.bind_property("title", &title, "title").sync_create().build();
        let hb = adw::HeaderBar::new();
        hb.set_title_widget(Some(&title));
        hb
    }

    pub fn on_changed(&self, f: impl Fn() + 'static) {
        self.listeners.borrow_mut().push(Box::new(f));
    }

    pub fn changed(&self) {
        for l in self.listeners.borrow().iter() {
            l();
        }
    }

    /// Run blocking work off the main thread, then `done` on it.
    pub fn spawn<T: Send + 'static>(
        work: impl FnOnce() -> T + Send + 'static,
        done: impl FnOnce(T) + 'static,
    ) {
        glib::spawn_future_local(async move {
            if let Ok(v) = gio::spawn_blocking(work).await {
                done(v);
            }
        });
    }

    /// Integrate an AppImage or install a .deb/.rpm. Like Gear Lever, asks
    /// first when an app with the same name is already integrated.
    pub fn open_file(self: &Rc<Self>, path: PathBuf) {
        let title = haul_core::engine::OpenKind::title(&path);
        let app = self.clone();
        let engine = self.engine.clone();
        let p = path.clone();
        App::spawn(
            move || engine.check_appimage(&p).ok().flatten(),
            move |check| match check {
                Some(c) if c.integrated.is_some() => app.toast(&format!("{} is already integrated", c.name)),
                Some(c) if c.same_name.is_some() => app.ask_duplicate(&c.name, path, title),
                // Errors (unreadable file, ...) show in the job's dialog.
                _ => app.run_job(&title, Job::OpenFile(path, None), || {}),
            },
        );
    }

    fn ask_duplicate(self: &Rc<Self>, name: &str, path: PathBuf, title: String) {
        let d = adw::AlertDialog::new(
            Some(&format!("Conflict with “{name}”")),
            Some("There is already an app with the same name, how do you want to proceed? A replaced AppImage is moved to the trash."),
        );
        d.add_response("cancel", "Cancel");
        d.add_response("keep", "Keep both");
        d.add_response("replace", "Replace");
        d.set_response_appearance("replace", adw::ResponseAppearance::Suggested);
        d.set_default_response(Some("replace"));
        d.set_close_response("cancel");
        let app = self.clone();
        d.connect_response(None, move |_, resp| {
            let dup = match resp {
                "keep" => Duplicate::Keep,
                "replace" => Duplicate::Replace,
                _ => return,
            };
            app.run_job(&title, Job::OpenFile(path.clone(), Some(dup)), || {});
        });
        d.present(Some(&self.window));
    }

    pub fn show_error(&self, heading: &str, body: &str) {
        let d = adw::AlertDialog::new(Some(heading), Some(body));
        d.add_response("ok", "OK");
        d.present(Some(&self.window));
    }

    /// Install/remove/update with a progress dialog. `after` runs on success.
    pub fn run_job(self: &Rc<Self>, title: &str, job: Job, after: impl Fn() + 'static) {
        if self.busy.get() {
            self.toast("Another operation is still running");
            return;
        }
        self.busy.set(true);

        let dialog = adw::Dialog::new();
        dialog.set_title(title);
        dialog.set_content_width(560);
        dialog.set_can_close(false);
        let tv = adw::ToolbarView::new();
        let hb = adw::HeaderBar::new();
        hb.set_show_end_title_buttons(false);
        tv.add_top_bar(&hb);
        let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
        body.set_margin_top(6);
        body.set_margin_bottom(24);
        body.set_margin_start(24);
        body.set_margin_end(24);
        let status = gtk::Label::new(Some("Starting…"));
        status.set_xalign(0.0);
        status.add_css_class("heading");
        status.set_wrap(true);
        let bar = gtk::ProgressBar::new();
        bar.set_pulse_step(0.08);
        // One row per source when several update at once (Update All).
        let sources_list = gtk::ListBox::new();
        sources_list.add_css_class("boxed-list");
        sources_list.set_selection_mode(gtk::SelectionMode::None);
        sources_list.set_visible(false);
        let source_rows: Rc<RefCell<Vec<(Source, SourceRow)>>> = Rc::new(RefCell::new(Vec::new()));
        let log_buf = gtk::TextBuffer::new(None);
        let log_view = gtk::TextView::with_buffer(&log_buf);
        log_view.set_editable(false);
        log_view.set_cursor_visible(false);
        log_view.set_monospace(true);
        log_view.add_css_class("log-view");
        log_view.set_wrap_mode(gtk::WrapMode::WordChar);
        let scroller = gtk::ScrolledWindow::new();
        scroller.set_min_content_height(220);
        scroller.set_vexpand(true);
        scroller.set_child(Some(&log_view));
        let frame = gtk::Frame::new(None);
        frame.set_child(Some(&scroller));
        let expander = gtk::Expander::new(Some("Details"));
        expander.set_child(Some(&frame));
        let close = gtk::Button::with_label("Close");
        close.add_css_class("pill");
        close.set_halign(gtk::Align::Center);
        close.set_visible(false);
        body.append(&status);
        body.append(&bar);
        body.append(&sources_list);
        body.append(&expander);
        body.append(&close);
        tv.set_content(Some(&body));
        dialog.set_child(Some(&tv));
        dialog.present(Some(&self.window));
        {
            let d = dialog.clone();
            close.connect_clicked(move |_| {
                d.set_can_close(true);
                d.close();
            });
        }

        let pulse = {
            let bar = bar.clone();
            let rows = source_rows.clone();
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
                // A pulse step of 0 marks determinate progress.
                if bar.pulse_step() > 0.0 {
                    bar.pulse();
                }
                for (_, r) in rows.borrow().iter() {
                    if r.bar.is_visible() && r.bar.pulse_step() > 0.0 {
                        r.bar.pulse();
                    }
                }
                glib::ControlFlow::Continue
            })
        };
        let pulse = Rc::new(RefCell::new(Some(pulse)));

        // Events arrive in batches (see haul_core::batch): handling every
        // line or progress tick on its own kept the main loop too busy.
        let (tx, rx) = async_channel::unbounded::<Batch>();
        let engine = self.engine.clone();
        let result = std::sync::Arc::new(std::sync::Mutex::new(None::<Result<(), String>>));
        let result2 = result.clone();
        std::thread::spawn(move || {
            let deliver = move |b: Batch| {
                let _ = tx.send_blocking(b);
            };
            let r = haul_core::batch::batched(deliver, |sink| match job {
                Job::Tx(t) => engine.run(&t, sink),
                Job::UpdateAll => engine.update_all(sink),
                Job::UpdateHaul => engine.update_haul(sink),
                Job::CleanCache => engine.clean_cache(sink),
                Job::RemoveOrphans => engine.remove_orphans(sink),
                Job::OpenFile(p, dup) => engine.open_file(&p, dup, sink),
                Job::Demo => haul_core::util::demo_job(sink),
            });
            *result2.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            // Dropping the sender (with `deliver`) ends the receive loop.
        });

        let app = self.clone();
        glib::spawn_future_local(async move {
            let mut end = log_buf.end_iter();
            while let Ok(batch) = rx.recv().await {
                if !batch.log.is_empty() {
                    let mut text = batch.log.join("\n");
                    text.push('\n');
                    log_buf.insert(&mut end, &text);
                    // Keep only the tail: a huge buffer is slow to lay out.
                    let excess = log_buf.char_count() - LOG_LIMIT;
                    if excess > 0 {
                        let mut cut = log_buf.iter_at_offset(excess + LOG_LIMIT / 4);
                        cut.forward_line();
                        log_buf.delete(&mut log_buf.start_iter(), &mut cut);
                        end = log_buf.end_iter();
                    }
                    let mark = log_buf.create_mark(None, &log_buf.end_iter(), false);
                    log_view.scroll_mark_onscreen(&mark);
                    log_buf.delete_mark(&mark);
                }
                let events = batch
                    .sources
                    .into_iter()
                    .map(|(source, state)| Event::Source { source, state })
                    .chain(batch.status.map(|(text, fraction)| Event::Status { text, fraction }));
                for ev in events {
                    match ev {
                        Event::Log(_) => {}
                        Event::Status { text, fraction } => {
                            status.set_text(&text);
                            // With per-source rows the main bar shows the overall progress.
                            if !sources_list.is_visible() {
                                match fraction {
                                    Some(f) => {
                                        bar.set_pulse_step(0.0);
                                        bar.set_fraction(f.clamp(0.0, 1.0));
                                    }
                                    None => bar.set_pulse_step(0.08),
                                }
                            }
                        }
                        Event::Source { source, state } => {
                            sources_list.set_visible(true);
                            let mut rows = source_rows.borrow_mut();
                            if !rows.iter().any(|(s, _)| *s == source) {
                                let r = SourceRow::new(source);
                                sources_list.append(&r.row);
                                rows.push((source, r));
                            }
                            if let Some((_, r)) = rows.iter_mut().find(|(s, _)| *s == source) {
                                r.set(&state);
                            }
                            // Overall progress: the mean of the sources that have work.
                            let active: Vec<f64> = rows.iter().filter_map(|(_, r)| r.progress).collect();
                            if !active.is_empty() {
                                bar.set_pulse_step(0.0);
                                bar.set_fraction(active.iter().sum::<f64>() / active.len() as f64);
                            }
                        }
                    }
                }
            }
            if let Some(id) = pulse.borrow_mut().take() {
                id.remove();
            }
            app.busy.set(false);
            let r = result.lock().unwrap().take().unwrap_or(Err("the operation was interrupted".into()));
            match r {
                Ok(()) => {
                    bar.set_pulse_step(0.0);
                    bar.set_fraction(1.0);
                    dialog.set_can_close(true);
                    dialog.close();
                    app.toast("Done");
                    after();
                }
                Err(e) => {
                    status.set_text("The operation failed");
                    status.add_css_class("error");
                    bar.set_visible(false);
                    let mut end = log_buf.end_iter();
                    log_buf.insert(&mut end, &format!("\n{e}\n"));
                    expander.set_expanded(true);
                    close.set_visible(true);
                    dialog.set_can_close(true);
                }
            }
            app.changed();
            app.refresh_banner();
        });
    }

    /// Update Haul itself, then restart on the Updates page running the
    /// new build. The new window takes focus (KWin focuses new windows),
    /// so while Haul is in the background the restart waits until the
    /// user comes back to it.
    pub fn update_haul(self: &Rc<Self>) {
        let app = self.clone();
        self.run_job("Updating Haul", Job::UpdateHaul, move || {
            let restart = |w: &adw::ApplicationWindow| {
                haul_core::selfupdate::relaunch_after_exit("updates");
                if let Some(a) = w.application() {
                    a.quit();
                }
            };
            if app.window.is_active() {
                restart(&app.window);
                return;
            }
            let done = Cell::new(false);
            app.window.connect_is_active_notify(move |w| {
                if w.is_active() && !done.replace(true) {
                    restart(w);
                }
            });
        });
    }

    /// Update all packages, then Haul itself when it can (last: the app
    /// restarts after it).
    pub fn update_everything(self: &Rc<Self>) {
        let app = self.clone();
        self.run_job("Updating Everything", Job::UpdateAll, move || {
            if haul_core::status::Status::load().haul_update().is_some_and(|h| h.installable()) {
                app.update_haul();
            }
        });
    }

    /// Install, possibly after showing the PKGBUILD for review (AUR).
    pub fn install(self: &Rc<Self>, source: Source, id: &str, origin: &str, name: &str, after: impl Fn() + 'static) {
        let id_arg = if source == Source::Flatpak && !origin.is_empty() { format!("{origin}::{id}") } else { id.to_string() };
        let tx = Transaction { source, action: Action::Install, ids: vec![id_arg] };
        let title = format!("Installing {name}");
        if source == Source::Aur && self.engine.config().aur.review_pkgbuild {
            self.review_pkgbuild(id.to_string(), title, tx, after);
        } else {
            self.run_job(&title, Job::Tx(tx), after);
        }
    }

    pub fn remove(self: &Rc<Self>, source: Source, id: &str, name: &str, after: impl Fn() + 'static) {
        let d = adw::AlertDialog::new(Some(&format!("Remove {name}?")), Some("The application and the data it installed system-wide will be removed. Your personal files are kept."));
        d.add_response("cancel", "Cancel");
        d.add_response("remove", "Remove");
        d.set_response_appearance("remove", adw::ResponseAppearance::Destructive);
        d.set_default_response(Some("cancel"));
        let app = self.clone();
        let (id, name) = (id.to_string(), name.to_string());
        let after = Rc::new(after);
        d.connect_response(None, move |_, resp| {
            if resp == "remove" {
                let tx = Transaction { source, action: Action::Remove, ids: vec![id.clone()] };
                let after = after.clone();
                app.run_job(&format!("Removing {name}"), Job::Tx(tx), move || after());
            }
        });
        d.present(Some(&self.window));
    }

    fn review_pkgbuild(self: &Rc<Self>, pkg: String, title: String, tx: Transaction, after: impl Fn() + 'static) {
        let app = self.clone();
        let engine = self.engine.clone();
        let base = pkg.clone();
        App::spawn(
            move || {
                let base = engine.details(Source::Aur, &base).ok()
                    .and_then(|p| p.extra.iter().find(|(k, _)| k == "Package base").map(|(_, v)| v.clone()))
                    .unwrap_or(base);
                engine.pkgbuild(&base)
            },
            move |res| {
                let text = match res {
                    Ok(t) => t,
                    Err(e) => {
                        app.show_error("Could not download the PKGBUILD", &format!("{e:#}"));
                        return;
                    }
                };
                let d = adw::Dialog::new();
                d.set_title(&format!("Review PKGBUILD — {pkg}"));
                d.set_content_width(760);
                d.set_content_height(620);
                let tv = adw::ToolbarView::new();
                tv.add_top_bar(&adw::HeaderBar::new());
                let buf = gtk::TextBuffer::new(None);
                buf.set_text(&text);
                let view = gtk::TextView::with_buffer(&buf);
                view.set_editable(false);
                view.set_monospace(true);
                view.add_css_class("log-view");
                let sw = gtk::ScrolledWindow::new();
                sw.set_vexpand(true);
                sw.set_child(Some(&view));
                let warn = adw::Banner::new("AUR packages are user produced content. Check the PKGBUILD before building.");
                warn.set_revealed(true);
                let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
                buttons.set_halign(gtk::Align::End);
                buttons.set_margin_top(12);
                buttons.set_margin_bottom(12);
                buttons.set_margin_end(12);
                buttons.set_margin_start(12);
                let cancel = gtk::Button::with_label("Cancel");
                let ok = gtk::Button::with_label("Build and Install");
                ok.add_css_class("suggested-action");
                buttons.append(&cancel);
                buttons.append(&ok);
                let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
                content.append(&warn);
                content.append(&sw);
                content.append(&buttons);
                tv.set_content(Some(&content));
                d.set_child(Some(&tv));
                {
                    let d = d.clone();
                    cancel.connect_clicked(move |_| {
                        d.close();
                    });
                }
                let tx = RefCell::new(Some(tx));
                let after = Rc::new(after);
                let d2 = d.clone();
                let app2 = app.clone();
                ok.connect_clicked(move |_| {
                    d2.close();
                    if let Some(tx) = tx.borrow_mut().take() {
                        let after = after.clone();
                        app2.run_job(&title, Job::Tx(tx), move || after());
                    }
                });
                d.present(Some(&app.window));
            },
        );
    }

    /// Show/hide the window banner (reboot recommended, missing AppStream data).
    pub fn refresh_banner(self: &Rc<Self>) {
        let engine = self.engine.clone();
        let app = self.clone();
        App::spawn(
            move || (engine.reboot_required(), engine.native_appstream_available(), engine.appstream_data_package()),
            move |(reboot, has_as, pkg)| {
                if let Some(r) = reboot {
                    app.banner.set_title(&format!("Restart recommended — {r}"));
                    app.banner.set_button_label(None);
                    app.banner.set_revealed(true);
                } else if !has_as && pkg.is_some() {
                    app.banner.set_title(&format!(
                        "Install “{}” to show icons and screenshots for system packages",
                        pkg.unwrap()
                    ));
                    app.banner.set_button_label(Some("Install"));
                    app.banner.set_revealed(true);
                } else {
                    app.banner.set_revealed(false);
                }
            },
        );
    }

    /// Launch an installed application through its desktop file.
    pub fn launch(&self, candidates: &[String]) -> bool {
        let all = gio::AppInfo::all();
        for c in candidates {
            let id = if c.ends_with(".desktop") { c.clone() } else { format!("{c}.desktop") };
            let found = all.iter().find(|a| a.id().is_some_and(|i| i.eq_ignore_ascii_case(&id)));
            if let Some(info) = found
                && info.launch(&[], None::<&gio::AppLaunchContext>).is_ok() {
                    return true;
                }
        }
        false
    }
}

/// Name of a source in the progress list.
fn lane_label(source: Source) -> &'static str {
    match source {
        Source::Native => "System Packages",
        Source::Aur => "AUR",
        Source::Flatpak => "Flatpak",
        Source::AppImage => "AppImages",
    }
}

/// A row in the progress dialog showing one source of an "Update All".
struct SourceRow {
    row: adw::ActionRow,
    icon: gtk::Image,
    spinner: gtk::Spinner,
    bar: gtk::ProgressBar,
    /// 0.0-1.0 for sources with work to do, `None` when skipped.
    progress: Option<f64>,
}

impl SourceRow {
    fn new(source: Source) -> SourceRow {
        let row = adw::ActionRow::new();
        row.set_use_markup(false);
        row.set_title(lane_label(source));
        row.set_subtitle_lines(1);
        let icon = gtk::Image::new();
        icon.set_pixel_size(16);
        let spinner = gtk::Spinner::new();
        spinner.set_visible(false);
        let prefix = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        prefix.set_valign(gtk::Align::Center);
        prefix.set_size_request(16, 16);
        prefix.append(&icon);
        prefix.append(&spinner);
        row.add_prefix(&prefix);
        let bar = gtk::ProgressBar::new();
        bar.set_valign(gtk::Align::Center);
        bar.set_size_request(120, -1);
        bar.set_pulse_step(0.08);
        bar.set_visible(false);
        row.add_suffix(&bar);
        SourceRow { row, icon, spinner, bar, progress: Some(0.0) }
    }

    fn show_icon(&self, name: &str, class: Option<&str>) {
        self.spinner.stop();
        self.spinner.set_visible(false);
        self.icon.set_visible(true);
        self.icon.set_icon_name(Some(name));
        for c in ["success", "error", "dim-label"] {
            self.icon.remove_css_class(c);
        }
        if let Some(c) = class {
            self.icon.add_css_class(c);
        }
    }

    fn set(&mut self, state: &SourceState) {
        match state {
            SourceState::Waiting(why) => {
                self.show_icon("alarm-symbolic", Some("dim-label"));
                self.row.set_subtitle(why);
                self.bar.set_visible(false);
                self.progress = Some(0.0);
            }
            SourceState::Running { text, fraction } => {
                self.icon.set_visible(false);
                self.spinner.set_visible(true);
                self.spinner.start();
                self.row.set_subtitle(text);
                self.bar.set_visible(true);
                match fraction {
                    Some(f) => {
                        self.bar.set_pulse_step(0.0);
                        self.bar.set_fraction(f.clamp(0.0, 1.0));
                        self.progress = Some(f.clamp(0.0, 1.0));
                    }
                    None => {
                        self.bar.set_pulse_step(0.08);
                        self.progress = Some(self.progress.unwrap_or(0.0));
                    }
                }
            }
            SourceState::Done => {
                self.show_icon("object-select-symbolic", Some("success"));
                self.row.set_subtitle("Updated");
                self.bar.set_visible(false);
                self.progress = Some(1.0);
            }
            SourceState::Failed(msg) => {
                self.show_icon("emblem-important-symbolic", Some("error"));
                self.row.set_subtitle(msg.lines().next().unwrap_or("Failed"));
                self.bar.set_visible(false);
                self.progress = Some(1.0);
            }
            SourceState::Skipped => {
                self.show_icon("action-unavailable-symbolic", Some("dim-label"));
                self.row.set_subtitle("Nothing to update");
                self.bar.set_visible(false);
                self.progress = None;
            }
        }
    }
}
