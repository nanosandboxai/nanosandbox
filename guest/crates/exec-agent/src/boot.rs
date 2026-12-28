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
//!
//! With `--folder` the root is the host's folder and stays: see [`crate::folder`].
//! `--user` is then `UID[:GID]`, as the host resolved it.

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
    /// The root is a folder of the host, set up already.
    pub folder: bool,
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
            "--folder" => out.folder = true,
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
    if out.folder && out.lower.is_some() {
        return Err("--folder takes no --lower and --rw".into());
    }
    if out.command.is_empty() {
        if let Some(json) = env_command.filter(|j| !j.trim().is_empty()) {
            out.command = serde_json::from_str(json).map_err(|e| format!("{COMMAND_ENV}: {e}"))?;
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
        if std::fs::read_to_string(&serial)
            .is_ok_and(|s| s.trim_end_matches(['\0', '\n', ' ']) == id)
        {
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

#[cfg(all(test, target_os = "linux"))]
pub(crate) use linux::give_shares;
#[cfg(target_os = "linux")]
pub use linux::main;

#[cfg(target_os = "linux")]
pub(crate) mod linux {
    use super::{BootArgs, EXIT_SETUP_FAILED};
    use crate::diag;
    use crate::home;
    use exec_agent::tree::{open_dir, Tree, User};
    use exec_agent::workload_user::serves_as_workload;
    use std::ffi::CString;
    use std::fs::File;
    use std::io;
    use std::io::{Read, Write};
    use std::os::fd::{FromRawFd, OwnedFd};
    use std::os::unix::process::CommandExt;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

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
        // No path leads to it later on.
        // Opened for reading: a descriptor of the path alone can neither sync nor hold it.
        match std::fs::File::open(RW) {
            Ok(file) => crate::flush::keep_disk(file.into()),
            Err(e) => diag(&format!("exec-agent: open {RW}: {e}")),
        }
        crate::grow::own_disk(rw, RW);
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
    pub(crate) struct WorkloadUser {
        pub uid: u32,
        pub gid: u32,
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
        let (uid, gid) = r
            .as_ref()
            .map_or((u32::MAX - 1, u32::MAX - 1), |r| (r.uid, r.gid));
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
        let r = resolve_with_ids(spec, home, &read("/etc/passwd"), &read("/etc/group"), ids)?;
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

    /// The file of [`Ran`]: where the host names it, else in the boot root.
    fn ran_file(boot_root: Option<&OwnedFd>) -> Option<PathBuf> {
        if let Some(p) = std::env::var_os(runtime_config::WORKLOAD_RAN_ENV) {
            return Some(p.into());
        }
        let name = runtime_config::WORKLOAD_RAN_FILE.trim_start_matches('/');
        Some(exec_agent::tree::proc_path(boot_root?).join(name))
    }

    /// Leave the reason for a boot that is given up for the host: what this
    /// process writes to the console can be lost when the VM ends with it.
    pub(crate) fn tell_failure(boot_root: Option<&OwnedFd>, reason: &str) {
        let Some(file) = ran_file(boot_root) else {
            return;
        };
        let mut name = file.into_os_string();
        name.push(runtime_config::BOOT_FAILED_SUFFIX);
        let told = File::create(&name).and_then(|mut f| {
            f.write_all(reason.as_bytes())?;
            f.sync_all()
        });
        if let Err(e) = told {
            diag(&format!("exec-agent: {}: {e}", Path::new(&name).display()));
        }
    }

    /// What becoming the workload needs after the boot is over, tried in a process of its
    /// own while it is not: from then on the host does not listen to this one any more.
    /// That process says why it can't be done, and the error is empty then.
    fn rehearse(user: Option<&WorkloadUser>) -> Result<(), String> {
        in_a_child(|| {
            let Some(u) = user else { return true };
            let tried = drop_to(u);
            if let Err(e) = &tried {
                diag(&format!("exec-agent boot: drop to uid {}: {e}", u.uid));
            }
            tried.is_ok()
        })
        .map_err(|e| match e.is_empty() {
            true => e,
            false => format!("try to become the workload: {e}"),
        })
    }

    /// Whether `tried` holds in a process of its own; the error is empty when it does not.
    fn in_a_child(tried: impl FnOnce() -> bool) -> Result<(), String> {
        use std::os::unix::process::ExitStatusExt;
        // SAFETY: there is one thread, and the child only ends.
        match unsafe { libc::fork() } {
            0 => {
                let code = i32::from(!tried());
                unsafe { libc::_exit(code) }
            }
            pid if pid < 0 => Err(format!("fork: {}", io::Error::last_os_error())),
            pid => {
                let mut status = 0;
                while unsafe { libc::waitpid(pid, &mut status, 0) } != pid {
                    let e = io::Error::last_os_error();
                    if e.kind() != io::ErrorKind::Interrupted {
                        return Err(format!("wait for it: {e}"));
                    }
                }
                let status = std::process::ExitStatus::from_raw(status);
                match (status.success(), status.signal()) {
                    (true, _) => Ok(()),
                    (false, Some(_)) => Err(format!("it was ended ({status})")),
                    (false, None) => Err(String::new()),
                }
            }
        }
    }

    /// The host's sign that the workload ran: a file in the boot root, which
    /// macOS and Linux hosts share with the guest, or in the share a Windows
    /// host names. Without it a VM that ends
    /// before the agent answered has failed to start; with it the workload has
    /// simply finished.
    pub(crate) struct Ran(std::fs::File, PathBuf);

    impl Ran {
        /// Create the file, empty. Done while still root.
        pub(crate) fn open(boot_root: Option<&OwnedFd>) -> Option<Ran> {
            let file = ran_file(boot_root);
            std::env::remove_var(runtime_config::WORKLOAD_RAN_ENV);
            let file = file?;
            match std::fs::File::create(&file) {
                Ok(f) => Some(Ran(f, file)),
                Err(e) => {
                    diag(&format!("exec-agent: {}: {e}", file.display()));
                    None
                }
            }
        }

        pub(crate) fn set(&mut self, ran: bool) {
            use std::io::Seek;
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

    /// Fork the process that runs `serve`, and return the workload's end of a
    /// pipe between the two. The kernel closes that end when the workload's
    /// program is executed; a failure is written to it. So [`program_runs`] on
    /// the other end is certain, however long either takes.
    fn fork_server(serve: impl FnOnce(File) -> i32) -> io::Result<File> {
        let mut fds = [0; 2];
        if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
            return Err(io::Error::last_os_error());
        }
        let [server, workload] = fds.map(|fd| unsafe { File::from_raw_fd(fd) });
        match unsafe { libc::fork() } {
            0 => {
                drop(workload);
                unsafe { libc::setsid() };
                std::process::exit(serve(server))
            }
            pid if pid < 0 => Err(io::Error::last_os_error()),
            _ => Ok(workload),
        }
    }

    /// Wait until the workload's program was executed (true) or could not be.
    pub(crate) fn program_runs(mut server: File) -> bool {
        loop {
            match server.read(&mut [0]) {
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                r => return matches!(r, Ok(0)),
            }
        }
    }

    /// How long to keep the VM up after the workload ended (see
    /// [`runtime_config::WORKLOAD_HOLD_ENV`]); `None`: not at all.
    fn hold_secs() -> Option<u64> {
        let secs = std::env::var(runtime_config::WORKLOAD_HOLD_ENV).ok();
        std::env::remove_var(runtime_config::WORKLOAD_HOLD_ENV);
        secs?.parse().ok().filter(|s| *s > 0)
    }

    /// Run the workload as a child, and once it ended keep the VM up for the
    /// host's save: tell the host its exit code beside the `ran` file, and wait
    /// for the host's release there, at most `hold`. Returns the workload's
    /// exit code.
    fn run_and_hold(
        cmd: &[String],
        user: Option<&WorkloadUser>,
        ran: Option<Ran>,
        failed: Option<File>,
        hold: Duration,
    ) -> i32 {
        let place = ran.as_ref().map(|r| r.1.clone());
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            // A group of its own, not the boot's.
            unsafe { libc::setpgid(0, 0) };
            std::process::exit(exec_workload(cmd, user, ran, failed, false));
        }
        // Only the workload holds the pipe's end now: its exec closes it.
        drop(failed);
        if pid < 0 {
            diag(&format!(
                "exec-agent boot: fork: {}",
                io::Error::last_os_error()
            ));
            return EXIT_SETUP_FAILED;
        }
        // This is the VM's first process: every orphan comes to it, so all
        // are reaped until the workload's own end.
        let status = loop {
            let mut status = 0;
            match unsafe { libc::waitpid(-1, &mut status, 0) } {
                got if got == pid => break status,
                got if got > 0 => {}
                _ if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted => {}
                _ => return EXIT_SETUP_FAILED,
            }
        };
        // What it left running goes on: the host ends that before the last part of its save
        // ([`crate::quiet`]), and gives it the time to save its work. Nothing is written
        // after that.
        let code = exit_code(status);
        let Some(place) = place else { return code };
        hold_for_host(&place, code, hold, HOLD_MAX, Duration::from_millis(500));
        code
    }

    /// The exit code a shell gives for wait status `status`.
    pub(super) fn exit_code(status: i32) -> i32 {
        if libc::WIFEXITED(status) {
            libc::WEXITSTATUS(status)
        } else if libc::WIFSIGNALED(status) {
            128 + libc::WTERMSIG(status)
        } else {
            1
        }
    }

    /// Tell the host that the workload ended with `code` (`<ran>.ended`), then
    /// wait for its release (`<ran>.release`), `hold` at most.
    /// The longest a save may hold the VM up, as long as the host's sign
    /// that it saves stays fresh (the host's own limit for a save).
    const HOLD_MAX: Duration = Duration::from_secs(2 * 60 * 60);

    /// How long the host's sign that it saves may stay the same before the
    /// guest stops waiting (the host writes a new one every 2 s).
    const SAVING_FRESH: Duration = Duration::from_secs(30);

    /// Tell the host that the workload ended with `code` (`<ran>.ended`), then
    /// wait for its release (`<ran>.release`, written after that): `hold` for
    /// a host that does not answer, as long as its sign that it saves
    /// (`<ran>.saving`) stays fresh, `max` in all.
    pub(super) fn hold_for_host(
        ran: &std::path::Path,
        code: i32,
        hold: Duration,
        max: Duration,
        tick: Duration,
    ) {
        let with = |suffix: &str| {
            let mut p = ran.as_os_str().to_owned();
            p.push(suffix);
            PathBuf::from(p)
        };
        let ended = with(runtime_config::WORKLOAD_ENDED_SUFFIX);
        let release = with(runtime_config::WORKLOAD_RELEASE_SUFFIX);
        let saving = with(runtime_config::WORKLOAD_SAVING_SUFFIX);
        // What was there before (the workload may have written it) counts not.
        let _ = std::fs::remove_file(&release);
        let _ = std::fs::remove_file(&saving);
        let told = std::fs::File::create(&ended).and_then(|mut f| {
            f.write_all(code.to_string().as_bytes())
                .and_then(|()| f.sync_all())
        });
        if let Err(e) = told {
            diag(&format!(
                "exec-agent: tell the host the workload ended: {e}"
            ));
            return;
        }
        // The host's sign changes while it saves; judged by this clock alone.
        let start = std::time::Instant::now();
        let mut said: Option<Vec<u8>> = None;
        let mut changed: Option<std::time::Instant> = None;
        while start.elapsed() < max {
            if release.exists() {
                return;
            }
            let now = std::fs::read(&saving).ok().map(|mut b| {
                b.truncate(64);
                b
            });
            if now.is_some() && now != said {
                said = now;
                changed = Some(std::time::Instant::now());
            }
            let saving_on = changed.is_some_and(|t| t.elapsed() < SAVING_FRESH);
            if start.elapsed() >= hold && !saving_on {
                break;
            }
            std::thread::sleep(tick);
        }
        diag("exec-agent: the host did not save the sandbox's work in time");
    }

    /// Become the workload. Returns only if that fails, with the exit code;
    /// `failed` is told first. `shell_runs_scripts`: a script without a `#!` line
    /// is given to `/bin/sh`, as the `execvp` of the guest init (glibc) does.
    pub(crate) fn exec_workload(
        cmd: &[String],
        user: Option<&WorkloadUser>,
        mut ran: Option<Ran>,
        mut failed: Option<File>,
        shell_runs_scripts: bool,
    ) -> i32 {
        let mut fail = || {
            if let Some(f) = &mut failed {
                let _ = f.write_all(b"1");
            }
        };
        if let Some(u) = user {
            if let Err(e) = drop_to(u) {
                fail();
                diag(&format!("exec-agent boot: drop to uid {}: {e}", u.uid));
                return EXIT_SETUP_FAILED;
            }
        }
        if let Some(r) = &mut ran {
            r.set(true);
        }
        let mut err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
        if shell_runs_scripts && err.raw_os_error() == Some(libc::ENOEXEC) {
            if let Some(script) = crate::folder::find_program(&cmd[0]) {
                let mut sh = std::process::Command::new("/bin/sh");
                err = sh.arg(script).args(&cmd[1..]).exec();
            }
        }
        fail();
        if let Some(r) = &mut ran {
            r.set(false);
        }
        diag(&format!("exec-agent: exec {}: {err}", cmd[0]));
        // The codes a shell uses: not found 127, found but not runnable 126.
        if err.kind() == io::ErrorKind::NotFound {
            127
        } else {
            126
        }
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
    /// files on a Mac), before the agent answers, and under a root supervisor
    /// it would change the owner of the user's files on the host.
    ///
    /// On Windows it is every writable share: the host stores no POSIX owner
    /// for its files, so the virtio-fs server reports them as root's (0:0,
    /// dirs 0755, files 0644) and the guest kernel refuses the workload user
    /// any write. The walk costs the boot at least one request per entry, and
    /// a second one for each entry given the first time.
    ///
    /// With libkrun patch 0007 such a server reports files without a stored
    /// owner as the share's root's, which `apply_one_mount` has given away
    /// before (`give_root`). What is still 0:0 here was stored so: by a root
    /// sandbox, a root session or Docker. Nobody else hands that over.
    ///
    /// Entries still owned by root get the user as owner (a Windows server
    /// keeps it as WSL metadata on the host file), or the owner the spec names
    /// for the mount; entries with another owner are left alone. Symlinks are
    /// not followed and the walk stays on each share.
    pub(crate) fn give_shares(shares: &[crate::Given], uid: u32, gid: u32) {
        for share in shares {
            let uid = share.uid.unwrap_or(uid);
            let gid = share.gid.unwrap_or(gid);
            // The `.` makes a folder of the link; a file has none.
            let path = exec_agent::tree::proc_path(&share.mounted);
            let done = if path.is_dir() {
                chown_tree(&path.join("."), uid, gid)
            } else {
                exec_agent::tree::give_file(&share.mounted, uid, gid)
            };
            if let Err(e) = done {
                diag(&format!("exec-agent: give a share to uid {uid}: {e}"));
            }
        }
    }

    fn chown_root_owned(p: &std::path::Path, uid: u32, gid: u32) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(p)?;
        if m.uid() == 0 && m.gid() == 0 && !m.file_type().is_symlink() {
            std::os::unix::fs::lchown(p, Some(uid), Some(gid))?;
        }
        Ok(())
    }

    /// An entry that fails (the host changed or refused it) does not keep the
    /// rest from the user; the first failure is reported at the end.
    fn chown_tree(root: &Path, uid: u32, gid: u32) -> io::Result<()> {
        use std::os::unix::fs::MetadataExt;
        let dev = std::fs::symlink_metadata(root)?.dev();
        let mut stack = vec![root.to_path_buf()];
        let mut failed = None;
        while let Some(p) = stack.pop() {
            let mut visit = || -> io::Result<()> {
                let m = std::fs::symlink_metadata(&p)?;
                if m.dev() != dev {
                    return Ok(());
                }
                // First, so a folder that cannot be listed is given as well.
                let given = chown_root_owned(&p, uid, gid);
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

    /// `boot_root` gets the folder the host shares, once another root is over
    /// it.
    fn setup(a: &BootArgs, boot_root: &mut Option<OwnedFd>) -> Result<Setup, String> {
        let mut image = None;
        if let (Some(lower), Some(rw)) = (&a.lower, &a.rw) {
            let sys = std::path::Path::new("/sys/block");
            let lower = super::resolve_device(lower, sys)?;
            let rw = super::resolve_device(rw, sys)?;
            let (lower, old) = overlay_root(&lower, &rw)?;
            (image, *boot_root) = (Some(lower), Some(old));
        }
        let user = a.user.as_deref().and_then(|spec| expected_user(spec, a));
        let mut tree = Tree::open(Path::new("/"), image, user, crate::notice)
            .map_err(|e| format!("open /: {e}"))?;
        let mut patched = Vec::new();
        if let Some(boot_root) = boot_root.as_ref() {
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
        // Before the mounts, like everything root writes to `/etc`.
        write_hostname();
        let crate::Started { docker, give } = crate::apply_startup_config(&tree)?;
        // After the mounts: the directory may be one of them.
        if let Some(w) = a.workdir.as_deref().filter(|w| w.starts_with('/')) {
            if let Err(e) = home::enter_workdir(&tree, Path::new(w)) {
                crate::notice(&format!("the working directory {w} is not used: {e}"));
            }
        }
        if let Some(u) = &user {
            give_shares(&give, u.uid, u.gid);
        }
        limit_pids()?;
        crate::workspace::seed_from_env(user.as_ref().map(|u| (u.uid, u.gid)))
            .map_err(|e| format!("workspace: {e}"))?;
        crate::write_notices();
        let ran = Ran::open(boot_root.as_ref());
        Ok(Setup { user, docker, ran })
    }

    /// Write `line` whole to `fd`. (`std`'s stderr takes a closed one for written.)
    pub(super) fn write_line(fd: libc::c_int, line: &str) -> io::Result<()> {
        let line = format!("{line}\n");
        let mut rest = line.as_bytes();
        while !rest.is_empty() {
            // SAFETY: `rest` is readable for the length given.
            match unsafe { libc::write(fd, rest.as_ptr().cast(), rest.len()) } {
                0 => return Err(io::ErrorKind::WriteZero.into()),
                n if n > 0 => rest = &rest[n as usize..],
                _ => match io::Error::last_os_error() {
                    e if e.kind() == io::ErrorKind::Interrupted => {}
                    e => return Err(e),
                },
            }
        }
        Ok(())
    }

    /// Entry point of `exec-agent boot`. Never returns.
    pub fn main(args: &[String]) -> ! {
        let end_mark = std::env::var(runtime_config::BOOT_END_ENV).ok();
        std::env::remove_var(runtime_config::BOOT_END_ENV);
        let env_command = std::env::var(super::COMMAND_ENV).ok();
        std::env::remove_var(super::COMMAND_ENV);
        let a = match super::parse_with(args, env_command.as_deref()) {
            Ok(a) => a,
            Err(e) => {
                diag(&format!("exec-agent boot: {e}"));
                std::process::exit(2);
            }
        };
        if a.folder {
            crate::folder::main(&a);
        }
        let mut boot_root = None;
        let Setup { user, docker, ran } = match setup(&a, &mut boot_root) {
            Ok(s) => s,
            Err(e) => {
                diag(&format!("exec-agent boot: {e}"));
                tell_failure(boot_root.as_ref(), &e);
                std::process::exit(EXIT_SETUP_FAILED);
            }
        };
        if !a.command.is_empty() {
            if let Err(e) = rehearse(user.as_ref()) {
                if !e.is_empty() {
                    diag(&format!("exec-agent boot: {e}"));
                }
                std::process::exit(EXIT_SETUP_FAILED);
            }
        }
        // Nothing else has run yet. Without the mark the host would take what the
        // workload says for the boot's, so then there is no workload.
        if let Some(mark) = end_mark {
            if let Err(e) = write_line(2, &mark) {
                diag(&format!("exec-agent boot: say that the boot is over: {e}"));
                std::process::exit(EXIT_SETUP_FAILED);
            }
        }
        let docker_on = docker.as_ref().is_some_and(|d| d.enabled);
        crate::identity::configure(
            user.as_ref().map(|u| (u.uid, u.gid)),
            serves_as_workload(!a.command.is_empty(), docker_on),
        );
        match (a.port, a.command.is_empty()) {
            (Some(port), true) => {
                crate::start_docker(docker);
                let code = match crate::serve_forever(port, || true) {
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
                // The host saves the workspace once the workload ended: this process
                // waits for that then.
                let hold = hold_secs();
                let server = fork_server(|pipe| {
                    if hold.is_none() {
                        crate::quiet::parent_is_the_workload();
                    }
                    // The serving child stays root: it bootstraps
                    // dockerd and runs exec sessions (see `identity`).
                    crate::start_docker(docker);
                    if let Err(e) = crate::serve_forever(port, || program_runs(pipe)) {
                        diag(&format!("exec-agent: {e}"));
                    }
                    1
                });
                std::process::exit(match server {
                    Ok(pipe) => match hold {
                        Some(secs) => run_and_hold(
                            &a.command,
                            user.as_ref(),
                            ran,
                            Some(pipe),
                            Duration::from_secs(secs),
                        ),
                        None => exec_workload(&a.command, user.as_ref(), ran, Some(pipe), false),
                    },
                    Err(e) => {
                        diag(&format!("exec-agent boot: fork: {e}"));
                        EXIT_SETUP_FAILED
                    }
                })
            }
            (None, _) => {
                if docker.is_some() {
                    diag("exec-agent boot: Docker needs the exec channel (--port); not started");
                }
                std::process::exit(exec_workload(&a.command, user.as_ref(), ran, None, false))
            }
        }
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use std::time::{Duration, Instant};

        #[test]
        fn a_line_is_written_whole_or_not_at_all() {
            use std::os::fd::AsRawFd;
            let (mut read, write) = io::pipe().unwrap();
            write_line(write.as_raw_fd(), "over").unwrap();
            drop(write);
            let mut said = String::new();
            read.read_to_string(&mut said).unwrap();
            assert_eq!(said, "over\n");
            assert!(write_line(-1, "over").is_err());
        }

        /// The host is told the code, and the guest waits for its release,
        /// or the time.
        #[test]
        fn the_vm_waits_for_the_hosts_save() {
            let dir = std::env::temp_dir().join(format!("nsb-hold-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let ran = dir.join("ran");
            let ms = Duration::from_millis;
            // A release left from before counts not; no host: the hold.
            std::fs::write(dir.join("ran.release"), "").unwrap();
            let t = Instant::now();
            hold_for_host(&ran, 7, ms(300), Duration::from_secs(30), ms(20));
            assert!(t.elapsed() >= ms(300));
            assert_eq!(std::fs::read_to_string(dir.join("ran.ended")).unwrap(), "7");
            // A host that saves holds it longer than the hold; its release ends it.
            let (saving, done) = (dir.join("ran.saving"), dir.join("ran.release"));
            let host = std::thread::spawn(move || {
                for n in 0..8 {
                    std::fs::write(&saving, n.to_string()).unwrap();
                    // Its time says nothing: the guest's clock may be far off.
                    let f = std::fs::File::options().write(true).open(&saving).unwrap();
                    let when =
                        std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(n * 1_000_000_000);
                    f.set_modified(when).unwrap();
                    std::thread::sleep(Duration::from_millis(100));
                }
                std::fs::write(&done, "").unwrap();
            });
            let t = Instant::now();
            hold_for_host(&ran, 0, ms(200), Duration::from_secs(30), ms(20));
            host.join().unwrap();
            assert!(t.elapsed() >= ms(700) && t.elapsed() < Duration::from_secs(5));
            assert_eq!(std::fs::read_to_string(dir.join("ran.ended")).unwrap(), "0");
            let _ = std::fs::remove_dir_all(&dir);
        }

        #[test]
        fn exit_codes_are_a_shells() {
            assert_eq!(exit_code(7 << 8), 7);
            assert_eq!(exit_code(9), 137);
        }

        /// A user nobody can be (as root), and one that this process may not become.
        #[test]
        fn a_user_that_cannot_be_is_found_before_the_boot_is_over() {
            assert_eq!(rehearse(None), Ok(()));
            let me = unsafe { (libc::getuid(), libc::getgid()) };
            let nobody = WorkloadUser {
                uid: u32::MAX,
                gid: u32::MAX,
            };
            assert!(rehearse(Some(&nobody)).is_err());
            // Ended, and not by a word of its own.
            let killed = in_a_child(|| unsafe { libc::raise(libc::SIGKILL) } == 0);
            let why = killed.unwrap_err();
            assert!(why.contains("SIGKILL"), "{why}");
            // This process is still who it was.
            assert_eq!(unsafe { (libc::getuid(), libc::getgid()) }, me);
        }

        /// Boot `cmd` in a process of its own as `main` does. The sleeps hold up
        /// the exec, and the end of the VM after an exec that failed. Returns
        /// after how long the agent began to serve, if it did, and the exit code.
        fn boot(name: &str, cmd: &[&str], before: u64, after: u64) -> (Option<Duration>, i32) {
            let mark = std::env::temp_dir().join(format!("nsb-exec-{name}-{}", std::process::id()));
            let _ = std::fs::remove_file(&mark);
            let cmd: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
            let start = Instant::now();
            let vm = unsafe { libc::fork() };
            assert!(vm >= 0);
            if vm == 0 {
                let pipe = fork_server(|pipe| {
                    if program_runs(pipe) {
                        let at = start.elapsed().as_millis().to_string();
                        let _ = std::fs::write(&mark, at);
                    }
                    0
                });
                std::thread::sleep(Duration::from_millis(before));
                let code = exec_workload(&cmd, None, None, Some(pipe.unwrap()), false);
                std::thread::sleep(Duration::from_millis(after));
                unsafe { libc::_exit(code) };
            }
            let mut status = 0;
            assert_eq!(unsafe { libc::waitpid(vm, &mut status, 0) }, vm);
            // The server is not waited for by anyone; it is quick.
            std::thread::sleep(Duration::from_millis(200));
            let at = std::fs::read_to_string(&mark).ok();
            let _ = std::fs::remove_file(&mark);
            let at = at.map(|ms| Duration::from_millis(ms.parse().unwrap()));
            (at, libc::WEXITSTATUS(status))
        }

        /// A program that cannot be started is never served beside, however
        /// late its VM ends: the host would take it for a sandbox that runs.
        #[test]
        fn the_agent_serves_only_beside_a_program_that_runs() {
            for (before, after) in [(0, 0), (0, 400), (400, 0)] {
                let name = format!("none-{before}-{after}");
                let got = boot(&name, &["/no/such/program"], before, after);
                assert_eq!(got, (None, 127), "{name}");
            }
            assert_eq!(boot("dir", &["/tmp"], 0, 400), (None, 126));
            // One that runs, also if only for a moment, and not before it does.
            let (at, code) = boot("short", &["sh", "-c", "exit 7"], 0, 0);
            assert!(at.is_some() && code == 7, "{at:?} {code}");
            let (at, code) = boot("late", &["sh", "-c", "exit 0"], 400, 0);
            assert!(at.unwrap() >= Duration::from_millis(400), "{at:?}");
            assert_eq!(code, 0);
            let (at, _) = boot("long", &["sleep", "1"], 0, 0);
            assert!(at.unwrap() < Duration::from_millis(500), "{at:?}");
        }

        /// How the tree of [`quieted`] is made.
        #[derive(Clone, Copy, PartialEq)]
        enum Tree {
            /// The boot holds the VM up once the workload ended (a saved workspace).
            Holds,
            /// The boot becomes the workload.
            BecomesIt,
            /// No workload: the boot serves the channel itself.
            Serves,
        }

        /// The processes of a VM on Windows, in a PID namespace of their own: `init`,
        /// which ends the VM once its child ends, the boot, and what that starts. The
        /// agent makes the guest quiet, once the workload `ended` or while it runs.
        /// Returns what it said is left, whether the VM was still up after that, and
        /// the exit code the VM ended with.
        fn quieted(name: &str, tree: Tree, cmd: &[&str], ended: bool) -> (String, bool, i32) {
            let dir = std::env::temp_dir().join(format!("nsb-tree-{name}-{}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            let ran = dir.join("ran");
            let cmd: Vec<String> = cmd.iter().map(|s| s.to_string()).collect();
            let wait = |pid: i32| {
                let mut status = 0;
                while unsafe { libc::waitpid(-1, &mut status, 0) } != pid {}
                exit_code(status)
            };
            let serve = |dir: &Path| {
                let until = Instant::now() + Duration::from_secs(10);
                while ended && !dir.join("ran.ended").exists() && Instant::now() < until {
                    std::thread::sleep(Duration::from_millis(10));
                }
                std::thread::sleep(Duration::from_millis(300));
                let done = crate::quiet::run(&nanosb_protocol::exec_v2::Quiesce {
                    word: "w".into(),
                    grace_secs: 1,
                });
                std::fs::write(dir.join("left"), done.left.join(", ")).unwrap();
                // The save goes on for a while, with programs of its own.
                std::thread::sleep(Duration::from_millis(500));
                let git = std::process::Command::new("true").status();
                if git.is_ok_and(|s| s.success()) {
                    std::fs::write(dir.join("saved"), "").unwrap();
                }
                std::fs::write(dir.join("ran.release"), "").unwrap();
                0
            };
            let outer = unsafe { libc::fork() };
            if outer == 0 {
                unsafe {
                    if libc::unshare(libc::CLONE_NEWPID | libc::CLONE_NEWNS) != 0 {
                        libc::_exit(200);
                    }
                    let init = libc::fork();
                    if init != 0 {
                        libc::_exit(wait(init));
                    }
                    libc::prctl(libc::PR_SET_NAME, c"init.nanosb".as_ptr());
                    let none = std::ptr::null();
                    let private = libc::MS_REC | libc::MS_PRIVATE;
                    libc::mount(none, c"/".as_ptr(), none, private, none.cast());
                    let proc = c"proc".as_ptr();
                    libc::mount(proc, c"/proc".as_ptr(), proc, 0, none.cast());
                    let boot = libc::fork();
                    if boot != 0 {
                        libc::_exit(wait(boot));
                    }
                }
                let code = match tree {
                    Tree::Serves => serve(&dir),
                    _ => {
                        let pipe = fork_server(|pipe| {
                            if tree == Tree::BecomesIt {
                                crate::quiet::parent_is_the_workload();
                            }
                            program_runs(pipe);
                            serve(&dir)
                        });
                        let file = std::fs::File::create(&ran).unwrap();
                        let ran = Some(Ran(file, ran.clone()));
                        let hold = Duration::from_secs(20);
                        match tree {
                            Tree::Holds => run_and_hold(&cmd, None, ran, pipe.ok(), hold),
                            _ => exec_workload(&cmd, None, ran, pipe.ok(), false),
                        }
                    }
                };
                unsafe { libc::_exit(code) };
            }
            let mut status = 0;
            assert_eq!(unsafe { libc::waitpid(outer, &mut status, 0) }, outer);
            let left = std::fs::read_to_string(dir.join("left"));
            let saved = dir.join("saved").exists();
            let _ = std::fs::remove_dir_all(&dir);
            (
                left.unwrap_or("nothing said".into()),
                saved,
                exit_code(status),
            )
        }

        /// The end of the programs ends neither `init` nor the boot, and with them the
        /// VM, before the save is over; and neither counts as a program that runs.
        #[test]
        fn a_vm_stays_up_while_its_programs_are_ended() {
            if !exec_agent::root_test("a_vm_stays_up_while_its_programs_are_ended") {
                return;
            }
            let none = String::new;
            let child = "(setsid sh -c 'trap \"\" TERM HUP; while :; do sleep 0.02; done' &)";
            let runs = format!("{child}; while :; do sleep 0.02; done");
            let ends = format!("{child}; exit 7");
            // A headless workload that ended by itself; one that a stop ends.
            let got = quieted("ended", Tree::Holds, &["sh", "-c", &ends], true);
            assert_eq!(got, (none(), true, 7));
            let got = quieted("stopped", Tree::Holds, &["sh", "-c", &runs], false);
            assert_eq!(got, (none(), true, 128 + libc::SIGTERM));
            // What the workload started has its time too when the workload is gone first.
            let at = std::env::temp_dir().join(format!("nsb-below-{}", std::process::id()));
            let saves = format!(
                "(trap 'sleep 0.5; echo x > {}; exit 0' TERM; while :; do sleep 0.02; done) & wait",
                at.display()
            );
            let got = quieted("below", Tree::Holds, &["sh", "-c", &saves], false);
            assert_eq!(got, (none(), true, 128 + libc::SIGTERM));
            assert!(at.exists(), "its work was lost");
            std::fs::remove_file(&at).unwrap();
            let got = quieted("idle", Tree::Serves, &[], false);
            assert_eq!(got, (none(), true, 0));
            // Nobody holds the VM up: the workload is not ended, and is named.
            let (left, saved, code) = quieted("works", Tree::BecomesIt, &["sleep", "3"], false);
            assert!(left.starts_with("sleep ("), "{left}");
            assert!(saved && code == 0, "{saved} {code}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for (name, serial) in [
            ("vda", "disk0\n"),
            ("vdb", "nsb-base"),
            ("vdc", "nsb-rw\0\0"),
        ] {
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
        let a = parse(&s(&[
            "--user",
            "dev",
            "--create-ids",
            "501:20",
            "--port",
            "1",
        ]))
        .unwrap();
        assert_eq!(a.create_ids, Some((501, 20)));
        assert!(parse(&s(&["--create-ids", "501", "--port", "1"])).is_err());
        let folder = parse(&s(&["--folder", "--user", "5:6", "--port", "1"])).unwrap();
        assert!(folder.folder && !a.folder);
        let disks = ["--folder", "--lower", "a", "--rw", "b", "--port", "1"];
        assert!(parse(&s(&disks)).is_err());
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
