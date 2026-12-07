//! The one background watcher: polls the protocol `list` and emits only the
//! changes (`app://sandboxes`), and samples metrics for the visible rows
//! (`app://metrics`).
//!
//! The frontend reports which view is visible and whether the window is
//! focused ([`Watchers::set_visibility`]); the poll interval follows
//! ([`poll_interval`]). While the runtime is unavailable the watcher idles; it
//! resumes by itself once [`RuntimeMonitor`] reports a compatible helper again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Condvar, Mutex, MutexGuard};
use std::time::Duration;

use nanosb_protocol::{SandboxInfo, SandboxState};
use tauri::{AppHandle, Emitter, Manager};

use crate::dto::{
    label_keys, MetricsEvent, SandboxRow, SandboxRowState, SandboxesPatch, METRICS_EVENT,
    SANDBOXES_EVENT,
};
use crate::runtime_mgr::RuntimeMonitor;

/// Poll period while the window is focused and the Sandboxes view is showing.
pub const FAST_INTERVAL: Duration = Duration::from_millis(1000);
/// Poll period otherwise (keeps the status-bar count and rows fresh).
pub const SLOW_INTERVAL: Duration = Duration::from_millis(5000);

/// How often to poll given what the user is looking at.
pub fn poll_interval(sandboxes_visible: bool, window_focused: bool) -> Duration {
    if sandboxes_visible && window_focused {
        FAST_INTERVAL
    } else {
        SLOW_INTERVAL
    }
}

/// Map a protocol [`SandboxInfo`] to a table row. Fields the protocol does not
/// carry stay `None`/empty; agent/model/project/branch come from
/// [`label_keys`] labels only.
pub fn row_from_info(info: &SandboxInfo) -> SandboxRow {
    let label = |k: &str| info.labels.get(k).filter(|v| !v.is_empty()).cloned();
    SandboxRow {
        name: info.name.clone(),
        image: info.image.clone(),
        agent: label(label_keys::AGENT),
        model: label(label_keys::MODEL),
        state: match info.state {
            SandboxState::Starting => SandboxRowState::Starting,
            SandboxState::Running => SandboxRowState::Running,
            SandboxState::Stopped => SandboxRowState::Stopped,
            SandboxState::Error => SandboxRowState::Error,
        },
        exit_code: info.exit_code,
        ports: Vec::new(),
        project: label(label_keys::PROJECT),
        branch: label(label_keys::BRANCH),
        started_at_ms: info.started_at.as_deref().and_then(parse_started_at_ms),
        labels: info
            .labels
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<BTreeMap<_, _>>(),
    }
}

/// `started_at` is an RFC 3339 timestamp (`chrono::Utc::now().to_rfc3339()` in
/// the supervisor); anything else (e.g. `"now"`) is unknown.
fn parse_started_at_ms(s: &str) -> Option<u64> {
    let ts = chrono::DateTime::parse_from_rfc3339(s)
        .ok()?
        .timestamp_millis();
    u64::try_from(ts).ok()
}

/// Rows sorted by name (the order the UI and [`diff`] rely on).
pub fn rows_from_infos(infos: &[SandboxInfo]) -> Vec<SandboxRow> {
    let mut rows: Vec<SandboxRow> = infos.iter().map(row_from_info).collect();
    rows.sort_by(|a, b| a.name.cmp(&b.name));
    rows
}

/// What changed from `prev` to `next`, keyed by sandbox name: new or modified
/// rows (state, exit code, labels, …) are upserted; names gone from `next` are
/// removed. Identical lists give an empty patch.
pub fn diff(prev: &[SandboxRow], next: &[SandboxRow]) -> SandboxesPatch {
    let before: BTreeMap<&str, &SandboxRow> = prev.iter().map(|r| (r.name.as_str(), r)).collect();
    let after: BTreeSet<&str> = next.iter().map(|r| r.name.as_str()).collect();
    SandboxesPatch {
        upserted: next
            .iter()
            .filter(|r| before.get(r.name.as_str()) != Some(r))
            .cloned()
            .collect(),
        removed: before
            .keys()
            .filter(|n| !after.contains(**n))
            .map(|n| (*n).to_string())
            .collect(),
    }
}

#[derive(Default)]
struct State {
    sandboxes_visible: bool,
    focused: bool,
    /// Last list the frontend knows about (baseline for [`diff`]).
    prev: Vec<SandboxRow>,
    /// Names whose metrics the visible rows want.
    metrics: Vec<String>,
    /// Poll now instead of waiting out the interval.
    poke: bool,
}

/// Shared watcher state (Tauri-managed). One instance, one thread.
#[derive(Default)]
pub struct Watchers {
    state: Mutex<State>,
    wake: Condvar,
}

impl Watchers {
    fn lock(&self) -> MutexGuard<'_, State> {
        // State is plain data; recover from a poisoned lock.
        self.state.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The frontend's report of what is on screen. Polls immediately so a
    /// newly visible view is fresh.
    pub fn set_visibility(&self, sandboxes_visible: bool, focused: bool) {
        let mut s = self.lock();
        s.sandboxes_visible = sandboxes_visible;
        s.focused = focused;
        s.poke = true;
        self.wake.notify_all();
    }

    /// The current interval (what the thread will wait next).
    pub fn interval(&self) -> Duration {
        let s = self.lock();
        poll_interval(s.sandboxes_visible, s.focused)
    }

    /// Replace the metrics subscription set; names dropped stop being sampled.
    pub fn set_metrics(&self, names: Vec<String>) {
        let mut s = self.lock();
        let mut seen = BTreeSet::new();
        s.metrics = names
            .into_iter()
            .filter(|n| seen.insert(n.clone()))
            .collect();
        s.poke = true;
        self.wake.notify_all();
    }

    /// The names currently subscribed.
    pub fn metrics_names(&self) -> Vec<String> {
        self.lock().metrics.clone()
    }

    /// Record `rows` as what the frontend has now (after `sandboxes_list`).
    pub fn set_baseline(&self, rows: Vec<SandboxRow>) {
        self.lock().prev = rows;
    }

    /// Ask for a poll as soon as possible (after an action).
    pub fn nudge(&self) {
        self.lock().poke = true;
        self.wake.notify_all();
    }

    /// Diff `next` against the baseline, adopt it, return the patch.
    pub fn advance(&self, next: Vec<SandboxRow>) -> SandboxesPatch {
        let mut s = self.lock();
        let patch = diff(&s.prev, &next);
        s.prev = next;
        patch
    }

    /// Block until the next poll is due (interval elapsed or poked).
    fn wait_next(&self) {
        let mut s = self.lock();
        let interval = poll_interval(s.sandboxes_visible, s.focused);
        if !s.poke {
            let (g, _) = self
                .wake
                .wait_timeout_while(s, interval, |st| !st.poke)
                .unwrap_or_else(|p| p.into_inner());
            s = g;
        }
        s.poke = false;
    }

    /// Spawn the watcher thread for the app's lifetime.
    pub fn spawn(app: AppHandle) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("sandboxes-watcher".into())
            .spawn(move || {
                let watchers = app.state::<Watchers>();
                loop {
                    watchers.wait_next();
                    poll_once(&app, &watchers);
                }
            })
            .map(|_| ())
    }
}

/// One poll: list → diff → emit, then sample subscribed metrics. Idles (does
/// nothing) while the runtime is unavailable or incompatible.
fn poll_once(app: &AppHandle, watchers: &Watchers) {
    let Some(status) = app.state::<RuntimeMonitor>().status() else {
        return;
    };
    let Ok(client) = nanosb_client::SandboxClient::connect(&status.helper_socket) else {
        return;
    };
    // A failed list leaves the baseline alone; the next tick retries.
    if let Ok(infos) = client.list(true) {
        let patch = watchers.advance(rows_from_infos(&infos));
        if !patch.is_empty() {
            if let Err(e) = app.emit(SANDBOXES_EVENT, &patch) {
                eprintln!("nanosb-desktop: failed to emit {SANDBOXES_EVENT}: {e}");
            }
        }
    }
    if !status.capabilities.iter().any(|c| c == "metrics") {
        return;
    }
    for name in watchers.metrics_names() {
        // The sandbox may have stopped since the list; skip it quietly.
        if let Ok(m) = client.sandbox(name.clone()).metrics() {
            let event = MetricsEvent {
                name,
                cpu_pct: m.cpu_percent,
                mem_bytes: m.memory_used_bytes,
                disk_bytes: m.disk_used_bytes,
            };
            if let Err(e) = app.emit(METRICS_EVENT, &event) {
                eprintln!("nanosb-desktop: failed to emit {METRICS_EVENT}: {e}");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;
    use crate::runtime_mgr::RuntimeCfg;

    fn info(name: &str, state: SandboxState) -> SandboxInfo {
        SandboxInfo {
            name: name.into(),
            state,
            image: "node:22".into(),
            pid: None,
            exit_code: None,
            started_at: None,
            config_hash: None,
            detached: false,
            ephemeral: false,
            labels: HashMap::new(),
        }
    }

    fn rows(items: &[(&str, SandboxState)]) -> Vec<SandboxRow> {
        let infos: Vec<_> = items.iter().map(|(n, s)| info(n, *s)).collect();
        rows_from_infos(&infos)
    }

    #[test]
    fn diff_emits_only_changes() {
        let a = rows(&[("a", SandboxState::Running), ("b", SandboxState::Running)]);
        assert!(diff(&a, &a.clone()).is_empty(), "same list twice is empty");

        let flipped = rows(&[("a", SandboxState::Running), ("b", SandboxState::Stopped)]);
        let p = diff(&a, &flipped);
        assert_eq!(p.upserted.len(), 1);
        assert_eq!(p.upserted[0].name, "b");
        assert_eq!(p.upserted[0].state, SandboxRowState::Stopped);
        assert!(p.removed.is_empty());

        let gone = rows(&[("a", SandboxState::Running)]);
        let p = diff(&a, &gone);
        assert!(p.upserted.is_empty());
        assert_eq!(p.removed, vec!["b".to_string()]);

        let added = rows(&[
            ("a", SandboxState::Running),
            ("b", SandboxState::Running),
            ("c", SandboxState::Starting),
        ]);
        let p = diff(&a, &added);
        assert_eq!(p.upserted.len(), 1);
        assert_eq!(p.upserted[0].name, "c");
    }

    #[test]
    fn interval_depends_on_visibility() {
        assert_eq!(poll_interval(true, true), Duration::from_millis(1000));
        assert_eq!(poll_interval(true, false), Duration::from_millis(5000));
        assert_eq!(poll_interval(false, true), Duration::from_millis(5000));
        assert_eq!(poll_interval(false, false), Duration::from_millis(5000));
    }

    #[test]
    fn visibility_changes_the_interval_and_pokes() {
        let w = Watchers::default();
        assert_eq!(w.interval(), SLOW_INTERVAL);
        w.set_visibility(true, true);
        assert_eq!(w.interval(), FAST_INTERVAL);
        // A poke makes the next wait return immediately.
        let start = std::time::Instant::now();
        w.wait_next();
        assert!(start.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn metrics_subscription_replaces_and_dedups() {
        let w = Watchers::default();
        w.set_metrics(vec!["a".into(), "b".into(), "a".into()]);
        assert_eq!(w.metrics_names(), vec!["a".to_string(), "b".to_string()]);
        w.set_metrics(vec!["c".into()]);
        assert_eq!(w.metrics_names(), vec!["c".to_string()]);
        w.set_metrics(Vec::new());
        assert!(w.metrics_names().is_empty());
    }

    #[test]
    fn advance_adopts_the_new_baseline() {
        let w = Watchers::default();
        let a = rows(&[("a", SandboxState::Running)]);
        assert_eq!(w.advance(a.clone()).upserted.len(), 1);
        assert!(w.advance(a).is_empty());
        assert_eq!(w.advance(Vec::new()).removed, vec!["a".to_string()]);
    }

    #[test]
    fn row_maps_labels_and_started_at() {
        let mut i = info("claude-a3f9c1", SandboxState::Running);
        i.labels.insert(label_keys::AGENT.into(), "claude".into());
        i.labels.insert(label_keys::MODEL.into(), "opus-4".into());
        i.labels.insert(label_keys::BRANCH.into(), String::new());
        i.labels.insert("team".into(), "sdk".into());
        i.started_at = Some("2026-12-07T10:00:00+00:00".into());
        let r = row_from_info(&i);
        assert_eq!(r.agent.as_deref(), Some("claude"));
        assert_eq!(r.model.as_deref(), Some("opus-4"));
        assert_eq!(r.branch, None, "empty label is absent");
        assert_eq!(r.project, None);
        assert_eq!(r.started_at_ms, Some(1_796_637_600_000));
        assert_eq!(r.labels.get("team").map(String::as_str), Some("sdk"));
        assert!(r.ports.is_empty());

        i.started_at = Some("now".into());
        assert_eq!(row_from_info(&i).started_at_ms, None);
    }

    #[test]
    fn unavailable_runtime_has_no_status_to_poll() {
        let dir = tempfile::tempdir().unwrap();
        let monitor = RuntimeMonitor::new(RuntimeCfg {
            helper_socket: dir.path().join("none.sock"),
            nanosb_home: dir.path().to_path_buf(),
            runtime_bin_env: None,
            path_env: None,
            bundled: None,
            probe_timeout: Duration::from_millis(50),
            spawn_wait: Duration::from_millis(50),
        });
        assert!(monitor.status().is_none(), "never refreshed");
        assert!(monitor.refresh(|_| {}).is_err());
        assert!(monitor.status().is_none(), "refresh failed");
    }
}
