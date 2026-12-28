//! Git workflow slash commands on the focused pane's project clone — `/sync`,
//! `/discard`, `/apply`, `/mounts` — and the commit poller behind auto-sync.
//! The git work is the TUI's own ([`nanosb_host::clone_ops`]); this module
//! only maps it onto the desktop's outcomes. `/discard` and `/apply --force`
//! answer with a [`CommandOutcome::Confirm`]; [`command_confirm`] runs them.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex};
use std::time::Duration;

use nanosb_host::clone_ops::{self, Guest};
use nanosb_host::gitcmd::UserRepo;
use tauri::{AppHandle, Manager};

use super::sandboxes::blocking;
use super::workspace::{
    message, no_clone, pane_label, target, CommandOutcome, ConfirmAction, Field, Plan, Workspace,
};
use crate::error::{ApiError, ApiErrorCode};

/// How often the commit poller looks at the clones' `HEAD`s.
pub const POLL_INTERVAL: Duration = Duration::from_secs(3);

fn conflict(msg: impl Into<String>) -> ApiError {
    ApiError::new(ApiErrorCode::Conflict, msg)
}

/// Run a planned workflow command on the focused pane.
pub fn run(app: &AppHandle, plan: Plan) -> Result<CommandOutcome, ApiError> {
    let ws = app.state::<Workspace>();
    let ws: &Workspace = &ws;
    let id = target(ws, None)?;
    if let Some(folder) = folder_of(ws, id) {
        return Ok(in_folder(ws, id, &folder, &plan));
    }
    match plan {
        Plan::Sync { dry_run, action } => sync(ws, id, dry_run, action.as_deref()),
        Plan::Discard => ask_discard(ws, id),
        Plan::Apply { force: false } => apply(ws, id, false),
        Plan::Apply { force: true } => ask_apply_force(ws, id),
        Plan::Mounts => mounts(ws, id),
        other => Err(ApiError::internal(format!(
            "not a workflow command: {other:?}"
        ))),
    }
}

/// The guest folder `sandbox`'s project is mounted at: its `workdir`
/// (`config.json`), the guest home for sandboxes from before projects got
/// their own folder.
pub(crate) fn guest_workspace(sandbox: &str) -> String {
    let client = nanosb_host::supervisor::client::SupervisorClient::new(sandbox);
    crate::resume::workdir(client.sandbox_dir())
}

/// The folder pane `id` works in directly (no clone), if it does.
pub(crate) fn folder_of(ws: &Workspace, id: u32) -> Option<String> {
    ws.snapshot()
        .panes
        .into_iter()
        .find(|p| p.id == id && p.folder)
        .and_then(|p| p.project)
}

/// A workflow command on a pane that works directly in `folder`: `/mounts`
/// lists the folder's mount; `/sync`, `/apply` and `/discard` don't apply
/// (there is no clone or branch: the agent's edits are already in the
/// folder).
fn in_folder(ws: &Workspace, id: u32, folder: &str, plan: &Plan) -> CommandOutcome {
    let name = pane_label(ws, id);
    let verb = match plan {
        Plan::Sync { .. } => "/sync",
        Plan::Discard => "/discard",
        Plan::Apply { .. } => "/apply",
        _ => {
            return CommandOutcome::Table {
                title: format!("Mounts · {name}"),
                columns: vec!["Mode".into(), "Host".into(), "Guest".into()],
                rows: vec![vec![
                    "RW".into(),
                    folder.to_string(),
                    ws.sandbox_of(id)
                        .map(|s| guest_workspace(&s))
                        .unwrap_or_else(|_| sandbox::deploy::GUEST_HOME.to_string()),
                ]],
                note: Some(format!(
                    "{name} works directly in this folder (no clone).\nAlso: {}",
                    clone_ops::MOUNTS_NOTE
                )),
            }
        }
    };
    message(format!(
        "{verb} doesn't apply: {name} works directly in {folder}, so there is no clone or branch. Its changes are already in the folder."
    ))
}

/// `/sync [--dry-run] [on|off|now]`, like the TUI.
pub fn sync(
    ws: &Workspace,
    id: u32,
    dry_run: bool,
    action: Option<&str>,
) -> Result<CommandOutcome, ApiError> {
    if dry_run {
        let text = ws.with_project(id, |p| clone_ops::sync_dry_run(p.map(|p| &p.mount)))?;
        return Ok(message(text));
    }
    match action {
        None => {
            let auto = ws.auto_sync(id);
            let notify = ws.gitsync().notify_on_commit;
            let (sync, notify, branch) = ws.with_project(id, |p| {
                clone_ops::sync_status_fields(auto, notify, p.map(|p| &p.mount))
            })?;
            Ok(CommandOutcome::Details {
                title: format!("Git sync · {}", pane_label(ws, id)),
                fields: vec![
                    Field::new("Git sync", sync),
                    Field::new("Notify on commit", notify),
                    Field::new(
                        "Branch",
                        branch.unwrap_or_else(|| clone_ops::NO_SOURCE_BRANCH.to_string()),
                    ),
                ],
                body: None,
            })
        }
        Some("on") => {
            ws.set_sync_override(id, true)?;
            let created = ws.with_project(id, |p| {
                p.map(|p| clone_ops::ensure_source_branch(&mut p.mount))
            })?;
            Ok(message(match created {
                Some(Err(e)) => format!("{}\n{e}", clone_ops::AUTO_SYNC_ON),
                _ => clone_ops::AUTO_SYNC_ON.to_string(),
            }))
        }
        Some("off") => {
            ws.set_sync_override(id, false)?;
            Ok(message(clone_ops::AUTO_SYNC_OFF))
        }
        Some("now") => sync_now(ws, id),
        Some(other) => Ok(CommandOutcome::Invalid {
            message: format!("Unknown /sync action '{other}' (use on, off or now)."),
        }),
    }
}

/// `/sync now`: create the source branch if deferred, then fetch the clone
/// into `refs/nanosb/<id>` (the fetch runs without the workspace lock).
fn sync_now(ws: &Workspace, id: u32) -> Result<CommandOutcome, ApiError> {
    let target = ws.with_project(id, |p| {
        let p = p.ok_or_else(|| {
            ApiError::new(ApiErrorCode::NotFound, "No project mount for this panel.")
        })?;
        clone_ops::ensure_source_branch(&mut p.mount).map_err(conflict)?;
        Ok::<_, ApiError>(clone_ops::sync_targets(&p.mount))
    })??;
    if target.is_empty() {
        return Ok(message("Nothing to sync (no clone/branch yet)."));
    }
    // One fetch per clone (each sub-repo of a multi-repo project).
    clone_ops::sync_all(&target).map(message).map_err(conflict)
}

/// The pane's clone directory and `/diff` base (`/discard`'s inputs).
fn clone_and_base(ws: &Workspace, id: u32) -> Result<(PathBuf, String), ApiError> {
    let (clone, base) = ws
        .with_project(id, |p| {
            p.map(|p| (p.mount.worktree_base.clone(), p.base.clone()))
        })?
        .and_then(|(clone, base)| clone.map(|c| (c, base)))
        .ok_or_else(no_clone)?;
    let base = base.ok_or_else(|| conflict("No base commit to discard to."))?;
    Ok((clone, base))
}

/// `/discard`: ask first — it throws the agent's work away.
pub fn ask_discard(ws: &Workspace, id: u32) -> Result<CommandOutcome, ApiError> {
    let (clone, base) = clone_and_base(ws, id)?;
    let label = pane_label(ws, id);
    Ok(CommandOutcome::Confirm {
        action: ConfirmAction::Discard { pane_id: id },
        title: format!("Discard {label}'s changes?"),
        body: format!(
            "The project clone is reset to its base commit {}: every agent commit and uncommitted change since then is lost. The source project and its refs/nanosb review refs are not touched.",
            clone_ops::short_sha(&base)
        ),
        items: vec![
            format!("clone {}", clone.display()),
            format!("reset --hard {}", clone_ops::short_sha(&base)),
        ],
        confirm: "Discard".into(),
    })
}

/// The `/discard`s that run: the app does not go in the middle of one ([`discards_end`]).
/// It would leave half of the files reset, and git's lock in a sandbox that goes on.
#[derive(Default)]
pub struct Discards {
    now: Mutex<Running>,
    ended: Condvar,
    /// The app has waited for them, and goes.
    waited: AtomicBool,
    /// [`discards_hold`] waits for them.
    held: AtomicBool,
}

#[derive(Default)]
struct Running {
    /// The app is on its way out: nothing is begun any more.
    leaving: bool,
    /// What the user calls their panes.
    panes: Vec<String>,
    /// The panes whose sandbox is being killed.
    killed: Vec<u32>,
}

/// A kill of a pane, until it is dropped.
pub struct Killing<'a>(&'a Discards, u32);

/// The end of a sandbox and of the panes it has, until it is dropped: see
/// [`Discards::killing`].
pub struct Ending<'a> {
    panes: Vec<u32>,
    _killing: Vec<Killing<'a>>,
}

impl Ending<'_> {
    pub fn panes(&self) -> &[u32] {
        &self.panes
    }
}

/// One of them, until it is dropped.
struct Discarding<'a>(&'a Discards, String);

impl Discards {
    fn now(&self) -> std::sync::MutexGuard<'_, Running> {
        self.now.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `None`: the app is on its way out.
    fn begin(&self, pane: String) -> Option<Discarding<'_>> {
        let mut now = self.now();
        if now.leaving {
            return None;
        }
        now.panes.push(pane.clone());
        Some(Discarding(self, pane))
    }

    fn leaving(&self) -> bool {
        self.now().leaving
    }

    /// Held while pane `id` is killed: its `/discard` in the guest is cut off with the
    /// sandbox, and the host finishes it once that is down. The kill saves the clone
    /// after it: half a reset is not the user's work.
    pub fn killing(&self, id: u32) -> Killing<'_> {
        self.now().killed.push(id);
        Killing(self, id)
    }

    /// [`Discards::killing`] for all panes of the sandbox `name`, which is removed.
    pub fn ending(&self, ws: &Workspace, name: &str) -> Ending<'_> {
        let panes = ws.panes().into_iter().filter(|p| p.sandbox == name);
        let panes: Vec<u32> = panes.map(|p| p.id).collect();
        Ending {
            _killing: panes.iter().map(|id| self.killing(*id)).collect(),
            panes,
        }
    }

    fn killed(&self, id: u32) -> bool {
        self.now().killed.contains(&id)
    }

    /// The app goes: what was not begun gives up, and the rest is waited for up to
    /// `within`; `waits` is told of them first. Returns the panes of those that are cut
    /// off.
    fn leave(&self, within: Duration, waits: impl FnOnce(&[String])) -> Vec<String> {
        let mut now = self.now();
        now.leaving = true;
        let panes = now.panes.clone();
        drop(now);
        if panes.is_empty() {
            return panes;
        }
        waits(&panes);
        let now = self.now();
        let left = self
            .ended
            .wait_timeout_while(now, within, |now| !now.panes.is_empty());
        left.unwrap_or_else(|p| p.into_inner()).0.panes.clone()
    }
}

impl Drop for Killing<'_> {
    fn drop(&mut self) {
        let mut now = self.0.now();
        if let Some(at) = now.killed.iter().position(|p| *p == self.1) {
            now.killed.remove(at);
        }
    }
}

impl Drop for Discarding<'_> {
    fn drop(&mut self) {
        let mut now = self.0.now();
        if let Some(at) = now.panes.iter().position(|p| *p == self.1) {
            now.panes.remove(at);
        }
        self.0.ended.notify_all();
    }
}

/// How long the end of the app waits for the running `/discard`s.
const DISCARD_WAIT: Duration = Duration::from_secs(30);

/// The app was asked to go with `code`. True: it waits for the running `/discard`s first,
/// says so in its window, which stays meanwhile, and goes then by itself.
pub fn discards_hold(app: &AppHandle, code: i32) -> bool {
    let Some(discards) = app.try_state::<Discards>() else {
        return false;
    };
    let panes = discards.now().panes.clone();
    if discards.waited.load(Ordering::SeqCst) || panes.is_empty() {
        return false;
    }
    if discards.held.swap(true, Ordering::SeqCst) {
        return true;
    }
    super::app::notify(app, closes_after(&panes));
    let app = app.clone();
    std::thread::spawn(move || {
        discards_end(&app);
        app.exit(code);
    });
    true
}

fn closes_after(panes: &[String]) -> String {
    format!(
        "The app closes once /discard of {} has ended (it waits for up to {} s).",
        panes.join(", "),
        DISCARD_WAIT.as_secs()
    )
}

/// Whether a `/discard` runs: the window stays then while the app waits for it.
#[tauri::command]
pub fn discards_run(discards: tauri::State<'_, Discards>) -> bool {
    !discards.now().panes.is_empty()
}

/// Before the app goes: wait for the running `/discard`s. One that is cut off is told at
/// the next launch ([`discards_cut_off`]), also when the app itself is ended meanwhile.
pub fn discards_end(app: &AppHandle) {
    let Some(discards) = app.try_state::<Discards>() else {
        return;
    };
    if discards.waited.load(Ordering::SeqCst) {
        return;
    }
    let held = discards.held.load(Ordering::SeqCst);
    let home = nanosb_host::supervisor::nanosb_home();
    let cut = leave_noted(&discards, &home, DISCARD_WAIT, || {
        eprintln!("nanosb-desktop: waiting for /discard to end");
        // (Not a window that does not answer: nothing else runs now.)
        for window in app.webview_windows().values().filter(|_| !held) {
            let _ = window.hide();
        }
    });
    discards.waited.store(true, Ordering::SeqCst);
    if !cut.is_empty() {
        eprintln!("nanosb-desktop: /discard was cut off: {}", cut.join(", "));
    }
}

/// [`Discards::leave`], with a note of them for as long as they run: who is ended while it
/// waits leaves it.
fn leave_noted(
    discards: &Discards,
    home: &Path,
    within: Duration,
    waits: impl FnOnce(),
) -> Vec<String> {
    let note = |panes: &[String]| {
        if let Err(e) = note_cut_off(home, panes) {
            eprintln!("nanosb-desktop: /discard could not be noted: {e}");
        }
    };
    let mut noted = false;
    let cut = discards.leave(within, |panes| {
        note(panes);
        noted = true;
        waits();
    });
    if !cut.is_empty() {
        note(&cut);
    } else if noted {
        let _ = std::fs::remove_file(cut_off_file(home));
    }
    cut
}

/// `discard-cut-off.json`.
#[derive(serde::Serialize, serde::Deserialize)]
struct CutOff {
    /// The app that waits for them, or that waited, and when it was started.
    pid: i32,
    started: u64,
    panes: Vec<String>,
}

fn started(pid: i32) -> Option<u64> {
    let process = nanosb_platform::process::ProcessHandle::open(pid).ok()?;
    process.creation_stamp().ok()
}

fn cut_off_file(home: &Path) -> PathBuf {
    home.join("desktop").join("discard-cut-off.json")
}

fn note_cut_off(home: &Path, panes: &[String]) -> std::io::Result<()> {
    let file = cut_off_file(home);
    std::fs::create_dir_all(home.join("desktop"))?;
    let pid = std::process::id() as i32;
    let note = CutOff {
        pid,
        started: started(pid).unwrap_or(0),
        panes: panes.to_vec(),
    };
    // Whole or not at all: the app may be ended at any moment.
    let tmp = file.with_extension(format!("{pid}.tmp"));
    std::fs::write(&tmp, serde_json::to_vec(&note)?)?;
    std::fs::rename(tmp, file)
}

/// What the user is told at launch of a `/discard` that the last end of the app cut off,
/// once; or that the app they closed still waits for it.
pub fn discards_cut_off(home: &Path) -> Option<String> {
    cut_off_said(home, std::process::id() as i32)
}

fn cut_off_said(home: &Path, me: i32) -> Option<String> {
    let file = cut_off_file(home);
    let text = std::fs::read(&file).ok()?;
    let note = serde_json::from_slice::<CutOff>(&text).ok();
    if let Some(n) = note.as_ref().filter(|n| n.pid != me) {
        if started(n.pid) == Some(n.started) {
            return Some(format!(
                "The app that you closed still waits for /discard of {}, and closes then.",
                n.panes.join(", ")
            ));
        }
    }
    let _ = std::fs::remove_file(&file);
    let panes = note?.panes;
    (!panes.is_empty()).then(|| {
        format!(
            "/discard of {} was cut off when the app was quit: the clone may be reset in part. Run it there again.",
            panes.join(", ")
        )
    })
}

/// Run `/discard` after the confirm: the in-guest reset first (host git
/// never touches agent-writable state when the guest can do it), else the
/// hardened host reset; neither while a fork runs or starts in the clone. `guest_reset` runs `git <args>` in `sandbox` and
/// says what came of it.
pub fn discard(
    ws: &Workspace,
    id: u32,
    discards: &Discards,
    guest_reset: impl FnOnce(&str, &[&str]) -> Guest,
) -> Result<CommandOutcome, ApiError> {
    let (clone, base) = clone_and_base(ws, id)?;
    let sandbox = ws.sandbox_of(id)?;
    let workspace = guest_workspace(&sandbox);
    let args = clone_ops::discard_guest_args_at(&workspace, &base);
    let guest = || guest_reset(&sandbox, &args);
    let Some(_running) = discards.begin(pane_label(ws, id)) else {
        return Err(conflict("The app is closing: nothing was changed."));
    };
    let asker = clone_ops::Asker {
        leaves: &|| discards.leaving() || discards.killed(id),
        // The sandbox goes on without the app, but not after a kill.
        down_within: &|| match discards.killed(id) {
            true => DISCARD_WAIT,
            false => Duration::ZERO,
        },
        host_begins: &|| {},
    };
    clone_ops::discard(&clone, &base, Some(&sandbox), &asker, guest)
        .map(message)
        .map_err(conflict)
}

/// `git <args>` in `sandbox` over the protocol `exec` verb, when the
/// runtime advertises it.
fn protocol_guest_reset(app: &AppHandle) -> impl FnOnce(&str, &[&str]) -> Guest + '_ {
    move |sandbox, args| {
        let Ok((client, status)) = super::sandboxes::connect(app) else {
            return Guest::NotAsked;
        };
        if !status.capabilities.iter().any(|c| c == "exec") {
            return Guest::NotAsked;
        }
        // Paused: the reset would time out here and still run once it is
        // resumed, over newer work. What is said then: resume or stop it.
        if super::sandboxes::refuse_paused(&client, sandbox, "reset its clone").is_err() {
            return Guest::NotAsked;
        }
        use nanosb_client::{protocol::ErrorCode, Error};
        match client.sandbox(sandbox.to_string()).exec("git", args) {
            Ok(done) if done.exit_code == 0 => Guest::Done,
            // Refused before it ran: the sandbox is stopped, or has no agent.
            Err(e @ (Error::Connect(_) | Error::Unsupported(_) | Error::Protocol(_)))
                if matches!(
                    e.code(),
                    None | Some(ErrorCode::InvalidState | ErrorCode::Unsupported)
                ) =>
            {
                Guest::NotAsked
            }
            _ => Guest::Failed,
        }
    }
}

/// `/apply`: what it merges, or why there is nothing yet.
fn apply_target(ws: &Workspace, id: u32) -> Result<(UserRepo, String), ApiError> {
    ws.with_project(id, |p| {
        p.ok_or_else(|| clone_ops::NOTHING_TO_APPLY.to_string())
            .and_then(|p| clone_ops::apply_target(&p.mount))
    })?
    .map_err(conflict)
}

/// `/apply [--force]`: merge the review ref into the source repo's branch.
pub fn apply(ws: &Workspace, id: u32, force: bool) -> Result<CommandOutcome, ApiError> {
    let (source, nanosb_ref) = apply_target(ws, id)?;
    clone_ops::apply(&source, &nanosb_ref, force)
        .map(message)
        .map_err(conflict)
}

/// `/apply --force`: ask first — it can create a merge commit on the
/// user's own branch.
pub fn ask_apply_force(ws: &Workspace, id: u32) -> Result<CommandOutcome, ApiError> {
    let (source, nanosb_ref) = apply_target(ws, id)?;
    Ok(CommandOutcome::Confirm {
        action: ConfirmAction::ApplyForce { pane_id: id },
        title: format!("Force-apply {}'s commits?", pane_label(ws, id)),
        body: "Merges the agent's synced commits into your current branch even when it cannot fast-forward (a merge commit). Conflicts stop the merge for you to resolve.".into(),
        items: vec![
            format!("merge {nanosb_ref}"),
            format!("into the current branch of {}", source.path().display()),
        ],
        confirm: "Force apply".into(),
    })
}

/// `/mounts`: the clone's mount and its source repos.
pub fn mounts(ws: &Workspace, id: u32) -> Result<CommandOutcome, ApiError> {
    let guest = ws
        .sandbox_of(id)
        .map(|s| guest_workspace(&s))
        .unwrap_or_else(|_| sandbox::deploy::GUEST_HOME.to_string());
    let m = ws.with_project(id, |p| clone_ops::mounts_at(p.map(|p| &p.mount), &guest))?;
    let mut note: Vec<String> = m
        .sources
        .iter()
        .map(|s| format!("Source repo: {}", s.display()))
        .collect();
    if m.rows.is_empty() {
        note.insert(
            0,
            "No project mount; the sandbox has its own rootfs only.".into(),
        );
    }
    note.push(format!("Also: {}", clone_ops::MOUNTS_NOTE));
    Ok(CommandOutcome::Table {
        title: format!("Mounts · {}", pane_label(ws, id)),
        columns: vec!["Mode".into(), "Host".into(), "Guest".into()],
        rows: m
            .rows
            .iter()
            .map(|r| vec![r.mode.into(), r.host.display().to_string(), r.guest.clone()])
            .collect(),
        note: Some(note.join("\n")),
    })
}

/// Run a confirmed destructive command.
#[tauri::command]
pub async fn command_confirm(
    app: AppHandle,
    action: ConfirmAction,
) -> Result<CommandOutcome, ApiError> {
    blocking(move || {
        let ws = app.state::<Workspace>();
        match action {
            ConfirmAction::Discard { pane_id } => {
                let discards = app.state::<Discards>();
                discard(&ws, pane_id, &discards, protocol_guest_reset(&app))
            }
            ConfirmAction::ApplyForce { pane_id } => apply(&ws, pane_id, true),
            ConfirmAction::Destroy { pane_ids } => super::projects_cmd::destroy(&app, &pane_ids),
            ConfirmAction::Gc {
                sandboxes,
                pane_ids,
            } => super::gc::confirm(&app, &sandboxes, &pane_ids),
        }
    })
    .await
}

/// One commit-poller pass: auto-sync (or announce) new commits in every
/// pane's clone, like the TUI's tick. Returns `(pane, text)` notices.
pub fn poll_commits(ws: &Workspace) -> Vec<(u32, String)> {
    let inputs = ws.commit_inputs();
    if inputs.is_empty() {
        return Vec::new();
    }
    let (ids, inputs): (Vec<u32>, Vec<_>) = inputs.into_iter().unzip();
    let gitsync = ws.gitsync();
    let result =
        clone_ops::compute_project_commits(&inputs, gitsync.auto_sync, gitsync.notify_on_commit);
    let mut bases: std::collections::HashMap<usize, String> =
        result.updated_bases.into_iter().collect();
    for (idx, head) in result.updated_heads {
        ws.record_head(ids[idx], Some(head), bases.remove(&idx));
    }
    for (idx, base) in bases {
        ws.record_head(ids[idx], None, Some(base));
    }
    result
        .notifications
        .into_iter()
        .map(|(idx, text)| (ids[idx], text))
        .collect()
}

/// Start the commit poller (a named thread; notices go to the WebView).
pub fn spawn_commit_poller(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("commit-poller".into())
        .spawn(move || loop {
            std::thread::sleep(POLL_INTERVAL);
            let ws = app.state::<Workspace>();
            for (id, text) in poll_commits(&ws) {
                let label = pane_label(&ws, id);
                super::app::notify(&app, format!("{label}: {text}"));
            }
        })?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::*;
    use crate::store::NewPane;

    fn git(dir: &Path, args: &[&str]) -> String {
        let out = std::process::Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .output()
            .unwrap();
        assert!(out.status.success(), "git {args:?}: {out:?}");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    fn commit(dir: &Path, file: &str) {
        std::fs::write(dir.join(file), file).unwrap();
        git(dir, &["add", file]);
        git(dir, &["commit", "-q", "-m", file]);
    }

    /// A workspace with one pane whose clone lives under a temp dir (never
    /// the real `~/.nanosandbox/clones`). Returns `(tmp, ws, id, src, clone)`.
    fn pane_with_clone() -> (tempfile::TempDir, Workspace, u32, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let src = tmp.path().join("src");
        std::fs::create_dir(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        commit(&src, "README");
        let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
        let clone = pm
            .setup_in(
                &tmp.path().join("clones"),
                "flow01",
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "sb".into(),
                agent: Some("claude".into()),
                project: Some(src.display().to_string()),
                ..NewPane::default()
            },
            Some(pm),
        );
        (tmp, ws, id, src, clone)
    }

    fn text(out: CommandOutcome) -> String {
        match out {
            CommandOutcome::Message { text } => text,
            other => panic!("expected a message, got {other:?}"),
        }
    }

    #[test]
    fn git_commands_say_they_do_not_apply_to_a_folder_pane() {
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "sb".into(),
                agent: Some("claude".into()),
                project: Some("/code/app".into()),
                folder: true,
                ..NewPane::default()
            },
            None,
        );
        let folder = folder_of(&ws, id).unwrap();
        assert_eq!(folder, "/code/app");
        for (plan, verb) in [
            (
                Plan::Sync {
                    dry_run: false,
                    action: Some("now".into()),
                },
                "/sync",
            ),
            (Plan::Apply { force: false }, "/apply"),
            (Plan::Discard, "/discard"),
        ] {
            assert_eq!(
                text(in_folder(&ws, id, &folder, &plan)),
                format!("{verb} doesn't apply: claude works directly in /code/app, so there is no clone or branch. Its changes are already in the folder.")
            );
        }
        match in_folder(&ws, id, &folder, &Plan::Mounts) {
            CommandOutcome::Table { rows, .. } => {
                assert_eq!(
                    rows,
                    vec![vec![
                        "RW".to_string(),
                        "/code/app".into(),
                        "/home/developer".into()
                    ]]
                );
            }
            other => panic!("expected a table, got {other:?}"),
        }
        // A git pane is not a folder pane.
        let git = ws.add(
            NewPane {
                sandbox: "sb2".into(),
                project: Some("/code/app".into()),
                ..NewPane::default()
            },
            None,
        );
        assert_eq!(folder_of(&ws, git), None);
    }

    fn review_ref(ws: &Workspace, id: u32) -> String {
        apply_target(ws, id).unwrap().1
    }

    #[test]
    fn sync_toggles_and_syncs_now_like_the_tui() {
        let (_tmp, ws, id, src, clone) = pane_with_clone();
        let CommandOutcome::Details { fields, .. } = sync(&ws, id, false, None).unwrap() else {
            panic!("details")
        };
        assert_eq!(fields[0], Field::new("Git sync", "OFF (safe)"));
        assert_eq!(fields[1], Field::new("Notify on commit", "ON"));
        assert!(text(sync(&ws, id, true, None).unwrap()).starts_with("dry-run: would fetch"));

        assert_eq!(
            text(sync(&ws, id, false, Some("on")).unwrap()),
            clone_ops::AUTO_SYNC_ON
        );
        assert!(ws.auto_sync(id));
        commit(&clone, "agent.txt");
        let nanosb_ref = review_ref(&ws, id);
        assert_eq!(
            text(sync(&ws, id, false, Some("now")).unwrap()),
            format!("Synced to '{nanosb_ref}'.")
        );
        assert_eq!(
            git(&src, &["rev-parse", &nanosb_ref]),
            git(&clone, &["rev-parse", "HEAD"])
        );
        assert_eq!(
            text(sync(&ws, id, false, Some("off")).unwrap()),
            clone_ops::AUTO_SYNC_OFF
        );
        assert!(!ws.auto_sync(id));
        assert!(matches!(
            sync(&ws, id, false, Some("sideways")).unwrap(),
            CommandOutcome::Invalid { .. }
        ));
        // A pane without a clone: now says so.
        let bare = ws.add(NewPane::default(), None);
        assert_eq!(
            sync(&ws, bare, false, Some("now")).unwrap_err().message,
            "No project mount for this panel."
        );
    }

    /// `/sync now` on a multi-repo pane fetches each sub-clone to its own
    /// ref and reports per repo; a failed one makes it an error that still
    /// names what synced.
    #[test]
    fn sync_now_fetches_every_sub_repo_of_a_multi_repo_pane() {
        let tmp = tempfile::tempdir().unwrap();
        let project = tmp.path().join("multi");
        for r in ["repo-a", "repo-b"] {
            let dir = project.join(r);
            std::fs::create_dir_all(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            commit(&dir, "README");
        }
        let mut pm = sandbox::ProjectMount::detect(&project).unwrap();
        let base = pm
            .setup_in(
                &tmp.path().join("clones"),
                "flowmr01",
                &sandbox::BranchStrategy::Auto,
            )
            .unwrap();
        let ws = Workspace::default();
        let id = ws.add(
            NewPane {
                sandbox: "sb".into(),
                project: Some(project.display().to_string()),
                ..NewPane::default()
            },
            Some(pm),
        );
        commit(&base.join("repo-a"), "a.txt");
        commit(&base.join("repo-b"), "b.txt");
        let synced = "Synced to 'refs/nanosb/flowmr01'.";
        assert_eq!(
            text(sync(&ws, id, false, Some("now")).unwrap()),
            format!("2 of 2 synced.\nrepo-a: {synced}\nrepo-b: {synced}")
        );
        for r in ["repo-a", "repo-b"] {
            assert_eq!(
                git(&project.join(r), &["rev-parse", "refs/nanosb/flowmr01"]),
                git(&base.join(r), &["rev-parse", "HEAD"])
            );
        }
        let b = base.join("repo-b");
        git(&b, &["checkout", "-q", "--detach"]);
        git(&b, &["branch", "-D", "nanosb/flowmr01"]);
        assert_eq!(
            sync(&ws, id, false, Some("now")).unwrap_err().message,
            format!("1 of 2 synced.\nrepo-a: {synced}\nrepo-b: Sync failed: its clone has no branch nanosb/flowmr01.")
        );
    }

    #[test]
    fn the_commit_poller_auto_syncs_or_announces() {
        let (_tmp, ws, id, src, clone) = pane_with_clone();
        // First pass records the head; nothing to say.
        assert!(poll_commits(&ws).is_empty());
        commit(&clone, "one.txt");
        let notices = poll_commits(&ws);
        assert_eq!(notices.len(), 1);
        assert!(notices[0].1.contains("one.txt"), "{notices:?}");
        assert!(
            notices[0].1.starts_with("New commit"),
            "auto-sync is off: {notices:?}"
        );

        sync(&ws, id, false, Some("on")).unwrap();
        commit(&clone, "two.txt");
        let notices = poll_commits(&ws);
        let nanosb_ref = review_ref(&ws, id);
        assert!(notices[0].1.starts_with("Synced "), "{notices:?}");
        assert_eq!(
            git(&src, &["rev-parse", &nanosb_ref]),
            git(&clone, &["rev-parse", "HEAD"])
        );
        assert!(poll_commits(&ws).is_empty(), "no new commit, no notice");
    }

    #[test]
    fn discard_confirms_then_resets_in_guest_or_on_the_host() {
        let (_tmp, ws, id, _src, clone) = pane_with_clone();
        let base = git(&clone, &["rev-parse", "HEAD"]);
        let CommandOutcome::Confirm {
            action,
            items,
            confirm,
            ..
        } = ask_discard(&ws, id).unwrap()
        else {
            panic!("confirm")
        };
        assert_eq!(action, ConfirmAction::Discard { pane_id: id });
        assert_eq!(confirm, "Discard");
        assert!(items[0].contains(&clone.display().to_string()));

        // The guest reset wins when it works (host git is not run).
        commit(&clone, "agent.txt");
        let discards = Discards::default();
        let out = discard(&ws, id, &discards, |sandbox, args| {
            assert_eq!(sandbox, "sb");
            assert_eq!(args, clone_ops::discard_guest_args(&base));
            Guest::Done
        })
        .unwrap();
        assert_eq!(text(out), clone_ops::discarded_in_guest(&base));
        assert!(clone.join("agent.txt").exists());

        // Without exec: the hardened host reset.
        let out = discard(&ws, id, &discards, |_, _| Guest::NotAsked).unwrap();
        assert!(text(out).starts_with("Discarded agent changes; clone reset to"));
        assert!(!clone.join("agent.txt").exists());

        let bare = ws.add(NewPane::default(), None);
        assert_eq!(
            ask_discard(&ws, bare).unwrap_err().code,
            ApiErrorCode::NotFound
        );
    }

    /// The app waits for a `/discard` that runs, begins none any more, and says at the
    /// next launch which one it had to cut off.
    #[test]
    fn the_app_does_not_go_in_the_middle_of_a_discard() {
        let (tmp, ws, id, _src, clone) = pane_with_clone();
        commit(&clone, "agent.txt");
        let discards = Discards::default();
        let never = |_: &[String]| panic!("there is none");
        assert!(discards.leave(Duration::ZERO, never).is_empty());

        let discards = Discards::default();
        let (runs, begun) = std::sync::mpsc::channel();
        let ended = std::sync::atomic::AtomicBool::new(false);
        let guest = |_: &str, _: &[&str]| {
            runs.send(()).unwrap();
            while !discards.leaving() {
                std::thread::sleep(Duration::from_millis(5));
            }
            // Longer than the first look at the end.
            std::thread::sleep(Duration::from_millis(500));
            ended.store(true, std::sync::atomic::Ordering::SeqCst);
            Guest::Done
        };
        std::thread::scope(|s| {
            let run = s.spawn(|| discard(&ws, id, &discards, guest));
            begun.recv().unwrap();
            let home = tmp.path().join("home");
            assert_eq!(discards_cut_off(&home), None);
            // It is noted before the wait: an app that is ended meanwhile leaves the note.
            let noted = || {
                // Another launch finds the app that waits, and leaves the note alone.
                let said = cut_off_said(&home, 0).unwrap();
                assert!(said.contains("still waits"), "{said}");
                assert!(cut_off_file(&home).exists());
            };
            let cut = leave_noted(&discards, &home, Duration::from_millis(50), noted);
            assert_eq!(cut, [pane_label(&ws, id)]);
            let said = discards_cut_off(&home).unwrap();
            assert!(said.contains(&cut[0]) && said.contains("in part"), "{said}");
            assert_eq!(discards_cut_off(&home), None, "told once");

            // Once all have ended there is nothing to tell.
            assert!(leave_noted(&discards, &home, Duration::from_secs(60), noted).is_empty());
            assert!(ended.load(std::sync::atomic::Ordering::SeqCst));
            assert!(!cut_off_file(&home).exists());
            run.join().unwrap().unwrap();
        });
        let late = discard(&ws, id, &discards, |_, _| unreachable!("it is closing"));
        assert!(late.unwrap_err().message.contains("closing"));
        assert!(clone.join("agent.txt").exists());
    }

    /// A kill of the pane cuts off its reset in the guest: the host finishes it.
    #[test]
    fn a_kill_does_not_leave_half_a_discard() {
        let (_tmp, ws, id, _src, clone) = pane_with_clone();
        commit(&clone, "agent.txt");
        let discards = Discards::default();
        let kill = discards.killing(id + 1);
        assert!(!discards.killed(id));
        drop(kill);
        let mut kill = None;
        let cut_off = |_: &str, _: &[&str]| {
            kill = Some(discards.killing(id));
            Guest::Failed
        };
        discard(&ws, id, &discards, cut_off).unwrap();
        assert!(!clone.join("agent.txt").exists());
        // Nothing of one that was not begun is done any more.
        commit(&clone, "agent.txt");
        assert!(discard(&ws, id, &discards, |_, _| Guest::NotAsked).is_err());
        assert!(clone.join("agent.txt").exists());
        drop(kill);
        discard(&ws, id, &discards, |_, _| Guest::NotAsked).unwrap();
        assert!(!clone.join("agent.txt").exists());

        // Nor does Stop and remove on the Sandboxes page.
        commit(&clone, "agent.txt");
        let name = ws.sandbox_of(id).unwrap();
        assert!(discards.ending(&ws, "another").panes().is_empty());
        let mut remove = None;
        let cut_off = |_: &str, _: &[&str]| {
            remove = Some(discards.ending(&ws, &name));
            Guest::Failed
        };
        discard(&ws, id, &discards, cut_off).unwrap();
        assert!(discards.killed(id));
        assert_eq!(remove.as_ref().unwrap().panes(), [id]);
        drop(remove);
        assert!(!discards.killed(id) && !clone.join("agent.txt").exists());
    }

    /// Nor does a recreate, which saves the clone as well.
    #[test]
    fn a_recreate_counts_as_leaving_for_a_discard() {
        struct Asks<'a>(&'a Discards, u32);
        impl crate::agents::SandboxKiller for Asks<'_> {
            fn kill(&self, _: &str) -> Result<(), ApiError> {
                assert!(self.0.killed(self.1), "before its guest is cut off");
                Ok(())
            }
            fn wait_down(&self, _: &str, _: Duration) -> bool {
                assert!(self.0.killed(self.1));
                true
            }
        }
        let (_tmp, ws, id, _src, clone) = pane_with_clone();
        commit(&clone, "agent.txt");
        let discards = Discards::default();
        ws.stop_for_recreate(&discards, id, &Asks(&discards, id))
            .unwrap();
        assert!(!discards.killed(id), "the new sandbox can be reset");
    }

    #[test]
    fn apply_fast_forwards_and_force_asks_first() {
        let (_tmp, ws, id, src, clone) = pane_with_clone();
        sync(&ws, id, false, Some("now")).unwrap();
        commit(&clone, "agent.txt");
        sync(&ws, id, false, Some("now")).unwrap();
        let nanosb_ref = review_ref(&ws, id);
        assert_eq!(
            text(apply(&ws, id, false).unwrap()),
            format!("Applied {nanosb_ref} into your branch (fast-forward).")
        );
        assert!(src.join("agent.txt").exists());
        let CommandOutcome::Confirm { action, items, .. } = ask_apply_force(&ws, id).unwrap()
        else {
            panic!("confirm")
        };
        assert_eq!(action, ConfirmAction::ApplyForce { pane_id: id });
        assert_eq!(items[0], format!("merge {nanosb_ref}"));

        let bare = ws.add(NewPane::default(), None);
        assert_eq!(
            apply(&ws, bare, false).unwrap_err().message,
            clone_ops::NOTHING_TO_APPLY
        );
    }

    #[test]
    fn mounts_show_the_clone_and_its_source() {
        let (_tmp, ws, id, src, clone) = pane_with_clone();
        let CommandOutcome::Table { rows, note, .. } = mounts(&ws, id).unwrap() else {
            panic!("table")
        };
        assert_eq!(
            rows,
            vec![vec![
                "RW".to_string(),
                clone.display().to_string(),
                sandbox::deploy::GUEST_HOME.to_string()
            ]]
        );
        let note = note.unwrap();
        let src = src.canonicalize().unwrap();
        assert!(
            note.contains(&format!("Source repo: {}", src.display())),
            "{note}"
        );
        let bare = ws.add(NewPane::default(), None);
        let CommandOutcome::Table { rows, note, .. } = mounts(&ws, bare).unwrap() else {
            panic!("table")
        };
        assert!(rows.is_empty());
        assert!(note.unwrap().starts_with("No project mount"));
    }
}
