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
    s.set_layout(Layout::Grid);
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
    s.set_layout(Layout::Grid);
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
        s.layout,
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
    let r = Store::restore(
        s.panes.clone(),
        Some(99),
        Some(98),
        &[97, ids[1]],
        Layout::Tabs,
    );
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

#[test]
fn layout_defaults_to_tabs() {
    let (s, _) = store_with(3);
    assert_eq!(s.layout, Layout::Tabs);
    let snap = s.snapshot();
    assert_eq!(snap.layout, Layout::Tabs);
    // Tabs show one pane at a time: the grid is 1×1.
    assert_eq!(snap.rows_cols(), (1, 1));
    assert_eq!(Store::default().snapshot().rows_cols(), (0, 0));
    assert_eq!(serde_json::to_value(Layout::Tabs).unwrap(), "tabs");
    assert_eq!(serde_json::to_value(Layout::Grid).unwrap(), "grid");
}

#[test]
fn layout_set_switches_between_tabs_and_grid() {
    let (mut s, ids) = store_with(3);
    s.set_layout(Layout::Grid);
    assert_eq!(s.snapshot().layout, Layout::Grid);
    assert_eq!(s.snapshot().rows_cols(), (2, 2));
    s.set_layout(Layout::Tabs);
    assert_eq!(s.snapshot().rows_cols(), (1, 1));
    // Zoom works the same in both; the layout survives a restore.
    s.zoom(ids[1]).unwrap();
    let r = Store::restore(
        s.panes.clone(),
        s.focused_id(),
        s.snapshot().zoomed,
        s.hidden_in_order(),
        Layout::Grid,
    );
    assert_eq!(r.snapshot().layout, Layout::Grid);
    assert_eq!(r.snapshot().zoomed, Some(ids[1]));
}

/// The TUI's `render_tabs_and_panel`: the active tab is the focused panel
/// when visible, else the first visible; hidden panels have no tab.
#[test]
fn active_tab_follows_focus_and_skips_hidden() {
    let (mut s, ids) = store_with(4);
    assert_eq!(s.active_tab(), Some(ids[3]), "a new pane is the active tab");
    s.focus(ids[1]).unwrap();
    assert_eq!(s.active_tab(), Some(ids[1]));
    // Hiding the active tab activates its neighbour (TUI order).
    s.hide(ids[1]).unwrap();
    assert_eq!(s.active_tab(), Some(ids[2]));
    s.focus_next();
    assert_eq!(s.active_tab(), Some(ids[3]));
    s.focus_next();
    assert_eq!(
        s.active_tab(),
        Some(ids[0]),
        "wraps, skipping the hidden tab"
    );
    // Killing the active tab activates the next one.
    s.focus(ids[2]).unwrap();
    s.remove(ids[2]);
    assert_eq!(s.active_tab(), Some(ids[3]));
    // A restored focus on a hidden pane falls back to the first visible.
    let r = Store::restore(s.panes.clone(), Some(ids[3]), None, &[ids[3]], Layout::Tabs);
    assert_eq!(r.active_tab(), Some(ids[0]));
    let none = Store::restore(
        s.panes.clone(),
        None,
        None,
        &[ids[0], ids[1], ids[3]],
        Layout::Tabs,
    );
    assert_eq!(none.active_tab(), None, "no visible pane, no tab");
}
