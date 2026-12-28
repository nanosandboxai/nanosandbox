//! Giving a sandbox whose own disk is damaged a new one.
//!
//! What says that it is damaged is the guest's output, and such a disk can
//! often be repaired. So it is set aside, not deleted, until the sandbox runs
//! on its new disk ([`Swap::done`]); if that start fails or is refused it is
//! put back ([`Swap::undo`]). It is kept in the sandbox's folder:
//! `/disk` counts it and removing the sandbox removes it.
//!
//! So is one that is sound, but was made over another disk image than the root is now
//! ([`OTHER`]): it has files of the user's that are nowhere else, and is never deleted here.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use super::client::SupervisorClient;
use super::disk_damaged;
use crate::starting::StartClaim;

/// The sandbox's writable disk (`runtime::disk_image`).
const DISK: &str = "rw.ext4";

/// Where a damaged one is kept meanwhile (see [`is_aside`]).
pub const ASIDE: &str = "rw-damaged.ext4";

/// Where a sound one is kept for good, `rw-other-image.ext4`, …
const OTHER: &str = runtime_config::OTHER_IMAGE_DISK;
const DAMAGED: &str = "rw-damaged";

/// Whether the disk of the sandbox in `dir` is set aside now, or could not be put back.
pub fn is_set_aside(dir: &Path) -> bool {
    // (A sound one stays there when the sandbox has a new one.)
    !kept(dir, DAMAGED).is_empty() || !dir.join(DISK).exists() && !kept(dir, OTHER).is_empty()
}

/// A damaged disk set aside. Dropped without [`Swap::done`], it is put back.
#[derive(Debug)]
pub struct Swap {
    dir: PathBuf,
    /// Where the old disk is. `None`: there was none any more.
    kept: Option<PathBuf>,
    /// It is damaged, and not sound ([`OTHER`]).
    damaged: bool,
    /// `state.json` as it was: it says that the disk is damaged.
    state: Vec<u8>,
    over: bool,
}

/// Set the disk of the sandbox whose start is claimed aside if its last start failed on it
/// ([`disk_damaged`]) and nothing runs on it: the next start makes a new one.
/// Everything else in its folder (`state/`: conversations, sign-ins) stays.
/// `None`: the disk is not damaged, nothing was changed.
///
/// A swap that was cut short (the app or the computer stopped) may have left
/// an [`ASIDE`]. Where the sandbox has no other disk that is still its
/// damaged one, and is taken over. Beside another disk it is kept, and this
/// one gets the next number: neither is ever deleted unseen.
pub fn set_aside(starting: &StartClaim) -> io::Result<Option<Swap>> {
    let dir = starting.dir();
    if !disk_damaged(dir) {
        return Ok(None);
    }
    if !SupervisorClient::at(dir.to_path_buf()).wait_down(Duration::from_secs(5)) {
        return Err(io::Error::other("the sandbox still runs"));
    }
    let state = std::fs::read(dir.join("state.json"))?;
    let failure = SupervisorClient::at(dir.to_path_buf()).read_state();
    let failure = failure.and_then(|s| s.failure);
    let damaged = !failure.is_some_and(|f| f.over_another_image());
    let kind = if damaged { DAMAGED } else { OTHER };
    let kept = if dir.join(DISK).exists() {
        let last = kept(dir, kind).last().map_or(0, |(n, _)| *n);
        let aside = dir.join(aside_name(kind, last + 1));
        std::fs::rename(dir.join(DISK), &aside)?;
        Some(aside)
    } else {
        // The latest one that was set aside.
        kept(dir, kind).pop().map(|(_, path)| path)
    };
    Ok(Some(Swap {
        dir: dir.to_path_buf(),
        kept,
        damaged,
        state,
        over: false,
    }))
}

/// `rw-damaged.ext4`, `rw-damaged-2.ext4`, …
fn aside_name(kind: &str, n: u32) -> String {
    match n {
        1 => format!("{kind}.ext4"),
        n => format!("{kind}-{n}.ext4"),
    }
}

/// The number in the name of a disk of this `kind` that [`set_aside`] put aside.
fn aside_number(kind: &str, file: &str) -> Option<u32> {
    match file.strip_prefix(kind)?.strip_suffix(".ext4")? {
        "" => Some(1),
        n => n.strip_prefix('-')?.parse().ok(),
    }
}

/// Whether `file` is the name of a disk [`set_aside`] put aside.
pub fn is_aside(file: &str) -> bool {
    let of = |kind| aside_number(kind, file).is_some();
    of(DAMAGED) || of(OTHER)
}

/// The disks kept in the sandbox's folder `dir`, the latest of each kind last.
pub fn kept_disks(dir: &Path) -> Vec<PathBuf> {
    let all = [DAMAGED, OTHER].map(|kind| kept(dir, kind));
    all.into_iter().flatten().map(|(_, path)| path).collect()
}

fn kept(dir: &Path, kind: &str) -> Vec<(u32, PathBuf)> {
    let files = std::fs::read_dir(dir).into_iter().flatten().flatten();
    let number = |e: &std::fs::DirEntry| aside_number(kind, &e.file_name().to_string_lossy());
    let mut kept: Vec<_> = files
        .filter_map(|e| Some((number(&e)?, e.path())))
        .collect();
    kept.sort();
    kept
}

impl Swap {
    /// Where the old disk is until the swap is over.
    pub fn kept_at(&self) -> Option<&Path> {
        self.kept.as_deref()
    }

    /// Whether the old disk is damaged. Else it is sound, and only over another image.
    pub fn is_damaged(&self) -> bool {
        self.damaged
    }

    /// The sandbox runs on its new disk: a damaged one is deleted. Where a sound one is, which
    /// stays.
    pub fn done(mut self) -> Option<PathBuf> {
        self.over = true;
        let kept = self.kept.as_ref()?;
        if !self.damaged {
            return Some(kept.clone());
        }
        if let Err(e) = std::fs::remove_file(kept) {
            eprintln!(
                "nanosb: could not delete the damaged disk {}: {e}",
                kept.display()
            );
        }
        None
    }

    /// The start failed or was refused: the old disk is the sandbox's
    /// again, and it can be tried once more. `Err` says where it is when it
    /// could not be put back.
    pub fn undo(mut self) -> Result<(), String> {
        self.over = true;
        self.put_back()
    }

    fn put_back(&self) -> Result<(), String> {
        let Some(disk) = &self.kept else {
            return Ok(());
        };
        let kept = |why: String| {
            Err(format!(
                "the old disk was not put back ({why}); it is kept at {}",
                disk.display()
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
        if let Err(e) = std::fs::rename(disk, self.dir.join(DISK)) {
            return kept(e.to_string());
        }
        let tmp = self.dir.join("state.json.swap.tmp");
        let state = std::fs::write(&tmp, &self.state)
            .and_then(|()| nanosb_platform::sys::restrict_to_user(&tmp, false))
            .and_then(|()| std::fs::rename(&tmp, self.dir.join("state.json")));
        state.map_err(|e| format!("the old disk was put back, but not its state: {e}"))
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

    fn set_aside(dir: &Path) -> io::Result<Option<Swap>> {
        super::set_aside(&crate::starting::claim(dir).unwrap())
    }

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
        assert!(!d.join(DISK).exists() && swap.kept_at().unwrap().exists());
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

    /// A swap that was cut short is no dead end, whether the new disk was not
    /// made yet or its first start was under way.
    #[test]
    fn a_swap_that_was_cut_short_can_be_done_again() {
        // After the rename: the disk is only in the kept file.
        let dir = damaged(super::super::DISK_DAMAGED);
        let d = dir.path();
        std::mem::forget(set_aside(d).unwrap().unwrap());
        let swap = set_aside(d).unwrap().unwrap();
        assert_eq!(swap.kept_at(), Some(d.join(ASIDE).as_path()));
        swap.undo().unwrap();
        assert!(disk(d) == "old" && !d.join(ASIDE).exists());

        // While the new disk started: the sandbox goes on with that one.
        let state = std::fs::read(d.join("state.json")).unwrap();
        std::mem::forget(set_aside(d).unwrap().unwrap());
        std::fs::remove_file(d.join("state.json")).unwrap();
        std::fs::write(d.join(DISK), "new").unwrap();
        assert!(set_aside(d).unwrap().is_none(), "it is not damaged");
        // Damaged later too: the kept one does not stand in the way.
        std::fs::write(d.join("state.json"), state).unwrap();
        let swap = set_aside(d).unwrap().unwrap();
        assert_eq!(swap.kept_at(), Some(d.join("rw-damaged-2.ext4").as_path()));
        assert!(is_aside("rw-damaged-2.ext4") && !is_aside("rw.ext4"));
        std::fs::write(d.join(DISK), "newest").unwrap();
        swap.done();
        assert_eq!(disk(d), "newest");
        assert_eq!(std::fs::read_to_string(d.join(ASIDE)).unwrap(), "old");

        // The latest is taken over, also when an earlier one is gone.
        let dir = damaged(super::super::DISK_DAMAGED);
        let d = dir.path();
        std::fs::rename(d.join(DISK), d.join("rw-damaged-3.ext4")).unwrap();
        std::fs::write(d.join(ASIDE), "first").unwrap();
        assert_eq!(kept_disks(d).len(), 2);
        set_aside(d).unwrap().unwrap().undo().unwrap();
        assert_eq!(disk(d), "old");

        // No disk at all: a start makes one.
        let dir = damaged(super::super::DISK_DAMAGED);
        std::fs::remove_file(dir.path().join(DISK)).unwrap();
        let swap = set_aside(dir.path()).unwrap().unwrap();
        assert_eq!(swap.kept_at(), None);
        swap.undo().unwrap();
    }

    /// A disk that is only over another image than the root is now is sound, and has files
    /// of the user's: it stays when the sandbox runs on a new one, and says where it is.
    #[test]
    fn a_sound_disk_is_never_deleted() {
        let changed = format!(
            "writable disk: {} (/i.img)",
            runtime_config::ROOT_IMAGE_CHANGED
        );
        let dir = damaged(&changed);
        let d = dir.path();
        let state = std::fs::read(d.join("state.json")).unwrap();
        for (n, old) in [(1, "old"), (2, "newer")] {
            std::fs::write(d.join(DISK), old).unwrap();
            std::fs::write(d.join("state.json"), &state).unwrap();
            // Put back when the new one does not start.
            set_aside(d).unwrap().unwrap().undo().unwrap();
            assert_eq!(disk(d), old);
            let swap = set_aside(d).unwrap().unwrap();
            assert!(!swap.is_damaged());
            std::fs::write(d.join(DISK), "new").unwrap();
            let kept = swap.done().expect("where it is");
            assert_eq!(kept.parent(), Some(d));
            assert_eq!(std::fs::read_to_string(&kept).unwrap(), old);
            assert!(is_aside(&kept.file_name().unwrap().to_string_lossy()));
            assert_eq!((disk(d).as_str(), kept_disks(d).len()), ("new", n));
            assert!(!is_set_aside(d), "nothing is under way");
        }
        // It is not taken for a damaged one that a swap left.
        std::fs::remove_file(d.join(DISK)).unwrap();
        let reason = super::super::DISK_DAMAGED;
        let state = String::from_utf8(state).unwrap().replace(&changed, reason);
        std::fs::write(d.join("state.json"), state).unwrap();
        assert_eq!(set_aside(d).unwrap().unwrap().kept_at(), None);
    }

    #[test]
    fn a_disk_that_is_not_damaged_stays() {
        let dir = damaged("the shared disk of the sandbox's image is damaged");
        assert!(set_aside(dir.path()).unwrap().is_none());
        assert_eq!(disk(dir.path()), "old");
    }
}
