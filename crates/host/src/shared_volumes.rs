//! Shared volumes: named ext4 disks that the runtime makes, attaches by name
//! and keeps saved versions of (`docs/decisions/shared-volumes.md`).
//!
//! ```text
//! volumes/<name>/volume.json            # as for any disk volume, with "managed": true
//! volumes/<name>/disk.raw               # the disk
//! volumes/<name>/disk.lock              # locked by the VM that writes to it, for its life
//! volumes/<name>/hold.json              # while it is there, nobody writes to the volume
//! volumes/<name>/keep.json              # while it is there, the volume is not removed
//! volumes/<name>/checkpoints/<id>.raw   # a version: a clone of the disk
//! volumes/<name>/checkpoints/<id>.json  # what it is; written last
//! ```
//!
//! The lock is a file of its own because a restore replaces the disk: a lock on
//! that would stay with the old one. The host never reads what is on a disk; it
//! only copies it whole.

use std::fs::{self, File};
use std::io::{self, Write};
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
/// Held while the volume's files are changed. A start waits for it.
const CHANGE_LOCK: &str = runtime_config::VOLUME_CHANGE_LOCK_FILE;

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
    /// Somebody holds it ([`SharedVolume::hold`]), for this reason.
    Held {
        volume: String,
        reason: String,
    },
    /// Somebody keeps it from being removed ([`Hold::Remove`]), for this reason.
    Kept {
        volume: String,
        reason: String,
    },
    /// A hold without a reason says nothing to whoever finds it.
    NoReason,
    /// The host cannot clone files, so a disk in use cannot be copied.
    StopFirst(String),
    /// Someone writes to it, and there is no saved version to read.
    NoVersion(String),
    NoCheckpoint {
        volume: String,
        id: String,
    },
    Size(u64),
    /// Its disk has this size, and the one asked for is not larger.
    NotLarger {
        volume: String,
        now: u64,
        asked: u64,
    },
    /// The work on its file system failed; the volume is as it was.
    Helper {
        volume: String,
        reason: String,
    },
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
            Error::Held { volume, reason } => write!(
                f,
                "volume '{volume}' is held, so nothing can write to it: {reason}. \
                 To end that by hand: nanosb volume release {}",
                nanosb_platform::shell::word_or(volume, "name")
            ),
            Error::Kept { volume, reason } => write!(
                f,
                "volume '{volume}' is held, so it is not removed: {reason}. \
                 To end that by hand: nanosb volume release {}",
                nanosb_platform::shell::word_or(volume, "name")
            ),
            Error::NoReason => write!(f, "a hold needs a reason, for whoever finds it"),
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
            Error::NotLarger { volume, now, asked } => write!(
                f,
                "volume '{volume}' has {} MiB, and a volume can only grow: {} MiB is not more",
                now / MIB,
                asked / MIB
            ),
            Error::Helper { volume, reason } => write!(f, "volume '{volume}': {reason}"),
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

/// [`copy_sparse`] that leaves no half copy behind: on a full disk it would
/// keep the space that others need.
fn copy(src: &Path, dst: &Path) -> Result<()> {
    copy_sparse(src, dst).map_err(|e| {
        let _ = fs::remove_file(dst);
        Error::Io(dst.to_path_buf(), e)
    })?;
    Ok(())
}

/// Check the size of a new disk.
pub fn check_size(bytes: u64) -> Result<()> {
    if (MIN_BYTES..=MAX_BYTES).contains(&bytes) && bytes.is_multiple_of(MIB) {
        Ok(())
    } else {
        Err(Error::Size(bytes))
    }
}

/// What a hold keeps others from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hold {
    /// Writing to the volume, and so also removing it.
    Write,
    /// Only removing it. Sandboxes write to it as before.
    Remove,
}

impl Hold {
    fn file(self) -> &'static str {
        match self {
            Hold::Write => runtime_config::VOLUME_HOLD_FILE,
            Hold::Remove => runtime_config::VOLUME_KEEP_FILE,
        }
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

    /// How large the disk is. Its file can be shorter ([`runtime_config::mend_disk`]).
    fn size(&self) -> Result<u64> {
        let disk = self.disk();
        let file = fs::metadata(&disk).map_err(at(&disk))?.len();
        Ok(file.max(runtime_config::shared_volume_bytes(&disk).unwrap_or(0)))
    }

    /// Note that the disk is `bytes` large now.
    fn set_size(&self, bytes: u64) -> Result<()> {
        let path = self.dir.join("volume.json");
        let mut meta: serde_json::Value = fs::read(&path)
            .and_then(|b| Ok(serde_json::from_slice(&b)?))
            .map_err(at(&path))?;
        meta["quota_bytes"] = bytes.into();
        let tmp = self.dir.join("volume.tmp");
        serde_json::to_vec_pretty(&meta)
            .map_err(io::Error::from)
            .and_then(|b| {
                let mut f = File::create(&tmp)?;
                f.write_all(&b)?;
                f.sync_all()
            })
            .and_then(|()| nanosb_platform::fs::replace_file(&tmp, &path))
            .map_err(at(&path))
    }

    /// Copy the disk whole to the new file `dst`.
    fn copy_disk(&self, dst: &Path) -> Result<()> {
        copy(&self.disk(), dst)?;
        runtime_config::mend_disk(dst, self.size()?).map_err(at(dst))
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
    /// takes the lock itself; this only says so early and clearly. A save that
    /// is going on is waited for: after a stop it can take long where a version
    /// is a whole copy.
    pub fn check_free(&self) -> Result<()> {
        let _change = self.change()?;
        self.take(WAIT).map(|_| ())
    }

    /// Whether a VM writes to the volume now.
    pub fn in_use(&self) -> Result<bool> {
        Ok(self.writer(Duration::from_millis(500))?.is_none())
    }

    /// The right to write, or [`Error::InUse`], or [`Error::Held`].
    fn take(&self, wait: Duration) -> Result<File> {
        let writer = self.lock_free(wait)?;
        match self.held(Hold::Write) {
            Some(reason) => Err(self.refusal(Hold::Write, reason)),
            None => Ok(writer),
        }
    }

    /// The lock of the writer, whether the volume is held or not.
    fn lock_free(&self, wait: Duration) -> Result<File> {
        self.writer(wait)?
            .ok_or_else(|| Error::InUse(self.name.clone()))
    }

    /// Why the volume is held now ([`SharedVolume::hold`]). `None`: it is not.
    pub fn held(&self, hold: Hold) -> Option<String> {
        match hold {
            Hold::Write => runtime_config::volume_hold(&self.disk()),
            Hold::Remove => runtime_config::volume_keep(&self.disk()),
        }
    }

    fn refusal(&self, hold: Hold, reason: String) -> Error {
        let volume = self.name.clone();
        match hold {
            Hold::Write => Error::Held { volume, reason },
            Hold::Remove => Error::Kept { volume, reason },
        }
    }

    /// Keep everybody from writing to the volume, or only from removing it, also after a
    /// restart of the host, until [`SharedVolume::release`]. It can always be read, saved
    /// and copied. Refused while it is held for another `reason`, and [`Hold::Write`]
    /// while somebody writes to it.
    pub fn hold(&self, hold: Hold, reason: &str) -> Result<()> {
        let reason = runtime_config::one_line(reason, runtime_config::MAX_HOLD_REASON);
        if reason.is_empty() {
            return Err(Error::NoReason);
        }
        let _change = self.change()?;
        // A VM takes this lock before it looks for a hold.
        let _writer = match hold {
            Hold::Write => Some(self.lock_free(WAIT)?),
            Hold::Remove => None,
        };
        match self.held(hold) {
            Some(now) if now == reason => return Ok(()),
            Some(now) => return Err(self.refusal(hold, now)),
            None => {}
        }
        let path = self.dir.join(hold.file());
        let tmp = self.dir.join("hold.tmp");
        serde_json::to_vec_pretty(&runtime_config::VolumeHold { reason })
            .map_err(io::Error::from)
            .and_then(|b| {
                let mut f = File::create(&tmp)?;
                f.write_all(&b)?;
                f.sync_all()
            })
            .and_then(|()| nanosb_platform::fs::replace_file(&tmp, &path))
            .map_err(at(&path))
    }

    /// End a hold, whoever set it. Whether there was one.
    pub fn release(&self, hold: Hold) -> Result<bool> {
        let _change = self.change()?;
        let path = self.dir.join(hold.file());
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(e) => Err(Error::Io(path, e)),
        }
    }

    /// Delete the volume with its versions. Nobody may use it.
    pub fn remove(self) -> Result<()> {
        let change = self.change()?;
        if let Some(reason) = self.held(Hold::Remove) {
            return Err(self.refusal(Hold::Remove, reason));
        }
        let writer = self.take(WAIT)?;
        // Without these two nothing can start with it any more, so the locks
        // can go: Windows does not delete a folder with an open file in it.
        for file in ["volume.json", DISK_FILE] {
            let path = self.dir.join(file);
            fs::remove_file(&path).map_err(at(&path))?;
        }
        drop((writer, change));
        fs::remove_dir_all(&self.dir).map_err(at(&self.dir))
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
        self.copy_disk(dst)?;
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
        // All of it is on the disk before an older version may go.
        let json = self.checkpoint_file(&id, "json");
        let tmp = self.checkpoint_file(&id, "tmp");
        let bytes =
            serde_json::to_vec_pretty(&info).map_err(|e| Error::Io(json.clone(), e.into()))?;
        File::options()
            .write(true)
            .open(&raw)
            .and_then(|f| f.sync_all())
            .map_err(at(&raw))?;
        File::create(&tmp)
            .and_then(|mut f| f.write_all(&bytes).and_then(|()| f.sync_all()))
            .and_then(|()| nanosb_platform::fs::replace_file(&tmp, &json))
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

    /// The saved versions, newest first. One that cannot be read is left out,
    /// and its files are kept: the others can still be used.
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
            match serde_json::from_slice(&bytes) {
                Ok(info) => out.push(info),
                Err(e) => eprintln!("nanosb: {} is no version: {e}", path.display()),
            }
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
        drop(self.take(WAIT)?);
        self.checkpoint_locked(CheckpointReason::Manual, &|| None)?;
        let _writer = self.take(Duration::ZERO)?;
        let new = self.dir.join("disk.new");
        copy(&self.checkpoint_file(id, "raw"), &new)?;
        File::options()
            .write(true)
            .open(&new)
            .and_then(|f| f.sync_all())
            .map_err(at(&new))?;
        let disk = self.disk();
        let bytes = fs::metadata(&new).map_err(at(&new))?.len();
        nanosb_platform::fs::replace_file(&new, &disk).map_err(at(&disk))?;
        // It was larger or smaller then, if the volume has grown since.
        self.set_size(bytes)
    }

    /// Make the disk `bytes` large. Nobody may use the volume. `resize` has the
    /// file system take the new space on a copy, made at `work` in the same file
    /// system as the volumes: only when that is done does the copy become the disk.
    pub fn grow(
        &self,
        bytes: u64,
        work: &Path,
        resize: &dyn Fn(&Path) -> std::result::Result<(), String>,
    ) -> Result<()> {
        check_size(bytes)?;
        let _change = self.change()?;
        let _writer = self.take(WAIT)?;
        let now = self.size()?;
        if bytes <= now {
            return Err(Error::NotLarger {
                volume: self.name.clone(),
                now,
                asked: bytes,
            });
        }
        self.copy_disk(work)?;
        runtime_config::mend_disk(work, bytes).map_err(at(work))?;
        resize(work).map_err(|reason| Error::Helper {
            volume: self.name.clone(),
            reason,
        })?;
        File::options()
            .write(true)
            .open(work)
            .and_then(|f| f.sync_all())
            .map_err(at(work))?;
        let disk = self.disk();
        nanosb_platform::fs::replace_file(work, &disk).map_err(at(&disk))?;
        self.set_size(bytes)
    }

    /// Copy the present content to the new file `dst`: the disk of a new
    /// volume.
    pub fn copy_to(&self, dst: &Path, flush: &dyn Fn() -> Option<String>) -> Result<()> {
        let _change = self.change()?;
        self.capture(dst, flush).map(|_| ())
    }

    /// Copy the version `id` to the new file `dst`. It is not removed meanwhile.
    pub fn copy_version_to(&self, id: &str, dst: &Path) -> Result<()> {
        let _change = self.change()?;
        let versions = self.checkpoints()?;
        let version = versions.iter().find(|c| c.id == id);
        let version = version.ok_or_else(|| Error::NoCheckpoint {
            volume: self.name.clone(),
            id: id.into(),
        })?;
        copy(&self.checkpoint_file(id, "raw"), dst)?;
        runtime_config::mend_disk(dst, version.disk_bytes).map_err(at(dst))
    }

    /// Make a private disk at `dst` for a sandbox that only reads the volume:
    /// the present content, or the newest version while someone writes.
    pub fn reader_disk(&self, dst: &Path) -> Result<()> {
        let _change = self.change()?;
        match self.writer(Duration::ZERO)? {
            Some(_lock) => self.copy_disk(dst),
            None => {
                let newest = self.checkpoints()?.into_iter().next();
                let newest = newest.ok_or_else(|| Error::NoVersion(self.name.clone()))?;
                copy(&self.checkpoint_file(&newest.id, "raw"), dst)
            }
        }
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

    #[test]
    fn a_held_volume_is_read_and_not_written() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        write(&v, "first");
        let first = save(&v, CheckpointReason::Manual);
        for none in ["", " \n\u{1b}"] {
            assert!(
                matches!(v.hold(Hold::Write, none), Err(Error::NoReason)),
                "{none:?}"
            );
        }
        // Not while somebody writes, and then nothing is changed.
        let vm = use_it(&v);
        assert!(matches!(v.hold(Hold::Write, "moved"), Err(Error::InUse(_))));
        assert_eq!(
            (v.held(Hold::Write), v.release(Hold::Write).unwrap()),
            (None, false)
        );
        drop(vm);

        v.hold(Hold::Write, "moved\nto \u{1b}[31manother\u{202e} place")
            .unwrap();
        let reason = "moved to [31manother place";
        // Asked of the disk, as after a restart.
        let v = SharedVolume::open(root.path(), "a").unwrap();
        assert_eq!(v.held(Hold::Write).as_deref(), Some(reason));
        v.hold(Hold::Write, reason).unwrap();
        let held = |e: Result<()>| match e.unwrap_err() {
            Error::Held { reason: r, .. } => assert_eq!(r, reason),
            e => panic!("{e}"),
        };
        held(v.hold(Hold::Write, "something else"));
        held(v.check_free());
        held(v.restore(&first.id));
        held(v.grow(2 * SIZE, &root.path().join("work"), &|_| {
            panic!("worked on")
        }));
        held(v.clone().remove());
        assert_eq!(read(&v.disk()), "first");
        assert!(!v.in_use().unwrap());
        assert_eq!(v.checkpoints().unwrap(), [first]);
        // Reading goes on.
        let dst = root.path().join("dst");
        v.reader_disk(&dst).unwrap();
        v.copy_to(&dst, &|| None).unwrap();
        save(&v, CheckpointReason::Manual);

        assert!(v.release(Hold::Write).unwrap());
        v.check_free().unwrap();
        fs::write(v.dir.join(runtime_config::VOLUME_HOLD_FILE), "{").unwrap();
        assert!(matches!(v.check_free(), Err(Error::Held { .. })));
        assert!(v.release(Hold::Write).unwrap());
        v.remove().unwrap();
    }

    #[test]
    fn a_volume_that_is_kept_is_used_and_not_removed() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        // Also while a sandbox writes, and beside the other hold.
        let vm = use_it(&v);
        v.hold(Hold::Remove, "its backup is not done").unwrap();
        drop(vm);
        v.check_free().unwrap();
        let version = save(&v, CheckpointReason::Manual);
        v.restore(&version.id).unwrap();
        v.hold(Hold::Write, "moved").unwrap();
        assert!(v.release(Hold::Write).unwrap());
        let e = v.clone().remove().unwrap_err().to_string();
        assert!(
            e.contains("not removed: its backup is not done") && e.contains("volume release a"),
            "{e}"
        );
        assert!(v.disk().exists());
        fs::write(v.dir.join(runtime_config::VOLUME_KEEP_FILE), "").unwrap();
        assert!(matches!(v.clone().remove(), Err(Error::Kept { .. })));
        assert!(v.release(Hold::Remove).unwrap());
        assert!(!v.release(Hold::Remove).unwrap());
        v.remove().unwrap();
    }

    #[test]
    fn a_version_is_copied_whole() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        write(&v, "first");
        let first = save(&v, CheckpointReason::Stop);
        write(&v, "later");
        // libkrun cut the file of the version, too.
        let raw = File::options()
            .write(true)
            .open(v.checkpoint_file(&first.id, "raw"));
        raw.unwrap().set_len(MIB).unwrap();
        let dst = root.path().join("dst");
        v.copy_version_to(&first.id, &dst).unwrap();
        assert_eq!(read(&dst), "first");
        assert_eq!(fs::metadata(&dst).unwrap().len(), SIZE);
        for none in ["x", "../a"] {
            let e = v.copy_version_to(none, &dst);
            assert!(matches!(e, Err(Error::NoCheckpoint { .. })));
        }
    }

    /// The file is shorter after a guest freed the end of the disk.
    #[test]
    fn a_disk_that_was_cut_is_copied_whole() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        v.set_size(SIZE).unwrap();
        write(&v, "first");
        let cut = |bytes| {
            let disk = File::options().write(true).open(v.disk()).unwrap();
            disk.set_len(bytes).unwrap();
        };
        let len = |p: &Path| fs::metadata(p).unwrap().len();
        cut(MIB);
        let saved = save(&v, CheckpointReason::Manual);
        assert_eq!(saved.disk_bytes, SIZE);
        let copied = root.path().join("copy");
        v.reader_disk(&copied).unwrap();
        assert_eq!((len(&copied), read(&copied).as_str()), (SIZE, "first"));
        let e = v.grow(SIZE, &copied, &|_| panic!("worked on"));
        assert!(matches!(e, Err(Error::NotLarger { now: SIZE, .. })));

        // After a larger size, an earlier version has its own again.
        v.grow(2 * SIZE, &copied, &|_| Ok(())).unwrap();
        cut(MIB);
        assert_eq!(v.size().unwrap(), 2 * SIZE);
        v.restore(&saved.id).unwrap();
        assert_eq!((v.size().unwrap(), len(&v.disk())), (SIZE, SIZE));
        assert_eq!(v.checkpoints().unwrap()[0].disk_bytes, 2 * SIZE);
        SharedVolume::open(root.path(), "a").unwrap();
    }

    #[test]
    fn a_disk_grows_on_a_copy() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        write(&v, "first");
        let work = root.path().join("work");
        let len = || fs::metadata(v.disk()).unwrap().len();
        let done = |disk: &Path| {
            assert_eq!(fs::metadata(disk).unwrap().len(), 2 * SIZE);
            assert_eq!(len(), SIZE, "the volume itself is not worked on");
            Ok(())
        };
        for small in [SIZE, SIZE - MIB] {
            let refused = v.grow(small, &work, &|_| panic!("worked on"));
            match refused {
                Err(Error::NotLarger { now: SIZE, .. }) | Err(Error::Size(_)) => {}
                other => panic!("{other:?}"),
            }
        }
        let e = v.grow(2 * SIZE, &work, &|_| Err("damaged".into()));
        assert_eq!(e.unwrap_err().to_string(), "volume 'a': damaged");
        assert_eq!((read(&v.disk()).as_str(), len()), ("first", SIZE));
        let vm = use_it(&v);
        let e = v.grow(2 * SIZE, &work, &|_| panic!("worked on"));
        assert!(matches!(e, Err(Error::InUse(_))));
        drop(vm);
        v.grow(2 * SIZE, &work, &done).unwrap();
        assert_eq!((read(&v.disk()).as_str(), len()), ("first", 2 * SIZE));
        assert!(!work.exists());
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

    /// One damaged note does not take the other versions, nor the next saves.
    #[test]
    fn a_damaged_note_hides_only_its_version() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        let lost = save(&v, CheckpointReason::Stop);
        fs::write(v.checkpoint_file(&lost.id, "json"), "").unwrap();
        let good = save(&v, CheckpointReason::Stop);
        assert_eq!(v.checkpoints().unwrap(), std::slice::from_ref(&good));
        v.restore(&good.id).unwrap();
        assert!(v.checkpoint_file(&lost.id, "raw").exists());
    }

    #[test]
    fn a_volume_is_removed_when_it_is_free() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        save(&v, CheckpointReason::Manual);
        let vm = use_it(&v);
        assert!(matches!(v.clone().remove(), Err(Error::InUse(_))));
        assert!(v.disk().exists());
        drop(vm);
        v.remove().unwrap();
        assert!(!root.path().join("a").exists());
    }

    /// Whoever wants the volume waits for a save, however long it takes.
    #[test]
    fn a_save_that_is_going_on_is_waited_for() {
        let root = tempfile::tempdir().unwrap();
        let v = volume(root.path(), "a");
        let (change, writer) = (v.change().unwrap(), use_it(&v));
        let save = std::thread::spawn(move || {
            std::thread::sleep(WAIT + Duration::from_millis(300));
            drop((writer, change));
        });
        v.check_free().unwrap();
        save.join().unwrap();
    }
}
