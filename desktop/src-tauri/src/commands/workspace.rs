//! Workspace commands: the panes and their layout ([`crate::store`]), slash commands typed
//! in the palette (`command_run`, parsed by `nanosb_commands::parse` exactly
//! like the TUI), `/kill` with project teardown ([`crate::agents`]), and the
//! side drawer's data (changed files, diff, branches, env, MCP, skills).
//!
//! Every change to the store is broadcast as a [`WorkspaceSnapshot`] on
//! [`WORKSPACE_EVENT`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

use nanosb_commands::{format_help, parse, Command, ParseResult};
use nanosb_host::gitcmd::{At, CloneGit, HostGit, UserRepo, NO_SUBMODULES};
use sandbox::ProjectMount;
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager};
use ts_rs::TS;

use crate::agents::{kill_and_teardown, ProtocolKiller, Teardown};
use crate::dto::SandboxAction;
use crate::error::{ApiError, ApiErrorCode};
use crate::looks::Looks;
use crate::persist::{
    clamp_drawer_width, clamp_sandboxes_drawer_width, CreatedSandbox, CreationFingerprint,
    PersistedClone, PersistedPane, PersistedWorkspace, Persister, DRAWER_WIDTH_DEFAULT,
    SANDBOXES_DRAWER_WIDTH_DEFAULT, SCHEMA_VERSION, WAITING_STEP,
};
use crate::store::{Layout, NewPane, Pane, PaneStatus, Store, WorkspaceSnapshot};

/// Event name carrying a [`WorkspaceSnapshot`] whenever the workspace changes.
pub const WORKSPACE_EVENT: &str = "app://workspace";

/// Themes the desktop has (`/theme` and the Settings toggle).
pub const DESKTOP_THEMES: &[&str] = &["dark", "light", "system"];

/// A pane's project clone, kept so `/kill` can tear it down and the drawer
/// can show its changes.
#[derive(Clone)]
pub struct PaneProject {
    pub mount: ProjectMount,
    /// Clone `HEAD` when the pane was created (`/diff` base).
    pub base: Option<String>,
}

#[derive(Default)]
struct Inner {
    store: Store,
    projects: HashMap<u32, PaneProject>,
    /// Panes whose clone is being saved ([`Workspace::save_project`]).
    saving: HashSet<u32>,
    /// The title bar's selected project (`None` = all projects).
    selected: Option<String>,
    /// Panes whose agent the desktop created (New agent, `/add`), as opposed
    /// to panes attached to an existing sandbox: only these are `/destroy`ed.
    created: HashSet<u32>,
    /// Sandboxes the desktop created, with their creation fingerprints,
    /// kept after their panes close (a `/kill` or `/destroy` only stops a
    /// sandbox; its state dir stays): the only sandboxes the desktop's `/gc`
    /// may remove, and only while the fingerprint matches. A name leaves the
    /// set once its sandbox is gone (`/gc` removed it, its dir is absent, or
    /// the runtime says it no longer exists).
    created_sandboxes: BTreeMap<String, CreationFingerprint>,
    /// `/sync on|off` per pane (unset = the global `gitsync.auto_sync`).
    sync_override: HashMap<u32, bool>,
    /// The clone `HEAD` the commit poller last saw, per pane.
    heads: HashMap<u32, String>,
    /// `[gitsync]` from the user settings (the TUI's defaults).
    gitsync: sandbox::settings::GitSyncSettings,
    /// The Workspace panel's width set with the splitter (`None` = never
    /// set: [`DRAWER_WIDTH_DEFAULT`], and not written to `workspace.json`).
    drawer_width: Option<u32>,
    /// The Sandboxes page drawer's width set with its splitter (`None` =
    /// never set: [`SANDBOXES_DRAWER_WIDTH_DEFAULT`], not written).
    sandboxes_drawer_width: Option<u32>,
    /// The request each creating pane was created from, kept until its
    /// create succeeds, so a failed create can be retried in place
    /// ([`Workspace::retry_request`]).
    create_requests: HashMap<u32, CreateRecord>,
    /// Stops the app asked for that are under way, by sandbox
    /// ([`Workspace::begin_stopping`] / [`Workspace::stop_ended`]).
    stops: HashMap<String, usize>,
    /// The watcher that owns each sandbox's stop or restart steps (the
    /// latest one [`Workspace::claim_steps`] gave out).
    step_owners: HashMap<(String, StepKind), u64>,
}

/// Which steps a watcher writes: a stop's (panes `Stopping`) or a
/// restart's (panes `Restarting`). A pane is only ever one of them, so the
/// two watchers of a stop during a restart never write the same pane.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum StepKind {
    Stop,
    Restart,
}

/// A creating pane's request ([`Inner::create_requests`]).
#[derive(Debug, Clone)]
pub struct CreateRecord {
    pub req: crate::new_agent::NewAgentReq,
    /// The failed create got as far as its supervisor: the sandbox folder
    /// it left (stopped by the host, its clone torn down) is this create's
    /// own, so a Retry removes it first. Never set for a create that failed
    /// earlier (the name may then be another sandbox's).
    pub leftover: bool,
    /// The create half of a Recreate: a Retry recreates again (the sandbox
    /// folder holds its conversations and sign-ins, so it is never removed),
    /// with what was read of the clone the first try saved and removed.
    pub recreate: Option<RecreateRetry>,
}

/// What a Recreate knew of its pane's clone ([`CreateRecord::recreate`]).
#[derive(Debug, Clone)]
pub struct RecreateRetry {
    pub clone: crate::new_agent::PaneClone,
    /// The branch per sub-repo of a multi-repo clone.
    pub repos: Option<Vec<(PathBuf, String)>>,
}

/// The workspace, managed by Tauri.
#[derive(Default)]
pub struct Workspace {
    inner: Mutex<Inner>,
    /// [`Pane::resumable`] by sandbox, once its pane command was read (it is
    /// written once, at create).
    resumable: Mutex<HashMap<String, bool>>,
}

/// Whether a pane of `agent` in the sandbox at `sandbox_dir` can continue
/// a conversation ([`crate::resume::can_continue`]): its pane command, else
/// (no [`super::pty::PANE_COMMAND_FILE`], the sandbox exists) the command
/// the terminal will derive and write back ([`super::pty::pane_command`]);
/// `None` while the sandbox is still being created (not cached then).
/// Never writes.
pub fn pane_resumable(agent: Option<&str>, folder: bool, sandbox_dir: &Path) -> Option<bool> {
    let cmd = match super::pty::read_pane_command(sandbox_dir).ok()? {
        Some(cmd) => cmd,
        None if sandbox_dir.join("config.json").is_file() => {
            super::pty::derived_pane_command(sandbox_dir, agent)
                .unwrap_or_else(super::pty::shell_command)
        }
        None => return None,
    };
    Some(agent.is_some_and(|a| {
        !super::pty::is_shell(&cmd) && crate::resume::can_continue(a, &cmd, folder)
    }))
}

impl Workspace {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn snapshot(&self) -> WorkspaceSnapshot {
        self.lock().store.snapshot()
    }

    /// [`Self::snapshot`] with [`Pane::resumable`] filled in from each
    /// sandbox's pane command under `sandboxes_root` (what the WebView gets).
    pub fn ui_snapshot(&self, sandboxes_root: &Path) -> WorkspaceSnapshot {
        let mut snap = self.snapshot();
        let mut cache = self.resumable.lock().unwrap_or_else(|p| p.into_inner());
        for pane in &mut snap.panes {
            if pane.mode != crate::store::PaneMode::Interactive {
                continue;
            }
            pane.resumable = match cache.get(&pane.sandbox) {
                Some(r) => *r,
                None => {
                    let r = pane_resumable(
                        pane.agent.as_deref(),
                        pane.folder,
                        &sandboxes_root.join(&pane.sandbox),
                    );
                    if let Some(r) = r {
                        cache.insert(pane.sandbox.clone(), r);
                    }
                    r.unwrap_or(false)
                }
            };
        }
        snap
    }

    /// Add a pane (with its project clone, if the creator made one).
    pub fn add(&self, pane: NewPane, project: Option<ProjectMount>) -> u32 {
        // Read the clone's HEAD before taking the lock (it runs git).
        let project = project.map(|mount| {
            let base = mount.worktree_base.as_deref().and_then(clone_head);
            PaneProject { mount, base }
        });
        let mut inner = self.lock();
        let id = inner.store.add(pane);
        if let Some(project) = project {
            inner.projects.insert(id, project);
        }
        id
    }

    /// Add a pane for an agent that is still being created: it shows
    /// `Loading { step }` (so its terminal does not open yet).
    pub fn add_creating(&self, pane: NewPane, step: &str) -> u32 {
        let id = self.add(pane, None);
        self.set_status(
            id,
            PaneStatus::Loading {
                step: step.to_string(),
            },
        );
        id
    }

    /// [`Workspace::add_creating`] unless another pane already has its
    /// sandbox name: checked and added under one lock, so two quick creates
    /// can't both claim a name (`None` then).
    pub fn add_creating_unique(&self, pane: NewPane, step: &str) -> Option<u32> {
        let mut inner = self.lock();
        if inner
            .store
            .snapshot()
            .panes
            .iter()
            .any(|p| p.sandbox == pane.sandbox)
        {
            return None;
        }
        let id = inner.store.add(pane);
        if let Some(p) = inner.store.get_mut(id) {
            p.startup = None;
            p.status = PaneStatus::Loading {
                step: step.to_string(),
            };
        }
        Some(id)
    }

    /// Whether pane `id` still exists.
    pub fn has_pane(&self, id: u32) -> bool {
        self.lock().store.get(id).is_some()
    }

    /// Hand a created agent's project clone to pane `id` (so `/kill` tears it
    /// down and `workspace.json` saves it) and show the clone's branch.
    /// Returns the mount back when the pane is gone.
    pub fn set_project(
        &self,
        id: u32,
        project: Option<ProjectMount>,
    ) -> Result<(), Option<Box<ProjectMount>>> {
        let Some(mount) = project else {
            return if self.has_pane(id) { Ok(()) } else { Err(None) };
        };
        let base = mount.worktree_base.as_deref().and_then(clone_head);
        let branch = nanosb_host::agent::mount_branch(&mount);
        let mut inner = self.lock();
        let Some(pane) = inner.store.panes.iter_mut().find(|p| p.id == id) else {
            return Err(Some(Box::new(mount)));
        };
        if branch.is_some() {
            pane.branch = branch;
        }
        inner.projects.insert(id, PaneProject { mount, base });
        Ok(())
    }

    /// The state `workspace.json` holds (status is re-derived on restore).
    pub fn persisted(&self) -> PersistedWorkspace {
        let inner = self.lock();
        let store = &inner.store;
        PersistedWorkspace {
            version: SCHEMA_VERSION,
            panes: store
                .panes
                .iter()
                .map(|p| PersistedPane {
                    id: p.id,
                    sandbox: p.sandbox.clone(),
                    agent: p.agent.clone(),
                    display_name: p.display_name.clone(),
                    mode: p.mode,
                    model: p.model.clone(),
                    project: p.project.clone(),
                    branch: p.branch.clone(),
                    folder: p.folder,
                    project_clone: inner
                        .projects
                        .get(&p.id)
                        .map(|pp| PersistedClone::from_mount(&pp.mount, pp.base.clone())),
                    created: inner.created.contains(&p.id),
                })
                .collect(),
            focused: store.focused_id(),
            zoomed: store.snapshot().zoomed,
            hidden: store.hidden_in_order().to_vec(),
            project: inner.selected.clone(),
            layout: store.layout,
            drawer_width: inner.drawer_width,
            sandboxes_drawer_width: inner.sandboxes_drawer_width,
            created_sandboxes: inner
                .created_sandboxes
                .iter()
                .map(|(name, fp)| CreatedSandbox {
                    name: name.clone(),
                    fingerprint: fp.clone(),
                })
                .collect(),
        }
    }

    /// The project switcher's selection (`None` = all projects).
    pub fn selected_project(&self) -> Option<String> {
        self.lock().selected.clone()
    }

    /// Switch the Workspace between tabs and the grid.
    pub fn set_layout(&self, layout: Layout) {
        self.lock().store.set_layout(layout);
    }

    /// The Workspace panel's width (px), [`DRAWER_WIDTH_DEFAULT`] until the
    /// splitter sets one.
    pub fn drawer_width(&self) -> u32 {
        self.lock().drawer_width.unwrap_or(DRAWER_WIDTH_DEFAULT)
    }

    /// Set the Workspace panel's width, clamped; returns the width kept.
    pub fn set_drawer_width(&self, width: u32) -> u32 {
        let width = clamp_drawer_width(width);
        self.lock().drawer_width = Some(width);
        width
    }

    /// The Sandboxes page drawer's width (px),
    /// [`SANDBOXES_DRAWER_WIDTH_DEFAULT`] until its splitter sets one.
    pub fn sandboxes_drawer_width(&self) -> u32 {
        self.lock()
            .sandboxes_drawer_width
            .unwrap_or(SANDBOXES_DRAWER_WIDTH_DEFAULT)
    }

    /// Set the Sandboxes page drawer's width, clamped; returns the width kept.
    pub fn set_sandboxes_drawer_width(&self, width: u32) -> u32 {
        let width = clamp_sandboxes_drawer_width(width);
        self.lock().sandboxes_drawer_width = Some(width);
        width
    }

    /// Select a project for the switcher (`None` = all projects).
    pub fn select_project(&self, project: Option<String>) {
        self.lock().selected = project;
    }

    /// Rebuild the workspace from `workspace.json`. Every pane starts
    /// `Loading` ([`WAITING_STEP`]) until the runtime says what became of its
    /// sandbox ([`crate::persist::restore_panes`]); project clones are
    /// restored so `/kill` still tears them down.
    pub fn from_persisted(saved: PersistedWorkspace) -> Self {
        let mut panes = Vec::new();
        let mut projects = HashMap::new();
        let mut created = HashSet::new();
        for p in saved.panes {
            if p.created {
                created.insert(p.id);
            }
            if let Some(clone) = &p.project_clone {
                projects.insert(
                    p.id,
                    PaneProject {
                        mount: clone.to_mount(),
                        base: clone.base.clone(),
                    },
                );
            }
            panes.push(Pane {
                id: p.id,
                sandbox: p.sandbox,
                agent: p.agent,
                display_name: p.display_name,
                model: p.model,
                project: p.project,
                branch: p.branch,
                folder: p.folder,
                mode: p.mode,
                status: PaneStatus::Loading {
                    step: WAITING_STEP.into(),
                },
                startup: None,
                stopping: None,
                stopping_before: None,
                resumable: false,
            });
        }
        let store = Store::restore(
            panes,
            saved.focused,
            saved.zoomed,
            &saved.hidden,
            saved.layout,
        );
        Self {
            inner: Mutex::new(Inner {
                store,
                projects,
                selected: saved.project,
                drawer_width: saved.drawer_width.map(clamp_drawer_width),
                sandboxes_drawer_width: saved
                    .sandboxes_drawer_width
                    .map(clamp_sandboxes_drawer_width),
                created,
                created_sandboxes: saved
                    .created_sandboxes
                    .into_iter()
                    .map(|c| (c.name, c.fingerprint))
                    .collect(),
                ..Inner::default()
            }),
            resumable: Mutex::default(),
        }
    }

    /// `(id, sandbox)` of panes still waiting for the runtime.
    pub fn waiting_panes(&self) -> Vec<(u32, String)> {
        self.lock()
            .store
            .panes
            .iter()
            .filter(|p| matches!(&p.status, PaneStatus::Loading { step } if step == WAITING_STEP))
            .map(|p| (p.id, p.sandbox.clone()))
            .collect()
    }

    /// Remove a pane whose sandbox no longer exists (its name leaves the
    /// created set too); returns its project clone (if any), which the
    /// caller tears down on that evidence.
    pub fn drop_pane(&self, id: u32) -> Option<ProjectMount> {
        let mut inner = self.lock();
        if let Some(sandbox) = inner.store.get(id).map(|p| p.sandbox.clone()) {
            inner.created_sandboxes.remove(&sandbox);
        }
        inner.forget_pane(id);
        inner.projects.remove(&id).map(|p| p.mount)
    }

    /// Take a pane's project clone out (for teardown).
    pub fn take_project(&self, id: u32) -> Option<ProjectMount> {
        self.lock().projects.remove(&id).map(|p| p.mount)
    }

    /// Run `f`, which saves pane `id`'s project clone, on a copy of what the
    /// pane knows of it. The pane goes on naming its clone meanwhile (it is in
    /// `workspace.json`), so an app that quits halfway finds it again. The
    /// clone leaves the pane once `f` tore it down. `Conflict` while another
    /// save of it is under way.
    pub fn save_project<T>(
        &self,
        id: u32,
        f: impl FnOnce(Option<&mut ProjectMount>) -> T,
    ) -> Result<T, ApiError> {
        struct Saving<'a>(&'a Workspace, u32);
        impl Drop for Saving<'_> {
            fn drop(&mut self) {
                self.0.lock().saving.remove(&self.1);
            }
        }
        let mut project = {
            let mut inner = self.lock();
            if !inner.saving.insert(id) {
                return Err(ApiError::new(
                    ApiErrorCode::Conflict,
                    "Its project work is already being saved. Try again in a moment.",
                ));
            }
            inner.projects.get(&id).cloned()
        };
        let saving = Saving(self, id);
        let out = f(project.as_mut().map(|p| &mut p.mount));
        let mut inner = self.lock();
        match project {
            Some(p) if p.mount.worktree_base.is_some() => {
                if inner.projects.contains_key(&id) {
                    inner.projects.insert(id, p);
                }
            }
            _ => {
                inner.projects.remove(&id);
            }
        }
        drop(inner);
        drop(saving);
        Ok(out)
    }

    /// Clone directories current panes reference.
    pub fn referenced_clones(&self) -> HashSet<PathBuf> {
        self.lock()
            .projects
            .values()
            .filter_map(|p| p.mount.worktree_base.clone())
            .collect()
    }

    /// Host projects of the panes (their source repos), for the orphan
    /// reconcile.
    pub fn known_projects(&self) -> Vec<PathBuf> {
        let inner = self.lock();
        let mut out: Vec<PathBuf> = inner
            .store
            .panes
            .iter()
            .filter_map(|p| p.project.as_deref().map(PathBuf::from))
            .chain(inner.projects.values().map(|p| p.mount.source_path.clone()))
            .collect();
        out.sort();
        out.dedup();
        out
    }

    /// Set a pane's status; `false` when the pane is gone.
    /// Set pane `id`'s status; `false` when the pane is gone. Drops its
    /// start-up steps unless the status is `Error` (a failed create keeps
    /// them, its failing step marked by [`Workspace::fail_startup`]).
    pub fn set_status(&self, id: u32, status: PaneStatus) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p) => {
                if !matches!(status, PaneStatus::Error { .. }) {
                    p.startup = None;
                }
                p.status = status;
                true
            }
            None => false,
        }
    }

    /// Start pane `id`'s stopped sandbox again: only a `Stopped` pane may
    /// (checked and changed under one lock, so a second Start is refused);
    /// it shows `startup` (`Loading` at its active step). Returns the
    /// sandbox and the pane's mode.
    pub fn begin_start(
        &self,
        id: u32,
        startup: crate::startup::StartupProgress,
    ) -> Result<(String, crate::store::PaneMode), ApiError> {
        let mut inner = self.lock();
        let Some(p) = inner.store.get_mut(id) else {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("no pane {id}"),
            ));
        };
        match &p.status {
            PaneStatus::Stopped {
                startable: true, ..
            } => {}
            PaneStatus::Stopped { .. } => {
                return Err(ApiError::new(
                    ApiErrorCode::Conflict,
                    format!(
                        "{} can't be started again (it never ran, or its project clone is gone); recreate it",
                        p.sandbox
                    ),
                ))
            }
            _ => {
                return Err(ApiError::new(
                    ApiErrorCode::Conflict,
                    format!("{} is not stopped, so there is nothing to start", p.sandbox),
                ))
            }
        }
        if let Some(step) = startup.active_label() {
            p.status = PaneStatus::Loading {
                step: step.to_string(),
            };
        }
        p.startup = Some(startup);
        Ok((p.sandbox.clone(), p.mode))
    }

    /// Pane `id` follows a start its sandbox is already in (begun outside
    /// the pane: the Sandboxes page's Start, the CLI): it shows `startup`
    /// like a Start ([`Workspace::begin_start`]) instead of opening a
    /// terminal on a sandbox that can't take one yet. Only a pane with no
    /// live session and no start or create of its own under way (a new pane
    /// still attaching, a stopped one, also after a failed Start, an exited
    /// one, a dropped terminal) takes it; `None` otherwise.
    pub fn begin_follow_start(
        &self,
        id: u32,
        startup: crate::startup::StartupProgress,
    ) -> Option<(String, crate::store::PaneMode)> {
        let mut inner = self.lock();
        let p = inner.store.get_mut(id)?;
        let own_steps = p.startup.is_some();
        let idle = match &p.status {
            PaneStatus::Loading { step } => step == crate::store::ATTACH_STEP && !own_steps,
            PaneStatus::Stopped { .. } | PaneStatus::Exited { .. } => true,
            // A failed create keeps its steps: it has no sandbox to follow.
            PaneStatus::Error { .. } => !own_steps,
            PaneStatus::Connected | PaneStatus::Stopping => false,
        };
        if !idle {
            return None;
        }
        if let Some(step) = startup.active_label() {
            p.status = PaneStatus::Loading {
                step: step.to_string(),
            };
        }
        p.startup = Some(startup);
        Some((p.sandbox.clone(), p.mode))
    }

    /// Set pane `id`'s status to `next` only while it is still `expected`
    /// (a late report must not replace a newer state); `true` when changed.
    pub fn replace_status(&self, id: u32, expected: &PaneStatus, next: PaneStatus) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p) if &p.status == expected && p.startup.is_none() => {
                p.status = next;
                true
            }
            _ => false,
        }
    }

    /// Pane `id`'s status (`None` when the pane is gone).
    pub fn status_of(&self, id: u32) -> Option<PaneStatus> {
        self.lock().store.get(id).map(|p| p.status.clone())
    }

    /// A session's end ([`crate::commands::pty`]): pane `id` shows `next`
    /// unless a stop the app asked for is under way or has settled it
    /// (`Stopping`, `Stopped`: that stop sets what comes next). `false` when
    /// nothing changed.
    pub fn end_session(&self, id: u32, next: PaneStatus) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p)
                if !matches!(p.status, PaneStatus::Stopping | PaneStatus::Stopped { .. })
                    && !crate::restart::is_restarting(&p.status) =>
            {
                p.startup = None;
                p.status = next;
                true
            }
            _ => false,
        }
    }

    /// A stop the app asked for: every pane of `sandbox` with a live
    /// session (Live, attaching its terminal, or restarting) shows `Stopping`; one
    /// whose session already ended (Exited, Disconnected, a dropped
    /// terminal) is returned unchanged; one being created or started,
    /// waiting for the runtime, stopped or stopping is left out. Returns
    /// the panes with the status each had. Counts the stop as
    /// under way until [`Workspace::stop_ended`].
    pub fn begin_stopping(&self, sandbox: &str) -> Vec<(u32, PaneStatus)> {
        let mut inner = self.lock();
        *inner.stops.entry(sandbox.to_string()).or_default() += 1;
        let mut changed = Vec::new();
        for p in inner.store.panes.iter_mut() {
            if p.sandbox != sandbox || p.startup.is_some() {
                continue;
            }
            match &p.status {
                PaneStatus::Connected => {}
                PaneStatus::Loading { step }
                    if step == crate::store::ATTACH_STEP
                        || step == crate::persist::REATTACH_STEP
                        || step == crate::restart::RESTART_STEP => {}
                // Its session already ended: returned, not marked.
                PaneStatus::Exited { .. } | PaneStatus::Error { .. } => {
                    changed.push((p.id, p.status.clone()));
                    continue;
                }
                _ => continue,
            }
            // A restart's steps come back if this stop is refused (end_transition).
            p.stopping_before = if crate::restart::is_restarting(&p.status) {
                p.stopping.take()
            } else {
                None
            };
            changed.push((p.id, std::mem::replace(&mut p.status, PaneStatus::Stopping)));
            // Its steps from now on ([`crate::stopping`]).
            p.stopping = Some(crate::stopping::for_stop(super::agents::now_ms()));
        }
        changed
    }

    /// Panes `marked` (by a restart) show `progress` while they are Restarting.
    pub fn set_stopping(
        &self,
        marked: &[(u32, PaneStatus)],
        progress: crate::startup::StartupProgress,
    ) {
        let mut inner = self.lock();
        for (id, _) in marked {
            if let Some(p) = inner.store.get_mut(*id) {
                p.stopping = Some(progress.clone());
            }
        }
    }

    /// A new watcher of `sandbox`'s `kind` steps: it owns them from now on
    /// (an older one's writes are refused). Returns its token.
    pub fn claim_steps(&self, sandbox: &str, kind: StepKind) -> u64 {
        let mut inner = self.lock();
        let token = inner
            .step_owners
            .entry((sandbox.to_string(), kind))
            .or_default();
        *token += 1;
        *token
    }

    /// Whether `token` still owns `sandbox`'s `kind` steps.
    pub fn owns_steps(&self, sandbox: &str, kind: StepKind, token: u64) -> bool {
        self.lock()
            .step_owners
            .get(&(sandbox.to_string(), kind))
            .is_some_and(|t| *t == token)
    }

    /// Move the `kind` steps of `sandbox`'s panes (those `Stopping` for a
    /// stop, `Restarting` for a restart) to step `id`
    /// ([`crate::stopping::apply`]), if `token` owns them. `true` when any
    /// changed.
    #[allow(clippy::too_many_arguments)]
    pub fn advance_stopping(
        &self,
        sandbox: &str,
        kind: StepKind,
        token: u64,
        id: &str,
        detail: Option<String>,
        bytes: Option<(u64, u64)>,
        now_ms: u64,
    ) -> bool {
        let mut inner = self.lock();
        if inner.step_owners.get(&(sandbox.to_string(), kind)) != Some(&token) {
            return false;
        }
        let mut changed = false;
        for p in inner.store.panes.iter_mut() {
            let mine = match kind {
                StepKind::Stop => p.status == PaneStatus::Stopping,
                StepKind::Restart => crate::restart::is_restarting(&p.status),
            };
            if p.sandbox != sandbox || !mine {
                continue;
            }
            if let Some(progress) = p.stopping.as_mut() {
                changed |= crate::stopping::apply(progress, id, detail.clone(), bytes, now_ms);
            }
        }
        changed
    }

    /// Whether pane `id` holds a git clone (project work a Kill, Remove or
    /// Recreate saves). A folder-mode pane or one with no project has none.
    pub fn has_clone(&self, id: u32) -> bool {
        self.lock()
            .projects
            .get(&id)
            .is_some_and(|p| p.mount.worktree_base.is_some())
    }

    /// Whether any pane of `sandbox` holds a git clone ([`Workspace::has_clone`]).
    pub fn sandbox_has_clone(&self, sandbox: &str) -> bool {
        let inner = self.lock();
        inner
            .store
            .panes
            .iter()
            .filter(|p| p.sandbox == sandbox)
            .any(|p| {
                inner
                    .projects
                    .get(&p.id)
                    .is_some_and(|pp| pp.mount.worktree_base.is_some())
            })
    }

    /// Whether any pane of `sandbox` is stopping or restarting.
    pub fn in_transition(&self, sandbox: &str) -> bool {
        self.lock()
            .store
            .panes
            .iter()
            .any(|p| p.sandbox == sandbox && crate::store::in_transition(&p.status))
    }

    /// A stop of `sandbox` begun with [`Workspace::begin_stopping`] ended
    /// (sent or failed). Returns how many are still under way.
    pub fn stop_ended(&self, sandbox: &str) -> usize {
        let mut inner = self.lock();
        let left = match inner.stops.get_mut(sandbox) {
            Some(n) => {
                *n = n.saturating_sub(1);
                *n
            }
            None => 0,
        };
        if left == 0 {
            inner.stops.remove(sandbox);
        }
        left
    }

    /// The stop of `panes` ([`Workspace::begin_stopping`]) ended: each pane
    /// still `Stopping` shows `next(its earlier status)`. `true` when any
    /// changed.
    pub fn end_stopping(
        &self,
        panes: &[(u32, PaneStatus)],
        next: impl Fn(&PaneStatus) -> PaneStatus,
    ) -> bool {
        self.end_transition(panes, &PaneStatus::Stopping, next)
    }

    /// Each pane of `panes` still showing `during` shows `next(its earlier
    /// status)`. `true` when any changed.
    pub fn end_transition(
        &self,
        panes: &[(u32, PaneStatus)],
        during: &PaneStatus,
        next: impl Fn(&PaneStatus) -> PaneStatus,
    ) -> bool {
        let mut inner = self.lock();
        let mut changed = false;
        for (id, before) in panes {
            if let Some(p) = inner.store.get_mut(*id) {
                if &p.status == during {
                    p.status = next(before);
                    // Back to Restarting (a refused stop): its own steps again.
                    if crate::restart::is_restarting(&p.status) {
                        if let Some(steps) = p.stopping_before.take() {
                            p.stopping = Some(steps);
                        }
                    } else {
                        p.stopping_before = None;
                    }
                    changed = true;
                }
            }
        }
        changed
    }

    /// A restart the app asked for ([`crate::restart`]): every pane of
    /// `sandbox` that shows its session, or its end (Live, attaching,
    /// Exited, a dropped terminal), shows `restarting`; one being created
    /// or started, waiting for the runtime, stopped or stopping is left
    /// out. Returns the panes changed with the status each had.
    pub fn begin_transition(
        &self,
        sandbox: &str,
        restarting: PaneStatus,
    ) -> Vec<(u32, PaneStatus)> {
        let mut inner = self.lock();
        let mut changed = Vec::new();
        for p in inner.store.panes.iter_mut() {
            if p.sandbox != sandbox || p.startup.is_some() {
                continue;
            }
            let shows_session = match &p.status {
                PaneStatus::Connected | PaneStatus::Exited { .. } | PaneStatus::Error { .. } => {
                    true
                }
                PaneStatus::Loading { step } => {
                    step == crate::store::ATTACH_STEP || step == crate::persist::REATTACH_STEP
                }
                _ => false,
            };
            if shows_session {
                changed.push((p.id, std::mem::replace(&mut p.status, restarting.clone())));
            }
        }
        changed
    }

    /// Show `startup` on creating pane `id`: `Loading` at its active step.
    pub fn set_startup(&self, id: u32, startup: crate::startup::StartupProgress) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p) => {
                if let Some(step) = startup.active_label() {
                    p.status = PaneStatus::Loading {
                        step: step.to_string(),
                    };
                }
                p.startup = Some(startup);
                true
            }
            None => false,
        }
    }

    /// Change pane `id`'s start-up steps in place and show the result (see
    /// [`Workspace::set_startup`]); `false` when the pane is gone or has none.
    pub fn update_startup(
        &self,
        id: u32,
        f: impl FnOnce(&mut crate::startup::StartupProgress),
    ) -> bool {
        let Some(mut sp) = self.lock().store.get(id).and_then(|p| p.startup.clone()) else {
            return false;
        };
        f(&mut sp);
        self.set_startup(id, sp)
    }

    /// A create failed: pane `id` shows `Error { msg }` with its active
    /// start-up step marked failed at `now_ms`.
    pub fn fail_startup(&self, id: u32, msg: String, now_ms: u64) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p) => {
                if let Some(sp) = p.startup.as_mut() {
                    sp.fail(now_ms);
                }
                p.status = PaneStatus::Error { msg };
                true
            }
            None => false,
        }
    }

    /// A Start failed ([`crate::commands::start`]): pane `id` is `Stopped`
    /// again (failed, `reason`), its active start-up step marked failed at
    /// `now_ms` and kept.
    pub fn fail_start(&self, id: u32, reason: String, startable: bool, now_ms: u64) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p) => {
                if let Some(sp) = p.startup.as_mut() {
                    sp.fail(now_ms);
                }
                p.status = PaneStatus::Stopped {
                    code: None,
                    failed: true,
                    reason: Some(reason),
                    startable,
                };
                true
            }
            None => false,
        }
    }

    /// A pane for `sandbox` is being created by the app (its request is kept
    /// until the create succeeds): its variables are the stores' even
    /// before its sandbox-env file is written.
    pub(crate) fn creating_in_app(&self, sandbox: &str) -> bool {
        let inner = self.lock();
        inner
            .store
            .panes
            .iter()
            .any(|p| p.sandbox == sandbox && inner.create_requests.contains_key(&p.id))
    }

    /// Keep the request pane `id` is being created from (until it succeeds).
    pub fn keep_request(&self, id: u32, req: crate::new_agent::NewAgentReq) {
        self.lock().create_requests.insert(
            id,
            CreateRecord {
                req,
                leftover: false,
                recreate: None,
            },
        );
    }

    /// Pane `id`'s old sandbox is gone and it is created again from `req`: a
    /// failure from here on is retried by [`CreateRecord::recreate`].
    pub fn keep_recreate(
        &self,
        id: u32,
        req: crate::new_agent::NewAgentReq,
        recreate: RecreateRetry,
    ) {
        self.lock().create_requests.insert(
            id,
            CreateRecord {
                req,
                leftover: false,
                recreate: Some(recreate),
            },
        );
    }

    /// The failed Recreate pane `id` can retry, if that is what it shows.
    pub fn failed_recreate(&self, id: u32) -> Option<RecreateRetry> {
        self.retry_request(id).ok()?.1.recreate
    }

    /// Pane `id`'s create succeeded: its request is no longer needed.
    pub fn forget_request(&self, id: u32) {
        self.lock().create_requests.remove(&id);
    }

    /// Pane `id`'s create failed; `leftover`: it left its own stopped
    /// sandbox folder ([`CreateRecord::leftover`]).
    pub fn set_leftover(&self, id: u32, leftover: bool) {
        if let Some(r) = self.lock().create_requests.get_mut(&id) {
            // Never the folder of a sandbox that is recreated.
            r.leftover = leftover && r.recreate.is_none();
        }
    }

    /// What a Retry of pane `id` creates again: its sandbox name and kept
    /// request. `Conflict` unless its create failed and the request was
    /// kept (a pane restored after a relaunch has none: create it again from
    /// New sandbox).
    pub fn retry_request(&self, id: u32) -> Result<(String, CreateRecord), ApiError> {
        let inner = self.lock();
        let Some(p) = inner.store.get(id) else {
            return Err(ApiError::new(
                ApiErrorCode::NotFound,
                format!("no pane {id}"),
            ));
        };
        let failed = matches!(p.status, PaneStatus::Error { .. }) && p.startup.is_some();
        match inner.create_requests.get(&id) {
            Some(r) if failed => Ok((p.sandbox.clone(), r.clone())),
            _ if !failed => Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{} did not fail to be created, so there is nothing to retry", p.sandbox),
            )),
            _ => Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!(
                    "{}'s request is no longer known (the app was restarted): create it again from New sandbox",
                    p.sandbox
                ),
            )),
        }
    }

    /// Whether pane `id`'s create failed: `Error` with its start-up steps
    /// still shown ([`Workspace::fail_startup`]; a session that ends in an
    /// error has none). Its sandbox was never created, so nothing dials it.
    pub fn create_failed(&self, id: u32) -> bool {
        self.lock()
            .store
            .get(id)
            .is_some_and(|p| matches!(p.status, PaneStatus::Error { .. }) && p.startup.is_some())
    }

    /// Switch pane `id` to `mode` (e.g. headless once its sandbox was
    /// recreated without an exec PTY); `false` when the pane is gone.
    pub fn set_mode(&self, id: u32, mode: crate::store::PaneMode) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p) => {
                p.mode = mode;
                true
            }
            None => false,
        }
    }

    /// `/kill` pane `id`: kill its sandbox, tear down its project clone and
    /// remove the pane. On a failed kill the pane and its clone stay, and so
    /// they do when the clone could not be saved: the sandbox is stopped then,
    /// and another Kill saves it again. The caller closes the pane's terminal.
    /// Returns `(sandbox, teardown)`.
    pub fn kill_pane(
        &self,
        id: u32,
        killer: &dyn crate::agents::SandboxKiller,
    ) -> Result<(String, Teardown), ApiError> {
        let sandbox = self.sandbox_of(id)?;
        let t = self.save_project(id, |mount| kill_and_teardown(killer, &sandbox, mount))??;
        if let Teardown::Failed { error } = &t {
            return Err(ApiError::new(
                ApiErrorCode::SaveFailed,
                format!(
                    "{sandbox} is stopped, but its project work could not be saved: {error}. Its pane and its clone ({}) were kept. Kill it again to try once more, or close the pane and keep the clone.",
                    self.clone_path(id)
                ),
            ));
        }
        self.close_killed(id);
        Ok((sandbox, t))
    }

    fn close_killed(&self, id: u32) {
        let mut inner = self.lock();
        inner.forget_pane(id);
        inner.projects.remove(&id);
    }

    /// [`Workspace::kill_pane`] without saving: the user chose to close the
    /// pane and keep its clone, whose work can't be saved.
    pub fn kill_pane_keeping_clone(
        &self,
        id: u32,
        killer: &dyn crate::agents::SandboxKiller,
    ) -> Result<(String, Teardown), ApiError> {
        let sandbox = self.sandbox_of(id)?;
        self.stop_saving(id);
        let clone = self.save_project(id, |mount| match killer.kill(&sandbox) {
            Err(e) if e.code != ApiErrorCode::NotFound => Err(e),
            _ => Ok(mount.and_then(keep_clone)),
        })??;
        self.close_killed(id);
        let teardown = match clone {
            Some(clone) => Teardown::Left {
                cleanup: nanosb_host::clone_ops::cleanup_command(&clone),
                clone,
            },
            None => Teardown::NoClone,
        };
        Ok((sandbox, teardown))
    }

    /// Whether a Kill saves pane `id`'s clone now.
    pub fn is_saving(&self, id: u32) -> bool {
        self.lock().saving.contains(&id)
    }

    /// End a save of pane `id`'s clone that runs (a Kill), and wait until it
    /// has: the user keeps the clone as it is instead. What it saved stays.
    pub fn stop_saving(&self, id: u32) {
        let clone = {
            let inner = self.lock();
            let saving = inner.saving.contains(&id);
            let clone = inner
                .projects
                .get(&id)
                .and_then(|p| p.mount.worktree_base.clone());
            clone.filter(|_| saving)
        };
        let Some(clone) = clone else {
            return;
        };
        sandbox::clone_worker::stop_saving(&clone);
        let until = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self.lock().saving.contains(&id) && std::time::Instant::now() < until {
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }

    /// Mark the clones of panes `ids` as kept by the user (a Remove that
    /// leaves them). Returns where they are.
    pub fn keep_clones(&self, ids: &[u32]) -> Result<Vec<String>, ApiError> {
        let mut kept = Vec::new();
        for &id in ids {
            kept.extend(self.save_project(id, |mount| mount.and_then(keep_clone))?);
        }
        Ok(kept)
    }

    /// Recreate pane `id`'s sandbox, first half: kill it and tear down its
    /// project clone (work committed and fetched back to the source repo),
    /// keeping the pane. On a failed kill nothing changes; on a failed
    /// teardown the clone stays with the pane and the error says where it
    /// is (nothing is recreated). The caller closes the terminal and creates
    /// the sandbox again in the same pane. Returns the sandbox and the
    /// teardown's notes (work saved under a `-moved-` ref).
    pub fn stop_for_recreate(
        &self,
        id: u32,
        killer: &dyn crate::agents::SandboxKiller,
    ) -> Result<(String, Vec<String>), ApiError> {
        let sandbox = self.sandbox_of(id)?;
        match self.save_project(id, |mount| kill_and_teardown(killer, &sandbox, mount))? {
            Ok(Teardown::Failed { error }) => {
                let clone = self.clone_path(id);
                Err(ApiError::new(
                    ApiErrorCode::Conflict,
                    format!(
                        "{sandbox} is stopped, but its project work could not be saved: {error}. Its clone was kept at {clone}, and the sandbox was not recreated."
                    ),
                ))
            }
            Ok(teardown) => {
                let mut inner = self.lock();
                inner.heads.remove(&id);
                inner.created.remove(&id);
                let notes = match teardown {
                    Teardown::Done { notes, .. } => notes,
                    _ => Vec::new(),
                };
                Ok((sandbox, notes))
            }
            Err(e) => Err(e),
        }
    }

    /// Where pane `id`'s clone is, for a message.
    fn clone_path(&self, id: u32) -> String {
        self.lock()
            .projects
            .get(&id)
            .and_then(|p| p.mount.worktree_base.as_ref())
            .map(|c| c.display().to_string())
            .unwrap_or_default()
    }

    /// The pane showing `sandbox`, if any.
    pub(crate) fn pane_of(&self, sandbox: &str) -> Option<Pane> {
        self.lock()
            .store
            .panes
            .iter()
            .find(|p| p.sandbox == sandbox)
            .cloned()
    }

    /// Pane `id`'s sandbox name.
    pub(crate) fn sandbox_of(&self, id: u32) -> Result<String, ApiError> {
        self.lock()
            .store
            .get(id)
            .map(|p| p.sandbox.clone())
            .ok_or_else(|| not_found(id))
    }

    /// Run `f` on pane `id`'s project clone (`None` = the pane has none),
    /// with the workspace locked: keep `f` short.
    pub(crate) fn with_project<R>(
        &self,
        id: u32,
        f: impl FnOnce(Option<&mut PaneProject>) -> R,
    ) -> Result<R, ApiError> {
        let mut inner = self.lock();
        inner.store.get(id).ok_or_else(|| not_found(id))?;
        Ok(f(inner.projects.get_mut(&id)))
    }

    /// `[gitsync]` from the user settings (set at startup).
    pub(crate) fn gitsync(&self) -> sandbox::settings::GitSyncSettings {
        self.lock().gitsync.clone()
    }

    pub(crate) fn set_gitsync(&self, gitsync: sandbox::settings::GitSyncSettings) {
        self.lock().gitsync = gitsync;
    }

    /// Whether pane `id` auto-syncs: its `/sync on|off`, else the setting.
    pub(crate) fn auto_sync(&self, id: u32) -> bool {
        let inner = self.lock();
        inner
            .sync_override
            .get(&id)
            .copied()
            .unwrap_or(inner.gitsync.auto_sync)
    }

    pub(crate) fn set_sync_override(&self, id: u32, on: bool) -> Result<(), ApiError> {
        let mut inner = self.lock();
        inner.store.get(id).ok_or_else(|| not_found(id))?;
        inner.sync_override.insert(id, on);
        Ok(())
    }

    /// Record that the desktop created pane `id`'s agent, whose sandbox dir
    /// is under `sandboxes_root`. Called only once the create succeeded and
    /// the pane holds its project (never for a failed create: its sandbox
    /// name may belong to someone else). The sandbox joins the `/gc` set
    /// only with a readable [`CreationFingerprint`].
    pub(crate) fn mark_created(&self, id: u32, sandboxes_root: &Path) {
        let Some(sandbox) = self.lock().store.get(id).map(|p| p.sandbox.clone()) else {
            return;
        };
        // Read before taking the lock (filesystem).
        let fp = CreationFingerprint::of(&sandboxes_root.join(&sandbox));
        let mut inner = self.lock();
        if inner.store.get(id).is_some() {
            inner.created.insert(id);
            if let Some(fp) = fp {
                inner.created_sandboxes.insert(sandbox, fp);
            }
        }
    }

    /// Sandboxes the desktop created, with their creation fingerprints (see
    /// `Inner::created_sandboxes`).
    pub(crate) fn created_sandboxes(&self) -> BTreeMap<String, CreationFingerprint> {
        self.lock().created_sandboxes.clone()
    }

    /// Forget created sandboxes whose dir under `sandboxes_root` is absent
    /// (only "not found" counts: any other error keeps the name). A later
    /// sandbox reusing the name is not the desktop's.
    pub(crate) fn prune_absent_created(&self, sandboxes_root: &Path) {
        let names: Vec<String> = self.lock().created_sandboxes.keys().cloned().collect();
        let absent: Vec<String> = names
            .into_iter()
            .filter(|n| {
                matches!(
                    std::fs::symlink_metadata(sandboxes_root.join(n)),
                    Err(e) if e.kind() == std::io::ErrorKind::NotFound
                )
            })
            .collect();
        let mut inner = self.lock();
        for n in absent {
            inner.created_sandboxes.remove(&n);
        }
    }

    /// On load: give each pane marked created (by a `workspace.json` written
    /// before `created_sandboxes` existed) a fingerprint from its current
    /// dir, when it exists and is readable; then prune absent names.
    pub(crate) fn seed_created_on_load(&self, sandboxes_root: &Path) {
        let todo: Vec<String> = {
            let inner = self.lock();
            inner
                .store
                .panes
                .iter()
                .filter(|p| inner.created.contains(&p.id))
                .filter(|p| !inner.created_sandboxes.contains_key(&p.sandbox))
                .map(|p| p.sandbox.clone())
                .collect()
        };
        let seeded: Vec<(String, CreationFingerprint)> = todo
            .into_iter()
            .filter_map(|n| CreationFingerprint::of(&sandboxes_root.join(&n)).map(|fp| (n, fp)))
            .collect();
        self.lock().created_sandboxes.extend(seeded);
        self.prune_absent_created(sandboxes_root);
    }

    /// Forget a created sandbox whose state is gone.
    pub(crate) fn forget_created_sandbox(&self, name: &str) {
        self.lock().created_sandboxes.remove(name);
    }

    /// Whether the desktop created pane `id`'s agent (see `Inner::created`).
    pub(crate) fn is_created(&self, id: u32) -> bool {
        self.lock().created.contains(&id)
    }

    /// Every pane, in order.
    pub(crate) fn panes(&self) -> Vec<Pane> {
        self.lock().store.panes.clone()
    }

    /// The commit poller's input: every pane with a project clone.
    pub(crate) fn commit_inputs(&self) -> Vec<(u32, nanosb_host::clone_ops::CommitSyncInput)> {
        let inner = self.lock();
        inner
            .projects
            .iter()
            .filter(|(id, _)| !inner.saving.contains(id))
            .map(|(id, p)| {
                (
                    *id,
                    nanosb_host::clone_ops::CommitSyncInput {
                        worktree: p.mount.worktree_base.clone(),
                        created_branches: p.mount.created_branches.clone(),
                        last_known_head: inner.heads.get(id).cloned(),
                        sync_override: inner.sync_override.get(id).copied(),
                    },
                )
            })
            .collect()
    }

    /// Record the poller's view of pane `id`'s clone `HEAD`; a first `base`
    /// fills in a missing `/diff` base.
    pub(crate) fn record_head(&self, id: u32, head: Option<String>, base: Option<String>) {
        let mut inner = self.lock();
        if inner.store.get(id).is_none() {
            return;
        }
        if let Some(head) = head {
            inner.heads.insert(id, head);
        }
        if let (Some(base), Some(p)) = (base, inner.projects.get_mut(&id)) {
            p.base.get_or_insert(base);
        }
    }

    /// Set the outcome of opening a pane's terminal, but only while the pane
    /// is still `Loading`: the session's reader thread starts inside the open
    /// and may already have reported a fast exit, which must not be
    /// overwritten by `Connected`. Not while it restarts ([`crate::restart`]
    /// reattaches it once the sandbox is back). `false` when nothing changed.
    pub fn set_open_status(&self, id: u32, status: PaneStatus) -> bool {
        match self.lock().store.get_mut(id) {
            Some(p)
                if matches!(p.status, PaneStatus::Loading { .. })
                    && !crate::restart::is_restarting(&p.status) =>
            {
                p.status = status;
                true
            }
            _ => false,
        }
    }
}

impl Inner {
    /// Remove pane `id` and everything kept for it (but its project clone,
    /// which the caller tears down or drops).
    fn forget_pane(&mut self, id: u32) {
        self.store.remove(id);
        self.created.remove(&id);
        self.sync_override.remove(&id);
        self.heads.remove(&id);
        self.create_requests.remove(&id);
    }
}

/// Mark `mount`'s clone, if it has one, as kept by the user. Returns its path.
fn keep_clone(mount: &mut ProjectMount) -> Option<String> {
    let clone = mount.worktree_base.as_ref().filter(|c| c.exists())?;
    crate::remove::mark_kept(clone);
    Some(clone.display().to_string())
}

/// `HEAD` of a clone, if it is a real repository.
pub(crate) fn clone_head(clone: &Path) -> Option<String> {
    CloneGit::open(clone)
        .ok()?
        .head_id()
        .map(|id| id.to_string())
}

/// Broadcast the workspace and schedule it to be saved.
pub(crate) fn emit(app: &AppHandle) {
    let snap = app
        .state::<Workspace>()
        .ui_snapshot(&nanosb_host::supervisor::sandboxes_root());
    if let Err(e) = app.emit(WORKSPACE_EVENT, &snap) {
        eprintln!("nanosb-desktop: failed to emit {WORKSPACE_EVENT}: {e}");
    }
    if let Some(persister) = app.try_state::<Persister>() {
        persister.touch();
    }
}

/// Record a pane's terminal status (from the PTY bridge) and broadcast it.
/// Unknown panes (closed meanwhile) are ignored.
pub fn report_status(app: &AppHandle, id: u32, status: PaneStatus) {
    if app.state::<Workspace>().set_status(id, status) {
        emit(app);
    }
}

/// Record how opening a pane's terminal went ([`Workspace::set_open_status`]).
pub fn report_open_status(app: &AppHandle, id: u32, status: PaneStatus) {
    if app.state::<Workspace>().set_open_status(id, status) {
        emit(app);
    }
}

async fn blocking<T: Send + 'static>(
    f: impl FnOnce() -> Result<T, ApiError> + Send + 'static,
) -> Result<T, ApiError> {
    tauri::async_runtime::spawn_blocking(f)
        .await
        .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

// ── Slash commands ────────────────────────────────────────────────────────

/// What a parsed slash command does on the desktop. [`plan`] matches every
/// [`Command`] variant explicitly (no catch-all), so a new TUI command fails
/// to compile here until it is mapped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Plan {
    Help,
    Focus(usize),
    Hide(Option<String>),
    Show(Option<String>),
    Zoom,
    Kill {
        pane: Option<String>,
        keep_clone: bool,
    },
    Copy,
    Reconnect,
    Theme(Option<String>),
    Env(Option<(String, String)>),
    Branches,
    Diff {
        stat: bool,
    },
    Status,
    ToggleDrawer,
    McpList,
    SkillsList,
    AgentShow,
    Lifecycle(SandboxAction, Option<String>),
    ClearHistory,
    /// `/add …`: create an agent into a new pane (like New agent).
    AddAgent(Box<crate::new_agent::NewAgentReq>),
    Sync {
        dry_run: bool,
        action: Option<String>,
    },
    Discard,
    Apply {
        force: bool,
    },
    Mounts,
    Logs(Option<usize>),
    Disk,
    /// `/gc [--dry-run]`: only stopped sandboxes the desktop created
    /// ([`super::gc`]).
    Gc {
        dry_run: bool,
    },
    SkillsShow(String),
    AgentList,
    AgentInfo(String),
    Projects {
        forget: Option<String>,
    },
    Project(Option<String>),
    Destroy,
    Unsupported(String),
}

fn unsupported(reason: &str) -> Plan {
    Plan::Unsupported(reason.to_string())
}

/// Map a parsed command to its desktop handler.
pub fn plan(cmd: Command) -> Plan {
    match cmd {
        Command::Quit => unsupported(
            "the desktop app has no session to suspend: close the window to quit (agents keep running)",
        ),
        Command::Destroy => Plan::Destroy,
        Command::Help => Plan::Help,
        Command::Close { target } => Plan::Hide(target),
        Command::Open { target } => Plan::Show(target),
        cmd @ Command::AddAgent { .. } => match crate::new_agent::NewAgentReq::from_command(cmd) {
            Some(req) => Plan::AddAgent(Box::new(req)),
            None => unsupported("not an /add command"),
        },
        Command::Focus { panel } => Plan::Focus(panel),
        Command::McpToggle | Command::Sandboxes => Plan::ToggleDrawer,
        Command::McpList => Plan::McpList,
        Command::Env { assignment } => Plan::Env(assignment),
        Command::Kill { panel, keep_clone } => Plan::Kill {
            pane: panel,
            keep_clone,
        },
        Command::Reconnect => Plan::Reconnect,
        Command::Copy => Plan::Copy,
        Command::Zoom => Plan::Zoom,
        Command::Branches => Plan::Branches,
        Command::Sync { dry_run, action } => Plan::Sync { dry_run, action },
        Command::Diff { stat } => Plan::Diff { stat },
        Command::Status => Plan::Status,
        Command::Discard => Plan::Discard,
        Command::Mounts => Plan::Mounts,
        Command::Exec { .. } => {
            unsupported("type the command in the pane's terminal instead")
        }
        Command::Logs { count } => Plan::Logs(count),
        Command::Stop { target } => Plan::Lifecycle(SandboxAction::Stop, target),
        Command::Restart { target } => Plan::Lifecycle(SandboxAction::Restart, target),
        Command::Pause { target } => Plan::Lifecycle(SandboxAction::Pause, target),
        Command::Resume { target } => Plan::Lifecycle(SandboxAction::Resume, target),
        Command::Disk => Plan::Disk,
        // Only stopped sandboxes the desktop created (a user decision):
        // `nanosb gc` stays the host-wide cleanup.
        Command::Gc { dry_run } => Plan::Gc { dry_run },
        Command::Apply { force } => Plan::Apply { force },
        Command::Projects { forget } => Plan::Projects { forget },
        Command::Project { target } => Plan::Project(target),
        Command::Theme { name } => Plan::Theme(name),
        Command::SkillsList => Plan::SkillsList,
        Command::SkillsShow { name } => Plan::SkillsShow(name),
        Command::AgentShow => Plan::AgentShow,
        Command::AgentList => Plan::AgentList,
        Command::AgentInfo { name } => Plan::AgentInfo(name),
        Command::ClearHistory => Plan::ClearHistory,
    }
}

/// Result of `command_run`, for the Workspace to act on.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum CommandOutcome {
    /// Text to show (help, lists, diffs, results).
    Message { text: String },
    /// The layout changed; a snapshot was broadcast.
    Workspace,
    /// `/kill`: ask the user, then call `pane_kill`.
    ConfirmKill {
        pane_id: u32,
        label: String,
        keep_clone: bool,
    },
    /// `/copy`: copy the pane's terminal buffer (WebView-side).
    Copy { pane_id: u32 },
    /// `/reconnect`: reopen the pane's terminal.
    Reconnect { pane_id: u32 },
    /// `/theme`: apply a desktop theme (`dark` | `light` | `system`).
    Theme { theme: String },
    /// `/mcp`, `/sandboxes`: toggle the side drawer.
    ToggleDrawer,
    /// `/clearhistory`: forget the command history (the desktop keeps none, and says so).
    ClearHistory,
    /// Plain text (not a command) for the focused pane, like the TUI.
    Input { pane_id: u32, text: String },
    /// Not a valid command (the parser's message).
    Invalid { message: String },
    /// A list (`/disk`, `/projects`, `/agent list`, `/mounts`, …).
    Table {
        title: String,
        columns: Vec<String>,
        rows: Vec<Vec<String>>,
        note: Option<String>,
    },
    /// Key/value facts and an optional text body (`/skills show`,
    /// `/agent show <name>`, `/sync`).
    Details {
        title: String,
        fields: Vec<Field>,
        body: Option<String>,
    },
    /// A destructive command: ask with this text, then run
    /// `command_confirm(action)`.
    Confirm {
        action: ConfirmAction,
        title: String,
        body: String,
        /// Exactly what the action touches, one line each.
        items: Vec<String>,
        /// The confirm button's label.
        confirm: String,
    },
    /// `/logs [n]`: open the Sandboxes drawer's Logs tab for `sandbox`,
    /// starting with its last `tail` lines.
    OpenLogs { sandbox: String, tail: u32 },
    /// `/projects forget`, `/project <n|path>`: the recent projects or the
    /// title bar's selection changed (reload both).
    ProjectsChanged { text: String },
    /// A valid command the desktop does not handle, and why.
    Unsupported { reason: String },
}

/// One row of [`CommandOutcome::Details`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Field {
    pub key: String,
    pub value: String,
}

impl Field {
    pub fn new(key: impl Into<String>, value: impl Into<String>) -> Self {
        Self {
            key: key.into(),
            value: value.into(),
        }
    }
}

/// What a [`CommandOutcome::Confirm`] runs once the user agrees.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum ConfirmAction {
    /// `/discard`: reset pane `pane_id`'s clone to its base commit.
    Discard { pane_id: u32 },
    /// `/apply --force`: merge pane `pane_id`'s review ref (not only
    /// fast-forward).
    ApplyForce { pane_id: u32 },
    /// `/destroy`: kill these panes' sandboxes and tear down their clones.
    Destroy { pane_ids: Vec<u32> },
    /// `/gc`: remove these stopped sandboxes' state dirs (each re-checked:
    /// still created by the desktop, still proven stopped). `pane_ids` are
    /// the panes the confirm said would close; a sandbox with any other
    /// pane is kept.
    Gc {
        sandboxes: Vec<String>,
        pane_ids: Vec<u32>,
    },
}

pub(crate) fn message(text: impl Into<String>) -> CommandOutcome {
    CommandOutcome::Message { text: text.into() }
}

/// Desktop theme for a `/theme` name: the desktop's own names, or the TUI's
/// two nanosandbox themes.
pub fn desktop_theme(name: &str) -> Option<&'static str> {
    match name {
        "dark" | "nanosandbox" => Some("dark"),
        "light" | "nanosandbox-light" => Some("light"),
        "system" => Some("system"),
        _ => None,
    }
}

/// `/theme dark|light|system` — desktop names the shared parser does not
/// know. Everything else goes through `nanosb_commands::parse`.
fn desktop_theme_command(input: &str) -> Option<&'static str> {
    let mut parts = input.split_whitespace();
    if parts.next() != Some("/theme") {
        return None;
    }
    let name = parts.next()?;
    if parts.next().is_some() {
        return None;
    }
    match name {
        "dark" | "light" | "system" => desktop_theme(name),
        _ => None,
    }
}

/// Mask an env value like the TUI's `/env` list.
pub fn mask_env_value(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    if chars.len() > 8 {
        let head: String = chars[..4].iter().collect();
        let tail: String = chars[chars.len() - 4..].iter().collect();
        format!("{head}...{tail}")
    } else {
        "****".to_string()
    }
}

/// One `git status --porcelain` entry.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct ChangedFile {
    /// `M` | `A` | `D` | `R` | `?`
    pub status: String,
    pub path: String,
    /// Lines added against `HEAD` (`git diff --numstat`; an untracked text
    /// file: its line count). Null for a binary file or when not known.
    pub added: Option<u32>,
    /// Lines removed against `HEAD`; null like `added`.
    pub removed: Option<u32>,
}

/// The first lines of one changed file's diff (the panel's inline preview).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct FileDiff {
    /// Hunk lines from the first `@@` on (an untracked file: its lines as
    /// `+` lines), at most [`PREVIEW_LINES`].
    pub lines: Vec<String>,
    /// More lines follow.
    pub truncated: bool,
    /// A binary file (or one too large to read): no lines.
    pub binary: bool,
    /// An untracked folder (`git status` lists `dir/`): no lines.
    pub folder: bool,
    /// A line shown instead of a diff (a Folder pane's changed or deleted
    /// file: no earlier version to compare, `folder_changes`).
    #[serde(skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub note: Option<String>,
}

/// How many diff lines the panel's preview shows.
pub const PREVIEW_LINES: usize = 40;
/// Largest untracked file the panel counts or previews.
const UNTRACKED_MAX_BYTES: u64 = 1 << 20;
/// Most `git diff` output the preview reads before it stops git.
const DIFF_READ_MAX_BYTES: u64 = 256 * 1024;

/// Parse `git status --porcelain -z` (v1) output: `XY path\0` records with
/// raw (unquoted) paths; a rename or copy is followed by its source path's
/// record, which is skipped (the new path is shown).
pub fn parse_porcelain(out: &str) -> Vec<ChangedFile> {
    let mut files = Vec::new();
    let mut records = out.split('\0');
    while let Some(rec) = records.next() {
        if rec.len() < 4 || !rec.is_char_boundary(2) || !rec.is_char_boundary(3) {
            continue;
        }
        let (xy, path) = (&rec[..2], &rec[3..]);
        if xy.contains('R') || xy.contains('C') {
            records.next();
        }
        let status = if xy == "??" {
            "?"
        } else if xy.contains('R') {
            "R"
        } else if xy.contains('A') {
            "A"
        } else if xy.contains('D') {
            "D"
        } else {
            "M"
        };
        files.push(ChangedFile {
            status: status.to_string(),
            path: path.to_string(),
            added: None,
            removed: None,
        });
    }
    files
}

/// Parse `git diff --numstat -z --no-renames` output (`added\tremoved\tpath\0`):
/// path → (added, removed). A binary file (`-\t-`) is left out.
pub fn parse_numstat_z(out: &str) -> HashMap<String, (u32, u32)> {
    out.split('\0')
        .filter_map(|rec| {
            let mut it = rec.splitn(3, '\t');
            let added = it.next()?.trim_start_matches('\n').parse().ok()?;
            let removed = it.next()?.parse().ok()?;
            let path = it.next().filter(|p| !p.is_empty())?;
            Some((path.to_string(), (added, removed)))
        })
        .collect()
}

/// An untracked file's text, read without following symlinks (the clone is
/// the agent's): `None` for a path leaving the clone, a non-regular file, one
/// over [`UNTRACKED_MAX_BYTES`] or a binary (NUL byte) one.
pub(crate) fn read_untracked(clone: &Path, rel: &str) -> Option<String> {
    let root = nanosb_platform::beneath::Dir::open(clone).ok()?;
    let (dir, name) = root.parent(Path::new(rel)).ok()?;
    let bytes = dir.read(name, UNTRACKED_MAX_BYTES).ok()?;
    if bytes.contains(&0) {
        return None;
    }
    Some(String::from_utf8_lossy(&bytes).into_owned())
}

/// The first [`PREVIEW_LINES`] of `lines`.
pub(crate) fn preview<I: Iterator<Item = String>>(lines: I) -> FileDiff {
    let mut lines: Vec<String> = lines.take(PREVIEW_LINES + 1).collect();
    let truncated = lines.len() > PREVIEW_LINES;
    lines.truncate(PREVIEW_LINES);
    FileDiff {
        lines,
        truncated,
        binary: false,
        folder: false,
        note: None,
    }
}

/// The preview of a `git diff` stream: header lines are skipped up to the
/// first `@@` (a `Binary files` line marks a binary), then at most
/// [`PREVIEW_LINES`] are kept. Stops reading as soon as one more line shows
/// there are more. Returns the preview and whether the stream ended.
fn preview_from_diff<R: std::io::BufRead>(
    mut r: R,
    max: usize,
) -> std::io::Result<(FileDiff, bool)> {
    let mut diff = FileDiff {
        lines: Vec::new(),
        truncated: false,
        binary: false,
        folder: false,
        note: None,
    };
    let mut in_body = false;
    let mut buf = Vec::new();
    loop {
        buf.clear();
        if r.read_until(b'\n', &mut buf)? == 0 {
            return Ok((diff, true));
        }
        let line = String::from_utf8_lossy(&buf);
        let line = line.trim_end_matches('\n');
        if !in_body {
            if line.starts_with("Binary files ") {
                diff.binary = true;
            }
            in_body = line.starts_with("@@");
            if !in_body {
                continue;
            }
        }
        if diff.lines.len() == max {
            diff.truncated = true;
            return Ok((diff, false));
        }
        diff.lines.push(line.to_string());
    }
}

/// One `/env` entry with its value masked.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct EnvVar {
    pub key: String,
    pub masked: String,
}

/// One MCP server from `sandbox.yml`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct McpServer {
    pub name: String,
    pub enabled: bool,
    pub command: String,
}

/// The `sandbox.yml` entry for a pane: the one named like the sandbox or the
/// pane's display name, else the only entry.
fn pane_config(project: &Path, names: &[&str]) -> Result<sandbox::SandboxConfig, ApiError> {
    let file = sandbox::config::file::find_sandbox_file(project).ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::NotFound,
            format!("no sandbox.yml in {}", project.display()),
        )
    })?;
    // Isolated: never exports the file's env_file values into the app.
    let mut entries = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .map(|(entries, _)| entries)
        .map_err(|e| ApiError::new(ApiErrorCode::Conflict, e))?;
    if let Some(i) = entries.iter().position(|(key, cfg)| {
        names
            .iter()
            .any(|n| *n == key || *n == cfg.sandbox.name.as_str())
    }) {
        return Ok(entries.swap_remove(i).1);
    }
    if entries.len() == 1 {
        if let Some((_, cfg)) = entries.pop() {
            return Ok(cfg);
        }
    }
    Err(ApiError::new(
        ApiErrorCode::NotFound,
        format!("{} has no entry for this sandbox", file.display()),
    ))
}

/// The MCP servers the `sandbox.yml` of `sandbox`'s pane sets (none when
/// it has no pane or no sandbox.yml): the read-only rows of its MCP panel.
pub(crate) fn sandbox_yml_mcp(ws: &Workspace, sandbox: &str) -> Vec<crate::sandbox_mcp::YmlServer> {
    let Some(p) = ws.pane_of(sandbox) else {
        return Vec::new();
    };
    let mut rows: Vec<crate::sandbox_mcp::YmlServer> = config_for(ws, p.id)
        .map(|c| {
            c.mcp_servers
                .iter()
                .map(|(n, s)| crate::sandbox_mcp::YmlServer::of(n, s))
                .collect()
        })
        .unwrap_or_default();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows
}

fn mcp_rows(cfg: &sandbox::SandboxConfig) -> Vec<McpServer> {
    let mut rows: Vec<McpServer> = cfg
        .mcp_servers
        .iter()
        .map(|(name, s)| McpServer {
            name: name.clone(),
            enabled: s.enabled,
            command: std::iter::once(s.command.as_str())
                .chain(s.args.iter().map(String::as_str))
                .collect::<Vec<_>>()
                .join(" "),
        })
        .collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows
}

pub(crate) fn not_found(id: u32) -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, format!("no pane {id}"))
}

pub(crate) fn no_clone() -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, "no project clone for this pane")
}

/// Where a pane's work lives: its clone, the `/diff` base, and the source
/// repo's review ref (`refs/nanosb/<id>`).
struct CloneInfo {
    clone: PathBuf,
    base: Option<String>,
    review: Option<(UserRepo, String)>,
}

fn clone_of(ws: &Workspace, id: u32) -> Result<CloneInfo, ApiError> {
    let inner = ws.lock();
    inner.store.get(id).ok_or_else(|| not_found(id))?;
    let project = inner.projects.get(&id).ok_or_else(no_clone)?;
    Ok(CloneInfo {
        clone: project.mount.worktree_base.clone().ok_or_else(no_clone)?,
        base: project.base.clone(),
        review: project.mount.review_target(),
    })
}

/// What a pane's branch work needs: its clone, the commit it started from,
/// the project repo and the clone's branch (`None` for a Folder pane, a pane
/// with no clone or no recorded base).
pub(crate) struct BranchTarget {
    pub clone: PathBuf,
    pub base: String,
    pub source: UserRepo,
    pub branch: String,
    /// The project repo's ref the clone's work is fetched to (`refs/nanosb/<id>`).
    pub review_ref: Option<String>,
}

pub(crate) fn branch_target(ws: &Workspace, id: u32) -> Result<Option<BranchTarget>, ApiError> {
    let inner = ws.lock();
    let pane = inner.store.get(id).ok_or_else(|| not_found(id))?;
    if pane.folder {
        return Ok(None);
    }
    let Some(project) = inner.projects.get(&id) else {
        return Ok(None);
    };
    let (Some(clone), Some(base), Some((source, branch))) = (
        project.mount.worktree_base.clone(),
        project.base.clone(),
        project.mount.created_branches.first().cloned(),
    ) else {
        return Ok(None);
    };
    // A copied folder has no repository but the clone.
    let Ok(source) = UserRepo::of(&source, Some(&clone)) else {
        return Ok(None);
    };
    Ok(Some(BranchTarget {
        clone,
        base,
        source,
        branch,
        review_ref: project.mount.review_target().map(|(_, r)| r),
    }))
}

/// A Folder pane's baseline (what its folder held when its sandbox was
/// started, `folder_changes`); `None` for any other pane.
fn folder_baseline(
    ws: &Workspace,
    id: u32,
) -> Result<Option<crate::folder_changes::Baseline>, ApiError> {
    let (sandbox, folder) = {
        let inner = ws.lock();
        let pane = inner.store.get(id).ok_or_else(|| not_found(id))?;
        match (&pane.project, pane.folder) {
            (Some(project), true) => (pane.sandbox.clone(), PathBuf::from(project)),
            _ => return Ok(None),
        }
    };
    let run = nanosb_host::supervisor::client::SupervisorClient::new(&sandbox)
        .read_state()
        .map(|s| s.started_at)
        .unwrap_or_default();
    let desktop = crate::persist::desktop_dir(&nanosb_host::supervisor::nanosb_home());
    Ok(Some(crate::folder_changes::baseline(
        &desktop, &sandbox, &folder, &run,
    )))
}

/// The host's view of a clone, or why git is not run on it (one that has too
/// much in it is left alone for a while, [`sandbox::looks`]).
pub(crate) fn open_clone(clone: &Path) -> Result<CloneGit, ApiError> {
    CloneGit::look(clone)
        .map_err(|e| ApiError::new(ApiErrorCode::Conflict, format!("Refused: {e}.")))
}

/// `git status --porcelain` in `clone`.
fn status_in(clone: &CloneGit) -> Result<Vec<ChangedFile>, ApiError> {
    let out = At::Clone(clone)
        .git()
        .args(["status", "--porcelain", "-z", NO_SUBMODULES])
        .output()
        .map_err(|e| match sandbox::looks::waiting(clone.work_tree()) {
            Some(why) => ApiError::new(ApiErrorCode::Conflict, format!("Refused: {why}.")),
            None => ApiError::internal(format!("git status: {e}")),
        })?;
    if !out.status.success() {
        return Err(ApiError::internal(format!(
            "git status failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    Ok(parse_porcelain(&String::from_utf8_lossy(&out.stdout)))
}

/// A hardened `git diff` against `HEAD` in `clone` (no external diff or
/// textconv drivers, no colour, no rename pairing, literal pathspecs).
fn diff_head(clone: &CloneGit) -> HostGit {
    let mut cmd = At::Clone(clone).git();
    cmd.env("GIT_LITERAL_PATHSPECS", "1").args([
        "diff",
        "--no-ext-diff",
        "--no-textconv",
        "--no-color",
        "--no-renames",
        NO_SUBMODULES,
    ]);
    cmd
}

/// `git status --porcelain` in the pane's clone (the TUI sidebar's list),
/// with each file's +/− line counts (`git diff --numstat HEAD`; an
/// untracked text file counts its lines). Counts that cannot be read stay
/// null: the list itself never fails on them.
pub fn changed_files(ws: &Workspace, id: u32) -> Result<Vec<ChangedFile>, ApiError> {
    if let Some(base) = folder_baseline(ws, id)? {
        return Ok(crate::folder_changes::changed_files(&base));
    }
    let CloneInfo { clone, .. } = clone_of(ws, id)?;
    let git = open_clone(&clone)?;
    let mut files = status_in(&git)?;
    let counts = diff_head(&git)
        .args(["--numstat", "-z", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| parse_numstat_z(&String::from_utf8_lossy(&o.stdout)))
        .unwrap_or_default();
    for f in &mut files {
        if f.status == "?" {
            if let Some(text) = read_untracked(&clone, &f.path) {
                f.added = Some(u32::try_from(text.lines().count()).unwrap_or(u32::MAX));
                f.removed = Some(0);
            }
        } else if let Some((a, r)) = counts.get(&f.path) {
            f.added = Some(*a);
            f.removed = Some(*r);
        }
    }
    Ok(files)
}

/// The panel's inline preview of one changed file: its diff against `HEAD`
/// from the first hunk on (an untracked file: its lines as `+` lines), at
/// most [`PREVIEW_LINES`]. Only a path `git status` lists is read.
pub fn file_diff(ws: &Workspace, id: u32, path: &str) -> Result<FileDiff, ApiError> {
    if let Some(base) = folder_baseline(ws, id)? {
        return crate::folder_changes::file_diff(&base, path);
    }
    let CloneInfo { clone, .. } = clone_of(ws, id)?;
    let git = open_clone(&clone)?;
    let files = status_in(&git)?;
    let file = files.iter().find(|f| f.path == path).ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::NotFound,
            format!("{path} has no uncommitted changes"),
        )
    })?;
    if file.status == "?" {
        let none = |binary: bool, folder: bool| FileDiff {
            lines: Vec::new(),
            truncated: false,
            binary,
            folder,
            note: None,
        };
        if path.ends_with('/') {
            return Ok(none(false, true));
        }
        return Ok(match read_untracked(&clone, path) {
            Some(text) => preview(text.lines().map(|l| format!("+{l}"))),
            None => none(true, false),
        });
    }
    let mut cmd = diff_head(&git);
    cmd.args(["HEAD", "--"]).arg(path);
    stream_diff(cmd, PREVIEW_LINES)
}

/// Run a `git diff` command and keep its hunks from the first `@@` on, at
/// most `max` lines. git is stopped after [`DIFF_READ_MAX_BYTES`].
pub(crate) fn stream_diff(mut cmd: HostGit, max: usize) -> Result<FileDiff, ApiError> {
    let done = cmd
        .first(DIFF_READ_MAX_BYTES)
        .map_err(|e| ApiError::internal(format!("git diff: {e}")))?;
    if !done.cut && !done.status.success() {
        return Err(ApiError::internal("git diff failed"));
    }
    let (mut diff, _) = preview_from_diff(&mut &*done.stdout, max)
        .map_err(|e| ApiError::internal(format!("git diff: {e}")))?;
    if done.cut && !diff.lines.is_empty() {
        diff.truncated = true;
    }
    Ok(diff)
}

/// `/diff [--stat]`, like the TUI: the source repo's `refs/nanosb/<id>`
/// against the base first, else the (hardened) clone-local diff.
pub fn diff(ws: &Workspace, id: u32, stat: bool) -> Result<String, ApiError> {
    let CloneInfo {
        clone,
        base,
        review,
    } = clone_of(ws, id)?;
    let git = open_clone(&clone)?;
    let base = base.ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::Conflict,
            "no base commit recorded for this pane",
        )
    })?;
    let run = |repo: At<'_>, range: &str| -> Option<String> {
        let mut cmd = repo.git();
        cmd.args(["diff", "--no-ext-diff", "--no-textconv", NO_SUBMODULES]);
        cmd.arg(if stat { "--stat" } else { "--name-status" });
        let out = cmd.arg(range).output().ok()?;
        out.status
            .success()
            .then(|| String::from_utf8_lossy(&out.stdout).into_owned())
    };
    let text = review
        .as_ref()
        .and_then(|(src, r)| run(At::Own(src), &format!("{base}..{r}")))
        .or_else(|| run(At::Clone(&git), &format!("{base}..HEAD")))
        .ok_or_else(|| ApiError::internal("git diff failed"))?;
    Ok(if text.trim().is_empty() {
        "No changes since base.".to_string()
    } else {
        text
    })
}

/// `/branches`: the nanosb branches and review refs in a project.
pub fn branches(project: &Path) -> Result<Vec<String>, ApiError> {
    let repo = UserRepo::of(project, None).map_err(|e| ApiError::new(ApiErrorCode::Conflict, e))?;
    let out = At::Own(&repo)
        .git()
        .args([
            "for-each-ref",
            "--format=%(refname:short)",
            "refs/heads/nanosb/",
            "refs/nanosb/",
            "refs/nanosb-more/",
        ])
        .output()
        .map_err(|e| ApiError::internal(format!("git for-each-ref: {e}")))?;
    if !out.status.success() {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!(
                "not a git project: {}",
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ));
    }
    Ok(String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect())
}

/// The variables of the store entries pane `id`'s sandbox uses (`/env`),
/// masked: a secret shows `****`, any other value like the TUI's `/env`
/// list.
fn env_list(
    ws: &Workspace,
    store: &crate::env_vars::SandboxEnvStore,
    settings: &crate::settings_store::SettingsStore,
    id: u32,
) -> Result<Vec<EnvVar>, ApiError> {
    let sandbox = ws.sandbox_of(id)?;
    if !in_app(ws, store, &sandbox) {
        return Ok(Vec::new());
    }
    let picks = store.load(&sandbox)?.picks;
    let s = settings.get();
    let eff = crate::entry_store::effective(&s.env.entries, &s.secrets.entries, &picks);
    let secret = |id: &str| s.secrets.entries.iter().any(|e| e.id == id);
    Ok(eff
        .defaults
        .iter()
        .chain(&eff.picked)
        .map(|e| EnvVar {
            masked: match (&e.value, secret(&e.id)) {
                (Some(value), false) => mask_env_value(value),
                _ => "****".to_string(),
            },
            key: e.variable.clone(),
        })
        .collect())
}

/// The stores manage `sandbox`'s variables: the app created it, or is
/// creating it. A TUI, CLI or `sandbox.yml` sandbox gets none of them.
fn in_app(ws: &Workspace, store: &crate::env_vars::SandboxEnvStore, sandbox: &str) -> bool {
    store.has_file(sandbox) || ws.creating_in_app(sandbox)
}

/// `/env KEY=VALUE` in pane `id`: a Secret entry for `key` that this
/// sandbox picks ([`crate::env_vars::SandboxEnvStore::set_own_secret`]).
/// Applies at the next recreate. Refused, creating nothing, for a sandbox
/// the app did not create ([`crate::env_vars::NOT_CREATED_IN_APP`]).
fn env_set(
    ws: &Workspace,
    store: &crate::env_vars::SandboxEnvStore,
    settings: &crate::settings_store::SettingsStore,
    secrets: &dyn crate::keys::SecretStore,
    id: u32,
    key: &str,
    value: &str,
) -> Result<(), ApiError> {
    let sandbox = ws.sandbox_of(id)?;
    if !in_app(ws, store, &sandbox) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            crate::env_vars::NOT_CREATED_IN_APP,
        ));
    }
    store
        .set_own_secret(settings, secrets, &sandbox, key, value)
        .map(drop)
}

/// [`env_set`] with the app's stores; the store pages are told.
fn env_set_in_app(app: &AppHandle, id: u32, key: &str, value: &str) -> Result<(), ApiError> {
    let keys = app.state::<super::keys::Keys>();
    let result = env_set(
        &app.state::<Workspace>(),
        &app.state::<crate::env_vars::SandboxEnvStore>(),
        &app.state::<crate::settings_store::SettingsStore>(),
        keys.secrets(),
        id,
        key,
        value,
    );
    super::prefs::emit_settings(app);
    result
}

/// The pane's `sandbox.yml` entry (needs a project).
fn config_for(ws: &Workspace, id: u32) -> Result<sandbox::SandboxConfig, ApiError> {
    let (project, names) = {
        let inner = ws.lock();
        let p = inner.store.get(id).ok_or_else(|| not_found(id))?;
        let project = p.project.clone().ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::NotFound,
                "this pane has no project (no sandbox.yml)",
            )
        })?;
        let mut names = vec![p.sandbox.clone()];
        names.extend(p.display_name.clone());
        (project, names)
    };
    let names: Vec<&str> = names.iter().map(String::as_str).collect();
    pane_config(Path::new(&project), &names)
}

pub(crate) fn lines(title: &str, items: impl IntoIterator<Item = String>, empty: &str) -> String {
    let items: Vec<String> = items.into_iter().collect();
    if items.is_empty() {
        return empty.to_string();
    }
    let mut out = vec![title.to_string()];
    out.extend(items.into_iter().map(|i| format!("  {i}")));
    out.join("\n")
}

/// The pane a command targets (`None` = focused).
pub(crate) fn target(ws: &Workspace, t: Option<&str>) -> Result<u32, ApiError> {
    ws.lock().store.resolve_target(t).ok_or_else(|| {
        ApiError::new(
            ApiErrorCode::NotFound,
            match t {
                Some(t) => format!("no pane matching '{t}'"),
                None => "no pane focused".to_string(),
            },
        )
    })
}

pub(crate) fn pane_label(ws: &Workspace, id: u32) -> String {
    let inner = ws.lock();
    inner
        .store
        .get(id)
        .map(|p| {
            p.display_name
                .clone()
                .or_else(|| p.agent.clone())
                .unwrap_or_else(|| p.sandbox.clone())
        })
        .unwrap_or_default()
}

/// Run one planned command. Layout changes are broadcast by the caller.
fn execute(app: &AppHandle, plan: Plan) -> Result<CommandOutcome, ApiError> {
    let ws = app.state::<Workspace>();
    let ws: &Workspace = &ws;
    Ok(match plan {
        Plan::Help => message(format_help()),
        Plan::Unsupported(reason) => CommandOutcome::Unsupported { reason },
        Plan::Focus(n) => {
            let mut inner = ws.lock();
            let id = inner
                .store
                .panes
                .get(n)
                .map(|p| p.id)
                .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, format!("no pane {n}")))?;
            inner.store.focus(id)?;
            CommandOutcome::Workspace
        }
        Plan::Hide(t) => {
            let id = target(ws, t.as_deref())?;
            ws.lock().store.hide(id)?;
            CommandOutcome::Workspace
        }
        Plan::Show(t) => {
            let id = match t {
                Some(t) => Some(target(ws, Some(&t))?),
                None => None,
            };
            ws.lock().store.show(id)?;
            CommandOutcome::Workspace
        }
        Plan::Zoom => {
            let id = target(ws, None)?;
            ws.lock().store.zoom(id)?;
            CommandOutcome::Workspace
        }
        Plan::Kill { pane, keep_clone } => {
            let pane_id = target(ws, pane.as_deref())?;
            CommandOutcome::ConfirmKill {
                pane_id,
                keep_clone,
                label: pane_label(ws, pane_id),
            }
        }
        Plan::Copy => CommandOutcome::Copy {
            pane_id: target(ws, None)?,
        },
        Plan::Reconnect => CommandOutcome::Reconnect {
            pane_id: target(ws, None)?,
        },
        Plan::Theme(None) => message(format!(
            "Themes: {} (also nanosandbox = dark, nanosandbox-light = light)",
            DESKTOP_THEMES.join(", ")
        )),
        Plan::Theme(Some(name)) => match desktop_theme(&name) {
            Some(theme) => CommandOutcome::Theme {
                theme: theme.to_string(),
            },
            None => CommandOutcome::Unsupported {
                reason: format!(
                    "the desktop app has the themes {}; '{name}' is TUI-only",
                    DESKTOP_THEMES.join(", ")
                ),
            },
        },
        Plan::Env(None) => {
            let id = target(ws, None)?;
            let store = app.state::<crate::env_vars::SandboxEnvStore>();
            if !in_app(ws, &store, &ws.sandbox_of(id)?) {
                return Ok(message(crate::env_vars::NOT_CREATED_IN_APP_NOTE));
            }
            message(lines(
                "Environment variables:",
                env_list(
                    ws,
                    &app.state::<crate::env_vars::SandboxEnvStore>(),
                    &app.state::<crate::settings_store::SettingsStore>(),
                    id,
                )?
                .into_iter()
                .map(|v| format!("{}={}", v.key, v.masked)),
                "No environment variables set.\nUse /env KEY=VALUE to set one.",
            ))
        }
        Plan::Env(Some((key, value))) => {
            let id = target(ws, None)?;
            env_set_in_app(app, id, &key, &value)?;
            message(crate::env_vars::APPLIES_ON_RECREATE)
        }
        Plan::Branches => {
            let id = target(ws, None)?;
            let project = ws.lock().store.get(id).and_then(|p| p.project.clone());
            let project = project
                .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, "this pane has no project"))?;
            message(lines(
                "Nanosb branches:",
                branches(Path::new(&project))?,
                "No nanosb branches found.",
            ))
        }
        Plan::Diff { stat } => message(diff(ws, target(ws, None)?, stat)?),
        Plan::Status => {
            let id = target(ws, None)?;
            message(lines(
                "Changed files:",
                changed_files(ws, id)?
                    .into_iter()
                    .map(|f| format!("{} {}", f.status, f.path)),
                "Clone is clean.",
            ))
        }
        Plan::ToggleDrawer => CommandOutcome::ToggleDrawer,
        Plan::McpList => {
            let cfg = config_for(ws, target(ws, None)?)?;
            message(lines(
                "MCP Servers (from sandbox.yml):",
                mcp_rows(&cfg).into_iter().map(|s| {
                    let state = if s.enabled { "enabled" } else { "disabled" };
                    format!("{} [{state}]  {}", s.name, s.command)
                }),
                "No MCP servers configured in sandbox.yml.",
            ))
        }
        Plan::SkillsList => {
            let mut skills = config_for(ws, target(ws, None)?)?.skills;
            skills.sort();
            message(lines(
                "Skills (from sandbox.yml):",
                skills,
                "No skills configured in sandbox.yml.",
            ))
        }
        Plan::AgentShow => {
            let id = target(ws, None)?;
            let inner = ws.lock();
            let p = inner.store.get(id).ok_or_else(|| not_found(id))?;
            message(format!(
                "Agent: {}\nSandbox: {}\nModel: {}\nProject: {}\nBranch: {}",
                p.agent.as_deref().unwrap_or("—"),
                p.sandbox,
                p.model.as_deref().unwrap_or("—"),
                p.project.as_deref().unwrap_or("—"),
                p.branch.as_deref().unwrap_or("—"),
            ))
        }
        Plan::Lifecycle(action, t) => {
            let id = target(ws, t.as_deref())?;
            let sandbox = ws
                .lock()
                .store
                .get(id)
                .map(|p| p.sandbox.clone())
                .ok_or_else(|| not_found(id))?;
            super::sandboxes::run_action(app, &sandbox, action)?;
            message(format!("{action:?} '{sandbox}': done."))
        }
        Plan::ClearHistory => CommandOutcome::ClearHistory,
        Plan::AddAgent(req) => {
            let (req, note) = crate::new_agent::add_line_mode(*req);
            super::agents::start_create(app, req)?;
            // Never quietly in place: say why (info).
            if let Some(note) = note {
                super::app::notify(app, note);
            }
            CommandOutcome::Workspace
        }
        p @ (Plan::Sync { .. } | Plan::Discard | Plan::Apply { .. } | Plan::Mounts) => {
            super::workflow::run(app, p)?
        }
        Plan::Gc { dry_run } => super::gc::run(app, dry_run)?,
        p @ (Plan::Logs(_)
        | Plan::Disk
        | Plan::SkillsShow(_)
        | Plan::AgentList
        | Plan::AgentInfo(_)) => super::inspect::run(app, p)?,
        p @ (Plan::Projects { .. } | Plan::Project(_) | Plan::Destroy) => {
            super::projects_cmd::run(app, p)?
        }
    })
}

/// Run a line from the palette: a slash command (parsed exactly like the
/// TUI) or plain text for the focused pane.
pub fn run_input(app: &AppHandle, input: &str) -> Result<CommandOutcome, ApiError> {
    let input = input.trim();
    if let Some(theme) = desktop_theme_command(input) {
        return Ok(CommandOutcome::Theme {
            theme: theme.to_string(),
        });
    }
    match parse(input) {
        ParseResult::Ok(cmd) => {
            let out = execute(app, plan(cmd))?;
            if out == CommandOutcome::Workspace {
                emit(app);
            }
            Ok(out)
        }
        ParseResult::Err(message) => Ok(CommandOutcome::Invalid { message }),
        ParseResult::NotACommand => {
            let ws = app.state::<Workspace>();
            let pane_id = target(&ws, None)?;
            Ok(CommandOutcome::Input {
                pane_id,
                text: input.to_string(),
            })
        }
    }
}

// ── IPC ───────────────────────────────────────────────────────────────────

/// Open a pane on an existing sandbox (Sandboxes → Open terminal).
#[derive(Debug, Clone, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AttachPane {
    pub sandbox: String,
    pub agent: Option<String>,
    pub model: Option<String>,
    pub project: Option<String>,
    pub branch: Option<String>,
}

/// Result of `pane_kill`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PaneKilled {
    pub teardown: Teardown,
    pub message: String,
}

#[tauri::command]
pub fn workspace_snapshot(ws: tauri::State<'_, Workspace>) -> WorkspaceSnapshot {
    ws.ui_snapshot(&nanosb_host::supervisor::sandboxes_root())
}

/// Show `req.sandbox` in a pane: focuses the existing pane for it, else adds
/// one. Returns the pane id (also its terminal id). An attached pane has no
/// project clone on record, so `/kill` will not tear one down. A sandbox
/// still starting is followed: the pane shows its boot and attaches once it
/// runs ([`super::start::follow`]).
#[tauri::command]
pub fn pane_attach(app: AppHandle, req: AttachPane) -> Result<u32, ApiError> {
    let ws = app.state::<Workspace>();
    let sandbox = req.sandbox.clone();
    let existing = ws.lock().store.find_sandbox(&req.sandbox);
    let id = match existing {
        Some(id) => {
            ws.lock().store.focus(id)?;
            id
        }
        None => ws.add(
            NewPane {
                sandbox: req.sandbox,
                agent: req.agent,
                model: req.model,
                project: req.project,
                branch: req.branch,
                ..NewPane::default()
            },
            None,
        ),
    };
    // A sandbox still starting (Open terminal on a starting row): the pane
    // shows its boot and attaches once it runs (crate::commands::start::follow).
    let client = nanosb_host::supervisor::client::SupervisorClient::at(
        nanosb_host::supervisor::sandboxes_root().join(&sandbox),
    );
    let named = crate::commands::logs::check_sandbox_name(&sandbox).is_ok();
    if named && super::start::follows_start(client.read_state().as_ref(), client.is_running()) {
        super::start::follow(&app, id)?;
    }
    emit(&app);
    Ok(id)
}

fn layout_op(
    app: &AppHandle,
    f: impl FnOnce(&mut Store) -> Result<(), ApiError>,
) -> Result<(), ApiError> {
    f(&mut app.state::<Workspace>().lock().store)?;
    emit(app);
    Ok(())
}

#[tauri::command]
pub fn pane_focus(app: AppHandle, id: u32) -> Result<(), ApiError> {
    layout_op(&app, |s| s.focus(id))
}

#[tauri::command]
pub fn pane_zoom(app: AppHandle, id: u32) -> Result<(), ApiError> {
    layout_op(&app, |s| s.zoom(id).map(|_| ()))
}

/// Hide a pane; its sandbox and terminal keep running.
#[tauri::command]
pub fn pane_hide(app: AppHandle, id: u32) -> Result<(), ApiError> {
    layout_op(&app, |s| s.hide(id))
}

/// Show the Workspace as tabs or as the grid (saved in `workspace.json`).
#[tauri::command]
pub fn layout_set(app: AppHandle, layout: Layout) -> Result<(), ApiError> {
    layout_op(&app, |s| {
        s.set_layout(layout);
        Ok(())
    })
}

/// The Workspace panel's width (px), as `workspace.json` saved it.
#[tauri::command]
pub fn drawer_width_get(ws: tauri::State<'_, Workspace>) -> u32 {
    ws.drawer_width()
}

/// Set the Workspace panel's width (the splitter's drag end or key; saved
/// in `workspace.json`, debounced). Clamped; returns the width kept. No
/// snapshot is broadcast: the width is not part of it.
#[tauri::command]
pub fn drawer_width_set(app: AppHandle, width: u32) -> u32 {
    let width = app.state::<Workspace>().set_drawer_width(width);
    if let Some(persister) = app.try_state::<Persister>() {
        persister.touch();
    }
    width
}

/// The Sandboxes page drawer's width (px), as `workspace.json` saved it.
#[tauri::command]
pub fn sandboxes_drawer_width_get(ws: tauri::State<'_, Workspace>) -> u32 {
    ws.sandboxes_drawer_width()
}

/// Set the Sandboxes page drawer's width (its splitter's drag end or key;
/// saved in `workspace.json`, debounced). Clamped to 420–720; returns the
/// width kept.
#[tauri::command]
pub fn sandboxes_drawer_width_set(app: AppHandle, width: u32) -> u32 {
    let width = app.state::<Workspace>().set_sandboxes_drawer_width(width);
    if let Some(persister) = app.try_state::<Persister>() {
        persister.touch();
    }
    width
}

#[tauri::command]
pub fn pane_show(app: AppHandle, id: u32) -> Result<(), ApiError> {
    layout_op(&app, |s| s.show(Some(id)).map(|_| ()))
}

/// `/kill`: protocol `kill` → project teardown (auto-commit, fetch back,
/// remove the clone) → close the terminal and remove the pane. On a failed
/// kill the pane and its clone stay, and so they do when the clone can't be
/// saved (`SaveFailed`); `keep_clone` closes the pane then and leaves the
/// clone where it is.
#[tauri::command]
pub async fn pane_kill(app: AppHandle, id: u32, keep_clone: bool) -> Result<PaneKilled, ApiError> {
    blocking(move || {
        // A Kill that saves meanwhile ends first: the user keeps the clone.
        if keep_clone {
            app.state::<Workspace>().stop_saving(id);
        }
        let status = super::sandboxes::current_status(&app)?;
        let killer = ProtocolKiller::new(status.helper_socket);
        let ws = app.state::<Workspace>();
        let name = ws.sandbox_of(id)?;
        // Its panes show Stopping meanwhile (this one goes with the kill).
        let ((sandbox, teardown), mut others) = super::sandboxes::requested_stop(
            &app,
            &name,
            ws.has_clone(id) && !keep_clone,
            crate::activity::Activity::Stop,
            |taken| match keep_clone {
                true => ws.kill_pane_keeping_clone(id, &taken.killer(&killer)),
                false => ws.kill_pane(id, &taken.killer(&killer)),
            },
        )?;
        others.retain(|(pane, _)| *pane != id);
        super::sandboxes::settle_in_background(&app, &sandbox, others);
        if killer.forced() {
            super::app::notify(&app, crate::force_stop::forced_notice(&sandbox));
        }
        app.state::<super::pty::PtyPanes>().close(id);
        // Kill only stops the sandbox: it stays (Sandboxes lists it, Start
        // runs it again), so its skills, MCP servers, environment and folder
        // baseline stay too. Remove and `/gc` forget them
        // (`env::forget_sandbox_env`); without them the app would treat it as
        // a sandbox it did not create (read-only Skills and MCP servers).
        emit(&app);
        app.state::<crate::watchers::Watchers>().nudge();
        let message = teardown.message(&sandbox);
        Ok(PaneKilled { teardown, message })
    })
    .await
}

#[tauri::command]
pub async fn command_run(app: AppHandle, input: String) -> Result<CommandOutcome, ApiError> {
    blocking(move || run_input(&app, &input)).await
}

#[tauri::command]
pub async fn pane_changed_files(
    app: AppHandle,
    id: u32,
    now: Option<bool>,
) -> Result<Vec<ChangedFile>, ApiError> {
    static LOOKS: Looks<Vec<ChangedFile>> = Looks::new();
    if now == Some(true) {
        if let Ok(info) = clone_of(&app.state::<Workspace>(), id) {
            sandbox::looks::no_wait(&info.clone);
        }
    }
    LOOKS
        .look(id, move || changed_files(&app.state::<Workspace>(), id))
        .await
}

/// The user asks for something of pane `id`'s clone (a file's diff, the Changes
/// screen, Create PR): a pause after a look that hit a limit ends.
#[tauri::command]
pub fn pane_look_now(app: AppHandle, id: u32) {
    if let Ok(info) = clone_of(&app.state::<Workspace>(), id) {
        sandbox::looks::no_wait(&info.clone);
    }
}

#[tauri::command]
pub async fn pane_file_diff(app: AppHandle, id: u32, path: String) -> Result<FileDiff, ApiError> {
    blocking(move || file_diff(&app.state::<Workspace>(), id, &path)).await
}

#[tauri::command]
pub async fn pane_diff(app: AppHandle, id: u32) -> Result<String, ApiError> {
    blocking(move || diff(&app.state::<Workspace>(), id, false)).await
}

#[tauri::command]
pub async fn project_branches(project: String) -> Result<Vec<String>, ApiError> {
    blocking(move || branches(Path::new(&project))).await
}

#[tauri::command]
pub async fn pane_env_list(app: AppHandle, id: u32) -> Result<Vec<EnvVar>, ApiError> {
    blocking(move || {
        env_list(
            &app.state::<Workspace>(),
            &app.state::<crate::env_vars::SandboxEnvStore>(),
            &app.state::<crate::settings_store::SettingsStore>(),
            id,
        )
    })
    .await
}

#[tauri::command]
pub async fn pane_env_set(
    app: AppHandle,
    id: u32,
    key: String,
    value: String,
) -> Result<(), ApiError> {
    blocking(move || env_set_in_app(&app, id, &key, &value)).await
}

#[tauri::command]
pub async fn pane_mcp(app: AppHandle, id: u32) -> Result<Vec<McpServer>, ApiError> {
    blocking(move || config_for(&app.state::<Workspace>(), id).map(|c| mcp_rows(&c))).await
}

#[tauri::command]
pub async fn pane_skills(app: AppHandle, id: u32) -> Result<Vec<String>, ApiError> {
    blocking(move || {
        let mut skills = config_for(&app.state::<Workspace>(), id)?.skills;
        skills.sort();
        Ok(skills)
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_commands::HELP_ENTRIES;

    /// The WebView learns which panes can start a new conversation from the
    /// core (their pane command), not from the agent's name: an imported
    /// sandbox with its own command, a shell, Aider and a pane whose
    /// command is not written yet never offer it.
    #[test]
    fn ui_snapshot_says_which_panes_can_continue() {
        let root = tempfile::tempdir().unwrap();
        let write = |sandbox: &str, program: &str, args: &[&str]| {
            let dir = root.path().join(sandbox);
            std::fs::create_dir_all(&dir).unwrap();
            let cmd = serde_json::json!({"program": program, "args": args});
            std::fs::write(
                dir.join(super::super::pty::PANE_COMMAND_FILE),
                cmd.to_string(),
            )
            .unwrap();
        };
        write("claude-a", "claude", &["--model", "opus"]);
        write("claude-custom", "/usr/local/bin/my-agent", &[]);
        write("aider-a", "aider", &["--read", "x"]);
        write("crush-folder", "crush", &[]);
        let ws = Workspace::default();
        let add = |sandbox: &str, agent: &str, folder: bool| {
            ws.add(
                NewPane {
                    sandbox: sandbox.into(),
                    agent: Some(agent.into()),
                    folder,
                    ..NewPane::default()
                },
                None,
            )
        };
        add("claude-a", "claude", false);
        add("claude-custom", "claude", false);
        add("aider-a", "aider", false);
        add("crush-folder", "crush", true);
        add("claude-new", "claude", false);
        let snap = ws.ui_snapshot(root.path());
        let got: Vec<(&str, bool)> = snap
            .panes
            .iter()
            .map(|p| (p.sandbox.as_str(), p.resumable))
            .collect();
        assert_eq!(
            got,
            vec![
                ("claude-a", true),
                ("claude-custom", false),
                ("aider-a", false),
                ("crush-folder", false),
                ("claude-new", false),
            ]
        );
        // The plain snapshot (internal use) does not read the disk.
        assert!(ws.snapshot().panes.iter().all(|p| !p.resumable));
        // Once its command is written, the new pane can.
        write("claude-new", "claude", &[]);
        assert!(ws.ui_snapshot(root.path()).panes[4].resumable);
    }

    /// A concrete invocation for every advertised command pattern, keyed by
    /// the pattern's leading literal words.
    const SAMPLES: &[(&str, &str)] = &[
        ("/add", "/add claude"),
        ("/sandboxes", "/sandboxes"),
        ("/focus", "/focus 0"),
        ("/close", "/close"),
        ("/open", "/open"),
        ("/kill", "/kill"),
        ("/copy", "/copy"),
        ("/zoom", "/zoom"),
        ("/theme", "/theme nanosandbox-light"),
        ("/env", "/env"),
        ("/reconnect", "/reconnect"),
        ("/branches", "/branches"),
        ("/mcp", "/mcp"),
        ("/mcp list", "/mcp list"),
        ("/skills", "/skills"),
        ("/skills show", "/skills show review"),
        ("/agent", "/agent"),
        ("/agent list", "/agent list"),
        ("/agent show", "/agent show claude"),
        ("/clearhistory", "/clearhistory"),
        ("/projects", "/projects"),
        ("/projects forget", "/projects forget /tmp/p"),
        ("/diff", "/diff --stat"),
        ("/status", "/status"),
        ("/sync", "/sync"),
        ("/discard", "/discard"),
        ("/mounts", "/mounts"),
        ("/exec", "/exec ls -la"),
        ("/logs", "/logs 20"),
        ("/stop", "/stop"),
        ("/restart", "/restart"),
        ("/pause", "/pause"),
        ("/resume", "/resume"),
        ("/disk", "/disk"),
        ("/gc", "/gc"),
        ("/apply", "/apply"),
        ("/project", "/project"),
        ("/quit", "/quit"),
        ("/destroy", "/destroy"),
    ];

    /// `"/skills show <name>"` → `"/skills show"`.
    fn literal_prefix(pattern: &str) -> String {
        pattern
            .split_whitespace()
            .take_while(|t| !t.starts_with('<') && !t.starts_with('['))
            .collect::<Vec<_>>()
            .join(" ")
    }

    #[test]
    fn every_help_entry_is_handled() {
        let mut checked = 0;
        for entry in HELP_ENTRIES.iter().filter(|e| e.pattern.starts_with('/')) {
            let key = literal_prefix(entry.pattern);
            let sample = SAMPLES
                .iter()
                .find(|(k, _)| *k == key)
                .map(|(_, s)| *s)
                .unwrap_or_else(|| panic!("no sample for help entry '{}'", entry.pattern));
            let cmd = match parse(sample) {
                ParseResult::Ok(cmd) => cmd,
                other => panic!("'{sample}' ({}) does not parse: {other:?}", entry.pattern),
            };
            let is_add = matches!(cmd, Command::AddAgent { .. });
            let planned = plan(cmd);
            if is_add {
                assert!(
                    matches!(planned, Plan::AddAgent(_)),
                    "/add must run agent_create, got {planned:?}"
                );
            }
            match planned {
                Plan::Unsupported(reason) => {
                    assert!(
                        !reason.trim().is_empty(),
                        "'{sample}' unsupported without a reason"
                    );
                    // Only these stay GUI-appropriate Unsupported.
                    assert!(
                        ["/exec", "/quit"].contains(&key.as_str()),
                        "'{sample}' must be handled, got Unsupported({reason})"
                    );
                }
                handled => {
                    // A real handler: nothing to assert beyond not falling
                    // through (plan() has no catch-all arm).
                    let _ = handled;
                }
            }
            checked += 1;
        }
        assert_eq!(checked, SAMPLES.len(), "a sample has no help entry");
    }

    #[test]
    fn add_creates_an_agent() {
        let ParseResult::Ok(cmd) = parse("/add claude --model opus --headless -p fix it") else {
            panic!("parse")
        };
        let Plan::AddAgent(req) = plan(cmd) else {
            panic!("/add must create an agent")
        };
        assert_eq!(req.agent, "claude");
        assert_eq!(req.model.as_deref(), Some("opus"));
        assert_eq!(req.headless_prompt.as_deref(), Some("fix it"));
    }

    #[test]
    fn quit_never_closes_the_app() {
        for input in ["/quit", "/q"] {
            let ParseResult::Ok(cmd) = parse(input) else {
                panic!("{input}")
            };
            assert!(matches!(plan(cmd), Plan::Unsupported(_)), "{input}");
        }
    }

    #[test]
    fn remaining_tui_commands_map_to_their_handlers() {
        let p = |s: &str| match parse(s) {
            ParseResult::Ok(c) => plan(c),
            other => panic!("{s}: {other:?}"),
        };
        assert_eq!(
            p("/sync --dry-run"),
            Plan::Sync {
                dry_run: true,
                action: None
            }
        );
        assert_eq!(
            p("/sync now"),
            Plan::Sync {
                dry_run: false,
                action: Some("now".into())
            }
        );
        assert_eq!(p("/discard"), Plan::Discard);
        assert_eq!(p("/apply --force"), Plan::Apply { force: true });
        assert_eq!(p("/mounts"), Plan::Mounts);
        assert_eq!(p("/logs 20"), Plan::Logs(Some(20)));
        assert_eq!(p("/disk"), Plan::Disk);
        assert_eq!(p("/gc --dry-run"), Plan::Gc { dry_run: true });
        assert_eq!(p("/gc"), Plan::Gc { dry_run: false });
        assert_eq!(p("/skills show tdd"), Plan::SkillsShow("tdd".into()));
        assert_eq!(p("/agent list"), Plan::AgentList);
        assert_eq!(p("/agent show claude"), Plan::AgentInfo("claude".into()));
        assert_eq!(p("/projects"), Plan::Projects { forget: None });
        assert_eq!(
            p("/projects forget /tmp/p"),
            Plan::Projects {
                forget: Some("/tmp/p".into())
            }
        );
        assert_eq!(p("/project 2"), Plan::Project(Some("2".into())));
        assert_eq!(p("/destroy"), Plan::Destroy);
    }

    #[test]
    fn panel_commands_map_to_store_operations() {
        let p = |s: &str| match parse(s) {
            ParseResult::Ok(c) => plan(c),
            other => panic!("{s}: {other:?}"),
        };
        assert_eq!(p("/focus 2"), Plan::Focus(2));
        assert_eq!(p("/close 1"), Plan::Hide(Some("1".into())));
        assert_eq!(p("/open"), Plan::Show(None));
        assert_eq!(
            p("/kill codex"),
            Plan::Kill {
                pane: Some("codex".into()),
                keep_clone: false
            }
        );
        assert_eq!(p("/zoom"), Plan::Zoom);
        assert_eq!(p("/diff --stat"), Plan::Diff { stat: true });
        assert_eq!(
            p("/restart 0"),
            Plan::Lifecycle(SandboxAction::Restart, Some("0".into()))
        );
    }

    #[test]
    fn theme_names_map_to_desktop_themes() {
        assert_eq!(desktop_theme_command("/theme light"), Some("light"));
        assert_eq!(desktop_theme_command("/theme system"), Some("system"));
        assert_eq!(desktop_theme_command("/theme dracula"), None);
        assert_eq!(desktop_theme("nanosandbox"), Some("dark"));
        assert_eq!(desktop_theme("nanosandbox-light"), Some("light"));
        assert_eq!(desktop_theme("dracula"), None);
    }

    #[test]
    fn env_values_are_masked_like_the_tui() {
        assert_eq!(mask_env_value("sk-ant-1234567890"), "sk-a...7890");
        assert_eq!(mask_env_value("short"), "****");
        assert_eq!(mask_env_value("ééééééééé"), "éééé...éééé", "char-safe");
    }

    #[test]
    fn numstat_counts_are_parsed_and_binaries_left_out() {
        let out = [
            "18\t2\tsrc/client.rs",
            "1\t0\tsrc/lib.rs",
            "-\t-\tlogo.png",
            "",
        ]
        .join("\0");
        let got = parse_numstat_z(&out);
        assert_eq!(got.get("src/client.rs"), Some(&(18, 2)));
        assert_eq!(got.get("logo.png"), None);
        assert_eq!(got.len(), 2, "{got:?}");
    }

    #[test]
    fn diff_preview_stops_after_the_limit() {
        let mut text = String::from("diff --git a/x b/x\nindex 1..2\n--- a/x\n+++ b/x\n");
        for i in 0..1000 {
            text.push_str(&format!("+line {i}\n"));
        }
        // The hunk header starts the body.
        let text = text.replacen("+line 0\n", "@@ -0,0 +1,1000 @@\n+line 0\n", 1);
        let mut r = std::io::Cursor::new(text.into_bytes());
        let (d, ended) = preview_from_diff(&mut r, PREVIEW_LINES).unwrap();
        assert_eq!(
            (d.lines.len(), d.truncated, ended),
            (PREVIEW_LINES, true, false)
        );
        assert_eq!(d.lines[0], "@@ -0,0 +1,1000 @@");
        assert!(
            (r.position() as usize) < 2000,
            "stopped early: {}",
            r.position()
        );
        let (d, ended) = preview_from_diff(
            std::io::Cursor::new(b"diff --git a/p b/p\nBinary files a/p and b/p differ\n".to_vec()),
            PREVIEW_LINES,
        )
        .unwrap();
        assert!(d.binary && d.lines.is_empty() && ended);
    }

    #[test]
    fn untracked_preview_is_capped_and_never_follows_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let long: String = (0..100).map(|i| format!("line {i}\n")).collect();
        std::fs::write(dir.path().join("long.txt"), long).unwrap();
        std::fs::write(dir.path().join("bin"), b"a\0b").unwrap();
        let text = read_untracked(dir.path(), "long.txt").unwrap();
        let p = preview(text.lines().map(|l| format!("+{l}")));
        assert_eq!(
            (p.lines.len(), p.truncated, p.lines[0].as_str()),
            (PREVIEW_LINES, true, "+line 0")
        );
        assert_eq!(read_untracked(dir.path(), "bin"), None, "binary");
        assert_eq!(
            read_untracked(dir.path(), "../long.txt"),
            None,
            "leaves the clone"
        );
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("long.txt"), dir.path().join("link"))
                .unwrap();
            assert_eq!(read_untracked(dir.path(), "link"), None, "symlink");
        }
    }

    /// Windows: a junction (a folder link, no privilege needed) in the path
    /// or a file symlink is never followed out of the clone.
    #[cfg(windows)]
    #[test]
    fn untracked_preview_never_follows_links_on_windows() {
        use crate::test_links::{file_link, junction};
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("secret.txt"), "s3cret").unwrap();
        let dir = tempfile::tempdir().unwrap();
        junction(outside.path(), &dir.path().join("escape"));
        assert_eq!(read_untracked(dir.path(), "escape/secret.txt"), None);
        assert_eq!(read_untracked(dir.path(), "escape"), None);
        if file_link(&outside.path().join("secret.txt"), &dir.path().join("link")) {
            assert_eq!(read_untracked(dir.path(), "link"), None);
        }
        std::fs::write(dir.path().join("plain.txt"), "ok").unwrap();
        assert_eq!(
            read_untracked(dir.path(), "plain.txt").as_deref(),
            Some("ok")
        );
    }

    #[test]
    fn porcelain_statuses_are_normalized() {
        let out = [
            " M src/a.rs",
            "M  src/b.rs",
            "A  new.rs",
            " D gone.rs",
            "R  moved.rs",
            "old.rs",
            "?? scratch.txt",
            "?? dir/",
            "?? \"quoted\" é.txt",
            "",
        ]
        .join("\0");
        let files = parse_porcelain(&out);
        let got: Vec<(&str, &str)> = files
            .iter()
            .map(|f| (f.status.as_str(), f.path.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("M", "src/a.rs"),
                ("M", "src/b.rs"),
                ("A", "new.rs"),
                ("D", "gone.rs"),
                ("R", "moved.rs"),
                ("?", "scratch.txt"),
                ("?", "dir/"),
                ("?", "\"quoted\" é.txt"),
            ]
        );
    }

    fn git(dir: &Path, args: &[&str]) {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
    }

    #[test]
    fn drawer_reads_the_clone_status_and_diff() {
        let src = tempfile::tempdir().unwrap();
        git(src.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(src.path().join("README"), "hi").unwrap();
        git(src.path(), &["add", "README"]);
        git(src.path(), &["commit", "-q", "-m", "init"]);
        let mut pm = ProjectMount::detect(src.path()).unwrap();
        // Clones go to a temp dir, never the real `~/.nanosandbox/clones`.
        let clones = tempfile::tempdir().unwrap();
        let clone = pm
            .setup_in(clones.path(), "drawer01", &sandbox::BranchStrategy::Auto)
            .unwrap();

        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "sb".into(),
                project: Some(src.path().display().to_string()),
                ..NewPane::default()
            },
            Some(pm),
        );
        std::fs::write(clone.join("README"), "changed").unwrap();
        std::fs::write(clone.join("new.txt"), "x").unwrap();
        let files = changed_files(&ws, id).unwrap();
        assert_eq!(
            files,
            vec![
                ChangedFile {
                    status: "M".into(),
                    path: "README".into(),
                    added: Some(1),
                    removed: Some(1),
                },
                ChangedFile {
                    status: "?".into(),
                    path: "new.txt".into(),
                    added: Some(1),
                    removed: Some(0),
                },
            ]
        );
        // The inline preview: the hunk from `@@` on; an untracked file as `+` lines.
        let d = file_diff(&ws, id, "README").unwrap();
        assert!(d.lines[0].starts_with("@@"), "{d:?}");
        assert_eq!(
            &d.lines[1..],
            [
                "-hi",
                "\\ No newline at end of file",
                "+changed",
                "\\ No newline at end of file"
            ]
        );
        assert!(!d.truncated && !d.binary);
        let d = file_diff(&ws, id, "new.txt").unwrap();
        assert_eq!(d.lines, ["+x"]);
        // An untracked folder has no preview; a quoted (non-ASCII) path gets
        // its counts and preview from the raw `-z` paths.
        std::fs::create_dir(clone.join("newdir")).unwrap();
        std::fs::write(clone.join("newdir/a"), "a").unwrap();
        let d = file_diff(&ws, id, "newdir/").unwrap();
        assert!(d.folder && !d.binary && d.lines.is_empty(), "{d:?}");
        // (`"` can't be in a Windows file name; `é` alone is quoted too.)
        let quoted = if cfg!(windows) {
            "é q.txt"
        } else {
            "é \"q\".txt"
        };
        std::fs::write(clone.join(quoted), "one\ntwo\n").unwrap();
        let files = changed_files(&ws, id).unwrap();
        let f = files.iter().find(|f| f.path == quoted).unwrap();
        assert_eq!((f.added, f.removed), (Some(2), Some(0)));
        assert_eq!(file_diff(&ws, id, quoted).unwrap().lines, ["+one", "+two"]);
        std::fs::remove_dir_all(clone.join("newdir")).unwrap();
        std::fs::remove_file(clone.join(quoted)).unwrap();
        // Only a listed path is read: nothing outside the clone, nothing unchanged.
        assert_eq!(
            file_diff(&ws, id, "../../etc/passwd").unwrap_err().code,
            ApiErrorCode::NotFound
        );
        git(&clone, &["add", "-A"]);
        git(&clone, &["commit", "-q", "-m", "work"]);
        let d = diff(&ws, id, false).unwrap();
        assert!(d.contains("README") && d.contains("new.txt"), "{d}");

        // A pane with no clone says so.
        let other = ws.add(NewPane::default(), None);
        assert_eq!(
            changed_files(&ws, other).unwrap_err().code,
            ApiErrorCode::NotFound
        );
    }

    #[test]
    fn branches_lists_review_refs() {
        let src = tempfile::tempdir().unwrap();
        git(src.path(), &["init", "-q", "-b", "main"]);
        std::fs::write(src.path().join("f"), "x").unwrap();
        git(src.path(), &["add", "f"]);
        git(src.path(), &["commit", "-q", "-m", "init"]);
        git(src.path(), &["update-ref", "refs/nanosb/abc", "HEAD"]);
        git(src.path(), &["branch", "nanosb/def"]);
        git(src.path(), &["branch", "other"]);
        let b = branches(src.path()).unwrap();
        assert_eq!(b, vec!["nanosb/def".to_string(), "nanosb/abc".to_string()]);
    }

    #[test]
    fn fast_exit_is_not_overwritten_by_connected() {
        let ws = Workspace::default();
        let id = ws.add(NewPane::default(), None);
        let status = |ws: &Workspace| ws.lock().store.get(id).map(|p| p.status.clone());
        // pty_open: Loading → the reader thread reports a fast exit → the
        // open returns and reports Connected, which must not win.
        ws.set_status(
            id,
            PaneStatus::Loading {
                step: "Attaching terminal".into(),
            },
        );
        assert!(ws.set_status(id, PaneStatus::Exited { code: Some(0) }));
        assert!(!ws.set_open_status(id, PaneStatus::Connected));
        assert_eq!(status(&ws), Some(PaneStatus::Exited { code: Some(0) }));
        // A reconnect goes back to Loading, so its open does connect.
        ws.set_status(
            id,
            PaneStatus::Loading {
                step: "Attaching terminal".into(),
            },
        );
        assert!(ws.set_open_status(id, PaneStatus::Connected));
        assert_eq!(status(&ws), Some(PaneStatus::Connected));
        assert!(!ws.set_open_status(99, PaneStatus::Connected));
    }

    #[test]
    fn env_lists_the_entries_the_sandbox_uses_masked() {
        use crate::entry_store::{save, EntryInput, EntryPicks, StoreKind};
        let dir = tempfile::tempdir().unwrap();
        let store = crate::env_vars::SandboxEnvStore::new(dir.path().join("sandbox-env"));
        let settings = crate::settings_store::SettingsStore::open(
            crate::settings_store::settings_file(dir.path()),
        );
        let secrets = crate::keys::MemoryStore::default();
        let add = |kind, name: &str, value: &str, default| {
            save(
                &settings,
                &secrets,
                kind,
                EntryInput {
                    id: None,
                    name: name.into(),
                    variable: name.into(),
                    value: Some(value.into()),
                    default,
                },
                &|_| Vec::new(),
            )
            .unwrap()
        };
        add(StoreKind::Env, "REGION", "eu-central-1", true);
        let token = add(StoreKind::Secret, "TOKEN", "abcdefghijkl", false);
        add(StoreKind::Secret, "UNUSED", "x", false);
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "claude-1".into(),
                ..NewPane::default()
            },
            None,
        );
        store
            .set_picks(
                "claude-1",
                EntryPicks {
                    picked: vec![token.id],
                    excluded: Vec::new(),
                },
            )
            .unwrap();
        assert_eq!(
            env_list(&ws, &store, &settings, id).unwrap(),
            vec![
                EnvVar {
                    key: "REGION".into(),
                    masked: "eu-c...al-1".into()
                },
                EnvVar {
                    key: "TOKEN".into(),
                    masked: "****".into()
                }
            ]
        );
        assert_eq!(
            env_list(&ws, &store, &settings, 99).unwrap_err().code,
            ApiErrorCode::NotFound
        );
        // `/env KEY=VALUE`: a secret entry this sandbox picks.
        env_set(&ws, &store, &settings, &secrets, id, "REGION", "us-east-1").unwrap();
        let list = env_list(&ws, &store, &settings, id).unwrap();
        assert_eq!(
            list.iter()
                .map(|v| (v.key.as_str(), v.masked.as_str()))
                .collect::<Vec<_>>(),
            vec![("TOKEN", "****"), ("REGION", "****")],
            "the new secret replaces the default for REGION"
        );
        let made = crate::entry_store::list(&settings, StoreKind::Secret)
            .into_iter()
            .find(|e| e.name == "REGION")
            .expect("a secret entry named REGION");
        use crate::keys::SecretStore;
        assert_eq!(
            secrets
                .get(&crate::entry_store::secret_account(&made.id))
                .unwrap()
                .as_deref(),
            Some("us-east-1")
        );
        let err = env_set(&ws, &store, &settings, &secrets, id, "A=B", "x").unwrap_err();
        assert!(err.message.contains("not a valid"), "{}", err.message);
        assert_eq!(
            env_set(&ws, &store, &settings, &secrets, 99, "TOKEN", "x")
                .unwrap_err()
                .code,
            ApiErrorCode::NotFound
        );
    }

    #[test]
    fn env_leaves_a_sandbox_the_app_did_not_create_alone() {
        use crate::entry_store::{save, EntryInput, StoreKind};
        let dir = tempfile::tempdir().unwrap();
        let store = crate::env_vars::SandboxEnvStore::new(dir.path().join("sandbox-env"));
        let settings = crate::settings_store::SettingsStore::open(
            crate::settings_store::settings_file(dir.path()),
        );
        let secrets = crate::keys::MemoryStore::default();
        save(
            &settings,
            &secrets,
            StoreKind::Env,
            EntryInput {
                id: None,
                name: "REGION".into(),
                variable: "REGION".into(),
                value: Some("eu-central-1".into()),
                default: true,
            },
            &|_| Vec::new(),
        )
        .unwrap();
        // A TUI / CLI / sandbox.yml sandbox: no sandbox-env file.
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "from-tui".into(),
                ..NewPane::default()
            },
            None,
        );
        assert!(
            env_list(&ws, &store, &settings, id).unwrap().is_empty(),
            "it doesn't get the defaults, so none are listed"
        );
        let err = env_set(&ws, &store, &settings, &secrets, id, "TOKEN", "x").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(err.message, crate::env_vars::NOT_CREATED_IN_APP);
        assert!(!store.has_file("from-tui"), "no file is created");
        assert!(
            crate::entry_store::list(&settings, StoreKind::Secret).is_empty(),
            "no entry is created"
        );
        // A pane the app is creating is the stores' before its file exists.
        let creating = ws.add(
            NewPane {
                sandbox: "new-one".into(),
                ..NewPane::default()
            },
            None,
        );
        ws.keep_request(creating, crate::new_agent::NewAgentReq::default());
        assert_eq!(env_list(&ws, &store, &settings, creating).unwrap().len(), 1);
        env_set(&ws, &store, &settings, &secrets, creating, "TOKEN", "x").unwrap();
        assert!(store.has_file("new-one"));
    }

    #[test]
    fn mcp_and_skills_come_from_sandbox_yml() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("sandbox.yml"),
            r#"
sandboxes:
  reviewer:
    type: claude
    image: ghcr.io/nanosandboxai/claude:latest
    skills: [tests, lint]
    mcp:
      github:
        command: npx
        args: ["-y", "gh-mcp"]
"#,
        )
        .unwrap();
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "reviewer".into(),
                project: Some(dir.path().display().to_string()),
                ..NewPane::default()
            },
            None,
        );
        let cfg = config_for(&ws, id).unwrap();
        assert_eq!(
            mcp_rows(&cfg),
            vec![McpServer {
                name: "github".into(),
                enabled: true,
                command: "npx -y gh-mcp".into()
            }]
        );
        let mut skills = cfg.skills;
        skills.sort();
        assert_eq!(skills, vec!["lint".to_string(), "tests".to_string()]);
        let none = ws.add(NewPane::default(), None);
        assert_eq!(
            config_for(&ws, none).unwrap_err().code,
            ApiErrorCode::NotFound
        );
    }
}
