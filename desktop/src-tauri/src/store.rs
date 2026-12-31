//! Workspace layout state: the panes, which one is focused, zoomed or hidden,
//! the layout (tabs, the default, or the auto-tiling grid). Pure (no IPC, no protocol) — the same rules as
//! the TUI's `App` panel list. The frontend renders [`WorkspaceSnapshot`]s and
//! sends intents; it never owns this state.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};

/// Interactive panes run the agent on a TTY; headless panes show streamed
/// output read-only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum PaneMode {
    #[default]
    Interactive,
    Headless,
}

/// The `Loading` step a pane shows while its terminal attaches; the WebView
/// opens the terminal in this step (not during a create's earlier steps).
pub const ATTACH_STEP: &str = "Attaching terminal";

/// How the Workspace lays out its visible panes: one tab per pane with the
/// active one full size (the TUI's view, and the default), or the
/// auto-tiling grid ([`grid_dims`]). Zoom works the same in both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "lowercase")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum Layout {
    #[default]
    Tabs,
    Grid,
}

/// A pane's connection state (driven by the PTY bridge and agent creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum PaneStatus {
    Loading {
        step: String,
    },
    Connected,
    Exited {
        code: Option<i32>,
    },
    Error {
        msg: String,
    },
    /// A stop the app asked for (Stop, Kill, Remove, Recreate, `/stop`,
    /// `/kill`) is under way: its session's end is not an error, and the
    /// stop sets what comes next ([`crate::stopped::requested_stop`]).
    Stopping,
    /// The pane's sandbox is not running (stopped, failed, or gone): the
    /// pane shows what happened and offers Start, not Reconnect
    /// ([`crate::stopped`]). `failed`: it ended in an error; `reason`: why,
    /// in the runtime's words (none for a plain stop); `startable`: it once
    /// ran and can be started again (its `deploy.json` is there and every
    /// mount in it exists, [`crate::stopped::startable`]) — Start is offered
    /// only then.
    Stopped {
        code: Option<i32>,
        failed: bool,
        reason: Option<String>,
        startable: bool,
    },
}

/// One agent pane.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct Pane {
    /// Monotonic, never reused; also the pane's terminal (`pty_*`) id.
    pub id: u32,
    pub sandbox: String,
    pub agent: Option<String>,
    pub display_name: Option<String>,
    pub model: Option<String>,
    /// Host project path, when the sandbox mounts one.
    pub project: Option<String>,
    /// The app's project it is of: `""` for none, `None` when `project` tells.
    pub project_id: Option<String>,
    /// The folders beside `project` it works in, when it has several.
    pub folders: Vec<String>,
    /// The project clone's branch (`nanosb/<id>` by default).
    pub branch: Option<String>,
    /// The sandbox works directly in `project` (no clone, no branch):
    /// nothing to review, sync, apply or discard, and nothing to tear down.
    pub folder: bool,
    pub mode: PaneMode,
    pub status: PaneStatus,
    /// A creating pane's start-up steps (null otherwise); kept when the
    /// create fails, so the failing step stays marked.
    pub startup: Option<crate::startup::StartupProgress>,
    /// While a stop or restart the app asked for runs (`Stopping`, or the
    /// `Restarting` step): its steps, moved by what the app reads
    /// ([`crate::stopping`]); null otherwise.
    pub stopping: Option<crate::startup::StartupProgress>,
    /// A restart's steps while a stop of it runs: back if the stop is refused.
    #[serde(skip)]
    #[ts(skip)]
    pub stopping_before: Option<crate::startup::StartupProgress>,
    /// Its agent continues its last conversation on every open, so the UI
    /// offers *New conversation* / *Start new conversation*: the pane
    /// command is that agent's own and the agent has a continue flag
    /// ([`crate::resume::can_continue`]). Set for the WebView only
    /// ([`crate::commands::workspace::Workspace::ui_snapshot`]).
    pub resumable: bool,
}

/// Fields for a new pane; the store assigns the id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewPane {
    pub sandbox: String,
    pub agent: Option<String>,
    pub display_name: Option<String>,
    pub model: Option<String>,
    pub project: Option<String>,
    /// See [`Pane::project_id`].
    pub project_id: Option<String>,
    /// See [`Pane::folders`].
    pub folders: Vec<String>,
    pub branch: Option<String>,
    /// See [`Pane::folder`].
    pub folder: bool,
    pub mode: PaneMode,
}

/// What the frontend renders. Panes keep their creation order; `hidden`
/// panes and, while one is zoomed, every other pane are not shown. In
/// [`Layout::Tabs`] only the active tab (the focused pane when visible, else
/// the first visible) is placed.
/// `rows` × `cols` is the grid for the placed panes ([`grid_dims`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct WorkspaceSnapshot {
    pub panes: Vec<Pane>,
    pub focused: Option<u32>,
    pub zoomed: Option<u32>,
    pub hidden: Vec<u32>,
    pub rows: u32,
    pub cols: u32,
    pub layout: Layout,
}

#[cfg(test)]
impl WorkspaceSnapshot {
    pub fn rows_cols(&self) -> (u32, u32) {
        (self.rows, self.cols)
    }
}

/// Grid (rows, cols) for `visible` panes — the TUI's auto-tiling:
/// 1, 1×2, 2×2 (3 = two on top, one full-width below), 2×2, 2×3, 2×3, then
/// `cols = ⌈√n⌉`, `rows = ⌈n / cols⌉`. Panes fill row by row; a short last
/// row stretches across the full width.
pub fn grid_dims(visible: usize) -> (usize, usize) {
    match visible {
        0 => (0, 0),
        1 => (1, 1),
        2 => (1, 2),
        3 | 4 => (2, 2),
        5 | 6 => (2, 3),
        n => {
            let cols = ceil_sqrt(n);
            (n.div_ceil(cols), cols)
        }
    }
}

/// Smallest `c` with `c * c >= n` (integer, so no float rounding).
fn ceil_sqrt(n: usize) -> usize {
    let mut c = 0;
    while c * c < n {
        c += 1;
    }
    c
}

/// Panes and layout. `focused` and `zoomed` index `panes`.
#[derive(Debug, Default)]
pub struct Store {
    pub panes: Vec<Pane>,
    pub focused: usize,
    pub zoomed: Option<usize>,
    pub hidden: BTreeSet<u32>,
    /// Hide order, newest last (`/open` with no target shows the newest).
    hidden_order: Vec<u32>,
    last_id: u32,
    pub layout: Layout,
}

fn unknown(id: u32) -> ApiError {
    ApiError::new(ApiErrorCode::NotFound, format!("no pane {id}"))
}

impl Store {
    /// Rebuild a store from saved panes (ids kept, never reused: new ids
    /// continue after the highest). `focused`/`zoomed` that name no pane fall
    /// back to the first pane / no zoom; unknown `hidden` ids are dropped.
    pub fn restore(
        panes: Vec<Pane>,
        focused: Option<u32>,
        zoomed: Option<u32>,
        hidden: &[u32],
        layout: Layout,
    ) -> Self {
        let index = |id: u32| panes.iter().position(|p| p.id == id);
        let focused_idx = focused.and_then(index).unwrap_or(0);
        let zoomed_idx = zoomed.and_then(index);
        let hidden_order: Vec<u32> = hidden
            .iter()
            .copied()
            .filter(|id| index(*id).is_some())
            .collect();
        Store {
            last_id: panes.iter().map(|p| p.id).max().unwrap_or(0),
            hidden: hidden_order.iter().copied().collect(),
            hidden_order,
            focused: focused_idx,
            zoomed: zoomed_idx,
            panes,
            layout,
        }
    }

    /// Hidden pane ids, oldest hidden first (what `/open` with no target pops
    /// from the end of).
    pub fn hidden_in_order(&self) -> &[u32] {
        &self.hidden_order
    }

    /// Add a pane at the end and focus it. Returns its id.
    pub fn add(&mut self, new: NewPane) -> u32 {
        self.last_id += 1;
        let id = self.last_id;
        self.panes.push(Pane {
            id,
            sandbox: new.sandbox,
            agent: new.agent,
            display_name: new.display_name,
            model: new.model,
            project: new.project,
            project_id: new.project_id,
            folders: new.folders,
            branch: new.branch,
            folder: new.folder,
            mode: new.mode,
            status: PaneStatus::Loading {
                step: ATTACH_STEP.into(),
            },
            startup: None,
            stopping: None,
            stopping_before: None,
            resumable: false,
        });
        self.focused = self.panes.len() - 1;
        id
    }

    pub fn index_of(&self, id: u32) -> Option<usize> {
        self.panes.iter().position(|p| p.id == id)
    }

    pub fn get(&self, id: u32) -> Option<&Pane> {
        self.panes.iter().find(|p| p.id == id)
    }

    pub fn get_mut(&mut self, id: u32) -> Option<&mut Pane> {
        self.panes.iter_mut().find(|p| p.id == id)
    }

    /// The pane already showing `sandbox`, if any.
    pub fn find_sandbox(&self, sandbox: &str) -> Option<u32> {
        self.panes
            .iter()
            .find(|p| p.sandbox == sandbox)
            .map(|p| p.id)
    }

    fn is_visible(&self, idx: usize) -> bool {
        self.panes
            .get(idx)
            .is_some_and(|p| !self.hidden.contains(&p.id))
    }

    /// Shown (non-hidden) panes in order, ignoring zoom.
    pub fn visible(&self) -> Vec<&Pane> {
        self.panes
            .iter()
            .filter(|p| !self.hidden.contains(&p.id))
            .collect()
    }

    /// The focused pane, or `None` when there is no visible pane.
    pub fn focused_id(&self) -> Option<u32> {
        if self.is_visible(self.focused) {
            Some(self.panes[self.focused].id)
        } else {
            None
        }
    }

    /// The tab the strip highlights (the TUI's `render_tabs_and_panel`): the
    /// focused pane when visible, else the first visible; `None` when no
    /// pane is visible. The snapshot places the same pane; the tests ask here.
    #[cfg(test)]
    pub fn active_tab(&self) -> Option<u32> {
        self.focused_id()
            .or_else(|| self.visible().first().map(|p| p.id))
    }

    pub fn set_layout(&mut self, layout: Layout) {
        self.layout = layout;
    }

    /// Focus `id`. A hidden pane is shown first.
    pub fn focus(&mut self, id: u32) -> Result<(), ApiError> {
        let idx = self.index_of(id).ok_or_else(|| unknown(id))?;
        self.unhide(id);
        self.focused = idx;
        if self.zoomed.is_some() {
            self.zoomed = Some(idx);
        }
        Ok(())
    }

    /// The next visible index after `from`, wrapping; `None` if none visible.
    fn next_visible(&self, from: usize, forward: bool) -> Option<usize> {
        let n = self.panes.len();
        (1..=n)
            .map(|step| {
                if forward {
                    (from + step) % n
                } else {
                    (from + n - step % n) % n
                }
            })
            .find(|&i| self.is_visible(i))
    }

    pub fn focus_next(&mut self) {
        if let Some(i) = self.next_visible(self.focused, true) {
            self.focused = i;
        }
    }

    pub fn focus_prev(&mut self) {
        if let Some(i) = self.next_visible(self.focused, false) {
            self.focused = i;
        }
    }

    /// Toggle zoom on `id` (focusing it). Returns whether it is now zoomed.
    pub fn zoom(&mut self, id: u32) -> Result<bool, ApiError> {
        let idx = self.index_of(id).ok_or_else(|| unknown(id))?;
        if self.zoomed == Some(idx) {
            self.zoomed = None;
            return Ok(false);
        }
        self.unhide(id);
        self.focused = idx;
        self.zoomed = Some(idx);
        Ok(true)
    }

    /// Hide `id` (its sandbox and terminal keep running). Focus moves to the
    /// next visible pane; a zoom on it ends.
    pub fn hide(&mut self, id: u32) -> Result<(), ApiError> {
        let idx = self.index_of(id).ok_or_else(|| unknown(id))?;
        if self.hidden.insert(id) {
            self.hidden_order.push(id);
        }
        if self.zoomed == Some(idx) {
            self.zoomed = None;
        }
        if self.focused == idx {
            if let Some(next) = self.next_visible(idx, true) {
                self.focused = next;
            }
        }
        Ok(())
    }

    /// Show `id`, or the most recently hidden pane when `None`, and focus it.
    pub fn show(&mut self, id: Option<u32>) -> Result<u32, ApiError> {
        let id = match id {
            Some(id) => id,
            None => *self
                .hidden_order
                .last()
                .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, "no hidden pane"))?,
        };
        self.focus(id)?;
        Ok(id)
    }

    fn unhide(&mut self, id: u32) {
        self.hidden.remove(&id);
        self.hidden_order.retain(|h| *h != id);
    }

    /// Remove `id` for good; `focused`/`zoomed` keep pointing at the same
    /// panes (or the nearest visible one when the focused pane goes).
    pub fn remove(&mut self, id: u32) -> Option<Pane> {
        let idx = self.index_of(id)?;
        let pane = self.panes.remove(idx);
        self.unhide(id);
        self.zoomed = match self.zoomed {
            Some(z) if z == idx => None,
            Some(z) if z > idx => Some(z - 1),
            other => other,
        };
        if self.focused > idx || (self.focused == idx && self.focused >= self.panes.len()) {
            self.focused = self.focused.saturating_sub(1);
        }
        if !self.panes.is_empty() && !self.is_visible(self.focused) {
            if let Some(next) = self.next_visible(self.focused, true) {
                self.focused = next;
            }
        }
        if self.panes.is_empty() {
            self.focused = 0;
        }
        Some(pane)
    }

    /// Resolve a `/kill`-style target like the TUI: `None` = focused pane; a
    /// number = 0-based pane index; else display name, then agent name
    /// (case-insensitive), then sandbox name.
    pub fn resolve_target(&self, target: Option<&str>) -> Option<u32> {
        let Some(t) = target else {
            return self.focused_id();
        };
        if let Ok(i) = t.parse::<usize>() {
            return self.panes.get(i).map(|p| p.id);
        }
        let lower = t.to_lowercase();
        let eq = |v: &Option<String>| v.as_deref().is_some_and(|v| v.to_lowercase() == lower);
        self.panes
            .iter()
            .find(|p| eq(&p.display_name))
            .or_else(|| self.panes.iter().find(|p| eq(&p.agent)))
            .or_else(|| self.panes.iter().find(|p| p.sandbox == t))
            .map(|p| p.id)
    }

    pub fn snapshot(&self) -> WorkspaceSnapshot {
        let zoomed = self.zoomed.and_then(|z| self.panes.get(z)).map(|p| p.id);
        let visible = self.visible().len();
        let shown = if zoomed.is_some() {
            1
        } else if self.layout == Layout::Tabs {
            visible.min(1)
        } else {
            visible
        };
        let (rows, cols) = grid_dims(shown);
        WorkspaceSnapshot {
            // Stop steps only while a stop or restart runs.
            panes: self
                .panes
                .iter()
                .map(|p| Pane {
                    stopping: if in_transition(&p.status) {
                        p.stopping.clone()
                    } else {
                        None
                    },
                    ..p.clone()
                })
                .collect(),
            focused: self.focused_id(),
            zoomed,
            hidden: self.hidden.iter().copied().collect(),
            rows: rows as u32,
            cols: cols as u32,
            layout: self.layout,
        }
    }
}

/// Whether `status` is a stop or restart under way (its [`Pane::stopping`] applies).
pub fn in_transition(status: &PaneStatus) -> bool {
    matches!(status, PaneStatus::Stopping) || crate::restart::is_restarting(status)
}

#[cfg(test)]
#[path = "store_tests.rs"]
mod tests;
