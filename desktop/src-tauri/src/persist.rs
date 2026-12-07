//! Persistence and reattach: closing the app never kills sandboxes, and
//! reopening rebuilds the grid from `$NANOSB_HOME/desktop/workspace.json`
//! and reattaches every live sandbox (spec §1, §4.3, §10).
//!
//! - [`PersistedWorkspace`] is the file (`version: 1`), written atomically
//!   (tmp + fsync + rename) by a debounced background [`Persister`] and
//!   flushed on exit. A corrupt or unknown-version file is moved to
//!   `workspace.json.bak` and the app starts empty ([`load`]).
//! - [`restore_panes`] runs once the runtime is available: a running sandbox
//!   is reattached (its terminal reopens), a stopped one shows as exited, and
//!   one that no longer exists is dropped — never a hung pane.
//! - [`reconcile_orphans`] tears down project clones whose sandbox is gone
//!   (the same teardown `/kill` runs), only for projects the desktop knows.

use std::collections::HashSet;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use nanosb_client::SandboxClient;
use nanosb_host::gitcmd::{has_real_git_dir, host_git};
use sandbox::{GitRepo, ProjectLayout, ProjectMount};
use serde::{Deserialize, Serialize};

use crate::commands::workspace::Workspace;
use crate::error::{ApiError, ApiErrorCode};
use crate::store::PaneMode;

/// The only `workspace.json` schema this build reads and writes.
pub const SCHEMA_VERSION: u32 = 1;
pub const WORKSPACE_FILE: &str = "workspace.json";
/// Projects the desktop has opened (written by the New agent flow).
pub const RECENT_FILE: &str = "recent.json";

/// A restored pane waits in this `Loading` step until the runtime answers.
/// The WebView does not open its terminal while a pane is in this step.
pub const WAITING_STEP: &str = "Waiting for runtime";
/// A restored pane whose sandbox is alive: the WebView opens its terminal.
pub const REATTACH_STEP: &str = "Reattaching terminal";

/// Debounce for writes after a change.
pub const DEBOUNCE: Duration = Duration::from_millis(250);

/// `$NANOSB_HOME/desktop`.
pub fn desktop_dir(home: &Path) -> PathBuf {
    home.join("desktop")
}

// ── The file ──────────────────────────────────────────────────────────────

/// `workspace.json`: panes in creation order and the layout state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedWorkspace {
    pub version: u32,
    pub panes: Vec<PersistedPane>,
    pub focused: Option<u32>,
    pub zoomed: Option<u32>,
    /// Hidden pane ids, oldest hidden first.
    pub hidden: Vec<u32>,
}

impl Default for PersistedWorkspace {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            panes: Vec::new(),
            focused: None,
            zoomed: None,
            hidden: Vec::new(),
        }
    }
}

/// One saved pane. Status is not saved: it is re-derived from the sandbox.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedPane {
    pub id: u32,
    pub sandbox: String,
    #[serde(default)]
    pub agent: Option<String>,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub mode: PaneMode,
    #[serde(default)]
    pub model: Option<String>,
    /// Host project path, when the sandbox mounts one.
    #[serde(default)]
    pub project: Option<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The pane's project clone, so `/kill` after a relaunch still tears it
    /// down.
    #[serde(default)]
    pub project_clone: Option<PersistedClone>,
}

/// A [`ProjectMount`] in saved form (`ProjectMount` itself is not
/// serializable). Enough to rebuild it for `teardown()`: the source repo, the
/// clone dir (its name is the short id), the branches and the `/diff` base.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedClone {
    pub source_path: PathBuf,
    pub layout: PersistedLayout,
    pub worktree_base: Option<PathBuf>,
    /// `(repo, branch)` pairs created during setup.
    #[serde(default)]
    pub created_branches: Vec<(PathBuf, String)>,
    #[serde(default)]
    pub deferred_branch: Option<(PathBuf, String)>,
    /// Clone `HEAD` when the pane was created (`/diff` base).
    #[serde(default)]
    pub base: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum PersistedLayout {
    SingleRepo {
        repo_path: PathBuf,
        current_branch: String,
    },
    MultiRepo {
        repos: Vec<PersistedRepo>,
        loose_items: Vec<PathBuf>,
    },
    NoGit,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersistedRepo {
    pub relative_path: PathBuf,
    pub absolute_path: PathBuf,
    pub current_branch: String,
}

impl PersistedClone {
    pub fn from_mount(mount: &ProjectMount, base: Option<String>) -> Self {
        let layout = match &mount.layout {
            ProjectLayout::SingleRepo {
                repo_path,
                current_branch,
            } => PersistedLayout::SingleRepo {
                repo_path: repo_path.clone(),
                current_branch: current_branch.clone(),
            },
            ProjectLayout::MultiRepo { repos, loose_items } => PersistedLayout::MultiRepo {
                repos: repos
                    .iter()
                    .map(|r| PersistedRepo {
                        relative_path: r.relative_path.clone(),
                        absolute_path: r.absolute_path.clone(),
                        current_branch: r.current_branch.clone(),
                    })
                    .collect(),
                loose_items: loose_items.clone(),
            },
            ProjectLayout::NoGit => PersistedLayout::NoGit,
        };
        Self {
            source_path: mount.source_path.clone(),
            layout,
            worktree_base: mount.worktree_base.clone(),
            created_branches: mount.created_branches.clone(),
            deferred_branch: mount.deferred_branch.clone(),
            base,
        }
    }

    /// The mount to call `teardown()` on. `ProjectMount`'s fields are public,
    /// so this needs no change to the `sandbox` crate.
    pub fn to_mount(&self) -> ProjectMount {
        let layout = match &self.layout {
            PersistedLayout::SingleRepo {
                repo_path,
                current_branch,
            } => ProjectLayout::SingleRepo {
                repo_path: repo_path.clone(),
                current_branch: current_branch.clone(),
            },
            PersistedLayout::MultiRepo { repos, loose_items } => ProjectLayout::MultiRepo {
                repos: repos
                    .iter()
                    .map(|r| GitRepo {
                        relative_path: r.relative_path.clone(),
                        absolute_path: r.absolute_path.clone(),
                        current_branch: r.current_branch.clone(),
                    })
                    .collect(),
                loose_items: loose_items.clone(),
            },
            PersistedLayout::NoGit => ProjectLayout::NoGit,
        };
        ProjectMount {
            source_path: self.source_path.clone(),
            layout,
            worktree_base: self.worktree_base.clone(),
            created_branches: self.created_branches.clone(),
            deferred_branch: self.deferred_branch.clone(),
        }
    }
}

// ── Load / atomic write ───────────────────────────────────────────────────

/// What [`load`] found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Loaded {
    pub workspace: PersistedWorkspace,
    /// Set when the file was set aside: what was wrong with it.
    pub warning: Option<String>,
}

fn lock_path(file: &Path) -> PathBuf {
    file.with_extension("json.lock")
}

/// Hold the cross-process lock for `file` (two app instances share one
/// `$NANOSB_HOME`). Failure to lock is logged, not fatal: the rename is
/// atomic either way.
fn lock_file(file: &Path) -> Option<std::fs::File> {
    match nanosb_host::lock::lock_exclusive(&lock_path(file)) {
        Ok(f) => Some(f),
        Err(e) => {
            eprintln!(
                "nanosb-desktop: cannot lock {}: {e}",
                lock_path(file).display()
            );
            None
        }
    }
}

fn backup_path(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".bak");
    PathBuf::from(name)
}

/// Move an unusable file to `<file>.bak` (replacing an older backup).
fn set_aside(file: &Path, why: &str) -> String {
    let bak = backup_path(file);
    let moved = match std::fs::rename(file, &bak) {
        Ok(()) => format!("moved to {}", bak.display()),
        Err(e) => format!("could not be moved to {} ({e})", bak.display()),
    };
    let msg = format!("{} {why}; starting empty ({moved})", file.display());
    eprintln!("nanosb-desktop: warning: {msg}");
    msg
}

/// Read `workspace.json`. Missing → empty. Corrupt, or a `version` other than
/// [`SCHEMA_VERSION`] (a newer app wrote it) → moved to `.bak`, start empty.
pub fn load(file: &Path) -> Loaded {
    let _lock = lock_file(file);
    let empty = |warning| Loaded {
        workspace: PersistedWorkspace::default(),
        warning,
    };
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return empty(None),
        Err(e) => {
            return empty(Some(set_aside(file, &format!("could not be read ({e})"))));
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => return empty(Some(set_aside(file, &format!("is not valid JSON ({e})")))),
    };
    match value.get("version").and_then(serde_json::Value::as_u64) {
        Some(v) if v == u64::from(SCHEMA_VERSION) => {}
        Some(v) => {
            return empty(Some(set_aside(
                file,
                &format!("has unsupported version {v} (this app reads version {SCHEMA_VERSION})"),
            )))
        }
        None => return empty(Some(set_aside(file, "has no version"))),
    }
    match serde_json::from_value::<PersistedWorkspace>(value) {
        Ok(workspace) => Loaded {
            workspace: dedupe(workspace),
            warning: None,
        },
        Err(e) => empty(Some(set_aside(
            file,
            &format!("does not match the schema ({e})"),
        ))),
    }
}

/// Drop panes that repeat an id (a hand-edited file); ids are unique keys.
fn dedupe(mut ws: PersistedWorkspace) -> PersistedWorkspace {
    let mut seen = HashSet::new();
    ws.panes.retain(|p| seen.insert(p.id));
    ws
}

/// Write `ws` to `file` atomically: a tmp file in the same directory, fsync,
/// rename, then fsync the directory.
pub fn write_atomic(file: &Path, ws: &PersistedWorkspace) -> std::io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let _lock = lock_file(file);
    let json = serde_json::to_vec_pretty(ws)?;
    let tmp = dir.join(format!(".{WORKSPACE_FILE}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        std::fs::rename(&tmp, file)?;
        // Make the rename itself durable.
        std::fs::File::open(dir)?.sync_all()
    })();
    if result.is_err() {
        // Best effort: the original error is what matters.
        std::fs::remove_file(&tmp).ok();
    }
    result
}

// ── Debounced writer ──────────────────────────────────────────────────────

enum Msg {
    Dirty,
    Flush(Sender<()>),
}

/// Writes the workspace after changes: the first [`Persister::touch`] starts a
/// [`DEBOUNCE`] window, and everything that changes in it lands in one write.
/// [`Persister::flush`] writes now (used on exit).
pub struct Persister {
    tx: Mutex<Sender<Msg>>,
}

impl Persister {
    /// Start the writer thread. `snapshot` is called on that thread for each
    /// write.
    pub fn spawn(
        file: PathBuf,
        debounce: Duration,
        snapshot: impl Fn() -> PersistedWorkspace + Send + 'static,
    ) -> std::io::Result<Self> {
        let (tx, rx) = mpsc::channel::<Msg>();
        let write = move || {
            if let Err(e) = write_atomic(&file, &snapshot()) {
                eprintln!("nanosb-desktop: failed to save {}: {e}", file.display());
            }
        };
        std::thread::Builder::new()
            .name("workspace-persist".into())
            .spawn(move || {
                while let Ok(first) = rx.recv() {
                    let mut acks = Vec::new();
                    let mut disconnected = false;
                    match first {
                        Msg::Flush(ack) => acks.push(ack),
                        Msg::Dirty => {
                            let deadline = Instant::now() + debounce;
                            loop {
                                let left = deadline.saturating_duration_since(Instant::now());
                                match rx.recv_timeout(left) {
                                    Ok(Msg::Dirty) => {}
                                    Ok(Msg::Flush(ack)) => {
                                        acks.push(ack);
                                        break;
                                    }
                                    Err(RecvTimeoutError::Timeout) => break,
                                    Err(RecvTimeoutError::Disconnected) => {
                                        disconnected = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    write();
                    for ack in acks {
                        // The flusher may have given up waiting.
                        ack.send(()).ok();
                    }
                    if disconnected {
                        break;
                    }
                }
            })?;
        Ok(Self { tx: Mutex::new(tx) })
    }

    /// The workspace changed: save it soon.
    pub fn touch(&self) {
        self.send(Msg::Dirty);
    }

    /// Save now and wait (bounded) for the write to finish.
    pub fn flush(&self) {
        let (ack_tx, ack_rx) = mpsc::channel();
        self.send(Msg::Flush(ack_tx));
        if ack_rx.recv_timeout(Duration::from_secs(5)).is_err() {
            eprintln!("nanosb-desktop: workspace flush did not finish");
        }
    }

    fn send(&self, msg: Msg) {
        let tx = self.tx.lock().unwrap_or_else(|p| p.into_inner());
        if tx.send(msg).is_err() {
            eprintln!("nanosb-desktop: workspace writer stopped");
        }
    }
}

// ── Reattach ──────────────────────────────────────────────────────────────

/// A sandbox as the runtime sees it, for restore and reconcile.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Liveness {
    Running,
    /// Stopped or in error; `code` is its last exit code.
    Stopped {
        code: Option<i32>,
    },
    /// The runtime has no such sandbox.
    Missing,
}

/// Asks the runtime about a sandbox (a seam so restore is testable without a
/// helper). An `Err` means "cannot tell" (e.g. the runtime went away), never
/// "gone".
pub trait SandboxProbe {
    fn liveness(&self, sandbox: &str) -> Result<Liveness, ApiError>;
}

/// Protocol `get` through the runtime helper.
pub struct ProtocolProbe {
    client: SandboxClient,
}

impl ProtocolProbe {
    pub fn connect(helper_socket: &Path) -> Result<Self, ApiError> {
        Ok(Self {
            client: SandboxClient::connect(helper_socket)?,
        })
    }
}

impl SandboxProbe for ProtocolProbe {
    fn liveness(&self, sandbox: &str) -> Result<Liveness, ApiError> {
        use nanosb_protocol::SandboxState;
        match self.client.get(sandbox) {
            Ok(info) => Ok(match info.state {
                // A starting sandbox is attached too: the terminal reports
                // its own failure if the guest is not ready.
                SandboxState::Running | SandboxState::Starting => Liveness::Running,
                SandboxState::Stopped | SandboxState::Error => Liveness::Stopped {
                    code: info.exit_code,
                },
            }),
            Err(e) => match ApiError::from(e) {
                e if e.code == ApiErrorCode::NotFound => Ok(Liveness::Missing),
                e => Err(e),
            },
        }
    }
}

/// What [`restore_panes`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RestoreReport {
    /// Panes whose sandbox runs: their terminals reopen.
    pub reattached: Vec<u32>,
    /// Panes whose sandbox stopped meanwhile.
    pub exited: Vec<u32>,
    /// Sandboxes that no longer exist; their panes were removed.
    pub dropped: Vec<String>,
    /// Panes the runtime could not answer for; they keep waiting.
    pub unresolved: usize,
}

/// Resolve every pane still waiting for the runtime ([`WAITING_STEP`]).
pub fn restore_panes(ws: &Workspace, probe: &dyn SandboxProbe) -> RestoreReport {
    use crate::store::PaneStatus;
    let mut report = RestoreReport::default();
    for (id, sandbox) in ws.waiting_panes() {
        match probe.liveness(&sandbox) {
            Ok(Liveness::Running) => {
                ws.set_status(
                    id,
                    PaneStatus::Loading {
                        step: REATTACH_STEP.into(),
                    },
                );
                report.reattached.push(id);
            }
            Ok(Liveness::Stopped { code }) => {
                ws.set_status(id, PaneStatus::Exited { code });
                report.exited.push(id);
            }
            Ok(Liveness::Missing) => {
                ws.drop_pane(id);
                report.dropped.push(sandbox);
            }
            Err(e) => {
                eprintln!("nanosb-desktop: cannot restore pane for '{sandbox}': {e}");
                report.unresolved += 1;
            }
        }
    }
    report
}

// ── Orphan reconcile ──────────────────────────────────────────────────────

/// Inputs to [`reconcile_orphans`].
pub struct ReconcileCtx<'a> {
    /// Projects the desktop knows (persisted panes, `recent.json`).
    pub projects: &'a [PathBuf],
    /// Clone dirs a current pane references; never touched.
    pub referenced: &'a HashSet<PathBuf>,
    /// `$NANOSB_HOME/sandboxes`: each sandbox's `config.json` names the clone
    /// it mounts.
    pub sandboxes_root: &'a Path,
    /// A clone younger than this may belong to an agent still being created.
    pub min_age: Duration,
}

/// What [`reconcile_orphans`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ReconcileReport {
    /// Clones torn down (work committed and fetched back first).
    pub torn_down: Vec<PathBuf>,
    /// Orphans that could not be torn down, and why (left in place).
    pub failed: Vec<(PathBuf, String)>,
}

impl ReconcileReport {
    /// The startup notice, or `None` when there was nothing to do.
    pub fn notice(&self) -> Option<String> {
        if self.torn_down.is_empty() && self.failed.is_empty() {
            return None;
        }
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
        Some(lines.join("\n"))
    }
}

/// `git rev-parse --abbrev-ref HEAD` in a clone.
fn clone_branch(clone: &Path) -> Result<String, String> {
    if !has_real_git_dir(clone) {
        return Err(format!("{} is not a git clone", clone.display()));
    }
    let out = host_git()
        .args(["rev-parse", "--abbrev-ref", "HEAD"])
        .current_dir(clone)
        .output()
        .map_err(|e| format!("git: {e}"))?;
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if out.status.success() && !branch.is_empty() && branch != "HEAD" {
        Ok(branch)
    } else {
        Err(format!("cannot read the branch of {}", clone.display()))
    }
}

/// A mount that can tear down the clone at `clone` of the project `source`.
fn mount_for_clone(source: &Path, clone: &Path) -> Result<ProjectMount, String> {
    let mut mount = ProjectMount::detect(source)?;
    mount.worktree_base = Some(clone.to_path_buf());
    match &mount.layout {
        ProjectLayout::SingleRepo { repo_path, .. } => {
            mount.created_branches = vec![(repo_path.clone(), clone_branch(clone)?)];
        }
        ProjectLayout::MultiRepo { repos, .. } => {
            // One branch per sub-repo clone, aligned with `repos`; a repo
            // with no clone gets an empty name, which teardown skips.
            mount.created_branches = repos
                .iter()
                .map(|r| {
                    let branch = clone_branch(&clone.join(&r.relative_path)).unwrap_or_default();
                    (r.absolute_path.clone(), branch)
                })
                .collect();
        }
        ProjectLayout::NoGit => {
            return Err(
                "the project is not a git repository, so the work cannot be fetched back".into(),
            )
        }
    }
    Ok(mount)
}

/// Sandboxes (by directory name) whose saved config mentions `clone`.
fn owners_of(clone: &Path, configs: &[(String, String)]) -> Vec<String> {
    let needle = clone.to_string_lossy();
    configs
        .iter()
        .filter(|(_, text)| text.contains(needle.as_ref()))
        .map(|(name, _)| name.clone())
        .collect()
}

/// `(sandbox, config text)` for every sandbox directory.
fn sandbox_configs(root: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().into_string().ok()?;
            let mut text = String::new();
            for file in ["config.json", "deploy.json"] {
                if let Ok(t) = std::fs::read_to_string(e.path().join(file)) {
                    text.push_str(&t);
                }
            }
            Some((name, text))
        })
        .collect()
}

fn age_of(path: &Path) -> Option<Duration> {
    let meta = std::fs::metadata(path).ok()?;
    let t = meta.created().or_else(|_| meta.modified()).ok()?;
    t.elapsed().ok()
}

/// Tear down project clones of the known `projects` whose sandbox is gone.
///
/// A clone is an orphan only when no current pane references it, no saved TUI
/// session references it, it is older than `min_age`, and no sandbox that
/// still exists (running *or* stopped) mounts it. When the runtime cannot
/// answer for an owner the clone is left alone — never guess.
pub fn reconcile_orphans(
    ctx: &ReconcileCtx<'_>,
    probe: &dyn SandboxProbe,
    clones_dir: &dyn Fn(&Path) -> PathBuf,
) -> ReconcileReport {
    let mut report = ReconcileReport::default();
    let configs = sandbox_configs(ctx.sandboxes_root);
    let mut seen_projects = HashSet::new();
    for project in ctx.projects {
        let Ok(source) = project.canonicalize() else {
            continue; // moved or deleted: nothing to fetch back into
        };
        if !seen_projects.insert(source.clone()) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(clones_dir(&source)) else {
            continue;
        };
        let sessions: Vec<PathBuf> = sandbox::Session::list(&source)
            .iter()
            .flat_map(|e| e.session.panels.iter())
            .filter_map(|p| p.clone_path.clone())
            .collect();
        let mut clones: Vec<PathBuf> = entries
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        clones.sort();
        for clone in clones {
            if ctx.referenced.contains(&clone)
                || sessions.iter().any(|s| s.starts_with(&clone))
                || age_of(&clone).is_some_and(|a| a < ctx.min_age)
            {
                continue;
            }
            let mut owner_alive = false;
            for owner in owners_of(&clone, &configs) {
                match probe.liveness(&owner) {
                    Ok(Liveness::Missing) => {}
                    Ok(_) => owner_alive = true,
                    Err(e) => {
                        eprintln!("nanosb-desktop: cannot check '{owner}' for reconcile: {e}");
                        owner_alive = true;
                    }
                }
            }
            if owner_alive {
                continue;
            }
            match mount_for_clone(&source, &clone).and_then(|mut m| m.teardown()) {
                Ok(()) => report.torn_down.push(clone),
                Err(why) => report.failed.push((clone, why)),
            }
        }
    }
    report
}

/// Project paths from `recent.json`: an array of strings or of
/// `{ "path": … }` objects (or either under a `projects` key). Missing or
/// unreadable → none.
pub fn read_recent_projects(file: &Path) -> Vec<PathBuf> {
    let bytes = match std::fs::read(file) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            eprintln!("nanosb-desktop: cannot read {}: {e}", file.display());
            return Vec::new();
        }
    };
    let value: serde_json::Value = match serde_json::from_slice(&bytes) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("nanosb-desktop: {} is not valid JSON: {e}", file.display());
            return Vec::new();
        }
    };
    let list = value.get("projects").unwrap_or(&value);
    list.as_array()
        .map(|items| {
            items
                .iter()
                .filter_map(|i| {
                    i.as_str()
                        .or_else(|| i.get("path").and_then(serde_json::Value::as_str))
                })
                .map(PathBuf::from)
                .collect()
        })
        .unwrap_or_default()
}

// ── Startup ───────────────────────────────────────────────────────────────

/// How long a clone must exist before the launch reconcile may touch it.
const RECONCILE_MIN_AGE: Duration = Duration::from_secs(10 * 60);
/// Pause between attempts while the runtime is unavailable.
const RUNTIME_RETRY: Duration = Duration::from_secs(2);

/// Load `workspace.json` for [`Workspace::from_persisted`]; the warning (a
/// set-aside file) is raised as a notice once the app is up.
pub fn load_workspace(home: &Path) -> Loaded {
    load(&desktop_dir(home).join(WORKSPACE_FILE))
}

/// Start saving the workspace and reattach it in the background. Call from
/// the Tauri `setup` hook, after [`Workspace`] and [`Notices`] are managed.
pub fn start(
    app: &tauri::AppHandle,
    home: PathBuf,
    warning: Option<String>,
) -> std::io::Result<()> {
    use tauri::Manager;
    let file = desktop_dir(&home).join(WORKSPACE_FILE);
    let handle = app.clone();
    app.manage(Persister::spawn(file, DEBOUNCE, move || {
        handle.state::<Workspace>().persisted()
    })?);
    if let Some(warning) = warning {
        crate::commands::app::notify(
            app,
            format!("Your saved workspace was not usable: {warning}"),
        );
    }
    let app = app.clone();
    std::thread::Builder::new()
        .name("workspace-restore".into())
        .spawn(move || run_startup(&app, &home))?;
    Ok(())
}

/// Wait for the runtime, reattach the restored panes, then reconcile orphan
/// clones. Panes stay `Loading` ("waiting for runtime") until it answers; the
/// reconcile is skipped (never guessed) when the runtime cannot be reached.
fn run_startup(app: &tauri::AppHandle, home: &Path) {
    use tauri::Manager;
    let ws = app.state::<Workspace>();
    // Known before restore drops panes: their clones are what reconcile
    // exists for.
    let mut projects = ws.known_projects();
    let probe = loop {
        match crate::commands::app::refresh_runtime(app) {
            Ok(status) if status.compatible => {
                match ProtocolProbe::connect(&status.helper_socket) {
                    Ok(probe) => {
                        let report = restore_panes(&ws, &probe);
                        if report != RestoreReport::default() {
                            crate::commands::workspace::emit(app);
                        }
                        if report.unresolved == 0 {
                            break probe;
                        }
                    }
                    Err(e) => {
                        eprintln!("nanosb-desktop: restore: cannot connect to the runtime: {e}")
                    }
                }
            }
            Ok(_) => {}
            Err(e) => eprintln!("nanosb-desktop: restore: runtime unavailable: {e}"),
        }
        std::thread::sleep(RUNTIME_RETRY);
    };
    projects.extend(read_recent_projects(&desktop_dir(home).join(RECENT_FILE)));
    let referenced = ws.referenced_clones();
    let report = reconcile_orphans(
        &ReconcileCtx {
            projects: &projects,
            referenced: &referenced,
            sandboxes_root: &home.join("sandboxes"),
            min_age: RECONCILE_MIN_AGE,
        },
        &probe,
        &sandbox::project::clones_dir,
    );
    if let Some(notice) = report.notice() {
        crate::commands::app::notify(app, notice);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::commands::workspace::Workspace;
    use crate::store::{NewPane, PaneStatus};
    use std::collections::HashMap;
    use std::process::Command;
    use std::sync::{Arc, Mutex};

    fn pane(id: u32, sandbox: &str) -> PersistedPane {
        PersistedPane {
            id,
            sandbox: sandbox.into(),
            agent: Some("claude".into()),
            display_name: None,
            mode: PaneMode::Interactive,
            model: None,
            project: None,
            branch: None,
            project_clone: None,
        }
    }

    fn sample() -> PersistedWorkspace {
        PersistedWorkspace {
            version: 1,
            panes: vec![pane(1, "sb-a"), pane(2, "sb-b"), pane(5, "sb-c")],
            focused: Some(2),
            zoomed: Some(5),
            hidden: vec![1],
        }
    }

    fn status_of(ws: &Workspace, id: u32) -> Option<PaneStatus> {
        ws.snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .map(|p| p.status)
    }

    #[test]
    fn roundtrip_atomic_write() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop").join(WORKSPACE_FILE);
        let ws = sample();
        write_atomic(&file, &ws).unwrap();
        // Replacing an existing file works and leaves no tmp file behind.
        let mut newer = ws.clone();
        newer.focused = Some(1);
        write_atomic(&file, &newer).unwrap();

        let loaded = load(&file);
        assert_eq!(loaded.warning, None);
        assert_eq!(loaded.workspace, newer);
        let names: Vec<String> = std::fs::read_dir(file.parent().unwrap())
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.ends_with(".tmp"))
            .collect();
        assert!(names.is_empty(), "tmp files left: {names:?}");
        // The schema is the brief's fields.
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        assert_eq!(raw["panes"][0]["sandbox"], "sb-a");
        assert_eq!(raw["hidden"], serde_json::json!([1]));
    }

    #[test]
    fn missing_file_starts_empty_without_a_backup() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        let loaded = load(&file);
        assert_eq!(loaded.workspace, PersistedWorkspace::default());
        assert_eq!(loaded.warning, None);
        assert!(!backup_path(&file).exists());
    }

    #[test]
    fn corrupt_file_starts_empty_and_backs_up() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        let bak = backup_path(&file);
        assert_eq!(bak.file_name().unwrap(), "workspace.json.bak");
        std::fs::write(&bak, "older backup").unwrap();
        std::fs::write(&file, "{ not json").unwrap();

        let loaded = load(&file);
        assert_eq!(loaded.workspace, PersistedWorkspace::default());
        assert!(loaded.warning.is_some());
        assert!(!file.exists(), "the corrupt file is moved away");
        assert_eq!(std::fs::read_to_string(&bak).unwrap(), "{ not json");

        // Valid JSON of the wrong shape is treated the same.
        std::fs::write(&file, r#"{"version":1,"panes":"nope"}"#).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.workspace, PersistedWorkspace::default());
        assert!(loaded.warning.is_some());
        assert_eq!(
            std::fs::read_to_string(&bak).unwrap(),
            r#"{"version":1,"panes":"nope"}"#
        );
    }

    #[test]
    fn unknown_future_version_is_set_aside_naming_the_version() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        let future = r#"{"version":7,"panes":[],"focused":null,"zoomed":null,"hidden":[]}"#;
        std::fs::write(&file, future).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.workspace, PersistedWorkspace::default());
        let warning = loaded.warning.unwrap();
        assert!(warning.contains("version 7"), "{warning}");
        assert_eq!(std::fs::read_to_string(backup_path(&file)).unwrap(), future);
        assert!(!file.exists());
    }

    #[test]
    fn debounced_writes_coalesce_and_flush_writes_now() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        let state = Arc::new(Mutex::new(sample()));
        let calls = Arc::new(Mutex::new(0u32));
        let (s, c) = (state.clone(), calls.clone());
        let persister = Persister::spawn(file.clone(), Duration::from_millis(60), move || {
            *c.lock().unwrap() += 1;
            s.lock().unwrap().clone()
        })
        .unwrap();

        for focused in [1, 2, 5] {
            state.lock().unwrap().focused = Some(focused);
            persister.touch();
        }
        assert!(!file.exists(), "nothing is written inside the window");
        let deadline = Instant::now() + Duration::from_secs(5);
        while !file.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(load(&file).workspace.focused, Some(5), "last state wins");
        assert_eq!(*calls.lock().unwrap(), 1, "three changes, one write");

        // Flush saves immediately, without waiting out the window.
        state.lock().unwrap().focused = Some(2);
        persister.touch();
        persister.flush();
        assert_eq!(load(&file).workspace.focused, Some(2));
    }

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

    #[test]
    fn restore_marks_dead_sandboxes_exited() {
        let ws = Workspace::from_persisted(sample());
        for p in ws.snapshot().panes {
            assert_eq!(
                p.status,
                PaneStatus::Loading {
                    step: WAITING_STEP.into()
                },
                "restored panes wait for the runtime"
            );
        }
        let probe = FakeProbe::of(vec![
            ("sb-a", Ok(Liveness::Running)),
            ("sb-b", Ok(Liveness::Stopped { code: Some(3) })),
            ("sb-c", Ok(Liveness::Stopped { code: None })),
        ]);
        let report = restore_panes(&ws, &probe);
        assert_eq!(report.reattached, vec![1]);
        assert_eq!(report.exited, vec![2, 5]);
        assert_eq!(
            status_of(&ws, 1),
            Some(PaneStatus::Loading {
                step: REATTACH_STEP.into()
            })
        );
        assert_eq!(
            status_of(&ws, 2),
            Some(PaneStatus::Exited { code: Some(3) })
        );
        assert_eq!(status_of(&ws, 5), Some(PaneStatus::Exited { code: None }));
        // The layout survived.
        let snap = ws.snapshot();
        assert_eq!(snap.focused, Some(2));
        assert_eq!(snap.zoomed, Some(5));
        assert_eq!(snap.hidden, vec![1]);
    }

    #[test]
    fn restore_drops_missing_sandboxes() {
        let ws = Workspace::from_persisted(sample());
        let probe = FakeProbe::of(vec![
            ("sb-a", Ok(Liveness::Running)),
            // sb-b: unlisted = no such sandbox
            ("sb-c", Ok(Liveness::Running)),
        ]);
        let report = restore_panes(&ws, &probe);
        assert_eq!(report.dropped, vec!["sb-b".to_string()]);
        let ids: Vec<u32> = ws.snapshot().panes.iter().map(|p| p.id).collect();
        assert_eq!(ids, vec![1, 5]);
        assert_eq!(
            ws.snapshot().focused,
            Some(5),
            "focus moves off the dropped pane"
        );
        // The removal is what gets saved.
        assert_eq!(ws.persisted().panes.len(), 2);
    }

    #[test]
    fn an_unavailable_runtime_keeps_panes_waiting() {
        let ws = Workspace::from_persisted(sample());
        let probe = FakeProbe::of(vec![
            ("sb-a", Err(ApiError::runtime_unavailable("helper down"))),
            ("sb-b", Ok(Liveness::Running)),
            ("sb-c", Err(ApiError::runtime_unavailable("helper down"))),
        ]);
        let report = restore_panes(&ws, &probe);
        assert_eq!(report.unresolved, 2);
        let waiting = PaneStatus::Loading {
            step: WAITING_STEP.into(),
        };
        assert_eq!(status_of(&ws, 1), Some(waiting.clone()));
        assert_eq!(status_of(&ws, 5), Some(waiting));
        assert_eq!(
            ws.snapshot().panes.len(),
            3,
            "nothing is dropped on a guess"
        );

        // Once the runtime is back, a second pass resolves them (and does
        // not touch the pane that is already resolved).
        let probe = FakeProbe::of(vec![
            ("sb-a", Ok(Liveness::Running)),
            ("sb-c", Ok(Liveness::Stopped { code: Some(0) })),
        ]);
        let report = restore_panes(&ws, &probe);
        assert_eq!(report.unresolved, 0);
        assert_eq!(report.reattached, vec![1]);
        assert_eq!(report.exited, vec![5]);
        assert_eq!(
            status_of(&ws, 2),
            Some(PaneStatus::Loading {
                step: REATTACH_STEP.into()
            })
        );
    }

    // ── clones ────────────────────────────────────────────────────────────

    fn git(dir: &Path, args: &[&str]) -> String {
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

    fn repo() -> tempfile::TempDir {
        let tmp = tempfile::tempdir().unwrap();
        git(tmp.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(tmp.path().join("README"), "hi").unwrap();
        git(tmp.path(), &["add", "README"]);
        git(tmp.path(), &["commit", "-q", "-m", "init"]);
        tmp
    }

    fn with_clone(id: &str) -> (tempfile::TempDir, ProjectMount, PathBuf) {
        let src = repo();
        let mut pm = ProjectMount::detect(src.path()).unwrap();
        let clone = pm.setup(id, &sandbox::BranchStrategy::Auto).unwrap();
        (src, pm, clone)
    }

    /// Tear down a leftover clone if a test failed before reconcile did.
    struct CloneGuard(PathBuf);
    impl Drop for CloneGuard {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    fn reconcile(
        projects: &[PathBuf],
        referenced: &HashSet<PathBuf>,
        sandboxes_root: &Path,
        min_age: Duration,
        probe: &dyn SandboxProbe,
    ) -> ReconcileReport {
        reconcile_orphans(
            &ReconcileCtx {
                projects,
                referenced,
                sandboxes_root,
                min_age,
            },
            probe,
            &sandbox::project::clones_dir,
        )
    }

    fn sandbox_mounting(root: &Path, name: &str, clone: &Path) {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(
            dir.join("config.json"),
            format!(r#"{{"mounts":[{{"host_path":"{}"}}]}}"#, clone.display()),
        )
        .unwrap();
    }

    #[test]
    fn reconcile_tears_down_orphan_clone() {
        let (src, _pm, clone) = with_clone("orphan01");
        let _guard = CloneGuard(clone.clone());
        std::fs::write(clone.join("agent-work.txt"), "left behind").unwrap();
        let sandboxes = tempfile::tempdir().unwrap();
        // The sandbox that mounted it is gone: its directory is, too.
        let report = reconcile(
            &[src.path().to_path_buf()],
            &HashSet::new(),
            sandboxes.path(),
            Duration::ZERO,
            &FakeProbe::of(vec![]),
        );
        assert_eq!(report.failed, vec![]);
        assert_eq!(report.torn_down.len(), 1, "{report:?}");
        assert!(!clone.exists(), "clone removed");
        let files = git(
            src.path(),
            &["show", "--name-only", "--format=%s", "refs/nanosb/orphan01"],
        );
        assert!(
            files.contains("agent-work.txt"),
            "work fetched back: {files}"
        );
        let notice = report.notice().unwrap();
        assert!(notice.contains("orphan01"), "{notice}");
    }

    #[test]
    fn reconcile_leaves_a_stopped_sandboxs_clone_alone() {
        let (src, _pm, clone) = with_clone("stopped01");
        let _guard = CloneGuard(clone.clone());
        let sandboxes = tempfile::tempdir().unwrap();
        sandbox_mounting(sandboxes.path(), "nanosb-claude-stop", &clone);
        let probe = FakeProbe::of(vec![(
            "nanosb-claude-stop",
            Ok(Liveness::Stopped { code: Some(0) }),
        )]);
        let report = reconcile(
            &[src.path().to_path_buf()],
            &HashSet::new(),
            sandboxes.path(),
            Duration::ZERO,
            &probe,
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists(), "a stopped sandbox can be restarted");

        // An owner the runtime cannot answer for is not guessed about either.
        let probe = FakeProbe::of(vec![(
            "nanosb-claude-stop",
            Err(ApiError::runtime_unavailable("down")),
        )]);
        let report = reconcile(
            &[src.path().to_path_buf()],
            &HashSet::new(),
            sandboxes.path(),
            Duration::ZERO,
            &probe,
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());

        // But when the sandbox is gone from the runtime, the clone is an orphan.
        let report = reconcile(
            &[src.path().to_path_buf()],
            &HashSet::new(),
            sandboxes.path(),
            Duration::ZERO,
            &FakeProbe::of(vec![]),
        );
        assert_eq!(report.torn_down.len(), 1, "{report:?}");
        assert!(!clone.exists());
    }

    #[test]
    fn reconcile_leaves_pane_referenced_and_young_clones_alone() {
        let (src, _pm, clone) = with_clone("pane0001");
        let _guard = CloneGuard(clone.clone());
        let sandboxes = tempfile::tempdir().unwrap();
        let projects = [src.path().to_path_buf()];

        let referenced: HashSet<PathBuf> = [clone.clone()].into();
        let report = reconcile(
            &projects,
            &referenced,
            sandboxes.path(),
            Duration::ZERO,
            &FakeProbe::of(vec![]),
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists(), "a persisted pane still references it");

        // A clone this young may belong to an agent still being created.
        let report = reconcile(
            &projects,
            &HashSet::new(),
            sandboxes.path(),
            Duration::from_secs(3600),
            &FakeProbe::of(vec![]),
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());

        // Unknown projects are never scanned.
        let report = reconcile(
            &[],
            &HashSet::new(),
            sandboxes.path(),
            Duration::ZERO,
            &FakeProbe::of(vec![]),
        );
        assert_eq!(report, ReconcileReport::default());
        assert!(clone.exists());
    }

    #[test]
    fn a_persisted_clone_still_tears_down_after_a_relaunch() {
        let (src, pm, clone) = with_clone("relaunch");
        let _guard = CloneGuard(clone.clone());
        std::fs::write(clone.join("agent-work.txt"), "done").unwrap();
        let before = Workspace::default();
        let id = before.add(
            NewPane {
                sandbox: "nanosb-claude-rl".into(),
                project: Some(src.path().display().to_string()),
                ..NewPane::default()
            },
            Some(pm),
        );

        // Save, "quit", read the file back in a fresh process-state.
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        write_atomic(&file, &before.persisted()).unwrap();
        let after = Workspace::from_persisted(load(&file).workspace);

        let mut mount = after.take_project(id).expect("clone info survived");
        assert_eq!(mount.worktree_base.as_deref(), Some(clone.as_path()));
        mount.teardown().unwrap();
        assert!(!clone.exists());
        let files = git(
            src.path(),
            &["show", "--name-only", "--format=%s", "refs/nanosb/relaunch"],
        );
        assert!(files.contains("agent-work.txt"), "{files}");
    }

    #[test]
    fn recent_projects_accepts_strings_or_objects() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(RECENT_FILE);
        assert!(read_recent_projects(&file).is_empty(), "absent is fine");
        std::fs::write(&file, r#"["/a", {"path": "/b", "last_used": 1}]"#).unwrap();
        assert_eq!(
            read_recent_projects(&file),
            vec![PathBuf::from("/a"), PathBuf::from("/b")]
        );
        std::fs::write(&file, r#"{"projects": ["/c"]}"#).unwrap();
        assert_eq!(read_recent_projects(&file), vec![PathBuf::from("/c")]);
        std::fs::write(&file, "garbage").unwrap();
        assert!(read_recent_projects(&file).is_empty());
    }
}
