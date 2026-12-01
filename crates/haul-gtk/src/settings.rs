//! Preferences dialog covering every configuration option.

use crate::app::{App, Job};
use adw::prelude::*;
use gtk::gio;
use haul_core::backend::flatpak::Flatpak;
use haul_core::config::{ColorScheme, Config, FlatpakScope, PreferredSource, Toolkit};
use haul_core::distro::Family;
use std::cell::RefCell;
use std::rc::Rc;

type Cfg = Rc<RefCell<Config>>;

fn switch(g: &adw::PreferencesGroup, cfg: &Cfg, title: &str, sub: &str, get: fn(&Config) -> bool, set: fn(&mut Config, bool)) -> adw::SwitchRow {
    let r = adw::SwitchRow::new();
    r.set_title(title);
    if !sub.is_empty() {
        r.set_subtitle(sub);
    }
    r.set_active(get(&cfg.borrow()));
    let cfg = cfg.clone();
    r.connect_active_notify(move |r| set(&mut cfg.borrow_mut(), r.is_active()));
    g.add(&r);
    r
}

#[allow(clippy::too_many_arguments)]
fn spin(g: &adw::PreferencesGroup, cfg: &Cfg, title: &str, sub: &str, min: f64, max: f64, step: f64, digits: u32, get: fn(&Config) -> f64, set: fn(&mut Config, f64)) -> adw::SpinRow {
    let r = adw::SpinRow::with_range(min, max, step);
    r.set_title(title);
    if !sub.is_empty() {
        r.set_subtitle(sub);
    }
    r.set_digits(digits);
    r.set_value(get(&cfg.borrow()));
    let cfg = cfg.clone();
    r.connect_value_notify(move |r| set(&mut cfg.borrow_mut(), r.value()));
    g.add(&r);
    r
}

fn combo(g: &adw::PreferencesGroup, cfg: &Cfg, title: &str, sub: &str, options: &[&str], get: fn(&Config) -> u32, set: fn(&mut Config, u32)) -> adw::ComboRow {
    let r = adw::ComboRow::new();
    r.set_title(title);
    if !sub.is_empty() {
        r.set_subtitle(sub);
    }
    r.set_model(Some(&gtk::StringList::new(options)));
    r.set_selected(get(&cfg.borrow()));
    let cfg = cfg.clone();
    r.connect_selected_notify(move |r| set(&mut cfg.borrow_mut(), r.selected()));
    g.add(&r);
    r
}

fn entry(g: &adw::PreferencesGroup, cfg: &Cfg, title: &str, get: fn(&Config) -> String, set: fn(&mut Config, String)) -> adw::EntryRow {
    let r = adw::EntryRow::new();
    r.set_title(title);
    r.set_text(&get(&cfg.borrow()));
    let cfg = cfg.clone();
    r.connect_changed(move |r| set(&mut cfg.borrow_mut(), r.text().to_string()));
    g.add(&r);
    r
}

fn group(page: &adw::PreferencesPage, title: &str, desc: &str) -> adw::PreferencesGroup {
    let g = adw::PreferencesGroup::new();
    g.set_title(title);
    if !desc.is_empty() {
        g.set_description(Some(desc));
    }
    page.add(&g);
    g
}

/// Split user input ("linux-zen, nvidia-*  mesa") into new, unique entries.
fn parse_patterns(input: &str, existing: &[String]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for p in input.split(|c: char| c.is_whitespace() || c == ',') {
        let p = p.trim();
        if !p.is_empty() && !existing.iter().any(|e| e == p) && !out.iter().any(|e| e == p) {
            out.push(p.to_string());
        }
    }
    out
}

/// Editable list of reboot-trigger packages: a scrollable boxed list with a
/// remove button per row, an entry row to add, and a reset button.
fn reboot_package_list(g: &adw::PreferencesGroup, cfg: &Cfg) {
    let list = gtk::ListBox::new();
    list.set_selection_mode(gtk::SelectionMode::None);
    list.add_css_class("boxed-list");
    let scroller = gtk::ScrolledWindow::new();
    scroller.set_hscrollbar_policy(gtk::PolicyType::Never);
    scroller.set_max_content_height(336);
    scroller.set_propagate_natural_height(true);
    scroller.set_overflow(gtk::Overflow::Hidden);
    scroller.add_css_class("reboot-scroller");
    scroller.set_child(Some(&list));
    g.add(&scroller);

    let add = adw::EntryRow::new();
    add.set_title("Add Package or Pattern");
    add.set_show_apply_button(true);
    let add_list = gtk::ListBox::new();
    add_list.add_css_class("boxed-list");
    add_list.set_selection_mode(gtk::SelectionMode::None);
    add_list.set_margin_top(12);
    add_list.append(&add);
    g.add(&add_list);

    let reset = gtk::Button::with_label("Reset");
    reset.add_css_class("flat");
    reset.set_valign(gtk::Align::Center);
    reset.set_tooltip_text(Some("Restore the default list"));
    g.set_header_suffix(Some(&reset));

    // The row's remove button re-renders the list, hence the shared slot.
    type Render = Rc<RefCell<Option<Rc<dyn Fn()>>>>;
    let render: Render = Rc::new(RefCell::new(None));
    let r: Rc<dyn Fn()> = {
        let (list, cfg, render, scroller) = (list.clone(), cfg.clone(), render.clone(), scroller.clone());
        Rc::new(move || {
            list.remove_all();
            let items = cfg.borrow().updates.reboot_packages.clone();
            // Show up to six rows, then scroll (rows are ~56px tall).
            scroller.set_min_content_height((items.len().max(1) as i32 * 56).min(336));
            if items.is_empty() {
                let row = adw::ActionRow::new();
                row.set_title("No packages — restarts are never recommended");
                row.add_css_class("dim-label");
                list.append(&row);
            }
            for (i, pat) in items.iter().enumerate() {
                let row = adw::ActionRow::new();
                row.set_use_markup(false);
                row.set_title(pat);
                let del = gtk::Button::from_icon_name("user-trash-symbolic");
                del.add_css_class("flat");
                del.set_valign(gtk::Align::Center);
                del.set_tooltip_text(Some("Remove"));
                let (cfg, render) = (cfg.clone(), render.clone());
                del.connect_clicked(move |_| {
                    cfg.borrow_mut().updates.reboot_packages.remove(i);
                    if let Some(f) = render.borrow().clone() {
                        f();
                    }
                });
                row.add_suffix(&del);
                list.append(&row);
            }
        })
    };
    *render.borrow_mut() = Some(r.clone());
    r();

    {
        let (cfg, r) = (cfg.clone(), r.clone());
        add.connect_apply(move |e| {
            let new = parse_patterns(&e.text(), &cfg.borrow().updates.reboot_packages);
            if !new.is_empty() {
                cfg.borrow_mut().updates.reboot_packages.extend(new);
                r();
            }
            e.set_text("");
        });
    }
    {
        let (cfg, r) = (cfg.clone(), r.clone());
        reset.connect_clicked(move |_| {
            cfg.borrow_mut().updates.reboot_packages =
                haul_core::reboot::DEFAULT_REBOOT_PACKAGES.iter().map(|s| s.to_string()).collect();
            r();
        });
    }
}

pub fn apply_color_scheme(c: ColorScheme) {
    adw::StyleManager::default().set_color_scheme(match c {
        ColorScheme::System => adw::ColorScheme::Default,
        ColorScheme::Light => adw::ColorScheme::ForceLight,
        ColorScheme::Dark => adw::ColorScheme::ForceDark,
    });
}

pub fn show(app: &Rc<App>) {
    let cfg: Cfg = Rc::new(RefCell::new(app.engine.config()));
    let dialog = adw::PreferencesDialog::new();
    dialog.set_search_enabled(true);
    let family = app.engine.distro.family;

    // ------------------------------------------------------------ General
    let p = adw::PreferencesPage::new();
    p.set_title("General");
    p.set_name(Some("general"));
    p.set_icon_name(Some("preferences-system-symbolic"));
    let g = group(&p, "Appearance", "");
    combo(&g, &cfg, "Interface Toolkit", "Which front-end “haul” starts. Takes effect the next time Haul starts.",
        &["Automatic (match desktop)", "GTK / libadwaita", "Qt / Kirigami"],
        |c| match c.general.toolkit { Toolkit::Auto => 0, Toolkit::Gtk => 1, Toolkit::Qt => 2 },
        |c, v| c.general.toolkit = match v { 1 => Toolkit::Gtk, 2 => Toolkit::Qt, _ => Toolkit::Auto });
    let scheme = combo(&g, &cfg, "Style", "", &["Follow system", "Light", "Dark"],
        |c| match c.general.color_scheme { ColorScheme::System => 0, ColorScheme::Light => 1, ColorScheme::Dark => 2 },
        |c, v| c.general.color_scheme = match v { 1 => ColorScheme::Light, 2 => ColorScheme::Dark, _ => ColorScheme::System });
    scheme.connect_selected_notify(|r| apply_color_scheme(match r.selected() { 1 => ColorScheme::Light, 2 => ColorScheme::Dark, _ => ColorScheme::System }));
    let g = group(&p, "Browsing", "");
    switch(&g, &cfg, "Show Only Applications", "Hide libraries and other packages in search results by default",
        |c| c.general.apps_only, |c, v| c.general.apps_only = v);
    combo(&g, &cfg, "Preferred Source", "Shown first when an application is available from several sources",
        &["System package", "Flatpak"],
        |c| match c.general.preferred_source { PreferredSource::Native => 0, PreferredSource::Flatpak => 1 },
        |c, v| c.general.preferred_source = if v == 1 { PreferredSource::Flatpak } else { PreferredSource::Native });
    switch(&g, &cfg, "Load Screenshots", "Download screenshots on the details page",
        |c| c.general.load_screenshots, |c, v| c.general.load_screenshots = v);
    spin(&g, &cfg, "Maximum Search Results", "Per source", 50.0, 2000.0, 50.0, 0,
        |c| c.general.max_results as f64, |c, v| c.general.max_results = v as usize);
    dialog.add(&p);

    // ------------------------------------------------------------ Updates
    let p = adw::PreferencesPage::new();
    p.set_title("Updates");
    p.set_name(Some("updates"));
    p.set_icon_name(Some("software-update-available-symbolic"));
    let g = group(&p, "Automatic Checks", "Performed by the tray icon in the background");
    switch(&g, &cfg, "Check for Updates Automatically", "", |c| c.updates.check_automatically, |c, v| c.updates.check_automatically = v);
    spin(&g, &cfg, "Check Every (Hours)", "", 0.5, 168.0, 0.5, 1,
        |c| c.updates.check_interval_hours, |c, v| c.updates.check_interval_hours = v);
    spin(&g, &cfg, "Delay After Login (Minutes)", "Wait before the first check so login stays fast", 0.0, 60.0, 1.0, 0,
        |c| c.updates.startup_delay_minutes as f64, |c, v| c.updates.startup_delay_minutes = v as u32);
    let g = group(&p, "Sources to Check", "");
    if family == Family::Arch {
        switch(&g, &cfg, "AUR Packages", "", |c| c.updates.check_aur, |c, v| c.updates.check_aur = v);
        switch(&g, &cfg, "AUR Development Packages (-git)", "Slower: asks paru to check upstream repositories",
            |c| c.updates.check_aur_devel, |c, v| c.updates.check_aur_devel = v);
    }
    switch(&g, &cfg, "Flatpak Applications and Runtimes", "", |c| c.updates.check_flatpak, |c, v| c.updates.check_flatpak = v);
    switch(&g, &cfg, "AppImages", "Uses the update information embedded in each AppImage", |c| c.updates.check_appimage, |c, v| c.updates.check_appimage = v);
    let g = group(&p, "Notifications", "");
    switch(&g, &cfg, "Notify When Updates Are Available", "", |c| c.updates.notify, |c, v| c.updates.notify = v);
    switch(&g, &cfg, "Only Notify About New Updates", "Stay quiet when the list did not change since the last check",
        |c| c.updates.notify_only_on_change, |c, v| c.updates.notify_only_on_change = v);
    switch(&g, &cfg, "Tell Me When a Restart Is Recommended", "After kernel, init, driver or C library updates",
        |c| c.updates.reboot_notifications, |c, v| c.updates.reboot_notifications = v);
    let g = group(&p, "Restart Detection", "Updating any of these packages makes Haul recommend a restart. * matches any characters, e.g. linux-*.");
    reboot_package_list(&g, &cfg);
    if family == Family::Suse {
        let g = group(&p, "openSUSE", "");
        switch(&g, &cfg, "Use Distribution Upgrade (zypper dup)", "Recommended on Tumbleweed",
            |c| c.updates.zypper_dist_upgrade, |c, v| c.updates.zypper_dist_upgrade = v);
    }
    let g = group(&p, "Tray Icon", "");
    switch(&g, &cfg, "Start the Tray Icon When I Log In", "", |c| c.tray.autostart, |c, v| c.tray.autostart = v);
    switch(&g, &cfg, "Hide the Icon While up to Date", "The icon stays available in the system tray overflow",
        |c| c.tray.hide_when_up_to_date, |c, v| c.tray.hide_when_up_to_date = v);
    dialog.add(&p);

    // ------------------------------------------------------------ Sources
    let p = adw::PreferencesPage::new();
    p.set_title("Sources");
    p.set_name(Some("sources"));
    p.set_icon_name(Some("system-software-install-symbolic"));
    let g = group(&p, &format!("System Packages ({})", app.engine.distro.native_tool()), &app.engine.distro.pretty_name);
    if family == Family::Arch {
        switch(&g, &cfg, "Upgrade the System When Installing", "Installs with pacman -Syu so new packages never cause a partial upgrade (recommended)",
            |c| c.native.sysupgrade_on_install, |c, v| c.native.sysupgrade_on_install = v);
        switch(&g, &cfg, "Remove Unneeded Dependencies", "Remove with pacman -Rns",
            |c| c.native.remove_recursive, |c, v| c.native.remove_recursive = v);
        spin(&g, &cfg, "Cached Versions to Keep", "Used when cleaning the package cache", 0.0, 10.0, 1.0, 0,
            |c| c.native.cache_keep_versions as f64, |c, v| c.native.cache_keep_versions = v as u32);
    } else {
        switch(&g, &cfg, "Remove Unneeded Dependencies", "Run autoremove after removing software",
            |c| c.native.autoremove, |c, v| c.native.autoremove = v);
    }
    if family == Family::Arch {
        let g = group(&p, "Arch User Repository", "Packages are built from source with paru");
        if !app.engine.paru_available() {
            let r = adw::ActionRow::new();
            r.set_title("paru Is Not Installed");
            r.set_subtitle("Install paru to build packages from the AUR");
            r.add_prefix(&gtk::Image::from_icon_name("dialog-warning-symbolic"));
            g.add(&r);
        }
        switch(&g, &cfg, "Enable AUR Support", "", |c| c.aur.enabled, |c, v| c.aur.enabled = v);
        switch(&g, &cfg, "Review PKGBUILD Before Building", "", |c| c.aur.review_pkgbuild, |c, v| c.aur.review_pkgbuild = v);
        entry(&g, &cfg, "Extra paru Options", |c| c.aur.paru_flags.join(" "),
            |c, v| c.aur.paru_flags = v.split_whitespace().map(String::from).collect());
        entry(&g, &cfg, "Elevation Program for paru", |c| c.aur.sudo_program.clone(), |c, v| c.aur.sudo_program = v);
    }
    let g = group(&p, "Flatpak", "");
    switch(&g, &cfg, "Enable Flatpak Support", "", |c| c.flatpak.enabled, |c, v| c.flatpak.enabled = v);
    combo(&g, &cfg, "Install For", "", &["All users (system)", "Only me (user)"],
        |c| match c.flatpak.default_scope { FlatpakScope::System => 0, FlatpakScope::User => 1 },
        |c, v| c.flatpak.default_scope = if v == 1 { FlatpakScope::User } else { FlatpakScope::System });
    let remotes = Flatpak::remotes();
    if remotes.len() > 1 {
        let strs: Vec<&str> = remotes.iter().map(String::as_str).collect();
        let r = adw::ComboRow::new();
        r.set_title("Default Remote");
        r.set_model(Some(&gtk::StringList::new(&strs)));
        let cur = cfg.borrow().flatpak.default_remote.clone();
        r.set_selected(remotes.iter().position(|x| *x == cur).unwrap_or(0) as u32);
        let (cfg2, remotes2) = (cfg.clone(), remotes.clone());
        r.connect_selected_notify(move |r| {
            if let Some(x) = remotes2.get(r.selected() as usize) {
                cfg2.borrow_mut().flatpak.default_remote = x.clone();
            }
        });
        g.add(&r);
    }
    let g = group(&p, "AppImage", "AppImages are integrated the same way as Gear Lever does, so both apps manage the same AppImages");
    switch(&g, &cfg, "Enable AppImage Support", "", |c| c.appimage.enabled, |c, v| c.appimage.enabled = v);
    let follow = switch(&g, &cfg, "Use Gear Lever’s Folder",
        &format!("Currently {}", haul_core::gearlever::default_folder().display()),
        |c| c.appimage.follow_gearlever_folder, |c, v| c.appimage.follow_gearlever_folder = v);
    let dir_row = adw::ActionRow::new();
    follow.bind_property("active", &dir_row, "sensitive").invert_boolean().sync_create().build();
    dir_row.set_title("AppImage Folder");
    dir_row.set_use_markup(false);
    dir_row.set_subtitle(&cfg.borrow().appimage.directory.display().to_string());
    let pick = gtk::Button::from_icon_name("folder-open-symbolic");
    pick.set_valign(gtk::Align::Center);
    pick.add_css_class("flat");
    {
        let (cfg2, row, win) = (cfg.clone(), dir_row.clone(), app.window.clone());
        pick.connect_clicked(move |_| {
            let d = gtk::FileDialog::new();
            d.set_title("Choose the AppImage Folder");
            let (cfg3, row2) = (cfg2.clone(), row.clone());
            d.select_folder(Some(&win), None::<&gio::Cancellable>, move |res| {
                if let Some(path) = res.ok().and_then(|f| f.path()) {
                    row2.set_subtitle(&path.display().to_string());
                    cfg3.borrow_mut().appimage.directory = path;
                }
            });
        });
    }
    dir_row.add_suffix(&pick);
    g.add(&dir_row);
    switch(&g, &cfg, "Move Files Into the Folder", "Otherwise the AppImage is copied",
        |c| c.appimage.move_on_install, |c, v| c.appimage.move_on_install = v);
    switch(&g, &cfg, "Allow Self-Extraction", "Run the AppImage to read its icon when unsquashfs cannot (runs code from the file)",
        |c| c.appimage.allow_self_extract, |c, v| c.appimage.allow_self_extract = v);
    dialog.add(&p);

    // -------------------------------------------------------- Maintenance
    let p = adw::PreferencesPage::new();
    p.set_title("Maintenance");
    p.set_name(Some("maintenance"));
    p.set_icon_name(Some("applications-system-symbolic"));
    let g = group(&p, "Clean Up", "");
    let action_row = |title: &str, sub: &str, label: &str| {
        let r = adw::ActionRow::new();
        r.set_title(title);
        r.set_subtitle(sub);
        let b = gtk::Button::with_label(label);
        b.set_valign(gtk::Align::Center);
        r.add_suffix(&b);
        g.add(&r);
        (r, b)
    };
    if family == Family::Arch {
        let (row, b) = action_row("Remove Orphaned Packages", "Dependencies that nothing needs any more", "Remove");
        let engine = app.engine.clone();
        let row2 = row.clone();
        App::spawn(move || engine.orphans(), move |o| {
            row2.set_subtitle(&if o.is_empty() { "No orphaned packages".to_string() } else { format!("{} orphaned packages: {}", o.len(), o.join(", ")) });
        });
        let a = app.clone();
        b.connect_clicked(move |_| a.run_job("Removing Orphaned Packages", Job::RemoveOrphans, || {}));
    } else if matches!(family, Family::Debian | Family::Fedora) {
        let (_, b) = action_row("Remove Unneeded Packages", "autoremove", "Remove");
        let a = app.clone();
        b.connect_clicked(move |_| a.run_job("Removing Unneeded Packages", Job::RemoveOrphans, || {}));
    }
    let (_, b) = action_row("Clean Package Cache", "Also removes unused Flatpak runtimes", "Clean");
    let a = app.clone();
    b.connect_clicked(move |_| a.run_job("Cleaning Caches", Job::CleanCache, || {}));
    let g2 = group(&p, "About This System", "");
    let info = adw::ActionRow::new();
    info.set_title(&app.engine.distro.pretty_name);
    let srcs: Vec<&str> = app.engine.enabled_sources().iter().map(|s| s.label()).collect();
    info.set_subtitle(&format!("Package manager: {} · Sources: {}", app.engine.distro.native_tool(), srcs.join(", ")));
    g2.add(&info);
    dialog.add(&p);

    let app2 = app.clone();
    dialog.connect_closed(move |_| {
        let new = cfg.borrow().clone();
        let autostart = new.tray.autostart;
        match app2.engine.set_config(new) {
            Ok(()) => {
                if autostart {
                    // Start the tray now; it refuses to run twice.
                    let _ = std::process::Command::new(haul_core::autostart::tray_command().trim_matches('"')).spawn();
                }
            }
            Err(e) => app2.show_error("Could not save settings", &format!("{e:#}")),
        }
        app2.changed();
    });
    // Snapshot mode: open a given page (HAUL_SNAPSHOT_PAGE=settings:updates).
    if let Some(page) = std::env::var("HAUL_SNAPSHOT_PAGE").ok().and_then(|p| p.strip_prefix("settings:").map(String::from)) {
        dialog.set_visible_page_name(&page);
    }
    dialog.present(Some(&app.window));
}
