//! Core of the Haul package manager. Front-ends (GTK, Qt, tray, CLI) talk to
//! [`engine::Engine`]; everything here is toolkit independent and blocking.

pub mod alpmdb;
pub mod appstream;
pub mod autostart;
pub mod backend;
pub mod batch;
pub mod config;
pub mod desktop_entry;
pub mod distro;
pub mod engine;
pub mod gearlever;
pub mod exec;
pub mod fileinfo;
pub mod http;
pub mod icons;
pub mod model;
pub mod oplock;
pub mod progress;
pub mod reboot;
pub mod selfupdate;
pub mod status;
pub mod util;
pub mod vercmp;

pub use config::Config;
pub use engine::Engine;
pub use model::*;
