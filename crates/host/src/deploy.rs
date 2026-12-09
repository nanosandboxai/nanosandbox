//! FFI-free deploy helpers shared by the CLI and host-side consumers.

use std::path::{Path, PathBuf};

/// Guest vsock port the exec agent listens on (bridged to a host socket).
pub const EXEC_VSOCK_PORT: u32 = 1024;

/// Default budget for a sandbox to reach `Running` and for its exec channel to
/// come up. A cold start includes the image pull and rootfs extraction, which
/// can exceed one minute for large agent images, so allow five.
pub const SUPERVISOR_START_TIMEOUT_SECS: u64 = 300;

/// Host directory holding the cross-compiled guest binaries (exec agent).
///
/// Resolution order: `NANOSB_GUEST_BIN_DIR`, then `$NANOSB_HOME/guest-bin`,
/// then `~/.nanosandbox/guest-bin`.
pub fn guest_bin_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("NANOSB_GUEST_BIN_DIR") {
        return PathBuf::from(dir);
    }
    if let Ok(dir) = std::env::var("NANOSB_HOME") {
        return PathBuf::from(dir).join("guest-bin");
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home).join(".nanosandbox").join("guest-bin")
}

/// Path to the guest exec-agent binary for the host architecture, if staged.
pub fn exec_agent_path() -> Option<PathBuf> {
    let p = guest_bin_dir().join("exec-agent");
    p.exists().then_some(p)
}

/// Stage the exec agent into `dest` for injection into the guest.
///
/// Returns the guest-visible path to run as PID 1.
pub fn stage_exec_agent(dest: &Path) -> anyhow::Result<String> {
    let src = exec_agent_path().ok_or_else(|| {
        anyhow::anyhow!(
            "exec agent not found at {}; build it with:\n  \
             cd guest/crates/exec-agent && \
             RUSTFLAGS=\"-C linker=rust-lld\" cargo build \
             --target aarch64-unknown-linux-musl --release\n  \
             then copy it to {}",
            guest_bin_dir().join("exec-agent").display(),
            guest_bin_dir().display()
        )
    })?;
    std::fs::create_dir_all(dest)?;
    let target = dest.join("exec-agent");
    std::fs::copy(&src, &target)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&target, std::fs::Permissions::from_mode(0o755));
    }
    Ok("/agent/exec-agent".to_string())
}

/// Where a sandbox's env/secrets came from, recorded so `restart` can
/// re-resolve them without persisting any secret values.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize, Default)]
pub struct Origin {
    /// `"manifest"` (declared in sandbox.yml) or `"cli"` (`nanosb run` flags).
    pub source: String,
    /// Env **key names** only (never values) to re-resolve on restart.
    #[serde(default)]
    pub env_keys: Vec<String>,
    /// `--env-file` path(s) to re-read on restart.
    #[serde(default)]
    pub env_files: Vec<String>,
    /// Path to the declaring `sandbox.yml`, when `source == "manifest"`.
    #[serde(default)]
    pub manifest_path: Option<String>,
}

impl Origin {
    pub fn cli(env_keys: Vec<String>, env_files: Vec<String>) -> Self {
        Self {
            source: "cli".to_string(),
            env_keys,
            env_files,
            manifest_path: None,
        }
    }

    pub fn manifest(manifest_path: Option<String>, env_keys: Vec<String>) -> Self {
        Self {
            source: "manifest".to_string(),
            env_keys,
            env_files: Vec::new(),
            manifest_path,
        }
    }

    pub fn to_json(&self) -> String {
        serde_json::to_string(self).unwrap_or_else(|_| "{}".to_string())
    }
}

/// Limits for inline `agent_config` files (see plan §4.2).
const AGENT_CONFIG_MAX_FILES: usize = 32;
const AGENT_CONFIG_MAX_FILE_BYTES: usize = 256 * 1024;
const AGENT_CONFIG_MAX_TOTAL_BYTES: usize = 1024 * 1024;

/// Validate an `agent_config` key: relative, non-empty, no NUL, no `..`.
fn validate_agent_config_key(key: &str) -> anyhow::Result<()> {
    if key.is_empty() {
        anyhow::bail!("agent_config key must not be empty");
    }
    if key.contains('\0') {
        anyhow::bail!("agent_config key must not contain NUL bytes");
    }
    let p = Path::new(key);
    if p.is_absolute() {
        anyhow::bail!("agent_config key must be relative, got absolute: {key}");
    }
    for comp in p.components() {
        match comp {
            std::path::Component::ParentDir => {
                anyhow::bail!("agent_config key must not contain '..': {key}")
            }
            std::path::Component::CurDir => {
                anyhow::bail!("agent_config key must not contain '.': {key}")
            }
            _ => {}
        }
    }
    if key.split('/').any(|c| c == "." || c.is_empty()) {
        anyhow::bail!("agent_config key must not contain '.' or empty path components: {key}");
    }
    Ok(())
}

/// Reject writing through a symlinked parent component under `root`.
fn reject_symlink_parents(root: &Path, target: &Path) -> anyhow::Result<()> {
    // Reject a symlinked target too: `std::fs::write` follows it, so a link
    // planted at the planned file path could redirect the write outside the
    // sandbox directory.
    if let Ok(meta) = std::fs::symlink_metadata(target) {
        if meta.file_type().is_symlink() {
            anyhow::bail!("agent_config target is a symlink: {}", target.display());
        }
    }
    let rel = target
        .strip_prefix(root)
        .map_err(|_| anyhow::anyhow!("agent_config target escapes the sandbox dir"))?;
    let mut cur = root.to_path_buf();
    for comp in rel.parent().unwrap_or(Path::new("")).components() {
        cur.push(comp);
        match std::fs::symlink_metadata(&cur) {
            Ok(meta) if meta.file_type().is_symlink() => {
                anyhow::bail!(
                    "agent_config parent component is a symlink: {}",
                    cur.display()
                )
            }
            Ok(_) => {}
            Err(_) => break, // component not yet created; nothing to check
        }
    }
    Ok(())
}

/// Split a serialized sandbox config into (config without env, env JSON object).
///
/// Secrets must not be persisted to disk nor placed on the supervisor command
/// line; the env is delivered separately via the supervisor's process environment.
/// Docker registry credentials are secrets too: they move out of
/// `docker.registry_auths` into the env (`NANOSB_DOCKER_AUTH`, `DOCKER_CONFIG`).
pub fn extract_boot_env(config_json: &str) -> anyhow::Result<(String, String)> {
    let mut cfg: runtime_config::SandboxConfig = serde_json::from_str(config_json)?;
    let mut env = std::mem::take(&mut cfg.env);
    if let Some(docker) = cfg.docker.as_mut() {
        docker.move_registry_auths_into_env(&mut env);
    }
    Ok((serde_json::to_string(&cfg)?, serde_json::to_string(&env)?))
}

/// Everything needed to spawn a supervisor for a `SandboxSpec`, computed once so
/// `nanosb supervise` and the helper (`create_sandbox`) never diverge.
#[derive(Debug, Clone)]
pub struct SupervisorSpawn {
    pub name: String,
    pub sandbox_dir: PathBuf,
    pub config_json: String,
    pub extra_mounts_json: String,
    pub boot_env_json: String,
    pub origin_json: String,
    pub timeout_secs: u32,
}

/// Prepare the on-disk wiring + spawn payload for a sandbox spec: stage the
/// guest exec-agent, set the vsock `exec.sock`, and build the `agent` virtiofs
/// extra mount. Shared by every entry point that spawns a supervisor.
pub fn prepare_supervisor_spawn(
    spec: &nanosb_protocol::SandboxSpec,
) -> anyhow::Result<SupervisorSpawn> {
    let name = spec
        .name
        .clone()
        .ok_or_else(|| anyhow::anyhow!("spec.name is required"))?;
    let mut config = crate::spec::spec_to_config(spec)?;

    let sandbox_dir = crate::supervisor::sandboxes_root().join(&name);

    // Materialize inline agent config files and append file mounts after the
    // spec's existing mounts so they override directory mounts.
    if !spec.agent_config.is_empty() {
        if spec.agent_config.len() > AGENT_CONFIG_MAX_FILES {
            anyhow::bail!("agent_config exceeds the {AGENT_CONFIG_MAX_FILES}-file limit");
        }
        let home = config
            .home
            .clone()
            .unwrap_or_else(|| "/home/developer".to_string());
        let agent_config_dir = sandbox_dir.join("agent-config");
        let mut total_bytes = 0usize;
        for (key, body) in &spec.agent_config {
            validate_agent_config_key(key)?;
            if body.len() > AGENT_CONFIG_MAX_FILE_BYTES {
                anyhow::bail!("agent_config file '{key}' exceeds the 256 KiB limit");
            }
            total_bytes += body.len();
            if total_bytes > AGENT_CONFIG_MAX_TOTAL_BYTES {
                anyhow::bail!("agent_config exceeds the 1 MiB total limit");
            }
            let host_file = agent_config_dir.join(key);
            reject_symlink_parents(&sandbox_dir, &host_file)?;
            if let Some(parent) = host_file.parent() {
                std::fs::create_dir_all(parent)?;
            }
            std::fs::write(&host_file, body)?;
            let guest_path = format!("{home}/{key}");
            let mut mount = runtime_config::Mount::virtiofs(&host_file, &guest_path);
            mount.file = true;
            mount.readonly = false;
            config.mounts.push(mount);
        }
    }

    let mut extra_mounts = vec![wire_exec_agent(&mut config, &sandbox_dir)?];
    // The exec channel is already wired above, so this only adds the data disk;
    // it is the same call the local front doors (`apply`, the TUI) make.
    extra_mounts.extend(wire_docker(&mut config, &sandbox_dir)?);

    let extra_mounts_json = serde_json::to_string(&extra_mounts)?;
    let config_json = serde_json::to_string(&config)?;
    let (config_json, boot_env_json) = extract_boot_env(&config_json)?;
    let origin_json = Origin::cli(Vec::new(), Vec::new()).to_json();

    Ok(SupervisorSpawn {
        name,
        sandbox_dir,
        config_json,
        extra_mounts_json,
        boot_env_json,
        origin_json,
        timeout_secs: config.timeout_secs,
    })
}

/// Stage the guest exec-agent into `<sandbox_dir>/agent`, bridge the vsock
/// `exec.sock`, and return the `agent` virtiofs extra mount.
///
/// With no workload `command` the agent becomes PID 1 and serves exec directly;
/// with a workload, the workload stays PID 1 (exit/stdio/signal contract) and
/// the agent runs resident alongside it (`exec_agent`). Running the agent also
/// moves the boot env into the guest env file instead of the kernel cmdline.
pub fn wire_exec_agent(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &Path,
) -> anyhow::Result<runtime_config::ExtraMount> {
    let agent_dir = sandbox_dir.join("agent");
    let guest_path = stage_exec_agent(&agent_dir)?;
    let exec_sock = sandbox_dir.join("exec.sock");
    let _ = std::fs::remove_file(&exec_sock);
    config.vsock_socket = Some(exec_sock.to_string_lossy().to_string());
    config.vsock_port = Some(EXEC_VSOCK_PORT);
    if config.command.is_none() {
        config.command = Some(guest_path);
        config.command_args = vec![EXEC_VSOCK_PORT.to_string()];
    } else {
        config.exec_agent = Some(guest_path);
    }
    Ok(runtime_config::ExtraMount {
        tag: "agent".to_string(),
        host_path: agent_dir.to_string_lossy().to_string(),
        target: "/agent".to_string(),
        readonly: false,
    })
}

/// Docker wiring shared by every front door (spec/helper, `nanosb apply`, the
/// TUI) so they cannot drift. Strict no-op unless `config.docker.enabled`.
///
/// When enabled: provisions the `/var/lib/docker` data disk
/// ([`ensure_docker_data_disk`]) and, if the exec channel is not wired yet
/// (`vsock_socket` unset), stages the exec-agent via [`wire_exec_agent`] — the
/// agent is what bootstraps dockerd in the guest. Returns the `agent` extra
/// mount when it staged one; the caller must mount it FIRST.
pub fn wire_docker(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &Path,
) -> anyhow::Result<Option<runtime_config::ExtraMount>> {
    if !config.docker.as_ref().is_some_and(|d| d.enabled) {
        return Ok(None);
    }
    let agent_mount = if config.vsock_socket.is_none() {
        Some(wire_exec_agent(config, sandbox_dir)?)
    } else {
        None
    };
    ensure_docker_data_disk(config, sandbox_dir)?;
    Ok(agent_mount)
}

/// Free bytes available to unprivileged users on the filesystem holding `dir`.
#[cfg(unix)]
fn free_space_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c_dir = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statvfs(c_dir.as_ptr(), &mut st) } != 0 {
        return None;
    }
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize))
}

#[cfg(not(unix))]
fn free_space_bytes(_dir: &Path) -> Option<u64> {
    None
}

/// The data disk is sparse, so oversubscription is allowed; warn (never fail)
/// when the host filesystem has less free space than the disk's apparent size.
fn warn_if_low_free_space(dir: &Path, data_size_bytes: u64) {
    if let Some(free) = free_space_bytes(dir) {
        if free < data_size_bytes {
            eprintln!(
                "warning: docker data disk is {} bytes but only {} bytes are free on {}; \
                 the sparse image can run out of host space",
                data_size_bytes,
                free,
                dir.display()
            );
        }
    }
}

/// When Docker is enabled, allocate a sparse raw ext4 data disk for
/// `/var/lib/docker` and register it as a disk-image mount on the config.
///
/// Idempotent across restarts: the image is created only if missing, grown
/// (never shrunk) if smaller than the requested size, and a mount is added only
/// if no `/var/lib/docker` disk-image mount already exists. Strict no-op when
/// Docker is absent or disabled. The image is sparse and not reserved up front; see
/// `warn_if_low_free_space`. Guest-side mkfs/mount lives in the exec-agent.
pub fn ensure_docker_data_disk(
    config: &mut runtime_config::SandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<()> {
    let Some(docker) = config.docker.as_ref() else {
        return Ok(());
    };
    if !docker.enabled {
        return Ok(());
    }
    let size = docker.data_size_bytes;
    if size == 0 {
        anyhow::bail!("docker.data_size_bytes must be non-zero");
    }
    std::fs::create_dir_all(sandbox_dir)?;
    let image = sandbox_dir.join("docker-data.img");
    warn_if_low_free_space(sandbox_dir, size);
    if !image.exists() {
        std::fs::File::create(&image)?.set_len(size)?;
    } else {
        let len = std::fs::metadata(&image)?.len();
        if len < size {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&image)?
                .set_len(size)?;
        }
    }
    let already_mounted = config
        .mounts
        .iter()
        .any(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some());
    if !already_mounted {
        config.mounts.push(runtime_config::Mount {
            host_path: image,
            container_path: "/var/lib/docker".to_string(),
            readonly: false,
            mount_type: runtime_config::MountType::Bind,
            file: false,
            disk_image: Some("raw".to_string()),
            fstype: Some("ext4".to_string()),
            options: Vec::new(),
            uid: None,
            gid: None,
        });
    }
    Ok(())
}

/// Block until the sandbox reports `Running`; fail on `Stopped`/`Error`/timeout.
pub fn wait_for_running(name: &str, timeout_secs: u64) -> anyhow::Result<()> {
    use crate::supervisor::client::SupervisorClient;
    use crate::supervisor::SandboxState;
    let client = SupervisorClient::new(name);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Some(state) = client.read_state() {
            match state.state {
                SandboxState::Running => return Ok(()),
                SandboxState::Stopped | SandboxState::Error => {
                    anyhow::bail!("sandbox failed to start (state: {:?})", state.state)
                }
                SandboxState::Starting => {}
            }
        }
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for sandbox to start");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Block until the guest exec channel (`exec.sock`) appears, or fail on timeout.
pub fn wait_for_exec_channel(name: &str, timeout_secs: u64) -> anyhow::Result<()> {
    let exec_sock = crate::supervisor::sandboxes_root()
        .join(name)
        .join("exec.sock");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    while !exec_sock.exists() {
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for the guest exec channel to come up");
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// `prepare_supervisor_spawn` reads process-global env vars, so the tests
    /// that exercise it must not run concurrently.
    static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    #[test]
    fn prepare_spawn_stages_exec_agent_and_wires_vsock() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!("nanosb-host-deploy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-test".to_string());
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert_eq!(cfg.vsock_port, Some(EXEC_VSOCK_PORT));
        assert!(cfg
            .vsock_socket
            .as_deref()
            .is_some_and(|s| s.ends_with("exec.sock")));
        assert_eq!(cfg.command.as_deref(), Some("/agent/exec-agent"));

        let mounts: Vec<runtime_config::ExtraMount> =
            serde_json::from_str(&sp.extra_mounts_json).unwrap();
        assert_eq!(mounts.len(), 1);
        assert_eq!(mounts[0].tag, "agent");
        assert_eq!(mounts[0].target, "/agent");
        assert!(sp.sandbox_dir.join("agent/exec-agent").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_keeps_workload_and_runs_agent_resident() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-resident-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-resident-test".to_string());
        spec.command = Some("/bin/sleep".to_string());
        spec.command_args = vec!["60".to_string()];
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert_eq!(cfg.command.as_deref(), Some("/bin/sleep"));
        assert_eq!(cfg.command_args, vec!["60".to_string()]);
        assert_eq!(cfg.exec_agent.as_deref(), Some("/agent/exec-agent"));

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// The local front doors (`nanosb apply`, the TUI) build a config from
    /// sandbox.yml and call `wire_docker`: it must add the data disk mount and
    /// stage the exec-agent resident next to the agent workload.
    #[test]
    fn wire_docker_for_local_config_adds_disk_and_resident_exec_agent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp =
            std::env::temp_dir().join(format!("nanosb-host-wire-docker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);

        let sandbox_dir = tmp.join("sb");
        let mut cfg = runtime_config::SandboxConfig {
            command: Some("claude".to_string()),
            docker: Some(runtime_config::DockerConfig {
                enabled: true,
                data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
                ..Default::default()
            }),
            ..Default::default()
        };
        let mount = wire_docker(&mut cfg, &sandbox_dir).unwrap().unwrap();
        assert_eq!(mount.tag, "agent");
        assert_eq!(mount.target, "/agent");
        assert_eq!(cfg.command.as_deref(), Some("claude"));
        assert_eq!(cfg.exec_agent.as_deref(), Some("/agent/exec-agent"));
        assert_eq!(cfg.vsock_port, Some(EXEC_VSOCK_PORT));
        assert!(sandbox_dir.join("agent/exec-agent").exists());
        assert!(sandbox_dir.join("docker-data.img").exists());
        let disks: Vec<_> = cfg
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some())
            .collect();
        assert_eq!(disks.len(), 1);

        // Exec channel already wired (interactive TUI: agent is PID 1): only
        // the disk is added, no second agent mount.
        let mut cfg2 = cfg.clone();
        cfg2.mounts.clear();
        assert!(wire_docker(&mut cfg2, &sandbox_dir).unwrap().is_none());
        assert_eq!(
            cfg2.mounts
                .iter()
                .filter(|m| m.container_path == "/var/lib/docker")
                .count(),
            1
        );

        // Docker disabled: strict no-op.
        let mut cfg3 = runtime_config::SandboxConfig::default();
        assert!(wire_docker(&mut cfg3, &tmp.join("sb3")).unwrap().is_none());
        assert!(cfg3.vsock_socket.is_none() && cfg3.mounts.is_empty());
        assert!(!tmp.join("sb3").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_with_docker_creates_data_disk_and_mount() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp =
            std::env::temp_dir().join(format!("nanosb-host-deploy-docker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        let docker_mounts: Vec<_> = cfg
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker")
            .collect();
        assert_eq!(docker_mounts.len(), 1);
        assert_eq!(docker_mounts[0].disk_image.as_deref(), Some("raw"));
        assert_eq!(docker_mounts[0].fstype.as_deref(), Some("ext4"));

        let img = sp.sandbox_dir.join("docker-data.img");
        assert!(img.exists());
        assert_eq!(
            std::fs::metadata(&img).unwrap().len(),
            runtime_config::DOCKER_MIN_DATA_SIZE_BYTES
        );

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn docker_registry_password_never_in_config_json() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-auth-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-auth-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        spec.registry.push(nanosb_protocol::RegistrySpec {
            host: "ghcr.io".to_string(),
            insecure: false,
            skip_tls_verify: false,
            username: Some("u".to_string()),
            password: Some("s3cr3t".to_string()),
        });
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        assert!(!sp.config_json.contains("s3cr3t"), "{}", sp.config_json);
        assert!(!sp.config_json.contains("registry_auths"));
        let env: std::collections::HashMap<String, String> =
            serde_json::from_str(&sp.boot_env_json).unwrap();
        let auths: Vec<runtime_config::DockerRegistryAuth> =
            serde_json::from_str(env.get(runtime_config::DOCKER_AUTH_ENV).unwrap()).unwrap();
        assert_eq!(auths.len(), 1);
        assert_eq!(auths[0].host, "ghcr.io");
        assert_eq!(auths[0].username, "u");
        assert_eq!(auths[0].password, "s3cr3t");
        assert_eq!(
            env.get("DOCKER_CONFIG").map(String::as_str),
            Some(runtime_config::DOCKER_CONFIG_DIR)
        );
        // Nothing under the sandbox dir (data disk image included) holds it.
        for entry in std::fs::read_dir(&sp.sandbox_dir).unwrap().flatten() {
            if entry.path().is_file() {
                let body = std::fs::read(entry.path()).unwrap();
                assert!(!body.windows(6).any(|w| w == b"s3cr3t"));
            }
        }

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn registry_creds_ignored_when_docker_disabled() {
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.registry.push(nanosb_protocol::RegistrySpec {
            host: "ghcr.io".to_string(),
            insecure: false,
            skip_tls_verify: false,
            username: Some("u".to_string()),
            password: Some("s3cr3t".to_string()),
        });
        let cfg = crate::spec::spec_to_config(&spec).unwrap();
        let (cfg_json, env_json) = extract_boot_env(&serde_json::to_string(&cfg).unwrap()).unwrap();
        assert!(!cfg_json.contains("s3cr3t"));
        assert!(!env_json.contains("s3cr3t"));
        assert!(!env_json.contains("DOCKER_CONFIG"));
    }

    #[test]
    fn prepare_spawn_with_docker_grows_existing_image() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-grow-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let gib = 1u64 << 30;
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-grow-test".to_string());
        let mut spawn_with = |size: u64| {
            spec.docker = Some(nanosb_protocol::DockerConfig {
                enabled: true,
                data_size_bytes: size,
                ..Default::default()
            });
            prepare_supervisor_spawn(&spec).unwrap()
        };
        let sp = spawn_with(gib);
        let img = sp.sandbox_dir.join("docker-data.img");
        assert_eq!(std::fs::metadata(&img).unwrap().len(), gib);
        spawn_with(2 * gib);
        assert_eq!(std::fs::metadata(&img).unwrap().len(), 2 * gib);
        spawn_with(gib);
        assert_eq!(std::fs::metadata(&img).unwrap().len(), 2 * gib);

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_with_docker_is_idempotent() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-idem-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-idem-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sp1 = prepare_supervisor_spawn(&spec).unwrap();
        let sp2 = prepare_supervisor_spawn(&spec).unwrap();

        let cfg1: runtime_config::SandboxConfig = serde_json::from_str(&sp1.config_json).unwrap();
        let cfg2: runtime_config::SandboxConfig = serde_json::from_str(&sp2.config_json).unwrap();
        let n1 = cfg1
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some())
            .count();
        let n2 = cfg2
            .mounts
            .iter()
            .filter(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some())
            .count();
        assert_eq!(n1, 1);
        assert_eq!(n2, 1);

        let img = sp2.sandbox_dir.join("docker-data.img");
        assert_eq!(
            std::fs::metadata(&img).unwrap().len(),
            runtime_config::DOCKER_MIN_DATA_SIZE_BYTES
        );

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_docker_disabled_adds_no_disk() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-disabled-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-disabled-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: false,
            data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert!(cfg
            .mounts
            .iter()
            .all(|m| m.container_path != "/var/lib/docker"));
        assert!(!sp.sandbox_dir.join("docker-data.img").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_without_docker_adds_no_disk() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-none-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-none-test".to_string());
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        assert!(cfg
            .mounts
            .iter()
            .all(|m| m.container_path != "/var/lib/docker"));
        assert!(!sp.sandbox_dir.join("docker-data.img").exists());

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn prepare_spawn_docker_zero_size_errors() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-deploy-docker-zero-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();

        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("host-deploy-docker-zero-test".to_string());
        spec.docker = Some(nanosb_protocol::DockerConfig {
            enabled: true,
            data_size_bytes: 0,
            ..Default::default()
        });
        let err = prepare_supervisor_spawn(&spec).unwrap_err();
        assert!(err.to_string().contains("data_size_bytes"));

        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn setup_env(tmp: &Path) {
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        std::env::set_var("NANOSB_HOME", tmp.join("home"));
    }

    fn teardown_env(tmp: &Path) {
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        std::env::remove_var("NANOSB_HOME");
        let _ = std::fs::remove_dir_all(tmp);
    }

    #[test]
    fn prepare_spawn_materializes_agent_config_and_appends_file_mount() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp =
            std::env::temp_dir().join(format!("nanosb-host-agent-config-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        setup_env(&tmp);

        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-test".to_string());
        spec.home = Some("/home/developer".to_string());
        spec.agent_config
            .insert(".omo/omo.jsonc".into(), "{\"categories\":{}}".into());
        let sp = prepare_supervisor_spawn(&spec).unwrap();

        let cfg: runtime_config::SandboxConfig = serde_json::from_str(&sp.config_json).unwrap();
        // The file mount is appended after the spec's mounts (none here).
        assert_eq!(cfg.mounts.len(), 1);
        let m = &cfg.mounts[0];
        assert!(m.file);
        assert!(!m.readonly);
        assert_eq!(m.container_path, "/home/developer/.omo/omo.jsonc");
        assert!(m.host_path.ends_with("agent-config/.omo/omo.jsonc"));
        // File written byte-identical.
        let written = std::fs::read_to_string(&m.host_path).unwrap();
        assert_eq!(written, "{\"categories\":{}}");

        teardown_env(&tmp);
    }

    #[test]
    fn prepare_spawn_rejects_agent_config_traversal() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-agent-config-traversal-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        setup_env(&tmp);

        for bad in [
            "../escape",
            "/abs/path",
            "a/../b",
            "a/./b",
            "a//b",
            "a/",
            "./a",
            "",
        ] {
            let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
            spec.name = Some("agent-config-traversal-test".to_string());
            spec.agent_config.insert(bad.to_string(), "x".into());
            assert!(
                prepare_supervisor_spawn(&spec).is_err(),
                "expected rejection for key {bad:?}"
            );
        }

        teardown_env(&tmp);
    }

    #[test]
    fn reject_symlink_parents_rejects_symlinked_target() {
        let dir =
            std::env::temp_dir().join(format!("nanosb-host-symlink-target-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let sandbox_dir = dir.join("sandbox");
        std::fs::create_dir_all(sandbox_dir.join("agent-config").join(".omo")).unwrap();
        let outside = dir.join("outside.jsonc");
        std::fs::write(&outside, "{}").unwrap();
        let target = sandbox_dir
            .join("agent-config")
            .join(".omo")
            .join("omo.jsonc");
        std::os::unix::fs::symlink(&outside, &target).unwrap();

        let err = reject_symlink_parents(&sandbox_dir, &target).unwrap_err();
        assert!(err.to_string().contains("symlink"), "got: {err}");

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prepare_spawn_enforces_agent_config_limits() {
        let _guard = ENV_LOCK.lock().unwrap();
        let tmp = std::env::temp_dir().join(format!(
            "nanosb-host-agent-config-limits-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&tmp);
        setup_env(&tmp);

        // Per-file limit: 256 KiB + 1.
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-limit-test".to_string());
        spec.agent_config
            .insert("big".into(), "x".repeat(256 * 1024 + 1));
        assert!(prepare_supervisor_spawn(&spec).is_err());

        // File-count limit: 33 files.
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-limit-test".to_string());
        for i in 0..33 {
            spec.agent_config.insert(format!("f{i}"), "x".into());
        }
        assert!(prepare_supervisor_spawn(&spec).is_err());

        // Total limit: 1 MiB + 1 across two files.
        let mut spec = nanosb_protocol::SandboxSpec::new("alpine");
        spec.name = Some("agent-config-limit-test".to_string());
        spec.agent_config.insert("a".into(), "x".repeat(512 * 1024));
        spec.agent_config
            .insert("b".into(), "x".repeat(512 * 1024 + 1));
        assert!(prepare_supervisor_spawn(&spec).is_err());

        teardown_env(&tmp);
    }
}
