//! Shared application state and the transaction runner.

use adw::prelude::*;
use gtk::{gio, glib};
use haul_core::model::{Action, Event, Source, Transaction};
use haul_core::Engine;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

/// Long running operations the GUI can start.
pub enum Job {
    Tx(Transaction),
    UpdateAll,
    CleanCache,
    RemoveOrphans,
    AppImage(PathBuf),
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
            glib::timeout_add_local(std::time::Duration::from_millis(120), move || {
                // A pulse step of 0 marks determinate progress.
                if bar.pulse_step() > 0.0 {
                    bar.pulse();
                }
                glib::ControlFlow::Continue
            })
        };
        let pulse = Rc::new(RefCell::new(Some(pulse)));

        let (tx, rx) = async_channel::unbounded::<Event>();
        let engine = self.engine.clone();
        let result = std::sync::Arc::new(std::sync::Mutex::new(None::<Result<(), String>>));
        let result2 = result.clone();
        std::thread::spawn(move || {
            let sink = move |e: Event| {
                let _ = tx.send_blocking(e);
            };
            let r = match job {
                Job::Tx(t) => engine.run(&t, &sink),
                Job::UpdateAll => engine.update_all(&sink),
                Job::CleanCache => engine.clean_cache(&sink),
                Job::RemoveOrphans => engine.remove_orphans(&sink),
                Job::AppImage(p) => engine.install_appimage(&p, &sink).map(|_| ()),
                Job::Demo => haul_core::util::demo_job(&sink),
            };
            *result2.lock().unwrap() = Some(r.map_err(|e| format!("{e:#}")));
            // Dropping the sender (with `sink`) ends the receive loop.
        });

        let app = self.clone();
        glib::spawn_future_local(async move {
            let mut end = log_buf.end_iter();
            while let Ok(ev) = rx.recv().await {
                match ev {
                    Event::Log(line) => {
                        log_buf.insert(&mut end, &line);
                        log_buf.insert(&mut end, "\n");
                        let mark = log_buf.create_mark(None, &log_buf.end_iter(), false);
                        log_view.scroll_mark_onscreen(&mark);
                        log_buf.delete_mark(&mark);
                    }
                    Event::Status { text, fraction } => {
                        status.set_text(&text);
                        match fraction {
                            Some(f) => {
                                bar.set_pulse_step(0.0);
                                bar.set_fraction(f.clamp(0.0, 1.0));
                            }
                            None => bar.set_pulse_step(0.08),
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
