//! Updates page.

use crate::app::{App, Job};
use crate::widgets::*;
use adw::prelude::*;
use haul_core::engine::UpdateReport;
use haul_core::model::{Action, Event, Source, Transaction, Update, human_size};
use haul_core::status::Status;
use haul_core::util::relative_time;
use std::cell::Cell;
use std::rc::Rc;

pub struct Updates {
    pub widget: gtk::Stack,
    content: gtk::Box,
    checking_label: gtk::Label,
    checking: Cell<bool>,
    /// Showing a check that another Haul process (the tray) is running.
    remote_checking: Cell<bool>,
    page: adw::ViewStackPage,
}

pub fn build(app: &Rc<App>, page_slot: impl FnOnce(&gtk::Widget) -> adw::ViewStackPage) -> Rc<Updates> {
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    let checking = gtk::Box::new(gtk::Orientation::Vertical, 12);
    checking.set_valign(gtk::Align::Center);
    checking.set_vexpand(true);
    let sp = gtk::Spinner::new();
    sp.set_size_request(32, 32);
    sp.start();
    let checking_label = gtk::Label::new(Some("Checking for updates…"));
    checking_label.add_css_class("dim-label");
    checking.append(&sp);
    checking.append(&checking_label);
    stack.add_named(&checking, Some("checking"));
    let content = gtk::Box::new(gtk::Orientation::Vertical, 0);
    stack.add_named(&content, Some("content"));
    let page = page_slot(stack.upcast_ref());
    let u = Rc::new(Updates { widget: stack, content, checking_label, checking: Cell::new(false), remote_checking: Cell::new(false), page });
    {
        let (u2, a) = (u.clone(), app.clone());
        app.on_changed(move || u2.render(&a, &Status::load()));
    }
    // Show what the tray found last, then check if that is stale.
    let st = Status::load();
    u.render(app, &st);
    let stale = haul_core::util::now_secs() - st.checked_at > 3600;
    if stale {
        u.check(app);
    }
    // Stay in sync with the tray and other windows: whatever changes the
    // shared status (a check, an update, updates applied outside Haul) shows
    // here within two seconds.
    {
        let (u2, a) = (u.clone(), app.clone());
        let last = Cell::new(Status::modified());
        gtk::glib::timeout_add_seconds_local(2, move || {
            let m = Status::modified();
            let changed = m != last.get();
            // While showing someone else's check, also notice it ending
            // without a result (that process crashed: its lock is gone).
            if changed || u2.remote_checking.get() {
                last.set(m);
                u2.render(&a, &Status::load());
                if changed {
                    a.refresh_banner();
                }
            }
            gtk::glib::ControlFlow::Continue
        });
    }
    u
}

impl Updates {
    pub fn check(self: &Rc<Self>, app: &Rc<App>) {
        if self.checking.replace(true) {
            return;
        }
        self.widget.set_visible_child_name("checking");
        let (tx, rx) = async_channel::unbounded::<Event>();
        let engine = app.engine.clone();
        let label = self.checking_label.clone();
        gtk::glib::spawn_future_local(async move {
            while let Ok(ev) = rx.recv().await {
                if let Event::Status { text, .. } = ev {
                    label.set_text(&format!("{text}…"));
                }
            }
        });
        let (u, a) = (self.clone(), app.clone());
        App::spawn(
            move || {
                let sink = move |e: Event| {
                    let _ = tx.send_blocking(e);
                };
                engine.check_updates(&sink)
            },
            move |report: UpdateReport| {
                u.checking.set(false);
                for (s, e) in &report.errors {
                    a.toast(&format!("{}: {}", s.label(), e.lines().next().unwrap_or("")));
                }
                u.render(&a, &Status::load());
                a.refresh_banner();
            },
        );
    }

    fn render(self: &Rc<Self>, app: &Rc<App>, st: &Status) {
        if self.checking.get() {
            return;
        }
        if st.checking() {
            // The tray is checking: show that rather than its old result.
            self.remote_checking.set(true);
            self.checking_label.set_text("Checking for updates…");
            self.widget.set_visible_child_name("checking");
            return;
        }
        self.remote_checking.set(false);
        while let Some(c) = self.content.first_child() {
            self.content.remove(&c);
        }
        let n = st.total() as u32;
        self.page.set_badge_number(n);
        self.page.set_needs_attention(n > 0);

        let check_btn = || {
            let b = gtk::Button::with_label("Check Now");
            b.add_css_class("pill");
            let (u, a) = (self.clone(), app.clone());
            b.connect_clicked(move |_| u.check(&a));
            b
        };
        // Skipped updates come back with the next check.
        let restore_btn = || {
            let n = app.engine.skipped_updates().len();
            (n > 0).then(|| {
                let b = gtk::Button::with_label(&format!("Show {n} Skipped Update{} Again", if n == 1 { "" } else { "s" }));
                b.add_css_class("flat");
                let (u, a) = (self.clone(), app.clone());
                b.connect_clicked(move |_| match a.engine.restore_skipped() {
                    Ok(()) => u.check(&a),
                    Err(e) => a.toast(&format!("{e:#}")),
                });
                b
            })
        };

        if n == 0 {
            let s = adw::StatusPage::new();
            s.set_vexpand(true);
            if st.checked_at == 0 {
                s.set_icon_name(Some("software-update-available-symbolic"));
                s.set_title("Updates Have Not Been Checked Yet");
            } else {
                s.set_icon_name(Some("object-select-symbolic"));
                s.set_title("Your System Is up to Date");
                s.set_description(Some(&format!("Last checked {}", relative_time(st.checked_at))));
            }
            let b = check_btn();
            b.set_halign(gtk::Align::Center);
            let buttons = gtk::Box::new(gtk::Orientation::Vertical, 12);
            buttons.append(&b);
            if let Some(r) = restore_btn() {
                r.set_halign(gtk::Align::Center);
                buttons.append(&r);
            }
            s.set_child(Some(&buttons));
            self.content.append(&s);
            self.widget.set_visible_child_name("content");
            return;
        }

        let body = gtk::Box::new(gtk::Orientation::Vertical, 18);
        body.set_margin_top(18);
        body.set_margin_bottom(24);
        body.set_margin_start(12);
        body.set_margin_end(12);

        // Summary header.
        let head = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 2);
        text.set_hexpand(true);
        let title = gtk::Label::new(Some(&format!("{n} update{} available", if n == 1 { "" } else { "s" })));
        title.add_css_class("title-2");
        title.set_xalign(0.0);
        let dl: u64 = st.updates.iter().filter_map(|u| u.download_size).sum();
        let mut sub = format!("Last checked {}", relative_time(st.checked_at));
        if dl > 0 {
            sub = format!("{} to download · {sub}", human_size(dl));
        }
        let subl = gtk::Label::new(Some(&sub));
        subl.add_css_class("dim-label");
        subl.set_xalign(0.0);
        text.append(&title);
        text.append(&subl);
        head.append(&text);
        let check = check_btn();
        check.set_valign(gtk::Align::Center);
        head.append(&check);
        let all = gtk::Button::with_label("Update All");
        let haul_installable = st.haul_update().is_some_and(|h| h.installable());
        let actionable = st.updates.iter().any(|u| !u.is_held());
        all.set_visible(actionable || haul_installable);
        all.add_css_class("pill");
        all.add_css_class("suggested-action");
        all.set_valign(gtk::Align::Center);
        {
            let (a, packages) = (app.clone(), actionable);
            all.connect_clicked(move |_| if packages { a.update_everything() } else { a.update_haul() });
        }
        head.append(&all);
        body.append(&head);

        let reboot: Vec<&str> = st.updates.iter().filter(|u| u.needs_reboot).map(|u| u.name.as_str()).collect();
        if !reboot.is_empty() {
            let note = adw::ActionRow::new();
            note.set_use_markup(false);
            note.set_title("A Restart Will Be Recommended After Updating");
            note.set_subtitle(&reboot.join(", "));
            note.add_prefix(&gtk::Image::from_icon_name("system-reboot-symbolic"));
            let lb = gtk::ListBox::new();
            lb.add_css_class("boxed-list");
            lb.set_selection_mode(gtk::SelectionMode::None);
            lb.append(&note);
            body.append(&lb);
        }

        if let Some(h) = st.haul_update() {
            let g = adw::PreferencesGroup::new();
            g.set_title("Haul");
            g.set_description(Some(&h.how_to_update()));
            let r = adw::ActionRow::new();
            r.set_use_markup(false);
            r.set_title(&format!("New Haul build — {}", h.summary()));
            r.set_subtitle(&format!("{} → {}", h.current_version(), h.new_version()));
            let icon = gtk::Image::from_icon_name("haul");
            icon.set_pixel_size(32);
            r.add_prefix(&icon);
            if h.installable() {
                let b = gtk::Button::with_label("Update");
                b.set_valign(gtk::Align::Center);
                let a = app.clone();
                b.connect_clicked(move |_| a.update_haul());
                g.set_header_suffix(Some(&b));
            }
            let b = gtk::LinkButton::with_label(&h.url, "Release Page");
            b.set_valign(gtk::Align::Center);
            r.add_suffix(&b);
            g.add(&r);
            body.append(&g);
        }

        for src in Source::ALL {
            let ups: Vec<&Update> = st.updates.iter().filter(|u| u.source == src).collect();
            if ups.is_empty() {
                continue;
            }
            let g = adw::PreferencesGroup::new();
            let label = match src {
                Source::Native => app.engine.native_label(),
                s => s.label().to_string(),
            };
            g.set_title(&format!("{label} ({})", ups.len()));
            if src == Source::Native && app.engine.distro.family == haul_core::distro::Family::Arch {
                g.set_description(Some("Arch based systems are always updated as a whole."));
            }
            let b = gtk::Button::with_label("Update");
            b.set_valign(gtk::Align::Center);
            let (a, s) = (app.clone(), src);
            b.connect_clicked(move |_| {
                let tx = Transaction { source: s, action: Action::Update, ids: vec![] };
                a.run_job(&format!("Updating {}", s.label()), Job::Tx(tx), || {});
            });
            g.set_header_suffix(Some(&b));
            for u in ups {
                let r = adw::ActionRow::new();
                r.set_use_markup(false);
                r.set_title(&u.name);
                match &u.held_back {
                    Some(why) => {
                        r.set_subtitle(&format!("{} → {}\nHeld back: {why}", u.current_version, u.new_version));
                        let l = gtk::Label::new(Some("held back"));
                        l.add_css_class("badge");
                        l.set_tooltip_text(Some(why));
                        r.add_suffix(&l);
                    }
                    None => r.set_subtitle(&format!("{} → {}", u.current_version, u.new_version)),
                }
                r.add_prefix(&icon_image(&u.icon, 32));
                if u.needs_reboot {
                    let l = gtk::Label::new(Some("restart"));
                    l.add_css_class("badge");
                    l.add_css_class("badge-reboot");
                    r.add_suffix(&l);
                }
                if let Some(sz) = u.download_size {
                    let l = gtk::Label::new(Some(&human_size(sz)));
                    l.add_css_class("dim-label");
                    r.add_suffix(&l);
                }
                if matches!(src, Source::Flatpak | Source::AppImage | Source::Aur) {
                    let one = gtk::Button::from_icon_name("folder-download-symbolic");
                    one.set_tooltip_text(Some("Update only this"));
                    one.add_css_class("flat");
                    one.set_valign(gtk::Align::Center);
                    let (a, s, id, n) = (app.clone(), src, u.id.clone(), u.name.clone());
                    one.connect_clicked(move |_| {
                        let tx = Transaction { source: s, action: Action::Update, ids: vec![id.clone()] };
                        a.run_job(&format!("Updating {n}"), Job::Tx(tx), || {});
                    });
                    r.add_suffix(&one);
                }
                let skip = gtk::Button::from_icon_name("list-remove-symbolic");
                skip.set_tooltip_text(Some("Skip this version (remove it from the list until a newer one comes out)"));
                skip.add_css_class("flat");
                skip.set_valign(gtk::Align::Center);
                {
                    let (u2, a, s, key, n) = (self.clone(), app.clone(), src, u.state_key().to_string(), u.name.clone());
                    skip.connect_clicked(move |_| match a.engine.skip_update(s, &key) {
                        Ok(()) => {
                            a.toast(&format!("Skipped {n}"));
                            u2.render(&a, &Status::load());
                            a.refresh_banner();
                        }
                        Err(e) => a.toast(&format!("{e:#}")),
                    });
                }
                r.add_suffix(&skip);
                g.add(&r);
            }
            body.append(&g);
        }
        if let Some(b) = restore_btn() {
            b.set_halign(gtk::Align::Center);
            body.append(&b);
        }

        let scroll = gtk::ScrolledWindow::new();
        scroll.set_vexpand(true);
        scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
        scroll.set_child(Some(&clamp(&body, 900)));
        self.content.append(&scroll);
        self.widget.set_visible_child_name("content");
    }
}
