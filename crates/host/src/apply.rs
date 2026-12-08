//! `nanosb apply` orchestration, shared by the CLI (`nanosb apply`) and the
//! desktop app (Import sandbox.yml), with no VM engine (libkrun) linked.
//!
//! Per manifest entry: [`plan_apply`] builds the deploy plan and decides the
//! [`ApplyAction`] from the sandbox's saved state (the `--dry-run` answer),
//! then [`apply_planned`] stops a running sandbox, materializes the plan,
//! spawns the supervisor and waits for `Running` through an
//! [`ApplyBackend`] (a seam so the sequence is testable without a VM).
//! [`resolve_agent_configs`] resolves agent definitions and skills from the
//! agents registry first, as `nanosb apply` and the TUI do.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use crate::deploy::{extract_boot_env, Origin, SupervisorSpawn, SUPERVISOR_START_TIMEOUT_SECS};
use crate::supervisor::client::SupervisorClient;
use crate::supervisor::SandboxState;

/// How long a stopped sandbox gets to reach a terminal state before the
/// apply goes on anyway (as `nanosb apply`).
pub const STOP_WAIT_SECS: u64 = 20;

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

/// Label keys the desktop app adds for its own views (`nanosb.agent`, …):
/// not part of a sandbox's configuration, so not part of [`config_hash`].
pub const FRONT_END_LABEL_PREFIX: &str = "nanosb.";

/// The configuration hash of a supervisor `config_json`: SHA-256 of the
/// config without its `env` (secret values live in the boot env, never in
/// `config_json`) and without front-end labels ([`FRONT_END_LABEL_PREFIX`]).
///
/// The ONE implementation: the supervisor records it in `state.json` and
/// [`plan_apply`] compares against it, so the two cannot drift. A config
/// that is not a JSON object hashes as-is.
pub fn config_hash(config_json: &str) -> String {
    let Ok(mut value) = serde_json::from_str::<serde_json::Value>(config_json) else {
        return sha256_hex(config_json);
    };
    let Some(obj) = value.as_object_mut() else {
        return sha256_hex(config_json);
    };
    obj.remove("env");
    let labels_empty = match obj.get_mut("labels").and_then(|l| l.as_object_mut()) {
        Some(labels) => {
            labels.retain(|k, _| !k.starts_with(FRONT_END_LABEL_PREFIX));
            labels.is_empty()
        }
        None => false,
    };
    if labels_empty {
        obj.remove("labels");
    }
    sha256_hex(&value.to_string())
}

/// The config hash supervisors recorded before [`config_hash`]: SHA-256 of
/// the raw `config_json` they were handed. `nanosb apply` hands over the
/// env-stripped `config_json` from the same serializer
/// ([`extract_boot_env`]), so for an unchanged config these bytes are
/// identical; [`plan_apply`] accepts it so the upgrade does not recreate
/// running sandboxes. Supervisors started by this version record
/// [`config_hash`] on every state write, so the fallback fades out.
pub fn legacy_config_hash(config_json: &str) -> String {
    sha256_hex(config_json)
}

/// Merge registry resolution (full agent or skills-only) into sandbox config for bootstrap.
fn merge_resolved_agent_into_config(
    config: &mut sandbox::AgentSandboxConfig,
    mut resolved: sandbox::ResolvedAgentConfig,
) {
    // Merge: sandbox.yml MCPs override registry MCPs
    for (name, mcp) in &config.mcp_servers {
        resolved.mcp_servers.insert(name.clone(), mcp.clone());
    }
    config.mcp_servers = resolved.mcp_servers.clone();
    resolved.auto_mode = config.auto_mode;
    resolved.permissions = config.permissions;
    resolved.agent_type = config.agent_type;
    resolved.claude_settings = config.claude_settings.clone();
    config.resolved_agent = Some(resolved);
}

/// Resolve agent definitions + skills from the registry for every sandbox
/// config. An unknown skill is fatal: it would otherwise surface later as a
/// microVM timeout, so bail before any microVM is created. The `(None, None)`
/// no-registry hint stays non-fatal.
pub fn resolve_agent_configs(
    registry: Option<&sandbox::AgentsRegistryClient>,
    sandbox_configs: Vec<(String, sandbox::AgentSandboxConfig)>,
) -> anyhow::Result<Vec<(String, sandbox::AgentSandboxConfig)>> {
    resolve_agent_configs_with_env(registry, sandbox_configs, &|name| std::env::var(name).ok())
}

/// [`resolve_agent_configs`] expanding `${VAR}` in registry MCP env through
/// `lookup` (e.g. the process env plus a manifest's `env_file` values from
/// `sandbox::load_sandbox_files_isolated`) instead of the process env.
pub fn resolve_agent_configs_with_env(
    registry: Option<&sandbox::AgentsRegistryClient>,
    sandbox_configs: Vec<(String, sandbox::AgentSandboxConfig)>,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> anyhow::Result<Vec<(String, sandbox::AgentSandboxConfig)>> {
    let mut resolved_configs: Vec<(String, sandbox::AgentSandboxConfig)> = Vec::new();
    for (key, mut config) in sandbox_configs {
        match (registry, config.agent.as_ref()) {
            (Some(registry), Some(agent_name)) => {
                match registry.resolve_full_with_env(agent_name, &config.skills, lookup) {
                    Ok(resolved) => merge_resolved_agent_into_config(&mut config, resolved),
                    Err(e) => {
                        return Err(anyhow::anyhow!(
                            "failed to resolve agent '{}': {}",
                            agent_name,
                            e
                        ));
                    }
                }
            }
            (Some(registry), None) if !config.skills.is_empty() => {
                match registry.resolve_skills_only(&config.skills) {
                    Ok(resolved) => merge_resolved_agent_into_config(&mut config, resolved),
                    Err(e) => {
                        return Err(anyhow::anyhow!("failed to resolve sandbox skills: {}", e));
                    }
                }
            }
            (None, None) if !config.skills.is_empty() => {
                eprintln!(
                    "Warning: sandbox lists skills but no agents registry was found. \
Set NANOSB_REGISTRY_PATH or install the registry at ~/.nanosandbox/registries/ \
(sibling ../registries is also checked from the current directory)."
                );
            }
            _ => {}
        }
        resolved_configs.push((key, config));
    }
    Ok(resolved_configs)
}

/// What applying a manifest entry does to its sandbox.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApplyAction {
    /// No sandbox of that name has state: create it.
    Created,
    /// It exists and its config changed (or `--force`): stop it if running,
    /// re-materialize and start it again.
    Recreated,
    /// It exists, is stopped and its config is unchanged: start it.
    Started,
    /// It is running with the same config: nothing to do.
    Unchanged,
}

impl ApplyAction {
    /// The word `nanosb apply` prints (`created`, `recreated`, …).
    pub fn as_str(self) -> &'static str {
        match self {
            ApplyAction::Created => "created",
            ApplyAction::Recreated => "recreated",
            ApplyAction::Started => "started",
            ApplyAction::Unchanged => "unchanged",
        }
    }
}

/// The action for an entry: no saved state → create; `force` or a changed
/// config hash → recreate; running → unchanged; else start.
pub fn decide_action(
    state_hash: Option<&str>,
    desired_hash: &str,
    running: bool,
    force: bool,
) -> ApplyAction {
    match state_hash {
        None => ApplyAction::Created,
        Some(_) if force => ApplyAction::Recreated,
        Some(hash) if hash != desired_hash => ApplyAction::Recreated,
        Some(_) if running => ApplyAction::Unchanged,
        Some(_) => ApplyAction::Started,
    }
}

/// A planned manifest entry: the deploy plan, the supervisor payload and the
/// action ([`plan_apply`]).
pub struct ApplyPlan {
    pub name: String,
    pub sandbox_dir: PathBuf,
    pub plan: sandbox::deploy::DeployPlan,
    pub rc: runtime_config::SandboxConfig,
    pub config_json: String,
    pub boot_env_json: String,
    pub extra_mounts_json: String,
    pub action: ApplyAction,
    /// The sandbox's supervisor was alive when planned.
    pub running: bool,
    /// [`config_hash`] of `config_json` (what the supervisor will record).
    pub desired_hash: String,
}

/// Plan one entry against the sandbox state in `sandbox_dir` (its state
/// directory). No side effects: this is the `--dry-run` answer.
pub fn plan_apply(
    config: &sandbox::AgentSandboxConfig,
    sandbox_dir: &Path,
    force: bool,
) -> anyhow::Result<ApplyPlan> {
    let (plan, rc) = crate::agent::deploy_plan_for(config, sandbox_dir)?;
    let config_json_full = serde_json::to_string(&rc)?;
    let (config_json, boot_env_json) = extract_boot_env(&config_json_full)?;
    // What the supervisor will record for this config_json.
    let desired_hash = config_hash(&config_json);
    let extra_mounts_json = serde_json::to_string(&crate::agent::extra_mounts_from_plan(&plan))?;

    let client = SupervisorClient::at(sandbox_dir.to_path_buf());
    let state = client.read_state();
    let running = client.is_running();
    // A pre-upgrade supervisor recorded the legacy hash of this very
    // config_json: that is the same config.
    let stored = state.as_ref().map(|s| {
        if s.config_hash == legacy_config_hash(&config_json) {
            desired_hash.as_str()
        } else {
            s.config_hash.as_str()
        }
    });
    let action = decide_action(stored, &desired_hash, running, force);
    Ok(ApplyPlan {
        name: config.sandbox.name.clone(),
        sandbox_dir: sandbox_dir.to_path_buf(),
        plan,
        rc,
        config_json,
        boot_env_json,
        extra_mounts_json,
        action,
        running,
        desired_hash,
    })
}

/// The steps [`apply_planned`] performs (a seam so the sequence is testable).
pub trait ApplyBackend {
    /// Stop sandbox `name` (state in `dir`) and wait for it to stop.
    fn stop(&self, name: &str, dir: &Path) -> anyhow::Result<()>;
    /// Materialize the deploy plan into the sandbox state dir.
    fn materialize(&self, dir: &Path, plan: &sandbox::deploy::DeployPlan) -> anyhow::Result<()>;
    /// Spawn the supervisor; returns its pid.
    fn spawn(&self, sp: &SupervisorSpawn) -> anyhow::Result<u32>;
    /// Wait until the sandbox reports `Running`.
    fn wait_running(&self, name: &str, dir: &Path) -> anyhow::Result<()>;
    /// Stop a supervisor spawned by this apply whose start failed; returns
    /// what was done, for the error message.
    fn abort(&self, name: &str, pid: u32) -> String;
}

/// The real backend: the supervisor control socket, the on-disk plan and a
/// detached supervisor process spawned from `exe` (the default supervisor
/// executable when `None`, as `nanosb apply`).
#[derive(Debug, Clone, Default)]
pub struct SupervisorBackend {
    pub exe: Option<PathBuf>,
}

impl ApplyBackend for SupervisorBackend {
    fn stop(&self, _name: &str, dir: &Path) -> anyhow::Result<()> {
        let client = SupervisorClient::at(dir.to_path_buf());
        let stopped = client.stop(true).map_err(|e| anyhow::anyhow!("{}", e));
        wait_stopped(&client, STOP_WAIT_SECS);
        stopped
    }

    fn materialize(&self, dir: &Path, plan: &sandbox::deploy::DeployPlan) -> anyhow::Result<()> {
        crate::agent::materialize_plan(dir, plan)
    }

    fn spawn(&self, sp: &SupervisorSpawn) -> anyhow::Result<u32> {
        let exe = match &self.exe {
            Some(exe) => exe.clone(),
            None => crate::agent::supervisor_exe_default()?,
        };
        crate::agent::spawn_supervisor_with_pid(&exe, sp)
    }

    fn wait_running(&self, _name: &str, dir: &Path) -> anyhow::Result<()> {
        wait_running(
            &SupervisorClient::at(dir.to_path_buf()),
            SUPERVISOR_START_TIMEOUT_SECS,
        )
    }

    fn abort(&self, name: &str, pid: u32) -> String {
        crate::agent::abort_spawned(&crate::agent::ControlStopper::default(), name, pid, None)
    }
}

/// Poll until the supervisor has stopped (no state, `Stopped` or `Error`) or
/// `timeout_secs` elapse; it returns either way.
pub fn wait_stopped(client: &SupervisorClient, timeout_secs: u64) {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        match client.read_state() {
            None => return,
            Some(state) if matches!(state.state, SandboxState::Stopped | SandboxState::Error) => {
                return;
            }
            _ => {}
        }
        if Instant::now() > deadline {
            return;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Poll until the supervisor reports `Running` (ok) or `Error` (fails), or
/// the timeout elapses (fails).
pub fn wait_running(client: &SupervisorClient, timeout_secs: u64) -> anyhow::Result<()> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);
    loop {
        if let Some(state) = client.read_state() {
            match state.state {
                SandboxState::Running => return Ok(()),
                SandboxState::Error => {
                    anyhow::bail!("sandbox failed to start (see supervisor.log)")
                }
                _ => {}
            }
        }
        if Instant::now() > deadline {
            anyhow::bail!("timed out waiting for sandbox to start");
        }
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// A failed [`apply_planned`]: the error, and the pid of a supervisor it
/// spawned (still running unless the apply aborted it).
#[derive(Debug)]
pub struct ApplyFailure {
    pub error: anyhow::Error,
    pub spawned: Option<u32>,
}

/// Apply a planned entry: nothing for [`ApplyAction::Unchanged`]; otherwise
/// stop it if it was running, materialize the plan (not for
/// [`ApplyAction::Started`]), spawn the supervisor with a `manifest` origin
/// (`manifest_path`, env key names only) and wait for `Running`. Returns the
/// spawned supervisor's pid (`None` when unchanged).
///
/// With `abort_on_failure`, a supervisor whose start failed after the spawn
/// is stopped again ([`ApplyBackend::abort`]) and the error says so;
/// `nanosb apply` leaves it be.
pub fn apply_planned(
    p: &ApplyPlan,
    manifest_path: &str,
    backend: &dyn ApplyBackend,
    abort_on_failure: bool,
) -> Result<Option<u32>, ApplyFailure> {
    let fail = |error: anyhow::Error| ApplyFailure {
        error,
        spawned: None,
    };
    if p.action == ApplyAction::Unchanged {
        return Ok(None);
    }
    if p.running {
        backend.stop(&p.name, &p.sandbox_dir).map_err(fail)?;
    }
    if p.action != ApplyAction::Started {
        backend.materialize(&p.sandbox_dir, &p.plan).map_err(fail)?;
    }
    let origin = Origin::manifest(
        Some(manifest_path.to_string()),
        p.rc.env.keys().cloned().collect(),
    );
    let sp = SupervisorSpawn {
        name: p.name.clone(),
        sandbox_dir: p.sandbox_dir.clone(),
        config_json: p.config_json.clone(),
        extra_mounts_json: p.extra_mounts_json.clone(),
        boot_env_json: p.boot_env_json.clone(),
        origin_json: origin.to_json(),
        timeout_secs: p.rc.timeout_secs,
    };
    let pid = backend.spawn(&sp).map_err(fail)?;
    match backend.wait_running(&p.name, &p.sandbox_dir) {
        Ok(()) => Ok(Some(pid)),
        Err(e) if abort_on_failure => {
            let cleanup = backend.abort(&p.name, pid);
            Err(ApplyFailure {
                error: anyhow::anyhow!("{e} ({cleanup})"),
                spawned: None,
            })
        }
        Err(error) => Err(ApplyFailure {
            error,
            spawned: Some(pid),
        }),
    }
}

#[cfg(test)]
#[path = "apply_tests.rs"]
mod tests;
