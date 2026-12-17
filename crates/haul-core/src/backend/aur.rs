//! Arch User Repository: RPC for search/info/updates, paru for building.

use super::pacman::Pacman;
use super::{Backend, check_names, score, terms};
use crate::config::Config;
use crate::exec;
use crate::http;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::reboot;
use crate::util::format_date;
use crate::vercmp::vercmp;
use anyhow::{Result, bail};
use serde::Deserialize;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;

const RPC: &str = "https://aur.archlinux.org/rpc/v5";
/// Installed shim that lets paru elevate through our polkit policy.
pub const SUDO_SHIM: &str = "/usr/lib/haul/haul-sudo";

#[derive(Debug, Deserialize)]
struct RpcResponse {
    #[serde(default)]
    results: Vec<AurPkg>,
    #[serde(default)]
    error: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct AurPkg {
    pub name: String,
    pub package_base: String,
    pub version: String,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default, rename = "URL")]
    pub url: Option<String>,
    #[serde(default)]
    pub num_votes: u64,
    #[serde(default)]
    pub popularity: f64,
    #[serde(default)]
    pub out_of_date: Option<i64>,
    #[serde(default)]
    pub maintainer: Option<String>,
    #[serde(default)]
    pub last_modified: Option<i64>,
    #[serde(default)]
    pub first_submitted: Option<i64>,
    #[serde(default)]
    pub license: Vec<String>,
    #[serde(default)]
    pub depends: Vec<String>,
    #[serde(default)]
    pub make_depends: Vec<String>,
    #[serde(default)]
    pub opt_depends: Vec<String>,
}

pub struct Aur {
    cfg: Config,
    pacman: Arc<Pacman>,
}

impl Aur {
    pub fn new(cfg: &Config, pacman: Arc<Pacman>) -> Self {
        Aur { cfg: cfg.clone(), pacman }
    }

    pub fn paru_available() -> bool {
        exec::has("paru")
    }

    fn rpc(url: &str) -> Result<Vec<AurPkg>> {
        let r: RpcResponse = http::get_json(url)?;
        if let Some(e) = r.error {
            bail!("AUR: {e}");
        }
        Ok(r.results)
    }

    pub fn info(names: &[String]) -> Result<Vec<AurPkg>> {
        let mut out = Vec::new();
        for chunk in names.chunks(150) {
            let q: Vec<String> = chunk.iter().map(|n| format!("arg[]={}", http::encode(n))).collect();
            out.extend(Self::rpc(&format!("{RPC}/info?{}", q.join("&")))?);
        }
        Ok(out)
    }

    /// Raw PKGBUILD text for review.
    pub fn pkgbuild(pkgbase: &str) -> Result<String> {
        http::get_text(&format!("https://aur.archlinux.org/cgit/aur.git/plain/PKGBUILD?h={}", http::encode(pkgbase)))
    }

    fn to_package(&self, a: &AurPkg) -> Package {
        let mut p = Package::new(Source::Aur, &a.name);
        p.summary = a.description.clone().unwrap_or_default();
        p.description = p.summary.clone();
        p.version = a.version.clone();
        p.installed_version = self.pacman.local(&a.name).map(|l| l.version);
        p.origin = "AUR".into();
        p.homepage = a.url.clone();
        p.license = (!a.license.is_empty()).then(|| a.license.join(", "));
        p.icon = Icon::Themed(a.name.clone());
        p.extra.push(("Votes".into(), a.num_votes.to_string()));
        p.extra.push(("Popularity".into(), format!("{:.2}", a.popularity)));
        p.extra.push(("Maintainer".into(), a.maintainer.clone().unwrap_or_else(|| "orphaned".into())));
        if let Some(ts) = a.out_of_date {
            p.extra.push(("Flagged out of date".into(), format_date(ts)));
        }
        if let Some(ts) = a.last_modified {
            p.extra.push(("Last updated".into(), format_date(ts)));
        }
        if a.package_base != a.name {
            p.extra.push(("Package base".into(), a.package_base.clone()));
        }
        if !a.depends.is_empty() {
            p.extra.push(("Depends on".into(), a.depends.join(", ")));
        }
        if !a.make_depends.is_empty() {
            p.extra.push(("Build depends".into(), a.make_depends.join(", ")));
        }
        p.extra.push(("AUR page".into(), format!("https://aur.archlinux.org/packages/{}", a.name)));
        p
    }

    /// paru, set up to elevate through Haul. Inside an operation the shim
    /// uses the operation's root session, so the many pacman calls paru
    /// makes share the one password prompt.
    fn paru(&self, sink: Sink) -> Result<Command> {
        if !Self::paru_available() {
            bail!("paru is not installed. Install it to build packages from the AUR.");
        }
        let mut cmd = Command::new("paru");
        let shim = self.cfg.aur.sudo_program == "pkexec" && Path::new(SUDO_SHIM).exists();
        let sudo = if shim {
            if let Some(session) = exec::session_env(sink)? {
                cmd.env("HAUL_SESSION", session);
            }
            SUDO_SHIM
        } else {
            self.cfg.aur.sudo_program.as_str()
        };
        cmd.args(["--noconfirm", "--skipreview", "--color", "never", "--sudo", sudo]);
        if shim {
            // The shim elevates pacman only. A chroot build (`Chroot` in
            // paru.conf) also needs arch-nspawn, mkarchroot and
            // makechrootpkg's own sudo as root, so it cannot run here;
            // build on the host instead.
            cmd.arg("--nochroot");
        }
        cmd.args(&self.cfg.aur.paru_flags);
        Ok(cmd)
    }

    fn devel_updates(&self) -> Result<Vec<(String, String, String)>> {
        let (_, out) = exec::capture_status("paru", &["-Qua", "--devel", "--color", "never"])?;
        Ok(out
            .lines()
            .filter_map(|l| {
                // "name old -> new"
                let mut it = l.split_whitespace();
                let (name, old, arrow, new) = (it.next()?, it.next()?, it.next()?, it.next()?);
                (arrow == "->").then(|| (name.to_string(), old.to_string(), new.to_string()))
            })
            .collect())
    }
}

impl Backend for Aur {
    fn source(&self) -> Source {
        Source::Aur
    }

    fn tool(&self) -> &'static str {
        "paru"
    }

    // AUR packages are pacman packages once installed.
    fn state_paths(&self) -> Vec<std::path::PathBuf> {
        self.pacman.state_paths()
    }

    fn installed_states(&self) -> Option<std::collections::HashMap<String, String>> {
        self.pacman.installed_states()
    }

    fn search(&self, query: &str, limit: usize) -> Result<Vec<Package>> {
        let t = terms(query);
        // The RPC accepts one keyword; use the longest and filter locally.
        let Some(key) = t.iter().max_by_key(|s| s.len()) else { return Ok(vec![]) };
        if key.len() < 2 {
            return Ok(vec![]);
        }
        let results = Self::rpc(&format!("{RPC}/search/{}?by=name-desc", http::encode(key)))?;
        let mut hits: Vec<(u32, AurPkg)> = results
            .into_iter()
            .filter_map(|a| {
                let s = score(&t, &a.name, a.description.as_deref().unwrap_or(""))?;
                // Popularity breaks ties between equally relevant packages.
                Some((s * 10 + (a.popularity.min(100.0) as u32), a))
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0));
        Ok(hits.into_iter().take(limit).map(|(_, a)| self.to_package(&a)).collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let mut out: Vec<Package> = self
            .pacman
            .foreign()?
            .iter()
            .map(|l| {
                let mut p = self.pacman.to_package(l, Some(l));
                p.source = Source::Aur;
                p.origin = "AUR".into();
                p
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn details(&self, id: &str) -> Result<Package> {
        match Self::info(&[id.to_string()])?.first() {
            Some(a) => Ok(self.to_package(a)),
            None => {
                // Installed but no longer in the AUR.
                let l = self.pacman.local(id).ok_or_else(|| anyhow::anyhow!("{id} not found in the AUR"))?;
                let mut p = self.pacman.to_package(&l, Some(&l));
                p.source = Source::Aur;
                p.origin = "local".into();
                Ok(p)
            }
        }
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        sink(Event::Status { text: "Checking the AUR".into(), fraction: None });
        let foreign = self.pacman.foreign()?;
        let names: Vec<String> = foreign.iter().map(|p| p.name.clone()).collect();
        let remote = Self::info(&names)?;
        let mut ups: Vec<Update> = remote
            .iter()
            .filter_map(|r| {
                let l = foreign.iter().find(|l| l.name == r.name)?;
                vercmp(&r.version, &l.version).is_gt().then(|| Update {
                    source: Source::Aur,
                    id: r.name.clone(),
                    name: r.name.clone(),
                    current_version: l.version.clone(),
                    new_version: r.version.clone(),
                    origin: "AUR".into(),
                    download_size: None,
                    icon: Icon::Themed(r.name.clone()),
                    needs_reboot: reboot::is_reboot_package(&self.cfg, &r.name),
                    state_key: String::new(),
                    installed_state: None,
                    held_back: None,
                })
            })
            .collect();
        if self.cfg.updates.check_aur_devel && Self::paru_available() {
            sink(Event::Status { text: "Checking development packages".into(), fraction: None });
            for (name, old, new) in self.devel_updates().unwrap_or_default() {
                if !ups.iter().any(|u| u.id == name) {
                    ups.push(Update {
                        source: Source::Aur,
                        icon: Icon::Themed(name.clone()),
                        needs_reboot: reboot::is_reboot_package(&self.cfg, &name),
                        state_key: String::new(),
                        installed_state: None,
                        held_back: None,
                        id: name.clone(),
                        name,
                        current_version: old,
                        new_version: new,
                        origin: "AUR (devel)".into(),
                        download_size: None,
                    });
                }
            }
        }
        ups.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(ups)
    }

    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut cmd = self.paru(sink)?;
        cmd.args(["-S", "--aur", "--needed"]).args(ids);
        exec::stream(cmd, sink)
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        // Removal is plain pacman.
        crate::backend::Backend::remove(self.pacman.as_ref(), ids, sink)
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut cmd = self.paru(sink)?;
        if ids.is_empty() {
            cmd.arg("-Sua");
            if self.cfg.updates.check_aur_devel {
                cmd.arg("--devel");
            }
        } else {
            cmd.args(["-S", "--aur"]).args(ids);
        }
        exec::stream(cmd, sink)
    }
}
