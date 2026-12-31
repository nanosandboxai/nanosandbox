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
    mount_from(config, resume, &[], on_clone)
}

/// [`setup_project_mount_with`]; the repositories of `starts` (`(absolute repo path,
/// ref in it)`) start from that ref (`sandbox::BranchStrategy::From`).
fn mount_from(
    config: &runtime_config::SandboxConfig,
    resume: bool,
    starts: &[(std::path::PathBuf, String)],
    on_clone: &dyn Fn(&std::path::Path),
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    let made = sandbox::project::setup_project_mount_from(
        &mut rc_for_mount,
        None,
        resume,
        starts,
        on_clone,
    );
    made.map_err(|e| {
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
/// clone ([`setup_project_mount_with`]), which `starting` names from before it is
/// copied ([`StartClaim::works_in`]).
pub fn create_project_mount(
    config: &runtime_config::SandboxConfig,
    resume: bool,
    starting: &StartClaim,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    create_project_mount_from(config, resume, &[], starting)
}

/// [`create_project_mount`], in which the repositories of `starts` (`(absolute repo
/// path, ref in it)`) start from that ref instead of their checked-out branch.
pub fn create_project_mount_from(
    config: &runtime_config::SandboxConfig,
    resume: bool,
    starts: &[(std::path::PathBuf, String)],
    starting: &StartClaim,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if works_in_folder(config) {
        return Ok(None);
    }
    mount_from(config, resume, starts, &|clone| starting.works_in(clone))
}

/// [`create_project_mount`] for a multi-repo project whose sub-repos resume
/// their own recorded branches (`(absolute repo path, branch)`,
/// `sandbox::BranchStrategy::ResumeEach`): a desktop recreate. A sub-repo
/// with no recorded branch, or a project that is not multi-repo, fails the
/// setup (nothing is guessed). `starts` as in [`create_project_mount_from`].
pub fn create_project_mount_resuming_each(
    config: &runtime_config::SandboxConfig,
    repos: &[(std::path::PathBuf, String)],
    starts: &[(std::path::PathBuf, String)],
    starting: &StartClaim,
) -> anyhow::Result<Option<sandbox::ProjectMount>> {
    if works_in_folder(config) || config.project.is_none() {
        return Ok(None);
    }
    let mut rc_for_mount = config.clone();
    sandbox::project::setup_project_mount_resuming_each(
        &mut rc_for_mount,
        None,
        repos,
        starts,
        &|clone| starting.works_in(clone),
    )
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
}

impl Shared {
    /// What to say of the `clone` that stays.
    pub fn message(&self, clone: &std::path::Path) -> String {
        format!(
            "Its project clone {} stays, because {}. Its work is saved when the last of them is removed in the desktop app, or by `nanosb cleanup` after that (`nanosb rm` leaves the clone)",
            clone.display(),
            self.with.why()
        )
    }

    /// Why `nanosb cleanup` and `gc` keep the clone, and what the user can do.
    pub fn kept(&self) -> String {
        let name = nanosb_platform::shell::word_or(&self.with.sandbox, "name");
        format!(
            "{}; once it is removed (`nanosb rm {name}` leaves the clone) `nanosb cleanup` saves the clone's work",
            self.with.why().replace(" too", "")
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
    Ok(with.map(|with| Shared { with }))
}

/// Before `nanosb cleanup` takes `clone`: the one sandbox that works in it and is
/// there still, as a Kill leaves its folder; `None` when there is none. `Err`: why
/// the clone stays. With two of them one is a fork, which could not start without
/// it. One that does not say yet what it works in is waited for up to `within`.
pub fn only_user(
    sandboxes_root: &std::path::Path,
    clone: &std::path::Path,
    within: std::time::Duration,
) -> Result<Option<String>, String> {
    use crate::clone_ops::other_user_within;
    let until = std::time::Instant::now() + within;
    let one = other_user_within(sandboxes_root, clone, None, within)?;
    let one = one.filter(|user| !user.unreadable).map(|user| user.sandbox);
    let left = until.saturating_duration_since(std::time::Instant::now());
    match other_user_within(sandboxes_root, clone, one.as_deref(), left)? {
        Some(with) => Err(Shared { with }.kept()),
        None => Ok(one),
    }
}

/// Whose end removes a clone.
#[derive(Debug, Clone, Copy)]
pub enum Own<'a> {
    /// The clone's sandbox is gone.
    Nobody,
    /// This sandbox's, which is down, and which anybody may start again.
    Sandbox(&'a str),
    /// That of the sandbox whose start the caller holds and gives up. The caller's
    /// own claim does not count as a start.
    Claimed(&'a StartClaim),
}

/// Run `save`, which saves the work in `clone` and removes the clone, unless a
/// sandbox under `sandboxes_root` works in it: another one than `own`, running or
/// not, or `own` itself as soon as it was started again. Every removal of a clone
/// goes through here.
///
/// That is asked before the save, before the clone is moved away, as a save takes
/// minutes when there is much to save, and once more when it is. The last one
/// decides: a start makes itself visible first (its claim, its records) and looks
/// for the clone then ([`super::check_restart_mounts`], at each spawn). So either
/// it is seen here, and the clone gets its name back, or it finds no clone and is
/// refused.
///
/// Who came and went during the save, a fork that was removed again, leaves no
/// trace but in the clone: when something in it changed since the save began, it
/// gets its name back and is saved again.
///
/// `Err`: the clone stays, and why; also when `own` runs again. It names the place
/// of a clone that could not get its name back.
pub fn end_clone(
    sandboxes_root: &std::path::Path,
    own: Own<'_>,
    clone: &std::path::Path,
    mut save: impl FnMut() -> Result<Vec<String>, String>,
) -> Result<CloneEnd, String> {
    use crate::clone_ops::{other_user_within, Ended, RECORDS_WAIT};
    use sandbox::project::Moment;
    // Whether its sandboxes run there can't be told from here.
    if let Some(why) = sandbox::project::in_other_home(clone) {
        return Err(why);
    }
    let (me, ended) = match own {
        Own::Nobody => (None, None),
        Own::Sandbox(name) => {
            let dir = nanosb_protocol::dir_of(sandboxes_root, name);
            (Some(name.to_string()), Some(Ended::new(dir, false)))
        }
        Own::Claimed(claim) => {
            let name = claim.dir().file_name().unwrap_or_default();
            let ended = Ended::new(claim.dir().to_path_buf(), true);
            (Some(name.to_string_lossy().into_owned()), Some(ended))
        }
    };
    // An earlier end may have left it aside.
    sandbox::project::restore_clone(clone)?;
    if let Some(why) = ended.as_ref().and_then(|own| own.in_use(RECORDS_WAIT)) {
        return Err(format!("{why}, so its clone stays"));
    }
    if let Some(shared) = shared_with(sandboxes_root, me.as_deref(), clone)? {
        return Ok(CloneEnd::Shared(shared));
    }
    let ended = std::rc::Rc::new(ended);
    // How often it is saved again: whoever still writes there does not hold up an
    // end for ever.
    let mut more = 2;
    loop {
        let late = std::rc::Rc::new(std::cell::RefCell::new(None));
        let changed = std::rc::Rc::new(std::cell::Cell::new(false));
        let before = nanosb_platform::changes::stamp(clone, ASIDE_LONGER);
        let keep = {
            let (root, whole) = (sandboxes_root.to_path_buf(), clone.to_path_buf());
            let (late, changed) = (late.clone(), changed.clone());
            let (ended, me) = (ended.clone(), me.clone());
            move |at| {
                #[cfg(test)]
                tests::at(at);
                let within = match at {
                    Moment::Before => RECORDS_WAIT,
                    Moment::Moved => std::time::Duration::ZERO,
                };
                if let Some(why) = (*ended).as_ref().and_then(|own| own.in_use(within)) {
                    return Some(why);
                }
                if let Some(why) = sandbox::project::being_imported(&whole) {
                    return Some(why);
                }
                match other_user_within(&root, &whole, me.as_deref(), within) {
                    Ok(None) if at == Moment::Moved => {
                        let aside = sandbox::project::aside_of(&whole)?;
                        let name = |p: &std::path::Path| p.as_os_str().len();
                        let longer = ASIDE_LONGER.saturating_sub(name(&aside) - name(&whole));
                        changed.set(nanosb_platform::changes::stamp(&aside, longer) != before);
                        changed.get().then(|| {
                            "something in it changed while it was saved, again and again"
                                .to_string()
                        })
                    }
                    Ok(None) => None,
                    Ok(Some(with)) => {
                        let why = with.why();
                        late.replace(Some(with));
                        Some(why)
                    }
                    Err(why) => Some(why),
                }
            }
        };
        let saved = sandbox::project::removing_unless(keep, &mut save);
        let is_back = sandbox::project::aside_of(clone).is_none();
        if changed.get() && is_back && more > 0 {
            more -= 1;
            continue;
        }
        return match late.take() {
            Some(with) if is_back => Ok(CloneEnd::Shared(Shared { with })),
            _ => saved.map(CloneEnd::Saved),
        };
    }
}

/// By how much the path of a clone can be longer while it is aside.
const ASIDE_LONGER: usize = 64;

/// A start that `starting` holds came to nothing, and nothing of it runs: save and
/// remove the clone `pm` that was made for it. `Err`: the clone stays, and why.
pub fn undo_clone(starting: &StartClaim, pm: &mut sandbox::ProjectMount) -> Result<(), String> {
    let Some(clone) = pm.worktree_base.clone() else {
        return Ok(());
    };
    let root = starting.dir().parent().unwrap_or(starting.dir());
    match end_clone(root, Own::Claimed(starting), &clone, || {
        pm.teardown_with_notes()
    })? {
        CloneEnd::Shared(shared) => Err(shared.with.why()),
        CloneEnd::Saved(notes) => {
            for note in notes {
                eprintln!("nanosb-host: {note}");
            }
            Ok(())
        }
    }
}

/// Save the work of the stopped sandbox in `sandbox_dir` from its clone `pm` to
/// the project and remove the clone: the end of every Kill, in the desktop and
/// the TUI. Returns what the user should be told
/// ([`sandbox::ProjectMount::teardown_with_notes`]).
///
/// Refused, with the clone left as it is, while work the project lacks is on the
/// sandbox's own disk ([`crate::deploy::unsaved_work`]): "saved" would be wrong.
/// Nor is it touched while another sandbox, a fork, works in it
/// ([`CloneEnd::Shared`]), nor when the sandbox itself was started again. `claim`:
/// the caller holds its start.
pub fn save_and_remove_clone(
    sandbox_dir: &std::path::Path,
    claim: Option<&StartClaim>,
    pm: &mut sandbox::ProjectMount,
) -> Result<CloneEnd, String> {
    save_and_remove_clone_on(sandbox_dir, claim, pm, cfg!(windows))
}

fn save_and_remove_clone_on(
    sandbox_dir: &std::path::Path,
    claim: Option<&StartClaim>,
    pm: &mut sandbox::ProjectMount,
    windows: bool,
) -> Result<CloneEnd, String> {
    if let Some(why) = crate::deploy::unsaved_work_on(sandbox_dir, windows) {
        return Err(why);
    }
    let own_disk = || {
        let at = crate::deploy::saved_work_on(sandbox_dir, windows);
        // (An earlier version ended no program before its save.)
        let rest = match crate::deploy::ended_programs_first(sandbox_dir) {
            true => "any files git ignores",
            false => "the files git ignores and anything written after the save",
        };
        at.map(|at| format!("the work on the sandbox's own disk was saved as {at}. That disk stays, with {rest}, until `nanosb rm --discard-unsaved`"))
    };
    let (Some(clone), Some(root), Some(me)) = (
        pm.worktree_base.clone(),
        sandbox_dir.parent(),
        sandbox_dir.file_name(),
    ) else {
        return Ok(CloneEnd::Saved(pm.teardown_with_notes()?));
    };
    let me = me.to_string_lossy();
    let own = claim.map_or(Own::Sandbox(&me), Own::Claimed);
    let end = end_clone(root, own, &clone, || pm.teardown_with_notes())?;
    Ok(match end {
        CloneEnd::Saved(mut notes) => {
            notes.extend(own_disk());
            CloneEnd::Saved(notes)
        }
        shared => shared,
    })
}

/// Before a create over the folder of an earlier sandbox of that name, whose
/// disk stays: refused while its workspace is on that disk, saved or not
/// ([`crate::deploy::kept_work`]). The new sandbox works in the host's clone, and
/// nothing would ask about the disk any more.
pub fn refuse_unsaved_disk(sandbox_dir: &std::path::Path) -> anyhow::Result<()> {
    refuse_unsaved_disk_on(sandbox_dir, cfg!(windows))
}

fn refuse_unsaved_disk_on(sandbox_dir: &std::path::Path, windows: bool) -> anyhow::Result<()> {
    let Some(why) = crate::deploy::asked_work_on(sandbox_dir, windows) else {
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
    use sandbox::project::Moment;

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

        let why = save_and_remove_clone_on(&dir, None, &mut pm, true).unwrap_err();
        assert!(why.contains("not all in the project"), "{why}");
        assert!(clone.exists() && pm.worktree_base.is_some());
        let why = refuse_unsaved_disk_on(&dir, true).unwrap_err().to_string();
        assert!(why.contains("`nanosb stop old-one`"), "{why}");
        // Elsewhere the host has all of it.
        refuse_unsaved_disk_on(&dir, false).unwrap();

        let head = crate::deploy::tests::saved_project(src.path());
        let short = head[..12].to_string();
        let saved = (head, "refs/nanosb/a1b2c3d4".into());
        let (head, to): &(String, String) = &saved;
        crate::deploy::record_saved(&dir, "t1", head, to, ".env", &[]).unwrap();
        // Saved, and still not made again over a disk nobody would ask about.
        let why = refuse_unsaved_disk_on(&dir, true).unwrap_err().to_string();
        assert!(
            why.contains("`nanosb rm --discard-unsaved old-one`"),
            "{why}"
        );
        // The clone goes; the disk stays, and that is said.
        assert_eq!(
            save_and_remove_clone_on(&dir, None, &mut pm, true).unwrap(),
            CloneEnd::Saved(vec![
                format!("the work on the sandbox's own disk was saved as refs/nanosb/a1b2c3d4 (commit {short}). That disk stays, with any files git ignores, until `nanosb rm --discard-unsaved`")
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
            })
        };
        let end = save_and_remove_clone(&root.join("one"), None, &mut pm).unwrap();
        assert_eq!(end, shared(false));
        assert!(clone.join("work").exists() && pm.worktree_base.is_some());

        // Started while the work was being saved.
        std::fs::remove_file(root.join("fork/deploy.json")).unwrap();
        let end = end_clone(&root, Own::Sandbox("one"), &clone, || {
            std::fs::write(root.join("fork/deploy.json"), &config).unwrap();
            pm.teardown_with_notes()
        });
        let Ok(CloneEnd::Shared(end)) = end else {
            panic!("{end:?}");
        };
        assert_eq!(end.with.sandbox, "fork");
        assert!(clone.join("work").exists() && pm.worktree_base.is_some());

        // Its record can't be read; the sandboxes can't be listed.
        std::fs::write(root.join("fork/deploy.json"), "{").unwrap();
        let end = save_and_remove_clone(&root.join("one"), None, &mut pm);
        assert_eq!(end, Ok(shared(true)));
        let no_folder = root.join("one/deploy.json");
        let why = end_clone(&no_folder, Own::Nobody, &clone, || Ok(Vec::new())).unwrap_err();
        assert!(why.contains("could not be listed"), "{why}");
        assert!(clone.exists());

        std::fs::remove_dir_all(root.join("fork")).unwrap();
        let end = save_and_remove_clone(&root.join("one"), None, &mut pm).unwrap();
        assert_eq!(end, CloneEnd::Saved(Vec::new()));
        assert!(!clone.exists());
    }

    type Does = Box<dyn Fn(Moment)>;

    thread_local! {
        /// What another program does at the very moment of a question.
        static AT: std::cell::RefCell<Option<Does>> =
            const { std::cell::RefCell::new(None) };
    }

    pub(super) fn at(moment: Moment) {
        AT.with_borrow(|does| {
            if let Some(does) = does {
                does(moment)
            }
        });
    }

    fn doing<T>(does: impl Fn(Moment) + 'static, end: impl FnOnce() -> T) -> T {
        AT.set(Some(Box::new(does)));
        let ended = end();
        AT.set(None);
        ended
    }

    /// A fork, or the sandbox itself, that was started after the question before the
    /// clone is moved away, which can wait for seconds: the question after it finds
    /// that one, and the clone is back under its name, for a sandbox named by
    /// another way to its folder too. A start that comes later finds no clone.
    #[test]
    fn a_start_right_before_the_clone_goes_is_seen() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let tmp = tempfile::tempdir().unwrap();
        let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
        let clones = tmp.path().join("clones");
        let auto = sandbox::BranchStrategy::Auto;
        let clone = pm.setup_in(&clones, "moment01", &auto).unwrap();
        let root = tmp.path().join("sandboxes");
        let (one, fork) = (root.join("one"), root.join("fork"));
        std::fs::create_dir_all(&one).unwrap();
        #[cfg_attr(windows, allow(unused_mut))]
        let mut named = vec![clone.clone()];
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&clones, tmp.path().join("link")).unwrap();
            named.push(tmp.path().join("link/moment01"));
        }
        for path in named {
            let config = serde_json::json!({"mounts": [{"host_path": path}]}).to_string();
            let (made, there) = (fork.clone(), clone.clone());
            let does = move |at| {
                assert_eq!(there.exists(), at == Moment::Before);
                if at == Moment::Moved {
                    std::fs::create_dir_all(&made).unwrap();
                    std::fs::write(made.join("config.json"), &config).unwrap();
                }
            };
            let end = doing(does, || save_and_remove_clone(&one, None, &mut pm));
            let Ok(CloneEnd::Shared(shared)) = end else {
                panic!("{path:?}: {end:?}");
            };
            assert_eq!(shared.with.sandbox, "fork");
            assert!(clone.join(".git").exists() && pm.worktree_base.is_some());
            std::fs::remove_dir_all(&fork).unwrap();
        }

        // One whose records are not there yet: nobody waits for them now.
        let claim = std::sync::Arc::new(std::sync::Mutex::new(None));
        for (name, says) in [("fork", "still being made"), ("one", "is being started")] {
            let (held, dir) = (claim.clone(), root.join(name));
            let does = move |at| {
                if at == Moment::Moved {
                    *held.lock().unwrap() = Some(crate::starting::claim(&dir).unwrap());
                }
            };
            let began = std::time::Instant::now();
            let why = doing(does, || save_and_remove_clone(&one, None, &mut pm)).unwrap_err();
            assert!(why.contains(says), "{why}");
            assert!(began.elapsed() < crate::clone_ops::RECORDS_WAIT);
            assert!(clone.join(".git").exists());
            claim.lock().unwrap().take();
            assert!(crate::starting::tests::given_up(&root.join(name)));
        }

        // It can't be moved back: that is an error that says where it is, and the
        // next end finds it.
        std::fs::create_dir_all(&one).unwrap();
        let config = serde_json::json!({"mounts": [{"host_path": clone}]}).to_string();
        let (made, place) = (fork.clone(), clone.clone());
        let does = move |at| {
            if at == Moment::Moved {
                std::fs::create_dir_all(&made).unwrap();
                std::fs::write(made.join("config.json"), &config).unwrap();
                std::fs::create_dir(&place).unwrap();
                std::fs::write(place.join("x"), "in its place").unwrap();
            }
        };
        let end = doing(does, || save_and_remove_clone(&one, None, &mut pm));
        std::fs::remove_dir_all(&clone).unwrap();
        let (_, aside) = sandbox::project::moved_aside(&clone).unwrap();
        let why = end.unwrap_err();
        assert!(why.contains(&aside.display().to_string()), "{why}");
        std::fs::remove_dir_all(&fork).unwrap();
        let end = save_and_remove_clone(&one, None, &mut pm);
        assert_eq!(end, Ok(CloneEnd::Saved(Vec::new())));
        assert!(!clone.exists() && !aside.exists());
    }

    /// What a sandbox's folder says of its last run; one that runs has this
    /// process as its supervisor.
    fn state(dir: &std::path::Path, state: &str, run: &str) {
        let pid = (state != "stopped").then(std::process::id);
        let json = serde_json::json!({
            "sandbox_name": "one", "state": state, "pid": null, "exit_code": null,
            "started_at": run, "config_hash": "h", "supervisor_pid": pid,
        });
        std::fs::write(dir.join("s.tmp"), json.to_string()).unwrap();
        std::fs::rename(dir.join("s.tmp"), dir.join("state.json")).unwrap();
    }

    /// The sandbox whose clone is being removed is started by somebody else while
    /// its work is saved (`nanosb cleanup` beside `nanosb restart`): its agent works
    /// in the clone again, or did, so the clone stays.
    #[test]
    fn a_clone_whose_own_sandbox_is_started_again_stays() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let tmp = tempfile::tempdir().unwrap();
        let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
        let clones = tmp.path().join("clones");
        let auto = sandbox::BranchStrategy::Auto;
        let clone = pm.setup_in(&clones, "again001", &auto).unwrap();
        let root = tmp.path().join("sandboxes");
        let one = root.join("one");
        std::fs::create_dir_all(&one).unwrap();
        let config = serde_json::json!({"mounts": [{"host_path": clone}]}).to_string();
        for file in ["config.json", "deploy.json"] {
            std::fs::write(one.join(file), &config).unwrap();
        }
        state(&one, "stopped", "t1");

        let claim = std::cell::RefCell::new(None);
        type Starts<'a> = (&'a str, &'a dyn Fn());
        let ways: [Starts; 4] = [
            ("runs", &|| state(&one, "running", "t2")),
            ("is being started", &|| {
                claim.replace(Some(crate::starting::claim(&one).unwrap()));
            }),
            // It ran, and wrote after the save.
            ("was started again", &|| state(&one, "stopped", "t2")),
            // Whether it ran before it was removed nobody knows.
            ("was removed", &|| {
                std::fs::remove_file(one.join("state.json")).unwrap()
            }),
        ];
        for (says, starts) in ways {
            let end = end_clone(&root, Own::Sandbox("one"), &clone, || {
                starts();
                pm.teardown_with_notes()
            });
            let why = end.expect_err(says);
            assert!(why.contains("'one'") && why.contains(says), "{why}");
            assert!(clone.exists() && pm.worktree_base.is_some(), "{says}");
            claim.take();
            assert!(crate::starting::tests::given_up(&one));
            state(&one, "stopped", "t1");
        }
        // Before the save: nothing is saved then.
        state(&one, "running", "t2");
        let why = end_clone(&root, Own::Sandbox("one"), &clone, || {
            unreachable!("it runs")
        });
        assert!(why.unwrap_err().contains("its clone stays"));
        state(&one, "stopped", "t2");

        // The caller's own claim keeps others out, and does not count.
        let claim = crate::starting::claim(&one).unwrap();
        let end = save_and_remove_clone(&one, Some(&claim), &mut pm);
        assert_eq!(end, Ok(CloneEnd::Saved(Vec::new())));
        assert!(!clone.exists());
    }

    /// A start of a sandbox whose records are those of its last run, in another clone,
    /// and which has not said yet that it works in this one: either it says so before
    /// the last question, and the clone stays, or it finds no clone and is refused.
    #[test]
    fn a_start_with_old_records_never_loses_its_clone() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        for says_in_time in [true, false] {
            let tmp = tempfile::tempdir().unwrap();
            let clones = tmp.path().join(".nanosandbox/clones/abcd");
            let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
            let auto = sandbox::BranchStrategy::Auto;
            let clone = pm.setup_in(&clones, "start001", &auto).unwrap();
            let root = tmp.path().join("sandboxes");
            let web = root.join("web");
            let records = |clone: &std::path::Path| {
                let mounts = serde_json::json!([{
                    "tag": "ws", "host_path": clone, "target": "/w", "readonly": false,
                }]);
                let deploy = serde_json::json!({
                    "config_json": "{}", "extra_mounts_json": mounts.to_string(),
                });
                std::fs::write(web.join("config.json"), "{}").unwrap();
                std::fs::write(web.join("deploy.json"), deploy.to_string()).unwrap();
            };
            let claim = std::rc::Rc::new(crate::starting::claim(&web).unwrap());
            records(&clones.join("other001"));
            let (starts, there) = (claim.clone(), clone.clone());
            let does = move |at| {
                if says_in_time && at == Moment::Moved {
                    starts.works_in(&there);
                }
            };
            let end = doing(does, || {
                end_clone(&root, Own::Nobody, &clone, || pm.teardown_with_notes())
            });
            let stays = matches!(end, Ok(CloneEnd::Shared(_)));
            assert_eq!(
                (stays, clone.exists()),
                (says_in_time, says_in_time),
                "{end:?}"
            );
            // As each spawn does it: the records, then the look.
            claim.works_in(&clone);
            records(&clone);
            let there = super::super::spawn::clone_is_there(&web, std::time::Duration::ZERO);
            assert_eq!(there.is_ok(), says_in_time, "{there:?}");
        }
    }

    /// A fork that was made, ran and was removed while the clone was saved leaves
    /// nothing but what it wrote: that is saved too. Nothing is saved twice for
    /// nothing, and one who writes all the time does not hold up the end.
    #[test]
    fn work_that_was_written_during_the_save_is_saved_too() {
        let src = tempfile::tempdir().unwrap();
        repo(src.path());
        let git = |args: &[&str]| {
            let mut git = std::process::Command::new("git");
            let out = git.current_dir(src.path()).args(args).output().unwrap();
            String::from_utf8_lossy(&out.stdout).trim().to_string()
        };
        for (id, writes, saves) in [("late0001", 0, 1), ("late0002", 1, 2), ("late0003", 9, 3)] {
            let tmp = tempfile::tempdir().unwrap();
            let mut pm = sandbox::ProjectMount::detect(src.path()).unwrap();
            let clones = tmp.path().join("clones");
            let auto = sandbox::BranchStrategy::Auto;
            let clone = pm.setup_in(&clones, id, &auto).unwrap();
            std::fs::write(clone.join("work"), "w").unwrap();
            let (written, there) = (std::cell::Cell::new(0), clone.clone());
            let does = move |at| {
                if at == Moment::Before && written.get() < writes {
                    written.set(written.get() + 1);
                    std::fs::write(there.join(format!("late{}", written.get())), "x").unwrap();
                }
            };
            let mut saved = 0;
            let root = tmp.path().join("sandboxes");
            let end = doing(does, || {
                end_clone(&root, Own::Nobody, &clone, || {
                    saved += 1;
                    pm.teardown_with_notes()
                })
            });
            assert_eq!(saved, saves, "{id}: {end:?}");
            assert_eq!(end.is_ok(), writes < 9, "{end:?}");
            assert_eq!(clone.exists(), end.is_err(), "{end:?}");
            let name = format!("refs/nanosb/{id}");
            let files = git(&["ls-tree", "--name-only", &name]);
            assert!(files.contains("work"), "{files}");
            assert_eq!(files.contains("late1"), writes > 0, "{files}");
            if let Err(why) = end {
                assert!(why.contains("changed while it was saved"), "{why}");
            }
        }
    }

    /// A project of two repositories, whose fork comes once the first one is
    /// saved: it finds both, as a clone goes as a whole or not at all.
    #[test]
    fn a_clone_of_several_repositories_goes_as_a_whole() {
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
        let saved = || {
            let shows = std::process::Command::new("git")
                .args(["show", "refs/nanosb/parts001:work"])
                .current_dir(src.join("repo-a"))
                .output();
            shows.unwrap().stdout == b"w"
        };
        let end = std::thread::scope(|s| {
            s.spawn(|| {
                while !saved() {
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
                let config = serde_json::json!({"mounts": [{"host_path": clone}]});
                std::fs::create_dir_all(root.join("fork")).unwrap();
                std::fs::write(root.join("fork/config.json"), config.to_string()).unwrap();
            });
            end_clone(&root, Own::Sandbox("one"), &clone, || {
                pm.teardown_with_notes()
            })
        });
        assert!(matches!(end, Ok(CloneEnd::Shared(_))), "{end:?}");
        for name in ["repo-a", "repo-b"] {
            assert!(clone.join(name).join("work").exists(), "{name}");
        }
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
        assert_eq!(
            ws.guest_path,
            sandbox::deploy::project_mount_point(src.path())
        );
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
        assert_eq!(ws.guest_path, sandbox::deploy::project_mount_point(src));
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
            &[],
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
            &[],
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
