//! Haul — GTK4 / libadwaita front-end.

mod app;
mod details;
mod explore;
mod preview;
mod installed;
mod settings;
mod updates;
mod widgets;

use adw::prelude::*;
use app::{App, Job};
use gtk::{gdk, gio, glib};
use haul_core::model::{Action, Source, Transaction};
use haul_core::{Config, Engine};
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

const APP_ID: &str = "org.haul.Haul";

struct Ui {
    app: Rc<App>,
    updates: Rc<updates::Updates>,
    search_toggle: gtk::ToggleButton,
}

thread_local! {
    static UI: RefCell<Option<Rc<Ui>>> = const { RefCell::new(None) };
}

fn page_arg(args: &[String]) -> Option<String> {
    let i = args.iter().position(|a| a == "--page")?;
    args.get(i + 1).cloned()
}

/// The file after `--open`, resolved against the launching process's
/// working directory (this may be a remote instance).
fn open_arg(cmd: &gio::ApplicationCommandLine, args: &[String]) -> Option<std::path::PathBuf> {
    let i = args.iter().position(|a| a == "--open")?;
    cmd.create_file_for_arg(args.get(i + 1)?).path()
}

fn open_file(ui: &Rc<Ui>, path: std::path::PathBuf) {
    ui.app.open_file(path);
}

fn show_page(ui: &Rc<Ui>, page: Option<&str>) {
    match page {
        Some("settings") => settings::show(&ui.app),
        Some(p @ ("explore" | "installed" | "updates")) => {
            ui.app.nav.pop_to_tag("main");
            ui.app.stack.set_visible_child_name(p);
        }
        _ => {}
    }
}

fn build_ui(gapp: &adw::Application) -> Rc<Ui> {
    let engine = Arc::new(Engine::new(Config::load()));
    haul_core::autostart::ensure_tray(&engine.config());
    settings::apply_color_scheme(engine.config().general.color_scheme);

    let provider = gtk::CssProvider::new();
    provider.load_from_string(widgets::CSS);
    if let Some(d) = gdk::Display::default() {
        gtk::style_context_add_provider_for_display(&d, &provider, gtk::STYLE_PROVIDER_PRIORITY_APPLICATION);
        // Development builds: find our icons in the source tree.
        let dev = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/icons");
        if dev.exists() {
            gtk::IconTheme::for_display(&d).add_search_path(&dev);
        }
    }

    let window = adw::ApplicationWindow::builder()
        .application(gapp)
        .title("Haul")
        .icon_name("haul")
        .default_width(1120)
        .default_height(780)
        .width_request(360)
        .height_request(400)
        .build();

    let stack = adw::ViewStack::new();
    let nav = adw::NavigationView::new();
    let toasts = adw::ToastOverlay::new();
    let banner = adw::Banner::new("");

    let app = Rc::new(App {
        engine: engine.clone(),
        window: window.clone(),
        nav: nav.clone(),
        toasts: toasts.clone(),
        stack: stack.clone(),
        banner: banner.clone(),
        busy: Cell::new(false),
        loading_category: Cell::new(false),
        listeners: RefCell::new(Vec::new()),
    });

    // Pages.
    let explore = explore::build(&app);
    stack.add_titled_with_icon(&explore.widget, Some("explore"), "Explore", "system-software-install-symbolic");
    let installed = installed::build(&app);
    stack.add_titled_with_icon(&installed.widget, Some("installed"), "Installed", "view-app-grid-symbolic");
    let st = stack.clone();
    let updates = updates::build(&app, move |w| st.add_titled_with_icon(w, Some("updates"), "Updates", "software-update-available-symbolic"));

    // Header bar.
    let header = adw::HeaderBar::new();
    let switcher = adw::ViewSwitcher::new();
    switcher.set_stack(Some(&stack));
    switcher.set_policy(adw::ViewSwitcherPolicy::Wide);
    header.set_title_widget(Some(&switcher));
    let search_toggle = gtk::ToggleButton::new();
    search_toggle.set_icon_name("system-search-symbolic");
    search_toggle.set_tooltip_text(Some("Search (Ctrl+F)"));
    header.pack_start(&search_toggle);
    let menu = gio::Menu::new();
    menu.append(Some("Add AppImage…"), Some("app.add-appimage"));
    menu.append(Some("Preferences"), Some("app.preferences"));
    menu.append(Some("Keyboard Shortcuts"), Some("app.shortcuts"));
    menu.append(Some("About Haul"), Some("app.about"));
    let menu_btn = gtk::MenuButton::new();
    menu_btn.set_icon_name("open-menu-symbolic");
    menu_btn.set_menu_model(Some(&menu));
    menu_btn.set_primary(true);
    header.pack_end(&menu_btn);

    // Search bar.
    let search_bar = gtk::SearchBar::new();
    let search = gtk::SearchEntry::new();
    search.set_placeholder_text(Some("Search applications and packages"));
    search.set_search_delay(350);
    search.set_hexpand(true);
    let sclamp = adw::Clamp::new();
    sclamp.set_maximum_size(640);
    sclamp.set_child(Some(&search));
    search_bar.set_child(Some(&sclamp));
    search_bar.connect_entry(&search);
    search_bar.set_key_capture_widget(Some(&window));
    search_toggle.bind_property("active", &search_bar, "search-mode-enabled").bidirectional().sync_create().build();

    // Toolbar view = header + search + banner + pages + narrow switcher.
    let tv = adw::ToolbarView::new();
    tv.add_top_bar(&header);
    tv.add_top_bar(&search_bar);
    tv.add_top_bar(&banner);
    tv.set_content(Some(&stack));
    let switcher_bar = adw::ViewSwitcherBar::new();
    switcher_bar.set_stack(Some(&stack));
    tv.add_bottom_bar(&switcher_bar);

    let main_page = adw::NavigationPage::with_tag(&tv, "Haul", "main");
    nav.add(&main_page);
    toasts.set_child(Some(&nav));
    window.set_content(Some(&toasts));

    // Narrow windows: move the view switcher to the bottom.
    if let Ok(cond) = adw::BreakpointCondition::parse("max-width: 640sp") {
        let bp = adw::Breakpoint::new(cond);
        bp.add_setter(&switcher_bar, "reveal", Some(&true.to_value()));
        bp.add_setter(&switcher, "visible", Some(&false.to_value()));
        window.add_breakpoint(bp);
    }

    let ui = Rc::new(Ui { app: app.clone(), updates, search_toggle });

    // Search wiring.
    {
        let (ex, a) = (explore.clone(), app.clone());
        let last = RefCell::new(String::new());
        search.connect_search_changed(move |e| {
            // GTK also emits this without a real change (e.g. at startup).
            let q = e.text().to_string();
            if *last.borrow() == q {
                return;
            }
            *last.borrow_mut() = q;
            a.nav.pop_to_tag("main");
            a.stack.set_visible_child_name("explore");
            ex.search(&a, e.text().to_string());
        });
        let ex = explore.clone();
        search_bar.connect_search_mode_enabled_notify(move |b| {
            if !b.is_search_mode() {
                ex.show_home();
            }
        });
    }
    {
        let (inst, a) = (installed.clone(), app.clone());
        stack.connect_visible_child_name_notify(move |s| {
            if s.visible_child_name().as_deref() == Some("installed") {
                inst.ensure_loaded(&a);
            }
        });
    }
    // Banner: install the AppStream catalog package when offered.
    {
        let a = app.clone();
        banner.connect_button_clicked(move |_| {
            if let Some(pkg) = a.engine.appstream_data_package() {
                let tx = Transaction { source: Source::Native, action: Action::Install, ids: vec![pkg.to_string()] };
                let a2 = a.clone();
                a.run_job("Installing Application Data", Job::Tx(tx), move || {
                    let e = a2.engine.clone();
                    let a3 = a2.clone();
                    App::spawn(move || e.reload_catalog(), move |_| a3.toast("Application catalog reloaded"));
                });
            }
        });
    }
    // Drop AppImages onto the window.
    let drop = gtk::DropTarget::new(gdk::FileList::static_type(), gdk::DragAction::COPY);
    {
        let a = app.clone();
        drop.connect_drop(move |_, value, _, _| {
            let Ok(list) = value.get::<gdk::FileList>() else { return false };
            for f in list.files() {
                if let Some(p) = f.path()
                    && haul_core::backend::appimage::is_appimage(&p) {
                        installed::integrate_appimage(&a, p);
                        return true;
                    }
            }
            a.toast("Only AppImage files can be dropped here");
            false
        });
    }
    window.add_controller(drop);

    app.refresh_banner();
    window.present();
    snapshot_for_debugging(&app, &explore);
    ui
}

/// Development aid: `HAUL_SNAPSHOT=/path.png` renders the window itself to a
/// PNG after a delay and quits. Optional: HAUL_SNAPSHOT_PAGE (explore,
/// installed, updates), HAUL_SNAPSHOT_SEARCH (query),
/// HAUL_SNAPSHOT_DETAILS (source:id), HAUL_SNAPSHOT_OPEN (file to preview),
/// HAUL_SNAPSHOT_DELAY (seconds).
fn snapshot_for_debugging(app: &Rc<App>, explore: &Rc<explore::Explore>) {
    let Ok(path) = std::env::var("HAUL_SNAPSHOT") else { return };
    if let Ok(p) = std::env::var("HAUL_SNAPSHOT_PAGE") {
        if p.starts_with("settings") {
            settings::show(app);
        } else {
            app.stack.set_visible_child_name(&p);
        }
    }
    if let Ok(title) = std::env::var("HAUL_SNAPSHOT_JOB") {
        app.run_job(&title, app::Job::Demo, || {});
    }
    if let Ok(f) = std::env::var("HAUL_SNAPSHOT_OPEN") {
        app.open_file(f.into());
    }
    if let Ok(q) = std::env::var("HAUL_SNAPSHOT_SEARCH") {
        explore.search(app, q);
    }
    if let Ok(c) = std::env::var("HAUL_SNAPSHOT_CATEGORY") {
        let label = haul_core::engine::CATEGORIES.iter().find(|x| x.0 == c).map(|x| x.1).unwrap_or("Category");
        explore::open_category(app, &c, label);
    }
    if let Ok(d) = std::env::var("HAUL_SNAPSHOT_DETAILS")
        && let Some((s, id)) = d.split_once(':')
            && let Some(src) = Source::parse(s) {
                details::open(app, src, id);
            }
    if let Some((w, h)) = std::env::var("HAUL_SNAPSHOT_SIZE").ok().and_then(|s| { let (w, h) = s.split_once('x')?; Some((w.parse().ok()?, h.parse().ok()?)) }) {
        app.window.set_default_size(w, h);
    }
    let delay = std::env::var("HAUL_SNAPSHOT_DELAY").ok().and_then(|d| d.parse().ok()).unwrap_or(5);
    let window = app.window.clone();
    glib::timeout_add_seconds_local_once(delay, move || {
        let (w, h) = (window.width(), window.height());
        let paintable = gtk::WidgetPaintable::new(Some(&window));
        let snap = gtk::Snapshot::new();
        paintable.snapshot(&snap, w as f64, h as f64);
        match (snap.to_node(), window.renderer()) {
            (Some(node), Some(renderer)) => {
                let tex = renderer.render_texture(&node, None);
                if let Err(e) = tex.save_to_png(&path) {
                    eprintln!("snapshot failed: {e}");
                }
            }
            (node, r) => eprintln!("snapshot failed: node={} renderer={} size={w}x{h}", node.is_some(), r.is_some()),
        }
        if let Some(a) = window.application() { a.quit() }
    });
}

fn add_actions(gapp: &adw::Application) {
    let prefs = gio::SimpleAction::new("preferences", None);
    prefs.connect_activate(|_, _| UI.with(|u| if let Some(ui) = u.borrow().as_ref() { settings::show(&ui.app) }));
    gapp.add_action(&prefs);

    let add = gio::SimpleAction::new("add-appimage", None);
    add.connect_activate(|_, _| UI.with(|u| if let Some(ui) = u.borrow().as_ref() { installed::choose_appimage(&ui.app) }));
    gapp.add_action(&add);

    let search = gio::SimpleAction::new("search", None);
    search.connect_activate(|_, _| UI.with(|u| if let Some(ui) = u.borrow().as_ref() { ui.search_toggle.set_active(true) }));
    gapp.add_action(&search);

    let refresh = gio::SimpleAction::new("check-updates", None);
    refresh.connect_activate(|_, _| {
        UI.with(|u| {
            if let Some(ui) = u.borrow().as_ref() {
                ui.app.stack.set_visible_child_name("updates");
                ui.updates.check(&ui.app);
            }
        })
    });
    gapp.add_action(&refresh);

    let shortcuts = gio::SimpleAction::new("shortcuts", None);
    shortcuts.connect_activate(|_, _| {
        UI.with(|u| {
            if let Some(ui) = u.borrow().as_ref() {
                let d = adw::AlertDialog::new(Some("Keyboard Shortcuts"), Some(
                    "Ctrl+F — Search\nCtrl+R — Check for updates\nCtrl+, — Preferences\nAlt+1/2/3 — Explore / Installed / Updates\nAlt+← — Back\nCtrl+Q — Quit",
                ));
                d.add_response("ok", "Close");
                d.present(Some(&ui.app.window));
            }
        })
    });
    gapp.add_action(&shortcuts);

    for (i, name) in ["explore", "installed", "updates"].iter().enumerate() {
        let a = gio::SimpleAction::new(&format!("page-{name}"), None);
        let n = name.to_string();
        a.connect_activate(move |_, _| UI.with(|u| if let Some(ui) = u.borrow().as_ref() { show_page(ui, Some(&n)) }));
        gapp.add_action(&a);
        gapp.set_accels_for_action(&format!("app.page-{name}"), &[&format!("<Alt>{}", i + 1)]);
    }

    let about = gio::SimpleAction::new("about", None);
    about.connect_activate(|_, _| {
        UI.with(|u| {
            if let Some(ui) = u.borrow().as_ref() {
                let d = adw::AboutDialog::new();
                d.set_application_name("Haul");
                d.set_application_icon("haul");
                d.set_version(env!("CARGO_PKG_VERSION"));
                d.set_developer_name("Haul contributors");
                d.set_comments("Install and update software from your distribution, the AUR, Flatpak and AppImages — without PackageKit.");
                d.set_license_type(gtk::License::Gpl30);
                d.present(Some(&ui.app.window));
            }
        })
    });
    gapp.add_action(&about);

    let quit = gio::SimpleAction::new("quit", None);
    let g = gapp.clone();
    quit.connect_activate(move |_, _| g.quit());
    gapp.add_action(&quit);

    gapp.set_accels_for_action("app.search", &["<Ctrl>f"]);
    gapp.set_accels_for_action("app.check-updates", &["<Ctrl>r"]);
    gapp.set_accels_for_action("app.preferences", &["<Ctrl>comma"]);
    gapp.set_accels_for_action("app.quit", &["<Ctrl>q"]);
}

fn main() -> glib::ExitCode {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    haul_core::util::fix_working_dir();
    let gapp = adw::Application::builder()
        .application_id(APP_ID)
        .flags(gio::ApplicationFlags::HANDLES_COMMAND_LINE)
        .build();
    gapp.connect_startup(add_actions);
    gapp.connect_command_line(|gapp, cmd| {
        let args: Vec<String> = cmd.arguments().iter().map(|a| a.to_string_lossy().into_owned()).collect();
        let page = page_arg(&args);
        let open = open_arg(cmd, &args);
        let ui = UI.with(|u| u.borrow().clone());
        let ui = match ui {
            Some(ui) => {
                ui.app.window.present();
                ui
            }
            None => {
                let ui = build_ui(gapp);
                UI.with(|u| *u.borrow_mut() = Some(ui.clone()));
                ui
            }
        };
        show_page(&ui, page.as_deref());
        if let Some(path) = open {
            // Once the window is up, so the progress dialog has a parent.
            glib::idle_add_local_once(move || open_file(&ui, path));
        }
        glib::ExitCode::SUCCESS
    });
    gapp.run()
}
