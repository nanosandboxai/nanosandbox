//! Removing a sandbox safely (the Sandboxes row's Remove and bulk delete).
//!
//! The runtime's `stop` only asks the supervisor to shut the VM down, and its
//! `remove` deletes the sandbox folder (control socket, state) at once
//! without checking the state. Removing right after a stop can therefore
//! pull the folder out from under a VM that is still shutting down and leave
//! it orphaned. So: stop a sandbox that is not stopped, **wait** until the
//! runtime reports it stopped (bounded; on timeout nothing is removed), save
//! its project work (the same teardown as `/kill`: auto-commit, fetch back to
//! the source repo, remove the clone), and only then remove it.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use nanosb_client::SandboxClient;

use crate::commands::workspace::Workspace;
use crate::dto::SandboxRowState;
use crate::error::{ApiError, ApiErrorCode};
use crate::reconcile::{save_leftover, SessionClones};
use crate::watchers::rows_from_infos;

/// How long a stop may take before Remove gives up (and removes nothing):
/// as long as the runtime gives a graceful stop (`nanosb apply` waits as long).
pub const STOP_WAIT: Duration = Duration::from_secs(nanosb_host::apply::STOP_WAIT_SECS);

/// The runtime calls the remove path needs (a seam for the tests).
pub trait RemoveOps {
    /// The sandbox's current state; `NotFound` when the runtime does not know it.
    fn state(&self, name: &str) -> Result<SandboxRowState, ApiError>;
    fn stop(&self, name: &str) -> Result<(), ApiError>;
    /// Wait until `name` has stopped; [`still_stopping`] after `timeout`.
    fn wait_stopped(&self, name: &str, timeout: Duration) -> Result<(), ApiError>;
    fn remove(&self, name: &str) -> Result<(), ApiError>;
}

/// The refusal when a stop takes longer than [`STOP_WAIT`].
pub fn still_stopping(name: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::Conflict,
        format!("{name} is still stopping, so it was not removed. Try again in a moment."),
    )
}

/// The refusal when the stop cannot be confirmed afterwards (the runtime
/// went away mid-wait, or still reports the sandbox as running).
pub fn not_confirmed(name: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::Conflict,
        format!(
            "Couldn't confirm that {name} stopped, so nothing was saved or removed. Try again."
        ),
    )
}

/// How a remove ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Removed {
    /// Removed by the runtime.
    Removed,
    /// The runtime no longer knows it; its project work was still saved.
    AlreadyGone,
}

/// Whether `state` is one the runtime can remove without stopping first.
pub fn is_stopped(state: SandboxRowState) -> bool {
    matches!(state, SandboxRowState::Stopped | SandboxRowState::Error)
}

/// Save the project work of panes `ids` (the `/kill` teardown: auto-commit,
/// fetch back to the source repo, remove the clone). A failed teardown leaves
/// the pane its clone and stops there. The teardowns' notes (work
/// saved under a `-moved-` ref) go to `notes`, those of the teardowns that
/// succeeded before a failure included.
///
/// A clone that another sandbox of `sandboxes_root`, a fork, works in too stays;
/// a note says so.
pub fn save_pane_work(
    ws: &Workspace,
    sandboxes_root: &Path,
    ids: &[u32],
    notes: &mut Vec<String>,
) -> Result<(), String> {
    for &id in ids {
        let name = ws.sandbox_of(id).map_err(|e| e.message)?;
        let saved = ws.save_project(id, |mount| {
            let Some(m) = mount else {
                return Ok(Vec::new());
            };
            let Some(clone) = m.worktree_base.clone() else {
                return m.teardown_with_notes();
            };
            end_clone(sandboxes_root, &name, &clone, || m.teardown_with_notes())
        });
        notes.extend(saved.map_err(|e| e.message)??);
    }
    Ok(())
}

/// [`nanosb_host::agent::end_clone`]: what the user is told, also when the clone
/// stays for another sandbox.
fn end_clone(
    sandboxes_root: &Path,
    me: &str,
    clone: &Path,
    save: impl FnMut() -> Result<Vec<String>, String>,
) -> Result<Vec<String>, String> {
    use nanosb_host::agent::{end_clone, CloneEnd, Own};
    Ok(
        match end_clone(sandboxes_root, Own::Sandbox(me), clone, save)? {
            CloneEnd::Saved(notes) => notes,
            CloneEnd::Shared(shared) => vec![shared.message(clone)],
        },
    )
}

/// Mark `clone` as one the user chose to keep. If even that can't be written
/// (a full disk) it goes on: what may take the clone later saves it first.
pub fn mark_kept(clone: &Path) {
    if let Err(e) = sandbox::project::keep_clone(clone) {
        eprintln!(
            "nanosb-desktop: could not mark {} as kept: {e}",
            clone.display()
        );
    }
}

/// [`save_config_clones`] for a user who chose to keep the clones: nothing is
/// saved, each is marked. Returns where they are.
pub fn keep_config_clones(scan: &CloneScan<'_>, name: &str) -> Result<Vec<String>, String> {
    let clones = clones_of_sandbox(
        scan.sandboxes_root,
        name,
        scan.projects,
        scan.referenced,
        scan.clones_dir,
    )?;
    Ok(clones
        .into_iter()
        .map(|(_, clone)| {
            mark_kept(&clone);
            clone.display().to_string()
        })
        .collect())
}

/// Where [`save_config_clones`] looks.
pub struct CloneScan<'a> {
    pub sandboxes_root: &'a Path,
    /// Source repos to look in (panes', the sandbox's project label, recent).
    pub projects: &'a [PathBuf],
    /// Clones a pane holds (never touched here).
    pub referenced: &'a HashSet<PathBuf>,
    pub clones_dir: &'a dyn Fn(&Path) -> PathBuf,
    /// Clones the TUI's saved sessions of a project reference.
    pub sessions: SessionClones<'a>,
}

/// Save the work of the clones only sandbox `name`'s saved config names (no
/// pane holds them; the orphan scan's evidence): the same teardown as
/// `/kill`. A clone a TUI session still references, or an unreadable
/// session list, refuses (fail closed). No record names their branch, so
/// they are saved as leftovers ([`crate::reconcile::save_leftover`]).
/// Their notes (work saved under a `-moved-` ref) go to `notes`, those
/// saved before a failure included.
pub fn save_config_clones(
    scan: &CloneScan<'_>,
    name: &str,
    notes: &mut Vec<String>,
) -> Result<(), String> {
    for (source, clone) in clones_of_sandbox(
        scan.sandboxes_root,
        name,
        scan.projects,
        scan.referenced,
        scan.clones_dir,
    )? {
        if (scan.sessions)(&source)?.contains(&clone) {
            return Err(format!("{} is open in a TUI session", clone.display()));
        }
        // A plain folder's copy is the only one with its work: it stays.
        let plain = sandbox::ProjectMount::detect(&source)?.layout == sandbox::ProjectLayout::NoGit;
        if plain {
            let at = clone.display().to_string();
            if !notes.iter().any(|n| n.contains(&at)) {
                notes.push(format!(
                    "{} is not a git repository, so the copy the sandbox worked on was kept at {at}",
                    source.display()
                ));
            }
            continue;
        }
        let config = crate::reconcile::sandbox_config_text(&nanosb_protocol::dir_of(
            scan.sandboxes_root,
            name,
        ))?;
        let branch = nanosb_host::clone_ops::leftover_branch(&[config], &clone);
        let said = end_clone(scan.sandboxes_root, name, &clone, || {
            save_leftover(&source, &clone, branch.as_deref())
        })?;
        for note in said {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
    }
    Ok(())
}

/// Stop `name` (unless it is stopped), wait for it, **confirm** with a fresh
/// state query that it stopped (the client's wait counts any transport
/// error as stopped: a helper restart mid-wait must not pass), save its
/// project work with `save`, then remove it. Nothing is saved or removed
/// when the stop fails, times out or cannot be confirmed; nothing is removed
/// when saving fails. A sandbox the runtime no longer knows (`NotFound`) is
/// already gone: its work is still saved and nothing is removed.
pub fn stop_and_remove(
    ops: &dyn RemoveOps,
    name: &str,
    timeout: Duration,
    save: &mut dyn FnMut() -> Result<(), String>,
) -> Result<Removed, ApiError> {
    let gone = match ops.state(name) {
        Ok(s) if is_stopped(s) => false,
        Ok(_) => {
            ops.stop(name)?;
            ops.wait_stopped(name, timeout)?;
            match ops.state(name) {
                Ok(s) if is_stopped(s) => false,
                Err(e) if e.code == ApiErrorCode::NotFound => true,
                _ => return Err(not_confirmed(name)),
            }
        }
        Err(e) if e.code == ApiErrorCode::NotFound => true,
        Err(e) => return Err(e),
    };
    save().map_err(|why| {
        // Somebody may have started it again meanwhile: that is why, then.
        let but = match ops.state(name) {
            Ok(s) if !is_stopped(s) => "was started again, so",
            _ => "is stopped, but",
        };
        ApiError::new(
            ApiErrorCode::SaveFailed,
            format!(
                "{name} {but} its project work could not be saved: {why}. The sandbox and its clone were kept. Remove it again to try once more, or remove it and keep the clone."
            ),
        )
    })?;
    if gone {
        return Ok(Removed::AlreadyGone);
    }
    ops.remove(name)?;
    Ok(Removed::Removed)
}

/// [`RemoveOps`] over the runtime helper. A sandbox whose own socket
/// refuses the stop is stopped by force
/// ([`crate::force_stop::after_refused`]); `forced` then says so.
pub struct ProtocolOps<'a> {
    pub client: &'a SandboxClient,
    pub forced: std::cell::Cell<bool>,
    /// The user said to remove it with what only its disk has.
    pub discard: bool,
}

impl RemoveOps for ProtocolOps<'_> {
    fn state(&self, name: &str) -> Result<SandboxRowState, ApiError> {
        rows_from_infos(&self.client.list(true)?)
            .into_iter()
            .find(|r| r.name == name)
            .map(|r| r.state)
            .ok_or_else(|| {
                ApiError::new(ApiErrorCode::NotFound, format!("no sandbox named '{name}'"))
            })
    }

    fn stop(&self, name: &str) -> Result<(), ApiError> {
        let refused = match self.client.sandbox(name.to_string()).stop(false) {
            Ok(()) => return Ok(()),
            Err(e) => e,
        };
        if crate::force_stop::after_refused(name, refused)? == crate::force_stop::Forced::Stopped {
            self.forced.set(true);
        }
        Ok(())
    }

    fn wait_stopped(&self, name: &str, timeout: Duration) -> Result<(), ApiError> {
        match self
            .client
            .sandbox(name.to_string())
            .wait_until_stopped(timeout)
        {
            Ok(_) => Ok(()),
            // Saving work only its disk holds (Windows): waited for as long
            // as the save moves on, as every client does (`save_progress`).
            Err(nanosb_client::Error::Timeout(_)) => {
                let sup = nanosb_host::supervisor::client::SupervisorClient::new(name);
                let mut wait =
                    nanosb_host::supervisor::save_progress::StopWait::new(Duration::ZERO);
                while sup.is_running() && !wait.over(sup.sandbox_dir()) {
                    std::thread::sleep(Duration::from_millis(500));
                }
                match self.state(name) {
                    Ok(s) if is_stopped(s) => Ok(()),
                    _ => Err(still_stopping(name)),
                }
            }
            // "entered error state while waiting": an errored VM is down too.
            Err(e) => match self.state(name) {
                Ok(s) if is_stopped(s) => Ok(()),
                _ => Err(e.into()),
            },
        }
    }

    fn remove(&self, name: &str) -> Result<(), ApiError> {
        let sandbox = self.client.sandbox(name.to_string());
        match self.discard {
            true => sandbox.remove_anyway(false)?,
            false => sandbox.remove(false)?,
        }
        Ok(())
    }
}

/// The clone directories of `projects` that sandbox `name`'s saved config
/// mentions (as `(source, clone)`), skipping clones in `referenced` (held by
/// a pane) and those the user chose to keep. The lookup the orphan scan uses,
/// for one sandbox.
pub fn clones_of_sandbox(
    sandboxes_root: &Path,
    name: &str,
    projects: &[PathBuf],
    referenced: &HashSet<PathBuf>,
    clones_dir: &dyn Fn(&Path) -> PathBuf,
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    let text =
        crate::reconcile::sandbox_config_text(&nanosb_protocol::dir_of(sandboxes_root, name))?;
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for project in projects {
        let Ok(source) = project.canonicalize() else {
            continue;
        };
        if !seen.insert(source.clone()) {
            continue;
        }
        let Ok(clones) = sandbox::project::clones_in(&clones_dir(&source)) else {
            continue;
        };
        let open = |c: &PathBuf| !referenced.contains(c) && !sandbox::project::is_kept_clone(c);
        for clone in clones.into_iter().filter(open) {
            if crate::reconcile::mentions(&text, &clone) {
                out.push((source.clone(), clone));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
#[path = "remove_tests.rs"]
mod tests;
