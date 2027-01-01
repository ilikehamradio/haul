//! The screen a file opened from the file manager gets first (the way GDebi
//! shows a .deb): what the file is, what opening it would do, and buttons
//! to go ahead. AppImages, .deb, .rpm and Arch packages.

use crate::app::{App, Job};
use crate::widgets::*;
use adw::prelude::*;
use haul_core::backend::appimage::Duplicate;
use haul_core::fileinfo::{FileInfo, Plan};
use haul_core::model::human_size;
use std::path::PathBuf;
use std::rc::Rc;

pub fn show(app: &Rc<App>, path: PathBuf) {
    let dialog = adw::Dialog::new();
    dialog.set_title("Open File");
    dialog.set_content_width(600);
    dialog.set_content_height(680);
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&adw::HeaderBar::new());
    let holder = gtk::Box::new(gtk::Orientation::Vertical, 0);
    holder.append(&spinner_page("Reading file…"));
    tv.set_content(Some(&holder));
    dialog.set_child(Some(&tv));
    dialog.present(Some(&app.window));

    let engine = app.engine.clone();
    let p = path.clone();
    let (app, d) = (app.clone(), dialog.clone());
    App::spawn(
        move || engine.inspect_file(&p),
        move |res| {
            while let Some(c) = holder.first_child() {
                holder.remove(&c);
            }
            match res {
                Ok(info) => {
                    d.set_title(info.kind_label);
                    build(&app, &d, &tv, &holder, path, info);
                }
                Err(e) => {
                    let s = adw::StatusPage::new();
                    s.set_icon_name(Some("dialog-error-symbolic"));
                    s.set_title("Could Not Read the File");
                    s.set_description(Some(&format!("{e:#}")));
                    s.set_vexpand(true);
                    holder.append(&s);
                }
            }
        },
    );
}

fn label(text: &str, classes: &[&str]) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.set_xalign(0.0);
    l.set_wrap(true);
    l.set_wrap_mode(gtk::pango::WrapMode::WordChar);
    for c in classes {
        l.add_css_class(c);
    }
    l
}

fn row(title: &str, value: &str) -> adw::ActionRow {
    let r = adw::ActionRow::new();
    r.set_title(title);
    r.set_subtitle(&glib_escape(value));
    r.set_subtitle_selectable(true);
    r.add_css_class("property");
    r
}

fn glib_escape(s: &str) -> String {
    gtk::glib::markup_escape_text(s).to_string()
}

fn build(app: &Rc<App>, dialog: &adw::Dialog, tv: &adw::ToolbarView, holder: &gtk::Box, path: PathBuf, info: FileInfo) {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
    content.set_margin_top(12);
    content.set_margin_bottom(24);
    content.set_margin_start(18);
    content.set_margin_end(18);

    // -------------------------------------------------------------- header
    let header = gtk::Box::new(gtk::Orientation::Horizontal, 18);
    header.append(&icon_image(&info.icon, 96));
    let titles = gtk::Box::new(gtk::Orientation::Vertical, 4);
    titles.set_valign(gtk::Align::Center);
    titles.set_hexpand(true);
    titles.append(&label(&info.name, &["title-1"]));
    let sub = if info.version.is_empty() { info.kind_label.to_string() } else { format!("{} · {}", info.version, info.kind_label) };
    titles.append(&label(&sub, &["dim-label"]));
    if !info.summary.is_empty() {
        titles.append(&label(&info.summary, &[]));
    }
    header.append(&titles);
    content.append(&header);

    // -------------------------------------------------------------- status
    let (icon, css) = match (&info.problem, info.plan) {
        (Some(_), _) => ("dialog-error-symbolic", "error"),
        (None, Plan::Downgrade | Plan::Conflict) => ("dialog-warning-symbolic", "warning"),
        (None, Plan::Integrated | Plan::Reinstall) => ("object-select-symbolic", "success"),
        (None, _) => ("dialog-information-symbolic", "accent"),
    };
    let status = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    status.add_css_class("card");
    let si = gtk::Image::from_icon_name(icon);
    si.add_css_class(css);
    si.set_margin_start(12);
    status.append(&si);
    let st = gtk::Box::new(gtk::Orientation::Vertical, 4);
    st.set_margin_top(12);
    st.set_margin_bottom(12);
    st.set_margin_end(12);
    st.append(&label(&info.status, &["heading"]));
    if let Some(p) = &info.problem {
        st.append(&label(p, &[]));
    }
    status.append(&st);
    content.append(&status);

    // --------------------------------------------------------- description
    if !info.description.is_empty() {
        content.append(&label(&info.description, &[]));
    }

    // ------------------------------------------------------------- details
    let group = adw::PreferencesGroup::new();
    group.set_title("Details");
    for (k, v) in &info.details {
        group.add(&row(k, v));
    }
    group.add(&row("Download size", &human_size(info.file_size)));
    if let Some(s) = info.installed_size {
        group.add(&row("Installed size", &human_size(s)));
    }
    if let Some(h) = &info.homepage {
        let r = adw::ActionRow::new();
        r.set_title("Homepage");
        r.set_subtitle(&glib_escape(h));
        r.add_css_class("property");
        let b = gtk::LinkButton::with_label(h, "Open");
        b.set_valign(gtk::Align::Center);
        r.add_suffix(&b);
        group.add(&r);
    }
    content.append(&group);

    if !info.depends.is_empty() {
        let deps = adw::PreferencesGroup::new();
        let exp = adw::ExpanderRow::new();
        exp.set_title("Dependencies");
        exp.set_subtitle(&format!("{} packages, installed from the repositories when missing", info.depends.len()));
        for d in &info.depends {
            let r = adw::ActionRow::new();
            r.set_title(&glib_escape(d));
            exp.add_row(&r);
        }
        deps.add(&exp);
        content.append(&deps);
    }

    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_vexpand(true);
    scroll.set_child(Some(&clamp(&content, 640)));
    holder.append(&scroll);

    // ------------------------------------------------------------- actions
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    bar.set_halign(gtk::Align::End);
    bar.set_margin_top(12);
    bar.set_margin_bottom(12);
    bar.set_margin_start(18);
    bar.set_margin_end(18);
    let cancel = gtk::Button::with_label(if info.problem.is_some() || info.plan == Plan::Integrated { "Close" } else { "Cancel" });
    {
        let d = dialog.clone();
        cancel.connect_clicked(move |_| {
            d.close();
        });
    }
    bar.append(&cancel);

    let title = haul_core::engine::OpenKind::title(&path);
    let go = |text: &str, dup: Option<Duplicate>, style: &str| {
        let b = gtk::Button::with_label(text);
        b.add_css_class(style);
        b.set_sensitive(info.problem.is_none());
        let (app, d, path, title) = (app.clone(), dialog.clone(), path.clone(), title.clone());
        b.connect_clicked(move |_| {
            d.close();
            app.run_job(&title, Job::OpenFile(path.clone(), dup), || {});
        });
        b
    };
    match info.plan {
        Plan::Integrated => {
            if let Some(id) = info.launch.clone() {
                let b = gtk::Button::with_label("Open");
                b.add_css_class("suggested-action");
                let (app, d) = (app.clone(), dialog.clone());
                b.connect_clicked(move |_| {
                    if !app.launch(std::slice::from_ref(&id)) {
                        app.toast("Could not start the app");
                    }
                    d.close();
                });
                bar.append(&b);
            }
        }
        Plan::Conflict => {
            bar.append(&go("Keep Both", Some(Duplicate::Keep), "flat"));
            bar.append(&go("Replace", Some(Duplicate::Replace), "suggested-action"));
        }
        Plan::Downgrade => bar.append(&go(info.plan.verb(), None, "destructive-action")),
        _ => bar.append(&go(info.plan.verb(), None, "suggested-action")),
    }
    tv.add_bottom_bar(&bar);
}
