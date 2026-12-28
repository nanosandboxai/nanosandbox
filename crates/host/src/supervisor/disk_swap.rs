//! Giving a sandbox whose own disk is damaged a new one.
//!
//! What says that it is damaged is the guest's output, and such a disk can
//! often be repaired. So it is set aside, not deleted, until the sandbox runs
//! on its new disk ([`Swap::done`]); if that start fails or is refused it is
//! put back ([`Swap::undo`]). It is kept in the sandbox's folder:
//! `/disk` counts it and removing the sandbox removes it.
//!
//! So is one that is sound, but was made over another disk image than the root is now
//! ([`OTHER`]), or has another size than is asked for now ([`SIZE`]), or says another one than
//! it was made with ([`CLAIMS`]), or is to be a new one at each start from now on ([`FRESH`]): it has files of the user's that are nowhere else, and is
//! never deleted here.

use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use runtime_config::own_disk::{OwnDisk, DISK};

use nanosb_platform::fs::lasting_id;

use super::client::SupervisorClient;
use super::disk_damaged;
use crate::starting::StartClaim;

/// Where a damaged one is kept meanwhile (see [`is_aside`]).
pub const ASIDE: &str = "rw-damaged.ext4";

/// Where a sound one is kept for good, `rw-other-image.ext4`, …
const OTHER: &str = runtime_config::OTHER_IMAGE_DISK;
const SIZE: &str = "rw-other-size";
const CLAIMS: &str = "rw-size-not-believed";
const FRESH: &str = "rw-before-fresh";
const DAMAGED: &str = "rw-damaged";
/// Those that stay.
const SOUND: [&str; 4] = [OTHER, SIZE, CLAIMS, FRESH];
/// Names the sound disk that was set aside until a run of the sandbox has told the user where
/// it is: whatever replaced it may be killed at any moment.
const UNTOLD: &str = "rw-set-aside";

/// Whether the disk of the sandbox in `dir` is set aside now, or could not be put back.
pub fn is_set_aside(dir: &Path) -> bool {
    // (A sound one stays there when the sandbox has a new one.)
    let sound = || SOUND.iter().any(|kind| !kept(dir, kind).is_empty());
    !kept(dir, DAMAGED).is_empty() || !dir.join(DISK).exists() && sound()
}

/// A damaged disk set aside. Dropped without [`Swap::done`], it is put back.
#[derive(Debug)]
pub struct Swap {
    dir: PathBuf,
    /// Where the old disk is. `None`: there was none any more.
    kept: Option<PathBuf>,
    /// [`DAMAGED`], or why a sound one is replaced.
    kind: &'static str,
    /// What was noted of it.
    noted: Option<OwnDisk>,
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
    set_aside_as(starting, not_to_start_with(starting.dir()))
}

/// The same for a user who asked for a new disk: also when the sandbox is to have a smaller one
/// than it has ([`too_large`]), which no start makes of it.
pub fn set_aside_asked(starting: &StartClaim) -> io::Result<Option<Swap>> {
    let dir = starting.dir();
    let size = || too_large(dir).map(|_| SIZE);
    // One that was cut short goes on.
    let cut_short = cut_short(dir).map(|(kind, _)| kind);
    set_aside_as(
        starting,
        cut_short.or_else(|| not_to_start_with(dir)).or_else(size),
    )
}

/// Whether a user who asks for a new disk gets one ([`set_aside_asked`]).
pub fn replaceable(dir: &Path) -> bool {
    not_to_start_with(dir).is_some() || too_large(dir).is_some() || cut_short(dir).is_some()
}

/// Whether the desktop's Recreate gives the sandbox in `dir` a new disk ([`set_aside`]), and
/// keeps the old one for good.
pub fn is_replaced(dir: &Path) -> Option<bool> {
    not_to_start_with(dir).map(|kind| kind != DAMAGED)
}

/// Why the sandbox in `dir` does not start with the disk that it has, if so.
fn not_to_start_with(dir: &Path) -> Option<&'static str> {
    // (First: one of these stays, whatever else is wrong with it.)
    match OwnDisk::is_refused(dir, given(dir).unwrap_or(0), lasting_id) {
        true => Some(CLAIMS),
        false => failed_on(dir),
    }
}

/// The sound disk of the sandbox in `dir` that was set aside and nobody was told of yet, with
/// why.
fn untold(dir: &Path) -> Option<(&'static str, PathBuf)> {
    let file = std::fs::read_to_string(dir.join(UNTOLD)).ok()?;
    let kind = SOUND
        .into_iter()
        .find(|kind| aside_number(kind, &file).is_some())?;
    // (It may be back under its own name.)
    Some((kind, dir.join(file))).filter(|(_, disk)| disk.exists())
}

/// [`untold`], when what set it aside ended before there was a new disk.
fn cut_short(dir: &Path) -> Option<(&'static str, PathBuf)> {
    untold(dir).filter(|_| !dir.join(DISK).exists())
}

/// Where the old disk is, when the sandbox has a new one and nobody was told.
pub fn untold_at(dir: &Path) -> Option<PathBuf> {
    untold(dir).map(|(_, disk)| disk)
}

/// The user can read now what [`before_boot`] and [`size_taken`] said.
pub fn told(dir: &Path) {
    let _ = std::fs::remove_file(dir.join(UNTOLD));
    if let Some(own) = OwnDisk::read(dir).filter(|own| own.taken) {
        let _ = OwnDisk {
            taken: false,
            ..own
        }
        .write(dir);
    }
}

/// What the user has to know when nothing had noted how large the disk is that the sandbox in
/// `dir` booted with.
pub fn size_taken(dir: &Path) -> Option<String> {
    let own = OwnDisk::read(dir).filter(|own| own.taken)?;
    Some(format!(
        "Nothing noted how large its disk was made, so it has the {} MB that the file system on it says, from now on.",
        own.bytes >> 20
    ))
}

/// Set the sound disk of the sandbox in `dir` aside. Where it is then.
fn move_aside(dir: &Path, kind: &str) -> io::Result<PathBuf> {
    let aside = next_aside(dir, kind);
    // First: from the rename on it can't be told by the files alone.
    if SOUND.contains(&kind) {
        let name = aside.file_name().unwrap_or_default();
        std::fs::write(dir.join(UNTOLD), name.as_encoded_bytes())?;
    }
    std::fs::rename(dir.join(DISK), &aside)?;
    Ok(aside)
}

/// Why a sound disk of this `kind` was replaced.
fn why(kind: &str) -> &'static str {
    match kind {
        OTHER => "was made over another disk image",
        CLAIMS => "says another size than it was made with",
        FRESH => "is from before `fresh_rootfs`",
        _ => "has another size",
    }
}

/// Why the last start failed on the sandbox's disk, if it did.
fn failed_on(dir: &Path) -> Option<&'static str> {
    let state = SupervisorClient::at(dir.to_path_buf()).read_state()?;
    let failure = state.failure.filter(|_| disk_damaged(dir))?;
    Some(match failure.over_another_image() {
        true => OTHER,
        false => DAMAGED,
    })
}

/// How many MiB the disk of the sandbox in `dir` has, and how many its `disk` gives it, when
/// that is less.
pub fn too_large(dir: &Path) -> Option<(u64, u64)> {
    larger_than(dir, given(dir)?)
}

/// The `disk` of the sandbox in `dir`, in MiB.
fn given(dir: &Path) -> Option<u64> {
    let config = std::fs::read(dir.join("config.json")).ok()?;
    let config: serde_json::Value = serde_json::from_slice(&config).ok()?;
    config["disk_quota_mb"].as_u64()
}

/// [`too_large`] for a `disk` of `given` MiB (0: none was given).
pub fn larger_than(dir: &Path, given: u64) -> Option<(u64, u64)> {
    // (One whose size is not believed does not start; that says why.)
    let has = OwnDisk::size(dir, given, lasting_id).ok()??.bytes >> 20;
    // (No disk is smaller than 64 MiB.)
    let given = (given > 0).then(|| given.max(64))?;
    (given < has).then_some((has, given))
}

/// What the user has to know of a disk that is [`too_large`].
pub fn keeps_its_size(dir: &Path, has: u64, given: u64) -> String {
    let name = dir.file_name().unwrap_or_default().to_string_lossy();
    let name = nanosb_platform::shell::word_or(&name, "name");
    format!(
        "Its disk keeps its {has} MB: it can't get smaller, and a new one of {given} MB would not have its files. For a new one: `nanosb stop {name}`, then `nanosb restart --new-disk {name}`; the old one is kept."
    )
}

/// Before a boot of the sandbox in `dir`: with `fresh` (`fresh_rootfs`) the runtime makes its
/// disk anew each time. One that is there from before that was so has the user's files: it is
/// kept, this once. What to tell them of it, or of another one that was set aside, until one of
/// its runs did ([`told`]).
pub fn before_boot(dir: &Path, fresh: bool) -> io::Result<Option<String>> {
    let made_so = OwnDisk::of_disk(dir, lasting_id).is_some_and(|own| own.fresh);
    if fresh && !made_so && dir.join(DISK).exists() {
        move_aside(dir, FRESH)?;
        OwnDisk::forget(dir)?;
    }
    let Some((kind, aside)) = untold(dir) else {
        let _ = std::fs::remove_file(dir.join(UNTOLD));
        return Ok(None);
    };
    let (aside, only) = (
        aside.display(),
        "with the installed packages and other files that are only there. Delete it once you don't need them.",
    );
    Ok(Some(match kind {
        FRESH => format!(
            "With `fresh_rootfs` it gets a new disk at each start from now on. The one it had until now stays at {aside}, {only}"
        ),
        _ => format!(
            "It has a new disk. Its old one, which {}, stays at {aside}, {only}",
            why(kind)
        ),
    }))
}

fn set_aside_as(starting: &StartClaim, kind: Option<&'static str>) -> io::Result<Option<Swap>> {
    let dir = starting.dir();
    let Some(kind) = kind else {
        return Ok(None);
    };
    if !SupervisorClient::at(dir.to_path_buf()).wait_down(Duration::from_secs(5)) {
        return Err(io::Error::other("the sandbox still runs"));
    }
    let state = std::fs::read(dir.join("state.json"))?;
    let noted = OwnDisk::of_disk(dir, lasting_id);
    let kept = if dir.join(DISK).exists() {
        Some(move_aside(dir, kind)?)
    } else {
        // The latest one that was set aside.
        kept(dir, kind).pop().map(|(_, path)| path)
    };
    OwnDisk::forget(dir)?;
    Ok(Some(Swap {
        dir: dir.to_path_buf(),
        kept,
        kind,
        noted,
        state,
        over: false,
    }))
}

/// Where the next one of this `kind` goes.
fn next_aside(dir: &Path, kind: &str) -> PathBuf {
    let last = kept(dir, kind).last().map_or(0, |(n, _)| *n);
    dir.join(aside_name(kind, last + 1))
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
    of(DAMAGED) || SOUND.into_iter().any(of)
}

/// The disks kept in the sandbox's folder `dir`, the latest of each kind last.
pub fn kept_disks(dir: &Path) -> Vec<PathBuf> {
    let all = [DAMAGED].into_iter().chain(SOUND);
    all.flat_map(|kind| kept(dir, kind))
        .map(|(_, path)| path)
        .collect()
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

    /// Whether the old disk is damaged. Else it is sound, and stays.
    pub fn is_damaged(&self) -> bool {
        self.kind == DAMAGED
    }

    /// What a sound one is.
    pub fn why(&self) -> &'static str {
        why(self.kind)
    }

    /// The sandbox runs on its new disk: a damaged one is deleted. Where a sound one is, which
    /// stays.
    pub fn done(mut self) -> Option<PathBuf> {
        self.over = true;
        let kept = self.kept.as_ref()?;
        if !self.is_damaged() {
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
        told(&self.dir);
        let noted = match self.noted {
            Some(own) => own.write(&self.dir),
            None => OwnDisk::forget(&self.dir),
        };
        if let Err(e) = noted {
            eprintln!("nanosb: the size of the old disk was not noted: {e}");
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

    /// Nobody makes a disk smaller. Who wants that gets a new one on their word, and the old
    /// one stays.
    #[test]
    fn a_disk_that_is_too_large_is_replaced_when_asked() {
        let dir = damaged("no");
        let d = dir.path();
        std::fs::File::create(d.join(DISK))
            .unwrap()
            .set_len(300 << 20)
            .unwrap();
        let wants = |mb: u64| {
            let config = serde_json::json!({ "disk_quota_mb": mb }).to_string();
            std::fs::write(d.join("config.json"), config).unwrap();
        };
        for fine in [0, 300, 400] {
            wants(fine);
            assert!(!replaceable(d) && too_large(d).is_none(), "{fine}");
        }
        wants(10);
        assert_eq!(too_large(d), Some((300, 64)));
        let noted = OwnDisk {
            bytes: 320 << 20,
            ..Default::default()
        };
        noted.write(d).unwrap();
        assert_eq!(too_large(d), Some((320, 64)));
        // Not by a start, nor by the desktop's Recreate.
        assert!(set_aside(d).unwrap().is_none());
        let asked = || set_aside_asked(&crate::starting::claim(d).unwrap());
        asked().unwrap().unwrap().undo().unwrap();
        assert_eq!(OwnDisk::read(d), Some(noted));
        let swap = asked().unwrap().unwrap();
        assert!(!swap.is_damaged() && OwnDisk::read(d).is_none());
        std::fs::write(d.join(DISK), "new").unwrap();
        let kept = swap.done().unwrap();
        assert!(kept.ends_with("rw-other-size.ext4") && kept.exists());
    }

    /// `fresh_rootfs` that is turned on takes no file of the user's: the disk from before is
    /// kept once. Those that were made for one start are not.
    #[test]
    fn a_disk_from_before_fresh_rootfs_is_kept_once() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let boot = |fresh: bool| {
            let said = before_boot(d, fresh).unwrap();
            told(d);
            // As the runtime does.
            let bytes = 1;
            let own = OwnDisk {
                bytes,
                fresh,
                ..Default::default()
            };
            own.write(d).unwrap();
            if fresh || !d.join(DISK).exists() {
                std::fs::write(d.join(DISK), "new").unwrap();
            }
            said
        };
        assert_eq!(boot(true), None, "there is none yet");
        assert_eq!(boot(true), None);
        assert_eq!(boot(false), None);
        std::fs::write(d.join(DISK), "the user's").unwrap();
        let said = boot(true).unwrap();
        assert!(said.contains("rw-before-fresh.ext4"), "{said}");
        let kept = d.join("rw-before-fresh.ext4");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "the user's");
        assert_eq!((boot(true), kept_disks(d).len()), (None, 1));
        // One of a version that noted nothing.
        OwnDisk::forget(d).unwrap();
        assert!(boot(true).unwrap().contains("rw-before-fresh-2.ext4"));
    }

    /// What sets a disk aside may be killed right after that. The user is told where it is by
    /// the next start, and by each one after it until one of them runs; and one that is asked
    /// for a new disk again goes on.
    #[test]
    fn a_disk_that_was_set_aside_is_told_of_until_somebody_heard() {
        let large = || {
            let dir = damaged("no");
            let file = std::fs::File::create(dir.path().join(DISK)).unwrap();
            file.set_len(300 << 20).unwrap();
            let config = r#"{"disk_quota_mb": 100}"#;
            std::fs::write(dir.path().join("config.json"), config).unwrap();
            dir
        };
        let asked = |d: &Path| set_aside_asked(&crate::starting::claim(d).unwrap()).unwrap();

        let dir = large();
        let d = dir.path();
        let kept = d.join("rw-other-size.ext4");
        std::mem::forget(asked(d).unwrap());
        // Killed there: it is asked for again.
        assert!(replaceable(d) && untold_at(d) == Some(kept.clone()));
        let swap = asked(d).unwrap();
        assert_eq!(swap.kept_at(), Some(kept.as_path()));
        assert!(!swap.is_damaged());
        swap.undo().unwrap();
        assert!(d.join(DISK).exists() && untold_at(d).is_none());
        assert_eq!(before_boot(d, false).unwrap(), None);

        // Killed there, and only started: also after a start that failed on its new disk.
        std::mem::forget(asked(d).unwrap());
        for new_disk in [false, true] {
            if new_disk {
                std::fs::write(d.join(DISK), "new").unwrap();
                assert!(!replaceable(d));
            }
            let said = before_boot(d, false).unwrap().unwrap();
            let at = kept.display().to_string();
            assert!(
                said.contains(&at) && said.contains("another size"),
                "{said}"
            );
        }
        told(d);
        assert_eq!(before_boot(d, false).unwrap(), None);
        assert!(kept.exists());

        // The user gave it its name back.
        let dir = large();
        let d = dir.path();
        std::mem::forget(asked(d).unwrap());
        std::fs::rename(d.join("rw-other-size.ext4"), d.join(DISK)).unwrap();
        assert_eq!(before_boot(d, false).unwrap(), None);

        // The one from before `fresh_rootfs`: its first start does not run.
        let dir = large();
        let d = dir.path();
        let said = before_boot(d, true).unwrap().unwrap();
        assert!(said.contains("rw-before-fresh.ext4"), "{said}");
        assert_eq!(before_boot(d, true).unwrap(), Some(said.clone()));
        let own = OwnDisk {
            bytes: 64 << 20,
            fresh: true,
            ..Default::default()
        };
        own.write(d).unwrap();
        std::fs::write(d.join(DISK), "new").unwrap();
        assert_eq!(before_boot(d, true).unwrap(), Some(said));
        assert_eq!(kept_disks(d).len(), 1);
    }

    #[test]
    fn a_size_that_nobody_had_noted_is_told_until_somebody_heard() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        assert_eq!(size_taken(d), None);
        let own = OwnDisk {
            bytes: 300 << 20,
            taken: true,
            ..Default::default()
        };
        own.write(d).unwrap();
        for _ in 0..2 {
            let said = size_taken(d).unwrap();
            assert!(said.contains("300 MB"), "{said}");
        }
        told(d);
        assert_eq!(size_taken(d), None);
        assert_eq!(OwnDisk::read(d).unwrap().bytes, 300 << 20);
    }

    /// One that does not start as its size is not believed: a new disk is a way out, also by
    /// the desktop's Recreate, and the old one is kept for good, damaged or not.
    #[test]
    fn a_disk_that_is_not_believed_is_replaced_and_kept() {
        for (reason, noted) in [
            ("no", true),
            ("no", false),
            (super::super::DISK_DAMAGED, true),
        ] {
            let dir = damaged(reason);
            let d = dir.path();
            let mut file = vec![0; 4096];
            // An ext4 of 2 TiB, by its superblock.
            file[1024 + 4..1024 + 8].copy_from_slice(&(1u32 << 29).to_le_bytes());
            file[1024 + 24] = 2;
            file[1024 + 56..1024 + 58].copy_from_slice(&[0x53, 0xef]);
            std::fs::write(d.join(DISK), &file).unwrap();
            if noted {
                let own = OwnDisk {
                    bytes: 300 << 20,
                    file: lasting_id(&d.join(DISK)),
                    ..Default::default()
                };
                own.write(d).unwrap();
            }
            assert!(replaceable(d) && is_replaced(d) == Some(true));
            for asked in [set_aside as fn(&Path) -> _, |d: &Path| {
                set_aside_asked(&crate::starting::claim(d).unwrap())
            }] {
                let was = OwnDisk::read(d);
                asked(d).unwrap().unwrap().undo().unwrap();
                assert_eq!(OwnDisk::read(d), was);
            }
            let swap = set_aside(d).unwrap().unwrap();
            assert!(!swap.is_damaged(), "{reason}");
            std::fs::write(d.join(DISK), "new").unwrap();
            let kept = swap.done().unwrap();
            assert_eq!(std::fs::read(&kept).unwrap(), file);
            assert!(kept.ends_with("rw-size-not-believed.ext4"));
            // With a `disk` as large it starts.
            std::fs::rename(&kept, d.join(DISK)).unwrap();
            let config = serde_json::json!({ "disk_quota_mb": 2 << 20 }).to_string();
            std::fs::write(d.join("config.json"), config).unwrap();
            assert_ne!(is_replaced(d), Some(true));
        }
    }

    #[test]
    fn a_disk_that_is_not_damaged_stays() {
        let dir = damaged("the shared disk of the sandbox's image is damaged");
        assert!(set_aside(dir.path()).unwrap().is_none());
        assert_eq!(disk(dir.path()), "old");
    }
}
