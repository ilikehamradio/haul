//! Installed software.

use crate::app::{App, Job};
use crate::details;
use crate::widgets::*;
use adw::prelude::*;
use gtk::gio;
use haul_core::model::{Package, Source};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

pub struct Installed {
    pub widget: gtk::Stack,
    list: gtk::ListBox,
    filter: gtk::SearchEntry,
    apps_only: gtk::ToggleButton,
    source: gtk::DropDown,
    count: gtk::Label,
    items: RefCell<Vec<Package>>,
    loaded: Cell<bool>,
}

const SOURCES: [(&str, Option<Source>); 5] = [
    ("All sources", None),
    ("System packages", Some(Source::Native)),
    ("AUR", Some(Source::Aur)),
    ("Flatpak", Some(Source::Flatpak)),
    ("AppImage", Some(Source::AppImage)),
];

pub fn build(app: &Rc<App>) -> Rc<Installed> {
    let stack = gtk::Stack::new();
    stack.add_named(&spinner_page("Reading installed software…"), Some("loading"));

    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    content.set_margin_top(18);
    content.set_margin_bottom(24);
    content.set_margin_start(12);
    content.set_margin_end(12);
    let bar = gtk::Box::new(gtk::Orientation::Horizontal, 8);
    let filter = gtk::SearchEntry::new();
    filter.set_placeholder_text(Some("Filter installed software"));
    filter.set_hexpand(true);
    let apps_only = gtk::ToggleButton::with_label("Applications only");
    apps_only.set_active(true);
    let names: Vec<&str> = SOURCES.iter().map(|s| s.0).collect();
    let source = gtk::DropDown::from_strings(&names);
    let add_appimage = gtk::Button::with_label("Add AppImage…");
    add_appimage.set_tooltip_text(Some("Integrate an AppImage into the application menu (you can also drop one on this window)"));
    bar.append(&filter);
    bar.append(&apps_only);
    bar.append(&source);
    if app.engine.config().appimage.enabled {
        bar.append(&add_appimage);
    }
    let count = gtk::Label::new(None);
    count.add_css_class("dim-label");
    count.set_xalign(0.0);
    let list = gtk::ListBox::new();
    list.add_css_class("boxed-list");
    list.set_selection_mode(gtk::SelectionMode::None);
    content.append(&bar);
    content.append(&count);
    content.append(&list);
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&clamp(&content, 1000)));
    stack.add_named(&scroll, Some("list"));

    let page = Rc::new(Installed {
        widget: stack,
        list,
        filter: filter.clone(),
        apps_only: apps_only.clone(),
        source: source.clone(),
        count,
        items: RefCell::new(Vec::new()),
        loaded: Cell::new(false),
    });
    {
        let (p, a) = (page.clone(), app.clone());
        filter.connect_search_changed(move |_| p.render(&a));
        let (p, a) = (page.clone(), app.clone());
        apps_only.connect_toggled(move |_| p.render(&a));
        let (p, a) = (page.clone(), app.clone());
        source.connect_selected_notify(move |_| p.render(&a));
        let a = app.clone();
        add_appimage.connect_clicked(move |_| choose_appimage(&a));
        let p = page.clone();
        let a = app.clone();
        app.on_changed(move || {
            if p.loaded.get() {
                p.reload(&a);
            }
        });
    }
    page
}

pub fn choose_appimage(app: &Rc<App>) {
    let f = gtk::FileFilter::new();
    f.set_name(Some("AppImages"));
    f.add_pattern("*.AppImage");
    f.add_pattern("*.appimage");
    f.add_mime_type("application/vnd.appimage");
    f.add_mime_type("application/x-iso9660-appimage");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&f);
    let dlg = gtk::FileDialog::new();
    dlg.set_title("Choose an AppImage");
    dlg.set_filters(Some(&filters));
    let a = app.clone();
    dlg.open(Some(&app.window), None::<&gio::Cancellable>, move |res| {
        if let Ok(file) = res
            && let Some(path) = file.path() {
                integrate_appimage(&a, path);
            }
    });
}

pub fn integrate_appimage(app: &Rc<App>, path: std::path::PathBuf) {
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    app.run_job(&format!("Integrating {name}"), Job::AppImage(path), || {});
}

impl Installed {
    pub fn ensure_loaded(self: &Rc<Self>, app: &Rc<App>) {
        if !self.loaded.get() {
            self.loaded.set(true);
            self.reload(app);
        }
    }

    pub fn reload(self: &Rc<Self>, app: &Rc<App>) {
        if self.items.borrow().is_empty() {
            self.widget.set_visible_child_name("loading");
        }
        let engine = app.engine.clone();
        let (p, a) = (self.clone(), app.clone());
        App::spawn(
            move || engine.installed(),
            move |items| {
                *p.items.borrow_mut() = items;
                p.render(&a);
                p.widget.set_visible_child_name("list");
            },
        );
    }

    fn render(&self, app: &Rc<App>) {
        self.list.remove_all();
        let q = self.filter.text().to_lowercase();
        let src = SOURCES[self.source.selected() as usize % SOURCES.len()].1;
        let apps_only = self.apps_only.is_active();
        let items = self.items.borrow();
        let shown: Vec<&Package> = items
            .iter()
            .filter(|p| src.is_none_or(|s| p.source == s))
            .filter(|p| !apps_only || p.is_app)
            .filter(|p| q.is_empty() || p.name.to_lowercase().contains(&q) || p.id.to_lowercase().contains(&q))
            .collect();
        self.count.set_text(&format!("{} of {} installed", shown.len(), items.len()));
        for p in shown.iter().take(1500) {
            let remove = gtk::Button::from_icon_name("user-trash-symbolic");
            remove.set_tooltip_text(Some("Remove"));
            remove.set_valign(gtk::Align::Center);
            remove.add_css_class("flat");
            let (a, s, id, n) = (app.clone(), p.source, p.id.clone(), p.name.clone());
            remove.connect_clicked(move |_| a.remove(s, &id, &n, || {}));
            let row = app_row(p, Some(remove.upcast_ref()));
            let (a, s, id) = (app.clone(), p.source, p.id.clone());
            row.connect_activated(move |_| details::open(&a, s, &id));
            self.list.append(&row);
        }
    }
}
