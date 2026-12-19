//! `exec-agent boot`: the guest side of a disk-image root (Windows hosts).
//!
//! On a Windows host the VM boots from a small per-boot disk (`/dev/vda`)
//! that carries only this agent and empty mount points; the guest init
//! mounts it as `/` and runs `exec-agent boot ...` as the workload. This
//! mode then:
//!
//! 1. mounts the image's read-only ext4 base (`--lower`, e.g. `/dev/vdb`) and
//!    the sandbox's writable ext4 disk (`--rw`, e.g. `/dev/vdc`);
//! 2. stacks them with overlayfs (lower = base, upper/work on the writable
//!    disk), so every write lands on the sandbox's own disk and the base
//!    stays shared and pristine;
//! 3. moves `/dev`, `/proc` and `/sys` into the merged tree, carries over
//!    `/etc/resolv.conf` written by the init's DHCP client, and makes the
//!    merged tree the root;
//! 4. resolves the workload user (`--user`, `--home`; see `guest_user`),
//!    creating a named user the image does not ship, and records its ids in
//!    `/.nanosb_user.json` for exec sessions that ask for it;
//! 5. applies the startup config (`NANOSB_RLIMITS`, `NANOSB_HOSTNAME`,
//!    `NANOSB_MOUNTS`), then creates and enters the working directory;
//! 6. serves the exec channel on `--port` (in a forked child when there is a
//!    workload) and `exec`s the workload as the workload user, so the
//!    workload's exit code is the VM's exit code. The serving process stays
//!    root (it bootstraps Docker, `NANOSB_DOCKER`); with no workload and no
//!    Docker it serves every request as the workload user (see `identity`).
//!
//! Usage: `exec-agent boot [--lower DEV --rw DEV] [--workdir DIR] [--user SPEC [--home DIR] [--create-ids UID:GID]] [--port N] [-- CMD ARGS...]`
//!
//! `DEV` is a device path or `serial:<id>` (see [`resolve_device`]).

/// Parsed `boot` arguments.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BootArgs {
    pub lower: Option<String>,
    pub rw: Option<String>,
    pub workdir: Option<String>,
    pub user: Option<String>,
    pub home: Option<String>,
    pub port: Option<u32>,
    /// `uid:gid` for a user `--user` names that the image does not ship.
    pub create_ids: Option<(u32, u32)>,
    pub command: Vec<String>,
}

/// The workload as a JSON array of strings, when the host passes it in
/// the boot env file rather than after `--` (macOS/Linux: libkrun's guest
/// init gets its argv from the kernel command line).
pub const COMMAND_ENV: &str = "NANOSB_BOOT_COMMAND";

/// Parse the arguments after `boot`.
#[cfg(test)]
pub fn parse(args: &[String]) -> Result<BootArgs, String> {
    parse_with(args, None)
}

/// [`parse`], taking the workload from `env_command` (the JSON of
/// [`COMMAND_ENV`]) when the arguments carry none.
pub fn parse_with(args: &[String], env_command: Option<&str>) -> Result<BootArgs, String> {
    let mut out = BootArgs::default();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .cloned()
                .ok_or_else(|| format!("{name} needs a value"))
        };
        match a.as_str() {
            "--lower" => out.lower = Some(value("--lower")?),
            "--rw" => out.rw = Some(value("--rw")?),
            "--workdir" => out.workdir = Some(value("--workdir")?),
            "--user" => out.user = Some(value("--user")?),
            "--home" => out.home = Some(value("--home")?),
            "--create-ids" => {
                let v = value("--create-ids")?;
                let ids = v
                    .split_once(':')
                    .and_then(|(u, g)| Some((u.parse().ok()?, g.parse().ok()?)));
                out.create_ids = Some(ids.ok_or_else(|| format!("bad --create-ids {v:?}"))?);
            }
            "--port" => {
                let v = value("--port")?;
                out.port = Some(v.parse().map_err(|_| format!("bad --port {v:?}"))?);
            }
            "--" => {
                out.command = it.cloned().collect();
                break;
            }
            other => return Err(format!("unknown boot argument {other:?}")),
        }
    }
    if out.lower.is_some() != out.rw.is_some() {
        return Err("--lower and --rw go together".into());
    }
    if out.command.is_empty() {
        if let Some(json) = env_command.filter(|j| !j.trim().is_empty()) {
            out.command = serde_json::from_str(json)
                .map_err(|e| format!("{COMMAND_ENV}: {e}"))?;
        }
    }
    if out.port.is_none() && out.command.is_empty() {
        return Err("nothing to run: give --port and/or a command".into());
    }
    Ok(out)
}

/// Resolve a `--lower`/`--rw` device. `serial:<id>` names the virtio-blk
/// disk whose serial (the host's block id) is `<id>`, found under
/// `sys_block` (`/sys/block`): the device letters depend on the order the
/// host attached its disks, the serial does not. Anything else is a path.
pub fn resolve_device(spec: &str, sys_block: &std::path::Path) -> Result<String, String> {
    let Some(id) = spec.strip_prefix("serial:") else {
        return Ok(spec.to_string());
    };
    let entries =
        std::fs::read_dir(sys_block).map_err(|e| format!("list {}: {e}", sys_block.display()))?;
    let mut names: Vec<String> = entries
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    for name in names {
        let serial = sys_block.join(&name).join("serial");
        if std::fs::read_to_string(&serial).is_ok_and(|s| s.trim_end_matches(['\0', '\n', ' ']) == id) {
            return Ok(format!("/dev/{name}"));
        }
    }
    Err(format!("no disk with serial {id:?}"))
}

/// Rootfs patches for a disk-mode root (JSON list of `RootfsPatchConfig`).
pub const PATCHES_ENV: &str = "NANOSB_PATCHES";
/// Named scripts for a disk-mode root (JSON object `name -> content`).
pub const SCRIPTS_ENV: &str = "NANOSB_SCRIPTS";

/// Exit code when the root cannot be set up (nothing of the workload ran).
pub const EXIT_SETUP_FAILED: i32 = 125;

/// The agent's tmpfs in a disk-image root (see `runtime_dir`).
pub const RUNTIME_DIR: &str = "/.nanosb";

/// `/etc/resolv.conf` for a comma- or space-separated list of DNS servers.
pub fn resolv_conf(list: &str) -> String {
    list.split([',', ' '])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| format!("nameserver {s}\n"))
        .collect()
}

/// The host shares in a `NANOSB_MOUNTS` plan to hand to the workload user, as
/// `(target, whole tree)`: those the host marked with `give` and that are
/// writable. The host knows which are the sandbox's own (its `state/`); a
/// project or another folder of the user's is never marked on macOS and Linux.
/// A directory share is handed over as a tree, a single-file mount as the file
/// alone. The staging shares behind file mounts and the live
/// mounts directory (under `/.nanosb`) are skipped: they expose host
/// directories beyond what was mounted.
pub fn shares_to_give(plan_json: &str) -> Vec<(String, bool)> {
    let plans: Vec<serde_json::Value> = serde_json::from_str(plan_json).unwrap_or_default();
    plans
        .iter()
        .filter(|p| p["give"].as_bool() == Some(true))
        .filter(|p| !p["readonly"].as_bool().unwrap_or(false))
        .filter_map(|p| {
            let target = p["target"].as_str()?;
            match p["kind"].as_str()? {
                "virtiofs" if !target.starts_with("/.nanosb/") => Some((target.to_string(), true)),
                "file" => Some((target.to_string(), false)),
                _ => None,
            }
        })
        .collect()
}

/// Where cgroup2 is mounted in the guest.
pub const CGROUP_ROOT: &str = "/sys/fs/cgroup";
/// The cgroup that carries the sandbox's process limit.
pub const PIDS_CGROUP: &str = "nanosb";

/// Enable the pids controller under `root`, create the sandbox's cgroup
/// with `pids.max = max` and move the calling process into it.
pub fn write_pids_cgroup(root: &str, max: u32) -> std::io::Result<()> {
    let ctl = format!("{root}/cgroup.subtree_control");
    let enabled = std::fs::read_to_string(&ctl).unwrap_or_default();
    if !enabled.split_whitespace().any(|c| c == "pids") {
        std::fs::write(&ctl, "+pids")?;
    }
    let dir = format!("{root}/{PIDS_CGROUP}");
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e),
    }
    std::fs::write(format!("{dir}/pids.max"), max.to_string())?;
    std::fs::write(
        format!("{dir}/cgroup.procs"),
        std::process::id().to_string(),
    )
}

#[cfg(target_os = "linux")]
pub use linux::main;

#[cfg(target_os = "linux")]
mod linux {
    use super::{BootArgs, EXIT_SETUP_FAILED};
    use crate::diag;
    use crate::home;
    use exec_agent::tree::{open_dir, Tree, User};
    use exec_agent::workload_user::serves_as_workload;
    use std::ffi::CString;
    use std::os::fd::OwnedFd;
    use std::path::{Path, PathBuf};
    use std::io;
    use std::os::unix::process::CommandExt;

    const LOWER: &str = "/.nanosb/lower";
    const RW: &str = "/.nanosb/rw";
    const ROOT: &str = "/.nanosb/root";

    fn c(s: &str) -> CString {
        CString::new(s).expect("no NUL in mount arguments")
    }

    fn mount(
        src: &str,
        target: &str,
        fstype: Option<&str>,
        flags: libc::c_ulong,
        data: Option<&str>,
    ) -> io::Result<()> {
        let (src, target) = (c(src), c(target));
        let fstype = fstype.map(c);
        let data = data.map(c);
        let rc = unsafe {
            libc::mount(
                src.as_ptr(),
                target.as_ptr(),
                fstype.as_ref().map_or(std::ptr::null(), |f| f.as_ptr()),
                flags,
                data.as_ref()
                    .map_or(std::ptr::null(), |d| d.as_ptr() as *const libc::c_void),
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    fn mkdir_p(path: &str) -> io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn step(what: &str, r: io::Result<()>) -> Result<(), String> {
        r.map_err(|e| format!("{what}: {e}"))
    }

    /// Mount the base and the writable disk, stack them and switch the root.
    /// Returns the image's own tree and the boot root, both out of reach by
    /// path from then on.
    fn overlay_root(lower: &str, rw: &str) -> Result<(OwnedFd, OwnedFd), String> {
        // The init's mounts are shared; MS_MOVE refuses to move a mount out
        // of a shared parent, so make the whole tree private first.
        step(
            "make / private",
            mount("none", "/", None, libc::MS_REC | libc::MS_PRIVATE, None),
        )?;
        step(
            &format!("mount {lower} on {LOWER}"),
            mount(lower, LOWER, Some("ext4"), libc::MS_RDONLY, Some("noload")),
        )?;
        step(
            &format!("mount {rw} on {RW}"),
            mount(rw, RW, Some("ext4"), 0, None),
        )?;
        for d in ["upper", "work"] {
            step(&format!("mkdir {RW}/{d}"), mkdir_p(&format!("{RW}/{d}")))?;
        }
        step(
            "mount overlay",
            mount(
                "overlay",
                ROOT,
                Some("overlay"),
                0,
                Some(&format!(
                    "lowerdir={LOWER},upperdir={RW}/upper,workdir={RW}/work"
                )),
            ),
        )?;
        // The kernel file systems the init mounted move into the new root
        // (their submounts, e.g. /dev/pts and /sys/fs/cgroup, move along).
        for (dir, fstype) in [("/dev", "devtmpfs"), ("/proc", "proc"), ("/sys", "sysfs")] {
            let target = format!("{ROOT}{dir}");
            step(&format!("mkdir {target}"), mkdir_p(&target))?;
            if let Err(e) = mount(dir, &target, None, libc::MS_MOVE, None) {
                diag(&format!(
                    "exec-agent: move {dir}: {e}; mounting a fresh {fstype}"
                ));
                step(
                    &format!("mount {fstype} on {target}"),
                    mount(fstype, &target, Some(fstype), 0, None),
                )?;
            }
        }
        // The PTYs and POSIX shared memory need these under /dev; present
        // after a move, missing after a fresh devtmpfs.
        for (dir, fstype, data) in [
            ("/dev/pts", "devpts", "gid=5,mode=620,ptmxmode=666"),
            ("/dev/shm", "tmpfs", "mode=1777"),
        ] {
            let target = format!("{ROOT}{dir}");
            if !is_mountpoint(&target) {
                let _ = mkdir_p(&target);
                if let Err(e) = mount(fstype, &target, Some(fstype), 0, Some(data)) {
                    diag(&format!("exec-agent: mount {fstype} on {dir}: {e}"));
                }
            }
        }
        // The init's DHCP client wrote the gateway's DNS server into the boot
        // disk's /etc/resolv.conf; the image's own file would hide it. DNS
        // servers configured for the sandbox (NANOSANDBOX_DNS) replace both.
        let resolv = match std::env::var("NANOSANDBOX_DNS") {
            Ok(list) if !list.trim().is_empty() => Ok(super::resolv_conf(&list).into_bytes()),
            _ => std::fs::read("/etc/resolv.conf"),
        };
        if let Ok(resolv) = resolv {
            if !resolv.is_empty() {
                let dst = format!("{ROOT}/etc/resolv.conf");
                let _ = mkdir_p(&format!("{ROOT}/etc"));
                if std::fs::symlink_metadata(&dst).is_ok_and(|m| m.file_type().is_symlink()) {
                    let _ = std::fs::remove_file(&dst);
                }
                if let Err(e) = std::fs::write(&dst, &resolv) {
                    diag(&format!("exec-agent: write {dst}: {e}"));
                }
            }
        }
        let open = |p: &str| open_dir(Path::new(p)).map_err(|e| format!("open {p}: {e}"));
        let kept = (open(LOWER)?, open("/")?);
        switch_root()?;
        Ok(kept)
    }

    /// The rootfs patches the host passed (`NANOSB_PATCHES`), their staged
    /// sources below `boot_root`. They run on every boot over the persistent
    /// writable disk. Returns the paths they made.
    fn apply_patches(tree: &Tree, boot_root: &OwnedFd) -> Result<Vec<PathBuf>, String> {
        let Ok(json) = std::env::var(super::PATCHES_ENV) else {
            return Ok(Vec::new());
        };
        let patches: Vec<runtime_config::RootfsPatchConfig> =
            serde_json::from_str(&json).map_err(|e| format!("{}: {e}", super::PATCHES_ENV))?;
        exec_agent::patches::apply(tree, &patches, boot_root)
            .map_err(|e| format!("rootfs patches: {e}"))
    }

    /// The named scripts (`NANOSB_SCRIPTS`), written to
    /// `/.nanosb/scripts/<name>` in the guest's tmpfs.
    fn write_scripts() -> Result<(), String> {
        let Ok(json) = std::env::var(super::SCRIPTS_ENV) else {
            return Ok(());
        };
        let scripts: std::collections::HashMap<String, String> =
            serde_json::from_str(&json).map_err(|e| format!("{}: {e}", super::SCRIPTS_ENV))?;
        runtime_config::patch::write_scripts(std::path::Path::new("/"), &scripts)
            .map_err(|e| format!("scripts: {e}"))
    }

    /// Make ROOT the root: move it over `/` (as switch_root does) and chroot
    /// into it. Falls back to a plain chroot if the move is refused.
    fn switch_root() -> Result<(), String> {
        step(&format!("chdir {ROOT}"), std::env::set_current_dir(ROOT))?;
        if mount(".", "/", None, libc::MS_MOVE, None).is_ok() {
            step("chroot .", chroot("."))?;
        } else {
            step(&format!("chroot {ROOT}"), chroot(ROOT))?;
        }
        step("chdir /", std::env::set_current_dir("/"))
    }

    /// Whether `path` is a mount point (its device differs from its parent's).
    fn is_mountpoint(path: &str) -> bool {
        use std::os::unix::fs::MetadataExt;
        match (
            std::fs::metadata(path),
            std::fs::metadata(format!("{path}/..")),
        ) {
            (Ok(a), Ok(b)) => a.dev() != b.dev(),
            _ => false,
        }
    }

    fn chroot(dir: &str) -> io::Result<()> {
        let d = c(dir);
        if unsafe { libc::chroot(d.as_ptr()) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// The user the workload runs as (`--user`), as resolved in the guest.
    struct WorkloadUser {
        uid: u32,
        gid: u32,
    }

    /// The user as far as it is known before the patches, which may change
    /// `/etc/passwd`: its home decides which links in it they follow.
    fn expected_user(spec: &str, a: &BootArgs) -> Option<User> {
        use exec_agent::guest_user::{is_root, resolve_with_ids};
        if is_root(Some(spec)) {
            return None;
        }
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let (passwd, group) = (read("/etc/passwd"), read("/etc/group"));
        let r = resolve_with_ids(spec, a.home.as_deref(), &passwd, &group, a.create_ids).ok();
        let (uid, gid) = r.as_ref().map_or((u32::MAX - 1, u32::MAX - 1), |r| (r.uid, r.gid));
        let home = r.and_then(|r| r.home).filter(|h| h.starts_with('/'));
        // Its real path, when it is there yet.
        let home = home.map(|h| std::fs::canonicalize(&h).unwrap_or_else(|_| h.into()));
        Some(User { uid, gid, home })
    }

    /// Resolve `--user` in the new root: create a named user the image does
    /// not ship, record the ids for exec sessions (`/.nanosb_user.json`,
    /// read by `identity`), create the home and set the
    /// environment the Unix host sets for the guest (`USER`, `LOGNAME`,
    /// `KRUN_HOME`; `HOME` is the workload's own).
    fn setup_user(
        spec: &str,
        home: Option<&str>,
        ids: Option<(u32, u32)>,
        tree: &mut Tree,
    ) -> Result<Option<WorkloadUser>, String> {
        use exec_agent::guest_user::{append_line, is_root, resolve_with_ids};
        if is_root(Some(spec)) {
            return Ok(None);
        }
        let read = |p: &str| std::fs::read_to_string(p).unwrap_or_default();
        let r = resolve_with_ids(
            spec,
            home,
            &read("/etc/passwd"),
            &read("/etc/group"),
            ids,
        )?;
        if let Some(new) = &r.create {
            let _ = mkdir_p("/etc");
            let write = |p: &str, line: &str| {
                if line.is_empty() {
                    return Ok(());
                }
                std::fs::write(p, append_line(&read(p), line))
                    .map_err(|e| format!("write {p}: {e}"))
            };
            write("/etc/passwd", &new.passwd)?;
            write("/etc/group", &new.group)?;
            if std::path::Path::new("/etc/shadow").exists() {
                write("/etc/shadow", &new.shadow)?;
            }
        }
        let user = WorkloadUser {
            uid: r.uid,
            gid: r.gid,
        };
        tree.user = Some(User {
            uid: user.uid,
            gid: user.gid,
            home: None,
        });
        let ids = serde_json::json!({ "uid": r.uid, "gid": r.gid }).to_string();
        std::fs::write(exec_agent::workload_user::WORKLOAD_USER_FILE, ids)
            .map_err(|e| format!("write the workload user file: {e}"))?;
        if let Some(name) = &r.name {
            std::env::set_var("USER", name);
            std::env::set_var("LOGNAME", name);
        }
        if let Some(h) = r.home.as_deref().filter(|h| h.starts_with('/')) {
            home::make_home(tree, Path::new(h)).map_err(|e| format!("home {h}: {e}"))?;
            std::env::set_var("KRUN_HOME", h);
        }
        Ok(Some(user))
    }

    /// Drop to the workload user for good (supplementary groups cleared, as
    /// the Unix init and `process::drop_to` do).
    fn drop_to(user: &WorkloadUser) -> io::Result<()> {
        unsafe {
            if libc::setgroups(0, std::ptr::null()) != 0
                || libc::setgid(user.gid) != 0
                || libc::setuid(user.uid) != 0
            {
                return Err(io::Error::last_os_error());
            }
        }
        if let Ok(h) = std::env::var("KRUN_HOME") {
            std::env::set_var("HOME", h);
        }
        Ok(())
    }

    /// The host's sign that the workload ran: a file in the boot root, which
    /// macOS and Linux hosts share with the guest. Without it a VM that ends
    /// before the agent answered has failed to start; with it the workload has
    /// simply finished.
    struct Ran(std::fs::File);

    impl Ran {
        /// Create the file, empty. Done while still root.
        fn open(boot_root: &OwnedFd) -> io::Result<Ran> {
            let file = exec_agent::tree::proc_path(boot_root)
                .join(runtime_config::WORKLOAD_RAN_FILE.trim_start_matches('/'));
            std::fs::File::create(file).map(Ran)
        }

        fn set(&mut self, ran: bool) {
            use std::io::{Seek, Write};
            let r = if ran {
                self.0.write_all(b"1")
            } else {
                self.0.rewind().and_then(|_| self.0.set_len(0))
            };
            if let Err(e) = r.and_then(|_| self.0.sync_all()) {
                diag(&format!("exec-agent: note that the workload ran: {e}"));
            }
        }
    }

    fn exec_workload(cmd: &[String], user: Option<&WorkloadUser>, mut ran: Option<Ran>) -> ! {
        if let Some(u) = user {
            if let Err(e) = drop_to(u) {
                diag(&format!("exec-agent boot: drop to uid {}: {e}", u.uid));
                std::process::exit(EXIT_SETUP_FAILED);
            }
        }
        if let Some(r) = &mut ran {
            r.set(true);
        }
        let err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
        if let Some(r) = &mut ran {
            r.set(false);
        }
        diag(&format!("exec-agent: exec {}: {err}", cmd[0]));
        // The codes a shell uses: not found 127, found but not runnable 126.
        let code = if err.kind() == io::ErrorKind::NotFound {
            127
        } else {
            126
        };
        std::process::exit(code)
    }

    /// A private tmpfs at `/.nanosb` in the new root, holding a copy of this
    /// agent (the host runs `/.nanosb/exec-agent relay ...` over the exec
    /// channel) and the staging dirs of single-file mounts. Nothing of it
    /// lands on the sandbox's disk.
    fn runtime_dir() {
        let dir = super::RUNTIME_DIR;
        let _ = mkdir_p(dir);
        if let Err(e) = mount("tmpfs", dir, Some("tmpfs"), 0, Some("mode=0755")) {
            diag(&format!("exec-agent: tmpfs on {dir}: {e}"));
            return;
        }
        let dst = format!("{dir}/exec-agent");
        let copied = std::fs::copy("/proc/self/exe", &dst).and_then(|_| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755))
        });
        if let Err(e) = copied {
            diag(&format!("exec-agent: copy agent to {dst}: {e}"));
        }
    }

    /// The sandbox's hostname in `/etc/hostname` too, where programs read it
    /// (the root is the sandbox's own disk, so this stays private to it).
    fn write_hostname() {
        if let Ok(h) = std::env::var("NANOSB_HOSTNAME") {
            if !h.is_empty() {
                if let Err(e) = std::fs::write("/etc/hostname", format!("{h}\n")) {
                    diag(&format!("exec-agent: /etc/hostname: {e}"));
                }
            }
        }
    }

    /// Hand the shares the host marked to a non-root workload user.
    ///
    /// On macOS and Linux that is the sandbox's own `state/`, where an earlier
    /// session may have left root's files. The user's project and other
    /// folders are not walked: a large one takes long (19 s for 300,000
    /// files on a Mac), before the agent answers, and under a root supervisor it would change the
    /// owner of the user's files on the host.
    ///
    /// On Windows it is every writable share: the host stores no POSIX owner
    /// for its files, so the virtio-fs server reports them as root's (0:0,
    /// dirs 0755, files 0644) and the guest kernel refuses the workload user
    /// any write. The walk costs the boot at least one request per entry, and
    /// a second one for each entry given the first time.
    ///
    /// Entries still owned by root get the user as owner (a Windows server
    /// keeps it as WSL metadata on the host file); entries with another owner
    /// are left alone. Symlinks are not followed and the walk stays on each
    /// share.
    fn give_shares_to(u: &WorkloadUser) {
        let Ok(raw) = std::env::var("NANOSB_MOUNTS") else {
            return;
        };
        let dev = |p: &str| {
            use std::os::unix::fs::MetadataExt;
            std::fs::symlink_metadata(p).map(|m| m.dev()).ok()
        };
        for (target, whole_tree) in super::shares_to_give(&raw) {
            // Its mount failed: what is there is the sandbox's own disk, where
            // the user may have hard-linked a file of root's.
            if dev(&target) == dev("/") {
                continue;
            }
            let done = if whole_tree {
                chown_tree(&target, u)
            } else {
                chown_root_owned(std::path::Path::new(&target), u)
            };
            if let Err(e) = done {
                diag(&format!("exec-agent: give {target} to uid {}: {e}", u.uid));
            }
        }
    }

    fn chown_root_owned(p: &std::path::Path, u: &WorkloadUser) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(p)?;
        if m.uid() == 0 && m.gid() == 0 && !m.file_type().is_symlink() {
            std::os::unix::fs::lchown(p, Some(u.uid), Some(u.gid))?;
        }
        Ok(())
    }

    /// An entry that fails (the host changed or refused it) does not keep the
    /// rest from the user; the first failure is reported at the end.
    fn chown_tree(root: &str, u: &WorkloadUser) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let dev = std::fs::symlink_metadata(root)?.dev();
        let mut stack = vec![std::path::PathBuf::from(root)];
        let mut failed = None;
        while let Some(p) = stack.pop() {
            let mut visit = || -> io::Result<()> {
                let m = std::fs::symlink_metadata(&p)?;
                if m.dev() != dev {
                    return Ok(());
                }
                // First, so a folder that cannot be listed is given as well.
                let given = chown_root_owned(&p, u);
                if m.is_dir() {
                    for e in std::fs::read_dir(&p)? {
                        stack.push(e?.path());
                    }
                }
                given
            };
            match visit() {
                Err(e) if e.kind() != io::ErrorKind::NotFound => {
                    failed.get_or_insert(e);
                }
                _ => {}
            }
        }
        failed.map_or(Ok(()), Err)
    }

    /// `NANOSB_PIDS_MAX`: put this process (and so the workload, the exec
    /// server and every exec session) in a pids cgroup with that limit.
    fn limit_pids() -> Result<(), String> {
        let Some(max) = std::env::var("NANOSB_PIDS_MAX")
            .ok()
            .and_then(|v| v.trim().parse::<u32>().ok())
            .filter(|n| *n > 0)
        else {
            return Ok(());
        };
        let root = super::CGROUP_ROOT;
        if !std::path::Path::new(&format!("{root}/cgroup.controllers")).exists() {
            mount("cgroup2", root, Some("cgroup2"), 0, None)
                .map_err(|e| format!("pids limit: mount cgroup2 at {root}: {e}"))?;
        }
        super::write_pids_cgroup(root, max).map_err(|e| format!("pids limit {max}: {e}"))
    }

    /// What `setup` leaves for `main`: the workload user and the Docker
    /// config to bootstrap in the serving process.
    struct Setup {
        user: Option<WorkloadUser>,
        docker: Option<runtime_config::DockerConfig>,
        ran: Option<Ran>,
    }

    fn setup(a: &BootArgs) -> Result<Setup, String> {
        let mut image = None;
        let mut boot_root = None;
        if let (Some(lower), Some(rw)) = (&a.lower, &a.rw) {
            let sys = std::path::Path::new("/sys/block");
            let lower = super::resolve_device(lower, sys)?;
            let rw = super::resolve_device(rw, sys)?;
            let (lower, old) = overlay_root(&lower, &rw)?;
            (image, boot_root) = (Some(lower), Some(old));
        }
        let user = a.user.as_deref().and_then(|spec| expected_user(spec, a));
        let mut tree = Tree::open(Path::new("/"), image, user, crate::notice)
            .map_err(|e| format!("open /: {e}"))?;
        let mut patched = Vec::new();
        if let Some(boot_root) = &boot_root {
            patched = apply_patches(&tree, boot_root)?;
            runtime_dir();
            write_scripts()?;
        }
        let user = match &a.user {
            Some(spec) => setup_user(spec, a.home.as_deref(), a.create_ids, &mut tree)?,
            None => None,
        };
        if let Some((u, home)) = tree.user.as_ref().and_then(|u| Some((u, u.home.as_ref()?))) {
            if let Err(e) = exec_agent::patches::give(&tree, &patched, home, u.uid, u.gid) {
                diag(&format!("exec-agent: patches in the home: {e}"));
            }
        }
        let docker = crate::apply_startup_config(&tree);
        // After the mounts: the directory may be one of them.
        if let Some(w) = a.workdir.as_deref().filter(|w| w.starts_with('/')) {
            if let Err(e) = home::enter_workdir(&tree, Path::new(w)) {
                crate::notice(&format!("the working directory {w} is not used: {e}"));
            }
        }
        if let Some(u) = &user {
            give_shares_to(u);
        }
        limit_pids()?;
        write_hostname();
        crate::workspace::seed_from_env(user.as_ref().map(|u| (u.uid, u.gid)))
            .map_err(|e| format!("workspace: {e}"))?;
        crate::write_notices();
        let ran = boot_root.as_ref().and_then(|b| Ran::open(b).ok());
        Ok(Setup { user, docker, ran })
    }

    /// Entry point of `exec-agent boot`. Never returns.
    pub fn main(args: &[String]) -> ! {
        let env_command = std::env::var(super::COMMAND_ENV).ok();
        std::env::remove_var(super::COMMAND_ENV);
        let a = match super::parse_with(args, env_command.as_deref()) {
            Ok(a) => a,
            Err(e) => {
                diag(&format!("exec-agent boot: {e}"));
                std::process::exit(2);
            }
        };
        let Setup { user, docker, ran } = match setup(&a) {
            Ok(s) => s,
            Err(e) => {
                diag(&format!("exec-agent boot: {e}"));
                std::process::exit(EXIT_SETUP_FAILED);
            }
        };
        let docker_on = docker.as_ref().is_some_and(|d| d.enabled);
        crate::identity::configure(
            user.as_ref().map(|u| (u.uid, u.gid)),
            serves_as_workload(!a.command.is_empty(), docker_on),
        );
        match (a.port, a.command.is_empty()) {
            (Some(port), true) => {
                crate::start_docker(docker);
                let code = match crate::serve_forever(port) {
                    Ok(()) => 0,
                    Err(e) => {
                        diag(&format!("exec-agent: {e}"));
                        1
                    }
                };
                std::process::exit(code)
            }
            (Some(port), false) => {
                // Fork before any thread exists: the child serves the exec
                // channel, this process becomes the workload.
                match unsafe { libc::fork() } {
                    0 => {
                        unsafe { libc::setsid() };
                        // The serving child stays root: it bootstraps
                        // dockerd and runs exec sessions (see `identity`).
                        crate::start_docker(docker);
                        if let Err(e) = crate::serve_forever(port) {
                            diag(&format!("exec-agent: {e}"));
                        }
                        std::process::exit(1)
                    }
                    pid if pid < 0 => {
                        diag(&format!(
                            "exec-agent boot: fork: {}",
                            io::Error::last_os_error()
                        ));
                        std::process::exit(EXIT_SETUP_FAILED)
                    }
                    _ => exec_workload(&a.command, user.as_ref(), ran),
                }
            }
            (None, _) => {
                if docker.is_some() {
                    diag("exec-agent boot: Docker needs the exec channel (--port); not started");
                }
                exec_workload(&a.command, user.as_ref(), ran)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_marked_writable_shares_are_given() {
        let plan = r#"[
            {"target":"/data","kind":"virtiofs","tag":"mount0","readonly":false,"give":true},
            {"target":"/project","kind":"virtiofs","tag":"nanosb-1","readonly":false},
            {"target":"/ro","kind":"virtiofs","tag":"mount1","readonly":true,"give":true},
            {"target":"/.nanosb/mnt/mount2","kind":"virtiofs","tag":"mount2","readonly":false,"give":true},
            {"target":"/etc/app.conf","kind":"file","source":"/.nanosb/mnt/mount2/app.conf","readonly":false,"give":true},
            {"target":"/.nanosb/hot","kind":"virtiofs","tag":"nanosb-hot","readonly":false,"give":true},
            {"target":"/scratch","kind":"tmpfs","readonly":false},
            {"target":"/var/lib/docker","kind":"disk","readonly":false}
        ]"#;
        assert_eq!(
            shares_to_give(plan),
            vec![
                ("/data".to_string(), true),
                ("/etc/app.conf".to_string(), false)
            ]
        );
        assert!(shares_to_give("not json").is_empty());
    }

    #[test]
    fn pids_cgroup_files() {
        let d = std::env::temp_dir().join(format!("nanosb-pids-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        let root = d.to_str().unwrap();
        std::fs::write(d.join("cgroup.subtree_control"), "").unwrap();
        write_pids_cgroup(root, 64).unwrap();
        assert_eq!(
            std::fs::read_to_string(d.join("cgroup.subtree_control")).unwrap(),
            "+pids"
        );
        let g = d.join(PIDS_CGROUP);
        assert_eq!(std::fs::read_to_string(g.join("pids.max")).unwrap(), "64");
        assert_eq!(
            std::fs::read_to_string(g.join("cgroup.procs")).unwrap(),
            std::process::id().to_string()
        );
        // Again (restart in the same root): no error.
        write_pids_cgroup(root, 32).unwrap();
        assert_eq!(std::fs::read_to_string(g.join("pids.max")).unwrap(), "32");
        let _ = std::fs::remove_dir_all(&d);
    }

    fn s(v: &[&str]) -> Vec<String> {
        v.iter().map(|x| x.to_string()).collect()
    }

    #[test]
    fn parses_full_form() {
        let a = parse(&s(&[
            "--lower",
            "/dev/vdb",
            "--rw",
            "/dev/vdc",
            "--workdir",
            "/home/developer",
            "--user",
            "developer",
            "--home",
            "/home/developer",
            "--port",
            "1024",
            "--",
            "echo",
            "--port",
            "x",
        ]))
        .unwrap();
        assert_eq!(a.user.as_deref(), Some("developer"));
        assert_eq!(a.home.as_deref(), Some("/home/developer"));
        assert_eq!(a.lower.as_deref(), Some("/dev/vdb"));
        assert_eq!(a.rw.as_deref(), Some("/dev/vdc"));
        assert_eq!(a.workdir.as_deref(), Some("/home/developer"));
        assert_eq!(a.port, Some(1024));
        assert_eq!(a.command, s(&["echo", "--port", "x"]));
    }

    #[test]
    fn port_only_and_command_only() {
        assert_eq!(parse(&s(&["--port", "7"])).unwrap().port, Some(7));
        assert_eq!(
            parse(&s(&["--", "/bin/true"])).unwrap().command,
            s(&["/bin/true"])
        );
    }

    #[test]
    fn devices_resolve_by_serial() {
        let dir = std::env::temp_dir().join(format!("sysblock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        for (name, serial) in [("vda", "disk0\n"), ("vdb", "nsb-base"), ("vdc", "nsb-rw\0\0")] {
            std::fs::create_dir_all(dir.join(name)).unwrap();
            std::fs::write(dir.join(name).join("serial"), serial).unwrap();
        }
        std::fs::create_dir_all(dir.join("loop0")).unwrap();
        assert_eq!(resolve_device("serial:nsb-base", &dir).unwrap(), "/dev/vdb");
        assert_eq!(resolve_device("serial:nsb-rw", &dir).unwrap(), "/dev/vdc");
        assert_eq!(resolve_device("serial:disk0", &dir).unwrap(), "/dev/vda");
        assert!(resolve_device("serial:nope", &dir).is_err());
        assert_eq!(resolve_device("/dev/vdb", &dir).unwrap(), "/dev/vdb");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dns_servers_become_resolv_conf() {
        assert_eq!(
            resolv_conf("1.1.1.1, 9.9.9.9"),
            "nameserver 1.1.1.1\nnameserver 9.9.9.9\n"
        );
        assert_eq!(resolv_conf(" "), "");
    }

    #[test]
    fn command_from_the_env() {
        let a = parse_with(&s(&["--port", "1"]), Some(r#"["sh","-c","exit 7"]"#)).unwrap();
        assert_eq!(a.command, s(&["sh", "-c", "exit 7"]));
        let a = parse_with(&s(&[]), Some(r#"["true"]"#)).unwrap();
        assert_eq!(a.command, s(&["true"]));
        // Arguments win over the env.
        let a = parse_with(&s(&["--", "id"]), Some(r#"["true"]"#)).unwrap();
        assert_eq!(a.command, s(&["id"]));
        assert!(parse_with(&s(&[]), Some("not json")).is_err());
    }

    #[test]
    fn parses_create_ids() {
        let a = parse(&s(&["--user", "dev", "--create-ids", "501:20", "--port", "1"])).unwrap();
        assert_eq!(a.create_ids, Some((501, 20)));
        assert!(parse(&s(&["--create-ids", "501", "--port", "1"])).is_err());
    }

    #[test]
    fn rejects_bad_input() {
        assert!(parse(&[]).is_err());
        assert!(parse(&s(&["--port"])).is_err());
        assert!(parse(&s(&["--port", "x"])).is_err());
        assert!(parse(&s(&["--lower", "/dev/vdb", "--port", "1"])).is_err());
        assert!(parse(&s(&["--what"])).is_err());
    }
}
