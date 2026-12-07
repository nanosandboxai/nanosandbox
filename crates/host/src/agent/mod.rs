//! The agent create path — project mount, deploy plan, materialize, spawn —
//! shared by the TUI and the desktop app, with no VM engine (libkrun) linked.
//!
//! [`create_agent`] is the blocking end-to-end entry point. Callers that need
//! their own progress plumbing (the TUI's async event loop) compose the same
//! steps from [`setup_project_mount`], [`deploy_plan_for`],
//! [`materialize_plan`], [`prepare_agent_spawn`] and
//! [`spawn_supervisor_with_pid`].

mod env;
mod plan;
mod project;
mod spawn;

use std::path::PathBuf;

pub use env::resolve_goose_env;
pub use plan::{deploy_plan_for, extra_mounts_from_plan, materialize_plan};
pub use project::setup_project_mount;
pub use spawn::{
    prepare_agent_spawn, spawn_supervisor_foreground, spawn_supervisor_with_pid,
    supervisor_exe_default, AgentSpawn, ExecPty,
};

use crate::deploy::{wait_for_exec_channel, wait_for_running, SUPERVISOR_START_TIMEOUT_SECS};

/// A step of [`create_agent`], reported through [`CreateAgent::on_progress`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateStep {
    /// Cloning the project (`git clone --local`); only when a project is set.
    Cloning,
    /// Planning the deploy and materializing it on disk.
    Planning,
    /// Spawning the supervisor and waiting for the sandbox to run.
    Booting,
    /// Waiting for the guest exec channel (interactive agents only).
    WaitingExec,
}

/// Request for [`create_agent`].
pub struct CreateAgent {
    pub config: sandbox::AgentSandboxConfig,
    /// Sandbox name; authoritative over `config.sandbox.name`.
    pub name: String,
    /// Supervisor executable (see [`supervisor_exe_default`]).
    pub exe: PathBuf,
    pub on_progress: Option<Box<dyn Fn(CreateStep) + Send>>,
}

/// A created, running agent sandbox.
pub struct CreatedAgent {
    pub name: String,
    /// Pid of the detached supervisor.
    pub pid: u32,
    /// Project clone owned by the caller (`teardown()` on destroy).
    pub project: Option<sandbox::ProjectMount>,
    /// Exec-PTY wiring for an interactive agent.
    pub exec_pty: Option<ExecPty>,
}

/// Create an agent sandbox end to end: project mount → plan → materialize →
/// spawn (reserves host capacity) → wait for `Running` → wait for the exec
/// channel (interactive agents). Blocks for up to
/// [`SUPERVISOR_START_TIMEOUT_SECS`] per wait.
///
/// Fails if a sandbox with this name is still running; a finished one's
/// leftover `state.json` is cleared first so it cannot be mistaken for the new
/// supervisor's state. The project clone is torn down if a step before the
/// spawn fails; once the
/// supervisor is spawned it may be using the clone, so it is left in place.
pub fn create_agent(req: CreateAgent) -> anyhow::Result<CreatedAgent> {
    let CreateAgent {
        mut config,
        name,
        exe,
        on_progress,
    } = req;
    let progress = |step| {
        if let Some(cb) = &on_progress {
            cb(step);
        }
    };
    config.sandbox.name = name.clone();
    let sandbox_dir = crate::supervisor::sandboxes_root().join(&name);

    // A sandbox dir reused from an earlier sandbox of the same name may hold a
    // terminal `state.json`; `wait_for_running` would read that stale state
    // before the new supervisor writes `Starting` and fail spuriously. Refuse a
    // live sandbox, and clear the leftover state of a finished one.
    let client = crate::supervisor::client::SupervisorClient::new(&name);
    if client.is_running() {
        anyhow::bail!("sandbox '{}' is already running", name);
    }
    match std::fs::remove_file(sandbox_dir.join("state.json")) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => {
            return Err(anyhow::anyhow!(
                "failed to clear stale sandbox state: {}",
                e
            ))
        }
    }

    if config.sandbox.project.is_some() {
        progress(CreateStep::Cloning);
    }
    let mut project = setup_project_mount(&config.sandbox)
        .map_err(|e| anyhow::anyhow!("Failed to set up project mount: {}", e))?;

    progress(CreateStep::Planning);
    let prepared = (|| {
        let (plan, rc) = deploy_plan_for(&config, &sandbox_dir)
            .map_err(|e| anyhow::anyhow!("Failed to plan deploy: {}", e))?;
        materialize_plan(&sandbox_dir, &plan)
            .map_err(|e| anyhow::anyhow!("Failed to materialize deploy plan: {}", e))?;
        prepare_agent_spawn(&config, &name, &sandbox_dir, &plan, rc)
    })();
    let prepared = match prepared {
        Ok(p) => p,
        Err(e) => {
            if let Some(pm) = project.as_mut() {
                let _ = pm.teardown();
            }
            return Err(e);
        }
    };

    progress(CreateStep::Booting);
    let pid = match spawn_supervisor_with_pid(&exe, &prepared.spawn) {
        Ok(pid) => pid,
        Err(e) => {
            if let Some(pm) = project.as_mut() {
                let _ = pm.teardown();
            }
            return Err(anyhow::anyhow!("Failed to spawn supervisor: {}", e));
        }
    };
    wait_for_running(&name, SUPERVISOR_START_TIMEOUT_SECS)
        .map_err(|e| anyhow::anyhow!("Supervisor did not start: {}", e))?;

    if prepared.exec_pty.is_some() {
        progress(CreateStep::WaitingExec);
        wait_for_exec_channel(&name, SUPERVISOR_START_TIMEOUT_SECS)?;
    }

    Ok(CreatedAgent {
        name,
        pid,
        project,
        exec_pty: prepared.exec_pty,
    })
}
