//! Disk mode, shared by the VM drivers (WIN-30, WIN-31).
//!
//! An OCI sandbox in disk mode boots from the image's shared read-only ext4
//! base and its own writable ext4 disk. In the guest, `exec-agent boot`
//! stacks the writable disk over the base with overlayfs, switches into the
//! merged root and runs the workload. The writable disk's fixed size is the
//! sandbox's disk quota, so writing past it fails with ENOSPC, and the disk
//! lives in the supervisor's sandbox dir, so stop/start keeps it and
//! snapshots copy it.
//!
//! Windows boots the agent from a small boot disk (`whp.rs`). macOS and
//! Linux boot it from a small boot directory shared as the virtio-fs root
//! (`libkrun.rs`): the guest init then reports the workload's exit code
//! through that root, as it does for a directory root.

use crate::disk_image;
use crate::error::{Error, Result};
use runtime_config::own_disk::OwnDisk;
use std::path::{Path, PathBuf};
use tracing::info;

/// Where the agent sits in the boot root (disk or directory).
pub const GUEST_AGENT: &str = "/.nanosb/exec-agent";

/// The writable disk's file name in its dir.
pub const RW_DISK: &str = "rw.ext4";
/// A new one until it is noted.
const NEW_DISK: &str = "rw-new.ext4";

/// The line with which the guest agent in the file `agent` is to say that the boot is
/// over ([`runtime_config::BOOT_END_ENV`]): another one for each start, so no program says
/// it by chance. `None`: the agent is an older one that does not know it.
pub fn boot_end_mark(agent: &Path) -> Option<String> {
    let knows = std::fs::read(agent).is_ok_and(|a| runtime_config::agent_marks_boot_end(&a));
    knows.then(|| format!("nanosb-boot-end-{}", uuid::Uuid::new_v4().simple()))
}

/// The variables from which `exec-agent boot` applies `patches`, whose sources are
/// staged, and writes `scripts`.
pub fn patches_env(
    patches: &[crate::config::RootfsPatchConfig],
    scripts: &std::collections::HashMap<String, String>,
) -> Vec<(String, String)> {
    let mut env = Vec::new();
    if !patches.is_empty() {
        let json = serde_json::to_string(patches).unwrap_or_default();
        env.push(("NANOSB_PATCHES".to_string(), json));
    }
    if !scripts.is_empty() {
        let json = serde_json::to_string(scripts).unwrap_or_default();
        env.push(("NANOSB_SCRIPTS".to_string(), json));
    }
    env
}

/// What `exec-agent boot` runs after setting up the root.
#[derive(Debug, PartialEq, Eq)]
pub struct BootPlan {
    /// vsock port to serve the exec channel on.
    pub port: Option<u32>,
    /// The workload (empty: serve only).
    pub workload: Vec<String>,
    /// The workload user (`None`: root) and its home.
    pub user: Option<String>,
    pub home: Option<String>,
}

/// Map the PID-1 command to a boot plan. With the exec channel on and no
/// user command, the host layer sets the command to the agent itself
/// (`<agent mount>/exec-agent <port>`): then the guest only serves.
pub fn boot_plan(
    command: Option<&str>,
    args: &[String],
    agent_guest_path: Option<&str>,
    port: Option<u32>,
    user: Option<&str>,
    home: Option<&str>,
) -> BootPlan {
    let port = port.filter(|p| *p > 0);
    let workload = match command {
        Some(c) if Some(c) == agent_guest_path || c == GUEST_AGENT => Vec::new(),
        Some(c) => std::iter::once(c.to_string())
            .chain(args.iter().cloned())
            .collect(),
        None => Vec::new(),
    };
    let workload = if workload.is_empty() && port.is_none() {
        // Nothing to serve and nothing to run: hold the VM.
        vec!["/bin/sleep".to_string(), "infinity".to_string()]
    } else {
        workload
    };
    let user = user.filter(|u| !user_is_root(u)).map(str::to_string);
    let home = user.as_ref().and(home.map(str::to_string));
    BootPlan {
        port,
        workload,
        user,
        home,
    }
}

/// Put each shared volume of a mount plan before the mounts that lie in it, or
/// it would hide them. The rest keeps its order.
pub fn volumes_first(plans: Vec<serde_json::Value>) -> Vec<serde_json::Value> {
    let target = |p: &serde_json::Value| PathBuf::from(p["target"].as_str().unwrap_or_default());
    let holds = |volume: &serde_json::Value| {
        let dir = target(volume);
        volume["volume"] == true
            && plans.iter().any(|p| {
                let t = target(p);
                t != dir && t.starts_with(&dir)
            })
    };
    let (mut first, rest): (Vec<_>, Vec<_>) = plans.iter().cloned().partition(holds);
    // One that lies in another comes after it.
    first.sort_by_key(|p| target(p).components().count());
    first.extend(rest);
    first
}

/// Is `user` root? (`exec-agent boot` runs a root workload without `--user`.)
pub fn user_is_root(user: &str) -> bool {
    matches!(user.trim(), "" | "0" | "0:0" | "root" | "root:root")
}

/// How the guest finds the base and the writable disk: device paths
/// (Windows: `/dev/vdb`, `/dev/vdc` behind the boot disk) or
/// `serial:<block id>` (macOS/Linux, where the order of the disks is not
/// fixed).
#[derive(Debug, Clone, Copy)]
pub struct DiskRefs<'a> {
    pub lower: &'a str,
    pub rw: &'a str,
}

/// Block ids (virtio-blk serials) of the base and the writable disk on
/// macOS/Linux.
#[cfg_attr(windows, allow(dead_code))]
pub const BASE_BLOCK_ID: &str = "nsb-base";
#[cfg_attr(windows, allow(dead_code))]
pub const RW_BLOCK_ID: &str = "nsb-rw";

/// The serial refs of [`BASE_BLOCK_ID`] and [`RW_BLOCK_ID`].
#[cfg_attr(windows, allow(dead_code))]
pub const SERIAL_REFS: DiskRefs<'static> = DiskRefs {
    lower: "serial:nsb-base",
    rw: "serial:nsb-rw",
};

/// The guest command line: the agent's boot mode over the disks.
/// `create_ids` (`uid`, `gid`) are the ids of a named user the image does
/// not ship (macOS/Linux pass the host's, so the user owns its writes into
/// host shares).
pub fn guest_command(
    plan: &BootPlan,
    workdir: &str,
    refs: DiskRefs<'_>,
    create_ids: Option<(u32, u32)>,
) -> Vec<String> {
    let mut cmd: Vec<String> = [GUEST_AGENT, "boot", "--lower", refs.lower, "--rw", refs.rw]
        .iter()
        .map(|s| s.to_string())
        .collect();
    if workdir.starts_with('/') {
        cmd.extend(["--workdir".to_string(), workdir.to_string()]);
    }
    if let Some(u) = &plan.user {
        cmd.extend(["--user".to_string(), u.clone()]);
        if let Some(h) = plan.home.as_deref().filter(|h| h.starts_with('/')) {
            cmd.extend(["--home".to_string(), h.to_string()]);
        }
        if let Some((uid, gid)) = create_ids {
            cmd.extend(["--create-ids".to_string(), format!("{uid}:{gid}")]);
        }
    }
    if let Some(p) = plan.port {
        cmd.extend(["--port".to_string(), p.to_string()]);
    }
    if !plan.workload.is_empty() {
        cmd.push("--".to_string());
        cmd.extend(plan.workload.iter().cloned());
    }
    cmd
}

/// Make sure that the sandbox's writable disk `<disk_dir>/rw.ext4` exists, and return its path
/// and the size that a new one has: that of `quota_mb` (0: the default, or what the one that
/// `fresh` replaces has). An empty disk is a spare from `spare_dir` when one of that size is
/// ready (see [`disk_image::make_spare_writable_disk`]). Only `fresh` makes a disk anew. A kept
/// one has the user's files: it is used as it is, and only how large its file system says it is
/// is read of it here, as a guest wrote it. When the quota is larger its file is made longer,
/// and the guest grows the file system; it never gets smaller. Nor does a guest that discards
/// its end, which shortens the file: it gets its length back ([`OwnDisk::size`]). When its
/// file system says more than it was made with, that is refused.
///
/// `over`: the user's image that is the root, by its mark
/// ([`super::root_mark::mark_of`]). The disk holds only the changes to that image and has the
/// mark as the UUID of its file system, wherever it is copied; that is all that is read of it.
/// Over another image it would mix the files of both, so that is an error. One without a file
/// system is damaged: that is the guest's to find out, as of a disk over any other root.
pub fn prepare_writable_disk(
    sandbox: &str,
    disk_dir: &Path,
    quota_mb: u64,
    fresh: bool,
    spare_dir: Option<&Path>,
    over: Option<(&Path, [u8; 16])>,
) -> Result<(PathBuf, u64)> {
    let rw_disk = disk_dir.join(RW_DISK);
    let failed = |what: &str, e: std::io::Error| {
        let disk = rw_disk.display();
        Error::SandboxCreationFailed(format!("{what} the sandbox's disk {disk}: {e}"))
    };
    std::fs::create_dir_all(disk_dir).map_err(|e| failed("make the folder of", e))?;
    let default = disk_image::writable_disk_bytes(quota_mb);
    let id = nanosb_platform::fs::lasting_id;
    let size = match OwnDisk::size(disk_dir, quota_mb, id) {
        // (It goes, so nobody has to believe it.)
        Err(e) if fresh && e.kind() == std::io::ErrorKind::InvalidData => None,
        Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
            return Err(Error::SandboxCreationFailed(e.to_string()));
        }
        size => size.map_err(|e| failed("look at", e))?,
    };
    let rw_bytes = match size {
        Some(has) if quota_mb == 0 => has.bytes,
        _ => default,
    };
    let kept = size.filter(|_| !fresh);
    if let Some(size) = kept {
        // First: whatever is killed from here on, no guest grew the file system further than
        // is noted.
        let own = OwnDisk {
            bytes: size.bytes,
            fresh,
            file: id(&rw_disk),
            taken: size.taken,
        };
        own.write(disk_dir)
            .map_err(|e| failed("note the size of", e))?;
        let had = lengthen(&rw_disk, size.bytes).map_err(|e| failed("make longer", e))?;
        if let Some(had) = had {
            info!(
                "the disk of sandbox '{sandbox}' is {} MiB again or now, its file had {} MiB",
                size.bytes >> 20,
                had >> 20
            );
        }
    }
    if let Some((image, mark)) = over.filter(|_| kept.is_some()) {
        if disk_image::disk_uuid(&rw_disk)?.is_some_and(|of| of != mark) {
            let had = disk_over(disk_dir, mark).map_or_else(String::new, |disk| {
                format!(
                    ". The disk that it had over this one is {}: to go on with that, give it the \
                     name {RW_DISK}, and the one there now another",
                    disk.display()
                )
            });
            return Err(Error::SandboxCreationFailed(format!(
                "{} ({}): put that one back, or a copy of it, or give the sandbox a new disk \
                 with `nanosb restart --new-disk <sandbox>` (its disk is kept in its folder, \
                 with the installed packages and other files that are only there){had}",
                runtime_config::ROOT_IMAGE_CHANGED,
                image.display()
            )));
        }
    }
    let from = if kept.is_some() {
        "kept"
    } else {
        // It is noted before it has its name, or a kill in between would leave one that nobody
        // knows beside a note of another one.
        let new = disk_dir.join(NEW_DISK);
        for old in [&rw_disk, &new] {
            match std::fs::remove_file(old) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(failed("remove", e));
                }
                _ => {}
            }
        }
        OwnDisk::forget(disk_dir).map_err(|e| failed("note the size of", e))?;
        let from = if let Some((_, mark)) = over {
            // (No spare one has the mark.)
            disk_image::create_marked_disk(&new, rw_bytes, mark)?;
            "new"
        } else if spare_dir.is_some_and(|d| disk_image::take_spare_writable_disk(d, rw_bytes, &new))
        {
            "the spare one"
        } else {
            disk_image::create_writable_disk(&new, rw_bytes)?;
            "new"
        };
        let mut own = OwnDisk {
            bytes: rw_bytes,
            fresh,
            file: id(&new),
            taken: false,
        };
        let noted = |own: &OwnDisk| {
            own.write(disk_dir)
                .map_err(|e| failed("note the size of", e))
        };
        noted(&own)?;
        std::fs::rename(&new, &rw_disk).map_err(|e| failed("put in place", e))?;
        // (Windows gives a file the age of one that had its name a moment ago.)
        own.file = id(&rw_disk);
        noted(&own)?;
        from
    };
    // Said here and not by the VM, which knows nothing of where it came from.
    std::fs::metadata(&rw_disk)
        .map_err(|e| failed(&format!("after it was put in place ({from}), look at"), e))?;
    info!("writable disk of sandbox '{sandbox}': {from}");
    Ok((rw_disk, default))
}

/// Make the file of the disk `rw_disk` `bytes` long when it is shorter. How long it was then.
fn lengthen(rw_disk: &Path, bytes: u64) -> std::io::Result<Option<u64>> {
    let len = std::fs::metadata(rw_disk)?.len();
    if len >= bytes {
        return Ok(None);
    }
    let file = std::fs::File::options().write(true).open(rw_disk)?;
    // (Sparse on every system: NTFS allocates a longer file otherwise.)
    nanosb_platform::sparse::mark_sparse(&file);
    file.set_len(bytes)?;
    Ok(Some(len))
}

/// A disk that was kept in `disk_dir` when the sandbox got a new one
/// ([`runtime_config::OTHER_IMAGE_DISK`]), made over the image with `mark`.
fn disk_over(disk_dir: &Path, mark: [u8; 16]) -> Option<PathBuf> {
    let files = std::fs::read_dir(disk_dir).ok()?.flatten();
    files.map(|e| e.path()).find(|path| {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        name.starts_with(runtime_config::OTHER_IMAGE_DISK)
            && matches!(disk_image::disk_uuid(path), Ok(Some(of)) if of == mark)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn serial_command_with_user_ids_and_port() {
        let plan = boot_plan(
            Some("sh"),
            &s(&["-c", "exit 7"]),
            None,
            Some(1024),
            Some("developer"),
            Some("/home/developer"),
        );
        assert_eq!(
            guest_command(&plan, "/work", SERIAL_REFS, Some((501, 20))),
            s(&[
                GUEST_AGENT,
                "boot",
                "--lower",
                "serial:nsb-base",
                "--rw",
                "serial:nsb-rw",
                "--workdir",
                "/work",
                "--user",
                "developer",
                "--home",
                "/home/developer",
                "--create-ids",
                "501:20",
                "--port",
                "1024",
                "--",
                "sh",
                "-c",
                "exit 7",
            ])
        );
    }

    #[test]
    fn root_and_agent_command_serve_only() {
        let plan = boot_plan(
            Some("/agent/exec-agent"),
            &s(&["1024"]),
            Some("/agent/exec-agent"),
            Some(1024),
            Some("root"),
            Some("/root"),
        );
        assert!(plan.workload.is_empty());
        assert_eq!(plan.user, None);
        let cmd = guest_command(&plan, "", SERIAL_REFS, Some((501, 20)));
        assert!(!cmd.contains(&"--create-ids".to_string()));
        assert!(!cmd.contains(&"--".to_string()));
    }

    #[test]
    fn nothing_to_run_holds_the_vm() {
        let plan = boot_plan(None, &[], None, None, None, None);
        assert_eq!(plan.workload, s(&["/bin/sleep", "infinity"]));
    }

    /// A quota is for a new disk. One that has the user's files is never made anew for it.
    #[cfg(unix)]
    #[test]
    fn a_disk_stays_whatever_the_quota_is() {
        let d = tempfile::tempdir().unwrap();
        let rw = d.path().join(RW_DISK);
        let start = |mb: u64, fresh: bool| {
            prepare_writable_disk("t", d.path(), mb, fresh, None, None).unwrap()
        };
        let mb = || std::fs::metadata(&rw).unwrap().len() >> 20;
        assert_eq!(start(128, false), (rw.clone(), 128 << 20));
        let marker = d.path().join("marker");
        std::fs::hard_link(&rw, &marker).unwrap();
        // The same, none given, a smaller one, a larger one, and none again.
        for (quota, has) in [(128, 128), (0, 128), (64, 128), (300, 300), (0, 300)] {
            start(quota, false);
            assert!(same_file(&rw, &marker), "made anew for {quota}");
            assert_eq!(mb(), has, "{quota}");
        }
        // The guest discarded its end: the file is shorter than the disk.
        for quota in [300, 0, 64] {
            let file = std::fs::File::options().write(true).open(&rw).unwrap();
            file.set_len((200 << 20) + 4096).unwrap();
            start(quota, false);
            assert!(same_file(&rw, &marker));
            assert_eq!(mb(), 300, "{quota}");
        }
        // Nor when nobody noted it, or the note is of another disk.
        let shorten = |bytes| {
            let file = std::fs::File::options().write(true).open(&rw).unwrap();
            file.set_len(bytes).unwrap();
        };
        for (note, quota) in [(None, 0), (Some(64), 0), (None, 64), (Some(64), 64)] {
            OwnDisk::forget(d.path()).unwrap();
            if let Some(mb) = note {
                let own = OwnDisk {
                    bytes: mb << 20,
                    file: Some(([7; 16], None)),
                    ..Default::default()
                };
                own.write(d.path()).unwrap();
            }
            shorten(100 << 20);
            start(quota, false);
            // (What its file system has: no guest grew that here.)
            assert_eq!(mb(), 128, "{note:?} {quota}");
            let own = OwnDisk::read(d.path()).unwrap();
            assert_eq!(own.bytes, 128 << 20);
            assert_eq!(own.file, nanosb_platform::fs::lasting_id(&rw));
            assert!(same_file(&rw, &marker));
        }
        // Only `fresh` makes another one, as large when nothing else is asked for.
        start(0, true);
        assert!(!same_file(&rw, &marker));
        assert_eq!(mb(), 128);
        assert!(OwnDisk::read(d.path()).unwrap().fresh);
        start(0, false);
        assert!(!OwnDisk::read(d.path()).unwrap().fresh);
    }

    /// Larger than any disk without a `disk` of its own is made, and nothing noted it, as
    /// from 0.4.0-rc1 to rc5: what its guest cut off comes back all the same.
    #[test]
    fn a_large_disk_that_nobody_noted_gets_its_length_back() {
        let d = tempfile::tempdir().unwrap();
        let rw = d.path().join(RW_DISK);
        for quota in [0, 20 * 1024] {
            let _ = std::fs::remove_file(&rw);
            OwnDisk::forget(d.path()).unwrap();
            disk_image::create_writable_disk(&rw, 64 << 30).unwrap();
            let file = std::fs::File::options().write(true).open(&rw).unwrap();
            file.set_len(30 << 30).unwrap();
            drop(file);
            prepare_writable_disk("t", d.path(), quota, false, None, None).unwrap();
            assert_eq!(std::fs::metadata(&rw).unwrap().len(), 64 << 30, "{quota}");
            // Its size from now on, which the user is told.
            let own = OwnDisk::read(d.path()).unwrap();
            assert_eq!((own.bytes, own.taken), (64 << 30, true));
        }
    }

    /// Somebody in the sandbox wrote into the superblock that the disk is larger: no start
    /// boots with it, however often it is tried, and none touches it. The user can say so.
    #[test]
    fn a_disk_whose_size_was_changed_inside_is_refused() {
        let d = tempfile::tempdir().unwrap();
        let start = |mb, fresh| prepare_writable_disk("t", d.path(), mb, fresh, None, None);
        let rw = d.path().join(RW_DISK);
        let len = || std::fs::metadata(&rw).unwrap().len();
        let forge = |mb: u32| {
            use std::io::{Read, Seek, SeekFrom, Write};
            let mut options = std::fs::File::options();
            let mut file = options.read(true).write(true).open(&rw).unwrap();
            let mut sb = [0; 1024];
            file.seek(SeekFrom::Start(1024)).unwrap();
            file.read_exact(&mut sb).unwrap();
            // (`metadata_csum`, with which it would need a checksum.)
            assert_eq!(sb[0x65] & 4, 0);
            file.seek(SeekFrom::Start(1024 + 4)).unwrap();
            file.write_all(&(mb << 8).to_le_bytes()).unwrap();
        };
        start(128, false).unwrap();
        for claim in [129, 4 << 20] {
            forge(claim);
            // Also when it cut its end off.
            for shorter in [128 << 20, 100 << 20] {
                let file = std::fs::File::options().write(true).open(&rw).unwrap();
                file.set_len(shorter).unwrap();
                let was = (OwnDisk::read(d.path()), std::fs::read(&rw).unwrap());
                for quota in [128, 0, 64] {
                    let e = start(quota, false).unwrap_err().to_string();
                    assert!(e.contains("changed inside the sandbox"), "{e}");
                    let is = (OwnDisk::read(d.path()), std::fs::read(&rw).unwrap());
                    assert!(is == was, "{claim} {quota}");
                }
            }
        }
        forge(200);
        start(200, false).unwrap();
        assert_eq!(len(), 200 << 20);
        start(0, false).unwrap();
        // It would go in any case.
        forge(4 << 20);
        start(200, true).unwrap();
        assert_eq!(len(), 200 << 20);
    }

    /// A start that is killed at any moment leaves no sound disk that the next one refuses, and
    /// none that it takes for another one.
    #[test]
    fn a_start_can_be_killed_at_any_moment() {
        let d = tempfile::tempdir().unwrap();
        let rw = d.path().join(RW_DISK);
        let id = nanosb_platform::fs::lasting_id;
        let start = |mb| {
            prepare_writable_disk("t", d.path(), mb, false, None, None).unwrap();
            let own = OwnDisk::read(d.path()).unwrap();
            assert_eq!((own.file, own.taken), (id(&rw), false));
            let len = std::fs::metadata(&rw).unwrap().len();
            assert_eq!(own.bytes, len);
            len >> 20
        };
        // The new disk was made, or noted too, and has not its name yet.
        let new = d.path().join(NEW_DISK);
        for noted in [false, true] {
            disk_image::create_writable_disk(&new, 300 << 20).unwrap();
            if noted {
                let own = OwnDisk {
                    bytes: 300 << 20,
                    file: id(&new),
                    ..Default::default()
                };
                own.write(d.path()).unwrap();
            }
            assert_eq!(start(128), 128);
            assert!(!new.exists());
            std::fs::remove_file(&rw).unwrap();
        }
        // It has its name.
        disk_image::create_writable_disk(&new, 300 << 20).unwrap();
        let own = OwnDisk {
            bytes: 300 << 20,
            file: id(&new),
            ..Default::default()
        };
        own.write(d.path()).unwrap();
        std::fs::rename(&new, &rw).unwrap();
        assert_eq!(start(0), 300);
        // A larger one is noted, and its file is as it was; also after its end was cut off.
        for len in [300 << 20, 200 << 20] {
            let own = OwnDisk {
                bytes: 400 << 20,
                file: id(&rw),
                ..Default::default()
            };
            own.write(d.path()).unwrap();
            let file = std::fs::File::options().write(true).open(&rw).unwrap();
            file.set_len(len).unwrap();
            assert_eq!(start(0), 400);
        }
        // The old one was set aside by then, another one was made, and the old one came back.
        let kept = d.path().join("rw-other-size.ext4");
        std::fs::rename(&rw, &kept).unwrap();
        assert_eq!(start(128), 128);
        std::fs::rename(&kept, &rw).unwrap();
        assert_eq!(start(0), 400);
        // The same, killed when the other one was only noted; and the old one's end is cut off.
        std::fs::rename(&rw, &kept).unwrap();
        disk_image::create_writable_disk(&new, 128 << 20).unwrap();
        let own = OwnDisk {
            bytes: 128 << 20,
            file: id(&new),
            ..Default::default()
        };
        own.write(d.path()).unwrap();
        std::fs::rename(&kept, &rw).unwrap();
        let file = std::fs::File::options().write(true).open(&rw).unwrap();
        file.set_len(200 << 20).unwrap();
        // (As large as its file system: its guest had not grown it.)
        assert_eq!(start(0), 300);
    }

    /// Many sandboxes that start at the same time, while spares are made: each has
    /// a disk, and it is its own.
    #[test]
    fn starts_at_the_same_time_each_have_a_disk() {
        let d = tempfile::tempdir().unwrap();
        let spares = d.path().join("ext4");
        for round in 0..20 {
            disk_image::make_spare_writable_disk(&spares, 64 << 20).unwrap();
            let start = std::sync::Barrier::new(7);
            let disks: Vec<PathBuf> = std::thread::scope(|s| {
                s.spawn(|| {
                    start.wait();
                    // Fails on Windows while the spare is being taken.
                    let _ = disk_image::make_spare_writable_disk(&spares, 64 << 20);
                });
                let all: Vec<_> = (0..6)
                    .map(|n| {
                        let dir = d.path().join(format!("{round}-{n}"));
                        let (spares, start) = (&spares, &start);
                        s.spawn(move || {
                            start.wait();
                            prepare_writable_disk("t", &dir, 64, false, Some(spares), None).unwrap()
                        })
                    })
                    .collect();
                all.into_iter().map(|t| t.join().unwrap().0).collect()
            });
            let ids: std::collections::HashSet<_> = disks
                .iter()
                .map(|disk| nanosb_platform::fs::path_file_id(disk).expect("it is gone"))
                .collect();
            assert_eq!(ids.len(), 6, "two sandboxes have one disk");
            disks
                .iter()
                .for_each(|disk| std::fs::remove_file(disk).unwrap());
        }
    }

    /// A kept disk boots as it is, whatever is on it: a guest wrote it, so of its file system
    /// the host looks only at the size. A spare without a journal is not used.
    #[cfg(unix)]
    #[test]
    fn a_kept_disk_is_never_changed() {
        use nanosb_ext4::{has_journal, ImageBuilder, ImageOptions};
        let d = tempfile::tempdir().unwrap();
        let rw = d.path().join(RW_DISK);
        let garbage = vec![0xff; 64 << 20];
        std::fs::write(&rw, &garbage).unwrap();
        prepare_writable_disk("t", d.path(), 64, false, None, None).unwrap();
        assert!(std::fs::read(&rw).unwrap() == garbage, "changed");
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(
            names.len(),
            2,
            "its size is noted, and nothing else: {names:?}"
        );

        let dir = d.path().join("spare");
        std::fs::create_dir_all(&dir).unwrap();
        let spare = disk_image::spare_writable_disk_path(&dir, 64 << 20);
        ImageBuilder::create(&spare, ImageOptions::new(64 << 20))
            .unwrap()
            .finish()
            .unwrap();
        let (rw, _) = prepare_writable_disk("t", d.path(), 64, true, Some(&dir), None).unwrap();
        assert!(has_journal(&rw).unwrap() && !spare.exists());
    }

    /// The disk of a sandbox over an image of the user's knows which one that is.
    #[test]
    fn a_disk_is_not_used_over_another_image() {
        let d = tempfile::tempdir().unwrap();
        let image = Path::new("/images/root.img");
        let over = |mark: u8, fresh: bool| {
            let over = Some((image, [mark; 16]));
            prepare_writable_disk("t", d.path(), 64, fresh, None, over).map_err(|e| e.to_string())
        };
        let (rw, bytes) = over(1, false).unwrap();
        assert_eq!(std::fs::metadata(&rw).unwrap().len(), bytes);
        assert!(nanosb_ext4::has_journal(&rw).unwrap());
        over(1, false).unwrap();
        let why = over(2, false).unwrap_err();
        assert!(why.contains(runtime_config::ROOT_IMAGE_CHANGED), "{why}");
        assert!(
            why.contains("root.img") && why.contains("--new-disk"),
            "{why}"
        );
        assert!(!why.contains("The disk that it had"), "{why}");
        // One that it had over that image, and that was kept, is named.
        let kept = d.path().join("rw-other-image-2.ext4");
        disk_image::create_marked_disk(&kept, 64 << 20, [2; 16]).unwrap();
        let why = over(2, false).unwrap_err();
        assert!(why.contains("rw-other-image-2.ext4"), "{why}");
        std::fs::remove_file(&kept).unwrap();
        // It goes with the disk, wherever that is copied.
        let copy = d.path().join("copy");
        std::fs::create_dir(&copy).unwrap();
        std::fs::copy(&rw, copy.join(RW_DISK)).unwrap();
        let there = |mark| {
            let over = Some((image, [mark; 16]));
            prepare_writable_disk("c", &copy, 64, false, None, over)
        };
        assert!(there(1).is_ok() && there(2).is_err());
        // One whose file system is destroyed is damaged, whatever it was made over: that is
        // the guest's to find out, as of any other disk.
        std::fs::write(copy.join(RW_DISK), vec![0xff; 64 << 20]).unwrap();
        there(1).unwrap();
        // A new disk is over the new image. One from a registry's is over none of the user's.
        over(2, true).unwrap();
        assert!(over(1, false).is_err());
        prepare_writable_disk("t", d.path(), 64, true, None, None).unwrap();
        assert!(over(2, false).is_err());
    }

    #[cfg(unix)]
    fn same_file(a: &Path, b: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (std::fs::metadata(a).unwrap(), std::fs::metadata(b).unwrap());
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }

    #[test]
    fn a_volume_goes_before_what_lies_in_it() {
        let plan =
            |target: &str, volume: bool| serde_json::json!({"target": target, "volume": volume});
        let order = |plans: Vec<serde_json::Value>| -> Vec<String> {
            let sorted = volumes_first(plans);
            let target = |p: &serde_json::Value| p["target"].as_str().unwrap().to_string();
            sorted.iter().map(target).collect()
        };
        let mixed = vec![
            plan("/agent", false),
            plan("/home/dev/project", false),
            plan("/home/dev/data", true),
            plan("/home/dev/data/x", false),
            plan("/other", true),
            plan("/home/dev", true),
            plan("/home/developer", false),
        ];
        let want = [
            "/home/dev",
            "/home/dev/data",
            "/agent",
            "/home/dev/project",
            "/home/dev/data/x",
            "/other",
            "/home/developer",
        ];
        assert_eq!(order(mixed), want);
        assert_eq!(
            order(vec![plan("/b", false), plan("/a", true)]),
            ["/b", "/a"]
        );
    }
}
