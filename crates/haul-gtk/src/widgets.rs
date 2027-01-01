//! Reusable widgets: icons, source badges, app tiles and rows, screenshots.

use adw::prelude::*;
use gtk::{gdk, gio, glib};
use haul_core::model::{Icon, Package, Source};
use std::cell::RefCell;
use std::collections::HashMap;

pub const FALLBACK_ICON: &str = "package-x-generic";

/// Build an image for a package icon, falling back to a generic icon when
/// the theme does not have it.
pub fn icon_image(icon: &Icon, size: i32) -> gtk::Image {
    let img = match icon {
        Icon::File(p) if std::path::Path::new(p).exists() => gtk::Image::from_file(p),
        Icon::Themed(name) if has_icon(name) => gtk::Image::from_icon_name(name),
        Icon::Remote(url) => {
            let img = gtk::Image::from_icon_name(FALLBACK_ICON);
            load_remote_into(url.clone(), img.clone());
            img
        }
        _ => gtk::Image::from_icon_name(FALLBACK_ICON),
    };
    img.set_pixel_size(size);
    img.add_css_class("app-icon");
    img
}

fn has_icon(name: &str) -> bool {
    gdk::Display::default().is_some_and(|d| gtk::IconTheme::for_display(&d).has_icon(name))
}

/// Icon for a category button. Adwaita dropped the full-colour
/// `applications-*` icons (some live on in an optional legacy package, as
/// small bitmaps), so use its symbolic ones, which also match each other.
/// A theme without the symbolic icon gets the standard name.
pub fn category_icon<'a>(id: &str, standard: &'a str) -> &'a str {
    let symbolic = match id {
        "internet" => "web-browser-symbolic",
        "office" => "x-office-document-symbolic",
        "graphics" => "applications-graphics-symbolic",
        "multimedia" => "applications-multimedia-symbolic",
        "games" => "applications-games-symbolic",
        "development" => "utilities-terminal-symbolic",
        "education" => "applications-science-symbolic",
        "utilities" => "applications-utilities-symbolic",
        "system" => "applications-system-symbolic",
        _ => return standard,
    };
    if has_icon(symbolic) { symbolic } else { standard }
}

thread_local! {
    static TEXTURES: RefCell<HashMap<String, gdk::Texture>> = RefCell::new(HashMap::new());
}

/// Download an image (cached per session) and hand back a texture.
pub fn load_texture(url: String, done: impl FnOnce(Option<gdk::Texture>) + 'static) {
    if let Some(t) = TEXTURES.with(|c| c.borrow().get(&url).cloned()) {
        done(Some(t));
        return;
    }
    glib::spawn_future_local(async move {
        let u = url.clone();
        let bytes = gio::spawn_blocking(move || haul_core::http::get_bytes(&u, 20 * 1024 * 1024).ok())
            .await
            .ok()
            .flatten();
        let tex = bytes.and_then(|b| gdk::Texture::from_bytes(&glib::Bytes::from_owned(b)).ok());
        if let Some(t) = &tex {
            TEXTURES.with(|c| c.borrow_mut().insert(url, t.clone()));
        }
        done(tex);
    });
}

fn load_remote_into(url: String, img: gtk::Image) {
    load_texture(url, move |t| {
        if let Some(t) = t {
            img.set_paintable(Some(&t));
        }
    });
}

/// Small colored pill naming the package source.
pub fn source_badge(source: Source, origin: &str) -> gtk::Label {
    let text = match source {
        Source::Native if !origin.is_empty() && origin != "local" => format!("{} · {origin}", source.label()),
        _ => source.label().to_string(),
    };
    let l = gtk::Label::new(Some(&text));
    l.add_css_class("badge");
    l.add_css_class(&format!("badge-{}", source.as_str()));
    l.set_valign(gtk::Align::Center);
    l
}

pub fn installed_badge() -> gtk::Label {
    let l = gtk::Label::new(Some("Installed"));
    l.add_css_class("badge");
    l.add_css_class("badge-installed");
    l.set_valign(gtk::Align::Center);
    l
}

/// Square-ish card for grids (front page, categories).
pub fn app_tile(p: &Package) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Horizontal, 12);
    b.add_css_class("card");
    b.add_css_class("app-tile");
    // Installed apps get a check emblem on the icon (as in Mint's store)
    // instead of another badge, so the badge row always fits one line.
    let icon = gtk::Overlay::new();
    icon.set_child(Some(&icon_image(&p.icon, 64)));
    icon.set_valign(gtk::Align::Center);
    if p.is_installed() || p.alternatives.iter().any(|a| a.installed) {
        let check = gtk::Image::from_icon_name("object-select-symbolic");
        check.set_pixel_size(12);
        check.add_css_class("installed-emblem");
        check.set_halign(gtk::Align::End);
        check.set_valign(gtk::Align::End);
        check.set_tooltip_text(Some("Installed"));
        icon.add_overlay(&check);
    }
    b.append(&icon);
    let text = gtk::Box::new(gtk::Orientation::Vertical, 6);
    text.set_valign(gtk::Align::Center);
    text.set_hexpand(true);
    let name = gtk::Label::new(Some(&p.name));
    name.add_css_class("heading");
    name.set_xalign(0.0);
    name.set_ellipsize(gtk::pango::EllipsizeMode::End);
    let summary = gtk::Label::new(Some(&p.summary));
    summary.add_css_class("dim-label");
    summary.add_css_class("caption");
    summary.set_xalign(0.0);
    summary.set_wrap(true);
    summary.set_lines(2);
    summary.set_ellipsize(gtk::pango::EllipsizeMode::End);
    summary.set_max_width_chars(30);
    let badges = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    badges.append(&source_badge(p.source, ""));
    for a in p.alternatives.iter().take(2) {
        badges.append(&source_badge(a.source, ""));
    }
    // Summary always reserves two lines so tiles line up.
    summary.set_height_request(2 * 15);
    summary.set_valign(gtk::Align::Start);
    text.append(&name);
    text.append(&summary);
    text.append(&badges);
    b.append(&text);
    b.set_size_request(300, 108);
    b.upcast()
}

/// List row for search results and installed lists.
pub fn app_row(p: &Package, suffix: Option<&gtk::Widget>) -> adw::ActionRow {
    let row = adw::ActionRow::new();
    row.set_use_markup(false);
    row.set_title(&p.name);
    let sub = if p.summary.is_empty() { p.id.clone() } else { p.summary.clone() };
    row.set_subtitle(&sub);
    row.set_subtitle_lines(2);
    row.add_prefix(&icon_image(&p.icon, 48));
    let badges = gtk::Box::new(gtk::Orientation::Horizontal, 6);
    badges.set_valign(gtk::Align::Center);
    if p.is_installed() {
        badges.append(&installed_badge());
    }
    badges.append(&source_badge(p.source, &p.origin));
    for a in &p.alternatives {
        badges.append(&source_badge(a.source, ""));
    }
    row.add_suffix(&badges);
    if let Some(s) = suffix {
        row.add_suffix(s);
    }
    row.set_activatable(true);
    row
}

pub fn section_title(text: &str) -> gtk::Label {
    let l = gtk::Label::new(Some(text));
    l.add_css_class("title-3");
    l.set_xalign(0.0);
    l.set_margin_top(18);
    l.set_margin_bottom(6);
    l
}

/// A flow box configured for app tiles.
pub fn tile_grid() -> gtk::FlowBox {
    let f = gtk::FlowBox::new();
    f.set_selection_mode(gtk::SelectionMode::None);
    f.set_homogeneous(true);
    f.set_min_children_per_line(1);
    f.set_max_children_per_line(4);
    f.set_column_spacing(12);
    f.set_row_spacing(12);
    f.set_activate_on_single_click(true);
    f
}

pub fn spinner_page(text: &str) -> gtk::Widget {
    let b = gtk::Box::new(gtk::Orientation::Vertical, 12);
    b.set_valign(gtk::Align::Center);
    b.set_halign(gtk::Align::Center);
    b.set_vexpand(true);
    let s = gtk::Spinner::new();
    s.set_size_request(32, 32);
    s.start();
    b.append(&s);
    let l = gtk::Label::new(Some(text));
    l.add_css_class("dim-label");
    b.append(&l);
    b.upcast()
}

pub fn clamp(child: &impl IsA<gtk::Widget>, max: i32) -> adw::Clamp {
    let c = adw::Clamp::new();
    c.set_maximum_size(max);
    c.set_tightening_threshold(max - 100);
    c.set_child(Some(child));
    c
}

/// Deterministic gradient class for featured banners.
pub fn banner_class(name: &str) -> String {
    let h = name.bytes().fold(7u32, |a, b| a.wrapping_mul(31).wrapping_add(b as u32));
    format!("banner-{}", h % 6)
}

pub const CSS: &str = r#"
.app-tile { padding: 12px; transition: background 150ms; }
.app-tile:hover { background-color: alpha(@accent_bg_color, 0.08); }
flowboxchild { padding: 0; border-radius: 12px; }
.badge { font-size: 0.78em; font-weight: 600; padding: 1px 8px; border-radius: 99px; }
.badge { color: @window_fg_color; }
.badge-native { background: alpha(#3584e4, 0.32); }
.badge-aur { background: alpha(#1793d1, 0.32); }
.badge-flatpak { background: alpha(#9141ac, 0.35); }
.badge-appimage { background: alpha(#e66100, 0.35); }
.badge-installed { background: alpha(#2ec27e, 0.35); }
.installed-emblem { background: @success_bg_color; color: white; border-radius: 99px; padding: 4px; margin: 0 -2px -2px 0; box-shadow: 0 0 0 2px @card_bg_color; }
.badge-reboot { background: alpha(#e01b24, 0.38); }
.featured { border-radius: 18px; padding: 24px 36px; min-height: 180px; color: white; }
.featured .title-1 { color: white; }
.featured .summary { color: alpha(white, 0.88); font-size: 1.15em; }
.banner-0 { background: linear-gradient(120deg, #1c71d8, #613583); }
.banner-1 { background: linear-gradient(120deg, #26a269, #1a5fb4); }
.banner-2 { background: linear-gradient(120deg, #c64600, #a51d2d); }
.banner-3 { background: linear-gradient(120deg, #613583, #a51d2d); }
.banner-4 { background: linear-gradient(120deg, #1a5fb4, #26a269); }
.banner-5 { background: linear-gradient(120deg, #2d4a6b, #1c71d8); }
.category-button { padding: 12px 18px; border-radius: 12px; }
.category-button image { margin-right: 6px; }
.screenshot { border-radius: 12px; }
gridview.app-grid { background: none; padding: 0 12px 24px 12px; }
gridview.app-grid > child { padding: 6px; background: none; border-radius: 12px; }
gridview.app-grid > child:focus-visible { outline: 2px solid alpha(@accent_color, 0.5); }
.reboot-scroller { border-radius: 12px; }
.log-view { font-family: monospace; font-size: 0.9em; padding: 12px; }
.details-header { padding: 6px 0 12px 0; }
"#;
