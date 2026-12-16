//! `haul` — starts the right GUI for the desktop, or runs a CLI command.

use haul_core::config::Toolkit;
use haul_core::model::{Action, Event, Source, SourceState, Transaction, human_size};
use haul_core::backend::appimage::Duplicate;
use haul_core::{Config, Engine};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::Command;

const USAGE: &str = "\
Usage: haul [--page explore|installed|updates|settings] [--gtk|--qt]
       haul [--open] <file>    Open an AppImage, .deb, .rpm or Arch package in the app
       haul <command> [args]

Commands:
  search <query>          Search all enabled sources
  info <source> <id>      Show package details (source: native|aur|flatpak|appimage)
  installed [--apps]      List installed packages
  check                   Check for updates (writes the status the tray shows)
  status                  Show the last update check result
  install <source> <id>…  Install packages
  remove <source> <id>…   Remove packages
  update <source> [id…]  Update one source (all of it when no ids)
  upgrade                 Update everything
  skip <source> <id>      Remove an update from the list until a newer version comes out
  skipped [--restore]     List skipped updates, or show them all again
  self-update             Update Haul the way it was installed (package, AppImage, checkout)
  version                 Show this build and how it was installed and updates
  appimage <file> [--keep|--replace]
                          Integrate an AppImage (Gear Lever compatible). If an
                          app of the same name is integrated: keep both, or
                          replace it (asked when neither is given)
  open <file> [--keep|--replace]
                          Integrate an AppImage or install a .deb, .rpm or Arch package
  inspect <file>          Show what a file is and what opening it would do
  appimage-source <id> [url]  Set or clear an AppImage update source (shared with Gear Lever)
  category <id>           List a browse category with timings (e.g. development)
  toolkit                 Print which GUI toolkit would be used
  tray                    Start the tray icon
";

/// Qt-based desktops get the Qt front-end; everything else GTK/libadwaita.
fn detect_toolkit() -> Toolkit {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP")
        .or_else(|_| std::env::var("DESKTOP_SESSION"))
        .unwrap_or_default()
        .to_lowercase();
    let qt = ["kde", "plasma", "lxqt", "razor", "trinity", "deepin", "dde", "ukui", "liri"];
    if desktop.split(':').any(|d| qt.iter().any(|q| d.contains(q))) {
        Toolkit::Qt
    } else {
        Toolkit::Gtk
    }
}

fn frontend_path(name: &str) -> Option<PathBuf> {
    if let Ok(exe) = std::env::current_exe()
        && let Some(p) = exe.parent().map(|d| d.join(name)).filter(|p| p.is_file()) {
            return Some(p);
        }
    haul_core::exec::which(name)
}

/// The Qt interface can start here: its libraries load (all symbols bound
/// up front, so a too-old Qt fails now rather than mid-run) and the QML
/// modules it imports are installed. The .deb ships it everywhere, but
/// e.g. Ubuntu 24.04 has no KDE Frameworks 6: GTK is used there.
fn qt_usable(p: &std::path::Path) -> bool {
    Command::new(p)
        .arg("--probe")
        .env("LD_BIND_NOW", "1")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn launch_gui(args: &[String]) -> anyhow::Result<()> {
    let mut toolkit = Config::load().general.toolkit;
    let mut pass: Vec<String> = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--gtk" => toolkit = Toolkit::Gtk,
            "--qt" => toolkit = Toolkit::Qt,
            // A running window has another working directory: pass the file
            // as an absolute path. Without a file (launched from the menu,
            // where "%f" expands to nothing) the option is dropped.
            "--open" => {
                if let Some(f) = it.next() {
                    pass.push("--open".into());
                    pass.push(absolute(f));
                }
            }
            _ => pass.push(a.clone()),
        }
    }
    if toolkit == Toolkit::Auto {
        toolkit = detect_toolkit();
    }
    let order = match toolkit {
        Toolkit::Qt => ["haul-qt", "haul-gtk"],
        _ => ["haul-gtk", "haul-qt"],
    };
    for name in order {
        if let Some(p) = frontend_path(name)
            && (name != "haul-qt" || qt_usable(&p))
        {
            let err = Command::new(p).args(&pass).exec();
            anyhow::bail!("failed to start {name}: {err}");
        }
    }
    anyhow::bail!("no Haul front-end (haul-gtk or haul-qt) is installed")
}

/// Keep both or replace, when an app with the same name as the AppImage
/// `path` is integrated (Gear Lever asks the same).
fn duplicate_choice(e: &Engine, path: &std::path::Path, args: &[String]) -> anyhow::Result<Option<Duplicate>> {
    if args.iter().any(|a| a == "--keep") {
        return Ok(Some(Duplicate::Keep));
    }
    if args.iter().any(|a| a == "--replace") {
        return Ok(Some(Duplicate::Replace));
    }
    let Some(check) = e.check_appimage(path)? else { return Ok(None) };
    if let Some(i) = check.integrated {
        anyhow::bail!("{} is already integrated ({})", i.name, i.path.display());
    }
    let Some(other) = check.same_name else { return Ok(None) };
    use std::io::IsTerminal;
    if !std::io::stdin().is_terminal() {
        anyhow::bail!("{} is already integrated; pass --keep to keep both or --replace to replace it", other.name);
    }
    eprint!("{} is already integrated. Keep both (k), replace it (r) or cancel (c)? ", other.name);
    let mut ans = String::new();
    std::io::stdin().read_line(&mut ans)?;
    match ans.trim().to_lowercase().as_str() {
        "k" | "keep" => Ok(Some(Duplicate::Keep)),
        "r" | "replace" => Ok(Some(Duplicate::Replace)),
        _ => anyhow::bail!("cancelled"),
    }
}

/// `path` as an absolute path (a `file://` URI is accepted too).
fn absolute(path: &str) -> String {
    let p = path.strip_prefix("file://").map(percent_decode).unwrap_or_else(|| path.to_string());
    std::path::absolute(&p).map(|a| a.display().to_string()).unwrap_or(p)
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%'
            && let Some(v) = s.get(i + 1..i + 3).and_then(|h| u8::from_str_radix(h, 16).ok())
        {
            out.push(v);
            i += 3;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn cli_sink() -> &'static (dyn Fn(Event) + Send + Sync) {
    &|e| match e {
        Event::Log(l) => eprintln!("  {l}"),
        Event::Status { text, fraction } => match fraction {
            Some(f) => eprintln!(":: {text} ({:.0}%)", f * 100.0),
            None => eprintln!(":: {text}"),
        },
        Event::Source { source, state } => {
            let label = source.label();
            match state {
                SourceState::Waiting(why) => eprintln!(":: [{label}] waiting: {why}"),
                SourceState::Running { text, fraction: Some(f) } => eprintln!(":: [{label}] {text} ({:.0}%)", f * 100.0),
                SourceState::Running { text, fraction: None } => eprintln!(":: [{label}] {text}"),
                SourceState::Done => eprintln!(":: [{label}] done"),
                SourceState::Failed(e) => eprintln!(":: [{label}] failed: {}", e.lines().next().unwrap_or("")),
                SourceState::Skipped => eprintln!(":: [{label}] nothing to update"),
            }
        }
    }
}

fn source_arg(s: Option<&String>) -> anyhow::Result<Source> {
    s.and_then(|s| Source::parse(s)).ok_or_else(|| anyhow::anyhow!("source must be native, aur, flatpak or appimage"))
}

fn main() -> anyhow::Result<()> {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("");
    if cmd.is_empty() || cmd.starts_with("--") && cmd != "--help" {
        return launch_gui(&args);
    }
    // `haul ./Some.AppImage`: open it in the app.
    if args.len() == 1
        && (cmd.starts_with("file://") || haul_core::engine::OpenKind::of(std::path::Path::new(cmd)).is_some())
    {
        return launch_gui(&["--open".into(), cmd.into()]);
    }
    let rest = &args[1..];
    let engine = || Engine::new(Config::load());
    match cmd {
        "--help" | "-h" | "help" => print!("{USAGE}"),
        "tray" => {
            let p = frontend_path("haul-tray").ok_or_else(|| anyhow::anyhow!("haul-tray is not installed"))?;
            let err = Command::new(p).exec();
            anyhow::bail!("failed to start haul-tray: {err}");
        }
        "category" => {
            let e = engine();
            let t = std::time::Instant::now();
            e.load_catalog();
            let loaded = t.elapsed();
            let t = std::time::Instant::now();
            let apps = e.category(rest.first().map(String::as_str).unwrap_or("development"));
            eprintln!("{} apps (catalog {loaded:.2?}, category {:.2?})", apps.len(), t.elapsed());
            let t = std::time::Instant::now();
            let again = e.category(rest.first().map(String::as_str).unwrap_or("development"));
            eprintln!("second call: {} apps in {:.2?}", again.len(), t.elapsed());
        }
        "toolkit" => println!("{:?} (XDG_CURRENT_DESKTOP={})", detect_toolkit(), std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default()),
        "search" => {
            let e = engine();
            let t = std::time::Instant::now();
            let res = e.search(&rest.join(" "));
            for p in &res {
                let mark = if p.is_installed() { "[installed] " } else { "" };
                let alts: Vec<&str> = p.alternatives.iter().map(|a| a.source.as_str()).collect();
                let alts = if alts.is_empty() { String::new() } else { format!(" (+{})", alts.join(",")) };
                println!("{:<9} {:<32} {:<18} {}{}{}", p.source.as_str(), p.id, p.version, mark, p.summary, alts);
            }
            eprintln!("{} results in {:.2?}", res.len(), t.elapsed());
        }
        "info" => {
            let p = engine().details(source_arg(rest.first())?, rest.get(1).map(String::as_str).unwrap_or(""))?;
            println!("{}", serde_json::to_string_pretty(&p)?);
        }
        "installed" => {
            let apps = rest.iter().any(|a| a == "--apps");
            for p in engine().installed().into_iter().filter(|p| !apps || p.is_app) {
                println!("{:<9} {:<32} {:<20} {}", p.source.as_str(), p.name, p.installed_version.clone().unwrap_or_default(), p.summary);
            }
        }
        "check" => {
            let r = engine().check_updates(cli_sink());
            for u in &r.updates {
                let size = u.download_size.map(human_size).unwrap_or_default();
                let rb = if u.needs_reboot { " [reboot]" } else { "" };
                let held = u.held_back.as_deref().map(|w| format!(" [held back: {w}]")).unwrap_or_default();
                println!("{:<9} {:<30} {} -> {} {}{}{}", u.source.as_str(), u.name, u.current_version, u.new_version, size, rb, held);
            }
            for (s, e) in &r.errors {
                eprintln!("error ({}): {e}", s.label());
            }
            if let Some(h) = &r.haul_update {
                println!("{:<9} {:<30} {} -> {} ({})", "haul", "Haul", h.current_version(), h.new_version(), h.summary());
                println!("          {}", h.how_to_update());
                println!("          {}", h.url);
            }
            println!("{} updates", r.updates.len() + usize::from(r.haul_update.is_some()));
            if let Some(r) = r.reboot_required {
                println!("Reboot recommended: {r}");
            }
        }
        "status" => {
            let s = haul_core::status::Status::load();
            println!("checked: {}", haul_core::util::relative_time(s.checked_at));
            for src in Source::ALL {
                println!("  {:<15} {}", src.label(), s.count(src));
            }
            if let Some(h) = s.haul_update() {
                println!("  {:<15} {} -> {} ({})", "Haul", h.current_version(), h.new_version(), h.summary());
            }
            if let Some(r) = s.reboot_required {
                println!("reboot recommended: {r}");
            }
        }
        "update" => {
            let tx = Transaction { source: source_arg(rest.first())?, action: Action::Update, ids: rest[1..].to_vec() };
            engine().run(&tx, cli_sink())?;
        }
        "install" | "remove" => {
            let tx = Transaction {
                source: source_arg(rest.first())?,
                action: if cmd == "install" { Action::Install } else { Action::Remove },
                ids: rest[1..].to_vec(),
            };
            engine().run(&tx, cli_sink())?;
        }
        "upgrade" => engine().update_all(cli_sink())?,
        "skip" => {
            let src = source_arg(rest.first())?;
            let id = rest.get(1).ok_or_else(|| anyhow::anyhow!("usage: haul skip <source> <id>"))?;
            let st = haul_core::status::Status::load();
            let keys: Vec<String> = st
                .updates
                .iter()
                .filter(|u| u.source == src && (&u.id == id || u.state_key() == id))
                .map(|u| u.state_key().to_string())
                .collect();
            anyhow::ensure!(!keys.is_empty(), "{id} is not in the updates list (run haul check first)");
            let e = engine();
            for k in keys {
                e.skip_update(src, &k)?;
                println!("Skipped {k}");
            }
        }
        "skipped" => {
            let e = engine();
            if rest.iter().any(|a| a == "--restore") {
                e.restore_skipped()?;
                println!("Skipped updates will show again after the next check");
            } else {
                for s in e.skipped_updates() {
                    println!("{:<9} {:<40} {}", s.source.as_str(), s.key, s.version);
                }
            }
        }
        "self-update" => engine().update_haul(cli_sink())?,
        "version" => {
            use haul_core::selfupdate;
            let c = selfupdate::COMMIT;
            println!("haul {} ({})", env!("CARGO_PKG_VERSION"), if c.is_empty() { "unknown commit" } else { &c[..c.len().min(7)] });
            println!("installed as: {}", selfupdate::install_kind().label());
            println!("updates: {}", selfupdate::how_to_update());
        }
        "inspect" => {
            let f = rest.first().ok_or_else(|| anyhow::anyhow!("usage: haul inspect <file>"))?;
            let i = engine().inspect_file(&PathBuf::from(absolute(f)))?;
            println!("{} {}  ({})", i.name, i.version, i.kind_label);
            if !i.summary.is_empty() {
                println!("{}", i.summary);
            }
            println!();
            for (k, v) in &i.details {
                println!("{k:>18}: {v}");
            }
            println!("{:>18}: {}", "File size", human_size(i.file_size));
            if let Some(s) = i.installed_size {
                println!("{:>18}: {}", "Installed size", human_size(s));
            }
            if let Some(h) = &i.homepage {
                println!("{:>18}: {h}", "Homepage");
            }
            if !i.depends.is_empty() {
                println!("{:>18}: {}", "Depends on", i.depends.join(", "));
            }
            if !i.description.is_empty() {
                println!("\n{}", i.description);
            }
            println!("\n{}", i.status);
            match &i.problem {
                Some(p) => println!("Can't open here: {p}"),
                None => println!("Open with: haul open {}", haul_core::desktop_entry::shlex_quote(&i.path)),
            }
        }
        "appimage-source" => {
            let id = rest.first().ok_or_else(|| anyhow::anyhow!("usage: haul appimage-source <id> [url]"))?;
            engine().set_appimage_update_source(id, rest.get(1).cloned())?;
            println!("{}", if rest.len() > 1 { "Update source saved" } else { "Update source cleared (embedded information is used)" });
        }
        "open" | "appimage" => {
            let f = rest.iter().find(|a| !a.starts_with("--")).ok_or_else(|| anyhow::anyhow!("file required"))?;
            let path = PathBuf::from(absolute(f));
            let e = engine();
            let duplicate = duplicate_choice(&e, &path, rest)?;
            if cmd == "appimage" {
                let p = e.install_appimage(&path, duplicate, cli_sink())?;
                println!("{}", format!("Integrated {} {}", p.name, p.version).trim_end());
            } else {
                e.open_file(&path, duplicate, cli_sink())?;
                println!("Done");
            }
        }
        other => {
            eprint!("unknown command {other}\n\n{USAGE}");
            std::process::exit(2);
        }
    }
    Ok(())
}
