//! The agent create path — project mount, deploy plan, materialize, spawn —
//! shared by the TUI and the desktop app, with no VM engine (libkrun) linked.
//!
//! [`create_agent`] is the blocking end-to-end entry point. Callers that need
//! their own progress plumbing (the TUI's async event loop) compose the same
//! steps from [`setup_project_mount`], [`deploy_plan_with_clone`],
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
pub(crate) use plan::has_agent;
pub use plan::{
    deploy_plan_for, deploy_plan_with_clone, deploy_plan_with_clone_on, extra_mounts_from_plan,
    materialize_plan, resolved_or_default,
};
pub use project::{
    create_project_mount, create_project_mount_resuming_each, end_clone, is_plain_folder,
    only_user, refuse_unsaved_disk, save_and_remove_clone, setup_project_mount,
    setup_project_mount_with, shared_with, undo_clone, works_in_folder, CloneEnd, Own, Shared,
};
pub use spawn::{
    check_restart, check_restart_mounts, ended_with_run, ends_with_run, needs_clone,
    older_run_lacks, older_run_note, prepare_agent_spawn, project_place, refuse_relative_paths,
    spawn_supervisor_foreground, spawn_supervisor_with_pid, supervisor_exe_default, terminal_of,
    whole_paths, wire_interactive_exec, AgentSpawn, ExecPty, CLONE_REMOVED,
};
pub(crate) use spawn::{config_before_whole, folder_of_run, keep_place};

use crate::deploy::{
    wait_for_exec_channel, wait_for_running_progress, SUPERVISOR_START_TIMEOUT_SECS,
};
use crate::supervisor::boot;

/// A step of [`create_agent`], reported through [`CreateAgent::on_progress`]
/// (inside a [`CreateProgress`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateStep {
    /// Cloning the project (`git clone --local`); only when a project is set
    /// and the workspace is not shared.
    Cloning,
    /// Planning the deploy and materializing it on disk.
    Planning,
    /// Spawning the supervisor and waiting for the sandbox to run.
    Booting,
    /// Waiting for the guest exec channel (interactive agents only).
    WaitingExec,
}

/// One progress report of [`create_agent`]: the step and, while
/// [`CreateStep::Booting`], the supervisor's boot phase
/// ([`crate::supervisor::boot`] ids: `admission` from the spawn until the
/// supervisor records its first phase, then `image` … `guest`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CreateProgress {
    pub step: CreateStep,
    /// Boot phase id (`Booting` only).
    pub phase: Option<String>,
    /// Detail: the project path (`Cloning`), the phase's detail (`Booting`).
    pub detail: Option<String>,
    /// Image pull bytes `(done, total)` (`Booting`, phase `image`).
    pub bytes: Option<(u64, u64)>,
}

impl CreateProgress {
    /// A step with no phase or detail.
    pub fn step(step: CreateStep) -> Self {
        Self {
            step,
            phase: None,
            detail: None,
            bytes: None,
        }
    }

    /// `Booting` in `phase`.
    pub fn booting(phase: &str, detail: Option<String>, bytes: Option<(u64, u64)>) -> Self {
        Self {
            step: CreateStep::Booting,
            phase: Some(phase.to_string()),
            detail,
            bytes,
        }
    }

    /// `Booting` from a `state.json` boot phase.
    pub fn from_boot(b: &crate::supervisor::BootProgress) -> Self {
        let bytes = b.bytes_done.zip(b.bytes_total);
        Self::booting(&b.phase, b.detail.clone(), bytes)
    }

    /// One line for a status text (the TUI's loading message):
    /// `Booting microVM: Image (pulling alpine 3/10 MB)`.
    pub fn summary(&self) -> String {
        let step = match self.step {
            CreateStep::Cloning => "Cloning project",
            CreateStep::Planning => "Planning deploy",
            CreateStep::Booting => "Booting microVM",
            CreateStep::WaitingExec => "Starting agent",
        };
        let phase = self
            .phase
            .as_deref()
            .map(|p| boot::phase_label(p).unwrap_or(p));
        match (phase, self.detail.as_deref()) {
            (Some(p), Some(d)) => format!("{step}: {p} ({d})"),
            (Some(p), None) => format!("{step}: {p}"),
            (None, Some(d)) => format!("{step} ({d})"),
            (None, None) => step.to_string(),
        }
    }
}

/// Receives each [`CreateProgress`] of [`create_agent`].
pub type ProgressFn = Box<dyn Fn(&CreateProgress) + Send>;

/// Called by [`create_agent`] once an interactive agent's exec-PTY command is
/// known and before its supervisor is spawned, with the sandbox folder and
/// that command: the desktop writes its pane command there, so a create cut
/// off later (the app quit or restarted while the VM boots) still leaves a
/// sandbox whose terminal runs the agent. An error fails the create (the
/// project clone is torn down, nothing was spawned).
pub type BeforeSpawnFn = Box<dyn Fn(&std::path::Path, &ExecPty) -> anyhow::Result<()> + Send>;

/// Request for [`create_agent`].
pub struct CreateAgent {
    pub config: sandbox::AgentSandboxConfig,
    /// Sandbox name; authoritative over `config.sandbox.name`.
    pub name: String,
    /// Supervisor executable (see [`supervisor_exe_default`]).
    pub exe: PathBuf,
    pub on_progress: Option<ProgressFn>,
    /// Label key to set to the project clone's branch once it is cloned
    /// (the branch is only known then), e.g. `nanosb.branch`. Other labels go
    /// in `config.sandbox.labels`; they reach `config.json`, which the runtime
    /// helper reports as `SandboxInfo.labels`.
    pub branch_label: Option<String>,
    /// Resume the project's named branch from the source repo's saved ref
    /// (`refs/nanosb/<id>`, where an earlier teardown fetched its work), so
    /// the new clone starts at that commit (`sandbox::BranchStrategy::Resume`).
    /// `false` everywhere but a desktop recreate.
    pub resume_branch: bool,
    /// A multi-repo project's recorded branch per sub-repo (`(absolute repo
    /// path, branch)`, from the earlier sandbox's clone): when set, each
    /// sub-repo resumes its own branch from its own saved ref instead of the
    /// project's one name (`sandbox::BranchStrategy::ResumeEach`). Empty
    /// everywhere but a desktop recreate of a multi-repo project.
    pub resume_repo_branches: Vec<(PathBuf, String)>,
    /// The repositories (`(absolute repo path, ref in it)`) whose clone starts from
    /// another branch than the checked-out one (`sandbox::BranchStrategy::From`).
    pub start_from: Vec<(PathBuf, String)>,
    /// See [`BeforeSpawnFn`]; the desktop's create passes one (tests pass none).
    pub before_spawn: Option<BeforeSpawnFn>,
    /// The claim on this start, when the caller has it already (a desktop
    /// recreate, which set the damaged disk aside under it).
    pub starting: Option<std::sync::Arc<crate::starting::StartClaim>>,
    /// For a copy of a home volume that is in use ([`crate::home_volume`]).
    pub flush: Option<crate::home_volume::Flush>,
}

/// Undo a create that failed after its supervisor (`pid`) was spawned: stop
/// the supervisor, then tear the project clone down (kept if the supervisor
/// could not be stopped) and remove the folder of an ephemeral sandbox
/// (`starting`: the claim on this start), unless its log alone says why the
/// supervisor ended. Blocks up to ~20 s. Returns what was
/// done, for the error message. The same cleanup [`create_agent`] does; the TUI
/// calls it from its own create path.
pub fn abort_failed_create(
    name: &str,
    pid: u32,
    project: Option<sandbox::ProjectMount>,
    starting: &crate::starting::StartClaim,
) -> String {
    // Asked first: what follows ends it, and records that.
    let unexplained = abort::has_ended(pid) && starting.only_its_log_says_why();
    let stopper = abort::ControlStopper::default();
    let project = project.map(|pm| (pm, starting));
    let done = abort::abort_spawned(&stopper, name, pid, project);
    if unexplained {
        // The error names that log.
        return done;
    }
    match starting.clear_ephemeral() {
        Ok(()) => done,
        Err(e) => format!("{done}; its folder was not removed: {e}"),
    }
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
    /// The claim on its start that the caller gave ([`CreateAgent::starting`]): one
    /// that gives the sandbox up still has it for itself.
    pub starting: Option<std::sync::Arc<crate::starting::StartClaim>>,
}

/// Create an agent sandbox end to end: project mount → plan → materialize →
/// spawn (reserves host capacity) → wait for `Running` → wait for the exec
/// channel (interactive agents). Blocks for up to
/// [`SUPERVISOR_START_TIMEOUT_SECS`] per wait.
///
/// Fails if a sandbox with this name is still running or being started; a finished one's
/// `state.json` is not taken for the new supervisor's
/// ([`crate::deploy::Spawned`]). The project clone is torn down if a step before the
/// spawn fails; if a step after the spawn fails, the supervisor is stopped
/// first (it may be using the clone), then the clone is torn down — nothing
/// is leaked.
pub fn create_agent(req: CreateAgent) -> anyhow::Result<CreatedAgent> {
    // Held until it runs.
    let mut home = None;
    let created = create_with_home(req, &mut home);
    if let (Err(_), Some(home)) = (&created, home) {
        home.give_up();
    }
    created
}

fn create_with_home(
    req: CreateAgent,
    claimed: &mut Option<crate::home_volume::Claim>,
) -> anyhow::Result<CreatedAgent> {
    let CreateAgent {
        mut config,
        name,
        exe,
        on_progress,
        branch_label,
        resume_branch,
        resume_repo_branches,
        start_from,
        before_spawn,
        starting,
        flush,
    } = req;
    let progress = |p: CreateProgress| {
        if let Some(cb) = &on_progress {
            cb(&p);
        }
    };
    nanosb_protocol::check_sandbox_name(&name).map_err(|e| anyhow::anyhow!(e.message))?;
    config.sandbox.name = name.clone();
    let sandbox_dir = crate::supervisor::sandbox_dir(&name);

    // Held until the sandbox runs.
    let given = starting.clone();
    let starting = match starting {
        Some(claim) => claim,
        None => std::sync::Arc::new(crate::starting::claim(&sandbox_dir)?),
    };
    // The VM a killed supervisor left.
    crate::supervisor::vm::end_orphan(&sandbox_dir).map_err(anyhow::Error::msg)?;
    refuse_unsaved_disk(&sandbox_dir)?;
    // Before the project is cloned: the user may have to be asked.
    let volumes = crate::volumes::VolumeRegistry::new();
    let home = crate::home_volume::attach(&mut config, &sandbox_dir, &volumes)?;
    *claimed = home
        .map(|home| crate::home_volume::make(&home, &sandbox_dir, flush))
        .transpose()?;
    // Refused before anything is cloned; one that only reads a volume gets its own disk.
    crate::deploy::prepare_shared_volumes(&mut config.sandbox, &sandbox_dir)?;

    // Shared, or a plain folder (never copied: see `works_in_folder`).
    let shared = project::works_in_folder(&config.sandbox);
    if shared && config.sandbox.project.is_some() {
        config.sandbox.workspace_mode = runtime_config::WorkspaceMode::Shared;
    }
    if let Some(project) = config.sandbox.project.as_ref().filter(|_| !shared) {
        progress(CreateProgress {
            detail: Some(project.path.display().to_string()),
            ..CreateProgress::step(CreateStep::Cloning)
        });
    }
    // A shared workspace (the agent works in the folder itself) clones
    // nothing; the deploy plan mounts the project path directly.
    let mut project = if resume_repo_branches.is_empty() {
        project::create_project_mount_from(&config.sandbox, resume_branch, &start_from, &starting)
    } else {
        project::create_project_mount_resuming_each(
            &config.sandbox,
            &resume_repo_branches,
            &start_from,
            &starting,
        )
    }
    .map_err(|e| anyhow::anyhow!("Failed to set up project mount: {}", e))?;
    label_branch(
        &mut config.sandbox.labels,
        branch_label.as_deref(),
        project.as_ref(),
    );

    progress(CreateProgress::step(CreateStep::Planning));
    let prepared = (|| {
        // The sandbox works in its clone (a shared workspace has none and
        // mounts the project folder itself).
        let (plan, rc) = deploy_plan_with_clone(&config, &sandbox_dir, project.as_ref())
            .map_err(|e| anyhow::anyhow!("Failed to plan deploy: {}", e))?;
        materialize_plan(&starting, &plan)
            .map_err(|e| anyhow::anyhow!("Failed to materialize deploy plan: {}", e))?;
        let prepared = prepare_agent_spawn(&config, &name, &starting, &plan, rc)?;
        if let (Some(hook), Some(exec_pty)) = (&before_spawn, &prepared.exec_pty) {
            hook(&sandbox_dir, exec_pty)?;
        }
        Ok(prepared)
    })();
    let prepared = match prepared {
        Ok(p) => p,
        Err(e) => {
            if let Some(pm) = project.as_mut() {
                if let Err(why) = undo_clone(&starting, pm) {
                    eprintln!("nanosb-host: the clone of '{name}' was kept: {why}");
                }
            }
            return Err(e);
        }
    };

    // Admission: the spawn reserves host capacity, then the supervisor
    // checks it before it writes its first state.
    progress(CreateProgress::booting(boot::ADMISSION, None, None));
    let spawned = match spawn_supervisor_with_pid(&exe, &prepared.spawn, &starting) {
        Ok(spawned) => spawned,
        Err(e) => {
            if let Some(pm) = project.as_mut() {
                if let Err(why) = undo_clone(&starting, pm) {
                    eprintln!("nanosb-host: the clone of '{name}' was kept: {why}");
                }
            }
            return Err(anyhow::anyhow!("Failed to spawn supervisor: {}", e));
        }
    };
    let pid = spawned.pid;
    let started =
        wait_for_running_progress(&name, &spawned, SUPERVISOR_START_TIMEOUT_SECS, &mut |b| {
            progress(CreateProgress::from_boot(b))
        })
        .map_err(|e| anyhow::anyhow!("Supervisor did not start: {}", e))
        .and_then(|()| {
            if prepared.exec_pty.is_some() {
                progress(CreateProgress::step(CreateStep::WaitingExec));
                wait_for_exec_channel(&name, SUPERVISOR_START_TIMEOUT_SECS)?;
            }
            Ok(())
        });
    if let Err(e) = started {
        let cleanup = abort_failed_create(&name, pid, project, &starting);
        return Err(anyhow::anyhow!("{e} ({cleanup})"));
    }

    Ok(CreatedAgent {
        name,
        pid,
        project,
        exec_pty: prepared.exec_pty,
        starting: given,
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
            skipped_loose: Vec::new(),
        }
    }

    #[test]
    fn progress_summary_names_the_step_phase_and_detail() {
        assert_eq!(
            CreateProgress::step(CreateStep::Planning).summary(),
            "Planning deploy"
        );
        assert_eq!(
            CreateProgress::booting(boot::ADMISSION, None, None).summary(),
            "Booting microVM: Checking resources"
        );
        let pull = crate::supervisor::BootProgress {
            phase: boot::IMAGE.into(),
            detail: Some("pulling alpine 3/10 MB".into()),
            phase_started_at: "t".into(),
            bytes_done: Some(3),
            bytes_total: Some(10),
        };
        let p = CreateProgress::from_boot(&pull);
        assert_eq!(p.bytes, Some((3, 10)));
        assert_eq!(
            p.summary(),
            "Booting microVM: Image (pulling alpine 3/10 MB)"
        );
        let clone = CreateProgress {
            detail: Some("/code/app".into()),
            ..CreateProgress::step(CreateStep::Cloning)
        };
        assert_eq!(clone.summary(), "Cloning project (/code/app)");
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
