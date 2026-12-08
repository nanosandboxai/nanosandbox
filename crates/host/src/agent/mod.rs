//! The agent create path — project mount, deploy plan, materialize, spawn —
//! shared by the TUI and the desktop app, with no VM engine (libkrun) linked.
//!
//! [`create_agent`] is the blocking end-to-end entry point. Callers that need
//! their own progress plumbing (the TUI's async event loop) compose the same
//! steps from [`setup_project_mount`], [`deploy_plan_for`],
//! [`materialize_plan`], [`prepare_agent_spawn`] and
//! [`spawn_supervisor_with_pid`].

mod abort;
mod env;
mod plan;
mod project;
mod spawn;

use std::path::PathBuf;

pub(crate) use abort::{abort_spawned, ControlStopper};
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
    /// Label key to set to the project clone's branch once it is cloned
    /// (the branch is only known then), e.g. `nanosb.branch`. Other labels go
    /// in `config.sandbox.labels`; they reach `config.json`, which the runtime
    /// helper reports as `SandboxInfo.labels`.
    pub branch_label: Option<String>,
}

/// The branch a project clone works on (`nanosb/<id>` unless named), if any.
pub fn mount_branch(pm: &sandbox::ProjectMount) -> Option<String> {
    pm.created_branches
        .first()
        .map(|(_, b)| b.clone())
        .or_else(|| pm.deferred_branch.as_ref().map(|(_, b)| b.clone()))
}

/// Set `key` to the clone's branch in `labels` (no clone or no key: no-op).
fn label_branch(
    labels: &mut std::collections::HashMap<String, String>,
    key: Option<&str>,
    project: Option<&sandbox::ProjectMount>,
) {
    if let (Some(key), Some(branch)) = (key, project.and_then(mount_branch)) {
        labels.insert(key.to_string(), branch);
    }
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
/// spawn fails; if a step after the spawn fails, the supervisor is stopped
/// first (it may be using the clone), then the clone is torn down — nothing
/// is leaked.
pub fn create_agent(req: CreateAgent) -> anyhow::Result<CreatedAgent> {
    let CreateAgent {
        mut config,
        name,
        exe,
        on_progress,
        branch_label,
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
    label_branch(
        &mut config.sandbox.labels,
        branch_label.as_deref(),
        project.as_ref(),
    );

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
    let started = wait_for_running(&name, SUPERVISOR_START_TIMEOUT_SECS)
        .map_err(|e| anyhow::anyhow!("Supervisor did not start: {}", e))
        .and_then(|()| {
            if prepared.exec_pty.is_some() {
                progress(CreateStep::WaitingExec);
                wait_for_exec_channel(&name, SUPERVISOR_START_TIMEOUT_SECS)?;
            }
            Ok(())
        });
    if let Err(e) = started {
        let cleanup = abort::abort_spawned(&abort::ControlStopper::default(), &name, pid, project);
        return Err(anyhow::anyhow!("{e} ({cleanup})"));
    }

    Ok(CreatedAgent {
        name,
        pid,
        project,
        exec_pty: prepared.exec_pty,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::path::PathBuf;

    fn mount(created: &[&str], deferred: Option<&str>) -> sandbox::ProjectMount {
        sandbox::ProjectMount {
            source_path: PathBuf::from("/src"),
            layout: sandbox::ProjectLayout::NoGit,
            worktree_base: None,
            created_branches: created
                .iter()
                .map(|b| (PathBuf::from("/src"), b.to_string()))
                .collect(),
            deferred_branch: deferred.map(|b| (PathBuf::from("/src"), b.to_string())),
        }
    }

    #[test]
    fn mount_branch_is_the_created_or_deferred_branch() {
        assert_eq!(
            mount_branch(&mount(&["nanosb/a3f9c1d2"], None)).as_deref(),
            Some("nanosb/a3f9c1d2")
        );
        assert_eq!(
            mount_branch(&mount(&[], Some("feature/x"))).as_deref(),
            Some("feature/x")
        );
        assert_eq!(mount_branch(&mount(&[], None)), None);
    }

    #[test]
    fn branch_label_is_set_only_with_a_key_and_a_clone() {
        let pm = mount(&["nanosb/7be21000"], None);
        let mut labels = HashMap::new();
        label_branch(&mut labels, Some("nanosb.branch"), Some(&pm));
        assert_eq!(
            labels.get("nanosb.branch").map(String::as_str),
            Some("nanosb/7be21000")
        );

        let mut none = HashMap::new();
        label_branch(&mut none, None, Some(&pm));
        label_branch(&mut none, Some("nanosb.branch"), None);
        assert!(none.is_empty());
    }
}
