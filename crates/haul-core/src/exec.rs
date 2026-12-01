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
pub fn stream(mut cmd: Command, sink: Sink) -> Result<()> {
    let display = format!("{:?}", cmd);
    sink(Event::Log(format!("$ {}", pretty_cmd(&cmd))));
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
    if !status.success() {
        let code = status.code().unwrap_or(-1);
        // pkexec: 126 = auth dialog dismissed, 127 = not authorized.
        if cmd_program_is(&cmd, "pkexec") && (code == 126 || code == 127) {
            bail!("Authorization was cancelled or denied");
        }
        let tail: Vec<String> = tail.into_iter().collect();
        bail!("Command failed (exit code {code}).\n{}", tail.join("\n"));
    }
    Ok(())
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
                if std::env::var_os("APPIMAGE").is_some() {
                    if let Some(copy) = copy_helper_out(&p) {
                        return copy;
                    }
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

/// Run `pkexec haul-helper <args>` and stream its output.
pub fn privileged(args: &[&str], sink: Sink) -> Result<()> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ansi_is_stripped() {
        assert_eq!(strip_ansi("\x1b[1;32mhello\x1b[0m world"), "hello world");
    }

    #[test]
    fn split_handles_cr() {
        let mut v = Vec::new();
        split_lines(&b"a\rb\nc"[..], |l| v.push(l));
        assert_eq!(v, ["a", "b", "c"]);
    }
}
