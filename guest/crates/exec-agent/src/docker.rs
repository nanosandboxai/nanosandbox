//! Linux side effects for the Docker-in-microVM bootstrap (bin-only).
//!
//! Policy lives in `runtime_config::DockerConfig::validate`; the dockerd
//! command line and daemon.json come from the pure `docker_plan` module.

use crate::diag;
use exec_agent::docker_plan::{daemon_json, dockerd_args};
use runtime_config::{DockerConfig, DockerNetwork};

/// Find a virtio-blk device by its serial (`/sys/block/<dev>/serial`). The
/// host attaches the Docker data disk with block_id `diskN`, which libkrun
/// exposes as the device serial.
fn find_block_device_by_serial(tag: &str) -> Option<String> {
    find_block_device(|serial| serial == tag)
}

/// Fallback lookup: any block device whose serial starts with `prefix`.
fn find_block_device_by_serial_prefix(prefix: &str) -> Option<String> {
    find_block_device(|serial| serial.starts_with(prefix))
}

fn find_block_device(pred: impl Fn(&str) -> bool) -> Option<String> {
    let sys_block = std::path::Path::new("/sys/block");
    let entries = std::fs::read_dir(sys_block).ok()?;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with("loop")
            || name.starts_with("ram")
            || name.starts_with("dm-")
            || name.starts_with("sr")
        {
            continue;
        }
        let serial_path = entry.path().join("serial");
        if let Ok(serial) = std::fs::read_to_string(&serial_path) {
            if pred(serial.trim()) {
                return Some(format!("/dev/{}", name));
            }
        }
    }
    None
}

/// True when `dev` carries an ext2/3/4 superblock (magic `0x53 0xEF` at
/// offset 1080, little-endian). Any read error is treated as "not ext4".
fn has_ext4_signature(dev: &str) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    let Ok(mut f) = std::fs::File::open(dev) else {
        return false;
    };
    if f.seek(SeekFrom::Start(1080)).is_err() {
        return false;
    }
    let mut magic = [0u8; 2];
    if f.read_exact(&mut magic).is_err() {
        return false;
    }
    magic == [0x53, 0xEF]
}

/// Parse `NANOSB_MOUNTS` for the Docker data-disk plan: the entry with
/// `kind == "disk"` and `target == "/var/lib/docker"`, returning its tag.
fn data_disk_plan() -> Option<(String, String)> {
    let raw = std::env::var("NANOSB_MOUNTS").ok()?;
    let mounts: Vec<serde_json::Value> = serde_json::from_str(&raw).ok()?;
    for m in mounts {
        let kind = m.get("kind").and_then(|v| v.as_str()).unwrap_or("");
        let target = m.get("target").and_then(|v| v.as_str()).unwrap_or("");
        if kind == "disk" && target == "/var/lib/docker" {
            let tag = m
                .get("tag")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            return Some((tag, target.to_string()));
        }
    }
    None
}

fn proc_mount_has_target(target: &str) -> bool {
    let Ok(mounts) = std::fs::read_to_string("/proc/mounts") else {
        return false;
    };
    mounts
        .lines()
        .any(|l| l.split_whitespace().nth(1) == Some(target))
}

/// Provision and mount the Docker data disk at /var/lib/docker. Formats it
/// with ext4 (mkfs.ext4) when it carries no filesystem yet. Never fatal: any
/// failure is logged and Docker continues on the overlay rootfs.
fn mount_docker_data_disk() {
    let target = "/var/lib/docker";
    if proc_mount_has_target(target) {
        return;
    }
    let dev = data_disk_plan()
        .and_then(|(tag, _)| find_block_device_by_serial(&tag))
        .or_else(|| find_block_device_by_serial_prefix("disk"));
    let Some(dev) = dev else {
        diag("docker: no data disk found for /var/lib/docker; using rootfs storage");
        return;
    };
    if !has_ext4_signature(&dev) {
        diag(&format!("docker: formatting data disk {} with ext4", dev));
        match std::process::Command::new("mkfs.ext4")
            .args(["-F", "-q"])
            .arg(&dev)
            .status()
        {
            Ok(st) if st.success() => {}
            Ok(st) => {
                diag(&format!(
                    "docker: mkfs.ext4 failed on {} with status {:?}",
                    dev,
                    st.code()
                ));
                return;
            }
            Err(e) => {
                diag(&format!(
                    "docker: failed to run mkfs.ext4 on {}: {}",
                    dev, e
                ));
                return;
            }
        }
    }
    if let Err(e) = std::fs::create_dir_all(target) {
        diag(&format!("docker: failed to create {}: {}", target, e));
    }
    let c_dev = std::ffi::CString::new(dev.as_str()).unwrap();
    let c_target = std::ffi::CString::new(target).unwrap();
    let c_fs = std::ffi::CString::new("ext4").unwrap();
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
        diag(&format!(
            "docker: failed to mount {} at {}: {}",
            dev,
            target,
            std::io::Error::last_os_error()
        ));
    }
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
/// enforced first. Every later step is logged and non-fatal; the vsock exec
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
    mount_docker_data_disk();
    write_daemon_json(&cfg);
    start_dockerd(&cfg);
    diag(&format!(
        "docker: bootstrap complete (socket={})",
        cfg.socket
    ));
}
