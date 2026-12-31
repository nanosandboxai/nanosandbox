//! The one background watcher: polls the protocol `list` and emits only the
//! changes (`app://sandboxes`), and samples metrics for the visible rows
//! (`app://metrics`).
//!
//! The frontend reports which view is visible and whether the window is
//! focused ([`Watchers::set_visibility`]); the poll interval follows
//! ([`poll_interval`]), and is short while an action the app asked for is
//! under way ([`BUSY_INTERVAL`]). What the frontend gets is the runtime's
//! list with those actions laid over it ([`crate::activity`]): an action
//! publishes its row at once ([`Watchers::publish`]), without a list. While the runtime is unavailable the watcher idles; it
//! resumes by itself once [`RuntimeMonitor`] reports a compatible helper again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

use nanosb_protocol::{SandboxInfo, SandboxState};
use tauri::{AppHandle, Emitter, Manager};

use crate::activity::{Activities, Activity};
use crate::dto::{
    label_keys, MetricsEvent, SandboxRow, SandboxRowState, SandboxesPatch, METRICS_EVENT,
    SANDBOXES_EVENT,
};
use crate::error::ApiError;
use crate::runtime_mgr::RuntimeMonitor;

/// Per-call timeout on the metrics path: a hung sandbox costs at most this.
pub const METRICS_CALL_TIMEOUT: Duration = Duration::from_millis(1000);

/// Poll period while the window is focused and the Sandboxes view is showing.
pub const FAST_INTERVAL: Duration = Duration::from_millis(1000);
/// Poll period otherwise (keeps the status-bar count and rows fresh).
pub const SLOW_INTERVAL: Duration = Duration::from_millis(5000);

/// Poll period while an action is under way (its end shows soon).
pub const BUSY_INTERVAL: Duration = Duration::from_millis(300);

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
            // Absent from an older helper: never paused, as it reports.
            SandboxState::Running if info.held => SandboxRowState::Held,
            SandboxState::Running if info.snapshotting => SandboxRowState::Snapshotting,
            SandboxState::Running if info.paused => SandboxRowState::Paused,
            SandboxState::Running => SandboxRowState::Running,
            SandboxState::Stopped => SandboxRowState::Stopped,
            SandboxState::Error => SandboxRowState::Error,
        },
        overdue: false,
        saving_bytes: None,
        ends_with_run: None,
        exit_code: info.exit_code,
        ports: Vec::new(),
        project: label(label_keys::PROJECT),
        project_id: info.labels.get(label_keys::PROJECT_ID).cloned(),
        folders: label(label_keys::FOLDERS)
            .and_then(|f| serde_json::from_str(&f).ok())
            .unwrap_or_default(),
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
pub(crate) fn parse_started_at_ms(s: &str) -> Option<u64> {
    let ts = chrono::DateTime::parse_from_rfc3339(s)
        .ok()?
        .timestamp_millis();
    u64::try_from(ts).ok()
}

/// The stops of `rows`' current runs asked for before this launch, and how
/// long ago ([`crate::stopped::asked_to_stop`]).
fn asked_before(root: &std::path::Path, rows: &[SandboxRow]) -> Vec<(String, u64, Duration)> {
    rows.iter()
        .filter(|r| !matches!(r.state, SandboxRowState::Stopped | SandboxRowState::Error))
        .filter_map(|r| {
            let run = r.started_at_ms?;
            let (asked, age) =
                crate::stopped::asked_to_stop(&nanosb_protocol::dir_of(root, &r.name))?;
            (parse_started_at_ms(&asked) == Some(run)).then(|| (r.name.clone(), run, age))
        })
        .collect()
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
        revision: 0,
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

/// When a list was asked for ([`Watchers::begin_list`]): lists answer in any
/// order, and one is worth nothing once a later one has been taken.
#[derive(Debug, Clone, Copy)]
pub struct ListStart {
    /// Its place among the lists asked for.
    order: u64,
    /// [`Activities::generation`] then.
    generation: u64,
}

#[derive(Default)]
struct State {
    sandboxes_visible: bool,
    focused: bool,
    /// The runtime's last list, without the app's own actions.
    listed: Vec<SandboxRow>,
    /// What the app is doing to its sandboxes.
    activities: Activities,
    /// Lists asked for so far, and the newest one taken ([`ListStart`]).
    lists: u64,
    taken: u64,
    /// The rows the frontend has (baseline for [`diff`]).
    prev: Vec<SandboxRow>,
    /// Goes up with every list and patch handed to the frontend.
    revision: u64,
    /// The stops asked for before this launch were looked for.
    seeded: bool,
    /// Names whose metrics the visible rows want.
    metrics: Vec<String>,
    /// List now instead of waiting out the interval.
    poke: bool,
    /// Sample metrics now instead of waiting out the interval.
    metrics_poke: bool,
    /// Round-robin position into `metrics` for the next tick.
    metrics_cursor: usize,
}

/// The save of `name`'s work under way that moves on (`save-progress.json`).
fn save_of(name: &str) -> Option<u64> {
    let sup = nanosb_host::supervisor::client::SupervisorClient::new(name);
    nanosb_host::supervisor::save_progress::moving(sup.sandbox_dir()).map(|p| p.moved_bytes)
}

/// `row` while it stops or restarts with a save of its work that moves on:
/// "Saving its work", never overdue (every client waits for it the same way).
fn with_save(mut row: SandboxRow, save: &dyn Fn(&str) -> Option<u64>) -> SandboxRow {
    if matches!(
        row.state,
        SandboxRowState::Stopping | SandboxRowState::Restarting
    ) {
        row.saving_bytes = save(&row.name);
        if row.saving_bytes.is_some() {
            row.overdue = false;
        }
    }
    row
}

/// `rows` with what ends with the run of each ([`SandboxRow::ends_with_run`]), by
/// `ends_of` its folder. That looks through all processes for a sandbox that has
/// something to say: once for a run, which `known` keeps.
fn with_ends(
    rows: &mut [SandboxRow],
    known: &mut BTreeMap<String, (Option<u64>, String)>,
    ends_of: &dyn Fn(&str) -> Option<String>,
) {
    known.retain(|name, _| rows.iter().any(|r| r.name == *name));
    for row in rows {
        if matches!(row.state, SandboxRowState::Stopped | SandboxRowState::Error) {
            known.remove(&row.name);
            continue;
        }
        let run = row.started_at_ms;
        let kept = known.get(&row.name).filter(|(of, _)| *of == run);
        row.ends_with_run = match kept {
            Some((_, ends)) => Some(ends.clone()),
            None => ends_of(&row.name),
        };
        if let Some(ends) = &row.ends_with_run {
            known.insert(row.name.clone(), (run, ends.clone()));
        }
    }
}

impl State {
    /// `listed` as the app shows it.
    fn shown(&self, now: Instant) -> Vec<SandboxRow> {
        self.listed
            .iter()
            .map(|r| with_save(self.activities.show(r, now), &save_of))
            .collect()
    }

    /// Whether a snapshot of a listed sandbox is being taken, whoever asked.
    fn shows_snapshot(&self) -> bool {
        self.listed.iter().any(|r| {
            matches!(
                r.state,
                SandboxRowState::Snapshotting | SandboxRowState::Held
            )
        })
    }

    fn interval(&self) -> Duration {
        let usual = poll_interval(self.sandboxes_visible, self.focused);
        if self.activities.awaited(Instant::now()) {
            usual.min(BUSY_INTERVAL)
        } else if self.activities.snapshotting() || self.shows_snapshot() {
            // It can take minutes; whether its VM is on hold shows soon, on
            // any page: a held pane takes no input.
            usual.min(FAST_INTERVAL)
        } else {
            usual
        }
    }

    /// Why `what` can't be asked of `name` now ([`Watchers::begin`]).
    fn check(
        &mut self,
        name: &str,
        what: Activity,
        alive: bool,
        run: Option<u64>,
        now: Instant,
    ) -> Result<(), ApiError> {
        self.activities.allow(name, what, alive, now)?;
        let Some(row) = self.listed.iter().find(|r| r.name == name) else {
            return Ok(());
        };
        let ended = matches!(row.state, SandboxRowState::Stopped | SandboxRowState::Error);
        // Not by a list the sandbox has left behind (stopped or started since).
        let current = ended != alive && (run.is_none() || ended || row.started_at_ms == run);
        match crate::activity::blocked(what, row).filter(|_| current) {
            Some(why) => Err(ApiError::new(
                crate::error::ApiErrorCode::Conflict,
                format!("{why}."),
            )),
            None => Ok(()),
        }
    }

    /// Adopt what `listed` shows now; the change for the frontend.
    fn step(&mut self) -> SandboxesPatch {
        let next = self.shown(Instant::now());
        let mut patch = diff(&self.prev, &next);
        self.prev = next;
        if !patch.is_empty() {
            self.revision += 1;
            patch.revision = self.revision;
        }
        patch
    }

    /// The runtime's list `rows`, asked for at `start`; ignored when a later
    /// one was taken already.
    fn adopt(&mut self, mut rows: Vec<SandboxRow>, start: ListStart, now: Instant) {
        if start.order < self.taken {
            return;
        }
        self.taken = start.order;
        let generation = start.generation;
        rows.retain(|r| !self.activities.gone(&r.name, generation));
        if !std::mem::replace(&mut self.seeded, true) {
            let root = nanosb_host::supervisor::sandboxes_root();
            for (name, run, age) in asked_before(&root, &rows) {
                self.activities.seed(&name, run, age, now);
            }
        }
        self.activities.settle(&rows, generation, now);
        self.listed = rows;
    }
}

/// What `sandboxes_list` answers: the rows, and the revision they are. The
/// answer and the patches take different ways to the frontend: it applies a
/// patch only over an older revision, and after a list the patches newer
/// than it.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, ts_rs::TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SandboxList {
    #[ts(type = "number")]
    pub revision: u64,
    pub rows: Vec<SandboxRow>,
}

/// Shared watcher state (Tauri-managed). One instance, one thread.
#[derive(Default)]
pub struct Watchers {
    state: Mutex<State>,
    wake: Condvar,
    /// Held from working out a patch to its emit, so patches reach the
    /// frontend in the order they were made.
    emitting: Mutex<()>,
    /// What [`with_ends`] found, by name and run.
    ends: Mutex<BTreeMap<String, (Option<u64>, String)>>,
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
        s.metrics_poke = true;
        self.wake.notify_all();
    }

    /// The current interval (what the thread will wait next).
    pub fn interval(&self) -> Duration {
        self.lock().interval()
    }

    /// Replace the metrics subscription set; names dropped stop being sampled.
    pub fn set_metrics(&self, names: Vec<String>) {
        let mut s = self.lock();
        let mut seen = BTreeSet::new();
        s.metrics = names
            .into_iter()
            .filter(|n| seen.insert(n.clone()))
            .collect();
        s.metrics_cursor = 0;
        s.metrics_poke = true;
        self.wake.notify_all();
    }

    /// The names currently subscribed.
    #[cfg(test)]
    pub fn metrics_names(&self) -> Vec<String> {
        self.lock().metrics.clone()
    }

    /// `rows` as they were listed, with what ends with each run.
    pub fn with_ends(&self, mut rows: Vec<SandboxRow>) -> Vec<SandboxRow> {
        // (Its own lock: this reads files, and the state is asked for all the time.)
        let mut known = self.ends.lock().unwrap_or_else(|p| p.into_inner());
        with_ends(&mut rows, &mut known, &|name| {
            nanosb_host::agent::ends_with_run(&nanosb_host::supervisor::sandbox_dir(name))
        });
        rows
    }

    /// The activities' generation, read before a list is asked for.
    pub fn generation(&self) -> u64 {
        self.lock().activities.generation()
    }

    /// Call before asking the runtime for a list, and hand it over with the
    /// answer.
    pub fn begin_list(&self) -> ListStart {
        let mut s = self.lock();
        s.lists += 1;
        ListStart {
            order: s.lists,
            generation: s.activities.generation(),
        }
    }

    /// `rows` were just listed (asked for at `start`) for the
    /// frontend (`sandboxes_list`): what it gets, now the patches' baseline.
    pub fn set_baseline(&self, rows: Vec<SandboxRow>, start: ListStart) -> SandboxList {
        let mut s = self.lock();
        let now = Instant::now();
        s.adopt(rows, start, now);
        s.prev = s.shown(now);
        s.revision += 1;
        SandboxList {
            revision: s.revision,
            rows: s.prev.clone(),
        }
    }

    /// `name` as the app shows it, from the last list.
    pub fn shown(&self, name: &str) -> Option<SandboxRow> {
        let s = self.lock();
        let row = s.listed.iter().find(|r| r.name == name)?;
        Some(with_save(s.activities.show(row, Instant::now()), &save_of))
    }

    /// [`Activities::begin`], refused also where the buttons are off in the
    /// state the last list gave ([`crate::activity::blocked`]); the caller
    /// then [`Watchers::publish`]es it.
    pub fn begin(
        &self,
        name: &str,
        what: Activity,
        alive: bool,
        run: Option<u64>,
    ) -> Result<u64, ApiError> {
        let mut s = self.lock();
        let now = Instant::now();
        s.check(name, what, alive, run, now)?;
        Ok(s.activities.follow(name, what, run, now))
    }

    /// [`Watchers::begin`]'s refusal, recording nothing.
    pub fn check(
        &self,
        name: &str,
        what: Activity,
        alive: bool,
        run: Option<u64>,
    ) -> Result<(), ApiError> {
        self.lock().check(name, what, alive, run, Instant::now())
    }

    /// [`Activities::allow`].
    pub fn allow(&self, name: &str, what: Activity, alive: bool) -> Result<(), ApiError> {
        self.lock()
            .activities
            .allow(name, what, alive, Instant::now())
    }

    /// [`Activities::stop_sent`].
    pub fn stop_sent(&self, name: &str) {
        self.lock().activities.stop_sent(name, Instant::now());
    }

    /// [`Activities::end`]; lists again at once.
    pub fn end(&self, name: &str, id: u64, took: bool) {
        self.lock().activities.end(name, id, took, Instant::now());
        self.nudge();
    }

    /// `name` was removed: its row goes with the next [`Watchers::publish`].
    pub fn removed(&self, name: &str) {
        let mut s = self.lock();
        s.activities.removed(name);
        s.listed.retain(|r| r.name != name);
        drop(s);
        self.nudge();
    }

    /// [`Activities::follow`].
    pub fn follow(&self, name: &str, what: Activity, run: Option<u64>) -> u64 {
        self.lock()
            .activities
            .follow(name, what, run, Instant::now())
    }

    /// [`Activities::removing`].
    pub fn removing(&self, name: &str) -> bool {
        self.lock().activities.removing(name)
    }

    /// [`Activities::stop_asked_since`].
    pub fn stop_asked_since(&self, name: &str, generation: u64) -> bool {
        self.lock().activities.stop_asked_since(name, generation)
    }

    /// `rows`, just listed, as the app shows them.
    pub fn overlay(&self, rows: &[SandboxRow]) -> Vec<SandboxRow> {
        let s = self.lock();
        let now = Instant::now();
        rows.iter().map(|r| s.activities.show(r, now)).collect()
    }

    /// Tell the frontend what changed without a new list (an action began
    /// or was refused).
    pub fn publish(&self, emit_patch: &dyn Fn(&SandboxesPatch)) {
        let _order = self.emitting.lock().unwrap_or_else(|p| p.into_inner());
        let patch = self.lock().step();
        if !patch.is_empty() {
            emit_patch(&patch);
        }
    }

    /// Ask for a poll as soon as possible (after an action).
    pub fn nudge(&self) {
        let mut s = self.lock();
        s.poke = true;
        s.metrics_poke = true;
        drop(s);
        self.wake.notify_all();
    }

    /// Adopt the runtime's list `next` (asked for at `start`); the
    /// change for the frontend.
    pub fn advance(&self, next: Vec<SandboxRow>, start: ListStart) -> SandboxesPatch {
        let mut s = self.lock();
        s.adopt(next, start, Instant::now());
        s.step()
    }

    /// Block until the next list poll is due (interval elapsed or poked).
    fn wait_next(&self) {
        let mut s = self.lock();
        let interval = s.interval();
        if !s.poke {
            let (g, _) = self
                .wake
                .wait_timeout_while(s, interval, |st| !st.poke)
                .unwrap_or_else(|p| p.into_inner());
            s = g;
        }
        s.poke = false;
    }

    /// Like [`Watchers::wait_next`] for the metrics worker.
    fn wait_next_metrics(&self) {
        let mut s = self.lock();
        let interval = poll_interval(s.sandboxes_visible, s.focused);
        if !s.metrics_poke {
            let (g, _) = self
                .wake
                .wait_timeout_while(s, interval, |st| !st.metrics_poke)
                .unwrap_or_else(|p| p.into_inner());
            s = g;
        }
        s.metrics_poke = false;
    }

    /// Whether `name` can be sampled: not one known to be paused, stopping
    /// or not running (its metrics may wait for its guest).
    fn sampled(&self, name: &str) -> bool {
        self.shown(name)
            .is_none_or(|r| r.state == SandboxRowState::Running)
    }

    /// The next names to sample, rotating from where the last tick stopped.
    fn metrics_batch(&self) -> Vec<String> {
        let s = self.lock();
        let n = s.metrics.len();
        (0..n)
            .map(|i| s.metrics[(s.metrics_cursor + i) % n].clone())
            .collect()
    }

    fn advance_metrics_cursor(&self, by: usize) {
        let mut s = self.lock();
        if !s.metrics.is_empty() {
            s.metrics_cursor = (s.metrics_cursor + by) % s.metrics.len();
        }
    }

    /// Spawn the list watcher and the metrics worker (one thread each, for the
    /// app's lifetime). The list thread never waits on metrics.
    pub fn spawn(app: AppHandle) -> std::io::Result<()> {
        let factory: Arc<dyn Fn() -> Option<Box<dyn Source>> + Send + Sync> = {
            let app = app.clone();
            Arc::new(move || ProtoSource::connect(&app))
        };
        let stop = Arc::new(AtomicBool::new(false));
        {
            let (app, factory, stop) = (app.clone(), factory.clone(), stop.clone());
            std::thread::Builder::new()
                .name("sandboxes-watcher".into())
                .spawn(move || {
                    let watchers = app.state::<Watchers>();
                    list_loop(&watchers, &*factory, &stop, &|p| {
                        emit(&app, SANDBOXES_EVENT, p)
                    });
                })?;
        }
        std::thread::Builder::new()
            .name("metrics-worker".into())
            .spawn(move || {
                let watchers = app.state::<Watchers>();
                metrics_loop(&watchers, &*factory, &stop, &|m| {
                    emit(&app, METRICS_EVENT, m)
                });
            })
            .map(|_| ())
    }
}

pub(crate) fn emit<T: serde::Serialize + Clone>(app: &AppHandle, event: &str, payload: &T) {
    if let Err(e) = app.emit(event, payload) {
        eprintln!("nanosb-desktop: failed to emit {event}: {e}");
    }
}

/// What the watcher threads read from the runtime (faked in tests).
pub trait Source {
    fn list(&self) -> Result<Vec<SandboxRow>, ApiError>;
    fn metrics_supported(&self) -> bool;
    fn metrics(&self, name: &str) -> Result<MetricsEvent, ApiError>;
}

/// Creates a [`Source`], or `None` while the runtime is unavailable.
type SourceFactory = dyn Fn() -> Option<Box<dyn Source>> + Send + Sync;

/// The real source: the helper socket via `nanosb-client`. Metrics use a
/// client with a short timeout so a hung sandbox cannot stall the worker.
struct ProtoSource {
    list: nanosb_client::SandboxClient,
    metrics: nanosb_client::SandboxClient,
    metrics_supported: bool,
}

impl ProtoSource {
    fn connect(app: &AppHandle) -> Option<Box<dyn Source>> {
        let status = app.state::<RuntimeMonitor>().status()?;
        let list = nanosb_client::SandboxClient::connect(&status.helper_socket).ok()?;
        Some(Box::new(Self {
            metrics: list.clone().with_timeout(METRICS_CALL_TIMEOUT),
            list,
            metrics_supported: status.capabilities.iter().any(|c| c == "metrics"),
        }))
    }
}

impl Source for ProtoSource {
    fn list(&self) -> Result<Vec<SandboxRow>, ApiError> {
        Ok(rows_from_infos(&self.list.list(true)?))
    }

    fn metrics_supported(&self) -> bool {
        self.metrics_supported
    }

    fn metrics(&self, name: &str) -> Result<MetricsEvent, ApiError> {
        let m = self.metrics.sandbox(name).metrics()?;
        Ok(metrics_event(name, m, || size_of(name)))
    }
}

/// What the meters show of a sample. `size` is asked for the sandbox's vCPUs
/// and memory when a supervisor from before 0.4.0 does not say them.
fn metrics_event(
    name: &str,
    mut m: nanosb_protocol::Metrics,
    size: impl FnOnce() -> (u32, u64),
) -> MetricsEvent {
    if m.cpus == 0 || m.memory_total_bytes == 0 {
        let (cpus, memory) = size();
        m.cpus = if m.cpus == 0 { cpus } else { m.cpus };
        if m.memory_total_bytes == 0 {
            m.memory_total_bytes = memory;
        }
    }
    MetricsEvent {
        name: name.to_string(),
        cpu_pct: m.cpu_share(),
        cpus: m.cpus,
        mem_bytes: m.guest_memory_used_bytes.unwrap_or(m.memory_used_bytes),
        host_mem_bytes: m.memory_used_bytes,
        mem_total_bytes: m.memory_total_bytes,
        disk_bytes: m.disk_used_bytes,
    }
}

/// The vCPUs and memory in bytes of sandbox `name` from its saved config.
fn size_of(name: &str) -> (u32, u64) {
    let dir = nanosb_client::sandbox_dir(name);
    let details = dir
        .parent()
        .and_then(|root| crate::commands::sandboxes::details(root, name).ok());
    details.map_or((0, 0), |d| {
        let memory = u64::from(d.memory_mb.unwrap_or(0)).saturating_mul(1024 * 1024);
        (d.cpus.unwrap_or(0), memory)
    })
}

/// List → diff → emit forever (until `stop`). Idles while the runtime is
/// unavailable; never touches metrics.
fn list_loop(
    watchers: &Watchers,
    factory: &SourceFactory,
    stop: &AtomicBool,
    emit_patch: &dyn Fn(&SandboxesPatch),
) {
    while !stop.load(Ordering::Relaxed) {
        watchers.wait_next();
        list_tick(watchers, factory, emit_patch);
    }
}

fn list_tick(watchers: &Watchers, factory: &SourceFactory, emit_patch: &dyn Fn(&SandboxesPatch)) {
    let Some(source) = factory() else {
        // No runtime: what is under way still turns overdue.
        watchers.publish(emit_patch);
        return;
    };
    let start = watchers.begin_list();
    // A failed list leaves the baseline alone; the next tick retries.
    let Ok(rows) = source.list() else {
        // An overdue stop still shows.
        watchers.publish(emit_patch);
        return;
    };
    let rows = watchers.with_ends(rows);
    let _order = watchers.emitting.lock().unwrap_or_else(|p| p.into_inner());
    let patch = watchers.advance(rows, start);
    if !patch.is_empty() {
        emit_patch(&patch);
    }
}

/// Sample metrics for the subscribed names, on its own thread.
fn metrics_loop(
    watchers: &Watchers,
    factory: &SourceFactory,
    stop: &AtomicBool,
    emit_metrics: &dyn Fn(&MetricsEvent),
) {
    while !stop.load(Ordering::Relaxed) {
        watchers.wait_next_metrics();
        metrics_tick(watchers, factory, emit_metrics);
    }
}

/// One metrics pass, round-robin from the saved cursor and time-boxed to the
/// poll interval: names not reached this tick go first on the next.
fn metrics_tick(
    watchers: &Watchers,
    factory: &SourceFactory,
    emit_metrics: &dyn Fn(&MetricsEvent),
) {
    let batch = watchers.metrics_batch();
    if batch.is_empty() {
        return;
    }
    let Some(source) = factory() else {
        return;
    };
    if !source.metrics_supported() {
        return;
    }
    let budget = watchers.interval();
    let started = Instant::now();
    let mut done = 0;
    for name in &batch {
        if started.elapsed() >= budget {
            break;
        }
        done += 1;
        if !watchers.sampled(name) {
            continue;
        }
        // The sandbox may have stopped since the list; skip it quietly.
        if let Ok(event) = source.metrics(name) {
            emit_metrics(&event);
        }
    }
    watchers.advance_metrics_cursor(done);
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
            paused: false,
            snapshotting: false,
            held: false,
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
    fn the_meters_show_the_share_of_the_vcpus_and_the_guests_memory() {
        let sample = nanosb_protocol::Metrics {
            cpu_percent: 110.0,
            cpus: 2,
            memory_used_bytes: 900,
            guest_memory_used_bytes: Some(400),
            memory_total_bytes: 2048,
            ..Default::default()
        };
        let e = metrics_event("a", sample.clone(), || panic!("all is said"));
        assert_eq!((e.cpu_pct, e.cpus), (55.0, 2));
        assert_eq!(
            (e.mem_bytes, e.host_mem_bytes, e.mem_total_bytes),
            (400, 900, 2048)
        );
        // The devices' work on top of two busy vCPUs.
        let busy = nanosb_protocol::Metrics {
            cpu_percent: 230.0,
            ..sample
        };
        assert_eq!(metrics_event("a", busy, || (0, 0)).cpu_pct, 100.0);
        // A supervisor from before these fields.
        let old = nanosb_protocol::Metrics {
            cpu_percent: 110.0,
            memory_used_bytes: 900,
            ..Default::default()
        };
        let e = metrics_event("a", old.clone(), || (4, 4096));
        assert_eq!((e.cpu_pct, e.cpus, e.mem_bytes), (27.5, 4, 900));
        assert_eq!(e.mem_total_bytes, 4096);
        // Nothing says how many vCPUs: never over 100.
        assert_eq!(metrics_event("a", old, || (0, 0)).cpu_pct, 100.0);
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
        assert_eq!(w.advance(a.clone(), w.begin_list()).upserted.len(), 1);
        assert!(w.advance(a, w.begin_list()).is_empty());
        assert_eq!(
            w.advance(Vec::new(), w.begin_list()).removed,
            vec!["a".to_string()]
        );
    }

    /// Relaunched during a stop: the run `desktop-stop-requested` names is
    /// taken up, aged by the file; another run, or a stopped one, is not.
    #[test]
    fn a_stop_asked_for_before_the_launch_is_found() {
        let root = tempfile::tempdir().unwrap();
        let started = "2026-12-19T10:00:00+00:00";
        let run = parse_started_at_ms(started);
        let mut listed = rows(&[
            ("asked", SandboxState::Running),
            ("later", SandboxState::Running),
            ("never", SandboxState::Running),
            ("over", SandboxState::Stopped),
        ]);
        for r in &mut listed {
            r.started_at_ms = run;
            std::fs::create_dir_all(root.path().join(&r.name)).unwrap();
        }
        for (name, asked) in [
            ("asked", started),
            ("later", "2026-12-19T09:00:00+00:00"),
            ("over", started),
        ] {
            let file = root
                .path()
                .join(name)
                .join(crate::stopped::STOP_REQUEST_FILE);
            std::fs::write(&file, asked).unwrap();
            let old = std::time::SystemTime::now() - Duration::from_secs(40);
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(old)
                .unwrap();
        }
        let found = asked_before(root.path(), &listed);
        assert_eq!(found.len(), 1, "{found:?}");
        assert_eq!((found[0].0.as_str(), Some(found[0].1)), ("asked", run));
        assert!((39..60).contains(&found[0].2.as_secs()), "{found:?}");
    }

    /// A stop whose save moves on says so and is never overdue; one without
    /// a save, or a running row, is left as it is.
    #[test]
    fn a_save_that_moves_on_is_shown_and_never_overdue() {
        let mut row = rows(&[("a", SandboxState::Running)]).remove(0);
        row.state = SandboxRowState::Stopping;
        row.overdue = true;
        let saving = with_save(row.clone(), &|_| Some(42));
        assert_eq!((saving.saving_bytes, saving.overdue), (Some(42), false));
        let stalled = with_save(row.clone(), &|_| None);
        assert_eq!((stalled.saving_bytes, stalled.overdue), (None, true));
        row.state = SandboxRowState::Running;
        assert_eq!(with_save(row.clone(), &|_| Some(1)).saving_bytes, None);
    }

    /// What ends with a run is looked for once in each run, and gone with it.
    #[test]
    fn what_ends_with_a_run_is_asked_once_for_it() {
        let asked = std::cell::Cell::new(0);
        let ends_of = |name: &str| {
            asked.set(asked.get() + 1);
            (name == "old").then(|| format!("the files of {name} {}", asked.get()))
        };
        let mut known = BTreeMap::new();
        let mut listed = |state: SandboxState, run: u64| {
            let mut rows = rows(&[("new", state), ("old", state)]);
            rows.iter_mut().for_each(|r| r.started_at_ms = Some(run));
            with_ends(&mut rows, &mut known, &ends_of);
            assert_eq!(rows[0].ends_with_run, None);
            rows.remove(1).ends_with_run
        };
        let first = listed(SandboxState::Running, 1);
        assert_eq!(first.as_deref(), Some("the files of old 2"));
        assert_eq!(listed(SandboxState::Running, 1), first);
        assert_eq!(listed(SandboxState::Stopped, 1), None);
        assert_ne!(listed(SandboxState::Running, 1), first, "asked again");
        let second = listed(SandboxState::Running, 2);
        assert!(second.is_some() && second != first);
    }

    /// With the runtime down there is no list, but a stop still turns
    /// overdue at the frontend, so Kill is offered.
    #[test]
    fn overdue_is_published_while_the_runtime_is_down() {
        let w = Watchers::default();
        w.set_baseline(rows(&[("a", SandboxState::Running)]), w.begin_list());
        let now = Instant::now();
        let Some(long_ago) = now.checked_sub(crate::activity::OVERDUE) else {
            return; // the host booted a moment ago
        };
        {
            let mut s = w.lock();
            let id = s.activities.follow("a", Activity::Stop, None, long_ago);
            s.activities.end("a", id, true, long_ago);
        }
        let seen = Mutex::new(Vec::new());
        list_tick(&w, &|| None, &|p| {
            seen.lock()
                .unwrap()
                .extend(p.upserted.iter().map(|r| (r.state, r.overdue)));
        });
        assert_eq!(*seen.lock().unwrap(), [(SandboxRowState::Stopping, true)]);
    }

    /// Two lists answered in the other order: the older one changes nothing,
    /// for the patches, for `sandboxes_list` and for what is under way.
    #[test]
    fn a_list_older_than_the_last_one_taken_is_ignored() {
        let w = Watchers::default();
        let running = rows(&[("a", SandboxState::Running)]);
        let stopped = rows(&[("a", SandboxState::Stopped)]);
        let old = w.begin_list();
        w.set_baseline(stopped.clone(), w.begin_list());
        assert!(w.advance(running.clone(), old).is_empty());
        assert_eq!(w.set_baseline(running.clone(), old).rows, stopped);
        assert_eq!(w.shown("a").unwrap().state, SandboxRowState::Stopped);
        assert_eq!(w.advance(running, w.begin_list()).upserted.len(), 1);
    }

    /// Lists and patches carry one rising revision.
    #[test]
    fn revisions_rise_with_every_list_and_patch() {
        let w = Watchers::default();
        let first = w.set_baseline(rows(&[("a", SandboxState::Running)]), w.begin_list());
        let p = w.advance(rows(&[("a", SandboxState::Stopped)]), w.begin_list());
        let second = w.set_baseline(rows(&[("a", SandboxState::Stopped)]), w.begin_list());
        assert!(first.revision < p.revision && p.revision < second.revision);
    }

    /// A paused VM reads `running` with `paused: true`; an older helper has
    /// no such field and its row stays running.
    #[test]
    fn paused_comes_from_the_additive_field() {
        let mut i = info("a", SandboxState::Running);
        assert_eq!(row_from_info(&i).state, SandboxRowState::Running);
        i.paused = true;
        assert_eq!(row_from_info(&i).state, SandboxRowState::Paused);
        i.snapshotting = true;
        assert_eq!(row_from_info(&i).state, SandboxRowState::Snapshotting);
        i.held = true;
        assert_eq!(row_from_info(&i).state, SandboxRowState::Held);
        i.state = SandboxState::Stopped;
        assert_eq!(row_from_info(&i).state, SandboxRowState::Stopped);
        let old: SandboxInfo =
            serde_json::from_str(r#"{"name":"a","state":"running","image":"i","labels":{}}"#)
                .unwrap();
        assert_eq!(row_from_info(&old).state, SandboxRowState::Running);
    }

    /// A snapshot nobody asked this app for (the CLI's) is followed as
    /// closely, on whatever page: a held sandbox takes no input.
    #[test]
    fn a_held_row_is_followed_closely_on_any_page() {
        let w = Watchers::default();
        w.set_visibility(false, true);
        let mut listed = rows(&[("a", SandboxState::Running)]);
        w.set_baseline(listed.clone(), w.begin_list());
        assert!(w.interval() > FAST_INTERVAL);
        listed[0].state = SandboxRowState::Held;
        w.set_baseline(listed, w.begin_list());
        assert_eq!(w.interval(), FAST_INTERVAL);
    }

    /// An action shows at once, without a list; lists come faster until its
    /// end shows; `sandboxes_list` answers with the same state.
    #[test]
    fn an_action_is_published_before_any_list() {
        let w = Watchers::default();
        let running = rows(&[("a", SandboxState::Running)]);
        w.set_baseline(running.clone(), w.begin_list());
        let seen = Mutex::new(Vec::new());
        let emit = |p: &SandboxesPatch| {
            seen.lock()
                .unwrap()
                .extend(p.upserted.iter().map(|r| r.state));
        };
        let id = w.begin("a", Activity::Stop, true, None).unwrap();
        w.publish(&emit);
        assert_eq!(*seen.lock().unwrap(), vec![SandboxRowState::Stopping]);
        assert!(!w.sampled("a"), "no metrics of a stopping sandbox");
        assert_eq!(w.lock().interval(), BUSY_INTERVAL);
        w.end("a", id, true);
        // The ack: still running, nothing new to tell.
        assert!(w.advance(running.clone(), w.begin_list()).is_empty());
        let again = w.set_baseline(running.clone(), w.begin_list());
        assert_eq!(again.rows[0].state, SandboxRowState::Stopping);
        let stopped = rows(&[("a", SandboxState::Stopped)]);
        let p = w.advance(stopped, w.begin_list());
        assert_eq!(p.upserted[0].state, SandboxRowState::Stopped);
        assert_eq!(w.lock().interval(), SLOW_INTERVAL);

        // Refused: the real state is back without a list.
        w.set_baseline(running, w.begin_list());
        let id = w.begin("a", Activity::Stop, true, None).unwrap();
        w.publish(&emit);
        w.end("a", id, false);
        w.publish(&emit);
        assert_eq!(seen.lock().unwrap().last(), Some(&SandboxRowState::Running));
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
            runtime_dir: None,
            probe_timeout: Duration::from_millis(50),
            spawn_wait: Duration::from_millis(50),
            version_of: |_| None,
            preflight: |_, _| crate::preflight::Report::default(),
            running_sandboxes: |_| 0,
            versions_in_use: |_| Some(Vec::new()),
            free_bytes: |_| None,
            machine_problems: Vec::new,
            host_checks: || ("macOS 15.2 · arm64".into(), Vec::new()),
            file_checks: |_| Vec::new(),
        });
        assert!(monitor.status().is_none(), "never refreshed");
        assert!(monitor.refresh(|_| {}).is_err());
        assert!(monitor.status().is_none(), "refresh failed");
    }

    /// Rows come from a shared cell; `metrics` sleeps `metrics_delay`.
    struct FakeSource {
        rows: Arc<Mutex<Vec<SandboxRow>>>,
        metrics_delay: Duration,
    }

    impl Source for FakeSource {
        fn list(&self) -> Result<Vec<SandboxRow>, ApiError> {
            Ok(self.rows.lock().unwrap().clone())
        }
        fn metrics_supported(&self) -> bool {
            true
        }
        fn metrics(&self, name: &str) -> Result<MetricsEvent, ApiError> {
            std::thread::sleep(self.metrics_delay);
            Ok(MetricsEvent {
                name: name.into(),
                cpu_pct: 1.0,
                cpus: 2,
                mem_bytes: 1,
                host_mem_bytes: 2,
                mem_total_bytes: 4,
                disk_bytes: 1,
            })
        }
    }

    #[test]
    fn list_not_blocked_by_slow_metrics() {
        let rows = Arc::new(Mutex::new(rows(&[("a", SandboxState::Running)])));
        let factory: Arc<SourceFactory> = {
            let rows = rows.clone();
            Arc::new(move || {
                Some(Box::new(FakeSource {
                    rows: rows.clone(),
                    // Longer than the 1 s fast list interval.
                    metrics_delay: Duration::from_millis(1500),
                }) as Box<dyn Source>)
            })
        };
        let watchers = Arc::new(Watchers::default());
        let stop = Arc::new(AtomicBool::new(false));
        let (ptx, prx) = std::sync::mpsc::channel::<SandboxesPatch>();
        let (mtx, mrx) = std::sync::mpsc::channel::<MetricsEvent>();

        let list = {
            let (w, f, s) = (watchers.clone(), factory.clone(), stop.clone());
            std::thread::spawn(move || {
                list_loop(&w, &*f, &s, &|p| {
                    let _ = ptx.send(p.clone());
                })
            })
        };
        let metrics = {
            let (w, f, s) = (watchers.clone(), factory.clone(), stop.clone());
            std::thread::spawn(move || {
                metrics_loop(&w, &*f, &s, &|m| {
                    let _ = mtx.send(m.clone());
                })
            })
        };

        watchers.set_metrics(vec!["a".into(), "b".into()]);
        watchers.set_visibility(true, true);
        let first = prx.recv_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(first.upserted.len(), 1);

        // Metrics are mid-call (1.5 s); a state flip must still show up fast.
        *rows.lock().unwrap() = self::rows(&[("a", SandboxState::Stopped)]);
        watchers.nudge();
        let second = prx.recv_timeout(Duration::from_millis(500)).unwrap();
        assert_eq!(second.upserted[0].state, SandboxRowState::Stopped);
        assert!(mrx.try_recv().is_err(), "metrics call is still in flight");

        stop.store(true, Ordering::Relaxed);
        watchers.nudge();
        list.join().unwrap();
        metrics.join().unwrap();
        // The time box (1 s interval) stops after the first slow call, so the
        // worker never walks the whole list of hung names in one tick.
        assert!(mrx.try_iter().count() <= 2);
    }

    #[test]
    fn metrics_batch_rotates_from_the_cursor() {
        let w = Watchers::default();
        w.set_metrics(vec!["a".into(), "b".into(), "c".into()]);
        assert_eq!(w.metrics_batch(), vec!["a", "b", "c"]);
        w.advance_metrics_cursor(1);
        assert_eq!(w.metrics_batch(), vec!["b", "c", "a"]);
        w.advance_metrics_cursor(2);
        assert_eq!(w.metrics_batch(), vec!["a", "b", "c"]);
        w.set_metrics(vec!["x".into()]);
        assert_eq!(w.metrics_batch(), vec!["x"]);
    }
}
