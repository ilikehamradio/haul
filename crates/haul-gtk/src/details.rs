//! Application details page.

use crate::app::App;
use crate::widgets::*;
use adw::prelude::*;
use haul_core::model::{Package, Source, human_size};
use std::rc::Rc;

/// Push a details page for `source:id` onto the navigation view.
pub fn open(app: &Rc<App>, source: Source, id: &str) {
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.set_vexpand(true);
    let tv = adw::ToolbarView::new();
    tv.set_content(Some(&holder));
    let page = adw::NavigationPage::new(&tv, "Details");
    tv.add_top_bar(&app.drill_header(&page));
    app.nav.push(&page);
    load(app, &holder, &page, source, id.to_string());
}

fn clear(b: &gtk::Box) {
    while let Some(c) = b.first_child() {
        b.remove(&c);
    }
}

fn load(app: &Rc<App>, holder: &gtk::Box, page: &adw::NavigationPage, source: Source, id: String) {
    clear(holder);
    holder.append(&spinner_page("Loading…"));
    let engine = app.engine.clone();
    let (app, holder, page) = (app.clone(), holder.clone(), page.clone());
    let id2 = id.clone();
    App::spawn(
        move || engine.details(source, &id2),
        move |res| {
            clear(&holder);
            match res {
                Ok(p) => {
                    page.set_title(&p.name);
                    holder.append(&build(&app, &holder, &page, p));
                }
                Err(e) => {
                    let s = adw::StatusPage::new();
                    s.set_icon_name(Some("dialog-error-symbolic"));
                    s.set_title("Could Not Load Details");
                    s.set_description(Some(&format!("{e:#}")));
                    s.set_vexpand(true);
                    holder.append(&s);
                }
            }
        },
    );
}

fn launch_candidates(p: &Package) -> Vec<String> {
    let mut v = Vec::new();
    if let Some(a) = &p.appstream_id {
        v.push(a.clone());
    }
    match p.source {
        // Gear Lever-style entries are <id>.desktop.
        Source::AppImage => v.insert(0, p.id.clone()),
        _ => v.push(p.id.clone()),
    }
    v
}

fn build(app: &Rc<App>, holder: &gtk::Box, page: &adw::NavigationPage, p: Package) -> gtk::Widget {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.set_margin_top(24);
    content.set_margin_bottom(36);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let reload = {
        let (app, holder, page, s, id) = (app.clone(), holder.clone(), page.clone(), p.source, p.id.clone());
        Rc::new(move || load(&app, &holder, &page, s, id.clone()))
    };

    // ------------------------------------------------------------- header
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    header.add_css_class("details-header");
    header.append(&icon_image(&p.icon, 128));
    let info = gtk::Box::new(gtk::Orientation::Vertical, 6);
    info.set_valign(gtk::Align::Center);
    info.set_hexpand(true);
    let name = gtk::Label::new(Some(&p.name));
    name.add_css_class("title-1");
    name.set_xalign(0.0);
    name.set_wrap(true);
    info.append(&name);
    if let Some(dev) = &p.developer {
        let d = gtk::Label::new(Some(dev));
        d.add_css_class("dim-label");
        d.set_xalign(0.0);
        info.append(&d);
    }
    let summary = gtk::Label::new(Some(&p.summary));
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    info.append(&summary);
    let badges = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    badges.append(&source_badge(p.source, &p.origin));
    if p.is_installed() {
        badges.append(&installed_badge());
    }
    if p.extra.iter().any(|(k, _)| k == "Verified") {
        let v = gtk::Label::new(Some("✓ Verified"));
        v.add_css_class("badge");
        v.add_css_class("badge-installed");
        badges.append(&v);
    }
    info.append(&badges);
    header.append(&info);

    // ------------------------------------------------------------ actions
    let actions = gtk::Box::new(gtk::Orientation::Vertical, 6);
    actions.set_valign(gtk::Align::Center);
    if !p.alternatives.is_empty() {
        let mut labels = vec![format!("{} ({})", p.source.label(), if p.origin.is_empty() { "-" } else { &p.origin })];
        for a in &p.alternatives {
            labels.push(format!("{} ({}){}", a.source.label(), a.origin, if a.installed { " — installed" } else { "" }));
        }
        let strs: Vec<&str> = labels.iter().map(String::as_str).collect();
        let dd = gtk::DropDown::from_strings(&strs);
        dd.set_tooltip_text(Some("Choose where to get this application from"));
        let alts = p.alternatives.clone();
        let (app2, holder2, page2) = (app.clone(), holder.clone(), page.clone());
        dd.connect_selected_notify(move |dd| {
            let i = dd.selected() as usize;
            if i > 0
                && let Some(a) = alts.get(i - 1) {
                    load(&app2, &holder2, &page2, a.source, a.id.clone());
                }
        });
        let lbl = gtk::Label::new(Some("Version"));
        lbl.add_css_class("caption");
        lbl.add_css_class("dim-label");
        lbl.set_xalign(0.0);
        actions.append(&lbl);
        actions.append(&dd);
    }
    let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    if p.is_installed() {
        if p.is_app {
            let launch = gtk::Button::with_label("Launch");
            launch.add_css_class("pill");
            launch.add_css_class("suggested-action");
            let (app2, cands) = (app.clone(), launch_candidates(&p));
            launch.connect_clicked(move |_| {
                if !app2.launch(&cands) {
                    app2.toast("Could not find a launcher for this application");
                }
            });
            buttons.append(&launch);
        }
        let remove = gtk::Button::with_label("Remove");
        remove.add_css_class("pill");
        remove.add_css_class("destructive-action");
        let (app2, s, id, n, r) = (app.clone(), p.source, p.id.clone(), p.name.clone(), reload.clone());
        remove.connect_clicked(move |_| {
            let r = r.clone();
            app2.remove(s, &id, &n, move || r());
        });
        buttons.append(&remove);
    } else if p.source != Source::AppImage {
        let install = gtk::Button::with_label("Install");
        install.add_css_class("pill");
        install.add_css_class("suggested-action");
        let (app2, s, id, o, n, r) = (app.clone(), p.source, p.id.clone(), p.origin.clone(), p.name.clone(), reload.clone());
        install.connect_clicked(move |_| {
            let r = r.clone();
            app2.install(s, &id, &o, &n, move || r());
        });
        buttons.append(&install);
    }
    actions.append(&buttons);
    header.append(&actions);
    content.append(&header);

    // -------------------------------------------------------- screenshots
    if !p.screenshots.is_empty() && app.engine.config().general.load_screenshots {
        let carousel = adw::Carousel::new();
        carousel.set_spacing(12);
        carousel.set_height_request(380);
        for s in p.screenshots.iter().take(8) {
            let pic = gtk::Picture::new();
            pic.set_content_fit(gtk::ContentFit::Contain);
            pic.add_css_class("screenshot");
            pic.set_hexpand(true);
            if let Some(c) = &s.caption {
                pic.set_alternative_text(Some(c));
                pic.set_tooltip_text(Some(c));
            }
            let pic2 = pic.clone();
            load_texture(s.url.clone(), move |t| {
                if let Some(t) = t {
                    pic2.set_paintable(Some(&t));
                }
            });
            carousel.append(&pic);
        }
        let frame = gtk::Box::new(gtk::Orientation::Vertical, 6);
        frame.append(&carousel);
        if p.screenshots.len() > 1 {
            let dots = adw::CarouselIndicatorDots::new();
            dots.set_carousel(Some(&carousel));
            frame.append(&dots);
        }
        content.append(&frame);
    }

    // -------------------------------------------------------- description
    if !p.description.is_empty() && p.description != p.summary {
        let d = gtk::Label::new(Some(&p.description));
        d.set_wrap(true);
        d.set_xalign(0.0);
        d.set_selectable(true);
        d.set_max_width_chars(90);
        content.append(&d);
    }

    // ------------------------------------------------------------ details
    let group = adw::PreferencesGroup::new();
    group.set_title("Details");
    let row = |title: &str, value: &str| {
        let r = adw::ActionRow::new();
        r.set_use_markup(false);
        r.set_title(title);
        r.set_subtitle(value);
        r.set_subtitle_selectable(true);
        r.add_css_class("property");
        group.add(&r);
        r
    };
    if !p.version.is_empty() {
        row("Version", &p.version);
    }
    if let Some(v) = &p.installed_version
        && *v != p.version {
            row("Installed version", v);
        }
    row("Package", &p.id);
    let origin = if p.origin.is_empty() { p.source.label().to_string() } else { format!("{} — {}", p.source.label(), p.origin) };
    row("Source", &origin);
    if let Some(s) = p.download_size {
        row("Download size", &human_size(s));
    }
    if let Some(s) = p.installed_size {
        row("Installed size", &human_size(s));
    }
    if let Some(l) = &p.license {
        row("License", l);
    }
    if let Some(h) = &p.homepage {
        let r = row("Homepage", h);
        let b = gtk::LinkButton::with_label(h, "Open");
        b.set_valign(gtk::Align::Center);
        r.add_suffix(&b);
    }
    for (k, v) in &p.extra {
        if k == "Verified" || k == "Update URL" {
            continue;
        }
        if v.starts_with("https://") {
            let r = row(k, v);
            let b = gtk::LinkButton::with_label(v, "Open");
            b.set_valign(gtk::Align::Center);
            r.add_suffix(&b);
        } else {
            row(k, v);
        }
    }
    content.append(&group);

    // --------------------------------------------------- source specifics
    if p.source == Source::Aur {
        let b = gtk::Button::with_label("View PKGBUILD");
        b.set_halign(gtk::Align::Start);
        let (app2, id) = (app.clone(), p.extra.iter().find(|(k, _)| k == "Package base").map(|(_, v)| v.clone()).unwrap_or(p.id.clone()));
        b.connect_clicked(move |_| show_pkgbuild(&app2, id.clone()));
        content.append(&b);
    }
    if p.source == Source::AppImage {
        let g = adw::PreferencesGroup::new();
        g.set_title("Updates");
        g.set_description(Some(
            "A GitHub, GitLab, Codeberg or Forgejo release download link (use * for the changing part of the file name), or a direct download URL. Leave empty to use the update information built into the AppImage. Shared with Gear Lever.",
        ));
        let entry = adw::EntryRow::new();
        entry.set_title("Update URL");
        if let Some((_, v)) = p.extra.iter().find(|(k, _)| k == "Update URL") {
            entry.set_text(v);
        }
        entry.set_show_apply_button(true);
        let (app2, id) = (app.clone(), p.id.clone());
        entry.connect_apply(move |e| {
            let v = e.text().to_string();
            match app2.engine.set_appimage_update_source(&id, Some(v)) {
                Ok(()) => app2.toast("Update source saved"),
                Err(err) => app2.show_error("Could not save", &format!("{err:#}")),
            }
        });
        g.add(&entry);
        content.append(&g);
    }

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&clamp(&content, 960)));
    scroll.upcast()
}

fn show_pkgbuild(app: &Rc<App>, base: String) {
    let engine = app.engine.clone();
    let app = app.clone();
    let b2 = base.clone();
    App::spawn(
        move || engine.pkgbuild(&b2),
        move |res| match res {
            Ok(text) => {
                let d = adw::Dialog::new();
                d.set_title(&format!("PKGBUILD — {base}"));
                d.set_content_width(760);
                d.set_content_height(600);
                let tv = adw::ToolbarView::new();
                tv.add_top_bar(&adw::HeaderBar::new());
                let buf = gtk::TextBuffer::new(None);
                buf.set_text(&text);
                let view = gtk::TextView::with_buffer(&buf);
                view.set_editable(false);
                view.set_monospace(true);
                view.add_css_class("log-view");
                let sw = gtk::ScrolledWindow::new();
                sw.set_child(Some(&view));
                tv.set_content(Some(&sw));
                d.set_child(Some(&tv));
                d.present(Some(&app.window));
            }
            Err(e) => app.show_error("Could not download the PKGBUILD", &format!("{e:#}")),
        },
    );
}
