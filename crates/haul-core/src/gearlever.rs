//! Interoperability with Gear Lever (it.mijorus.gearlever).
//!
//! Haul uses Gear Lever's on-disk layout as its own AppImage format, so both
//! tools see, update and remove the same AppImages:
//!
//! * AppImages live in Gear Lever's folder (default `~/AppImages`) as
//!   `<name>.appimage`, icons in `<folder>/.icons/<name>[.ext]`.
//! * Each has `~/.local/share/applications/<name>.desktop` whose `TryExec`
//!   points at the file; `Exec` is prefixed with `env DESKTOPINTEGRATION=1`
//!   and the entry carries `X-AppImage-Name` / `X-AppImage-Version`.
//! * Per-app settings (update source, default arguments) are kept in
//!   Gear Lever's `gearlever.conf`, in `[app.<md5 of the file path>]` and
//!   `[app.<md5>.update_manager]` sections.

use md5::{Digest, Md5};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

fn home() -> PathBuf {
    dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"))
}

fn flatpak_dir() -> PathBuf {
    home().join(".var/app/it.mijorus.gearlever")
}

/// Location of `gearlever.conf`: the Flatpak's when Gear Lever is installed
/// as a Flatpak (or has been used as one), otherwise `~/.config`.
pub fn conf_path() -> PathBuf {
    let flatpak = flatpak_dir().join("config/gearlever.conf");
    let native = dirs::config_dir().unwrap_or_else(|| home().join(".config")).join("gearlever.conf");
    if flatpak.exists() {
        flatpak
    } else if native.exists() || !flatpak_dir().exists() {
        native
    } else {
        flatpak
    }
}

fn expand(p: &str) -> PathBuf {
    match p.strip_prefix('~') {
        Some(rest) => home().join(rest.trim_start_matches('/')),
        None => PathBuf::from(p),
    }
}

/// A Gear Lever setting as set by the user (Flatpak keyfile, or GSettings
/// for a native install); None when unset. Cached briefly: callers ask
/// often and GSettings means running a program.
fn setting(key: &str) -> Option<String> {
    use std::sync::Mutex;
    use std::time::{Duration, Instant};
    type Cache = Mutex<Option<(Instant, HashMap<String, Option<String>>)>>;
    static CACHE: Cache = Mutex::new(None);
    let mut c = CACHE.lock().unwrap_or_else(|p| p.into_inner());
    if c.as_ref().is_none_or(|(t, _)| t.elapsed() > Duration::from_secs(10)) {
        *c = Some((Instant::now(), HashMap::new()));
    }
    let map = &mut c.as_mut().unwrap().1;
    if let Some(v) = map.get(key) {
        return v.clone();
    }
    let v = read_setting(key);
    map.insert(key.to_string(), v.clone());
    v
}

fn read_setting(key: &str) -> Option<String> {
    let keyfile = flatpak_dir().join("config/glib-2.0/settings/keyfile");
    if let Ok(text) = std::fs::read_to_string(keyfile) {
        let mut in_section = false;
        for line in text.lines() {
            let l = line.trim();
            if l.starts_with('[') {
                in_section = l == "[it/mijorus/gearlever]";
            } else if in_section
                && let Some((k, v)) = l.split_once('=')
                && k.trim() == key
            {
                return Some(v.trim().trim_matches('\'').trim_matches('"').to_string());
            }
        }
    }
    if crate::exec::has("gsettings")
        && let Ok(out) = crate::exec::capture("gsettings", &["get", "it.mijorus.gearlever", key], &[0])
    {
        let v = out.trim().trim_matches('\'');
        if !v.is_empty() {
            return Some(v.to_string());
        }
    }
    None
}

/// A boolean Gear Lever setting, or its default.
pub fn setting_bool(key: &str, default: bool) -> bool {
    match setting(key).as_deref() {
        Some("true") => true,
        Some("false") => false,
        _ => default,
    }
}

/// Gear Lever's configured AppImage folder, when it has been changed from
/// the default (Flatpak keyfile, or GSettings for a native install).
pub fn configured_folder() -> Option<PathBuf> {
    setting("appimages-default-folder").filter(|v| !v.is_empty()).map(|v| expand(&v))
}

/// Gear Lever's default folder (whether or not Gear Lever is installed).
pub fn default_folder() -> PathBuf {
    configured_folder().unwrap_or_else(|| home().join("AppImages"))
}

/// Section key Gear Lever uses for an AppImage: md5 of its path.
pub fn app_key(path: &Path) -> String {
    let mut h = Md5::new();
    h.update(path.to_string_lossy().as_bytes());
    h.finalize().iter().map(|b| format!("{b:02x}")).collect()
}

/// Minimal INI reader/writer matching Python's `configparser` output, so
/// Gear Lever keeps reading the file after Haul edits it.
#[derive(Debug, Default, Clone)]
pub struct Ini {
    pub sections: Vec<(String, Vec<(String, String)>)>,
}

impl Ini {
    pub fn parse(text: &str) -> Ini {
        let mut ini = Ini::default();
        for raw in text.lines() {
            let line = raw.trim_end();
            let t = line.trim_start();
            if t.is_empty() || t.starts_with('#') || t.starts_with(';') {
                continue;
            }
            if t.starts_with('[') && t.ends_with(']') {
                ini.sections.push((t[1..t.len() - 1].to_string(), Vec::new()));
                continue;
            }
            let Some(sec) = ini.sections.last_mut() else { continue };
            if line.starts_with(char::is_whitespace) {
                // Continuation of the previous value.
                if let Some(last) = sec.1.last_mut() {
                    last.1.push('\n');
                    last.1.push_str(t);
                }
                continue;
            }
            let split = t.find(['=', ':']).map(|i| (&t[..i], &t[i + 1..]));
            if let Some((k, v)) = split {
                sec.1.push((k.trim().to_lowercase(), v.trim().to_string()));
            }
        }
        ini
    }

    pub fn load() -> Ini {
        std::fs::read_to_string(conf_path()).map(|t| Ini::parse(&t)).unwrap_or_default()
    }

    pub fn to_text(&self) -> String {
        let mut out = String::new();
        for (name, kvs) in &self.sections {
            out.push_str(&format!("[{name}]\n"));
            for (k, v) in kvs {
                out.push_str(&format!("{k} = {}\n", v.replace('\n', "\n\t")));
            }
            out.push('\n');
        }
        out
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let p = conf_path();
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension("conf.haul-tmp");
        std::fs::write(&tmp, self.to_text())?;
        std::fs::rename(tmp, p)?;
        Ok(())
    }

    pub fn section(&self, name: &str) -> Option<&Vec<(String, String)>> {
        self.sections.iter().find(|(n, _)| n == name).map(|(_, kv)| kv)
    }

    pub fn get(&self, section: &str, key: &str) -> Option<&str> {
        self.section(section)?.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
    }

    pub fn set(&mut self, section: &str, key: &str, value: &str) {
        if !self.sections.iter().any(|(n, _)| n == section) {
            self.sections.push((section.to_string(), Vec::new()));
        }
        let kv = &mut self.sections.iter_mut().find(|(n, _)| n == section).unwrap().1;
        match kv.iter_mut().find(|(k, _)| k == key) {
            Some(e) => e.1 = value.to_string(),
            None => kv.push((key.to_string(), value.to_string())),
        }
    }

    pub fn replace_section(&mut self, section: &str, values: Vec<(String, String)>) {
        self.remove_section(section);
        self.sections.push((section.to_string(), values));
    }

    pub fn remove_section(&mut self, section: &str) {
        self.sections.retain(|(n, _)| n != section);
    }
}

/// Per-app update manager settings (`[app.<key>.update_manager]`).
pub fn update_manager(path: &Path) -> Option<Vec<(String, String)>> {
    let ini = Ini::load();
    ini.section(&format!("app.{}.update_manager", app_key(path))).cloned().filter(|s| s.iter().any(|(k, _)| k == "manager"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn md5_key_matches_gearlever() {
        // Gear Lever: hashlib.md5(file_path.encode()).hexdigest()
        assert_eq!(app_key(Path::new("/home/a/AppImages/x.appimage")).len(), 32);
        assert_eq!(app_key(Path::new("")), "d41d8cd98f00b204e9800998ecf8427e");
    }

    #[test]
    fn ini_round_trip() {
        let text = "[DEFAULT]\nfetch-updates-in-background = no\n\n[app.abc]\nname = x\ndefault_exec_arguments = \n\n[app.abc.update_manager]\nrepo = a/b\nmanager = GithubUpdater\n\n";
        let mut ini = Ini::parse(text);
        assert_eq!(ini.get("app.abc.update_manager", "repo"), Some("a/b"));
        assert_eq!(ini.get("app.abc", "default_exec_arguments"), Some(""));
        assert_eq!(ini.to_text(), text.replace(" = \n", " = \n"));
        ini.set("app.abc", "file_path", "/p");
        ini.remove_section("app.abc.update_manager");
        assert!(ini.to_text().contains("file_path = /p"));
        assert!(!ini.to_text().contains("update_manager"));
    }
}
