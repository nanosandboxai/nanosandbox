//! The isolated workspace (WIN-43): the sandbox's clone of the project lives
//! on the guest's own disk, not on a share from NTFS.
//!
//! - At boot the guest clones a `git bundle` of the project that the host
//!   puts in a small per-sandbox share (`<bundle>\ws` at `/.nanosb/ws`), and
//!   checks out the sandbox branch (`exec-agent`'s `NANOSB_WORKSPACE`).
//! - Afterwards changes move by git over the exec channel: host commits go
//!   to the guest as `refs/remotes/host/*` (a fresh bundle the guest
//!   fetches); the guest's sandbox branch comes back as a bundle the host
//!   fetches into the project repository.
//! - `auto_sync` on: a watcher moves changes both ways as they appear and
//!   once more at stop, so the sandbox branch shows up in the project
//!   repository. Off: the project repository is never written; a sync
//!   happens only when asked for ([`super::WhpRuntime::sync_workspace`]).
//!
//! A project directory that is not a git work tree is shared, not copied
//! (`nanosb_host::apply`). Only a sandbox an earlier version made has a copy of
//! one: snapshotted into a git directory of this run's own
//! (`<bundle>\ws-src.git`), which goes with the run. So its guest gets what it
//! needs to start, and nothing is ever saved there.

use crate::config::ProjectConfig;
use crate::error::{Error, Result};
use crate::exec::{ExecClient, ExecResult};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tracing::{debug, warn};

/// Share tag and guest path of the bundle exchange directory.
pub(super) const WS_TAG: &str = "nanosb-ws";
pub(super) const WS_GUEST_DIR: &str = "/.nanosb/ws";
const SEED: &str = "seed.bundle";
const OUT: &str = "out.bundle";
/// Numbers the host -> guest bundles.
static PUSHES: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
/// How long the sandbox's programs have to end by themselves before its last save,
/// at a stop and at a kill.
const QUIET_GRACE: Duration = Duration::from_secs(5);
const KILL_GRACE: Duration = Duration::from_secs(1);
/// How often the `auto_sync` watcher looks for changes.
const POLL: Duration = Duration::from_secs(2);

/// How long a save waits for the end of an `auto_sync` round as for progress: a command
/// in the guest that says nothing is ended after 30 s, and the round then.
const SYNC_ENDS: Duration = Duration::from_secs(45);
/// Paths a snapshot of a non-git project leaves out.
const SNAPSHOT_EXCLUDES: &str = "node_modules/\ntarget/\n.venv/\nvenv/\n__pycache__/\n.env\n";

/// Where the host side of the workspace lives.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum HostRepo {
    /// The project directory is a git work tree.
    WorkTree(PathBuf),
    /// A non-git project, snapshotted into a git dir of the run's own: no place
    /// to save to.
    Snapshot {
        git_dir: PathBuf,
        work_tree: PathBuf,
    },
}

impl HostRepo {
    fn git(&self) -> Command {
        let mut c = Command::new("git");
        c.args(["-c", "safe.directory=*"]);
        match self {
            HostRepo::WorkTree(p) => {
                c.arg("-C").arg(p);
            }
            HostRepo::Snapshot { git_dir, work_tree } => {
                c.arg("--git-dir").arg(git_dir);
                c.arg("--work-tree").arg(work_tree);
            }
        }
        c
    }
}

/// Runs a command in the guest (the exec channel; the tests' own).
pub(super) trait Guest {
    /// As the workload's user, or as root.
    fn run(
        &self,
        cmd: &str,
        args: &[&str],
        workload_user: bool,
    ) -> std::result::Result<ExecResult, String>;

    /// End everything else that runs there, for good ([`ExecClient::quiesce`]).
    fn quiesce(&self, grace: Duration) -> std::result::Result<(), String>;
}

impl Guest for ExecClient {
    fn run(
        &self,
        cmd: &str,
        args: &[&str],
        workload_user: bool,
    ) -> std::result::Result<ExecResult, String> {
        let options = crate::exec::ExecOptions::new();
        let options = match workload_user {
            true => options.workload_user(true),
            false => options.agent_identity(true),
        };
        self.exec_with(cmd, args, options)
            .map_err(|e| e.to_string())
    }

    fn quiesce(&self, grace: Duration) -> std::result::Result<(), String> {
        ExecClient::quiesce(self, grace).map_err(|e| e.to_string())
    }
}

/// What a command said when it failed, never nothing.
fn failure(stderr: &str, code: Option<i32>) -> String {
    match (stderr.trim(), code) {
        ("", Some(code)) => format!("it ended with exit code {code} and said nothing"),
        ("", None) => "it was ended".to_string(),
        (said, _) => said.to_string(),
    }
}

/// Run a host git command, failing with its stderr.
fn run(mut c: Command, what: &str) -> Result<String> {
    // In a save, or a round of `auto_sync`: ended by a stop, and progress.
    if crate::runtime::workspace_fetch::followed() {
        return crate::runtime::workspace_fetch::run(c, what).map_err(ws_error);
    }
    let out = c.output().map_err(|e| {
        ws_error(format!(
            "{what}: git: {e} (the isolated workspace needs git)"
        ))
    })?;
    if !out.status.success() {
        return Err(ws_error(format!(
            "{what}: {}",
            failure(&String::from_utf8_lossy(&out.stderr), out.status.code())
        )));
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// The oldest git on this computer that a save works with: `git fetch --stdin` came with
/// 2.29, `git rev-parse --path-format` (for the contents in Git LFS) with 2.31.
const GIT_MIN: (u32, u32) = (2, 31);

/// Why this computer's git can't save a sandbox's own disk, if it is too old for it.
/// Said when such a sandbox starts, and when a save fails.
pub(super) fn old_git() -> Option<String> {
    let mut ask = Command::new("git");
    ask.arg("version");
    too_old(&run(ask, "git version").ok()?)
}

fn too_old(said: &str) -> Option<String> {
    // `git version 2.45.1.windows.1`
    let version = said.trim().strip_prefix("git version ")?;
    let mut parts = version.split('.').map(|p| p.parse::<u32>().ok());
    let known = (parts.next()??, parts.next()??);
    (known < GIT_MIN).then(|| {
        format!(
            "git on this computer is {version}: saving this sandbox's work to the project needs {}.{} or newer. Update git, then stop the sandbox; until then its work stays on its own disk",
            GIT_MIN.0, GIT_MIN.1
        )
    })
}

fn ws_error(msg: String) -> Error {
    Error::SandboxCreationFailed(format!("workspace: {msg}"))
}

/// The sandbox branch: the configured one, else `nanosb/<first 8 of id>`.
pub(super) fn branch_name(project: &ProjectConfig, id: &str) -> String {
    project.branch.clone().unwrap_or_else(|| {
        let short: String = id.chars().take(8).collect();
        format!("nanosb/{short}")
    })
}

/// Settings for git in a guest that works in the user's own folder `project`, as
/// environment variables: what the user's git on Windows goes by there and the
/// guest's can't know.
///
/// - Git for Windows checks files out with CRLF (`core.autocrlf` in its own
///   settings, not the repository's). To the guest's git each would be changed,
///   and a commit of all would turn every line end in the project. `input` takes
///   CRLF for what it is, and writes LF.
/// - The objects Git for Windows wrote are read-only files, which the guest can't
///   delete: it leaves packing them to the user's git.
///
/// In `GIT_CONFIG_PARAMETERS`, where git itself puts its `-c` settings: every
/// version reads it, while one before 2.31 (Debian 11, Ubuntu 20.04) passes over
/// `GIT_CONFIG_COUNT` without a word. A setting the user makes by either stays the
/// user's.
pub(super) fn folder_git_env(
    project: &Path,
    env: &std::collections::HashMap<String, String>,
) -> Option<(String, String)> {
    let mut ask = HostRepo::WorkTree(project.to_path_buf()).git();
    ask.args(["config", "--get", "core.autocrlf"]);
    // (Not set, or no git here: an error.)
    let crlf = run(ask, "").is_ok_and(|v| {
        // A key without a value is true. With `input` git takes CRLF for what it
        // is as well.
        let v = v.trim().to_lowercase();
        ["true", "yes", "on", "1", "", "input"].contains(&v.as_str())
    });
    let mut set = vec![("gc.auto", "0"), ("maintenance.auto", "false")];
    if crlf {
        set.extend([("core.autocrlf", "input"), ("core.safecrlf", "false")]);
    }
    const NAME: &str = "GIT_CONFIG_PARAMETERS";
    let theirs = env.get(NAME).map(|v| v.trim()).unwrap_or_default();
    let by_user = |key: &str| {
        env.iter()
            .any(|(k, v)| k.starts_with("GIT_CONFIG_KEY_") && v.eq_ignore_ascii_case(key))
            || theirs.to_lowercase().contains(&format!("'{key}"))
    };
    let mut all: Vec<String> = set
        .iter()
        .filter(|(key, _)| !by_user(key))
        .map(|(key, value)| format!("'{key}={value}'"))
        .collect();
    if all.is_empty() {
        return None;
    }
    all.extend((!theirs.is_empty()).then(|| theirs.to_string()));
    Some((NAME.to_string(), all.join(" ")))
}

/// The guest command line of a git call in the clone.
fn guest_git<'a>(target: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec!["-c", "safe.directory=*", "-C", target];
    v.extend_from_slice(args);
    v
}

/// `sh` arguments that run `git args...` in the guest clone at `target` and
/// then give `.git` back to the clone's owner. The exec channel runs as
/// root, so a fetch would otherwise leave root-owned objects and refs that
/// the agent user cannot update when it commits.
fn guest_git_as_owner<'a>(target: &'a str, args: &[&'a str]) -> Vec<&'a str> {
    let mut v = vec![
        "-c",
        "cd \"$1\" || exit 1; shift; git \"$@\"; r=$?; \
         chown -R \"$(stat -c %u:%g .)\" .git 2>/dev/null; exit $r",
        "sh",
        target,
    ];
    v.extend(guest_git(target, args));
    v
}

/// [`Workspace::commit_guest`]'s script: `$1` is the checkout, `$2` says
/// what ends the sandbox (`stop`, `kill`), `$3` is `quiet` once nothing else runs
/// there: locks in its git directory are left by a git that was killed then. Each line `LEFT <what>` on its
/// output names work it could not take, or could not look at: that stays in the
/// sandbox alone. Each line `IGNORED <path>` names what git ignores, which no
/// save takes.
///
/// A repository inside the checkout with no commit yet (a `git init` in a
/// folder) is left out of the save, which `git add -A` would refuse as a
/// whole; it is named with the other repositories inside it that have work of
/// their own. A git command that fails there counts as such work. The
/// checkout's own worktrees are told apart by git's spelling of their paths
/// (`rev-parse --show-toplevel`), the one `worktree list` uses, and by the git
/// directory they share.
const COMMIT_GUEST: &str = r#"cd "$1" || exit 1
why=$2 quiet=$3
export LC_ALL=C
g() { git -c safe.directory=* -c core.hooksPath=/dev/null -c core.quotePath=false "$@"; }
left() { printf 'LEFT %s\n' "$*"; }
inner() { find . -path ./.git -prune -o -name .git -prune -print; }
common() { ( cd "$1" && cd "$(g rev-parse --git-common-dir)" && pwd -P ) 2>/dev/null; }
save() {
  set -- .
  while IFS= read -r d; do
    r=${d%/.git}
    [ -z "$d" ] || g -C "$r" rev-parse -q --verify HEAD >/dev/null 2>&1 || set -- "$@" ":(exclude)${r#./}"
  done <<EOF
$(inner 2>/dev/null)
EOF
  g add -A -- "$@" && { g diff --cached --quiet || g -c user.name=nanosandbox \
    -c user.email=nanosandbox@localhost commit -q --no-verify \
    -m "nanosb: auto-save on sandbox $why"; }
}
# Work of its own in the repository $1, or nobody can tell.
own_work() {
  s=$(g -C "$1" status --porcelain 2>/dev/null) || return 0
  [ -z "$s" ] || return 0
  r=$1
  set --
  g -C "$r" rev-parse -q --verify HEAD >/dev/null 2>&1 && set -- "$@" HEAD
  g -C "$r" rev-parse -q --verify refs/stash >/dev/null 2>&1 && set -- "$@" refs/stash
  n=$(g -C "$r" for-each-ref --count=1 refs/heads 2>/dev/null) || return 0
  [ -z "$n" ] || set -- "$@" --branches
  [ $# -gt 0 ] || return 1
  n=$(g -C "$r" rev-list -1 "$@" --not --remotes 2>/dev/null) || return 0
  [ -n "$n" ]
}
# What git ignores in the repository $1, named from $2 on.
ignored() {
  n=$(g -C "$1" ls-files -o -i --exclude-standard --directory 2>/dev/null) \
    || { printf 'IGNORED %s (its ignored files could not be listed)\n' "${2:-the project}"; return; }
  printf '%s\n' "$n" | head -n 5000 | while IFS= read -r p; do
    [ -z "$p" ] || printf 'IGNORED %s%s\n' "$2" "$p"
  done
}
# Files in the repository $1, named from $2 on, that git was told not to look at and
# that were changed.
hidden() { (
  cd "$1" || return
  g ls-files -v | sed -n 's/^[a-zS] //p' | while IFS= read -r f; do
    case $f in
      '"'*) left "the file $2$f, which git was told not to look at"; continue ;;
    esac
    # (Not there: a sparse checkout.)
    if [ -L "$f" ]; then now=$(printf %s "$(readlink "$f")" | g hash-object --stdin)
    elif [ -f "$f" ]; then now=$(g hash-object -- "$f")
    else continue; fi
    was=$(g ls-files -s -- ":(literal)$f" | cut -d' ' -f2)
    [ -n "$now" ] && [ "$now" = "$was" ] \
      || left "the changes in the file $2$f, which git was told not to look at (skip-worktree)"
  done
); }
if [ "$quiet" = quiet ]; then
  c=$(common .)
  [ -z "$c" ] || find "$c" \( -path "$c/lfs" -o -path "$c/modules" \) -prune \
    -o -name '*.lock' -type f -exec rm -f {} +
fi
save || left "the changes in $(pwd) could not be committed"
old=$(g for-each-ref --format='%(refname)' refs/nanosb-out) || left "its marked commits could not be listed"
for r in $old; do g update-ref -d "$r"; done
g symbolic-ref -q HEAD >/dev/null || g update-ref refs/nanosb-out/head HEAD || left "the commit it is on, which is on no branch"
i=0
stashes=$(g stash list --format=%H) || left "its stashes could not be listed"
for s in $stashes; do
  g update-ref "refs/nanosb-out/stash-$i" "$s" || left "its stash $i"
  i=$((i+1))
done
ignored . ""
hidden . ""
here=$(g rev-parse --show-toplevel)
all=$(g worktree list --porcelain) || left "its other worktrees could not be listed"
printf '%s\n' "$all" | sed -n 's/^worktree //p' | while IFS= read -r w; do
  [ "$w" = "$here" ] && continue
  ( cd "$w" 2>/dev/null && save ) || { left "the changes in the worktree $w could not be committed"; continue; }
  ignored "$w" "$w/"
  hidden "$w" "$w/"
  ( cd "$w" && g symbolic-ref -q HEAD >/dev/null ) && continue
  n=$(basename "$w")
  g update-ref "refs/nanosb-out/worktree/$n" "$(cd "$w" && g rev-parse HEAD)" 2>/dev/null \
    || left "the worktree $w, whose name git can't take as a ref"
done
# Repositories inside it (a clone, a submodule): their own work is not in the
# sandbox's commits.
mine=$(common .)
inner 2>/dev/null | while IFS= read -r d; do
  r=${d%/.git}
  # Git takes one it can't read for a folder of the repository around it.
  p=$(g -C "$r" rev-parse --show-prefix 2>/dev/null) && [ -z "$p" ] \
    || { left "the repository ${r#./} inside it, which git can't read"; continue; }
  [ -n "$mine" ] && [ "$(common "$r")" = "$mine" ] && continue
  own_work "$r" && left "the repository ${r#./} inside it, which has work of its own"
  ignored "$r" "${r#./}/"
  hidden "$r" "${r#./}/"
done
# A folder nobody here may read, unless git ignores it anyway.
inner 2>&1 >/dev/null | sed -n "s/^find: '*\(.*[^']\)'*: Permission denied$/\1/p" | while IFS= read -r p; do
  g check-ignore -q -- "$p" || left "the folder ${p#./}, which could not be read"
done
exit 0
"#;

/// The `LEFT` lines of [`COMMIT_GUEST`]'s output, without control characters.
fn left_lines(out: &str) -> Vec<String> {
    out.lines()
        .filter_map(|l| l.strip_prefix("LEFT "))
        .map(|l| l.chars().filter(|c| !c.is_control()).take(500).collect())
        .take(50)
        .collect()
}

/// What [`COMMIT_GUEST`] says git ignores: the topmost entries, and how many there
/// are in all. Empty: nothing.
fn ignored_entries(out: &str) -> String {
    let all: Vec<String> = out
        .lines()
        .filter_map(|l| l.strip_prefix("IGNORED "))
        .map(|l| l.chars().filter(|c| !c.is_control()).take(120).collect())
        .collect();
    // Without what lies in another one of them (sorted, it follows that one).
    let mut all: Vec<&str> = all.iter().map(String::as_str).collect();
    all.sort_unstable();
    let mut top: Vec<&str> = Vec::new();
    for path in all {
        let inside = |dir: &&str| dir.ends_with('/') && path.starts_with(*dir);
        if !top.last().is_some_and(inside) {
            top.push(path);
        }
    }
    top.sort_by_key(|p| p.trim_end_matches('/').matches('/').count());
    let named = &top[..top.len().min(5)];
    match top.len() - named.len() {
        0 => named.join(", "),
        more => format!("{} and {more} more", named.join(", ")),
    }
}

/// What a save came to ([`Workspace::save`]).
#[derive(Debug, Default)]
pub(super) struct Saved {
    /// The sandbox's branch head, now in the project, and the ref it is in there.
    pub head: String,
    pub to: String,
    /// Work that stayed in the sandbox alone.
    pub left: Vec<String>,
    /// What git ignores, which stayed there too ([`ignored_entries`]).
    pub ignored: String,
    /// The refs its other work is in, and their commits.
    pub more: Vec<(String, String)>,
}

/// Per-sandbox workspace state.
#[derive(Debug)]
pub(super) struct Workspace {
    pub repo: HostRepo,
    /// `<bundle>\ws`, shared with the guest at [`WS_GUEST_DIR`].
    pub dir: PathBuf,
    pub target: String,
    pub branch: String,
    pub auto_sync: bool,
    /// Last guest branch head moved to the host, and last host refs moved
    /// to the guest.
    state: Mutex<(Option<String>, Option<String>)>,
    /// What the last fetch left in the guest (contents in Git LFS).
    lfs: Mutex<Option<String>>,
    /// What the last fetch could not bring: then the sandbox has work the
    /// project lacks.
    left: Mutex<Option<String>>,
    /// The sandbox's folder, for what outlives this run: where its work goes in the
    /// project ([`crate::runtime::workspace_fetch::Place`]), and which contents in Git
    /// LFS are still to come ([`crate::runtime::workspace_fetch::Ledger`]).
    pub sandbox_dir: Option<PathBuf>,
    /// Where the sandbox's work beside its branch is in the project, as of the last
    /// fetch, and at which commits, whatever save brought it ([`Saved::more`]).
    others: Mutex<Vec<(String, String)>>,
    /// How a long save is followed and ended ([`Workspace::save`]).
    pub progress: crate::runtime::workspace_fetch::Progress,
    /// Ends an `auto_sync` round under way. Its git counts as the save's progress, which
    /// may wait for it.
    syncing: crate::runtime::workspace_fetch::Progress,
    /// Held while a save, or a round of `auto_sync`, runs.
    busy: Mutex<()>,
    /// How many times [`Workspace::give_up`] was called.
    give_ups: std::sync::atomic::AtomicU64,
}

impl Workspace {
    /// Validate the project and set up the host side.
    pub fn new(project: &ProjectConfig, id: &str, bundle: &Path) -> Result<Self> {
        if !project.mount_point.starts_with('/') {
            return Err(Error::InvalidConfig(format!(
                "workspace mount point must be an absolute guest path: {:?}",
                project.mount_point
            )));
        }
        let source = std::fs::canonicalize(&project.path)
            .map_err(|e| ws_error(format!("project {}: {e}", project.path.display())))?;
        if !source.is_dir() {
            return Err(ws_error(format!(
                "project {} is not a directory",
                project.path.display()
            )));
        }
        let repo = if source.join(".git").exists() {
            HostRepo::WorkTree(source)
        } else {
            HostRepo::Snapshot {
                git_dir: bundle.join("ws-src.git"),
                work_tree: source,
            }
        };
        let branch = branch_name(project, id);
        let progress = crate::runtime::workspace_fetch::Progress::default();
        let syncing = crate::runtime::workspace_fetch::Progress {
            moved: progress.moved.clone(),
            ..Default::default()
        };
        let mut check = Command::new("git");
        check.args(["check-ref-format", "--branch", &branch]);
        run(check, "branch name")?;
        Ok(Self {
            repo,
            dir: bundle.join("ws"),
            target: project.mount_point.clone(),
            branch,
            auto_sync: project.auto_sync,
            state: Mutex::new((None, None)),
            lfs: Mutex::new(None),
            left: Mutex::new(None),
            sandbox_dir: None,
            others: Default::default(),
            progress,
            syncing,
            busy: Mutex::new(()),
            give_ups: Default::default(),
        })
    }

    /// The boot plan for the guest (`NANOSB_WORKSPACE`).
    pub fn guest_plan(&self) -> String {
        serde_json::json!({
            "bundle": format!("{WS_GUEST_DIR}/{SEED}"),
            "target": self.target,
            "branch": self.branch,
        })
        .to_string()
    }

    /// Snapshot a non-git project (a new commit when it changed).
    fn snapshot(&self) -> Result<()> {
        let HostRepo::Snapshot { git_dir, .. } = &self.repo else {
            return Ok(());
        };
        if !git_dir.join("HEAD").exists() {
            std::fs::create_dir_all(git_dir)?;
            let mut c = self.repo.git();
            c.args(["init", "-q"]);
            run(c, "snapshot init")?;
            let info = git_dir.join("info");
            std::fs::create_dir_all(&info)?;
            std::fs::write(info.join("exclude"), SNAPSHOT_EXCLUDES)?;
        }
        let mut add = self.repo.git();
        add.args(["add", "-A"]);
        run(add, "snapshot add")?;
        let mut st = self.repo.git();
        st.args(["status", "--porcelain"]);
        let has_head = {
            let mut h = self.repo.git();
            h.args(["rev-parse", "-q", "--verify", "HEAD"]);
            h.output().map(|o| o.status.success()).unwrap_or(false)
        };
        if has_head && run(st, "snapshot status")?.trim().is_empty() {
            return Ok(());
        }
        let mut commit = self.repo.git();
        commit.args([
            "-c",
            "user.name=nanosandbox",
            "-c",
            "user.email=nanosandbox@localhost",
            "commit",
            "-q",
            "--allow-empty",
            "-m",
            "project snapshot",
        ]);
        run(commit, "snapshot commit")?;
        Ok(())
    }

    /// The host refs the guest sees, as one string to compare.
    fn host_refs(&self) -> Result<String> {
        let mut c = self.repo.git();
        c.args([
            "for-each-ref",
            "--format=%(objectname) %(refname)",
            "refs/heads",
            "refs/tags",
        ]);
        let refs = crate::runtime::workspace_fetch::run_refs(c, "list refs").map_err(ws_error)?;
        let mut h = self.repo.git();
        h.args(["rev-parse", "HEAD"]);
        Ok(format!("{}{}", run(h, "HEAD")?, refs))
    }

    /// Write the seed bundle for the next boot (or a running guest's fetch).
    pub fn bundle_host(&self) -> Result<()> {
        let refs = self.write_bundle(SEED)?;
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.1 = Some(refs);
        Ok(())
    }

    /// Bundle the project into `<dir>\<file>`; returns the refs it holds.
    fn write_bundle(&self, file: &str) -> Result<String> {
        self.snapshot()?;
        std::fs::create_dir_all(&self.dir)?;
        let refs = self.host_refs()?;
        let mut c = self.repo.git();
        c.arg("bundle")
            .arg("create")
            .arg(self.dir.join(file))
            .args(["HEAD", "--branches", "--tags"]);
        run(c, "bundle the project (it needs at least one commit)")?;
        Ok(refs)
    }

    fn exec(client: &dyn Guest, args: &[&str], what: &str) -> Result<String> {
        Self::exec_cmd(client, "git", args, what)
    }

    fn exec_cmd(client: &dyn Guest, cmd: &str, args: &[&str], what: &str) -> Result<String> {
        if crate::runtime::workspace_fetch::stopped() {
            return Err(ws_error(format!("{what}: stopped")));
        }
        // As root, like the clone at boot (`exec-agent` workspace.rs), which
        // then gives what it wrote to the checkout's owner.
        let r = client
            .run(cmd, args, false)
            .map_err(|e| ws_error(format!("{what}: exec: {e}")))?;
        if r.exit_code != 0 {
            let why = failure(&r.stderr, Some(r.exit_code));
            return Err(ws_error(format!("{what}: {why}")));
        }
        Ok(r.stdout)
    }

    /// The sandbox's branch in the guest, and its head. The guest is asked: a
    /// clone it kept from an earlier start is on that start's branch, whose
    /// name [`Workspace::branch`] need not be.
    fn guest_head(&self, client: &dyn Guest) -> Result<(String, String)> {
        let format = format!("--format={}", crate::runtime::workspace_fetch::HEADS_FORMAT);
        let args = guest_git(&self.target, &["for-each-ref", &format, "refs/heads"]);
        let heads = Self::exec(client, &args, "guest branch")?;
        crate::runtime::workspace_fetch::sandbox_branch(&heads, &self.branch)
            .ok_or_else(|| ws_error("the sandbox's clone has no branch to save".to_string()))
    }

    /// Host -> guest: refresh the guest's `refs/remotes/host/*`.
    pub fn push_host(&self, client: &dyn Guest) -> Result<()> {
        // A new file per push: the guest's virtio-fs cache never serves a
        // stale copy of an earlier bundle under the same name.
        let n = PUSHES.fetch_add(1, Ordering::SeqCst);
        let file = format!("push-{n}.bundle");
        let refs = self.write_bundle(&file)?;
        let bundle = format!("{WS_GUEST_DIR}/{file}");
        let args = guest_git_as_owner(
            &self.target,
            &[
                "fetch",
                "-q",
                "--force",
                &bundle,
                "+refs/heads/*:refs/remotes/host/*",
                "+refs/tags/*:refs/tags/*",
                "+HEAD:refs/remotes/host/HEAD",
            ],
        );
        let fetched = Self::exec_cmd(client, "sh", &args, "guest fetch");
        let _ = std::fs::remove_file(self.dir.join(&file));
        fetched?;
        // Recorded only once the guest has them, so a failed push retries.
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.1 = Some(refs);
        Ok(())
    }

    /// Guest -> host: fetch the sandbox branch into the project repository's
    /// `refs/nanosb/<id>` (or a ref of the sandbox's own, where that is another's), never
    /// a branch of the user's (they merge it). Returns the ref written.
    pub fn pull_guest(&self, client: &dyn Guest) -> Result<String> {
        self.pull_since(client, &[])
    }

    /// [`Self::pull_guest`] without the commits up to `had`, which the project has.
    /// Only once nothing changes the guest's refs any more.
    fn pull_since(&self, client: &dyn Guest, had: &[String]) -> Result<String> {
        use crate::runtime::workspace_fetch::{fetch_bundle, Place, Since};
        let (branch, _) = self.guest_head(client)?;
        let out = format!("{WS_GUEST_DIR}/{OUT}");
        // Its branches and tags, and what `commit_guest` marked: a detached
        // HEAD, stashes, other worktrees.
        let mut all = vec!["--branches", "--tags", "--glob=refs/nanosb-out/*"];
        all.push("--not");
        all.extend(had.iter().map(String::as_str));
        let ask = |args: &[&str], what: &str| -> Result<String> {
            Self::exec(client, &guest_git(&self.target, args), what)
        };
        let new = had.is_empty() || {
            let mut args = vec!["rev-list", "-1"];
            args.extend(&all);
            !ask(&args, "what is new in the guest")?.trim().is_empty()
        };
        if new {
            let mut args = vec!["bundle", "create", "-q", &out];
            args.extend(&all);
            ask(&args, "guest bundle")?;
        }
        let private = self.dir.with_file_name("ws-host");
        let git = || self.repo.git();
        let sandbox = self.sandbox_dir.as_deref();
        let due = sandbox.map(|d| d.join("lfs-due.json"));
        let due = due.as_deref();
        let mut place = Place::of(sandbox, &self.dir, &branch).map_err(ws_error)?;
        let refs = match had {
            [] => String::new(),
            _ => {
                let mut args = vec!["for-each-ref", "--format=%(objectname) %(refname)"];
                args.extend(["refs/heads", "refs/tags", "refs/nanosb-out"]);
                ask(&args, "guest refs")?
            }
        };
        let since = Since { had, refs: &refs };
        let since = (!had.is_empty()).then_some(&since);
        let name = new.then_some(OUT);
        let place = &mut place;
        let done = fetch_bundle(&git, &self.dir, name, &private, &branch, place, due, since);
        let mut done = done.map_err(|e| {
            ws_error(match old_git() {
                Some(old) => format!("{old} ({e})"),
                None => e,
            })
        })?;
        let _ = std::fs::remove_file(self.dir.join(OUT));
        let refused = done.unsaved();
        let mut over = None;
        if !done.lfs.is_empty() {
            let files = std::mem::take(&mut done.lfs);
            let left = self.bring_lfs(client, &git, &files, &private);
            // What the sandbox has not either never comes.
            let still = left.kept.iter().chain(&left.over).cloned().collect();
            crate::runtime::workspace_fetch::Ledger::keep(due, still).map_err(ws_error)?;
            over = done.left_lfs(left);
        }
        *self.others.lock().unwrap_or_else(|p| p.into_inner()) = std::mem::take(&mut done.tips);
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        // As it came: the guest may have committed since it was asked.
        st.0 = Some(done.head.clone());
        let note = [done.note(), over.clone()].into_iter().flatten();
        let note: Vec<String> = note.collect();
        *self.lfs.lock().unwrap_or_else(|p| p.into_inner()) =
            (!note.is_empty()).then(|| note.join(" "));
        let left: Vec<String> = [refused, over].into_iter().flatten().collect();
        *self.left.lock().unwrap_or_else(|p| p.into_inner()) =
            (!left.is_empty()).then(|| left.join("; "));
        Ok(done.dest)
    }

    /// What the last fetch could not bring to the project, which only the
    /// sandbox has then.
    pub fn left_behind(&self) -> Option<String> {
        self.left.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// What a start says of where the last save put the sandbox's branch, if not where its
    /// name says.
    pub fn saved_elsewhere(&self) -> Option<String> {
        let sandbox = self.sandbox_dir.as_deref()?;
        crate::runtime::workspace_fetch::Place::told(&|| self.repo.git(), sandbox, &self.branch)
    }

    /// What the user has to know of the last fetch.
    pub fn note(&self) -> Option<String> {
        self.lfs.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Bring the contents in Git LFS of the files at `paths` of `dest` from the
    /// guest to the project's store. Returns those that did not come, and which of
    /// them the guest has, or may have.
    fn bring_lfs(
        &self,
        client: &dyn Guest,
        git: &dyn Fn() -> std::process::Command,
        files: &[crate::runtime::workspace_fetch::LfsFile],
        private: &Path,
    ) -> crate::runtime::workspace_fetch::LfsLeft {
        use crate::runtime::workspace_fetch::{progress, take_lfs, LFS_TOTAL_MAX};
        let out = format!("{WS_GUEST_DIR}/lfs");
        // Each by its name, from the guest's store to the shared folder. `HAS`
        // names those that are there, whether they could be copied or not.
        let mut args = vec![
            "-c",
            "out=$1; cd \"$2\" || exit 1; shift 2; \
             g() { git -c safe.directory=* \"$@\"; }; \
             common=$(cd \"$(g rev-parse --git-common-dir)\" && pwd) || exit 1; \
             store=$(g config --type=path --get lfs.storage); \
             case \"$store\" in '') store=$common/lfs;; /*) ;; *) store=$common/$store;; esac; \
             mkdir -p \"$out\" || exit 1; \
             for p; do f=$store/objects/$p; [ -e \"$f\" ] || continue; \
             echo \"HAS ${p##*/}\"; cp \"$f\" \"$out/${p##*/}\"; done; exit 0",
            "sh",
            &out,
            &self.target,
        ];
        let places: Vec<String> = files
            .iter()
            .map(|(_, oid, _)| format!("{}/{}/{oid}", &oid[..2], &oid[2..4]))
            .collect();
        args.extend(places.iter().map(String::as_str));
        let shared = self.dir.join("lfs");
        let has = Self::exec_cmd(client, "sh", &args, "guest LFS contents");
        // (What the project has already is not missed, whatever the guest said.)
        let mut left = take_lfs(git, &shared, private, files, LFS_TOTAL_MAX, &progress());
        let there = |(_, oid, _): &crate::runtime::workspace_fetch::LfsFile| match &has {
            Ok(has) => has.lines().any(|l| l.strip_prefix("HAS ") == Some(oid)),
            // Nobody could look.
            Err(_) => true,
        };
        (left.kept, left.missing) = std::mem::take(&mut left.missing)
            .into_iter()
            .partition(there);
        let _ = std::fs::remove_dir_all(&shared);
        left
    }

    /// Commit in the guest what is not committed yet, in every worktree on its
    /// branch (or detached HEAD), and mark what no branch holds under
    /// `refs/nanosb-out/`: a detached HEAD, stashes, other worktrees' HEADs.
    /// The sandbox may be removed next, and its disk with it. As the workload
    /// user, with no hooks.
    /// Returns what it could not take, and what git ignores there
    /// ([`ignored_entries`]).
    ///
    /// `quiet`: nothing else runs there any more.
    pub fn commit_guest(
        &self,
        client: &dyn Guest,
        kill: bool,
        quiet: bool,
    ) -> Result<(Vec<String>, String)> {
        let why = if kill { "kill" } else { "stop" };
        let quiet = if quiet { "quiet" } else { "" };
        let args = ["-c", COMMIT_GUEST, "sh", &self.target, why, quiet];
        let r = client
            .run("sh", &args, true)
            .map_err(|e| ws_error(format!("guest commit: exec: {e}")))?;
        if r.exit_code != 0 {
            let why = failure(&r.stderr, Some(r.exit_code));
            return Err(ws_error(format!("guest commit: {why}")));
        }
        // Paths as the project has them.
        let here = format!("{}/", self.target.trim_end_matches('/'));
        let left = left_lines(&r.stdout)
            .into_iter()
            .map(|l| {
                l.replace(&here, "")
                    .replace(&format!(" {}", self.target), " its top folder")
            })
            .collect();
        Ok((left, ignored_entries(&r.stdout)))
    }

    /// The last save before the VM ends. Commit and bring the branch and the rest
    /// to the project while programs still run, which takes the longest; then end
    /// them ([`Guest::quiesce`]) and do it once more for what they wrote meanwhile.
    /// Only the second one counts: after it nothing is written. A guest that can't
    /// be made quiet has the first in the project, but is not saved. One save at a
    /// time; it ends at the next step once [`Workspace::give_up`] was called.
    pub fn save(&self, client: &dyn Guest, kill: bool) -> Result<Saved> {
        // Where nothing would keep it, nothing is "saved".
        if let HostRepo::Snapshot { work_tree, .. } = &self.repo {
            let left = format!(
                "the project folder is no git repository, so nothing can be saved to it: {}",
                nanosb_platform::path::simplify(work_tree).display()
            );
            return Ok(Saved {
                left: vec![left],
                ..Saved::default()
            });
        }
        let _busy = self.take_over()?;
        self.progress.stop.store(false, Ordering::SeqCst);
        let _stopping = crate::runtime::workspace_fetch::Stopping::on(&self.progress);
        let first = self.commit_guest(client, kill, false);
        self.step()?;
        let first = first.and_then(|_| self.pull_guest(client));
        // What the second part need not bring again.
        let mut had = Vec::new();
        match first {
            Ok(dest) => {
                had.extend(self.brought(&dest)?.into_iter().map(|(_, id)| id));
                had.truncate(500);
            }
            Err(e) => debug!("the save while its programs run: {e}"),
        }
        self.step()?;
        let grace = if kill { KILL_GRACE } else { QUIET_GRACE };
        client.quiesce(grace).map_err(|e| {
            ws_error(format!(
                "its programs could not be ended first, and what they wrote last may be missing: {e}"
            ))
        })?;
        self.step()?;
        let (mut left, ignored) = self.commit_guest(client, kill, true)?;
        self.step()?;
        let dest = match self.pull_since(client, &had) {
            // The branch was moved back, or the project lost what came: all of it.
            Err(e) if !had.is_empty() => {
                debug!("the save of what is new: {e}");
                self.step()?;
                self.pull_guest(client)?
            }
            done => done?,
        };
        left.extend(self.left_behind());
        let head = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .0
            .clone();
        let head = head.unwrap_or_default();
        // Saved only as the project has it now.
        let mut c = self.repo.git();
        c.args(["rev-parse", "-q", "--verify", &dest]);
        if run(c, "").ok().as_deref().map(str::trim) != Some(head.as_str()) {
            return Err(ws_error(format!(
                "{dest} is not the sandbox's commit {head} that came"
            )));
        }
        let mut more = self.brought(&dest)?;
        more.retain(|(name, _)| *name != dest);
        Ok(Saved {
            head,
            to: dest,
            left,
            ignored,
            more,
        })
    }

    /// The turn of a save: an `auto_sync` round shares the bundle and the refs. One under
    /// way is ended at its next git, as the save brings everything itself. Until then this
    /// counts as progress, for as long as a command in the guest may take.
    fn take_over(&self) -> Result<std::sync::MutexGuard<'_, ()>> {
        let asked = self.give_ups.load(Ordering::SeqCst);
        let start = std::time::Instant::now();
        let mut told = 0;
        loop {
            // (Each time: a round that begins sets it back.)
            self.syncing.stop.store(true, Ordering::SeqCst);
            match self.busy.try_lock() {
                Ok(busy) => return Ok(busy),
                Err(std::sync::TryLockError::Poisoned(p)) => return Ok(p.into_inner()),
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
            // A give_up that came while this waits for its turn counts too.
            if self.give_ups.load(Ordering::SeqCst) != asked {
                return Err(ws_error("stopped".to_string()));
            }
            let waited = start.elapsed();
            if waited < SYNC_ENDS && waited.as_secs() > told {
                told = waited.as_secs();
                self.progress.moved.fetch_add(1, Ordering::SeqCst);
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Where all of the sandbox's work is in the project, its branch in `dest`, and the
    /// commits: once each.
    fn brought(&self, dest: &str) -> Result<Vec<(String, String)>> {
        use crate::runtime::workspace_fetch::commits_of;
        let head = self
            .state
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .0
            .clone();
        let mut all = vec![(dest.to_string(), head.unwrap_or_default())];
        let others = self.others.lock().unwrap_or_else(|p| p.into_inner());
        all.extend(others.iter().cloned());
        drop(others);
        let mut all = commits_of(&|| self.repo.git(), &all).map_err(ws_error)?;
        let mut seen = std::collections::HashSet::new();
        all.retain(|(_, id)| seen.insert(id.clone()));
        Ok(all)
    }

    /// What to tell the user of a save that did not bring everything: `why`,
    /// and what to do.
    pub fn unsaved_notice(&self, why: &str) -> String {
        let how = match self.repo {
            HostRepo::WorkTree(_) => "Save and remove in the desktop saves them without running its workload again; or start it, then stop it (a headless sandbox then runs its task again).",
            HostRepo::Snapshot { .. } => "start it and copy out what you need.",
        };
        format!("The sandbox's last changes to its workspace were not all brought back to the project ({why}). They are still in the sandbox: {how}")
    }

    fn step(&self) -> Result<()> {
        match self.progress.stop.load(Ordering::SeqCst) {
            true => Err(ws_error("stopped".to_string())),
            false => Ok(()),
        }
    }

    /// End a running [`Workspace::save`] and wait until it has, 15 s at most:
    /// every step ends at the next piece or git, and a save left running then
    /// writes nothing the project's refs don't check.
    pub fn give_up(&self) {
        self.give_ups.fetch_add(1, Ordering::SeqCst);
        self.progress.stop.store(true, Ordering::SeqCst);
        let until = std::time::Instant::now() + Duration::from_secs(15);
        while std::time::Instant::now() < until {
            if self.busy.try_lock().is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        warn!("the workspace's save did not end within 15 s");
    }

    /// How far a save got, by what the host did: contents copied, and the
    /// bundle as the host has read it so far. Never what the guest writes.
    pub fn moved(&self) -> u64 {
        let mut n = self.progress.moved.load(Ordering::SeqCst);
        let mut todo = vec![self.dir.with_file_name("ws-host")];
        while let Some(d) = todo.pop() {
            for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
                match e.metadata() {
                    Ok(m) if m.is_dir() => todo.push(e.path()),
                    Ok(m) => n = n.wrapping_add(m.len()),
                    Err(_) => {}
                }
            }
        }
        n
    }

    /// One `auto_sync` round: move whatever changed since the last round.
    pub fn sync_changes(&self, client: &dyn Guest) -> Result<()> {
        // Not while a save runs: it brings everything itself.
        let Ok(_busy) = self.busy.try_lock() else {
            return Ok(());
        };
        self.syncing.stop.store(false, Ordering::SeqCst);
        let _stopping = crate::runtime::workspace_fetch::Stopping::on(&self.syncing);
        let (last_guest, last_host) = self.state.lock().unwrap_or_else(|p| p.into_inner()).clone();
        if last_host.as_deref() != Some(self.host_refs()?.as_str()) {
            self.push_host(client)?;
        }
        if last_guest.as_deref() != Some(self.guest_head(client)?.1.as_str()) {
            self.pull_guest(client)?;
        }
        Ok(())
    }

    /// Both directions, unconditionally.
    pub fn sync(&self, client: &dyn Guest) -> Result<String> {
        self.push_host(client)?;
        self.pull_guest(client)
    }
}

/// The `auto_sync` watcher: runs until `stop` is set or the VM exits.
pub(super) fn watch(
    ws: Arc<Workspace>,
    sock: PathBuf,
    exited: Arc<Mutex<Option<i32>>>,
    stop: Arc<AtomicBool>,
) {
    std::thread::spawn(move || {
        let client = ExecClient::new(&sock).with_io_timeout(Duration::from_secs(30));
        // One that fails is tried less and less often, up to about once a minute.
        let mut failed = 0u32;
        let mut wait = 1u32;
        loop {
            std::thread::sleep(POLL);
            wait = wait.saturating_sub(1);
            if stop.load(Ordering::SeqCst)
                || exited.lock().unwrap_or_else(|p| p.into_inner()).is_some()
            {
                break;
            }
            if wait > 0 || !client.is_available() {
                continue;
            }
            match ws.sync_changes(&client) {
                Ok(()) => failed = 0,
                Err(e) => {
                    failed += 1;
                    wait = 1 << failed.min(5);
                    debug!("workspace auto-sync: {e}");
                }
            }
        }
        if !stop.load(Ordering::SeqCst) {
            warn!("workspace auto-sync stopped: the VM exited");
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    /// A guest that is a folder here: the commands run on this computer, with
    /// the shared folder's guest path replaced. `after` runs after each.
    struct Here<'a> {
        shared: PathBuf,
        after: &'a dyn Fn(&[&str]),
        quiet: &'a dyn Fn() -> std::result::Result<(), String>,
    }

    impl Guest for Here<'_> {
        fn run(
            &self,
            cmd: &str,
            args: &[&str],
            _: bool,
        ) -> std::result::Result<ExecResult, String> {
            let shared = self.shared.to_string_lossy().replace('\\', "/");
            let out = Command::new(cmd)
                .args(args.iter().map(|a| a.replace(WS_GUEST_DIR, &shared)))
                .output()
                .map_err(|e| e.to_string())?;
            (self.after)(args);
            Ok(ExecResult {
                exit_code: out.status.code().unwrap_or(-1),
                stdout: String::from_utf8_lossy(&out.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&out.stderr).into_owned(),
                duration_ms: 0,
            })
        }

        fn quiesce(&self, _: Duration) -> std::result::Result<(), String> {
            (self.quiet)()
        }
    }

    /// A project with one commit, and a sandbox's clone of it on `branch`.
    fn project_and_clone(tmp: &Path, branch: &str) -> (PathBuf, PathBuf) {
        let (src, clone) = (tmp.join("src"), tmp.join("clone"));
        std::fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        git(&src, &["commit", "-q", "--allow-empty", "-m", "one"]);
        let to = clone.display().to_string();
        git(&src, &["clone", "-q", ".", &to]);
        git(&clone, &["config", "user.name", "g"]);
        git(&clone, &["config", "user.email", "g@g"]);
        git(&clone, &["checkout", "-q", "-b", branch]);
        (src, clone)
    }

    /// The guest works in a folder that Git for Windows checked out with CRLF:
    /// nothing in it is changed to its git, and what it commits is only what it
    /// changed, with the line ends git has. With `input` as with `true`.
    #[test]
    fn a_checkout_with_crlf_is_unchanged_to_the_guest() {
        for setting in ["true", "input", "TRUE"] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path();
            git(src, &["init", "-q"]);
            git(src, &["config", "core.autocrlf", "false"]);
            for f in ["a", "b"] {
                std::fs::write(src.join(f), "1\n2\n").unwrap();
            }
            git(src, &["add", "-A"]);
            git(src, &["commit", "-q", "-m", "one"]);
            // As Git for Windows checks them out.
            git(src, &["config", "core.autocrlf", "true"]);
            for f in ["a", "b"] {
                std::fs::remove_file(src.join(f)).unwrap();
            }
            git(src, &["checkout", "-q", "--", "."]);
            assert_eq!(std::fs::read(src.join("a")).unwrap(), b"1\r\n2\r\n");
            // Their times and the like are others to the guest, so it looks inside.
            for f in ["a", "b"] {
                let file = std::fs::File::options()
                    .write(true)
                    .open(src.join(f))
                    .unwrap();
                let before = std::time::SystemTime::now() - Duration::from_secs(60);
                file.set_modified(before).unwrap();
            }
            git(src, &["config", "core.autocrlf", setting]);
            let env = folder_git_env(src, &HashMap::new());
            // The guest does not see the user's own settings.
            git(src, &["config", "--unset", "core.autocrlf"]);
            let guest = |args: &[&str], env: &Option<(String, String)>| {
                let mut c = HostRepo::WorkTree(src.to_path_buf()).git();
                c.args(["-c", "user.name=g", "-c", "user.email=g@g"]);
                c.args(args).envs(env.iter().cloned());
                c.env("GIT_CONFIG_GLOBAL", tmp.path().join("none"));
                c.env("GIT_CONFIG_NOSYSTEM", "1");
                run(c, "guest git").unwrap()
            };
            assert_eq!(guest(&["status", "--porcelain"], &None), " M a\n M b\n");
            assert_eq!(guest(&["status", "--porcelain"], &env), "", "{setting}");
            std::fs::write(src.join("a"), "1\r\n2\r\n3\r\n").unwrap();
            std::fs::write(src.join("c"), "new\n").unwrap();
            guest(&["add", "-A"], &env);
            guest(&["commit", "-q", "-m", "guest"], &env);
            assert_eq!(
                guest(&["show", "--name-only", "--format=", "HEAD"], &env),
                "a\nc\n"
            );
            assert_eq!(guest(&["show", "HEAD:a"], &env), "1\n2\n3\n", "{setting}");
        }
    }

    /// Only what is needed is set, and never over a setting of the user's own.
    #[test]
    fn the_guests_git_settings_leave_the_users_alone() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path();
        git(src, &["init", "-q"]);
        git(src, &["config", "core.autocrlf", "false"]);
        let set = |env: &[(&str, &str)]| {
            let env = env.iter().map(|(k, v)| (k.to_string(), v.to_string()));
            let set = folder_git_env(src, &env.collect());
            set.map(|(name, value)| {
                assert_eq!(name, "GIT_CONFIG_PARAMETERS");
                value
            })
        };
        assert_eq!(
            set(&[]).unwrap(),
            "'gc.auto=0' 'maintenance.auto=false'",
            "the files are as they are in git"
        );
        git(src, &["config", "core.autocrlf", "true"]);
        let all =
            "'gc.auto=0' 'maintenance.auto=false' 'core.autocrlf=input' 'core.safecrlf=false'";
        assert_eq!(set(&[]).unwrap(), all);
        // Another setting of theirs stays, in either way.
        let count = [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "user.name"),
            ("GIT_CONFIG_VALUE_0", "me"),
        ];
        assert_eq!(set(&count).unwrap(), all);
        let theirs = [("GIT_CONFIG_PARAMETERS", "'user.name'='me'")];
        assert_eq!(set(&theirs).unwrap(), format!("{all} 'user.name'='me'"));
        // The same setting: theirs counts.
        let same = [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "Core.AutoCRLF"),
            ("GIT_CONFIG_VALUE_0", "false"),
        ];
        assert!(!set(&same).unwrap().contains("autocrlf"));
        let same = [("GIT_CONFIG_PARAMETERS", "'core.autocrlf=false'")];
        assert_eq!(set(&same).unwrap().matches("autocrlf").count(), 1);
    }

    /// The agent commits while the sandbox is saved: after the guest was asked
    /// for its branch, before the bundle. That commit comes too, and the save
    /// is complete.
    #[test]
    fn a_commit_made_during_a_save_is_saved_too() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone) = project_and_clone(tmp.path(), "nanosb/0a0a0a0a");
        let mut p = project(&src);
        p.mount_point = "/work".into();
        let mut ws = Workspace::new(&p, "0a0a0a0a", &tmp.path().join("b")).unwrap();
        ws.target = clone.to_string_lossy().replace('\\', "/");
        std::fs::create_dir_all(&ws.dir).unwrap();
        std::fs::write(clone.join("first"), "1").unwrap();
        let commit = |args: &[&str]| {
            if args.contains(&"for-each-ref") && args.contains(&"refs/heads") {
                git(
                    &clone,
                    &["commit", "-q", "--allow-empty", "-m", "meanwhile"],
                );
            }
        };
        let guest = Here {
            shared: ws.dir.clone(),
            after: &commit,
            quiet: &|| Ok(()),
        };
        let Saved {
            head,
            to: dest,
            left,
            ..
        } = ws.save(&guest, false).unwrap();
        assert_eq!((dest.as_str(), left.len()), ("refs/nanosb/0a0a0a0a", 0));
        assert_eq!(git(&src, &["rev-parse", &dest]).trim(), head);
        let log = git(&src, &["log", "--format=%s", &dest]);
        assert!(
            log.ends_with("meanwhile\nnanosb: auto-save on sandbox stop\none\n"),
            "{log}"
        );
    }

    /// A project and its sandbox's clone, with the workspace that saves it.
    fn saved_case(tmp: &Path) -> (PathBuf, PathBuf, Workspace) {
        let (src, clone) = project_and_clone(tmp, "nanosb/0a0a0a0a");
        let mut ws = Workspace::new(&project(&src), "0a0a0a0a", &tmp.join("b")).unwrap();
        ws.target = clone.to_string_lossy().replace('\\', "/");
        ws.sandbox_dir = Some(tmp.join("sandbox"));
        std::fs::create_dir_all(tmp.join("sandbox")).unwrap();
        std::fs::create_dir_all(&ws.dir).unwrap();
        (src, clone, ws)
    }

    /// What a program writes until it is ended comes too: only what is saved after
    /// that counts. Where it can't be ended, nothing is saved, but what came before
    /// is in the project.
    #[test]
    fn what_is_written_during_a_save_is_saved_or_it_is_no_save() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, ws) = saved_case(tmp.path());
        std::fs::write(clone.join("first"), "1").unwrap();
        let ended = || {
            assert_eq!(git(&src, &["show", "refs/nanosb/0a0a0a0a:first"]), "1");
            std::fs::write(clone.join("last"), "2").unwrap();
            Ok(())
        };
        let guest = |quiet| Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet,
        };
        let saved = ws.save(&guest(&ended), false).unwrap();
        assert!(saved.left.is_empty(), "{:?}", saved.left);
        assert_eq!(git(&src, &["show", &format!("{}:last", saved.head)]), "2");

        std::fs::write(clone.join("first"), "3").unwrap();
        let goes_on = || Err("still running: node (7)".to_string());
        let why = ws.save(&guest(&goes_on), true).unwrap_err().to_string();
        assert!(why.contains("still running: node (7)"), "{why}");
        assert_eq!(git(&src, &["show", "refs/nanosb/0a0a0a0a:first"]), "3");
    }

    /// Each repository inside the project with work that no remote of its has is
    /// named, however deep it is and wherever that work is; also one git can't read.
    #[test]
    fn repositories_inside_with_work_of_their_own_are_named() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, clone, ws) = saved_case(tmp.path());
        let theirs = tmp.path().join("theirs");
        std::fs::create_dir(&theirs).unwrap();
        git(&theirs, &["init", "-q", "-b", "main"]);
        std::fs::write(theirs.join("f"), "f").unwrap();
        git(&theirs, &["add", "."]);
        git(&theirs, &["commit", "-q", "-m", "theirs"]);
        let from = theirs.display().to_string();
        let inside = |name: &str| {
            let dir = clone.join(name);
            std::fs::create_dir_all(dir.parent().unwrap()).unwrap();
            git(&theirs, &["clone", "-q", &from, &dir.display().to_string()]);
            dir
        };
        inside("clean");
        let on_none = inside("detached");
        git(&on_none, &["checkout", "-q", "--detach"]);
        git(&on_none, &["commit", "-q", "--allow-empty", "-m", "own"]);
        let stashed = inside("stashed");
        std::fs::write(stashed.join("f"), "own").unwrap();
        git(&stashed, &["stash", "-q"]);
        let deep = inside("1/2/3/4/5/6/7/8/9/10/deep");
        git(&deep, &["commit", "-q", "--allow-empty", "-m", "own"]);
        let broken = inside("broken");
        std::fs::write(broken.join(".git/HEAD"), "nonsense").unwrap();
        // The project's own worktree inside it is saved with it.
        git(&clone, &["worktree", "add", "-q", "wt", "-b", "other"]);
        std::fs::write(clone.join("wt/w"), "w").unwrap();
        let (mut left, _) = ws
            .commit_guest(
                &Here {
                    shared: ws.dir.clone(),
                    after: &|_| {},
                    quiet: &|| Ok(()),
                },
                false,
                false,
            )
            .unwrap();
        left.sort();
        let named =
            |name: &str| format!("the repository {name} inside it, which has work of its own");
        let mut want: Vec<String> = ["1/2/3/4/5/6/7/8/9/10/deep", "detached", "stashed"]
            .map(named)
            .to_vec();
        want.push("the repository broken inside it, which git can't read".to_string());
        want.sort();
        assert_eq!(left, want);
        assert_eq!(git(&clone, &["show", "other:w"]), "w");
    }

    /// What git ignores is named, the topmost first, with how many there are; the
    /// save is complete all the same.
    #[test]
    fn what_git_ignores_is_named() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, clone, ws) = saved_case(tmp.path());
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        assert_eq!(ws.save(&guest, false).unwrap().ignored, "");
        std::fs::write(clone.join(".gitignore"), "node_modules/\n.env\n*.log\n").unwrap();
        for dir in ["node_modules/a", "packages/web/node_modules"] {
            std::fs::create_dir_all(clone.join(dir)).unwrap();
            std::fs::write(clone.join(dir).join("x.js"), "x").unwrap();
        }
        std::fs::write(clone.join(".env"), "KEY=1").unwrap();
        std::fs::write(clone.join("packages/web/index.js"), "i").unwrap();
        std::fs::create_dir(clone.join("logs")).unwrap();
        std::fs::write(clone.join("logs/all.log"), "l").unwrap();
        for n in 0..4 {
            std::fs::write(clone.join(format!("packages/web/{n}.log")), "l").unwrap();
        }
        let saved = ws.save(&guest, false).unwrap();
        assert!(saved.left.is_empty(), "{:?}", saved.left);
        assert_eq!(
            saved.ignored,
            ".env, logs/, node_modules/, packages/web/0.log, packages/web/1.log and 3 more"
        );
    }

    /// The contents in Git LFS of every commit that came, on another branch and of a
    /// version changed again since too. One that the sandbox has and that does not
    /// come is work left there; one that it has not either is only told.
    #[test]
    fn contents_in_git_lfs_that_do_not_come_are_left() {
        use sha2::{Digest, Sha256};
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, ws) = saved_case(tmp.path());
        // By hand: no `git lfs` here. `stored`: what the sandbox's store has of it.
        let add = |path: &str, content: &str, stored: Option<&str>| {
            let oid: String = Sha256::digest(content)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect();
            let size = content.len();
            let text = format!(
                "version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize {size}\n"
            );
            std::fs::write(clone.join(path), text).unwrap();
            git(&clone, &["add", "."]);
            git(&clone, &["commit", "-q", "-m", path]);
            if let Some(stored) = stored {
                let dir = clone.join(".git/lfs/objects").join(&oid[..2]);
                let dir = dir.join(&oid[2..4]);
                std::fs::create_dir_all(&dir).unwrap();
                std::fs::write(dir.join(&oid), stored).unwrap();
            }
            src.join(".git/lfs/objects")
                .join(&oid[..2])
                .join(&oid[2..4])
                .join(&oid)
        };
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        let first = add("a.bin", "first", Some("first"));
        let second = add("a.bin", "second", Some("second"));
        git(&clone, &["checkout", "-q", "-b", "side"]);
        let side = add("side.bin", "side", Some("side"));
        git(&clone, &["checkout", "-q", "nanosb/0a0a0a0a"]);
        add("nowhere.bin", "nowhere", None);
        let saved = ws.save(&guest, false).unwrap();
        assert!(saved.left.is_empty(), "{:?}", saved.left);
        for (there, content) in [(first, "first"), (second, "second"), (side, "side")] {
            assert_eq!(std::fs::read_to_string(there).unwrap(), content);
        }
        let note = ws.note().unwrap();
        assert!(note.contains("nowhere.bin: only the pointer"), "{note}");
        // In its store, and not what it should be.
        add("bad.bin", "good", Some("evil"));
        let left = ws.save(&guest, false).unwrap().left;
        assert_eq!(left.len(), 1, "{left:?}");
        assert!(
            left[0].starts_with("bad.bin: ") && !left[0].contains("nowhere"),
            "{left:?}"
        );
    }

    /// A content that stayed behind counts as left until the project's store has it, also
    /// once the user merged its commit, and for a later start.
    #[test]
    fn contents_in_git_lfs_are_due_until_they_come() {
        use sha2::{Digest, Sha256};
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, _) = saved_case(tmp.path());
        let due = tmp.path().join("sandbox/lfs-due.json");
        let start = |id: &str| {
            let mut ws = Workspace::new(&project(&src), id, &tmp.path().join(id)).unwrap();
            ws.target = clone.to_string_lossy().replace('\\', "/");
            ws.sandbox_dir = Some(tmp.path().join("sandbox"));
            std::fs::create_dir_all(&ws.dir).unwrap();
            ws
        };
        let save = |ws: &Workspace| {
            let guest = Here {
                shared: ws.dir.clone(),
                after: &|_| {},
                quiet: &|| Ok(()),
            };
            ws.save(&guest, false).unwrap()
        };
        let oid: String = Sha256::digest("good")
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let text =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 4\n");
        std::fs::write(clone.join("a.bin"), text).unwrap();
        let place = |repo: &Path| {
            let dir = repo.join(".git/lfs/objects").join(&oid[..2]);
            dir.join(&oid[2..4]).join(&oid)
        };
        std::fs::create_dir_all(place(&clone).parent().unwrap()).unwrap();
        std::fs::write(place(&clone), "evil").unwrap();
        let saved = save(&start("0a0a0a0a"));
        assert!(saved.left[0].starts_with("a.bin: "), "{:?}", saved.left);

        git(&src, &["merge", "-q", &saved.to]);
        for id in ["0b0b0b0b", "0c0c0c0c"] {
            let left = save(&start(id)).left;
            assert!(
                left.len() == 1 && left[0].starts_with("a.bin: "),
                "{left:?}"
            );
        }
        std::fs::write(place(&clone), "good").unwrap();
        let left = save(&start("0d0d0d0d")).left;
        assert!(left.is_empty(), "{left:?}");
        assert_eq!(std::fs::read_to_string(place(&src)).unwrap(), "good");
        assert!(!due.exists());
    }

    /// The part of a save after the programs ended brings only what is new, on every
    /// ref; and all of it where the branch was moved back meanwhile.
    #[test]
    fn the_second_part_of_a_save_brings_only_what_is_new() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, ws) = saved_case(tmp.path());
        // What can't be packed small.
        let mut noise = Vec::with_capacity(1 << 20);
        let mut x = 0x9e37_79b9_7f4a_7c15u64;
        while noise.len() < 1 << 20 {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            noise.extend(x.to_le_bytes());
        }
        std::fs::write(clone.join("noise"), noise).unwrap();
        git(&clone, &["add", "."]);
        git(&clone, &["commit", "-q", "-m", "noise"]);
        git(&clone, &["branch", "side"]);
        let sizes = Mutex::new(Vec::new());
        let bundle = ws.dir.join(OUT);
        let after = |args: &[&str]| {
            if args.contains(&"bundle") {
                sizes
                    .lock()
                    .unwrap()
                    .push(std::fs::metadata(&bundle).map_or(0, |m| m.len()));
            }
        };
        let wt = tmp.path().join("wt").display().to_string();
        let last = || {
            std::fs::write(clone.join("last"), "l").unwrap();
            git(&clone, &["worktree", "add", "-q", &wt, "side"]);
            git(&clone, &["branch", "at-the-tip"]);
            std::fs::write(tmp.path().join("wt/on-side"), "s").unwrap();
            Ok(())
        };
        let guest = Here {
            shared: ws.dir.clone(),
            after: &after,
            quiet: &last,
        };
        let saved = ws.save(&guest, false).unwrap();
        assert!(saved.left.is_empty(), "{:?}", saved.left);
        let sizes = sizes.into_inner().unwrap();
        assert!(sizes.len() == 2 && sizes[0] > 1 << 20, "{sizes:?}");
        assert!(sizes[1] < 10_000, "{sizes:?}");
        assert_eq!(git(&src, &["show", &format!("{}:last", saved.to)]), "l");
        let [(side, id)] = &saved.more[..] else {
            panic!("{:?}", saved.more);
        };
        assert!(side.ends_with("/branch/side"), "{side}");
        assert_eq!(git(&src, &["show", &format!("{side}:on-side")]), "s");
        assert_eq!(git(&src, &["rev-parse", side]).trim(), id);

        let back = || {
            git(&clone, &["reset", "-q", "--hard", "HEAD~2"]);
            git(&clone, &["branch", "-D", "-q", "at-the-tip"]);
            Ok(())
        };
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &back,
        };
        let saved = ws.save(&guest, false).unwrap();
        assert_eq!(saved.head, git(&clone, &["rev-parse", "HEAD"]).trim());
        assert_eq!(git(&src, &["rev-parse", &saved.to]).trim(), saved.head);
    }

    /// Changes git was told not to look at are named; a git killed in the middle leaves
    /// a lock that does not stop the save.
    #[test]
    fn hidden_changes_are_named_and_old_locks_go() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, clone, ws) = saved_case(tmp.path());
        for f in ["skip", "assume", "same", "a b"] {
            std::fs::write(clone.join(f), "1").unwrap();
        }
        git(&clone, &["add", "."]);
        git(&clone, &["commit", "-q", "-m", "files"]);
        git(
            &clone,
            &["update-index", "--skip-worktree", "skip", "same", "a b"],
        );
        git(&clone, &["update-index", "--assume-unchanged", "assume"]);
        let guest = |quiet| Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet,
        };
        let left = ws.save(&guest(&|| Ok(())), false).unwrap().left;
        assert!(left.is_empty(), "{left:?}");
        for f in ["skip", "assume", "a b"] {
            std::fs::write(clone.join(f), "2").unwrap();
        }
        let killed = || {
            std::fs::write(clone.join("new"), "n").unwrap();
            std::fs::write(clone.join(".git/index.lock"), "").unwrap();
            std::fs::write(clone.join(".git/HEAD.lock"), "").unwrap();
            Ok(())
        };
        let saved = ws.save(&guest(&killed), false).unwrap();
        let said = |f: &str| {
            format!(
                "the changes in the file {f}, which git was told not to look at (skip-worktree)"
            )
        };
        assert_eq!(saved.left, ["a b", "assume", "skip"].map(said));
        assert_eq!(git(&clone, &["show", "HEAD:new"]), "n");
    }

    /// Side work that an earlier run saved is in the record of every later one: once its
    /// ref is deleted, that says that it is on the sandbox's disk alone.
    #[test]
    fn side_work_of_an_earlier_run_stays_on_the_record() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, _) = saved_case(tmp.path());
        let run = |id: &str| {
            let mut ws = Workspace::new(&project(&src), id, &tmp.path().join(id)).unwrap();
            ws.target = clone.to_string_lossy().replace('\\', "/");
            ws.sandbox_dir = Some(tmp.path().join("sandbox"));
            std::fs::create_dir_all(&ws.dir).unwrap();
            let guest = Here {
                shared: ws.dir.clone(),
                after: &|_| {},
                quiet: &|| Ok(()),
            };
            ws.save(&guest, false).unwrap()
        };
        let own = |branch: &str| {
            git(&clone, &["checkout", "-q", "-b", branch]);
            git(&clone, &["commit", "-q", "--allow-empty", "-m", branch]);
            let id = git(&clone, &["rev-parse", "HEAD"]).trim().to_string();
            git(&clone, &["checkout", "-q", "nanosb/0a0a0a0a"]);
            id
        };
        let side = own("side");
        let ids = |s: &Saved| s.more.iter().map(|m| m.1.clone()).collect::<Vec<_>>();
        let first = run("0a0a0a0a");
        assert_eq!(ids(&first), [side.as_str()]);
        let folder = first.more[0].0.strip_suffix("branch/side").unwrap();
        // (By an earlier version, which had one folder for each branch name.)
        let older = "refs/nanosb-more/0a0a0a0a/stash-0";
        git(&src, &["update-ref", older, "HEAD"]);
        // Nothing new in it, and a second branch: both are on the record.
        assert_eq!(ids(&run("0b0b0b0b")), [side.as_str()]);
        let second = own("second");
        let third = run("0c0c0c0c");
        assert_eq!(ids(&third).len(), 2, "{:?}", third.more);
        assert!(ids(&third).contains(&second) && ids(&third).contains(&side));
        for (name, id) in &third.more {
            assert_eq!(git(&src, &["rev-parse", name]).trim(), id);
        }
        // The user deletes it: the next save brings it again.
        git(&src, &["update-ref", "-d", &format!("{folder}branch/side")]);
        let on = |id: &str| git(&src, &["for-each-ref", "--contains", id]);
        assert_eq!(on(&side), "");
        run("0d0d0d0d");
        assert!(on(&side).contains("branch/side"));
        // What the user merged is the user's own.
        git(&src, &["merge", "-q", "--ff-only", &second]);
        git(
            &src,
            &["update-ref", "-d", &format!("{folder}branch/second")],
        );
        assert_eq!(ids(&run("0e0e0e0e")), [side]);
        git(&src, &["rev-parse", "-q", "--verify", older]);
    }

    /// A commit only a tag holds comes along; the project's own tags do not count as
    /// the sandbox's work.
    #[test]
    fn a_commit_only_a_tag_holds_comes_along() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, ws) = saved_case(tmp.path());
        git(&src, &["checkout", "-q", "--detach"]);
        git(&src, &["commit", "-q", "--allow-empty", "-m", "release"]);
        git(&src, &["tag", "v1"]);
        git(&src, &["checkout", "-q", "main"]);
        git(&clone, &["fetch", "-q", "--tags"]);
        git(&clone, &["checkout", "-q", "--detach"]);
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "own"]);
        git(&clone, &["tag", "-a", "-m", "keep", "keep/this"]);
        let own = git(&clone, &["rev-parse", "HEAD"]);
        git(&clone, &["checkout", "-q", "nanosb/0a0a0a0a"]);
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        assert!(ws.save(&guest, false).unwrap().left.is_empty());
        let more = git(
            &src,
            &["for-each-ref", "--format=%(refname)", "refs/nanosb-more"],
        );
        assert!(more.trim().ends_with("/tag/keep/this"), "{more}");
        let came = git(&src, &["rev-parse", &format!("{}^{{commit}}", more.trim())]);
        assert_eq!(came, own);
        assert_eq!(git(&src, &["tag"]).trim(), "v1");
    }

    /// A clone an earlier start made, on a branch of another name than this
    /// start's: each save goes on in the ref of the first one.
    #[test]
    fn a_later_start_saves_to_the_ref_of_the_first() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone) = project_and_clone(tmp.path(), "nanosb/0a0a0a0a");
        for (n, id) in ["0a0a0a0a", "0b0b0b0b", "0c0c0c0c"].iter().enumerate() {
            let mut ws = Workspace::new(&project(&src), id, &tmp.path().join(id)).unwrap();
            ws.target = clone.to_string_lossy().replace('\\', "/");
            std::fs::create_dir_all(&ws.dir).unwrap();
            git(&clone, &["commit", "-q", "--allow-empty", "-m", "more"]);
            let guest = Here {
                shared: ws.dir.clone(),
                after: &|_| {},
                quiet: &|| Ok(()),
            };
            let dest = ws.save(&guest, false).unwrap().to;
            assert_eq!(dest, "refs/nanosb/0a0a0a0a");
            let count = git(&src, &["rev-list", "--count", &dest]);
            assert_eq!(count.trim(), (n + 2).to_string());
        }
        let refs = git(
            &src,
            &["for-each-ref", "--format=%(refname)", "refs/nanosb"],
        );
        assert_eq!(refs.trim(), "refs/nanosb/0a0a0a0a");
    }

    /// A ref in a command is always a plain name: a branch of any other name is saved to
    /// the sandbox's own ref, at every save, and other work to plain names as well.
    #[test]
    fn a_branch_with_an_odd_name_is_saved_to_a_plain_ref() {
        // (Windows has no file with a `|` in its name.)
        let odd = match cfg!(windows) {
            true => "x;curl${IFS}y&sh",
            false => "x;curl${IFS}y|sh",
        };
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, ws) = saved_case(tmp.path());
        // The agent's: the sandbox's own branch is gone.
        git(&clone, &["branch", "-m", odd]);
        git(&clone, &["branch", &format!("side/{odd}")]);
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        let mut first = None;
        for text in ["one", "two"] {
            git(&clone, &["commit", "-q", "--allow-empty", "-m", text]);
            git(&clone, &["checkout", "-q", &format!("side/{odd}")]);
            let side = format!("side {text}");
            git(&clone, &["commit", "-q", "--allow-empty", "-m", &side]);
            git(&clone, &["checkout", "-q", odd]);
            let saved = ws.save(&guest, false).unwrap();
            assert!(saved.left.is_empty(), "{:?}", saved.left);
            assert_eq!(saved.head, git(&clone, &["rev-parse", odd]).trim());
            assert_eq!(saved.more.len(), 1, "{:?}", saved.more);
            for name in [&saved.to, &saved.more[0].0] {
                assert!(nanosb_platform::shell::is_plain(name), "{name}");
            }
            let note = ws.note().unwrap();
            assert!(
                note.contains(&format!("`git merge {}`", saved.to)),
                "{note}"
            );
            assert!(!note.contains(';'), "{note}");
            assert_eq!(first.get_or_insert(saved.to.clone()), &saved.to);
        }
        let refs = git(&src, &["for-each-ref", "refs/nanosb", "refs/nanosb-more"]);
        assert_eq!(refs.lines().count(), 2, "{refs}");
    }

    /// Two sandboxes of one project whose branches have names that the disk may take for
    /// one, or the same name, each with a stash and a detached HEAD: every save leaves the
    /// work of both on refs, the same number at each save, also after the user deleted the
    /// ref of the first one's branch.
    #[test]
    fn two_sandboxes_never_share_a_ref() {
        for branches in [["Fix", "fix"], ["fix", "fix"], ["a", "a/b"]] {
            let tmp = tempfile::tempdir().unwrap();
            let src = tmp.path().join("src");
            std::fs::create_dir_all(&src).unwrap();
            git(&src, &["init", "-q", "-b", "main"]);
            std::fs::write(src.join("f"), "f").unwrap();
            git(&src, &["add", "."]);
            git(&src, &["commit", "-q", "-m", "one"]);
            let sandbox = |n: usize| {
                let dir = tmp.path().join(format!("sb{n}"));
                let clone = tmp.path().join(format!("clone{n}"));
                std::fs::create_dir_all(&dir).unwrap();
                git(&src, &["clone", "-q", ".", &clone.display().to_string()]);
                for (key, value) in [("user.name", "g"), ("user.email", "g@g")] {
                    git(&clone, &["config", key, value]);
                }
                git(&clone, &["checkout", "-q", "-b", branches[n]]);
                let mut p = project(&src);
                p.branch = Some(branches[n].to_string());
                let mut ws = Workspace::new(&p, "id", &dir.join("b")).unwrap();
                ws.target = clone.to_string_lossy().replace('\\', "/");
                ws.sandbox_dir = Some(dir);
                std::fs::create_dir_all(&ws.dir).unwrap();
                (clone, ws)
            };
            let both = [sandbox(0), sandbox(1)];
            let work = |n: usize, text: &str| -> Vec<String> {
                let clone = &both[n].0;
                let own = format!("{text} of {n}");
                git(clone, &["checkout", "-q", branches[n]]);
                git(clone, &["commit", "-q", "--allow-empty", "-m", &own]);
                let head = git(clone, &["rev-parse", "HEAD"]);
                std::fs::write(clone.join("f"), &own).unwrap();
                git(clone, &["stash", "-q"]);
                let stash = git(clone, &["rev-parse", "refs/stash"]);
                git(clone, &["checkout", "-q", "--detach"]);
                git(clone, &["commit", "-q", "--allow-empty", "-m", "on none"]);
                let none = git(clone, &["rev-parse", "HEAD"]);
                [head, stash, none].map(|id| id.trim().to_string()).to_vec()
            };
            let save = |n: usize| {
                let ws = &both[n].1;
                let guest = Here {
                    shared: ws.dir.clone(),
                    after: &|_| {},
                    quiet: &|| Ok(()),
                };
                let saved = ws.save(&guest, false).unwrap();
                assert!(saved.left.is_empty(), "{branches:?}: {:?}", saved.left);
                let mut at = saved.more;
                at.insert(0, (saved.to, saved.head));
                at
            };
            let there = |at: &[(String, String)], made: &[String]| {
                for id in made {
                    let known = at.iter().find(|(_, i)| i == id);
                    let (name, _) = known.unwrap_or_else(|| panic!("{id} is not in {at:?}"));
                    assert_eq!(git(&src, &["rev-parse", name]).trim(), id, "{name}");
                }
            };
            let count = || {
                let refs = ["for-each-ref", "refs/nanosb", "refs/nanosb-more"];
                git(&src, &refs).lines().count()
            };
            let (one, two) = (work(0, "one"), work(1, "one"));
            let (first, second) = (save(0), save(1));
            there(&first, &one);
            there(&second, &two);
            for (name, _) in &first {
                let same = |(other, _): &(String, String)| other.eq_ignore_ascii_case(name);
                assert!(!second.iter().any(same), "{name}");
            }
            // Nothing new: they stay as they are, whoever saves last.
            let before = count();
            for _ in 0..2 {
                there(&save(0), &one);
                there(&save(1), &two);
            }
            assert_eq!(count(), before, "{branches:?}");
            there(&first, &one);

            // The user deletes the first one's.
            git(&src, &["update-ref", "-d", &first[0].0]);
            let more = work(1, "two");
            let second = save(1);
            there(&second, &more);
            let first = save(0);
            there(&first, &one);
            there(&second, &more);
        }
    }

    /// A fork has the same work, and saves it to refs of its own: it is there also once
    /// those of the first sandbox are gone.
    #[test]
    fn a_fork_saves_the_same_work_to_refs_of_its_own() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, first) = saved_case(tmp.path());
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "work"]);
        git(&clone, &["checkout", "-q", "-b", "side"]);
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "side"]);
        git(&clone, &["checkout", "-q", "nanosb/0a0a0a0a"]);
        let save = |ws: &Workspace| {
            let guest = Here {
                shared: ws.dir.clone(),
                after: &|_| {},
                quiet: &|| Ok(()),
            };
            let saved = ws.save(&guest, false).unwrap();
            assert!(saved.left.is_empty(), "{:?}", saved.left);
            let mut at = saved.more;
            at.push((saved.to, saved.head));
            at
        };
        let theirs = save(&first);
        let dir = tmp.path().join("fork");
        std::fs::create_dir_all(&dir).unwrap();
        let record = crate::runtime::workspace_fetch::Place::FILE;
        std::fs::copy(tmp.path().join("sandbox").join(record), dir.join(record)).unwrap();
        let mut fork = Workspace::new(&project(&src), "0a0a0a0a", &dir.join("b")).unwrap();
        fork.target = first.target.clone();
        fork.sandbox_dir = Some(dir);
        std::fs::create_dir_all(&fork.dir).unwrap();
        assert!(!first.note().unwrap_or_default().contains("not as"));
        let own = save(&fork);
        // It is told that its branch is not where its name says.
        let (note, at) = (fork.note().unwrap(), &own[1].0);
        let start = |ws: &Workspace| ws.saved_elsewhere();
        assert_eq!(start(&first), None);
        assert!(note.starts_with(&start(&fork).unwrap()), "{note}");
        assert!(note.contains(&format!("`git merge {at}`")), "{note}");
        assert!(note.contains("not as refs/nanosb/0a0a0a0a"), "{note}");
        assert_eq!((theirs.len(), own.len()), (2, 2), "{own:?}");
        for (name, _) in &theirs {
            git(&src, &["update-ref", "-d", name]);
        }
        // Not told any more once the user has it, or deleted it.
        git(&src, &["branch", "merged", at]);
        assert_eq!(start(&fork), None);
        git(&src, &["branch", "-q", "-D", "merged"]);
        assert!(start(&fork).is_some());
        for (name, id) in &own {
            assert_eq!(git(&src, &["rev-parse", name]).trim(), id, "{name}");
        }
    }

    /// A project with 20,000 tags is kept in step too: the list of its refs is long.
    #[test]
    fn auto_sync_goes_on_with_many_tags() {
        let tmp = tempfile::tempdir().unwrap();
        let (src, clone, ws) = saved_case(tmp.path());
        for repo in [&src, &clone] {
            crate::runtime::workspace_fetch::many_tags(&|| Command::new("git"), repo, tmp.path());
        }
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        for text in ["one", "two"] {
            for repo in [&src, &clone] {
                git(repo, &["commit", "-q", "--allow-empty", "-m", text]);
            }
            ws.sync_changes(&guest).unwrap();
            let id = |repo: &Path, name: &str| git(repo, &["rev-parse", name]);
            assert_eq!(id(&clone, "refs/remotes/host/main"), id(&src, "main"));
            assert_eq!(id(&src, "refs/nanosb/0a0a0a0a"), id(&clone, "HEAD"));
        }
    }

    /// A stop does not wait for a round of `auto_sync` to its end: that is ended at its
    /// next command, and counts as progress until then.
    #[test]
    fn a_save_takes_over_from_auto_sync() {
        let tmp = tempfile::tempdir().unwrap();
        let (_, clone, ws) = saved_case(tmp.path());
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "new"]);
        let began = std::sync::Barrier::new(2);
        let commands = std::sync::atomic::AtomicU64::new(0);
        let slow = |_: &[&str]| {
            // The first command of the round takes a while.
            if commands.fetch_add(1, Ordering::SeqCst) == 0 {
                began.wait();
                std::thread::sleep(Duration::from_millis(2500));
            }
        };
        std::thread::scope(|s| {
            let round = s.spawn(|| {
                let guest = Here {
                    shared: ws.dir.clone(),
                    after: &slow,
                    quiet: &|| Ok(()),
                };
                ws.sync_changes(&guest)
            });
            began.wait();
            let before = ws.moved();
            let waits = s.spawn(|| {
                std::thread::sleep(Duration::from_millis(2200));
                ws.moved()
            });
            let guest = Here {
                shared: ws.dir.clone(),
                after: &|_| {},
                quiet: &|| Ok(()),
            };
            assert!(ws.save(&guest, false).unwrap().left.is_empty());
            assert!(waits.join().unwrap() > before);
            let why = round.join().unwrap().unwrap_err().to_string();
            assert!(why.contains("stopped"), "{why}");
        });
        assert_eq!(commands.load(Ordering::SeqCst), 1);
        // The next round is not ended.
        git(&clone, &["commit", "-q", "--allow-empty", "-m", "newer"]);
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        ws.sync_changes(&guest).unwrap();
    }

    /// A copy of a folder that is no repository has nowhere to go: its save says
    /// so, and never that it was saved.
    #[test]
    fn a_copy_of_a_plain_folder_is_never_saved() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        std::fs::write(src.join("a.txt"), "a").unwrap();
        let ws = Workspace::new(&project(&src), "id", &tmp.path().join("b")).unwrap();
        ws.bundle_host().unwrap();
        let guest = Here {
            shared: ws.dir.clone(),
            after: &|_| {},
            quiet: &|| Ok(()),
        };
        let Saved {
            head,
            to: dest,
            left,
            ..
        } = ws.save(&guest, false).unwrap();
        assert_eq!((head.as_str(), dest.as_str()), ("", ""));
        assert!(left[0].contains("no git repository"), "{left:?}");
        let said = ws.unsaved_notice(&left[0]);
        assert!(said.contains("copy out what you need"), "{said}");
    }

    #[test]
    fn a_git_that_is_too_old_is_named() {
        for new in [
            "git version 2.31.0",
            "git version 2.45.1.windows.1\n",
            "git version 3.0.0",
            "git version 2.50.1 (Apple Git-155)",
            "nonsense",
        ] {
            assert_eq!(too_old(new), None, "{new}");
        }
        let why = too_old("git version 2.28.0.windows.1").unwrap();
        assert!(
            why.contains("2.28.0.windows.1") && why.contains("2.31"),
            "{why}"
        );
        assert!(too_old("git version 1.9.5").is_some());
    }

    /// A save that fails says why, also where git said nothing.
    #[test]
    fn a_failed_command_never_says_nothing() {
        assert_eq!(failure(" fatal: x\n", Some(128)), "fatal: x");
        assert!(failure("", Some(1)).contains("exit code 1"));
        assert!(!failure(" ", None).is_empty());
    }

    /// The guest's save commits what is not committed in every worktree, with
    /// no hooks, and marks a stash. Run by Git for Windows' `sh`, as the guest's.
    #[test]
    fn the_guest_save_commits_every_worktree_and_marks_the_rest() {
        let tmp = tempfile::tempdir().unwrap();
        let repo = tmp.path().join("r");
        std::fs::create_dir(&repo).unwrap();
        git(&repo, &["init", "-q", "-b", "nanosb/x"]);
        git(&repo, &["commit", "-q", "--allow-empty", "-m", "i"]);
        let wt = tmp.path().join("wt").display().to_string();
        git(&repo, &["worktree", "add", "-q", &wt, "-b", "other"]);
        std::fs::write(tmp.path().join("wt/w"), "w").unwrap();
        std::fs::write(repo.join("s"), "s").unwrap();
        git(&repo, &["add", "s"]);
        git(&repo, &["stash", "-q"]);
        std::fs::write(repo.join("u"), "u").unwrap();
        let hooks = repo.join(".git/hooks");
        std::fs::create_dir_all(&hooks).unwrap();
        std::fs::write(hooks.join("pre-commit"), "#!/bin/sh\nexit 1\n").unwrap();
        // A repository inside it with work of its own, which is named.
        let inner = repo.join("inner");
        std::fs::create_dir(&inner).unwrap();
        git(&inner, &["init", "-q"]);
        std::fs::write(inner.join("x"), "x").unwrap();
        let out = Command::new("sh")
            .args(["-c", COMMIT_GUEST, "sh"])
            .arg(&repo)
            .args(["kill", "quiet"])
            .output()
            .unwrap();
        assert!(out.status.success());
        let left = left_lines(&String::from_utf8_lossy(&out.stdout));
        assert_eq!(
            left,
            ["the repository inner inside it, which has work of its own"]
        );
        let said = git(&repo, &["log", "-1", "--format=%s"]);
        assert_eq!(said.trim(), "nanosb: auto-save on sandbox kill");
        // All but the repository inside it, which git can't add (it has no
        // commit) and which is named above.
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "?? inner/");
        assert_eq!(
            git(&repo, &["show", "--name-only", "--format=", "HEAD"]).trim(),
            "u"
        );
        assert!(git(&repo, &["-C", &wt, "status", "--porcelain"])
            .trim()
            .is_empty());
        let marked = git(
            &repo,
            &["for-each-ref", "--format=%(refname)", "refs/nanosb-out"],
        );
        assert_eq!(marked.trim(), "refs/nanosb-out/stash-0");
    }

    fn project(path: &Path) -> ProjectConfig {
        ProjectConfig {
            path: path.to_path_buf(),
            branch: None,
            mount_point: "/work".into(),
            auto_sync: false,
        }
    }

    fn git(dir: &Path, args: &[&str]) -> String {
        let mut c = HostRepo::WorkTree(dir.to_path_buf()).git();
        c.args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args);
        run(c, "test git").unwrap()
    }

    #[test]
    fn guest_fetch_gives_git_back_to_the_clone_owner() {
        let v = guest_git_as_owner("/work", &["fetch", "-q", "/b"]);
        assert_eq!(v[0], "-c");
        assert!(v[1].contains("chown -R") && v[1].contains(".git"), "{v:?}");
        assert_eq!(&v[2..4], ["sh", "/work"]);
        assert_eq!(
            &v[4..],
            ["-c", "safe.directory=*", "-C", "/work", "fetch", "-q", "/b"]
        );
    }

    #[test]
    fn branch_defaults_to_the_sandbox_id() {
        let tmp = tempfile::tempdir().unwrap();
        let p = project(tmp.path());
        assert_eq!(branch_name(&p, "0123456789abcdef"), "nanosb/01234567");
        let named = ProjectConfig {
            branch: Some("feature/x".into()),
            ..p
        };
        assert_eq!(branch_name(&named, "id"), "feature/x");
    }

    #[test]
    fn a_relative_mount_point_or_bad_branch_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let mut p = project(tmp.path());
        p.mount_point = "work".into();
        assert!(Workspace::new(&p, "id", tmp.path()).is_err());
        let mut p = project(tmp.path());
        p.branch = Some("bad..name".into());
        assert!(Workspace::new(&p, "id", tmp.path()).is_err());
    }

    #[test]
    fn a_git_project_is_bundled_as_is() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q"]);
        std::fs::write(src.join("a.txt"), "a").unwrap();
        git(&src, &["add", "-A"]);
        git(&src, &["commit", "-q", "-m", "one"]);
        let ws = Workspace::new(&project(&src), "abcdef0123", &tmp.path().join("b")).unwrap();
        assert!(matches!(ws.repo, HostRepo::WorkTree(_)));
        ws.bundle_host().unwrap();
        let seed = ws.dir.join(SEED);
        let heads = git(&src, &["bundle", "list-heads", seed.to_str().unwrap()]);
        assert!(heads.contains("HEAD"), "{heads}");
        assert!(ws.guest_plan().contains("\"branch\":\"nanosb/abcdef01\""));
    }

    #[test]
    fn a_project_without_commits_is_an_error() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q"]);
        let ws = Workspace::new(&project(&src), "id", &tmp.path().join("b")).unwrap();
        assert!(ws.bundle_host().is_err());
    }

    #[test]
    fn a_non_git_project_is_snapshotted_without_touching_it() {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir_all(src.join("node_modules")).unwrap();
        std::fs::write(src.join("a.txt"), "a").unwrap();
        std::fs::write(src.join("node_modules").join("x.js"), "x").unwrap();
        let b = tmp.path().join("b");
        let ws = Workspace::new(&project(&src), "id", &b).unwrap();
        assert!(matches!(ws.repo, HostRepo::Snapshot { .. }));
        ws.bundle_host().unwrap();
        assert!(!src.join(".git").exists());
        let files = {
            let mut c = ws.repo.git();
            c.args(["ls-files"]);
            run(c, "ls").unwrap()
        };
        assert_eq!(files.trim(), "a.txt");
        // Unchanged project: no new commit.
        let head = |ws: &Workspace| {
            let mut c = ws.repo.git();
            c.args(["rev-parse", "HEAD"]);
            run(c, "head").unwrap()
        };
        let h1 = head(&ws);
        ws.bundle_host().unwrap();
        assert_eq!(h1, head(&ws));
        std::fs::write(src.join("b.txt"), "b").unwrap();
        ws.bundle_host().unwrap();
        assert_ne!(h1, head(&ws));
    }
}
