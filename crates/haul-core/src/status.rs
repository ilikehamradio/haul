//! Update status shared between the tray and the GUIs through a small JSON
//! file, so either can show what the other found.

use crate::config::state_dir;
use crate::model::{Source, Update};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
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
}

impl Status {
    pub fn path() -> PathBuf {
        state_dir().join("status.json")
    }

    pub fn load() -> Status {
        std::fs::read_to_string(Self::path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) {
        let p = Self::path();
        let _ = std::fs::create_dir_all(p.parent().unwrap());
        let tmp = p.with_extension("json.tmp");
        if let Ok(text) = serde_json::to_string(self)
            && std::fs::write(&tmp, text).is_ok() {
                let _ = std::fs::rename(&tmp, &p);
            }
    }

    pub fn modified() -> Option<SystemTime> {
        std::fs::metadata(Self::path()).and_then(|m| m.modified()).ok()
    }

    pub fn count(&self, source: Source) -> usize {
        self.updates.iter().filter(|u| u.source == source).count()
    }

    /// Fingerprint used to only notify when the set of updates changes.
    pub fn fingerprint(&self) -> String {
        let mut v: Vec<String> = self.updates.iter().map(|u| format!("{}:{}:{}", u.source.as_str(), u.id, u.new_version)).collect();
        v.sort();
        v.join(",")
    }
}
