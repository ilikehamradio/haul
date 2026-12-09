//! zypper backend (openSUSE Leap / Tumbleweed, SLE).

use super::dnf::{parse_key_values, rpm_installed, rpm_to_package};
use super::{Backend, check_names, score, terms};
use crate::config::Config;
use crate::exec;
use crate::model::{Event, Icon, Package, Sink, Source, Update};
use crate::reboot;
use anyhow::{Result, bail};
use quick_xml::Reader;
use quick_xml::events::Event as X;
use std::collections::HashMap;

pub struct Zypper {
    cfg: Config,
}

impl Zypper {
    pub fn new(cfg: &Config) -> Self {
        Zypper { cfg: cfg.clone() }
    }

    pub fn is_supported() -> bool {
        exec::has("zypper") && exec::has("rpm")
    }
}

/// Collect the attributes of every `<tag ...>` element.
fn xml_elements(xml: &str, tag: &[u8]) -> Vec<HashMap<String, String>> {
    let mut r = Reader::from_str(xml);
    let mut out = Vec::new();
    loop {
        match r.read_event() {
            Ok(X::Start(e)) | Ok(X::Empty(e)) if e.local_name().as_ref().as_bytes() == tag => {
                out.push(
                    e.attributes()
                        .flatten()
                        .map(|a| {
                            (
                                a.key.as_ref().to_string(),
                                a.normalized_value(quick_xml::XmlVersion::default()).map(|v| v.into_owned()).unwrap_or_default(),
                            )
                        })
                        .collect(),
                );
            }
            Ok(X::Eof) | Err(_) => break,
            _ => {}
        }
    }
    out
}

impl Backend for Zypper {
    fn desktop_files(&self) -> HashMap<String, Vec<std::path::PathBuf>> {
        super::dnf::rpm_desktop_files()
    }

    fn source(&self) -> Source {
        Source::Native
    }

    fn tool(&self) -> &'static str {
        "zypper"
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
        let mut args = vec!["-q", "--xmlout", "search", "-s", "-t", "package"];
        args.extend(t.iter().map(String::as_str));
        let (_, out) = exec::capture_status("zypper", &args)?;
        let installed = rpm_installed().unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        let mut hits: Vec<(u32, Package)> = xml_elements(&out, b"solvable")
            .into_iter()
            .filter(|a| a.get("kind").is_none_or(|k| k == "package"))
            .filter_map(|a| {
                let name = a.get("name")?.clone();
                if !seen.insert(name.clone()) {
                    return None;
                }
                let summary = a.get("summary").cloned().unwrap_or_default();
                let sc = score(&t, &name, &summary)?;
                let mut p = Package::new(Source::Native, &name);
                p.summary = summary;
                p.version = a.get("edition").cloned().unwrap_or_default();
                p.origin = a.get("repository").cloned().unwrap_or_default();
                p.installed_version = installed.get(&name).map(|r| r.evr.clone());
                p.icon = Icon::Themed(name);
                Some((sc, p))
            })
            .collect();
        hits.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.name.cmp(&b.1.name)));
        Ok(hits.into_iter().take(limit).map(|(_, p)| p).collect())
    }

    fn installed(&self) -> Result<Vec<Package>> {
        let mut v: Vec<Package> = rpm_installed()?.values().map(rpm_to_package).collect();
        v.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(v)
    }

    fn details(&self, id: &str) -> Result<Package> {
        check_names(&[id.to_string()])?;
        let (_, out) = exec::capture_status("zypper", &["-q", "info", id])?;
        let f = parse_key_values(&out);
        if !f.contains_key("Name") {
            bail!("package {id} not found");
        }
        let installed = rpm_installed().unwrap_or_default();
        let mut p = Package::new(Source::Native, id);
        p.summary = f.get("Summary").cloned().unwrap_or_default();
        p.description = f.get("Description").cloned().unwrap_or_else(|| p.summary.clone());
        p.version = f.get("Version").cloned().unwrap_or_default();
        p.installed_version = installed.get(id).map(|r| r.evr.clone());
        p.origin = f.get("Repository").cloned().unwrap_or_default();
        p.license = f.get("License").cloned();
        p.icon = Icon::Themed(id.to_string());
        if let Some(s) = f.get("Installed Size") {
            p.extra.push(("Installed size".into(), s.clone()));
        }
        Ok(p)
    }

    fn check_updates(&self, sink: Sink) -> Result<Vec<Update>> {
        sink(Event::Status { text: "Refreshing repositories".into(), fraction: None });
        if let Err(e) = exec::privileged(&["refresh", "zypper"], sink) {
            sink(Event::Log(format!("Could not refresh repositories: {e:#}")));
        }
        let mut args = vec!["-q", "--xmlout", "list-updates", "-t", "package"];
        if self.cfg.updates.zypper_dist_upgrade {
            args.push("--dup");
        }
        let (_, out) = exec::capture_status("zypper", &args)?;
        let installed = rpm_installed().unwrap_or_default();
        Ok(xml_elements(&out, b"update")
            .into_iter()
            .filter(|a| a.get("kind").is_none_or(|k| k == "package"))
            .filter_map(|a| {
                let name = a.get("name")?.clone();
                Some(Update {
                    source: Source::Native,
                    current_version: installed.get(&name).map(|r| r.evr.clone()).unwrap_or_default(),
                    new_version: a.get("edition").cloned().unwrap_or_default(),
                    origin: String::new(),
                    download_size: None,
                    icon: Icon::Themed(name.clone()),
                    needs_reboot: reboot::is_reboot_package(&self.cfg, &name),
                    state_key: String::new(),
                    installed_state: None,
                    held_back: None,
                    id: name.clone(),
                    name,
                })
            })
            .collect())
    }

    fn install(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["install", "zypper"];
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn remove(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["remove", "zypper"];
        if self.cfg.native.autoremove {
            args.push("--recursive");
        }
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }

    fn update(&self, ids: &[String], sink: Sink) -> Result<()> {
        check_names(ids)?;
        let mut args = vec!["upgrade", "zypper"];
        if self.cfg.updates.zypper_dist_upgrade && ids.is_empty() {
            args.push("--dup");
        }
        args.extend(ids.iter().map(String::as_str));
        exec::privileged(&args, sink)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn xml() {
        let x = r#"<stream><update-status><update-list><update kind="package" name="vim" edition="9.1-1.1" arch="x86_64"><summary>x</summary></update></update-list></update-status></stream>"#;
        let v = super::xml_elements(x, b"update");
        assert_eq!(v[0]["name"], "vim");
        assert_eq!(v[0]["edition"], "9.1-1.1");
    }
}
