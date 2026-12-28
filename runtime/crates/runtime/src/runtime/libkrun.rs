//! Direct libkrun FFI Runtime Backend for macOS and Linux
//!
//! This backend calls libkrun's C API directly via FFI instead of going through
//! CLI runtimes. Key advantages:
//!
//! - **Networking**: Uses gvproxy for full outbound connectivity via virtio-net,
//!   with automatic fallback to TSI when gvproxy is not available
//! - **Linux**: Direct VM management via KVM without needing CLI binaries
//! - **Both**: No buildah dependency -- rootfs is prepared by the Sandbox orchestrator
//!   using the pure-Rust `ImageManager` (`pull()` + `create_rootfs()`)
//!
//! Architecture:
//! - `handles_image_pull()` returns `false` -- the Sandbox orchestrator pulls the OCI
//!   image and creates a rootfs via `ImageManager`, then passes the bundle_path here
//! - Forks a child process for each command execution (`krun_start_enter` never returns)
//! - Parent process captures stdout/stderr via pipes
//! - gvproxy sidecar process provides user-mode networking when available

use super::ffi;
use super::guest_owner::{self, set_guest_owner};
use super::gvproxy::{GvproxyInstance, GvproxyManager};
use crate::config::{
    ConsoleSpec, DockerConfig, DockerNetwork, ExtraMount, Mount, MountType, NetworkScope,
    RootfsConfig, RootfsPatchConfig, RootfsSource, RuntimeMode, SandboxConfig,
};
use crate::error::{Error, Result};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read as IoRead, Write as IoWrite};
use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use tracing::{debug, info, warn};

/// Configuration passed to the `internal-boot-vm` subprocess.
///
/// Serialized as JSON to stdin of the child process.

#[derive(Serialize, Deserialize)]
pub struct BootVmRequest {
    /// Sandbox identifier (for log file naming)
    pub sandbox_id: String,
    /// Path to the rootfs directory
    pub rootfs_path: String,
    /// Number of vCPUs
    pub cpus: u32,
    /// Memory in MiB
    pub memory_mb: u32,
    /// PID 1 command (e.g. "/bin/sh")
    pub command: String,
    /// PID 1 command arguments (e.g. ["-c", "while true; do sleep 3600; done"])
    pub command_args: Vec<String>,
    /// TSI network scope
    pub network_scope: NetworkScope,
    /// Port mappings (host, guest, protocol)
    pub port_mappings: Vec<(u16, u16, String)>,
    /// virtiofs shares as `(tag, host_path, read_only)` (the guest mount point travels in
    /// `NANOSB_MOUNTS`). A supervisor of v0.3.0 that restarts its sandbox after an
    /// update starts this program with `(tag, host_path)`.
    #[serde(deserialize_with = "shares")]
    pub mounts: Vec<(String, String, bool)>,
    /// DNS servers
    pub dns: Vec<String>,
    /// Path to the gvproxy Unix socket (if gvproxy networking is active)
    pub gvproxy_socket: Option<String>,
    /// Run agent processes as root inside guest.
    #[serde(default)]
    pub run_as_root: bool,
    /// `network.enabled`. When false the VM gets no TSI either (the implicit
    /// vsock device would proxy guest sockets through the host). Defaults to
    /// true so an older request keeps its behaviour.
    #[serde(default = "default_true")]
    pub network_enabled: bool,
    /// User to run the PID 1 command as (`UID`, `UID:GID`, or username).
    #[serde(default)]
    pub user: Option<String>,
    /// Home directory (`HOME`) to set for the guest command.
    #[serde(default)]
    pub home: Option<String>,
    /// Working directory for the guest PID-1 workload (container `process.cwd`).
    #[serde(default)]
    pub workdir: Option<String>,
    /// Runtime mode: "legacy" or "next".
    #[serde(default = "default_runtime_mode")]
    pub runtime_mode: String,
    /// Console specification for next mode (stdin_fd, stdout_fd, stderr_fd, tty).
    #[serde(default)]
    pub console: Option<ConsoleSpec>,
    /// Extra virtiofs mounts for next mode (tag, target, readonly).
    #[serde(default)]
    pub extra_mounts: Vec<ExtraMount>,
    /// User environment variables passed into the guest (KEY -> VALUE).
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Host unix socket bridged to a guest vsock port (exec channel).
    #[serde(default)]
    pub vsock_socket: Option<String>,
    /// Guest vsock port the host socket is bridged to.
    #[serde(default)]
    pub vsock_port: Option<u32>,
    /// Guest path to the exec agent to run alongside the PID-1 workload.
    #[serde(default)]
    pub exec_agent: Option<String>,
    /// Rootfs source: "oci", "local_dir", or "disk_image".
    #[serde(default = "default_rootfs_source")]
    pub rootfs_source: String,
    /// Whether the root disk is exposed read-only.
    #[serde(default)]
    pub rootfs_read_only: bool,
    /// Disk-image mounts (block_id, host_path, format, read_only).
    #[serde(default)]
    pub disk_mounts: Vec<(String, String, String, bool)>,
    /// Pre-boot rootfs patches applied host-side before boot.
    #[serde(default)]
    pub patches: Vec<RootfsPatchConfig>,
    /// Named scripts materialized at `/.nanosb/scripts/<name>` before boot.
    #[serde(default)]
    pub scripts: HashMap<String, String>,
    /// Full mount specs for guest env serialization (NANOSB_MOUNTS).
    #[serde(default)]
    pub mount_specs: Vec<Mount>,
    /// Guest hostname override.
    #[serde(default)]
    pub hostname: Option<String>,
    /// Guest security profile (`default`/`restricted`).
    #[serde(default = "default_security_profile")]
    pub security_profile: String,
    /// Stat virtualization mode (`strict`/`relaxed`/`off`).
    #[serde(default)]
    pub stat_virtualization: Option<String>,
    /// VM-level rlimits passed to the guest init (`RESOURCE=soft:hard`).
    #[serde(default)]
    pub rlimits: Vec<String>,
    /// Docker-in-VM configuration (Epic 7 D5). Omitted from the wire when
    /// docker is not configured so a sandbox without docker has a
    /// byte-identical boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker: Option<DockerConfig>,
    /// Disk mode (WIN-31): `rootfs_path` is the boot dir and the root is the
    /// overlay `exec-agent boot` stacks in the guest. Omitted for a
    /// directory root.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_boot: Option<DiskBootRequest>,
    /// The host file that says the workload's program was executed (see
    /// [`folder_ran_sign`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workload_ran_file: Option<String>,
}

/// The disk-mode part of a [`BootVmRequest`].
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiskBootRequest {
    /// The image's shared read-only ext4 base, or the user's image (block id `nsb-base`).
    pub base: String,
    #[serde(default = "raw_format")]
    pub base_format: String,
    /// The sandbox's writable ext4 disk (block id `nsb-rw`).
    pub rw: String,
    /// The guest command (`exec-agent boot ...`), agent path first, without
    /// the workload.
    pub argv: Vec<String>,
    /// The workload, passed in the boot env file (`NANOSB_BOOT_COMMAND`):
    /// a literal `--` on the kernel command line does not reach the guest
    /// init's argv, and the env file has no 2048-byte cap.
    #[serde(default)]
    pub command: Vec<String>,
    /// The guest's process limit (0 = none).
    #[serde(default)]
    pub pids_max: u32,
}

/// Disk mode of a sandbox: what [`DiskBootRequest`] is prepared from at
/// each boot.
#[derive(Debug, Clone)]
struct DiskMode {
    /// The image's shared read-only ext4 base, or an image of the user's.
    base: PathBuf,
    base_format: String,
    users_image: bool,
    /// Where the writable disk lives (the supervisor's sandbox dir, else the
    /// bundle).
    disk_dir: PathBuf,
    quota_mb: u64,
    /// Recreate the writable disk on every boot.
    fresh: bool,
    pids_max: u32,
}

/// The host file in which libkrun says that the workload's program was
/// executed, for a root that is a folder. It is in the supervisor's sandbox
/// dir, never in the folder, which is the user's. `None` without a supervisor,
/// in the legacy mode, and for a disk root: disk mode has a sign of its own
/// (`WORKLOAD_RAN_FILE`), a disk image of the user's none.
fn folder_ran_sign(config: &SandboxConfig) -> Option<PathBuf> {
    if config.runtime_mode != RuntimeMode::Next {
        return None;
    }
    let on_disk = config
        .rootfs
        .as_ref()
        .is_some_and(|rf| rf.overlay || rf.source == RootfsSource::DiskImage);
    let dir = config.disk_dir.as_ref().filter(|_| !on_disk)?;
    Some(dir.join("workload-ran"))
}

/// The guest path of the boot env file in disk mode (in the boot dir).
const DISK_ENV_FILE: &str = "/.nanosb/env";

/// Guest kernel hardening (activity-monitoring design §6.6.6): shrink what a
/// non-root workload can reach in the kernel, since a kernel bug would make
/// it guest root. libkrun puts boot variables on the kernel command line,
/// and the kernel (5.8+) applies `sysctl.*` parameters itself at boot, before
/// init or the workload runs; dotted parameters are not passed on to init's
/// environment. Set in every boot path, monitoring on or off.
pub const GUEST_SYSCTLS: &[&str] = &[
    "sysctl.kernel.unprivileged_bpf_disabled=1",
    "sysctl.kernel.perf_event_paranoid=3",
    "sysctl.vm.unprivileged_userfaultfd=0",
    "sysctl.kernel.dmesg_restrict=1",
    "sysctl.kernel.kptr_restrict=2",
    "sysctl.kernel.io_uring_disabled=2",
];
/// Directories of the boot root: the init's mount points and the agent's
/// overlay mount points.
const BOOT_DIRS: &[&str] = &[
    "dev",
    "proc",
    "sys",
    "tmp",
    "run",
    "etc",
    "root",
    ".nanosb/lower",
    ".nanosb/rw",
    ".nanosb/root",
];

/// (Re)create the boot dir: mount points and the exec agent at
/// `/.nanosb/exec-agent`. Rebuilt on every boot.
fn populate_boot_dir(boot_dir: &Path, agent: &Path) -> std::result::Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    match std::fs::remove_dir_all(boot_dir) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("remove {}: {e}", boot_dir.display())),
    }
    for d in BOOT_DIRS {
        let p = boot_dir.join(d);
        std::fs::create_dir_all(&p).map_err(|e| format!("mkdir {}: {e}", p.display()))?;
    }
    let dst = boot_dir.join(super::disk_boot::GUEST_AGENT.trim_start_matches('/'));
    std::fs::copy(agent, &dst).map_err(|e| {
        format!(
            "copy exec agent {} -> {}: {e}",
            agent.display(),
            dst.display()
        )
    })?;
    std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755))
        .map_err(|e| format!("chmod {}: {e}", dst.display()))?;
    Ok(())
}

/// The exec agent binary to put in the boot dir: the one the host layer
/// staged for this sandbox ([`super::disk_boot::agent_share`]), else
/// `NANOSB_GUEST_BIN_DIR`, else this runtime's own `guest-bin`
/// (`NANOSB_RUNTIME_DIR`), else `<nanosb home>/guest-bin`.
fn disk_agent_host_path(extra_mounts: &[ExtraMount]) -> PathBuf {
    if let Some(m) = super::disk_boot::agent_share(extra_mounts) {
        let p = Path::new(&m.host_path).join("exec-agent");
        if p.is_file() {
            return p;
        }
    }
    if let Some(d) = std::env::var_os("NANOSB_GUEST_BIN_DIR").filter(|d| !d.is_empty()) {
        return PathBuf::from(d).join("exec-agent");
    }
    runtime_config::runtime_dir()
        .unwrap_or_else(nanosb_platform::sys::nanosb_home)
        .join("guest-bin")
        .join("exec-agent")
}

/// The `NANOSB_MOUNTS` plan of a disk-mode boot: the host layer's extra
/// shares first (the init mounts them in a directory root), then the
/// config's mounts. Disk mounts carry their block id as `tag`; the guest
/// finds the device by that serial.
fn disk_mounts_plan(extra_mounts: &[ExtraMount], mount_specs: &[Mount]) -> serde_json::Value {
    let mut plans: Vec<serde_json::Value> = extra_mounts
        .iter()
        .map(|em| {
            serde_json::json!({
                "target": em.target,
                "kind": "virtiofs",
                "tag": em.tag,
                "options": [],
                "readonly": em.readonly,
                "give": em.give,
            })
        })
        .collect();
    if let serde_json::Value::Array(rest) = mounts_env_json(mount_specs) {
        plans.extend(rest);
    }
    serde_json::Value::Array(plans)
}
/// libkrun serializes the exec argv (and bootstrap env) into the kernel command
/// line, which only accepts printable ASCII (`' '..='~'`). Replace any other
/// character — e.g. a newline from a multi-line prompt — with a space so the VM
/// can boot.
fn printable_cmdline(s: &str) -> String {
    s.chars()
        .map(|c| if (' '..='~').contains(&c) { c } else { ' ' })
        .collect()
}

fn default_true() -> bool {
    true
}

fn default_runtime_mode() -> String {
    "legacy".to_string()
}

fn raw_format() -> String {
    "raw".to_string()
}

fn default_rootfs_source() -> String {
    "oci".to_string()
}

fn default_security_profile() -> String {
    "default".to_string()
}

/// Build the optional `NANOSB_DOCKER` guest env pair. Registry credentials are
/// never serialized into it: any still on the config move into `env` (the
/// workload env, i.e. the secrets channel) as `NANOSB_DOCKER_AUTH`.
fn docker_guest_env(
    docker: Option<&DockerConfig>,
    env: &mut HashMap<String, String>,
) -> Option<(String, String)> {
    let mut docker = docker.cloned()?;
    docker.move_registry_auths_into_env(env);
    match serde_json::to_string(&docker) {
        Ok(json) => Some(("NANOSB_DOCKER".to_string(), json)),
        Err(e) => {
            warn!("Failed to serialize docker config for guest: {}", e);
            None
        }
    }
}

/// Registry credentials (`NANOSB_DOCKER_AUTH`) may only reach the guest through
/// the private boot env file (`<agent mount>/env`). Without one (the legacy
/// runtime mode, or next mode with no `agent` extra mount) the env is placed on
/// the kernel command line, which is world-readable in the guest
/// (`/proc/cmdline`), so drop them. Returns why they were dropped, never the
/// values.
fn drop_docker_auth_without_env_file(
    env: &mut HashMap<String, String>,
    runtime_mode: &str,
    extra_mounts: &[ExtraMount],
) -> Option<&'static str> {
    if !env.contains_key(crate::config::DOCKER_AUTH_ENV) {
        return None;
    }
    let reason = if runtime_mode != "next" {
        "the legacy runtime mode has no boot env file"
    } else if !extra_mounts.iter().any(|m| m.tag == "agent") {
        "no `agent` extra mount carries the boot env file"
    } else {
        return None;
    };
    env.remove(crate::config::DOCKER_AUTH_ENV);
    Some(reason)
}

/// Write the boot env file (it holds sandbox secrets and registry credentials)
/// owner-only: any previous file is removed and the new one is created 0600, so
/// it is never readable by others, not even briefly. The guest init unlinks it
/// once loaded; `remove_boot_env_file` is the host-side fallback on stop.
fn write_private_env_file(path: &std::path::Path, body: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    use std::os::unix::fs::OpenOptionsExt;
    match std::fs::remove_file(path) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)?;
    f.write_all(body)
}

/// Host path of the boot env file: `<agent extra mount host_path>/env`, or
/// `None` when no `agent` extra mount carries one.
fn boot_env_file_host_path(extra_mounts: &[ExtraMount]) -> Option<PathBuf> {
    extra_mounts
        .iter()
        .find(|m| m.tag == "agent")
        .map(|m| Path::new(&m.host_path).join("env"))
}

/// Remove the boot env file. The guest init unlinks it once loaded; this is
/// the host-side fallback once the VM has exited, so its secrets never stay at
/// rest after the sandbox stops.
fn remove_boot_env_file(path: &Path) {
    match std::fs::remove_file(path) {
        Ok(()) => debug!("Removed boot env file {}", path.display()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => warn!("Failed to remove boot env file {}: {}", path.display(), e),
    }
}

/// The cgroup controllers the guest init enables for the workload's cgroups
/// when the kernel sensor runs and the sandbox has no Docker daemon
/// (`KRUN_MONITOR_CGROUPS`). Not `cpu`: init enables it only when listed or
/// with the variable unset (Docker mode), since on x86_64 it alone cost 7 to
/// 17 % of exec output throughput (user decision 2026-12-24, "cpu only with
/// Docker"; the relay then holds no `cpu.weight`). With the relay running, init keeps the
/// workload out of the root cgroup, and a controller enabled there accounts
/// for every process, used or not: `memory` and `io` together cost about one
/// point of run time on a disk root, a fifth of the sensor's overhead budget
/// (design 2026-12-21 §4.1). Without them the workload's own cgroups cannot
/// limit memory or I/O; a sandbox that runs containers turns Docker on.
/// OPEN: the pinned init still enables `cpu` for every monitored sandbox
/// (`ed09d7a8` is not in the pin, `runtime/scripts/patches/README.md`).
const MONITOR_CGROUPS: &str = "cpuset,pids";

/// The guest path init runs the kernel-sensor relay from: in disk mode the
/// boot agent; with a directory root the resident exec agent, else the
/// agent share ([`crate::config::AGENT_BIN_MOUNT_TAG`]: the agent as PID 1,
/// or no exec channel at all). `None`: no agent in the VM.
fn relay_agent(
    disk: bool,
    exec_agent: Option<&str>,
    extra_mounts: &[ExtraMount],
) -> Option<String> {
    if disk {
        return Some(super::disk_boot::GUEST_AGENT.to_string());
    }
    exec_agent.map(str::to_string).or_else(|| {
        extra_mounts
            .iter()
            .find(|m| m.tag == crate::config::AGENT_BIN_MOUNT_TAG)
            .map(|m| format!("{}/exec-agent", m.target.trim_end_matches('/')))
    })
}

/// Build the `KRUN_MONITOR_CGROUPS` init hook for a monitored sandbox.
/// `None` (the variable unset: every controller) for a sandbox with the
/// Docker daemon, whose containers need `memory` and `io`.
fn monitor_cgroups_env(env: &HashMap<String, String>) -> Option<String> {
    let docker = env
        .get("NANOSB_DOCKER")
        .and_then(|json| serde_json::from_str::<DockerConfig>(json).ok())
        .is_some_and(|d| d.enabled);
    (!docker).then(|| format!("KRUN_MONITOR_CGROUPS={MONITOR_CGROUPS}"))
}

/// Build the `KRUN_SCRUB_ENV` init hook: the env names the guest init unsets in
/// the PID-1 workload before exec. The exec agent is spawned first and keeps
/// them. Only internal channels are listed (`NANOSB_DOCKER_AUTH`); sandbox
/// secrets are meant for the workload and stay in its env.
fn workload_scrub_env(env: &HashMap<String, String>) -> Option<String> {
    let names: Vec<&str> = [crate::config::DOCKER_AUTH_ENV]
        .into_iter()
        .filter(|name| env.contains_key(*name))
        .collect();
    (!names.is_empty()).then(|| format!("KRUN_SCRUB_ENV={}", names.join(",")))
}

/// Build the optional `DOCKER_HOST` guest env pair when Docker is enabled.
fn docker_host_env(docker: Option<&DockerConfig>) -> Option<(String, String)> {
    docker
        .filter(|d| d.enabled)
        .map(|d| ("DOCKER_HOST".to_string(), format!("unix://{}", d.socket)))
}

/// Guest dir where the shares behind single-file mounts are mounted before the
/// file is bind-mounted to its target.
const FILE_SHARE_DIR: &str = "/.nanosb/mnt";

/// The disk images of the user's that a boot attaches: not the runtime's own
/// (the image's base, the sandbox's writable disk).
fn user_images(boot: &BootConfig) -> Vec<super::disk_locks::Image> {
    let mut images: Vec<_> = boot
        .disk_mounts
        .iter()
        .map(|(_, path, format, readonly)| super::disk_locks::Image {
            path: path.into(),
            format: format.clone(),
            readonly: *readonly,
        })
        .collect();
    if let Some(disk) = boot.disk.as_ref().filter(|d| d.users_image) {
        images.push(super::disk_locks::Image {
            path: disk.base.clone(),
            format: disk.base_format.clone(),
            readonly: true,
        });
    }
    images
}

/// The virtio-fs shares of staged mounts, in the order [`mounts_env_json`]
/// numbers them: a folder itself, a single file's own folder.
fn virtiofs_shares(mounts: &[Mount]) -> std::result::Result<Vec<(String, String, bool)>, String> {
    let mut out = Vec::new();
    for m in mounts {
        if m.mount_type == MountType::Tmpfs || m.disk_image.is_some() {
            continue;
        }
        let dir = match m.host_path.parent().filter(|_| m.file) {
            Some(own) => own.to_path_buf(),
            None => m
                .host_path
                .canonicalize()
                .map_err(|e| format!("mount {}: {e}", m.host_path.display()))?,
        };
        let path = dir.to_string_lossy().into_owned();
        out.push((format!("mount{}", out.len()), path, m.readonly));
    }
    Ok(out)
}

/// Serialize `config.mounts` into the `NANOSB_MOUNTS` guest env value.
///
/// Produces a JSON array of `{target, kind, tag?, source?, fstype?, options[],
/// uid?, gid?, readonly}`. `kind` is one of `virtiofs`, `tmpfs`, `file`, or
/// `disk`. Tags mirror the host-side registration in `create()`: virtiofs
/// mounts get `mountN`, disk-image mounts get `diskN`.
fn mounts_env_json(mounts: &[Mount]) -> serde_json::Value {
    let mut shares = 0usize;
    let mut disks = 0usize;
    let next = |n: &mut usize, kind: &str| {
        *n += 1;
        format!("{kind}{}", *n - 1)
    };
    let mut arr: Vec<serde_json::Value> = Vec::new();
    for m in mounts {
        let file = m.host_path.file_name().filter(|_| m.file);
        let (kind, tag) = if m.mount_type == MountType::Tmpfs {
            ("tmpfs", None)
        } else if m.disk_image.is_some() {
            ("disk", Some(next(&mut disks, "disk")))
        } else if file.is_some() {
            // The folder the file is shared from, then the file itself.
            let t = next(&mut shares, "mount");
            arr.push(serde_json::json!({
                "target": format!("{FILE_SHARE_DIR}/{t}"),
                "kind": "virtiofs",
                "tag": t,
                "options": [],
                "readonly": m.readonly,
            }));
            ("file", Some(t))
        } else {
            ("virtiofs", Some(next(&mut shares, "mount")))
        };
        let mut obj = serde_json::Map::new();
        obj.insert(
            "target".into(),
            serde_json::Value::String(m.container_path.clone()),
        );
        obj.insert("kind".into(), serde_json::Value::String(kind.to_string()));
        let staged = match (&file, &tag) {
            (Some(name), Some(t)) => {
                Some(format!("{FILE_SHARE_DIR}/{t}/{}", name.to_string_lossy()))
            }
            _ => None,
        };
        if let Some(t) = tag {
            obj.insert("tag".into(), serde_json::Value::String(t));
        }
        if m.mount_type != MountType::Tmpfs {
            obj.insert(
                "source".into(),
                serde_json::Value::String(
                    staged.unwrap_or_else(|| m.host_path.to_string_lossy().to_string()),
                ),
            );
        }
        if let Some(fs) = &m.fstype {
            obj.insert("fstype".into(), serde_json::Value::String(fs.clone()));
        }
        obj.insert(
            "options".into(),
            serde_json::Value::Array(
                m.options
                    .iter()
                    .map(|o| serde_json::Value::String(o.clone()))
                    .collect(),
            ),
        );
        if let Some(uid) = m.uid {
            obj.insert("uid".into(), serde_json::Value::Number(uid.into()));
        }
        if let Some(gid) = m.gid {
            obj.insert("gid".into(), serde_json::Value::Number(gid.into()));
        }
        obj.insert("readonly".into(), serde_json::Value::Bool(m.readonly));
        arr.push(serde_json::Value::Object(obj));
    }
    serde_json::Value::Array(arr)
}

/// Apply pre-boot rootfs patches host-side (directory rootfs). A disk-mode
/// root gets them in the guest instead (`exec-agent boot`).
fn apply_rootfs_patches(
    rootfs: &Path,
    patches: &[RootfsPatchConfig],
) -> std::result::Result<(), String> {
    runtime_config::patch::apply(rootfs, patches)
}

/// Materialize named scripts at `<rootfs>/.nanosb/scripts/<name>` (mode 0755).
fn materialize_scripts(
    rootfs: &Path,
    scripts: &HashMap<String, String>,
) -> std::result::Result<(), String> {
    runtime_config::patch::write_scripts(rootfs, scripts)
}

/// Look up a group name in the guest's `/etc/group`, returning its numeric gid.
fn lookup_group_gid(
    rootfs_path: &std::path::Path,
    name: &str,
) -> std::result::Result<String, String> {
    let path = rootfs_path.join("etc/group");
    let data =
        std::fs::read_to_string(&path).map_err(|e| format!("read {}: {}", path.display(), e))?;
    for line in data.lines() {
        let mut fields = line.split(':');
        if fields.next() == Some(name) {
            let _passwd = fields.next();
            if let Some(gid) = fields.next() {
                if !gid.is_empty() {
                    return Ok(gid.to_string());
                }
            }
        }
    }
    Err(format!("group '{}' not found in guest /etc/group", name))
}

/// Create a guest user (passwd + group entries) in the rootfs when the image
/// does not ship one. Pure agent images no longer define a `developer` user, so
/// the runtime owns the guest user. Uses the invoking host uid/gid so the
/// bind-mounted workspace and agent-state dirs (owned by the host user) stay
/// writable, and a home of `/home/<name>`.
fn create_guest_user(
    rootfs_path: &std::path::Path,
    name: &str,
) -> std::result::Result<(String, String, String), String> {
    let uid = unsafe { libc::getuid() }.to_string();
    let gid = unsafe { libc::getgid() }.to_string();
    let home = format!("/home/{}", name);

    let etc_dir = rootfs_path.join("etc");
    std::fs::create_dir_all(&etc_dir).map_err(|e| format!("mkdir {}: {}", etc_dir.display(), e))?;

    let passwd_path = etc_dir.join("passwd");
    let mut passwd_data = std::fs::read_to_string(&passwd_path).unwrap_or_default();
    if !passwd_data.ends_with('\n') && !passwd_data.is_empty() {
        passwd_data.push('\n');
    }
    passwd_data.push_str(&format!("{}:x:{}:{}::{}:/bin/sh\n", name, uid, gid, home));
    std::fs::write(&passwd_path, &passwd_data)
        .map_err(|e| format!("write {}: {}", passwd_path.display(), e))?;

    let group_path = etc_dir.join("group");
    let mut group_data = std::fs::read_to_string(&group_path).unwrap_or_default();
    if !group_data.ends_with('\n') && !group_data.is_empty() {
        group_data.push('\n');
    }
    group_data.push_str(&format!("{}:x:{}:\n", name, gid));
    std::fs::write(&group_path, &group_data)
        .map_err(|e| format!("write {}: {}", group_path.display(), e))?;

    // A user with no shadow entry fails PAM's account check, so even root
    // cannot `su`/`runuser` to it. Add a locked entry (no usable password).
    let shadow_path = etc_dir.join("shadow");
    if shadow_path.exists() {
        let mut shadow_data = std::fs::read_to_string(&shadow_path)
            .map_err(|e| format!("read {}: {}", shadow_path.display(), e))?;
        if !shadow_data.ends_with('\n') && !shadow_data.is_empty() {
            shadow_data.push('\n');
        }
        shadow_data.push_str(&format!("{}:*:19000:0:99999:7:::\n", name));
        std::fs::write(&shadow_path, &shadow_data)
            .map_err(|e| format!("write {}: {}", shadow_path.display(), e))?;
    }

    Ok((uid.to_string(), gid.to_string(), home))
}

/// Resolve a user spec to numeric `(uid, gid, home)` against the guest rootfs.
///
/// The libkrun init blob requires **numeric** uid/gid, so usernames and group
/// names are resolved from the guest's `/etc/passwd` and `/etc/group`. When a
/// named user is absent from the image (pure agent images ship no `developer`
/// user), the runtime creates it via [`create_guest_user`].
fn resolve_guest_user(
    rootfs_path: &std::path::Path,
    spec: &str,
    home_override: Option<&str>,
) -> std::result::Result<(String, Option<String>, Option<String>), String> {
    let spec = spec.trim();
    if spec.is_empty() {
        return Err("empty user spec".to_string());
    }
    let (user_part, group_part) = match spec.split_once(':') {
        Some((u, g)) => (u, Some(g)),
        None => (spec, None),
    };
    if user_part.is_empty() {
        return Err(format!("invalid user spec '{}'", spec));
    }

    let numeric = user_part.chars().all(|c| c.is_ascii_digit());
    let passwd_path = rootfs_path.join("etc/passwd");
    let passwd_data = std::fs::read_to_string(&passwd_path).unwrap_or_default();
    let entry_fields: Vec<&str> = if numeric {
        passwd_data
            .lines()
            .find(|l| l.split(':').nth(2) == Some(user_part))
            .map(|l| l.split(':').collect())
            .unwrap_or_default()
    } else {
        let entry = passwd_data
            .lines()
            .find(|l| l.split(':').next() == Some(user_part));
        match entry {
            Some(l) => l.split(':').collect(),
            None => {
                // User absent from the image — create it with the invoking host uid/gid.
                let (uid, gid, home) = create_guest_user(rootfs_path, user_part)?;
                return Ok((uid, Some(gid), Some(home)));
            }
        }
    };
    if !entry_fields.is_empty() && entry_fields.len() < 6 {
        return Err(format!("malformed passwd entry for '{}'", user_part));
    }

    let uid = if numeric {
        user_part.to_string()
    } else {
        entry_fields[2].to_string()
    };
    let default_gid = entry_fields
        .get(3)
        .filter(|g| !g.is_empty())
        .map(|g| g.to_string());
    let passwd_home = entry_fields
        .get(5)
        .filter(|h| !h.is_empty())
        .map(|h| h.to_string());

    let gid = match group_part {
        Some(g) if !g.is_empty() && g.chars().all(|c| c.is_ascii_digit()) => Some(g.to_string()),
        Some(g) if !g.is_empty() => Some(lookup_group_gid(rootfs_path, g)?),
        _ => default_gid,
    };

    let home = home_override
        .map(|s| s.to_string())
        .or(passwd_home)
        .filter(|h| !h.is_empty());

    Ok((uid, gid, home))
}

#[cfg(unix)]
static NET_AUDIT: std::sync::Mutex<Option<std::os::fd::OwnedFd>> = std::sync::Mutex::new(None);

/// Opens the supervisor's network activity socket, when there is one. Failing to
/// record must not stop the VM.
#[cfg(unix)]
fn connect_net_audit() {
    let Some(path) = std::env::var_os(crate::NET_AUDIT_SOCKET_ENV) else {
        return;
    };
    let socket = std::os::unix::net::UnixDatagram::unbound()
        .and_then(|s| s.connect(&path).map(|()| s.into()));
    match socket {
        Ok(fd) => *NET_AUDIT.lock().unwrap() = Some(fd),
        Err(e) => eprintln!("internal-boot-vm: network activity is not recorded: {e}"),
    }
}

/// Opens the supervisor's file activity socket and hands it to libkrun
/// (before the VM starts; every virtiofs share takes a copy). Failing to
/// record must not stop the VM.
#[cfg(unix)]
static FS_AUDIT: Mutex<Option<std::os::fd::OwnedFd>> = Mutex::new(None);

/// Connected before confinement, which would deny it.
#[cfg(unix)]
fn connect_fs_audit() {
    let Some(path) = std::env::var_os(crate::FS_AUDIT_SOCKET_ENV) else {
        return;
    };
    let socket = std::os::unix::net::UnixDatagram::unbound()
        .and_then(|s| s.connect(&path).map(|()| std::os::fd::OwnedFd::from(s)));
    match socket {
        Ok(fd) => *FS_AUDIT.lock().unwrap() = Some(fd),
        Err(e) => eprintln!("internal-boot-vm: file activity is not recorded: {e}"),
    }
}

#[cfg(unix)]
fn attach_fs_audit(ctx: u32) {
    if let Some(fd) = FS_AUDIT.lock().unwrap().take() {
        if let Err(e) = libkrun_sys::safe_set_fs_audit_fd(ctx, fd) {
            eprintln!("internal-boot-vm: file activity is not recorded: {e}");
        }
    }
}

/// Hands the socket to libkrun, after the network device was added.
#[cfg(unix)]
fn attach_net_audit(ctx: u32) {
    if let Some(fd) = NET_AUDIT.lock().unwrap().take() {
        if let Err(e) = libkrun_sys::safe_set_net_audit_fd(ctx, fd) {
            eprintln!("internal-boot-vm: network activity is not recorded: {e}");
        }
    }
}

/// The pid of the process that boots the VM, for its boot process.
const VM_OWNER_ENV: &str = "NANOSB_VM_OWNER";

/// The lock file this VM holds for its whole life, with its pid and creation
/// stamp in it (`nanosb_host::supervisor::vm`). Set by the supervisor.
const VM_LOCK_ENV: &str = "NANOSB_VM_LOCK";

/// How long a new VM waits for the sandbox's previous one to be gone.
const VM_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(5);

/// End this VM once the process that booted it is gone: a supervisor that is
/// killed can't end it, and it would go on writing to the sandbox's disk and
/// folders, beside the VM of the next start. (On Windows a job object does
/// this.) Also takes the sandbox's VM lock, so that never two of them run.
fn bind_to_owner() -> std::result::Result<(), String> {
    let owner = std::env::var(VM_OWNER_ENV)
        .ok()
        .and_then(|p| p.parse::<i32>().ok());
    if let Some(owner) = owner {
        // The parent changes when the owner died; it may have already. (On
        // macOS also to a debugger that attaches: only launchd counts there.)
        let gone = move || {
            // SAFETY: no arguments, never fails.
            let parent = unsafe { libc::getppid() };
            parent != owner && (parent == 1 || cfg!(target_os = "linux"))
        };
        std::thread::Builder::new()
            .name("vm-owner".into())
            .spawn(move || loop {
                if gone() {
                    // SAFETY: as above; nothing of the VM is worth a cleanup.
                    unsafe { libc::kill(libc::getpid(), libc::SIGKILL) };
                }
                std::thread::sleep(std::time::Duration::from_millis(200));
            })
            .map_err(|e| format!("watch the supervisor: {e}"))?;
    }
    let Some(path) = std::env::var_os(VM_LOCK_ENV).map(PathBuf::from) else {
        return Ok(());
    };
    let deadline = std::time::Instant::now() + VM_LOCK_WAIT;
    let mut lock = loop {
        match nanosb_platform::sys::try_lock_exclusive(&path) {
            Ok(Some(f)) => break f,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            Ok(None) => return Err("another VM of this sandbox still runs".into()),
            Err(e) => return Err(nanosb_platform::sys::no_lock(&path, &e)),
        }
    };
    let me = std::process::id() as i32;
    let stamp = nanosb_platform::process::ProcessHandle::open(me)
        .and_then(|p| p.creation_stamp())
        .map_err(|e| format!("creation stamp: {e}"))?;
    lock.set_len(0)
        .and_then(|()| std::io::Write::write_all(&mut lock, format!("{me} {stamp}").as_bytes()))
        .map_err(|e| format!("{}: {e}", path.display()))?;
    // Held until this process ends.
    std::mem::forget(lock);
    Ok(())
}

/// [`BootVmRequest::mounts`]. (v0.3.0 made a share read-only in the guest alone.)
fn shares<'de, D>(from: D) -> std::result::Result<Vec<(String, String, bool)>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(serde::Deserialize)]
    #[serde(untagged)]
    enum Share {
        Now(String, String, bool),
        V030(String, String),
    }
    let shares = <Vec<Share> as serde::Deserialize>::deserialize(from)?;
    let share = |share| match share {
        Share::Now(tag, path, read_only) => (tag, path, read_only),
        Share::V030(tag, path) => (tag, path, false),
    };
    Ok(shares.into_iter().map(share).collect())
}

/// Entry point for the `internal-boot-vm` subprocess.
///
/// Called by the nanosb binary when invoked with the hidden `internal-boot-vm`
/// argument. Reads a JSON [`BootVmRequest`] from stdin, configures a libkrun VM,
/// and calls `krun_start_enter` (which never returns on success).
///
/// This subprocess approach avoids a macOS Hypervisor.framework issue where
/// `hv_vm_create()` fails when called from a process that was `fork()`ed from
/// a multi-threaded parent (e.g. the TUI's tokio runtime). By using
/// `std::process::Command` (which uses `posix_spawn` on macOS), the child
/// process is clean and single-threaded.
pub fn handle_boot_vm_subprocess() -> ! {
    let mut input = String::new();
    if let Err(e) = std::io::stdin().read_to_string(&mut input) {
        eprintln!("internal-boot-vm: failed to read config from stdin: {}", e);
        std::process::exit(1);
    }

    let config: BootVmRequest = match serde_json::from_str(&input) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("internal-boot-vm: failed to parse config JSON: {}", e);
            std::process::exit(1);
        }
    };

    if let Err(e) = bind_to_owner() {
        eprintln!("internal-boot-vm: {e}");
        std::process::exit(1);
    }

    // Connected before confinement, which would deny it.
    #[cfg(unix)]
    connect_net_audit();
    #[cfg(unix)]
    connect_fs_audit();

    // Confine the in-process virtiofs server (defense-in-depth): the guest is
    // untrusted and libkrun's virtiofs has no path confinement of its own.
    // Applied before any mount is served. Best-effort — see `sandbox.rs`.
    #[cfg(target_os = "macos")]
    {
        // The directory `preload_libkrunfw` loads the firmware from (honors
        // NANOSB_HOME); a fixed `~/.nanosandbox/libs` would deny that read.
        // A symlinked firmware (Homebrew) also needs its target's directory.
        let firmware_dirs: Vec<String> = crate::firmware::macos_firmware_dir()
            .map(|d| crate::firmware::firmware_read_dirs(&d, crate::firmware::MACOS_FIRMWARE))
            .unwrap_or_default()
            .into_iter()
            .map(|d| d.to_string_lossy().into_owned())
            .collect();
        let mut writable: Vec<String> = Vec::new();
        if let Some(sock) = config.gvproxy_socket.as_ref() {
            writable.push(sock.clone());
        }
        if let Some(sock) = config.vsock_socket.as_ref() {
            writable.push(sock.clone());
        }
        writable.extend(config.workload_ran_file.clone());
        let mounts = virtiofs_host_paths(&config.mounts)
            .chain(
                config
                    .disk_mounts
                    .iter()
                    .map(|(_id, path, _format, readonly)| (path.clone(), *readonly)),
            )
            .chain(
                config
                    .extra_mounts
                    .iter()
                    .map(|m| (m.host_path.clone(), m.readonly)),
            )
            .chain(
                config
                    .disk_boot
                    .iter()
                    .flat_map(|d| [(d.base.clone(), true), (d.rw.clone(), false)]),
            );
        let paths = super::sandbox::VmSandboxPaths::from_parts(
            &config.rootfs_path,
            mounts,
            firmware_dirs,
            writable.into_iter(),
        );
        paths.apply();
    }

    // macOS dlopen workaround: chdir to the directory containing libkrunfw
    preload_libkrunfw();

    // Enable libkrun's internal logging to stderr (captured by parent).
    // WARN level avoids the very verbose vCPU MMIO/interrupt traces from DEBUG.
    let _ = ffi::init_log(ffi::KRUN_LOG_TARGET_DEFAULT, ffi::KRUN_LOG_LEVEL_WARN);

    // Pre-boot rootfs customization (directory rootfs only — a disk-image
    // rootfs has no host-visible directory to patch).
    if config.disk_boot.is_none() && std::path::Path::new(&config.rootfs_path).is_dir() {
        let rootfs = std::path::Path::new(&config.rootfs_path);
        if let Err(e) = apply_rootfs_patches(rootfs, &config.patches) {
            eprintln!("internal-boot-vm: failed to apply rootfs patches: {}", e);
            std::process::exit(1);
        }
        if let Err(e) = materialize_scripts(rootfs, &config.scripts) {
            eprintln!("internal-boot-vm: failed to materialize scripts: {}", e);
            std::process::exit(1);
        }
        let owned = match config.user.as_deref() {
            Some(user) if !config.patches.is_empty() => {
                resolve_guest_user(rootfs, user, config.home.as_deref())
                    .map(|(uid, gid, home)| (Some((uid, gid)), home))
            }
            _ => Ok((None, None)),
        }
        .and_then(|(owner, home)| {
            guest_owner::own_patched(rootfs, &config.patches, home.as_deref(), owner.as_ref())
        });
        if let Err(e) = owned {
            eprintln!("internal-boot-vm: failed to own rootfs patches: {}", e);
            std::process::exit(1);
        }
    }

    // Build environment variables for the VM
    let mut env = HashMap::new();
    for (key, value) in &config.env {
        env.insert(key.clone(), value.clone());
    }
    if !env.contains_key("PATH") {
        env.insert(
            "PATH".to_string(),
            "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
        );
    }
    if !env.contains_key("HOME") {
        env.insert("HOME".to_string(), "/root".to_string());
    }
    if !env.contains_key("TERM") {
        // The interactive/next path drives a real 256-color PTY, so a color-capable
        // TERM is required for the agent's native colors; the legacy console is not
        // a full terminal, so it keeps `dumb`.
        let term = if config.runtime_mode == "next" {
            "xterm-256color"
        } else {
            "dumb"
        };
        env.insert("TERM".to_string(), term.to_string());
    }
    if config.runtime_mode == "next" && !env.contains_key("COLORTERM") {
        env.insert("COLORTERM".to_string(), "truecolor".to_string());
    }
    if config.runtime_mode == "next" && !env.contains_key("COLORFGBG") {
        // Signal a black background so agent UIs that probe it pick dark colours.
        env.insert("COLORFGBG".to_string(), "15;0".to_string());
    }
    if !config.dns.is_empty() && !env.contains_key("NANOSANDBOX_DNS") {
        env.insert("NANOSANDBOX_DNS".to_string(), config.dns.join(","));
    }

    // Inject nanosandbox guest environment (both legacy and next paths).
    if let Some(hostname) = &config.hostname {
        env.insert("NANOSB_HOSTNAME".to_string(), hostname.clone());
    }
    env.insert(
        "NANOSB_SECURITY_PROFILE".to_string(),
        config.security_profile.clone(),
    );
    if let Some(stat_virt) = &config.stat_virtualization {
        env.insert("NANOSB_STAT_VIRT".to_string(), stat_virt.clone());
    }
    env.insert(
        "NANOSB_RLIMITS".to_string(),
        serde_json::to_string(&config.rlimits).unwrap_or_default(),
    );
    let mounts_plan = match &config.disk_boot {
        Some(_) => disk_mounts_plan(&config.extra_mounts, &config.mount_specs),
        None => mounts_env_json(&config.mount_specs),
    };
    env.insert(
        "NANOSB_MOUNTS".to_string(),
        serde_json::to_string(&mounts_plan).unwrap_or_default(),
    );
    if let Some(d) = &config.disk_boot {
        // `exec-agent boot` applies these in the guest (see `disk_boot`).
        env.extend(super::disk_boot::patches_env(
            &config.patches,
            &config.scripts,
        ));
        if d.pids_max > 0 {
            env.insert("NANOSB_PIDS_MAX".to_string(), d.pids_max.to_string());
        }
        if !d.command.is_empty() {
            env.insert(
                "NANOSB_BOOT_COMMAND".to_string(),
                serde_json::to_string(&d.command).unwrap_or_default(),
            );
        }
    }
    if let Some((key, value)) = docker_guest_env(config.docker.as_ref(), &mut env) {
        env.insert(key, value);
    }
    if let Some((key, value)) = docker_host_env(config.docker.as_ref()) {
        env.insert(key, value);
    }
    // A disk-mode boot always has its env file (in the boot dir).
    let dropped = match &config.disk_boot {
        Some(_) => None,
        None => {
            drop_docker_auth_without_env_file(&mut env, &config.runtime_mode, &config.extra_mounts)
        }
    };
    if let Some(reason) = dropped {
        eprintln!(
            "internal-boot-vm: warning: dropping {} (registry credentials): {}; \
             the env would land on the kernel command line",
            crate::config::DOCKER_AUTH_ENV,
            reason
        );
    }

    let args_refs: Vec<&str> = config.command_args.iter().map(|s| s.as_str()).collect();

    let result = match config.runtime_mode.as_str() {
        "next" => LibkrunRuntime::configure_and_start_vm_next(
            &config.rootfs_path,
            config.cpus,
            config.memory_mb,
            &config.command,
            &args_refs,
            config.workdir.as_deref(),
            &env,
            &config.network_scope,
            &config.port_mappings,
            &config.mounts,
            &config.dns,
            config.gvproxy_socket.as_deref(),
            config.user.as_deref(),
            config.home.as_deref(),
            config.console.as_ref(),
            &config.extra_mounts,
            config.vsock_socket.as_deref(),
            config.vsock_port,
            config.exec_agent.as_deref(),
            &config.rootfs_source,
            &config.disk_mounts,
            config.disk_boot.as_ref(),
            config.workload_ran_file.as_deref(),
            config.network_enabled,
        ),
        _ => LibkrunRuntime::configure_and_start_vm(
            &config.rootfs_path,
            config.cpus,
            config.memory_mb,
            &config.command,
            &args_refs,
            config.workdir.as_deref(),
            &env,
            &config.network_scope,
            &config.port_mappings,
            &config.mounts,
            &config.dns,
            config.gvproxy_socket.as_deref(),
            &config.disk_mounts,
        ),
    };

    if let Err(e) = result {
        eprintln!("internal-boot-vm: configure_and_start_vm failed: {}", e);
    }
    std::process::exit(1);
}

/// Host directories behind the virtiofs shares, for the VM-boot confinement
/// profile. `mounts` holds `(tag, host_path, read_only)`: allowing the tag instead of the
/// path left every user share outside the profile, so the virtiofs server
/// could not open it (`failed to create worker: Operation not permitted`).
#[cfg(any(target_os = "macos", test))]
fn virtiofs_host_paths(
    mounts: &[(String, String, bool)],
) -> impl Iterator<Item = (String, bool)> + '_ {
    mounts
        .iter()
        .map(|(_tag, host_path, read_only)| (host_path.clone(), *read_only))
}

/// `LD_LIBRARY_PATH` for the Linux VM-boot child: libkrun `dlopen`s
/// `libkrunfw.so.5` by bare name, and the installers put it in
/// `$NANOSB_HOME/libs` (default `~/.nanosandbox/libs`), outside ld.so's
/// default path. Those dirs come first, then any existing value.
/// The boot child's `LD_LIBRARY_PATH`: `<NANOSB_RUNTIME_DIR>/libs` first for
/// an installation with its own files (`runtime_config::RUNTIME_DIR_ENV`),
/// else [`firmware_ld_library_path`]; any existing value follows.
#[cfg(target_os = "linux")]
fn boot_ld_library_path() -> String {
    let existing = std::env::var("LD_LIBRARY_PATH").ok();
    match crate::config::runtime_dir() {
        Some(dir) => runtime_ld_library_path(&dir, existing.as_deref()),
        // The state root (`NANOSB_HOME`, else `~/.nanosandbox`) comes from
        // the platform crate, like every other state path.
        None => firmware_ld_library_path(
            Some(&*nanosb_platform::sys::nanosb_home().to_string_lossy()),
            std::env::var("HOME").ok().as_deref(),
            existing.as_deref(),
        ),
    }
}

/// `<runtime dir>/libs`, then any existing value.
#[cfg(any(target_os = "linux", test))]
fn runtime_ld_library_path(runtime_dir: &Path, existing: Option<&str>) -> String {
    let libs = runtime_dir.join("libs").to_string_lossy().into_owned();
    match existing.filter(|e| !e.is_empty()) {
        Some(e) => format!("{libs}:{e}"),
        None => libs,
    }
}

#[cfg(any(target_os = "linux", test))]
fn firmware_ld_library_path(
    nanosb_home: Option<&str>,
    home: Option<&str>,
    existing: Option<&str>,
) -> String {
    let mut dirs: Vec<String> = Vec::new();
    if let Some(base) = nanosb_home.filter(|b| !b.is_empty()) {
        dirs.push(format!("{base}/libs"));
    }
    if let Some(home) = home.filter(|h| !h.is_empty()) {
        let default = format!("{home}/.nanosandbox/libs");
        if !dirs.contains(&default) {
            dirs.push(default);
        }
    }
    if let Some(existing) = existing.filter(|e| !e.is_empty()) {
        dirs.push(existing.to_string());
    }
    dirs.join(":")
}

/// Shell-style exit code from a raw `waitpid` status: the exit code for a
/// normal exit, `128 + signal` for a signal death.
fn decode_wait_status(status: libc::c_int) -> i32 {
    if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else {
        libc::WEXITSTATUS(status)
    }
}

/// Make `libkrunfw.5.dylib` available to libkrun's internal
/// `dlopen("libkrunfw.5.dylib")` (bare name).
///
/// A bare name is only looked up in the process's CWD, the Cryptexes folder
/// and `/usr/lib`, and a binary signed with the hardened runtime (the desktop
/// app's helper) may not load from the CWD at all ("relative path not allowed
/// in hardened program"). So the firmware is loaded here by its full path:
/// dyld then answers the bare name with the loaded image, whose install name
/// is the bare name.
///
/// The `chdir` stays for a firmware with another install name under a binary
/// without the hardened runtime. It is safe because this runs in the VM's own
/// process.
#[cfg(target_os = "macos")]
fn preload_libkrunfw() {
    // Shared with `firmware::search_dirs` so the Docker netfilter marker check
    // looks at the same directories, in the same order.
    if let Some(dir) = crate::firmware::macos_firmware_dir() {
        if let Err(e) = load_firmware(&dir.join(crate::firmware::MACOS_FIRMWARE)) {
            // Captured by the parent into the sandbox's log.
            eprintln!("internal-boot-vm: cannot load the firmware: {e}");
        }
        if let Ok(cdir) = std::ffi::CString::new(dir.as_os_str().as_encoded_bytes()) {
            unsafe { libc::chdir(cdir.as_ptr()) };
        }
    }
}

/// Whether this executable can load the firmware a VM needs, the way its VM
/// process does: [`preload_libkrunfw`], then libkrun's own bare-name `dlopen`.
/// It depends on how the executable is signed (hardened runtime, library
/// validation), so only the executable itself can tell. Run as
/// `nanosb-runtime internal-check-firmware` by the desktop app's startup
/// checks, its installer script and the release job. Boots nothing; changes
/// the process's CWD.
#[cfg(target_os = "macos")]
pub fn check_firmware_loads() -> std::result::Result<(), String> {
    if crate::firmware::macos_firmware_dir().is_none() {
        return Err(format!("{} not found", crate::firmware::MACOS_FIRMWARE));
    }
    preload_libkrunfw();
    load_firmware(Path::new(crate::firmware::MACOS_FIRMWARE))
}

/// Load the firmware library at `path` for the rest of the process (the
/// handle is never closed).
#[cfg(target_os = "macos")]
fn load_firmware(path: &Path) -> std::result::Result<(), String> {
    let cpath = std::ffi::CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|e| format!("{}: {e}", path.display()))?;
    let handle = unsafe { libc::dlopen(cpath.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
    if !handle.is_null() {
        return Ok(());
    }
    let err = unsafe { libc::dlerror() };
    Err(if err.is_null() {
        format!("{}: dlopen failed", path.display())
    } else {
        unsafe { std::ffi::CStr::from_ptr(err) }
            .to_string_lossy()
            .into_owned()
    })
}

#[cfg(not(target_os = "macos"))]
fn preload_libkrunfw() {
    // On Linux, dlopen search paths work normally.
}

/// Ensure the binary at `exe_path` has the `com.apple.security.hypervisor`
/// entitlement in its code signature. This is required for `hv_vm_create()`.
///
/// The binary may have lost its entitlement if cargo rebuilt it after the
/// initial `codesign-and-run.sh` signing. Re-signing here (which is safe
/// even while the binary is running) guarantees the NEXT process that
/// executes this binary will have the entitlement.
#[cfg(target_os = "macos")]
fn ensure_hypervisor_entitlement(exe_path: &Path) -> std::result::Result<(), String> {
    // Fast path: check if the binary already has the hypervisor entitlement.
    // This avoids the expensive (and race-prone) codesign operation when
    // the binary is already correctly signed.
    if has_hypervisor_entitlement(exe_path) {
        return Ok(());
    }

    const ENTITLEMENTS_XML: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.hypervisor</key>
    <true/>
</dict>
</plist>"#;

    // Write entitlements to a per-PID temp file to avoid races between
    // concurrent sandbox launches.
    let ent_path =
        std::env::temp_dir().join(format!("nanosb-entitlements-{}.plist", std::process::id()));
    std::fs::write(&ent_path, ENTITLEMENTS_XML)
        .map_err(|e| format!("Failed to write entitlements file: {}", e))?;

    // Retry once on failure (concurrent codesign on same binary can race)
    for attempt in 0..2u32 {
        let output = std::process::Command::new("codesign")
            .args(["--force", "--sign", "-", "--entitlements"])
            .arg(&ent_path)
            .arg(exe_path)
            .output()
            .map_err(|e| format!("codesign failed to execute: {}", e))?;

        if output.status.success() {
            let _ = std::fs::remove_file(&ent_path);
            return Ok(());
        }

        if attempt == 0 {
            // Brief pause before retry
            std::thread::sleep(std::time::Duration::from_millis(200));
            continue;
        }

        let _ = std::fs::remove_file(&ent_path);
        return Err(format!(
            "codesign failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        ));
    }

    Ok(())
}

/// Check whether the binary already has the hypervisor entitlement.
#[cfg(target_os = "macos")]
fn has_hypervisor_entitlement(exe_path: &Path) -> bool {
    let output = std::process::Command::new("codesign")
        .args(["-d", "--entitlements", "-", "--xml"])
        .arg(exe_path)
        .output();

    match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            stdout.contains("com.apple.security.hypervisor")
        }
        _ => false,
    }
}

/// State tracked per sandbox for the libkrun backend
/// Clone `src` to `dst`, preferring an APFS copy-on-write clone (instant, no
/// extra disk) and falling back to a recursive copy.
fn clone_rootfs(src: &std::path::Path, dst: &std::path::Path) -> std::result::Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::ffi::OsStrExt;
        let c_src = std::ffi::CString::new(src.as_os_str().as_bytes())
            .map_err(|_| "src path contains NUL".to_string())?;
        let c_dst = std::ffi::CString::new(dst.as_os_str().as_bytes())
            .map_err(|_| "dst path contains NUL".to_string())?;
        if unsafe { libc::clonefile(c_src.as_ptr(), c_dst.as_ptr(), 0) } == 0 {
            return Ok(());
        }
    }
    // Carries the guest's ownership xattrs, which `fs::copy` drops on Linux.
    crate::image::copy_dir_recursive(src, dst).map_err(|e| e.to_string())
}

/// Boot-time configuration carried from the sandbox state into the VM
/// subprocess (serialized into [`BootVmRequest`]).
#[derive(Clone)]
struct BootConfig {
    /// Rootfs source: "oci", "local_dir", or "disk_image".
    rootfs_source: String,
    /// Whether the root disk is exposed read-only.
    rootfs_read_only: bool,
    /// Disk-image mounts (block_id, host_path, format, read_only).
    disk_mounts: Vec<(String, String, String, bool)>,
    /// Pre-boot rootfs patches applied host-side before boot.
    patches: Vec<RootfsPatchConfig>,
    /// Named scripts materialized at `/.nanosb/scripts/<name>` before boot.
    scripts: HashMap<String, String>,
    /// Full mount specs for guest env serialization (NANOSB_MOUNTS).
    mount_specs: Vec<Mount>,
    /// Guest hostname override.
    hostname: Option<String>,
    /// Guest security profile (`default`/`restricted`).
    security_profile: String,
    /// Stat virtualization mode (`strict`/`relaxed`/`off`).
    stat_virtualization: Option<String>,
    /// VM-level rlimits passed to the guest init (`RESOURCE=soft:hard`).
    rlimits: Vec<String>,
    /// Docker-in-VM configuration (Epic 7 D5); None means disabled.
    docker: Option<DockerConfig>,
    /// Disk mode (WIN-31); None for a directory or user disk-image root.
    disk: Option<DiskMode>,
    /// See [`folder_ran_sign`].
    ran_sign: Option<PathBuf>,
    /// [`SandboxConfig::hears_boot`].
    hears_boot: bool,
    /// Where single files are staged on every boot (`file_mounts`).
    files_dir: PathBuf,
}

struct SandboxState {
    /// `network.enabled` (false: no virtio-net and no TSI).
    network_enabled: bool,
    /// Path to the rootfs directory (derived from bundle_path/rootfs)
    rootfs_path: PathBuf,
    /// Number of vCPUs
    cpus: u32,
    /// Memory in MiB
    memory_mb: u32,
    /// DNS servers
    dns: Vec<String>,
    /// Network scope for TSI
    network_scope: NetworkScope,
    /// Port mappings (host, guest, protocol)
    port_mappings: Vec<(u16, u16, String)>,
    /// Mounts to add as virtiofs
    mounts: Vec<(String, String, bool)>,
    /// Custom DNS zone entries (name -> IP) for gvproxy
    dns_zones: HashMap<String, String>,
    /// gvproxy instance for virtio-net networking (None = TSI fallback)
    gvproxy: Option<GvproxyInstance>,
    /// PID of the forked child running the persistent VM
    vm_pid: Option<i32>,
    /// PID 1 command override (set by sandbox layer via config.command).
    command: Option<String>,
    /// PID 1 command arguments.
    command_args: Vec<String>,
    /// User environment variables passed into the guest.
    env: HashMap<String, String>,
    /// User to run the PID 1 command as (`UID`, `UID:GID`, or username).
    user: Option<String>,
    /// Home directory (`HOME`) for the guest command.
    home: Option<String>,
    /// Working directory for the guest PID-1 workload (container `process.cwd`).
    workdir: Option<String>,
    /// Host unix socket bridged to a guest vsock port (exec channel).
    vsock_socket: Option<String>,
    /// Guest vsock port for the exec channel.
    vsock_port: Option<u32>,
    /// Guest path to the exec agent run alongside the PID-1 workload.
    exec_agent: Option<String>,
    /// Epic 5 boot-time configuration (rootfs source, disk mounts, patches,
    /// scripts, guest env metadata).
    boot: BootConfig,
    /// VM subprocess exit code (set when the VM exits).
    exit_code: Arc<Mutex<Option<i32>>>,
    /// The VM was killed: a stop does not wait for its guest.
    killed: bool,
    /// Host path of the next-mode boot env file, removed once the VM stops.
    boot_env_file: Option<PathBuf>,
    /// What staging the single files wants the user to know.
    boot_notices: Vec<String>,
    /// With what line the last start's agent ends its boot.
    boot_end: Option<String>,
}

impl SandboxState {
    /// The sandbox's variables, and the agent's line for the end of the boot.
    fn boot_env(&self) -> HashMap<String, String> {
        let mut env = self.env.clone();
        // (It is ours to say.)
        env.remove(runtime_config::BOOT_END_ENV);
        let mark = self.boot_end.clone();
        env.extend(mark.map(|m| (runtime_config::BOOT_END_ENV.to_string(), m)));
        env
    }
}

/// Direct libkrun FFI runtime for macOS and Linux
///
/// This backend calls libkrun's C API directly. Networking uses gvproxy
/// (virtio-net) when available for full outbound connectivity, with automatic
/// fallback to TSI. On Linux it uses KVM directly.
///
/// Rootfs preparation is handled externally by the Sandbox orchestrator using
/// the pure-Rust `ImageManager`, eliminating the buildah dependency entirely.
pub struct LibkrunRuntime {
    /// Tracked sandboxes by ID (behind Mutex for interior mutability,
    /// so VmDriver can call create/destroy with &self)
    sandboxes: std::sync::Mutex<HashMap<String, SandboxState>>,
}

impl LibkrunRuntime {
    /// Create a new libkrun runtime instance
    ///
    /// Fails naturally if libkrun is not loadable (dlopen will fail in ffi layer).
    /// Pre-flight validation (install hints, doctor commands) belongs in the CLI.
    pub async fn new() -> Result<Self> {
        // Set libkrun log level to Info
        if let Err(e) = ffi::set_log_level(3) {
            warn!("Failed to set libkrun log level: {}", e);
        }

        Ok(Self {
            sandboxes: std::sync::Mutex::new(HashMap::new()),
        })
    }

    /// Acquire the sandboxes lock, recovering from poison if needed.
    ///
    /// If a thread panicked while holding the lock, we still access the
    /// inner data rather than permanently breaking the entire runtime.
    fn lock_sandboxes(&self) -> MutexGuard<'_, HashMap<String, SandboxState>> {
        self.sandboxes.lock().unwrap_or_else(|e| {
            warn!("Sandboxes mutex was poisoned, recovering: {}", e);
            e.into_inner()
        })
    }

    /// Configure a libkrun VM context and start it.
    /// This function is called in the forked child process.
    /// On success, krun_start_enter takes over and never returns.
    ///
    /// **Important**: Call `ffi::init_log()` BEFORE this function in the child
    /// process to enable libkrun's internal debug logging. This provides
    /// detailed error messages when `krun_start_enter` returns -EINVAL.
    #[allow(clippy::too_many_arguments)]
    fn configure_and_start_vm(
        rootfs_path: &str,
        cpus: u32,
        memory_mb: u32,
        command: &str,
        args: &[&str],
        workdir: Option<&str>,
        env: &HashMap<String, String>,
        _network_scope: &NetworkScope,
        port_mappings: &[(u16, u16, String)],
        mounts: &[(String, String, bool)],
        dns: &[String],
        gvproxy_socket: Option<&str>,
        disk_mounts: &[(String, String, String, bool)],
    ) -> std::result::Result<(), String> {
        // Create VM context
        let ctx = ffi::create_ctx()?;

        // Configure VM resources — clamp vCPUs to hypervisor max (kernel CONFIG_NR_CPUS).
        // libkrunfw defaults to CONFIG_NR_CPUS=8; query at runtime for the actual limit.
        let max_vcpus = ffi::get_max_vcpus().unwrap_or(8);
        let vcpus = cpus.min(max_vcpus).max(1) as u8;
        ffi::set_vm_config(ctx, vcpus, memory_mb)?;

        ffi::set_root(ctx, rootfs_path)?;

        // Configure networking — use modern add_net_unixgram API (replaces deprecated set_gvproxy_path).
        if let Some(socket_path) = gvproxy_socket {
            ffi::add_net_unixgram(
                ctx,
                socket_path,
                &ffi::GVPROXY_GUEST_MAC,
                ffi::COMPAT_NET_FEATURES,
                ffi::NET_FLAG_VFKIT,
            )?;
            #[cfg(unix)]
            attach_net_audit(ctx);
        }
        // When no net device is added, libkrun uses TSI networking (fallback).

        // Set port mappings for TSI (as "host:guest" strings — TSI is TCP-only).
        // Only needed when gvproxy is NOT active, since gvproxy handles its own
        // port forwarding via the HTTP control API (expose_port).
        if gvproxy_socket.is_none() && !port_mappings.is_empty() {
            let mapping_strings: Vec<String> = port_mappings
                .iter()
                .map(|(hp, gp, _proto)| format!("{}:{}", hp, gp))
                .collect();
            ffi::set_port_map(ctx, Some(&mapping_strings))?;
        }

        // Add virtiofs mounts
        for (tag, path, read_only) in mounts {
            ffi::add_virtiofs(ctx, tag, path, *read_only)?;
        }

        // Add disk-image mounts as block devices
        for (block_id, path, format, read_only) in disk_mounts {
            ffi::add_disk(ctx, block_id, path, format, *read_only)?;
        }

        // Set working directory
        if let Some(wd) = workdir {
            ffi::set_workdir(ctx, wd)?;
        }

        // Build environment variables
        let mut env_vars: Vec<String> = env.iter().map(|(k, v)| format!("{}={}", k, v)).collect();

        // Add DNS configuration via environment if specified
        if !dns.is_empty() && !env.contains_key("NANOSANDBOX_DNS") {
            env_vars.push(format!("NANOSANDBOX_DNS={}", dns.join(",")));
        }

        // Always set basic env vars
        if !env.contains_key("PATH") {
            env_vars.push(
                "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
            );
        }
        if !env.contains_key("HOME") {
            env_vars.push("HOME=/root".to_string());
        }
        if !env.contains_key("TERM") {
            env_vars.push("TERM=xterm-256color".to_string());
        }
        env_vars.extend(GUEST_SYSCTLS.iter().map(|s| s.to_string()));

        // Build the exec command.
        // IMPORTANT: Do NOT include exec_path as argv[0]. libkrun stores exec_path
        // separately as KRUN_INIT in the kernel cmdline, and init.c overrides
        // exec_argv[0] with KRUN_INIT. Any argv we pass here becomes argv[1..] in
        // the final execvp() call. Including exec_path as argv[0] would cause it
        // to appear as an extra argument (e.g., /bin/sh trying to read itself as
        // a script file).
        let exec_argv: Vec<String> = args.iter().map(|a| printable_cmdline(a)).collect();
        let exec_argv_refs: Vec<&str> = exec_argv.iter().map(|s| s.as_str()).collect();
        let command = printable_cmdline(command);
        let env_vars: Vec<String> = env_vars.iter().map(|e| printable_cmdline(e)).collect();

        // Set exec with explicit environment (don't inherit host env)
        ffi::set_exec(ctx, &command, &exec_argv_refs, Some(&env_vars))?;

        // Remove config.json to prevent libkrun from reading stale commands.
        {
            let bundle_dir = std::path::Path::new(rootfs_path).parent();
            if let Some(dir) = bundle_dir {
                let config_path = dir.join("config.json");
                if config_path.exists() {
                    let _ = std::fs::remove_file(&config_path);
                }
            }
        }

        // Start the VM -- this never returns on success.
        // libkrun's internal logs (enabled via init_log in the caller) will
        // print the reason for any -EINVAL failure to stderr.
        ffi::start_enter(ctx)
    }

    /// Next-mode VM configuration: console I/O, extra virtiofs mounts, vanilla entrypoint.
    ///
    /// This is the zero-image-customization path. It:
    /// 1. Disables the implicit console (so we can wire our own)
    /// 2. Adds a virtio-console with the provided host fds
    /// 3. Registers extra virtiofs mounts (guest-side mounting via init patch)
    /// 4. Sets the exec command from the image entrypoint (no wrapper)
    /// 5. Starts the VM (never returns on success)
    #[allow(clippy::too_many_arguments)]
    fn configure_and_start_vm_next(
        rootfs_path: &str,
        cpus: u32,
        memory_mb: u32,
        command: &str,
        args: &[&str],
        workdir: Option<&str>,
        env: &HashMap<String, String>,
        _network_scope: &NetworkScope,
        port_mappings: &[(u16, u16, String)],
        mounts: &[(String, String, bool)],
        dns: &[String],
        gvproxy_socket: Option<&str>,
        user: Option<&str>,
        home: Option<&str>,
        console: Option<&ConsoleSpec>,
        extra_mounts: &[ExtraMount],
        vsock_socket: Option<&str>,
        vsock_port: Option<u32>,
        exec_agent: Option<&str>,
        rootfs_source: &str,
        disk_mounts: &[(String, String, String, bool)],
        disk: Option<&DiskBootRequest>,
        workload_ran_file: Option<&str>,
        network_enabled: bool,
    ) -> std::result::Result<(), String> {
        // Create VM context
        let ctx = ffi::create_ctx()?;
        // Every virtiofs share added below takes a copy (design §6.5).
        #[cfg(unix)]
        attach_fs_audit(ctx);

        // Configure VM resources
        let max_vcpus = ffi::get_max_vcpus().unwrap_or(8);
        let vcpus = cpus.min(max_vcpus).max(1) as u8;
        ffi::set_vm_config(ctx, vcpus, memory_mb)?;

        // Set rootfs: OCI/local-dir rootfs is shared via virtiofs; a
        // disk-image rootfs is attached as a block device. In disk mode the
        // virtio-fs root is the boot dir (so the init reports the exit code
        // through it) and the base and writable disks go first, found in the
        // guest by their serials.
        if let Some(d) = disk {
            ffi::set_root(ctx, rootfs_path)?;
            let base = super::disk_boot::BASE_BLOCK_ID;
            ffi::add_disk(ctx, base, &d.base, &d.base_format, true)?;
            ffi::add_disk(ctx, super::disk_boot::RW_BLOCK_ID, &d.rw, "raw", false)?;
        } else {
            ffi::set_root(ctx, rootfs_path)?;
        }
        if let Some(path) = workload_ran_file {
            ffi::set_workload_ran_file(ctx, path)?;
        }

        // Configure networking
        if let Some(socket_path) = gvproxy_socket {
            ffi::add_net_unixgram(
                ctx,
                socket_path,
                &ffi::GVPROXY_GUEST_MAC,
                ffi::COMPAT_NET_FEATURES,
                ffi::NET_FLAG_VFKIT,
            )?;
            #[cfg(unix)]
            attach_net_audit(ctx);
        }
        if gvproxy_socket.is_none() && !port_mappings.is_empty() {
            let mapping_strings: Vec<String> = port_mappings
                .iter()
                .map(|(hp, gp, _proto)| format!("{}:{}", hp, gp))
                .collect();
            ffi::set_port_map(ctx, Some(&mapping_strings))?;
        }

        // Add standard virtiofs mounts (host-side registration)
        for (tag, path, read_only) in mounts {
            ffi::add_virtiofs(ctx, tag, path, *read_only)?;
        }

        // Add extra virtiofs mounts (next mode: tag-based, guest-side mounting via init patch)
        for em in extra_mounts {
            // Register the tag with the host path so libkrun shares the correct
            // host directory. The init patch mounts it at `em.target` inside the guest.
            ffi::add_virtiofs(ctx, &em.tag, &em.host_path, em.readonly)?;
        }

        // Add disk-image mounts as block devices
        for (block_id, path, format, read_only) in disk_mounts {
            ffi::add_disk(ctx, block_id, path, format, *read_only)?;
        }

        // Networking off: no virtio-net, and no TSI. Without this libkrun's
        // implicit vsock device would proxy the guest's sockets through the
        // host (activity-monitoring design §6.6). The exec and audit-relay
        // ports below add an explicit vsock device without TSI features.
        if !network_enabled {
            ffi::disable_implicit_vsock(ctx).map_err(|e| format!("disable TSI: {e}"))?;
        }

        // Dedicated host↔guest exec channel: bridge a host unix socket to a
        // guest vsock port. Independent of the network stack (works with
        // networking disabled), matching the microsandbox/Modal model.
        // vsock must be enabled (`krun_add_vsock`) before adding a port, else
        // `krun_add_vsock_port` returns ENODEV.
        if let (Some(sock), Some(port)) = (vsock_socket, vsock_port) {
            let _ = std::fs::remove_file(sock);
            // Enable the vsock device. This libkrun build (v1.19.5) defaults
            // vsock to Implicit (already enabled), so `add_vsock` may return
            // EEXIST (-17) — that is benign, not a failure. Then register the
            // port with `listen=true`: libkrun listens on the host socket and
            // the guest dials out to CID 2.
            match ffi::add_vsock(ctx, 0) {
                Ok(()) => {}
                Err(e) if e.contains("-17") || e.contains("EEXIST") => {}
                Err(e) => return Err(format!("add_vsock: {}", e)),
            }
            ffi::add_vsock_port2(ctx, port, sock, true)
                .map_err(|e| format!("add_vsock_port2: {e}"))?;
        }

        // Guest audit relay (activity monitoring, design §6.7): it dials
        // vsock AUDIT_RELAY_PORT (`listen=false`: libkrun connects that to the
        // supervisor's socket). Init starts it as root before the workload.
        let relay_agent = relay_agent(disk.is_some(), exec_agent, extra_mounts);
        let monitor_socket = std::env::var(crate::MONITOR_SOCKET_ENV).ok();
        if monitor_socket.is_some() && relay_agent.is_none() {
            // The `proc` layer is on: never boot a workload it cannot see.
            return Err(
                "monitoring layer 'proc' is on but cannot run: the guest agent that \
                        runs the kernel-sensor relay is not shared into this VM"
                    .to_string(),
            );
        }
        let relay = match (monitor_socket, relay_agent) {
            (Some(sock), Some(agent)) => {
                match ffi::add_vsock(ctx, 0) {
                    Ok(()) => {}
                    Err(e) if e.contains("-17") || e.contains("EEXIST") => {}
                    Err(e) => return Err(format!("add_vsock: {}", e)),
                }
                ffi::add_vsock_port2(ctx, crate::AUDIT_RELAY_PORT, &sock, false)
                    .map_err(|e| format!("add_vsock_port2 (audit relay): {e}"))?;
                Some(format!(
                    "KRUN_MONITOR={}:{}",
                    agent,
                    crate::AUDIT_RELAY_PORT
                ))
            }
            _ => None,
        };

        // Set working directory (disk mode: `exec-agent boot --workdir`)
        if let (Some(wd), None) = (workdir, disk) {
            ffi::set_workdir(ctx, wd)?;
        }

        // The x86 kernel command line is capped at 2048 bytes and libkrun
        // exports every `KEY=VALUE` token on it as init's environment. A
        // Kubernetes container's env vars plus NANOSB_MOUNTS overflow that cap
        // (the kernel panics parsing the cmdline), so the workload environment
        // is written to the agent share and loaded by the init blob. Only the
        // compact bootstrap variables below stay on the command line.
        // Disk mode: the env file lives in the boot dir.
        let env_file_at: Option<(String, PathBuf)> = match disk {
            Some(_) => Some((
                DISK_ENV_FILE.to_string(),
                Path::new(rootfs_path).join(DISK_ENV_FILE.trim_start_matches('/')),
            )),
            None => extra_mounts
                .iter()
                .find(|m| m.tag == "agent")
                .zip(boot_env_file_host_path(extra_mounts))
                .map(|(agent_mount, host_path)| (format!("{}/env", agent_mount.target), host_path)),
        };
        // The `agent` share is the runtime's own (the boot env file; init, as
        // root, removes it): root's in the guest, so a workload cannot add or
        // replace anything in it, even with the host user's uid (an entry of a
        // share other than the root keeps the host owner where no owner is
        // recorded). Private too, unless the agent program is in it (a sandbox
        // of an earlier version), which a sandbox with a `user` runs as that
        // user.
        if let Some(agent) = extra_mounts
            .iter()
            .find(|m| m.tag == "agent" && !m.readonly)
        {
            let share = Path::new(&agent.host_path);
            let mode = guest_owner::agent_share_mode(extra_mounts);
            set_guest_owner(share, "0", Some("0"), mode)?;
            // On every boot: a workload with the host's uid could otherwise
            // take its mode away for good.
            let bin = share.join("exec-agent");
            if std::fs::symlink_metadata(&bin).is_ok_and(|m| m.is_file()) {
                set_guest_owner(&bin, "0", Some("0"), 0o755)?;
            }
        }
        let env_file = env_file_at
            .map(|(guest_path, host_path)| {
                let mut file_env: std::collections::BTreeMap<String, String> =
                    env.iter().map(|(k, v)| (k.clone(), v.clone())).collect();
                if !dns.is_empty() {
                    file_env
                        .entry("NANOSANDBOX_DNS".to_string())
                        .or_insert_with(|| dns.join(","));
                }
                file_env.entry("PATH".to_string()).or_insert_with(|| {
                    "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string()
                });
                file_env
                    .entry("HOME".to_string())
                    .or_insert_with(|| "/root".to_string());
                file_env
                    .entry("TERM".to_string())
                    .or_insert_with(|| "xterm-256color".to_string());

                let mut encoded = Vec::new();
                for (key, value) in &file_env {
                    encoded.extend_from_slice(key.as_bytes());
                    encoded.push(b'=');
                    encoded.extend_from_slice(value.as_bytes());
                    encoded.push(0);
                }
                write_private_env_file(&host_path, &encoded)
                    .map_err(|e| format!("failed to write {}: {}", host_path.display(), e))?;
                // Secrets: root's and private in the guest until init removes it.
                set_guest_owner(&host_path, "0", Some("0"), 0o600)?;
                Ok::<String, String>(guest_path)
            })
            .transpose()?;

        // Build environment variables
        let mut env_vars: Vec<String> = Vec::new();
        if let Some(ref path) = env_file {
            env_vars.push(format!("NANOSB_ENV_FILE={}", path));
            // In disk mode the init's workload is `exec-agent boot`, which
            // needs every variable (it scrubs the internal ones itself).
            if disk.is_none() {
                env_vars.extend(workload_scrub_env(env));
            }
        } else {
            env_vars.extend(env.iter().map(|(k, v)| format!("{}={}", k, v)));
            if !dns.is_empty() && !env.contains_key("NANOSANDBOX_DNS") {
                env_vars.push(format!("NANOSANDBOX_DNS={}", dns.join(",")));
            }
            if !env.contains_key("PATH") {
                env_vars.push(
                    "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin".to_string(),
                );
            }
            if !env.contains_key("HOME") {
                env_vars.push("HOME=/root".to_string());
            }
            if !env.contains_key("TERM") {
                env_vars.push("TERM=xterm-256color".to_string());
            }
        }

        // Next-mode env vars for the patched init (see runtime/scripts/patches/README.md)
        env_vars.push("KRUN_NEXT_MODE=1".to_string());
        if relay.is_some() {
            env_vars.extend(monitor_cgroups_env(env));
        }
        env_vars.extend(relay);
        env_vars.extend(GUEST_SYSCTLS.iter().map(|s| s.to_string()));

        // Resident exec agent: the guest init backgrounds this binary so it
        // serves the host vsock exec channel *alongside* the PID-1 workload.
        // In disk mode `exec-agent boot` serves it itself, in the new root.
        if let (Some(agent), Some(port), None) = (exec_agent, vsock_port, disk) {
            env_vars.push(format!("KRUN_EXEC_AGENT={}:{}", agent, port));
        }

        // Serialize extra mounts for the init patch (disk mode: they are in
        // `NANOSB_MOUNTS`, mounted in the new root).
        if !extra_mounts.is_empty() && disk.is_none() {
            let mounts_json: Vec<serde_json::Value> = extra_mounts
                .iter()
                .map(|em| {
                    serde_json::json!({
                        "tag": em.tag,
                        "target": em.target,
                        "readonly": em.readonly,
                    })
                })
                .collect();
            env_vars.push(format!(
                "KRUN_EXTRA_MOUNTS={}",
                serde_json::to_string(&mounts_json).unwrap_or_default()
            ));
        }

        // Serialize network config for the init patch
        let dns_list: Vec<&str> = if !dns.is_empty() {
            dns.iter().map(|s| s.as_str()).collect()
        } else {
            crate::DEFAULT_DNS.to_vec()
        };
        let net_config = serde_json::json!({
            "ip": "192.168.127.2/24",
            "gateway": "192.168.127.1",
            "dns": dns_list,
        });
        env_vars.push(format!(
            "KRUN_NET_CONFIG={}",
            serde_json::to_string(&net_config).unwrap_or_default()
        ));

        // Guest privilege drop: the init blob reads `uid`/`gid` from the config
        // file named by `KRUN_CONFIG` and applies setgid/setuid before exec.
        // `KRUN_HOME` is applied by init so the dropped-privilege process finds
        // the agent config mounted under its home directory.
        // Disk mode: `exec-agent boot` resolves (and creates) the user and
        // the workdir in the merged root.
        let (user, workdir) = if disk.is_some() {
            (None, None)
        } else {
            (user, workdir)
        };
        if disk.is_none() {
            guest_owner::own_unowned_root(Path::new(rootfs_path), rootfs_source)?;
        }
        // The workload's ids, for the folders made for it below.
        let mut workload_owner: Option<guest_owner::Owner> = None;
        let mut workload_home: Option<String> = None;
        if let Some(user) = user {
            let (uid, gid, resolved_home) =
                resolve_guest_user(std::path::Path::new(rootfs_path), user, home)?;
            workload_owner = Some((uid.clone(), gid.clone()));
            let guest_config = "/.nanosb_user.json";
            let host_config = std::path::Path::new(rootfs_path).join(".nanosb_user.json");
            let doc = match gid {
                Some(ref g) => serde_json::json!({ "uid": uid, "gid": g }),
                None => serde_json::json!({ "uid": uid }),
            };
            // Root's and read-only from the start (init also chowns and
            // chmods it, but only once it runs).
            guest_owner::write_root_file(
                &host_config,
                serde_json::to_string(&doc).unwrap_or_default().as_bytes(),
                0o444,
            )?;
            env_vars.push(format!("KRUN_CONFIG={}", guest_config));

            let name_part = user.split(':').next().unwrap_or(user);
            if !name_part.is_empty() && !name_part.chars().all(|c| c.is_ascii_digit()) {
                env_vars.push(format!("USER={}", name_part));
                env_vars.push(format!("LOGNAME={}", name_part));
            }
            if let Some(h) = resolved_home {
                if !h.starts_with('/') {
                    return Err(format!(
                        "invalid home '{}': must be an absolute guest path",
                        h
                    ));
                }
                // Materialize the home directory inside the guest rootfs so the
                // dropped-privilege process (and its config mounts) has a target.
                guest_owner::make_guest_dir(
                    Path::new(rootfs_path),
                    &h,
                    Some(&h),
                    workload_owner.as_ref(),
                )?;
                env_vars.push(format!("KRUN_HOME={}", h));
                workload_home = Some(h);
            }
        }

        // Materialize the working directory inside the guest rootfs so the
        // init's chdir to it cannot fail. The default workdir is the guest
        // home (`/home/developer`), which pure images do not ship.
        if let Some(wd) = workdir {
            if wd.starts_with('/') {
                guest_owner::make_guest_dir(
                    Path::new(rootfs_path),
                    wd,
                    workload_home.as_deref(),
                    workload_owner.as_ref(),
                )?;
            }
        }
        // The folders init would make, as root, for mounts in the home: made
        // here as the workload's, so that it can write beside a mount
        // (`~/.config` for `~/.config/goose`).
        if let (None, Some(h)) = (disk, workload_home.as_deref()) {
            for m in extra_mounts {
                if Path::new(&m.target).starts_with(h) && Path::new(&m.host_path).is_dir() {
                    guest_owner::make_guest_dir(
                        Path::new(rootfs_path),
                        &m.target,
                        Some(h),
                        workload_owner.as_ref(),
                    )?;
                }
            }
        }

        // Set up console I/O (next mode)
        // Disable the implicit console first, then wire our own virtio-console.
        ffi::disable_implicit_console(ctx)?;

        if let Some(cons) = console {
            if cons.tty {
                // TTY mode: use multiport console with a TTY port.
                // This enables raw-mode TUI, SIGWINCH resize, etc.
                let console_id = ffi::add_virtio_console_multiport(ctx)?;
                ffi::add_console_port_tty(ctx, console_id, "krun-console", cons.stdin_fd)?;
                // In TTY mode, stdout/stderr go through the TTY port.
                // We still set up the default console for output as a fallback.
                ffi::add_virtio_console_default(ctx, -1, cons.stdout_fd, cons.stderr_fd)?;
            } else {
                // Raw fd mode: wire stdin/stdout/stderr directly.
                ffi::add_virtio_console_default(
                    ctx,
                    cons.stdin_fd,
                    cons.stdout_fd,
                    cons.stderr_fd,
                )?;
            }
        } else {
            // No console spec: use default console with inherited fds.
            ffi::add_virtio_console_default(ctx, 0, 1, 2)?;
        }

        // Build exec argv (vanilla entrypoint — no wrapper; disk mode: the
        // agent's boot mode, which execs the workload)
        let (command, args): (&str, Vec<&str>) = match disk {
            Some(d) => (
                d.argv
                    .first()
                    .map(String::as_str)
                    .unwrap_or(super::disk_boot::GUEST_AGENT),
                d.argv.iter().skip(1).map(String::as_str).collect(),
            ),
            None => (command, args.to_vec()),
        };
        let exec_argv: Vec<String> = args.iter().map(|a| printable_cmdline(a)).collect();
        let exec_argv_refs: Vec<&str> = exec_argv.iter().map(|s| s.as_str()).collect();
        let command = printable_cmdline(command);
        let env_vars: Vec<String> = env_vars.iter().map(|e| printable_cmdline(e)).collect();

        // Set exec with explicit environment
        ffi::set_exec(ctx, &command, &exec_argv_refs, Some(&env_vars))?;

        // Remove config.json to prevent libkrun from reading stale commands
        {
            let bundle_dir = std::path::Path::new(rootfs_path).parent();
            if let Some(dir) = bundle_dir {
                let config_path = dir.join("config.json");
                if config_path.exists() {
                    let _ = std::fs::remove_file(&config_path);
                }
            }
        }

        // Start the VM — never returns on success
        ffi::start_enter(ctx)
    }
}

// Public API backing the VmDriver trait
impl LibkrunRuntime {
    /// Dynamically forward a guest port to the same host port via gvproxy.
    pub fn guest_ip(&self, _id: &str) -> Option<String> {
        // On Linux/macOS, gvproxy forwards to localhost — no direct guest IP needed.
        None
    }

    pub fn is_vm_running(&self, id: &str) -> bool {
        // The VM runs in a child process (`internal-boot-vm`); check whether
        // its PID is still alive via kill(pid, 0). If vm_pid is None, the
        // sandbox hasn't reached spawn yet — treat as "still starting".
        let vm_pid = {
            let sandboxes = self.lock_sandboxes();
            match sandboxes.get(id) {
                Some(s) => s.vm_pid,
                None => return false,
            }
        };
        match vm_pid {
            None => true,
            Some(pid) => unsafe { libc::kill(pid, 0) == 0 },
        }
    }

    pub fn vm_pid(&self, id: &str) -> Option<i32> {
        self.lock_sandboxes().get(id).and_then(|s| s.vm_pid)
    }

    /// Whether the sandbox's workload ran, for a VM that has ended. The guest
    /// says so: on a disk root in `WORKLOAD_RAN_FILE`, on a folder root through
    /// libkrun ([`folder_ran_sign`]). Where a folder root gives no sign, only
    /// exit code 0 counts: any other may be the boot's own failure.
    pub fn workload_ran(&self, id: &str) -> bool {
        let sandboxes = self.lock_sandboxes();
        let Some(s) = sandboxes.get(id) else {
            return false;
        };
        let said = |sign: &Path| std::fs::metadata(sign).is_ok_and(|m| m.len() > 0);
        if s.boot.disk.is_some() {
            let sign = runtime_config::WORKLOAD_RAN_FILE.trim_start_matches('/');
            return said(&s.rootfs_path.join(sign));
        }
        let code = s.exit_code.lock().ok().and_then(|c| *c);
        code == Some(0) || s.boot.ran_sign.as_deref().is_some_and(said)
    }

    /// See [`super::VmDriver::boot_output`].
    pub fn boot_output(&self, id: &str) -> Option<super::BootOutput> {
        let sandboxes = self.lock_sandboxes();
        let s = sandboxes.get(id)?;
        let sign = runtime_config::WORKLOAD_RAN_FILE.trim_start_matches('/');
        Some(super::BootOutput {
            end_mark: s.boot_end.clone()?,
            ran_sign: s.rootfs_path.join(sign),
            kernel_log: None,
            kernel_log_from: 0,
        })
    }

    /// What the last boot's host side wants the user to know.
    pub fn boot_notices(&self, id: &str) -> Vec<String> {
        let sandboxes = self.lock_sandboxes();
        sandboxes
            .get(id)
            .map(|s| s.boot_notices.clone())
            .unwrap_or_default()
    }

    /// Whether `id` boots with its own disk or disk volumes.
    pub fn writes_to_disks(&self, id: &str) -> bool {
        self.lock_sandboxes().get(id).is_some_and(Self::on_disk)
    }

    fn on_disk(s: &SandboxState) -> bool {
        s.boot.disk.is_some() || !s.boot.disk_mounts.is_empty()
    }

    /// The VM of `id` was killed: [`Self::stop`] only cleans up.
    pub fn killed(&self, id: &str) {
        if let Some(s) = self.lock_sandboxes().get_mut(id) {
            s.killed = true;
        }
    }

    pub fn vm_exit_code(&self, id: &str) -> Option<i32> {
        let slot = self.lock_sandboxes().get(id).map(|s| s.exit_code.clone())?;
        slot.lock().ok().and_then(|v| *v)
    }

    pub fn expose_port(&self, id: &str, port: u16) -> std::result::Result<(), String> {
        self.expose_port_to(id, port, super::gvproxy::GUEST_IP)
    }

    /// Forward a guest port to the same host port via gvproxy, to an explicit
    /// remote host inside the guest network stack (default [`super::gvproxy::GUEST_IP`]).
    pub fn expose_port_to(
        &self,
        id: &str,
        port: u16,
        remote_host: &str,
    ) -> std::result::Result<(), String> {
        let sandboxes = self.lock_sandboxes();
        let state = sandboxes
            .get(id)
            .ok_or_else(|| "sandbox not found".to_string())?;
        let gvproxy = state
            .gvproxy
            .as_ref()
            .ok_or_else(|| "no gvproxy instance".to_string())?;
        gvproxy.expose_port_to(port, port, "tcp", remote_host)
    }

    /// Create a sandbox from a pre-prepared OCI bundle.
    ///
    /// The Sandbox orchestrator has already pulled the image and created the rootfs
    /// at `bundle_path/rootfs` using `ImageManager`. This method just stores the
    /// configuration for later use by `start()`.
    pub async fn create(
        &self,
        id: &str,
        config: &SandboxConfig,
        bundle_path: Option<&Path>,
    ) -> Result<()> {
        // Clean up any existing sandbox with this ID.
        // Extract the check result before any .await to avoid holding
        // MutexGuard (not Send) across an await point.
        let needs_cleanup = self.lock_sandboxes().contains_key(id);
        if needs_cleanup {
            self.destroy(id).await?;
        }

        // Disk mode (WIN-31): the root is the overlay of the sandbox's writable
        // disk over the image's ext4 base; the virtio-fs root is a small boot
        // dir with the exec agent, rebuilt on every boot.
        // (Or over an image of the user's.)
        let on_disk = |rf: &&RootfsConfig| rf.overlay || rf.is_users_image();
        let disk = match config.rootfs.as_ref().filter(on_disk) {
            Some(rf) => {
                rf.check_users_image().map_err(Error::InvalidConfig)?;
                if config.runtime_mode != RuntimeMode::Next {
                    return Err(Error::InvalidConfig(
                        "a disk-mode root needs the next runtime mode".into(),
                    ));
                }
                let base = PathBuf::from(rf.path.as_deref().ok_or_else(|| {
                    Error::InvalidConfig("disk-mode root without a base image".into())
                })?);
                if !base.is_file() {
                    return Err(Error::SandboxCreationFailed(format!(
                        "disk image not found: {}",
                        base.display()
                    )));
                }
                let bundle = bundle_path.ok_or_else(|| {
                    Error::InvalidConfig("a disk-mode root needs a bundle dir".into())
                })?;
                Some(DiskMode {
                    base,
                    base_format: rf.format.clone().unwrap_or_else(raw_format),
                    users_image: rf.is_users_image(),
                    disk_dir: config
                        .disk_dir
                        .clone()
                        .unwrap_or_else(|| bundle.to_path_buf()),
                    quota_mb: config.disk_quota_mb,
                    fresh: config.fresh_rootfs,
                    pids_max: config.max_pids,
                })
            }
            None => None,
        };

        let mut rootfs_path = match (&disk, bundle_path) {
            (Some(_), Some(bundle)) => {
                let boot_dir = bundle.join("boot");
                std::fs::create_dir_all(&boot_dir)?;
                boot_dir
            }
            _ => resolve_rootfs_path(config, bundle_path)?,
        };

        if !rootfs_path.exists() {
            return Err(Error::SandboxCreationFailed(format!(
                "rootfs not found at {}",
                rootfs_path.display()
            )));
        }

        if config.fresh_rootfs && rootfs_path.is_dir() && disk.is_none() {
            let boot_rootfs = bundle_path
                .map(|b| b.join(format!("rootfs.boot-{}", std::process::id())))
                .unwrap_or_else(|| {
                    rootfs_path
                        .parent()
                        .unwrap_or(std::path::Path::new("."))
                        .join(format!("rootfs.boot-{}", std::process::id()))
                });
            let _ = std::fs::remove_dir_all(&boot_rootfs);
            clone_rootfs(&rootfs_path, &boot_rootfs).map_err(|e| {
                Error::SandboxCreationFailed(format!("failed to clone rootfs: {}", e))
            })?;
            rootfs_path = boot_rootfs;
        }

        // Collect mount info (canonicalize paths to prevent symlink escape / path traversal).
        // Disk-image mounts are registered as block devices; everything else is virtiofs.
        let mut mounts: Vec<(String, String, bool)> = Vec::new();
        let mut disk_mounts: Vec<(String, String, String, bool)> = Vec::new();
        for m in &config.mounts {
            if let Some(format) = m.disk_image.as_deref() {
                let canonical = m.host_path.canonicalize().map_err(|e| {
                    Error::SandboxCreationFailed(format!(
                        "Mount path cannot be resolved: {}: {}",
                        m.host_path.display(),
                        e
                    ))
                })?;
                disk_mounts.push((
                    format!("disk{}", disk_mounts.len()),
                    canonical.to_string_lossy().to_string(),
                    format.to_string(),
                    m.readonly,
                ));
            } else if m.mount_type == MountType::VirtioFs || m.mount_type == MountType::Bind {
                let tag = format!("mount{}", mounts.len());
                let canonical = m.host_path.canonicalize().map_err(|e| {
                    Error::SandboxCreationFailed(format!(
                        "Mount path cannot be resolved: {}: {}",
                        m.host_path.display(),
                        e
                    ))
                })?;
                mounts.push((tag, canonical.to_string_lossy().to_string(), m.readonly));
            }
        }

        // Collect port mappings (preserving protocol for gvproxy forwarding)
        let port_mappings: Vec<(u16, u16, String)> =
            super::ports_to_publish(&config.network.port_mappings)?
                .into_iter()
                .map(|(host, guest, proto)| (host, guest, proto.to_string()))
                .collect();

        // DNS servers
        let dns = if !config.network.dns.is_empty() {
            config.network.dns.clone()
        } else if config.network.enabled {
            crate::DEFAULT_DNS.map(String::from).to_vec()
        } else {
            vec![]
        };

        // Docker bridge mode (Epic 8 Tier 2) needs a real guest NIC to host
        // docker0/NAT. Pure TSI has no NIC, so bridge mode must use gvproxy.
        // Fail clearly rather than silently booting without the requested bridge.
        if let Some(docker) = config.docker.as_ref() {
            if docker.enabled && docker.network == DockerNetwork::Bridge {
                if !config.network.enabled {
                    return Err(Error::SandboxCreationFailed(format!(
                        "docker.network=bridge requires network.enabled=true for sandbox '{}': \
                         bridge mode needs a guest NIC (gvproxy/virtio-net), but networking is \
                         disabled, so the VM would fall back to TSI with no NIC. \
                         Enable networking or set docker.network=host.",
                        id
                    )));
                }
                if !crate::firmware::docker_netfilter_supported() {
                    return Err(Error::SandboxCreationFailed(
                        "docker.network=bridge requires the netfilter-enabled libkrunfw (marker \
                         libkrunfw.docker-netfilter not found next to libkrunfw); reinstall \
                         runtime deps or set docker.network=host"
                            .to_string(),
                    ));
                }
                if !GvproxyManager::is_available() {
                    return Err(Error::SandboxCreationFailed(format!(
                        "docker.network=bridge requires gvproxy (virtio-net) for sandbox '{}': \
                         TSI has no guest NIC and cannot host docker0. \
                         Install gvproxy or set docker.network=host.",
                        id
                    )));
                }
            }
        }

        // Start gvproxy for virtio-net networking if available
        let gvproxy = if config.network.enabled && GvproxyManager::is_available() {
            match GvproxyManager::start(id) {
                Ok(instance) => {
                    info!(
                        "gvproxy networking active for sandbox '{}' (socket: {})",
                        id,
                        instance.socket_path().display()
                    );
                    Some(instance)
                }
                Err(e) => {
                    // gvproxy failure causes fallback to TSI, which shares network namespace
                    // between VMs and causes port conflicts. This should be treated as an error.
                    return Err(Error::SandboxCreationFailed(format!(
                        "Failed to start gvproxy for sandbox '{}': {}. TSI fallback disabled to prevent port conflicts between sandboxes.",
                        id, e
                    )));
                }
            }
        } else {
            if config.network.enabled && !GvproxyManager::is_available() {
                warn!(
                    "gvproxy not found -- using TSI networking for sandbox '{}' (outbound connections may be limited). \
                     Install gvproxy for full networking: https://github.com/containers/gvisor-tap-vsock/releases",
                    id
                );
            }
            None
        };

        let networking_mode = if gvproxy.is_some() {
            "gvproxy (virtio-net)"
        } else {
            "TSI (fallback)"
        };

        // Write virtiofs mount config for the guest init script (legacy mode only).
        // In next mode, the libkrun init patch handles guest-side mounting.
        if config.runtime_mode != RuntimeMode::Next {
            let mut mount_lines = Vec::new();
            for (i, m) in config
                .mounts
                .iter()
                .filter(|m| m.mount_type == MountType::VirtioFs || m.mount_type == MountType::Bind)
                .enumerate()
            {
                if m.mount_type == MountType::VirtioFs {
                    mount_lines.push(format!("mount{} {}", i, m.container_path));
                }
            }
            if !mount_lines.is_empty() {
                let mount_config_path = rootfs_path.join("etc/nanosb-mounts");
                let _ = std::fs::write(&mount_config_path, mount_lines.join("\n") + "\n");
                debug!(
                    "Wrote virtiofs mount config ({} entries) to rootfs",
                    mount_lines.len()
                );
            }
        }

        if config.run_as_root {
            warn!(
                "sandbox '{}': `run_as_root` is deprecated (equivalent to user = \"0\"); use `user` instead",
                id
            );
        }

        let state = SandboxState {
            rootfs_path: rootfs_path.clone(),
            cpus: config.cpus,
            memory_mb: config.memory_mb,
            dns,
            network_scope: config.network.scope,
            network_enabled: config.network.enabled,
            port_mappings,
            mounts,
            dns_zones: config.network.dns_zones.clone(),
            gvproxy,
            vm_pid: None,
            command: config.command.clone(),
            command_args: config.command_args.clone(),
            env: config.env.clone(),
            user: config
                .user
                .clone()
                .or_else(|| config.run_as_root.then(|| "0".to_string())),
            home: config.home.clone(),
            workdir: (!config.workdir.is_empty()).then(|| config.workdir.clone()),
            vsock_socket: config.vsock_socket.clone(),
            vsock_port: config.vsock_port,
            exec_agent: config.exec_agent.clone(),
            boot: BootConfig {
                rootfs_source: match config.rootfs.as_ref() {
                    Some(rf) if rf.source == RootfsSource::DiskImage => "disk_image".to_string(),
                    Some(rf) if rf.source == RootfsSource::LocalDir => "local_dir".to_string(),
                    _ => "oci".to_string(),
                },
                rootfs_read_only: config
                    .rootfs
                    .as_ref()
                    .map(|rf| rf.read_only)
                    .unwrap_or(false),
                disk_mounts,
                patches: config.patches.clone(),
                scripts: config.scripts.clone(),
                mount_specs: config.mounts.clone(),
                hostname: config.hostname.clone(),
                security_profile: config.security_profile.clone(),
                stat_virtualization: config.stat_virtualization.clone(),
                rlimits: config.rlimits.clone(),
                docker: config.docker.clone(),
                disk,
                ran_sign: folder_ran_sign(config),
                hears_boot: config.hears_boot,
                files_dir: super::file_mounts::files_dir(&match bundle_path {
                    Some(b) => b.to_path_buf(),
                    None => nanosb_platform::sys::nanosb_home().join("bundles").join(id),
                }),
            },
            exit_code: Arc::new(Mutex::new(None)),
            killed: false,
            boot_env_file: None,
            boot_notices: Vec::new(),
            boot_end: None,
        };

        info!(
            "Created libkrun sandbox '{}' (rootfs: {}, networking: {})",
            id,
            rootfs_path.display(),
            networking_mode,
        );

        self.lock_sandboxes().insert(id.to_string(), state);
        Ok(())
    }

    /// Start the sandbox.
    ///
    /// Boots a long-lived VM subprocess. The PID 1 command is taken from
    /// `config.command` (set by the sandbox layer); falls back to sleep hold.
    pub async fn start(&self, id: &str) -> Result<()> {
        // PID 1 command: use config.command if set by the sandbox layer,
        // otherwise fall back to a sleep hold to keep the VM alive.
        let (pid1_command, pid1_args): (String, Vec<String>) = {
            let sandboxes = self.lock_sandboxes();
            let state = sandboxes
                .get(id)
                .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
            if let Some(ref cmd) = state.command {
                info!("VM: PID 1 = {}", cmd);
                (cmd.clone(), state.command_args.clone())
            } else {
                info!("VM: no command set, using sleep hold");
                ("/bin/sleep".to_string(), vec!["infinity".to_string()])
            }
        };

        info!("Starting VM for sandbox '{}'", id);
        // Before the workload does anything.
        if let Err(e) = self.publish_ports(id).await {
            let _ = self.destroy(id).await;
            return Err(e);
        }

        // Clone state for the blocking task
        let (
            rootfs_path,
            cpus,
            memory_mb,
            network_scope,
            port_mappings,
            mounts,
            dns,
            gvproxy_socket,
            env,
            user,
            home,
            workdir,
            boot,
        ) = {
            let sandboxes = self.lock_sandboxes();
            let state = sandboxes
                .get(id)
                .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
            (
                state.rootfs_path.to_string_lossy().to_string(),
                state.cpus,
                state.memory_mb,
                state.network_scope,
                state.port_mappings.clone(),
                state.mounts.clone(),
                state.dns.clone(),
                state
                    .gvproxy
                    .as_ref()
                    .map(|g| g.socket_path().to_string_lossy().to_string()),
                state.env.clone(),
                state.user.clone(),
                state.home.clone(),
                state.workdir.clone(),
                state.boot.clone(),
            )
        };

        // Boot the VM in a blocking task (subprocess + krun_start_enter)
        let id_owned = id.to_string();
        let pid1_args_refs: Vec<String> = pid1_args;
        let vm_pid = tokio::task::spawn_blocking(move || {
            let args_refs: Vec<&str> = pid1_args_refs.iter().map(|s| s.as_str()).collect();
            Self::boot_persistent_vm(
                &id_owned,
                &rootfs_path,
                cpus,
                memory_mb,
                &pid1_command,
                &args_refs,
                &network_scope,
                &port_mappings,
                &mounts,
                &dns,
                gvproxy_socket.as_deref(),
                &env,
                user.as_deref(),
                home.as_deref(),
                workdir.as_deref(),
                boot,
            )
        })
        .await
        .map_err(|e| Error::ExecFailed(format!("Task join error: {}", e)))?
        .map_err(|e| Error::SandboxCreationFailed(format!("VM boot failed: {}", e)))?;

        // Store VM PID
        {
            let mut sandboxes = self.lock_sandboxes();
            if let Some(state) = sandboxes.get_mut(id) {
                state.vm_pid = Some(vm_pid);
            }
        }

        // Verify gvproxy is still alive after boot
        let gvproxy_dead = {
            let mut sandboxes = self.lock_sandboxes();
            if let Some(state) = sandboxes.get_mut(id) {
                state.gvproxy.as_mut().is_some_and(|g| !g.is_alive())
            } else {
                false
            }
        };
        if gvproxy_dead {
            let _ = self.destroy(id).await;
            return Err(Error::SandboxCreationFailed(
                "gvproxy died during VM boot".to_string(),
            ));
        }

        // Expose user-configured DNS zones via gvproxy
        {
            let sandboxes = self.lock_sandboxes();
            if let Some(state) = sandboxes.get(id) {
                if let Some(ref gvproxy) = state.gvproxy {
                    for (name, ip) in &state.dns_zones {
                        match gvproxy.add_dns_zone(name, ip) {
                            Ok(()) => {
                                info!("Configured DNS zone via gvproxy: {} -> {}", name, ip);
                            }
                            Err(e) => {
                                warn!(
                                    "Failed to configure DNS zone via gvproxy: {} -> {}: {}",
                                    name, ip, e
                                );
                            }
                        }
                    }
                }
            }
        }

        info!("VM started for sandbox '{}' (pid: {})", id, vm_pid);
        Ok(())
    }

    /// Boot a persistent VM subprocess (next mode).
    /// Returns the child PID on success.
    ///
    fn dup_console_fd(fd: i32) -> std::result::Result<i32, String> {
        if fd < 0 {
            return Ok(fd);
        }
        let new_fd = unsafe { libc::fcntl(fd, libc::F_DUPFD, 3) };
        if new_fd < 0 {
            return Err(format!(
                "Failed to duplicate console fd {}: {}",
                fd,
                std::io::Error::last_os_error()
            ));
        }
        Ok(new_fd)
    }

    /// Like `boot_persistent_vm` but accepts console fds and extra mounts
    /// for the next-mode (zero-image-customization) path. The console fds
    /// are inherited by the subprocess via `Stdio::from_raw_fd`.
    #[allow(clippy::too_many_arguments)]
    fn boot_persistent_vm_next(
        sandbox_id: &str,
        rootfs_path: &str,
        cpus: u32,
        memory_mb: u32,
        command: &str,
        command_args: &[&str],
        network_scope: &NetworkScope,
        port_mappings: &[(u16, u16, String)],
        dns: &[String],
        gvproxy_socket: Option<&str>,
        user: Option<&str>,
        home: Option<&str>,
        workdir: Option<&str>,
        env: &HashMap<String, String>,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
        vsock_socket: Option<&str>,
        vsock_port: Option<u32>,
        exec_agent: Option<&str>,
        boot: BootConfig,
        exit_code_slot: Arc<Mutex<Option<i32>>>,
        network_enabled: bool,
    ) -> std::result::Result<(i32, Vec<String>), String> {
        if let Some(bundle) = boot.files_dir.parent() {
            super::file_mounts::sweep(bundle);
        }
        // Before anything reads or prepares them; the VM process inherits these.
        let locks = super::disk_locks::acquire(
            &user_images(&boot),
            // The exec socket is in the sandbox's folder in every mode.
            boot.disk
                .as_ref()
                .map(|d| d.disk_dir.as_path())
                .or_else(|| Path::new(vsock_socket?).parent()),
        )?;
        // The sign of the run before says nothing about this one.
        if let Some(sign) = &boot.ran_sign {
            match std::fs::remove_file(sign) {
                Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
                    return Err(format!("remove {}: {e}", sign.display()));
                }
                _ => {}
            }
        }
        let staged = super::file_mounts::stage(&boot.mount_specs, &boot.files_dir)?;
        let mounts = virtiofs_shares(&staged.mounts)?;
        let boot = BootConfig {
            mount_specs: staged.mounts,
            ..boot
        };
        // Disk mode: rebuild the boot dir, make sure the writable disk is
        // there, and stage the patch sources the guest copies in.
        let mut spare: Option<(PathBuf, u64)> = None;
        let (disk_boot, patches) = match &boot.disk {
            Some(d) => {
                let boot_dir = Path::new(rootfs_path);
                populate_boot_dir(boot_dir, &disk_agent_host_path(&extra_mounts))?;
                // (Not in a folder of the user's.)
                let base_dir = d.base.parent().filter(|_| !d.users_image);
                let spare_dir = base_dir.map(Path::to_path_buf);
                let mark = d
                    .users_image
                    .then(|| super::root_mark::mark_of(&d.base, &d.base_format))
                    .transpose()
                    .map_err(|e| format!("the disk image {}: {e}", d.base.display()))?;
                let over = mark.map(|mark| (d.base.as_path(), mark));
                let (rw, rw_bytes) = super::disk_boot::prepare_writable_disk(
                    sandbox_id,
                    &d.disk_dir,
                    d.quota_mb,
                    d.fresh,
                    spare_dir.as_deref(),
                    over,
                )
                .map_err(|e| format!("writable disk: {e}"))?;
                spare = spare_dir.map(|dir| (dir, rw_bytes));
                let agent_guest = super::disk_boot::agent_share(&extra_mounts)
                    .map(|m| format!("{}/exec-agent", m.target));
                let args: Vec<String> = command_args.iter().map(|s| s.to_string()).collect();
                let plan = super::disk_boot::boot_plan(
                    Some(command),
                    &args,
                    agent_guest.as_deref(),
                    vsock_socket.and(vsock_port),
                    user,
                    home,
                );
                // SAFETY: getuid/getgid have no preconditions.
                let ids = unsafe { (libc::getuid(), libc::getgid()) };
                let mut argv = super::disk_boot::guest_command(
                    &plan,
                    workdir.unwrap_or(""),
                    super::disk_boot::SERIAL_REFS,
                    Some(ids),
                );
                let command = match argv.iter().position(|a| a == "--") {
                    Some(i) => argv.split_off(i).into_iter().skip(1).collect(),
                    None => Vec::new(),
                };
                let staged = runtime_config::patch::stage(
                    &boot.patches,
                    &boot_dir.join(crate::config::PATCH_STAGE_DIR.trim_start_matches('/')),
                    crate::config::PATCH_STAGE_DIR,
                )?;
                (
                    Some(DiskBootRequest {
                        base: d.base.to_string_lossy().into_owned(),
                        base_format: d.base_format.clone(),
                        rw: rw.to_string_lossy().into_owned(),
                        argv,
                        command,
                        pids_max: d.pids_max,
                    }),
                    staged,
                )
            }
            None => (None, boot.patches),
        };
        let mut request = BootVmRequest {
            sandbox_id: sandbox_id.to_string(),
            rootfs_path: rootfs_path.to_string(),
            cpus,
            memory_mb,
            command: command.to_string(),
            command_args: command_args.iter().map(|s| s.to_string()).collect(),
            network_scope: *network_scope,
            port_mappings: port_mappings.to_vec(),
            mounts,
            dns: dns.to_vec(),
            gvproxy_socket: gvproxy_socket.map(|s| s.to_string()),
            run_as_root: false,
            network_enabled,
            user: user.map(|s| s.to_string()),
            home: home.map(|s| s.to_string()),
            workdir: workdir.map(|s| s.to_string()),
            runtime_mode: "next".to_string(),
            console,
            extra_mounts,
            env: env.clone(),
            vsock_socket: vsock_socket.map(|s| s.to_string()),
            vsock_port,
            exec_agent: exec_agent.map(|s| s.to_string()),
            rootfs_source: boot.rootfs_source,
            rootfs_read_only: boot.rootfs_read_only,
            disk_mounts: boot.disk_mounts,
            patches,
            scripts: boot.scripts,
            mount_specs: boot.mount_specs,
            hostname: boot.hostname,
            security_profile: boot.security_profile,
            stat_virtualization: boot.stat_virtualization,
            rlimits: boot.rlimits,
            docker: boot.docker,
            disk_boot,
            workload_ran_file: boot.ran_sign.map(|p| p.to_string_lossy().into_owned()),
        };

        let mut console_dups: Vec<i32> = Vec::new();
        if let Some(cons) = request.console.as_mut() {
            cons.stdin_fd = Self::dup_console_fd(cons.stdin_fd)?;
            cons.stdout_fd = Self::dup_console_fd(cons.stdout_fd)?;
            cons.stderr_fd = Self::dup_console_fd(cons.stderr_fd)?;
            for fd in [cons.stdin_fd, cons.stdout_fd, cons.stderr_fd] {
                if fd >= 0 {
                    console_dups.push(fd);
                }
            }
        }

        let config_json = serde_json::to_string(&request)
            .map_err(|e| format!("Failed to serialize boot config: {}", e))?;

        let exe_path = if let Ok(path_str) = std::env::var("NANOSB_BINARY_PATH") {
            PathBuf::from(path_str)
        } else {
            std::env::current_exe().map_err(|e| format!("Failed to get current exe path: {}", e))?
        };

        #[cfg(target_os = "macos")]
        ensure_hypervisor_entitlement(&exe_path)?;

        let mut cmd = std::process::Command::new(&exe_path);
        cmd.arg("internal-boot-vm")
            .env(VM_OWNER_ENV, std::process::id().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        #[cfg(target_os = "linux")]
        cmd.env("LD_LIBRARY_PATH", boot_ld_library_path());

        unsafe {
            let inherit: Vec<std::os::fd::RawFd> =
                locks.files.iter().map(|f| f.as_raw_fd()).collect();
            cmd.pre_exec(move || {
                libc::setpgid(0, 0);
                for fd in &inherit {
                    if libc::fcntl(*fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                }
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn boot-vm subprocess: {}", e))?;

        for fd in console_dups {
            unsafe {
                libc::close(fd);
            }
        }

        // Write config JSON to child's stdin, then close it
        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| "Failed to open subprocess stdin".to_string())?;
            stdin
                .write_all(config_json.as_bytes())
                .map_err(|e| format!("Failed to write config to subprocess: {}", e))?;
        }

        let pid = child.id() as i32;
        // The next start of this size takes a spare instead of building one.
        if let Some((dir, bytes)) = spare {
            std::thread::spawn(move || {
                if let Err(e) = crate::disk_image::make_spare_writable_disk(&dir, bytes) {
                    debug!("spare writable disk: {e}");
                }
            });
        }

        // Take stdout/stderr handles for background tracing forwarding.
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let prefix = sandbox_id.chars().take(8).collect::<String>();

        std::thread::spawn(move || {
            let stdout_prefix = prefix.clone();
            let stdout_thread = stdout.map(|out| {
                std::thread::spawn(move || {
                    for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
                        info!("[vm-{}-stdout] {}", stdout_prefix, line);
                    }
                })
            });

            let stderr_prefix = prefix;
            let stderr_thread = stderr.map(|err| {
                std::thread::spawn(move || {
                    for line in BufReader::new(err).lines().map_while(|l| l.ok()) {
                        info!("[vm-{}] {}", stderr_prefix, line);
                    }
                })
            });

            if let Some(t) = stdout_thread {
                let _ = t.join();
            }
            if let Some(t) = stderr_thread {
                let _ = t.join();
            }

            // A VM killed by a signal has no `code()`; record the contract code
            // (128 + signal: 143 for SIGTERM, 137 for SIGKILL) instead of nothing.
            if let Ok(status) = child.wait() {
                if let Ok(mut slot) = exit_code_slot.lock() {
                    slot.get_or_insert(nanosb_platform::process::contract_exit_code(status));
                }
            }
        });

        // From here on the VM process alone holds the locks.
        let mut notices = staged.notices;
        notices.extend(locks.notices);
        drop(locks.files);
        Ok((pid, notices))
    }

    /// Boot a persistent VM subprocess.
    /// Returns the child PID on success.
    ///
    /// Uses `std::process::Command` (posix_spawn) instead of `fork()` to spawn
    /// the VM subprocess. This is critical on macOS: `hv_vm_create()` fails when
    /// called from a `fork()`ed child of a multi-threaded parent process (the
    /// TUI's tokio runtime). `posix_spawn` creates a clean, single-threaded
    /// child process where Hypervisor.framework works correctly.
    #[allow(clippy::too_many_arguments)]
    fn boot_persistent_vm(
        sandbox_id: &str,
        rootfs_path: &str,
        cpus: u32,
        memory_mb: u32,
        command: &str,
        command_args: &[&str],
        network_scope: &NetworkScope,
        port_mappings: &[(u16, u16, String)],
        mounts: &[(String, String, bool)],
        dns: &[String],
        gvproxy_socket: Option<&str>,
        env: &HashMap<String, String>,
        user: Option<&str>,
        home: Option<&str>,
        workdir: Option<&str>,
        boot: BootConfig,
    ) -> std::result::Result<i32, String> {
        // Serialize VM configuration for the subprocess
        // Determine runtime mode from environment (set by the supervisor).
        // Default is "legacy" for backward compatibility.
        let runtime_mode = std::env::var("NANOSB_RUNTIME").unwrap_or_else(|_| "legacy".to_string());

        let request = BootVmRequest {
            sandbox_id: sandbox_id.to_string(),
            rootfs_path: rootfs_path.to_string(),
            cpus,
            memory_mb,
            command: command.to_string(),
            command_args: command_args.iter().map(|s| s.to_string()).collect(),
            network_scope: *network_scope,
            port_mappings: port_mappings.to_vec(),
            mounts: mounts.to_vec(),
            dns: dns.to_vec(),
            gvproxy_socket: gvproxy_socket.map(|s| s.to_string()),
            network_enabled: true,
            run_as_root: false,
            user: user.map(|s| s.to_string()),
            home: home.map(|s| s.to_string()),
            workdir: workdir.map(|s| s.to_string()),
            runtime_mode,
            console: None,            // Set by the supervisor via env or config
            extra_mounts: Vec::new(), // Set by the supervisor via config
            env: env.clone(),
            vsock_socket: None,
            vsock_port: None,
            exec_agent: None,
            rootfs_source: boot.rootfs_source,
            rootfs_read_only: boot.rootfs_read_only,
            disk_mounts: boot.disk_mounts,
            patches: boot.patches,
            scripts: boot.scripts,
            mount_specs: boot.mount_specs,
            hostname: boot.hostname,
            security_profile: boot.security_profile,
            stat_virtualization: boot.stat_virtualization,
            rlimits: boot.rlimits,
            docker: boot.docker,
            disk_boot: None,
            workload_ran_file: None,
        };

        let config_json = serde_json::to_string(&request)
            .map_err(|e| format!("Failed to serialize boot config: {}", e))?;

        // Use NANOSB_BINARY_PATH if set (for tests), otherwise use current_exe().
        // Tests run with the test binary, but need to spawn the actual nanosb binary.
        let exe_path = if let Ok(path_str) = std::env::var("NANOSB_BINARY_PATH") {
            PathBuf::from(path_str)
        } else {
            std::env::current_exe().map_err(|e| format!("Failed to get current exe path: {}", e))?
        };

        // Ensure the binary has the com.apple.security.hypervisor entitlement.
        // The binary may have lost its entitlement if cargo rebuilt it after the
        // initial codesign-and-run.sh signing. Re-signing here guarantees the
        // subprocess will have the entitlement when macOS evaluates it at exec.
        #[cfg(target_os = "macos")]
        ensure_hypervisor_entitlement(&exe_path)?;

        // Spawn the VM in a clean subprocess via posix_spawn (not fork)
        let mut cmd = std::process::Command::new(&exe_path);
        cmd.arg("internal-boot-vm")
            .env(VM_OWNER_ENV, std::process::id().to_string())
            .stdin(std::process::Stdio::piped())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());

        // On Linux, libkrun dlopens libkrunfw.so.5 by bare name, but install-deps
        // places it in the firmware folder ($NANOSB_HOME/libs, else
        // ~/.nanosandbox/libs) which is not in ld.so's default
        // search path. Inject LD_LIBRARY_PATH so the child's dlopen finds it.
        // (macOS uses the chdir trick in preload_libkrunfw() instead.)
        #[cfg(target_os = "linux")]
        cmd.env("LD_LIBRARY_PATH", boot_ld_library_path());

        // Create a new process group so the VM can be killed as a group
        // and doesn't become an orphan if the parent crashes.
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| format!("Failed to spawn boot-vm subprocess: {}", e))?;

        // Write config JSON to child's stdin, then close it
        {
            let mut stdin = child
                .stdin
                .take()
                .ok_or_else(|| "Failed to open subprocess stdin".to_string())?;
            stdin
                .write_all(config_json.as_bytes())
                .map_err(|e| format!("Failed to write config to subprocess: {}", e))?;
            // stdin drops here, closing the pipe so child gets EOF
        }

        let pid = child.id() as i32;

        // Take stdout/stderr handles for background tracing forwarding.
        let stdout = child.stdout.take();
        let stderr = child.stderr.take();
        let prefix = sandbox_id.chars().take(8).collect::<String>();

        // Background threads: forward child stdout (VM console = agent output)
        // and stderr (libkrun warnings/errors) into the tracing subscriber.
        // The CLI is responsible for routing tracing events to log files; the
        // runtime itself does no file logging.
        std::thread::spawn(move || {
            let stdout_prefix = prefix.clone();
            let stdout_thread = stdout.map(|out| {
                std::thread::spawn(move || {
                    for line in BufReader::new(out).lines().map_while(|l| l.ok()) {
                        info!("[vm-{}-stdout] {}", stdout_prefix, line);
                    }
                })
            });

            let stderr_prefix = prefix;
            let stderr_thread = stderr.map(|err| {
                std::thread::spawn(move || {
                    for line in BufReader::new(err).lines().map_while(|l| l.ok()) {
                        info!("[vm-{}] {}", stderr_prefix, line);
                    }
                })
            });

            if let Some(t) = stdout_thread {
                let _ = t.join();
            }
            if let Some(t) = stderr_thread {
                let _ = t.join();
            }

            // child drops here. Child::drop does non-blocking waitpid
            // which is harmless — the real cleanup is via SIGKILL in destroy().
            drop(child);
        });

        Ok(pid)
    }

    /// Start the sandbox in next mode with console fds and extra mounts.
    ///
    /// This is the zero-image-customization path. The caller (supervisor) provides
    /// the console fds and extra mount specs. The VM subprocess inherits the fds.
    pub async fn start_next(
        &self,
        id: &str,
        console: Option<ConsoleSpec>,
        extra_mounts: Vec<ExtraMount>,
    ) -> Result<()> {
        let (pid1_command, pid1_args): (String, Vec<String>) = {
            let sandboxes = self.lock_sandboxes();
            let state = sandboxes
                .get(id)
                .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
            if let Some(ref cmd) = state.command {
                info!("VM (next): PID 1 = {}", cmd);
                (cmd.clone(), state.command_args.clone())
            } else {
                info!("VM (next): no command set, using sleep hold");
                ("/bin/sleep".to_string(), vec!["infinity".to_string()])
            }
        };

        info!("Starting VM (next mode) for sandbox '{}'", id);
        if let Some(state) = self.lock_sandboxes().get_mut(id) {
            let asks = state.boot.hears_boot && state.boot.disk.is_some();
            let agent = asks.then(|| disk_agent_host_path(&extra_mounts));
            state.boot_end = agent.and_then(|a| super::disk_boot::boot_end_mark(&a));
        }
        // Before the workload does anything.
        if let Err(e) = self.publish_ports(id).await {
            let _ = self.destroy(id).await;
            return Err(e);
        }

        let (
            rootfs_path,
            cpus,
            memory_mb,
            network_scope,
            port_mappings,
            dns,
            gvproxy_socket,
            env,
            user,
            home,
            workdir,
            vsock_socket,
            vsock_port,
            exec_agent,
            boot,
            exit_code_slot,
            network_enabled,
        ) = {
            let sandboxes = self.lock_sandboxes();
            let state = sandboxes
                .get(id)
                .ok_or_else(|| Error::SandboxNotFound(id.to_string()))?;
            (
                state.rootfs_path.to_string_lossy().to_string(),
                state.cpus,
                state.memory_mb,
                state.network_scope,
                state.port_mappings.clone(),
                state.dns.clone(),
                state
                    .gvproxy
                    .as_ref()
                    .map(|g| g.socket_path().to_string_lossy().to_string()),
                state.boot_env(),
                state.user.clone(),
                state.home.clone(),
                state.workdir.clone(),
                state.vsock_socket.clone(),
                state.vsock_port,
                state.exec_agent.clone(),
                state.boot.clone(),
                state.exit_code.clone(),
                state.network_enabled,
            )
        };

        let boot_env_file = if boot.disk.is_some() {
            Some(Path::new(&rootfs_path).join(DISK_ENV_FILE.trim_start_matches('/')))
        } else {
            boot_env_file_host_path(&extra_mounts)
        };
        let id_owned = id.to_string();
        let pid1_args_refs: Vec<String> = pid1_args;
        let (vm_pid, notices) = tokio::task::spawn_blocking(move || {
            let args_refs: Vec<&str> = pid1_args_refs.iter().map(|s| s.as_str()).collect();
            Self::boot_persistent_vm_next(
                &id_owned,
                &rootfs_path,
                cpus,
                memory_mb,
                &pid1_command,
                &args_refs,
                &network_scope,
                &port_mappings,
                &dns,
                gvproxy_socket.as_deref(),
                user.as_deref(),
                home.as_deref(),
                workdir.as_deref(),
                &env,
                console,
                extra_mounts,
                vsock_socket.as_deref(),
                vsock_port,
                exec_agent.as_deref(),
                boot,
                exit_code_slot,
                network_enabled,
            )
        })
        .await
        .map_err(|e| Error::ExecFailed(format!("Task join error: {}", e)))?
        .map_err(|e| Error::SandboxCreationFailed(format!("VM boot failed: {}", e)))?;

        {
            let mut sandboxes = self.lock_sandboxes();
            if let Some(state) = sandboxes.get_mut(id) {
                state.vm_pid = Some(vm_pid);
                state.boot_notices = notices;
                state.boot_env_file = boot_env_file;
                state.killed = false;
            }
        }

        // Verify gvproxy is still alive after boot
        let gvproxy_dead = {
            let mut sandboxes = self.lock_sandboxes();
            if let Some(state) = sandboxes.get_mut(id) {
                state.gvproxy.as_mut().is_some_and(|g| !g.is_alive())
            } else {
                false
            }
        };
        if gvproxy_dead {
            let _ = self.destroy(id).await;
            return Err(Error::SandboxCreationFailed(
                "gvproxy died during VM boot".to_string(),
            ));
        }

        // Expose user-configured DNS zones via gvproxy
        {
            let sandboxes = self.lock_sandboxes();
            if let Some(state) = sandboxes.get(id) {
                if let Some(ref gvproxy) = state.gvproxy {
                    for (name, ip) in &state.dns_zones {
                        match gvproxy.add_dns_zone(name, ip) {
                            Ok(()) => {
                                info!("Configured DNS zone via gvproxy: {} -> {}", name, ip);
                            }
                            Err(e) => {
                                warn!(
                                    "Failed to configure DNS zone via gvproxy: {} -> {}: {}",
                                    name, ip, e
                                );
                            }
                        }
                    }
                }
            }
        }

        info!(
            "VM (next mode) started for sandbox '{}' (pid: {})",
            id, vm_pid
        );
        Ok(())
    }

    /// Stop the VM by killing the VM process.
    pub async fn stop(&self, id: &str) -> Result<()> {
        let (vm_pid, exit_slot, sync_sock) = {
            let sandboxes = self.lock_sandboxes();
            let state = match sandboxes.get(id) {
                Some(s) => s,
                None => return Ok(()),
            };
            // The guest keeps its writes in memory until they go to a disk; what is in a
            // share is with the host at once.
            let on_disk = Self::on_disk(state);
            let sync_sock = state
                .vsock_socket
                .clone()
                .filter(|s| on_disk && Path::new(s).exists())
                .filter(|_| !state.killed && state.exit_code.lock().is_ok_and(|c| c.is_none()));
            (state.vm_pid, state.exit_code.clone(), sync_sock)
        };

        if let Some(pid) = vm_pid {
            info!("Stopping VM for sandbox '{}' (pid: {})", id, pid);
            if let Some(sock) = sync_sock {
                let flushed = tokio::task::spawn_blocking(move || {
                    let sock = Path::new(&sock);
                    crate::exec::flush_guest(sock, true, crate::exec::FLUSH_WITHIN)
                })
                .await;
                // One that ended by itself has written everything.
                let ended = exit_slot.lock().is_ok_and(|c| c.is_some());
                match flushed {
                    Ok(Err(e)) if !ended => {
                        let notice = crate::exec::flush_notice("stop", &e);
                        warn!("{notice}");
                        if let Some(state) = self.lock_sandboxes().get_mut(id) {
                            state.boot_notices.push(notice);
                        }
                    }
                    _ => debug!("the guest's disks are written"),
                }
            }

            // Kill the VM process group and wait for exit (with timeout).
            // Reaping here races the boot thread's `child.wait()`, so record
            // the status we reap: otherwise the exit code is lost and the
            // supervisor waits out its exit-code grace period for nothing.
            let pid_c = pid;
            let _ = tokio::task::spawn_blocking(move || {
                let record = |status: libc::c_int| {
                    if let Ok(mut slot) = exit_slot.lock() {
                        slot.get_or_insert(decode_wait_status(status));
                    }
                };
                let deadline = std::time::Instant::now()
                    + std::time::Duration::from_secs(nanosb_protocol::exec_v2::VM_END_SECS);
                // Send SIGTERM first for graceful shutdown
                unsafe { libc::kill(-pid_c, libc::SIGTERM) };
                loop {
                    let mut status: libc::c_int = 0;
                    let ret = unsafe { libc::waitpid(pid_c, &mut status, libc::WNOHANG) };
                    if ret == pid_c {
                        record(status);
                        break;
                    }
                    if ret < 0 {
                        break; // Already reaped (by the boot thread) or not our child.
                    }
                    if std::time::Instant::now() > deadline {
                        // Force kill the process group if still running
                        unsafe { libc::kill(-pid_c, libc::SIGKILL) };
                        let mut status: libc::c_int = 0;
                        if unsafe { libc::waitpid(pid_c, &mut status, 0) } == pid_c {
                            record(status);
                        }
                        break;
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
            })
            .await;

            // Clear the VM PID
            {
                let mut sandboxes = self.lock_sandboxes();
                if let Some(state) = sandboxes.get_mut(id) {
                    state.vm_pid = None;
                }
            }

            info!("VM stopped for sandbox '{}'", id);
        }

        // The VM is gone: drop its boot env file if the guest init left it.
        let boot_env_file = self
            .lock_sandboxes()
            .get_mut(id)
            .and_then(|state| state.boot_env_file.take());
        if let Some(path) = boot_env_file {
            remove_boot_env_file(&path);
        }
        let files = self
            .lock_sandboxes()
            .get(id)
            .map(|s| s.boot.files_dir.clone());
        if let Some(Err(e)) = files.map(|f| super::file_mounts::clear(&f)) {
            warn!("staged files of sandbox '{id}': {e}");
        }

        Ok(())
    }

    /// Publish the sandbox's ports through its gvproxy (without one libkrun does it).
    /// A port that can't be published is an error: it would lead nowhere, or to the
    /// program that has it. The gvproxy of a killed run may have it for a moment.
    /// It stays published while the gvproxy lives, also over a restart in place.
    async fn publish_ports(&self, id: &str) -> Result<()> {
        let ports = match self.lock_sandboxes().get(id) {
            Some(state) if state.gvproxy.as_ref().is_some_and(|g| !g.published) => {
                state.port_mappings.clone()
            }
            _ => return Ok(()),
        };
        let deadline = std::time::Instant::now() + super::PUBLISH_WITHIN;
        for (host, guest, proto) in ports {
            loop {
                let done = match self.lock_sandboxes().get(id).map(|s| &s.gvproxy) {
                    Some(Some(gvproxy)) => gvproxy.expose_port(host, guest, &proto),
                    _ => Err("the sandbox was stopped".to_string()),
                };
                match done {
                    Ok(()) => break,
                    Err(e) if std::time::Instant::now() >= deadline => {
                        return Err(Error::SandboxCreationFailed(format!(
                            "port {host} ({proto}) can't be published on 127.0.0.1: {e}"
                        )));
                    }
                    Err(e) => {
                        info!("port {host} is taken, trying again: {e}");
                        tokio::time::sleep(std::time::Duration::from_millis(200)).await;
                    }
                }
            }
        }
        if let Some(state) = self.lock_sandboxes().get_mut(id) {
            state.gvproxy.iter_mut().for_each(|g| g.published = true);
        }
        Ok(())
    }

    /// Destroy the sandbox -- stops the VM, removes tracked state, and stops gvproxy.
    ///
    /// Rootfs lifecycle is managed by the Sandbox orchestrator via OciBundle,
    /// so we only need to remove our internal state entry and stop the gvproxy sidecar.
    pub async fn destroy(&self, id: &str) -> Result<()> {
        // Stop the VM first (if running)
        self.stop(id).await?;

        let removed = self.lock_sandboxes().remove(id);
        if let Some(mut state) = removed {
            // Kill the VM process group if still running (safety net)
            if let Some(pid) = state.vm_pid {
                unsafe {
                    libc::kill(-pid, libc::SIGKILL);
                    libc::waitpid(pid, std::ptr::null_mut(), libc::WNOHANG);
                }
            }

            // Stop gvproxy sidecar if running
            if let Some(ref mut gvproxy) = state.gvproxy {
                info!("Stopping gvproxy for sandbox '{}'", id);
                gvproxy.stop();
            }

            if state
                .rootfs_path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("rootfs.boot-"))
            {
                let _ = std::fs::remove_dir_all(&state.rootfs_path);
            }

            info!(
                "Destroyed libkrun sandbox '{}' (rootfs was: {})",
                id,
                state.rootfs_path.display()
            );
        } else {
            debug!(
                "Sandbox '{}' not found for destruction (already cleaned up?)",
                id
            );
        }
        Ok(())
    }

    /// This runtime does NOT handle image pulling.
    ///
    /// The Sandbox orchestrator uses ImageManager (pure Rust) to pull the OCI image
    /// and create the rootfs, then passes the bundle_path to `create()`.
    pub fn handles_image_pull(&self) -> bool {
        false
    }
}

/// Resolve the rootfs directory for a sandbox: the configured non-OCI rootfs
/// (a local dir) when present, otherwise `<bundle>/rootfs`. A typed
/// error is returned when neither is available.
fn resolve_rootfs_path(config: &SandboxConfig, bundle_path: Option<&Path>) -> Result<PathBuf> {
    match config.rootfs.as_ref() {
        Some(rf) if rf.source == RootfsSource::LocalDir => {
            Ok(PathBuf::from(rf.path.as_deref().ok_or_else(|| {
                Error::SandboxCreationFailed(format!(
                    "rootfs source {:?} requires a path",
                    rf.source
                ))
            })?))
        }
        _ => {
            let bundle = bundle_path.ok_or_else(|| {
                Error::SandboxCreationFailed(
                    "LibkrunRuntime requires a bundle path with rootfs (handles_image_pull=false)"
                        .to_string(),
                )
            })?;
            Ok(bundle.join("rootfs"))
        }
    }
}

#[cfg(test)]
mod wait_status_tests {
    use super::{decode_wait_status, virtiofs_host_paths};

    #[test]
    fn ld_library_path_puts_the_runtime_dirs_libs_first() {
        use super::runtime_ld_library_path as ld;
        assert_eq!(
            ld(std::path::Path::new("/rt/0.4.0"), None),
            "/rt/0.4.0/libs"
        );
        assert_eq!(
            ld(std::path::Path::new("/rt/0.4.0"), Some("")),
            "/rt/0.4.0/libs"
        );
        assert_eq!(
            ld(std::path::Path::new("/rt/0.4.0"), Some("/x")),
            "/rt/0.4.0/libs:/x"
        );
    }

    #[test]
    fn ld_library_path_honors_nanosb_home() {
        use super::firmware_ld_library_path as ld;
        assert_eq!(
            ld(Some("/opt/nsb"), Some("/home/u"), None),
            "/opt/nsb/libs:/home/u/.nanosandbox/libs"
        );
        assert_eq!(
            ld(None, Some("/home/u"), Some("/x")),
            "/home/u/.nanosandbox/libs:/x"
        );
        // NANOSB_HOME at the default location is not listed twice.
        assert_eq!(
            ld(Some("/home/u/.nanosandbox"), Some("/home/u"), Some("")),
            "/home/u/.nanosandbox/libs"
        );
    }

    #[test]
    fn confinement_allows_the_share_host_path_not_its_tag() {
        let mounts = vec![
            ("mount0".to_string(), "/Users/u/project".to_string(), false),
            ("mount1".to_string(), "/Users/u/docs".to_string(), true),
        ];
        let paths: Vec<_> = virtiofs_host_paths(&mounts).collect();
        assert_eq!(
            paths,
            vec![
                ("/Users/u/project".to_string(), false),
                ("/Users/u/docs".to_string(), true)
            ]
        );
    }

    #[test]
    fn decode_wait_status_is_shell_style() {
        // Raw wait(2) statuses: exit code in bits 8-15, signal in bits 0-6.
        assert_eq!(decode_wait_status(0), 0);
        assert_eq!(decode_wait_status(3 << 8), 3);
        assert_eq!(decode_wait_status(libc::SIGABRT), 128 + libc::SIGABRT);
        assert_eq!(decode_wait_status(libc::SIGKILL), 137);
    }
}

#[cfg(test)]
mod rootfs_resolution_tests {
    use super::*;

    fn cfg(source: RootfsSource, path: Option<&str>) -> SandboxConfig {
        SandboxConfig {
            rootfs: Some(RootfsConfig {
                source,
                path: path.map(str::to_string),
                fstype: None,
                format: None,
                read_only: false,
                overlay: false,
            }),
            ..Default::default()
        }
    }

    #[test]
    fn only_a_folder_root_has_a_ran_sign_of_the_host() {
        let sign = |c: SandboxConfig, dir: Option<&str>| {
            folder_ran_sign(&SandboxConfig {
                runtime_mode: RuntimeMode::Next,
                disk_dir: dir.map(PathBuf::from),
                ..c
            })
        };
        let folder = || cfg(RootfsSource::LocalDir, Some("/tmp/rootfs-dir"));
        let at = Some(PathBuf::from("/s/a/workload-ran"));
        assert_eq!(sign(folder(), Some("/s/a")), at);
        // An image unpacked into a folder.
        assert_eq!(sign(SandboxConfig::default(), Some("/s/a")), at);
        assert_eq!(sign(folder(), None), None);
        let image = cfg(RootfsSource::DiskImage, Some("/tmp/a.raw"));
        assert_eq!(sign(image, Some("/s/a")), None);
        let mut disk_mode = folder();
        disk_mode.rootfs.as_mut().unwrap().overlay = true;
        assert_eq!(sign(disk_mode, Some("/s/a")), None);
        // The legacy mode does not ask libkrun for it.
        let mut legacy = folder();
        legacy.disk_dir = Some("/s/a".into());
        assert_eq!(legacy.runtime_mode, RuntimeMode::Legacy);
        assert_eq!(folder_ran_sign(&legacy), None);
    }

    #[tokio::test]
    async fn a_folder_root_ran_when_the_guest_said_so() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        std::fs::create_dir(&root).unwrap();
        let mut c = cfg(RootfsSource::LocalDir, root.to_str());
        c.runtime_mode = RuntimeMode::Next;
        c.network.enabled = false;
        c.disk_dir = Some(dir.path().to_path_buf());
        let rt = LibkrunRuntime::new().await.unwrap();
        rt.create("a", &c, None).await.unwrap();
        let ended = |code| {
            *rt.lock_sandboxes()["a"].exit_code.lock().unwrap() = Some(code);
            rt.workload_ran("a")
        };
        // No sign: the program's code can't be told from the boot's, but for 0.
        assert!(!ended(42) && !ended(127));
        assert!(ended(0));
        // Nor is one that could not be written.
        let sign = dir.path().join("workload-ran");
        std::fs::write(&sign, "").unwrap();
        assert!(!ended(42));
        std::fs::write(&sign, "1").unwrap();
        assert!(ended(42) && ended(127) && ended(0));
        // What the guest puts into its own root says nothing.
        std::fs::remove_file(&sign).unwrap();
        std::fs::write(root.join("workload-ran"), "1").unwrap();
        assert!(!ended(42));
    }

    /// The image is only read, under a disk of the sandbox's own, and the guest says
    /// there whether the program ran.
    #[tokio::test]
    async fn a_disk_image_root_boots_in_disk_mode() {
        let dir = tempfile::tempdir().unwrap();
        let image = dir.path().join("root.qcow2");
        std::fs::write(&image, "a disk").unwrap();
        let mut c = cfg(RootfsSource::DiskImage, image.to_str());
        c.runtime_mode = RuntimeMode::Next;
        c.network.enabled = false;
        c.disk_dir = Some(dir.path().to_path_buf());
        c.rootfs.as_mut().unwrap().format = Some("qcow2".into());
        let rt = LibkrunRuntime::new().await.unwrap();
        let bundle = dir.path().join("bundle");
        let e = rt.create("a", &c, Some(&bundle)).await.unwrap_err();
        assert!(e.to_string().contains("read_only"), "{e}");
        c.rootfs.as_mut().unwrap().read_only = true;
        rt.create("a", &c, Some(&bundle)).await.unwrap();
        {
            let sandboxes = rt.lock_sandboxes();
            let images = user_images(&sandboxes["a"].boot);
            let (path, format) = (images[0].path.clone(), images[0].format.as_str());
            assert_eq!((path, format, images[0].readonly), (image, "qcow2", true));
        }
        *rt.lock_sandboxes()["a"].exit_code.lock().unwrap() = Some(0);
        assert!(!rt.workload_ran("a"));
        let sign = runtime_config::WORKLOAD_RAN_FILE.trim_start_matches('/');
        let sign = bundle.join("boot").join(sign);
        std::fs::create_dir_all(sign.parent().unwrap()).unwrap();
        std::fs::write(sign, "1").unwrap();
        assert!(rt.workload_ran("a"));
    }

    #[test]
    fn local_dir_rootfs_needs_no_bundle() {
        let c = cfg(RootfsSource::LocalDir, Some("/tmp/rootfs-dir"));
        assert_eq!(
            resolve_rootfs_path(&c, None).unwrap(),
            PathBuf::from("/tmp/rootfs-dir")
        );
    }

    #[test]
    fn non_oci_rootfs_without_path_is_typed_error() {
        let c = cfg(RootfsSource::LocalDir, None);
        assert!(resolve_rootfs_path(&c, None).is_err());
    }

    #[test]
    fn oci_rootfs_uses_bundle_rootfs() {
        let c = cfg(RootfsSource::Oci, None);
        assert_eq!(
            resolve_rootfs_path(&c, Some(Path::new("/bundle"))).unwrap(),
            PathBuf::from("/bundle/rootfs")
        );
    }

    #[test]
    fn oci_rootfs_without_bundle_is_typed_error() {
        let c = cfg(RootfsSource::Oci, None);
        let err = resolve_rootfs_path(&c, None).unwrap_err();
        assert!(err.to_string().contains("requires a bundle path"), "{err}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fixture_rootfs(passwd: &str, group: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nanosb-usr-{}-{}",
            std::process::id(),
            unique_nonce()
        ));
        let etc = dir.join("etc");
        std::fs::create_dir_all(&etc).unwrap();
        std::fs::write(etc.join("passwd"), passwd).unwrap();
        std::fs::write(etc.join("group"), group).unwrap();
        dir
    }

    fn unique_nonce() -> u128 {
        // The clock alone repeats on macOS (microseconds) for tests run at once.
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let seq = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed) as u128;
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        now * 1000 + seq
    }

    const PASSWD: &str =
        "root:x:0:0:root:/root:/bin/sh\ndeveloper:x:1000:1000:Dev:/home/developer:/bin/bash\n";
    const GROUP: &str = "root:x:0:\ndeveloper:x:1000:\nwheel:x:10:\n";

    /// What a supervisor of v0.3.0, which runs on after an update, gives the program
    /// of this version when it restarts its sandbox.
    #[test]
    fn the_boot_request_of_v0_3_0_is_read() {
        let request = |mounts: &str| {
            format!(
                r#"{{"sandbox_id":"i","rootfs_path":"/r","cpus":1,"memory_mb":512,"command":"sh",
                "command_args":[],"network_scope":"any","port_mappings":[],"mounts":{mounts},
                "dns":[],"gvproxy_socket":null,"runtime_mode":"next",
                "console":{{"stdin_fd":3,"stdout_fd":4,"stderr_fd":5,"tty":false}},
                "extra_mounts":[{{"tag":"agent","host_path":"/a","target":"/agent","readonly":false}}]}}"#
            )
        };
        let read = |mounts: &str| serde_json::from_str::<BootVmRequest>(&request(mounts));
        let old = read(r#"[["mount0","/data"]]"#).unwrap();
        assert_eq!(old.mounts, [("mount0".into(), "/data".into(), false)]);
        let now = read(r#"[["mount0","/data",true]]"#).unwrap();
        assert_eq!(now.mounts, [("mount0".into(), "/data".into(), true)]);
        let written = serde_json::to_string(&now).unwrap();
        assert!(written.contains(r#"["mount0","/data",true]"#), "{written}");
        assert!(read(r#"[["mount0"]]"#).is_err());
    }

    #[test]
    fn resolve_by_name() {
        let root = fixture_rootfs(PASSWD, GROUP);
        let (uid, gid, home) = resolve_guest_user(&root, "developer", None).unwrap();
        assert_eq!(uid, "1000");
        assert_eq!(gid.as_deref(), Some("1000"));
        assert_eq!(home.as_deref(), Some("/home/developer"));
    }

    #[test]
    fn resolve_numeric_uid_backfills_from_passwd() {
        let root = fixture_rootfs(PASSWD, GROUP);
        let (uid, gid, home) = resolve_guest_user(&root, "1000", None).unwrap();
        assert_eq!(uid, "1000");
        assert_eq!(gid.as_deref(), Some("1000"));
        assert_eq!(home.as_deref(), Some("/home/developer"));
    }

    #[test]
    fn resolve_uid_colon_gid_numeric() {
        let root = fixture_rootfs(PASSWD, GROUP);
        let (uid, gid, _) = resolve_guest_user(&root, "1000:2000", None).unwrap();
        assert_eq!(uid, "1000");
        assert_eq!(gid.as_deref(), Some("2000"));
    }

    #[test]
    fn resolve_name_colon_groupname() {
        let root = fixture_rootfs(PASSWD, GROUP);
        let (uid, gid, home) = resolve_guest_user(&root, "developer:wheel", None).unwrap();
        assert_eq!(uid, "1000");
        assert_eq!(gid.as_deref(), Some("10"));
        assert_eq!(home.as_deref(), Some("/home/developer"));
    }

    #[test]
    fn home_override_wins() {
        let root = fixture_rootfs(PASSWD, GROUP);
        let (_, _, home) = resolve_guest_user(&root, "developer", Some("/custom")).unwrap();
        assert_eq!(home.as_deref(), Some("/custom"));
    }

    #[test]
    fn unknown_name_creates_user() {
        let root = fixture_rootfs(PASSWD, GROUP);
        let (uid, gid, home) = resolve_guest_user(&root, "nobody", None).unwrap();
        let host_uid = unsafe { libc::getuid() }.to_string();
        let host_gid = unsafe { libc::getgid() }.to_string();
        assert_eq!(uid, host_uid);
        assert_eq!(gid.as_deref(), Some(host_gid.as_str()));
        assert_eq!(home.as_deref(), Some("/home/nobody"));
        // The passwd entry must have been written back to the rootfs.
        let passwd = std::fs::read_to_string(root.join("etc/passwd")).unwrap();
        assert!(passwd.contains(&format!(
            "nobody:x:{host_uid}:{host_gid}::/home/nobody:/bin/sh"
        )));
        let group = std::fs::read_to_string(root.join("etc/group")).unwrap();
        assert!(group.contains(&format!("nobody:x:{host_gid}:")));
    }

    #[test]
    fn empty_spec_errors() {
        let root = fixture_rootfs(PASSWD, GROUP);
        assert!(resolve_guest_user(&root, "  ", None).is_err());
    }

    #[test]
    fn name_without_passwd_creates_user() {
        let dir = std::env::temp_dir().join(format!(
            "nanosb-nopasswd-{}-{}",
            std::process::id(),
            unique_nonce()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (uid, gid, home) = resolve_guest_user(&dir, "developer", None).unwrap();
        let host_uid = unsafe { libc::getuid() }.to_string();
        let host_gid = unsafe { libc::getgid() }.to_string();
        assert_eq!(uid, host_uid);
        assert_eq!(gid.as_deref(), Some(host_gid.as_str()));
        assert_eq!(home.as_deref(), Some("/home/developer"));
        // /etc/passwd and /etc/group must have been created.
        let passwd = std::fs::read_to_string(dir.join("etc/passwd")).unwrap();
        assert!(passwd.contains(&format!(
            "developer:x:{host_uid}:{host_gid}::/home/developer:/bin/sh"
        )));
    }

    #[test]
    fn created_user_gets_a_locked_shadow_entry_when_the_image_has_shadow() {
        let dir = std::env::temp_dir().join(format!(
            "nanosb-shadow-{}-{}",
            std::process::id(),
            unique_nonce()
        ));
        std::fs::create_dir_all(dir.join("etc")).unwrap();
        std::fs::write(dir.join("etc/shadow"), "root:*:19000:0:99999:7:::").unwrap();
        resolve_guest_user(&dir, "developer", None).unwrap();
        let shadow = std::fs::read_to_string(dir.join("etc/shadow")).unwrap();
        assert!(shadow.starts_with("root:*:19000:0:99999:7:::\n"));
        assert!(shadow.contains("\ndeveloper:*:"));

        // An image without /etc/shadow is left without one.
        let bare = dir.join("bare");
        std::fs::create_dir_all(&bare).unwrap();
        resolve_guest_user(&bare, "developer", None).unwrap();
        assert!(!bare.join("etc/shadow").exists());
    }

    #[test]
    fn numeric_uid_without_passwd_still_works() {
        let dir = std::env::temp_dir().join(format!(
            "nanosb-nopasswd2-{}-{}",
            std::process::id(),
            unique_nonce()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let (uid, gid, home) = resolve_guest_user(&dir, "1000", None).unwrap();
        assert_eq!(uid, "1000");
        assert_eq!(gid, None);
        assert_eq!(home, None);
    }

    #[test]
    fn clone_rootfs_copies_files_and_symlinks() {
        let base = std::env::temp_dir().join(format!(
            "nanosb-clone-{}-{}",
            std::process::id(),
            unique_nonce()
        ));
        let src = base.join("src");
        let dst = base.join("dst");
        std::fs::create_dir_all(src.join("sub")).unwrap();
        std::fs::write(src.join("f.txt"), b"hi").unwrap();
        std::fs::write(src.join("sub/g.txt"), b"there").unwrap();
        std::os::unix::fs::symlink("f.txt", src.join("link")).unwrap();

        clone_rootfs(&src, &dst).unwrap();

        assert_eq!(std::fs::read(dst.join("f.txt")).unwrap(), b"hi");
        assert_eq!(std::fs::read(dst.join("sub/g.txt")).unwrap(), b"there");
        assert!(std::fs::symlink_metadata(dst.join("link"))
            .unwrap()
            .file_type()
            .is_symlink());
        let _ = std::fs::remove_dir_all(&base);
    }

    fn fixture_rootfs_dir() -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "nanosb-patch-{}-{}",
            std::process::id(),
            unique_nonce()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn apply_patches_mkdir_text_copy_remove() {
        let root = fixture_rootfs_dir();
        let host_file = root.join("host-file.txt");
        std::fs::write(&host_file, b"from-host").unwrap();
        let host_dir = root.join("host-dir");
        std::fs::create_dir_all(&host_dir).unwrap();
        std::fs::write(host_dir.join("a.txt"), b"a").unwrap();

        let patches = vec![
            RootfsPatchConfig::Mkdir {
                path: "/etc/nanosb".to_string(),
                mode: Some(0o750),
            },
            RootfsPatchConfig::Text {
                path: "/etc/nanosb/hello.txt".to_string(),
                content: "hello".to_string(),
                mode: Some(0o600),
            },
            RootfsPatchConfig::CopyFile {
                from: host_file.to_string_lossy().to_string(),
                to: "/opt/copied.txt".to_string(),
                mode: None,
            },
            RootfsPatchConfig::CopyDir {
                from: host_dir.to_string_lossy().to_string(),
                to: "/opt/host-dir".to_string(),
            },
        ];
        apply_rootfs_patches(&root, &patches).unwrap();

        assert_eq!(
            std::fs::read(root.join("etc/nanosb/hello.txt")).unwrap(),
            b"hello"
        );
        assert_eq!(
            std::fs::read(root.join("opt/copied.txt")).unwrap(),
            b"from-host"
        );
        assert_eq!(
            std::fs::read(root.join("opt/host-dir/a.txt")).unwrap(),
            b"a"
        );
        assert!(root.join("etc/nanosb").is_dir());

        apply_rootfs_patches(
            &root,
            &[RootfsPatchConfig::Remove {
                path: "/opt/copied.txt".to_string(),
                recursive: false,
            }],
        )
        .unwrap();
        assert!(!root.join("opt/copied.txt").exists());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn apply_patches_rejects_path_escape() {
        let root = fixture_rootfs_dir();
        let err = apply_rootfs_patches(
            &root,
            &[RootfsPatchConfig::Text {
                path: "../escape.txt".to_string(),
                content: "x".to_string(),
                mode: None,
            }],
        )
        .unwrap_err();
        assert!(err.contains("escapes rootfs"), "{}", err);
        assert!(!root.parent().unwrap().join("escape.txt").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn materialize_scripts_writes_executable() {
        use std::os::unix::fs::PermissionsExt;
        let root = fixture_rootfs_dir();
        let scripts = HashMap::from([("run.sh".to_string(), "echo hi".to_string())]);
        materialize_scripts(&root, &scripts).unwrap();
        let path = root.join(".nanosb/scripts/run.sh");
        assert_eq!(std::fs::read(&path).unwrap(), b"echo hi");
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o755);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn materialize_scripts_rejects_path_traversal_name() {
        let root = fixture_rootfs_dir();
        let scripts = HashMap::from([("../evil".to_string(), "x".to_string())]);
        let err = materialize_scripts(&root, &scripts).unwrap_err();
        assert!(err.contains("invalid script name"), "{}", err);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn mounts_env_json_serializes_kinds_and_tags() {
        let mounts = vec![
            Mount::virtiofs("/host/ws".to_string(), "/workspace".to_string()),
            Mount::tmpfs("/dev/shm".to_string()),
            Mount {
                host_path: std::path::PathBuf::from("/host/secret"),
                container_path: "/etc/secret".to_string(),
                readonly: true,
                mount_type: MountType::Bind,
                file: true,
                disk_image: None,
                fstype: None,
                options: vec!["noexec".to_string()],
                uid: Some(1000),
                gid: None,
            },
            Mount {
                host_path: std::path::PathBuf::from("/host/data.img"),
                container_path: "/mnt/data".to_string(),
                readonly: false,
                mount_type: MountType::Bind,
                file: false,
                disk_image: Some("qcow2".to_string()),
                fstype: Some("ext4".to_string()),
                options: Vec::new(),
                uid: None,
                gid: None,
            },
        ];
        // Only the Windows driver asks for a share's root to be given away.
        let extra = [ExtraMount {
            tag: "state".into(),
            host_path: "/host/state".into(),
            target: "/state".into(),
            readonly: false,
            give: true,
        }];
        let disk_root = disk_mounts_plan(&extra, &mounts);
        assert_eq!(disk_root.as_array().unwrap().len(), 6);
        assert!(!disk_root.to_string().contains("give_root"));

        let value = mounts_env_json(&mounts);
        let json = serde_json::to_string(&value).unwrap();
        let parsed: Vec<serde_json::Value> = serde_json::from_str(&json).unwrap();

        assert_eq!(parsed.len(), 5);
        let first = parsed[0].as_object().unwrap();
        assert_eq!(first.get("target").unwrap().as_str().unwrap(), "/workspace");
        assert_eq!(first.get("kind").unwrap().as_str().unwrap(), "virtiofs");
        assert_eq!(first.get("tag").unwrap().as_str().unwrap(), "mount0");
        assert!(!first.get("readonly").unwrap().as_bool().unwrap());

        let tmpfs = parsed[1].as_object().unwrap();
        assert_eq!(tmpfs.get("kind").unwrap().as_str().unwrap(), "tmpfs");
        assert!(tmpfs.get("source").is_none());

        // The file's own share, then the file out of it.
        assert_eq!(parsed[2]["target"], "/.nanosb/mnt/mount1");
        assert_eq!(parsed[2]["kind"], "virtiofs");
        assert_eq!(parsed[2]["tag"], "mount1");
        assert_eq!(parsed[2]["readonly"], true);
        assert_eq!(parsed[3]["source"], "/.nanosb/mnt/mount1/secret");
        let file = parsed[3].as_object().unwrap();
        assert_eq!(file.get("kind").unwrap().as_str().unwrap(), "file");
        assert_eq!(file.get("tag").unwrap().as_str().unwrap(), "mount1");
        assert!(file.get("readonly").unwrap().as_bool().unwrap());
        assert_eq!(file.get("uid").unwrap().as_u64().unwrap(), 1000);
        assert_eq!(
            file.get("options").unwrap().as_array().unwrap()[0]
                .as_str()
                .unwrap(),
            "noexec"
        );

        let disk = parsed[4].as_object().unwrap();
        assert_eq!(disk.get("kind").unwrap().as_str().unwrap(), "disk");
        assert_eq!(disk.get("tag").unwrap().as_str().unwrap(), "disk0");
        assert_eq!(disk.get("fstype").unwrap().as_str().unwrap(), "ext4");
    }

    #[test]
    fn private_env_file_is_owner_only_even_when_replacing() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("env");
        std::fs::write(&path, b"OLD=1\0").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644)).unwrap();
        write_private_env_file(&path, b"K=v\0").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
        assert_eq!(std::fs::read(&path).unwrap(), b"K=v\0");
        std::fs::remove_file(&path).unwrap();
        write_private_env_file(&path, b"").unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn workload_scrub_env_lists_only_docker_auth() {
        let mut env = HashMap::from([
            ("API_KEY".to_string(), "secret".to_string()),
            ("PATH".to_string(), "/bin".to_string()),
        ]);
        // Sandbox secrets are meant for the workload: nothing to scrub.
        assert_eq!(workload_scrub_env(&env), None);
        env.insert(crate::config::DOCKER_AUTH_ENV.to_string(), "[]".to_string());
        assert_eq!(
            workload_scrub_env(&env).as_deref(),
            Some("KRUN_SCRUB_ENV=NANOSB_DOCKER_AUTH")
        );
    }

    #[test]
    fn monitor_cgroups_lists_the_cheap_controllers_unless_docker_is_on() {
        // No Docker: memory and io stay off for the workload's cgroups.
        let mut env = HashMap::from([("PATH".to_string(), "/bin".to_string())]);
        assert_eq!(
            monitor_cgroups_env(&env).as_deref(),
            Some("KRUN_MONITOR_CGROUPS=cpuset,pids")
        );
        // A Docker section that is off counts as no Docker.
        let mut docker = DockerConfig::default();
        let (key, json) = docker_guest_env(Some(&docker), &mut HashMap::new()).unwrap();
        env.insert(key, json);
        assert_eq!(
            monitor_cgroups_env(&env).as_deref(),
            Some("KRUN_MONITOR_CGROUPS=cpuset,pids")
        );
        // Docker on: the variable is not set, so init enables every controller.
        docker.enabled = true;
        let (key, json) = docker_guest_env(Some(&docker), &mut HashMap::new()).unwrap();
        env.insert(key, json);
        assert_eq!(monitor_cgroups_env(&env), None);
    }

    #[test]
    fn the_relay_runs_from_the_resident_agent_or_the_agent_share() {
        let share = ExtraMount {
            tag: crate::config::AGENT_BIN_MOUNT_TAG.to_string(),
            host_path: "/sb/agent-bin".to_string(),
            target: "/.nanosb-bin".to_string(),
            readonly: true,
            give: false,
        };
        let other = ExtraMount {
            tag: "agent".to_string(),
            host_path: "/sb/agent".to_string(),
            target: "/agent".to_string(),
            readonly: false,
            give: false,
        };
        // Disk mode: the boot agent, whatever is configured.
        assert_eq!(
            relay_agent(true, None, &[]).as_deref(),
            Some(super::super::disk_boot::GUEST_AGENT)
        );
        // Directory root: the resident exec agent first.
        assert_eq!(
            relay_agent(false, Some("/x/exec-agent"), std::slice::from_ref(&share)).as_deref(),
            Some("/x/exec-agent")
        );
        // The agent as PID 1, or no exec channel: from its share.
        assert_eq!(
            relay_agent(false, None, &[other.clone(), share]).as_deref(),
            Some("/.nanosb-bin/exec-agent")
        );
        // No agent in the VM: none (the boot then refuses a monitored start).
        assert_eq!(relay_agent(false, None, &[other]), None);
    }

    #[test]
    fn boot_env_file_path_comes_from_the_agent_mount() {
        let mount = |tag: &str, host: &str| ExtraMount {
            tag: tag.to_string(),
            host_path: host.to_string(),
            target: format!("/{tag}"),
            readonly: false,
            give: false,
        };
        assert_eq!(boot_env_file_host_path(&[mount("data", "/d")]), None);
        assert_eq!(
            boot_env_file_host_path(&[mount("data", "/d"), mount("agent", "/sb/agent")]),
            Some(PathBuf::from("/sb/agent/env"))
        );
    }

    #[test]
    fn remove_boot_env_file_tolerates_a_missing_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("env");
        write_private_env_file(&path, b"K=v\0").unwrap();
        remove_boot_env_file(&path);
        assert!(!path.exists());
        // Already unlinked by the guest init: still a no-op, no panic.
        remove_boot_env_file(&path);
        assert!(!path.exists());
    }

    #[test]
    fn docker_auth_dropped_without_boot_env_file() {
        let auth_env = || {
            HashMap::from([
                (
                    crate::config::DOCKER_AUTH_ENV.to_string(),
                    "[{\"password\":\"p\"}]".to_string(),
                ),
                ("KEEP".to_string(), "1".to_string()),
            ])
        };
        let agent = ExtraMount {
            tag: "agent".to_string(),
            host_path: "/tmp/a".to_string(),
            target: "/agent".to_string(),
            readonly: false,
            give: false,
        };

        // Next mode with the agent mount: the env file carries it; kept.
        let mut env = auth_env();
        assert!(
            drop_docker_auth_without_env_file(&mut env, "next", std::slice::from_ref(&agent))
                .is_none()
        );
        assert!(env.contains_key(crate::config::DOCKER_AUTH_ENV));

        // Next mode without the agent mount: dropped.
        let mut env = auth_env();
        assert!(drop_docker_auth_without_env_file(&mut env, "next", &[]).is_some());
        assert!(!env.contains_key(crate::config::DOCKER_AUTH_ENV));
        assert!(env.contains_key("KEEP"));

        // Legacy mode: dropped even with an agent mount.
        let mut env = auth_env();
        let reason = drop_docker_auth_without_env_file(&mut env, "legacy", &[agent]).unwrap();
        assert!(reason.contains("legacy"), "{reason}");
        assert!(!env.contains_key(crate::config::DOCKER_AUTH_ENV));

        // No credentials: nothing to do.
        let mut env = HashMap::new();
        assert!(drop_docker_auth_without_env_file(&mut env, "legacy", &[]).is_none());
    }

    #[test]
    fn docker_guest_env_none_when_docker_absent() {
        assert!(docker_guest_env(None, &mut HashMap::new()).is_none());
    }

    #[test]
    fn docker_guest_env_routes_registry_auths_out_of_nanosb_docker() {
        let mut docker = DockerConfig {
            enabled: true,
            ..Default::default()
        };
        docker
            .registry_auths
            .push(crate::config::DockerRegistryAuth {
                host: "ghcr.io".to_string(),
                username: "u".to_string(),
                password: "s3cr3t".to_string(),
            });
        let mut env = HashMap::new();
        let (key, json) = docker_guest_env(Some(&docker), &mut env).expect("docker env pair");
        assert_eq!(key, "NANOSB_DOCKER");
        assert!(!json.contains("s3cr3t"), "{json}");
        assert!(!json.contains("registry_auths"), "{json}");
        assert!(env
            .get(crate::config::DOCKER_AUTH_ENV)
            .is_some_and(|v| v.contains("s3cr3t")));
        assert_eq!(
            env.get("DOCKER_CONFIG").map(String::as_str),
            Some(crate::config::DOCKER_CONFIG_DIR)
        );
    }

    #[test]
    fn docker_guest_env_json_when_docker_present() {
        let docker = DockerConfig {
            enabled: true,
            runtime: crate::config::DockerRuntime::Podman,
            storage_driver: crate::config::DockerStorageDriver::FuseOverlayfs,
            data_size_bytes: 42 * 1024 * 1024 * 1024,
            network: crate::config::DockerNetwork::Bridge,
            daemon_json: HashMap::from([(
                "log-driver".to_string(),
                serde_json::Value::String("json-file".to_string()),
            )]),
            preload_images: vec!["busybox:latest".to_string()],
            rootless: true,
            socket: "/run/docker.sock".to_string(),
            registry_auths: Vec::new(),
        };

        let mut env = HashMap::new();
        let (key, json) = docker_guest_env(Some(&docker), &mut env).expect("docker env pair");
        assert!(env.is_empty());
        assert_eq!(key, "NANOSB_DOCKER");
        let back: DockerConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(back, docker);
    }

    #[test]
    fn docker_host_env_none_when_disabled() {
        let docker = DockerConfig {
            enabled: false,
            ..Default::default()
        };
        assert!(docker_host_env(Some(&docker)).is_none());
    }

    #[test]
    fn docker_host_env_none_when_absent() {
        assert!(docker_host_env(None).is_none());
    }

    #[test]
    fn docker_host_env_set_when_enabled() {
        let docker = DockerConfig {
            enabled: true,
            socket: "/run/docker.sock".to_string(),
            ..Default::default()
        };
        let (key, value) = docker_host_env(Some(&docker)).expect("docker host env pair");
        assert_eq!(key, "DOCKER_HOST");
        assert_eq!(value, "unix:///run/docker.sock");
    }

    /// The firmware loaded by its full path answers a later bare-name
    /// `dlopen` from another folder: what a hardened-runtime helper relies
    /// on, as it may not load from the CWD.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_firmware_loaded_by_path_answers_its_bare_name() {
        const NAME: &str = "libnanosb-test-fw.dylib";
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("fw.c");
        std::fs::write(&src, "int nanosb_test_fw(void) { return 1; }\n").unwrap();
        let lib = dir.path().join(NAME);
        let built = std::process::Command::new("cc")
            .args(["-dynamiclib", "-install_name", NAME, "-o"])
            .arg(&lib)
            .arg(&src)
            .status()
            .unwrap();
        assert!(built.success());
        assert!(load_firmware(Path::new(NAME)).is_err());
        load_firmware(&lib).unwrap();
        load_firmware(Path::new(NAME)).unwrap();
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn a_missing_firmware_is_an_error_naming_it() {
        let err = load_firmware(Path::new("/nonexistent/libkrunfw.5.dylib")).unwrap_err();
        assert!(err.contains("/nonexistent/libkrunfw.5.dylib"), "{err}");
    }
}

#[cfg(test)]
mod guest_sysctl_tests {
    use super::{printable_cmdline, GUEST_SYSCTLS};

    #[test]
    fn hardening_sysctls_are_valid_kernel_parameters() {
        let keys: Vec<&str> = GUEST_SYSCTLS
            .iter()
            .map(|s| s.split_once('=').unwrap().0)
            .collect();
        for want in [
            "sysctl.kernel.unprivileged_bpf_disabled",
            "sysctl.kernel.perf_event_paranoid",
            "sysctl.vm.unprivileged_userfaultfd",
            "sysctl.kernel.dmesg_restrict",
            "sysctl.kernel.kptr_restrict",
            "sysctl.kernel.io_uring_disabled",
        ] {
            assert!(keys.contains(&want), "{want}");
        }
        for s in GUEST_SYSCTLS {
            // One space-free token that survives the cmdline filter as is.
            assert_eq!(printable_cmdline(s), *s);
            assert!(!s.contains(' '));
        }
        // Well inside the x86 2048-byte command line.
        assert!(GUEST_SYSCTLS.iter().map(|s| s.len() + 1).sum::<usize>() < 256);
    }
}

#[cfg(test)]
mod network_flag_tests {
    use super::BootVmRequest;

    #[test]
    fn an_older_boot_request_keeps_networking_on() {
        let mut v = serde_json::to_value(BootVmRequest {
            network_enabled: false,
            ..serde_json::from_value(serde_json::json!({
                "sandbox_id": "s", "rootfs_path": "/r", "cpus": 1, "memory_mb": 64,
                "command": "/bin/true", "command_args": [], "network_scope": "public",
                "port_mappings": [], "mounts": [], "dns": []
            }))
            .unwrap()
        })
        .unwrap();
        assert_eq!(v["network_enabled"], false);
        v.as_object_mut().unwrap().remove("network_enabled");
        let older: BootVmRequest = serde_json::from_value(v).unwrap();
        assert!(
            older.network_enabled,
            "absent means the old behaviour (TSI allowed)"
        );
    }
}
