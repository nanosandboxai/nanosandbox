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
//! 4. creates and enters the working directory, applies the startup config
//!    (`NANOSB_RLIMITS`, `NANOSB_HOSTNAME`, `NANOSB_MOUNTS`);
//! 5. serves the exec channel on `--port` (in a forked child when there is a
//!    workload) and `exec`s the workload, so the workload's exit code is the
//!    VM's exit code.
//!
//! Usage: `exec-agent boot [--lower DEV --rw DEV] [--workdir DIR] [--port N] [-- CMD ARGS...]`

/// Parsed `boot` arguments.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct BootArgs {
    pub lower: Option<String>,
    pub rw: Option<String>,
    pub workdir: Option<String>,
    pub port: Option<u32>,
    pub command: Vec<String>,
}

/// Parse the arguments after `boot`.
pub fn parse(args: &[String]) -> Result<BootArgs, String> {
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
    if out.port.is_none() && out.command.is_empty() {
        return Err("nothing to run: give --port and/or a command".into());
    }
    Ok(out)
}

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

#[cfg(target_os = "linux")]
pub use linux::main;

#[cfg(target_os = "linux")]
mod linux {
    use super::{parse, BootArgs, EXIT_SETUP_FAILED};
    use crate::diag;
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
    fn overlay_root(lower: &str, rw: &str) -> Result<(), String> {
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
        switch_root()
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

    fn enter_workdir(workdir: Option<&str>) {
        let Some(w) = workdir.filter(|w| w.starts_with('/')) else {
            return;
        };
        if let Err(e) = mkdir_p(w).and_then(|_| std::env::set_current_dir(w)) {
            diag(&format!("exec-agent: workdir {w}: {e}; staying in /"));
        }
    }

    fn exec_workload(cmd: &[String]) -> ! {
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

    fn setup(a: &BootArgs) -> Result<(), String> {
        if let (Some(lower), Some(rw)) = (&a.lower, &a.rw) {
            overlay_root(lower, rw)?;
            runtime_dir();
        }
        enter_workdir(a.workdir.as_deref());
        crate::apply_startup_config();
        write_hostname();
        crate::workspace::seed_from_env().map_err(|e| format!("workspace: {e}"))
    }

    /// Entry point of `exec-agent boot`. Never returns.
    pub fn main(args: &[String]) -> ! {
        let a = match parse(args) {
            Ok(a) => a,
            Err(e) => {
                diag(&format!("exec-agent boot: {e}"));
                std::process::exit(2);
            }
        };
        if let Err(e) = setup(&a) {
            diag(&format!("exec-agent boot: {e}"));
            std::process::exit(EXIT_SETUP_FAILED);
        }
        match (a.port, a.command.is_empty()) {
            (Some(port), true) => {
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
                    _ => exec_workload(&a.command),
                }
            }
            (None, _) => exec_workload(&a.command),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
            "--port",
            "1024",
            "--",
            "echo",
            "--port",
            "x",
        ]))
        .unwrap();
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
    fn dns_servers_become_resolv_conf() {
        assert_eq!(
            resolv_conf("1.1.1.1, 9.9.9.9"),
            "nameserver 1.1.1.1\nnameserver 9.9.9.9\n"
        );
        assert_eq!(resolv_conf(" "), "");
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
