//! dnf / rpm backend (Fedora, RHEL, Alma, Rocky, Nobara, ...). Works with
//! both dnf4 and dnf5 output.

use super::{Backend, check_names, score, terms};
use crate::config::Config;
use crate::exec;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::reboot;
use anyhow::{Result, bail};
use std::collections::HashMap;

#[derive(Debug, Clone, Default)]
pub struct RpmPkg {
    pub name: String,
    pub evr: String,
    pub size: Option<u64>,
    pub summary: String,
    pub url: String,
    pub license: String,
}

/// Installed packages from the rpm database (shared with zypper).
/// Package -> every installed EVR.arch, sorted and joined: several kernels
/// (or multilib i686 + x86_64 copies) are installed side by side, and
/// `rpm -qa` order is not something to rely on.
pub fn rpm_states() -> Option<HashMap<String, String>> {
    let out = exec::capture("rpm", &["-qa", "--qf", "%{NAME}\t%{EPOCH}:%{VERSION}-%{RELEASE}.%{ARCH}\n"], &[0]).ok()?;
    Some(parse_rpm_states(&out))
}

fn parse_rpm_states(out: &str) -> HashMap<String, String> {
    let mut m: HashMap<String, Vec<String>> = HashMap::new();
    for l in out.lines() {
        let Some((name, evra)) = l.split_once('\t') else { continue };
        if name.is_empty() || name == "gpg-pubkey" {
            continue;
        }
        m.entry(name.to_string()).or_default().push(evra.replace("(none):", "0:"));
    }
    m.into_iter()
        .map(|(k, mut v)| {
            v.sort();
            (k, v.join(" "))
        })
        .collect()
}

/// The rpm database files (their location differs between distributions
/// and rpm versions); written whenever packages change.
pub fn rpmdb_paths() -> Vec<std::path::PathBuf> {
    ["/usr/lib/sysimage/rpm", "/var/lib/rpm"]
        .iter()
        .flat_map(|d| ["rpmdb.sqlite", "Packages", "Packages.db"].map(|f| std::path::Path::new(d).join(f)))
        .collect()
}

pub fn rpm_installed() -> Result<HashMap<String, RpmPkg>> {
    let out = exec::capture(
        "rpm",
        &["-qa", "--qf", "%{NAME}\t%{EPOCH}\t%{VERSION}-%{RELEASE}\t%{SIZE}\t%{SUMMARY}\t%{URL}\t%{LICENSE}\n"],
        &[0],
    )?;
    Ok(parse_rpm_qa(&out))
}

fn parse_rpm_qa(out: &str) -> HashMap<String, RpmPkg> {
    out.lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').collect();
            if c.len() < 7 || c[0].starts_with("gpg-pubkey") {
                return None;
            }
            let evr = if c[1] == "(none)" || c[1] == "0" { c[2].to_string() } else { format!("{}:{}", c[1], c[2]) };
            Some((
                c[0].to_string(),
                RpmPkg {
                    name: c[0].to_string(),
                    evr,
                    size: c[3].parse().ok(),
                    summary: c[4].to_string(),
                    url: c[5].to_string(),
                    license: c[6].to_string(),
                },
            ))
        })
        .collect()
}

pub fn rpm_to_package(r: &RpmPkg) -> Package {
    let mut p = Package::new(Source::Native, &r.name);
    p.summary = r.summary.clone();
    p.description = r.summary.clone();
    p.version = r.evr.clone();
    p.installed_version = Some(r.evr.clone());
    p.installed_size = r.size;
    p.homepage = (!r.url.is_empty() && r.url != "(none)").then(|| r.url.clone());
    p.license = (!r.license.is_empty()).then(|| r.license.clone());
    p.icon = Icon::Themed(r.name.clone());
    p
}

/// Parse `Key : Value` blocks (dnf info, zypper info). Continuation lines
/// (starting with whitespace + ':' or plain indentation) extend the last key.
pub fn parse_key_values(out: &str) -> HashMap<String, String> {
    let mut map: HashMap<String, String> = HashMap::new();
    let mut last: Option<String> = None;
    for line in out.lines() {
        if line.trim().is_empty() {
            if map.contains_key("Name") && last.as_deref() != Some("Description") {
                break;
            }
            continue;
        }
        if let Some((k, v)) = line.split_once(" : ").or_else(|| line.split_once(": ")) {
            let k = k.trim();
            if k.is_empty() {
                if let Some(l) = &last {
                    let e = map.entry(l.clone()).or_default();
                    e.push('\n');
                    e.push_str(v.trim());
                }
                continue;
            }
            if map.contains_key(k) && k == "Name" {
                break; // second record
            }
            last = Some(k.to_string());
            map.insert(k.to_string(), v.trim().to_string());
        } else if line.starts_with(' ')
            && let Some(l) = &last {
                let e = map.entry(l.clone()).or_default();
                e.push('\n');
                e.push_str(line.trim());
            }
    }
    map
}

pub struct Dnf {
    cfg: Config,
}

impl Dnf {
    pub fn new(cfg: &Config) -> Self {
        Dnf { cfg: cfg.clone() }
    }

    pub fn is_supported() -> bool {
        exec::has("dnf") && exec::has("rpm")
    }

    fn latest_versions(names: &[String]) -> HashMap<String, String> {
        if names.is_empty() {
            return HashMap::new();
        }
        let mut args = vec!["-q", "repoquery", "--latest-limit", "1", "--qf", "%{name}\t%{evr}\n"];
        args.extend(names.iter().map(String::as_str));
        exec::capture("dnf", &args, &[0])
            .map(|o| {
                o.lines()
                    .filter_map(|l| l.split_once('\t').map(|(a, b)| (a.to_string(), b.to_string())))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// `name.arch : summary` (dnf4) or ` name.arch\tsummary` (dnf5).
fn parse_search(out: &str) -> Vec<(String, String)> {
    let mut seen = std::collections::HashSet::new();
    out.lines()
        .filter_map(|l| {
            let l = l.trim();
            if l.starts_with('=') || l.starts_with("Matched") || l.starts_with("Last metadata") || l.is_empty() {
                return None;
            }
            let (na, summary) = l.split_once(" : ").or_else(|| l.split_once('\t'))?;
            let na = na.trim();
            let name = na.rsplit_once('.').map(|(n, _)| n).unwrap_or(na);
            seen.insert(name.to_string()).then(|| (name.to_string(), summary.trim().to_string()))
        })
        .collect()
}

/// `name.arch   version   repo` lines from check-update / check-upgrade.
fn parse_check_update(out: &str) -> Vec<(String, String, String)> {
    let mut v = Vec::new();
    for l in out.lines() {
        if l.starts_with("Obsoleting") || l.starts_with("Security:") {
            break;
        }
        let c: Vec<&str> = l.split_whitespace().collect();
        if c.len() != 3 || !c[0].contains('.') || c[0].starts_with("Last") {
            continue;
        }
        let name = c[0].rsplit_once('.').map(|(n, _)| n).unwrap_or(c[0]);
        if !v.iter().any(|(n, _, _): &(String, String, String)| n == name) {
            v.push((name.to_string(), c[1].to_string(), c[2].to_string()));
        }
    }
    v
}

impl Backend for Dnf {
    fn desktop_files(&self) -> HashMap<String, Vec<std::path::PathBuf>> {
        rpm_desktop_files()
    }

    fn source(&self) -> Source {
        Source::Native
    }

    fn tool(&self) -> &'static str {
        "dnf"
    }

    fn state_paths(&self) -> Vec<std::path::PathBuf> {
        super::dnf::rpmdb_paths()
    }

    fn installed_states(&self) -> Option<HashMap<String, String>> {
        super::dnf::rpm_states()
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let t = terms(query);
        if t.is_empty() {
            return Ok(vec![]);
        }
        let mut args = vec!["-q", "search"];
        args.extend(t.iter().map(String::as_str));
        let (_, out) = exec::capture_status("dnf", &args)?;
        let installed = rpm_installed().unwrap_or_default();
        let mut hits: Vec<(u32, String, String)> = parse_search(&out)
            .into_iter()
            .filter_map(|(n, s)| score(&t, &n, &s).map(|sc| (sc, n, s)))
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
        hits.truncate(limit);
        let names: Vec<String> = hits.iter().map(|h| h.1.clone()).collect();
        let versions = Self::latest_versions(&names);
        Ok(hits
            .into_iter()
            .map(|(_, n, s)| {
                let mut p = Package::new(Source::Native, &n);
                p.summary = s;
                p.installed_version = installed.get(&n).map(|r| r.evr.clone());
                p.version = versions.get(&n).cloned().or(p.installed_version.clone()).unwrap_or_default();
                p.icon = Icon::Themed(n);
                p
            })
            .collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let mut v: Vec<Package> = rpm_installed()?.values().map(rpm_to_package).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    fn details(&self, id: &str) -> Result<Package> {
        check_names(&[id.to_string()])?;
        let (_, out) = exec::capture_status("dnf", &["-q", "info", id])?;
        let f = parse_key_values(&out);
        if f.is_empty() {
            bail!("package {id} not found");
        }
        let installed = rpm_installed().unwrap_or_default();
        let mut p = Package::new(Source::Native, id);
        p.summary = f.get("Summary").cloned().unwrap_or_default();
        p.description = f.get("Description").cloned().unwrap_or_else(|| p.summary.clone());
        let ver = f.get("Version").cloned().unwrap_or_default();
        p.version = match f.get("Release") {
            Some(r) => format!("{ver}-{r}"),
            None => ver,
        };
        p.installed_version = installed.get(id).map(|r| r.evr.clone());
        p.homepage = f.get("URL").cloned();
        p.license = f.get("License").cloned();
        p.origin = f.get("Repository").or_else(|| f.get("From repo")).or_else(|| f.get("Repo")).cloned().unwrap_or_default();
        p.icon = Icon::Themed(id.to_string());
        if let Some(s) = f.get("Size").or_else(|| f.get("Installed size")) {
            p.extra.push(("Size".into(), s.clone()));
        }
        Ok(p)
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        sink(Event::Status { text: "Checking for updates".into(), fraction: None });
        let (code, out) = exec::capture_status("dnf", &["-q", "check-update", "--refresh"])?;
        if code != 0 && code != 100 {
            bail!("dnf check-update failed (exit {code})");
        }
        let installed = rpm_installed().unwrap_or_default();
        Ok(parse_check_update(&out)
            .into_iter()
            .map(|(name, new, repo)| Update {
                source: Source::Native,
                current_version: installed.get(&name).map(|r| r.evr.clone()).unwrap_or_default(),
                icon: Icon::Themed(name.clone()),
                needs_reboot: reboot::is_reboot_package(&self.cfg, &name),
                state_key: String::new(),
                installed_state: None,
                held_back: None,
                id: name.clone(),
                name,
                new_version: new,
                origin: repo,
                download_size: None,
            })
            .collect())
    }

    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["install", "dnf"];
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["remove", "dnf"];
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["upgrade", "dnf"];
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }
}

#[cfg(test)]
mod state_tests {
    #[test]
    fn rpm_states_are_order_independent_and_combine_versions() {
        let a = "kernel-core\t0:6.17.1-300.fc45.x86_64\n\
                 kernel-core\t0:6.16.9-300.fc45.x86_64\n\
                 bash\t(none):5.3.0-2.fc45.x86_64\n\
                 gpg-pubkey\t(none):abc-def.(none)\n\
                 vim-data\t2:9.2.1302-3.fc45.noarch\n";
        let b = "vim-data\t2:9.2.1302-3.fc45.noarch\n\
                 kernel-core\t0:6.16.9-300.fc45.x86_64\n\
                 bash\t(none):5.3.0-2.fc45.x86_64\n\
                 kernel-core\t0:6.17.1-300.fc45.x86_64\n";
        let (ma, mb) = (super::parse_rpm_states(a), super::parse_rpm_states(b));
        assert_eq!(ma, mb);
        assert_eq!(ma["kernel-core"], "0:6.16.9-300.fc45.x86_64 0:6.17.1-300.fc45.x86_64");
        assert_eq!(ma["bash"], "0:5.3.0-2.fc45.x86_64", "no epoch reads as 0");
        assert!(!ma.contains_key("gpg-pubkey"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn search_both_formats() {
        let dnf4 = "======== Name Matched: gimp ========\ngimp.x86_64 : GNU Image Manipulation Program\ngimp.i686 : GNU Image Manipulation Program\n";
        let dnf5 = "Matched fields: name\n gimp.x86_64\tGNU Image Manipulation Program\n";
        assert_eq!(parse_search(dnf4), [("gimp".to_string(), "GNU Image Manipulation Program".to_string())]);
        assert_eq!(parse_search(dnf5), [("gimp".to_string(), "GNU Image Manipulation Program".to_string())]);
    }

    #[test]
    fn check_update() {
        let out = "\nkernel.x86_64          6.6.9-200.fc39        updates\nvim-enhanced.x86_64    2:9.1.000-1.fc39      updates\nObsoleting Packages\nfoo.x86_64 1 updates\n";
        let v = parse_check_update(out);
        assert_eq!(v.len(), 2);
        assert_eq!(v[1], ("vim-enhanced".into(), "2:9.1.000-1.fc39".into(), "updates".into()));
    }

    #[test]
    fn rpm_qa() {
        let m = parse_rpm_qa("bash\t(none)\t5.2-1.fc39\t8000\tThe shell\thttps://x\tGPL\ngpg-pubkey\t(none)\t1-1\t0\tk\t(none)\tpd\n");
        assert_eq!(m.len(), 1);
        assert_eq!(m["bash"].evr, "5.2-1.fc39");
    }

    #[test]
    fn info() {
        let f = parse_key_values("Name         : vim\nVersion      : 9.1\nRelease      : 1\nDescription  : Line one\n             : line two\n");
        assert_eq!(f["Name"], "vim");
        assert_eq!(f["Description"], "Line one\nline two");
    }
}

/// Desktop files owned by installed rpm packages.
pub fn rpm_desktop_files() -> HashMap<String, Vec<std::path::PathBuf>> {
    let files: Vec<String> = std::fs::read_dir("/usr/share/applications")
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path().to_string_lossy().into_owned())
        .filter(|p| p.ends_with(".desktop"))
        .collect();
    let mut map: HashMap<String, Vec<std::path::PathBuf>> = HashMap::new();
    if files.is_empty() {
        return map;
    }
    let mut args = vec!["-qf", "--qf", "%{NAME}\n"];
    args.extend(files.iter().map(String::as_str));
    let Ok((_, out)) = exec::capture_status("rpm", &args) else { return map };
    // One output line per argument, in order ("file ... is not owned" for orphans).
    for (name, file) in out.lines().zip(files.iter()) {
        if !name.contains(' ') {
            map.entry(name.to_string()).or_default().push(file.into());
        }
    }
    map
}
