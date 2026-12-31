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
use sandbox::{GitRepo, ProjectLayout, ProjectMount};
use serde::{Deserialize, Serialize};

use crate::commands::workspace::Workspace;
use crate::error::{ApiError, ApiErrorCode};
use crate::reconcile::{
    reconcile_orphans, teardown_dropped, tui_session_clones, DroppedClone, ReconcileCtx,
};
use crate::store::{Layout, PaneMode};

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

/// The Workspace panel's width (px) when none was saved; double-clicking
/// the splitter returns to it.
pub const DRAWER_WIDTH_DEFAULT: u32 = 340;
/// The narrowest the splitter makes the panel.
pub const DRAWER_WIDTH_MIN: u32 = 260;
/// The widest the splitter makes the panel (the WebView also keeps it at
/// most half the Workspace).
pub const DRAWER_WIDTH_MAX: u32 = 560;

/// `width` kept within [`DRAWER_WIDTH_MIN`]..=[`DRAWER_WIDTH_MAX`].
pub fn clamp_drawer_width(width: u32) -> u32 {
    width.clamp(DRAWER_WIDTH_MIN, DRAWER_WIDTH_MAX)
}

/// The Sandboxes page drawer's width (px) when none was saved (sketch 2c);
/// double-clicking its splitter returns to it. A separate panel from the
/// Workspace panel ([`DRAWER_WIDTH_DEFAULT`]).
pub const SANDBOXES_DRAWER_WIDTH_DEFAULT: u32 = 480;
/// The narrowest the Sandboxes drawer gets (keeps its seven tabs on one line).
pub const SANDBOXES_DRAWER_WIDTH_MIN: u32 = 420;
/// The widest the Sandboxes drawer gets (the WebView also keeps it at most
/// half the page).
pub const SANDBOXES_DRAWER_WIDTH_MAX: u32 = 720;

/// `width` kept within
/// [`SANDBOXES_DRAWER_WIDTH_MIN`]..=[`SANDBOXES_DRAWER_WIDTH_MAX`].
pub fn clamp_sandboxes_drawer_width(width: u32) -> u32 {
    width.clamp(SANDBOXES_DRAWER_WIDTH_MIN, SANDBOXES_DRAWER_WIDTH_MAX)
}

/// `$NANOSB_HOME/desktop`.
pub fn desktop_dir(home: &Path) -> PathBuf {
    home.join("desktop")
}

/// What to say when the app's data folder `dir` is a link.
pub fn linked_desktop_message(dir: &Path) -> String {
    format!(
        "{} is a link. The app keeps its data only in a real folder: replace the link with the folder it points to (move that folder to {}), or point NANOSB_HOME at a folder whose `desktop` folder is a real folder.",
        dir.display(),
        dir.display()
    )
}

/// Refuse the app's data folder `dir` (`$NANOSB_HOME/desktop`) when it is a
/// link (a symlink, or a junction on Windows): nothing is read, written,
/// restricted or created through it. A `$NANOSB_HOME` that is a link is
/// fine; only `desktop` itself must be a real folder (or not exist yet).
pub fn check_desktop_dir(dir: &Path) -> std::io::Result<()> {
    match std::fs::symlink_metadata(dir) {
        Ok(m) if m.file_type().is_symlink() => Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            linked_desktop_message(dir),
        )),
        _ => Ok(()),
    }
}

/// `$NANOSB_HOME` as the stores see it (a test on this thread may set its
/// own, [`with_data_home`]).
fn data_home() -> PathBuf {
    #[cfg(test)]
    if let Some(home) = TEST_DATA_HOME.with(|h| h.borrow().clone()) {
        return home;
    }
    nanosb_host::supervisor::nanosb_home()
}

#[cfg(test)]
thread_local! {
    static TEST_DATA_HOME: std::cell::RefCell<Option<PathBuf>> =
        const { std::cell::RefCell::new(None) };
}

/// Tests: run `f` with `home` as `$NANOSB_HOME` for [`refuse_linked_desktop`]
/// on this thread only.
#[cfg(test)]
pub(crate) fn with_data_home<T>(home: &Path, f: impl FnOnce() -> T) -> T {
    TEST_DATA_HOME.with(|h| *h.borrow_mut() = Some(home.to_path_buf()));
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_DATA_HOME.with(|h| *h.borrow_mut() = None);
        }
    }
    let _reset = Reset;
    f()
}

/// [`check_desktop_dir`] for a store file: when `file` is inside this app's
/// data folder (`$NANOSB_HOME/desktop`, by its path), that folder must not
/// be a link. Every store that reads or writes a file under it calls this
/// first; a file anywhere else is not checked.
pub fn refuse_linked_desktop(file: &Path) -> std::io::Result<()> {
    let desktop = desktop_dir(&data_home());
    if file.starts_with(&desktop) {
        check_desktop_dir(&desktop)
    } else {
        Ok(())
    }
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
    /// The title bar's selected project (absent = all projects). Optional
    /// and additive: files without it still load as version 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project: Option<String>,
    /// Sandboxes the desktop created (New agent, `/add`, an import that
    /// created or recreated it), each with the [`CreationFingerprint`] taken
    /// when it was created, kept after their panes close: the only sandboxes
    /// the desktop's `/gc` may remove, and only while the fingerprint still
    /// matches. Optional and additive: files without it still load as
    /// version 1 (panes marked `created` are then fingerprinted from their
    /// current dir on load).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub created_sandboxes: Vec<CreatedSandbox>,
    /// The Workspace layout (`"tabs"` or `"grid"`). Optional and additive:
    /// files without it load as Tabs, the default, still as version 1.
    #[serde(default)]
    pub layout: Layout,
    /// The Workspace panel's width in px (the splitter). Optional and
    /// additive: files without it load with [`DRAWER_WIDTH_DEFAULT`], still
    /// as version 1; a saved value is clamped to
    /// [`DRAWER_WIDTH_MIN`]..=[`DRAWER_WIDTH_MAX`] on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drawer_width: Option<u32>,
    /// The Sandboxes page drawer's width in px (its splitter). Optional and
    /// additive like `drawer_width`: absent loads as
    /// [`SANDBOXES_DRAWER_WIDTH_DEFAULT`] and is not written until set; a
    /// saved value is clamped on load.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandboxes_drawer_width: Option<u32>,
}

/// One sandbox the desktop created, with its creation fingerprint.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedSandbox {
    pub name: String,
    #[serde(flatten)]
    pub fingerprint: CreationFingerprint,
}

/// What identifies the sandbox dir the desktop created, so a later sandbox
/// that reuses its name (after the dir was removed by `nanosb gc`, the TUI,
/// …) is never mistaken for it: the dir's inode, its birth time (the inode
/// change time where the platform has no birth time), and `state.json`'s
/// `started_at`. All must match for the desktop's `/gc` to collect it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreationFingerprint {
    pub ino: u64,
    pub born_secs: i64,
    pub born_nanos: i64,
    pub started_at: String,
}

impl CreationFingerprint {
    /// The fingerprint of sandbox dir `dir` now; `None` when any part
    /// cannot be read (not a real directory, no birth/change time, no
    /// readable `state.json`).
    pub fn of(dir: &Path) -> Option<Self> {
        let meta = std::fs::symlink_metadata(dir).ok()?;
        if !meta.is_dir() {
            return None;
        }
        let (born_secs, born_nanos) = match meta.created() {
            Ok(t) => {
                let d = t.duration_since(std::time::UNIX_EPOCH).ok()?;
                (
                    i64::try_from(d.as_secs()).ok()?,
                    i64::from(d.subsec_nanos()),
                )
            }
            Err(_) => change_time(&meta)?,
        };
        let state = nanosb_host::supervisor::client::SupervisorClient::at(dir.to_path_buf())
            .read_state()?;
        Some(Self {
            ino: inode(dir, &meta)?,
            born_secs,
            born_nanos,
            started_at: state.started_at,
        })
    }
}

/// The inode change time (Unix).
#[cfg(unix)]
fn change_time(meta: &std::fs::Metadata) -> Option<(i64, i64)> {
    use std::os::unix::fs::MetadataExt;
    Some((meta.ctime(), meta.ctime_nsec()))
}

/// Windows: NTFS always has a birth time, so this is never reached; no
/// change time stands in for it.
#[cfg(windows)]
fn change_time(_meta: &std::fs::Metadata) -> Option<(i64, i64)> {
    None
}

/// The directory's inode (Unix).
#[cfg(unix)]
fn inode(_dir: &Path, meta: &std::fs::Metadata) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    Some(meta.ino())
}

/// Windows: the folder's file id (`nanosb_platform::fs::path_file_id`,
/// `FileIdInfo`), its 128 bits folded into 64 (NTFS ids fit in the low 64;
/// ReFS ids use all 128). `None` when it cannot be read.
#[cfg(windows)]
fn inode(dir: &Path, _meta: &std::fs::Metadata) -> Option<u64> {
    let (_volume, id) = nanosb_platform::fs::path_file_id(dir).ok()?;
    let lo = u64::from_le_bytes(id[..8].try_into().ok()?);
    let hi = u64::from_le_bytes(id[8..].try_into().ok()?);
    Some(lo ^ hi)
}

impl Default for PersistedWorkspace {
    fn default() -> Self {
        Self {
            version: SCHEMA_VERSION,
            panes: Vec::new(),
            focused: None,
            zoomed: None,
            hidden: Vec::new(),
            project: None,
            created_sandboxes: Vec::new(),
            layout: Layout::default(),
            drawer_width: None,
            sandboxes_drawer_width: None,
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
    /// See [`crate::store::Pane::project_id`]. Additive, like the next one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    /// See [`crate::store::Pane::folders`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<String>,
    #[serde(default)]
    pub branch: Option<String>,
    /// The sandbox works directly in `project` (no clone); older files read
    /// `false`.
    #[serde(default)]
    pub folder: bool,
    /// The pane's project clone, so `/kill` after a relaunch still tears it
    /// down.
    #[serde(default)]
    pub project_clone: Option<PersistedClone>,
    /// The desktop created this pane's agent (New agent, `/add`); attached
    /// panes and files from before this field read `false`, so `/destroy`
    /// leaves them alone.
    #[serde(default)]
    pub created: bool,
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
    /// The same for each repository of a project with several, by its path in
    /// the project. Additive: files without it still load as version 1.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub bases: std::collections::BTreeMap<String, String>,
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
            bases: Default::default(),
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
            // Only known at setup (and noted then); not saved.
            skipped_loose: Vec::new(),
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
    let empty = |warning| Loaded {
        workspace: PersistedWorkspace::default(),
        warning,
    };
    // A linked data folder is never read through (nor locked).
    if let Err(e) = refuse_linked_desktop(file) {
        return empty(Some(e.to_string()));
    }
    let _lock = lock_file(file);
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
    crate::persist::refuse_linked_desktop(file)?;
    let dir = file.parent().unwrap_or_else(|| Path::new("."));
    std::fs::create_dir_all(dir)?;
    let _lock = lock_file(file);
    let json = serde_json::to_vec_pretty(ws)?;
    let tmp = dir.join(format!(".{WORKSPACE_FILE}.{}.tmp", std::process::id()));
    let result = (|| {
        let mut f = crate::fsio::create_private(&tmp)?;
        f.write_all(&json)?;
        f.sync_all()?;
        crate::fsio::rename_into_place(&tmp, file)?;
        // Make the rename itself durable.
        crate::fsio::sync_dir(dir)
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
    /// The saved clones of the dropped panes, with their sandbox: the
    /// runtime's `NotFound` that, together with an absent sandbox directory,
    /// lets [`crate::reconcile::teardown_dropped`] remove them.
    pub dropped_clones: Vec<DroppedClone>,
    /// Panes the runtime could not answer for; they keep waiting.
    pub unresolved: usize,
    /// Why, per unresolved pane (`'<sandbox>': <error>`). The caller logs
    /// them once per change, not on every retry.
    pub errors: Vec<String>,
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
                // What happened (Start, not a reconnect loop on a stopped sandbox).
                let status = crate::stopped::stopped_status(
                    &nanosb_host::supervisor::sandboxes_root(),
                    &sandbox,
                    code,
                );
                ws.set_status(id, status);
                report.exited.push(id);
            }
            Ok(Liveness::Missing) => {
                if let Some(mount) = ws.drop_pane(id) {
                    report.dropped_clones.push(DroppedClone {
                        sandbox: sandbox.clone(),
                        clone: PersistedClone::from_mount(&mount, None),
                    });
                }
                report.dropped.push(sandbox);
            }
            Err(e) => {
                report.errors.push(format!("'{sandbox}': {e}"));
                report.unresolved += 1;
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
/// Pause before the first retry while the runtime is unavailable; it doubles
/// up to [`RUNTIME_RETRY_MAX`].
const RUNTIME_RETRY: Duration = Duration::from_secs(1);
const RUNTIME_RETRY_MAX: Duration = Duration::from_secs(30);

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
    let mut dropped_clones = Vec::new();
    // Retries back off (1 s → 30 s) and log one line per state change, not
    // one per attempt.
    let probe = crate::backoff::retry(
        crate::backoff::Backoff::new(RUNTIME_RETRY, RUNTIME_RETRY_MAX),
        "restore: the runtime answered; panes restored",
        || match crate::commands::app::refresh_runtime(app) {
            Ok(status) if status.compatible => {
                match ProtocolProbe::connect(&status.helper_socket) {
                    Ok(probe) => {
                        let mut report = restore_panes(&ws, &probe);
                        let errors = std::mem::take(&mut report.errors);
                        dropped_clones.append(&mut report.dropped_clones);
                        if report != RestoreReport::default() || !dropped_clones.is_empty() {
                            crate::commands::workspace::emit(app);
                        }
                        if report.unresolved == 0 {
                            Ok(probe)
                        } else {
                            Err(format!(
                                "restore: {} pane(s) wait for the runtime: {}",
                                report.unresolved,
                                errors.join("; ")
                            ))
                        }
                    }
                    Err(e) => Err(format!("restore: cannot connect to the runtime: {e}")),
                }
            }
            Ok(status) => Err(format!(
                "restore: the runtime speaks an unsupported protocol ({})",
                status.protocol_version
            )),
            Err(e) => Err(format!("restore: runtime unavailable: {e}")),
        },
        std::thread::sleep,
        |line| eprintln!("nanosb-desktop: {}", line.replace('\n', " · ")),
    );
    projects.extend(read_recent_projects(&desktop_dir(home).join(RECENT_FILE)));
    projects.extend(crate::project_list::cloned_from(home));
    let mut referenced = ws.referenced_clones();
    let sandboxes_root = home.join("sandboxes");
    // Evidence 1: panes whose sandbox the runtime said does not exist (and
    // whose sandbox directory is gone).
    let mut report = teardown_dropped(
        &dropped_clones,
        &referenced,
        &sandboxes_root,
        &tui_session_clones,
    );
    // Anything it could not remove must not be retried (or listed) below.
    referenced.extend(report.failed.iter().map(|(c, _)| c.clone()));
    // Evidence 2: clones of this home whose owning sandboxes are all proven gone.
    report.merge(reconcile_orphans(
        &ReconcileCtx {
            projects: &projects,
            referenced: &referenced,
            sandboxes_root: &sandboxes_root,
            min_age: RECONCILE_MIN_AGE,
            sessions: &tui_session_clones,
        },
        &probe,
        &sandbox::project::clones_dir,
    ));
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
    use std::sync::{Arc, Mutex};

    fn pane(id: u32, sandbox: &str) -> PersistedPane {
        PersistedPane {
            project_id: None,
            folders: Vec::new(),
            id,
            sandbox: sandbox.into(),
            agent: Some("claude".into()),
            display_name: None,
            mode: PaneMode::Interactive,
            model: None,
            project: None,
            branch: None,
            folder: false,
            project_clone: None,
            created: false,
        }
    }

    fn sample() -> PersistedWorkspace {
        PersistedWorkspace {
            version: 1,
            panes: vec![pane(1, "sb-a"), pane(2, "sb-b"), pane(5, "sb-c")],
            focused: Some(2),
            zoomed: Some(5),
            hidden: vec![1],
            project: None,
            created_sandboxes: Vec::new(),
            layout: Layout::Grid,
            drawer_width: Some(420),
            sandboxes_drawer_width: None,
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

    /// A pane saved before Folder mode existed has no `folder` field: it
    /// reads as a clone (git) pane; a folder pane round-trips.
    #[test]
    fn a_pane_without_folder_reads_as_not_folder() {
        let old: PersistedPane = serde_json::from_str(
            r#"{"id":1,"sandbox":"sb-a","project":"/code/app","branch":"nanosb/abc"}"#,
        )
        .unwrap();
        assert!(!old.folder);
        let folder = PersistedPane {
            folder: true,
            ..old
        };
        let json = serde_json::to_string(&folder).unwrap();
        assert!(json.contains(r#""folder":true"#), "{json}");
        assert!(serde_json::from_str::<PersistedPane>(&json).unwrap().folder);
    }

    /// A `workspace.json` from before the layout existed opens in Tabs (the
    /// default); the field is additive, so it stays version 1.
    #[test]
    fn old_workspace_loads_as_tabs() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        let old = r#"{"version":1,"panes":[{"id":1,"sandbox":"sb-a"}],
            "focused":1,"zoomed":null,"hidden":[]}"#;
        std::fs::write(&file, old).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.warning, None, "still version 1");
        assert_eq!(loaded.workspace.layout, Layout::Tabs);
        let ws = Workspace::from_persisted(loaded.workspace);
        assert_eq!(ws.snapshot().layout, Layout::Tabs);
    }

    /// `layout_set` is saved with the workspace and restored on the next
    /// start.
    #[test]
    fn layout_set_persists() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);
        let ws = Workspace::default();
        ws.add(
            NewPane {
                sandbox: "sb-a".into(),
                ..NewPane::default()
            },
            None,
        );
        assert_eq!(ws.persisted().layout, Layout::Tabs);
        ws.set_layout(Layout::Grid);
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["layout"], "grid");
        let restored = Workspace::from_persisted(load(&file).workspace);
        assert_eq!(restored.snapshot().layout, Layout::Grid);
        restored.set_layout(Layout::Tabs);
        assert_eq!(restored.persisted().layout, Layout::Tabs);
    }

    /// The splitter's width round-trips through `workspace.json`; a file
    /// without `drawer_width` (older builds, or never resized) loads as
    /// version 1 with the default width and is written without the field;
    /// an out-of-range saved width is clamped on load.
    #[test]
    fn drawer_width_persists_and_is_optional() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);

        // Without the field.
        let old = r#"{"version":1,"panes":[{"id":1,"sandbox":"sb-a"}],
            "focused":1,"zoomed":null,"hidden":[]}"#;
        std::fs::write(&file, old).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.warning, None, "still version 1");
        assert_eq!(loaded.workspace.drawer_width, None);
        let ws = Workspace::from_persisted(loaded.workspace);
        assert_eq!(ws.drawer_width(), DRAWER_WIDTH_DEFAULT);
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(raw.get("drawer_width").is_none(), "not written until set");

        // With the field: set, save, load.
        assert_eq!(ws.set_drawer_width(480), 480);
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["drawer_width"], 480);
        let restored = Workspace::from_persisted(load(&file).workspace);
        assert_eq!(restored.drawer_width(), 480);

        // Setting clamps.
        assert_eq!(restored.set_drawer_width(10), DRAWER_WIDTH_MIN);
        assert_eq!(restored.set_drawer_width(9000), DRAWER_WIDTH_MAX);

        // Loading clamps.
        for (saved, want) in [
            (100, DRAWER_WIDTH_MIN),
            (5000, DRAWER_WIDTH_MAX),
            (300, 300),
        ] {
            let json = format!(
                r#"{{"version":1,"panes":[],"focused":null,"zoomed":null,"hidden":[],"drawer_width":{saved}}}"#
            );
            std::fs::write(&file, json).unwrap();
            let loaded = load(&file);
            assert_eq!(loaded.warning, None);
            assert_eq!(
                Workspace::from_persisted(loaded.workspace).drawer_width(),
                want
            );
        }
    }

    /// The Sandboxes page drawer's width is its own field beside the
    /// Workspace panel's `drawer_width`: absent until set (and never
    /// written before), clamped to 420–720 when set and when loaded, and
    /// independent of the panel's width.
    #[test]
    fn sandboxes_drawer_width_is_clamped_and_persisted() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join(WORKSPACE_FILE);

        let old = r#"{"version":1,"panes":[],"focused":null,"zoomed":null,"hidden":[],"drawer_width":300}"#;
        std::fs::write(&file, old).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.warning, None, "still version 1");
        assert_eq!(loaded.workspace.sandboxes_drawer_width, None);
        let ws = Workspace::from_persisted(loaded.workspace);
        assert_eq!(ws.sandboxes_drawer_width(), SANDBOXES_DRAWER_WIDTH_DEFAULT);
        assert_eq!(SANDBOXES_DRAWER_WIDTH_DEFAULT, 480);
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(
            raw.get("sandboxes_drawer_width").is_none(),
            "not written until set"
        );

        // Set, save, load; the Workspace panel's width is untouched.
        assert_eq!(ws.set_sandboxes_drawer_width(512), 512);
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["sandboxes_drawer_width"], 512);
        assert_eq!(raw["drawer_width"], 300);
        let restored = Workspace::from_persisted(load(&file).workspace);
        assert_eq!(restored.sandboxes_drawer_width(), 512);
        assert_eq!(restored.drawer_width(), 300);

        // Setting clamps to 420..=720.
        assert_eq!(restored.set_sandboxes_drawer_width(10), 420);
        assert_eq!(restored.set_sandboxes_drawer_width(9000), 720);
        assert_eq!(restored.drawer_width(), 300);

        // Loading clamps.
        for (saved, want) in [(100, 420), (5000, 720), (600, 600)] {
            let json = format!(
                r#"{{"version":1,"panes":[],"focused":null,"zoomed":null,"hidden":[],"sandboxes_drawer_width":{saved}}}"#
            );
            std::fs::write(&file, json).unwrap();
            let loaded = load(&file);
            assert_eq!(loaded.warning, None);
            assert_eq!(
                Workspace::from_persisted(loaded.workspace).sandboxes_drawer_width(),
                want
            );
        }
    }

    /// The created set (with fingerprints) survives a save/load and its
    /// panes closing. A version-1 file from before the field seeds it on
    /// load from panes it marked created, fingerprinted from their current
    /// dir (skipped when the dir is absent or unreadable).
    #[test]
    fn created_sandboxes_persist_and_migrate() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("desktop").join(WORKSPACE_FILE);
        let sandboxes = dir.path().join("sandboxes");
        let stopped_dir = |name: &str| {
            let sb = sandboxes.join(name);
            std::fs::create_dir_all(&sb).unwrap();
            std::fs::write(
                sb.join("state.json"),
                format!(r#"{{"sandbox_name":"{name}","state":"stopped","pid":null,"exit_code":0,"started_at":"t0","config_hash":"","supervisor_pid":null}}"#),
            )
            .unwrap();
            sb
        };
        let ws = Workspace::default();
        let new_pane = |sandbox: &str| NewPane {
            project_id: None,
            folders: Vec::new(),
            sandbox: sandbox.into(),
            agent: Some("claude".into()),
            display_name: None,
            model: None,
            project: None,
            branch: None,
            folder: false,
            mode: PaneMode::Interactive,
        };
        let made_dir = stopped_dir("claude-made0001");
        let made = ws.add(new_pane("claude-made0001"), None);
        ws.mark_created(made, &sandboxes);
        ws.add(new_pane("attached-one"), None);
        // `/kill` stops the sandbox and closes the pane; its dir (and name) stay.
        struct Stop;
        impl crate::agents::SandboxKiller for Stop {
            fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
                true
            }
            fn kill(&self, _: &str) -> Result<(), ApiError> {
                Ok(())
            }
        }
        ws.kill_pane(made, &Stop).unwrap();
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert_eq!(raw["version"], 1);
        let entry = &raw["created_sandboxes"][0];
        assert_eq!(entry["name"], "claude-made0001");
        assert_eq!(entry["started_at"], "t0");
        assert!(entry["ino"].as_u64().is_some());
        assert!(entry["born_secs"].as_i64().is_some());

        let loaded = load(&file);
        assert_eq!(loaded.warning, None);
        let restored = Workspace::from_persisted(loaded.workspace);
        restored.seed_created_on_load(&sandboxes);
        assert_eq!(
            restored.created_sandboxes().get("claude-made0001"),
            CreationFingerprint::of(&made_dir).as_ref()
        );

        // A runtime that says the sandbox no longer exists drops its name.
        let gone = restored.add(new_pane("claude-made0001"), None);
        restored.drop_pane(gone);
        assert!(restored.created_sandboxes().is_empty());

        // A file written before the field: panes it marked created are
        // seeded from their current dir; a pane whose dir is absent, or has
        // no readable state.json, is not; attached panes never are.
        let old_dir = stopped_dir("claude-old00001");
        std::fs::create_dir_all(sandboxes.join("claude-half0003")).unwrap();
        stopped_dir("attached-two");
        let old = r#"{"version":1,"panes":[
            {"id":1,"sandbox":"claude-old00001","created":true},
            {"id":2,"sandbox":"claude-gone0002","created":true},
            {"id":3,"sandbox":"claude-half0003","created":true},
            {"id":4,"sandbox":"attached-two"}
        ],"focused":1,"zoomed":null,"hidden":[]}"#;
        std::fs::write(&file, old).unwrap();
        let loaded = load(&file);
        assert_eq!(loaded.warning, None, "still version 1");
        assert!(loaded.workspace.created_sandboxes.is_empty());
        let ws = Workspace::from_persisted(loaded.workspace);
        ws.seed_created_on_load(&sandboxes);
        let seeded = ws.created_sandboxes();
        assert_eq!(seeded.keys().collect::<Vec<_>>(), vec!["claude-old00001"]);
        assert_eq!(
            seeded.get("claude-old00001"),
            CreationFingerprint::of(&old_dir).as_ref()
        );
        let c = crate::commands::gc::candidates(dir.path(), &seeded, std::time::SystemTime::now());
        assert_eq!(c.mine, vec![old_dir]);

        // A saved name whose dir is gone is pruned on load.
        write_atomic(&file, &ws.persisted()).unwrap();
        std::fs::remove_dir_all(sandboxes.join("claude-old00001")).unwrap();
        let ws = Workspace::from_persisted(load(&file).workspace);
        ws.seed_created_on_load(&sandboxes);
        assert!(ws.created_sandboxes().is_empty());
        // Saving it again omits the empty field (the file stays readable by
        // builds that predate it).
        write_atomic(&file, &ws.persisted()).unwrap();
        let raw: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        assert!(raw.get("created_sandboxes").is_none());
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
        // A stopped sandbox's pane shows it stopped (Start), never a
        // terminal that reconnects in a loop.
        assert_eq!(
            status_of(&ws, 2),
            Some(PaneStatus::Stopped {
                code: Some(3),
                failed: false,
                reason: None,
                // The test's sandbox folders have no deploy.json.
                startable: false
            })
        );
        assert_eq!(
            status_of(&ws, 5),
            Some(PaneStatus::Stopped {
                code: None,
                failed: false,
                reason: None,
                // The test's sandbox folders have no deploy.json.
                startable: false
            })
        );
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

    #[test]
    fn a_persisted_clone_still_tears_down_after_a_relaunch() {
        use crate::reconcile::test_support::{git, make_clone, mount_of, repo};
        let src = repo();
        let root = tempfile::tempdir().unwrap();
        let clone = make_clone(src.path(), root.path(), "relaunch");
        let pm = mount_of(src.path(), &clone);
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

    /// The fingerprint's file identity is real on every platform (Windows:
    /// the folder's file id, not 0): stable for one folder, different for
    /// another with the same birth second and `started_at`, also in a path
    /// with spaces, non-ASCII and over 260 characters.
    #[test]
    fn a_fingerprint_names_its_folder_by_file_identity() {
        let root = tempfile::tempdir().unwrap();
        let mut base = root.path().join("a b é");
        while base.as_os_str().len() < 270 {
            base.push("long folder name");
        }
        let make = |name: &str| {
            let dir = base.join(name);
            std::fs::create_dir_all(&dir).unwrap();
            std::fs::write(
                dir.join("state.json"),
                r#"{"sandbox_name":"x","state":"stopped","pid":null,"exit_code":0,"started_at":"t0","config_hash":"h"}"#,
            )
            .unwrap();
            dir
        };
        let (a, b) = (make("a"), make("b"));
        let fa = CreationFingerprint::of(&a).unwrap();
        let fb = CreationFingerprint::of(&b).unwrap();
        assert_ne!(fa.ino, 0);
        assert_ne!(fa.ino, fb.ino);
        assert_eq!(CreationFingerprint::of(&a).unwrap(), fa);
    }

    /// P4: every store writer refuses a `desktop` folder that is a link
    /// (Unix symlink, Windows junction), naming the fix, and writes nothing
    /// through it; a real folder, a missing one and a sandbox's own files
    /// are fine.
    #[test]
    fn every_store_refuses_a_linked_desktop_folder() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home é");
        std::fs::create_dir_all(&home).unwrap();
        let target = root.path().join("elsewhere");
        std::fs::create_dir_all(&target).unwrap();
        std::fs::write(target.join(WORKSPACE_FILE), "{}").unwrap();
        let desktop = desktop_dir(&home);
        with_data_home(&home, || {
            assert!(refuse_linked_desktop(&desktop.join("settings.json")).is_ok());
            #[cfg(unix)]
            std::os::unix::fs::symlink(&target, &desktop).unwrap();
            #[cfg(windows)]
            crate::test_links::junction(&target, &desktop);

            let check = |r: std::io::Result<()>| {
                let e = r.expect_err("refused");
                assert!(e.to_string().contains("is a link"), "{e}");
                assert!(e.to_string().contains("move that folder to"), "{e}");
                assert!(e.to_string().contains("NANOSB_HOME"), "{e}");
            };
            check(write_atomic(
                &desktop.join(WORKSPACE_FILE),
                &PersistedWorkspace::default(),
            ));
            check(crate::settings_store::write_atomic(
                &crate::settings_store::settings_file(&home),
                &crate::settings_store::Settings::default(),
            ));
            check(crate::recent::record(&desktop.join(RECENT_FILE), "/p", 1).map(|_| ()));
            check(crate::sandbox_skills::write_atomic(
                &desktop.join("project-setup.json"),
                b"{}",
            ));
            // Loads refuse too: nothing is read through the link, and the
            // reason is said at launch.
            let loaded = load(&desktop.join(WORKSPACE_FILE));
            assert!(loaded
                .warning
                .as_deref()
                .unwrap_or("")
                .contains("is a link"));
            let view = crate::settings_store::load(&crate::settings_store::settings_file(&home));
            assert!(view.read_only, "settings can't be saved through the link");
            assert!(
                view.notices.iter().any(|n| n.contains("is a link")),
                "{:?}",
                view.notices
            );
            // Only the target's own file is there: nothing was written.
            assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
            // A sandbox's own files are not the app's data folder.
            let state = home.join("sandboxes").join("sb").join("state").join("f");
            assert!(refuse_linked_desktop(&state).is_ok());
        });
    }

    /// Q2: the folder is found by its path (`$NANOSB_HOME/desktop`), not
    /// its name: a linked folder named `desktop` anywhere else is not
    /// checked.
    #[test]
    fn only_the_data_homes_desktop_folder_is_checked() {
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join("home");
        std::fs::create_dir_all(&home).unwrap();
        let target = root.path().join("t");
        std::fs::create_dir_all(&target).unwrap();
        let other = root.path().join("projects").join("desktop");
        std::fs::create_dir_all(other.parent().unwrap()).unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(&target, &other).unwrap();
        #[cfg(windows)]
        crate::test_links::junction(&target, &other);
        with_data_home(&home, || {
            assert!(refuse_linked_desktop(&other.join("f.json")).is_ok());
            assert!(refuse_linked_desktop(&desktop_dir(&home).join("f.json")).is_ok());
        });
    }
}
