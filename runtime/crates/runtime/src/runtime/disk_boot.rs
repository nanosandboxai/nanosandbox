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
use std::path::{Path, PathBuf};
use tracing::{info, warn};

/// Where the agent sits in the boot root (disk or directory).
pub const GUEST_AGENT: &str = "/.nanosb/exec-agent";

/// The writable disk's file name in its dir.
pub const RW_DISK: &str = "rw.ext4";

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

/// Make sure the sandbox's writable disk `<disk_dir>/rw.ext4` exists with
/// the size of `quota_mb` and return its path and size. A changed quota or
/// `fresh` recreates it (ext4 cannot shrink in place); an empty disk is a
/// spare from `spare_dir` when one of that size is ready (see
/// [`disk_image::make_spare_writable_disk`]). A kept disk is used as it is
/// and never read here: a guest wrote it.
pub fn prepare_writable_disk(
    id: &str,
    disk_dir: &Path,
    quota_mb: u64,
    fresh: bool,
    spare_dir: Option<&Path>,
) -> Result<(PathBuf, u64)> {
    let rw_disk = disk_dir.join(RW_DISK);
    let failed = |what: &str, e: std::io::Error| {
        let disk = rw_disk.display();
        Error::SandboxCreationFailed(format!("{what} the sandbox's disk {disk}: {e}"))
    };
    std::fs::create_dir_all(disk_dir).map_err(|e| failed("make the folder of", e))?;
    let rw_bytes = disk_image::writable_disk_bytes(quota_mb);
    let stale = std::fs::metadata(&rw_disk).is_ok_and(|m| m.len() != rw_bytes);
    if stale {
        warn!(
            "disk quota of sandbox '{id}' changed: recreating its writable disk ({} MiB)",
            rw_bytes >> 20
        );
    }
    if (fresh || stale) && rw_disk.exists() {
        std::fs::remove_file(&rw_disk).map_err(|e| failed("remove", e))?;
    }
    let from = if rw_disk.exists() {
        "kept"
    } else if spare_dir.is_some_and(|d| disk_image::take_spare_writable_disk(d, rw_bytes, &rw_disk))
    {
        "the spare one"
    } else {
        disk_image::create_writable_disk(&rw_disk, rw_bytes)?;
        "new"
    };
    // Said here and not by the VM, which knows nothing of where it came from.
    std::fs::metadata(&rw_disk)
        .map_err(|e| failed(&format!("after it was put in place ({from}), look at"), e))?;
    info!("writable disk of sandbox '{id}': {from}");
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
                            prepare_writable_disk("t", &dir, 64, false, Some(spares)).unwrap()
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

    /// A kept disk boots as it is, whatever is on it: a guest wrote it, so
    /// the host does not read it. A spare without a journal is not used.
    #[cfg(unix)]
    #[test]
    fn a_kept_disk_is_never_read() {
        use nanosb_ext4::{has_journal, ImageBuilder, ImageOptions};
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let rw = d.path().join(RW_DISK);
        let mode = |m| std::fs::set_permissions(&rw, PermissionsExt::from_mode(m)).unwrap();
        let garbage = vec![0xff; 64 << 20];
        std::fs::write(&rw, &garbage).unwrap();
        // Not even readable (root reads it all the same).
        mode(0o000);
        prepare_writable_disk("t", d.path(), 64, false, None).unwrap();
        mode(0o600);
        assert!(std::fs::read(&rw).unwrap() == garbage, "changed");
        let names: Vec<_> = std::fs::read_dir(d.path())
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(names, [RW_DISK], "nothing beside it");

        let dir = d.path().join("spare");
        std::fs::create_dir_all(&dir).unwrap();
        let spare = disk_image::spare_writable_disk_path(&dir, 64 << 20);
        ImageBuilder::create(&spare, ImageOptions::new(64 << 20))
            .unwrap()
            .finish()
            .unwrap();
        let (rw, _) = prepare_writable_disk("t", d.path(), 64, true, Some(&dir)).unwrap();
        assert!(has_journal(&rw).unwrap() && !spare.exists());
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
