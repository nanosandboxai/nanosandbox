//! `nanosb-desktop --self-check [<report file>]`: the runtime steps of a
//! launch, without a window, for installers and test machines.
//!
//! It runs what the app does at launch ([`RuntimeMonitor::check`]): the
//! startup steps, which install the bundled runtime into the app's version
//! folder `$NANOSB_HOME/desktop/runtime/<version>` ([`crate::bundled`]),
//! then start the helper there and wait for its `hello`. Then it checks
//! that the app carries a complete bundle, that every bundled file is in
//! the version folder and identical, that a helper answers a new `hello`,
//! that a helper it started runs from the version folder's `bin/`, and
//! that no runtime file, mixed set or machine check blocks a sandbox.
//!
//! It never stops a helper it did not start: a helper already serving the
//! app's socket keeps serving (even an older one), and the app's runtime,
//! installed beside it, waits for that helper's restart (exit status 4). At the end the
//! helper it started is stopped only by the quit rule (R1: no sandbox runs
//! and no other client is known to be connected; Windows and Linux cannot
//! tell, so it is left running and its pid is in the report).
//!
//! The report (JSON) goes to stdout and, when given, to `<report file>`
//! (a Windows release build has no console; run it with `start /wait` or
//! `Start-Process -Wait` to read the exit status). Exit status: 0 every
//! check passes, 1 a check failed, 2 bad arguments, 3 the report file could
//! not be written, 4 the update is installed but a helper from before it
//! still serves, 101 a crash (Rust panic).

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use serde::Serialize;

use crate::bundled::{self, Bundle};
use crate::dto::RuntimeUpdate;
use crate::helper_stop::Stopper;
use crate::preflight;
use crate::runtime_mgr::{self, RuntimeSource, RuntimeStatus, SpawnedHelper, Spawner};
use crate::runtime_sup::{self, Deps, Hooks, RuntimeMonitor, RuntimeState};

/// The command-line flag.
pub const FLAG: &str = "--self-check";

/// The app's product name (`tauri.conf.json` `productName`): its resource
/// folder on Linux is `/usr/lib/<name>`.
const PRODUCT_NAME: &str = "Nanosandbox";

/// What the self-check found.
#[derive(Debug, Serialize)]
pub struct Report {
    /// Every check passed.
    pub ok: bool,
    pub nanosb_home: PathBuf,
    /// The bundled helper and resources, when this build has them.
    pub bundle: Option<BundleInfo>,
    pub state: RuntimeState,
    pub status: Option<RuntimeStatus>,
    /// A new `hello` on the socket answered after the start.
    pub answered: bool,
    /// The app's version folder (`$NANOSB_HOME/desktop/runtime/<version>`).
    pub runtime_dir: Option<PathBuf>,
    /// The files in the version folder's `bin/` after the install.
    pub bin: Vec<String>,
    /// Bundled files missing from the version folder or differing.
    pub differing: Vec<PathBuf>,
    /// Runtime file and machine problems (`warning:` ones never block).
    pub problems: Vec<String>,
    /// Notices the app would have shown.
    pub notices: Vec<String>,
    /// The helper this check started was stopped again.
    pub helper_stopped: bool,
    /// Why the helper this check started was left running, if it was.
    pub helper_left: Option<String>,
    /// The pid of the helper this check started, if it still serves.
    pub helper_pid: Option<i32>,
    /// The app's runtime is installed but an older helper still serves.
    pub update_pending: bool,
    /// Why `ok` is false.
    pub failures: Vec<String>,
}

#[derive(Debug, Serialize)]
pub struct BundleInfo {
    pub helper: PathBuf,
    pub resources: PathBuf,
    pub version: Option<String>,
}

/// `Some(exit status)` when the arguments ask for the self-check (run it),
/// `None` to start the app as usual.
pub fn from_args(args: impl IntoIterator<Item = OsString>) -> Option<i32> {
    let out = match parse(args)? {
        Ok(out) => out,
        Err(e) => {
            eprintln!("nanosb-desktop: {e}");
            return Some(2);
        }
    };
    // As the app at launch: its own version folder (sets NANOSB_RUNTIME_DIR
    // for this process), or an explicit NANOSB_RUNTIME_DIR used as is.
    let home = nanosb_host::supervisor::nanosb_home();
    let runtime_dir = runtime_mgr::select_runtime_dir(&home);
    let bundle = match &runtime_dir {
        Some(runtime_mgr::RuntimeDir::Own(_)) => packaged_bundle(),
        _ => None,
    };
    let monitor = monitor_for(
        runtime_mgr::RuntimeCfg::from_env(runtime_dir.map(|d| d.path().to_path_buf())),
        bundle,
    );
    let report = check(
        &monitor,
        &runtime_mgr::DetachedSpawner,
        &crate::helper_stop::SignalStopper,
    );
    let json =
        serde_json::to_string_pretty(&report).unwrap_or_else(|e| format!("{{\"error\":\"{e}\"}}"));
    {
        use std::io::Write;
        let _ = writeln!(std::io::stdout(), "{json}");
    }
    if let Some(out) = out {
        if let Err(e) = std::fs::write(&out, format!("{json}\n")) {
            eprintln!("nanosb-desktop: cannot write {}: {e}", out.display());
            return Some(3);
        }
    }
    Some(exit_status(&report))
}

/// The monitor a self-check drives: the app's, except that it never stops
/// a running helper to start the installed one (no R2).
pub fn monitor_for(cfg: runtime_mgr::RuntimeCfg, bundle: Option<Bundle>) -> RuntimeMonitor {
    RuntimeMonitor::new(cfg)
        .with_bundle(bundle)
        .with_replace_running(false)
}

/// 0 when every check passes, 4 when the only thing left is the restart of
/// an older helper still serving, else 1.
pub fn exit_status(report: &Report) -> i32 {
    match (report.ok, report.update_pending) {
        (true, false) => 0,
        (true, true) => 4,
        (false, _) => 1,
    }
}

/// `None`: not a self-check. `Some(Ok(report file))`, or a usage error.
///
/// The flag may come anywhere; with it, the only other argument allowed is
/// the report file. `--self-check=<x>` is refused (not a GUI launch).
pub fn parse(args: impl IntoIterator<Item = OsString>) -> Option<Result<Option<PathBuf>, String>> {
    let rest: Vec<OsString> = args.into_iter().skip(1).collect();
    let is_flag = |a: &OsString| a == FLAG;
    let joined = |a: &OsString| a.to_string_lossy().starts_with(&format!("{FLAG}="));
    if !rest.iter().any(|a| is_flag(a) || joined(a)) {
        return None;
    }
    let usage = || format!("usage: nanosb-desktop {FLAG} [<report file>]");
    if rest.iter().any(joined) || rest.iter().filter(|a| is_flag(a)).count() > 1 {
        return Some(Err(usage()));
    }
    let others: Vec<&OsString> = rest.iter().filter(|a| !is_flag(a)).collect();
    match others.as_slice() {
        [] => Some(Ok(None)),
        [out] if !out.to_string_lossy().starts_with("--") => Some(Ok(Some(PathBuf::from(out)))),
        _ => Some(Err(usage())),
    }
}

/// Where a packaged app keeps its resources, from its executable (Tauri's
/// rule): beside it on Windows, `../Resources` in a macOS app,
/// `../lib/<product>` on Linux (`$APPDIR/usr/lib/<product>` in an AppImage).
pub fn resource_dir_of(exe: &Path) -> Option<PathBuf> {
    let dir = exe.parent()?;
    if cfg!(windows) {
        return Some(dir.to_path_buf());
    }
    if cfg!(target_os = "macos") {
        return Some(dir.join("../Resources"));
    }
    let lib = dir.join("../lib").join(PRODUCT_NAME);
    if lib.is_dir() {
        return Some(lib);
    }
    std::env::var_os("APPDIR")
        .map(|d| PathBuf::from(d).join("usr/lib").join(PRODUCT_NAME))
        .or(Some(lib))
}

/// The bundled runtime of the running executable (as the app finds it).
fn packaged_bundle() -> Option<Bundle> {
    let helper = runtime_mgr::bundled_runtime_path()?;
    let sidecar_dir = helper.parent()?.to_path_buf();
    let exe = std::env::current_exe().ok()?;
    Some(Bundle {
        helper,
        sidecar_dir,
        resources: resource_dir_of(&exe)?.join(bundled::RESOURCE_SUBDIR),
        layout: bundled::Layout::HOST,
    })
}

/// Notices and nothing else (no window to send events to).
#[derive(Default)]
struct Collect(Mutex<Vec<String>>);

impl Hooks for Collect {
    fn update(&self, _update: &RuntimeUpdate) {}
    fn state(&self, _state: &RuntimeState) {}
    fn restarted(&self) {}
    fn notice(&self, text: String) {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).push(text);
    }
}

/// Never starts anything: a `hello` to the helper already on the socket.
struct NoSpawn;

impl Spawner for NoSpawn {
    fn spawn(&self, _exe: &Path, _socket: &Path, _log: &Path) -> std::io::Result<SpawnedHelper> {
        Err(std::io::Error::other(
            "the self-check asks the running helper only",
        ))
    }
}

/// Run the launch's runtime steps on `monitor` and check the result.
pub fn check(monitor: &RuntimeMonitor, spawner: &dyn Spawner, stopper: &dyn Stopper) -> Report {
    let hooks = Collect::default();
    let deps = Deps {
        spawner,
        stopper,
        hooks: &hooks,
    };
    // As the app's supervisor loop: a start that fails is tried again (a
    // rolled-back update starts the previous runtime at once), until it
    // runs or needs the user's attention.
    for _ in 0..=runtime_sup::ATTENTION_AFTER {
        let next = monitor.check(&deps);
        if matches!(
            monitor.state(),
            RuntimeState::Running | RuntimeState::NeedsAttention { .. }
        ) {
            break;
        }
        std::thread::sleep(next.min(Duration::from_secs(5)));
    }
    let cfg = monitor.cfg();
    let home = cfg.nanosb_home.clone();
    let state = monitor.state();
    let status = monitor.status();
    let mut failures = Vec::new();
    if state != RuntimeState::Running {
        failures.push(format!("the runtime is not running: {state:?}"));
    }
    let answered = match monitor.refresh_with(&NoSpawn, |_| {}) {
        Ok(s) if s.compatible => true,
        Ok(s) => {
            failures.push(format!(
                "the helper speaks an unsupported protocol {}",
                s.protocol_version
            ));
            false
        }
        Err(e) => {
            failures.push(format!("the helper does not answer: {}", e.message));
            false
        }
    };
    let bundle = monitor.bundle();
    match bundle {
        None => failures.push(
            "this build carries no bundled runtime (no nanosb-runtime beside the app)".into(),
        ),
        Some(b) => {
            let missing = b.missing_sources();
            if !missing.is_empty() {
                failures.push(format!(
                    "the app's bundled runtime is incomplete: {} missing",
                    missing
                        .iter()
                        .map(|p| p.display().to_string())
                        .collect::<Vec<_>>()
                        .join(", ")
                ));
            }
        }
    }
    let update_pending = monitor.update_pending();
    let runtime_dir = cfg.runtime_dir.clone();
    let bin_dir = runtime_dir
        .clone()
        .unwrap_or_else(|| home.clone())
        .join("bin");
    let installed_helper = bin_dir.join(runtime_mgr::RUNTIME_EXE);
    if let (Some(_), Some(s)) = (bundle, status.as_ref()) {
        if s.source != RuntimeSource::Running && s.runtime_exe.as_ref() != Some(&installed_helper) {
            failures.push(format!(
                "the helper was started from {}, not the installed {}",
                s.runtime_exe
                    .as_ref()
                    .map(|p| p.display().to_string())
                    .unwrap_or_default(),
                installed_helper.display()
            ));
        }
    }
    let differing = match (bundle, &runtime_dir) {
        (Some(b), Some(dir)) => bundled::differing(b, dir),
        _ => Vec::new(),
    };
    if !differing.is_empty() {
        failures.push(format!(
            "{} bundled file(s) are not installed: {}",
            differing.len(),
            differing
                .iter()
                .map(|p| p.display().to_string())
                .collect::<Vec<_>>()
                .join(", ")
        ));
    }
    if let Some(c) =
        preflight::firmware_load_check(&installed_helper, &home, runtime_dir.as_deref())
    {
        if c.is_fail() {
            failures.push(c.message);
        }
    }
    let files = monitor.files();
    let problems: Vec<String> = files
        .problems
        .iter()
        .map(|p| {
            if p.warning {
                format!("warning: {}", p.reason)
            } else {
                p.reason.clone()
            }
        })
        .collect();
    if let Some(block) = files.blocks(true) {
        failures.push(block);
    }
    let mut bin: Vec<String> = std::fs::read_dir(&bin_dir)
        .map(|d| {
            d.flatten()
                .map(|e| e.file_name().to_string_lossy().into_owned())
                .collect()
        })
        .unwrap_or_default();
    bin.sort();
    // The quit rule (R1) for the helper this check started.
    let (helper_stopped, helper_left) = match monitor.quit(stopper) {
        runtime_sup::QuitOutcome::Stopped => (true, None),
        runtime_sup::QuitOutcome::Left(why) => (false, Some(why)),
        runtime_sup::QuitOutcome::Failed(why) => (false, Some(format!("stop failed: {why}"))),
    };
    let helper_pid = monitor.owned_pid(stopper);
    let notices = hooks.0.into_inner().unwrap_or_else(|p| p.into_inner());
    Report {
        ok: failures.is_empty(),
        nanosb_home: home,
        bundle: bundle.map(|b| BundleInfo {
            helper: b.helper.clone(),
            resources: b.resources.clone(),
            version: (cfg.version_of)(&b.helper),
        }),
        state,
        status,
        answered,
        runtime_dir,
        bin,
        differing,
        problems,
        notices,
        helper_stopped,
        helper_left,
        helper_pid,
        update_pending,
        failures,
    }
}

#[cfg(test)]
#[path = "self_check_tests.rs"]
mod tests;
