//! One lock, shared by every Haul process of a user (tray, GUIs, CLI),
//! held while the shared update status is being produced or changed: an
//! update check, an install/remove/update, pruning applied updates.
//!
//! It keeps the tray and the app from overwriting each other's results
//! (a check that started before an update finished must not bring the
//! applied updates back), and from checking twice at once. It is an
//! advisory `flock`: released by the kernel when the holder exits or
//! crashes, so it can never be left stuck.

use crate::config::state_dir;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::path::{Path, PathBuf};

pub struct OpLock {
    _file: File,
}

pub fn path() -> PathBuf {
    state_dir().join("ops.lock")
}

fn open(p: &Path) -> io::Result<File> {
    if let Some(d) = p.parent() {
        std::fs::create_dir_all(d)?;
    }
    OpenOptions::new().create(true).truncate(false).read(true).write(true).open(p)
}

impl OpLock {
    /// Wait for the lock.
    pub fn acquire() -> io::Result<OpLock> {
        Self::acquire_at(&path())
    }

    pub fn acquire_at(p: &Path) -> io::Result<OpLock> {
        let f = open(p)?;
        f.lock()?;
        Ok(OpLock { _file: f })
    }

    /// The lock if it is free right now, `None` when someone holds it.
    pub fn try_acquire() -> io::Result<Option<OpLock>> {
        Self::try_acquire_at(&path())
    }

    pub fn try_acquire_at(p: &Path) -> io::Result<Option<OpLock>> {
        let f = open(p)?;
        match f.try_lock() {
            Ok(()) => Ok(Some(OpLock { _file: f })),
            Err(TryLockError::WouldBlock) => Ok(None),
            Err(TryLockError::Error(e)) => Err(e),
        }
    }

    /// Whether any process (or another thread of this one) holds the lock.
    pub fn held() -> bool {
        Self::held_at(&path())
    }

    pub fn held_at(p: &Path) -> bool {
        matches!(Self::try_acquire_at(p), Ok(None))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("haul-oplock-test-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        d.join("ops.lock")
    }

    #[test]
    fn exclusive_and_released_on_drop() {
        let p = tmp("excl");
        assert!(!OpLock::held_at(&p));
        let l = OpLock::try_acquire_at(&p).unwrap().expect("free");
        assert!(OpLock::held_at(&p));
        assert!(OpLock::try_acquire_at(&p).unwrap().is_none(), "second holder must be refused");
        drop(l);
        assert!(!OpLock::held_at(&p));
        assert!(OpLock::try_acquire_at(&p).unwrap().is_some());
    }

    #[test]
    fn blocking_acquire_waits_for_release() {
        let p = tmp("wait");
        let l = OpLock::acquire_at(&p).unwrap();
        let p2 = p.clone();
        let t = std::thread::spawn(move || {
            let start = std::time::Instant::now();
            let _l = OpLock::acquire_at(&p2).unwrap();
            start.elapsed()
        });
        std::thread::sleep(std::time::Duration::from_millis(150));
        drop(l);
        let waited = t.join().unwrap();
        assert!(waited >= std::time::Duration::from_millis(100), "acquired too early: {waited:?}");
    }

    #[test]
    fn probing_does_not_take_the_lock() {
        let p = tmp("probe");
        assert!(!OpLock::held_at(&p));
        assert!(!OpLock::held_at(&p));
        assert!(OpLock::try_acquire_at(&p).unwrap().is_some());
    }
}
