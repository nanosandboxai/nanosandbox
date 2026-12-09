//! Linux side effects for the Docker-in-microVM bootstrap (bin-only).
//!
//! Policy lives in `runtime_config::DockerConfig::validate`; the dockerd
//! command line and daemon.json come from the pure `docker_plan` module.

use crate::diag;
use exec_agent::docker_plan::{
    daemon_json, data_disk_tag, dockerd_args, ext4_fs_bytes, needs_resize, plan_disk,
    select_data_disk, DiskAction,
};
use runtime_config::{DockerConfig, DockerNetwork};

/// List `(dev_path, serial)` for every virtio-blk device exposing a serial in
/// `/sys/block/<dev>/serial`. The host attaches the Docker data disk with
/// block_id `diskN`, which libkrun exposes as the device serial.
fn list_block_devices() -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir("/sys/block") else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            if ["loop", "ram", "dm-", "sr"]
                .iter()
                .any(|p| name.starts_with(p))
            {
                return None;
            }
            let serial = std::fs::read_to_string(entry.path().join("serial")).ok()?;
            Some((format!("/dev/{}", name), serial.trim().to_string()))
        })
        .collect()
}

/// Read up to the first 1 MiB of `dev`.
fn read_disk_head(dev: &str) -> std::io::Result<Vec<u8>> {
    use std::io::Read;
    let mut buf = Vec::with_capacity(1 << 20);
    std::fs::File::open(dev)?
        .take(1 << 20)
        .read_to_end(&mut buf)?;
    Ok(buf)
}

fn proc_mount_has_target(target: &str) -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return false;
    };
    mounts
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(target))
}

/// Size in bytes of the block device (`/sys/block/<dev>/size` counts 512-byte
/// sectors).
fn device_bytes(dev: &str) -> Option<u64> {
    let name = dev.strip_prefix("/dev/")?;
    let sectors = std::fs::read_to_string(format!("/sys/block/{}/size", name)).ok()?;
    sectors.trim().parse::<u64>().ok()?.checked_mul(512)
}

/// Grow the filesystem to fill a data disk the host enlarged. Best-effort.
fn grow_filesystem(dev: &str, fs: u64) {
    let Some(device) = device_bytes(dev) else {
        return;
    };
    if !needs_resize(device, fs) {
        return;
    }
    diag(&format!(
        "docker: growing filesystem on {} to {} bytes",
        dev, device
    ));
    match std::process::Command::new("resize2fs").arg(dev).status() {
        Ok(st) if st.success() => {}
        Ok(st) => diag(&format!(
            "docker: warning: resize2fs {} failed with status {:?}",
            dev,
            st.code()
        )),
        Err(e) => diag(&format!(
            "docker: warning: failed to run resize2fs {}: {}",
            dev, e
        )),
    }
}

/// Provision and mount the Docker data disk at /var/lib/docker. The disk is
/// formatted with ext4 only when it is entirely blank; a disk with any other
/// content is refused. Every failure is returned so the caller fails closed
/// and never starts dockerd on the rootfs.
fn mount_docker_data_disk() -> Result<(), String> {
    let target = "/var/lib/docker";
    if proc_mount_has_target(target) {
        return Ok(());
    }
    let tag = std::env::var("NANOSB_MOUNTS")
        .ok()
        .and_then(|raw| data_disk_tag(&raw))
        .ok_or("no docker data disk is configured for /var/lib/docker")?;
    let dev = select_data_disk(&tag, &list_block_devices())
        .ok_or_else(|| format!("docker data disk with serial {} not found", tag))?;
    let head = read_disk_head(&dev).map_err(|e| format!("cannot read {}: {}", dev, e))?;
    let mut fs_size = None;
    match plan_disk(&head) {
        DiskAction::Refuse(reason) => return Err(format!("{}: {}", dev, reason)),
        DiskAction::Format => {
            diag(&format!(
                "docker: formatting blank data disk {} with ext4",
                dev
            ));
            let st = std::process::Command::new("mkfs.ext4")
                .args(["-F", "-q"])
                .arg(&dev)
                .status()
                .map_err(|e| format!("failed to run mkfs.ext4 on {}: {}", dev, e))?;
            if !st.success() {
                return Err(format!(
                    "mkfs.ext4 failed on {} with status {:?}",
                    dev,
                    st.code()
                ));
            }
        }
        DiskAction::Mount => {
            fs_size = ext4_fs_bytes(&head);
            if fs_size.is_none() {
                diag(&format!(
                    "docker: cannot read the ext4 size of {}; skipping resize",
                    dev
                ));
            }
        }
    }
    std::fs::create_dir_all(target).map_err(|e| format!("failed to create {}: {}", target, e))?;
    let c_dev = std::ffi::CString::new(dev.as_str()).map_err(|e| e.to_string())?;
    let c_target = std::ffi::CString::new(target).map_err(|e| e.to_string())?;
    let c_fs = std::ffi::CString::new("ext4").map_err(|e| e.to_string())?;
    let rc = unsafe {
        libc::mount(
            c_dev.as_ptr(),
            c_target.as_ptr(),
            c_fs.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        return Err(format!(
            "failed to mount {} at {}: {}",
            dev,
            target,
            std::io::Error::last_os_error()
        ));
    }
    // A freshly formatted filesystem already fills the device: only an
    // existing one (Mount) can be smaller after the host grew the image.
    if let Some(fs) = fs_size {
        grow_filesystem(&dev, fs);
    }
    Ok(())
}

fn ensure_runtime_dirs() {
    for dir in [
        "/run",
        "/var/run",
        "/tmp",
        "/var/lib/docker",
        "/etc/docker",
        "/var/log",
    ] {
        if let Err(e) = std::fs::create_dir_all(dir) {
            diag(&format!("docker: failed to create {}: {}", dir, e));
        }
    }
}

/// Mount /run as tmpfs so the Docker socket is guest-local. On a virtiofs
/// rootfs the guest root cannot chown the socket to the docker group: the
/// host FUSE server runs unprivileged and returns EPERM.
fn ensure_run_tmpfs() {
    if proc_mount_has_target("/run") {
        return;
    }
    let src = std::ffi::CString::new("tmpfs").unwrap();
    let target = std::ffi::CString::new("/run").unwrap();
    let fstype = std::ffi::CString::new("tmpfs").unwrap();
    let data = std::ffi::CString::new("mode=755").unwrap();
    let flags = (libc::MS_NOSUID | libc::MS_NODEV) as libc::c_ulong;
    let rc = unsafe {
        libc::mount(
            src.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            flags,
            data.as_ptr() as *const libc::c_void,
        )
    };
    if rc != 0 {
        diag(&format!(
            "docker: failed to mount tmpfs at /run: {}",
            std::io::Error::last_os_error()
        ));
    }
}

/// Re-mount cgroup2 at /sys/fs/cgroup with the flags dockerd expects. The
/// libkrun init already mounts it; a remount is best-effort and never fatal.
fn ensure_cgroup2() {
    let src = std::ffi::CString::new("cgroup2").unwrap();
    let target = std::ffi::CString::new("/sys/fs/cgroup").unwrap();
    let fstype = std::ffi::CString::new("cgroup2").unwrap();
    let flags =
        (libc::MS_REMOUNT | libc::MS_NOSUID | libc::MS_NODEV | libc::MS_NOEXEC) as libc::c_ulong;
    let rc = unsafe {
        libc::mount(
            src.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            flags,
            std::ptr::null(),
        )
    };
    if rc == 0 {
        return;
    }
    let remount_err = std::io::Error::last_os_error();
    let rc = unsafe {
        libc::mount(
            src.as_ptr(),
            target.as_ptr(),
            fstype.as_ptr(),
            0,
            std::ptr::null(),
        )
    };
    if rc != 0 {
        diag(&format!(
            "docker: cgroup2 at /sys/fs/cgroup unavailable (remount: {}, mount: {}); continuing",
            remount_err,
            std::io::Error::last_os_error()
        ));
    }
}

fn write_daemon_json(cfg: &DockerConfig) {
    let _ = std::fs::create_dir_all("/etc/docker");
    let body = serde_json::to_string_pretty(&daemon_json(cfg)).unwrap_or_else(|_| "{}".to_string());
    if let Err(e) = std::fs::write("/etc/docker/daemon.json", body) {
        diag(&format!(
            "docker: failed to write /etc/docker/daemon.json: {}",
            e
        ));
    }
}

/// Start `dockerd` (Tier 1: no bridge, no iptables/netfilter) and wait up to
/// 30s for its unix socket, then preload images best-effort.
fn group_exists(name: &str) -> bool {
    std::fs::read_to_string("/etc/group")
        .map(|body| {
            body.lines()
                .any(|line| line.split(':').next() == Some(name))
        })
        .unwrap_or(false)
}

fn set_sysctl(key: &str, value: &str) {
    let path = format!("/proc/sys/{}", key.replace('.', "/"));
    if let Err(e) = std::fs::write(&path, value) {
        diag(&format!("docker: failed to set {}={}: {}", key, value, e));
    }
}

/// Bridge mode needs IPv4 forwarding and bridge netfilter for Docker's NAT.
fn configure_bridge_sysctls() {
    set_sysctl("net.ipv4.ip_forward", "1");
    set_sysctl("net.bridge.bridge-nf-call-iptables", "1");
    set_sysctl("net.bridge.bridge-nf-call-ip6tables", "1");
}

fn start_dockerd(cfg: &DockerConfig) {
    let socket = cfg.socket.clone();
    if std::path::Path::new(&socket).exists() {
        diag("docker: daemon already running; not starting dockerd");
        return;
    }
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open("/var/log/dockerd.log");
    let log_stdio = |log: &std::result::Result<std::fs::File, std::io::Error>| {
        log.as_ref()
            .ok()
            .and_then(|f| f.try_clone().ok())
            .map(std::process::Stdio::from)
            .unwrap_or(std::process::Stdio::null())
    };

    if cfg.network == DockerNetwork::Bridge {
        // Tier 2: Docker's default bridge (docker0) with iptables/NAT.
        // Requires the netfilter/bridge kernel stack (Epic 8 T1).
        configure_bridge_sysctls();
    }
    let mut cmd = std::process::Command::new("dockerd");
    cmd.args(dockerd_args(cfg, group_exists("developer")))
        .stdout(log_stdio(&log))
        .stderr(log_stdio(&log));

    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            diag(&format!("docker: failed to spawn dockerd: {}", e));
            return;
        }
    };

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if std::path::Path::new(&socket).exists() {
            diag(&format!("docker: daemon ready (socket={})", socket));
            break;
        }
        if std::time::Instant::now() >= deadline {
            let tail = std::fs::read_to_string("/var/log/dockerd.log")
                .map(|s| s[s.len().saturating_sub(2000)..].to_string())
                .unwrap_or_default();
            diag(&format!("docker: daemon not ready after 30s\n{}", tail));
            let _ = child.kill();
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
    }

    for name in &cfg.preload_images {
        let status = std::process::Command::new("docker")
            .args(["pull", name])
            .stdout(log_stdio(&log))
            .stderr(log_stdio(&log))
            .status();
        match status {
            Ok(st) if st.success() => {}
            Ok(st) => diag(&format!("docker: pull {} failed: {:?}", name, st.code())),
            Err(e) => diag(&format!("docker: pull {} failed: {}", name, e)),
        }
    }
}

/// Background entry point: provision the data disk, daemon config, and start
/// dockerd when `docker.enabled` is true. The shared `runtime_config` policy is
/// enforced first. The data disk is fail-closed (dockerd is not started without it); every later step is logged and non-fatal; the vsock exec
/// listener is never blocked by this. `DOCKER_HOST` comes from the boot env.
pub fn bootstrap(cfg: DockerConfig) {
    if !cfg.enabled {
        return;
    }
    if let Err(violation) = cfg.validate() {
        diag(&format!("docker: refusing to start dockerd: {}", violation));
        return;
    }
    ensure_runtime_dirs();
    ensure_run_tmpfs();
    ensure_cgroup2();
    if let Err(reason) = mount_docker_data_disk() {
        // Fail closed: never run dockerd on the rootfs. Task 5 records the
        // `failed` status here.
        diag(&format!(
            "docker: data disk unavailable: {}; not starting dockerd",
            reason
        ));
        return;
    }
    write_daemon_json(&cfg);
    start_dockerd(&cfg);
    diag(&format!(
        "docker: bootstrap complete (socket={})",
        cfg.socket
    ));
}
