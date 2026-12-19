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
//! 5. creates and enters the working directory, applies the startup config
//!    (`NANOSB_RLIMITS`, `NANOSB_HOSTNAME`, `NANOSB_MOUNTS`);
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

/// The writable host shares in a `NANOSB_MOUNTS` plan, as `(target, whole
/// tree)`: a directory share is handed over as a tree, a single-file mount
/// as the file alone. The staging shares behind file mounts and the live
/// mounts directory (under `/.nanosb`) are skipped: they expose host
/// directories beyond what was mounted.
pub fn writable_share_targets(plan_json: &str) -> Vec<(String, bool)> {
    let plans: Vec<serde_json::Value> = serde_json::from_str(plan_json).unwrap_or_default();
    plans
        .iter()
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

/// The directories a `NANOSB_MOUNTS` plan needs: each target, or for a
/// single-file mount its folder.
pub fn mount_dir_targets(plan_json: &str) -> Vec<String> {
    let plans: Vec<serde_json::Value> = serde_json::from_str(plan_json).unwrap_or_default();
    plans
        .iter()
        .filter_map(|p| {
            let target = p["target"].as_str()?;
            if p["kind"] == "file" {
                let dir = std::path::Path::new(target).parent()?;
                return Some(dir.to_string_lossy().into_owned());
            }
            Some(target.to_string())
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
    use crate::{diag, HomeOwner};
    use exec_agent::mount_dirs::missing_from_image;
    use exec_agent::workload_user::serves_as_workload;
    use std::ffi::CString;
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
    /// Returns which directories of `dirs` and of the mount plan the image
    /// does not ship.
    fn overlay_root(
        lower: &str,
        rw: &str,
        dirs: Vec<String>,
    ) -> Result<Vec<std::path::PathBuf>, String> {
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
        apply_patches(ROOT)?;
        // Only readable here: the base is out of reach after the switch.
        let mut targets = dirs;
        if let Ok(plan) = std::env::var("NANOSB_MOUNTS") {
            targets.extend(super::mount_dir_targets(&plan));
        }
        let ours = missing_from_image(std::path::Path::new(LOWER), &targets);
        switch_root()?;
        Ok(ours)
    }

    /// The rootfs patches the host passed (`NANOSB_PATCHES`, staged sources
    /// still reachable under the boot root), applied to the merged root
    /// before it becomes `/`. They run on every boot over the persistent
    /// writable disk, so a `Remove` of a path already gone succeeds.
    fn apply_patches(root: &str) -> Result<(), String> {
        let Ok(json) = std::env::var(super::PATCHES_ENV) else {
            return Ok(());
        };
        let patches: Vec<runtime_config::RootfsPatchConfig> =
            serde_json::from_str(&json).map_err(|e| format!("{}: {e}", super::PATCHES_ENV))?;
        runtime_config::patch::apply(std::path::Path::new(root), &patches, true)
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

    /// Create `dir` (and missing parents) owned by the workload user, as the
    /// Unix host does for the home and working directory it materializes.
    /// An existing directory is left as it is.
    fn mkdir_owned(dir: &str, user: Option<&WorkloadUser>) -> io::Result<()> {
        if std::path::Path::new(dir).is_dir() {
            return Ok(());
        }
        mkdir_p(dir)?;
        if let Some(u) = user {
            std::os::unix::fs::chown(dir, Some(u.uid), Some(u.gid))?;
        }
        Ok(())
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
        let ids = serde_json::json!({ "uid": r.uid, "gid": r.gid }).to_string();
        std::fs::write(exec_agent::workload_user::WORKLOAD_USER_FILE, ids)
            .map_err(|e| format!("write the workload user file: {e}"))?;
        if let Some(name) = &r.name {
            std::env::set_var("USER", name);
            std::env::set_var("LOGNAME", name);
        }
        if let Some(h) = r.home.as_deref().filter(|h| h.starts_with('/')) {
            mkdir_owned(h, Some(&user)).map_err(|e| format!("home {h}: {e}"))?;
            std::env::set_var("KRUN_HOME", h);
        }
        Ok(Some(user))
    }

    fn enter_workdir(
        workdir: Option<&str>,
        user: Option<&WorkloadUser>,
        owner: Option<&HomeOwner>,
    ) {
        let Some(w) = workdir.filter(|w| w.starts_with('/')) else {
            return;
        };
        // In the home, the folders leading to it are the user's as well.
        let made = owner.map_or(Ok(()), |o| o.create(std::path::Path::new(w)));
        if let Err(e) = made
            .and_then(|_| mkdir_owned(w, user))
            .and_then(|_| std::env::set_current_dir(w))
        {
            diag(&format!("exec-agent: workdir {w}: {e}; staying in /"));
        }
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

    fn exec_workload(cmd: &[String], user: Option<&WorkloadUser>) -> ! {
        if let Some(u) = user {
            if let Err(e) = drop_to(u) {
                diag(&format!("exec-agent boot: drop to uid {}: {e}", u.uid));
                std::process::exit(EXIT_SETUP_FAILED);
            }
        }
        let err = std::process::Command::new(&cmd[0]).args(&cmd[1..]).exec();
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

    /// Hand the writable host shares to a non-root workload user. A Windows
    /// host stores no POSIX owner for its files, so the virtio-fs server
    /// reports them as root's (0:0, dirs 0755, files 0644) and the guest
    /// kernel refuses the workload user any write. Entries still owned by
    /// root get the user as owner (the server keeps it as WSL metadata on
    /// the host file); entries with another owner are left alone. Symlinks
    /// are not followed and the walk stays on each share.
    fn give_shares_to(u: &WorkloadUser) {
        let Ok(raw) = std::env::var("NANOSB_MOUNTS") else {
            return;
        };
        for (target, whole_tree) in super::writable_share_targets(&raw) {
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
                if m.is_dir() {
                    for e in std::fs::read_dir(&p)? {
                        stack.push(e?.path());
                    }
                }
                chown_root_owned(&p, u)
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
    }

    fn setup(a: &BootArgs) -> Result<Setup, String> {
        let mut ours = Vec::new();
        if let (Some(lower), Some(rw)) = (&a.lower, &a.rw) {
            let sys = std::path::Path::new("/sys/block");
            let lower = super::resolve_device(lower, sys)?;
            let rw = super::resolve_device(rw, sys)?;
            let dirs = [&a.home, &a.workdir].into_iter().flatten().cloned();
            ours = overlay_root(&lower, &rw, dirs.collect())?;
            runtime_dir();
            write_scripts()?;
        }
        let user = match &a.user {
            Some(spec) => setup_user(spec, a.home.as_deref(), a.create_ids)?,
            None => None,
        };
        // `setup_user` resolved the home into KRUN_HOME.
        let owner = user.as_ref().and_then(|u| {
            let home = std::env::var("KRUN_HOME").ok()?;
            Some(HomeOwner {
                home: home.into(),
                uid: u.uid,
                gid: u.gid,
                ours,
            })
        });
        if let Some(Err(e)) = owner.as_ref().map(HomeOwner::take_home) {
            diag(&format!("exec-agent: take the home: {e}"));
        }
        enter_workdir(a.workdir.as_deref(), user.as_ref(), owner.as_ref());
        let docker = crate::apply_startup_config(owner.as_ref());
        if let Some(u) = &user {
            give_shares_to(u);
        }
        limit_pids()?;
        write_hostname();
        crate::workspace::seed_from_env(user.as_ref().map(|u| (u.uid, u.gid)))
            .map_err(|e| format!("workspace: {e}"))?;
        Ok(Setup { user, docker })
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
        let Setup { user, docker } = match setup(&a) {
            Ok(s) => s,
            Err(e) => {
                diag(&format!("exec-agent boot: {e}"));
                std::process::exit(EXIT_SETUP_FAILED);
            }
        };
        let docker_on = docker.as_ref().is_some_and(|d| d.enabled);
        if let Some(u) = user
            .as_ref()
            .filter(|_| serves_as_workload(!a.command.is_empty(), docker_on))
        {
            crate::identity::serve_as((u.uid, u.gid));
        }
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
                    _ => exec_workload(&a.command, user.as_ref()),
                }
            }
            (None, _) => {
                if docker.is_some() {
                    diag("exec-agent boot: Docker needs the exec channel (--port); not started");
                }
                exec_workload(&a.command, user.as_ref())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writable_shares_from_the_mount_plan() {
        let plan = r#"[
            {"target":"/data","kind":"virtiofs","tag":"mount0","readonly":false},
            {"target":"/ro","kind":"virtiofs","tag":"mount1","readonly":true},
            {"target":"/.nanosb/mnt/mount2","kind":"virtiofs","tag":"mount2","readonly":false},
            {"target":"/etc/app.conf","kind":"file","source":"/.nanosb/mnt/mount2/app.conf","readonly":false},
            {"target":"/.nanosb/hot","kind":"virtiofs","tag":"nanosb-hot","readonly":false},
            {"target":"/scratch","kind":"tmpfs","readonly":false},
            {"target":"/var/lib/docker","kind":"disk","readonly":false}
        ]"#;
        assert_eq!(
            writable_share_targets(plan),
            vec![
                ("/data".to_string(), true),
                ("/etc/app.conf".to_string(), false)
            ]
        );
        assert!(writable_share_targets("not json").is_empty());
    }

    #[test]
    fn mount_dirs_from_the_mount_plan() {
        let plan = r#"[
            {"target":"/home/d/.local/share/x","kind":"virtiofs"},
            {"target":"/home/d/.claude/CLAUDE.md","kind":"file"},
            {"kind":"tmpfs"}
        ]"#;
        assert_eq!(
            mount_dir_targets(plan),
            vec!["/home/d/.local/share/x", "/home/d/.claude"]
        );
        assert!(mount_dir_targets("not json").is_empty());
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
