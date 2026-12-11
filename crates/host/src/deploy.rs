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
/// Resolution order: `NANOSB_GUEST_BIN_DIR`, then `$NANOSB_HOME/guest-bin`
/// when `NANOSB_HOME` is an install root (absolute, existing:
/// `runtime_config::install_root`, the rule `libkrunfw` follows too), then
/// `~/.nanosandbox/guest-bin`.
pub fn guest_bin_dir() -> PathBuf {
    guest_bin_dir_for(
        std::env::var_os("NANOSB_GUEST_BIN_DIR").as_deref(),
        std::env::var_os("NANOSB_HOME").as_deref(),
        std::env::var_os("HOME").as_deref(),
    )
}

/// [`guest_bin_dir`] for explicit `NANOSB_GUEST_BIN_DIR`, `NANOSB_HOME` and
/// `HOME` values.
pub fn guest_bin_dir_for(
    guest_bin: Option<&std::ffi::OsStr>,
    nanosb_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> PathBuf {
    if let Some(dir) = guest_bin {
        return PathBuf::from(dir);
    }
    if let Some(root) = runtime_config::install_root(nanosb_home) {
        return root.join("guest-bin");
    }
    let home = home
        .filter(|h| !h.is_empty())
        .unwrap_or(std::ffi::OsStr::new("/tmp"));
    Path::new(home).join(".nanosandbox").join("guest-bin")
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
pub fn extract_boot_env(config_json: &str) -> anyhow::Result<(String, String)> {
    let mut cfg: runtime_config::SandboxConfig = serde_json::from_str(config_json)?;
    let env = std::mem::take(&mut cfg.env);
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

    let agent_dir = sandbox_dir.join("agent");
    let guest_path = stage_exec_agent(&agent_dir)?;
    let exec_sock = sandbox_dir.join("exec.sock");
    let _ = std::fs::remove_file(&exec_sock);
    let extra_mounts = vec![runtime_config::ExtraMount {
        tag: "agent".to_string(),
        host_path: agent_dir.to_string_lossy().to_string(),
        target: "/agent".to_string(),
        readonly: false,
    }];
    config.vsock_socket = Some(exec_sock.to_string_lossy().to_string());
    config.vsock_port = Some(EXEC_VSOCK_PORT);
    if config.command.is_none() {
        // No workload: the agent itself is PID 1 and serves exec directly.
        config.command = Some(guest_path);
        config.command_args = vec![EXEC_VSOCK_PORT.to_string()];
    } else {
        // Workload present: keep it as PID 1 (exit/stdio/signal contract) and
        // run the agent resident alongside it so exec still works.
        config.exec_agent = Some(guest_path);
    }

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

/// Block until the sandbox reports `Running`; fail on `Stopped`/`Error`/timeout.
pub fn wait_for_running(name: &str, timeout_secs: u64) -> anyhow::Result<()> {
    wait_for_running_progress(name, timeout_secs, &mut |_| {})
}

/// [`wait_for_running`], calling `on_boot` with each new boot phase / detail
/// the supervisor records in `state.json` while `Starting` (polled every
/// 100 ms; an unchanged phase is not reported again). Fails at once when the
/// start ends ([`start_ended`]), with the recorded reason.
pub fn wait_for_running_progress(
    name: &str,
    timeout_secs: u64,
    on_boot: &mut dyn FnMut(&crate::supervisor::BootProgress),
) -> anyhow::Result<()> {
    let client = crate::supervisor::client::SupervisorClient::new(name);
    wait_for_running_at(
        &client,
        std::time::Duration::from_secs(timeout_secs),
        on_boot,
    )
}

/// [`wait_for_running_progress`] for the sandbox `client` reads.
pub fn wait_for_running_at(
    client: &crate::supervisor::client::SupervisorClient,
    timeout: std::time::Duration,
    on_boot: &mut dyn FnMut(&crate::supervisor::BootProgress),
) -> anyhow::Result<()> {
    use crate::supervisor::SandboxState;
    let deadline = std::time::Instant::now() + timeout;
    let mut last: Option<crate::supervisor::BootProgress> = None;
    loop {
        if let Some(state) = client.read_state() {
            if let Some(boot) = state.boot.clone().filter(|b| last.as_ref() != Some(b)) {
                on_boot(&boot);
                last = Some(boot);
            }
            if state.state == SandboxState::Running {
                return Ok(());
            }
            if let Some(why) = start_ended(&state) {
                anyhow::bail!("{why}");
            }
        }
        if std::time::Instant::now() >= deadline {
            anyhow::bail!("timed out waiting for sandbox to start");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

/// Why a start that is still waited for has ended: a terminal state (its
/// recorded failure, see [`crate::supervisor::SupervisorState::start_failure_message`]),
/// or a live state whose supervisor process is gone (it crashed before it
/// could write one). `None` while the sandbox may still come up.
pub fn start_ended(state: &crate::supervisor::SupervisorState) -> Option<String> {
    if !state.state.is_active() {
        return Some(state.start_failure_message());
    }
    let gone = state
        .supervisor_pid
        .is_some_and(|pid| pid > 0 && !pid_alive(pid));
    gone.then(|| "sandbox failed to start: its supervisor exited (see supervisor.log)".to_string())
}

fn pid_alive(pid: i32) -> bool {
    // kill(pid, 0) sends no signal; EPERM still means the PID exists.
    let rc = unsafe { libc::kill(pid, 0) };
    rc == 0 || std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Block until the guest exec channel (`exec.sock`) appears, or fail on
/// timeout, or at once when the sandbox stops meanwhile ([`start_ended`]).
pub fn wait_for_exec_channel(name: &str, timeout_secs: u64) -> anyhow::Result<()> {
    let client = crate::supervisor::client::SupervisorClient::new(name);
    wait_for_exec_channel_at(&client, std::time::Duration::from_secs(timeout_secs))
}

/// [`wait_for_exec_channel`] for the sandbox `client` reads.
pub fn wait_for_exec_channel_at(
    client: &crate::supervisor::client::SupervisorClient,
    timeout: std::time::Duration,
) -> anyhow::Result<()> {
    let exec_sock = client.sandbox_dir().join("exec.sock");
    let deadline = std::time::Instant::now() + timeout;
    let mut polls = 0u32;
    while !exec_sock.exists() {
        // The state is read every 200 ms (the socket every 50 ms).
        if polls.is_multiple_of(4) {
            if let Some(why) = client.read_state().as_ref().and_then(start_ended) {
                anyhow::bail!("{why}");
            }
        }
        polls = polls.wrapping_add(1);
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

    use crate::supervisor::client::SupervisorClient;
    use crate::supervisor::{SandboxState, StartFailure, SupervisorState};

    fn state_dir(tag: &str, state: &SupervisorState) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nanosb-wait-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(state).unwrap(),
        )
        .unwrap();
        dir
    }

    fn st(
        state: SandboxState,
        supervisor_pid: Option<i32>,
        failure: Option<StartFailure>,
    ) -> SupervisorState {
        SupervisorState {
            sandbox_name: "w".into(),
            state,
            pid: None,
            exit_code: None,
            started_at: "t".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid,
            boot: None,
            failure,
        }
    }

    fn dead_pid() -> i32 {
        let mut child = std::process::Command::new("true").spawn().unwrap();
        let pid = child.id() as i32;
        child.wait().unwrap();
        pid
    }

    #[test]
    fn a_failed_start_ends_the_wait_at_once_with_its_reason() {
        let failed = st(
            SandboxState::Error,
            None,
            Some(StartFailure {
                phase: "guest".into(),
                reason: "the VM exited before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(),
            }),
        );
        let dir = state_dir("failed", &failed);
        let client = SupervisorClient::at(dir.clone());
        let t0 = std::time::Instant::now();
        let err = wait_for_running_at(&client, std::time::Duration::from_secs(30), &mut |_| {})
            .unwrap_err()
            .to_string();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.contains("libkrunfw.5.dylib"), "{err}");
        let err = wait_for_exec_channel_at(&client, std::time::Duration::from_secs(30))
            .unwrap_err()
            .to_string();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.contains("libkrunfw.5.dylib"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_supervisor_that_died_while_starting_ends_the_wait() {
        let dir = state_dir("died", &st(SandboxState::Starting, Some(dead_pid()), None));
        let client = SupervisorClient::at(dir.clone());
        let t0 = std::time::Instant::now();
        let err = wait_for_running_at(&client, std::time::Duration::from_secs(30), &mut |_| {})
            .unwrap_err()
            .to_string();
        assert!(t0.elapsed() < std::time::Duration::from_secs(1));
        assert!(err.contains("supervisor exited"), "{err}");
        // A stopped sandbox ends the exec wait too (no reason recorded).
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&st(SandboxState::Stopped, None, None)).unwrap(),
        )
        .unwrap();
        let err = wait_for_exec_channel_at(&client, std::time::Duration::from_secs(30))
            .unwrap_err()
            .to_string();
        assert!(err.contains("supervisor.log"), "{err}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_live_start_keeps_waiting() {
        let me = std::process::id() as i32;
        assert_eq!(
            start_ended(&st(SandboxState::Starting, Some(me), None)),
            None
        );
        assert_eq!(
            start_ended(&st(SandboxState::Running, Some(me), None)),
            None
        );
        assert_eq!(start_ended(&st(SandboxState::Starting, None, None)), None);
    }

    /// `prepare_supervisor_spawn` reads process-global env vars, so the tests
    /// that exercise it must not run concurrently.
    /// The exec agent comes from the same root as `libkrunfw`: the shared
    /// `runtime_config` cases, `install_root` column.
    #[test]
    fn guest_bin_follows_the_install_root_rule() {
        use std::ffi::OsStr;
        let cases: serde_json::Value = serde_json::from_str(include_str!(
            "../../../runtime/crates/runtime-config/tests/firmware-dir-cases.json"
        ))
        .unwrap();
        for case in cases.as_array().unwrap() {
            let name = case["name"].as_str().unwrap();
            let tmp = tempfile::tempdir().unwrap();
            let root = tmp.path();
            for dir in case["dirs"].as_array().unwrap() {
                std::fs::create_dir_all(root.join(dir.as_str().unwrap())).unwrap();
            }
            for who in case["libs"].as_array().unwrap() {
                let dir = match who.as_str().unwrap() {
                    "nsb" => root.join("nsb/libs"),
                    _ => root.join("home/.nanosandbox/libs"),
                };
                std::fs::create_dir_all(dir).unwrap();
            }
            let nanosb_home: Option<std::ffi::OsString> = match case["nanosb_home"].as_str() {
                None => None,
                Some("relative") => Some("nsb".into()),
                Some("empty") => Some("".into()),
                Some(rel) => Some(root.join(rel).into_os_string()),
            };
            let home = case["home"]
                .as_str()
                .map(|_| root.join("home").into_os_string());
            let want = if case["install_root"].as_bool().unwrap() {
                root.join("nsb/guest-bin")
            } else if let Some(home) = &home {
                Path::new(home).join(".nanosandbox/guest-bin")
            } else {
                PathBuf::from("/tmp/.nanosandbox/guest-bin")
            };
            let got = guest_bin_dir_for(None, nanosb_home.as_deref(), home.as_deref());
            assert_eq!(got, want, "{name}");
            // NANOSB_GUEST_BIN_DIR always wins.
            let explicit = guest_bin_dir_for(
                Some(OsStr::new("/x")),
                nanosb_home.as_deref(),
                home.as_deref(),
            );
            assert_eq!(explicit, PathBuf::from("/x"), "{name}");
        }
    }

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
