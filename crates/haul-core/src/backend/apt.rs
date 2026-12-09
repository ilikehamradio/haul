//! apt / dpkg backend (Debian, Ubuntu, Mint, Pop!_OS, ...).

use super::{Backend, check_names, score, terms};
use crate::appstream::SharedCatalog;
use crate::config::Config;
use crate::exec;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::reboot;
use anyhow::{Result, bail};
use std::collections::HashMap;

pub struct Apt {
    cfg: Config,
    #[allow(dead_code)]
    catalog: SharedCatalog,
}

#[derive(Debug, Clone, Default)]
struct Installed {
    version: String,
    size_kib: Option<u64>,
    summary: String,
}

impl Apt {
    pub fn new(cfg: &Config, catalog: SharedCatalog) -> Self {
        Apt { cfg: cfg.clone(), catalog }
    }

    pub fn is_supported() -> bool {
        exec::has("apt-get") && exec::has("dpkg-query")
    }

    fn installed_map() -> Result<HashMap<String, Installed>> {
        let out = exec::capture(
            "dpkg-query",
            &["-W", "-f=${Package}\t${Version}\t${db:Status-Abbrev}\t${Installed-Size}\t${binary:Summary}\n"],
            &[0],
        )?;
        Ok(parse_dpkg_query(&out))
    }

    fn manual() -> Vec<String> {
        exec::capture("apt-mark", &["showmanual"], &[0])
            .map(|o| o.lines().map(String::from).collect())
            .unwrap_or_default()
    }

    /// (installed, candidate) versions for many packages at once.
    fn policy(names: &[String]) -> HashMap<String, (Option<String>, Option<String>)> {
        if names.is_empty() {
            return HashMap::new();
        }
        let mut args = vec!["policy"];
        args.extend(names.iter().map(String::as_str));
        exec::capture("apt-cache", &args, &[0]).map(|o| parse_policy(&o)).unwrap_or_default()
    }
}

/// Package -> every installed version/architecture, sorted and joined, so a
/// multiarch package (libc6:amd64 + libc6:i386) has one stable fingerprint.
/// Only packages actually installed count ("ii", "hi"; not "rc" leftovers).
fn dpkg_states(out: &str) -> HashMap<String, String> {
    let mut m: HashMap<String, Vec<String>> = HashMap::new();
    for l in out.lines() {
        let c: Vec<&str> = l.split('\t').collect();
        if c.len() < 4 || c[0].as_bytes().get(1) != Some(&b'i') {
            continue;
        }
        m.entry(c[1].to_string()).or_default().push(format!("{}:{}", c[2], c[3]));
    }
    m.into_iter()
        .map(|(k, mut v)| {
            v.sort();
            (k, v.join(" "))
        })
        .collect()
}

fn parse_dpkg_query(out: &str) -> HashMap<String, Installed> {
    out.lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.splitn(5, '\t').collect();
            if c.len() < 5 || !c[2].starts_with("ii") {
                return None;
            }
            Some((
                c[0].to_string(),
                Installed { version: c[1].to_string(), size_kib: c[3].parse().ok(), summary: c[4].to_string() },
            ))
        })
        .collect()
}

fn parse_policy(out: &str) -> HashMap<String, (Option<String>, Option<String>)> {
    let mut map = HashMap::new();
    let mut cur: Option<String> = None;
    for line in out.lines() {
        if !line.starts_with(' ') && line.ends_with(':') {
            cur = Some(line.trim_end_matches(':').to_string());
            map.insert(cur.clone().unwrap(), (None, None));
            continue;
        }
        let Some(name) = &cur else { continue };
        let t = line.trim();
        let val = |v: &str| (v != "(none)").then(|| v.to_string());
        if let Some(v) = t.strip_prefix("Installed: ") {
            map.get_mut(name).unwrap().0 = val(v);
        } else if let Some(v) = t.strip_prefix("Candidate: ") {
            map.get_mut(name).unwrap().1 = val(v);
        }
    }
    map
}

/// Parse `apt list --upgradable`: `name/suite newver arch [upgradable from: old]`.
fn parse_upgradable(out: &str) -> Vec<(String, String, String, String)> {
    out.lines()
        .filter_map(|l| {
            let (name_suite, rest) = l.split_once(' ')?;
            let (name, suite) = name_suite.split_once('/')?;
            let mut it = rest.split_whitespace();
            let new = it.next()?.to_string();
            let old = l.rsplit_once("from: ")?.1.trim_end_matches(']').to_string();
            Some((name.to_string(), suite.split(',').next().unwrap_or("").to_string(), new, old))
        })
        .collect()
}

/// Parse a deb822 `apt-cache show` record.
fn parse_show(out: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut last: Option<String> = None;
    for line in out.lines() {
        if line.is_empty() {
            break; // first record only
        }
        if line.starts_with(' ') {
            if let Some(k) = &last {
                let e = map.entry(k.clone()).or_default();
                let t = line.trim();
                e.push('\n');
                e.push_str(if t == "." { "" } else { t });
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(':') {
            last = Some(k.to_string());
            map.insert(k.to_string(), v.trim().to_string());
        }
    }
    map
}

impl Backend for Apt {
    fn source(&self) -> Source {
        Source::Native
    }

    fn tool(&self) -> &'static str {
        "apt"
    }

    fn state_paths(&self) -> Vec<std::path::PathBuf> {
        vec!["/var/lib/dpkg/status".into()]
    }

    fn installed_states(&self) -> Option<HashMap<String, String>> {
        let out = exec::capture("dpkg-query", &["-W", "-f=${db:Status-Abbrev}\t${Package}\t${Version}\t${Architecture}\n"], &[0]).ok()?;
        Some(dpkg_states(&out))
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let t = terms(query);
        if t.is_empty() {
            return Ok(vec![]);
        }
        let mut args = vec!["search"];
        args.extend(t.iter().map(String::as_str));
        let out = exec::capture("apt-cache", &args, &[0])?;
        let mut hits: Vec<(u32, String, String)> = out
            .lines()
            .filter_map(|l| {
                let (n, s) = l.split_once(" - ")?;
                score(&t, n, s).map(|sc| (sc, n.to_string(), s.to_string()))
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        hits.truncate(limit);
        let names: Vec<String> = hits.iter().map(|h| h.1.clone()).collect();
        let pol = Self::policy(&names);
        Ok(hits
            .into_iter()
            .map(|(_, n, s)| {
                let mut p = Package::new(Source::Native, &n);
                p.summary = s;
                if let Some((inst, cand)) = pol.get(&n) {
                    p.installed_version = inst.clone();
                    p.version = cand.clone().or(inst.clone()).unwrap_or_default();
                }
                p.icon = Icon::Themed(n);
                p
            })
            .collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let manual = Self::manual();
        let mut v: Vec<Package> = Self::installed_map()?
            .into_iter()
            .map(|(n, i)| {
                let mut p = Package::new(Source::Native, &n);
                p.summary = i.summary;
                p.version = i.version.clone();
                p.installed_version = Some(i.version);
                p.installed_size = i.size_kib.map(|k| k * 1024);
                p.explicit = manual.contains(&n);
                p.icon = Icon::Themed(n);
                p
            })
            .collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    fn details(&self, id: &str) -> Result<Package> {
        check_names(&[id.to_string()])?;
        let out = exec::capture("apt-cache", &["show", "--no-all-versions", id], &[0])?;
        let f = parse_show(&out);
        if f.is_empty() {
            bail!("package {id} not found");
        }
        let pol = Self::policy(&[id.to_string()]);
        let mut p = Package::new(Source::Native, id);
        let desc = f.get("Description").or_else(|| f.get("Description-en")).cloned().unwrap_or_default();
        let mut lines = desc.splitn(2, '\n');
        p.summary = lines.next().unwrap_or("").to_string();
        p.description = lines.next().map(|d| d.trim().to_string()).filter(|d| !d.is_empty()).unwrap_or_else(|| p.summary.clone());
        p.version = f.get("Version").cloned().unwrap_or_default();
        p.installed_version = pol.get(id).and_then(|(i, _)| i.clone());
        p.homepage = f.get("Homepage").cloned();
        p.installed_size = f.get("Installed-Size").and_then(|s| s.parse::<u64>().ok()).map(|k| k * 1024);
        p.download_size = f.get("Size").and_then(|s| s.parse().ok());
        p.origin = f.get("Section").cloned().unwrap_or_default();
        p.icon = Icon::Themed(id.to_string());
        for k in ["Maintainer", "Depends", "Recommends"] {
            if let Some(v) = f.get(k) {
                p.extra.push((k.to_string(), v.clone()));
            }
        }
        Ok(p)
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        sink(Event::Status { text: "Refreshing package lists".into(), fraction: None });
        // Allowed without a password for the active session by the polkit policy.
        if let Err(e) = exec::privileged(&["refresh", "apt"], sink) {
            sink(Event::Log(format!("Could not refresh package lists: {e:#}")));
        }
        let out = exec::capture("apt", &["list", "--upgradable"], &[0])?;
        Ok(parse_upgradable(&out)
            .into_iter()
            .map(|(name, suite, new, old)| Update {
                source: Source::Native,
                icon: Icon::Themed(name.clone()),
                needs_reboot: reboot::is_reboot_package(&self.cfg, &name),
                state_key: String::new(),
                installed_state: None,
                held_back: None,
                id: name.clone(),
                name,
                current_version: old,
                new_version: new,
                origin: suite,
                download_size: None,
            })
            .collect())
    }

    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["install", "apt"];
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["remove", "apt"];
        if self.cfg.native.autoremove {
            args.push("--recursive");
        }
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["upgrade", "apt"];
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn desktop_files(&self) -> HashMap<String, Vec<std::path::PathBuf>> {
        let mut map: HashMap<String, Vec<std::path::PathBuf>> = HashMap::new();
        let Ok(dir) = std::fs::read_dir("/var/lib/dpkg/info") else { return map };
        for e in dir.flatten() {
            let fname = e.file_name().to_string_lossy().into_owned();
            let Some(pkg) = fname.strip_suffix(".list") else { continue };
            let pkg = pkg.split(':').next().unwrap_or(pkg).to_string();
            let Ok(text) = std::fs::read_to_string(e.path()) else { continue };
            for f in text.lines() {
                if f.starts_with("/usr/share/applications/") && f.ends_with(".desktop") {
                    map.entry(pkg.clone()).or_default().push(f.into());
                }
            }
        }
        map
    }
}

#[cfg(test)]
mod state_tests {
    #[test]
    fn dpkg_states_combine_multiarch_and_skip_removed() {
        let out = "ii \tlibc6\t2.41-12\tamd64\n\
                   ii \tlibc6\t2.41-12\ti386\n\
                   rc \told-thing\t1.0\tamd64\n\
                   hi \theld\t3.0\tall\n\
                   ii \tnano\t8.4-1\tamd64\n";
        let m = super::dpkg_states(out);
        assert_eq!(m["libc6"], "2.41-12:amd64 2.41-12:i386");
        assert_eq!(m["nano"], "8.4-1:amd64");
        assert_eq!(m["held"], "3.0:all");
        assert!(!m.contains_key("old-thing"), "config-files only is not installed");
        // Order of dpkg's output must not matter.
        let swapped = "ii \tlibc6\t2.41-12\ti386\nii \tlibc6\t2.41-12\tamd64\n";
        assert_eq!(super::dpkg_states(swapped)["libc6"], m["libc6"]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn upgradable() {
        let out = "Listing...\nfirefox/jammy-updates,jammy-security 120.0+build2-0ubuntu0.22.04.1 amd64 [upgradable from: 119.0+build2-0ubuntu0.22.04.1]\n";
        let v = parse_upgradable(out);
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].0, "firefox");
        assert_eq!(v[0].1, "jammy-updates");
        assert_eq!(v[0].2, "120.0+build2-0ubuntu0.22.04.1");
        assert_eq!(v[0].3, "119.0+build2-0ubuntu0.22.04.1");
    }

    #[test]
    fn policy() {
        let out = "vim:\n  Installed: (none)\n  Candidate: 2:9.0-1\n  Version table:\n";
        let m = parse_policy(out);
        assert_eq!(m["vim"], (None, Some("2:9.0-1".into())));
    }

    #[test]
    fn dpkg() {
        let m = parse_dpkg_query("bash\t5.2-1\tii \t1800\tGNU Bourne Again SHell\nfoo\t1\trc \t1\tx\n");
        assert_eq!(m.len(), 1);
        assert_eq!(m["bash"].size_kib, Some(1800));
    }

    #[test]
    fn show() {
        let f = parse_show("Package: vim\nVersion: 2:9\nDescription: Vi IMproved\n Long text\n .\n More\n\nPackage: other\n");
        assert_eq!(f["Description"], "Vi IMproved\nLong text\n\nMore");
    }
}
