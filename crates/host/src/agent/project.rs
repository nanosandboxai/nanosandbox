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

/// Whether `path` is a folder with no git repository in it (or under it):
/// such a project is worked on in place. An undetectable path is `false`
/// (the clone setup reports its error).
pub fn is_plain_folder(path: &std::path::Path) -> bool {
    sandbox::ProjectMount::detect(path)
        .map(|pm| pm.layout == sandbox::ProjectLayout::NoGit)
        .unwrap_or(false)
}

/// Whether a create works directly in the project folder (no clone): a
/// shared workspace ([`runtime_config::WorkspaceMode::Shared`]), or an
/// isolated one whose project is not a git repository. A copy of a plain
/// folder would be the only copy of the agent's work, and the teardown
/// deletes it, so a plain folder is always shared.
pub fn works_in_folder(config: &runtime_config::SandboxConfig) -> bool {
    match &config.project {
        None => false,
        Some(_) if config.workspace_mode == runtime_config::WorkspaceMode::Shared => true,
        Some(p) => is_plain_folder(&p.path),
    }
}

/// The project mount a create sets up ([`crate::agent::create_agent`], the
/// TUI's panel spawn): none when it [works in the folder](works_in_folder)
/// (the deploy plan then mounts the project folder itself at the project's
/// mount point; nothing is cloned, so nothing is torn down), else the
/// clone ([`setup_project_mount_with`]).
pub fn create_project_mount(
    config: &runtime_config::SandboxConfig,
    resume: bool,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if works_in_folder(config) {
        return Ok(None);
    }
    setup_project_mount_with(config, resume)
}

/// [`create_project_mount`] for a multi-repo project whose sub-repos resume
/// their own recorded branches (`(absolute repo path, branch)`,
/// `sandbox::BranchStrategy::ResumeEach`): a desktop recreate. A sub-repo
/// with no recorded branch, or a project that is not multi-repo, fails the
/// setup (nothing is guessed).
pub fn create_project_mount_resuming_each(
    config: &runtime_config::SandboxConfig,
    repos: &[(std::path::PathBuf, String)],
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if works_in_folder(config) || config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    sandbox::project::setup_project_mount_resuming_each(&mut rc_for_mount, None, repos).map_err(
        |e| {
            let msg = match e {
                sandbox::Error::ProjectMount(msg) => msg,
                other => other.to_string(),
            };
            anyhow::anyhow!("Failed to create sandbox: {}", msg)
        },
    )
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
        planned_workspace_then(src, |_| {})
    }

    /// [`planned_workspace`], running `check` on the mounted host path
    /// before the clone is torn down.
    fn planned_workspace_then(
        src: &std::path::Path,
        check: impl FnOnce(&std::path::Path),
    ) -> (std::path::PathBuf, std::path::PathBuf) {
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
        check(&ws.host_path);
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
        let (host, base) = planned_workspace_then(src.path(), |mounted| {
            // The top-level loose file is readable through the mounted base:
            // a real copy, not a symlink to the (guest-invisible) source.
            let meta = std::fs::symlink_metadata(mounted.join("notes.md")).unwrap();
            assert!(meta.is_file());
            assert_eq!(
                std::fs::read_to_string(mounted.join("notes.md")).unwrap(),
                "n"
            );
        });
        assert_eq!(host, base);
        assert_ne!(host, src.path());
    }

    /// Per-repo resuming is only for a multi-repo project: a single repo is
    /// refused before anything is cloned, a folder worked on in place has
    /// no clone.
    #[test]
    fn resuming_each_sub_repo_needs_a_multi_repo_project() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let recorded = vec![(src.path().to_path_buf(), "nanosb/x".to_string())];
        let Err(err) =
            create_project_mount_resuming_each(&agent_config(src.path()).sandbox, &recorded)
        else {
            panic!("a single repository is refused");
        };
        assert!(err.to_string().contains("several repositories"), "{err}");
        let plain = tempfile::tempdir().unwrap();
        std::fs::write(plain.path().join("notes.md"), "n").unwrap();
        assert!(
            create_project_mount_resuming_each(&agent_config(plain.path()).sandbox, &recorded)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn an_isolated_plain_folder_mounts_its_copy() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("notes.md"), "n").unwrap();
        let (host, copy) = planned_workspace(src.path());
        assert_eq!(host, copy);
        assert_ne!(host, src.path());
    }

    /// What the supervisor of a sandbox with the clone `pm` is given: its config
    /// and its mounts.
    fn spawned(
        config: &sandbox::AgentSandboxConfig,
        pm: &sandbox::ProjectMount,
        windows: bool,
    ) -> (
        runtime_config::SandboxConfig,
        Vec<runtime_config::ExtraMount>,
    ) {
        use crate::agent::{deploy_plan_with_clone_on, prepare_agent_spawn};
        let dir = tempfile::tempdir().unwrap();
        let (plan, rc) = deploy_plan_with_clone_on(config, dir.path(), Some(pm), windows).unwrap();
        let spawn = prepare_agent_spawn(config, "one-clone", dir.path(), &plan, rc)
            .unwrap()
            .spawn;
        (
            serde_json::from_str(&spawn.config_json).unwrap(),
            serde_json::from_str(&spawn.extra_mounts_json).unwrap(),
        )
    }

    /// On Windows too the clone the host made is what the sandbox works in: its
    /// config says `shared` (`isolated` would have the guest make a clone of its
    /// own, which no part of the app looks at) and its mount is the clone. For
    /// one repository, several, and a recreate, which resumes its branch.
    #[test]
    fn the_hosts_clone_is_the_workspace_on_windows_too() {
        use runtime_config::WorkspaceMode::{Isolated, Shared};
        use sandbox::BranchStrategy::{Auto, Resume, ResumeEach};
        let one = tempfile::tempdir().unwrap();
        repo(one.path());
        let two = tempfile::tempdir().unwrap();
        repo(&two.path().join("api"));
        repo(&two.path().join("web"));
        let each = ["api", "web"].map(|r| {
            let repo = two.path().canonicalize().unwrap().join(r);
            (repo, "nanosb/oneclone".to_string())
        });
        for (src, how) in [
            (one.path(), Auto),
            (one.path(), Resume("nanosb/oneclone".into())),
            (two.path(), Auto),
            (two.path(), ResumeEach(each.to_vec())),
        ] {
            let clones = tempfile::tempdir().unwrap();
            let mut pm = sandbox::ProjectMount::detect(src).unwrap();
            let clone = pm.setup_in(clones.path(), "oneclone", &how).unwrap();
            let config = agent_config(src);
            for (windows, mode) in [(true, Shared), (false, Isolated)] {
                let (rc, mounts) = spawned(&config, &pm, windows);
                assert_eq!(rc.workspace_mode, mode, "windows: {windows}, {how:?}");
                let project = rc.project.expect("the project stays on record");
                let at: Vec<_> = mounts
                    .iter()
                    .filter(|m| m.target == project.mount_point)
                    .map(|m| std::path::PathBuf::from(&m.host_path))
                    .collect();
                assert_eq!(
                    at,
                    std::slice::from_ref(&clone),
                    "windows: {windows}, {how:?}"
                );
            }
            pm.teardown().unwrap();
        }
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

    /// A project that is not a git repository is worked on in place even
    /// when isolated: its copy would be the only copy of the work, deleted
    /// at teardown. Nothing is copied and the plan mounts the folder.
    #[test]
    fn a_plain_folder_is_shared_even_when_isolated() {
        let src = tempfile::tempdir().unwrap();
        std::fs::write(src.path().join("notes.md"), "n").unwrap();
        let config = agent_config(src.path());
        assert_eq!(
            config.sandbox.workspace_mode,
            runtime_config::WorkspaceMode::Isolated
        );
        assert!(is_plain_folder(src.path()));
        assert!(works_in_folder(&config.sandbox));
        assert!(create_project_mount(&config.sandbox, false)
            .unwrap()
            .is_none());
        let sandbox_dir = tempfile::tempdir().unwrap();
        let (plan, _rc) =
            crate::agent::deploy_plan_with_clone(&config, sandbox_dir.path(), None).unwrap();
        assert_eq!(plan.mounts[0].host_path, src.path());
        // A git repository still gets its clone.
        let repo_dir = tempfile::tempdir().unwrap();
        repo(repo_dir.path());
        assert!(!works_in_folder(&agent_config(repo_dir.path()).sandbox));
    }

    #[test]
    fn no_project_means_no_mount_in_either_mode() {
        let mut rc = runtime_config::SandboxConfig::default();
        assert!(create_project_mount(&rc, false).unwrap().is_none());
        rc.workspace_mode = runtime_config::WorkspaceMode::Shared;
        assert!(create_project_mount(&rc, false).unwrap().is_none());
    }
}
