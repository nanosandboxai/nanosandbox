//! The desktop owns the runtime's lifecycle while it is open: it installs
//! the bundled runtime into its own version folder ([`bundled`]), starts the helper
//! ([`runtime_mgr::ensure_progress`]), replaces an older helper while no
//! sandbox runs, and supervises it — a health check every
//! [`HEALTH_INTERVAL`] (and on window focus), a restart with backoff
//! ([`backoff_delay`]) when it stops answering or exits, and
//! [`RuntimeState::NeedsAttention`] after [`ATTENTION_AFTER`] failed attempts.
//! Once the helper answering is the app's version (after an install: a
//! helper this app started after it, never one from before it), the other
//! version folders no running sandbox uses are removed ([`bundled::prune`]).
//! The app never stops a helper to free files: an install never touches
//! the files of a version in use, and a helper is only stopped to restart
//! it (an older helper, Restart runtime, Repair installation).
//!
//! The state goes to the WebView as `app://runtime-state`
//! ([`RUNTIME_STATE_EVENT`]); the helper's status as `app://runtime`
//! (`RuntimeUpdate`, unchanged). Commands made while the runtime starts or
//! restarts wait for it ([`RuntimeMonitor::wait_ready`], up to
//! [`CALL_WAIT`]) instead of failing at once.
//!
//! Until the first start of this launch is through, each check runs the
//! startup screen's five steps ([`crate::launch`]: check this computer,
//! install the runtime, check the runtime files, start the runtime, check
//! the data) and reports them as `app://startup` ([`Hooks::startup`]). A
//! failed step stops there (the later ones wait); the loop re-runs the
//! steps quietly with backoff (only a changed outcome is sent), and
//! [`RuntimeMonitor::retry_startup`] (Check again) re-runs them in the open.
//!
//! On quit ([`RuntimeMonitor::quit`], decision R1) the helper is stopped only
//! when this app started it, no sandbox runs and no other client is
//! connected; otherwise it keeps running for the CLI, TUI and SDKs.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use serde::Serialize;
use ts_rs::TS;

use crate::bundled::{self, Bundle, Outcome};
use crate::dto::RuntimeUpdate;
use crate::error::{ApiError, ApiErrorCode};
use crate::helper_stop::Stopper;
use crate::launch::{self, LaunchChecks, LaunchPhase, LaunchReason, LaunchStepStatus};
use crate::runtime_mgr::{self, Progress, RuntimeCfg, RuntimeSource, RuntimeStatus, Spawner};
use crate::{helper_diag, preflight};

/// Event name carrying a [`RuntimeState`] whenever it changes.
pub const RUNTIME_STATE_EVENT: &str = "app://runtime-state";

/// How often a running helper is pinged.
pub const HEALTH_INTERVAL: Duration = Duration::from_secs(5);
/// Failed attempts in a row before the state is `NeedsAttention`.
pub const ATTENTION_AFTER: u32 = 3;
/// How long a command waits for a starting / restarting runtime.
pub const CALL_WAIT: Duration = Duration::from_secs(10);
/// How long the first call (`app_bootstrap`) waits for the first start.
pub const BOOT_WAIT: Duration = Duration::from_secs(25);
/// How long quitting waits for a check, restart or repair in progress
/// before it leaves the helper alone.
pub const QUIT_WAIT: Duration = Duration::from_secs(2);
/// How long [`RuntimeMonitor::info`] reuses the other-clients count (an
/// `lsof` run, up to a second) unless asked for a fresh one.
pub const CLIENTS_CACHE: Duration = Duration::from_secs(5);

/// The runtime's lifecycle as the app sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum RuntimeState {
    /// The app is starting the helper (first start of this launch).
    Starting,
    /// The helper answers.
    Running,
    /// The helper stopped answering; the app is starting it again
    /// (`attempt` counts from 1).
    Restarting { attempt: u32 },
    /// The helper could not be started: `reason` is the one-line cause,
    /// `log_line` the last line the helper wrote. The app keeps retrying in
    /// the background; `runtime_restart` / `runtime_repair` act now.
    NeedsAttention {
        reason: String,
        log_line: Option<String>,
    },
}

impl RuntimeState {
    fn is_starting(&self) -> bool {
        matches!(self, Self::Starting | Self::Restarting { .. })
    }
}

/// What Settings → Runtime & storage shows about the runtime's lifecycle.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct RuntimeInfo {
    pub state: RuntimeState,
    /// This app started the helper that serves the socket now (so quitting
    /// may stop it, see [`RuntimeMonitor::quit`]).
    pub started_by_app: bool,
    /// Which executable the app started: `SpawnedBundled` / `SpawnedInstalled`
    /// (`None` when another front end started it).
    pub spawned: Option<RuntimeSource>,
    /// When the runtime last came back after a restart (ms since the epoch).
    #[ts(type = "number | null")]
    pub last_restart_ms: Option<u64>,
    /// `$NANOSB_HOME/logs/helper.log`.
    pub helper_log: String,
    /// This build carries a bundled runtime (Repair installation works).
    pub can_repair: bool,
    /// The app's runtime folder (`$NANOSB_HOME/desktop/runtime/<version>`,
    /// or `NANOSB_RUNTIME_DIR`); `None` in a dev build without a bundle.
    pub runtime_dir: Option<String>,
    /// `<runtime_dir>/bin/nanosb-runtime --version`, if it reports one.
    pub runtime_dir_version: Option<String>,
    /// Sandboxes running on this `$NANOSB_HOME` (a restart keeps them; their
    /// terminals and log views reconnect).
    pub running_sandboxes: u32,
    /// Connections to the helper from other processes (CLI, TUI, SDKs):
    /// `0` when nothing serves, `None` when that cannot be told (Linux, or
    /// `lsof` gave no answer). Up to [`CLIENTS_CACHE`] old unless asked
    /// for fresh.
    pub other_clients: Option<u32>,
}

/// What quitting did with the helper ([`RuntimeMonitor::quit`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QuitOutcome {
    /// The app's own, idle helper was stopped.
    Stopped,
    /// The helper keeps running, for this reason.
    Left(String),
    /// Stopping it failed.
    Failed(String),
}

/// The helper this app started: its pid (the socket's peer) and executable.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Owned {
    pid: i32,
    source: RuntimeSource,
}

/// The last other-clients count ([`RuntimeMonitor::info`]).
#[derive(Debug, Clone, Copy)]
struct ClientsSeen {
    at: Instant,
    /// The helper it was counted for.
    pid: i32,
    count: Option<usize>,
}

/// The delay before attempt `failed + 1` after `failed` failed attempts:
/// 1 s, 2 s, 5 s, 10 s, then every 30 s.
pub fn backoff_delay(failed: u32) -> Duration {
    Duration::from_secs(match failed {
        0 => 0,
        1 => 1,
        2 => 2,
        3 => 5,
        4 => 10,
        _ => 30,
    })
}

/// What the monitor tells the rest of the app (faked in tests).
pub trait Hooks: Sync {
    /// The helper's status changed (`app://runtime`).
    fn update(&self, update: &RuntimeUpdate);
    /// The state changed (`app://runtime-state`).
    fn state(&self, state: &RuntimeState);
    /// The helper answers again after a restart: re-run the watchers.
    fn restarted(&self);
    /// A line for the user (a notification).
    fn notice(&self, text: String);
    /// The startup screen's steps changed (`app://startup`).
    fn startup(&self, _checks: &LaunchChecks) {}
}

/// The process-level seams of a check.
pub struct Deps<'a> {
    pub spawner: &'a dyn Spawner,
    pub stopper: &'a dyn Stopper,
    pub hooks: &'a dyn Hooks,
}

struct Sup {
    state: RuntimeState,
    /// Failed attempts in a row.
    failed: u32,
    /// The helper answered at least once this launch.
    had_running: bool,
    /// Wake the loop now.
    poke: bool,
    /// Checks completed (a call waits for a fresh one).
    checks: u64,
    /// Install the bundled runtime into its version folder at the next check
    /// (at launch, and again after a failed install).
    install_due: bool,
    /// Remove the other version folders once nothing can use them.
    prune_due: bool,
    /// Notices already shown (each once per launch).
    shown: HashSet<String>,
    /// The helper this app started, if it still serves (pid checked on use).
    owned: Option<Owned>,
    /// The pid of the helper the current start spawned (from the spawner).
    spawned_pid: Option<i32>,
    /// When the runtime last came back after a restart (ms since the epoch).
    last_restart_ms: Option<u64>,
    /// The app is quitting: no more checks, restarts or repairs.
    quitting: bool,
    /// Check again: the next check re-runs the startup steps in the open.
    launch_retry: bool,
    /// The startup screen's reason (first launch / update) was worked out.
    reason_known: bool,
    /// The failed machine checks ([`RuntimeCfg::machine_problems`]), once read.
    machine: Option<Vec<preflight::Problem>>,
    /// The app's runtime is installed but an older helper still serves (a
    /// monitor that may not replace it, `--self-check`).
    pending: bool,
    /// An install happened: only a helper this app starts after it may
    /// prune the other versions (one found running predates it).
    prune_needs_fresh: bool,
}

/// Remembers the last helper status (broadcast once per change), the
/// [`RuntimeState`], and serializes this process's starts and restarts.
/// Spawns across processes are serialized by `helper.spawn.lock`.
pub struct RuntimeMonitor {
    cfg: RuntimeCfg,
    bundle: Option<Bundle>,
    last: Mutex<Option<RuntimeUpdate>>,
    sup: Mutex<Sup>,
    changed: Condvar,
    /// Held for a whole check / restart / repair.
    ops: Mutex<()>,
    /// The other-clients count, reused for [`CLIENTS_CACHE`].
    clients: Mutex<Option<ClientsSeen>>,
    /// The startup screen's steps ([`crate::launch`]).
    launch: Mutex<LaunchChecks>,
    /// Replace a running helper when it is older (decisions D3 at launch,
    /// R2 later; off for `--self-check`, which never stops a helper it did
    /// not start).
    replace_running: bool,
}

impl RuntimeMonitor {
    pub fn new(cfg: RuntimeCfg) -> Self {
        Self {
            cfg,
            bundle: None,
            last: Mutex::new(None),
            sup: Mutex::new(Sup {
                state: RuntimeState::Starting,
                failed: 0,
                had_running: false,
                poke: false,
                checks: 0,
                install_due: true,
                prune_due: true,
                shown: HashSet::new(),
                owned: None,
                spawned_pid: None,
                last_restart_ms: None,
                quitting: false,
                launch_retry: false,
                reason_known: false,
                machine: None,
                pending: false,
                prune_needs_fresh: false,
            }),
            changed: Condvar::new(),
            ops: Mutex::new(()),
            clients: Mutex::new(None),
            launch: Mutex::new(LaunchChecks::new(runtime_mgr::APP_VERSION, false)),
            replace_running: true,
        }
    }

    /// Whether a check may stop a running older helper to start the app's
    /// own (D3 / R2). `false` leaves every running helper alone
    /// (`--self-check`).
    pub fn with_replace_running(mut self, on: bool) -> Self {
        self.replace_running = on;
        self
    }

    /// The app's runtime is installed but an older helper still serves
    /// (it was not replaced: another monitor's rule, or sandboxes run).
    pub fn update_pending(&self) -> bool {
        self.sup().pending
    }

    /// The pid of the helper this app started, if it still serves.
    pub fn owned_pid(&self, stopper: &dyn Stopper) -> Option<i32> {
        let owned = self.sup().owned?;
        (stopper.serving_pid(&self.cfg.helper_socket) == Some(owned.pid)).then_some(owned.pid)
    }

    /// The runtime bundled with the app, if this build has one.
    pub fn bundle(&self) -> Option<&Bundle> {
        self.bundle.as_ref()
    }

    /// The runtime bundled with the app, installed into `cfg.runtime_dir`
    /// (give it only when that is the app's own version folder).
    pub fn with_bundle(mut self, bundle: Option<Bundle>) -> Self {
        self.bundle = bundle;
        let can_repair = self.bundle.is_some();
        self.launch
            .get_mut()
            .unwrap_or_else(|p| p.into_inner())
            .can_repair = can_repair;
        self
    }

    /// The startup screen's steps now (`startup_get`).
    pub fn startup(&self) -> LaunchChecks {
        self.launch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    /// Check again: after a failed startup step, re-run the steps now, in
    /// the open (a failed install is tried again too).
    pub fn retry_startup(&self) {
        {
            let mut sup = self.sup();
            if self.startup().phase == LaunchPhase::Failed {
                sup.launch_retry = true;
                sup.failed = 0;
                if self.bundle.is_some() {
                    sup.install_due = true;
                }
            }
            sup.poke = true;
        }
        self.changed.notify_all();
    }

    fn publish(&self, checks: &LaunchChecks, hooks: &dyn Hooks) {
        *self.launch.lock().unwrap_or_else(|p| p.into_inner()) = checks.clone();
        hooks.startup(checks);
    }

    pub fn cfg(&self) -> &RuntimeCfg {
        &self.cfg
    }

    fn sup(&self) -> MutexGuard<'_, Sup> {
        // Plain data: recover from poisoning.
        self.sup.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// The last known status, if the helper was reachable and compatible at
    /// the last check. `None` while it is unavailable (the watcher idles).
    pub fn status(&self) -> Option<RuntimeStatus> {
        let last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        last.as_ref()
            .and_then(|u| u.status.clone())
            .filter(|s| s.compatible)
    }

    /// The last check's error, if it failed.
    pub fn last_error(&self) -> Option<ApiError> {
        let last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        last.as_ref().and_then(|u| u.error.clone())
    }

    pub fn state(&self) -> RuntimeState {
        self.sup().state.clone()
    }

    /// [`runtime_mgr::ensure`] and call `emit` iff the outcome differs from
    /// the last one (no state machine; tests and one-off probes).
    pub fn refresh_with(
        &self,
        spawner: &dyn Spawner,
        emit: impl FnOnce(&RuntimeUpdate),
    ) -> Result<RuntimeStatus, ApiError> {
        let result = runtime_mgr::ensure_with(&self.cfg, spawner);
        self.record(&result, emit);
        result
    }

    /// [`RuntimeMonitor::refresh_with`] with the real spawner.
    pub fn refresh(&self, emit: impl FnOnce(&RuntimeUpdate)) -> Result<RuntimeStatus, ApiError> {
        self.refresh_with(&runtime_mgr::DetachedSpawner, emit)
    }

    fn record(&self, result: &Result<RuntimeStatus, ApiError>, emit: impl FnOnce(&RuntimeUpdate)) {
        let update = RuntimeUpdate::from(result);
        let mut last = self.last.lock().unwrap_or_else(|p| p.into_inner());
        if last.as_ref() != Some(&update) {
            emit(&update);
            *last = Some(update);
        }
    }

    fn set_state(&self, state: RuntimeState, hooks: &dyn Hooks) {
        let mut sup = self.sup();
        if sup.state == state {
            return;
        }
        sup.state = state.clone();
        drop(sup);
        self.changed.notify_all();
        hooks.state(&state);
    }

    fn notice_once(&self, text: String, hooks: &dyn Hooks) {
        if self.sup().shown.insert(text.clone()) {
            hooks.notice(text);
        }
    }

    /// Wake the loop for a check now (a call found the helper gone).
    pub fn poke(&self) {
        self.sup().poke = true;
        self.changed.notify_all();
    }

    /// A health ping now (window focus): only while it is running, so a
    /// restart's backoff is not cut short.
    pub fn ping(&self) {
        if self.sup().state == RuntimeState::Running {
            self.poke();
        }
    }

    /// Sleep `d`, or until poked.
    fn sleep(&self, d: Duration) {
        let mut sup = self.sup();
        if !sup.poke {
            sup = self
                .changed
                .wait_timeout_while(sup, d, |s| !s.poke)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        sup.poke = false;
    }

    /// Wait (up to `timeout`) while the runtime starts or restarts, then
    /// return its status; `None` when it is not running (or not compatible).
    pub fn wait_ready(&self, timeout: Duration) -> Option<RuntimeStatus> {
        let deadline = Instant::now() + timeout;
        let mut sup = self.sup();
        while sup.state.is_starting() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            sup = self
                .changed
                .wait_timeout(sup, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        drop(sup);
        self.status()
    }

    /// Ask for a check now and wait (up to `timeout`) for it to finish and
    /// for a start / restart it begins: the helper a call just failed to
    /// reach may be gone.
    pub fn recheck(&self, timeout: Duration) -> Option<RuntimeStatus> {
        let deadline = Instant::now() + timeout;
        let mut sup = self.sup();
        let seen = sup.checks;
        sup.poke = true;
        self.changed.notify_all();
        while sup.checks == seen || sup.state.is_starting() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                break;
            }
            sup = self
                .changed
                .wait_timeout(sup, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        }
        drop(sup);
        self.status()
    }

    /// The error a call gets when [`RuntimeMonitor::wait_ready`] gave up.
    pub fn unavailable(&self) -> ApiError {
        match self.state() {
            RuntimeState::Starting => {
                ApiError::runtime_unavailable("the runtime is starting — try again in a moment")
            }
            RuntimeState::Restarting { .. } => {
                ApiError::runtime_unavailable("the runtime is restarting — try again in a moment")
            }
            RuntimeState::NeedsAttention { reason, .. } => ApiError::runtime_unavailable(reason),
            RuntimeState::Running => self.last_error().unwrap_or_else(|| {
                ApiError::new(
                    ApiErrorCode::RuntimeIncompatible,
                    "the runtime speaks an unsupported protocol version",
                )
            }),
        }
    }

    /// Supervise until `stop` (or the app quits): check, sleep, repeat.
    pub fn run(&self, deps: &Deps<'_>, stop: &AtomicBool) {
        while !stop.load(Ordering::Relaxed) && !self.sup().quitting {
            let next = self.check(deps);
            self.sleep(next);
        }
    }

    /// One health check; returns the delay before the next one.
    ///
    /// Installs the bundled runtime if due, makes sure a helper answers
    /// (starting one if none listens), replaces an older helper with the
    /// app's newer one while no sandbox runs (decision R2), and moves the
    /// state: `Running`, or after a failure `Starting` / `Restarting` with
    /// [`backoff_delay`] and `NeedsAttention` after [`ATTENTION_AFTER`].
    pub fn check(&self, deps: &Deps<'_>) -> Duration {
        let _op = self.ops.lock().unwrap_or_else(|p| p.into_inner());
        if self.sup().quitting {
            return HEALTH_INTERVAL;
        }
        let phase = self.startup().phase;
        let result = if phase == LaunchPhase::Ready {
            if self.sup().install_due {
                self.install(false, deps.hooks);
            }
            self.start(deps)
        } else {
            self.ensure_reason();
            let quiet =
                phase == LaunchPhase::Failed && !std::mem::take(&mut self.sup().launch_retry);
            let run = LaunchRun {
                mon: self,
                hooks: deps.hooks,
                draft: RefCell::new(self.startup()),
                quiet,
            };
            let result = self.launch_steps(&run, deps);
            run.end();
            result
        };
        let next = self.settle(result, deps);
        self.sup().checks += 1;
        self.changed.notify_all();
        next
    }

    /// Stop the helper on this app's socket and start it again (sandboxes
    /// keep running). For "Restart runtime" and an outdated helper.
    pub fn restart(&self, deps: &Deps<'_>) -> Result<RuntimeStatus, ApiError> {
        let _op = self.ops.lock().unwrap_or_else(|p| p.into_inner());
        self.restart_locked(deps)
    }

    fn restart_locked(&self, deps: &Deps<'_>) -> Result<RuntimeStatus, ApiError> {
        if self.sup().quitting {
            return Err(ApiError::runtime_unavailable("the app is quitting"));
        }
        {
            let mut sup = self.sup();
            sup.failed = 0;
            sup.had_running = true;
        }
        self.set_state(RuntimeState::Restarting { attempt: 1 }, deps.hooks);
        // The version folder must be whole before its helper starts (a
        // complete one is left as is). Other versions' folders are never
        // touched, so running sandboxes are not disturbed.
        if self.bundle.is_some() {
            self.install(false, deps.hooks);
        }
        let result = match deps.stopper.stop(&self.cfg.helper_socket) {
            Ok(()) => self.start(deps),
            Err(error) => Err(runtime_mgr::StartFailure {
                error,
                retry: true,
                log_line: None,
            }),
        };
        let out = result.clone().map_err(|f| f.error.clone());
        self.settle(result, deps);
        self.sup().checks += 1;
        self.changed.notify_all();
        out
    }

    /// "Repair installation": copy the bundled runtime into its version
    /// folder again, then restart the helper.
    pub fn repair(&self, deps: &Deps<'_>) -> Result<RuntimeStatus, ApiError> {
        let _op = self.ops.lock().unwrap_or_else(|p| p.into_inner());
        if self.bundle.is_none() {
            return Err(ApiError::runtime_unavailable(
                "this build has no bundled runtime to repair from; reinstall Nanosandbox",
            ));
        }
        if let Some(e) = self.install(true, deps.hooks) {
            return Err(e);
        }
        self.restart_locked(deps)
    }

    /// The other clients of helper `pid`: the count from the last
    /// [`CLIENTS_CACHE`] unless `fresh` (a confirm about to ask), else a new
    /// [`Stopper::other_clients`] (`lsof`, up to a second).
    fn other_clients(&self, stopper: &dyn Stopper, pid: i32, fresh: bool) -> Option<usize> {
        let mut seen = self.clients.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(s) = *seen {
            if !fresh && s.pid == pid && s.at.elapsed() < CLIENTS_CACHE {
                return s.count;
            }
        }
        let count = stopper.other_clients(&self.cfg.helper_socket, pid);
        *seen = Some(ClientsSeen {
            at: Instant::now(),
            pid,
            count,
        });
        count
    }

    /// The lifecycle facts for Settings → Runtime & storage. `fresh`: count
    /// the other clients now (for a confirm); otherwise a count up to
    /// [`CLIENTS_CACHE`] old is reused, so refreshing Settings stays quick.
    pub fn info(&self, stopper: &dyn Stopper, fresh: bool) -> RuntimeInfo {
        let (state, owned, last_restart_ms) = {
            let sup = self.sup();
            (sup.state.clone(), sup.owned, sup.last_restart_ms)
        };
        let serving = stopper.serving_pid(&self.cfg.helper_socket);
        let owned = owned.filter(|o| serving == Some(o.pid));
        RuntimeInfo {
            state,
            started_by_app: owned.is_some(),
            spawned: owned.map(|o| o.source),
            last_restart_ms,
            helper_log: helper_diag::helper_log_path(&self.cfg.nanosb_home)
                .display()
                .to_string(),
            can_repair: self.bundle.is_some(),
            runtime_dir: self
                .cfg
                .runtime_dir
                .as_ref()
                .map(|d| d.display().to_string()),
            runtime_dir_version: self.cfg.runtime_dir.as_ref().and_then(|d| {
                let exe = d.join("bin").join(runtime_mgr::RUNTIME_EXE);
                exe.is_file().then(|| (self.cfg.version_of)(&exe)).flatten()
            }),
            running_sandboxes: u32::try_from((self.cfg.running_sandboxes)(&self.cfg.nanosb_home))
                .unwrap_or(u32::MAX),
            other_clients: match serving {
                // Nothing serves: nobody to disconnect.
                None => Some(0),
                Some(pid) => self
                    .other_clients(stopper, pid, fresh)
                    .map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            },
        }
    }

    /// The runtime files sandboxes need, where this app's runtime looks for
    /// them ([`preflight::runtime_files`]): checked at any time, whether the
    /// app started the helper or reuses one. Never stops the helper.
    pub fn files(&self) -> preflight::RuntimeFiles {
        let mut search = preflight::Search::real(
            self.cfg.path_env.as_deref(),
            self.cfg.runtime_dir.as_deref(),
        );
        // Windows: the runtime loads its files from its own folder.
        search.helper_dir = self
            .status()
            .and_then(|s| s.runtime_exe)
            .and_then(|exe| exe.parent().map(std::path::Path::to_path_buf))
            .filter(|d| !d.as_os_str().is_empty());
        let mut files =
            preflight::runtime_files(&self.cfg.nanosb_home, &search, self.bundle.is_some());
        // The program the host runs as each sandbox's supervisor.
        if let Some(p) = self
            .status()
            .map(|s| runtime_mgr::supervisor_exe(&s))
            .and_then(|exe| preflight::runtime_program_problem(&exe))
        {
            files.problems.insert(0, p);
        }
        // The machine checks (Windows), run once per app run.
        let cached = self.sup().machine.clone();
        let machine = match cached {
            Some(m) => m,
            None => {
                let m = (self.cfg.machine_problems)();
                self.sup().machine = Some(m.clone());
                m
            }
        };
        preflight::add_machine_problems(&mut files, &machine);
        // A mix of two sets in the app's version folder (a file replaced
        // by hand, a copy cut short by a crash).
        if let Some((_, dir)) = self.own_dir() {
            if let Some(reason) = bundled::set_problem(dir) {
                files.problems.insert(
                    0,
                    preflight::RuntimeFileProblem {
                        file: "runtime set".into(),
                        reason,
                        interactive_only: false,
                        warning: false,
                    },
                );
            }
        }
        files
    }

    /// The app is quitting (decision R1): stop the helper only if this app
    /// started it (the socket's peer is still the pid it started), no
    /// sandbox runs on this `$NANOSB_HOME` and no other client is connected
    /// ([`Stopper::other_clients`]; when that cannot be told, the helper is
    /// left running). Supervision ends either way. Waits at most
    /// [`QUIT_WAIT`] for a check or restart in progress, then leaves the
    /// helper alone.
    pub fn quit(&self, stopper: &dyn Stopper) -> QuitOutcome {
        {
            let mut sup = self.sup();
            if sup.quitting {
                return QuitOutcome::Left("already quit".into());
            }
            sup.quitting = true;
            sup.poke = true;
        }
        self.changed.notify_all();
        let deadline = Instant::now() + QUIT_WAIT;
        let _op = loop {
            match self.ops.try_lock() {
                Ok(g) => break g,
                Err(TryLockError::Poisoned(p)) => break p.into_inner(),
                Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(TryLockError::WouldBlock) => {
                    return QuitOutcome::Left("a start or restart is in progress".into());
                }
            }
        };
        let socket = &self.cfg.helper_socket;
        let Some(owned) = self.sup().owned else {
            return QuitOutcome::Left("this app did not start it".into());
        };
        let Some(pid) = stopper.serving_pid(socket) else {
            return QuitOutcome::Left("no helper answers on the socket".into());
        };
        if pid != owned.pid {
            return QuitOutcome::Left(format!("another helper (pid {pid}) serves the socket now"));
        }
        let running = (self.cfg.running_sandboxes)(&self.cfg.nanosb_home);
        if running > 0 {
            return QuitOutcome::Left(format!("{running} sandbox(es) running"));
        }
        match stopper.other_clients(socket, pid) {
            None => QuitOutcome::Left("cannot tell whether other clients use it".into()),
            Some(n) if n > 0 => QuitOutcome::Left(format!("{n} other client(s) connected")),
            Some(_) => match stopper.stop(socket) {
                Ok(()) => {
                    self.sup().owned = None;
                    QuitOutcome::Stopped
                }
                Err(e) => QuitOutcome::Failed(e.message),
            },
        }
    }

    /// The app's own version folder, when it has a bundle to fill it from.
    fn own_dir(&self) -> Option<(&Bundle, &std::path::Path)> {
        Some((self.bundle.as_ref()?, self.cfg.runtime_dir.as_deref()?))
    }

    /// Install (or with `repair`, copy again) the bundled runtime into its
    /// version folder. Returns the error of a failed install (also shown as
    /// a notice; tried again at the next check).
    fn install(&self, repair: bool, hooks: &dyn Hooks) -> Option<ApiError> {
        self.install_with(repair, hooks, &|_, _| {}).err()
    }

    /// [`RuntimeMonitor::install`] telling `progress` the bytes copied;
    /// `Ok(None)` without a version folder of its own to fill.
    fn install_with(
        &self,
        repair: bool,
        hooks: &dyn Hooks,
        progress: &dyn Fn(u64, u64),
    ) -> Result<Option<Outcome>, ApiError> {
        self.sup().install_due = false;
        let Some((bundle, dir)) = self.own_dir() else {
            return Ok(None);
        };
        let version = dir
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        match bundled::install(
            bundle,
            dir,
            &version,
            repair,
            &self.cfg.free_bytes,
            progress,
        ) {
            Ok(Outcome::Present) => Ok(Some(Outcome::Present)),
            Ok(Outcome::Installed) => {
                eprintln!(
                    "nanosb-desktop: installed the bundled runtime {version} into {}",
                    dir.display()
                );
                let mut sup = self.sup();
                sup.prune_due = true;
                sup.prune_needs_fresh = true;
                Ok(Some(Outcome::Installed))
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // Another app instance (or a self-check) installs right
                // now: try again at the next check, without a notice.
                self.sup().install_due = true;
                eprintln!("nanosb-desktop: {e}; trying again at the next check");
                Err(ApiError::runtime_unavailable(format!(
                    "could not install the bundled runtime: {e}"
                )))
            }
            Err(e) => {
                self.sup().install_due = true;
                self.notice_once(
                    format!(
                        "Could not install the runtime {version} into {}: {e}. It is tried again at the next start; Repair installation tries now.",
                        dir.display()
                    ),
                    hooks,
                );
                Err(ApiError::runtime_unavailable(format!(
                    "could not install the bundled runtime: {e}"
                )))
            }
        }
    }

    /// The runtime version this app runs: its version folder's name, else
    /// the app's version.
    fn runtime_version(&self) -> String {
        self.cfg
            .runtime_dir
            .as_deref()
            .filter(|_| self.bundle.is_some())
            .and_then(|d| d.file_name())
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| runtime_mgr::APP_VERSION.to_string())
    }

    /// Once per launch: why the startup screen is due — the app's version
    /// folder is not installed yet (a first launch, or an update when
    /// another version's folder exists) — and the sandboxes running now.
    fn ensure_reason(&self) {
        if std::mem::replace(&mut self.sup().reason_known, true) {
            return;
        }
        let version = self.runtime_version();
        let (reason, previous) = match self.own_dir() {
            Some((_, dir)) if !bundled::is_complete(dir) => {
                let previous =
                    nanosb_host::installations::desktop_runtime_versions(&self.cfg.nanosb_home)
                        .into_iter()
                        .find(|v| *v != version);
                let reason = if previous.is_some() {
                    LaunchReason::Update
                } else {
                    LaunchReason::FirstLaunch
                };
                (reason, previous)
            }
            _ => (LaunchReason::Launch, None),
        };
        let running = (self.cfg.running_sandboxes)(&self.cfg.nanosb_home);
        let mut l = self.launch.lock().unwrap_or_else(|p| p.into_inner());
        l.version = version;
        l.set_reason(reason, previous, u32::try_from(running).unwrap_or(u32::MAX));
    }

    /// `path` with `HOME` written as `~` (the screen's short paths).
    fn short_path(path: &std::path::Path) -> String {
        if let Some(home) = std::env::var_os("HOME").filter(|h| !h.is_empty()) {
            if let Ok(rest) = path.strip_prefix(std::path::Path::new(&home)) {
                return format!("~/{}", rest.display());
            }
        }
        path.display().to_string()
    }

    /// The startup screen's five steps ([`crate::launch`]), then the start's
    /// outcome. A failed step stops there: its reason goes to the state
    /// (`NeedsAttention`), the later steps wait.
    fn launch_steps(
        &self,
        run: &LaunchRun<'_>,
        deps: &Deps<'_>,
    ) -> Result<RuntimeStatus, runtime_mgr::StartFailure> {
        let stop = |reason: &str| runtime_mgr::StartFailure {
            error: ApiError::runtime_unavailable(reason.to_string()),
            retry: false,
            log_line: None,
        };
        run.set(|l| {
            l.begin();
            l.run(launch::HOST, "Checking…");
        });

        // 1. This computer.
        let (platform, host) = (self.cfg.host_checks)();
        if let Some(c) = host.iter().find(|c| c.is_fail()) {
            run.set(|l| {
                l.platform = Some(platform.clone());
                l.fail(
                    launch::HOST,
                    c.message.clone(),
                    c.fix.clone(),
                    c.command.clone(),
                    false,
                );
            });
            return Err(stop(&c.message));
        }
        run.set(|l| {
            l.platform = Some(platform.clone());
            l.finish(
                launch::HOST,
                LaunchStepStatus::Done,
                launch::host_detail(&platform, &host),
            );
        });

        // 2. The runtime folder.
        match self.own_dir().map(|(_, d)| d.to_path_buf()) {
            None => run.set(|l| {
                l.finish(
                    launch::INSTALL,
                    LaunchStepStatus::Done,
                    "Not needed: this build has no bundled runtime",
                )
            }),
            Some(_) if !self.sup().install_due => {
                run.set(|l| l.finish(launch::INSTALL, LaunchStepStatus::Done, "Already installed"))
            }
            Some(dir) => {
                run.set(|l| l.run(launch::INSTALL, "Copying files…"));
                let total = Cell::new(0u64);
                let copied = self.install_with(false, deps.hooks, &|done, all| {
                    total.set(all);
                    run.set(|l| l.progress(launch::INSTALL, done, all));
                });
                match copied {
                    Ok(Some(Outcome::Installed)) => run.set(|l| {
                        l.finish(
                            launch::INSTALL,
                            LaunchStepStatus::Done,
                            format!(
                                "Copied {} to {}",
                                launch::mb(total.get()),
                                Self::short_path(&dir)
                            ),
                        )
                    }),
                    Ok(_) => run.set(|l| {
                        l.finish(launch::INSTALL, LaunchStepStatus::Done, "Already installed")
                    }),
                    Err(e) => {
                        let reason = format!(
                            "Could not copy the runtime to {}: {}",
                            Self::short_path(&dir),
                            e.message
                                .trim_start_matches("could not install the bundled runtime: ")
                        );
                        run.set(|l| {
                            l.fail(
                                launch::INSTALL,
                                reason.clone(),
                                Some(
                                    "Free up disk space if the disk is full, then check again."
                                        .into(),
                                ),
                                None,
                                false,
                            )
                        });
                        return Err(stop(&reason));
                    }
                }
            }
        }

        // 3. The runtime files and the helper's signature.
        let files = (self.cfg.file_checks)(&self.cfg);
        if let Some(c) = files.iter().find(|c| c.is_fail()) {
            let repair = self.bundle.is_some();
            let (fix, command) = if repair {
                (Some("Repair the installation.".to_string()), None)
            } else {
                (
                    c.fix
                        .clone()
                        .or_else(|| Some(preflight::FILES_FIX_COPY.to_string())),
                    c.command.clone(),
                )
            };
            run.set(|l| l.fail(launch::FILES, c.message.clone(), fix, command, repair));
            return Err(stop(&c.message));
        }
        run.set(|l| {
            match files
                .iter()
                .find(|c| c.status == nanosb_host::doctor::Status::Warn)
            {
                Some(w) => l.finish(launch::FILES, LaunchStepStatus::Warning, w.message.clone()),
                None => l.finish(
                    launch::FILES,
                    LaunchStepStatus::Done,
                    "Firmware, network helper, guest agent and signature are in place",
                ),
            }
        });

        // 4. The helper.
        run.set(|l| l.run(launch::START, "Starting the runtime…"));
        let status = match self.start(deps) {
            Ok(s) => s,
            Err(f) => {
                let reason = f.error.message.lines().next().unwrap_or("").to_string();
                run.set(|l| l.fail(launch::START, reason.clone(), None, None, false));
                return Err(f);
            }
        };
        let socket = self
            .cfg
            .helper_socket
            .strip_prefix(&self.cfg.nanosb_home)
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| self.cfg.helper_socket.display().to_string());
        run.set(|l| {
            l.finish(
                launch::START,
                LaunchStepStatus::Done,
                if status.source == RuntimeSource::Running {
                    format!("Already running · answering on {socket}")
                } else {
                    format!("Answering on {socket}")
                },
            )
        });

        // 5. The data shared with the CLI installation.
        run.set(|l| l.run(launch::DATA, "Counting sandboxes and images…"));
        let home = &self.cfg.nanosb_home;
        let (sandboxes, images) = launch::data_counts(home);
        let cli = nanosb_host::installations::cli_program(home);
        let facts = launch::DataFacts {
            sandboxes,
            images,
            cli_version: cli.as_deref().and_then(|p| (self.cfg.version_of)(p)),
            cli_installed: cli.is_some(),
        };
        let (st, detail) = launch::data_outcome(&facts, &self.runtime_version());
        run.set(|l| {
            l.finish(launch::DATA, st, detail);
            l.ready();
        });
        Ok(status)
    }

    /// Remove the other version folders when nothing can use them: no
    /// sandbox runs (a sandbox keeps its supervisor's version folder) and the
    /// helper answering is the app's version (it runs from the folder kept).
    fn prune(&self, status: &RuntimeStatus) {
        let Some((_, dir)) = self.own_dir() else {
            self.sup().prune_due = false;
            return;
        };
        let (Some(root), Some(name)) = (dir.parent(), dir.file_name()) else {
            return;
        };
        let current = name.to_string_lossy();
        let same =
            |a: &str, b: &str| !runtime_mgr::is_outdated(a, b) && !runtime_mgr::is_outdated(b, a);
        if !status.compatible || !same(&status.runtime_version, &current) {
            return;
        }
        // Only a helper started after an install proves it (one found
        // running predates it, whatever its version says).
        if self.sup().prune_needs_fresh {
            if status.source == RuntimeSource::Running {
                return;
            }
            self.sup().prune_needs_fresh = false;
        }
        // A running sandbox keeps the folder its supervisor runs from;
        // when that cannot be told, nothing goes (tried again next check).
        let home = &self.cfg.nanosb_home;
        let in_use: Vec<std::ffi::OsString> = if (self.cfg.running_sandboxes)(home) > 0 {
            match (self.cfg.versions_in_use)(home) {
                Some(v) => v
                    .into_iter()
                    .map(Into::into)
                    .filter(|v| v != name)
                    .collect(),
                None => return,
            }
        } else {
            Vec::new()
        };
        // Folders kept for a sandbox are tried again once it stops.
        self.sup().prune_due = !in_use.is_empty();
        let mut keep: Vec<&std::ffi::OsStr> = vec![name];
        keep.extend(in_use.iter().map(|v| v.as_os_str()));
        match bundled::prune(root, &keep) {
            Ok(removed) => {
                for r in removed {
                    eprintln!("nanosb-desktop: removed the unused runtime {}", r.display());
                }
            }
            Err(e) => eprintln!(
                "nanosb-desktop: cannot remove unused runtimes in {}: {e}",
                root.display()
            ),
        }
    }

    /// Ensure a helper answers; replace an older one while nothing runs.
    fn start(&self, deps: &Deps<'_>) -> Result<RuntimeStatus, runtime_mgr::StartFailure> {
        let progress = StartProgress {
            mon: self,
            hooks: deps.hooks,
        };
        let cfg = &self.cfg;
        let status = runtime_mgr::ensure_progress(cfg, deps.spawner, &progress)?;
        if status.source != RuntimeSource::Running || !status.compatible {
            return Ok(status);
        }
        let Some((_, newer)) = runtime_mgr::newer_runtime(cfg, &status.runtime_version) else {
            self.sup().pending = false;
            return Ok(status);
        };
        // Until it is replaced, the app's own runtime waits for it.
        self.sup().pending = true;
        if !self.replace_running {
            self.notice_once(
                format!(
                    "The runtime {newer} is installed. It takes effect when the runtime restarts (Restart runtime); the runtime {} in use was started earlier.",
                    status.runtime_version
                ),
                deps.hooks,
            );
            return Ok(status);
        }
        let home = &self.cfg.nanosb_home;
        // At launch (the first start after an app update, before the
        // workspace shows) an older helper is replaced even while sandboxes
        // run (decision D3): their supervisors are separate processes that
        // keep running from their own version folder, and nothing is
        // attached yet. Later in a session, R2: only while no sandbox runs;
        // the UI offers Restart runtime (status.outdated).
        let at_launch = self.startup().phase != LaunchPhase::Ready;
        let running = (self.cfg.running_sandboxes)(home);
        if running > 0 && !at_launch {
            return Ok(status);
        }
        // Narrow the race with another front end: hold the spawn lock (no
        // other app instance, TUI or SDK spawns a helper meanwhile) and count
        // again right before signalling. What remains: a create already
        // in flight through the old helper between that count and the
        // signal; its supervisor still starts (it runs in its own session),
        // only the create's reply is lost. The lock is released before the
        // start, which takes it again (flock is per open file).
        {
            let lock_path = home.join(runtime_mgr::SPAWN_LOCK_FILE);
            let _lock = match nanosb_host::lock::lock_exclusive(&lock_path) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("nanosb-desktop: cannot lock {}: {e}", lock_path.display());
                    return Ok(status);
                }
            };
            if !at_launch && (self.cfg.running_sandboxes)(home) > 0 {
                return Ok(status);
            }
            if running > 0 {
                eprintln!(
                    "nanosb-desktop: replacing runtime helper {} with {newer} at launch ({running} sandboxes keep running)",
                    status.runtime_version
                );
            } else {
                eprintln!(
                    "nanosb-desktop: replacing runtime helper {} with {newer} (no sandbox running)",
                    status.runtime_version
                );
            }
            if let Err(e) = deps.stopper.stop(&self.cfg.helper_socket) {
                eprintln!("nanosb-desktop: cannot stop the older helper: {e}");
                return Ok(status);
            }
        }
        let fresh = runtime_mgr::ensure_progress(cfg, deps.spawner, &progress);
        if fresh.is_ok() {
            self.sup().pending = false;
        }
        fresh
    }

    /// Record a start's outcome: status event, state, unused versions.
    fn settle(
        &self,
        result: Result<RuntimeStatus, runtime_mgr::StartFailure>,
        deps: &Deps<'_>,
    ) -> Duration {
        let hooks = deps.hooks;
        self.record(&result.clone().map_err(|f| f.error), |u| hooks.update(u));
        match result {
            Ok(status) => {
                {
                    let mut sup = self.sup();
                    let spawned = sup.spawned_pid.take();
                    if status.source != RuntimeSource::Running {
                        // This app just started it: remember the child it
                        // spawned (never a pid read off the socket). Quit
                        // and `info` check that it still serves.
                        sup.owned = spawned.map(|pid| Owned {
                            pid,
                            source: status.source,
                        });
                    }
                }
                if self.sup().prune_due {
                    self.prune(&status);
                }
                let recovered = {
                    let mut sup = self.sup();
                    let recovered = sup.had_running && sup.failed > 0
                        || matches!(sup.state, RuntimeState::Restarting { .. });
                    sup.failed = 0;
                    sup.had_running = true;
                    if recovered {
                        sup.last_restart_ms = Some(now_ms());
                    }
                    recovered
                };
                self.set_state(RuntimeState::Running, hooks);
                if recovered {
                    hooks.restarted();
                }
                HEALTH_INTERVAL
            }
            Err(failure) => {
                self.sup().spawned_pid = None;
                let (failed, had) = {
                    let mut sup = self.sup();
                    sup.failed += 1;
                    (sup.failed, sup.had_running)
                };
                let state = if !failure.retry || failed >= ATTENTION_AFTER {
                    let log = helper_diag::helper_log_path(&self.cfg.nanosb_home);
                    RuntimeState::NeedsAttention {
                        reason: failure
                            .error
                            .message
                            .lines()
                            .next()
                            .unwrap_or("")
                            .to_string(),
                        log_line: failure.log_line.or_else(|| helper_diag::log_tail(&log, 0)),
                    }
                } else if had {
                    RuntimeState::Restarting {
                        attempt: failed + 1,
                    }
                } else {
                    RuntimeState::Starting
                };
                self.set_state(state, hooks);
                backoff_delay(failed)
            }
        }
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0)
}

/// One run of the startup steps: changes go to a draft, sent at once
/// ([`Hooks::startup`]) unless `quiet` (a background re-run after a
/// failure), which sends only a changed outcome at the end.
struct LaunchRun<'a> {
    mon: &'a RuntimeMonitor,
    hooks: &'a dyn Hooks,
    draft: RefCell<LaunchChecks>,
    quiet: bool,
}

impl LaunchRun<'_> {
    fn set(&self, f: impl FnOnce(&mut LaunchChecks)) {
        let mut d = self.draft.borrow_mut();
        f(&mut d);
        if !self.quiet {
            self.mon.publish(&d, self.hooks);
        }
    }

    fn end(self) {
        let d = self.draft.into_inner();
        if self.quiet && self.mon.startup().same_outcome(&d) {
            return;
        }
        if self.quiet {
            self.mon.publish(&d, self.hooks);
        }
    }
}

/// Maps [`Progress`] to states and notices.
struct StartProgress<'a> {
    mon: &'a RuntimeMonitor,
    hooks: &'a dyn Hooks,
}

impl Progress for StartProgress<'_> {
    fn spawning(&self) {
        let (had, failed, attention) = {
            let sup = self.mon.sup();
            let attention = matches!(sup.state, RuntimeState::NeedsAttention { .. });
            (sup.had_running, sup.failed, attention)
        };
        // A background retry keeps the banner up instead of flapping it.
        if had && !attention {
            self.mon.set_state(
                RuntimeState::Restarting {
                    attempt: failed + 1,
                },
                self.hooks,
            );
        }
    }

    fn slow(&self) {
        let sup = self.mon.sup();
        let quiet = sup.had_running || matches!(sup.state, RuntimeState::NeedsAttention { .. });
        drop(sup);
        if !quiet {
            self.mon.set_state(RuntimeState::Starting, self.hooks);
        }
    }

    fn spawned(&self, helper: &runtime_mgr::SpawnedHelper) {
        self.mon.sup().spawned_pid = helper.pid();
    }

    fn preflight(&self, report: &preflight::Report) {
        for line in &report.fixed {
            eprintln!("nanosb-desktop: {line}");
        }
        for w in &report.warnings {
            self.mon.notice_once(w.sentence(), self.hooks);
        }
    }
}

#[cfg(test)]
#[path = "runtime_sup_tests.rs"]
mod tests;
