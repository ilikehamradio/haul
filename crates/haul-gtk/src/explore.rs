//! Front page (featured, categories, picks), category pages and search results.

use crate::app::App;
use crate::details;
use crate::widgets::*;
use adw::prelude::*;
use gtk::{gio, glib};
use haul_core::engine::CATEGORIES;
use haul_core::model::{Package, Source};
use std::cell::RefCell;
use std::rc::Rc;

pub struct Explore {
    pub widget: gtk::Stack,
    results_list: gtk::ListBox,
    results_status: adw::StatusPage,
    results: RefCell<Vec<Package>>,
    source_filter: gtk::DropDown,
    apps_only: gtk::ToggleButton,
    search_serial: RefCell<u64>,
}

const SOURCE_FILTERS: [(&str, Option<Source>); 5] = [
    ("All sources", None),
    ("System packages", Some(Source::Native)),
    ("AUR", Some(Source::Aur)),
    ("Flatpak", Some(Source::Flatpak)),
    ("AppImage", Some(Source::AppImage)),
];

pub fn build(app: &Rc<App>) -> Rc<Explore> {
    let stack = gtk::Stack::new();
    stack.set_transition_type(gtk::StackTransitionType::Crossfade);
    stack.add_named(&spinner_page("Loading software catalog…"), Some("loading"));

    // ------------------------------------------------------------ results
    let results_box = gtk::Box::new(gtk::Orientation::Vertical, 12);
    results_box.set_margin_top(18);
    results_box.set_margin_bottom(24);
    results_box.set_margin_start(12);
    results_box.set_margin_end(12);
    let filters = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    let names: Vec<&str> = SOURCE_FILTERS.iter().map(|f| f.0).collect();
    let source_filter = gtk::DropDown::from_strings(&names);
    let apps_only = gtk::ToggleButton::with_label("Applications only");
    apps_only.set_active(app.engine.config().general.apps_only);
    let spacer = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    spacer.set_hexpand(true);
    filters.append(&spacer);
    filters.append(&apps_only);
    filters.append(&source_filter);
    let results_list = gtk::ListBox::new();
    results_list.add_css_class("boxed-list");
    results_list.set_selection_mode(gtk::SelectionMode::None);
    let results_status = adw::StatusPage::new();
    results_status.set_icon_name(Some("edit-find-symbolic"));
    results_status.set_title("No Results");
    results_status.set_visible(false);
    results_box.append(&filters);
    results_box.append(&results_list);
    results_box.append(&results_status);
    let results_scroll = gtk::ScrolledWindow::new();
    results_scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    results_scroll.set_child(Some(&clamp(&results_box, 1000)));
    stack.add_named(&results_scroll, Some("results"));
    stack.add_named(&spinner_page("Searching…"), Some("searching"));

    let ex = Rc::new(Explore {
        widget: stack.clone(),
        results_list: results_list.clone(),
        results_status,
        results: RefCell::new(Vec::new()),
        source_filter: source_filter.clone(),
        apps_only: apps_only.clone(),
        search_serial: RefCell::new(0),
    });

    {
        let (ex2, app2) = (ex.clone(), app.clone());
        source_filter.connect_selected_notify(move |_| ex2.render_results(&app2));
        let (ex2, app2) = (ex.clone(), app.clone());
        apps_only.connect_toggled(move |_| ex2.render_results(&app2));
    }

    // --------------------------------------------------------------- home
    let app2 = app.clone();
    let ex2 = ex.clone();
    App::spawn(
        {
            let engine = app.engine.clone();
            move || {
                engine.load_catalog();
                engine.home()
            }
        },
        move |home| {
            let page = build_home(&app2, home);
            ex2.widget.add_named(&page, Some("home"));
            ex2.widget.set_visible_child_name("home");
        },
    );
    ex
}

fn build_home(app: &Rc<App>, home: haul_core::engine::Home) -> gtk::Widget {
    let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
    content.set_margin_top(18);
    content.set_margin_bottom(24);
    content.set_margin_start(12);
    content.set_margin_end(12);

    // Featured carousel: the first few picks that have screenshots/icons.
    if !home.featured.is_empty() {
        let carousel = adw::Carousel::new();
        carousel.set_allow_scroll_wheel(false);
        carousel.set_spacing(12);
        for p in home.featured.iter().take(6) {
            carousel.append(&featured_banner(app, p));
        }
        let dots = adw::CarouselIndicatorDots::new();
        dots.set_carousel(Some(&carousel));
        content.append(&carousel);
        content.append(&dots);
        // Auto-advance every 7 seconds.
        let c = carousel.clone();
        glib::timeout_add_seconds_local(7, move || {
            if c.root().is_none() {
                return glib::ControlFlow::Break;
            }
            let n = c.n_pages();
            if n > 1 && c.is_mapped() {
                let next = (c.position().round() as u32 + 1) % n;
                c.scroll_to(&c.nth_page(next), true);
            }
            glib::ControlFlow::Continue
        });
    }

    content.append(&section_title("Categories"));
    let cats = gtk::FlowBox::new();
    cats.set_selection_mode(gtk::SelectionMode::None);
    cats.set_homogeneous(true);
    cats.set_max_children_per_line(5);
    cats.set_min_children_per_line(2);
    cats.set_column_spacing(12);
    cats.set_row_spacing(12);
    for (id, label, icon, _) in CATEGORIES {
        let b = gtk::Button::new();
        let inner = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let img = gtk::Image::from_icon_name(category_icon(id, icon));
        img.set_pixel_size(24);
        inner.append(&img);
        inner.append(&gtk::Label::new(Some(label)));
        b.set_child(Some(&inner));
        b.add_css_class("category-button");
        let (app, id, label) = (app.clone(), id.to_string(), label.to_string());
        b.connect_clicked(move |_| open_category(&app, &id, &label));
        cats.insert(&b, -1);
    }
    content.append(&cats);

    if home.featured.len() > 6 {
        content.append(&section_title("Editor’s Picks"));
        content.append(&grid(app, &home.featured[6..]));
    }
    if !home.recent.is_empty() {
        content.append(&section_title("New & Updated"));
        content.append(&grid(app, &home.recent));
    }
    if home.featured.is_empty() && home.recent.is_empty() {
        let s = adw::StatusPage::new();
        s.set_icon_name(Some("system-search-symbolic"));
        s.set_title("Search for Software");
        s.set_description(Some("No application catalog was found. Use the search button to find packages."));
        content.append(&s);
    }
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&clamp(&content, 1100)));
    scroll.upcast()
}

fn featured_banner(app: &Rc<App>, p: &Package) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 24);
    b.add_css_class("featured");
    b.add_css_class(&banner_class(&p.name));
    b.set_hexpand(true);
    b.append(&icon_image(&p.icon, 128));
    let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text.set_valign(gtk::Align::Center);
    let name = gtk::Label::new(Some(&p.name));
    name.add_css_class("title-1");
    name.set_xalign(0.0);
    let summary = gtk::Label::new(Some(&p.summary));
    summary.add_css_class("summary");
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    text.append(&name);
    text.append(&summary);
    b.append(&text);
    let click = gtk::GestureClick::new();
    let (app, src, id) = (app.clone(), p.source, p.id.clone());
    click.connect_released(move |_, _, _, _| details::open(&app, src, &id));
    b.add_controller(click);
    b.set_cursor_from_name(Some("pointer"));
    b.upcast()
}

pub fn grid(app: &Rc<App>, pkgs: &[Package]) -> gtk::FlowBox {
    let g = tile_grid();
    let items: Rc<Vec<(Source, String)>> = Rc::new(pkgs.iter().map(|p| (p.source, p.id.clone())).collect());
    for p in pkgs {
        g.insert(&app_tile(p), -1);
    }
    let app = app.clone();
    g.connect_child_activated(move |_, child| {
        if let Some((s, id)) = items.get(child.index() as usize) {
            details::open(&app, *s, id);
        }
    });
    g
}

/// Open a category page. The app list is loaded first and the page is
/// pushed already filled (no spinner flash); the grid is a virtualized
/// GtkGridView, so only visible tiles are built even for 400+ apps.
pub fn open_category(app: &Rc<App>, id: &str, label: &str) {
    if app.loading_category.replace(true) {
        return;
    }
    let engine = app.engine.clone();
    let (id, label) = (id.to_string(), label.to_string());
    let app2 = app.clone();
    App::spawn(
        move || engine.category(&id),
        move |pkgs| {
            app2.loading_category.set(false);
            let content = category_view(&app2, pkgs);
            let tv = adw::ToolbarView::new();
            tv.set_content(Some(&content));
            let page = adw::NavigationPage::new(&tv, &label);
            tv.add_top_bar(&app2.drill_header(&page));
            app2.nav.push(&page);
        },
    );
}

fn category_view(app: &Rc<App>, pkgs: Vec<Package>) -> gtk::Widget {
    let count = gtk::Label::new(Some(&format!("{} applications", pkgs.len())));
    count.add_css_class("dim-label");
    count.set_xalign(0.0);
    count.set_margin_top(18);
    count.set_margin_bottom(6);
    count.set_margin_start(18);

    let store = gio::ListStore::new::<glib::BoxedAnyObject>();
    for p in pkgs {
        store.append(&glib::BoxedAnyObject::new(p));
    }
    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        if let Some(item) = item.downcast_ref::<gtk::ListItem>() {
            item.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
        }
    });
    factory.connect_bind(|_, item| {
        let Some(item) = item.downcast_ref::<gtk::ListItem>() else { return };
        let (Some(obj), Some(slot)) = (
            item.item().and_downcast::<glib::BoxedAnyObject>(),
            item.child().and_downcast::<gtk::Box>(),
        ) else {
            return;
        };
        while let Some(c) = slot.first_child() {
            slot.remove(&c);
        }
        slot.append(&app_tile(&obj.borrow::<Package>()));
    });
    let grid = gtk::GridView::new(Some(gtk::NoSelection::new(Some(store.clone()))), Some(factory));
    grid.set_min_columns(1);
    grid.set_max_columns(4);
    grid.set_single_click_activate(true);
    grid.add_css_class("app-grid");
    // GtkGridView carries the "view" class, which paints the content-view
    // background; tiles should sit on the page background like the front page.
    grid.remove_css_class("view");
    {
        let app = app.clone();
        grid.connect_activate(move |_, pos| {
            if let Some(obj) = store.item(pos).and_downcast::<glib::BoxedAnyObject>() {
                let p = obj.borrow::<Package>();
                details::open(&app, p.source, &p.id);
            }
        });
    }
    let clamp = adw::ClampScrollable::new();
    clamp.set_maximum_size(1100);
    clamp.set_tightening_threshold(1000);
    clamp.set_child(Some(&grid));
    let scroll = gtk::ScrolledWindow::new();
    scroll.set_vexpand(true);
    scroll.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroll.set_child(Some(&clamp));

    let header = adw::Clamp::new();
    header.set_maximum_size(1100);
    header.set_tightening_threshold(1000);
    header.set_child(Some(&count));
    let b = gtk::Box::new(gtk::Orientation::Vertical, 0);
    b.append(&header);
    b.append(&scroll);
    b.upcast()
}

impl Explore {
    pub fn show_home(&self) {
        if self.widget.child_by_name("home").is_some() {
            self.widget.set_visible_child_name("home");
        } else {
            self.widget.set_visible_child_name("loading");
        }
    }

    pub fn search(self: &Rc<Self>, app: &Rc<App>, query: String) {
        let q = query.trim().to_string();
        if q.is_empty() {
            self.show_home();
            return;
        }
        let serial = {
            let mut s = self.search_serial.borrow_mut();
            *s += 1;
            *s
        };
        self.widget.set_visible_child_name("searching");
        let engine = app.engine.clone();
        let (ex, app) = (self.clone(), app.clone());
        App::spawn(
            move || engine.search(&q),
            move |res| {
                if *ex.search_serial.borrow() != serial {
                    return; // a newer search is running
                }
                *ex.results.borrow_mut() = res;
                ex.render_results(&app);
                ex.widget.set_visible_child_name("results");
            },
        );
    }

    fn render_results(&self, app: &Rc<App>) {
        self.results_list.remove_all();
        let filter = SOURCE_FILTERS[self.source_filter.selected() as usize % SOURCE_FILTERS.len()].1;
        // Without AppStream data for system packages "apps only" would hide
        // every system package, so it only filters sources with metadata.
        let native_meta = app.engine.native_appstream_available();
        let apps_only = self.apps_only.is_active();
        let results = self.results.borrow();
        let shown: Vec<&Package> = results
            .iter()
            .filter(|p| match filter {
                None => true,
                Some(s) => p.source == s || p.alternatives.iter().any(|a| a.source == s),
            })
            .filter(|p| {
                !apps_only || p.is_app || (!native_meta && matches!(p.source, Source::Native | Source::Aur))
            })
            .take(300)
            .collect();
        for p in &shown {
            let row = app_row(p, None);
            let (app2, s, id) = (app.clone(), p.source, p.id.clone());
            row.connect_activated(move |_| details::open(&app2, s, &id));
            self.results_list.append(&row);
        }
        self.results_list.set_visible(!shown.is_empty());
        self.results_status.set_visible(shown.is_empty());
        if shown.is_empty() && apps_only && !results.is_empty() {
            self.results_status.set_description(Some("Only non-application packages matched. Turn off “Applications only” to see them."));
        } else {
            self.results_status.set_description(Some("Try different keywords or another source."));
        }
    }
}
