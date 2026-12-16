//! haul-helper: the only part of Haul that runs as root.
//!
//! Invoked through `pkexec /usr/lib/haul/haul-helper <verb> <backend> [...]`.
//! It accepts a fixed set of verbs, validates every package name and runs
//! the distribution tool with absolute paths and a clean environment. It has
//! no dependencies on purpose.
//!
//! Verbs:
//!   install <backend> [--sysupgrade] <pkg>...
//!   remove <backend> [--recursive] <pkg>...
//!   upgrade <backend> [--dup] [<pkg>...]
//!   upgrade pacman [--hold <pkg>...]   (full -Syu leaving <pkg>s out)
//!   refresh <backend>                 (allowed without a password by polkit)
//!   clean-cache <backend> [<keep>]
//!   remove-orphans <backend>
//!   pacman-exec <pacman args>...      (used by paru through haul-sudo)
//!   install-file <backend> <path>     (a local .deb for apt, .rpm for
//!                                      dnf/zypper, Arch package for pacman,
//!                                      opened from the file manager)
//!   session                           (serve the verbs above for one
//!                                      operation, see session.rs)
//!   session-client <verb> [...]       (unprivileged: send a request to
//!                                      the session in $HAUL_SESSION)

mod session;

use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};

pub(crate) fn die(msg: &str) -> ExitCode {
    eprintln!("haul-helper: {msg}");
    ExitCode::from(2)
}

fn is_root() -> bool {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|s| s.lines().find(|l| l.starts_with("Uid:")).map(|l| l.split_whitespace().nth(2) == Some("0")))
        .unwrap_or(false)
}

fn valid_name(n: &str) -> bool {
    !n.is_empty()
        && n.len() < 256
        && !n.starts_with('-')
        && n.chars().all(|c| c.is_ascii_alphanumeric() || "@._+:-".contains(c))
}

/// A pacman sync target: a package name, optionally qualified by its
/// repository as paru passes repo dependencies (`extra/python-tqdm`).
fn valid_target(t: &str) -> bool {
    match t.split_once('/') {
        Some((repo, name)) => {
            valid_name(repo) && valid_name(name) && !matches!(repo, "." | "..") && !matches!(name, "." | "..")
        }
        None => valid_name(t),
    }
}

/// Resolve a tool from trusted system directories only.
fn tool(name: &str) -> Option<String> {
    ["/usr/bin", "/usr/sbin", "/bin", "/sbin"]
        .iter()
        .map(|d| format!("{d}/{name}"))
        .find(|p| std::path::Path::new(p).is_file())
}

fn cmd(name: &str) -> Result<Command, String> {
    let path = tool(name).ok_or_else(|| format!("{name} not found"))?;
    let mut c = Command::new(path);
    c.env_clear()
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into()))
        .env("TERM", "dumb")
        .stdin(Stdio::null());
    Ok(c)
}

/// Replace this process with the command (keeps pkexec's exit code semantics).
fn exec(mut c: Command) -> ExitCode {
    let err = c.exec();
    die(&format!("exec failed: {err}"))
}

fn run(mut c: Command) -> Result<(), String> {
    let st = c.status().map_err(|e| e.to_string())?;
    if st.success() { Ok(()) } else { Err(format!("command failed with {st}")) }
}

/// pacman options that would let a caller point pacman at another root,
/// database, config or hook directory.
const PACMAN_FORBIDDEN: &[&str] = &[
    "-r", "--root", "-b", "--dbpath", "--config", "--hookdir", "--gpgdir", "--cachedir", "--logfile", "--sysroot",
    "--arch", "--overwrite", "--dbonly", "--print-format",
];

fn pacman_exec(args: &[String]) -> ExitCode {
    let Some(op) = args.first() else { return die("pacman-exec needs arguments") };
    // Only the operations paru needs.
    let op_ok = op.starts_with("-U") || op.starts_with("-S") || op.starts_with("-R") || op.starts_with("-D")
        || op == "--upgrade" || op == "--sync" || op == "--remove" || op == "--database";
    if !op_ok {
        return die(&format!("pacman-exec: operation {op} not allowed"));
    }
    for a in args {
        let flag = a.split('=').next().unwrap_or(a);
        if PACMAN_FORBIDDEN.contains(&flag) {
            return die(&format!("pacman-exec: option {flag} not allowed"));
        }
        if !a.starts_with('-') && !a.starts_with('/') && !valid_target(a) {
            return die(&format!("pacman-exec: invalid argument {a:?}"));
        }
        if a.starts_with('/') && !(a.contains(".pkg.tar") && !a.contains("..")) {
            return die(&format!("pacman-exec: only package files may be given as paths ({a:?})"));
        }
    }
    let Ok(mut c) = cmd("pacman") else { return die("pacman not found") };
    c.args(args).stdin(Stdio::inherit());
    exec(c)
}

/// Install a local package file chosen by the user.
fn install_file(args: &[String]) -> ExitCode {
    let [backend, path] = args else { return die("install-file needs a backend and a file") };
    let want: &[&str] = match backend.as_str() {
        "apt" => &[".deb"],
        "dnf" | "zypper" => &[".rpm"],
        "pacman" => &[
            ".pkg.tar", ".pkg.tar.zst", ".pkg.tar.xz", ".pkg.tar.gz", ".pkg.tar.bz2", ".pkg.tar.lz4", ".pkg.tar.lzo",
            ".pkg.tar.lrz", ".pkg.tar.z",
        ],
        b => return die(&format!("install-file: unsupported backend {b}")),
    };
    // An absolute path to a regular file of the right type, resolved now so
    // the tool sees exactly the file that was checked.
    if !path.starts_with('/') || path.contains('\n') {
        return die("install-file needs an absolute path");
    }
    let Ok(real) = std::fs::canonicalize(path) else { return die(&format!("cannot open {path:?}")) };
    let Some(real) = real.to_str().map(String::from) else { return die("file name is not valid UTF-8") };
    let lower = real.to_ascii_lowercase();
    if !want.iter().any(|w| lower.ends_with(w)) {
        return die(&format!("{backend} installs {} files only", want[0]));
    }
    if !std::fs::metadata(&real).is_ok_and(|m| m.is_file()) {
        return die(&format!("{real:?} is not a regular file"));
    }
    let c = match backend.as_str() {
        "apt" => cmd("apt-get").map(|mut c| {
            c.env("DEBIAN_FRONTEND", "noninteractive")
                .args(["-o", "Dpkg::Options::=--force-confdef", "-o", "Dpkg::Options::=--force-confold"])
                .args(["-o", "APT::Status-Fd=1", "install", "-y"])
                .arg(&real);
            c
        }),
        "dnf" => cmd("dnf").map(|mut c| {
            c.args(["install", "-y"]).arg(&real);
            c
        }),
        // Dependencies come from the repositories; the user saw the file's
        // details (and its signature is checked by pacman.conf's
        // LocalFileSigLevel).
        "pacman" => cmd("pacman").map(|mut c| {
            c.args(["-U", "--noconfirm", "--noprogressbar"]).arg(&real);
            c
        }),
        _ => cmd("zypper").map(|mut c| {
            // Downloaded packages are usually unsigned; the user chose this file.
            c.args(["--non-interactive", "--no-color", "install", "--allow-unsigned-rpm"]).arg(&real);
            c
        }),
    };
    match c {
        Ok(c) => exec(c),
        Err(e) => die(&e),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("session-client") {
        return session::client(&args[1..]);
    }
    if !is_root() {
        return die("must be run through pkexec");
    }
    let verb = args.first().map(String::as_str).unwrap_or("");
    if verb == "session" {
        return session::serve();
    }
    if verb == "install-file" {
        return install_file(&args[1..]);
    }
    if verb == "pacman-exec" {
        return pacman_exec(&args[1..]);
    }
    let backend = args.get(1).map(String::as_str).unwrap_or("");
    let rest = &args[2.min(args.len())..];
    let flags: Vec<&str> = rest.iter().filter(|a| a.starts_with("--")).map(String::as_str).collect();
    let pkgs: Vec<&str> = rest.iter().filter(|a| !a.starts_with("--")).map(String::as_str).collect();
    let has = |f: &str| flags.contains(&f);

    let known_flags = ["--sysupgrade", "--recursive", "--dup", "--hold"];
    if let Some(f) = flags.iter().find(|f| !known_flags.contains(f)) {
        return die(&format!("unknown flag {f}"));
    }
    if verb == "clean-cache" {
        // The optional argument is a number, not a package.
        if pkgs.len() > 1 || pkgs.first().is_some_and(|k| k.parse::<u32>().is_err()) {
            return die("clean-cache takes an optional number of versions to keep");
        }
    } else if let Some(bad) = pkgs.iter().find(|p| !valid_name(p)) {
        return die(&format!("invalid package name {bad:?}"));
    }
    let needs_pkgs = matches!(verb, "install" | "remove");
    if needs_pkgs && pkgs.is_empty() {
        return die("no packages given");
    }

    let result: Result<Command, String> = (|| {
        Ok(match (backend, verb) {
            // ------------------------------------------------------ pacman
            ("pacman", "install") => {
                let mut c = cmd("pacman")?;
                c.arg(if has("--sysupgrade") { "-Syu" } else { "-S" }).args(["--noconfirm", "--needed"]).args(&pkgs);
                c
            }
            ("pacman", "remove") => {
                let mut c = cmd("pacman")?;
                c.arg(if has("--recursive") { "-Rns" } else { "-R" }).arg("--noconfirm").args(&pkgs);
                c
            }
            ("pacman", "upgrade") => {
                let mut c = cmd("pacman")?;
                c.args(["-Syu", "--noconfirm"]);
                // Packages that cannot be upgraded yet, or that the user skipped.
                if has("--hold") {
                    if pkgs.is_empty() {
                        return Err("--hold needs package names".into());
                    }
                    c.arg("--ignore").arg(pkgs.join(","));
                } else if !pkgs.is_empty() {
                    return Err("pacman upgrades the whole system; use --hold to leave packages out".into());
                }
                c
            }
            ("pacman", "refresh") => return Err("refreshing pacman databases alone would allow partial upgrades".into()),
            ("pacman", "clean-cache") => {
                let keep = pkgs.first().copied().unwrap_or("3");
                if tool("paccache").is_some() {
                    let mut c = cmd("paccache")?;
                    c.args(["-r", "-k", keep]);
                    run(c)?;
                    let mut c = cmd("paccache")?;
                    c.args(["-r", "-u", "-k", "0"]);
                    c
                } else {
                    let mut c = cmd("pacman")?;
                    c.args(["-Sc", "--noconfirm"]);
                    c
                }
            }
            ("pacman", "remove-orphans") => {
                let mut q = cmd("pacman")?;
                q.arg("-Qdtq").stdout(Stdio::piped());
                let out = q.output().map_err(|e| e.to_string())?;
                let orphans: Vec<String> = String::from_utf8_lossy(&out.stdout)
                    .lines()
                    .filter(|l| valid_name(l))
                    .map(String::from)
                    .collect();
                if orphans.is_empty() {
                    println!("No orphaned packages.");
                    return Err(String::new());
                }
                let mut c = cmd("pacman")?;
                c.args(["-Rns", "--noconfirm"]).args(orphans);
                c
            }
            // --------------------------------------------------------- apt
            ("apt", v) => {
                let mut c = cmd("apt-get")?;
                c.env("DEBIAN_FRONTEND", "noninteractive").args([
                    "-o", "Dpkg::Options::=--force-confdef",
                    "-o", "Dpkg::Options::=--force-confold",
                    "-o", "APT::Status-Fd=1",
                ]);
                match v {
                    "install" => { c.args(["install", "-y"]).args(&pkgs); }
                    "remove" => {
                        c.args(["remove", "-y"]).args(&pkgs);
                        if has("--recursive") {
                            run(c)?;
                            c = cmd("apt-get")?;
                            c.env("DEBIAN_FRONTEND", "noninteractive").args(["autoremove", "-y"]);
                        }
                    }
                    "upgrade" if pkgs.is_empty() => { c.args(["full-upgrade", "-y"]); }
                    "upgrade" => { c.args(["install", "--only-upgrade", "-y"]).args(&pkgs); }
                    "refresh" => { c.arg("update"); }
                    "clean-cache" => { c.arg("autoclean"); }
                    "remove-orphans" => { c.args(["autoremove", "-y"]); }
                    _ => return Err(format!("unknown verb {v}")),
                }
                c
            }
            // --------------------------------------------------------- dnf
            ("dnf", v) => {
                let mut c = cmd("dnf")?;
                match v {
                    "install" => { c.args(["install", "-y"]).args(&pkgs); }
                    "remove" => { c.args(["remove", "-y"]).args(&pkgs); }
                    "upgrade" => { c.args(["upgrade", "-y", "--refresh"]).args(&pkgs); }
                    "refresh" => { c.arg("makecache"); }
                    "clean-cache" => { c.args(["clean", "packages"]); }
                    "remove-orphans" => { c.args(["autoremove", "-y"]); }
                    _ => return Err(format!("unknown verb {v}")),
                }
                c
            }
            // ------------------------------------------------------ zypper
            ("zypper", v) => {
                let mut c = cmd("zypper")?;
                c.args(["--non-interactive", "--no-color"]);
                match v {
                    "install" => { c.arg("install").args(&pkgs); }
                    "remove" => {
                        c.arg("remove");
                        if has("--recursive") {
                            c.arg("--clean-deps");
                        }
                        c.args(&pkgs);
                    }
                    "upgrade" if has("--dup") => { c.arg("dist-upgrade"); }
                    "upgrade" => { c.arg("update").args(&pkgs); }
                    "refresh" => { c.arg("refresh"); }
                    "clean-cache" => { c.arg("clean"); }
                    _ => return Err(format!("{v} is not supported for zypper")),
                }
                c
            }
            (b, v) => return Err(format!("unknown backend/verb: {b} {v}")),
        })
    })();

    match result {
        Ok(c) => exec(c),
        Err(e) if e.is_empty() => ExitCode::SUCCESS,
        Err(e) => die(&e),
    }
}

#[cfg(test)]
mod tests {
    use super::valid_target;

    #[test]
    fn pacman_targets() {
        assert!(valid_target("python-tqdm"));
        assert!(valid_target("extra/python-tqdm"));
        assert!(valid_target("core-testing/glibc"));
        assert!(!valid_target("extra/"));
        assert!(!valid_target("/python-tqdm"));
        assert!(!valid_target("../x"));
        assert!(!valid_target("extra/../x"));
        assert!(!valid_target("a/b/c"));
        assert!(!valid_target("extra/-x"));
    }
}
