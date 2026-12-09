//! Update status shared between the tray and the GUIs through a small JSON
//! file, so either can show what the other found.

use crate::config::state_dir;
use crate::model::{Source, Update};
use crate::selfupdate::HaulUpdate;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct Status {
    /// Unix time of the last completed check.
    pub checked_at: i64,
    pub updates: Vec<Update>,
    pub reboot_required: Option<String>,
    /// Errors from individual sources during the last check.
    pub errors: Vec<(Source, String)>,
    /// A check or transaction is running (best effort, for the tray icon).
    #[serde(default)]
    pub busy: bool,
    /// A newer Haul build (only reported, not installed by Haul).
    #[serde(default)]
    pub haul_update: Option<HaulUpdate>,
}

impl Status {
    pub fn path() -> PathBuf {
        state_dir().join("status.json")
    }

    pub fn load() -> Status {
        Self::load_from(&Self::path())
    }

    /// A missing or unreadable file reads as "never checked".
    pub fn load_from(p: &Path) -> Status {
        std::fs::read_to_string(p).ok().and_then(|t| serde_json::from_str(&t).ok()).unwrap_or_default()
    }

    pub fn save(&self) {
        let _ = self.save_to(&Self::path());
    }

    /// Atomic: readers see the old or the new file, never a partial one.
    /// The temporary name is unique per process and thread, so concurrent
    /// writers can never interleave inside one temporary file.
    pub fn save_to(&self, p: &Path) -> std::io::Result<()> {
        if let Some(d) = p.parent() {
            std::fs::create_dir_all(d)?;
        }
        let tmp = p.with_extension(format!("json.{}.{:?}.tmp", std::process::id(), std::thread::current().id()).replace(['(', ')'], ""));
        let text = serde_json::to_string(self).map_err(std::io::Error::other)?;
        std::fs::write(&tmp, text)?;
        std::fs::rename(&tmp, p).inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
    }

    /// A check is running right now in some Haul process. `busy` alone is
    /// not trusted: a check that crashed leaves it set, but its lock is gone.
    pub fn checking(&self) -> bool {
        self.busy && crate::oplock::OpLock::held()
    }

    pub fn modified() -> Option<SystemTime> {
        std::fs::metadata(Self::path()).and_then(|m| m.modified()).ok()
    }

    /// The newer Haul build, when it is news to the running Haul.
    pub fn haul_update(&self) -> Option<&HaulUpdate> {
        self.haul_update.as_ref().filter(|h| h.applies())
    }

    /// Everything pending: package updates plus a newer Haul.
    pub fn total(&self) -> usize {
        self.updates.len() + usize::from(self.haul_update().is_some())
    }

    pub fn count(&self, source: Source) -> usize {
        self.updates.iter().filter(|u| u.source == source).count()
    }

    /// Updates from `source` that updating it would apply (not held back).
    pub fn actionable(&self, source: Source) -> usize {
        self.updates.iter().filter(|u| u.source == source && !u.is_held()).count()
    }

    /// Fingerprint used to only notify when the set of updates changes.
    pub fn fingerprint(&self) -> String {
        let mut v: Vec<String> = self.updates.iter().map(|u| format!("{}:{}:{}", u.source.as_str(), u.id, u.new_version)).collect();
        if let Some(h) = self.haul_update() {
            v.push(format!("haul:{}", h.latest));
        }
        v.sort();
        v.join(",")
    }
}

/// Drop updates whose installed item changed since the check (updated or
/// removed, by anything). `current` holds each source's present
/// fingerprints (see `Backend::installed_states`); `None` for a source, or
/// an update without a recorded fingerprint, means "cannot tell": kept.
/// Returns how many were dropped.
pub fn prune_updates(updates: &mut Vec<Update>, current: &HashMap<Source, Option<HashMap<String, String>>>) -> usize {
    let before = updates.len();
    updates.retain(|u| {
        let (Some(was), Some(Some(now))) = (&u.installed_state, current.get(&u.source)) else {
            return true;
        };
        now.get(u.state_key()) == Some(was)
    });
    before - updates.len()
}

/// After a check in which some sources failed (offline, a tool error),
/// keep what was known about those sources instead of showing them as up
/// to date. Sources that were checked successfully are replaced as a whole.
pub fn carry_over_failed(updates: &mut Vec<Update>, previous: &[Update], failed: &[(Source, String)]) {
    let failed: HashSet<Source> = failed.iter().map(|(s, _)| *s).collect();
    let have: HashSet<(Source, String)> = updates.iter().map(|u| (u.source, u.state_key().to_string())).collect();
    for u in previous {
        if failed.contains(&u.source) && !have.contains(&(u.source, u.state_key().to_string())) {
            updates.push(u.clone());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Icon;

    fn up(source: Source, id: &str, state: Option<&str>) -> Update {
        Update {
            source,
            id: id.into(),
            name: id.into(),
            current_version: "1".into(),
            new_version: "2".into(),
            origin: String::new(),
            download_size: None,
            icon: Icon::None,
            needs_reboot: false,
            state_key: String::new(),
            installed_state: state.map(String::from),
            held_back: None,
        }
    }

    fn states(pairs: &[(&str, &str)]) -> Option<HashMap<String, String>> {
        Some(pairs.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect())
    }

    fn ids(v: &[Update]) -> Vec<String> {
        v.iter().map(|u| format!("{}:{}", u.source.as_str(), u.state_key())).collect()
    }

    #[test]
    fn prune_drops_changed_and_removed_keeps_unchanged_and_unknown() {
        let mut v = vec![
            up(Source::Native, "same", Some("1.0")),
            up(Source::Native, "updated", Some("1.0")),
            up(Source::Native, "removed", Some("1.0")),
            up(Source::Native, "legacy", None), // status written before fingerprints existed
            up(Source::Flatpak, "org.a.A", Some("c1")), // source cannot tell right now
        ];
        let mut cur = HashMap::new();
        cur.insert(Source::Native, states(&[("same", "1.0"), ("updated", "1.1"), ("legacy", "9")]));
        cur.insert(Source::Flatpak, None);
        assert_eq!(prune_updates(&mut v, &cur), 2);
        assert_eq!(ids(&v), ["native:same", "native:legacy", "flatpak:org.a.A"]);
        // Idempotent.
        assert_eq!(prune_updates(&mut v, &cur), 0);
    }

    #[test]
    fn prune_uses_state_key_so_branches_are_separate() {
        let mut a = up(Source::Flatpak, "org.winehq.Wine.gecko", Some("c-old"));
        a.state_key = "system/org.winehq.Wine.gecko/stable-25.08".into();
        let mut b = up(Source::Flatpak, "org.winehq.Wine.gecko", Some("c-26"));
        b.state_key = "system/org.winehq.Wine.gecko/stable-26.08".into();
        let mut v = vec![a, b];
        let mut cur = HashMap::new();
        cur.insert(
            Source::Flatpak,
            states(&[("system/org.winehq.Wine.gecko/stable-25.08", "c-new"), ("system/org.winehq.Wine.gecko/stable-26.08", "c-26")]),
        );
        assert_eq!(prune_updates(&mut v, &cur), 1);
        assert_eq!(ids(&v), ["flatpak:system/org.winehq.Wine.gecko/stable-26.08"]);
    }

    #[test]
    fn source_missing_from_current_is_kept() {
        let mut v = vec![up(Source::AppImage, "x", Some("s"))];
        assert_eq!(prune_updates(&mut v, &HashMap::new()), 0);
    }

    #[test]
    fn failed_sources_keep_previous_entries() {
        let previous = vec![
            up(Source::Native, "old-native", None),
            up(Source::Flatpak, "org.a.A", None),
            up(Source::Flatpak, "org.b.B", None),
        ];
        // Native checked fine and found something else; Flatpak failed, but
        // still returned one entry, which must not be duplicated.
        let mut now = vec![up(Source::Native, "new-native", None), up(Source::Flatpak, "org.a.A", None)];
        carry_over_failed(&mut now, &previous, &[(Source::Flatpak, "offline".into())]);
        assert_eq!(ids(&now), ["native:new-native", "flatpak:org.a.A", "flatpak:org.b.B"]);
    }

    #[test]
    fn nothing_carried_over_without_failures() {
        let previous = vec![up(Source::Native, "gone", None)];
        let mut now = vec![];
        carry_over_failed(&mut now, &previous, &[]);
        assert!(now.is_empty());
    }

    fn tmpfile(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("haul-status-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("status.json")
    }

    #[test]
    fn save_and_load_round_trip() {
        let p = tmpfile("rt");
        let mut f = up(Source::Flatpak, "org.a.A", Some("c1"));
        f.state_key = "user/org.a.A/stable".into();
        let st = Status { checked_at: 42, updates: vec![f, up(Source::Native, "x", None)], ..Default::default() };
        st.save_to(&p).unwrap();
        let back = Status::load_from(&p);
        assert_eq!(back.checked_at, 42);
        assert_eq!(ids(&back.updates), ids(&st.updates));
        assert_eq!(back.updates[0].installed_state.as_deref(), Some("c1"));
        // No temporary files left behind.
        let n = std::fs::read_dir(p.parent().unwrap()).unwrap().count();
        assert_eq!(n, 1);
    }

    #[test]
    fn missing_or_corrupt_file_reads_as_never_checked() {
        let p = tmpfile("bad");
        assert_eq!(Status::load_from(&p).checked_at, 0);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, "{ not json").unwrap();
        let st = Status::load_from(&p);
        assert_eq!(st.checked_at, 0);
        assert!(st.updates.is_empty());
    }

    #[test]
    fn reads_files_from_older_and_newer_versions() {
        // Older: no fingerprints, no busy. Newer: a field this version does not know.
        let old = r#"{"checked_at":5,"updates":[{"source":"native","id":"a","name":"a","current_version":"1","new_version":"2","origin":"core","download_size":null,"icon":{"kind":"none"},"needs_reboot":false}],"reboot_required":null,"errors":[]}"#;
        let st: Status = serde_json::from_str(old).unwrap();
        assert_eq!(st.updates[0].installed_state, None);
        assert_eq!(st.updates[0].state_key(), "a");
        assert!(!st.busy);
        let newer = old.replace(r#""errors":[]"#, r#""errors":[],"some_future_field":1"#);
        assert!(serde_json::from_str::<Status>(&newer).is_ok());
    }

    #[test]
    fn concurrent_writers_never_produce_a_torn_file() {
        let p = tmpfile("race");
        let threads: Vec<_> = (0..8)
            .map(|i| {
                let p = p.clone();
                std::thread::spawn(move || {
                    for j in 0..50 {
                        let st = Status { checked_at: i * 1000 + j, updates: vec![up(Source::Native, "x", None)], ..Default::default() };
                        st.save_to(&p).unwrap();
                        let r = Status::load_from(&p);
                        assert_eq!(r.updates.len(), 1, "torn read");
                    }
                })
            })
            .collect();
        for t in threads {
            t.join().unwrap();
        }
        assert_eq!(std::fs::read_dir(p.parent().unwrap()).unwrap().count(), 1, "leftover temporary files");
    }
}
