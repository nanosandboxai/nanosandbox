//! Orphan-clone reconcile: the one destructive path that runs unprompted at
//! launch. It removes a project clone (after committing the agent's work and
//! fetching it back to the source repo), so it acts **only on positive
//! evidence that the clone's sandbox is gone**. Absence of evidence is never
//! enough: a clone it cannot attribute is left alone and listed in the
//! notice (`nanosb cleanup` is the manual fallback).
//!
//! A sandbox counts as gone **only** when its directory
//! `<sandboxes_root>/<name>` does not exist (`symlink_metadata` is
//! `NotFound`). A runtime `NotFound` alone is not enough: a directory with a
//! config but no readable `state.json` (a create in progress, a supervisor
//! not yet writing state, a redeploy, an admission rejection) also answers
//! `NotFound`.
//!
//! A clone is torn down only when one of these holds:
//!
//! 1. **Dropped pane** ([`teardown_dropped`]): a persisted pane whose sandbox
//!    the runtime answered `NotFound` for during restore **and** whose
//!    sandbox directory is gone. The saved `project_clone` plus the sandbox
//!    name is the evidence.
//! 2. **Proven-missing owner** ([`reconcile_orphans`]): at least one sandbox
//!    directory under `$NANOSB_HOME/sandboxes` names the clone in its saved
//!    config, **every** such sandbox is `NotFound` per the runtime **and** its
//!    directory has since disappeared, and every input was read without
//!    error. An owner the runtime calls `NotFound` whose directory still
//!    exists makes the clone unattributed (listed, not torn down).
//!
//! In all cases it also skips clones that a current pane or a saved TUI
//! session references (a TUI session file it cannot read or parse blocks the
//! teardown: fail closed), clones younger than the minimum age (or whose age
//! cannot be read: an agent may still be being created), owners the runtime
//! cannot answer for, and multi-repo clones whose branches cannot all be read
//! (teardown would delete the unfetched work).

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

#[cfg(test)]
use sandbox::ProjectLayout;
use sandbox::ProjectMount;

use crate::persist::{Liveness, PersistedClone, SandboxProbe};

/// Inputs to [`reconcile_orphans`].
pub struct ReconcileCtx<'a> {
    /// Projects the desktop knows (persisted panes, `recent.json`).
    pub projects: &'a [PathBuf],
    /// Clone dirs a current pane references (or that were already handled);
    /// never touched.
    pub referenced: &'a HashSet<PathBuf>,
    /// `$NANOSB_HOME/sandboxes`: each sandbox's `config.json` names the clone
    /// it mounts.
    pub sandboxes_root: &'a Path,
    /// A clone younger than this may belong to an agent still being created.
    pub min_age: Duration,
    /// Clone paths the saved TUI sessions of a project reference.
    pub sessions: SessionClones<'a>,
}

/// Clone paths referenced by a project's saved TUI sessions. An `Err` (a
/// session that cannot be read or parsed) blocks teardown for that project.
pub type SessionClones<'a> = &'a dyn Fn(&Path) -> Result<Vec<PathBuf>, String>;

/// [`SessionClones`] over the real TUI session store.
pub fn tui_session_clones(project: &Path) -> Result<Vec<PathBuf>, String> {
    Ok(sandbox::Session::try_list(project)?
        .into_iter()
        .flat_map(|s| s.panels.into_iter())
        .filter_map(|p| p.clone_path)
        .collect())
}

/// A pane dropped during restore: the sandbox the runtime answered
/// `NotFound` for, and the pane's saved clone.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DroppedClone {
    pub sandbox: String,
    pub clone: PersistedClone,
}

/// Whether `<sandboxes_root>/<name>` is proven absent. Anything else (it
/// exists, it cannot be stat'ed, the name is not a plain directory name)
/// means "may still exist".
pub fn sandbox_dir_gone(sandboxes_root: &Path, name: &str) -> bool {
    let plain = !name.is_empty()
        && name != "."
        && name != ".."
        && !name.contains('/')
        && !name.contains('\0');
    plain
        && matches!(
            std::fs::symlink_metadata(nanosb_protocol::dir_of(sandboxes_root, name)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound
        )
}

/// Whether any of `sessions` (clone paths) lies under `clone`.
fn session_references(sessions: &[PathBuf], clone: &Path) -> bool {
    sessions
        .iter()
        .any(|s| sandbox::project::is_within(s, clone))
}

/// What a reconcile did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Clones torn down (work committed and fetched back first).
    pub torn_down: Vec<PathBuf>,
    /// Orphans that could not be torn down, and why (left in place).
    pub failed: Vec<(PathBuf, String)>,
    /// Clones with no sandbox attributable to them: left alone.
    pub unattributed: Vec<PathBuf>,
    /// Set when the sandbox configs could not all be read: nothing was
    /// attributed, so nothing was torn down on that evidence.
    pub unreadable: Option<String>,
    /// Teardown notes: work the agents had left on another branch or a
    /// detached HEAD, saved under a `-moved-` ref.
    pub saved_elsewhere: Vec<String>,
}

impl ReconcileReport {
    /// The startup notice, or `None` when there was nothing to say.
    pub fn notice(&self) -> Option<String> {
        let mut lines = Vec::new();
        if !self.torn_down.is_empty() {
            lines.push(format!(
                "Cleaned up {} leftover project clone{} from agents that no longer exist (their work was committed and fetched back to the project):",
                self.torn_down.len(),
                if self.torn_down.len() == 1 { "" } else { "s" },
            ));
            lines.extend(self.torn_down.iter().map(|c| format!("  {}", c.display())));
        }
        if !self.failed.is_empty() {
            lines.push("Could not clean up (left in place; try `nanosb cleanup`):".to_string());
            lines.extend(
                self.failed
                    .iter()
                    .map(|(c, why)| format!("  {}: {why}", c.display())),
            );
        }
        if !self.unattributed.is_empty() {
            lines.push(
                "Found project clones with no known agent; left in place (use `nanosb cleanup` to remove them):"
                    .to_string(),
            );
            lines.extend(
                self.unattributed
                    .iter()
                    .map(|c| format!("  {}", c.display())),
            );
        }
        if !self.saved_elsewhere.is_empty() {
            lines.push("Work the agents had left on another branch was saved too:".to_string());
            lines.extend(self.saved_elsewhere.iter().map(|n| format!("  {n}")));
        }
        if let Some(why) = &self.unreadable {
            lines.push(format!("Skipped the leftover-clone check: {why}"));
        }
        (!lines.is_empty()).then(|| lines.join("\n"))
    }

    /// Fold `other` into this report.
    pub fn merge(&mut self, other: ReconcileReport) {
        self.torn_down.extend(other.torn_down);
        self.failed.extend(other.failed);
        self.unattributed.extend(other.unattributed);
        self.saved_elsewhere.extend(other.saved_elsewhere);
        self.unreadable = self.unreadable.take().or(other.unreadable);
    }
}

/// Save and remove the leftover clone `clone` of the project `source`, no
/// pane records: on its sandbox's `branch` (`nanosb.branch` label) when
/// known, never a ref named after the clone's HEAD (the agent controls it),
/// see [`sandbox::project::save_leftover_clone`].
pub(crate) fn save_leftover(
    source: &Path,
    clone: &Path,
    branch: Option<&str>,
) -> Result<Vec<String>, String> {
    sandbox::project::save_leftover_clone(&ProjectMount::detect(source)?, clone, branch)
}

/// The branch a clone is on.
#[cfg(test)]
fn clone_branch(clone: &Path) -> Result<String, String> {
    sandbox::project::clone_branch(clone)
        .ok_or_else(|| format!("cannot read the branch of {}", clone.display()))
}

/// A mount that can tear down the clone at `clone` of the project `source`.
/// Every branch must be readable: `teardown` skips a repo with no branch but
/// still removes the clone directory, which would delete unfetched work.
#[cfg(test)]
pub(crate) fn mount_for_clone(source: &Path, clone: &Path) -> Result<ProjectMount, String> {
    let mut mount = ProjectMount::detect(source)?;
    mount.worktree_base = Some(clone.to_path_buf());
    match &mount.layout {
        ProjectLayout::SingleRepo { repo_path, .. } => {
            mount.created_branches = vec![(repo_path.clone(), clone_branch(clone)?)];
        }
        ProjectLayout::MultiRepo { repos, .. } => {
            mount.created_branches = repos
                .iter()
                .map(|r| {
                    clone_branch(&clone.join(&r.relative_path))
                        .map(|branch| (r.absolute_path.clone(), branch))
                })
                .collect::<Result<_, _>>()?;
        }
        ProjectLayout::NoGit => {
            return Err(
                "the project is not a git repository, so the work cannot be fetched back".into(),
            )
        }
    }
    Ok(mount)
}

/// `path` as it is written inside a JSON string: on Windows its `\`
/// doubled (`C:\\x`), as in a saved `config.json`; elsewhere as is.
pub(crate) fn json_form(path: &Path) -> String {
    let s = path.to_string_lossy();
    if !cfg!(windows) {
        return s.into_owned();
    }
    serde_json::to_string(&s)
        .ok()
        .and_then(|q| q.get(1..q.len() - 1).map(str::to_string))
        .unwrap_or_else(|| s.into_owned())
}

/// Whether the saved config `text` names `path`
/// ([`nanosb_host::clone_ops::config_names`]). One that can't be read names it
/// when it has it anywhere, as is or (Windows) in its JSON form.
pub(crate) fn mentions(text: &str, path: &Path) -> bool {
    nanosb_host::clone_ops::config_names(text, path).unwrap_or_else(|| {
        text.contains(path.to_string_lossy().as_ref())
            || (cfg!(windows) && text.contains(&json_form(path)))
    })
}

/// Sandboxes (by directory name) whose saved config mentions `clone`.
fn owners_of(clone: &Path, configs: &[(String, String)]) -> Vec<String> {
    configs
        .iter()
        .filter(|(_, text)| mentions(text, clone))
        .map(|(name, _)| name.clone())
        .collect()
}

/// `(sandbox, config text)` for every sandbox directory. Any read error
/// fails the whole scan (a half-read root would hide live owners); a missing
/// root or config is simply "none".
fn sandbox_configs(root: &Path) -> Result<Vec<(String, String)>, String> {
    let entries = match std::fs::read_dir(root) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(format!("cannot read {}: {e}", root.display())),
    };
    let mut out = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|e| format!("cannot read {}: {e}", root.display()))?;
        let name = entry
            .file_name()
            .into_string()
            .map_err(|n| format!("non-UTF-8 sandbox directory {n:?}"))?;
        out.push((name, sandbox_config_text(&entry.path())?));
    }
    Ok(out)
}

/// A sandbox directory's saved `config.json` + `deploy.json` text (a
/// missing file is empty; any other read error fails).
pub(crate) fn sandbox_config_text(dir: &Path) -> Result<String, String> {
    let mut text = String::new();
    for file in ["config.json", "deploy.json"] {
        let path = dir.join(file);
        match std::fs::read_to_string(&path) {
            Ok(t) => text.push_str(&t),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
        }
    }
    Ok(text)
}

/// Age of `path`; `None` when it cannot be read (callers must then skip).
fn age_of(path: &Path) -> Option<Duration> {
    let meta = std::fs::metadata(path).ok()?;
    let t = meta.created().or_else(|_| meta.modified()).ok()?;
    t.elapsed().ok()
}

/// Tear down the clones of panes dropped during restore because the runtime
/// said their sandbox does not exist (evidence 1). Torn down only when the
/// sandbox directory is gone too; otherwise the clone is listed as
/// unattributed. A clone a current pane or a saved TUI session still
/// references, or that is already gone, is skipped; unreadable TUI sessions
/// leave it in place (`failed`).
pub fn teardown_dropped(
    dropped: &[DroppedClone],
    referenced: &HashSet<PathBuf>,
    sandboxes_root: &Path,
    sessions: SessionClones<'_>,
) -> ReconcileReport {
    let mut report = ReconcileReport::default();
    for DroppedClone {
        sandbox,
        clone: saved,
    } in dropped
    {
        let Some(clone) = saved.worktree_base.clone() else {
            continue;
        };
        if referenced.contains(&clone) || !clone.exists() || sandbox::project::is_kept_clone(&clone)
        {
            continue;
        }
        let mut projects = vec![saved.source_path.clone()];
        if let Ok(canonical) = saved
            .source_path
            .canonicalize()
            .map(|c| nanosb_platform::path::simplify(&c))
        {
            if canonical != saved.source_path {
                projects.push(canonical);
            }
        }
        let mut in_session = false;
        let mut unreadable = None;
        for project in &projects {
            match sessions(project) {
                Ok(paths) => in_session |= session_references(&paths, &clone),
                Err(why) => unreadable = Some(why),
            }
        }
        if let Some(why) = unreadable {
            report
                .failed
                .push((clone, format!("cannot read the saved TUI sessions: {why}")));
            continue;
        }
        if in_session {
            continue;
        }
        if !sandbox_dir_gone(sandboxes_root, sandbox) {
            report.unattributed.push(clone);
            continue;
        }
        let end = nanosb_host::agent::end_clone(
            sandboxes_root,
            nanosb_host::agent::Own::Sandbox(sandbox),
            &clone,
            || saved.to_mount().teardown_with_notes(),
        );
        match end {
            // A fork of it works there.
            Ok(nanosb_host::agent::CloneEnd::Shared(_)) => report.unattributed.push(clone),
            Ok(nanosb_host::agent::CloneEnd::Saved(notes)) => {
                report.torn_down.push(clone);
                report.saved_elsewhere.extend(notes);
            }
            Err(why) => report.failed.push((clone, why)),
        }
    }
    report
}

/// Tear down clones of the known `projects` whose owning sandboxes are all
/// proven gone (evidence 2); list the rest that nothing accounts for.
pub fn reconcile_orphans(
    ctx: &ReconcileCtx<'_>,
    probe: &dyn SandboxProbe,
    clones_dir: &dyn Fn(&Path) -> PathBuf,
) -> ReconcileReport {
    let mut report = ReconcileReport::default();
    let configs = match sandbox_configs(ctx.sandboxes_root) {
        Ok(c) => c,
        Err(why) => {
            eprintln!("nanosb-desktop: reconcile skipped: {why}");
            report.unreadable = Some(why);
            return report;
        }
    };
    let mut seen_projects = HashSet::new();
    for project in ctx.projects {
        // Without Windows' `\\?\` prefix: git takes the path as an argument.
        let Ok(source) = project
            .canonicalize()
            .map(|c| nanosb_platform::path::simplify(&c))
        else {
            continue; // moved or deleted: nothing to fetch back into
        };
        if !seen_projects.insert(source.clone()) {
            continue;
        }
        for stays in sandbox::project::sweep_removed(&clones_dir(&source)) {
            eprintln!("nanosb-desktop: not moved back: {stays}");
        }
        let Ok(clones) = sandbox::project::clones_in(&clones_dir(&source)) else {
            continue;
        };
        let sessions = match (ctx.sessions)(&source) {
            Ok(s) => s,
            Err(why) => {
                // Fail closed: an unreadable session may reference a clone.
                eprintln!(
                    "nanosb-desktop: reconcile skipped {}: {why}",
                    source.display()
                );
                report.unreadable = report.unreadable.take().or(Some(why));
                continue;
            }
        };
        for clone in clones {
            if ctx.referenced.contains(&clone)
                // The user chose to keep it: only `nanosb cleanup` takes it.
                || sandbox::project::is_kept_clone(&clone)
                || session_references(&sessions, &clone)
                // An unreadable age is not "old": fail safe.
                || age_of(&clone).is_none_or(|a| a < ctx.min_age)
            {
                continue;
            }
            let owners = owners_of(&clone, &configs);
            if owners.is_empty() {
                report.unattributed.push(clone);
                continue;
            }
            let mut all_missing = true;
            for owner in &owners {
                match probe.liveness(owner) {
                    Ok(Liveness::Missing) => {}
                    Ok(_) => all_missing = false,
                    Err(e) => {
                        eprintln!("nanosb-desktop: cannot check '{owner}' for reconcile: {e}");
                        all_missing = false;
                    }
                }
            }
            if !all_missing {
                continue;
            }
            // The runtime's `NotFound` also covers a directory with no
            // readable state yet: only a vanished directory proves it gone.
            if !owners
                .iter()
                .all(|o| sandbox_dir_gone(ctx.sandboxes_root, o))
            {
                report.unattributed.push(clone);
                continue;
            }
            // The owners' `nanosb.branch` label (read before they vanished)
            // names the branch a recreate would resume.
            let texts: Vec<String> = configs
                .iter()
                .filter(|(name, _)| owners.contains(name))
                .map(|(_, text)| text.clone())
                .collect();
            let branch = nanosb_host::clone_ops::leftover_branch(&texts, &clone);
            // Its sandboxes are gone, but not one that was made of them meanwhile.
            let end = nanosb_host::agent::end_clone(
                ctx.sandboxes_root,
                nanosb_host::agent::Own::Nobody,
                &clone,
                || save_leftover(&source, &clone, branch.as_deref()),
            );
            match end {
                Ok(nanosb_host::agent::CloneEnd::Saved(notes)) => {
                    report.torn_down.push(clone);
                    report.saved_elsewhere.extend(notes);
                }
                Ok(nanosb_host::agent::CloneEnd::Shared(_)) => report.unattributed.push(clone),
                Err(why) => report.failed.push((clone, why)),
            }
        }
    }
    report
}

#[cfg(test)]
pub(crate) mod test_support {
    use super::*;
    use std::process::Command;

    pub fn git(dir: &Path, args: &[&str]) -> String {
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).into_owned()
    }

    /// A git repo with one commit (inside a fresh temp dir).
    pub fn repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        init_repo(tmp.path());
        tmp
    }

    pub fn init_repo(dir: &Path) {
        std::fs::create_dir_all(dir).unwrap();
        git(dir, &["init", "-q", "-b", "main"]);
        std::fs::write(dir.join("README"), "hi").unwrap();
        git(dir, &["add", "README"]);
        git(dir, &["commit", "-q", "-m", "init"]);
    }

    /// `git clone --local` of `src` into `root/<id>` on branch `nanosb/<id>`,
    /// entirely inside `root` (never the real home).
    pub fn make_clone(src: &Path, root: &Path, id: &str) -> PathBuf {
        std::fs::create_dir_all(root).unwrap();
        let clone = root.join(id);
        git(
            root,
            &["clone", "-q", "--local", &src.display().to_string(), id],
        );
        git(&clone, &["checkout", "-q", "-b", &format!("nanosb/{id}")]);
        clone
    }

    /// A mount for the clone, as the app would have saved it.
    pub fn mount_of(src: &Path, clone: &Path) -> ProjectMount {
        mount_for_clone(src, clone).unwrap()
    }
}

#[cfg(test)]
mod tests {
    use super::test_support::*;
    use super::*;
    use crate::error::ApiError;
    use std::collections::HashMap;

    /// Answers `liveness` from a table; unlisted sandboxes are missing.
    struct FakeProbe(HashMap<String, Result<Liveness, ApiError>>);

    impl FakeProbe {
        fn of(entries: Vec<(&str, Result<Liveness, ApiError>)>) -> Self {
            Self(entries.into_iter().map(|(k, v)| (k.into(), v)).collect())
        }
    }

    impl SandboxProbe for FakeProbe {
        fn liveness(&self, sandbox: &str) -> Result<Liveness, ApiError> {
            self.0
                .get(sandbox)
                .cloned()
                .unwrap_or(Ok(Liveness::Missing))
        }
    }

    /// Answers `Missing` and removes the sandbox dir as it does: the sandbox
    /// was destroyed between the config scan and the probe.
    struct DestroyingProbe(PathBuf);

    impl SandboxProbe for DestroyingProbe {
        fn liveness(&self, sandbox: &str) -> Result<Liveness, ApiError> {
            let _ = std::fs::remove_dir_all(self.0.join(sandbox));
            Ok(Liveness::Missing)
        }
    }

    fn no_sessions(_: &Path) -> Result<Vec<PathBuf>, String> {
        Ok(Vec::new())
    }

    fn unreadable_sessions(_: &Path) -> Result<Vec<PathBuf>, String> {
        Err("cannot parse session-x.json".into())
    }

    /// A temp world: a project, a private clones root and a sandboxes root.
    struct World {
        _tmp: tempfile::TempDir,
        src: PathBuf,
        clones: PathBuf,
        sandboxes: PathBuf,
    }

    impl World {
        fn new() -> Self {
            let tmp = tempfile::tempdir().unwrap();
            // Canonical: the reconcile canonicalizes the project path.
            let base = nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap());
            let src = base.join("proj");
            init_repo(&src);
            let clones = base.join("clones");
            let sandboxes = base.join("sandboxes");
            std::fs::create_dir_all(&sandboxes).unwrap();
            Self {
                _tmp: tmp,
                src,
                clones,
                sandboxes,
            }
        }

        fn clone(&self, id: &str) -> PathBuf {
            make_clone(&self.src, &self.clones, id)
        }

        fn run(
            &self,
            referenced: &HashSet<PathBuf>,
            min_age: Duration,
            probe: &dyn SandboxProbe,
        ) -> ReconcileReport {
            self.run_with(referenced, min_age, probe, &no_sessions)
        }

        fn run_with(
            &self,
            referenced: &HashSet<PathBuf>,
            min_age: Duration,
            probe: &dyn SandboxProbe,
            sessions: SessionClones<'_>,
        ) -> ReconcileReport {
            let root = self.clones.clone();
            reconcile_orphans(
                &ReconcileCtx {
                    projects: std::slice::from_ref(&self.src),
                    referenced,
                    sandboxes_root: &self.sandboxes,
                    min_age,
                    sessions,
                },
                probe,
                &move |_| root.clone(),
            )
        }

        fn sandbox_mounting(&self, name: &str, clone: &Path) {
            let dir = self.sandboxes.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("config.json"),
                serde_json::json!({ "mounts": [{ "host_path": clone }] }).to_string(),
            )
            .unwrap();
        }
    }

    /// As every sandbox's own `deploy.json` names its clone: in JSON in a string.
    /// Another clone whose name begins the same is not it.
    #[test]
    fn a_config_names_the_clone_it_works_in_and_no_other() {
        let clone = std::env::temp_dir().join("clones").join("a1b2c3d4");
        let mounts = serde_json::json!([{ "host_path": clone, "target": "/home/developer" }]);
        let text = serde_json::json!({ "extra_mounts_json": mounts.to_string() }).to_string();
        assert!(mentions(&text, &clone));
        let second = clone.with_file_name("a1b2c3d4-2");
        assert!(!mentions(&text, &second));
        let text = serde_json::json!({ "host_path": second }).to_string();
        assert!(!mentions(&text, &clone));
        // Cut short: nobody knows, so what is in it counts.
        assert!(mentions(&text[..text.len() - 1], &second));
    }

    #[test]
    fn reconcile_tears_down_orphan_clone() {
        let w = World::new();
        let clone = w.clone("orphan01");
        std::fs::write(clone.join("agent-work.txt"), "left behind").unwrap();
        // Proof: a sandbox config names the clone, the runtime says the
        // sandbox does not exist, and its directory is gone by then.
        w.sandbox_mounting("nanosb-claude-gone", &clone);
        let report = w.run(
            &HashSet::new(),
            Duration::ZERO,
            &DestroyingProbe(w.sandboxes.clone()),
        );
        assert_eq!(report.failed, vec![]);
        assert_eq!(report.torn_down, vec![clone.clone()]);
        assert!(!clone.exists(), "clone removed");
        let files = git(
            &w.src,
            &["show", "--name-only", "--format=%s", "refs/nanosb/orphan01"],
        );
        assert!(
            files.contains("agent-work.txt"),
            "work fetched back: {files}"
        );
        assert!(report.notice().unwrap().contains("orphan01"));
    }

    /// An orphan whose agent switched its clone to `main`: its work goes
    /// to a new `refs/nanosb/<id>-moved-1` (never over another sandbox's
    /// `refs/nanosb/main`, as taking the HEAD's name did) and the launch
    /// notice says so.
    #[test]
    fn reconcile_saves_a_moved_orphan_under_a_new_ref_and_says_so() {
        let w = World::new();
        git(&w.src, &["update-ref", "refs/nanosb/main", "main"]);
        let theirs = git(&w.src, &["rev-parse", "refs/nanosb/main"]);
        let clone = w.clone("orphan02");
        git(&clone, &["checkout", "-q", "main"]);
        std::fs::write(clone.join("w.txt"), "w").unwrap();
        w.sandbox_mounting("nanosb-claude-gone", &clone);
        let report = w.run(
            &HashSet::new(),
            Duration::ZERO,
            &DestroyingProbe(w.sandboxes.clone()),
        );
        assert_eq!(report.torn_down, vec![clone.clone()]);
        let note = "proj: the clone was on main, not nanosb/orphan02; its work was saved as refs/nanosb/orphan02-moved-1";
        assert_eq!(report.saved_elsewhere, vec![note.to_string()]);
        assert_eq!(git(&w.src, &["rev-parse", "refs/nanosb/main"]), theirs);
        git(
            &w.src,
            &["cat-file", "-e", "refs/nanosb/orphan02-moved-1:w.txt"],
        );
        let notice = report.notice().unwrap();
        assert!(
            notice.contains(&format!(
                "Work the agents had left on another branch was saved too:\n  {note}"
            )),
            "{notice}"
        );
    }

    /// An orphan on a hand-named branch whose sandbox's config labels it
    /// (`nanosb.branch`): its work goes to `refs/nanosb/<branch>`, so a
    /// recreate on that branch (`BranchStrategy::Resume`) starts from it.
    #[test]
    fn a_labelled_orphan_is_saved_where_a_recreate_resumes_it() {
        let w = World::new();
        let clone = w.clone("orphan03");
        git(&clone, &["branch", "-m", "feature/q"]);
        std::fs::write(clone.join("w.txt"), "saved work").unwrap();
        let dir = w.sandboxes.join("nanosb-claude-q");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            serde_json::json!({
                "labels": { "nanosb.branch": "feature/q" },
                "mounts": [{ "host_path": clone }],
            })
            .to_string(),
        )
        .unwrap();
        let report = w.run(
            &HashSet::new(),
            Duration::ZERO,
            &DestroyingProbe(w.sandboxes.clone()),
        );
        assert_eq!(report.torn_down, vec![clone.clone()], "{report:?}");
        assert!(report.saved_elsewhere.is_empty(), "{report:?}");
        git(&w.src, &["cat-file", "-e", "refs/nanosb/feature/q:w.txt"]);

        // The recreate: the new clone resumes the branch from that ref.
        let mut pm = ProjectMount::detect(&w.src).unwrap();
        let resumed = pm
            .setup_in(
                &w.clones,
                "orphan04",
                &sandbox::BranchStrategy::Resume("feature/q".into()),
            )
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(resumed.join("w.txt")).unwrap(),
            "saved work"
        );
        pm.teardown().unwrap();
    }

    #[test]
    fn an_unattributed_clone_is_left_alone_and_listed() {
        let w = World::new();
        let clone = w.clone("nobody01");
        // No sandbox config names it (e.g. a NANOSB_HOME mismatch): no proof.
        let report = w.run(&HashSet::new(), Duration::ZERO, &FakeProbe::of(vec![]));
        assert!(report.torn_down.is_empty() && report.failed.is_empty());
        assert_eq!(report.unattributed, vec![clone.clone()]);
        assert!(clone.exists());
        let notice = report.notice().unwrap();
        assert!(
            notice.contains("nanosb cleanup") && notice.contains("nobody01"),
            "{notice}"
        );
    }

    /// Answers `Missing` and removes the sandbox as [`DestroyingProbe`] does, after
    /// somebody has made a fork of it.
    struct ForkingProbe<'a>(&'a World, &'a Path);

    impl SandboxProbe for ForkingProbe<'_> {
        fn liveness(&self, sandbox: &str) -> Result<Liveness, ApiError> {
            self.0.sandbox_mounting("fork", self.1);
            std::fs::write(self.0.sandboxes.join("fork/deploy.json"), "{}").unwrap();
            DestroyingProbe(self.0.sandboxes.clone()).liveness(sandbox)
        }
    }

    #[test]
    fn reconcile_leaves_a_clone_that_a_new_fork_works_in() {
        let w = World::new();
        let clone = w.clone("forked02");
        w.sandbox_mounting("gone", &clone);
        let r = w.run(&HashSet::new(), Duration::ZERO, &ForkingProbe(&w, &clone));
        assert!(clone.exists(), "{r:?}");
        assert_eq!((r.torn_down, r.unattributed), (vec![], vec![clone]));
    }

    #[test]
    fn reconcile_leaves_a_stopped_sandboxs_clone_alone() {
        let w = World::new();
        let clone = w.clone("stopped01");
        w.sandbox_mounting("nanosb-claude-stop", &clone);
        let probe = FakeProbe::of(vec![(
            "nanosb-claude-stop",
            Ok(Liveness::Stopped { code: Some(0) }),
        )]);
        let report = w.run(&HashSet::new(), Duration::ZERO, &probe);
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists(), "a stopped sandbox can be restarted");

        // An owner the runtime cannot answer for is not guessed about either.
        let probe = FakeProbe::of(vec![(
            "nanosb-claude-stop",
            Err(ApiError::runtime_unavailable("down")),
        )]);
        let report = w.run(&HashSet::new(), Duration::ZERO, &probe);
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());

        // One live owner among several is enough to keep it.
        w.sandbox_mounting("nanosb-claude-other", &clone);
        let probe = FakeProbe::of(vec![("nanosb-claude-stop", Ok(Liveness::Running))]);
        let report = w.run(&HashSet::new(), Duration::ZERO, &probe);
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());

        // Every owner `NotFound` but their dirs remain: listed, kept.
        let report = w.run(&HashSet::new(), Duration::ZERO, &FakeProbe::of(vec![]));
        assert_eq!(report.unattributed, vec![clone.clone()], "{report:?}");
        assert!(clone.exists());

        // Only when every owner is gone (runtime and dir) is it an orphan.
        let report = w.run(
            &HashSet::new(),
            Duration::ZERO,
            &DestroyingProbe(w.sandboxes.clone()),
        );
        assert_eq!(report.torn_down.len(), 1, "{report:?}");
        assert!(!clone.exists());
    }

    #[test]
    fn reconcile_keeps_clone_when_dir_exists_without_state() {
        let w = World::new();
        let clone = w.clone("nostate1");
        // A sandbox dir with a config but no state.json (a create in
        // progress, an admission rejection...): the runtime says NotFound.
        w.sandbox_mounting("nanosb-claude-creating", &clone);
        assert!(!w
            .sandboxes
            .join("nanosb-claude-creating/state.json")
            .exists());
        let report = w.run(&HashSet::new(), Duration::ZERO, &FakeProbe::of(vec![]));
        assert!(report.torn_down.is_empty() && report.failed.is_empty());
        assert_eq!(report.unattributed, vec![clone.clone()]);
        assert!(clone.exists(), "an existing sandbox dir is not proof");
    }

    #[test]
    fn unreadable_session_blocks_reconcile() {
        let w = World::new();
        let clone = w.clone("sessbad1");
        w.sandbox_mounting("nanosb-claude-gone", &clone);
        let report = w.run_with(
            &HashSet::new(),
            Duration::ZERO,
            &DestroyingProbe(w.sandboxes.clone()),
            &unreadable_sessions,
        );
        assert!(report.torn_down.is_empty(), "{report:?}");
        assert!(report.unreadable.is_some());
        assert!(clone.exists(), "an unreadable TUI session blocks teardown");

        // Evidence 1 fails closed the same way.
        let saved = PersistedClone::from_mount(&mount_of(&w.src, &clone), None);
        let dropped = DroppedClone {
            sandbox: "nanosb-claude-gone".into(),
            clone: saved,
        };
        let report = teardown_dropped(
            std::slice::from_ref(&dropped),
            &HashSet::new(),
            &w.sandboxes,
            &unreadable_sessions,
        );
        assert!(report.torn_down.is_empty());
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(clone.exists());
    }

    #[test]
    fn teardown_dropped_respects_tui_sessions() {
        let w = World::new();
        let clone = w.clone("tuisess1");
        let saved = PersistedClone::from_mount(&mount_of(&w.src, &clone), None);
        let dropped = DroppedClone {
            sandbox: "nanosb-claude-gone".into(),
            clone: saved,
        };
        let in_tui = clone.clone();
        let report = teardown_dropped(
            std::slice::from_ref(&dropped),
            &HashSet::new(),
            &w.sandboxes,
            &move |_| Ok(vec![in_tui.clone()]),
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists(), "a saved TUI session still references it");

        // And through the orphan path too.
        let in_tui = clone.clone();
        w.sandbox_mounting("nanosb-claude-gone", &clone);
        let report = w.run_with(
            &HashSet::new(),
            Duration::ZERO,
            &DestroyingProbe(w.sandboxes.clone()),
            &move |_| Ok(vec![in_tui.clone()]),
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());
    }

    #[test]
    fn reconcile_leaves_pane_referenced_and_young_clones_alone() {
        let w = World::new();
        let clone = w.clone("pane0001");
        w.sandbox_mounting("nanosb-claude-gone", &clone);
        let none = FakeProbe::of(vec![]);

        let referenced: HashSet<PathBuf> = [clone.clone()].into();
        assert_eq!(
            w.run(&referenced, Duration::ZERO, &none),
            ReconcileReport::default()
        );
        assert!(clone.exists(), "a persisted pane still references it");

        // A clone this young may belong to an agent still being created.
        assert_eq!(
            w.run(&HashSet::new(), Duration::from_secs(3600), &none),
            ReconcileReport::default()
        );
        assert!(clone.exists());

        // Unknown projects are never scanned.
        let root = w.clones.clone();
        let report = reconcile_orphans(
            &ReconcileCtx {
                projects: &[],
                referenced: &HashSet::new(),
                sandboxes_root: &w.sandboxes,
                min_age: Duration::ZERO,
                sessions: &no_sessions,
            },
            &none,
            &move |_| root.clone(),
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());
    }

    #[cfg(unix)]
    #[test]
    fn an_unreadable_sandbox_root_or_config_skips_teardown() {
        use std::os::unix::fs::PermissionsExt;
        let w = World::new();
        let clone = w.clone("unread01");
        w.sandbox_mounting("nanosb-claude-gone", &clone);
        let config = w.sandboxes.join("nanosb-claude-gone/config.json");

        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o000)).unwrap();
        let report = w.run(&HashSet::new(), Duration::ZERO, &FakeProbe::of(vec![]));
        std::fs::set_permissions(&config, std::fs::Permissions::from_mode(0o644)).unwrap();
        // (Running as root would read it anyway; then the clone is a proven
        // orphan and the other assertion branch does not apply.)
        if report.unreadable.is_some() {
            assert!(report.torn_down.is_empty() && report.unattributed.is_empty());
            assert!(clone.exists(), "an unreadable config is not evidence");
            assert!(report.notice().unwrap().contains("Skipped"));
        }

        std::fs::set_permissions(&w.sandboxes, std::fs::Permissions::from_mode(0o000)).unwrap();
        let report = w.run(&HashSet::new(), Duration::ZERO, &FakeProbe::of(vec![]));
        std::fs::set_permissions(&w.sandboxes, std::fs::Permissions::from_mode(0o755)).unwrap();
        if report.unreadable.is_some() {
            assert!(clone.exists(), "an unreadable root is not evidence");
        }
    }

    #[test]
    fn multirepo_branch_error_skips_teardown() {
        let tmp = tempfile::tempdir().unwrap();
        let base = nanosb_platform::path::simplify(&tmp.path().canonicalize().unwrap());
        let proj = base.join("multi");
        init_repo(&proj.join("a"));
        init_repo(&proj.join("b"));
        let clones = base.join("clones");
        let clone = clones.join("multi001");
        std::fs::create_dir_all(&clones).unwrap();
        std::fs::create_dir_all(&clone).unwrap();
        // `a` is a real clone with unfetched work; `b`'s clone is damaged.
        let a = make_clone(&proj.join("a"), &clone, "a");
        git(&a, &["branch", "-m", "nanosb/multi001"]);
        std::fs::write(a.join("work.txt"), "unfetched").unwrap();
        std::fs::create_dir_all(clone.join("b")).unwrap();

        let sandboxes = base.join("sandboxes");
        let dir = sandboxes.join("nanosb-claude-multi");
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("config.json"), clone.display().to_string()).unwrap();

        let root = clones.clone();
        let report = reconcile_orphans(
            &ReconcileCtx {
                projects: std::slice::from_ref(&proj),
                referenced: &HashSet::new(),
                sandboxes_root: &sandboxes,
                min_age: Duration::ZERO,
                sessions: &no_sessions,
            },
            &DestroyingProbe(sandboxes.clone()),
            &move |_| root.clone(),
        );
        assert!(report.torn_down.is_empty(), "{report:?}");
        assert_eq!(report.failed.len(), 1, "{report:?}");
        assert!(clone.exists(), "the base holding b is kept");
        assert!(clone.join("b").exists(), "b's clone could not be saved");
        // `a`'s work is saved all the same; the clone stays whole.
        git(
            &proj.join("a"),
            &["cat-file", "-e", "refs/nanosb/multi001:work.txt"],
        );
        assert!(a.join("work.txt").exists());
    }

    #[test]
    fn a_dropped_panes_clone_is_torn_down_with_proof() {
        let w = World::new();
        let clone = w.clone("dropped1");
        std::fs::write(clone.join("agent-work.txt"), "kept").unwrap();
        let saved = DroppedClone {
            sandbox: "nanosb-claude-dropped".into(),
            clone: PersistedClone::from_mount(&mount_of(&w.src, &clone), None),
        };
        let run = |referenced: &HashSet<PathBuf>| {
            teardown_dropped(
                std::slice::from_ref(&saved),
                referenced,
                &w.sandboxes,
                &no_sessions,
            )
        };

        // Still referenced by a current pane: left alone.
        let referenced: HashSet<PathBuf> = [clone.clone()].into();
        assert_eq!(run(&referenced), ReconcileReport::default());
        assert!(clone.exists());

        // The runtime said NotFound but the sandbox dir still exists (no
        // readable state yet): not proof, only listed.
        w.sandbox_mounting("nanosb-claude-dropped", &clone);
        let report = run(&HashSet::new());
        assert_eq!(report.unattributed, vec![clone.clone()]);
        assert!(clone.exists());
        std::fs::remove_dir_all(w.sandboxes.join("nanosb-claude-dropped")).unwrap();

        let report = run(&HashSet::new());
        assert_eq!(report.torn_down, vec![clone.clone()]);
        assert!(!clone.exists());
        let files = git(
            &w.src,
            &["show", "--name-only", "--format=%s", "refs/nanosb/dropped1"],
        );
        assert!(files.contains("agent-work.txt"), "{files}");
        // Already gone: nothing to do, nothing reported.
        assert_eq!(run(&HashSet::new()), ReconcileReport::default());
    }
}
