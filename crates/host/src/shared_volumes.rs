//! Shared volumes: named ext4 disks that the runtime makes, attaches by name
//! and keeps saved versions of (`docs/decisions/shared-volumes.md`).
//!
//! ```text
//! volumes/<name>/volume.json            # as for any disk volume, with "managed": true
//! volumes/<name>/disk.raw               # the disk
//! volumes/<name>/disk.lock              # locked by the VM that writes to it, for its life
//! volumes/<name>/checkpoints/<id>.raw   # a version: a clone of the disk
//! volumes/<name>/checkpoints/<id>.json  # what it is; written last
//! ```
//!
//! The lock is a file of its own because a restore replaces the disk: a lock on
//! that would stay with the old one. The host never reads what is on a disk; it
//! only copies it whole.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nanosb_platform::sparse::{clones, copy_sparse};
use nanosb_platform::sys::try_lock_exclusive;
use nanosb_protocol::{CheckpointReason, VolumeCheckpointInfo};
use uuid::Uuid;

/// The disk of a shared volume in its folder.
pub const DISK_FILE: &str = "disk.raw";
/// The file beside the disk that its writer locks.
pub const LOCK_FILE: &str = runtime_config::VOLUME_LOCK_FILE;
const CHECKPOINTS_DIR: &str = "checkpoints";
/// Held while the volume's files are changed.
const CHANGE_LOCK: &str = "change.lock";

/// Disks are whole MiB, as checkpoints in the cloud need them.
const MIB: u64 = 1 << 20;
/// The smallest disk: ext4's own data takes a few MiB.
const MIN_BYTES: u64 = 64 * MIB;
/// The largest disk a checkpoint in the cloud can hold.
const MAX_BYTES: u64 = 1 << 40;

/// How many versions saved at a stop are kept where one is a clone, which
/// takes only the space of what changed.
const KEEP_CLONES: usize = 10;
/// The same where each is a whole copy.
const KEEP_COPIES: usize = 1;

/// How long to wait for a VM that is just ending, or for another change.
const WAIT: Duration = Duration::from_secs(3);

/// Why something cannot be done with a shared volume.
#[derive(Debug)]
pub enum Error {
    NotFound(String),
    /// A folder or a disk image of the user's.
    NotShared(String),
    InUse(String),
    /// The host cannot clone files, so a disk in use cannot be copied.
    StopFirst(String),
    /// Someone writes to it, and there is no saved version to read.
    NoVersion(String),
    NoCheckpoint {
        volume: String,
        id: String,
    },
    Size(u64),
    Io(PathBuf, io::Error),
}

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Error::NotFound(v) => write!(f, "volume '{v}' not found"),
            Error::NotShared(v) => write!(f, "volume '{v}' is not a shared volume"),
            Error::InUse(v) => write!(
                f,
                "volume '{v}' is in use by another sandbox. Only one can write to it: \
                 stop that one first, attach it read-only, or use a copy"
            ),
            Error::StopFirst(v) => write!(
                f,
                "volume '{v}' is in use, and this file system cannot copy a disk that is \
                 being written: stop the sandbox first"
            ),
            Error::NoVersion(v) => write!(
                f,
                "volume '{v}' is in use and has no saved version yet: save one, or stop the sandbox that uses it"
            ),
            Error::NoCheckpoint { volume, id } => {
                write!(f, "volume '{volume}' has no version '{id}'")
            }
            Error::Size(bytes) => write!(
                f,
                "the size of a shared volume must be whole MiB from 64 MiB to 1 TiB, not {bytes} bytes"
            ),
            Error::Io(path, e) => write!(f, "{}: {e}", path.display()),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io(_, e) => Some(e),
            _ => None,
        }
    }
}

pub type Result<T> = std::result::Result<T, Error>;

fn at(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |e| Error::Io(path.to_path_buf(), e)
}

/// Check the size of a new disk.
pub fn check_size(bytes: u64) -> Result<()> {
    if (MIN_BYTES..=MAX_BYTES).contains(&bytes) && bytes.is_multiple_of(MIB) {
        Ok(())
    } else {
        Err(Error::Size(bytes))
    }
}

/// A shared volume of this host.
#[derive(Debug, Clone)]
pub struct SharedVolume {
    name: String,
    dir: PathBuf,
}

impl SharedVolume {
    /// The shared volume `name` under `root` (`$NANOSB_HOME/volumes`).
    pub fn open(root: &Path, name: &str) -> Result<Self> {
        // The name is one folder below the root, whatever a caller sends.
        let mut parts = Path::new(name).components();
        let one = matches!(parts.next(), Some(std::path::Component::Normal(p)) if p == name);
        if !one || parts.next().is_some() {
            return Err(Error::NotFound(name.into()));
        }
        let dir = root.join(name);
        let meta = match fs::read(dir.join("volume.json")) {
            Ok(b) => b,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Err(Error::NotFound(name.into()))
            }
            Err(e) => return Err(Error::Io(dir.join("volume.json"), e)),
        };
        let managed = serde_json::from_slice::<serde_json::Value>(&meta)
            .is_ok_and(|m| m["managed"].as_bool() == Some(true));
        if !managed {
            return Err(Error::NotShared(name.into()));
        }
        Ok(SharedVolume {
            name: name.into(),
            dir,
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn disk(&self) -> PathBuf {
        self.dir.join(DISK_FILE)
    }

    /// The right to write, or `None` while a VM has it. A VM that is just
    /// ending is waited for.
    fn writer(&self, wait: Duration) -> Result<Option<File>> {
        let path = self.dir.join(LOCK_FILE);
        let deadline = Instant::now() + wait;
        loop {
            let lock = try_lock_exclusive(&path).map_err(at(&path))?;
            if lock.is_some() || Instant::now() >= deadline {
                return Ok(lock);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Fail when another sandbox writes to the volume. The VM that starts
    /// takes the lock itself; this only says so early and clearly.
    pub fn check_free(&self) -> Result<()> {
        match self.writer(WAIT)? {
            Some(_) => Ok(()),
            None => Err(Error::InUse(self.name.clone())),
        }
    }

    /// Keep others from changing the volume's files meanwhile.
    fn change(&self) -> Result<File> {
        let path = self.dir.join(CHANGE_LOCK);
        nanosb_platform::sys::lock_exclusive(&path).map_err(at(&path))
    }

    /// Copy the disk as it is now to the new file `dst`. A disk in use is
    /// cloned in one step after `flush`; it is then what the disk would be
    /// after a power cut, which its journal is made for. Whether the copy is a
    /// clone, and what `flush` said.
    fn capture(
        &self,
        dst: &Path,
        flush: &dyn Fn() -> Option<String>,
    ) -> Result<(bool, Option<String>)> {
        let disk = self.disk();
        let free = self.writer(Duration::ZERO)?;
        let cloned = clones(&disk, dst);
        let mut notice = None;
        if free.is_none() {
            if !cloned {
                return Err(Error::StopFirst(self.name.clone()));
            }
            notice = flush();
        }
        copy_sparse(&disk, dst).map_err(at(dst))?;
        Ok((cloned, notice))
    }

    fn checkpoint_file(&self, id: &str, extension: &str) -> PathBuf {
        self.dir
            .join(CHECKPOINTS_DIR)
            .join(format!("{id}.{extension}"))
    }

    /// Save the present content as a version. `flush` asks the sandbox that
    /// uses the volume to write everything to its disks, and returns what the
    /// user should know when it could not.
    pub fn checkpoint(
        &self,
        reason: CheckpointReason,
        flush: &dyn Fn() -> Option<String>,
    ) -> Result<VolumeCheckpointInfo> {
        let _change = self.change()?;
        self.checkpoint_locked(reason, flush)
    }

    fn checkpoint_locked(
        &self,
        reason: CheckpointReason,
        flush: &dyn Fn() -> Option<String>,
    ) -> Result<VolumeCheckpointInfo> {
        let dir = self.dir.join(CHECKPOINTS_DIR);
        fs::create_dir_all(&dir).map_err(at(&dir))?;
        self.sweep(&dir);
        // Rising with time, so the names sort as the versions do.
        let id = Uuid::now_v7().to_string();
        let raw = self.checkpoint_file(&id, "raw");
        let (cloned, notice) = self.capture(&raw, flush)?;
        let info = VolumeCheckpointInfo {
            id: id.clone(),
            volume: self.name.clone(),
            created_at_ms: chrono::Utc::now().timestamp_millis().max(0) as u64,
            reason,
            disk_bytes: fs::metadata(&raw).map_err(at(&raw))?.len(),
            notice,
        };
        let json = self.checkpoint_file(&id, "json");
        let tmp = self.checkpoint_file(&id, "tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(&info).unwrap_or_default())
            .and_then(|()| fs::rename(&tmp, &json))
            .map_err(at(&json))?;
        if reason == CheckpointReason::Stop {
            self.prune(if cloned { KEEP_CLONES } else { KEEP_COPIES })?;
        }
        Ok(info)
    }

    /// Remove what a save left that was cut short: no JSON names it.
    fn sweep(&self, dir: &Path) {
        for entry in fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let left = path.extension().is_some_and(|e| e == "tmp")
                || (path.extension().is_some_and(|e| e == "raw")
                    && !path.with_extension("json").exists());
            if left {
                let _ = fs::remove_file(path);
            }
        }
    }

    /// The saved versions, newest first.
    pub fn checkpoints(&self) -> Result<Vec<VolumeCheckpointInfo>> {
        let dir = self.dir.join(CHECKPOINTS_DIR);
        let entries = match fs::read_dir(&dir) {
            Ok(e) => e,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            Err(e) => return Err(Error::Io(dir, e)),
        };
        let mut out: Vec<VolumeCheckpointInfo> = Vec::new();
        for entry in entries {
            let path = entry.map_err(at(&dir))?.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let bytes = fs::read(&path).map_err(at(&path))?;
            out.push(serde_json::from_slice(&bytes).map_err(|e| Error::Io(path, e.into()))?);
        }
        out.sort_by(|a, b| b.id.cmp(&a.id));
        Ok(out)
    }

    /// Keep the `keep` newest versions that were saved at a stop.
    fn prune(&self, keep: usize) -> Result<()> {
        let stops = self.checkpoints()?.into_iter();
        for old in stops
            .filter(|c| c.reason == CheckpointReason::Stop)
            .skip(keep)
        {
            // The JSON first: a version is there whole or not at all.
            for extension in ["json", "raw"] {
                let path = self.checkpoint_file(&old.id, extension);
                fs::remove_file(&path).map_err(at(&path))?;
            }
        }
        Ok(())
    }

    /// Make the version `id` the content of the volume, which nobody may use.
    /// What it holds now is saved first.
    pub fn restore(&self, id: &str) -> Result<()> {
        let _change = self.change()?;
        let known = self.checkpoints()?.iter().any(|c| c.id == id);
        if !known {
            return Err(Error::NoCheckpoint {
                volume: self.name.clone(),
                id: id.into(),
            });
        }
        // Not held while the present content is saved, which takes it too. The
        // change lock is held, and a VM that starts in between is found below.
        self.check_free()?;
        self.checkpoint_locked(CheckpointReason::Manual, &|| None)?;
        let Some(_writer) = self.writer(Duration::ZERO)? else {
            return Err(Error::InUse(self.name.clone()));
        };
        let new = self.dir.join("disk.new");
        copy_sparse(&self.checkpoint_file(id, "raw"), &new).map_err(at(&new))?;
        let disk = self.disk();
        fs::rename(&new, &disk).map_err(at(&disk))
    }

    /// Copy the present content to the new file `dst`: the disk of a new
    /// volume.
    pub fn copy_to(&self, dst: &Path, flush: &dyn Fn() -> Option<String>) -> Result<()> {
        let _change = self.change()?;
        self.capture(dst, flush).map(|_| ())
    }

    /// Make a private disk at `dst` for a sandbox that only reads the volume:
    /// the present content, or the newest version while someone writes.
    pub fn reader_disk(&self, dst: &Path) -> Result<()> {
        let _change = self.change()?;
        let source = match self.writer(Duration::ZERO)? {
            Some(lock) => (self.disk(), Some(lock)),
            None => {
                let newest = self.checkpoints()?.into_iter().next();
                let newest = newest.ok_or_else(|| Error::NoVersion(self.name.clone()))?;
                (self.checkpoint_file(&newest.id, "raw"), None)
            }
        };
        copy_sparse(&source.0, dst).map_err(at(dst)).map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SIZE: u64 = 64 * MIB;

    fn volume(root: &Path, name: &str) -> SharedVolume {
        let dir = root.join(name);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("volume.json"), r#"{"managed":true}"#).unwrap();
        let disk = File::create(dir.join(DISK_FILE)).unwrap();
        disk.set_len(SIZE).unwrap();
        SharedVolume::open(root, name).unwrap()
    }

    fn write(v: &SharedVolume, text: &str) {
        use std::io::Write;
        let mut f = File::options().write(true).open(v.disk()).unwrap();
        f.write_all(text.as_bytes()).unwrap();
    }

    fn read(path: &Path) -> String {
        use std::io::Read;
        let mut b = [0; 5];
        File::open(path).unwrap().read_exact(&mut b).unwrap();
        String::from_utf8(b.to_vec()).unwrap()
    }

    fn save(v: &SharedVolume, reason: CheckpointReason) -> VolumeCheckpointInfo {
        v.checkpoint(reason, &|| None).unwrap()
    }

    /// As the VM that writes to it.
    fn use_it(v: &SharedVolume) -> File {
        try_lock_exclusive(&v.dir.join(LOCK_FILE)).unwrap().unwrap()
    }

    #[test]
    fn only_shared_volumes_open() {
        let root = tempfile::tempdir().unwrap();
        volume(root.path(), "a");
        fs::create_dir(root.path().join("old")).unwrap();
        fs::write(root.path().join("old/volume.json"), r#"{"dir":"/x"}"#).unwrap();
        let open = |n: &str| SharedVolume::open(root.path(), n);
        assert_eq!(open("a").unwrap().name(), "a");
        assert!(matches!(open("old"), Err(Error::NotShared(_))));
        for name in ["none", "", ".", "..", "a/../a", "a/", "/a"] {
            assert!(matches!(open(name), Err(Error::NotFound(_))), "{name:?}");
        }
    }

    #[test]
    fn sizes() {
        for good in [64 * MIB, 65 * MIB, 1 << 40] {
            check_size(good).unwrap();
        }
        for bad in [0, 63 * MIB, 64 * MIB + 1, (1 << 40) + MIB] {
            assert!(matches!(check_size(bad), Err(Error::Size(_))), "{bad}");
        }
    }

    #[test]
    fn a_version_comes_back_and_the_present_content_is_kept() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        write(&v, "first");
        let first = save(&v, CheckpointReason::Manual);
        assert_eq!((first.disk_bytes, first.notice.as_deref()), (SIZE, None));
        write(&v, "later");
        v.restore(&first.id).unwrap();
        assert_eq!(read(&v.disk()), "first");
        let versions = v.checkpoints().unwrap();
        assert_eq!(versions.len(), 2);
        assert_eq!(versions[1], first);
        assert_eq!(read(&v.checkpoint_file(&versions[0].id, "raw")), "later");
        assert!(matches!(v.restore("x"), Err(Error::NoCheckpoint { .. })));
        assert!(matches!(v.restore("../a"), Err(Error::NoCheckpoint { .. })));
    }

    #[test]
    fn a_volume_in_use_is_not_restored() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        let first = save(&v, CheckpointReason::Manual);
        let vm = use_it(&v);
        assert!(matches!(v.restore(&first.id), Err(Error::InUse(_))));
        assert!(matches!(v.check_free(), Err(Error::InUse(_))));
        assert_eq!(v.checkpoints().unwrap().len(), 1);
        // One that is just ending is waited for.
        let ends = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(vm);
        });
        v.check_free().unwrap();
        ends.join().unwrap();
    }

    /// Saving a volume in use flushes it first, and needs a clone.
    #[test]
    fn a_volume_in_use_is_cloned_or_refused() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        write(&v, "first");
        let _vm = use_it(&v);
        let saved = v.checkpoint(CheckpointReason::Manual, &|| {
            write(&v, "flush");
            Some("not all".into())
        });
        if clones(&v.disk(), &root.path().join("probe")) {
            let saved = saved.unwrap();
            assert_eq!(saved.notice.as_deref(), Some("not all"));
            assert_eq!(read(&v.checkpoint_file(&saved.id, "raw")), "flush");
        } else {
            assert!(matches!(saved, Err(Error::StopFirst(_))));
            assert!(v.checkpoints().unwrap().is_empty());
        }
    }

    #[test]
    fn a_reader_gets_the_disk_or_the_newest_version() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        let dst = root.path().join("reader.raw");
        write(&v, "first");
        v.reader_disk(&dst).unwrap();
        assert_eq!(read(&dst), "first");
        let vm = use_it(&v);
        assert!(matches!(v.reader_disk(&dst), Err(Error::NoVersion(_))));
        drop(vm);
        save(&v, CheckpointReason::Manual);
        write(&v, "later");
        save(&v, CheckpointReason::Manual);
        write(&v, "dirty");
        let _vm = use_it(&v);
        v.reader_disk(&dst).unwrap();
        assert_eq!(read(&dst), "later");
    }

    #[test]
    fn old_stops_go_and_what_was_asked_for_stays() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        let asked = save(&v, CheckpointReason::Manual);
        let keep = match clones(&v.disk(), &root.path().join("probe")) {
            true => KEEP_CLONES,
            false => KEEP_COPIES,
        };
        let stops: Vec<_> = (0..keep + 2)
            .map(|_| save(&v, CheckpointReason::Stop).id)
            .collect();
        let left: Vec<_> = v.checkpoints().unwrap().into_iter().map(|c| c.id).collect();
        let mut want: Vec<_> = stops[2..].iter().rev().cloned().collect();
        want.push(asked.id);
        assert_eq!(left, want);
        let files = fs::read_dir(v.dir.join(CHECKPOINTS_DIR)).unwrap().count();
        assert_eq!(files, 2 * (keep + 1));
    }

    #[test]
    fn a_save_that_was_cut_short_is_no_version() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        let good = save(&v, CheckpointReason::Manual);
        fs::write(v.checkpoint_file("half", "raw"), "x").unwrap();
        fs::write(v.checkpoint_file("half", "tmp"), "x").unwrap();
        assert_eq!(v.checkpoints().unwrap(), [good]);
        save(&v, CheckpointReason::Manual);
        assert!(!v.checkpoint_file("half", "raw").exists());
        assert!(!v.checkpoint_file("half", "tmp").exists());
    }
}
