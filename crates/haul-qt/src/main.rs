//! Haul — Qt 6 / Kirigami front-end.

mod backend;

use std::ffi::{CString, c_char, c_int};

unsafe extern "C" {
    fn haul_qt_main(
        argc: c_int,
        argv: *mut *mut c_char,
        page: *const c_char,
        open: *const c_char,
        dev_icons: *const c_char,
    ) -> c_int;
    fn haul_qt_probe() -> c_int;
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("warn")).init();
    haul_core::util::fix_working_dir();
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).is_some_and(|a| a == "--probe") {
        // SAFETY: no arguments; only reads Qt's install paths.
        std::process::exit(unsafe { haul_qt_probe() });
    }
    let page = args.iter().position(|a| a == "--page").and_then(|i| args.get(i + 1)).cloned().unwrap_or_default();
    // A file to open (AppImage, .deb, .rpm), made absolute for a running instance.
    let open = args
        .iter()
        .position(|a| a == "--open")
        .and_then(|i| args.get(i + 1))
        .and_then(|f| std::path::absolute(f).ok())
        .map(|p| p.display().to_string())
        .unwrap_or_default();

    haul_core::autostart::ensure_tray(&haul_core::Config::load());

    // Development builds: point Qt at the repository's icons.
    let dev = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../data/icons");
    let dev = if dev.exists() { dev.canonicalize().map(|p| p.display().to_string()).unwrap_or_default() } else { String::new() };

    // Qt only gets argv[0]; our own options are handled above.
    let c_args: Vec<CString> = vec![CString::new(args[0].clone()).unwrap_or_default()];
    let mut argv: Vec<*mut c_char> = c_args.iter().map(|a| a.as_ptr() as *mut c_char).collect();
    argv.push(std::ptr::null_mut());
    let page = CString::new(page).unwrap_or_default();
    let open = CString::new(open).unwrap_or_default();
    let dev = CString::new(dev).unwrap_or_default();
    // SAFETY: argv and the strings outlive the call; Qt keeps argc/argv for
    // the application's lifetime, which ends when the call returns.
    let code = unsafe { haul_qt_main(1, argv.as_mut_ptr(), page.as_ptr(), open.as_ptr(), dev.as_ptr()) };
    std::process::exit(code);
}
