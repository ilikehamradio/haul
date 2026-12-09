//! Flatpak backend (CLI + AppStream catalog).

use super::{Backend, check_names, terms};
use crate::appstream::{Component, SharedCatalog};
use crate::config::{Config, FlatpakScope};
use crate::exec;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use anyhow::{Result, bail};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct InstalledRef {
    pub id: String,
    pub name: String,
    pub version: String,
    pub branch: String,
    pub origin: String,
    /// "system" or "user"
    pub installation: String,
    pub size: Option<u64>,
}

pub struct Flatpak {
    cfg: Config,
    catalog: SharedCatalog,
}

impl Flatpak {
    pub fn new(cfg: &Config, catalog: SharedCatalog) -> Self {
        Flatpak { cfg: cfg.clone(), catalog }
    }

    pub fn is_supported() -> bool {
        exec::has("flatpak")
    }

    pub fn list(apps: bool) -> Result<Vec<InstalledRef>> {
        let kind = if apps { "--app" } else { "--runtime" };
        let out = exec::capture(
            "flatpak",
            &["list", kind, "--columns=application,name,version,branch,origin,installation,size"],
            &[0],
        )?;
        Ok(out
            .lines()
            .filter_map(|l| {
                let c: Vec<&str> = l.split('\t').collect();
                (c.len() >= 6).then(|| InstalledRef {
                    id: c[0].to_string(),
                    name: c[1].to_string(),
                    version: c[2].to_string(),
                    branch: c[3].to_string(),
                    origin: c[4].to_string(),
                    installation: c[5].to_string(),
                    size: c.get(6).and_then(|s| parse_size(s)),
                })
            })
            .collect())
    }

    pub fn remotes() -> Vec<String> {
        exec::capture("flatpak", &["remotes", "--columns=name"], &[0])
            .map(|o| o.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect())
            .unwrap_or_default()
    }

    fn installed_ref(&self, id: &str) -> Option<InstalledRef> {
        Self::list(true).ok()?.into_iter().find(|r| r.id == id)
    }

    fn from_component(&self, c: &Component, inst: Option<&InstalledRef>) -> Package {
        let id = c.flatpak_id.clone().unwrap_or_else(|| c.id.clone());
        let mut p = Package::new(Source::Flatpak, id);
        p.name = c.name.clone();
        p.summary = c.summary.clone();
        p.description = c.description.clone();
        p.version = c.version.clone().unwrap_or_default();
        p.origin = c.origin.clone();
        p.icon = c.icon.clone();
        p.homepage = c.homepage.clone();
        p.license = c.license.clone();
        p.developer = c.developer.clone();
        p.categories = c.categories.clone();
        p.screenshots = c.screenshots.clone();
        p.appstream_id = Some(c.id.clone());
        p.is_app = c.is_app();
        if c.verified {
            p.extra.push(("Verified".into(), "Verified by Flathub".into()));
        }
        if let Some(i) = inst {
            apply_installed(&mut p, i);
        }
        p
    }

    fn scope_flag(installation: &str) -> &'static str {
        if installation == "user" { "--user" } else { "--system" }
    }

    fn ensure_remote(&self) -> Result<()> {
        if Self::remotes().is_empty() {
            bail!(
                "No Flatpak remotes are configured. Add Flathub with:\n  flatpak remote-add --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo"
            );
        }
        Ok(())
    }
}

fn apply_installed(p: &mut Package, i: &InstalledRef) {
    p.installed_version = Some(if i.version.is_empty() { i.branch.clone() } else { i.version.clone() });
    p.installed_size = i.size;
    p.origin = i.origin.clone();
    p.extra.push(("Installation".into(), i.installation.clone()));
    p.extra.push(("Branch".into(), i.branch.clone()));
}

/// "539.3 MB" / "1.4 kB" (decimal units, possibly with a non-breaking space).
fn parse_size(s: &str) -> Option<u64> {
    let s = s.replace('\u{a0}', " ");
    let mut it = s.split_whitespace();
    let n: f64 = it.next()?.parse().ok()?;
    let mult = match it.next().unwrap_or("B") {
        "bytes" | "B" => 1.0,
        "kB" | "KB" => 1e3,
        "MB" => 1e6,
        "GB" => 1e9,
        "TB" => 1e12,
        _ => return None,
    };
    Some((n * mult) as u64)
}

impl Backend for Flatpak {
    fn source(&self) -> Source {
        Source::Flatpak
    }

    fn tool(&self) -> &'static str {
        "flatpak"
    }

    fn state_paths(&self) -> Vec<std::path::PathBuf> {
        // flatpak touches `.changed` in an installation after every change.
        let mut v = vec![std::path::PathBuf::from("/var/lib/flatpak/.changed")];
        if let Some(d) = dirs::data_dir() {
            v.push(d.join("flatpak/.changed"));
        }
        v
    }

    fn installed_states(&self) -> Option<std::collections::HashMap<String, String>> {
        // Keyed like the updates' state_key: installation/id/branch -> active commit.
        let out = exec::capture("flatpak", &["list", "--columns=application,branch,installation,active"], &[0]).ok()?;
        Some(parse_states(&out))
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let cat = self.catalog.read().unwrap().clone();
        let installed = Self::list(true).unwrap_or_default();
        let t = terms(query);
        let mut hits: Vec<(u32, &Component)> =
            cat.search(&t).into_iter().filter(|(_, c)| c.source == Source::Flatpak).collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        let mut seen = std::collections::HashSet::new();
        Ok(hits
            .into_iter()
            .filter(|(_, c)| seen.insert(c.flatpak_id.clone().unwrap_or_else(|| c.id.clone())))
            .take(limit)
            .map(|(_, c)| {
                let fid = c.flatpak_id.as_deref().unwrap_or(&c.id);
                self.from_component(c, installed.iter().find(|i| i.id == fid))
            })
            .collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let cat = self.catalog.read().unwrap().clone();
        let mut out: Vec<Package> = Self::list(true)?
            .iter()
            .map(|i| match cat.for_flatpak(&i.id) {
                Some(c) => self.from_component(c, Some(i)),
                None => {
                    let mut p = Package::new(Source::Flatpak, &i.id);
                    p.name = if i.name.is_empty() { i.id.clone() } else { i.name.clone() };
                    p.version = i.version.clone();
                    p.icon = Icon::Themed(i.id.clone());
                    p.is_app = true;
                    apply_installed(&mut p, i);
                    p
                }
            })
            .collect();
        out.sort_by_key(|p| p.name.to_lowercase());
        Ok(out)
    }

    fn details(&self, id: &str) -> Result<Package> {
        let cat = self.catalog.read().unwrap().clone();
        let inst = self.installed_ref(id);
        if let Some(c) = cat.for_flatpak(id).or_else(|| cat.get(id, Source::Flatpak)) {
            return Ok(self.from_component(c, inst.as_ref()));
        }
        let Some(i) = inst else { bail!("flatpak {id} not found") };
        let mut p = Package::new(Source::Flatpak, id);
        p.name = i.name.clone();
        p.version = i.version.clone();
        p.icon = Icon::Themed(id.to_string());
        p.is_app = true;
        apply_installed(&mut p, &i);
        Ok(p)
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        sink(Event::Status { text: "Checking Flatpak updates".into(), fraction: None });
        let cat = self.catalog.read().unwrap().clone();
        let mut installed = Self::list(true).unwrap_or_default();
        installed.extend(Self::list(false).unwrap_or_default());
        let installations: Vec<&str> = {
            let mut v: Vec<&str> = installed.iter().map(|i| i.installation.as_str()).collect();
            v.sort();
            v.dedup();
            v
        };
        let mut ups = Vec::new();
        for inst in installations {
            let flag = match inst {
                "system" => "--system",
                "user" => "--user",
                _ => continue,
            };
            let (code, out) = exec::capture_status(
                "flatpak",
                &["remote-ls", "--updates", flag, "--columns=application,version,branch,origin,name"],
            )?;
            if code != 0 {
                log::warn!("flatpak remote-ls --updates {flag} failed");
                continue;
            }
            for l in out.lines() {
                let c: Vec<&str> = l.split('\t').collect();
                if c.len() < 4 {
                    continue;
                }
                let (id, version, branch, origin) = (c[0], c[1], c[2], c[3]);
                let cur = installed.iter().find(|i| i.id == id && i.branch == branch);
                let comp = cat.for_flatpak(id);
                // Runtimes have generic names ("i386", "Mesa"): show their ref instead.
                let name = comp.map(|c| c.name.clone()).unwrap_or_else(|| format!("{id} ({branch})"));
                let cur_ver = cur.map(|i| if i.version.is_empty() { i.branch.clone() } else { i.version.clone() });
                let new_ver = if version.is_empty() { branch.to_string() } else { version.to_string() };
                let new_ver =
                    if cur_ver.as_deref() == Some(new_ver.as_str()) { format!("{new_ver} (new build)") } else { new_ver };
                ups.push(Update {
                    source: Source::Flatpak,
                    id: id.to_string(),
                    name,
                    current_version: cur_ver.unwrap_or_else(|| "not installed".into()),
                    new_version: new_ver,
                    origin: origin.to_string(),
                    download_size: None,
                    icon: comp.map(|c| c.icon.clone()).unwrap_or(Icon::Themed(id.to_string())),
                    needs_reboot: false,
                    state_key: format!("{inst}/{id}/{branch}"),
                    installed_state: None,
                    held_back: None,
                });
            }
        }
        Ok(ups)
    }

    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        self.ensure_remote()?;
        // ids are "remote::appid" or plain app ids (default remote).
        for id in ids {
            let (remote, app) = match id.split_once("::") {
                Some((r, a)) => (r.to_string(), a.to_string()),
                None => (self.cfg.flatpak.default_remote.clone(), id.clone()),
            };
            let scope = match self.cfg.flatpak.default_scope {
                FlatpakScope::System => "--system",
                FlatpakScope::User => "--user",
            };
            let mut cmd = Command::new("flatpak");
            cmd.args(["install", "-y", "--noninteractive", scope, &remote, &app]);
            exec::stream(cmd, sink)?;
        }
        Ok(())
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let installed = Self::list(true)?;
        for id in ids {
            let scope = installed.iter().find(|i| &i.id == id).map(|i| Self::scope_flag(&i.installation));
            let mut cmd = Command::new("flatpak");
            cmd.args(["uninstall", "-y", "--noninteractive"]);
            if let Some(s) = scope {
                cmd.arg(s);
            }
            cmd.arg(id);
            exec::stream(cmd, sink)?;
        }
        if self.cfg.updates.flatpak_remove_unused {
            let mut cmd = Command::new("flatpak");
            cmd.args(["uninstall", "--unused", "-y", "--noninteractive"]);
            let _ = exec::stream(cmd, sink);
        }
        Ok(())
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut all = Self::list(true).unwrap_or_default();
        all.extend(Self::list(false).unwrap_or_default());
        for scope in ["system", "user"] {
            if !all.iter().any(|i| i.installation == scope) {
                continue;
            }
            // Only pass the ids that live in this installation.
            let sel: Vec<&String> = ids
                .iter()
                .filter(|id| all.iter().any(|i| &i.id == *id && i.installation == scope))
                .collect();
            if !ids.is_empty() && sel.is_empty() {
                continue;
            }
            let mut cmd = Command::new("flatpak");
            cmd.args(["update", "-y", "--noninteractive", Self::scope_flag(scope)]).args(sel);
            exec::stream(cmd, sink)?;
        }
        if self.cfg.updates.flatpak_remove_unused {
            let mut cmd = Command::new("flatpak");
            cmd.args(["uninstall", "--unused", "-y", "--noninteractive"]);
            let _ = exec::stream(cmd, sink);
        }
        Ok(())
    }
}

/// `flatpak list --columns=application,branch,installation,active` ->
/// "installation/id/branch" -> active commit (the key updates carry).
fn parse_states(out: &str) -> std::collections::HashMap<String, String> {
    out.lines()
        .filter_map(|l| {
            let c: Vec<&str> = l.split('\t').map(str::trim).collect();
            (c.len() >= 4 && !c[0].is_empty() && !c[3].is_empty()).then(|| (format!("{}/{}/{}", c[2], c[0], c[1]), c[3].to_string()))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn states_are_keyed_per_installation_and_branch() {
        // Real output shape (flatpak 1.18), including one ref in two branches
        // and the same app installed per-user and system-wide.
        let out = "org.winehq.Wine.gecko\tstable-25.08\tsystem\tf417a9543c7f\n\
                   org.winehq.Wine.gecko\tstable-26.08\tsystem\t876d43e4ad32\n\
                   com.github.tchx84.Flatseal\tstable\tuser\tef9fe38e9cb9\n\
                   com.github.tchx84.Flatseal\tstable\tsystem\t0123456789ab\n\
                   broken-line\n";
        let m = super::parse_states(out);
        assert_eq!(m.len(), 4);
        assert_eq!(m["system/org.winehq.Wine.gecko/stable-25.08"], "f417a9543c7f");
        assert_eq!(m["system/org.winehq.Wine.gecko/stable-26.08"], "876d43e4ad32");
        assert_eq!(m["user/com.github.tchx84.Flatseal/stable"], "ef9fe38e9cb9");
        assert_eq!(m["system/com.github.tchx84.Flatseal/stable"], "0123456789ab");
    }

    #[test]
    fn sizes() {
        assert_eq!(super::parse_size("539.3\u{a0}MB"), Some(539_300_000));
        assert_eq!(super::parse_size("1.4 kB"), Some(1400));
    }
}
