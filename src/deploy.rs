//! Deploy planning and supervisor spawning, shared by the CLI and TUI.
//!
//! The FFI-free pieces (exec-agent staging, origin tracking, boot-env splitting)
//! now live in `nanosb-host` and are re-exported here for compatibility.

use crate::supervisor::client::SupervisorClient;

pub use nanosb_host::deploy::{
    ensure_docker_data_disk, exec_agent_path, extract_boot_env, guest_bin_dir, materialize_docker,
    plan_docker, prepare_supervisor_spawn, stage_exec_agent, wait_for_exec_channel,
    wait_for_running, wire_docker, wire_exec_agent, DockerWiring, Origin, SupervisorSpawn,
    EXEC_AGENT_IDLE_ARG, EXEC_VSOCK_PORT, SUPERVISOR_START_TIMEOUT_SECS,
};

/// Spawn a detached supervisor process for `sandbox_name`.
pub fn spawn_supervisor(
    sandbox_name: &str,
    config_json: &str,
    extra_mounts_json: &str,
    boot_env_json: &str,
    origin_json: &str,
    timeout_secs: u32,
) -> anyhow::Result<()> {
    spawn_supervisor_with_pid(
        sandbox_name,
        config_json,
        extra_mounts_json,
        boot_env_json,
        origin_json,
        timeout_secs,
    )
    .map(|_| ())
}

/// Spawn a detached supervisor process and return its pid. The child is
/// re-parented to init; use [`spawn_supervisor_foreground`] when the caller
/// must own and reap it.
pub fn spawn_supervisor_with_pid(
    sandbox_name: &str,
    config_json: &str,
    extra_mounts_json: &str,
    boot_env_json: &str,
    origin_json: &str,
    timeout_secs: u32,
) -> anyhow::Result<u32> {
    let sp = SupervisorSpawn {
        name: sandbox_name.to_string(),
        sandbox_dir: SupervisorClient::new(sandbox_name)
            .sandbox_dir()
            .to_path_buf(),
        config_json: config_json.to_string(),
        extra_mounts_json: extra_mounts_json.to_string(),
        boot_env_json: boot_env_json.to_string(),
        origin_json: origin_json.to_string(),
        timeout_secs,
    };
    let child = spawn_supervisor_child(&sp, false)?;
    let pid = child.id();
    drop(child);
    Ok(pid)
}

/// Spawn the supervisor as a live child of the caller (no `setsid`, no `drop`),
/// so an external parent (the shim) owns and reaps it. Used by
/// `nanosb supervise --foreground`. Keep the returned guard for as long as the
/// child lives: it ties the child's lifetime to the caller where the OS needs it.
pub fn spawn_supervisor_foreground(
    sp: &SupervisorSpawn,
) -> anyhow::Result<(
    std::process::Child,
    nanosb_platform::process::OwnedChildGuard,
)> {
    let mut child = spawn_supervisor_child(sp, true)?;
    match nanosb_platform::process::own_child(&child) {
        Ok(guard) => Ok((child, guard)),
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            nanosb_host::capacity::release_reservation(&sp.name);
            Err(anyhow::anyhow!(
                "failed to take ownership of supervisor: {e}"
            ))
        }
    }
}

/// Map a `wait()` status to the task exit code: the exit code, or `128 + signal`
/// when the process was killed by a signal (the #164 contract).
pub fn exit_code_from_status(status: std::process::ExitStatus) -> i32 {
    nanosb_platform::process::contract_exit_code(status)
}

fn spawn_supervisor_child(
    sp: &SupervisorSpawn,
    foreground: bool,
) -> anyhow::Result<std::process::Child> {
    // Tests run under the cargo test harness binary, which does not know the
    // `__supervise` subcommand. Honor NANOSB_BINARY_PATH (as the runtime does)
    // so tests can spawn the real nanosb binary.
    let exe = match std::env::var("NANOSB_BINARY_PATH") {
        Ok(path) if !path.is_empty() => std::path::PathBuf::from(path),
        _ => std::env::current_exe()?,
    };
    std::fs::create_dir_all(sp.sandbox_dir.join("logs"))?;
    let config_path = sp.sandbox_dir.join("config.json");
    std::fs::write(&config_path, &sp.config_json)?;
    let deploy = serde_json::json!({
        "config_json": sp.config_json,
        "extra_mounts_json": sp.extra_mounts_json,
    });
    let deploy_path = sp.sandbox_dir.join("deploy.json");
    std::fs::write(&deploy_path, deploy.to_string())?;
    let origin_path = sp.sandbox_dir.join("origin.json");
    std::fs::write(&origin_path, &sp.origin_json)?;
    let supervisor_log_path = sp.sandbox_dir.join("logs").join("supervisor.log");
    let supervisor_log = std::fs::File::create(&supervisor_log_path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        for path in [
            &config_path,
            &deploy_path,
            &origin_path,
            &supervisor_log_path,
        ] {
            let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o644));
        }
    }
    let supervisor_log_err = supervisor_log.try_clone()?;

    let (need_mb, need_cpus) = sandbox_resources(&sp.config_json);
    nanosb_host::capacity::reserve(&sp.name, need_mb, need_cpus)
        .map_err(|e| anyhow::anyhow!("{e}"))?;

    let mut cmd = std::process::Command::new(&exe);
    cmd.arg("__supervise")
        .arg(&sp.name)
        .arg(&sp.config_json)
        .arg("--extra-mounts-json")
        .arg(&sp.extra_mounts_json)
        .arg("--timeout-secs")
        .arg(sp.timeout_secs.to_string())
        .env("NANOSB_BOOT_ENV", &sp.boot_env_json)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::from(supervisor_log))
        .stderr(std::process::Stdio::from(supervisor_log_err));
    if foreground {
        cmd.arg("--foreground");
    } else {
        nanosb_platform::process::configure_detached(&mut cmd);
    }
    match cmd.spawn() {
        Ok(child) => Ok(child),
        Err(e) => {
            nanosb_host::capacity::release_reservation(&sp.name);
            Err(anyhow::anyhow!("failed to spawn supervisor: {}", e))
        }
    }
}

/// Extract `(memory_mb, cpus)` from a serialized sandbox config JSON.
fn sandbox_resources(config_json: &str) -> (u64, u32) {
    let v: serde_json::Value = serde_json::from_str(config_json).unwrap_or_default();
    let memory_mb = v.get("memory_mb").and_then(|x| x.as_u64()).unwrap_or(0);
    let cpus = v.get("cpus").and_then(|x| x.as_u64()).unwrap_or(0) as u32;
    (memory_mb, cpus)
}

/// Poll until the supervisor reports `Running`, `Error`, or the timeout elapses.
/// Why the supervisor failed to start: its last `ERROR` line in
/// `logs/supervisor.log` (escape sequences and the log prefix removed), or a
/// pointer to the log when there is none.
pub fn startup_error(sandbox_dir: &std::path::Path) -> String {
    const TAIL: u64 = 64 * 1024;
    let path = sandbox_dir.join("logs").join("supervisor.log");
    let fallback = format!("see {}", path.display());
    let Ok(bytes) = std::fs::read(&path) else {
        return fallback;
    };
    let start = bytes.len().saturating_sub(TAIL as usize);
    let text = String::from_utf8_lossy(&bytes[start..]);
    let Some(line) = text
        .lines()
        .rev()
        .find(|l| strip_ansi(l).contains(" ERROR "))
    else {
        return fallback;
    };
    let line = strip_ansi(line);
    // `<time> ERROR <target>: <message>`
    let after = line.split_once(" ERROR ").map_or(line.as_str(), |(_, m)| m);
    let msg = after.split_once(": ").map_or(after, |(_, m)| m).trim();
    let msg: String = msg.chars().filter(|c| !c.is_control()).take(500).collect();
    if msg.is_empty() {
        fallback
    } else {
        format!("{msg} (details in {})", path.display())
    }
}

fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for d in chars.by_ref() {
                    if d.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

pub async fn wait_supervisor_running(
    client: &SupervisorClient,
    timeout_secs: u64,
) -> anyhow::Result<()> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Some(state) = client.read_state() {
            match state.state {
                crate::supervisor::SandboxState::Running => return Ok(()),
                crate::supervisor::SandboxState::Error => {
                    anyhow::bail!(
                        "sandbox failed to start: {}",
                        startup_error(client.sandbox_dir())
                    )
                }
                _ => {}
            }
        }
        if std::time::Instant::now() > deadline {
            anyhow::bail!("timed out waiting for sandbox to start");
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

/// Materialize a deploy plan on disk: create host mount roots and write config files.
pub fn materialize_plan(
    sandbox_dir: &std::path::Path,
    plan: &sandbox::deploy::DeployPlan,
) -> anyhow::Result<()> {
    std::fs::create_dir_all(sandbox_dir)?;
    for mount in &plan.mounts {
        let host = &mount.host_path;
        if host.starts_with(sandbox_dir) {
            std::fs::create_dir_all(host)?;
        } else if !host.exists() {
            anyhow::bail!("mount host path does not exist: {}", host.display());
        }
    }

    for file in &plan.config_files {
        let path = match sandbox::deploy::merged_config_path(&file.relative_path) {
            Some(merged) => sandbox_dir.join("state").join(merged),
            None => sandbox_dir.join("config").join(&file.relative_path),
        };
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&path, &file.content)?;
    }

    // Inline agent-config files are written AFTER generated config files so
    // user overrides win at the same guest path. They carry absolute host
    // paths under the sandbox state dir; parents are created and the file is
    // mode 0644 on Unix (agent config is non-secret and must be guest-readable).
    for file in &plan.agent_config_files {
        if let Some(parent) = file.host_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&file.host_path, &file.content)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&file.host_path, std::fs::Permissions::from_mode(0o644))?;
        }
    }

    // Agent state dirs hold session state and tokens, so keep them private
    // (0700). OmO's device service refuses a state dir that other users can
    // read (`insecure_state_dir`), which otherwise breaks its sign-in.
    {
        let state = sandbox_dir.join("state");
        let mut state_dirs: Vec<&std::path::Path> = Vec::new();
        state_dirs.push(&state);
        for mount in &plan.mounts {
            if mount.host_path.starts_with(&state) {
                state_dirs.push(&mount.host_path);
            }
        }
        for file in &plan.agent_config_files {
            if let Some(parent) = file.host_path.parent() {
                if parent.starts_with(&state) {
                    state_dirs.push(parent);
                }
            }
        }
        for dir in state_dirs {
            if dir.exists() {
                nanosb_platform::sys::restrict_to_user(dir, true)?;
            }
        }
    }
    Ok(())
}

/// Convert a deploy plan's mounts into runtime `ExtraMount` entries.
pub fn extra_mounts_from_plan(
    plan: &sandbox::deploy::DeployPlan,
) -> Vec<runtime::config::ExtraMount> {
    plan.mounts
        .iter()
        .enumerate()
        .map(|(index, mount)| runtime::config::ExtraMount {
            tag: format!("nanosb-{}", index),
            host_path: mount.host_path.to_string_lossy().to_string(),
            target: mount.guest_path.clone(),
            readonly: mount.readonly,
        })
        .collect()
}

/// Build the deploy plan and next-mode runtime config for an agent sandbox config.
pub fn deploy_plan_for(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<(sandbox::deploy::DeployPlan, runtime::config::SandboxConfig)> {
    let mut resolved =
        config
            .resolved_agent
            .clone()
            .unwrap_or_else(|| sandbox::ResolvedAgentConfig {
                agent_name: config
                    .agent
                    .clone()
                    .unwrap_or_else(|| "default".to_string()),
                prompt: config.prompt.clone().unwrap_or_default(),
                skills: Vec::new(),
                mcp_servers: config.mcp_servers.clone(),
                auto_mode: config.auto_mode,
                interactive: config.interactive,
                permissions: config.permissions,
                agent_type: config.agent_type,
                claude_settings: config.claude_settings.clone(),
            });
    // The sandbox.yml `prompt` is authoritative. Registry resolution (skills-only
    // or an agent definition) can leave the resolved prompt empty, which would
    // boot a headless agent with no task and no `--print` input.
    if let Some(prompt) = config.prompt.as_ref().filter(|p| !p.is_empty()) {
        resolved.prompt = prompt.clone();
    }
    let plan = sandbox::deploy::DeployPlanner::plan(config, &resolved, sandbox_dir, None)
        .map_err(|e| anyhow::anyhow!("{}", e))?;
    let mut rc = config.sandbox.clone();
    rc.runtime_mode = runtime::config::RuntimeMode::Next;
    // Windows: the exec agent is always in the guest (it boots the disk
    // image), so every sandbox serves the exec channel: `nanosb exec` works
    // and the isolated workspace syncs over it (WIN-43).
    #[cfg(windows)]
    if rc.vsock_socket.is_none() {
        rc.vsock_socket = Some(sandbox_dir.join("exec.sock").to_string_lossy().into_owned());
        rc.vsock_port = Some(EXEC_VSOCK_PORT);
    }
    let has_agent = config.agent_type.is_some()
        || config.agent.is_some()
        || config.prompt.is_some()
        || config.auto_mode;
    if has_agent && rc.user.is_none() && !rc.run_as_root {
        rc.user = Some("developer".to_string());
        if rc.home.is_none() {
            rc.home = Some("/home/developer".to_string());
        }
    }
    if has_agent {
        rc.command = Some(plan.agent_command.binary.clone());
        rc.command_args = plan.agent_command.args.clone();
        let agent_type = config.agent_type.unwrap_or(sandbox::AgentType::Claude);
        rc.env = sandbox::deploy::AgentCommandBuilder::build_env(
            &agent_type,
            config.auto_mode,
            config.permissions,
            &plan.env,
        );
        // Goose needs `GOOSE_PROVIDER`/`GOOSE_MODEL`; reuse the TUI resolver
        // (no-op when `GOOSE_PROVIDER` is already set, so explicit env wins).
        if agent_type == sandbox::AgentType::Goose {
            crate::agent_env::resolve_goose_env(&mut rc.env, config.model.as_deref());
        }
    }
    Ok((plan, rc))
}

/// Everything `nanosb apply` needs for one sandbox, computed WITHOUT touching
/// the sandbox dir, so the same plan (and hash) backs `--dry-run`, an
/// `unchanged` sandbox, and a real (re)spawn.
pub struct ApplyPlan {
    pub plan: sandbox::deploy::DeployPlan,
    /// Final runtime config, Docker wiring included.
    pub rc: runtime::config::SandboxConfig,
    pub docker: DockerWiring,
    /// [`config_hash`] of the config the supervisor will run (compared to the
    /// `config_hash` it records in `state.json`).
    pub desired_hash: String,
    pub config_json: String,
    pub boot_env_json: String,
    pub extra_mounts_json: String,
}

/// Build the [`ApplyPlan`] for one sandbox. Pure: Docker is planned with
/// [`plan_docker`]; its files are created by [`apply_side_effects`] only when
/// the sandbox is actually (re)spawned.
pub fn apply_plan_for(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &std::path::Path,
) -> anyhow::Result<ApplyPlan> {
    let (plan, mut rc) = deploy_plan_for(config, sandbox_dir)?;
    let mut extra_mounts = extra_mounts_from_plan(&plan);
    let docker = plan_docker(&mut rc, sandbox_dir)?;
    if let Some(agent_mount) = docker.agent_mount.clone() {
        // The guest init aborts the extra-mount loop on the first failure;
        // `/agent` always resolves, so mount it first.
        extra_mounts.insert(0, agent_mount);
        extra_mounts.insert(1, nanosb_host::deploy::agent_bin_mount(sandbox_dir));
    }
    let config_json_full = serde_json::to_string(&rc)?;
    let (config_json, boot_env_json) = extract_boot_env(&config_json_full)?;
    // Hash exactly what the supervisor will record: the spawn payload with the
    // boot env merged back in (see `run_supervisor`).
    let desired_hash = config_hash(&merge_boot_env(&config_json, &boot_env_json)?)?;
    let extra_mounts_json = serde_json::to_string(&extra_mounts)?;
    Ok(ApplyPlan {
        plan,
        rc,
        docker,
        desired_hash,
        config_json,
        boot_env_json,
        extra_mounts_json,
    })
}

/// `nanosb apply` action for a sandbox: `created` (no state), `recreated`
/// (forced or config changed), `unchanged` (running, same config) or
/// `started` (stopped, same config).
pub fn apply_action(
    state_hash: Option<&str>,
    desired_hash: &str,
    force: bool,
    running: bool,
) -> &'static str {
    match state_hash {
        None => "created",
        Some(h) if force || h != desired_hash => "recreated",
        Some(_) if running => "unchanged",
        Some(_) => "started",
    }
}

/// Files an [`ApplyPlan`] needs on disk before its supervisor is spawned (the
/// Docker data disk and, when planned, the staged exec-agent). Call it only for
/// an action other than `unchanged`, after any running VM has been stopped:
/// it must never touch a live sandbox's `exec.sock` or staged agent.
pub fn apply_side_effects(ap: &ApplyPlan, sandbox_dir: &std::path::Path) -> anyhow::Result<()> {
    materialize_docker(&ap.rc, sandbox_dir, &ap.docker)
}

/// Rebuild the config a supervisor runs from its spawn payload: `config_json`
/// (env stripped by `extract_boot_env`) with the boot env merged back into
/// `env`, exactly as `run_supervisor` does.
pub fn merge_boot_env(
    config_json: &str,
    boot_env_json: &str,
) -> anyhow::Result<runtime::config::SandboxConfig> {
    let mut cfg: runtime::config::SandboxConfig = serde_json::from_str(config_json)?;
    let env: std::collections::HashMap<String, String> = serde_json::from_str(boot_env_json)?;
    cfg.env.extend(env);
    Ok(cfg)
}

/// Canonical SHA-256 of the config a supervisor runs, recorded as
/// `config_hash` in `state.json` and compared by `nanosb apply`.
///
/// The config is serialized through `serde_json::Value`, whose objects are
/// key-sorted, so the `HashMap` fields (`env`, `labels`, `docker.daemon_json`,
/// ...) hash identically on every run. The boot env (including secrets) is
/// part of the hash so an env-only change is still detected; the digest lives
/// in the owner-only sandbox dir next to the `agent/env` file itself.
pub fn config_hash(cfg: &runtime::config::SandboxConfig) -> anyhow::Result<String> {
    Ok(sha256_hex(&serde_json::to_value(cfg)?.to_string()))
}

/// SHA-256 hex digest of a string (used for deploy config hashing).
pub fn sha256_hex(data: &str) -> String {
    use sha2::{Digest, Sha256};
    let mut hasher = Sha256::new();
    hasher.update(data.as_bytes());
    hasher
        .finalize()
        .iter()
        .map(|b| format!("{:02x}", b))
        .collect()
}

/// Parse `KEY=VALUE` flags and `.env`-style files (later files override earlier).
pub fn parse_env_vars(
    env_args: &[String],
    env_files: &[String],
) -> anyhow::Result<Vec<(String, String)>> {
    let mut vars = Vec::new();
    for path in env_files {
        const MAX_ENV_FILE: u64 = 1 << 20;
        match std::fs::symlink_metadata(path) {
            Ok(m) if m.file_type().is_symlink() => {
                anyhow::bail!("env file '{}' is a symlink; refusing", path)
            }
            Ok(m) if !m.is_file() => anyhow::bail!("env file '{}' is not a regular file", path),
            Ok(m) if m.len() > MAX_ENV_FILE => {
                anyhow::bail!("env file '{}' is too large ({} bytes)", path, m.len())
            }
            Ok(_) => {}
            Err(e) => anyhow::bail!("failed to access env file '{}': {}", path, e),
        }
        let content = std::fs::read_to_string(path)
            .map_err(|e| anyhow::anyhow!("Failed to read env file '{}': {}", path, e))?;
        for line in content.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some((key, value)) = line.split_once('=') {
                vars.push((key.trim().to_string(), value.trim().to_string()));
            }
        }
    }
    for entry in env_args {
        if let Some((key, value)) = entry.split_once('=') {
            vars.push((key.to_string(), value.to_string()));
        } else if let Ok(value) = std::env::var(entry) {
            vars.push((entry.to_string(), value));
        } else {
            anyhow::bail!(
                "Environment variable '{}' not found. Use KEY=VALUE format.",
                entry
            );
        }
    }
    Ok(vars)
}

/// Re-resolve a sandbox's boot env from its recorded origin.
pub fn resolve_boot_env(origin: &Origin) -> anyhow::Result<Option<String>> {
    if origin.source.is_empty() {
        return Ok(None);
    }
    let mut env: Vec<(String, String)> = Vec::new();
    if origin.source == "cli" {
        for path in &origin.env_files {
            env.extend(parse_env_vars(&[], std::slice::from_ref(path))?);
        }
        let mut missing: Vec<String> = Vec::new();
        for key in &origin.env_keys {
            match std::env::var(key) {
                Ok(val) => {
                    if !env.iter().any(|(k, _)| k == key) {
                        env.push((key.clone(), val));
                    }
                }
                Err(_) => {
                    if !env.iter().any(|(k, _)| k == key) {
                        missing.push(key.clone());
                    }
                }
            }
        }
        if !missing.is_empty() {
            anyhow::bail!(
                "cannot re-resolve env for restart; not set on host: {}",
                missing.join(", ")
            );
        }
    }
    let map: std::collections::HashMap<String, String> = env.into_iter().collect();
    Ok(Some(
        serde_json::to_string(&map).unwrap_or_else(|_| "{}".to_string()),
    ))
}

/// Whether `nanosb restart` should fall back to [`restart_sandbox`] (force-stop
/// and respawn the supervisor) after the protocol `restart` failed with `err`.
///
/// Only when the request could not have been acted on: the endpoint could not
/// be dialed, the connection broke, or the build does not support `restart`.
/// A delivered request whose ack failed (protocol error, unexpected frame, or a
/// read timeout) may still be restarting in place, so respawning would race a
/// second, concurrent restart; the error is reported instead.
pub fn restart_should_respawn(err: &nanosb_client::Error) -> bool {
    use nanosb_client::Error;
    match err {
        Error::Connect(_) | Error::Unsupported(_) => true,
        Error::Protocol(p) => p.code == nanosb_protocol::ErrorCode::Unsupported,
        Error::Io(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
        ),
        Error::Unexpected(_) | Error::Timeout(_) => false,
    }
}

/// Start (or restart) a stopped sandbox from its persisted `deploy.json`.
///
/// The supervisor is one-shot: once a sandbox stops, its supervisor has exited
/// and removed the control socket. This spawns a fresh supervisor from the
/// persisted spec and waits until it is running.
pub fn restart_sandbox(
    sandbox_id: &str,
    allow_no_env: bool,
    timeout_secs: u64,
) -> anyhow::Result<()> {
    let client = SupervisorClient::new(sandbox_id);
    let dir = client.sandbox_dir().to_path_buf();
    if !dir.exists() {
        anyhow::bail!("sandbox not found: {}", sandbox_id);
    }
    let deploy_raw = std::fs::read_to_string(dir.join("deploy.json")).map_err(|_| {
        anyhow::anyhow!(
            "sandbox '{}' has no persisted spec (deploy.json); cannot start",
            sandbox_id
        )
    })?;
    let deploy: serde_json::Value = serde_json::from_str(&deploy_raw)?;
    let config_json = deploy["config_json"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let extra_mounts_json = deploy["extra_mounts_json"]
        .as_str()
        .unwrap_or("[]")
        .to_string();
    let boot_timeout = serde_json::from_str::<runtime::config::SandboxConfig>(&config_json)
        .map(|c| c.timeout_secs)
        .unwrap_or(600);
    let origin = std::fs::read_to_string(dir.join("origin.json"))
        .ok()
        .and_then(|raw| serde_json::from_str::<Origin>(&raw).ok())
        .unwrap_or_default();

    let boot_env_json = if allow_no_env {
        resolve_boot_env(&origin)
            .ok()
            .flatten()
            .unwrap_or_else(|| "{}".into())
    } else {
        match resolve_boot_env(&origin)? {
            Some(env) => env,
            None => anyhow::bail!(
                "cannot start '{}': its env/secrets cannot be re-resolved (source: {}). \
                 Restart it with the CLI and --allow-no-env to boot without them.",
                sandbox_id,
                if origin.source.is_empty() {
                    "unknown (pre-dates origin tracking)"
                } else {
                    origin.source.as_str()
                }
            ),
        }
    };

    if client.is_running() {
        let _ = client.stop(true);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while client.is_running() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
    }
    let _ = std::fs::remove_file(dir.join("state.json"));
    let _ = std::fs::remove_file(dir.join("config.json"));
    let _ = std::fs::remove_dir_all(dir.join("logs"));

    spawn_supervisor(
        sandbox_id,
        &config_json,
        &extra_mounts_json,
        &boot_env_json,
        &origin.to_json(),
        boot_timeout,
    )?;

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(timeout_secs);
    loop {
        if let Some(state) = client.read_state() {
            match state.state {
                crate::supervisor::SandboxState::Running => return Ok(()),
                crate::supervisor::SandboxState::Error => {
                    anyhow::bail!(
                        "sandbox failed to start: {}",
                        startup_error(client.sandbox_dir())
                    )
                }
                _ => {}
            }
        }
        if std::time::Instant::now() > deadline {
            anyhow::bail!("timed out waiting for sandbox to start");
        }
        std::thread::sleep(std::time::Duration::from_millis(25));
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn startup_error_reports_the_last_supervisor_error() {
        let d = tempfile::tempdir().unwrap();
        assert!(startup_error(d.path()).starts_with("see "));
        std::fs::create_dir_all(d.path().join("logs")).unwrap();
        std::fs::write(
            d.path().join("logs/supervisor.log"),
            "2026-12-21T10:00:00Z  INFO nanosb_cli::supervisor: booting\n\
             \u{1b}[2m2026-12-21T10:00:01Z\u{1b}[0m \u{1b}[31mERROR\u{1b}[0m \u{1b}[2mnanosb_cli::supervisor\u{1b}[0m: \
             Failed to start activity monitoring: host monitor policy requires activity monitoring; \
             the sandbox may not disable it\n",
        )
        .unwrap();
        let msg = startup_error(d.path());
        assert!(
            msg.starts_with("Failed to start activity monitoring: host monitor policy requires activity monitoring"),
            "{msg}"
        );
        assert!(!msg.contains('\u{1b}'));
        assert!(msg.contains("supervisor.log"));
    }

    use super::*;

    #[test]
    fn restart_respawns_only_when_the_request_was_not_delivered() {
        use nanosb_client::Error;
        use nanosb_protocol::{ErrorCode, ProtocolError};
        use std::io::{Error as IoError, ErrorKind};

        // Not delivered / not supported: respawn.
        assert!(restart_should_respawn(&Error::connect("no socket")));
        assert!(restart_should_respawn(&Error::Unsupported(
            "restart".into()
        )));
        assert!(restart_should_respawn(&Error::Protocol(
            ProtocolError::new(ErrorCode::Unsupported, "restart")
        )));
        assert!(restart_should_respawn(&Error::Io(IoError::from(
            ErrorKind::BrokenPipe
        ))));

        // Delivered: the in-place restart may still be running.
        for kind in [ErrorKind::TimedOut, ErrorKind::WouldBlock] {
            assert!(!restart_should_respawn(&Error::Io(IoError::from(kind))));
        }
        for code in [
            ErrorCode::InvalidState,
            ErrorCode::Internal,
            ErrorCode::Timeout,
        ] {
            assert!(!restart_should_respawn(&Error::Protocol(
                ProtocolError::new(code, "x")
            )));
        }
        assert!(!restart_should_respawn(&Error::unexpected("frame")));
        assert!(!restart_should_respawn(&Error::Timeout("ack".into())));
    }

    fn cfg_with_env(env: &[(&str, &str)]) -> String {
        let mut c = runtime::config::SandboxConfig::builder()
            .name("t")
            .image("alpine")
            .build();
        for (k, v) in env {
            c.env.insert((*k).to_string(), (*v).to_string());
        }
        serde_json::to_string(&c).unwrap()
    }

    #[test]
    fn extract_boot_env_removes_env_from_config() {
        let json = cfg_with_env(&[("SECRET", "s3cr3t"), ("PLAIN", "x")]);
        let (cfg_json, env_json) = extract_boot_env(&json).unwrap();
        let cfg: runtime::config::SandboxConfig = serde_json::from_str(&cfg_json).unwrap();
        assert!(cfg.env.is_empty(), "config must carry no env");
        let env: std::collections::HashMap<String, String> =
            serde_json::from_str(&env_json).unwrap();
        assert_eq!(env.get("SECRET").map(String::as_str), Some("s3cr3t"));
        assert_eq!(env.get("PLAIN").map(String::as_str), Some("x"));
    }

    #[test]
    fn extract_boot_env_without_env_yields_empty_map() {
        let json = cfg_with_env(&[]);
        let (cfg_json, env_json) = extract_boot_env(&json).unwrap();
        let cfg: runtime::config::SandboxConfig = serde_json::from_str(&cfg_json).unwrap();
        assert!(cfg.env.is_empty());
        let env: std::collections::HashMap<String, String> =
            serde_json::from_str(&env_json).unwrap();
        assert!(env.is_empty());
    }

    #[test]
    fn extract_boot_env_roundtrip_preserves_non_env_fields() {
        let json = cfg_with_env(&[("K", "v")]);
        let (cfg_json, _) = extract_boot_env(&json).unwrap();
        let cfg: runtime::config::SandboxConfig = serde_json::from_str(&cfg_json).unwrap();
        assert_eq!(cfg.name, "t");
        assert_eq!(cfg.image, "alpine");
    }

    #[test]
    fn origin_cli_json_shape() {
        let o = Origin::cli(vec!["A".into(), "B".into()], vec!["/tmp/e".into()]);
        let v: serde_json::Value = serde_json::from_str(&o.to_json()).unwrap();
        assert_eq!(v["source"], "cli");
        assert_eq!(v["env_keys"][0], "A");
        assert_eq!(v["env_files"][0], "/tmp/e");
        assert!(v["manifest_path"].is_null());
    }

    #[test]
    fn origin_manifest_json_shape() {
        let o = Origin::manifest(Some("/p/sandbox.yml".into()), vec!["A".into()]);
        let v: serde_json::Value = serde_json::from_str(&o.to_json()).unwrap();
        assert_eq!(v["source"], "manifest");
        assert_eq!(v["manifest_path"], "/p/sandbox.yml");
    }

    #[test]
    fn origin_default_has_empty_source() {
        let o = Origin::default();
        assert!(o.source.is_empty());
    }

    #[test]
    fn deploy_plan_defaults_agent_to_developer() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-defaults");
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_eq!(rc.user.as_deref(), Some("developer"));
        assert_eq!(rc.home.as_deref(), Some("/home/developer"));
    }

    /// Serializes the tests that set the process-global `NANOSB_GUEST_BIN_DIR`.
    static GUEST_BIN_ENV: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn docker_agent_config() -> sandbox::AgentSandboxConfig {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.sandbox.docker = Some(runtime::config::DockerConfig {
            enabled: true,
            data_size_bytes: runtime::config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        config
    }

    /// `nanosb apply` on a running, unchanged Docker sandbox must not touch its
    /// live `exec.sock` (the libkrun listener) or the staged exec-agent the
    /// guest is executing: planning is pure.
    #[test]
    fn apply_on_unchanged_docker_sandbox_has_no_side_effects() {
        let tmp =
            std::env::temp_dir().join(format!("nanosb-apply-unchanged-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let sandbox_dir = tmp.join("sb");
        std::fs::create_dir_all(sandbox_dir.join("agent-bin")).unwrap();
        std::fs::write(sandbox_dir.join("exec.sock"), b"live listener").unwrap();
        std::fs::write(sandbox_dir.join("agent-bin/exec-agent"), b"running agent").unwrap();

        let ap = apply_plan_for(&docker_agent_config(), &sandbox_dir).unwrap();
        // The hash covers the Docker wiring...
        assert!(ap
            .rc
            .mounts
            .iter()
            .any(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some()));
        // Unix: Docker plans the resident exec agent. Windows: the exec
        // channel is always wired and the agent boots the disk image.
        let agent = cfg!(unix).then_some("/.nanosb-bin/exec-agent");
        assert_eq!(ap.rc.exec_agent.as_deref(), agent);
        assert_eq!(ap.docker.agent_mount.is_some(), cfg!(unix));
        // ...so a sandbox running that config is `unchanged`, and apply does
        // nothing else for it.
        assert_eq!(
            apply_action(Some(&ap.desired_hash), &ap.desired_hash, false, true),
            "unchanged"
        );
        assert_eq!(
            std::fs::read(sandbox_dir.join("exec.sock")).unwrap(),
            b"live listener"
        );
        assert_eq!(
            std::fs::read(sandbox_dir.join("agent-bin/exec-agent")).unwrap(),
            b"running agent"
        );
        assert!(!sandbox_dir.join("docker-data.img").exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// `--dry-run` and a real apply use the same pure plan, and materializing
    /// the Docker files does not change it: both report the same action for an
    /// existing Docker sandbox.
    #[test]
    fn dry_run_and_real_apply_agree_for_docker_sandbox() {
        let _env = GUEST_BIN_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp = std::env::temp_dir().join(format!("nanosb-apply-dryrun-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
        let sandbox_dir = tmp.join("sb");
        let config = docker_agent_config();

        // First real apply: plan, then materialize before the spawn.
        let first = apply_plan_for(&config, &sandbox_dir).unwrap();
        assert_eq!(
            apply_action(None, &first.desired_hash, false, false),
            "created"
        );
        apply_side_effects(&first, &sandbox_dir).unwrap();
        assert!(sandbox_dir.join("docker-data.img").exists());
        assert_eq!(
            sandbox_dir.join("agent-bin/exec-agent").exists(),
            cfg!(unix)
        );
        // The supervisor records this hash; a later dry run and real run plan
        // the same config, so both see `unchanged` (running) / `started`.
        let recorded = supervisor_recorded_hash(&first);
        assert_eq!(recorded, first.desired_hash);
        let dry = apply_plan_for(&config, &sandbox_dir).unwrap();
        let real = apply_plan_for(&config, &sandbox_dir).unwrap();
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");
        assert_eq!(dry.desired_hash, recorded);
        assert_eq!(real.desired_hash, recorded);
        for running in [true, false] {
            assert_eq!(
                apply_action(Some(&recorded), &dry.desired_hash, false, running),
                apply_action(Some(&recorded), &real.desired_hash, false, running)
            );
        }
        assert_eq!(
            apply_action(Some(&recorded), &dry.desired_hash, false, true),
            "unchanged"
        );
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// What `run_supervisor` records as `config_hash`, rebuilt the way the
    /// supervisor sees its inputs: `config_json` from the argv, the boot env
    /// from `NANOSB_BOOT_ENV`, merged into `env`.
    fn supervisor_recorded_hash(ap: &ApplyPlan) -> String {
        let mut cfg: runtime::config::SandboxConfig =
            serde_json::from_str(&ap.config_json).unwrap();
        let boot_env: std::collections::HashMap<String, String> =
            serde_json::from_str(&ap.boot_env_json).unwrap();
        cfg.env.extend(boot_env);
        config_hash(&cfg).unwrap()
    }

    /// An agent sandbox always carries env (at least `TMPDIR`), which
    /// `extract_boot_env` moves out of `config_json`. Apply must still hash
    /// what the supervisor records, so a running, unchanged agent sandbox is
    /// `unchanged` rather than restarted on every apply.
    #[test]
    fn apply_hash_matches_supervisor_recorded_hash_for_agent_sandbox() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "h".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-hash");
        let ap = apply_plan_for(&config, &dir).unwrap();
        assert_ne!(ap.boot_env_json, "{}", "agent sandboxes carry boot env");
        assert!(!ap.config_json.contains("TMPDIR"));
        let recorded = supervisor_recorded_hash(&ap);
        assert_eq!(recorded, ap.desired_hash);
        assert_eq!(
            apply_action(Some(&recorded), &ap.desired_hash, false, true),
            "unchanged"
        );
        assert_eq!(
            apply_action(Some(&recorded), &ap.desired_hash, false, false),
            "started"
        );
    }

    /// `config_hash` must not depend on `HashMap` iteration order (`env`,
    /// `labels`, ...), but must change when a value changes, including an
    /// env-only change such as a rotated secret.
    #[test]
    fn config_hash_is_order_independent_and_value_sensitive() {
        let keys: Vec<String> = (0..32).map(|i| format!("K{i}")).collect();
        let mut a = runtime::config::SandboxConfig::default();
        let mut b = runtime::config::SandboxConfig::default();
        for k in &keys {
            a.env.insert(k.clone(), format!("v-{k}"));
            a.labels.insert(k.clone(), k.clone());
        }
        for k in keys.iter().rev() {
            b.env.insert(k.clone(), format!("v-{k}"));
            b.labels.insert(k.clone(), k.clone());
        }
        assert_eq!(config_hash(&a).unwrap(), config_hash(&b).unwrap());
        b.env.insert("K3".to_string(), "rotated".to_string());
        assert_ne!(config_hash(&a).unwrap(), config_hash(&b).unwrap());
    }

    #[test]
    fn apply_action_table() {
        assert_eq!(apply_action(None, "h", false, false), "created");
        assert_eq!(apply_action(Some("x"), "h", false, true), "recreated");
        assert_eq!(apply_action(Some("h"), "h", true, true), "recreated");
        assert_eq!(apply_action(Some("h"), "h", false, true), "unchanged");
        assert_eq!(apply_action(Some("h"), "h", false, false), "started");
    }

    /// sandbox.yml `docker:` on the local front doors (`nanosb apply`, TUI):
    /// `deploy_plan_for` carries the docker block and `wire_docker` adds the
    /// `/var/lib/docker` disk plus a resident exec-agent next to the agent.
    #[test]
    fn deploy_plan_with_docker_wires_data_disk_and_exec_agent() {
        let _env = GUEST_BIN_ENV.lock().unwrap_or_else(|e| e.into_inner());
        let tmp =
            std::env::temp_dir().join(format!("nanosb-deploy-test-docker-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        let guest_bin = tmp.join("guest-bin");
        std::fs::create_dir_all(&guest_bin).unwrap();
        std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
        std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.sandbox.docker = Some(runtime::config::DockerConfig {
            enabled: true,
            data_size_bytes: runtime::config::DOCKER_MIN_DATA_SIZE_BYTES,
            ..Default::default()
        });
        let sandbox_dir = tmp.join("sb");
        let (_plan, mut rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        let agent_mount = wire_docker(&mut rc, &sandbox_dir).unwrap();
        std::env::remove_var("NANOSB_GUEST_BIN_DIR");

        // Unix: Docker wires the resident exec agent. Windows: the exec
        // channel is always wired and the agent boots the disk image.
        let agent = cfg!(unix).then_some("/.nanosb-bin/exec-agent");
        assert_eq!(
            agent_mount.map(|m| m.tag).as_deref(),
            agent.map(|_| "agent")
        );
        assert_eq!(rc.exec_agent.as_deref(), agent);
        assert!(rc.command.is_some_and(|c| c != "/.nanosb-bin/exec-agent"));
        assert!(rc
            .mounts
            .iter()
            .any(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some()));
        let image = sandbox_dir.join("docker-data.img");
        let meta = std::fs::metadata(&image).unwrap();
        assert_eq!(meta.len(), runtime::config::DOCKER_MIN_DATA_SIZE_BYTES);
        // Sparse: only what the guest writes takes host space.
        assert!(nanosb_platform::sys::file_usage_bytes(&image, &meta) < meta.len() / 4);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deploy_plan_respects_explicit_user() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.sandbox.user = Some("2000".to_string());
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-explicit");
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_eq!(rc.user.as_deref(), Some("2000"));
    }

    #[test]
    fn materialize_writes_config_into_sandbox_state_not_workspace() {
        use std::collections::HashMap;

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "materialize-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.mcp_servers = HashMap::from([(
            "github".to_string(),
            sandbox::McpServerConfig {
                command: "npx".to_string(),
                args: vec![
                    "-y".to_string(),
                    "@modelcontextprotocol/server-github".to_string(),
                ],
                env: HashMap::new(),
                enabled: true,
            },
        )]);
        let ws = tempfile::tempdir().unwrap();
        config.sandbox.project = Some(runtime::config::ProjectConfig {
            path: ws.path().to_path_buf(),
            branch: None,
            mount_point: sandbox::deploy::GUEST_HOME.to_string(),
            auto_sync: false,
        });

        let sandbox_dir = std::env::temp_dir().join("nanosb-materialize-test");
        let _ = std::fs::remove_dir_all(&sandbox_dir);
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();

        // Merged config lives in the sandbox state dir (mounted at ~/.claude), not the workspace.
        assert!(
            sandbox_dir.join("state/.claude/.claude.json").exists(),
            "merged config must be written under the sandbox state dir"
        );
        assert!(
            !ws.path().join(".claude").exists(),
            "config must not be written into the workspace dir"
        );
        let _ = std::fs::remove_dir_all(&sandbox_dir);
    }

    #[cfg(unix)]
    #[test]
    fn materialize_writes_agent_config_byte_identical_with_0644() {
        use std::os::unix::fs::PermissionsExt;

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "agent-config-materialize".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::OhMyOpenAgent);
        config.agent_config.insert(
            ".omo/omo.jsonc".to_string(),
            "{\"categories\":{\"default\":{\"model\":\"x\"}}}\n".to_string(),
        );

        let sandbox_dir = std::env::temp_dir().join("nanosb-agent-config-materialize");
        let _ = std::fs::remove_dir_all(&sandbox_dir);
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();

        let written = sandbox_dir.join("state/.omo/omo.jsonc");
        assert!(written.exists(), "agent_config file must be written");
        assert_eq!(
            std::fs::read_to_string(&written).unwrap(),
            "{\"categories\":{\"default\":{\"model\":\"x\"}}}\n",
            "content must be byte-identical"
        );
        let mode = std::fs::metadata(&written).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o644, "agent_config file must be 0644");

        // No writes outside the sandbox state dir.
        assert!(
            !sandbox_dir.join("config").join(".omo").exists(),
            "agent_config must not be written under config/"
        );
        let _ = std::fs::remove_dir_all(&sandbox_dir);
    }

    #[cfg(unix)]
    #[test]
    fn materialize_keeps_state_dirs_private_0700() {
        use std::os::unix::fs::PermissionsExt;

        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "state-dir-private-0700".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::OhMyOpenAgent);
        config
            .agent_config
            .insert(".omo/omo.jsonc".to_string(), "{}\n".to_string());
        config
            .agent_config
            .insert(".omo/agent/settings.json".to_string(), "{}\n".to_string());

        let sandbox_dir = std::env::temp_dir().join("nanosb-state-dir-private-0700");
        let _ = std::fs::remove_dir_all(&sandbox_dir);
        let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
        materialize_plan(&sandbox_dir, &plan).unwrap();

        for dir in [
            sandbox_dir.join("state"),
            sandbox_dir.join("state/.omo"),
            sandbox_dir.join("state/.omo/agent"),
        ] {
            let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(
                mode,
                0o700,
                "{} must be 0700, got {:o}",
                dir.display(),
                mode
            );
        }
        let _ = std::fs::remove_dir_all(&sandbox_dir);
    }

    #[cfg(unix)]
    #[test]
    fn materialize_keeps_all_oh_my_state_dirs_private() {
        use std::os::unix::fs::PermissionsExt;

        for (agent, name) in [
            (sandbox::AgentType::OhMyOpenAgent, "omo"),
            (sandbox::AgentType::OhMyCodex, "omx"),
            (sandbox::AgentType::OhMyClaude, "omc"),
        ] {
            let mut config = sandbox::AgentSandboxConfig::default();
            config.sandbox.name = format!("state-private-{name}");
            config.sandbox.image = "x".to_string();
            config.agent_type = Some(agent);

            let sandbox_dir = std::env::temp_dir().join(format!("nanosb-state-private-{name}"));
            let _ = std::fs::remove_dir_all(&sandbox_dir);
            let (plan, _rc) = deploy_plan_for(&config, &sandbox_dir).unwrap();
            materialize_plan(&sandbox_dir, &plan).unwrap();

            let state = sandbox_dir.join("state");
            let state_mounts: Vec<_> = plan
                .mounts
                .iter()
                .filter(|m| m.host_path.starts_with(&state))
                .collect();
            assert!(
                !state_mounts.is_empty(),
                "{name}: expected at least one state mount"
            );
            for mount in state_mounts {
                let mode = std::fs::metadata(&mount.host_path)
                    .unwrap()
                    .permissions()
                    .mode()
                    & 0o777;
                assert_eq!(
                    mode, 0o700,
                    "{name}: state dir {:?} must be 0700, got {:o}",
                    mount.host_path, mode
                );
            }
            let state_mode = std::fs::metadata(&state).unwrap().permissions().mode() & 0o777;
            assert_eq!(state_mode, 0o700, "{name}: state root must be 0700");
            let _ = std::fs::remove_dir_all(&sandbox_dir);
        }
    }

    #[cfg(unix)]
    #[test]
    fn foreground_spawn_is_reapable_and_maps_exit_code() {
        use std::os::unix::fs::PermissionsExt;
        let tmp = std::env::temp_dir().join(format!("nanosb-fg-spawn-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let fake = tmp.join("fake-supervisor.sh");
        std::fs::write(&fake, "#!/bin/sh\nexit 7\n").unwrap();
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

        std::env::set_var("NANOSB_BINARY_PATH", &fake);
        let sp = SupervisorSpawn {
            name: "fg-spawn-test".to_string(),
            sandbox_dir: tmp.join("sandbox"),
            config_json: "{}".to_string(),
            extra_mounts_json: "[]".to_string(),
            boot_env_json: "{}".to_string(),
            origin_json: "{}".to_string(),
            timeout_secs: 1,
        };
        let (mut child, _owned) = spawn_supervisor_foreground(&sp).unwrap();
        let status = child.wait().unwrap();
        assert_eq!(exit_code_from_status(status), 7);
        assert!(sp.sandbox_dir.join("logs/supervisor.log").exists());

        std::env::remove_var("NANOSB_BINARY_PATH");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn deploy_plan_run_as_root_not_overridden() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "d".to_string();
        config.sandbox.image = "claude".to_string();
        config.sandbox.run_as_root = true;
        config.agent_type = Some(sandbox::AgentType::Claude);
        let dir = std::env::temp_dir().join("nanosb-deploy-test-root");
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_ne!(rc.user.as_deref(), Some("developer"));
    }

    #[test]
    fn deploy_plan_prefers_sandbox_prompt_over_empty_resolved() {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "prompt-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.prompt = Some("do the thing".to_string());
        config.resolved_agent = Some(sandbox::ResolvedAgentConfig {
            agent_name: String::new(),
            prompt: String::new(),
            skills: Vec::new(),
            mcp_servers: Default::default(),
            auto_mode: false,
            interactive: false,
            permissions: sandbox::Permissions::Default,
            agent_type: Some(sandbox::AgentType::Claude),
            claude_settings: None,
        });
        let dir = std::env::temp_dir().join("nanosb-deploy-test-prompt");
        let (plan, _rc) = deploy_plan_for(&config, &dir).unwrap();
        assert!(plan.agent_command.args.contains(&"--print".to_string()));
        assert!(plan
            .agent_command
            .args
            .contains(&"do the thing".to_string()));
    }

    #[test]
    fn deploy_plan_forwards_model_to_agent_command() {
        let dir = std::env::temp_dir().join(format!("nanosb-deploy-model-{}", std::process::id()));

        // (a) Claude + model → `--model <id>` on the agent CLI.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "model-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.model = Some("claude-sonnet-4-5-20250929".to_string());
        let (plan, _rc) = deploy_plan_for(&config, &dir).unwrap();
        assert!(plan.agent_command.args.contains(&"--model".to_string()));
        assert!(plan
            .agent_command
            .args
            .contains(&"claude-sonnet-4-5-20250929".to_string()));

        // (b) Claude + no model → no `--model` flag.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "model-test".to_string();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.model = None;
        let (plan, _rc) = deploy_plan_for(&config, &dir).unwrap();
        assert!(!plan.agent_command.args.contains(&"--model".to_string()));

        // (c) Goose + model → GOOSE_PROVIDER/GOOSE_MODEL env, prefix stripped.
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.name = "model-test".to_string();
        config.sandbox.image = "goose".to_string();
        config.agent_type = Some(sandbox::AgentType::Goose);
        config.model = Some("anthropic/claude-sonnet-4-5-20250929".to_string());
        let (_plan, rc) = deploy_plan_for(&config, &dir).unwrap();
        assert_eq!(
            rc.env.get("GOOSE_PROVIDER").map(String::as_str),
            Some("anthropic")
        );
        assert_eq!(
            rc.env.get("GOOSE_MODEL").map(String::as_str),
            Some("claude-sonnet-4-5-20250929")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}

/// Render a guest Docker daemon status for `nanosb describe` / `list`.
pub fn format_docker_status(docker: &nanosb_protocol::DockerStatus) -> String {
    use nanosb_protocol::DockerState;
    let state = match docker.state {
        DockerState::Starting => "starting",
        DockerState::Ready => "ready",
        DockerState::Restarting => "restarting",
        DockerState::Failed => "failed",
        DockerState::Stopped => "stopped",
    };
    match &docker.error {
        Some(err) => format!("{state} ({err})"),
        None => state.to_string(),
    }
}

#[cfg(test)]
mod docker_status_tests {
    use super::format_docker_status;
    use nanosb_protocol::{DockerState, DockerStatus};

    fn status(state: DockerState, error: Option<&str>) -> DockerStatus {
        DockerStatus {
            state,
            error: error.map(String::from),
            restarts: 0,
            updated_ms: 0,
        }
    }

    #[test]
    fn formats_every_state_without_error() {
        for (state, want) in [
            (DockerState::Starting, "starting"),
            (DockerState::Ready, "ready"),
            (DockerState::Restarting, "restarting"),
            (DockerState::Failed, "failed"),
            (DockerState::Stopped, "stopped"),
        ] {
            assert_eq!(format_docker_status(&status(state, None)), want);
        }
    }

    #[test]
    fn formats_every_state_with_error() {
        for (state, want) in [
            (DockerState::Starting, "starting (x)"),
            (DockerState::Ready, "ready (x)"),
            (DockerState::Restarting, "restarting (x)"),
            (DockerState::Failed, "failed (x)"),
            (DockerState::Stopped, "stopped (x)"),
        ] {
            assert_eq!(format_docker_status(&status(state, Some("x"))), want);
        }
    }
}
