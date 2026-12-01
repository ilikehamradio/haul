//! Distribution detection.

use crate::backend::{apt::Apt, dnf::Dnf, pacman::Pacman, zypper::Zypper};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Family {
    Arch,
    Debian,
    Fedora,
    Suse,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Distro {
    pub id: String,
    pub pretty_name: String,
    pub family: Family,
}

fn os_release() -> HashMap<String, String> {
    let text = std::fs::read_to_string("/etc/os-release")
        .or_else(|_| std::fs::read_to_string("/usr/lib/os-release"))
        .unwrap_or_default();
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.trim_matches('"').to_string()))
        .collect()
}

impl Distro {
    pub fn detect() -> Distro {
        let os = os_release();
        // The package manager present decides; os-release only labels it.
        let family = if Pacman::is_supported() {
            Family::Arch
        } else if Apt::is_supported() {
            Family::Debian
        } else if Dnf::is_supported() {
            Family::Fedora
        } else if Zypper::is_supported() {
            Family::Suse
        } else {
            Family::Unknown
        };
        Distro {
            id: os.get("ID").cloned().unwrap_or_else(|| "linux".into()),
            pretty_name: os.get("PRETTY_NAME").or_else(|| os.get("NAME")).cloned().unwrap_or_else(|| "Linux".into()),
            family,
        }
    }

    pub fn native_tool(&self) -> &'static str {
        match self.family {
            Family::Arch => "pacman",
            Family::Debian => "apt",
            Family::Fedora => "dnf",
            Family::Suse => "zypper",
            Family::Unknown => "none",
        }
    }

    pub fn has_aur(&self) -> bool {
        self.family == Family::Arch
    }
}
