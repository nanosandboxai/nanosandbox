//! Project mount (git clone --local) setup for an agent sandbox.

use crate::clone_ops::OtherUser;
use crate::starting::StartClaim;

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
    setup_project_mount_with(config, false, &|_| {})
}

/// [`setup_project_mount`]; `resume` resumes the named branch from its saved
/// ref (`sandbox::BranchStrategy::Resume`), and `on_clone` hears where the clone
/// will be before it is made.
pub fn setup_project_mount_with(
    config: &runtime_config::SandboxConfig,
    resume: bool,
    on_clone: &dyn Fn(&std::path::Path),
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    sandbox::project::setup_project_mount_with(&mut rc_for_mount, None, resume, on_clone).map_err(
        |e| {
            let msg = match e {
                sandbox::Error::ProjectMount(msg) => msg,
                other => other.to_string(),
            };
            anyhow::anyhow!("Failed to create sandbox: {}", msg)
        },
    )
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
/// clone ([`setup_project_mount_with`]), which `starting` names from before it is
/// copied ([`StartClaim::works_in`]).
pub fn create_project_mount(
    config: &runtime_config::SandboxConfig,
    resume: bool,
    starting: &StartClaim,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if works_in_folder(config) {
        return Ok(None);
    }
    setup_project_mount_with(config, resume, &|clone| starting.works_in(clone))
}

/// [`create_project_mount`] for a multi-repo project whose sub-repos resume
/// their own recorded branches (`(absolute repo path, branch)`,
/// `sandbox::BranchStrategy::ResumeEach`): a desktop recreate. A sub-repo
/// with no recorded branch, or a project that is not multi-repo, fails the
/// setup (nothing is guessed).
pub fn create_project_mount_resuming_each(
    config: &runtime_config::SandboxConfig,
    repos: &[(std::path::PathBuf, String)],
    starting: &StartClaim,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if works_in_folder(config) || config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    sandbox::project::setup_project_mount_resuming_each(&mut rc_for_mount, None, repos, &|clone| {
        starting.works_in(clone)
    })
    .map_err(|e| {
        let msg = match e {
            sandbox::Error::ProjectMount(msg) => msg,
            other => other.to_string(),
        };
        anyhow::anyhow!("Failed to create sandbox: {}", msg)
    })
}

/// What the end of a sandbox came to for its project clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloneEnd {
    /// Its work is in the project and the clone is gone; what the user should
    /// be told.
    Saved(Vec<String>),
    /// Another sandbox works in it too, a fork: the clone stays, and its work is
    /// saved at the end of the last one.
    Shared(Shared),
}

/// Why a clone stays at the end of a sandbox.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shared {
    pub with: OtherUser,
    /// The repositories of the clone that were saved and removed before the other
    /// sandbox was there, and what their save said.
    pub gone: Vec<String>,
    pub said: String,
}

impl Shared {
    /// What to say of the `clone` that stays.
    pub fn message(&self, clone: &std::path::Path) -> String {
        format!(
            "Its project clone {} stays, because {}. Its work is saved when the last of them is removed in the desktop app, or by `nanosb cleanup` after that (`nanosb rm` leaves the clone){}",
            clone.display(),
            self.with.why(),
            self.already_gone()
        )
    }

    /// Why `nanosb cleanup` and `gc` keep the clone, and what the user can do.
    pub fn kept(&self) -> String {
        let name = &self.with.sandbox;
        format!(
            "{}; once it is removed (`nanosb rm {name}` leaves the clone) `nanosb cleanup` saves the clone's work{}",
            self.with.why().replace(" too", ""),
            self.already_gone()
        )
    }

    /// The part of the clone that is gone, as a sentence; empty when it is whole.
    pub fn already_gone(&self) -> String {
        if self.gone.is_empty() {
            return String::new();
        }
        format!(
            ". Not in the clone any more, as it was saved to the project before that: {} ({})",
            self.gone.join(", "),
            self.said
        )
    }
}

/// Whether another sandbox than `me` works in `clone` ([`end_clone`] asks this).
pub fn shared_with(
    sandboxes_root: &std::path::Path,
    me: Option<&str>,
    clone: &std::path::Path,
) -> Result<Option<Shared>, String> {
    let with = crate::clone_ops::other_user_of(sandboxes_root, clone, me)?;
    Ok(with.map(|with| Shared {
        with,
        gone: Vec::new(),
        said: String::new(),
    }))
}

/// Before `nanosb cleanup` takes `clone`: the one sandbox that works in it and is
/// there still, as a Kill leaves its folder; `None` when there is none. `Err`: why
/// the clone stays. With two of them one is a fork, which could not start without
/// it.
pub fn only_user(
    sandboxes_root: &std::path::Path,
    clone: &std::path::Path,
) -> Result<Option<String>, String> {
    let one = crate::clone_ops::other_user_of(sandboxes_root, clone, None)?;
    let one = one.filter(|user| !user.unreadable).map(|user| user.sandbox);
    match shared_with(sandboxes_root, one.as_deref(), clone)? {
        Some(shared) => Err(shared.kept()),
        None => Ok(one),
    }
}

/// Run `save`, which saves the work in `clone` and removes the clone, unless
/// another sandbox than `me` under `sandboxes_root` works in it (`me`: `None` when
/// the clone's own sandbox is gone). That is asked before, and once more right
/// before the clone goes: a save takes minutes when there is much to save, and a
/// fork may have been started meanwhile. Whoever removes a clone that may be
/// another one's does it through here.
pub fn end_clone(
    sandboxes_root: &std::path::Path,
    me: Option<&str>,
    clone: &std::path::Path,
    save: impl FnOnce() -> Result<Vec<String>, String>,
) -> Result<CloneEnd, String> {
    use crate::clone_ops::other_user_of;
    if let Some(shared) = shared_with(sandboxes_root, me, clone)? {
        return Ok(CloneEnd::Shared(shared));
    }
    let late = std::rc::Rc::new(std::cell::RefCell::new(None));
    let parts = std::rc::Rc::new(std::cell::RefCell::new(std::collections::BTreeSet::new()));
    let keep = {
        let (root, me, whole) = (
            sandboxes_root.to_path_buf(),
            me.map(String::from),
            clone.to_path_buf(),
        );
        let (late, parts) = (late.clone(), parts.clone());
        // (The whole clone, also for one of several repositories in it.)
        move |part: &std::path::Path| match other_user_of(&root, &whole, me.as_deref()) {
            Ok(None) => {
                parts.borrow_mut().insert(part.to_path_buf());
                None
            }
            Ok(Some(with)) => {
                let why = with.why();
                late.replace(Some(with));
                Some(why)
            }
            Err(why) => Some(why),
        }
    };
    let saved = sandbox::project::removing_unless(keep, save);
    let Some(with) = late.take() else {
        return saved.map(CloneEnd::Saved);
    };
    let gone = parts.take().into_iter().filter(|part| !part.exists());
    Ok(CloneEnd::Shared(Shared {
        with,
        gone: gone
            .map(|part| {
                part.strip_prefix(clone)
                    .unwrap_or(&part)
                    .display()
                    .to_string()
            })
            .collect(),
        said: saved.err().unwrap_or_default(),
    }))
}

/// Save the work of the stopped sandbox in `sandbox_dir` from its clone `pm` to
/// the project and remove the clone: the end of every Kill, in the desktop and
/// the TUI. Returns what the user should be told
/// ([`sandbox::ProjectMount::teardown_with_notes`]).
///
/// Refused, with the clone left as it is, while work the project lacks is on the
/// sandbox's own disk ([`crate::deploy::unsaved_work`]): "saved" would be wrong.
/// Nor is it touched while another sandbox, a fork, works in it
/// ([`CloneEnd::Shared`]).
pub fn save_and_remove_clone(
    sandbox_dir: &std::path::Path,
    pm: &mut sandbox::ProjectMount,
) -> Result<CloneEnd, String> {
    save_and_remove_clone_on(sandbox_dir, pm, cfg!(windows))
}

fn save_and_remove_clone_on(
    sandbox_dir: &std::path::Path,
    pm: &mut sandbox::ProjectMount,
    windows: bool,
) -> Result<CloneEnd, String> {
    if let Some(why) = crate::deploy::unsaved_work_on(sandbox_dir, windows) {
        return Err(why);
    }
    let own_disk = || {
        let at = crate::deploy::saved_work_on(sandbox_dir, windows);
        at.map(|at| format!("the work on the sandbox's own disk was saved as {at}"))
    };
    let (Some(clone), Some(root), Some(me)) = (
        pm.worktree_base.clone(),
        sandbox_dir.parent(),
        sandbox_dir.file_name(),
    ) else {
        return Ok(CloneEnd::Saved(pm.teardown_with_notes()?));
    };
    let end = end_clone(root, Some(&me.to_string_lossy()), &clone, || {
        pm.teardown_with_notes()
    })?;
    Ok(match end {
        CloneEnd::Saved(mut notes) => {
            notes.extend(own_disk());
            CloneEnd::Saved(notes)
        }
        shared => shared,
    })
}

/// Before a create over the folder of an earlier sandbox of that name, whose
/// disk stays: refused while that disk alone has work. The new sandbox works in
/// the host's clone, and nothing would ask about the disk any more.
pub fn refuse_unsaved_disk(sandbox_dir: &std::path::Path) -> anyhow::Result<()> {
    refuse_unsaved_disk_on(sandbox_dir, cfg!(windows))
}

fn refuse_unsaved_disk_on(sandbox_dir: &std::path::Path, windows: bool) -> anyhow::Result<()> {
    let Some(why) = crate::deploy::unsaved_work_on(sandbox_dir, windows) else {
        return Ok(());
    };
    let name = sandbox_dir.file_name().unwrap_or_default();
    let name = name.to_string_lossy();
    let how = crate::deploy::save_by_cli_on(sandbox_dir, &name, windows);
    anyhow::bail!("'{name}' was not created again: {why}{how}")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claimed() -> (tempfile::TempDir, StartClaim) {
        let tmp = tempfile::tempdir().unwrap();
        let claim = crate::starting::claim(&tmp.path().join("sb")).unwrap();
        (tmp, claim)
    }

    /// A sandbox an earlier version made on Windows, stopped: its workspace is
    /// on its own disk, and no save of its work is recorded.
    fn older_sandbox(root: &std::path::Path, project: &std::path::Path) -> std::path::PathBuf {
        let dir = root.join("old-one");
        std::fs::create_dir_all(&dir).unwrap();
        let config = serde_json::json!({
            "project": {"path": project, "mount_point": "/home/developer"}
        });
        std::fs::write(dir.join("config.json"), config.to_string()).unwrap();
        std::fs::write(dir.join("deploy.json"), r#"{"extra_mounts_json":"[]"}"#).unwrap();
        let state = r#"{"sandbox_name":"old-one","state":"stopped","pid":null,"exit_code":0,"started_at":"t1","config_hash":"h","exec_ready":true}"#;
        std::fs::write(dir.join("state.json"), state).unwrap();
        dir
    }

    /// The clone goes, and "saved" is said, only once the project has the work
    /// on the sandbox's own disk too; then the message names where it is.
    #[test]
    fn a_clone_goes_only_once_the_work_on_the_disk_is_saved() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let tmp = tempfile::tempdir().unwrap();
        let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
        let clone = pm
            .setup_in(tmp.path(), "olddisk1", &sandbox::BranchStrategy::Auto)
            .unwrap();
        let dir = older_sandbox(tmp.path(), src.path());

        let why = save_and_remove_clone_on(&dir, &mut pm, true).unwrap_err();
        assert!(why.contains("not all in the project"), "{why}");
        assert!(clone.exists() && pm.worktree_base.is_some());
        let why = refuse_unsaved_disk_on(&dir, true).unwrap_err().to_string();
        assert!(why.contains("`nanosb stop old-one`"), "{why}");
        // Elsewhere the host has all of it.
        refuse_unsaved_disk_on(&dir, false).unwrap();

        let saved = ("0123456789abcdef".into(), "refs/nanosb/a1b2c3d4".into());
        crate::deploy::record_work(&dir, "t1", Ok(saved)).unwrap();
        refuse_unsaved_disk_on(&dir, true).unwrap();
        assert_eq!(
            save_and_remove_clone_on(&dir, &mut pm, true).unwrap(),
            CloneEnd::Saved(vec![
                "the work on the sandbox's own disk was saved as refs/nanosb/a1b2c3d4 (commit 0123456789ab)".into()
            ])
        );
        assert!(!clone.exists());
    }

    /// A fork works in the clone of the sandbox it was made of. That one's end
    /// leaves the clone where it is, as long as a fork names it, running or not;
    /// the last one's end saves the work and removes it.
    #[test]
    fn a_clone_that_a_fork_works_in_stays() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let tmp = tempfile::tempdir().unwrap();
        let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "forked01",
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        std::fs::write(clone.join("work"), "w").unwrap();
        let root = tmp.path().join("sandboxes");
        for name in ["one", "fork", "unrelated"] {
            std::fs::create_dir_all(root.join(name)).unwrap();
        }
        let config = serde_json::json!({"mounts": [{"host_path": clone}]}).to_string();
        for name in ["one", "fork"] {
            std::fs::write(root.join(name).join("deploy.json"), &config).unwrap();
        }
        let shared = |unreadable| {
            CloneEnd::Shared(Shared {
                with: OtherUser {
                    sandbox: "fork".into(),
                    unreadable,
                },
                gone: Vec::new(),
                said: String::new(),
            })
        };
        let end = save_and_remove_clone(&root.join("one"), &mut pm).unwrap();
        assert_eq!(end, shared(false));
        assert!(clone.join("work").exists() && pm.worktree_base.is_some());

        // Started while the work was being saved.
        std::fs::remove_file(root.join("fork/deploy.json")).unwrap();
        let end = end_clone(&root, Some("one"), &clone, || {
            std::fs::write(root.join("fork/deploy.json"), &config).unwrap();
            pm.teardown_with_notes()
        });
        let Ok(CloneEnd::Shared(end)) = end else {
            panic!("{end:?}");
        };
        assert_eq!((end.with.sandbox.as_str(), end.gone.len()), ("fork", 0));
        assert!(clone.join("work").exists() && pm.worktree_base.is_some());

        // Its record can't be read; the sandboxes can't be listed.
        std::fs::write(root.join("fork/deploy.json"), "{").unwrap();
        let end = save_and_remove_clone(&root.join("one"), &mut pm);
        assert_eq!(end, Ok(shared(true)));
        let no_folder = root.join("one/deploy.json");
        let why = end_clone(&no_folder, Some("one"), &clone, || Ok(Vec::new())).unwrap_err();
        assert!(why.contains("could not be listed"), "{why}");
        assert!(clone.exists());

        std::fs::remove_dir_all(root.join("fork")).unwrap();
        let end = save_and_remove_clone(&root.join("one"), &mut pm).unwrap();
        assert_eq!(end, CloneEnd::Saved(Vec::new()));
        assert!(!clone.exists());
    }

    /// A project of two repositories, whose fork is there only once the first one
    /// is saved and gone: the message says which, and the other one stays.
    #[test]
    fn the_part_of_a_clone_that_is_gone_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        for name in ["repo-a", "repo-b"] {
            std::fs::create_dir_all(src.join(name)).unwrap();
            repo(&src.join(name));
        }
        let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
        let how = sandbox::BranchStrategy::Auto;
        let clone = pm
            .setup_in(&tmp.path().join("clones"), "parts001", &how)
            .unwrap();
        for name in ["repo-a", "repo-b"] {
            std::fs::write(clone.join(name).join("work"), "w").unwrap();
        }
        let root = tmp.path().join("sandboxes");
        std::fs::create_dir_all(&root).unwrap();
        let fork = root.join("fork");
        let ends = std::thread::spawn({
            let (clone, fork) = (clone.clone(), fork.clone());
            move || {
                while clone.join("repo-a").exists() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let config = serde_json::json!({"mounts": [{"host_path": clone}]});
                std::fs::create_dir_all(&fork).unwrap();
                std::fs::write(fork.join("config.json"), config.to_string()).unwrap();
            }
        });
        let end = end_clone(&root, Some("one"), &clone, || pm.teardown_with_notes());
        ends.join().unwrap();
        let Ok(CloneEnd::Shared(end)) = end else {
            panic!("{end:?}");
        };
        assert_eq!(end.gone, ["repo-a"]);
        let said = end.message(&clone);
        assert!(
            said.contains("saved to the project before that: repo-a"),
            "{said}"
        );
        assert!(clone.join("repo-b/work").exists());
        let saved = std::process::Command::new("git")
            .args(["show", "refs/nanosb/parts001:work"])
            .current_dir(src.join("repo-a"))
            .output()
            .unwrap();
        assert_eq!(saved.stdout, b"w");
    }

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

        assert!(create_project_mount(&config.sandbox, false, &claimed().1)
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
        let Err(err) = create_project_mount_resuming_each(
            &agent_config(src.path()).sandbox,
            &recorded,
            &claimed().1,
        ) else {
            panic!("a single repository is refused");
        };
        assert!(err.to_string().contains("several repositories"), "{err}");
        let plain = tempfile::tempdir().unwrap();
        std::fs::write(plain.path().join("notes.md"), "n").unwrap();
        assert!(create_project_mount_resuming_each(
            &agent_config(plain.path()).sandbox,
            &recorded,
            &claimed().1
        )
        .unwrap()
        .is_none());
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
        let starting = crate::starting::claim(dir.path()).unwrap();
        let spawn = prepare_agent_spawn(config, "one-clone", &starting, &plan, rc)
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
        assert!(create_project_mount(&config.sandbox, false, &claimed().1)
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
        assert!(create_project_mount(&rc, false, &claimed().1)
            .unwrap()
            .is_none());
        rc.workspace_mode = runtime_config::WorkspaceMode::Shared;
        assert!(create_project_mount(&rc, false, &claimed().1)
            .unwrap()
            .is_none());
    }
}
