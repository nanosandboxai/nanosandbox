//! The desktop owns the runtime's lifecycle while it is open: it installs or
//! updates the bundled runtime ([`bundled`]), starts the helper
//! ([`runtime_mgr::ensure_progress`]), replaces an older helper while no
//! sandbox runs, and supervises it — a health check every
//! [`HEALTH_INTERVAL`] (and on window focus), a restart with backoff
//! ([`backoff_delay`]) when it stops answering or exits, and
//! [`RuntimeState::NeedsAttention`] after [`ATTENTION_AFTER`] failed attempts.
//!
//! The state goes to the WebView as `app://runtime-state`
//! ([`RUNTIME_STATE_EVENT`]); the helper's status as `app://runtime`
//! (`RuntimeUpdate`, unchanged). Commands made while the runtime starts or
//! restarts wait for it ([`RuntimeMonitor::wait_ready`], up to
//! [`CALL_WAIT`]) instead of failing at once.
//!
//! On quit ([`RuntimeMonitor::quit`], decision R1) the helper is stopped only
//! when this app started it, no sandbox runs and no other client is
//! connected; otherwise it keeps running for the CLI, TUI and SDKs.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Condvar, Mutex, MutexGuard, TryLockError};
use std::time::{Duration, Instant};

use serde::Serialize;
use ts_rs::TS;

use crate::bundled::{self, Bundle, Installed, Mode, Outcome};
use crate::dto::RuntimeUpdate;
use crate::error::{ApiError, ApiErrorCode};
use crate::helper_stop::Stopper;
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
    /// Sandboxes running on this `$NANOSB_HOME` (a restart keeps them; their
    /// terminals and log views reconnect).
    pub running_sandboxes: u32,
    /// Connections to the helper from other processes (CLI, TUI, SDKs):
    /// `0` when nothing serves, `None` when that cannot be told (Linux, or
    /// `lsof` gave no answer). Up to [`CLIENTS_CACHE`] old unless asked
    /// for fresh.
    pub other_clients: Option<u32>,
    /// `$NANOSB_HOME/bin/nanosb-runtime --version`, if it reports one.
    pub installed_version: Option<String>,
    /// The runtime bundled with the app, if this build has one and it reports a version.
    pub bundled_version: Option<String>,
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
    /// Install / update the bundled runtime at the next check.
    install_due: bool,
    /// Files replaced by an install, kept as `.prev` until the new helper answers.
    pending: Option<Installed>,
    /// The last install left `$NANOSB_HOME` without the bundled runtime: it
    /// failed (a full disk, a copy error), waits for sandboxes (deferred)
    /// or keeps the installed one (kept). Start the helper installed there,
    /// which matches the files beside it, not the bundled one.
    bundle_not_installed: bool,
    /// The failed machine checks ([`RuntimeCfg::machine_problems`]), once read.
    machine: Option<Vec<preflight::Problem>>,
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
    /// Replace a running helper after an install or when it is older
    /// (decision R2; off for `--self-check`, which never stops a helper it
    /// did not start).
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
                pending: None,
                bundle_not_installed: false,
                machine: None,
                shown: HashSet::new(),
                owned: None,
                spawned_pid: None,
                last_restart_ms: None,
                quitting: false,
            }),
            changed: Condvar::new(),
            ops: Mutex::new(()),
            clients: Mutex::new(None),
            replace_running: true,
        }
    }

    /// Whether a check may stop a running helper to start the installed one
    /// (R2: an older helper, or the app's own idle helper after an install).
    /// `false` leaves every running helper alone (`--self-check`).
    pub fn with_replace_running(mut self, on: bool) -> Self {
        self.replace_running = on;
        self
    }

    /// An installed update waits for its first start (the helper serving
    /// now predates it; its `.prev` files are kept).
    pub fn update_pending(&self) -> bool {
        self.sup().pending.is_some()
    }

    /// The pid of the helper this app started, if it still serves.
    pub fn owned_pid(&self, stopper: &dyn Stopper) -> Option<i32> {
        let owned = self.sup().owned?;
        (stopper.serving_pid(&self.cfg.helper_socket) == Some(owned.pid)).then_some(owned.pid)
    }

    /// The runtime bundled with the app (installed / updated at launch).
    pub fn with_bundle(mut self, bundle: Option<Bundle>) -> Self {
        self.bundle = bundle;
        self
    }

    pub fn cfg(&self) -> &RuntimeCfg {
        &self.cfg
    }

    /// The runtime bundled with the app, if this build has one.
    pub fn bundle(&self) -> Option<&Bundle> {
        self.bundle.as_ref()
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
    /// Installs a pending bundled update, makes sure a helper answers
    /// (starting one if none listens), replaces an older helper with the
    /// newer installed one while no sandbox runs (decision R2), and moves the
    /// state: `Running`, or after a failure `Starting` / `Restarting` with
    /// [`backoff_delay`] and `NeedsAttention` after [`ATTENTION_AFTER`].
    pub fn check(&self, deps: &Deps<'_>) -> Duration {
        let _op = self.ops.lock().unwrap_or_else(|p| p.into_inner());
        if self.sup().quitting {
            return HEALTH_INTERVAL;
        }
        if self.sup().install_due {
            self.install(Mode::Update, deps);
        }
        let result = self.start(deps);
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
        // Finish a waiting (or interrupted) update first, so the new helper
        // starts from $NANOSB_HOME/bin beside matching files instead of from
        // the app bundle beside older ones. Renames never disturb running
        // sandboxes. When it fails (a full disk), the restart still goes
        // ahead, from the helper installed beside the files it left
        // ([`RuntimeMonitor::start_cfg`]); the update stays pending.
        if self.bundle.is_some() {
            self.install(Mode::Restart, deps);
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

    /// "Repair installation": restore every bundled file that differs, then
    /// restart the helper.
    pub fn repair(&self, deps: &Deps<'_>) -> Result<RuntimeStatus, ApiError> {
        let _op = self.ops.lock().unwrap_or_else(|p| p.into_inner());
        if self.bundle.is_none() {
            return Err(ApiError::runtime_unavailable(
                "this build has no bundled runtime to repair from; reinstall Nanosandbox",
            ));
        }
        if let Some(e) = self.install(Mode::Repair, deps) {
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
            running_sandboxes: u32::try_from((self.cfg.running_sandboxes)(&self.cfg.nanosb_home))
                .unwrap_or(u32::MAX),
            other_clients: match serving {
                // Nothing serves: nobody to disconnect.
                None => Some(0),
                Some(pid) => self
                    .other_clients(stopper, pid, fresh)
                    .map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
            },
            installed_version: {
                let exe = self
                    .cfg
                    .nanosb_home
                    .join("bin")
                    .join(runtime_mgr::RUNTIME_EXE);
                exe.is_file().then(|| (self.cfg.version_of)(&exe)).flatten()
            },
            bundled_version: self
                .bundle
                .as_ref()
                .and_then(|b| (self.cfg.version_of)(&b.helper)),
        }
    }

    /// The runtime files sandboxes need, where this app's runtime looks for
    /// them ([`preflight::runtime_files`]): checked at any time, whether the
    /// app started the helper or reuses one. Never stops the helper.
    pub fn files(&self) -> preflight::RuntimeFiles {
        let mut search = preflight::Search::real(self.cfg.path_env.as_deref());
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
        // A mix of two installed sets on disk (an install cut short by a
        // runtime from before the swap lock, a partial manual copy).
        if self.bundle.is_some() {
            if let Some(reason) = bundled::set_problem(&self.cfg.nanosb_home) {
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

    /// Install / update / repair from the bundle. Returns the error of a
    /// failed copy (also shown as a notice).
    fn install(&self, mode: Mode, deps: &Deps<'_>) -> Option<ApiError> {
        let hooks = deps.hooks;
        let Some(bundle) = self.bundle.as_ref() else {
            // No bundle to finish an interrupted install with: undo it.
            self.sup().install_due = false;
            match bundled::roll_back_interrupted(&self.cfg.nanosb_home) {
                Ok(true) => self.notice_once(
                    "An interrupted runtime update was undone; the previous runtime was put back."
                        .into(),
                    hooks,
                ),
                Ok(false) => {}
                Err(e) => eprintln!("nanosb-desktop: cannot undo an interrupted update: {e}"),
            }
            return None;
        };
        let home = &self.cfg.nanosb_home;
        let running = || (self.cfg.running_sandboxes)(home);
        let env = bundled::InstallEnv {
            version_of: self.cfg.version_of,
            running_sandboxes: &running,
            free_bytes: &self.cfg.free_bytes,
        };
        let outcome = bundled::install(bundle, home, mode, &env);
        let mut sup = self.sup();
        sup.install_due = false;
        sup.bundle_not_installed = matches!(
            outcome,
            Err(_) | Ok(Outcome::Deferred { .. } | Outcome::Kept { .. })
        );
        match outcome {
            Ok(Outcome::UpToDate { staged }) => {
                drop(sup);
                if !staged.is_empty() {
                    eprintln!(
                        "nanosb-desktop: installed {} bundled runtime file(s) into {}",
                        staged.len(),
                        home.display()
                    );
                }
                None
            }
            Ok(Outcome::Installed(done)) => {
                eprintln!(
                    "nanosb-desktop: installed the bundled runtime {} into {} ({} replaced, {} added)",
                    done.version.as_deref().unwrap_or("(unversioned)"),
                    home.display(),
                    done.replaced.len(),
                    done.added.len()
                );
                sup.pending = Some(done);
                None
            }
            Ok(Outcome::Deferred {
                version, running, ..
            }) => {
                // Try again at every check until no sandbox runs.
                sup.install_due = true;
                drop(sup);
                let v = version.map(|v| format!(" {v}")).unwrap_or_default();
                self.notice_once(
                    format!(
                        "Runtime{v} is ready to install. It installs by itself once no sandbox is running ({running} running now)."
                    ),
                    hooks,
                );
                None
            }
            Ok(Outcome::Kept { reason, .. }) => {
                drop(sup);
                self.notice_once(reason, hooks);
                None
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                // Another process installs right now: try again at the
                // next check, meanwhile start the helper installed there.
                sup.install_due = true;
                drop(sup);
                eprintln!("nanosb-desktop: {e}; trying again at the next check");
                None
            }
            Err(e) => {
                drop(sup);
                let v = (self.cfg.version_of)(&bundle.helper)
                    .map(|v| format!(" {v}"))
                    .unwrap_or_default();
                self.notice_once(
                    format!(
                        "Could not install the bundled runtime{v}: {e}. The runtime already installed is used meanwhile; the update is pending and is tried again at the next Restart runtime or launch."
                    ),
                    hooks,
                );
                Some(ApiError::runtime_unavailable(format!(
                    "could not install the bundled runtime: {e}"
                )))
            }
        }
    }

    /// The configuration a start resolves the helper with: while the
    /// bundled runtime is not installed (the install failed, waits for
    /// sandboxes, or keeps the installed one), without the bundled helper
    /// when one is installed in `$NANOSB_HOME/bin` — the bundled one would
    /// run beside the older files there. Launch, automatic restarts and
    /// Restart runtime alike: never a mixed runtime.
    fn start_cfg(&self) -> std::borrow::Cow<'_, RuntimeCfg> {
        let installed = self
            .cfg
            .nanosb_home
            .join("bin")
            .join(runtime_mgr::RUNTIME_EXE);
        if self.cfg.bundled.is_some() && self.sup().bundle_not_installed && installed.is_file() {
            let mut cfg = self.cfg.clone();
            cfg.bundled = None;
            std::borrow::Cow::Owned(cfg)
        } else {
            std::borrow::Cow::Borrowed(&self.cfg)
        }
    }

    /// Ensure a helper answers; replace an older one, or the app's own
    /// helper that predates an install, while nothing runs (R2).
    ///
    /// A helper found running while an install waits for its first start
    /// (`pending`) predates the new files. Only this app's own helper is
    /// restarted for it (the socket's pid is the one the app spawned, no
    /// sandbox runs, counted again under the spawn lock); a helper another
    /// client started keeps serving, reported as outdated (Restart runtime
    /// asks first), and the `.prev` files are kept until a new helper
    /// answers.
    fn start(&self, deps: &Deps<'_>) -> Result<RuntimeStatus, runtime_mgr::StartFailure> {
        let progress = StartProgress {
            mon: self,
            hooks: deps.hooks,
        };
        let cfg = self.start_cfg();
        let mut status = runtime_mgr::ensure_progress(&cfg, deps.spawner, &progress)?;
        if status.source != RuntimeSource::Running || !status.compatible {
            return Ok(status);
        }
        let pending = self.sup().pending.is_some();
        let newer = runtime_mgr::newer_runtime(&cfg, &status.runtime_version).map(|(_, v)| v);
        let own = || {
            self.sup()
                .owned
                .is_some_and(|o| deps.stopper.serving_pid(&self.cfg.helper_socket) == Some(o.pid))
        };
        let why = match (&newer, pending) {
            _ if !self.replace_running => None,
            (Some(v), _) => Some(format!("with {v}")),
            (None, true) if own() => Some("with the update just installed".to_string()),
            _ => None,
        };
        let Some(why) = why else {
            if pending {
                // The update waits for this helper to restart.
                status.outdated = true;
                self.notice_once(
                    "The runtime update is installed. It takes effect when the runtime restarts (Restart runtime); the runtime in use was started by another tool or is busy.".into(),
                    deps.hooks,
                );
            }
            return Ok(status);
        };
        let home = &self.cfg.nanosb_home;
        if (self.cfg.running_sandboxes)(home) > 0 {
            // R2: keep it; the UI offers Restart runtime (status.outdated).
            status.outdated |= pending;
            return Ok(status);
        }
        // Narrow the race with another front end: hold the spawn lock (no
        // other app instance spawns a helper meanwhile) and count again
        // right before signalling. What remains: a create already in flight
        // through the old helper between that count and the signal; its
        // supervisor still starts (it runs in its own session), only the
        // create's reply is lost. The lock is released before the start,
        // which takes it again (flock is per open file).
        {
            let lock_path = home.join(runtime_mgr::SPAWN_LOCK_FILE);
            let _lock = match nanosb_host::lock::lock_exclusive(&lock_path) {
                Ok(l) => l,
                Err(e) => {
                    eprintln!("nanosb-desktop: cannot lock {}: {e}", lock_path.display());
                    return Ok(status);
                }
            };
            if (self.cfg.running_sandboxes)(home) > 0 {
                status.outdated |= pending;
                return Ok(status);
            }
            eprintln!(
                "nanosb-desktop: replacing runtime helper {} {why} (no sandbox running)",
                status.runtime_version
            );
            if let Err(e) = deps.stopper.stop(&self.cfg.helper_socket) {
                eprintln!("nanosb-desktop: cannot stop the older helper: {e}");
                return Ok(status);
            }
        }
        runtime_mgr::ensure_progress(&cfg, deps.spawner, &progress)
    }

    /// Record a start's outcome: status event, state, pending install.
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
                let pending = self.sup().pending.take();
                if let Some(done) = pending {
                    let theirs = done.version.as_deref();
                    let same = theirs
                        .is_none_or(|v| !runtime_mgr::is_outdated(&status.runtime_version, v));
                    // Only a helper this check started (after the install,
                    // from the new files) proves the update: one found
                    // running predates it, whatever its version says.
                    let fresh = status.source != RuntimeSource::Running;
                    if same && fresh {
                        if let Err(e) = done.commit() {
                            eprintln!("nanosb-desktop: cannot remove the previous runtime: {e}");
                        }
                    } else {
                        // A helper from before the install still serves:
                        // keep `.prev` until a new one answers.
                        self.sup().pending = Some(done);
                    }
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
                let pending = self.sup().pending.take();
                // A fresh install has nothing to put back: count the failure.
                if let Some(done) = pending.filter(|d| !d.replaced.is_empty()) {
                    match done.rollback() {
                        Ok(()) => self.notice_once(
                            "The runtime update did not start; the previous runtime was put back."
                                .into(),
                            hooks,
                        ),
                        Err(e) => {
                            eprintln!("nanosb-desktop: cannot restore the previous runtime: {e}")
                        }
                    }
                    // Start the previous runtime right away.
                    return Duration::ZERO;
                }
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
