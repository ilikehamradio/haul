//! Running external tools: plain capture, streamed output, and privileged
//! execution through `pkexec haul-helper`.

use crate::model::{Event, Sink};
use anyhow::{Context, Result, bail};
use std::collections::VecDeque;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::mpsc;

/// Installed location of the privileged helper. The polkit policy refers to
/// this exact path.
pub const HELPER_INSTALL_PATH: &str = "/usr/lib/haul/haul-helper";

pub fn which(program: &str) -> Option<PathBuf> {
    if program.contains('/') {
        let p = PathBuf::from(program);
        return p.is_file().then_some(p);
    }
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(program)).find(|p| p.is_file())
}

pub fn has(program: &str) -> bool {
    which(program).is_some()
}

/// Run a command, returning stdout. Fails when the exit status is not one of
/// `ok_codes` (pass `&[0]` normally).
pub fn capture(program: &str, args: &[&str], ok_codes: &[i32]) -> Result<String> {
    let out = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to run {program}"))?;
    let code = out.status.code().unwrap_or(-1);
    if !ok_codes.contains(&code) {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("{program} {} exited with {code}: {}", args.join(" "), err.trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// Like [`capture`] but returns the exit code alongside stdout and never fails
/// on a non-zero status.
pub fn capture_status(program: &str, args: &[&str]) -> Result<(i32, String)> {
    let out = Command::new(program)
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .with_context(|| format!("failed to run {program}"))?;
    Ok((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned()))
}

/// Run a command and stream every output line (stdout and stderr, split on
/// `\n` and `\r`) to `sink`. Fails with the tail of the output on error.
///
/// When the command is refused only because the desktop runs no polkit
/// authentication agent (nothing can show the password dialog), an
/// installed agent is started and the command is tried once more.
pub fn stream(mut cmd: Command, sink: Sink) -> Result<()> {
    sink(Event::Log(format!("$ {}", pretty_cmd(&cmd))));
    let Some(mut failed) = run_once(&mut cmd, sink)? else { return Ok(()) };
    let pkexec = cmd_program_is(&cmd, "pkexec");
    if failed.agent_missing(pkexec) && start_agent(sink) {
        match run_once(&mut cmd, sink)? {
            None => return Ok(()),
            Some(f) => failed = f,
        }
    }
    let code = failed.code;
    if pkexec && (code == 126 || code == 127) {
        // A pkexec failure, not the command's: its reason is the last line.
        bail!("{}", auth_failure(code, failed.tail.last().map(String::as_str).unwrap_or("")));
    }
    let hint = if failed.agent_missing(false) { format!("\n{NO_AGENT_HINT}") } else { String::new() };
    bail!("Command failed (exit code {code}).\n{}{hint}", failed.tail.join("\n"));
}

/// A command that ran and exited with an error.
struct Failed {
    code: i32,
    /// The last lines of its output.
    tail: Vec<String>,
}

impl Failed {
    /// Refused for want of a polkit authentication agent: by pkexec, or by
    /// a system service asking polkit itself (Flatpak's system helper).
    fn agent_missing(&self, pkexec: bool) -> bool {
        if pkexec {
            return self.code == 127 && self.tail.iter().any(|l| is_agent_missing(l));
        }
        self.tail.iter().any(|l| l.contains("not allowed for user"))
    }
}

/// pkexec's complaint when no agent is registered for the session: it then
/// tries to ask on the terminal, and a graphical program has none.
fn is_agent_missing(reason: &str) -> bool {
    reason.contains("textual authentication agent") || reason.contains("No authentication agent found")
}

const NO_AGENT_HINT: &str = "This desktop is not running a password dialog (a polkit authentication agent), \
so nothing could ask for permission. Install and start one, for example mate-polkit, lxpolkit or polkit-gnome, \
then try again.";

/// Run the command once, streaming its output. None on success.
fn run_once(cmd: &mut Command, sink: Sink) -> Result<Option<Failed>> {
    let display = format!("{:?}", cmd);
    let mut child = cmd
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to start {display}"))?;

    let (tx, rx) = mpsc::channel::<String>();
    let mut readers = Vec::new();
    for pipe in [
        child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>),
        child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>),
    ]
    .into_iter()
    .flatten()
    {
        let tx = tx.clone();
        readers.push(std::thread::spawn(move || split_lines(pipe, |l| {
            let _ = tx.send(l);
        })));
    }
    drop(tx);

    let mut tail: VecDeque<String> = VecDeque::with_capacity(20);
    for line in rx {
        if tail.len() == 20 {
            tail.pop_front();
        }
        tail.push_back(line.clone());
        sink(Event::Log(line));
    }
    for r in readers {
        let _ = r.join();
    }
    let status = child.wait()?;
    if status.success() {
        return Ok(None);
    }
    Ok(Some(Failed { code: status.code().unwrap_or(-1), tail: tail.into_iter().collect() }))
}

/// The error for a pkexec exit of 126 (the password dialog was dismissed
/// or timed out) or 127 (not authorized, e.g. no polkit agent is running),
/// with pkexec's own reason when it gave one.
fn auth_failure(code: i32, reason: &str) -> String {
    let what = if code == 126 {
        "Authorization was cancelled: the password dialog was closed or timed out"
    } else {
        "Authorization was denied"
    };
    let reason = reason.trim();
    if code == 127 && is_agent_missing(reason) {
        return format!("{what}. {NO_AGENT_HINT}");
    }
    if reason.is_empty() { what.to_string() } else { format!("{what} ({reason})") }
}

/// Agents by their path below a library directory, most common first.
const AGENTS: &[&str] = &[
    "policykit-1-gnome/polkit-gnome-authentication-agent-1",
    "polkit-gnome/polkit-gnome-authentication-agent-1",
    "polkit-gnome-authentication-agent-1",
    "polkit-mate/polkit-mate-authentication-agent-1",
    "mate-polkit/polkit-mate-authentication-agent-1",
    "polkit-mate-authentication-agent-1",
    "libexec/polkit-kde-authentication-agent-1",
    "polkit-kde-authentication-agent-1",
    "kf6/polkit-kde-authentication-agent-1",
    "xfce-polkit/xfce-polkit",
    "xfce-polkit",
    "hyprpolkitagent/hyprpolkitagent",
    "hyprpolkitagent",
    "lxpolkit",
    "lxqt-policykit-agent",
];

/// Process names (as in /proc/<pid>/comm, at most 15 characters) of agents
/// and of desktop shells that are their own agent.
fn is_agent_process(comm: &str) -> bool {
    (comm.starts_with("polkit-") && comm != "polkit-agent-he")
        || matches!(
            comm,
            "gnome-shell" | "cinnamon" | "cosmic-osd" | "lxpolkit" | "xfce-polkit" | "lxqt-policykit-" | "hyprpolkitagent"
        )
}

/// Whether one of the user's processes is a known authentication agent.
fn agent_running() -> bool {
    use std::os::unix::fs::MetadataExt;
    let Ok(me) = std::fs::metadata("/proc/self").map(|m| m.uid()) else { return false };
    let Ok(procs) = std::fs::read_dir("/proc") else { return false };
    procs.flatten().any(|e| {
        e.metadata().is_ok_and(|m| m.uid() == me)
            && std::fs::read_to_string(e.path().join("comm")).is_ok_and(|c| is_agent_process(c.trim()))
    })
}

/// The agent Haul started, kept for as long as Haul runs. `Some(None)`
/// once starting one was tried without success.
static AGENT: std::sync::Mutex<Option<Option<std::process::Child>>> = std::sync::Mutex::new(None);

/// Start an installed authentication agent when the desktop runs none.
/// True only when one was started just now, so a retry is worth it; tried
/// once per run of Haul.
fn start_agent(sink: Sink) -> bool {
    let mut slot = AGENT.lock().unwrap_or_else(|p| p.into_inner());
    if slot.is_some() {
        return false;
    }
    *slot = Some(None);
    if agent_running() {
        return false;
    }
    let mut dirs: Vec<PathBuf> = ["/usr/lib", "/usr/libexec", "/usr/bin"].iter().map(PathBuf::from).collect();
    // Debian keeps some under the multiarch directory.
    if let Ok(entries) = std::fs::read_dir("/usr/lib") {
        dirs.extend(entries.flatten().map(|e| e.path()).filter(|p| p.to_string_lossy().contains("-linux-gnu")));
    }
    for agent in AGENTS {
        for path in dirs.iter().map(|d| d.join(agent)).filter(|p| p.is_file()) {
            let Ok(mut child) =
                Command::new(&path).stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).spawn()
            else {
                continue;
            };
            // Give it time to register with polkit; one that cannot exits.
            std::thread::sleep(std::time::Duration::from_millis(1500));
            if matches!(child.try_wait(), Ok(None)) {
                sink(Event::Log(format!(
                    "No password dialog was running on this desktop; started {}",
                    path.display()
                )));
                *slot = Some(Some(child));
                return true;
            }
        }
    }
    false
}

fn cmd_program_is(cmd: &Command, name: &str) -> bool {
    cmd.get_program().to_string_lossy().rsplit('/').next() == Some(name)
}

fn pretty_cmd(cmd: &Command) -> String {
    let mut s = cmd.get_program().to_string_lossy().into_owned();
    for a in cmd.get_args() {
        s.push(' ');
        s.push_str(&a.to_string_lossy());
    }
    s
}

fn split_lines(mut r: impl Read, mut f: impl FnMut(String)) {
    let mut buf = [0u8; 4096];
    let mut cur: Vec<u8> = Vec::new();
    loop {
        let n = match r.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => n,
        };
        for &b in &buf[..n] {
            if b == b'\n' || b == b'\r' {
                if !cur.is_empty() {
                    let line = strip_ansi(&String::from_utf8_lossy(&cur));
                    if !line.trim().is_empty() {
                        f(line);
                    }
                    cur.clear();
                }
            } else {
                cur.push(b);
            }
        }
    }
    if !cur.is_empty() {
        f(strip_ansi(&String::from_utf8_lossy(&cur)));
    }
}

/// Remove ANSI escape sequences (colors, cursor movement).
pub fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Locate the privileged helper.
pub fn helper_path() -> PathBuf {
    if let Some(p) = std::env::var_os("HAUL_HELPER") {
        return PathBuf::from(p);
    }
    let installed = PathBuf::from(HELPER_INSTALL_PATH);
    if installed.is_file() {
        return installed;
    }
    // Development build: next to the running executable.
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent() {
            let p = dir.join("haul-helper");
            if p.is_file() {
                // Inside an AppImage the binary lives on a FUSE mount that
                // root cannot read, so pkexec needs a copy outside of it.
                if std::env::var_os("APPIMAGE").is_some()
                    && let Some(copy) = copy_helper_out(&p) {
                        return copy;
                    }
                return p;
            }
        }
    installed
}

fn copy_helper_out(src: &std::path::Path) -> Option<PathBuf> {
    use std::os::unix::fs::PermissionsExt;
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from)?.join("haul");
    std::fs::create_dir_all(&dir).ok()?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).ok()?;
    let dst = dir.join("haul-helper");
    std::fs::copy(src, &dst).ok()?;
    std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755)).ok()?;
    Some(dst)
}

/// Run `haul-helper <args>` as root and stream its output: through the
/// operation's root session when inside a [`privileged_scope`], otherwise
/// through its own pkexec call.
pub fn privileged(args: &[&str], sink: Sink) -> Result<()> {
    // Refreshing needs no password on its own; never prompt just for it.
    let start = args.first() != Some(&"refresh");
    if let Some(session) = session(start, sink)? {
        return session.run(args, sink);
    }
    if !has("pkexec") {
        bail!("pkexec (polkit) is required to make system changes");
    }
    let helper = helper_path();
    if !helper.is_file() {
        bail!("privileged helper not found at {}", helper.display());
    }
    let mut cmd = Command::new("pkexec");
    cmd.arg(helper).args(args);
    stream(cmd, sink)
}

/// The value for `$HAUL_SESSION` that lets paru (through haul-sudo) use the
/// operation's root session, starting it if needed. None outside a
/// [`privileged_scope`] or when no session could be started.
pub fn session_env(sink: Sink) -> Result<Option<String>> {
    Ok(session(true, sink)?.map(|s| s.address.clone()))
}

/// While a scope is alive, the first privileged command asks for the
/// password once and starts a root session (`pkexec haul-helper session`)
/// that runs every later privileged command, including paru's pacman
/// calls, without asking again. The session ends with the last scope.
#[must_use]
pub fn privileged_scope() -> PrivilegedScope {
    lock_shared().scopes += 1;
    PrivilegedScope(())
}

pub struct PrivilegedScope(());

impl Drop for PrivilegedScope {
    fn drop(&mut self) {
        let ended = {
            let mut sh = lock_shared();
            sh.scopes -= 1;
            if sh.scopes == 0 {
                sh.unsupported = false;
                sh.session.take()
            } else {
                None
            }
        };
        // Dropped outside the lock: waits for the session to exit.
        drop(ended);
    }
}

#[derive(Default)]
struct Shared {
    scopes: usize,
    session: Option<std::sync::Arc<Session>>,
    /// The helper could not start a session (e.g. an older installed
    /// helper); use plain pkexec calls for the rest of this scope.
    unsupported: bool,
}

static SHARED: std::sync::Mutex<Shared> =
    std::sync::Mutex::new(Shared { scopes: 0, session: None, unsupported: false });

fn lock_shared() -> std::sync::MutexGuard<'static, Shared> {
    SHARED.lock().unwrap_or_else(|p| p.into_inner())
}

/// The running session, started on demand when `start` and inside a scope.
/// Holding the lock while starting makes concurrent callers wait for the
/// one password prompt instead of each asking.
fn session(start: bool, sink: Sink) -> Result<Option<std::sync::Arc<Session>>> {
    let mut sh = lock_shared();
    if let Some(s) = &sh.session {
        return Ok(Some(s.clone()));
    }
    if !start || sh.scopes == 0 || sh.unsupported || !has("pkexec") {
        return Ok(None);
    }
    let mut started = Session::start();
    if matches!(&started, Err(SessionError::Denied(msg)) if msg.contains(NO_AGENT_HINT)) && start_agent(sink) {
        started = Session::start();
    }
    match started {
        Ok(s) => {
            let s = std::sync::Arc::new(s);
            sh.session = Some(s.clone());
            Ok(Some(s))
        }
        Err(SessionError::Denied(msg)) => bail!("{msg}"),
        Err(SessionError::Other(e)) => {
            sink(Event::Log(format!("Could not start a privileged session ({e}); asking per command")));
            sh.unsupported = true;
            Ok(None)
        }
    }
}

enum SessionError {
    Denied(String),
    Other(String),
}

/// A running `pkexec haul-helper session`. It exits when its stdin closes.
struct Session {
    child: std::sync::Mutex<std::process::Child>,
    stdin: std::sync::Mutex<Option<std::process::ChildStdin>>,
    /// `<token>@<socket path>`, as printed by the session.
    address: String,
}

impl Session {
    fn start() -> std::result::Result<Session, SessionError> {
        use std::io::BufRead;
        let helper = helper_path();
        if !helper.is_file() {
            return Err(SessionError::Other(format!("helper not found at {}", helper.display())));
        }
        let mut child = Command::new("pkexec")
            .arg(&helper)
            .arg("session")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| SessionError::Other(format!("cannot run pkexec: {e}")))?;
        let stdin = child.stdin.take();
        // Keep pkexec's error output to explain a failure; drain it for the
        // whole session so a full pipe never blocks the helper.
        let stderr = child.stderr.take().map(|pipe| {
            std::thread::spawn(move || {
                let mut kept: VecDeque<String> = VecDeque::with_capacity(5);
                split_lines(pipe, |l| {
                    if kept.len() == 5 {
                        kept.pop_front();
                    }
                    kept.push_back(l);
                });
                kept.into_iter().rfind(|l| !l.trim().is_empty()).unwrap_or_default()
            })
        });
        let mut line = String::new();
        if let Some(out) = child.stdout.take() {
            let _ = std::io::BufReader::new(out).read_line(&mut line);
        }
        match line.trim().strip_prefix("ready ") {
            Some(addr) if addr.contains('@') => Ok(Session {
                child: std::sync::Mutex::new(child),
                stdin: std::sync::Mutex::new(stdin),
                address: addr.to_string(),
            }),
            _ => {
                drop(stdin);
                let code = child.wait().ok().and_then(|s| s.code()).unwrap_or(-1);
                let reason = stderr.and_then(|t| t.join().ok()).unwrap_or_default();
                if code == 126 || code == 127 {
                    Err(SessionError::Denied(auth_failure(code, &reason)))
                } else if reason.is_empty() {
                    Err(SessionError::Other(format!("exit code {code}")))
                } else {
                    Err(SessionError::Other(format!("exit code {code}: {reason}")))
                }
            }
        }
    }

    /// Run one helper command in the session, streaming its output.
    fn run(&self, args: &[&str], sink: Sink) -> Result<()> {
        use std::io::Write;
        sink(Event::Log(format!("$ haul-helper {}", args.join(" "))));
        if args.is_empty() || args.iter().any(|a| a.contains('\n')) {
            bail!("invalid privileged command");
        }
        let (token, path) = self.address.split_once('@').context("bad session address")?;
        let mut conn = std::os::unix::net::UnixStream::connect(path).context("connecting to the privileged session")?;
        let mut req = format!("{token}\n{}\n", args.len());
        for a in args {
            req.push_str(a);
            req.push('\n');
        }
        conn.write_all(req.as_bytes()).context("sending to the privileged session")?;

        let mut frames = Frames { conn, pending: Vec::new(), pos: 0, exit: None };
        let mut tail: VecDeque<String> = VecDeque::with_capacity(20);
        split_lines(&mut frames, |line| {
            if tail.len() == 20 {
                tail.pop_front();
            }
            tail.push_back(line.clone());
            sink(Event::Log(line));
        });
        match frames.exit {
            Some(0) => Ok(()),
            Some(code) => {
                let tail: Vec<String> = tail.into_iter().collect();
                bail!("Command failed (exit code {code}).\n{}", tail.join("\n"))
            }
            None => bail!("The privileged session ended unexpectedly"),
        }
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        drop(self.stdin.lock().unwrap_or_else(|p| p.into_inner()).take());
        let _ = self.child.lock().unwrap_or_else(|p| p.into_inner()).wait();
    }
}

/// Reads the output frames of a session response; records the exit code.
struct Frames {
    conn: std::os::unix::net::UnixStream,
    pending: Vec<u8>,
    pos: usize,
    exit: Option<i32>,
}

impl Read for Frames {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while self.pos == self.pending.len() {
            if self.exit.is_some() {
                return Ok(0);
            }
            let mut head = [0u8; 5];
            self.conn.read_exact(&mut head)?;
            let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
            let mut data = vec![0u8; len];
            self.conn.read_exact(&mut data)?;
            match head[0] {
                b'o' => {
                    self.pending = data;
                    self.pos = 0;
                }
                b'x' if len == 4 => self.exit = Some(i32::from_be_bytes([data[0], data[1], data[2], data[3]])),
                _ => return Err(std::io::Error::other("bad frame from the privileged session")),
            }
        }
        let n = buf.len().min(self.pending.len() - self.pos);
        buf[..n].copy_from_slice(&self.pending[self.pos..self.pos + n]);
        self.pos += n;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_is_stripped() {
        assert_eq!(strip_ansi("\x1b[1;32mhello\x1b[0m world"), "hello world");
    }

    #[test]
    fn missing_agent_is_recognised() {
        // pkexec's and Flatpak's real output on a desktop without an agent.
        let pk = "Error creating textual authentication agent: Error opening current controlling terminal for the process (`/dev/tty'): No such device or address";
        let f = Failed { code: 127, tail: vec![pk.into()] };
        assert!(f.agent_missing(true));
        assert!(auth_failure(127, pk).contains(NO_AGENT_HINT));
        assert!(!Failed { code: 126, tail: vec!["Error executing command as another user: Request dismissed".into()] }
            .agent_missing(true));
        let fp = "Error: Failed to update org.freedesktop.Platform.Compat.i386: Flatpak system operation Deploy not allowed for user";
        assert!(Failed { code: 1, tail: vec![fp.into()] }.agent_missing(false));
        assert!(!Failed { code: 1, tail: vec!["error: No remote refs found".into()] }.agent_missing(false));
    }

    #[test]
    fn agents_are_told_from_polkit_itself() {
        assert!(is_agent_process("polkit-gnome-au"));
        assert!(is_agent_process("cinnamon"));
        assert!(!is_agent_process("polkitd"));
        assert!(!is_agent_process("polkit-agent-he"));
    }

    #[test]
    fn split_handles_cr() {
        let mut v = Vec::new();
        split_lines(&b"a\rb\nc"[..], |l| v.push(l));
        assert_eq!(v, ["a", "b", "c"]);
    }
}
