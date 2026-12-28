//! A save of a sandbox's work that is under way at a stop (Windows' isolated
//! workspace): `<sandbox>/save-progress.json`, written by the supervisor while
//! it runs and removed at its end. Every client that waits for a stop decides
//! from it the same way ([`StopWait`]): a save that moves on is waited for, up
//! to [`SAVE_MAX`]; one that has not moved for [`SAVE_IDLE`] is not.

use std::path::Path;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use nanosb_protocol::exec_v2::{WORKSPACE_SAVE_IDLE_SECS, WORKSPACE_SAVE_MAX_SECS};
use serde::{Deserialize, Serialize};

/// The file's name in the sandbox's folder.
pub const FILE: &str = "save-progress.json";

/// A save that has not moved for this long is over, as the runtime ends it.
pub const SAVE_IDLE: Duration = Duration::from_secs(WORKSPACE_SAVE_IDLE_SECS);

/// The longest a save is waited for.
pub const SAVE_MAX: Duration = Duration::from_secs(WORKSPACE_SAVE_MAX_SECS);

/// How far a save got.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SaveProgress {
    /// When it began, Unix milliseconds.
    pub started_ms: u64,
    /// What the host has received so far, in bytes. While git works there, which
    /// receives nothing, it grows by one a second.
    pub moved_bytes: u64,
    /// When that last grew, Unix milliseconds (`started_ms` at first).
    pub moved_ms: u64,
}

impl SaveProgress {
    /// Whether it still moves at `now_ms`: it grew within [`SAVE_IDLE`], and
    /// began within [`SAVE_MAX`].
    pub fn moving(&self, now_ms: u64) -> bool {
        now_ms.saturating_sub(self.moved_ms) < SAVE_IDLE.as_millis() as u64
            && now_ms.saturating_sub(self.started_ms) < SAVE_MAX.as_millis() as u64
    }
}

/// How much of a save came, to be said: "12 MB". `None` below 1 MB, which can be git at
/// work alone ([`SaveProgress::moved_bytes`]).
pub fn size(bytes: u64) -> Option<String> {
    (bytes >= 1_000_000).then(|| format!("{} MB", bytes / 1_000_000))
}

/// Unix milliseconds now.
pub fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// The save recorded for the sandbox in `dir`, if any.
pub fn read(dir: &Path) -> Option<SaveProgress> {
    serde_json::from_slice(&std::fs::read(dir.join(FILE)).ok()?).ok()
}

/// The save of the sandbox in `dir` while it moves on.
pub fn moving(dir: &Path) -> Option<SaveProgress> {
    read(dir).filter(|p| p.moving(now_ms()))
}

/// Record `p` (whole or not at all).
pub fn write(dir: &Path, p: &SaveProgress) -> std::io::Result<()> {
    let tmp = dir.join(format!("{FILE}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(p)?)?;
    std::fs::rename(&tmp, dir.join(FILE))
}

/// The save is over.
pub fn clear(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(FILE));
}

/// What a stop still does once its save is over (or ends a stalled one): the
/// guest's flush and the VM's end, and a margin.
pub const AFTER_SAVE: Duration =
    Duration::from_secs(nanosb_protocol::exec_v2::stop_budget_secs(false) + 5);

/// How long a client waits for a stop to end: `base`, and beyond it as long
/// as the sandbox's save moves on ([`moving`]), then [`AFTER_SAVE`].
pub struct StopWait {
    until: Instant,
}

impl StopWait {
    pub fn new(base: Duration) -> Self {
        Self {
            until: Instant::now() + base,
        }
    }

    /// Whether to give up waiting for the sandbox in `dir`. Asked at least
    /// every few seconds: a save seen moving moves the end on.
    pub fn over(&mut self, dir: &Path) -> bool {
        if moving(dir).is_some() {
            self.until = self.until.max(Instant::now() + AFTER_SAVE);
        }
        Instant::now() > self.until
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const S: u64 = 1000;

    #[test]
    fn a_save_moves_while_it_grows_and_until_its_maximum() {
        let p = SaveProgress {
            started_ms: 0,
            moved_bytes: 1,
            moved_ms: 0,
        };
        assert!(p.moving(19 * S));
        assert!(!p.moving(20 * S), "20 s without progress");
        let grew = SaveProgress {
            moved_ms: 7000 * S,
            ..p
        };
        assert!(grew.moving(7010 * S));
        assert!(!grew.moving(7200 * S), "past 2 h");
    }

    #[test]
    fn a_size_is_said_only_of_what_came() {
        assert_eq!(size(7200), None);
        assert_eq!(size(12_300_000).as_deref(), Some("12 MB"));
    }

    #[test]
    fn a_stop_is_waited_for_while_its_save_moves() {
        let dir = tempfile::tempdir().unwrap();
        let mut wait = StopWait::new(Duration::ZERO);
        std::thread::sleep(Duration::from_millis(5));
        assert!(wait.over(dir.path()), "no save: the base wait alone");
        let now = now_ms();
        let p = SaveProgress {
            started_ms: now - 60 * S,
            moved_bytes: 5,
            moved_ms: now - S,
        };
        write(dir.path(), &p).unwrap();
        assert_eq!(read(dir.path()), Some(p));
        assert!(!wait.over(dir.path()), "it moved a second ago");
        clear(dir.path());
        assert!(
            !wait.over(dir.path()),
            "the flush and the VM's end follow the save"
        );
        let mut stalled = StopWait::new(Duration::ZERO);
        write(
            dir.path(),
            &SaveProgress {
                moved_ms: now - 21 * S,
                ..p
            },
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(5));
        assert!(stalled.over(dir.path()), "stalled, and never seen moving");
        let mut long = StopWait::new(Duration::from_secs(60));
        assert!(!long.over(dir.path()), "within the base wait");
    }
}
