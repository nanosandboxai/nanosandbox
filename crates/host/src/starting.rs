//! One start of a sandbox at a time.
//!
//! A start under a used name works on the folder of the last run long before
//! its supervisor shows up: it clones the project, writes the plan and the
//! config, and removes the old `exec.sock`. Whoever starts a sandbox holds its
//! [`StartClaim`] from before the first of these until the start is over, so
//! nothing is changed under a sandbox that runs or that somebody else starts,
//! and `gc` leaves the folder alone. It is a file lock: a process that dies
//! gives it up.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::supervisor::client::SupervisorClient;

/// The lock file in the sandbox's folder.
pub const LOCK_FILE: &str = "start.lock";

/// The right to start one sandbox, given up when dropped.
#[derive(Debug)]
pub struct StartClaim {
    dir: PathBuf,
    /// The folder was made for the claim.
    fresh: bool,
    _lock: File,
}

/// Claim the start of the sandbox in `dir`. `Err`, with nothing changed: it
/// runs, or is being started.
pub fn claim(dir: &Path) -> anyhow::Result<StartClaim> {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let path = dir.join(LOCK_FILE);
    let fresh = !dir.exists();
    std::fs::create_dir_all(dir)?;
    // One who only looks ([`under_way`]) holds it for an instant.
    let mut tries = 0;
    let lock = loop {
        match nanosb_platform::sys::try_lock_exclusive(&path) {
            Ok(Some(lock)) => break lock,
            Ok(None) if tries < 10 => tries += 1,
            Ok(None) => anyhow::bail!("sandbox '{name}' is already being started"),
            Err(e) => anyhow::bail!("{}", nanosb_platform::sys::no_lock(&path, &e)),
        }
        std::thread::sleep(Duration::from_millis(20));
    };
    if SupervisorClient::at(dir.to_path_buf()).is_running() {
        anyhow::bail!("sandbox '{name}' is already running");
    }
    Ok(StartClaim {
        dir: dir.to_path_buf(),
        fresh,
        _lock: lock,
    })
}

/// Whether somebody holds the claim on `dir` now; `true` when that can't be
/// told.
pub fn under_way(dir: &Path) -> bool {
    nanosb_platform::sys::is_locked(&dir.join(LOCK_FILE)).unwrap_or(true)
}

impl Drop for StartClaim {
    /// A start that was given up before it wrote anything leaves no folder.
    fn drop(&mut self) {
        let empty = || std::fs::read_dir(&self.dir).is_ok_and(|d| d.count() == 1);
        if self.fresh && empty() {
            let _ = std::fs::remove_file(self.dir.join(LOCK_FILE));
            let _ = std::fs::remove_dir(&self.dir);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Given up. Not always at once: a process another test spawns has a copy of
    /// the lock's descriptor until it runs its program.
    pub(crate) fn given_up(dir: &Path) -> bool {
        (0..100).any(|_| {
            let free = !under_way(dir);
            if !free {
                std::thread::sleep(Duration::from_millis(20));
            }
            free
        })
    }

    #[test]
    fn a_sandbox_is_started_once_at_a_time() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("sandboxes").join("sb");
        assert!(!under_way(&dir));
        let first = claim(&dir).unwrap();
        assert!(under_way(&dir));
        let why = claim(&dir).unwrap_err().to_string();
        assert!(why.contains("already being started"), "{why}");
        drop(first);
        assert!(!dir.exists(), "nothing was written");

        // One that got further keeps its folder.
        let second = claim(&dir).unwrap();
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        drop(second);
        assert!(given_up(&dir));

        // It runs: this process stands for its supervisor.
        let state = serde_json::json!({
            "sandbox_name": "sb", "state": "running", "pid": null, "exit_code": null,
            "started_at": "t", "config_hash": "h", "supervisor_pid": std::process::id(),
        });
        std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
        let why = claim(&dir).unwrap_err().to_string();
        assert!(why.contains("already running"), "{why}");
        assert!(given_up(&dir));
    }
}
