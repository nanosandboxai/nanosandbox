//! Sandbox configuration

#[cfg(unix)]
pub mod patch;

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};

pub mod firmware;
pub mod own_disk;
pub mod volume_helper;
pub use firmware::{
    firmware_dir, firmware_dir_for, firmware_dir_in, install_root, runtime_dir, runtime_dir_from,
    LIBKRUNFW, RUNTIME_DIR_ENV,
};

/// Runtime mode selection.
///
/// - `Legacy` (default): Current behavior — boots with nanosb-init.sh wrapper,
///   gateway agent, SSH keys, etc.
/// - `Next`: New zero-image-customization mode — boots a vanilla image with
///   console I/O, extra virtiofs mounts, and network bring-up at the microVM
///   layer. No nanosb artifacts in the image.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RuntimeMode {
    /// Legacy gateway-based mode (default)
    #[default]
    Legacy,
    /// Next-gen mode: vanilla images, console I/O, microVM-layer setup
    Next,
}

/// How the host project directory is exposed to a sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceMode {
    /// The agent works on a host-owned clone; the host reviews changes before
    /// applying them, and never runs tools on the source repo (default).
    #[default]
    Isolated,
    /// Mount the source project directory read-write directly (legacy opt-in).
    Shared,
}

/// When a start asks the image's registry (`SandboxSpec.pull_policy`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PullPolicy {
    /// Once its last word is older than `NANOSB_IMAGE_MAX_AGE_SECS`.
    #[default]
    Always,
    /// Only when the image is not here, or not whole.
    Missing,
    /// Never: such an image is refused.
    Never,
}

impl PullPolicy {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// Console I/O specification for the "next" runtime mode.
///
/// Describes how host-side file descriptors are wired to the VM's virtio-console.
/// In next mode, the `internal-boot-vm` subprocess receives these fds via
/// inheritance from the parent process (the supervisor).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConsoleSpec {
    /// Host-side fd number for stdin input to the VM (0 = inherit parent stdin).
    /// The subprocess reads from this fd and writes to the virtio-console input.
    pub stdin_fd: i32,
    /// Host-side fd number for stdout output from the VM (1 = inherit parent stdout).
    /// The subprocess reads from virtio-console output and writes to this fd.
    pub stdout_fd: i32,
    /// Host-side fd number for stderr output from the VM (2 = inherit parent stderr).
    pub stderr_fd: i32,
    /// Whether to set up a TTY on the console (enables raw mode, SIGWINCH resize).
    #[serde(default)]
    pub tty: bool,
}

impl Default for ConsoleSpec {
    fn default() -> Self {
        Self {
            stdin_fd: 0,
            stdout_fd: 1,
            stderr_fd: 2,
            tty: false,
        }
    }
}

/// What a disk root's boot wants the user to know (a JSON array of strings:
/// mounts that failed, entries that were moved), written in the guest before
/// the exec agent answers. Missing when there is nothing.
pub const BOOT_NOTICES_PATH: &str = "/.nanosb/notices";

/// Where the host puts the sources of patches in the boot root of a disk root, for
/// `exec-agent boot`, which reads them once the new root is up.
pub const PATCH_STAGE_DIR: &str = "/.nanosb/stage";

/// What the error of a start says when the disk image that the user gave as the root is not
/// the one that the sandbox's own disk was made over. Only a new disk helps, or the old image.
pub const ROOT_IMAGE_CHANGED: &str =
    "the disk image of the root is another one than the sandbox's disk was made over";

/// Beginning of the names of such disks once the sandbox has a new one: they are kept in its
/// folder, `rw-other-image.ext4`, `rw-other-image-2.ext4`, …
pub const OTHER_IMAGE_DISK: &str = "rw-other-image";

/// Whether an image's root is to be a folder and not a disk (`NANOSB_OCI_ROOTFS=dir`; not
/// on Windows, which has no such root).
pub fn image_root_is_folder() -> bool {
    !cfg!(windows) && std::env::var("NANOSB_OCI_ROOTFS").is_ok_and(|v| v.trim() == "dir")
}

/// In the boot root of a disk root (shared with a macOS or Linux host): not
/// empty once the workload's program runs.
pub const WORKLOAD_RAN_FILE: &str = "/.nanosb/workload-ran";

/// After the name of the ran file: why the guest agent gave up the boot. Its
/// output on the console can be lost when the VM ends right after it.
pub const BOOT_FAILED_SUFFIX: &str = ".boot-failed";

/// The guest agent's reason beside the ran file `ran`, for the host.
pub fn boot_failure(ran: &std::path::Path) -> Option<String> {
    use std::io::Read;
    let mut name = ran.as_os_str().to_owned();
    name.push(BOOT_FAILED_SUFFIX);
    let mut text = Vec::new();
    std::fs::File::open(name)
        .ok()?
        .take(4096)
        .read_to_end(&mut text)
        .ok()?;
    let text = String::from_utf8_lossy(&text).trim().to_string();
    (!text.is_empty()).then_some(text)
}

/// In the file of every guest agent that knows the verb `give`. The host looks for
/// it before it asks: an agent from before takes the word for a normal start.
pub const AGENT_KNOWS_GIVE: &str = "exec-agent verb give";

/// Names the file for that sign where the boot root is not shared with the host
/// (Windows): a guest path in a share. Never in the workload's environment.
pub const WORKLOAD_RAN_ENV: &str = "NANOSB_WORKLOAD_RAN_FILE";

/// The line `exec-agent boot` writes to its stderr when the boot is over, before
/// anything but itself can write there. The workload has the same stream next: a host
/// that asks for the line knows by it what the boot said, and takes it out. Never in the workload's environment. Every agent that writes it
/// has this name in its file ([`agent_marks_boot_end`]).
pub const BOOT_END_ENV: &str = "NANOSB_BOOT_END_MARK";

/// Whether the guest agent in `file` knows [`BOOT_END_ENV`].
pub fn agent_marks_boot_end(file: &[u8]) -> bool {
    let name = BOOT_END_ENV.as_bytes();
    file.windows(name.len()).any(|w| w == name)
}

/// Seconds the guest keeps the VM up after its workload ended, for the host to
/// save the work that only the guest's disk holds (Windows' isolated
/// workspace). The guest then writes the workload's exit code to
/// `<ran file>`[`WORKLOAD_ENDED_SUFFIX`] and ends the VM with it once
/// `<ran file>`[`WORKLOAD_RELEASE_SUFFIX`] exists, or the time is up. Never in
/// the workload's environment.
pub const WORKLOAD_HOLD_ENV: &str = "NANOSB_WORKLOAD_HOLD_SECS";

/// See [`WORKLOAD_HOLD_ENV`].
pub const WORKLOAD_ENDED_SUFFIX: &str = ".ended";

/// See [`WORKLOAD_HOLD_ENV`].
pub const WORKLOAD_RELEASE_SUFFIX: &str = ".release";

/// Beside the ran file while the host saves: written anew every few seconds,
/// and the guest holds the VM up as long as it is fresh (see
/// [`WORKLOAD_HOLD_ENV`]).
pub const WORKLOAD_SAVING_SUFFIX: &str = ".saving";

/// An extra virtiofs mount to be set up at the microVM layer (next mode only).
///
/// The host registers the tag via `krun_add_virtiofs`; the guest-side mount
/// is performed by the libkrun init patch (see `runtime/scripts/patches/`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtraMount {
    /// virtiofs tag (must match the tag registered via `krun_add_virtiofs`)
    pub tag: String,
    /// Host-side source path for the virtiofs share.
    /// This is the path on the host filesystem that will be shared.
    pub host_path: String,
    /// Target mount point inside the guest (e.g., "/mnt/config")
    pub target: String,
    /// Whether the mount is read-only
    #[serde(default)]
    pub readonly: bool,
    /// Whether what root owns in this share is given to the workload user
    /// when a disk root boots. Set by the supervisor for the sandbox's own
    /// `state/` folders only, never for a project or another folder of the
    /// user's.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub give: bool,
}

/// Configuration for creating a sandbox
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxConfig {
    /// Unique name for the sandbox
    pub name: String,

    /// OCI image reference (e.g., "ghcr.io/nanosandboxai/nanosandbox/claude:latest")
    pub image: String,

    /// When a start asks the image's registry.
    #[serde(default, skip_serializing_if = "PullPolicy::is_default")]
    pub pull_policy: PullPolicy,

    /// CPU cores to allocate
    #[serde(default = "default_cpus")]
    pub cpus: u32,

    /// Memory in MB
    #[serde(default = "default_memory")]
    pub memory_mb: u32,

    /// Mount points
    #[serde(default)]
    pub mounts: Vec<Mount>,

    /// Environment variables
    #[serde(default)]
    pub env: HashMap<String, String>,

    /// Network configuration
    #[serde(default)]
    pub network: NetworkConfig,

    /// Working directory inside sandbox
    #[serde(default = "default_workdir")]
    pub workdir: String,

    /// Timeout in seconds; `0` means "no timeout" (unlimited).
    #[serde(default = "default_timeout")]
    pub timeout_secs: u32,

    /// Deprecated alias for `user = "0"`; use [`SandboxConfig::user`].
    ///
    /// Kept for `sandbox.yml` / ABI back-compat; emits a deprecation warning.
    ///
    /// Accepts both snake_case (`run_as_root`) and camelCase (`runAsRoot`)
    /// in serialized config formats.
    #[serde(default, alias = "runAsRoot")]
    pub run_as_root: bool,

    /// User to run the PID 1 command as inside the guest.
    ///
    /// Accepts `"UID"`, `"UID:GID"`, or a username (resolved in the guest).
    /// When unset, the command runs as root.
    #[serde(default)]
    pub user: Option<String>,

    /// Home directory to set for the guest command (`HOME`).
    ///
    /// When unset and `user` is a name, defaults to `/home/<user>`.
    #[serde(default)]
    pub home: Option<String>,

    /// Optional project mount configuration.
    #[serde(default)]
    pub project: Option<ProjectConfig>,

    /// SSH public key to pass via kernel cmdline for FUSE mode.
    /// Set internally by the sandbox layer; not exposed to users. No effect: no
    /// driver reads it.
    #[serde(default, skip_serializing)]
    pub ssh_pubkey: Option<String>,

    /// PID 1 command to run inside the VM.
    /// Set by the sandbox layer before calling start().
    /// If None, the runtime falls back to a sleep hold command.
    #[serde(default)]
    pub command: Option<String>,

    /// Arguments for the PID 1 command.
    #[serde(default)]
    pub command_args: Vec<String>,

    /// Path to the in-guest exec agent to run *alongside* the PID-1 workload
    /// (next mode only). When set, the runtime exports `KRUN_EXEC_AGENT` so the
    /// guest init backgrounds the agent at that path, keeping `command` as the
    /// workload. Set by the host layer when the exec channel is enabled.
    #[serde(default)]
    pub exec_agent: Option<String>,

    /// Runtime mode: Legacy (default) or Next (zero-image-customization).
    #[serde(default)]
    pub runtime_mode: RuntimeMode,

    /// Host project sharing mode (default `isolated`).
    #[serde(default)]
    pub workspace_mode: WorkspaceMode,

    /// Max inodes the guest may create. No effect: nothing enforces it.
    #[serde(default)]
    pub max_inodes: u64,
    /// Max processes the guest may run (0 = unlimited). Opt-in.
    #[serde(default)]
    pub max_pids: u32,
    /// Guest disk I/O limit in bytes/sec. No effect: nothing enforces it.
    #[serde(default)]
    pub io_bps: u64,

    /// Per-sandbox disk cap in MB (0 = unlimited). The supervisor stops the
    /// sandbox when its state dir + rootfs bundle exceed this.
    #[serde(default)]
    pub disk_quota_mb: u64,

    /// Give each boot a copy-on-write clone of the rootfs so guest writes never
    /// dirty the pristine template (default false = the template is the boot root).
    #[serde(default)]
    pub fresh_rootfs: bool,

    /// Where a disk-image sandbox keeps its writable disk (Windows: the
    /// supervisor's sandbox dir, so the disk outlives a supervisor restart
    /// and snapshots carry it). `None`: the sandbox's bundle dir. For a root
    /// that is a folder, where the host learns that its workload ran. Set by
    /// the supervisor at boot, never part of a stored config.
    #[serde(default, skip_serializing)]
    pub disk_dir: Option<std::path::PathBuf>,

    /// Whoever starts this reads the console through what takes out the line that ends
    /// the boot ([`BOOT_END_ENV`]): only then the guest writes it. Set by the
    /// supervisor at boot, never part of a stored config.
    #[serde(default, skip_serializing)]
    pub hears_boot: bool,

    /// Console I/O specification for next mode.
    /// Ignored in legacy mode.
    #[serde(default, skip_serializing)]
    pub console: Option<ConsoleSpec>,

    /// Extra virtiofs mounts for next mode (tag, target, readonly).
    /// These are registered via `krun_add_virtiofs` on the host side;
    /// guest-side mounting is handled by the libkrun init patch.
    /// Ignored in legacy mode.
    #[serde(default, skip_serializing)]
    pub extra_mounts: Vec<ExtraMount>,

    /// Host-side unix socket path bridged to a guest vsock port (next mode).
    ///
    /// When set, libkrun listens on this host socket and forwards connections to
    /// `vsock_port` inside the guest — the dedicated host↔guest exec channel.
    #[serde(default)]
    pub vsock_socket: Option<String>,

    /// Guest vsock port the host socket is bridged to.
    #[serde(default)]
    pub vsock_port: Option<u32>,

    /// Arbitrary key/value labels for attribution and filtering.
    #[serde(default)]
    pub labels: HashMap<String, String>,

    /// Ephemeral sandboxes are removed automatically once they stop.
    #[serde(default)]
    pub ephemeral: bool,

    /// Guest hostname override.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hostname: Option<String>,

    /// Non-OCI rootfs source (local dir / disk image).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rootfs: Option<RootfsConfig>,

    /// Pre-boot rootfs patches applied host-side before boot.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub patches: Vec<RootfsPatchConfig>,

    /// Named scripts materialized at `/.nanosb/scripts/<name>` before boot.
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub scripts: HashMap<String, String>,

    /// Per-registry pull configuration (insecure / skip-TLS / credentials).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry: Vec<RegistryConfig>,

    /// Stat virtualization mode (`strict`/`relaxed`/`off`). No effect yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stat_virtualization: Option<String>,

    /// Guest security profile (`default`/`restricted`).
    #[serde(default = "default_security_profile")]
    pub security_profile: String,

    /// VM-level rlimits passed to the guest init (`RESOURCE=soft:hard`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rlimits: Vec<String>,

    /// Docker-in-VM configuration (Epic 7 D5). None means disabled and changes nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub docker: Option<DockerConfig>,
}

fn default_security_profile() -> String {
    "default".to_string()
}

fn default_cpus() -> u32 {
    1
}

fn default_memory() -> u32 {
    512
}

fn default_workdir() -> String {
    "/home/developer".to_string()
}

/// Default sandbox timeout in seconds. `0` means "no timeout" (unlimited).
fn default_timeout() -> u32 {
    0
}

impl Default for SandboxConfig {
    fn default() -> Self {
        Self {
            name: String::new(),
            image: String::new(),
            pull_policy: PullPolicy::default(),
            cpus: default_cpus(),
            memory_mb: default_memory(),
            mounts: Vec::new(),
            env: HashMap::new(),
            network: NetworkConfig::default(),
            workdir: default_workdir(),
            timeout_secs: default_timeout(),
            run_as_root: false,
            user: None,
            home: None,
            project: None,
            ssh_pubkey: None,
            command: None,
            command_args: Vec::new(),
            exec_agent: None,
            runtime_mode: RuntimeMode::default(),
            workspace_mode: WorkspaceMode::default(),
            max_inodes: 0,
            max_pids: 0,
            io_bps: 0,
            disk_quota_mb: 0,
            fresh_rootfs: false,
            disk_dir: None,
            hears_boot: false,
            console: None,
            extra_mounts: Vec::new(),
            vsock_socket: None,
            vsock_port: None,
            labels: HashMap::new(),
            ephemeral: false,
            hostname: None,
            rootfs: None,
            patches: Vec::new(),
            scripts: HashMap::new(),
            registry: Vec::new(),
            stat_virtualization: None,
            security_profile: default_security_profile(),
            rlimits: Vec::new(),
            docker: None,
        }
    }
}

impl SandboxConfig {
    /// Create a new config builder
    pub fn builder() -> SandboxConfigBuilder {
        SandboxConfigBuilder::default()
    }
}

/// Builder for SandboxConfig
#[derive(Debug, Default)]
pub struct SandboxConfigBuilder {
    config: SandboxConfig,
}

impl SandboxConfigBuilder {
    /// Set the sandbox name
    pub fn name(mut self, name: impl Into<String>) -> Self {
        self.config.name = name.into();
        self
    }

    /// Set the OCI image
    pub fn image(mut self, image: impl Into<String>) -> Self {
        self.config.image = image.into();
        self
    }

    /// Set CPU cores
    pub fn cpus(mut self, cpus: u32) -> Self {
        self.config.cpus = cpus;
        self
    }

    /// Set memory in MB
    pub fn memory_mb(mut self, memory_mb: u32) -> Self {
        self.config.memory_mb = memory_mb;
        self
    }

    /// Set the host project sharing mode
    pub fn workspace_mode(mut self, mode: WorkspaceMode) -> Self {
        self.config.workspace_mode = mode;
        self
    }

    /// Add a bind mount point
    pub fn mount(mut self, host: impl Into<PathBuf>, container: impl Into<String>) -> Self {
        self.config.mounts.push(Mount::bind(host, container));
        self
    }

    /// Add a readonly bind mount point
    pub fn mount_readonly(
        mut self,
        host: impl Into<PathBuf>,
        container: impl Into<String>,
    ) -> Self {
        self.config
            .mounts
            .push(Mount::bind(host, container).readonly());
        self
    }

    /// Add a virtio-fs mount point (faster for VMs)
    pub fn mount_virtiofs(
        mut self,
        host: impl Into<PathBuf>,
        container: impl Into<String>,
    ) -> Self {
        self.config.mounts.push(Mount::virtiofs(host, container));
        self
    }

    /// Add a readonly virtio-fs mount point
    pub fn mount_virtiofs_readonly(
        mut self,
        host: impl Into<PathBuf>,
        container: impl Into<String>,
    ) -> Self {
        self.config
            .mounts
            .push(Mount::virtiofs(host, container).readonly());
        self
    }

    /// Set the network mode
    pub fn network_mode(mut self, mode: NetworkMode) -> Self {
        self.config.network.mode = mode;
        self
    }

    /// Add a port mapping
    pub fn port(mut self, host: u16, container: u16) -> Self {
        self.config
            .network
            .port_mappings
            .push(PortMapping::tcp(host, container));
        self
    }

    /// Add a DNS server
    pub fn dns(mut self, server: impl Into<String>) -> Self {
        self.config.network.dns.push(server.into());
        self
    }

    /// Add a custom DNS zone entry for gvproxy's built-in resolver.
    pub fn dns_zone(mut self, name: impl Into<String>, ip: impl Into<String>) -> Self {
        self.config.network.dns_zones.insert(name.into(), ip.into());
        self
    }

    /// Add an environment variable
    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.config.env.insert(key.into(), value.into());
        self
    }

    /// Set the working directory
    pub fn workdir(mut self, workdir: impl Into<String>) -> Self {
        self.config.workdir = workdir.into();
        self
    }

    /// Set the timeout
    pub fn timeout_secs(mut self, timeout: u32) -> Self {
        self.config.timeout_secs = timeout;
        self
    }

    /// Set the per-sandbox disk cap in MB (0 = unlimited).
    pub fn disk_quota_mb(mut self, disk_quota_mb: u64) -> Self {
        self.config.disk_quota_mb = disk_quota_mb;
        self
    }

    /// Set the guest process cap (0 = default 512).
    pub fn max_pids(mut self, max_pids: u32) -> Self {
        self.config.max_pids = max_pids;
        self
    }

    /// Set whether agent commands run as root in guest.
    pub fn run_as_root(mut self, run_as_root: bool) -> Self {
        self.config.run_as_root = run_as_root;
        self
    }

    /// Set the guest user to run the command as (`UID`, `UID:GID`, or username).
    pub fn user(mut self, user: impl Into<String>) -> Self {
        self.config.user = Some(user.into());
        self
    }

    /// Set the guest home directory (`HOME`) for the command.
    pub fn home(mut self, home: impl Into<String>) -> Self {
        self.config.home = Some(home.into());
        self
    }

    /// Enable network access
    pub fn network_enabled(mut self, enabled: bool) -> Self {
        self.config.network.enabled = enabled;
        self
    }

    /// Set where the sandbox's outbound traffic may go (see [`NetworkScope`])
    pub fn network_scope(mut self, scope: NetworkScope) -> Self {
        self.config.network.scope = scope;
        self
    }

    /// Set a project directory to mount into the sandbox.
    pub fn project(mut self, path: impl Into<PathBuf>, branch: Option<&str>) -> Self {
        self.config.project = Some(ProjectConfig {
            path: path.into(),
            branch: branch.map(String::from),
            mount_point: default_project_mount_point(),
            auto_sync: false,
        });
        self
    }

    /// Set a project directory with a specific branch name.
    pub fn project_with_branch(mut self, path: impl Into<PathBuf>, branch: &str) -> Self {
        self.config.project = Some(ProjectConfig {
            path: path.into(),
            branch: Some(branch.to_string()),
            mount_point: default_project_mount_point(),
            auto_sync: false,
        });
        self
    }

    /// Set the runtime mode (Legacy or Next).
    pub fn runtime_mode(mut self, mode: RuntimeMode) -> Self {
        self.config.runtime_mode = mode;
        self
    }

    /// Set the console specification for next mode.
    pub fn console(mut self, console: ConsoleSpec) -> Self {
        self.config.console = Some(console);
        self
    }

    /// Add an extra virtiofs mount for next mode.
    pub fn extra_mount(
        mut self,
        tag: impl Into<String>,
        host_path: impl Into<String>,
        target: impl Into<String>,
        readonly: bool,
    ) -> Self {
        self.config.extra_mounts.push(ExtraMount {
            tag: tag.into(),
            host_path: host_path.into(),
            target: target.into(),
            readonly,
            give: false,
        });
        self
    }

    /// Bridge a host unix socket to a guest vsock port (next mode).
    pub fn vsock_bridge(mut self, socket_path: impl Into<String>, guest_port: u32) -> Self {
        self.config.vsock_socket = Some(socket_path.into());
        self.config.vsock_port = Some(guest_port);
        self
    }

    /// Build the configuration
    pub fn build(self) -> SandboxConfig {
        self.config
    }
}

/// Mount type
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum MountType {
    /// Standard bind mount
    #[default]
    Bind,
    /// virtio-fs mount (VM-optimized, faster)
    VirtioFs,
    /// Guest tmpfs (host_path ignored).
    Tmpfs,
}

/// Mount point configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Mount {
    /// Path on the host
    pub host_path: PathBuf,

    /// Path inside the sandbox
    pub container_path: String,

    /// Whether the mount is read-only
    #[serde(default)]
    pub readonly: bool,

    /// Mount type (bind, virtio-fs, or tmpfs)
    #[serde(default)]
    pub mount_type: MountType,

    /// Single file shared from the host (share parent dir + bind the file).
    #[serde(default)]
    pub file: bool,

    /// Disk-image file hosted as a block device (format `raw`/`qcow2`/`vmdk`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_image: Option<String>,

    /// Filesystem used to mount a `disk_image` block device.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,

    /// Guest mount options (`noexec`, `nosuid`, `nodev`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,

    /// Guest uid owning the mount point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uid: Option<u32>,

    /// Guest gid owning the mount point.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gid: Option<u32>,

    /// The shared volume this disk belongs to. Such a mount must work: the
    /// start fails when it cannot be locked or mounted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub volume: Option<String>,

    /// The same for a disk that is no shared volume (`MountSpec.required`).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub required: bool,

    /// Folders of the shared volume, from its root, that stay in sight where another
    /// mount of the sandbox covers them: they are mounted over it once more. So of an
    /// agent's folder on the host, the conversations can be in the home volume and the
    /// sign-in not.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub on_top: Vec<String>,

    /// Folders that the volume does not have: at their places in it are folders of the
    /// sandbox's own root, so what is written there is never in the volume and lives as
    /// long as the sandbox. The folders of [`Self::on_top`] can lie in them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep_out: Vec<String>,
}

/// The variable that has Claude Code keep `.claude.json`, which can have a key, in its
/// folder instead of the home: given where that folder is kept out of a volume at the home
/// ([`Mount::keep_out`]). The caller gives way to one that the sandbox has already.
pub fn claude_folder_env(mounts: &[Mount]) -> Option<(&'static str, String)> {
    let home = mounts
        .iter()
        .find(|m| m.keep_out.iter().any(|f| f == ".claude"))?;
    let home = home.container_path.trim_end_matches('/');
    Some(("CLAUDE_CONFIG_DIR", format!("{home}/.claude")))
}

/// The file beside the disk of a shared volume that the VM writing to it locks
/// for its life.
pub const VOLUME_LOCK_FILE: &str = "disk.lock";

/// The file beside it that the host locks while it saves, copies, restores or
/// removes the volume.
pub const VOLUME_CHANGE_LOCK_FILE: &str = "change.lock";

/// The file beside it that holds the volume: while it is there, nobody writes to the
/// volume, and [`volume_hold`] says why. It is set and looked at by whoever has
/// [`VOLUME_LOCK_FILE`], so a VM cannot start between the two.
pub const VOLUME_HOLD_FILE: &str = "hold.json";

/// The file beside it that keeps the volume from being removed, and only from that:
/// [`volume_keep`] says why.
pub const VOLUME_KEEP_FILE: &str = "keep.json";

/// The longest reason of a hold, in characters.
pub const MAX_HOLD_REASON: usize = 300;

/// What [`VOLUME_HOLD_FILE`] and [`VOLUME_KEEP_FILE`] hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VolumeHold {
    pub reason: String,
}

/// Why the volume whose disk lies at `disk` is held, as one plain line. `None`: it is
/// not. A file that cannot be read holds it too: whoever set it had a reason.
pub fn volume_hold(disk: &std::path::Path) -> Option<String> {
    reason_in(&disk.with_file_name(VOLUME_HOLD_FILE))
}

/// Why that volume may not be removed, as [`volume_hold`]. Sandboxes can write to it.
pub fn volume_keep(disk: &std::path::Path) -> Option<String> {
    reason_in(&disk.with_file_name(VOLUME_KEEP_FILE))
}

fn reason_in(path: &std::path::Path) -> Option<String> {
    let unknown = |e: std::io::Error| Some(format!("the reason cannot be read ({e})"));
    match std::fs::symlink_metadata(path) {
        Ok(_) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return None,
        Err(e) => return unknown(e),
    }
    let hold = std::fs::read(path)
        .and_then(|text| Ok(serde_json::from_slice::<VolumeHold>(&text)?.reason));
    match hold {
        Ok(reason) => Some(one_line(&reason, MAX_HOLD_REASON)),
        Err(e) => unknown(e),
    }
}

/// `text` as one plain line: no control characters (escape sequences, line
/// breaks), none that change the direction of what follows, at most `most`
/// characters. The joiners U+200C and U+200D stay: Persian, Indic
/// scripts and combined emoji need them.
pub fn one_line(text: &str, most: usize) -> String {
    let mut out = String::new();
    let mut kept = 0;
    for c in text.chars() {
        let c = if is_unsafe(c) { ' ' } else { c };
        if c == ' ' && (out.is_empty() || out.ends_with(' ')) {
            continue;
        }
        if kept == most {
            out.push('…');
            break;
        }
        out.push(c);
        kept += 1;
    }
    out.trim_end().to_string()
}

fn is_unsafe(c: char) -> bool {
    c.is_control()
        || c.is_whitespace()
        || matches!(c, '\u{200b}' | '\u{200e}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{206f}' | '\u{feff}')
}

/// The name of the shared volume whose disk lies at `disk`, by the
/// `volume.json` beside it.
pub fn shared_volume_of(disk: &std::path::Path) -> Option<String> {
    let dir = disk.parent()?;
    let meta = std::fs::read(dir.join("volume.json")).ok()?;
    let meta: serde_json::Value = serde_json::from_slice(&meta).ok()?;
    let name = dir.file_name()?.to_string_lossy().into_owned();
    (meta["managed"].as_bool() == Some(true)).then_some(name)
}

/// How large the disk of a shared volume is meant to be: `quota_bytes` in the
/// `volume.json` beside it.
pub fn shared_volume_bytes(disk: &std::path::Path) -> Option<u64> {
    let meta = std::fs::read(disk.parent()?.join("volume.json")).ok()?;
    let meta: serde_json::Value = serde_json::from_slice(&meta).ok()?;
    meta["quota_bytes"].as_u64()
}

/// Give the disk image `file` back the end it lost, up to `bytes`. When a guest
/// frees the last blocks of a disk, libkrun's raw images (imago 0.2.3) cut the file
/// there instead of making a hole. What is missing is zeros, but ext4 refuses a
/// disk that is smaller than its file system.
pub fn mend_disk(file: &std::path::Path, bytes: u64) -> std::io::Result<()> {
    let file = std::fs::File::options().write(true).open(file)?;
    match file.metadata()?.len() < bytes {
        true => file.set_len(bytes),
        false => Ok(()),
    }
}

impl Mount {
    /// Create a new bind mount
    pub fn bind(host: impl Into<PathBuf>, container: impl Into<String>) -> Self {
        Self {
            host_path: host.into(),
            container_path: container.into(),
            readonly: false,
            mount_type: MountType::Bind,
            file: false,
            disk_image: None,
            fstype: None,
            options: Vec::new(),
            uid: None,
            gid: None,
            volume: None,
            required: false,
            on_top: Vec::new(),
            keep_out: Vec::new(),
        }
    }

    /// Create a new virtio-fs mount
    pub fn virtiofs(host: impl Into<PathBuf>, container: impl Into<String>) -> Self {
        Self {
            mount_type: MountType::VirtioFs,
            ..Self::bind(host, container)
        }
    }

    /// Create a guest tmpfs mount.
    pub fn tmpfs(container: impl Into<String>) -> Self {
        Self {
            container_path: container.into(),
            mount_type: MountType::Tmpfs,
            ..Self::bind("/", "")
        }
    }

    /// Whether the sandbox must not run without this mount: a shared volume, or
    /// another disk that is required.
    pub fn must_work(&self) -> bool {
        self.volume.is_some() || self.required
    }

    /// Set mount as read-only
    pub fn readonly(mut self) -> Self {
        self.readonly = true;
        self
    }
}

/// Source of the guest rootfs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum RootfsSource {
    /// Extract the OCI `image`.
    #[default]
    Oci,
    /// Boot directly from a host directory.
    LocalDir,
    /// Boot from a disk-image attached as a block device.
    DiskImage,
}

/// Non-OCI rootfs configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootfsConfig {
    #[serde(default)]
    pub source: RootfsSource,
    /// Host directory (`local_dir`) or disk-image file (`disk_image`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fstype: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub format: Option<String>,
    #[serde(default)]
    pub read_only: bool,
    /// Disk mode: `path` is the image's shared read-only ext4 base, and the
    /// guest stacks the sandbox's own writable disk over it with overlayfs
    /// (`exec-agent boot`). Set by the runtime for OCI images; a user's own
    /// `disk_image` root boots in the same way and leaves it false
    /// ([`RootfsConfig::is_users_image`]).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub overlay: bool,
}

/// Whether the raw image at `path` begins with an ext4, ext3 or ext2 file system. `true`
/// for one that can't be read: that is said by who opens it.
fn has_ext_file_system(path: &str) -> bool {
    use std::io::{Read, Seek, SeekFrom};
    // `s_magic`, in the superblock 1 KiB into the file system.
    let mut magic = [0; 2];
    let read = std::fs::File::open(path).and_then(|mut image| {
        image.seek(SeekFrom::Start(1024 + 56))?;
        image.read_exact(&mut magic)
    });
    match read {
        Ok(()) => magic == [0x53, 0xEF],
        Err(e) => e.kind() != std::io::ErrorKind::UnexpectedEof,
    }
}

impl RootfsConfig {
    /// Whether the root is a disk image that the user gave: only read, under the
    /// sandbox's own writable disk, as the runtime's image of an OCI image is.
    pub fn is_users_image(&self) -> bool {
        self.source == RootfsSource::DiskImage && !self.overlay
    }

    /// Why the user's image can't be the root, as far as the host can tell.
    pub fn check_users_image(&self) -> Result<(), String> {
        if !self.is_users_image() {
            return Ok(());
        }
        let path = self.path.as_deref().unwrap_or_default();
        if !std::path::Path::new(path).is_file() {
            return Err(format!(
                "the disk image for the root was not found: {path:?}"
            ));
        }
        if !self.read_only {
            return Err(
                "a disk image as the root needs `read_only: true`: nothing is written into it, \
                 the sandbox gets a writable disk of its own over it"
                    .into(),
            );
        }
        // (The guest's ext4 driver mounts the two older ones too.)
        let fstype = self.fstype.as_deref().unwrap_or("ext4");
        if !["ext4", "ext3", "ext2"].contains(&fstype) {
            return Err(format!(
                "a disk image as the root can have ext4, ext3 or ext2, not {fstype}"
            ));
        }
        match self.format.as_deref().unwrap_or("raw") {
            "raw" if !has_ext_file_system(path) => Err(format!(
                "the disk image {path:?} can't be the root: no ext4, ext3 or ext2 file system \
                 begins in it (one with partitions has none there)"
            )),
            "raw" | "qcow2" | "vmdk" => Ok(()),
            other => Err(format!(
                "unsupported format of the disk image for the root: {other} (raw, qcow2 or vmdk)"
            )),
        }
    }
}

/// A pre-boot rootfs patch applied host-side before boot.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RootfsPatchConfig {
    Mkdir {
        path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    Text {
        path: String,
        content: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    CopyFile {
        from: String,
        to: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mode: Option<u32>,
    },
    CopyDir {
        from: String,
        to: String,
    },
    Remove {
        path: String,
        #[serde(default)]
        recursive: bool,
    },
}

/// Port mapping for inbound connections
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PortMapping {
    /// Port on the host
    pub host_port: u16,
    /// Port inside the container
    pub container_port: u16,
    /// Protocol (tcp/udp)
    #[serde(default = "default_protocol")]
    pub protocol: String,
    /// Explicit host bind address; loopback by default. Config surface only —
    /// enforcement is Epic 3.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bind_address: Option<String>,
}

fn default_protocol() -> String {
    "tcp".to_string()
}

impl PortMapping {
    /// Create a TCP port mapping
    pub fn tcp(host: u16, container: u16) -> Self {
        Self {
            host_port: host,
            container_port: container,
            protocol: "tcp".to_string(),
            bind_address: None,
        }
    }

    /// Create a UDP port mapping
    pub fn udp(host: u16, container: u16) -> Self {
        Self {
            host_port: host,
            container_port: container,
            protocol: "udp".to_string(),
            bind_address: None,
        }
    }
}

/// Network configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NetworkConfig {
    /// Whether network access is enabled
    #[serde(default = "default_network_enabled")]
    pub enabled: bool,

    /// Network mode (tsi, bridge, none)
    #[serde(default = "default_network_mode")]
    pub mode: NetworkMode,

    /// Where the sandbox's outbound traffic may go (see [`NetworkScope`]).
    #[serde(default = "default_network_scope")]
    pub scope: NetworkScope,

    /// Port mappings for inbound connections
    #[serde(default)]
    pub port_mappings: Vec<PortMapping>,

    /// DNS servers (uses host DNS if empty)
    #[serde(default)]
    pub dns: Vec<String>,

    /// Custom DNS zone entries (name -> IP address).
    /// Configured in gvproxy's built-in DNS resolver after startup.
    /// Example: `"containers.internal" -> "192.168.127.1"`
    #[serde(default)]
    pub dns_zones: HashMap<String, String>,

    /// Opaque network policy config passthrough. Carried through to guests and
    /// consumers; enforcement is a separate engine (Epic 3).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub policy: Option<serde_json::Value>,
}

fn default_network_enabled() -> bool {
    true
}

fn default_network_mode() -> NetworkMode {
    NetworkMode::Tsi
}

fn default_network_scope() -> NetworkScope {
    NetworkScope::Any
}

impl Default for NetworkConfig {
    fn default() -> Self {
        Self {
            enabled: default_network_enabled(),
            mode: default_network_mode(),
            scope: default_network_scope(),
            port_mappings: Vec::new(),
            dns: Vec::new(),
            dns_zones: HashMap::new(),
            policy: None,
        }
    }
}

impl NetworkConfig {
    /// Create a config with no network access
    pub fn none() -> Self {
        Self {
            enabled: false,
            mode: NetworkMode::None,
            scope: NetworkScope::None,
            port_mappings: Vec::new(),
            dns: Vec::new(),
            dns_zones: HashMap::new(),
            policy: None,
        }
    }

    /// Create a config with TSI networking (full internet access)
    pub fn tsi() -> Self {
        Self {
            enabled: true,
            mode: NetworkMode::Tsi,
            scope: NetworkScope::Any,
            port_mappings: Vec::new(),
            dns: Vec::new(),
            dns_zones: HashMap::new(),
            policy: None,
        }
    }

    /// Add a port mapping
    pub fn with_port(mut self, host: u16, container: u16) -> Self {
        self.port_mappings.push(PortMapping::tcp(host, container));
        self
    }

    /// Add a DNS server
    pub fn with_dns(mut self, server: impl Into<String>) -> Self {
        self.dns.push(server.into());
        self
    }

    /// Add a custom DNS zone entry for gvproxy's built-in resolver.
    pub fn with_dns_zone(mut self, name: impl Into<String>, ip: impl Into<String>) -> Self {
        self.dns_zones.insert(name.into(), ip.into());
        self
    }
}

/// Docker-in-VM runtime selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockerRuntime {
    /// Docker daemon (default)
    #[default]
    Dockerd,
    /// Podman
    Podman,
    /// containerd
    Containerd,
}

/// Docker storage driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockerStorageDriver {
    /// Overlay2 (default)
    #[default]
    Overlay2,
    /// VFS
    Vfs,
    /// FUSE overlayfs
    #[serde(rename = "fuse-overlayfs")]
    FuseOverlayfs,
}

/// Docker network mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DockerNetwork {
    /// Host networking (default)
    #[default]
    Host,
    /// No networking
    None,
    /// Bridge networking
    Bridge,
}

/// Docker-in-VM configuration (Epic 7 D5).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DockerConfig {
    /// Whether the Docker daemon is enabled in the VM.
    #[serde(default)]
    pub enabled: bool,
    /// Container runtime to use.
    #[serde(default = "default_docker_runtime")]
    pub runtime: DockerRuntime,
    /// Storage driver for the Docker daemon.
    #[serde(default = "default_docker_storage_driver")]
    pub storage_driver: DockerStorageDriver,
    /// Data volume size in bytes.
    #[serde(default = "default_docker_data_size")]
    pub data_size_bytes: u64,
    /// Docker network mode.
    #[serde(default = "default_docker_network")]
    pub network: DockerNetwork,
    /// Extra daemon.json overrides.
    #[serde(default)]
    pub daemon_json: HashMap<String, serde_json::Value>,
    /// Images to preload into the VM.
    #[serde(default)]
    pub preload_images: Vec<String>,
    /// Whether to run the Docker daemon rootless.
    #[serde(default)]
    pub rootless: bool,
    /// Docker socket path inside the VM.
    #[serde(default = "default_docker_socket")]
    pub socket: String,
    /// Registry credentials for the in-VM daemon, copied from
    /// `SandboxSpec.registry[]`. Secret: never persisted in `config.json` nor
    /// sent in `NANOSB_DOCKER`; see [`DockerConfig::move_registry_auths_into_env`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub registry_auths: Vec<DockerRegistryAuth>,
}

/// One registry login for the in-VM Docker daemon. `Debug` redacts `password`.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DockerRegistryAuth {
    /// Registry host, e.g. `ghcr.io` or `localhost:5050`.
    pub host: String,
    pub username: String,
    pub password: String,
}

impl std::fmt::Debug for DockerRegistryAuth {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DockerRegistryAuth")
            .field("host", &self.host)
            .field("username", &self.username)
            .field("password", &"<redacted>")
            .finish()
    }
}

/// Guest env var carrying `DockerConfig.registry_auths` (JSON array). It rides
/// the boot env (the sandbox-secrets channel), never `config.json`.
pub const DOCKER_AUTH_ENV: &str = "NANOSB_DOCKER_AUTH";

/// Guest tmpfs directory holding the Docker client `config.json` with the
/// registry auths; exported to the workload as `DOCKER_CONFIG`.
pub const DOCKER_CONFIG_DIR: &str = "/run/nanosb/docker";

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

/// Component-wise socket path check: under `/run/` or `/var/run/`, no empty or
/// `..` segment, a non-empty final name, and no whitespace.
fn docker_socket_path_ok(socket: &str) -> bool {
    let Some(rest) = socket
        .strip_prefix("/run/")
        .or_else(|| socket.strip_prefix("/var/run/"))
    else {
        return false;
    };
    if socket.chars().any(char::is_whitespace) {
        return false;
    }
    rest.split('/').all(|seg| !seg.is_empty() && seg != "..")
}

fn default_docker_socket() -> String {
    "/var/run/docker.sock".to_string()
}

impl Default for DockerConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            runtime: default_docker_runtime(),
            storage_driver: default_docker_storage_driver(),
            data_size_bytes: default_docker_data_size(),
            network: default_docker_network(),
            daemon_json: HashMap::new(),
            preload_images: Vec::new(),
            rootless: false,
            socket: default_docker_socket(),
            registry_auths: Vec::new(),
        }
    }
}

pub const DAEMON_JSON_ALLOWED_KEYS: &[&str] = &[
    "log-driver",
    "log-level",
    "log-opts",
    "registry-mirrors",
    "insecure-registries",
    "dns",
    "dns-opts",
    "dns-search",
    "mtu",
    "default-address-pools",
    "max-concurrent-downloads",
    "max-concurrent-uploads",
    "max-download-attempts",
    "shutdown-timeout",
    "default-ulimits",
    "labels",
    "features",
    "live-restore",
];

pub const DAEMON_JSON_FORBIDDEN_KEYS: &[&str] = &[
    "bridge",
    "bip",
    "fixed-cidr",
    "fixed-cidr-v6",
    "iptables",
    "ip6tables",
    "ip-forward",
    "ip-masq",
    "data-root",
    "storage-driver",
    "hosts",
    "tls",
    "tlsverify",
    "tlscacert",
    "tlscert",
    "tlskey",
    "authorization-plugins",
    "default-runtime",
    "runtimes",
    "exec-opts",
    "seccomp-profile",
    "apparmor-profile",
    "selinux-enabled",
    "userland-proxy",
    "userns-remap",
    "experimental",
];

/// Minimum size of the Docker data disk (1 GiB).
pub const DOCKER_MIN_DATA_SIZE_BYTES: u64 = 1024 * 1024 * 1024;

/// Path inside the guest where the Docker bring-up status is published.
pub const DOCKER_STATUS_PATH: &str = "/run/nanosb/docker-status.json";

impl DockerConfig {
    /// Move `registry_auths` out of this config into the boot env: the JSON
    /// array under [`DOCKER_AUTH_ENV`] and `DOCKER_CONFIG` (unless the user
    /// set it). No-op without auths. Callers serialize the config afterwards,
    /// so the credentials travel only with the env (the secrets channel).
    pub fn move_registry_auths_into_env(&mut self, env: &mut HashMap<String, String>) {
        if self.registry_auths.is_empty() {
            return;
        }
        let auths = std::mem::take(&mut self.registry_auths);
        // Plain string fields: serialization cannot fail. Never drop the
        // credentials silently.
        let json = serde_json::to_string(&auths).expect("registry auths serialize");
        env.insert(DOCKER_AUTH_ENV.to_string(), json);
        env.entry("DOCKER_CONFIG".to_string())
            .or_insert_with(|| DOCKER_CONFIG_DIR.to_string());
    }

    /// Validate this block against the Tier-1 Docker constraints. Returns a
    /// human-readable error (prefixed `docker:`) the caller surfaces loudly.
    /// A disabled block never fails: it has no runtime effect.
    pub fn validate(&self) -> Result<(), String> {
        if !self.enabled {
            return Ok(());
        }
        if self.rootless {
            return Err(
                "docker: rootless is not supported in Tier 1; set rootless: false (or omit it)"
                    .to_string(),
            );
        }
        if self.runtime != DockerRuntime::Dockerd {
            return Err(format!(
                "docker: runtime '{}' is not supported; only dockerd is supported",
                match self.runtime {
                    DockerRuntime::Dockerd => "dockerd",
                    DockerRuntime::Podman => "podman",
                    DockerRuntime::Containerd => "containerd",
                }
            ));
        }
        if self.storage_driver == DockerStorageDriver::FuseOverlayfs {
            return Err(
                "docker: storage_driver 'fuse-overlayfs' is not supported (not in the guest image); use overlay2 or vfs"
                    .to_string(),
            );
        }
        if self.network == DockerNetwork::None {
            return Err(
                "docker: network 'none' is not supported; use host or bridge (containers get no network unless started with --network host)"
                    .to_string(),
            );
        }
        if self.data_size_bytes < DOCKER_MIN_DATA_SIZE_BYTES {
            return Err(format!(
                "docker: data_size_bytes {} is below the {} byte (1 GiB) minimum",
                self.data_size_bytes, DOCKER_MIN_DATA_SIZE_BYTES
            ));
        }
        if !docker_socket_path_ok(&self.socket) {
            return Err(format!(
                "docker: socket '{}' must be an absolute path under /run or /var/run with no '..' or whitespace",
                self.socket
            ));
        }
        for (key, value) in &self.daemon_json {
            if DAEMON_JSON_FORBIDDEN_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "docker: daemon_json key '{key}' is forbidden in Tier 1 (it would widen or subvert the Tier-1 isolation surface)"
                ));
            }
            if !DAEMON_JSON_ALLOWED_KEYS.contains(&key.as_str()) {
                return Err(format!(
                    "docker: daemon_json key '{key}' is not allowed in Tier 1"
                ));
            }
            if key == "registry-mirrors" || key == "insecure-registries" {
                let Some(entries) = value.as_array() else {
                    return Err(format!(
                        "docker: daemon_json '{key}' must be an array of strings"
                    ));
                };
                for entry in entries {
                    let Some(s) = entry.as_str() else {
                        return Err(format!(
                            "docker: daemon_json '{key}' entries must be strings"
                        ));
                    };
                    if url_has_userinfo(s) {
                        return Err(format!(
                            "docker: daemon_json '{key}' entry must not embed credentials"
                        ));
                    }
                }
            }
        }
        for image in &self.preload_images {
            if image.is_empty() {
                return Err("docker: preload_images entries must not be empty".to_string());
            }
            if image.contains("://") {
                return Err(format!(
                    "docker: preload image '{image}' must not be a URL or embed credentials"
                ));
            }
            if let Some(at) = image.find('@') {
                let before_at = &image[..at];
                let is_before_first_slash = match image.find('/') {
                    Some(slash) => at < slash,
                    None => true,
                };
                if is_before_first_slash && before_at.contains(':') {
                    return Err(format!(
                        "docker: preload image '{image}' must not embed credentials"
                    ));
                }
            }
        }
        Ok(())
    }
}

/// True when a registry URL embeds `userinfo@` (i.e. `scheme://user:pass@host`).
fn url_has_userinfo(s: &str) -> bool {
    let rest = s.split_once("://").map(|(_, r)| r).unwrap_or(s);
    let authority = rest.split('/').next().unwrap_or(rest);
    authority.contains('@')
}

/// Network mode
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NetworkMode {
    /// No network access
    None,

    /// Transparent Socket Impersonation (default)
    #[default]
    Tsi,

    /// Virtual bridge network
    Bridge,
}

/// Where the sandbox's outbound traffic may go. "Local networks" are host
/// loopback, private (RFC 1918), shared (RFC 6598) and link-local addresses.
///
/// Every scope is enforced on the host, in gvproxy, out of the guest's reach. On
/// macOS and Linux a sandbox with another scope than `Any` starts only with a
/// gvproxy that can do so.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum NetworkScope {
    /// No outbound traffic. DNS answers only the sandbox's DNS zones.
    None,

    /// The host's loopback only: host services and the ports other sandboxes
    /// publish. DNS answers only the sandbox's DNS zones.
    Group,

    /// The internet only: no host loopback, no local networks. On macOS and Linux
    /// none of the host's own addresses either, nor multicast, broadcast, reserved
    /// and benchmarking ones.
    Public,

    /// The host and local networks only: no internet.
    Private,

    /// Everything, including the host's loopback - the default
    #[default]
    Any,
}

/// Registry configuration for per-registry settings
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegistryConfig {
    /// Registry hostname (e.g., "ghcr.io")
    pub host: String,

    /// Allow insecure HTTP connections
    #[serde(default)]
    pub insecure: bool,

    /// Skip TLS certificate verification
    #[serde(default)]
    pub skip_tls_verify: bool,
}

impl RegistryConfig {
    /// Create a new registry config
    pub fn new(host: impl Into<String>) -> Self {
        Self {
            host: host.into(),
            insecure: false,
            skip_tls_verify: false,
        }
    }

    /// Allow insecure HTTP connections
    pub fn insecure(mut self) -> Self {
        self.insecure = true;
        self
    }

    /// Skip TLS verification
    pub fn skip_tls(mut self) -> Self {
        self.skip_tls_verify = true;
        self
    }
}

/// Configuration for mounting a project into the sandbox.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfig {
    /// Host path to the project directory.
    pub path: PathBuf,
    /// Optional branch name (auto-generated if None).
    pub branch: Option<String>,
    /// Mount point inside the VM (default: the guest user's home).
    #[serde(default = "default_project_mount_point")]
    pub mount_point: String,
    /// Whether auto-sync is enabled. When false, clones are created without source branches.
    #[serde(default)]
    pub auto_sync: bool,
}

/// Of a sandbox whose record names none: older versions had the project at the home.
fn default_project_mount_point() -> String {
    GUEST_HOME.to_string()
}

/// The home of the guest's user. A shared volume can be mounted there, so a
/// project is in a folder inside it ([`project_mount_point`]).
pub const GUEST_HOME: &str = "/home/developer";

/// Where a new sandbox has its project, and runs its agent: a folder of its own
/// inside the guest home, named after the project (`/home/developer/my-app`).
/// Claude never keeps workspace trust for the home folder itself ("Yes lasts for
/// this session only"); in this folder it is kept. The name keeps letters, digits,
/// `.`, `_` and `-` (anything else becomes `-`), never starts with `.` or `-` (the
/// agents' own state folders are dot folders), and is `project` when nothing is
/// left.
pub fn project_mount_point(project: &Path) -> String {
    // A path like `..` or `.` has no name of its own.
    let named = project
        .file_name()
        .is_none()
        .then(|| project.canonicalize().ok())
        .flatten();
    let base = named
        .as_deref()
        .unwrap_or(project)
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let clean: String = base
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '-'
            }
        })
        .collect();
    let name = clean
        .trim_start_matches(['.', '-'])
        .chars()
        .take(64)
        .collect::<String>();
    let name = if name.is_empty() {
        "project".to_string()
    } else {
        name
    };
    format!("{}/{}", GUEST_HOME, name)
}

impl SandboxConfig {
    /// Put the project where a new sandbox has it ([`project_mount_point`]), and
    /// start there when no other working folder was chosen.
    pub fn place_project(&mut self) {
        let Some(project) = self.project.as_mut() else {
            return;
        };
        project.mount_point = project_mount_point(&project.path);
        if self.workdir == GUEST_HOME {
            self.workdir = project.mount_point.clone();
        }
    }
}

/// Agent-state directories that are nested virtiofs mounts inside the guest
/// home (the workspace). Git must never walk them: they hold large caches,
/// logs and SQLite databases and can stall or hang a `git add`/`status`/`commit`
/// running over the workspace home. The Unix host writes this block into its
/// clone's `.git/info/exclude`; on Windows the guest writes it into the clone
/// it seeds.
pub const AGENT_STATE_EXCLUDES: &str = "\
# nanosandbox: keep git out of the agent-state mounts nested in the workspace home
.claude/
.codex/
.agents/
.cursor/
.aider/
.gemini/
.nanosandbox/
.config/cursor/
.config/goose/
.config/opencode/
.config/crush/
.local/share/goose/
.local/share/opencode/
.local/share/crush/
.local/state/goose/
.local/state/opencode/
.cache/opencode/
.omo/
.omc/
.config/claude-omc/
";

/// Default OCI registry for agent images.
pub const DEFAULT_AGENTS_REGISTRY: &str = "ghcr.io/nanosandboxai/nanosandbox";

/// Known code-agent image names hosted in the agents registry.
const AGENT_IMAGES: &[&str] = &[
    "base",
    "docker-base",
    "claude",
    "claude-docker",
    "codex",
    "codex-docker",
    "cursor",
    "cursor-docker",
    "goose",
    "goose-docker",
    "opencode",
    "opencode-docker",
    "aider",
    "aider-docker",
    "gemini",
    "gemini-docker",
    "crush",
    "crush-docker",
    "oh-my-openagent",
    "oh-my-openagent-docker",
    "oh-my-codex",
    "oh-my-codex-docker",
    "oh-my-claude",
    "oh-my-claude-docker",
    "legacy",
];

/// Normalize an image reference: known agent names get the nanosandbox agent
/// image registry prefix, other bare names get `docker.io/library/`,
/// fully-qualified refs are returned unchanged.
pub fn normalize_image(image: &str) -> String {
    if image.is_empty() {
        return image.to_string();
    }
    let name_part = image.split(':').next().unwrap_or(image);
    let has_registry =
        name_part.contains('/') || name_part.contains('.') || image.starts_with("localhost");
    if has_registry {
        image.to_string()
    } else {
        let (name, tag) = if let Some((n, t)) = image.split_once(':') {
            (n, t)
        } else {
            (image, "latest")
        };
        if AGENT_IMAGES.contains(&name) {
            format!("{}/{}:{}", DEFAULT_AGENTS_REGISTRY, name, tag)
        } else {
            format!("docker.io/library/{}:{}", name, tag)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_sandbox_has_its_project_in_a_folder_of_its_own() {
        let at = |p: &str| project_mount_point(Path::new(p));
        assert_eq!(at("/w/my-app"), "/home/developer/my-app");
        assert_eq!(at("/w/My App!"), "/home/developer/My-App-");
        assert_eq!(at("/w/.config"), "/home/developer/config");
        // Letters outside ASCII become `-` (a guest path every agent and git handles).
        assert_eq!(at("/w/žluťoučký"), "/home/developer/lu-ou-k-");
        assert_eq!(at("/"), "/home/developer/project");
        assert_eq!(at("/w/..."), "/home/developer/project");
        assert!(at(&format!("/x/{}", "a".repeat(200))).len() <= "/home/developer/".len() + 64);
        let here = std::env::current_dir().unwrap();
        assert_eq!(at("."), project_mount_point(&here.canonicalize().unwrap()));

        let mut config = SandboxConfig::builder().project("/w/my-app", None).build();
        config.place_project();
        assert_eq!(config.workdir, "/home/developer/my-app");
        // A working folder that was chosen stays.
        config.workdir = "/srv".into();
        config.place_project();
        assert_eq!(config.workdir, "/srv");
        // A record without a place is one of an older version.
        let old: ProjectConfig = serde_json::from_str(r#"{"path": "/w/my-app"}"#).unwrap();
        assert_eq!(old.mount_point, GUEST_HOME);
    }

    #[test]
    fn a_disk_image_of_the_users_can_be_the_root_or_says_why_not() {
        let dir = tempfile::tempdir().unwrap();
        let file = |name: &str, bytes: &[u8]| {
            let path = dir.path().join(name);
            std::fs::write(&path, bytes).unwrap();
            path.to_string_lossy().into_owned()
        };
        let mut ext = vec![0; 4096];
        ext[1080..1082].copy_from_slice(&[0x53, 0xEF]);
        let good = RootfsConfig {
            source: RootfsSource::DiskImage,
            path: Some(file("ext", &ext)),
            fstype: None,
            format: None,
            read_only: true,
            overlay: false,
        };
        assert_eq!(good.check_users_image(), Ok(()));
        let with = |change: &dyn Fn(&mut RootfsConfig)| {
            let mut root = good.clone();
            change(&mut root);
            root.check_users_image()
        };
        let empty = file("empty", &[0; 4096]);
        assert_eq!(with(&|r| r.fstype = Some("ext2".into())), Ok(()));
        // What is in it can't be told so easily.
        let qcow2 =
            |r: &mut RootfsConfig| (r.path, r.format) = (Some(empty.clone()), Some("qcow2".into()));
        assert_eq!(with(&qcow2), Ok(()));
        for (says, change) in [
            ("no ext4", &|r: &mut RootfsConfig| {
                r.path = Some(empty.clone())
            }),
            ("no ext4", &|r| r.path = Some(file("tiny", b"x"))),
            ("read_only: true", &|r| r.read_only = false),
            ("not xfs", &|r| r.fstype = Some("xfs".into())),
            ("vhd", &|r| r.format = Some("vhd".into())),
            ("not found", &|r| r.path = None),
            ("not found", &|r| {
                r.path = Some(dir.path().to_string_lossy().into_owned())
            }),
        ] as [(&str, &dyn Fn(&mut RootfsConfig)); 7]
        {
            let why = with(change).unwrap_err();
            assert!(why.contains(says), "{says}: {why}");
        }
        // The runtime's own image is none of the user's, nor is a folder.
        assert_eq!(with(&|r| (r.overlay, r.read_only) = (true, false)), Ok(()));
        let folder = |r: &mut RootfsConfig| r.source = RootfsSource::LocalDir;
        assert_eq!(with(&folder), Ok(()));
    }

    #[test]
    fn test_sandbox_config_with_project() {
        let config = SandboxConfig::builder()
            .name("test")
            .image("alpine")
            .project("/tmp/myproject", None)
            .build();

        assert!(config.project.is_some());
        let proj = config.project.unwrap();
        assert_eq!(proj.path, std::path::PathBuf::from("/tmp/myproject"));
        assert!(proj.branch.is_none());
        assert_eq!(proj.mount_point, "/home/developer");
    }

    #[test]
    fn default_timeout_is_unlimited() {
        assert_eq!(
            SandboxConfig::default().timeout_secs,
            0,
            "the default sandbox timeout must be unlimited (0)"
        );
    }

    #[test]
    fn test_sandbox_config_with_project_and_branch() {
        let config = SandboxConfig::builder()
            .name("test")
            .image("alpine")
            .project_with_branch("/tmp/myproject", "feat/auth")
            .build();

        let proj = config.project.unwrap();
        assert_eq!(proj.branch, Some("feat/auth".to_string()));
    }

    #[test]
    fn test_sandbox_config_no_project() {
        let config = SandboxConfig::builder()
            .name("test")
            .image("alpine")
            .build();

        assert!(config.project.is_none());
    }

    // ── RuntimeMode tests ───────────────────────────────────────────────

    #[test]
    fn test_runtime_mode_default_is_legacy() {
        let config = SandboxConfig::builder()
            .name("test")
            .image("alpine")
            .build();
        assert_eq!(config.runtime_mode, RuntimeMode::Legacy);
    }

    #[test]
    fn test_runtime_mode_next() {
        let config = SandboxConfig::builder()
            .name("test")
            .image("alpine")
            .runtime_mode(RuntimeMode::Next)
            .build();
        assert_eq!(config.runtime_mode, RuntimeMode::Next);
    }

    #[test]
    fn test_runtime_mode_serde_snake_case() {
        let json = r#"{"name": "test", "image": "alpine", "runtime_mode": "next"}"#;
        let config: SandboxConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.runtime_mode, RuntimeMode::Next);

        let json = r#"{"name": "test", "image": "alpine", "runtime_mode": "legacy"}"#;
        let config: SandboxConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.runtime_mode, RuntimeMode::Legacy);
    }

    #[test]
    fn test_workspace_mode_default_is_isolated() {
        let config = SandboxConfig::builder().name("t").image("alpine").build();
        assert_eq!(config.workspace_mode, WorkspaceMode::Isolated);
    }

    #[test]
    fn test_workspace_mode_serde_snake_case() {
        let json = r#"{"name": "t", "image": "alpine", "workspace_mode": "shared"}"#;
        let config: SandboxConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.workspace_mode, WorkspaceMode::Shared);

        let json = r#"{"name": "t", "image": "alpine", "workspace_mode": "isolated"}"#;
        let config: SandboxConfig = serde_json::from_str(json).unwrap();
        assert_eq!(config.workspace_mode, WorkspaceMode::Isolated);
    }

    #[test]
    fn test_quota_defaults_are_unlimited() {
        let config = SandboxConfig::builder().name("t").image("alpine").build();
        assert_eq!(config.max_inodes, 0);
        assert_eq!(config.max_pids, 0);
        assert_eq!(config.io_bps, 0);
    }

    #[test]
    fn test_quota_serde() {
        let json = r#"{"name": "t", "image": "a", "max_inodes": 10000, "max_pids": 512, "io_bps": 1048576}"#;
        let c: SandboxConfig = serde_json::from_str(json).unwrap();
        assert_eq!((c.max_inodes, c.max_pids, c.io_bps), (10000, 512, 1048576));
    }

    // ── ConsoleSpec tests ───────────────────────────────────────────────

    #[test]
    fn test_console_spec_default() {
        let spec = ConsoleSpec::default();
        assert_eq!(spec.stdin_fd, 0);
        assert_eq!(spec.stdout_fd, 1);
        assert_eq!(spec.stderr_fd, 2);
        assert!(!spec.tty);
    }

    #[test]
    fn test_console_spec_custom() {
        let spec = ConsoleSpec {
            stdin_fd: 10,
            stdout_fd: 11,
            stderr_fd: 12,
            tty: true,
        };
        assert_eq!(spec.stdin_fd, 10);
        assert_eq!(spec.stdout_fd, 11);
        assert_eq!(spec.stderr_fd, 12);
        assert!(spec.tty);
    }

    #[test]
    fn test_console_spec_serde_roundtrip() {
        let spec = ConsoleSpec {
            stdin_fd: 3,
            stdout_fd: 4,
            stderr_fd: 5,
            tty: true,
        };
        let json = serde_json::to_string(&spec).unwrap();
        let deserialized: ConsoleSpec = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.stdin_fd, 3);
        assert_eq!(deserialized.stdout_fd, 4);
        assert_eq!(deserialized.stderr_fd, 5);
        assert!(deserialized.tty);
    }

    #[test]
    fn test_console_spec_serde_default_tty() {
        let json = r#"{"stdin_fd": 0, "stdout_fd": 1, "stderr_fd": 2}"#;
        let spec: ConsoleSpec = serde_json::from_str(json).unwrap();
        assert!(!spec.tty); // tty defaults to false
    }

    // ── ExtraMount tests ────────────────────────────────────────────────

    #[test]
    fn test_extra_mount_default_readonly() {
        let mount = ExtraMount {
            tag: "test".to_string(),
            host_path: "/host/test".to_string(),
            target: "/mnt/test".to_string(),
            readonly: false,
            give: false,
        };
        assert!(!mount.readonly);
    }

    #[test]
    fn test_extra_mount_readonly() {
        let mount = ExtraMount {
            tag: "config".to_string(),
            host_path: "/host/config".to_string(),
            target: "/mnt/config".to_string(),
            readonly: true,
            give: false,
        };
        assert!(mount.readonly);
    }

    #[test]
    fn test_extra_mount_serde_roundtrip() {
        let mount = ExtraMount {
            tag: "workspace".to_string(),
            host_path: "/host/workspace".to_string(),
            target: "/mnt/workspace".to_string(),
            readonly: false,
            give: false,
        };
        let json = serde_json::to_string(&mount).unwrap();
        let deserialized: ExtraMount = serde_json::from_str(&json).unwrap();
        assert_eq!(deserialized.tag, "workspace");
        assert_eq!(deserialized.host_path, "/host/workspace");
        assert_eq!(deserialized.target, "/mnt/workspace");
        assert!(!deserialized.readonly);
    }

    #[test]
    fn test_extra_mount_serde_readonly_default() {
        let json = r#"{"tag": "data", "host_path": "/host/data", "target": "/mnt/data"}"#;
        let mount: ExtraMount = serde_json::from_str(json).unwrap();
        assert_eq!(mount.host_path, "/host/data");
        assert!(!mount.readonly); // readonly defaults to false
    }

    // ── SandboxConfig next-mode builder tests ───────────────────────────

    #[test]
    fn test_sandbox_config_next_mode_with_console() {
        let console = ConsoleSpec {
            stdin_fd: 10,
            stdout_fd: 11,
            stderr_fd: 12,
            tty: true,
        };
        let config = SandboxConfig::builder()
            .name("next-test")
            .image("alpine")
            .runtime_mode(RuntimeMode::Next)
            .console(console)
            .build();

        assert_eq!(config.runtime_mode, RuntimeMode::Next);
        assert!(config.console.is_some());
        let c = config.console.unwrap();
        assert_eq!(c.stdin_fd, 10);
        assert!(c.tty);
    }

    #[test]
    fn test_sandbox_config_next_mode_with_extra_mounts() {
        let config = SandboxConfig::builder()
            .name("mount-test")
            .image("alpine")
            .runtime_mode(RuntimeMode::Next)
            .extra_mount("config", "/host/config", "/mnt/config", true)
            .extra_mount("workspace", "/host/workspace", "/mnt/workspace", false)
            .build();

        assert_eq!(config.extra_mounts.len(), 2);
        assert_eq!(config.extra_mounts[0].tag, "config");
        assert_eq!(config.extra_mounts[0].host_path, "/host/config");
        assert!(config.extra_mounts[0].readonly);
        assert_eq!(config.extra_mounts[1].tag, "workspace");
        assert_eq!(config.extra_mounts[1].host_path, "/host/workspace");
        assert!(!config.extra_mounts[1].readonly);
    }

    #[test]
    fn test_port_mapping_bind_address_roundtrip() {
        let m = PortMapping {
            host_port: 8080,
            container_port: 80,
            protocol: "tcp".to_string(),
            bind_address: Some("127.0.0.1".to_string()),
        };
        let json = serde_json::to_string(&m).unwrap();
        assert!(json.contains(r#""bind_address":"127.0.0.1""#));
        let back: PortMapping = serde_json::from_str(&json).unwrap();
        assert_eq!(back.bind_address.as_deref(), Some("127.0.0.1"));
    }

    #[test]
    fn test_port_mapping_bind_address_defaults_none() {
        let json = r#"{"host_port": 8080, "container_port": 80, "protocol": "tcp"}"#;
        let m: PortMapping = serde_json::from_str(json).unwrap();
        assert!(m.bind_address.is_none());
        let tcp = PortMapping::tcp(8080, 80);
        assert!(tcp.bind_address.is_none());
        let udp = PortMapping::udp(53, 53);
        assert!(udp.bind_address.is_none());
    }

    #[test]
    fn test_sandbox_config_legacy_ignores_next_fields() {
        // Legacy mode should not set console or extra_mounts by default
        let config = SandboxConfig::builder()
            .name("legacy-test")
            .image("alpine")
            .build();

        assert_eq!(config.runtime_mode, RuntimeMode::Legacy);
        assert!(config.console.is_none());
        assert!(config.extra_mounts.is_empty());
    }

    // ── DockerConfig tests ─────────────────────────────────────────────

    #[test]
    fn test_docker_config_defaults() {
        let cfg = DockerConfig::default();
        assert!(!cfg.enabled);
        assert_eq!(cfg.runtime, DockerRuntime::Dockerd);
        assert_eq!(cfg.storage_driver, DockerStorageDriver::Overlay2);
        assert_eq!(cfg.data_size_bytes, 20 * 1024 * 1024 * 1024);
        assert_eq!(cfg.network, DockerNetwork::Host);
        assert!(cfg.daemon_json.is_empty());
        assert!(cfg.preload_images.is_empty());
        assert!(!cfg.rootless);
        assert_eq!(cfg.socket, "/var/run/docker.sock");
    }

    #[test]
    fn test_docker_config_serde_roundtrip() {
        let cfg = DockerConfig {
            enabled: true,
            runtime: DockerRuntime::Podman,
            storage_driver: DockerStorageDriver::Vfs,
            data_size_bytes: 40 * 1024 * 1024 * 1024,
            network: DockerNetwork::Bridge,
            daemon_json: HashMap::from([(
                "log-level".to_string(),
                serde_json::from_str::<serde_json::Value>(r#""debug""#).unwrap(),
            )]),
            preload_images: vec!["alpine".to_string()],
            rootless: true,
            socket: "/run/docker.sock".to_string(),
            registry_auths: Vec::new(),
        };
        let json = serde_json::to_string(&cfg).unwrap();
        let back: DockerConfig = serde_json::from_str(&json).unwrap();
        assert!(back.enabled);
        assert_eq!(back.runtime, DockerRuntime::Podman);
        assert_eq!(back.storage_driver, DockerStorageDriver::Vfs);
        assert_eq!(back.data_size_bytes, 40 * 1024 * 1024 * 1024);
        assert_eq!(back.network, DockerNetwork::Bridge);
        assert_eq!(
            serde_json::to_string(back.daemon_json.get("log-level").unwrap()).unwrap(),
            r#""debug""#,
        );
        assert_eq!(back.preload_images, vec!["alpine".to_string()]);
        assert!(back.rootless);
        assert_eq!(back.socket, "/run/docker.sock");
    }

    #[test]
    fn test_docker_config_storage_driver_fuse_overlayfs_wire() {
        let cfg = DockerConfig {
            storage_driver: DockerStorageDriver::FuseOverlayfs,
            ..Default::default()
        };
        let json = serde_json::to_string(&cfg).unwrap();
        assert!(json.contains(r#""storage_driver":"fuse-overlayfs""#));
    }

    #[test]
    fn test_sandbox_config_docker_absent_is_byte_identical() {
        let config = SandboxConfig::builder().name("t").image("alpine").build();
        let json = serde_json::to_string(&config).unwrap();
        assert!(!json.contains("docker"));
    }

    #[test]
    fn test_sandbox_config_docker_roundtrip() {
        let mut config = SandboxConfig::builder().name("t").image("alpine").build();
        config.docker = Some(DockerConfig {
            enabled: true,
            runtime: DockerRuntime::Containerd,
            storage_driver: DockerStorageDriver::FuseOverlayfs,
            data_size_bytes: 10 * 1024 * 1024 * 1024,
            network: DockerNetwork::None,
            daemon_json: HashMap::new(),
            preload_images: vec!["busybox".to_string()],
            rootless: true,
            socket: "/run/docker.sock".to_string(),
            registry_auths: Vec::new(),
        });
        let json = serde_json::to_string(&config).unwrap();
        let back: SandboxConfig = serde_json::from_str(&json).unwrap();
        let docker = back.docker.unwrap();
        assert!(docker.enabled);
        assert_eq!(docker.runtime, DockerRuntime::Containerd);
        assert_eq!(docker.storage_driver, DockerStorageDriver::FuseOverlayfs);
        assert_eq!(docker.data_size_bytes, 10 * 1024 * 1024 * 1024);
        assert_eq!(docker.network, DockerNetwork::None);
        assert_eq!(docker.preload_images, vec!["busybox".to_string()]);
        assert!(docker.rootless);
        assert_eq!(docker.socket, "/run/docker.sock");
    }

    #[test]
    fn test_docker_validate_disabled_never_fails() {
        let cfg = DockerConfig {
            enabled: false,
            rootless: true,
            daemon_json: HashMap::from([(
                "iptables".to_string(),
                serde_json::from_str::<serde_json::Value>(r#"true"#).unwrap(),
            )]),
            ..DockerConfig::default()
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn test_docker_validate_rejects_rootless_when_enabled() {
        let cfg = DockerConfig {
            enabled: true,
            rootless: true,
            ..DockerConfig::default()
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("rootless"));
    }

    #[test]
    fn test_docker_validate_allows_clean_config() {
        let cfg = DockerConfig {
            enabled: true,
            daemon_json: HashMap::from([
                (
                    "log-driver".to_string(),
                    serde_json::from_str::<serde_json::Value>(r#""json-file""#).unwrap(),
                ),
                (
                    "log-level".to_string(),
                    serde_json::from_str::<serde_json::Value>(r#""debug""#).unwrap(),
                ),
                (
                    "log-opts".to_string(),
                    serde_json::from_str::<serde_json::Value>(r#"{"max-size":"10m"}"#).unwrap(),
                ),
            ]),
            preload_images: vec!["alpine".to_string(), "ghcr.io/x/y:latest".to_string()],
            ..DockerConfig::default()
        };
        assert!(cfg.validate().is_ok());
    }

    #[test]
    fn test_docker_validate_rejects_forbidden_daemon_key() {
        let cfg = DockerConfig {
            enabled: true,
            daemon_json: HashMap::from([(
                "iptables".to_string(),
                serde_json::from_str::<serde_json::Value>(r#"true"#).unwrap(),
            )]),
            ..DockerConfig::default()
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("iptables"));
    }

    #[test]
    fn test_docker_validate_rejects_unknown_daemon_key() {
        let cfg = DockerConfig {
            enabled: true,
            daemon_json: HashMap::from([(
                "made-up-key".to_string(),
                serde_json::from_str::<serde_json::Value>(r#""x""#).unwrap(),
            )]),
            ..DockerConfig::default()
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("not allowed"));
    }

    #[test]
    fn test_docker_validate_rejects_credential_preload() {
        let cfg = DockerConfig {
            enabled: true,
            preload_images: vec!["https://u:p@host/img".to_string()],
            ..DockerConfig::default()
        };
        assert!(cfg.validate().is_err());

        let cfg2 = DockerConfig {
            enabled: true,
            preload_images: vec!["u:p@ghcr.io/img".to_string()],
            ..DockerConfig::default()
        };
        assert!(cfg2.validate().is_err());
    }

    #[test]
    fn test_docker_validate_rejects_empty_preload() {
        let cfg = DockerConfig {
            enabled: true,
            preload_images: vec!["".to_string()],
            ..DockerConfig::default()
        };
        let err = cfg.validate().unwrap_err();
        assert!(err.contains("preload"));
    }

    #[test]
    fn test_docker_validate_rejects_mirror_userinfo() {
        let cfg = DockerConfig {
            enabled: true,
            daemon_json: HashMap::from([(
                "registry-mirrors".to_string(),
                serde_json::from_str::<serde_json::Value>(r#"["https://user:pass@mirror"]"#)
                    .unwrap(),
            )]),
            ..DockerConfig::default()
        };
        assert!(cfg.validate().is_err());
    }

    #[test]
    fn validate_rejects_unimplemented_runtimes() {
        for rt in [DockerRuntime::Podman, DockerRuntime::Containerd] {
            let c = DockerConfig {
                enabled: true,
                runtime: rt,
                ..Default::default()
            };
            assert!(c.validate().unwrap_err().contains("only dockerd"));
        }
    }

    #[test]
    fn validate_rejects_fuse_overlayfs() {
        let c = DockerConfig {
            enabled: true,
            storage_driver: DockerStorageDriver::FuseOverlayfs,
            ..Default::default()
        };
        assert!(c.validate().unwrap_err().contains("fuse-overlayfs"));
    }

    #[test]
    fn validate_accepts_vfs_and_bridge() {
        let c = DockerConfig {
            enabled: true,
            storage_driver: DockerStorageDriver::Vfs,
            network: DockerNetwork::Bridge,
            ..Default::default()
        };
        assert!(c.validate().is_ok());
    }

    #[test]
    fn validate_rejects_network_none() {
        let c = DockerConfig {
            enabled: true,
            network: DockerNetwork::None,
            ..Default::default()
        };
        assert!(c.validate().unwrap_err().contains("network"));
    }

    #[test]
    fn validate_rejects_small_data_disk() {
        let c = DockerConfig {
            enabled: true,
            data_size_bytes: 4 * 1024 * 1024,
            ..Default::default()
        };
        assert!(c.validate().unwrap_err().contains("data_size_bytes"));
    }

    #[test]
    fn validate_socket_must_be_on_run_tmpfs() {
        for bad in [
            "relative.sock",
            "/var/lib/docker.sock",
            "/run/../etc/x.sock",
            "/run/a b.sock",
            "/run/",
            "/run//docker.sock",
            "/run/../etc/x",
        ] {
            let c = DockerConfig {
                enabled: true,
                socket: bad.into(),
                ..Default::default()
            };
            assert!(c.validate().unwrap_err().contains("socket"), "{bad}");
        }
        for good in ["/run/docker.sock", "/var/run/docker.sock", "/run/foo..sock"] {
            let c = DockerConfig {
                enabled: true,
                socket: good.into(),
                ..Default::default()
            };
            assert!(c.validate().is_ok(), "{good}");
        }
    }

    fn sample_auth() -> DockerRegistryAuth {
        DockerRegistryAuth {
            host: "ghcr.io".to_string(),
            username: "u".to_string(),
            password: "s3cr3t".to_string(),
        }
    }

    #[test]
    fn registry_auth_debug_redacts_password() {
        let auth = sample_auth();
        let dbg = format!("{:?}", auth);
        assert!(!dbg.contains("s3cr3t"), "{dbg}");
        assert!(dbg.contains("ghcr.io") && dbg.contains("u"), "{dbg}");
        let mut cfg = DockerConfig::default();
        cfg.registry_auths.push(sample_auth());
        assert!(!format!("{:?}", cfg).contains("s3cr3t"));
    }

    #[test]
    fn docker_config_without_auths_serializes_unchanged() {
        let json = serde_json::to_string(&DockerConfig::default()).unwrap();
        assert!(!json.contains("registry_auths"), "{json}");
    }

    #[test]
    fn move_registry_auths_into_env_strips_config_and_fills_env() {
        let mut cfg = DockerConfig {
            enabled: true,
            ..Default::default()
        };
        cfg.registry_auths.push(sample_auth());
        let mut env = HashMap::new();
        cfg.move_registry_auths_into_env(&mut env);
        assert!(cfg.registry_auths.is_empty());
        assert!(!serde_json::to_string(&cfg).unwrap().contains("s3cr3t"));
        let auths: Vec<DockerRegistryAuth> =
            serde_json::from_str(env.get(DOCKER_AUTH_ENV).unwrap()).unwrap();
        assert_eq!(auths, vec![sample_auth()]);
        assert_eq!(
            env.get("DOCKER_CONFIG").map(String::as_str),
            Some(DOCKER_CONFIG_DIR)
        );
    }

    #[test]
    fn test_normalize_image_oh_my_agents() {
        assert_eq!(
            normalize_image("oh-my-codex"),
            "ghcr.io/nanosandboxai/nanosandbox/oh-my-codex:latest"
        );
        assert_eq!(
            normalize_image("oh-my-openagent"),
            "ghcr.io/nanosandboxai/nanosandbox/oh-my-openagent:latest"
        );
        assert_eq!(
            normalize_image("oh-my-claude"),
            "ghcr.io/nanosandboxai/nanosandbox/oh-my-claude:latest"
        );
    }

    #[test]
    fn move_registry_auths_into_env_noop_without_auths() {
        let mut cfg = DockerConfig {
            enabled: true,
            ..Default::default()
        };
        let mut env = HashMap::new();
        cfg.move_registry_auths_into_env(&mut env);
        assert!(env.is_empty());
    }

    #[test]
    fn move_registry_auths_into_env_keeps_user_docker_config() {
        let mut cfg = DockerConfig {
            enabled: true,
            ..Default::default()
        };
        cfg.registry_auths.push(sample_auth());
        let mut env = HashMap::from([("DOCKER_CONFIG".to_string(), "/mine".to_string())]);
        cfg.move_registry_auths_into_env(&mut env);
        assert_eq!(env.get("DOCKER_CONFIG").map(String::as_str), Some("/mine"));
        assert!(env.contains_key(DOCKER_AUTH_ENV));
    }

    #[test]
    fn validate_ignores_everything_when_disabled() {
        let c = DockerConfig {
            enabled: false,
            runtime: DockerRuntime::Podman,
            data_size_bytes: 0,
            ..Default::default()
        };
        assert!(c.validate().is_ok());
    }

    #[test]
    fn normalize_image_maps_docker_variants_to_the_agents_registry() {
        assert_eq!(
            normalize_image("codex-docker"),
            "ghcr.io/nanosandboxai/nanosandbox/codex-docker:latest"
        );
        assert_eq!(
            normalize_image("docker-base"),
            "ghcr.io/nanosandboxai/nanosandbox/docker-base:latest"
        );
        assert_eq!(
            normalize_image("docker-base:1.2"),
            "ghcr.io/nanosandboxai/nanosandbox/docker-base:1.2"
        );
    }

    #[test]
    fn test_normalize_image_claude_unchanged() {
        assert_eq!(
            normalize_image("claude"),
            "ghcr.io/nanosandboxai/nanosandbox/claude:latest"
        );
    }
}
