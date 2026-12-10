//! Project mount (git clone --local) setup for an agent sandbox.

/// Set up the project mount declared by `config.project`, if any.
///
/// Runs on a copy of `config` (the caller's config is left untouched, as the
/// TUI has always done) and returns the `ProjectMount` whose lifecycle the
/// caller owns (`teardown()` when the sandbox goes away). Errors read
/// `Failed to create sandbox: <reason>`, matching the `vm` wrapper
/// `sandbox::sandbox::setup_project_mount`.
pub fn setup_project_mount(
    config: &runtime_config::SandboxConfig,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    setup_project_mount_with(config, false)
}

/// [`setup_project_mount`]; `resume` resumes the named branch from its saved
/// ref (`sandbox::BranchStrategy::Resume`).
pub fn setup_project_mount_with(
    config: &runtime_config::SandboxConfig,
    resume: bool,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    sandbox::project::setup_project_mount_with(&mut rc_for_mount, None, resume).map_err(|e| {
        let msg = match e {
            sandbox::Error::ProjectMount(msg) => msg,
            other => other.to_string(),
        };
        anyhow::anyhow!("Failed to create sandbox: {}", msg)
    })
}

/// The project mount [`crate::agent::create_agent`] sets up: none for a
/// shared workspace ([`runtime_config::WorkspaceMode::Shared`]: the agent
/// works directly in the project folder, which the deploy plan mounts at
/// the project's mount point; nothing is cloned, so nothing is torn down),
/// else [`setup_project_mount_with`].
pub fn create_project_mount(
    config: &runtime_config::SandboxConfig,
    resume: bool,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if config.workspace_mode == runtime_config::WorkspaceMode::Shared {
        return Ok(None);
    }
    setup_project_mount_with(config, resume)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn git(dir: &std::path::Path, args: &[&str]) {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    }

    /// A shared workspace clones nothing, and the deploy plan mounts the
    /// project folder itself read-write at the project's mount point.
    #[test]
    fn a_shared_workspace_mounts_the_folder_without_a_clone() {
        let src = tempfile::tempdir().unwrap();
        git(src.path(), &["init", "-q"]);
        std::fs::write(src.path().join("a.txt"), "a").unwrap();
        git(src.path(), &["add", "."]);
        git(src.path(), &["commit", "-qm", "init"]);
        let mut config = sandbox::AgentSandboxConfig::builder()
            .image("claude")
            .name("shared-ws")
            .project(src.path(), None)
            .build();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.sandbox.workspace_mode = runtime_config::WorkspaceMode::Shared;

        assert!(create_project_mount(&config.sandbox, false)
            .unwrap()
            .is_none());
        // The host writes nothing into the folder (no branch, no
        // .gitignore). The guest may still create empty mount-point dirs
        // for the agent-state mounts nested under the home (`.claude`, …).
        let branches = std::process::Command::new("git")
            .args(["branch", "--list", "nanosb/*"])
            .current_dir(src.path())
            .output()
            .unwrap();
        assert!(String::from_utf8_lossy(&branches.stdout).trim().is_empty());
        assert!(!src.path().join(".gitignore").exists());

        let sandbox_dir = tempfile::tempdir().unwrap();
        let (plan, _rc) = crate::agent::deploy_plan_for(&config, sandbox_dir.path()).unwrap();
        let ws = &plan.mounts[0];
        assert_eq!(ws.host_path, src.path());
        assert_eq!(ws.guest_path, sandbox::deploy::GUEST_HOME);
        assert!(!ws.readonly);
    }

    fn repo(dir: &std::path::Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q"]);
        std::fs::write(dir.join("a.txt"), "a").unwrap();
        git(dir, &["add", "."]);
        git(dir, &["commit", "-qm", "init"]);
    }

    fn agent_config(project: &std::path::Path) -> sandbox::AgentSandboxConfig {
        let mut config = sandbox::AgentSandboxConfig::builder()
            .image("claude")
            .name("clone-ws")
            .project(project, None)
            .build();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config
    }

    /// The workspace mount of an isolated project's plan (a clone set up
    /// under a temp clones dir, never `$NANOSB_HOME`).
    fn planned_workspace(src: &std::path::Path) -> (std::path::PathBuf, std::path::PathBuf) {
        let clones = tempfile::tempdir().unwrap();
        let mut pm = sandbox::ProjectMount::detect(src).unwrap();
        pm.setup_in(clones.path(), "plan0001", &sandbox::BranchStrategy::Auto)
            .unwrap();
        let clone = pm.worktree_base.clone().unwrap();
        let sandbox_dir = tempfile::tempdir().unwrap();
        let (plan, _rc) =
            crate::agent::deploy_plan_with_clone(&agent_config(src), sandbox_dir.path(), Some(&pm))
                .unwrap();
        let ws = plan.mounts[0].clone();
        assert_eq!(ws.guest_path, sandbox::deploy::GUEST_HOME);
        assert!(!ws.readonly);
        let _ = pm.teardown();
        // Keep the clones dir alive until the plan was read.
        drop(clones);
        (ws.host_path, clone)
    }

    #[test]
    fn an_isolated_single_repo_mounts_its_clone() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let (host, clone) = planned_workspace(src.path());
        assert_eq!(host, clone);
        assert_ne!(host, src.path());
    }

    #[test]
    fn an_isolated_multi_repo_mounts_its_clone_base() {
        let src = tempfile::tempdir().unwrap();
        repo(&src.path().join("api"));
        repo(&src.path().join("web"));
        std::fs::write(src.path().join("notes.md"), "n").unwrap();
        let (host, base) = planned_workspace(src.path());
        assert_eq!(host, base);
        assert_ne!(host, src.path());
    }

    #[test]
    fn an_isolated_plain_folder_mounts_its_copy() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("notes.md"), "n").unwrap();
        let (host, copy) = planned_workspace(src.path());
        assert_eq!(host, copy);
        assert_ne!(host, src.path());
    }

    #[test]
    fn without_a_clone_the_plan_mounts_the_project_path() {
        let src = tempfile::tempdir().unwrap();
        let sandbox_dir = tempfile::tempdir().unwrap();
        let (plan, _rc) = crate::agent::deploy_plan_with_clone(
            &agent_config(src.path()),
            sandbox_dir.path(),
            None,
        )
        .unwrap();
        assert_eq!(plan.mounts[0].host_path, src.path());
    }

    #[test]
    fn no_project_means_no_mount_in_either_mode() {
        let mut rc = runtime_config::SandboxConfig::default();
        assert!(create_project_mount(&rc, false).unwrap().is_none());
        rc.workspace_mode = runtime_config::WorkspaceMode::Shared;
        assert!(create_project_mount(&rc, false).unwrap().is_none());
    }
}
