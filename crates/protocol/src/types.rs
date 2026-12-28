//! Shared protocol types.
//!
//! These are the language-neutral types that cross the wire between the helper
//! and every SDK. They intentionally do **not** depend on the runtime crate so
//! that `nanosb-protocol` stays a leaf dependency.

use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};

/// Sandbox lifecycle state as reported by the helper.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Starting,
    Running,
    Stopped,
    Error,
}

/// A summarised view of a sandbox (`get` / `list`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxInfo {
    pub name: String,
    pub state: SandboxState,
    pub image: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_code: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub started_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub config_hash: Option<String>,
    /// Lightweight handle mode: read-only handles are not backed by a live VM.
    #[serde(default)]
    pub detached: bool,
    /// Ephemeral sandboxes are removed automatically when they stop.
    #[serde(default)]
    pub ephemeral: bool,
    #[serde(default)]
    pub labels: HashMap<String, String>,
    /// The VM is paused (`pause`): `state` still reads `running`, so a client
    /// that does not know this field keeps decoding. Left out when false, and
    /// by a helper that does not report it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub paused: bool,
    /// A snapshot of the running sandbox is being taken (`paused` is then
    /// false: `pause` and `resume` are refused). Left out when false, and by
    /// an older helper.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub snapshotting: bool,
    /// Its VM is suspended for that snapshot's copy, right now.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub held: bool,
}

/// Result of a buffered command execution.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    #[serde(default)]
    pub duration_ms: u64,
}

/// Which output stream a chunk came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Stream {
    Stdout,
    Stderr,
}

/// A single entry returned by `fs.list`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    #[serde(default)]
    pub is_symlink: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

/// Metadata returned by `fs.stat`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsStat {
    pub path: String,
    pub is_dir: bool,
    #[serde(default)]
    pub is_symlink: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_ms: Option<u64>,
}

/// Resource usage snapshot returned by `metrics`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    /// CPU use since the last sample, in percent of **one** CPU: a sandbox
    /// with two vCPUs, both busy, is at 200. See [`Metrics::cpu_share`].
    #[serde(default)]
    pub cpu_percent: f64,
    /// The sandbox's vCPUs; 0 from a runtime that does not say.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub cpus: u32,
    /// The host memory the sandbox takes: its VM process's resident memory,
    /// with the guest's file cache and what the guest freed (Windows: as
    /// `guest_memory_used_bytes`).
    #[serde(default)]
    pub memory_used_bytes: u64,
    /// What the programs in the sandbox use: the guest's memory without what
    /// it can free at once. `None` when the guest does not answer.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub guest_memory_used_bytes: Option<u64>,
    /// The sandbox's memory size.
    #[serde(default)]
    pub memory_total_bytes: u64,
    /// What the sandbox's folder takes on the host's disk.
    #[serde(default)]
    pub disk_used_bytes: u64,
    #[serde(default)]
    pub disk_total_bytes: u64,
    #[serde(default)]
    pub net_rx_bytes: u64,
    #[serde(default)]
    pub net_tx_bytes: u64,
    #[serde(default)]
    pub timestamp_ms: u64,
}

impl Metrics {
    /// CPU use in percent of all the sandbox's vCPUs, 0 to 100. The VM's own
    /// work for its devices can go over what its vCPUs can do: that is 100.
    pub fn cpu_share(&self) -> f64 {
        (self.cpu_percent / f64::from(self.cpus.max(1))).clamp(0.0, 100.0)
    }
}

fn is_zero(n: &u32) -> bool {
    *n == 0
}

/// A structured log line returned by `logs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogLine {
    /// Monotonic cursor the client passes back to resume after this line.
    pub cursor: u64,
    #[serde(default)]
    pub timestamp_ms: u64,
    pub source: LogSource,
    pub data: String,
}

/// Origin of a log line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogSource {
    Stdout,
    Stderr,
    Pty,
    System,
}

/// Mount specification in a create request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MountSpec {
    /// Host path (bind / virtiofs) or image-backed volume name.
    pub host_path: String,
    /// Mount point inside the guest.
    pub guest_path: String,
    #[serde(default)]
    pub readonly: bool,
    #[serde(default)]
    pub mount_type: MountType,
    /// Guest file mount (host path is a file, not a directory).
    #[serde(default)]
    pub file: bool,
    /// tmpfs mount (host_path ignored).
    #[serde(default)]
    pub tmpfs: bool,
    /// Disk-image format (`raw`/`qcow2`/`vmdk`); `host_path` is the image file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_image: Option<String>,
    /// Filesystem type used to mount a disk-image mount (e.g. `ext4`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,
    /// Mount options such as `noexec`, `nosuid`, `nodev`.
    #[serde(default)]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,
}

impl MountSpec {
    pub fn bind(host: impl Into<String>, guest: impl Into<String>) -> Self {
        Self {
            host_path: host.into(),
            guest_path: guest.into(),
            readonly: false,
            mount_type: MountType::Bind,
            file: false,
            tmpfs: false,
            disk_image: None,
            fstype: None,
            options: Vec::new(),
            uid: None,
            gid: None,
        }
    }

    pub fn virtiofs(host: impl Into<String>, guest: impl Into<String>) -> Self {
        Self {
            mount_type: MountType::Virtiofs,
            ..Self::bind(host, guest)
        }
    }
}

/// Backing type for a mount.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MountType {
    #[default]
    Bind,
    Virtiofs,
    Tmpfs,
}

/// An inbound published port (WS5 config surface).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PortPublish {
    pub host_port: u16,
    pub container_port: u16,
    #[serde(default = "default_protocol_str")]
    pub protocol: String,
    /// Explicit host bind address; loopback by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_address: Option<String>,
}

fn default_protocol_str() -> String {
    "tcp".to_string()
}

impl PortPublish {
    pub fn tcp(host: u16, container: u16) -> Self {
        Self {
            host_port: host,
            container_port: container,
            protocol: "tcp".to_string(),
            bind_address: None,
        }
    }

    pub fn udp(host: u16, container: u16) -> Self {
        Self {
            protocol: "udp".to_string(),
            ..Self::tcp(host, container)
        }
    }
}

/// Networking config surface (WS5). The enforcement engine is Epic 3; here we
/// only carry the configuration through the protocol.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NetworkSpec {
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scope: Option<String>,
    #[serde(default)]
    pub publish: Vec<PortPublish>,
    #[serde(default)]
    pub dns: Vec<String>,
    #[serde(default)]
    pub dns_zones: HashMap<String, String>,
    /// Opaque policy-config passthrough (validated by Epic 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<serde_json::Value>,
}

impl Default for NetworkSpec {
    /// Mirror the serde default: networking is enabled unless explicitly disabled.
    fn default() -> Self {
        Self {
            enabled: default_true(),
            mode: None,
            scope: None,
            publish: Vec::new(),
            dns: Vec::new(),
            dns_zones: HashMap::new(),
            policy: None,
        }
    }
}

fn default_true() -> bool {
    true
}

/// A POSIX resource limit applied to executions.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Rlimit {
    pub resource: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub soft: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hard: Option<u64>,
}

/// Image pull policy.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PullPolicy {
    /// Ask the registry for a newer image when its last word is older than
    /// `NANOSB_IMAGE_MAX_AGE_SECS`; without an answer, use the image that is here.
    #[default]
    Always,
    /// Use the image that is here, however old; pull it only if it is not here, or not
    /// whole.
    Missing,
    /// Never ask and never pull; fail if the image is not here, or not whole.
    Never,
}

/// A named volume backed by a host directory.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeSpec {
    pub name: String,
    /// Host directory backing the volume (`dir`-backed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    /// Disk-image volume (`raw`/`qcow2`/`vmdk`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
}

/// A resolved volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeInfo {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_image: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quota_bytes: Option<u64>,
    #[serde(default)]
    pub used_bytes: u64,
}

/// A named secret entry. Values are never returned (`value` is always empty in
/// responses) and never persisted to disk.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretEntry {
    pub key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub value: Option<String>,
}

/// Metadata for a snapshot of a sandbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotInfo {
    pub id: String,
    pub sandbox: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<String>,
    /// Path to the snapshot on the host.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// Optional integrity hash of the snapshot manifest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hash: Option<String>,
    #[serde(default)]
    pub created_at_ms: u64,
    /// Whether memory/process state was captured (currently always false).
    #[serde(default)]
    pub includes_memory: bool,
    /// What the user should know: the last changes may be missing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub notice: Option<String>,
}

/// A cached OCI image (`images` capability, helper-only).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageInfo {
    /// Fully-qualified reference, e.g. `docker.io/library/alpine:3.20`.
    pub reference: String,
    /// Manifest digest (`sha256:…`) recorded at pull time.
    pub digest: String,
    /// Sum of the image's (compressed) layer sizes.
    pub size_bytes: u64,
    /// When the image was pulled (Unix ms).
    pub pulled_at_ms: u64,
    /// Names of sandboxes (running or stopped) whose config uses this image.
    #[serde(default)]
    pub used_by: Vec<String>,
    /// `used_by` may be incomplete: a sandbox dir has no readable
    /// `config.json` (a create in progress, a half-written file), so the
    /// helper cannot tell which image it uses. Removal still refuses.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub used_by_unknown: bool,
}

/// One `image_pull` progress frame: bytes of one layer received so far.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagePullProgress {
    /// Layer (or config blob) digest.
    pub layer: String,
    /// Bytes received so far for this layer.
    pub current: u64,
    /// Expected size of this layer in bytes (0 when unknown).
    pub total: u64,
    /// This layer is complete (downloaded and verified, or already cached).
    pub done: bool,
}

/// Result of `image_prune`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagePruneResult {
    /// References of the removed images.
    pub removed: Vec<String>,
    /// Bytes actually freed on disk.
    pub freed_bytes: u64,
}

/// How the guest rootfs is sourced (Epic 5 §4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootfsKind {
    /// Boot from the OCI `image` (default).
    #[default]
    Oci,
    /// Boot directly from a host directory (no OCI pull/extract).
    LocalDir,
    /// Boot from a disk-image file attached as a block device.
    DiskImage,
}

/// A non-OCI rootfs source. Only meaningful when
/// [`SandboxSpec::rootfs`] is set.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RootfsSpec {
    pub kind: RootfsKind,
    /// Host path: a directory (`local_dir`) or a disk-image file (`disk_image`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The file system of a `disk_image` rootfs: `ext4`, `ext3` or `ext2`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,
    /// Disk-image format: `raw` (default), `qcow2`, or `vmdk`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    /// Has to be `true` for a `disk_image`, which is never written to.
    #[serde(default)]
    pub read_only: bool,
}

/// A pre-boot patch applied to the rootfs before the VM boots (Epic 5 §4.8).
///
/// Patches are applied host-side against the extracted rootfs directory and
/// never touch the source image. `from`/`to`/`path` are host paths relative to
/// the rootfs unless absolute.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RootfsPatch {
    /// Create a directory (parents created as needed).
    Mkdir {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    /// Write/replace a text file.
    Text {
        path: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    /// Copy a single host file into the rootfs.
    CopyFile {
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    /// Recursively copy a host directory into the rootfs.
    CopyDir { from: String, to: String },
    /// Remove a path from the rootfs.
    Remove {
        path: String,
        #[serde(default)]
        recursive: bool,
    },
}

/// Per-sandbox registry configuration (Epic 5 §4.8). Mirrors the runtime
/// `RegistryConfig`: allow insecure HTTP / skip TLS verification for a host,
/// with optional credentials.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RegistrySpec {
    /// Registry hostname, e.g. `ghcr.io` or `localhost:5050`.
    pub host: String,
    #[serde(default)]
    pub insecure: bool,
    #[serde(default)]
    pub skip_tls_verify: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub username: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<String>,
}

/// Stat virtualization mode (Epic 5 §4.6).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StatVirtualization {
    /// Report normalized synthetic uid/gid/mode.
    Strict,
    /// Report host values with sensitive fields masked (default).
    #[default]
    Relaxed,
    /// Report raw guest values (no virtualization).
    Off,
}

/// Guest security profile (Epic 5 §4.8).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecurityProfile {
    /// Default profile: standard guest capabilities.
    #[default]
    Default,
    /// Restricted profile: drop capabilities and tighten confinement.
    Restricted,
}

/// A modification request for a live sandbox.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ModifySpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idle_timeout_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_duration_secs: Option<u64>,
    #[serde(default)]
    pub labels: HashMap<String, String>,
}

/// In-guest OCI security context (Epic 9 C6 / #162).
///
/// This build enforces **no** in-guest seccomp / capabilities / apparmor, so
/// the honest contract is fail-closed: any security-sensitive field the guest
/// cannot enforce is rejected at create with a typed `unsupported` error.
/// `run_as_user` is always allowed — the guest supports dropping to a user.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, Default)]
pub struct SecurityContext {
    #[serde(default)]
    pub capabilities: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seccomp_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub apparmor_profile: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_new_privileges: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_as_user: Option<String>,
}

impl SecurityContext {
    /// Fail-closed: return `Some(field_name)` for the first security-sensitive
    /// field this runtime cannot enforce in-guest. An empty/default context
    /// (`capabilities` empty, all others None) is accepted.
    pub fn unenforced_field(&self) -> Option<&'static str> {
        if !self.capabilities.is_empty() {
            return Some("capabilities");
        }
        if self
            .seccomp_profile
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            return Some("seccomp_profile");
        }
        if self
            .apparmor_profile
            .as_deref()
            .is_some_and(|s| !s.is_empty())
        {
            return Some("apparmor_profile");
        }
        if self.no_new_privileges == Some(true) {
            return Some("no_new_privileges");
        }
        None
    }
}

/// Docker runtime engine to run inside the VM (Epic 7 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockerRuntime {
    #[default]
    Dockerd,
    Podman,
    Containerd,
}

/// Lifecycle state of the in-VM Docker daemon, as reported by the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DockerState {
    Starting,
    Ready,
    Restarting,
    Failed,
    Stopped,
}

/// Docker daemon status the guest writes to `/run/nanosb/docker-status.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DockerStatus {
    pub state: DockerState,
    /// Failure reason when `state` is `failed` (or the last restart cause).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    /// Restarts attempted so far.
    #[serde(default)]
    pub restarts: u32,
    /// Milliseconds since the UNIX epoch at the time of the write.
    pub updated_ms: u64,
}

/// Storage driver for the in-VM Docker daemon (Epic 7 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockerStorageDriver {
    #[default]
    Overlay2,
    Vfs,
    #[serde(rename = "fuse-overlayfs")]
    FuseOverlayfs,
}

/// Network mode for the in-VM Docker daemon (Epic 7 D5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockerNetwork {
    #[default]
    Host,
    None,
    Bridge,
}

/// Docker-in-VM configuration (Epic 7 D5 + Epic 8 Tier 2). When `enabled`,
/// the host provisions a sparse ext4 data disk at `/var/lib/docker` and the
/// guest exec-agent starts and supervises `dockerd`; progress is reported as
/// [`DockerStatus`]. See `docs/decisions/docker-in-microvm.md`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DockerConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_docker_runtime")]
    pub runtime: DockerRuntime,
    #[serde(default = "default_docker_storage_driver")]
    pub storage_driver: DockerStorageDriver,
    #[serde(default = "default_docker_data_size")]
    pub data_size_bytes: u64,
    #[serde(default = "default_docker_network")]
    pub network: DockerNetwork,
    #[serde(default)]
    pub daemon_json: HashMap<String, serde_json::Value>,
    #[serde(default)]
    pub preload_images: Vec<String>,
    #[serde(default)]
    pub rootless: bool,
    #[serde(default = "default_docker_socket")]
    pub socket: String,
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            runtime: DockerRuntime::Dockerd,
            storage_driver: DockerStorageDriver::Overlay2,
            data_size_bytes: default_docker_data_size(),
            network: DockerNetwork::Host,
            daemon_json: HashMap::new(),
            preload_images: Vec::new(),
            rootless: false,
            socket: default_docker_socket(),
        }
    }
}

fn default_docker_runtime() -> DockerRuntime {
    DockerRuntime::Dockerd
}
fn default_docker_storage_driver() -> DockerStorageDriver {
    DockerStorageDriver::Overlay2
}
fn default_docker_data_size() -> u64 {
    20 * 1024 * 1024 * 1024
}
fn default_docker_network() -> DockerNetwork {
    DockerNetwork::Host
}
fn default_docker_socket() -> String {
    "/var/run/docker.sock".to_string()
}

/// Activity-monitoring layer. Also the (deprecated, ignored) `monitor.require`
/// entries.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MonitorSource {
    Net,
    Fs,
    Proc,
    Exec,
    Pty,
    Console,
}

/// Which monitoring layers run. `None` = not set by the sandbox: a host
/// policy default may fill it, otherwise the layer is on. `pty` `None` = decided
/// by the front door (on for the local CLI/TUI, off for the node agent / shim).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MonitorLayers {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub net: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fs: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proc: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exec: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pty: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub console: Option<bool>,
}

/// Wire shape of [`MonitorConfig`]: accepts the legacy top-level `pty` as an
/// alias for `layers.pty`.
#[derive(Deserialize)]
struct MonitorConfigRaw {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default)]
    pty: Option<bool>,
    #[serde(default)]
    layers: MonitorLayers,
    #[serde(default)]
    require: Vec<MonitorSource>,
    #[serde(default)]
    keep: bool,
    #[serde(default)]
    max_size_bytes: Option<u64>,
    #[serde(default)]
    redact_extra_patterns: Vec<String>,
}

impl TryFrom<MonitorConfigRaw> for MonitorConfig {
    type Error = String;

    fn try_from(r: MonitorConfigRaw) -> Result<Self, String> {
        let mut layers = r.layers;
        match (r.pty, layers.pty) {
            (Some(a), Some(b)) if a != b => {
                return Err("monitor.pty conflicts with monitor.layers.pty".into())
            }
            (Some(a), None) => layers.pty = Some(a),
            _ => {}
        }
        Ok(Self {
            enabled: r.enabled,
            layers,
            require: r.require,
            keep: r.keep,
            max_size_bytes: r.max_size_bytes,
            redact_extra_patterns: r.redact_extra_patterns,
        })
    }
}

/// Serialized shape of [`MonitorConfig`]: also emits the legacy top-level
/// `pty` (equal to `layers.pty`) so older supervisors keep honouring it.
#[derive(Serialize)]
struct MonitorConfigOut {
    enabled: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pty: Option<bool>,
    layers: MonitorLayers,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    require: Vec<MonitorSource>,
    keep: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    redact_extra_patterns: Vec<String>,
}

impl From<MonitorConfig> for MonitorConfigOut {
    fn from(m: MonitorConfig) -> Self {
        Self {
            enabled: m.enabled,
            pty: m.layers.pty,
            layers: m.layers,
            require: m.require,
            keep: m.keep,
            max_size_bytes: m.max_size_bytes,
            redact_extra_patterns: m.redact_extra_patterns,
        }
    }
}

/// Activity-monitoring configuration. Absent on the spec means defaults
/// (monitoring on, every layer on). See `docs/protocol/sandbox-spec.md`.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(try_from = "MonitorConfigRaw", into = "MonitorConfigOut")]
pub struct MonitorConfig {
    pub enabled: bool,
    /// Which layers run. The legacy top-level `pty` is read into `layers.pty`.
    pub layers: MonitorLayers,
    /// Deprecated and ignored: accepted so old specs still load.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub require: Vec<MonitorSource>,
    /// Keep the activity log after the sandbox is removed.
    pub keep: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_size_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub redact_extra_patterns: Vec<String>,
}

impl Default for MonitorConfig {
    fn default() -> Self {
        Self {
            enabled: true,
            layers: MonitorLayers::default(),
            require: Vec::new(),
            keep: false,
            max_size_bytes: None,
            redact_extra_patterns: Vec::new(),
        }
    }
}

/// A full sandbox creation specification.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SandboxSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub image: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_mb: Option<u32>,
    #[serde(default)]
    pub env: HashMap<String, String>,
    #[serde(default)]
    pub mounts: Vec<MountSpec>,
    #[serde(default)]
    pub network: NetworkSpec,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workdir: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub home: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub command: Option<String>,
    #[serde(default)]
    pub command_args: Vec<String>,
    #[serde(default)]
    pub rlimits: Vec<Rlimit>,
    #[serde(default)]
    pub labels: HashMap<String, String>,
    #[serde(default)]
    pub ephemeral: bool,
    #[serde(default)]
    pub pull_policy: PullPolicy,
    /// Named scripts materialised at `/.nanosb/scripts/<name>`.
    #[serde(default)]
    pub scripts: HashMap<String, String>,
    /// Start detached (helper owns the lifecycle).
    #[serde(default = "default_true")]
    pub detached: bool,
    /// Replace an existing sandbox of the same name.
    #[serde(default)]
    pub replace: bool,
    /// Guest hostname override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,
    /// Env keys sourced from the secret store (`env key` -> `secret key`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub secret_env: BTreeMap<String, String>,
    /// Named secret values supplied at create time (never persisted). Referenced
    /// by [`SandboxSpec::secret_env`] and [`SandboxSpec::env`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub secrets: Vec<SecretEntry>,
    /// Non-OCI rootfs source (local dir / disk image).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rootfs: Option<RootfsSpec>,
    /// Pre-boot rootfs patches applied host-side before the VM boots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<RootfsPatch>,
    /// Per-sandbox registry configuration (insecure / skip-TLS / credentials).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<RegistrySpec>,
    /// Stat virtualization mode. Accepted, and has no effect on any system yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_virtualization: Option<StatVirtualization>,
    /// Guest security profile.
    #[serde(default)]
    pub security_profile: SecurityProfile,
    /// In-guest OCI security context. This build enforces no in-guest
    /// seccomp/capabilities/apparmor; any unenforced field is rejected at
    /// create (see [`SecurityContext::unenforced_field`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub security: Option<SecurityContext>,
    /// Docker-in-VM configuration (Epic 7 D5). Absent means disabled; no runtime change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker: Option<DockerConfig>,
    /// Activity-monitoring configuration. Absent means defaults (monitoring on).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub monitor: Option<MonitorConfig>,
    /// Inline agent-native config files. Keys are guest-relative to the guest
    /// home (e.g. `.omo/omo.jsonc`); values are the raw file body. The host
    /// layer writes each file and mounts it at `<home>/<key>`.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub agent_config: HashMap<String, String>,
}

impl SandboxSpec {
    pub fn new(image: impl Into<String>) -> Self {
        Self {
            name: None,
            image: image.into(),
            cpus: None,
            memory_mb: None,
            env: HashMap::new(),
            mounts: Vec::new(),
            network: NetworkSpec::default(),
            workdir: None,
            timeout_secs: None,
            user: None,
            home: None,
            command: None,
            command_args: Vec::new(),
            rlimits: Vec::new(),
            labels: HashMap::new(),
            ephemeral: false,
            pull_policy: PullPolicy::default(),
            scripts: HashMap::new(),
            detached: true,
            replace: false,
            hostname: None,
            secret_env: BTreeMap::new(),
            secrets: Vec::new(),
            rootfs: None,
            patches: Vec::new(),
            registry: Vec::new(),
            stat_virtualization: None,
            security_profile: SecurityProfile::default(),
            security: None,
            docker: None,
            monitor: None,
            agent_config: HashMap::new(),
        }
    }
}

/// One paginated page of sandbox handles.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SandboxList {
    pub sandboxes: Vec<SandboxInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next_cursor: Option<String>,
}

/// A single decoded guest event, as re-emitted by the helper over NDJSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum GuestEvent {
    Started { pid: u32 },
    Stdout { data: String },
    Stderr { data: String },
    Exit { code: i32 },
    Error { message: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `paused` is additive: an older helper's info (no field) reads as not
    /// paused, a running one's is written without it, and a client that
    /// does not know it still decodes the state as `running`.
    #[test]
    fn paused_is_optional_and_left_out_when_false() {
        let old = r#"{"name":"a","state":"running","image":"alpine","labels":{}}"#;
        let mut info: SandboxInfo = serde_json::from_str(old).unwrap();
        assert!(!info.paused);
        assert!(!serde_json::to_string(&info).unwrap().contains("paused"));
        info.paused = true;
        let wire = serde_json::to_value(&info).unwrap();
        assert_eq!(wire["paused"], true);
        assert_eq!(wire["state"], "running");
        #[derive(serde::Deserialize)]
        struct OldInfo {
            state: SandboxState,
        }
        let back: OldInfo = serde_json::from_value(wire).unwrap();
        assert_eq!(back.state, SandboxState::Running);
    }

    #[test]
    fn sandbox_spec_new_fields_roundtrip() {
        let mut spec = SandboxSpec::new("alpine");
        spec.hostname = Some("box".into());
        spec.secret_env.insert("API_KEY".into(), "api-key".into());
        let s = serde_json::to_string(&spec).unwrap();
        let back: SandboxSpec = serde_json::from_str(&s).unwrap();
        assert_eq!(back.hostname.as_deref(), Some("box"));
        assert_eq!(
            back.secret_env.get("API_KEY").map(String::as_str),
            Some("api-key")
        );
    }

    #[test]
    fn sandbox_spec_legacy_json_still_parses() {
        // A create frame written before the additive fields must still decode.
        let legacy = r#"{"name":"a","image":"alpine","detached":true,"replace":false}"#;
        let spec: SandboxSpec = serde_json::from_str(legacy).unwrap();
        assert_eq!(spec.hostname, None);
        assert!(spec.secret_env.is_empty());
    }

    #[test]
    fn security_context_default_is_accepted() {
        assert_eq!(SecurityContext::default().unenforced_field(), None);
    }

    #[test]
    fn security_context_rejects_each_sensitive_field() {
        let ctx = SecurityContext {
            capabilities: vec!["NET_ADMIN".into()],
            ..Default::default()
        };
        assert_eq!(ctx.unenforced_field(), Some("capabilities"));

        let ctx = SecurityContext {
            seccomp_profile: Some("default".into()),
            ..Default::default()
        };
        assert_eq!(ctx.unenforced_field(), Some("seccomp_profile"));

        let ctx = SecurityContext {
            apparmor_profile: Some("docker-default".into()),
            ..Default::default()
        };
        assert_eq!(ctx.unenforced_field(), Some("apparmor_profile"));

        let ctx = SecurityContext {
            no_new_privileges: Some(true),
            ..Default::default()
        };
        assert_eq!(ctx.unenforced_field(), Some("no_new_privileges"));
    }

    #[test]
    fn security_context_run_as_user_is_allowed() {
        let ctx = SecurityContext {
            run_as_user: Some("1000".into()),
            ..Default::default()
        };
        assert_eq!(ctx.unenforced_field(), None);
    }

    #[test]
    fn security_context_empty_profile_strings_are_accepted() {
        let ctx = SecurityContext {
            seccomp_profile: Some(String::new()),
            apparmor_profile: Some(String::new()),
            no_new_privileges: Some(false),
            ..Default::default()
        };
        assert_eq!(ctx.unenforced_field(), None);
    }

    #[test]
    fn sandbox_spec_security_roundtrips() {
        let mut spec = SandboxSpec::new("alpine");
        spec.security = Some(SecurityContext {
            capabilities: vec!["NET_ADMIN".into()],
            seccomp_profile: Some("default".into()),
            apparmor_profile: None,
            no_new_privileges: Some(true),
            run_as_user: Some("1000".into()),
        });
        let s = serde_json::to_string(&spec).unwrap();
        let back: SandboxSpec = serde_json::from_str(&s).unwrap();
        let sec = back.security.as_ref().unwrap();
        assert_eq!(sec.capabilities, vec!["NET_ADMIN"]);
        assert_eq!(sec.seccomp_profile.as_deref(), Some("default"));
        assert_eq!(sec.no_new_privileges, Some(true));
        assert_eq!(sec.run_as_user.as_deref(), Some("1000"));
    }

    #[test]
    fn sandbox_spec_legacy_json_without_security_still_parses() {
        let legacy = r#"{"name":"a","image":"alpine","detached":true,"replace":false}"#;
        let spec: SandboxSpec = serde_json::from_str(legacy).unwrap();
        assert_eq!(spec.security, None);
    }

    #[test]
    fn sandbox_spec_agent_config_roundtrips() {
        let mut spec = SandboxSpec::new("alpine");
        spec.agent_config
            .insert(".omo/omo.jsonc".into(), "{\"categories\":{}}".into());
        let s = serde_json::to_string(&spec).unwrap();
        let back: SandboxSpec = serde_json::from_str(&s).unwrap();
        assert_eq!(
            back.agent_config.get(".omo/omo.jsonc").map(String::as_str),
            Some("{\"categories\":{}}")
        );
    }

    #[test]
    fn sandbox_spec_agent_config_defaults_empty() {
        let spec = SandboxSpec::new("alpine");
        assert!(spec.agent_config.is_empty());
        // Empty map is elided from the wire (skip_serializing_if).
        let s = serde_json::to_string(&spec).unwrap();
        assert!(!s.contains("agent_config"));
        let back: SandboxSpec = serde_json::from_str(&s).unwrap();
        assert!(back.agent_config.is_empty());
    }

    #[test]
    fn sandbox_spec_legacy_json_without_agent_config_still_parses() {
        let legacy = r#"{"name":"a","image":"alpine","detached":true,"replace":false}"#;
        let spec: SandboxSpec = serde_json::from_str(legacy).unwrap();
        assert!(spec.agent_config.is_empty());
    }

    #[test]
    fn network_spec_default_enables_egress() {
        assert!(NetworkSpec::default().enabled);
        assert!(SandboxSpec::new("alpine").network.enabled);
    }

    #[test]
    fn network_spec_explicit_disable_roundtrips() {
        let spec: NetworkSpec = serde_json::from_str(r#"{"enabled":false}"#).unwrap();
        assert!(!spec.enabled);
    }

    #[test]
    fn sandbox_spec_docker_roundtrips() {
        let mut daemon_json = HashMap::new();
        daemon_json.insert(
            "log-driver".into(),
            serde_json::Value::String("json-file".into()),
        );
        let original = DockerConfig {
            enabled: true,
            runtime: DockerRuntime::Podman,
            storage_driver: DockerStorageDriver::FuseOverlayfs,
            data_size_bytes: 42 * 1024 * 1024 * 1024,
            network: DockerNetwork::Bridge,
            daemon_json,
            preload_images: vec!["busybox:latest".into()],
            rootless: true,
            socket: "/run/docker.sock".to_string(),
        };
        let mut spec = SandboxSpec::new("alpine");
        spec.docker = Some(original.clone());
        let s = serde_json::to_string(&spec).unwrap();
        let back: SandboxSpec = serde_json::from_str(&s).unwrap();
        assert_eq!(back.docker, Some(original));
    }

    #[test]
    fn sandbox_spec_docker_partial_json_gets_epic_defaults() {
        let partial = r#"{"image":"alpine","docker":{"enabled":true}}"#;
        let spec: SandboxSpec = serde_json::from_str(partial).unwrap();
        let docker = spec.docker.as_ref().unwrap();
        assert!(docker.enabled);
        assert_eq!(docker.runtime, DockerRuntime::Dockerd);
        assert_eq!(docker.storage_driver, DockerStorageDriver::Overlay2);
        assert_eq!(docker.data_size_bytes, 20 * 1024 * 1024 * 1024);
        assert_eq!(docker.network, DockerNetwork::Host);
        assert!(!docker.rootless);
        assert_eq!(docker.socket, "/var/run/docker.sock");
    }

    #[test]
    fn sandbox_spec_docker_legacy_json_still_parses() {
        let legacy = r#"{"image":"alpine"}"#;
        let spec: SandboxSpec = serde_json::from_str(legacy).unwrap();
        assert_eq!(spec.docker, None);
    }

    #[test]
    fn docker_storage_driver_fuse_overlayfs_wire() {
        assert_eq!(
            serde_json::to_string(&DockerStorageDriver::FuseOverlayfs).unwrap(),
            "\"fuse-overlayfs\""
        );
    }

    #[test]
    fn docker_status_round_trips() {
        let st = DockerStatus {
            state: DockerState::Ready,
            error: None,
            restarts: 0,
            updated_ms: 1,
        };
        let json = serde_json::to_string(&st).unwrap();
        assert_eq!(json, r#"{"state":"ready","restarts":0,"updated_ms":1}"#);
        assert_eq!(serde_json::from_str::<DockerStatus>(&json).unwrap(), st);
    }

    /// A spec with every field populated, so nothing is elided by
    /// `skip_serializing_if`. Used by the schema drift guard.
    fn canonical_spec() -> SandboxSpec {
        let mut spec = SandboxSpec::new("alpine");
        spec.name = Some("demo".into());
        spec.cpus = Some(2);
        spec.memory_mb = Some(1024);
        spec.env.insert("FOO".into(), "bar".into());
        spec.mounts.push(MountSpec::bind("/host", "/guest"));
        spec.network = NetworkSpec {
            enabled: true,
            mode: Some("nat".into()),
            scope: Some("private".into()),
            publish: vec![PortPublish::tcp(8080, 80)],
            dns: vec!["1.1.1.1".into()],
            dns_zones: HashMap::new(),
            policy: None,
        };
        spec.workdir = Some("/work".into());
        spec.timeout_secs = Some(3600);
        spec.user = Some("1000".into());
        spec.home = Some("/home/user".into());
        spec.command = Some("python".into());
        spec.command_args = vec!["app.py".into()];
        spec.rlimits.push(Rlimit {
            resource: "nofile".into(),
            soft: Some(1024),
            hard: Some(2048),
        });
        spec.labels.insert("app".into(), "demo".into());
        spec.ephemeral = true;
        spec.pull_policy = PullPolicy::Missing;
        spec.scripts.insert("start".into(), "echo hi".into());
        spec.detached = false;
        spec.replace = true;
        spec.hostname = Some("box".into());
        spec.secret_env.insert("API_KEY".into(), "api-key".into());
        spec.secrets.push(SecretEntry {
            key: "api-key".into(),
            value: Some("s3cret".into()),
        });
        spec.rootfs = Some(RootfsSpec {
            kind: RootfsKind::LocalDir,
            path: Some("/rootfs".into()),
            fstype: None,
            format: None,
            read_only: true,
        });
        spec.patches.push(RootfsPatch::Mkdir {
            path: "/app".into(),
            mode: Some(0o755),
        });
        spec.registry.push(RegistrySpec {
            host: "ghcr.io".into(),
            insecure: false,
            skip_tls_verify: false,
            username: Some("u".into()),
            password: Some("p".into()),
        });
        spec.stat_virtualization = Some(StatVirtualization::Relaxed);
        spec.security_profile = SecurityProfile::Restricted;
        spec.security = Some(SecurityContext {
            capabilities: Vec::new(),
            seccomp_profile: None,
            apparmor_profile: None,
            no_new_privileges: None,
            run_as_user: Some("1000".into()),
        });
        spec.agent_config
            .insert(".omo/omo.jsonc".into(), "{}".into());
        spec.docker = Some(DockerConfig {
            enabled: true,
            ..Default::default()
        });
        spec.monitor = Some(MonitorConfig {
            enabled: true,
            layers: MonitorLayers {
                pty: Some(true),
                ..Default::default()
            },
            require: vec![MonitorSource::Net],
            keep: true,
            max_size_bytes: Some(33_554_432),
            redact_extra_patterns: vec!["ACME-[0-9]+".into()],
        });
        spec
    }

    /// The published JSON Schema (draft 2020-12) for the `create` wire type.
    /// Embedded at compile time so a drift between the schema and the Rust
    /// struct fails CI. See `docs/protocol/sandbox-spec.schema.json`.
    const SANDBOX_SPEC_SCHEMA: &str =
        include_str!("../../../docs/protocol/sandbox-spec.schema.json");

    #[test]
    fn sandbox_spec_schema_required_fields_match_struct() {
        let schema: serde_json::Value = serde_json::from_str(SANDBOX_SPEC_SCHEMA).unwrap();
        let spec = &schema["$defs"]["SandboxSpec"];
        // Only `image` is required: every other field is an `Option` or has a
        // serde default, so a minimal create is `{"image":"alpine"}`.
        assert_eq!(
            spec["required"],
            serde_json::json!(["image"]),
            "schema required fields drifted from SandboxSpec"
        );
    }

    #[test]
    fn sandbox_spec_schema_properties_match_struct() {
        let schema: serde_json::Value = serde_json::from_str(SANDBOX_SPEC_SCHEMA).unwrap();
        let props = schema["$defs"]["SandboxSpec"]["properties"]
            .as_object()
            .unwrap();

        // A fully-populated spec serializes every field (nothing is elided).
        let json = serde_json::to_value(canonical_spec()).unwrap();
        let obj = json.as_object().unwrap();

        // Every field the struct emits must be declared in the schema.
        for key in obj.keys() {
            assert!(
                props.contains_key(key),
                "schema is missing SandboxSpec property {key}"
            );
        }
        // Every schema property must be produced by the struct (no stale fields).
        for key in props.keys() {
            assert!(
                obj.contains_key(key),
                "schema has stale SandboxSpec property {key}"
            );
        }

        // Each declared property's type must match the serialized value.
        for (key, value) in obj {
            let prop = &props[key];
            match prop.get("type").and_then(|t| t.as_str()) {
                Some("string") => assert!(value.is_string(), "{key} should be a string"),
                Some("integer") => assert!(value.is_number(), "{key} should be an integer"),
                Some("boolean") => assert!(value.is_boolean(), "{key} should be a boolean"),
                Some("object") => assert!(value.is_object(), "{key} should be an object"),
                Some("array") => assert!(value.is_array(), "{key} should be an array"),
                Some(other) => panic!("unexpected schema type {other} for {key}"),
                None => {
                    if let Some(enum_vals) = prop.get("enum").and_then(|e| e.as_array()) {
                        assert!(
                            enum_vals.contains(value),
                            "{key} value {value} not in schema enum"
                        );
                    } else {
                        // A bare `$ref` (network, rootfs, security) is an object.
                        assert!(value.is_object(), "{key} should be an object");
                    }
                }
            }
        }
    }

    #[test]
    fn monitor_absent_is_none_and_not_serialized() {
        let spec: SandboxSpec = serde_json::from_str(r#"{"image":"x"}"#).unwrap();
        assert_eq!(spec.monitor, None);
        assert!(!serde_json::to_string(&spec).unwrap().contains("monitor"));
    }

    #[test]
    fn monitor_defaults_fill_in() {
        let spec: SandboxSpec =
            serde_json::from_str(r#"{"image":"x","monitor":{"require":["net","proc"]}}"#).unwrap();
        let m = spec.monitor.unwrap();
        assert!(m.enabled && m.layers.pty.is_none() && !m.keep);
        assert_eq!(m.require, vec![MonitorSource::Net, MonitorSource::Proc]);
    }

    #[test]
    fn monitor_round_trips() {
        let m = MonitorConfig {
            enabled: false,
            layers: MonitorLayers {
                proc: Some(false),
                pty: Some(false),
                ..Default::default()
            },
            require: vec![MonitorSource::Fs],
            keep: true,
            max_size_bytes: Some(33_554_432),
            redact_extra_patterns: vec!["ACME-[0-9]+".into()],
        };
        let json = serde_json::to_string(&m).unwrap();
        assert_eq!(serde_json::from_str::<MonitorConfig>(&json).unwrap(), m);
    }

    #[test]
    fn spec_monitor_layers_round_trip() {
        let mut spec = SandboxSpec::new("x");
        spec.monitor = Some(MonitorConfig {
            layers: MonitorLayers {
                net: Some(false),
                proc: Some(true),
                console: Some(false),
                pty: Some(true),
                ..Default::default()
            },
            ..Default::default()
        });
        let json = serde_json::to_string(&spec).unwrap();
        assert!(json.contains(r#""layers":{"net":false,"#), "{json}");
        let back: SandboxSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(back.monitor, spec.monitor);
        // Unset and an explicit true stay distinct on the wire.
        let l = back.monitor.unwrap().layers;
        assert_eq!(l.proc, Some(true));
        assert_eq!(l.fs, None);
        // The legacy top-level pty is emitted too, for older supervisors.
        let v: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(v["monitor"]["pty"], true);
    }

    #[test]
    fn spec_without_layers_is_all_on() {
        let spec: SandboxSpec =
            serde_json::from_str(r#"{"image":"x","monitor":{"keep":true}}"#).unwrap();
        let l = spec.monitor.unwrap().layers;
        assert_eq!(l, MonitorLayers::default());
        assert!(l.net.is_none() && l.proc.is_none() && l.pty.is_none());
    }

    #[test]
    fn legacy_pty_is_an_alias_and_a_conflict_is_an_error() {
        let m: MonitorConfig = serde_json::from_str(r#"{"pty":false}"#).unwrap();
        assert_eq!(m.layers.pty, Some(false));
        assert!(
            serde_json::from_str::<MonitorConfig>(r#"{"pty":true,"layers":{"pty":false}}"#)
                .is_err()
        );
    }

    #[test]
    fn monitor_config_schema_properties_match_struct() {
        let schema: serde_json::Value = serde_json::from_str(SANDBOX_SPEC_SCHEMA).unwrap();
        let props = schema["$defs"]["MonitorConfig"]["properties"]
            .as_object()
            .expect("MonitorConfig def in schema");
        let full = MonitorConfig {
            enabled: true,
            layers: MonitorLayers {
                pty: Some(true),
                ..Default::default()
            },
            require: vec![MonitorSource::Net],
            keep: true,
            max_size_bytes: Some(1),
            redact_extra_patterns: vec!["x".into()],
        };
        let json = serde_json::to_value(full).unwrap();
        let mut emitted: Vec<&String> = json.as_object().unwrap().keys().collect();
        let mut declared: Vec<&String> = props.keys().collect();
        emitted.sort();
        declared.sort();
        assert_eq!(
            emitted, declared,
            "MonitorConfig schema drifted from the struct"
        );
        assert_eq!(
            schema["$defs"]["SandboxSpec"]["properties"]["monitor"]["$ref"],
            "#/$defs/MonitorConfig"
        );
    }

    #[test]
    fn docker_config_schema_properties_match_struct() {
        let schema: serde_json::Value = serde_json::from_str(SANDBOX_SPEC_SCHEMA).unwrap();
        let props = schema["$defs"]["DockerConfig"]["properties"]
            .as_object()
            .unwrap();
        let json = serde_json::to_value(DockerConfig::default()).unwrap();
        let mut emitted: Vec<&String> = json.as_object().unwrap().keys().collect();
        let mut declared: Vec<&String> = props.keys().collect();
        emitted.sort();
        declared.sort();
        assert_eq!(
            emitted, declared,
            "DockerConfig schema drifted from the struct"
        );
        // Defaults in the schema match the serde defaults.
        for (key, value) in json.as_object().unwrap() {
            if let Some(default) = props[key].get("default") {
                assert_eq!(default, value, "schema default for docker.{key} drifted");
            }
        }
    }

    /// Unknown-key convention, shared by every spec object: the published
    /// schema is strict (`additionalProperties: false`, what clients must
    /// send) while serde ignores unknown keys (an older helper tolerates a
    /// newer client). `DockerConfig` follows the same rule as `SandboxSpec`.
    #[test]
    fn docker_config_unknown_keys_follow_the_spec_convention() {
        let schema: serde_json::Value = serde_json::from_str(SANDBOX_SPEC_SCHEMA).unwrap();
        for def in ["SandboxSpec", "DockerConfig"] {
            assert_eq!(
                schema["$defs"][def]["additionalProperties"],
                serde_json::json!(false),
                "{def} schema must be strict"
            );
        }
        let spec: SandboxSpec =
            serde_json::from_str(r#"{"image":"alpine","future_field":1}"#).unwrap();
        assert_eq!(spec.image, "alpine");
        let docker: DockerConfig =
            serde_json::from_str(r#"{"enabled":true,"future_field":1}"#).unwrap();
        assert!(docker.enabled);
    }

    #[test]
    fn sandbox_spec_canonical_example_roundtrips() {
        let spec = canonical_spec();
        let s = serde_json::to_string(&spec).unwrap();
        let back: SandboxSpec = serde_json::from_str(&s).unwrap();
        assert_eq!(back, spec);
    }
}
