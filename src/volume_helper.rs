//! What needs a volume's file system while no sandbox has it: list the files that
//! look like secrets, export a disk without what was deleted, grow a disk, copy an
//! old volume into a shared one (`docs/decisions/shared-volumes.md`, "The helper
//! VM"). The work is done on a private copy, by a VM of its own
//! ([`runtime::runtime::volume_vm`]).

use std::fs::File;
use std::path::{Path, PathBuf};

use nanosb_host::shared_volumes;
use nanosb_protocol::VolumeInfo;
use runtime::config::volume_helper::{Answer, Job, SecretFiles};
use runtime::runtime::volume_vm::{self, UsersImage};

use crate::host_volumes::flush_users;
use crate::supervisor::guest_text;
use crate::supervisor::volumes::{VolumeError, VolumeRegistry};

/// The helpers' folder beside the volumes, so that a disk can be cloned into it
/// and moved out of it.
const WORK_DIR: &str = ".helper";
/// In it, locked while someone looks what is there; in the folder of a helper,
/// locked as long as that works.
const LOCK: &str = "lock";

/// The private folder of one helper. It goes with this.
struct Work {
    dir: PathBuf,
    lock: Option<File>,
}

impl Work {
    /// A new one below the folder of the volumes. What helpers that were killed
    /// left there is removed.
    fn new(volumes: &Path) -> std::io::Result<Work> {
        let all = volumes.join(WORK_DIR);
        std::fs::create_dir_all(&all)?;
        let _one_at_a_time = nanosb_platform::sys::lock_exclusive(&all.join(LOCK))?;
        for entry in std::fs::read_dir(&all)? {
            let left = entry?.path();
            if !left.is_dir() {
                continue;
            }
            let lock = nanosb_platform::sys::try_lock_exclusive(&left.join(LOCK))?;
            if lock.is_some() {
                drop(lock);
                std::fs::remove_dir_all(&left)?;
            }
        }
        let dir = all.join(uuid::Uuid::new_v4().to_string());
        std::fs::create_dir(&dir)?;
        let lock = nanosb_platform::sys::try_lock_exclusive(&dir.join(LOCK))?;
        Ok(Work { dir, lock })
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.join(name)
    }

    /// Have the helper do `job` on `disk`.
    fn run(&self, job: &Job, disk: &Path, from: Option<&UsersImage>) -> Result<Answer, String> {
        let agent = nanosb_host::deploy::exec_agent_path()
            .ok_or("the guest agent (exec-agent) is missing: install nanosandbox again")?;
        // Every word of a failure can be the guest's.
        match volume_vm::run(job, disk, from, &self.dir, &agent) {
            Ok(Answer::Failed(e)) | Err(e) => Err(guest_text::clean(&e)),
            Ok(answer) => Ok(answer),
        }
    }

    /// [`Work::run`] for a job that has nothing to tell.
    fn done(&self, job: &Job, disk: &Path, from: Option<&UsersImage>) -> Result<(), String> {
        match self.run(job, disk, from)? {
            Answer::Done => Ok(()),
            _ => Err("the volume helper gave the answer to another question".into()),
        }
    }
}

impl Drop for Work {
    fn drop(&mut self) {
        // Windows does not delete a folder with an open file in it.
        drop(self.lock.take());
        if let Err(e) = std::fs::remove_dir_all(&self.dir) {
            eprintln!("nanosb: cannot remove {}: {e}", self.dir.display());
        }
    }
}

fn work(registry: &VolumeRegistry) -> Result<Work, VolumeError> {
    Work::new(registry.root()).map_err(VolumeError::Io)
}

/// The files of the shared volume `name` that look like secrets, as it is now:
/// a copy is looked through, also while a sandbox under `sandboxes` uses the volume.
pub fn secrets(
    registry: &VolumeRegistry,
    sandboxes: &Path,
    name: &str,
) -> Result<SecretFiles, VolumeError> {
    let volume = registry.shared(name)?;
    let work = work(registry)?;
    let disk = work.path("disk.raw");
    volume.copy_to(&disk, &|| flush_users(sandboxes, &volume.disk()))?;
    secrets_in(&work, &disk).map_err(|reason| {
        VolumeError::Shared(shared_volumes::Error::Helper {
            volume: name.into(),
            reason,
        })
    })
}

fn secrets_in(work: &Work, disk: &Path) -> Result<SecretFiles, String> {
    match work.run(&Job::Secrets, disk, None)? {
        Answer::Secrets(found) => Ok(SecretFiles {
            paths: found.paths.iter().map(|p| guest_text::clean(p)).collect(),
            more: found.more,
        }),
        _ => Err("the volume helper gave the answer to another question".into()),
    }
}

/// A disk that [`export`] made.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Exported {
    pub volume: String,
    /// The saved version it is of; `None`: the content of that moment.
    pub version: Option<String>,
    pub file: PathBuf,
    pub disk_bytes: u64,
    /// The files in it that look like secrets. They are in it: the user is told.
    pub secrets: SecretFiles,
    /// What the user should know when a sandbox could not write everything first.
    pub notice: Option<String>,
}

/// Write the disk of the shared volume `name`, or of its saved version `version`, to the
/// new file `to`, without what was deleted: its journal is replayed, and the blocks that
/// no file uses are holes. The work is done on a copy, which becomes `to` only when all
/// of it is done, so there is no file after an error.
pub fn export(
    registry: &VolumeRegistry,
    sandboxes: &Path,
    name: &str,
    version: Option<&str>,
    to: &Path,
) -> Result<Exported, VolumeError> {
    let volume = registry.shared(name)?;
    let io = |path: &Path, e| VolumeError::Shared(shared_volumes::Error::Io(path.into(), e));
    let taken = || io(to, std::io::ErrorKind::AlreadyExists.into());
    if to.symlink_metadata().is_ok() {
        return Err(taken());
    }
    // A folder that only the user can open, beside the new file: early, as the rest
    // takes long.
    let beside = match to.parent() {
        Some(p) if p != Path::new("") => p,
        _ => Path::new("."),
    };
    let private = tempfile::Builder::new()
        .prefix(".nanosb-export-")
        .tempdir_in(beside)
        .map_err(|e| io(beside, e))?;

    let work = work(registry)?;
    let disk = work.path("disk.raw");
    let notice = std::cell::RefCell::new(None);
    match version {
        Some(id) => volume.copy_version_to(id, &disk)?,
        None => volume.copy_to(&disk, &|| {
            let told = flush_users(sandboxes, &volume.disk());
            notice.borrow_mut().clone_from(&told);
            told
        })?,
    }
    let secrets = work
        .done(&Job::Clean, &disk, None)
        .and_then(|()| secrets_in(&work, &disk))
        .map_err(|reason| {
            VolumeError::Shared(shared_volumes::Error::Helper {
                volume: name.into(),
                reason,
            })
        })?;

    let new = private.path().join("disk.raw");
    nanosb_platform::sparse::copy_sparse(&disk, &new).map_err(|e| io(to, e))?;
    nanosb_platform::sys::restrict_to_user(&new, false).map_err(|e| io(to, e))?;
    let file = File::options()
        .write(true)
        .open(&new)
        .map_err(|e| io(to, e))?;
    file.sync_all().map_err(|e| io(to, e))?;
    let disk_bytes = file.metadata().map_err(|e| io(to, e))?.len();
    drop(file);
    tempfile::TempPath::try_from_path(new)
        .and_then(|new| new.persist_noclobber(to).map_err(|e| e.error))
        .map_err(|e| io(to, e))?;
    Ok(Exported {
        volume: name.into(),
        version: version.map(String::from),
        file: to.into(),
        disk_bytes,
        secrets,
        notice: notice.into_inner(),
    })
}

/// Make the disk of the shared volume `name` `bytes` large. No sandbox may use it.
pub fn grow(registry: &VolumeRegistry, name: &str, bytes: u64) -> Result<VolumeInfo, VolumeError> {
    let volume = registry.shared(name)?;
    let work = work(registry)?;
    volume.grow(bytes, &work.path("disk.raw"), &|disk| {
        work.done(&Job::Grow, disk, None)
    })?;
    registry.get(name)
}

/// Make the shared volume `new_name` of `bytes` with the files of the volume
/// `name`, a folder or a disk image of the user's. No sandbox under `sandboxes` may
/// write to that one meanwhile.
pub fn copy_old(
    registry: &VolumeRegistry,
    sandboxes: &Path,
    name: &str,
    new_name: &str,
    bytes: u64,
) -> Result<VolumeInfo, VolumeError> {
    registry.copy_into_shared(name, new_name, bytes, &|from, disk| match (
        &from.dir,
        &from.disk_image,
    ) {
        (Some(folder), _) => copy_folder(sandboxes, Path::new(folder), disk, bytes),
        (None, Some(image)) => copy_image(registry, from, Path::new(image), disk, bytes),
        (None, None) => Err("it is neither a folder nor a disk image".into()),
    })
}

fn copy_folder(sandboxes: &Path, folder: &Path, disk: &Path, bytes: u64) -> Result<(), String> {
    let mut users: Vec<String> = nanosb_host::mounts::running_mounts_of(sandboxes, folder)
        .into_iter()
        .map(|m| m.sandbox)
        .collect();
    users.dedup();
    if !users.is_empty() {
        return Err(format!(
            "it is mounted by running sandbox(es): {}; stop them first",
            users.join(", ")
        ));
    }
    // Its names are a sandbox's.
    #[cfg(unix)]
    return nanosb_host::folder_disk::create(folder, disk, bytes)
        .map_err(|e| guest_text::clean(&e));
    #[cfg(not(unix))]
    {
        let _ = (disk, bytes);
        Err("a folder cannot be copied into a shared volume on Windows yet".into())
    }
}

fn copy_image(
    registry: &VolumeRegistry,
    from: &VolumeInfo,
    image: &Path,
    disk: &Path,
    bytes: u64,
) -> Result<(), String> {
    let fstype = from.fstype.clone().unwrap_or_default();
    if fstype.is_empty() || !fstype.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return Err("the volume does not say what file system the image holds (fstype)".into());
    }
    let format = registry
        .image_format(&from.name)
        .map_err(|e| e.to_string())?;
    let work = Work::new(registry.root()).map_err(|e| e.to_string())?;
    let users = UsersImage {
        path: image.into(),
        format: format.clone(),
    };
    // The image stays as it is: the journal of its file system is replayed on a copy.
    let copy = UsersImage {
        path: work.path("source"),
        format,
    };
    volume_vm::copy_image(&users, &copy.path)?;
    runtime::disk_image::create_writable_disk(disk, bytes).map_err(|e| e.to_string())?;
    work.done(&Job::Copy { fstype }, disk, Some(&copy))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_helpers_folder_goes_and_a_killed_ones_too() {
        let t = tempfile::tempdir().unwrap();
        let all = t.path().join(WORK_DIR);
        let dirs = || {
            let dirs = std::fs::read_dir(&all).unwrap();
            dirs.filter(|e| e.as_ref().unwrap().path().is_dir()).count()
        };
        let one = Work::new(t.path()).unwrap();
        std::fs::write(one.path("disk.raw"), "x").unwrap();
        let left = all.join("left");
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("disk.raw"), "x").unwrap();
        let two = Work::new(t.path()).unwrap();
        assert!(one.dir.join("disk.raw").exists() && !left.exists());
        assert_eq!(dirs(), 2);
        drop((one, two));
        assert_eq!(dirs(), 0);
        // It is no volume.
        assert!(VolumeRegistry::with_root(t.path().into()).list().is_empty());
    }

    #[test]
    fn what_cannot_be_copied_leaves_no_volume() {
        let t = tempfile::tempdir().unwrap();
        let registry = VolumeRegistry::with_root(t.path().join("volumes"));
        let mut spec = nanosb_protocol::VolumeSpec {
            name: "blank".into(),
            dir: None,
            disk_image: Some("raw".into()),
            fstype: None,
            quota_bytes: None,
            managed: false,
        };
        registry.create(&spec).unwrap();
        let copy = |name| copy_old(&registry, t.path(), name, "new", 64 << 20);
        let e = copy("blank").unwrap_err().to_string();
        assert!(e.contains("what file system"), "{e}");
        (spec.name, spec.disk_image) = ("folder".into(), None);
        let made = registry.create(&spec).unwrap();
        std::fs::remove_dir_all(made.dir.unwrap()).unwrap();
        assert!(copy("folder").is_err());
        assert!(registry.get("new").is_err());
        assert!(matches!(
            copy("none").unwrap_err(),
            VolumeError::NotFound(_)
        ));
    }
}
