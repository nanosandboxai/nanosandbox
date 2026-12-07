//! Workspace layout state: the panes, which one is focused, zoomed or hidden,
//! and the auto-tiling grid. Pure (no IPC, no protocol) — the same rules as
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

/// A pane's connection state (driven by the PTY bridge and agent creation).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum PaneStatus {
    Loading { step: String },
    Connected,
    Exited { code: Option<i32> },
    Error { msg: String },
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
    /// The project clone's branch (`nanosb/<id>` by default).
    pub branch: Option<String>,
    pub mode: PaneMode,
    pub status: PaneStatus,
}

/// Fields for a new pane; the store assigns the id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct NewPane {
    pub sandbox: String,
    pub agent: Option<String>,
    pub display_name: Option<String>,
    pub model: Option<String>,
    pub project: Option<String>,
    pub branch: Option<String>,
    pub mode: PaneMode,
}

/// What the frontend renders. Panes keep their creation order; `hidden`
/// panes and, while one is zoomed, every other pane are not shown. `rows` ×
/// `cols` is the grid for the shown panes ([`grid_dims`]).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct WorkspaceSnapshot {
    pub panes: Vec<Pane>,
    pub focused: Option<u32>,
    pub zoomed: Option<u32>,
    pub hidden: Vec<u32>,
    pub rows: u32,
    pub cols: u32,
}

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
            branch: new.branch,
            mode: new.mode,
            status: PaneStatus::Loading {
                step: ATTACH_STEP.into(),
            },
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

    /// Focus the `n`th (0-based) visible pane (⌘1–9).
    pub fn focus_nth_visible(&mut self, n: usize) -> Option<u32> {
        let id = self.visible().get(n).map(|p| p.id)?;
        self.focus(id).ok()?;
        Some(id)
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
        let shown = if zoomed.is_some() {
            1
        } else {
            self.visible().len()
        };
        let (rows, cols) = grid_dims(shown);
        WorkspaceSnapshot {
            panes: self.panes.clone(),
            focused: self.focused_id(),
            zoomed,
            hidden: self.hidden.iter().copied().collect(),
            rows: rows as u32,
            cols: cols as u32,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pane(sandbox: &str) -> NewPane {
        NewPane {
            sandbox: sandbox.into(),
            agent: Some("claude".into()),
            ..NewPane::default()
        }
    }

    fn store_with(n: usize) -> (Store, Vec<u32>) {
        let mut s = Store::default();
        let ids = (0..n).map(|i| s.add(pane(&format!("sb-{i}")))).collect();
        (s, ids)
    }

    /// `grid_dimensions` from `src/tui/grid.rs` as it was before the TUI
    /// switched to tabs (f56fa0a^, the TUI's grid layout), verbatim.
    fn tui_grid_dimensions(panel_count: usize) -> (usize, usize) {
        match panel_count {
            0 => (0, 0),
            1 => (1, 1),
            2 => (1, 2),
            3 => (2, 2), // 2 top, 1 bottom full-width
            4 => (2, 2),
            5 => (2, 3), // 3 top, 2 bottom
            6 => (2, 3),
            n => {
                let cols = (n as f64).sqrt().ceil() as usize;
                let rows = n.div_ceil(cols);
                (rows, cols)
            }
        }
    }

    #[test]
    fn grid_matches_tui_for_1_to_12() {
        for n in 1..=12 {
            assert_eq!(grid_dims(n), tui_grid_dimensions(n), "{n} panes");
        }
        // The TUI's own test table.
        let expected = [
            (1, (1, 1)),
            (2, (1, 2)),
            (3, (2, 2)),
            (4, (2, 2)),
            (5, (2, 3)),
            (6, (2, 3)),
            (7, (3, 3)),
            (9, (3, 3)),
            (10, (3, 4)),
            (12, (3, 4)),
        ];
        for (n, dims) in expected {
            assert_eq!(grid_dims(n), dims, "{n} panes");
        }
        assert_eq!(grid_dims(0), (0, 0));
    }

    #[test]
    fn ids_are_monotonic_and_never_reused() {
        let (mut s, ids) = store_with(3);
        assert_eq!(ids, vec![1, 2, 3]);
        s.remove(3);
        assert_eq!(s.add(pane("again")), 4);
    }

    #[test]
    fn hide_then_show_restores_order() {
        let (mut s, ids) = store_with(4);
        s.hide(ids[1]).unwrap();
        s.hide(ids[2]).unwrap();
        let visible: Vec<u32> = s.visible().iter().map(|p| p.id).collect();
        assert_eq!(visible, vec![ids[0], ids[3]]);
        assert_eq!(s.snapshot().rows_cols(), (1, 2));
        // `/open` with no target shows the most recently hidden pane first.
        assert_eq!(s.show(None).unwrap(), ids[2]);
        assert_eq!(s.show(Some(ids[1])).unwrap(), ids[1]);
        let visible: Vec<u32> = s.visible().iter().map(|p| p.id).collect();
        assert_eq!(visible, ids, "original order restored");
        assert!(s.hidden.is_empty());
        assert_eq!(s.focused_id(), Some(ids[1]), "showing a pane focuses it");
        assert!(s.show(None).is_err(), "nothing hidden");
    }

    #[test]
    fn zoom_toggles() {
        let (mut s, ids) = store_with(3);
        assert!(s.zoom(ids[1]).unwrap());
        assert_eq!(s.zoomed, Some(1));
        assert_eq!(s.focused_id(), Some(ids[1]));
        assert_eq!(s.snapshot().zoomed, Some(ids[1]));
        assert_eq!(s.snapshot().rows_cols(), (1, 1));
        assert!(!s.zoom(ids[1]).unwrap(), "same pane again unzooms");
        assert_eq!(s.zoomed, None);
        assert_eq!(s.snapshot().rows_cols(), (2, 2));
        // Zooming another pane moves the zoom; hiding the zoomed pane drops it.
        s.zoom(ids[0]).unwrap();
        assert!(s.zoom(ids[2]).unwrap());
        assert_eq!(s.zoomed, Some(2));
        s.hide(ids[2]).unwrap();
        assert_eq!(s.zoomed, None);
        // Removing a pane before the zoomed one keeps the zoom on the same pane.
        s.zoom(ids[1]).unwrap();
        s.remove(ids[0]);
        assert_eq!(s.snapshot().zoomed, Some(ids[1]));
    }

    #[test]
    fn focus_skips_hidden() {
        let (mut s, ids) = store_with(4);
        s.focus(ids[1]).unwrap();
        s.hide(ids[1]).unwrap();
        assert_eq!(
            s.focused_id(),
            Some(ids[2]),
            "hiding moves focus to the next visible"
        );
        s.hide(ids[2]).unwrap();
        assert_eq!(s.focused_id(), Some(ids[3]));
        s.focus_next();
        assert_eq!(s.focused_id(), Some(ids[0]), "wraps, skipping hidden");
        s.focus_prev();
        assert_eq!(s.focused_id(), Some(ids[3]));
        // ⌘2 = second *visible* pane.
        assert_eq!(s.focus_nth_visible(1), Some(ids[3]));
        assert_eq!(s.focus_nth_visible(5), None);
        s.hide(ids[0]).unwrap();
        s.hide(ids[3]).unwrap();
        assert_eq!(s.focused_id(), None, "nothing visible");
        // Removing the focused pane focuses a visible neighbour.
        s.show(Some(ids[0])).unwrap();
        s.show(Some(ids[3])).unwrap();
        s.focus(ids[3]).unwrap();
        s.remove(ids[3]);
        assert_eq!(s.focused_id(), Some(ids[0]));
    }

    #[test]
    fn focusing_a_hidden_pane_shows_it() {
        let (mut s, ids) = store_with(2);
        s.hide(ids[0]).unwrap();
        s.focus(ids[0]).unwrap();
        assert!(s.hidden.is_empty());
        assert_eq!(s.focused_id(), Some(ids[0]));
    }

    #[test]
    fn unknown_ids_are_errors() {
        let (mut s, _) = store_with(1);
        assert!(s.focus(99).is_err());
        assert!(s.zoom(99).is_err());
        assert!(s.hide(99).is_err());
        assert!(s.show(Some(99)).is_err());
        assert!(s.remove(99).is_none());
    }

    #[test]
    fn resolve_target_matches_tui_rules() {
        let mut s = Store::default();
        let a = s.add(NewPane {
            sandbox: "nanosb-claude-1".into(),
            agent: Some("claude".into()),
            display_name: Some("Reviewer".into()),
            ..NewPane::default()
        });
        let b = s.add(NewPane {
            sandbox: "nanosb-codex-1".into(),
            agent: Some("codex".into()),
            ..NewPane::default()
        });
        s.focus(b).unwrap();
        assert_eq!(s.resolve_target(None), Some(b), "None = focused");
        assert_eq!(s.resolve_target(Some("0")), Some(a), "0-indexed");
        assert_eq!(s.resolve_target(Some("7")), None);
        assert_eq!(
            s.resolve_target(Some("reviewer")),
            Some(a),
            "display name, any case"
        );
        assert_eq!(s.resolve_target(Some("CODEX")), Some(b), "agent name");
        assert_eq!(
            s.resolve_target(Some("nanosb-claude-1")),
            Some(a),
            "sandbox name"
        );
        assert_eq!(s.resolve_target(Some("nope")), None);
    }

    #[test]
    fn restore_keeps_ids_layout_and_hide_order() {
        let (mut s, ids) = store_with(4);
        s.hide(ids[2]).unwrap();
        s.hide(ids[0]).unwrap();
        s.zoom(ids[3]).unwrap();
        let r = Store::restore(
            s.panes.clone(),
            s.focused_id(),
            s.snapshot().zoomed,
            s.hidden_in_order(),
        );
        assert_eq!(r.snapshot(), s.snapshot());
        assert_eq!(r.hidden_in_order(), &[ids[2], ids[0]]);
        let mut r = r;
        assert_eq!(r.add(pane("new")), 5, "ids continue after the highest");
        assert_eq!(r.show(None).unwrap(), ids[0], "newest hidden shows first");
    }

    #[test]
    fn restore_ignores_ids_that_no_longer_exist() {
        let (s, ids) = store_with(2);
        let r = Store::restore(s.panes.clone(), Some(99), Some(98), &[97, ids[1]]);
        assert_eq!(r.focused_id(), Some(ids[0]));
        assert_eq!(r.snapshot().zoomed, None);
        assert_eq!(r.hidden_in_order(), &[ids[1]]);
    }

    #[test]
    fn find_sandbox_reuses_the_existing_pane() {
        let (s, ids) = store_with(2);
        assert_eq!(s.find_sandbox("sb-1"), Some(ids[1]));
        assert_eq!(s.find_sandbox("sb-9"), None);
    }
}
