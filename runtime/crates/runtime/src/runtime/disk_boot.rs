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
use crate::error::Result;
use std::path::{Path, PathBuf};
use tracing::warn;

/// Where the agent sits in the boot root (disk or directory).
pub const GUEST_AGENT: &str = "/.nanosb/exec-agent";

/// The writable disk's file name in its dir.
pub const RW_DISK: &str = "rw.ext4";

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

/// Make sure the sandbox's writable disk `<disk_dir>/rw.ext4` exists with
/// the size of `quota_mb` and return its path and size. A changed quota or
/// `fresh` recreates it (ext4 cannot shrink in place); an empty disk is a
/// spare from `spare_dir` when one of that size is ready (see
/// [`disk_image::make_spare_writable_disk`]). A kept disk made without a
/// journal gets one ([`disk_image::add_journal`]).
pub fn prepare_writable_disk(
    id: &str,
    disk_dir: &Path,
    quota_mb: u64,
    fresh: bool,
    spare_dir: Option<&Path>,
) -> Result<(PathBuf, u64)> {
    std::fs::create_dir_all(disk_dir)?;
    let rw_disk = disk_dir.join(RW_DISK);
    let rw_bytes = disk_image::writable_disk_bytes(quota_mb);
    let stale = std::fs::metadata(&rw_disk).is_ok_and(|m| m.len() != rw_bytes);
    if stale {
        warn!(
            "disk quota of sandbox '{id}' changed: recreating its writable disk ({} MiB)",
            rw_bytes >> 20
        );
    }
    if (fresh || stale) && rw_disk.exists() {
        std::fs::remove_file(&rw_disk)?;
    }
    if !rw_disk.exists()
        && !spare_dir.is_some_and(|d| disk_image::take_spare_writable_disk(d, rw_bytes, &rw_disk))
    {
        disk_image::create_writable_disk(&rw_disk, rw_bytes)?;
    }
    disk_image::add_journal(id, &rw_disk)?;
    Ok((rw_disk, rw_bytes))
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

    #[cfg(unix)]
    #[test]
    fn writable_disk_follows_quota_and_fresh() {
        let d = tempfile::tempdir().unwrap();
        let (rw, bytes) = prepare_writable_disk("t", d.path(), 64, false, None).unwrap();
        assert_eq!(std::fs::metadata(&rw).unwrap().len(), bytes);
        assert_eq!(bytes, disk_image::writable_disk_bytes(64));
        // The disk survives a restart with the same quota...
        let marker = d.path().join("marker");
        std::fs::hard_link(&rw, &marker).unwrap();
        let (rw2, _) = prepare_writable_disk("t", d.path(), 64, false, None).unwrap();
        assert_eq!(rw2, rw);
        assert!(same_file(&rw, &marker));
        // ...a changed quota or `fresh` recreates it.
        let (_, bytes3) = prepare_writable_disk("t", d.path(), 128, false, None).unwrap();
        assert_eq!(bytes3, disk_image::writable_disk_bytes(128));
        assert!(!same_file(&rw, &marker));
        std::fs::remove_file(&marker).unwrap();
        std::fs::hard_link(&rw, &marker).unwrap();
        prepare_writable_disk("t", d.path(), 128, true, None).unwrap();
        assert!(!same_file(&rw, &marker));
    }

    /// A disk an earlier version made (no journal) is rebuilt with one at the
    /// next start and keeps its files; a damaged one that has nothing left to
    /// read says so and names the way out; a spare without a journal is
    /// never used.
    #[cfg(unix)]
    #[test]
    fn a_disk_without_a_journal_gets_one() {
        use nanosb_ext4::{has_journal, ImageBuilder, ImageOptions, Metadata};
        let d = tempfile::tempdir().unwrap();
        let rw = d.path().join(RW_DISK);
        let old = |path: &Path| {
            let mut b = ImageBuilder::create(path, ImageOptions::new(64 << 20)).unwrap();
            let meta = Metadata::with_mode(0o644);
            b.add_file("upper/home/a.txt", &meta, &mut &b"mine"[..])
                .unwrap();
            b.finish().unwrap();
        };
        old(&rw);
        assert!(!has_journal(&rw).unwrap());
        prepare_writable_disk("t", d.path(), 64, false, None).unwrap();
        assert!(has_journal(&rw).unwrap());
        let mut img = nanosb_ext4::reader::Ext4Image::open(&rw).unwrap();
        let mut found = false;
        img.walk(&mut |img, p, i| {
            if p == b"/upper/home/a.txt" {
                let mut data = Vec::new();
                img.read_content(i, &mut data)?;
                found = data == b"mine";
            }
            Ok(())
        })
        .unwrap();
        assert!(found);

        // Its root directory is gone.
        old(&rw);
        {
            use std::io::{Seek, SeekFrom, Write};
            let mut f = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(&rw)
                .unwrap();
            let mut gdt = [0u8; 12];
            std::os::unix::fs::FileExt::read_exact_at(&f, &mut gdt, 4096).unwrap();
            let table = u32::from_le_bytes(gdt[8..12].try_into().unwrap()) as u64;
            f.seek(SeekFrom::Start(table * 4096 + 256)).unwrap();
            f.write_all(&[0; 256]).unwrap();
        }
        let before = std::fs::read(&rw).unwrap();
        let e = prepare_writable_disk("t", d.path(), 64, false, None)
            .unwrap_err()
            .to_string();
        assert!(e.contains("damaged") && e.contains("Start the sandbox again"));
        let aside = d.path().join(disk_image::DAMAGED_DISK);
        assert!(std::fs::read(&aside).unwrap() == before, "kept as it was");
        // The way out: the next start has a new disk.
        prepare_writable_disk("t", d.path(), 64, false, None).unwrap();
        assert!(has_journal(&rw).unwrap());

        let spare = d.path().join("spare");
        std::fs::create_dir_all(&spare).unwrap();
        old(&disk_image::spare_writable_disk_path(&spare, 64 << 20));
        let (rw, _) = prepare_writable_disk("t", d.path(), 64, true, Some(&spare)).unwrap();
        assert!(has_journal(&rw).unwrap());
    }

    #[cfg(unix)]
    fn same_file(a: &Path, b: &Path) -> bool {
        use std::os::unix::fs::MetadataExt;
        let (a, b) = (std::fs::metadata(a).unwrap(), std::fs::metadata(b).unwrap());
        (a.dev(), a.ino()) == (b.dev(), b.ino())
    }
}
