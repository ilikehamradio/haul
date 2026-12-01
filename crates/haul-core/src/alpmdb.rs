//! Minimal, version independent reader for pacman's databases.
//!
//! Sync databases (`/var/lib/pacman/sync/<repo>.db`) are tarballs (gzip by
//! default, optionally zstd/xz/uncompressed) containing `<name>-<ver>/desc`.
//! The local database is a directory of `<name>-<ver>/desc` files.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::io::Read;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct DbPkg {
    pub name: String,
    pub base: String,
    pub version: String,
    pub desc: String,
    pub url: String,
    pub licenses: Vec<String>,
    pub groups: Vec<String>,
    pub provides: Vec<String>,
    pub depends: Vec<String>,
    pub optdepends: Vec<String>,
    pub csize: Option<u64>,
    pub isize: Option<u64>,
    pub packager: String,
    pub builddate: Option<i64>,
    pub installdate: Option<i64>,
    /// Local db only: 0 = explicit, 1 = dependency.
    pub reason: u8,
    pub repo: String,
}

fn parse_desc(text: &str, repo: &str) -> DbPkg {
    let mut fields: HashMap<&str, Vec<&str>> = HashMap::new();
    let mut cur: Option<&str> = None;
    for line in text.lines() {
        if line.starts_with('%') && line.ends_with('%') && line.len() > 2 {
            cur = Some(&line[1..line.len() - 1]);
            fields.entry(cur.unwrap()).or_default();
        } else if !line.is_empty()
            && let Some(k) = cur {
                fields.entry(k).or_default().push(line);
            }
    }
    let one = |k: &str| fields.get(k).and_then(|v| v.first()).map(|s| s.to_string()).unwrap_or_default();
    let many = |k: &str| fields.get(k).map(|v| v.iter().map(|s| s.to_string()).collect()).unwrap_or_default();
    let num = |k: &str| fields.get(k).and_then(|v| v.first()).and_then(|s| s.parse().ok());
    let name = one("NAME");
    DbPkg {
        base: fields.get("BASE").and_then(|v| v.first()).map(|s| s.to_string()).unwrap_or_else(|| name.clone()),
        name,
        version: one("VERSION"),
        desc: one("DESC"),
        url: one("URL"),
        licenses: many("LICENSE"),
        groups: many("GROUPS"),
        provides: many("PROVIDES"),
        depends: many("DEPENDS"),
        optdepends: many("OPTDEPENDS"),
        csize: num("CSIZE"),
        isize: num("ISIZE").or_else(|| num("SIZE")),
        packager: one("PACKAGER"),
        builddate: num("BUILDDATE").map(|v: u64| v as i64),
        installdate: num("INSTALLDATE").map(|v: u64| v as i64),
        reason: num("REASON").map(|v: u64| v as u8).unwrap_or(0),
        repo: repo.to_string(),
    }
}

/// Settings from `/etc/pacman.conf` that matter to us.
#[derive(Debug, Clone, Default)]
pub struct PacmanConf {
    /// Repositories in priority order.
    pub repos: Vec<String>,
    pub db_path: PathBuf,
    pub ignore_pkgs: Vec<String>,
    pub ignore_groups: Vec<String>,
}

impl PacmanConf {
    pub fn load() -> PacmanConf {
        let mut conf = PacmanConf { db_path: PathBuf::from("/var/lib/pacman"), ..Default::default() };
        conf.parse_file(Path::new("/etc/pacman.conf"), &mut None, 0);
        conf
    }

    fn parse_file(&mut self, path: &Path, section: &mut Option<String>, depth: u8) {
        let Ok(text) = std::fs::read_to_string(path) else { return };
        for raw in text.lines() {
            let line = raw.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            if line.starts_with('[') && line.ends_with(']') {
                let name = line[1..line.len() - 1].trim().to_string();
                if name != "options" && !self.repos.contains(&name) {
                    self.repos.push(name.clone());
                }
                *section = Some(name);
                continue;
            }
            let (key, val) = match line.split_once('=') {
                Some((k, v)) => (k.trim(), v.trim()),
                None => (line, ""),
            };
            match (section.as_deref(), key) {
                (_, "Include") if depth < 4 => {
                    // Included files in [options] may hold options; repo
                    // includes are mirrorlists (only Server lines). Handle
                    // simple globs by listing the directory.
                    for p in expand_glob(val) {
                        self.parse_file(&p, section, depth + 1);
                    }
                }
                (Some("options"), "DBPath") => self.db_path = PathBuf::from(val),
                (Some("options"), "IgnorePkg") => self.ignore_pkgs.extend(val.split_whitespace().map(String::from)),
                (Some("options"), "IgnoreGroup") => {
                    self.ignore_groups.extend(val.split_whitespace().map(String::from))
                }
                _ => {}
            }
        }
    }

    pub fn is_ignored(&self, pkg: &DbPkg) -> bool {
        self.ignore_pkgs.iter().any(|p| glob_match(p, &pkg.name))
            || pkg.groups.iter().any(|g| self.ignore_groups.contains(g))
    }
}

fn expand_glob(pattern: &str) -> Vec<PathBuf> {
    if !pattern.contains('*') {
        return vec![PathBuf::from(pattern)];
    }
    let p = Path::new(pattern);
    let (Some(dir), Some(file)) = (p.parent(), p.file_name().and_then(|f| f.to_str())) else {
        return vec![];
    };
    let mut out: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_str().is_some_and(|n| glob_match(file, n)))
        .map(|e| e.path())
        .collect();
    out.sort();
    out
}

/// Tiny glob: `*` matches any run of characters.
pub fn glob_match(pattern: &str, s: &str) -> bool {
    fn go(p: &[u8], s: &[u8]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(b'*') => (0..=s.len()).any(|i| go(&p[1..], &s[i..])),
            Some(&c) => s.first() == Some(&c) && go(&p[1..], &s[1..]),
        }
    }
    go(pattern.as_bytes(), s.as_bytes())
}

/// Read one sync database file.
pub fn read_sync_db(path: &Path, repo: &str) -> Result<Vec<DbPkg>> {
    let mut raw = Vec::new();
    std::fs::File::open(path)
        .with_context(|| format!("opening {}", path.display()))?
        .read_to_end(&mut raw)?;
    let decompressed: Box<dyn Read> = if raw.starts_with(&[0x1f, 0x8b]) {
        Box::new(flate2::read::GzDecoder::new(&raw[..]))
    } else if raw.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) || raw.starts_with(&[0xfd, b'7', b'z', b'X', b'Z']) {
        // zstd / xz compressed databases are rare; let bsdtar handle them.
        let out = std::process::Command::new("bsdtar")
            .args(["-xOf"])
            .arg(path)
            .output()
            .context("bsdtar is needed for zstd/xz compressed databases")?;
        // `-O` concatenates every member; we lose file boundaries, so fall
        // back to splitting on the %FILENAME% marker which starts each desc.
        return Ok(split_concatenated(&String::from_utf8_lossy(&out.stdout), repo));
    } else {
        Box::new(&raw[..])
    };
    let mut archive = tar::Archive::new(decompressed);
    let mut pkgs = Vec::new();
    for entry in archive.entries()? {
        let mut entry = entry?;
        let is_desc = entry.path().ok().is_some_and(|p| p.file_name().is_some_and(|f| f == "desc"));
        if !is_desc {
            continue;
        }
        let mut text = String::new();
        entry.read_to_string(&mut text)?;
        pkgs.push(parse_desc(&text, repo));
    }
    Ok(pkgs)
}

fn split_concatenated(all: &str, repo: &str) -> Vec<DbPkg> {
    all.split("%FILENAME%")
        .filter(|chunk| chunk.contains("%NAME%"))
        .map(|chunk| parse_desc(&format!("%FILENAME%{chunk}"), repo))
        .collect()
}

/// Read every configured sync database from `<dbpath>/sync`, in repo order.
pub fn read_sync_dbs(conf: &PacmanConf, db_path: &Path) -> Vec<DbPkg> {
    let mut all = Vec::new();
    for repo in &conf.repos {
        let path = db_path.join("sync").join(format!("{repo}.db"));
        match read_sync_db(&path, repo) {
            Ok(mut p) => all.append(&mut p),
            Err(e) => log::warn!("skipping repo {repo}: {e:#}"),
        }
    }
    all
}

/// Read the local (installed) database.
pub fn read_local_db(db_path: &Path) -> Result<Vec<DbPkg>> {
    let dir = db_path.join("local");
    let mut pkgs = Vec::new();
    for entry in std::fs::read_dir(&dir).with_context(|| format!("reading {}", dir.display()))? {
        let entry = entry?;
        let desc = entry.path().join("desc");
        if let Ok(text) = std::fs::read_to_string(&desc) {
            pkgs.push(parse_desc(&text, "local"));
        }
    }
    Ok(pkgs)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_desc() {
        let p = parse_desc("%NAME%\nfoo\n\n%VERSION%\n1.0-1\n\n%DEPENDS%\na\nb\n\n%CSIZE%\n42\n", "core");
        assert_eq!(p.name, "foo");
        assert_eq!(p.base, "foo");
        assert_eq!(p.version, "1.0-1");
        assert_eq!(p.depends, ["a", "b"]);
        assert_eq!(p.csize, Some(42));
    }

    #[test]
    fn globbing() {
        assert!(glob_match("linux*", "linux-zen"));
        assert!(glob_match("*.conf", "a.conf"));
        assert!(!glob_match("linux", "linux-zen"));
    }
}
