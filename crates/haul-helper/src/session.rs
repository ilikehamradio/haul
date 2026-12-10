//! One authorization for a whole operation.
//!
//! `pkexec haul-helper session` asks for the password once, then serves
//! helper requests over a Unix socket until its stdin closes (Haul closes it
//! when the operation ends, or by exiting). Each request is an ordinary
//! helper command line, run by starting this same binary as root, so it goes
//! through exactly the same checks as a direct pkexec call.
//!
//! Only the user who authorized the session may connect (checked with
//! SO_PEERCRED), and every request must carry the random token the session
//! printed to that user's Haul on stdout.
//!
//! Wire format. Request: `<token>\n<argc>\n` then each argument on its own
//! line. Response: frames of one tag byte and a big-endian u32 length, then
//! the payload: `o` output bytes (stdout and stderr together), `x` the exit
//! code as a big-endian i32, always last.
//!
//! `haul-helper session-client <args>` (unprivileged, used by haul-sudo for
//! paru) sends one request to the session named in `$HAUL_SESSION`
//! (`<token>@<socket path>`), copies the output to stdout and exits with the
//! command's code. Without a usable session it falls back to pkexec.

use std::io::{BufRead, BufReader, Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::process::{Command, ExitCode, Stdio};

/// Root-owned directory for session sockets.
const SOCKET_DIR: &str = "/run/haul";

/// Verbs a session will not run for a client.
const NOT_IN_SESSION: &[&str] = &["session", "session-client"];

pub fn serve() -> ExitCode {
    let Some(uid) = std::env::var("PKEXEC_UID").ok().and_then(|u| u.parse::<u32>().ok()) else {
        return crate::die("session must be started through pkexec");
    };
    let Ok(exe) = std::env::current_exe() else { return crate::die("cannot locate own executable") };
    let token = match random_token() {
        Ok(t) => t,
        Err(e) => return crate::die(&format!("cannot create session token: {e}")),
    };
    if let Err(e) = std::fs::create_dir_all(SOCKET_DIR)
        .and_then(|_| std::fs::set_permissions(SOCKET_DIR, std::fs::Permissions::from_mode(0o755)))
    {
        return crate::die(&format!("cannot create {SOCKET_DIR}: {e}"));
    }
    let path = format!("{SOCKET_DIR}/session-{}.sock", std::process::id());
    let _ = std::fs::remove_file(&path);
    let listener = match UnixListener::bind(&path) {
        Ok(l) => l,
        Err(e) => return crate::die(&format!("cannot listen on {path}: {e}")),
    };
    // Anyone may connect; the peer check and token decide who is served.
    if let Err(e) = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o666)) {
        let _ = std::fs::remove_file(&path);
        return crate::die(&format!("cannot set permissions on {path}: {e}"));
    }

    let mut out = std::io::stdout();
    if writeln!(out, "ready {token}@{path}").and_then(|_| out.flush()).is_err() {
        let _ = std::fs::remove_file(&path);
        return ExitCode::from(2);
    }

    let token_for_clients = token.clone();
    std::thread::spawn(move || {
        for conn in listener.incoming() {
            let Ok(conn) = conn else { continue };
            let token = token_for_clients.clone();
            let exe = exe.clone();
            std::thread::spawn(move || {
                let _ = handle(conn, uid, &token, &exe);
            });
        }
    });

    // The session lasts as long as Haul keeps our stdin open.
    let mut sink = [0u8; 64];
    let mut stdin = std::io::stdin();
    while matches!(stdin.read(&mut sink), Ok(n) if n > 0) {}
    let _ = std::fs::remove_file(&path);
    ExitCode::SUCCESS
}

fn handle(conn: UnixStream, uid: u32, token: &str, exe: &std::path::Path) -> std::io::Result<()> {
    if peer_uid(&conn) != Some(uid) {
        return Ok(());
    }
    let mut reader = BufReader::new(conn.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    if !constant_time_eq(line.trim_end_matches('\n').as_bytes(), token.as_bytes()) {
        return Ok(());
    }
    line.clear();
    reader.read_line(&mut line)?;
    let Ok(argc) = line.trim().parse::<usize>() else { return Ok(()) };
    if argc == 0 || argc > 4096 {
        return Ok(());
    }
    let mut args = Vec::with_capacity(argc);
    for _ in 0..argc {
        line.clear();
        if reader.read_line(&mut line)? == 0 {
            return Ok(());
        }
        args.push(line.trim_end_matches('\n').to_string());
    }

    let mut conn = conn;
    if NOT_IN_SESSION.contains(&args[0].as_str()) {
        let msg = format!("haul-helper: {} cannot run in a session\n", args[0]);
        frame(&mut conn, b'o', msg.as_bytes())?;
        return frame(&mut conn, b'x', &2i32.to_be_bytes());
    }

    let code = match run_piped(exe, &args, &mut conn) {
        Ok(code) => code,
        Err(e) => {
            let msg = format!("haul-helper: {e}\n");
            frame(&mut conn, b'o', msg.as_bytes())?;
            2
        }
    };
    frame(&mut conn, b'x', &code.to_be_bytes())
}

/// Run the helper with `args` as root, sending its output as frames.
fn run_piped(exe: &std::path::Path, args: &[String], conn: &mut UnixStream) -> std::io::Result<i32> {
    let (mut rd, wr) = std::io::pipe()?;
    let mut c = Command::new(exe);
    c.args(args)
        .env_clear()
        .env("PATH", "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin")
        .env("LANG", std::env::var("LANG").unwrap_or_else(|_| "C.UTF-8".into()))
        .stdin(Stdio::null())
        .stdout(wr.try_clone()?)
        .stderr(wr);
    let mut child = c.spawn()?;
    // Drop our copies of the write end (held by `c`) so reading ends with the child.
    drop(c);
    let mut buf = [0u8; 8192];
    let mut client_gone = false;
    loop {
        let n = match rd.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        // Keep draining after the client left so the command never blocks
        // on a full pipe; it is not interrupted half-way.
        if !client_gone && frame(conn, b'o', &buf[..n]).is_err() {
            client_gone = true;
        }
    }
    let st = child.wait()?;
    Ok(st.code().unwrap_or(1))
}

fn frame(w: &mut impl Write, tag: u8, data: &[u8]) -> std::io::Result<()> {
    let len = u32::try_from(data.len()).map_err(|_| std::io::Error::other("frame too large"))?;
    let mut msg = Vec::with_capacity(5 + data.len());
    msg.push(tag);
    msg.extend_from_slice(&len.to_be_bytes());
    msg.extend_from_slice(data);
    w.write_all(&msg)
}

pub fn client(args: &[String]) -> ExitCode {
    match std::env::var("HAUL_SESSION").ok().and_then(|s| connect(&s, args).ok()) {
        Some(code) => ExitCode::from(u8::try_from(code).unwrap_or(1)),
        None => {
            // No session: authorize this command on its own.
            let helper = std::env::current_exe().unwrap_or_else(|_| "/usr/lib/haul/haul-helper".into());
            let err = Command::new("pkexec").arg(helper).args(args).exec();
            crate::die(&format!("cannot run pkexec: {err}"))
        }
    }
}

/// Send one request; Err only when the session could not be used at all
/// (before any output), so falling back to pkexec is safe.
fn connect(session: &str, args: &[String]) -> Result<i32, ()> {
    let (token, path) = session.split_once('@').ok_or(())?;
    if args.is_empty() || args.iter().any(|a| a.contains('\n')) {
        return Err(());
    }
    let mut conn = UnixStream::connect(path).map_err(|_| ())?;
    let mut req = format!("{token}\n{}\n", args.len());
    for a in args {
        req.push_str(a);
        req.push('\n');
    }
    conn.write_all(req.as_bytes()).map_err(|_| ())?;
    let mut out = std::io::stdout();
    let mut started = false;
    loop {
        let mut head = [0u8; 5];
        if conn.read_exact(&mut head).is_err() {
            // Refused (wrong token or user) before anything ran, or the
            // session died mid-command.
            return if started { Ok(1) } else { Err(()) };
        }
        started = true;
        let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let mut data = vec![0u8; len];
        if conn.read_exact(&mut data).is_err() {
            return Ok(1);
        }
        match head[0] {
            b'o' => {
                let _ = out.write_all(&data);
                let _ = out.flush();
            }
            b'x' if len == 4 => return Ok(i32::from_be_bytes([data[0], data[1], data[2], data[3]])),
            _ => return Ok(1),
        }
    }
}

fn random_token() -> std::io::Result<String> {
    let mut b = [0u8; 16];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y)) == 0
}

#[repr(C)]
struct UCred {
    pid: i32,
    uid: u32,
    gid: u32,
}

unsafe extern "C" {
    fn getsockopt(fd: i32, level: i32, name: i32, val: *mut std::ffi::c_void, len: *mut u32) -> i32;
}

#[cfg(any(target_arch = "powerpc", target_arch = "powerpc64"))]
const SO_PEERCRED: i32 = 21;
#[cfg(not(any(target_arch = "powerpc", target_arch = "powerpc64")))]
const SO_PEERCRED: i32 = 17;
const SOL_SOCKET: i32 = 1;

fn peer_uid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    let mut cred = UCred { pid: 0, uid: u32::MAX, gid: u32::MAX };
    let mut len = std::mem::size_of::<UCred>() as u32;
    // SAFETY: `cred` is a valid, writable ucred-sized buffer and `len` its size.
    let r = unsafe { getsockopt(s.as_raw_fd(), SOL_SOCKET, SO_PEERCRED, (&raw mut cred).cast(), &mut len) };
    (r == 0 && len as usize == std::mem::size_of::<UCred>()).then_some(cred.uid)
}
