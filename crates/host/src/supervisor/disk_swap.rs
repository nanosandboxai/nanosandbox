//! Giving a sandbox whose own disk is damaged a new one.
//!
//! What says that it is damaged is the guest's output, and such a disk can
//! often be repaired. So it is set aside, not deleted, until the sandbox runs
//! on its new disk ([`Swap::done`]); if that start fails or is refused it is
//! put back ([`Swap::undo`]). At most one is kept per sandbox, in its folder:
//! `/disk` counts it and removing the sandbox removes it.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::client::SupervisorClient;
use super::disk_damaged;

/// The sandbox's writable disk (`runtime::disk_image`).
const DISK: &str = "rw.ext4";

/// Where a damaged one is kept meanwhile.
pub const ASIDE: &str = "rw-damaged.ext4";

/// A damaged disk set aside. Dropped without [`Swap::done`], it is put back.
#[derive(Debug)]
pub struct Swap {
    dir: PathBuf,
    /// `state.json` as it was: it says that the disk is damaged.
    state: Vec<u8>,
    over: bool,
}

/// Set the disk of the sandbox in `dir` aside if its last start failed on it
/// ([`disk_damaged`]) and nothing runs on it: the next start makes a new one.
/// Everything else in `dir` (`state/`: conversations, sign-ins) stays.
/// `None`: the disk is not damaged, nothing was changed.
pub fn set_aside(dir: &Path) -> io::Result<Option<Swap>> {
    let aside = dir.join(ASIDE);
    if aside.exists() {
        return Err(io::Error::other(format!(
            "an earlier damaged disk of this sandbox is still kept at {}. Move it away or delete it first",
            aside.display()
        )));
    }
    if !disk_damaged(dir) {
        return Ok(None);
    }
    if !SupervisorClient::at(dir.to_path_buf()).wait_down(Duration::from_secs(5)) {
        return Err(io::Error::other("the sandbox still runs"));
    }
    let state = std::fs::read(dir.join("state.json"))?;
    std::fs::rename(dir.join(DISK), &aside)?;
    Ok(Some(Swap {
        dir: dir.to_path_buf(),
        state,
        over: false,
    }))
}

impl Swap {
    /// Where the damaged disk is until the swap is over.
    pub fn kept_at(&self) -> PathBuf {
        self.dir.join(ASIDE)
    }

    /// The sandbox runs on its new disk: the damaged one is deleted.
    pub fn done(mut self) {
        self.over = true;
        if let Err(e) = std::fs::remove_file(self.kept_at()) {
            eprintln!(
                "nanosb: could not delete the damaged disk {}: {e}",
                self.kept_at().display()
            );
        }
    }

    /// The start failed or was refused: the damaged disk is the sandbox's
    /// again, and it can be tried once more. `Err` says where it is when it
    /// could not be put back.
    pub fn undo(mut self) -> Result<(), String> {
        self.over = true;
        self.put_back()
    }

    fn put_back(&self) -> Result<(), String> {
        let kept = |why: String| {
            Err(format!(
                "the damaged disk was not put back ({why}); it is kept at {}",
                self.kept_at().display()
            ))
        };
        let client = SupervisorClient::at(self.dir.clone());
        if let Err(e) = super::vm::end_orphan(&self.dir) {
            return kept(e);
        }
        if !client.wait_down(Duration::from_secs(10)) {
            return kept("the sandbox runs".into());
        }
        // Over the new, empty one.
        if let Err(e) = std::fs::rename(self.kept_at(), self.dir.join(DISK)) {
            return kept(e.to_string());
        }
        let tmp = self.dir.join("state.json.swap.tmp");
        let state = std::fs::write(&tmp, &self.state)
            .and_then(|()| nanosb_platform::sys::restrict_to_user(&tmp, false))
            .and_then(|()| std::fs::rename(&tmp, self.dir.join("state.json")));
        state.map_err(|e| format!("the damaged disk was put back, but not its state: {e}"))
    }
}

impl Drop for Swap {
    fn drop(&mut self) {
        if !self.over {
            if let Err(e) = self.put_back() {
                eprintln!("nanosb: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn damaged(reason: &str) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let state = serde_json::json!({
            "sandbox_name": "s", "state": "error", "pid": null, "exit_code": 125,
            "started_at": "t", "config_hash": "", "supervisor_pid": null,
            "failure": {"phase": "guest", "reason": reason},
        });
        std::fs::write(dir.path().join("state.json"), state.to_string()).unwrap();
        std::fs::write(dir.path().join(DISK), "old").unwrap();
        std::fs::create_dir(dir.path().join("state")).unwrap();
        std::fs::write(dir.path().join("state/talk"), "t").unwrap();
        dir
    }

    fn disk(dir: &Path) -> String {
        std::fs::read_to_string(dir.join(DISK)).unwrap()
    }

    /// The old disk is deleted only once the new one works, and put back when
    /// it does not (also when the caller just gave up). `state/` never moves.
    #[test]
    fn a_damaged_disk_is_kept_until_the_new_one_works() {
        let dir = damaged(super::super::DISK_DAMAGED);
        let d = dir.path();
        let new_disk = || {
            // What a create does with the state, and a boot with the disk.
            std::fs::remove_file(d.join("state.json")).unwrap();
            std::fs::write(d.join(DISK), "new").unwrap();
        };
        let swap = set_aside(d).unwrap().unwrap();
        assert!(!d.join(DISK).exists() && swap.kept_at().exists());
        assert!(set_aside(d).is_err(), "one is kept at a time");
        new_disk();
        swap.undo().unwrap();
        assert!(disk(d) == "old" && disk_damaged(d) && !d.join(ASIDE).exists());
        // Refused before anything was made of it.
        drop(set_aside(d).unwrap().unwrap());
        assert!(disk(d) == "old" && disk_damaged(d));

        let swap = set_aside(d).unwrap().unwrap();
        new_disk();
        swap.done();
        assert!(disk(d) == "new" && !d.join(ASIDE).exists());
        assert!(d.join("state/talk").exists());
    }

    #[test]
    fn a_disk_that_is_not_damaged_stays() {
        let dir = damaged("the shared disk of the sandbox's image is damaged");
        assert!(set_aside(dir.path()).unwrap().is_none());
        assert_eq!(disk(dir.path()), "old");
    }
}
