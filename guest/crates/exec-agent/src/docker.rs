//! Linux side effects for the Docker-in-microVM bootstrap (bin-only).
//!
//! Policy lives in `runtime_config::DockerConfig::validate`; the dockerd
//! command line and daemon.json come from the pure `docker_plan` module.

use crate::diag;
use exec_agent::docker_plan::{
    bridge_precheck, daemon_json, data_disk_tag, docker_auth_json, docker_config_dir_mode,
    dockerd_args, ext4_fs_bytes, find_in_path, mount_fstype, needs_resize, ping_ok, plan_disk,
    select_data_disk, status_is_stopped, DiskAction, RestartBudget, DOCKERD_MISSING,
};
use nanosb_protocol::types::{DockerState, DockerStatus};
use runtime_config::{DockerConfig, DockerNetwork};
use std::os::unix::net::UnixStream;
use std::process::Child;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
pub(crate) fn read_disk_head(dev: &str) -> std::io::Result<Vec<u8>> {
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
pub(crate) fn device_bytes(dev: &str) -> Option<u64> {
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

/// The daemon's config. Written before the sandbox's mounts are made
/// (`apply_startup_config`): a `daemon.json` mounted there is the user's own.
pub fn write_daemon_json(cfg: &DockerConfig) {
    let _ = std::fs::create_dir_all("/etc/docker");
    // Serializing a `serde_json::Value` cannot fail; never fall back to `{}`,
    // which would silently drop the pinned data-root and storage driver.
    let body = serde_json::to_string_pretty(&daemon_json(cfg)).expect("daemon.json serializes");
    if let Err(e) = std::fs::write("/etc/docker/daemon.json", body) {
        diag(&format!(
            "docker: failed to write /etc/docker/daemon.json: {}",
            e
        ));
    }
}

/// Write the Docker client config with the registry auths to
/// `DOCKER_CONFIG_DIR/config.json` on the `/run` tmpfs: atomically (a temp
/// file, then rename), mode 0640, group `developer` when it exists. The
/// directory is 2770 `root:developer` so the workload's `docker login` and
/// buildx can write their state there (root 0750 without the group). Refuses
/// unless `/run` is a tmpfs, so this copy stays off the guest disks; the boot
/// env file (`/agent/env`) that carried them is unlinked by the guest init once
/// loaded. Returns whether the file is in place.
fn write_docker_auth_config(auths: &[runtime_config::DockerRegistryAuth]) -> bool {
    use std::io::Write as _;
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    let mounts = std::fs::read_to_string("/proc/mounts").unwrap_or_default();
    if mount_fstype(&mounts, "/run") != Some("tmpfs") {
        diag("docker: /run is not a tmpfs; not writing registry credentials");
        return false;
    }
    let dir = std::path::Path::new(runtime_config::DOCKER_CONFIG_DIR);
    let gid = group_gid("developer");
    if gid.is_none() {
        diag(&format!(
            "docker: group 'developer' not found; {} stays root-only (0750)",
            runtime_config::DOCKER_CONFIG_DIR
        ));
    }
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        // Something the user mounted there is on the host: no credentials go
        // into it, and nothing in it changes.
        use std::os::unix::fs::MetadataExt;
        if std::fs::metadata(dir)?.dev() != std::fs::metadata("/run")?.dev() {
            return Err(std::io::Error::other("a mount covers it"));
        }
        // chown before chmod: chown clears the setgid bit.
        if let Some(gid) = gid {
            chown_group(dir, gid)?;
        }
        let dir_mode = docker_config_dir_mode(gid.is_some());
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(dir_mode))?;
        let body = serde_json::to_vec(&docker_auth_json(auths)).map_err(std::io::Error::other)?;
        let tmp = dir.join(".config.json.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&body)?;
        f.sync_all()?;
        drop(f);
        if let Some(gid) = gid {
            chown_group(&tmp, gid)?;
        }
        std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o640))?;
        std::fs::rename(&tmp, dir.join("config.json"))
    })();
    match result {
        Ok(()) => true,
        Err(e) => {
            diag(&format!(
                "docker: failed to write {}/config.json: {}",
                runtime_config::DOCKER_CONFIG_DIR,
                e
            ));
            false
        }
    }
}

fn group_gid(name: &str) -> Option<u32> {
    let body = std::fs::read_to_string("/etc/group").ok()?;
    body.lines().find_map(|line| {
        let mut f = line.split(':');
        (f.next() == Some(name))
            .then(|| f.nth(1).and_then(|g| g.parse().ok()))
            .flatten()
    })
}

fn chown_group(path: &std::path::Path, gid: u32) -> std::io::Result<()> {
    std::os::unix::fs::chown(path, None, Some(gid))
}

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

const READY_TIMEOUT: Duration = Duration::from_secs(60);
const DOCKERD_LOG: &str = "/var/log/dockerd.log";

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Atomically publish `s` to the status file (tmp + rename, mode 0644) so a
/// reader never sees a partial document.
fn write_status(s: &DockerStatus) {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    let path = std::path::Path::new(runtime_config::DOCKER_STATUS_PATH);
    let Some(dir) = path.parent() else { return };
    let result = (|| -> std::io::Result<()> {
        std::fs::create_dir_all(dir)?;
        let tmp = path.with_extension("json.tmp");
        let body = serde_json::to_vec(s).map_err(std::io::Error::other)?;
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o644)
            .open(&tmp)?;
        f.write_all(&body)?;
        std::fs::rename(&tmp, path)
    })();
    if let Err(e) = result {
        diag(&format!("docker: failed to write status file: {}", e));
    }
}

fn report(state: DockerState, error: Option<String>, restarts: u32) {
    write_status(&DockerStatus {
        state,
        error,
        restarts,
        updated_ms: now_ms(),
    });
}

/// Whether the drain marked dockerd `stopped` (see `status_is_stopped`).
fn drain_requested() -> bool {
    status_is_stopped(
        std::fs::read(runtime_config::DOCKER_STATUS_PATH)
            .ok()
            .as_deref(),
    )
}

/// Ask dockerd on `socket` whether it is serving: `GET /_ping` must answer
/// `200 OK`. A leftover socket file with no daemon behind it fails to connect.
fn ping(socket: &str, timeout: Duration) -> bool {
    use std::io::{Read, Write};
    let Ok(mut stream) = UnixStream::connect(socket) else {
        return false;
    };
    if stream.set_read_timeout(Some(timeout)).is_err()
        || stream.set_write_timeout(Some(timeout)).is_err()
    {
        return false;
    }
    if stream
        .write_all(b"GET /_ping HTTP/1.0\r\nHost: docker\r\n\r\n")
        .is_err()
    {
        return false;
    }
    let mut reply = Vec::new();
    // HTTP/1.0: the server closes after replying. A timeout leaves a partial
    // reply that `ping_ok` rejects.
    let _ = stream.take(4096).read_to_end(&mut reply);
    ping_ok(&reply)
}

/// Last 2000 bytes of the dockerd log, for failure reports.
fn dockerd_log_tail() -> String {
    match std::fs::read(DOCKERD_LOG) {
        Ok(bytes) => {
            String::from_utf8_lossy(&bytes[bytes.len().saturating_sub(2000)..]).into_owned()
        }
        Err(e) => format!("({} unreadable: {})", DOCKERD_LOG, e),
    }
}

fn log_stdio(log: &std::io::Result<std::fs::File>) -> std::process::Stdio {
    log.as_ref()
        .ok()
        .and_then(|f| f.try_clone().ok())
        .map(std::process::Stdio::from)
        .unwrap_or(std::process::Stdio::null())
}

/// Remove a stale socket file, then spawn dockerd with its output in the log.
pub(crate) fn spawn_dockerd(cfg: &DockerConfig) -> std::io::Result<Child> {
    // Until it has started: not once the sandbox is being saved for the last time.
    let _may = crate::quiet::may("").map_err(std::io::Error::other)?;
    let _ = std::fs::remove_file(&cfg.socket);
    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(DOCKERD_LOG);
    std::process::Command::new("dockerd")
        .args(dockerd_args(cfg, group_exists("developer")))
        .stdout(log_stdio(&log))
        .stderr(log_stdio(&log))
        .spawn()
}

/// Start `c`, but not once the sandbox is being saved for the last time.
pub(crate) fn spawn_unless_quiet(c: &mut std::process::Command) -> std::io::Result<Child> {
    let _may = crate::quiet::may("").map_err(std::io::Error::other)?;
    c.spawn()
}

fn spawn_error(e: &std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        DOCKERD_MISSING.to_string()
    } else {
        format!("failed to spawn dockerd: {}", e)
    }
}

/// Poll `ping` until dockerd answers, it exits, or `READY_TIMEOUT` elapses.
/// On failure the child is killed and reaped.
fn wait_ready(socket: &str, child: &mut Child) -> Result<(), String> {
    let deadline = Instant::now() + READY_TIMEOUT;
    loop {
        if ping(socket, Duration::from_secs(2)) {
            return Ok(());
        }
        if let Ok(Some(status)) = child.try_wait() {
            return Err(format!(
                "dockerd exited before becoming ready ({})\n{}",
                status,
                dockerd_log_tail()
            ));
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            return Err(format!(
                "dockerd not ready after {}s\n{}",
                READY_TIMEOUT.as_secs(),
                dockerd_log_tail()
            ));
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Block until `child` exits (reaping it) and describe how it ended.
fn wait_cause(mut child: Child) -> String {
    match child.wait() {
        Ok(status) => format!("dockerd exited unexpectedly ({})", status),
        Err(e) => format!("failed to wait for dockerd: {}", e),
    }
}

/// One restart attempt: spawn dockerd and wait until it answers `/_ping`.
fn restart_dockerd(cfg: &DockerConfig) -> Result<Child, String> {
    let mut child = spawn_dockerd(cfg).map_err(|e| spawn_error(&e))?;
    wait_ready(&cfg.socket, &mut child)?;
    Ok(child)
}

/// Reap `child`; when it exits unexpectedly, restart it with backoff until
/// three consecutive restart attempts fail to reach `ready`, then report
/// `failed` (see `RestartBudget`). A restart that reaches `ready` resets that
/// streak, while the status file's `restarts` stays cumulative. A `stopped`
/// status (written by the clean-shutdown path before it kills dockerd)
/// suppresses the restart; a missing or unreadable status file does not.
///
/// The drain can race a restart (it reads `/run/docker.pid` before the new
/// dockerd writes it), so `stopped` is re-checked right before every status
/// write and restart attempt, and a dockerd that came up after the drain is
/// terminated instead of being reported `ready`.
fn supervise(cfg: DockerConfig, child: Child) {
    let mut budget = RestartBudget::default();
    let mut cause = wait_cause(child);
    loop {
        if drain_requested() {
            return;
        }
        let Some(delay) = budget.begin_attempt() else {
            diag(&format!(
                "docker: {}; giving up after {} restarts",
                cause,
                budget.restarts()
            ));
            report(DockerState::Failed, Some(cause), budget.restarts());
            return;
        };
        diag(&format!(
            "docker: {}; restart {} in {:?}",
            cause,
            budget.restarts(),
            delay
        ));
        if drain_requested() {
            return;
        }
        report(DockerState::Restarting, Some(cause), budget.restarts());
        std::thread::sleep(delay);
        if drain_requested() {
            return;
        }
        cause = match restart_dockerd(&cfg) {
            Ok(mut child) => {
                if drain_requested() {
                    // The drain ran while this dockerd was starting and could
                    // not see its pid: stop it here and keep `stopped`.
                    diag("docker: drain requested during restart; stopping dockerd");
                    unsafe {
                        libc::kill(child.id() as libc::pid_t, libc::SIGTERM);
                    }
                    let _ = child.wait();
                    return;
                }
                budget.attempt_succeeded();
                report(DockerState::Ready, None, budget.restarts());
                wait_cause(child)
            }
            Err(reason) => {
                budget.attempt_failed();
                reason
            }
        };
    }
}

/// Start `dockerd` (Tier 1: no bridge, no iptables/netfilter), wait for it to
/// answer `/_ping`, report status, supervise it, then preload images
/// best-effort.
fn start_dockerd(cfg: &DockerConfig, auth_ready: bool) {
    let socket = cfg.socket.clone();
    if ping(&socket, Duration::from_secs(2)) {
        diag("docker: daemon already running; not starting dockerd");
        report(DockerState::Ready, None, 0);
        return;
    }
    if cfg.network == DockerNetwork::Bridge {
        // Tier 2: Docker's default bridge (docker0) with iptables/NAT.
        // Requires the netfilter/bridge kernel stack (Epic 8 T1).
        configure_bridge_sysctls();
    }
    let mut child = match spawn_dockerd(cfg) {
        Ok(c) => c,
        Err(e) => {
            let reason = spawn_error(&e);
            diag(&format!("docker: {}", reason));
            report(DockerState::Failed, Some(reason), 0);
            return;
        }
    };
    if let Err(reason) = wait_ready(&socket, &mut child) {
        diag(&format!("docker: {}", reason));
        report(DockerState::Failed, Some(reason), 0);
        return;
    }
    if drain_requested() {
        // A stop drained Docker while dockerd was still starting: reporting
        // `ready` would overwrite `stopped`, and the supervisor would then
        // restart the daemon the drain is shutting down.
        diag("docker: stop requested during startup; not supervising dockerd");
        let _ = child.kill();
        let _ = child.wait();
        return;
    }
    diag(&format!("docker: daemon ready (socket={})", socket));
    report(DockerState::Ready, None, 0);

    let supervised = cfg.clone();
    std::thread::spawn(move || supervise(supervised, child));

    let log = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(DOCKERD_LOG);
    for name in &cfg.preload_images {
        let mut pull = std::process::Command::new("docker");
        if auth_ready {
            pull.env("DOCKER_CONFIG", runtime_config::DOCKER_CONFIG_DIR);
        }
        pull.args(["pull", name])
            .stdout(log_stdio(&log))
            .stderr(log_stdio(&log));
        let status = spawn_unless_quiet(&mut pull).and_then(|mut c| c.wait());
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
        report(
            DockerState::Failed,
            Some(format!("invalid docker config: {}", violation)),
            0,
        );
        return;
    }
    ensure_runtime_dirs();
    ensure_run_tmpfs();
    // Only after the /run tmpfs exists, so this copy never lands on a guest disk.
    let auth_ready =
        !cfg.registry_auths.is_empty() && write_docker_auth_config(&cfg.registry_auths);
    ensure_cgroup2();
    // After the /run tmpfs mount, which would hide an earlier status file.
    report(DockerState::Starting, None, 0);
    let bridge_nf = std::path::Path::new("/proc/sys/net/bridge/bridge-nf-call-iptables").exists();
    if let Some(reason) = bridge_precheck(cfg.network, bridge_nf) {
        diag(&format!("docker: {}; not starting dockerd", reason));
        report(DockerState::Failed, Some(reason.to_string()), 0);
        return;
    }
    // Before touching the data disk: an image without dockerd must report
    // that, not a disk-preparation error (plain agent images often lack
    // e2fsprogs too).
    let path = std::env::var("PATH").ok();
    if find_in_path(path.as_deref(), "dockerd", |p| p.is_file()).is_none() {
        diag(&format!(
            "docker: {}; not starting dockerd",
            DOCKERD_MISSING
        ));
        report(DockerState::Failed, Some(DOCKERD_MISSING.to_string()), 0);
        return;
    }
    if let Err(reason) = mount_docker_data_disk() {
        // Fail closed: never run dockerd on the rootfs.
        diag(&format!(
            "docker: data disk unavailable: {}; not starting dockerd",
            reason
        ));
        report(
            DockerState::Failed,
            Some(format!("data disk unavailable: {}", reason)),
            0,
        );
        return;
    }
    start_dockerd(&cfg, auth_ready);
    diag(&format!(
        "docker: bootstrap complete (socket={})",
        cfg.socket
    ));
}
