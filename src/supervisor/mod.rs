//! Per-sandbox supervisor process.
//!
//! The supervisor is a detached (`setsid`) process that owns the VM lifecycle,
//! console I/O, logs, gvproxy, and the control socket for a single sandbox.
//! It is spawned by the CLI as a hidden `__supervise` subcommand.
//!
//! # Architecture
//!
//! ```text
//! CLI/TUI  ──spawns──▶  supervisor (setsid, detached)
//!                           │
//!                           ├── VM subprocess (internal-boot-vm)
//!                           ├── gvproxy sidecar
//!                           ├── console.log (append, 0600, rotated)
//!                           ├── control.sock (0600, same-UID)
//!                           └── state.json (registry entry)
//! ```
//!
//! # State machine
//!
//! A sandbox moves through exactly one deterministic path:
//!
//! ```text
//! starting ──▶ running ──▶ (stopped | error)
//! ```
//!
//! `starting` is written before the VM boots; `running` once the VM pid is
//! known. A **terminal** state (`stopped`/`error`) MUST carry an `exit_code`
//! and an `exited_at_ms` timestamp. The supervisor writes the terminal state
//! before it exits, and [`reconcile`] recovers a stale `running` state whose VM
//! pid is dead into a terminal `stopped` with a deterministic exit code, so a
//! crash never leaves a sandbox stuck in `running`.
//!
//! # Protocol (control socket)
//!
//! Newline-delimited JSON over Unix stream socket.
//! See the plan §5 for verb definitions.

pub mod activity;
mod boot_control;
pub use boot_control::STOPPING;
mod clock;
#[cfg(unix)]
pub mod exec_proxy;
#[cfg(unix)]
pub mod exec_tap;
/// No recorded exec channel on this system.
#[cfg(not(unix))]
mod exec_proxy {
    pub struct ExecProxy;
    impl ExecProxy {
        pub fn stop(self) {}
    }
}
pub mod guest_text;
pub mod owed;
pub mod proto;
pub mod secrets;
pub mod snapshots;
pub mod transport;
pub mod vm_log;
pub mod volumes;

use nanosb_host::deploy::RuntimeAgent;
use nanosb_host::supervisor::boot::{self, BootRecorder};
pub use nanosb_host::supervisor::client;
pub use nanosb_host::supervisor::{
    nanosb_home, sandboxes_root, AttachFrame, AttachInput, BootProgress, ControlRequest,
    ControlResponse, SandboxState, StartFailure, SupervisorState, SANDBOXES_DIR,
};

use nanosb_platform::local::LocalStream;
use nanosb_platform::process::{self, StopKind};
use nanosb_platform::sys;
use runtime::config::{ConsoleSpec, ExtraMount};
use runtime::exec::{ExecClient, ExecHandle, ExecOptions};
use runtime::Sandbox as RuntimeSandbox;
use runtime::SandboxConfig;
use std::io::{BufReader, Read, Write};
#[cfg(unix)]
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tracing::{debug, error, info, warn};

// ---------------------------------------------------------------------------
// Constants
// ---------------------------------------------------------------------------

/// Maximum log file size before rotation (50 MB).
const LOG_MAX_BYTES: u64 = 50 * 1024 * 1024;

/// Number of rotated log files to keep.
const LOG_ROTATION_COUNT: u32 = 3;

/// In-memory scrollback ring buffer capacity (in bytes).
/// One-shot reply slot for a pending restart, claimed by exactly one handler.
type RestartReply = Arc<Mutex<Option<std::sync::mpsc::Sender<std::result::Result<(), String>>>>>;

const SCROLLBACK_CAPACITY: usize = 256 * 1024; // 256 KB

/// Control socket protocol version.
const PROTOCOL_VERSION: &str = "0.1.0";

// ---------------------------------------------------------------------------
// Control socket protocol types
// ---------------------------------------------------------------------------

/// Attached console clients: (subscriber id, stream).
pub type Subscribers = Arc<Mutex<Vec<(u64, Arc<Mutex<LocalStream>>)>>>;

// ---------------------------------------------------------------------------
// Ring buffer for scrollback
// ---------------------------------------------------------------------------

/// A simple byte ring buffer for in-memory scrollback.
pub struct ScrollbackRing {
    buffer: Vec<u8>,
    capacity: usize,
    start: usize,
    len: usize,
}

impl ScrollbackRing {
    pub fn new(capacity: usize) -> Self {
        Self {
            buffer: vec![0u8; capacity],
            capacity,
            start: 0,
            len: 0,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        for &byte in data {
            if self.len < self.capacity {
                let idx = (self.start + self.len) % self.capacity;
                self.buffer[idx] = byte;
                self.len += 1;
            } else {
                self.buffer[self.start] = byte;
                self.start = (self.start + 1) % self.capacity;
            }
        }
    }

    /// Read the entire ring buffer into a Vec.
    pub fn read_all(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            let idx = (self.start + i) % self.capacity;
            out.push(self.buffer[idx]);
        }
        out
    }

    /// Read the last `n` bytes.
    pub fn read_tail(&self, n: usize) -> Vec<u8> {
        let n = n.min(self.len);
        let mut out = Vec::with_capacity(n);
        let offset = self.len - n;
        for i in 0..n {
            let idx = (self.start + offset + i) % self.capacity;
            out.push(self.buffer[idx]);
        }
        out
    }
}

// ---------------------------------------------------------------------------
// Log rotation
// ---------------------------------------------------------------------------

/// Rotate log files: console.log -> console.log.1 -> console.log.2 -> console.log.3
fn rotate_logs(log_dir: &Path) {
    // Remove the oldest
    let oldest = log_dir.join(format!("console.log.{}", LOG_ROTATION_COUNT));
    let _ = std::fs::remove_file(&oldest);

    // Shift each file up
    for i in (1..=LOG_ROTATION_COUNT).rev() {
        let src = log_dir.join(format!("console.log.{}", i - 1));
        let dst = log_dir.join(format!("console.log.{}", i));
        if src.exists() {
            let _ = std::fs::rename(&src, &dst);
        }
    }

    // Rename current log
    let current = log_dir.join("console.log");
    if current.exists() {
        let rotated = log_dir.join("console.log.1");
        let _ = std::fs::rename(&current, &rotated);
    }
}

/// This run's console begins with nothing in it: who follows it would take the last
/// run's for its output. Done when this start is sure to go on.
fn begin_logs(dir: &Path) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let (path, name) = (entry.path(), entry.file_name());
        // The host has just made it for this start.
        if name == "supervisor.log" || !path.is_file() {
            continue;
        }
        let gone = std::fs::remove_file(&path).or_else(|_| {
            std::fs::OpenOptions::new()
                .write(true)
                .open(&path)?
                .set_len(0)
        });
        if let Err(e) = gone {
            warn!("the last run's {} stays: {e}", path.display());
        }
    }
}

/// `console.log`, which begins anew when it is [`LOG_MAX_BYTES`] long.
struct ConsoleLog {
    dir: PathBuf,
    file: std::fs::File,
    size: u64,
    max: u64,
}

impl ConsoleLog {
    fn open(dir: &Path) -> std::io::Result<Self> {
        let path = dir.join("console.log");
        let mut options = std::fs::OpenOptions::new();
        let file = options.create(true).append(true).open(&path)?;
        let _ = sys::restrict_to_user(&path, false);
        Ok(Self {
            size: file.metadata()?.len(),
            dir: dir.to_path_buf(),
            file,
            max: LOG_MAX_BYTES,
        })
    }

    fn write(&mut self, data: &[u8]) {
        if self.size > 0 && self.size + data.len() as u64 > self.max {
            rotate_logs(&self.dir);
            match Self::open(&self.dir) {
                Ok(new) => {
                    *self = Self {
                        max: self.max,
                        ..new
                    }
                }
                // On in the file that was rotated.
                Err(e) => warn!("console log: {e}"),
            }
        }
        if let Err(e) = self.file.write_all(data) {
            debug!("console log: {e}");
        }
        self.size += data.len() as u64;
    }
}

// ---------------------------------------------------------------------------
// Supervisor entry point
// ---------------------------------------------------------------------------

/// Arguments for the `__supervise` subcommand.
#[derive(Debug, Clone)]
pub struct SuperviseArgs {
    pub sandbox_name: String,
    pub config_json: String,
    pub extra_mounts_json: String,
    pub timeout_secs: u64,
    /// Keep the supervisor in the caller's process tree (no `setsid`).
    pub foreground: bool,
}

/// Run the supervisor process. This function:
/// 1. Detaches via setsid
/// 2. Creates sandbox state directory
/// 3. Starts gvproxy
/// 4. Spawns the VM with console fds
/// 5. Writes console output to log file + ring buffer
/// 6. Listens on control socket
/// 7. Enforces timeout
/// 8. Cleans up on exit
// Set when a SIGTERM/SIGINT arrives so the supervisor loop runs the same
// cleanup path as a graceful stop instead of orphaning the gvproxy sidecar.
static STOP_SIGNAL: AtomicBool = AtomicBool::new(false);

/// Exit code of a sandbox the supervisor stopped because a monitoring layer
/// that is on stopped running (its state is `error`).
const MONITORING_FAILED_EXIT: i32 = 1;

/// How the host ends a VM, for the kernel sensor's last records.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum HostStop {
    /// The VM ended on its own, or a monitoring failure stops it at once.
    None,
    /// `nanosb stop`, a stop signal, a restart: the guest init ends the
    /// workload and drains the relay itself.
    Graceful,
    /// A timeout, the disk quota, a Kill: the relay drains
    /// on the host's request, then the VM is killed.
    Forced,
}

/// Init's worst case for a graceful stop (fork init `init.c`): the
/// workload's SIGTERM grace (`MONITOR_STOP_GRACE_MS`, 3 s), the kill and
/// reap of every other process (`MONITOR_REAP_MS`, 3 s), the drain
/// (`MONITOR_DRAIN_MS`, 5 s) and the nonce (1 s).
const GUEST_STOP_WORST: Duration = Duration::from_secs(3 + 3 + 5 + 1);

/// How long a graceful stop waits for the guest init to end the workload
/// and drain the relay: init's worst case plus 4 s of margin.
const GUEST_STOP_WAIT: Duration = Duration::from_secs(GUEST_STOP_WORST.as_secs() + 4);

/// How long a forced stop waits for the relay's final heartbeat.
const FORCED_DRAIN_WAIT: Duration = Duration::from_secs(2);

/// The VM's exit code once its threads ended (the boot thread records it
/// shortly after), 255 if it is still unknown after 2 s.
fn exit_code_soon(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>) -> i32 {
    for _ in 0..20 {
        if let Some(code) = sandbox
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|sb| sb.vm_exit_code())
        {
            return code;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    255
}

/// A graceful stop through the guest: ask the relay to have init end the
/// workload, then wait for the VM to end on its own. `false`: not possible
/// (no relay that announced the drain), a Kill came, or
/// the VM did not end within [`GUEST_STOP_WAIT`].
fn end_in_guest(
    c: &activity::Capture,
    vm_threads: &[std::thread::JoinHandle<()>],
    force_stop: &AtomicBool,
) -> bool {
    if !c.request_guest_stop() {
        return false;
    }
    let deadline = Instant::now() + GUEST_STOP_WAIT;
    while Instant::now() < deadline {
        if vm_threads.iter().all(|t| t.is_finished()) {
            return true;
        }
        if force_stop.load(Ordering::SeqCst) {
            return false;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    false
}

/// Whether a monitoring layer's failure stops the sandbox. A VM that has
/// already exited on its own wins: its end explains the relay's, so the run
/// ends as the workload ended it (a normal exit is never turned into a
/// monitoring failure).
fn monitoring_failure_stops(vm_exited: bool) -> bool {
    !vm_exited
}

/// Compute the supervisor deadline for a timeout in seconds. `0` means
/// "no timeout" (unlimited) and yields `None`.
fn deadline_for(timeout_secs: u64) -> Option<Instant> {
    if timeout_secs == 0 {
        None
    } else {
        Some(Instant::now() + Duration::from_secs(timeout_secs))
    }
}

pub fn run_supervisor(args: SuperviseArgs) -> ! {
    {
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;
        // The VM's last lines are kept too: a VM that exits during boot is
        // reported with them (`state.json` `failure`).
        let _ = tracing_subscriber::registry()
            .with(tracing_subscriber::EnvFilter::new("info"))
            .with(tracing_subscriber::fmt::layer())
            .with(vm_log::VmLogTail)
            .try_init();
    }

    // Install signal handlers early so a `kill` (SIGTERM/SIGINT) drains the
    // loop and runs the same cleanup as a graceful stop.
    process::install_stop_handler(&STOP_SIGNAL);

    // Refuse what is no name before touching the filesystem.
    if let Err(e) = nanosb_protocol::check_sandbox_name(&args.sandbox_name) {
        eprintln!("Error: {}", e.message);
        std::process::exit(1);
    }

    // Detach from the parent process group unless the caller owns us
    // (`nanosb supervise --foreground` keeps us in the caller's tree).
    if !args.foreground {
        process::detach_current_process();
    }

    let sandbox_dir = nanosb_host::supervisor::sandbox_dir(&args.sandbox_name);

    // Create sandbox directory structure
    let logs_dir = sandbox_dir.join("logs");
    std::fs::create_dir_all(&logs_dir).unwrap_or_else(|e| {
        eprintln!("Failed to create sandbox dirs: {}", e);
        std::process::exit(1);
    });

    // Set 0700 on sandbox dir
    let _ = sys::restrict_to_user(&sandbox_dir, true);

    // Parse config
    let config: SandboxConfig = match serde_json::from_str(&args.config_json) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("Failed to parse sandbox config: {}", e);
            std::process::exit(1);
        }
    };

    // Merge the boot env delivered out-of-band via the process environment
    // (secrets are never written to config.json/deploy.json or the argv), then
    // clear it so it is not inherited by the VM subprocess.
    let mut config = config;
    let ephemeral = config.ephemeral;
    // The writable disk of a disk-mode sandbox lives with the sandbox, so
    // stop/start keeps it and snapshots copy it (WIN-31).
    // Its size is the disk quota, so the host-wide default applies to it.
    // (A directory root has no disk there, only the sign that its workload ran;
    // its quota is the host-side check below, which applies the same default.)
    config.disk_dir = Some(sandbox_dir.clone());
    config.hears_boot = true;
    let host_disk_mb = nanosb_host::capacity::sandbox_disk_quota_mb();
    let config_disk_quota_mb = set_disk_quota(&sandbox_dir, &mut config, host_disk_mb);
    if let Ok(boot_env_json) = std::env::var("NANOSB_BOOT_ENV") {
        if let Ok(extra) =
            serde_json::from_str::<std::collections::HashMap<String, String>>(&boot_env_json)
        {
            config.env.extend(extra);
        }
        std::env::remove_var("NANOSB_BOOT_ENV");
    }

    // Started only to save its work (the desktop's Save and remove): the VM
    // boots without its workload, and the stop saves.
    let save_only = nanosb_host::deploy::take_save_only(&sandbox_dir, std::time::SystemTime::now());
    if save_only {
        info!(
            "Sandbox '{}' starts only to save its work",
            args.sandbox_name
        );
        config.command = None;
        config.command_args.clear();
    }

    // One branch for the sandbox's life, whatever this start's id is (Windows).
    if let Err(e) = nanosb_host::deploy::keep_workspace_branch(&sandbox_dir, &mut config) {
        warn!("keeping the name of the sandbox's branch: {e}");
    }

    vm_log::set_disks(&config);

    // Parse extra mounts
    let mut extra_mounts: Vec<ExtraMount> =
        serde_json::from_str(&args.extra_mounts_json).unwrap_or_default();
    // A sandbox of an earlier version has the guest agent in a writable share.
    nanosb_host::deploy::use_agent_share(&mut config, &mut extra_mounts, &sandbox_dir);

    // The config hash `nanosb apply` compares against (one shared
    // implementation: env and front-end labels excluded). Every state write
    // below records it, replacing a pre-upgrade (legacy) hash of the same
    // sandbox, so `plan_apply`'s legacy fallback is only needed until the
    // sandbox's supervisor is next started.
    let config_hash = recorded_config_hash(&args.config_json, &config.env, &sandbox_dir);

    // The current run's start; an in-place restart starts a new run.
    let mut started_at = chrono::Utc::now().to_rfc3339();
    let supervisor_pid = Some(std::process::id() as i32);

    // The control socket is served from now on, while the sandbox starts too
    // (`boot_control`): status and stop/kill are answered during the image
    // pull and the VM boot, and a stale socket a dead supervisor left is
    // replaced, so a client is never refused while the sandbox is `starting`.
    // A socket a live supervisor answers on is never taken: this one then
    // exits before it writes anything.
    let stop_requested = Arc::new(AtomicBool::new(false));
    let force_stop = Arc::new(AtomicBool::new(false));
    // Windows: hold the runtime swap lock shared from here until the first VM
    // start has read the support files, so a desktop install's swap burst
    // waits for this supervisor even before it shows up as running and an old
    // supervisor never drives a boot process from a new set.
    #[cfg(windows)]
    let support_files = runtime::runtime::hold_support_files();
    // A supervisor that was killed may have left its VM, which writes to the
    // same disk: it ends before anything of the sandbox is touched, or nothing
    // starts. (A live supervisor is told by `bind`.)
    match nanosb_host::supervisor::vm::end_orphan(&sandbox_dir) {
        Ok(nanosb_host::supervisor::vm::Orphan::Ended) => {
            warn!("ended the VM a killed supervisor had left")
        }
        Ok(_) => {}
        Err(e) => {
            error!("sandbox '{}': {e}", args.sandbox_name);
            eprintln!("Error: {e}");
            nanosb_host::capacity::release_reservation(&args.sandbox_name);
            std::process::exit(1);
        }
    }
    std::env::set_var(
        nanosb_host::supervisor::vm::LOCK_ENV,
        sandbox_dir.join(nanosb_host::supervisor::vm::LOCK_FILE),
    );
    let bound = match boot_control::bind(&sandbox_dir) {
        Ok(b) => Some(b),
        Err(boot_control::BindError::AlreadySupervised) => {
            error!(
                "sandbox '{}' is already supervised; not starting a second supervisor",
                args.sandbox_name
            );
            eprintln!(
                "Error: sandbox '{}' is already supervised (its control socket answers)",
                args.sandbox_name
            );
            nanosb_host::capacity::release_reservation(&args.sandbox_name);
            std::process::exit(1);
        }
        Err(e @ boot_control::BindError::OwnedByAnotherUser) => {
            error!("sandbox '{}': {e}", args.sandbox_name);
            eprintln!("Error: sandbox '{}': {e}", args.sandbox_name);
            nanosb_host::capacity::release_reservation(&args.sandbox_name);
            std::process::exit(1);
        }
        Err(e) => {
            error!(
                "Failed to bind control socket: {} — continuing without control socket",
                e
            );
            None
        }
    };
    let end = Arc::new(End::default());
    // A start that ends here leaves no socket of its own behind (never
    // another supervisor's).
    let end_start = |code: i32| -> ! {
        if let Some(b) = &bound {
            b.remove_if_ours(&sandbox_dir);
        }
        end.is_written(&sandbox_dir, code);
        owed::answer_all();
        std::process::exit(code);
    };

    // The pre-flight reservation has done its part: the others see this supervisor
    // in state.json.
    nanosb_host::capacity::release_reservation(&args.sandbox_name);
    if let Err(e) = nanosb_host::capacity::check_admission(
        &args.sandbox_name,
        config.memory_mb as u64,
        config.cpus,
    ) {
        error!("admission denied for '{}': {}", args.sandbox_name, e);
        eprintln!("admission denied: {e}");
        write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
        end_start(1);
    }

    begin_logs(&sandbox_dir.join("logs"));

    // Every boot regrows the Docker data disk: a respawn from deploy.json
    // (`nanosb restart` of a stopped sandbox) never runs the host-side create path.
    restore_docker_data_disk(&config, &sandbox_dir);

    // Write initial state
    let state = SupervisorState {
        sandbox_name: args.sandbox_name.clone(),
        state: SandboxState::Starting,
        pid: None,
        exit_code: None,
        started_at: started_at.clone(),
        config_hash: config_hash.clone(),
        exited_at_ms: None,
        supervisor_pid,
        supervisor_created: supervisor_pid.and(crate::supervisor::own_creation_stamp()),
        boot: None,
        failure: None,
        workload_ended: false,
        notices: Vec::new(),
        exec_ready: false,
        ending: false,
        ended_unseen: false,
        stop_asked: false,
    };
    write_state(&sandbox_dir, &state);

    let boot_ctl = Arc::new(boot_control::BootControl {
        sandbox_dir: sandbox_dir.clone(),
        sandbox_name: args.sandbox_name.clone(),
        stop_requested: stop_requested.clone(),
        force_stop: force_stop.clone(),
        end: end.clone(),
        booting: AtomicBool::new(true),
    });
    let boot_server = bound
        .as_ref()
        .map(|b| boot_control::spawn(Arc::clone(&b.listener), boot_ctl.clone()));
    let stop_asked = || boot_ctl.stop_requested() || STOP_SIGNAL.load(Ordering::SeqCst);

    // Boot the VM through the runtime SDK (image pull, gvproxy, VM subprocess).
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            error!("Failed to create tokio runtime: {}", e);
            write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
            end_start(1);
        }
    };

    // Before the boot, so the first packet is recorded. The capture maps
    // virtiofs share tags to guest paths, so it sees the extra mounts too.
    let capture_config = {
        let mut c = config.clone();
        c.extra_mounts = extra_mounts.clone();
        c
    };
    // A layer that is on and cannot run refuses the start.
    let refuse = |why: String| -> ! {
        error!("Failed to start activity monitoring: {why}");
        write_failed_start(&sandbox_dir, &state, monitoring_failure(&why), 1);
        end_start(1);
    };
    let mut capture = activity::Capture::start(&sandbox_dir, &capture_config)
        .unwrap_or_else(|e| refuse(format!("{e:#}")));
    // The kernel-sensor relay is the guest agent, which init runs from its
    // read-only share: a front door that did not stage it (`nanosb run`
    // without `--exec`, `nanosb apply`) gets it here whenever the `proc`
    // layer is on, in every rootfs mode. Without it the layer cannot run.
    if capture.as_ref().is_some_and(|c| c.kernel_sensor_on())
        && !extra_mounts
            .iter()
            .any(|m| m.tag == runtime::config::AGENT_BIN_MOUNT_TAG)
    {
        match nanosb_host::deploy::stage_exec_agent(&nanosb_host::deploy::agent_bin_dir(
            &sandbox_dir,
        )) {
            Ok(_) => extra_mounts.push(nanosb_host::deploy::agent_bin_mount(&sandbox_dir)),
            Err(e) => {
                if let Some(c) = capture.take() {
                    c.abort();
                }
                refuse(format!(
                    "monitoring layer 'proc' is on but cannot run: the guest agent that \
                     runs the kernel-sensor relay: {e:#}"
                ));
            }
        }
    }
    let mut console_tap = capture.as_ref().and_then(|c| c.console());
    // With monitoring on, the supervisor owns exec.sock and libkrun listens on
    // a private socket next to it (design §6.2); clients see no difference.
    #[allow(unused_mut)]
    let mut boot_config = config.clone();
    #[cfg(not(unix))]
    let mut exec_proxy: Option<exec_proxy::ExecProxy> = None;
    #[cfg(unix)]
    let mut exec_proxy = match (capture.as_mut(), config.vsock_socket.as_deref()) {
        (Some(c), Some(public)) => {
            let public = PathBuf::from(public);
            let raw = exec_proxy::raw_path(&public);
            match c.start_exec_proxy(&public, &raw) {
                Ok(Some(p)) => {
                    boot_config.vsock_socket = Some(raw.to_string_lossy().into_owned());
                    Some(p)
                }
                Ok(None) => None,
                Err(e) => {
                    drop(console_tap.take());
                    if let Some(c) = capture.take() {
                        c.abort();
                    }
                    refuse(format!("{e:#}"));
                }
            }
        }
        _ => None,
    };
    // For what the supervisor itself tells the guest's agent (the time, every
    // minute): no client's traffic, so not in the activity log.
    let guest_sock = boot_config
        .vsock_socket
        .as_ref()
        .map_or_else(|| sandbox_dir.join("exec.sock"), PathBuf::from);
    // Redacts every persisted copy of workload output, monitored or not.
    let log_redactor = match &capture {
        Some(c) => c.redactor(),
        None => activity::seeded_redactor(&sandbox_dir, &config),
    };

    // The sandbox handle is shared with the control-socket handler thread so it
    // can expose ports on demand (e.g. an OAuth callback port). `RuntimeSandbox`
    // is `Send`, so `Arc<Mutex<Option<RuntimeSandbox>>>` is `Send + Sync`. The
    // `Option` lets the owner `take()` the sandbox out for the consuming
    // `destroy()` while the handle stays shared.
    let sandbox: Arc<Mutex<Option<RuntimeSandbox>>> = Arc::new(Mutex::new(None));
    let agent = RuntimeAgent::load();
    // Boot phases go to state.json while `Starting` (see `nanosb_host::supervisor::boot`).
    let recorder = boot_recorder(&sandbox_dir, &state);
    let booted = match first_boot(
        &rt,
        &sandbox,
        &sandbox_dir,
        &agent,
        boot_config,
        extra_mounts.clone(),
        boot_progress_fn(&recorder),
    ) {
        Ok(booted) => booted,
        Err(e) => {
            error!("Failed to start sandbox (next mode): {}", e);
            let phase = {
                let mut rec = lock_recorder(&recorder);
                rec.finish();
                rec.current()
                    .map(|p| p.phase.clone())
                    .unwrap_or_else(|| boot::IMAGE.to_string())
            };
            if let Some(sb) = sandbox.lock().unwrap().take() {
                let _ = rt.block_on(sb.destroy());
            }
            end_monitoring(&mut capture, &mut exec_proxy, &mut console_tap, None);
            write_failed_start(
                &sandbox_dir,
                &state,
                StartFailure {
                    phase,
                    reason: e,
                    disk_damaged: None,
                },
                -1,
            );
            end_start(1);
        }
    };
    #[cfg(windows)]
    drop(support_files);
    let vm_pid = booted.vm_pid;
    if let Some(c) = &capture {
        c.workload_started(&config, vm_pid);
    }
    let monitoring_failed = || capture.as_ref().and_then(|c| c.layer_failure());
    // Logged once: the post-loop check sees the same failure again.
    let unmonitored_logged = std::cell::Cell::new(false);
    // Why the VM ended unmonitored: the guest init stops it when the relay is
    // not ready.
    let ended_unmonitored = || {
        let code = sandbox
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|sb| sb.vm_exit_code())?;
        let e = capture.as_ref()?.vm_ended_on_its_own(code)?;
        if !unmonitored_logged.replace(true) {
            log_unmonitored_end(&args.sandbox_name, code, &e);
        }
        Some(e)
    };
    // A VM that has ended decides itself ([`monitoring_failure_stops`]).
    let unmonitored = || match vm_has_exited(&sandbox) {
        true => ended_unmonitored(),
        false => monitoring_failed(),
    };
    let guest_cap = guest_wait();
    let guest = if stop_asked() {
        GuestWait::Stopped
    } else {
        lock_recorder(&recorder).record(boot::GUEST, None, None, Instant::now());
        wait_for_guest_exec(
            &config,
            &sandbox_dir,
            guest_cap,
            &|| monitoring_failed().is_some() || vm_has_exited(&sandbox),
            &stop_asked,
        )
    };
    lock_recorder(&recorder).finish();
    // The full server takes the connections over from here (the boot
    // server's accept loop passes them on; see `BootServer::finish`); a stop
    // that arrived meanwhile is still in the shared flags.
    boot_ctl.booting.store(false, Ordering::SeqCst);
    let control_conns = boot_server.map(|t| t.finish(&boot_ctl));
    // For a start that ends here: nobody else takes the connections.
    let answer_rest = |conns| boot_control::serve_rest(conns, boot_ctl.clone());
    if guest == GuestWait::Stopped || stop_asked() {
        answer_rest(control_conns);
        info!(
            "Sandbox '{}' was stopped while it started",
            args.sandbox_name
        );
        record_ending(&sandbox_dir, true);
        if let Some(c) = &capture {
            c.vm_stopping();
            c.drain_before_kill(FORCED_DRAIN_WAIT);
        }
        if let Some(sb) = sandbox.lock().unwrap().take() {
            let _ = rt.block_on(sb.destroy());
        }
        end_monitoring(&mut capture, &mut exec_proxy, &mut console_tap, Some(0));
        write_state(
            &sandbox_dir,
            &SupervisorState {
                state: SandboxState::Stopped,
                pid: None,
                exit_code: Some(0),
                exited_at_ms: Some(now_ms()),
                supervisor_pid: None,
                boot: None,
                failure: None,
                ..state.clone()
            },
        );
        end.is_written(&sandbox_dir, 0);
        owed::answer_all();
        cleanup_after_stop(&sandboxes_root(), &sandbox_dir, ephemeral, &started_at);
        end_start(0);
    }
    // A monitoring layer that already failed, or a VM that already ended
    // unmonitored, never reports the sandbox as running.
    if let Some(e) = unmonitored() {
        answer_rest(control_conns);
        error!("Sandbox '{}' failed to start: {e}", args.sandbox_name);
        let failure = monitoring_failure(&e);
        if let Some(sb) = sandbox.lock().unwrap().take() {
            let _ = rt.block_on(sb.destroy());
        }
        let code = MONITORING_FAILED_EXIT;
        end_monitoring(&mut capture, &mut exec_proxy, &mut console_tap, Some(code));
        write_failed_start(&sandbox_dir, &state, failure, code);
        end_start(code);
    }
    if guest == GuestWait::TimedOut {
        answer_rest(control_conns);
        if let Some(c) = &capture {
            c.vm_stopping();
        }
        // A VM that runs but whose agent never answers would be `running`
        // with nothing to talk to: fail the start with a plain reason.
        if let Some(said) = &booted.said {
            said.note_kernel();
        }
        let mut lines = boot_lines(booted.said.as_ref());
        // (Asked for after the lines were read.)
        let ended = sandbox.lock().unwrap().take();
        let ran = ended.as_ref().is_some_and(|sb| sb.workload_ran());
        if let Some(sb) = ended {
            let _ = rt.block_on(sb.destroy());
        }
        if let Some(said) = &booted.said {
            // Now that the VM is gone, its console ends.
            said.read_rest(booted.stderr_read, BOOT_REST);
            lines = said.lines();
        }
        let reason = vm_log::timeout_reason(&lines, guest_cap, ran);
        error!(
            "Sandbox '{}' failed to start: {}",
            args.sandbox_name, reason.text
        );
        end_monitoring(&mut capture, &mut exec_proxy, &mut console_tap, Some(1));
        write_failed_start(&sandbox_dir, &state, reason.failure(boot::GUEST), 1);
        end_start(1);
    }
    // A short workload may end before the agent was asked: that sandbox ran, and
    // goes on below to its end like any other.
    let lines = || {
        if let (Some(said), Ok(rest)) = (&booted.said, booted.stderr_read.try_clone()) {
            said.read_rest(rest, BOOT_REST);
        }
        boot_lines(booted.said.as_ref())
    };
    if let Some((reason, exit_code)) = never_ran(guest, &sandbox, &config, &lines) {
        answer_rest(control_conns);
        // Fail the start at once (not after the guest wait's cap): every
        // front door reads the reason from `state.json`.
        error!(
            "Sandbox '{}' failed to start: {}",
            args.sandbox_name, reason.text
        );
        if let Some(sb) = sandbox.lock().unwrap().take() {
            let _ = rt.block_on(sb.destroy());
        }
        end_monitoring(&mut capture, &mut exec_proxy, &mut console_tap, exit_code);
        write_failed_start(
            &sandbox_dir,
            &state,
            reason.failure(boot::GUEST),
            exit_code.unwrap_or(1),
        );
        end_start(1);
    }
    // Every start that did not reach a ready agent ended above.
    let exec_ready = guest == GuestWait::Ready && config.vsock_socket.is_some();
    if exec_ready {
        work_running(&sandbox_dir, &started_at);
    }
    nanosb_host::deploy::forget_given_up(&sandbox_dir);
    let mut notices = boot_notices(&sandbox, &sandbox_dir, exec_ready);
    if save_only {
        notices.push(
            "Started without its workload, only for its work to be saved when it stops."
                .to_string(),
        );
    }

    // Update state with PID
    let state = SupervisorState {
        sandbox_name: args.sandbox_name.clone(),
        state: SandboxState::Running,
        pid: vm_pid,
        exit_code: None,
        started_at: started_at.clone(),
        config_hash: config_hash.clone(),
        exited_at_ms: None,
        supervisor_pid,
        supervisor_created: supervisor_pid.and(crate::supervisor::own_creation_stamp()),
        boot: None,
        failure: None,
        workload_ended: false,
        notices: notices.clone(),
        exec_ready,
        ending: false,
        ended_unseen: false,
        stop_asked: false,
    };
    write_state(&sandbox_dir, &state);
    nanosb_host::supervisor::disk_swap::told(&sandbox_dir);

    let running_since = Instant::now();

    // Start the timeout clock only now that the VM is running, so image pull,
    // rootfs extraction, and boot time are not charged against the budget.
    // A timeout of 0 means "no timeout" (unlimited).
    let mut deadline = deadline_for(args.timeout_secs);

    // Set up console log file
    let log = ConsoleLog::open(&logs_dir).unwrap_or_else(|e| {
        error!("Failed to open console log: {}", e);
        std::process::exit(1);
    });

    // Shared state between threads
    let scrollback = Arc::new(Mutex::new(ScrollbackRing::new(SCROLLBACK_CAPACITY)));
    let running = Arc::new(AtomicBool::new(true));
    if exec_ready {
        let sandbox = sandbox.clone();
        clock::follow(guest_sock.clone(), running.clone(), move || {
            let guard = sandbox.lock().unwrap_or_else(|e| e.into_inner());
            let pid = guard.as_ref().and_then(|sb| sb.vm_pid());
            pid.is_some_and(proto::process_is_stopped)
        });
    }
    let log = Arc::new(Mutex::new(log));
    let stdin_writer = Arc::new(Mutex::new(booted.stdin_writer));
    let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
    let next_subscriber_id = Arc::new(AtomicU64::new(1));
    let secrets = Arc::new(secrets::SecretStore::new());
    let volumes = Arc::new(volumes::VolumeRegistry::new());
    let exec_session: Arc<Mutex<Option<ExecHandle>>> = Arc::new(Mutex::new(None));
    let restart_requested = Arc::new(AtomicBool::new(false));
    type RestartReply = std::sync::mpsc::Sender<std::result::Result<(), String>>;
    let restart_reply: Arc<Mutex<Option<RestartReply>>> = Arc::new(Mutex::new(None));

    let mut said = booted.said;
    let mut vm_threads = vec![
        spawn_output_reader(
            booted.stdout_read,
            scrollback.clone(),
            log.clone(),
            logs_dir.clone(),
            subscribers.clone(),
            nanosb_protocol::LogSource::Stdout,
            console_tap.clone(),
            log_redactor.clone(),
        ),
        spawn_output_reader(
            console_stderr(booted.stderr_read, said.as_ref()),
            scrollback.clone(),
            log.clone(),
            logs_dir.clone(),
            subscribers.clone(),
            nanosb_protocol::LogSource::Stderr,
            console_tap.clone(),
            log_redactor.clone(),
        ),
    ];

    let _accept_thread = control_conns.map(|conns| {
        let running = running.clone();
        let stop_requested = stop_requested.clone();
        let force_stop = force_stop.clone();
        let scrollback = scrollback.clone();
        let sandbox_dir = sandbox_dir.clone();
        let sandbox_name = args.sandbox_name.clone();
        let started_at = started_at.clone();
        let config_hash = config_hash.clone();
        let stdin_writer = stdin_writer.clone();
        let subscribers = subscribers.clone();
        let next_subscriber_id = next_subscriber_id.clone();
        let secrets = secrets.clone();
        let volumes = volumes.clone();
        let exec_session = exec_session.clone();
        let end = end.clone();
        let restart_requested = restart_requested.clone();
        let restart_reply = restart_reply.clone();
        let sandbox = sandbox.clone();
        // Not joined: it waits for connections until the process exits.
        std::thread::spawn(move || {
            accept_connections(
                conns,
                running,
                stop_requested,
                force_stop,
                &scrollback,
                &sandbox_dir,
                &sandbox_name,
                &started_at,
                &config_hash,
                stdin_writer,
                subscribers,
                next_subscriber_id,
                secrets,
                volumes,
                exec_session,
                end,
                restart_requested,
                restart_reply,
                sandbox,
            );
        })
    });

    let disk_quota_mb = config_disk_quota_mb;
    let mut last_disk_check = Instant::now();
    let mut monitored_paths: Vec<std::path::PathBuf> = vec![sandbox_dir.clone()];
    if let Some(bundle) = sandbox.lock().unwrap().as_ref().unwrap().bundle_path() {
        monitored_paths.push(bundle.clone());
    }
    let mut restart_failed = false;
    // The VM ended without a stop request (workload exit or a VMM crash).
    let mut vm_exited_on_its_own = false;
    // Why a monitoring layer that is on stopped the run (fail closed).
    let mut monitoring_stopped: Option<String> = None;
    // How the host ends the VM, for the kernel sensor's last records.
    let mut host_stop = HostStop::None;
    // The save after a held workload ran ([`runtime::runtime::VmDriver::workload_ended`]).
    // One per run: when the guest was released after it.
    let mut workload_saved: Option<Option<Instant>> = None;
    // Keeps a held guest waiting while any save of it runs (the held one, a
    // Stop's or a Restart's own), from its word until its VM is gone.
    let mut keep_alive: Option<KeepAlive> = None;
    let mut last_hold_look = Instant::now();
    loop {
        if let Some(e) = capture.as_ref().and_then(|c| c.layer_failure()) {
            let vm_exited = !restart_failed && vm_threads.iter().all(|t| t.is_finished());
            if monitoring_failure_stops(vm_exited) {
                // The cause is already in the activity log; the workload
                // must not go on unmonitored, so the VM goes down without a
                // drain.
                error!("Stopping sandbox '{}': {e}", args.sandbox_name);
                monitoring_stopped = Some(e.to_string());
                force_stop.store(true, Ordering::SeqCst);
                break;
            }
            // Otherwise the VM's own exit, handled below, explains the
            // relay's end: the run ends as the workload ended it.
        }
        if stop_requested.load(Ordering::SeqCst) || STOP_SIGNAL.load(Ordering::SeqCst) {
            info!("Stop requested for sandbox '{}'", args.sandbox_name);
            host_stop = if force_stop.load(Ordering::SeqCst) {
                HostStop::Forced
            } else {
                HostStop::Graceful
            };
            break;
        }
        if restart_requested.swap(false, Ordering::SeqCst) {
            info!("Restart requested for sandbox '{}'", args.sandbox_name);
            if let Some(c) = &capture {
                c.vm_stopping();
            }
            resume_vm_for_stop(&sandbox);
            // A Kill asked for meanwhile ends the VM at once.
            let cut = KillWatch::start(&sandbox, &force_stop);
            // A restart is a graceful stop: drain dockerd so its data disk is
            // synced before the VM goes down (the lock is not held meanwhile).
            drain_docker_if_needed(&sandbox, &sandbox_dir, false);
            // Then let the guest init end the workload and drain the relay;
            // a restart whose end was not monitored ends the run instead.
            if let Some(c) = &capture {
                if end_in_guest(c, &vm_threads, &force_stop) {
                    if let Some(e) = c.graceful_end(exit_code_soon(&sandbox)) {
                        error!(
                            "Sandbox '{}' ended unmonitored during a restart: {e}",
                            args.sandbox_name
                        );
                        monitoring_stopped = Some(e.to_string());
                        force_stop.store(true, Ordering::SeqCst);
                        if let Some(tx) = restart_reply.lock().unwrap().take() {
                            let _ = tx.send(Err(format!("monitoring failure: {e}")));
                        }
                        break;
                    }
                } else {
                    // (A Kill that came meanwhile has ended the VM.)
                    c.drain_before_kill(FORCED_DRAIN_WAIT);
                }
            }
            // A new run: the states written for it (Running, error, the
            // final stopped) name it as its Starting state does.
            let ended_run = started_at.clone();
            // A new run: its workload's end is waited for anew.
            let released = workload_saved.take().flatten().map(|t| t.elapsed());
            started_at = restart_run_started_at(&read_current_state(&sandbox_dir), || {
                chrono::Utc::now().to_rfc3339()
            });
            // The save ends the workload, and its guest holds the VM up then.
            let alive = keep_alive.take().or_else(|| keeps_alive(&sandbox));
            // The stop saves the work first (Windows): clients see how far.
            let report = SaveReport::start(&sandbox, &sandbox_dir);
            // The stop below takes a held workload's save for its own.
            if released.is_some() && saves_now(&sandbox, released, false) {
                let saver = sandbox.lock().unwrap().as_ref().and_then(|sb| sb.saver());
                if let Some(saver) = saver {
                    saver.save(false, &|| force_stop.load(Ordering::SeqCst));
                }
            }
            {
                let mut guard = sandbox.lock().unwrap();
                if let Some(sb) = guard.as_mut() {
                    let _ = rt.block_on(sb.stop());
                }
            }
            drop(report);
            for t in vm_threads.drain(..) {
                let _ = t.join();
            }
            drop(cut);
            let undone = left_undone(&sandbox, &notices);
            // Its own save is over and its VM gone: no more keep-alive.
            drop(alive);
            record_work_of(&sandbox, &sandbox_dir, &ended_run, false);
            if stop_requested.load(Ordering::SeqCst) {
                // Stopped or killed instead: nothing boots again.
                continue;
            }
            *exec_session.lock().unwrap() = None;
            restore_docker_data_disk(&config, &sandbox_dir);
            if let Some(c) = &capture {
                c.vm_rebooting();
            }
            // The restart's Starting state, with how far the boot got.
            let starting = read_current_state(&sandbox_dir);
            let restart_boot = (starting.state == SandboxState::Starting)
                .then(|| boot_progress_fn(&boot_recorder(&sandbox_dir, &starting)));
            let report = move |ev: runtime::BootEvent| {
                if let Some(f) = &restart_boot {
                    f(ev);
                }
            };
            let outcome = match boot_existing(
                &rt,
                &sandbox,
                &sandbox_dir,
                &agent,
                &config,
                extra_mounts.clone(),
                &report,
            ) {
                Ok(booted) => {
                    if let Some(c) = &capture {
                        c.vm_started(booted.vm_pid);
                    }
                    *stdin_writer.lock().unwrap() = booted.stdin_writer;
                    said = booted.said;
                    vm_threads = vec![
                        spawn_output_reader(
                            booted.stdout_read,
                            scrollback.clone(),
                            log.clone(),
                            logs_dir.clone(),
                            subscribers.clone(),
                            nanosb_protocol::LogSource::Stdout,
                            console_tap.clone(),
                            log_redactor.clone(),
                        ),
                        spawn_output_reader(
                            console_stderr(booted.stderr_read, said.as_ref()),
                            scrollback.clone(),
                            log.clone(),
                            logs_dir.clone(),
                            subscribers.clone(),
                            nanosb_protocol::LogSource::Stderr,
                            console_tap.clone(),
                            log_redactor.clone(),
                        ),
                    ];
                    // A VM that exits here is seen by the loop below, and so
                    // is a stop asked for meanwhile.
                    let guest = wait_for_guest_exec(
                        &config,
                        &sandbox_dir,
                        guest_wait(),
                        &|| monitoring_failed().is_some() || vm_has_exited(&sandbox),
                        &|| {
                            stop_requested.load(Ordering::SeqCst)
                                || STOP_SIGNAL.load(Ordering::SeqCst)
                        },
                    );
                    let exec_ready = guest == GuestWait::Ready && config.vsock_socket.is_some();
                    if exec_ready {
                        work_running(&sandbox_dir, &started_at);
                    }
                    // What the stop before it left undone, then this boot's.
                    notices = undone;
                    notices.extend(boot_notices(&sandbox, &sandbox_dir, exec_ready));
                    let state = SupervisorState {
                        sandbox_name: args.sandbox_name.clone(),
                        state: SandboxState::Running,
                        pid: booted.vm_pid,
                        exit_code: None,
                        started_at: started_at.clone(),
                        config_hash: config_hash.clone(),
                        exited_at_ms: None,
                        supervisor_pid,
                        supervisor_created: supervisor_pid
                            .and(crate::supervisor::own_creation_stamp()),
                        boot: None,
                        failure: None,
                        workload_ended: false,
                        notices: notices.clone(),
                        exec_ready,
                        ending: false,
                        ended_unseen: false,
                        stop_asked: false,
                    };
                    let lines = || {
                        // The readers have what the VM that ended left.
                        let until = Instant::now() + BOOT_REST;
                        while said.is_some()
                            && !vm_threads.iter().all(|t| t.is_finished())
                            && Instant::now() < until
                        {
                            std::thread::sleep(Duration::from_millis(10));
                        }
                        boot_lines(said.as_ref())
                    };
                    // As at the first start: a sandbox whose monitoring already
                    // failed is never reported as running. The loop ends it.
                    if let Some(e) = unmonitored() {
                        Err(format!("monitoring failure: {e}"))
                    } else if let Some((reason, exit_code)) =
                        never_ran(guest, &sandbox, &config, &lines)
                    {
                        // As at the first start: it did not come back.
                        error!(
                            "Failed to restart sandbox '{}': {}",
                            args.sandbox_name, reason.text
                        );
                        let said = reason.text.clone();
                        let failure = reason.failure(boot::GUEST);
                        let live = live_notices();
                        write_failed_start(&sandbox_dir, &state, failure, exit_code.unwrap_or(1));
                        drop(live);
                        restart_failed = true;
                        Err(said)
                    } else {
                        let live = live_notices();
                        write_state(&sandbox_dir, &state);
                        nanosb_host::supervisor::disk_swap::told(&sandbox_dir);
                        drop(live);
                        deadline = deadline_for(args.timeout_secs);
                        restart_failed = false;
                        Ok(())
                    }
                }
                Err(e) => {
                    error!("Failed to restart sandbox '{}': {}", args.sandbox_name, e);
                    let _live = live_notices();
                    write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
                    restart_failed = true;
                    Err(e)
                }
            };
            if let Some(tx) = restart_reply.lock().unwrap().take() {
                let _ = tx.send(outcome);
            }
            continue;
        }
        if restart_failed {
            // Nothing runs, and `state.json` says why. The next start, on a
            // new disk perhaps, needs this one to be gone.
            info!("Sandbox '{}' did not come back", args.sandbox_name);
            break;
        }
        // Windows' isolated workspace: the workload ended and the guest
        // holds the VM up for the save. Looked at once a second; a new word
        // from the guest (its boot writes it once the workload really ended)
        // is acted on again. Without the sandbox's lock.
        if last_hold_look.elapsed() >= HOLD_LOOK {
            last_hold_look = Instant::now();
            let ended = sandbox
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|sb| sb.workload_ended());
            if let (Some((code, _)), None) = (ended, workload_saved) {
                info!(
                    "Workload of '{}' ended ({code}); saving its work",
                    args.sandbox_name
                );
                keep_alive = keeps_alive(&sandbox);
                let released = save_held_work(
                    &sandbox,
                    &sandbox_dir,
                    &|| {
                        stop_requested.load(Ordering::SeqCst)
                            || force_stop.load(Ordering::SeqCst)
                            || restart_requested.load(Ordering::SeqCst)
                    },
                    &|| force_stop.load(Ordering::SeqCst),
                );
                workload_saved = Some(released.then(Instant::now));
                if released {
                    keep_alive = None;
                }
            }
        }
        if vm_threads.iter().all(|t| t.is_finished()) {
            info!("VM exited for sandbox '{}'", args.sandbox_name);
            vm_exited_on_its_own = true;
            break;
        }
        if deadline.is_some_and(|d| Instant::now() > d) {
            warn!(
                "Sandbox '{}' timed out after {}s, stopping VM",
                args.sandbox_name, args.timeout_secs
            );
            host_stop = HostStop::Forced;
            break;
        }
        if let Some(quota_mb) = disk_quota_mb {
            if last_disk_check.elapsed() >= Duration::from_secs(30) {
                last_disk_check = Instant::now();
                let used_mb = monitored_paths
                    .iter()
                    .map(|p| dir_size_skipping(p, QUOTA_EXEMPT_FILES))
                    .sum::<u64>()
                    / 1024
                    / 1024;
                if used_mb > quota_mb {
                    warn!(
                        "Sandbox '{}' exceeded disk quota ({} MiB > {} MiB); stopping VM",
                        args.sandbox_name, used_mb, quota_mb
                    );
                    host_stop = HostStop::Forced;
                    break;
                }
            }
        }
        // Short: the VM's exit is noticed here (and reported to `nanosb run`).
        std::thread::sleep(Duration::from_millis(25));
    }

    // How long ago a held guest was released, as its VM ended or was told to.
    let released = workload_saved.flatten().map(|t| t.elapsed());

    // Cleanup
    // The accept loop keeps running so late clients are answered and the
    // endpoint lives until teardown ends; see `serve_control_endpoint`.
    // (Here also when the program ended by itself: that nobody asked for.)
    let asked = stop_requested.load(Ordering::SeqCst) || STOP_SIGNAL.load(Ordering::SeqCst);
    record_ending(&sandbox_dir, asked);
    running.store(false, Ordering::SeqCst);
    if let Some(c) = &capture {
        c.vm_stopping();
    }
    if let Some(tx) = restart_reply.lock().unwrap().take() {
        let _ = tx.send(Err("sandbox is stopping".to_string()));
    }
    let force = force_stop.load(Ordering::SeqCst);
    // A Kill asked for during a graceful stop ends the VM at once, and with it
    // everything below that waits for the guest.
    let cut = (!force).then(|| KillWatch::start(&sandbox, &force_stop));
    // A paused VM can neither answer the drain exec nor act on SIGTERM.
    resume_vm_for_stop(&sandbox);
    // Drain dockerd first so its data disk is cleanly synced before the VM goes
    // down. Skipped on a forced stop/kill or when the guest agent is unreachable.
    drain_docker_if_needed(&sandbox, &sandbox_dir, force || restart_failed);
    // The kernel sensor's last records: a graceful stop lets the guest init
    // end the workload (its own drain runs); a forced one asks the relay to
    // drain now. A monitoring-failure stop does not wait.
    if let Some(c) = &capture {
        match host_stop {
            HostStop::Graceful => {
                if end_in_guest(c, &vm_threads, &force_stop) {
                    // Monitored to the end only with the final heartbeat.
                    if let Some(e) = c.graceful_end(exit_code_soon(&sandbox)) {
                        error!(
                            "Sandbox '{}' ended unmonitored during a graceful stop: {e}",
                            args.sandbox_name
                        );
                        monitoring_stopped = Some(e.to_string());
                    }
                } else {
                    c.drain_before_kill(FORCED_DRAIN_WAIT);
                }
            }
            HostStop::Forced => c.drain_before_kill(FORCED_DRAIN_WAIT),
            HostStop::None => {}
        }
    }
    // On Windows the work is on the guest's disk alone: it goes to the
    // project first, as the host's clone does elsewhere. Without the
    // sandbox's lock, so that status and the like answer meanwhile. A Kill has
    // little time for it, and a second Kill ends it; a Kill ends a Stop's.
    // Clients see how far it got, and wait while it moves on.
    let report = SaveReport::start(&sandbox, &sandbox_dir);
    if !restart_failed && saves_now(&sandbox, released, vm_exited_on_its_own) {
        let saver = sandbox.lock().unwrap().as_ref().and_then(|sb| sb.saver());
        // The save ends the workload, and its guest holds the VM up then.
        if keep_alive.is_none() {
            keep_alive = keeps_alive(&sandbox);
        }
        if let Some(saver) = saver {
            let kills = KILLS.load(Ordering::SeqCst);
            match force {
                true => saver.save(true, &|| KILLS.load(Ordering::SeqCst) > kills),
                false => saver.save(false, &|| force_stop.load(Ordering::SeqCst)),
            }
        }
    }
    // (Not for a layer that failed: the workload goes on unmonitored meanwhile.)
    if force && !restart_failed && monitoring_stopped.is_none() {
        notices.extend(flush_guest_before_kill(&sandbox, &sandbox_dir));
    }
    {
        let mut guard = sandbox.lock().unwrap();
        if let Some(sb) = guard.as_mut() {
            if force {
                if let Some(runtime) = sb.runtime_ref() {
                    if let Err(e) = runtime.stop_vm(sb.id(), StopKind::Force) {
                        tracing::warn!("force kill failed for '{}': {e}", args.sandbox_name);
                    }
                }
            }
            let _ = rt.block_on(sb.stop());
        }
    }
    drop(report);
    // Both have what the VM said, unless something else holds their pipes.
    let until = Instant::now() + BOOT_REST.max(Duration::from_secs(5));
    while !vm_threads.iter().all(|t| t.is_finished()) && Instant::now() < until {
        std::thread::sleep(Duration::from_millis(5));
    }
    // Who follows the log gets its last lines, and that it is over.
    end.log.store(true, Ordering::SeqCst);
    drop(cut);
    // The stop's own save is over, and the VM gone.
    drop(keep_alive);
    // Whether its work is all in the project: a remove asks first otherwise.
    record_work_of(&sandbox, &sandbox_dir, &started_at, vm_exited_on_its_own);
    // What the stop itself left undone: the disks' last writes, the
    // workspace's last save.
    for n in guest_text::clean_all(
        sandbox
            .lock()
            .unwrap()
            .as_ref()
            .map(|sb| sb.boot_notices())
            .unwrap_or_default(),
    ) {
        if !notices.contains(&n) {
            notices.push(n);
        }
    }

    // Give the boot thread a moment to record the VM exit code, then read it.
    let mut vm_exit_code = None;
    for _ in 0..20 {
        if let Some(code) = sandbox.lock().unwrap().as_ref().unwrap().vm_exit_code() {
            vm_exit_code = Some(code);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }

    // Before the VM's own folder goes, with its log.
    let last_lines = match vm_exited_on_its_own {
        true => boot_lines(said.as_ref()),
        false => Vec::new(),
    };
    let workload_ended = vm_exited_on_its_own
        && sandbox
            .lock()
            .unwrap()
            .as_ref()
            .is_some_and(|sb| sb.workload_ran());
    // A sandbox without an exec channel is not waited for when it starts, or
    // restarts: a boot that failed, or crashed, is told here.
    let asked = !vm_exited_on_its_own || config.vsock_socket.is_some() || save_only;
    let unrun = match asked {
        true => None,
        false => {
            let lines = || last_lines.clone();
            never_ran(GuestWait::VmExited, &sandbox, &config, &lines).map(|(reason, _)| reason)
        }
    };
    if let Some(sb) = sandbox.lock().unwrap().take() {
        let _ = rt.block_on(sb.destroy());
    }

    // A VM that ended on its own was monitored to its end only if the
    // kernel-sensor relay sent its final drain (proc layer on): otherwise
    // the guest init stopped it (exit 122), or it ended past init's drain
    // (a reboot from the workload). That is a monitoring failure.
    if vm_exited_on_its_own && monitoring_stopped.is_none() {
        let code = vm_exit_code.unwrap_or(255);
        if let Some(e) = capture.as_ref().and_then(|c| c.vm_ended_on_its_own(code)) {
            if !unmonitored_logged.get() {
                log_unmonitored_end(&args.sandbox_name, code, &e);
            }
            monitoring_stopped = Some(e.to_string());
        }
    }
    // Its cause is told below, rather than what the VM's status looks like.
    let unrun = unrun.filter(|_| monitoring_stopped.is_none());
    if let Some(why) = &monitoring_stopped {
        notices.push(format!("The sandbox was stopped: {why}"));
    }

    // A VM that ended on its own reports its status; a requested stop
    // (graceful or kill, on every OS) records 0. See `final_exit_code`.
    let exit_code = final_exit_code(vm_exited_on_its_own, vm_exit_code);
    // A start or restart that failed is no clean end, whatever the VM says.
    let exit_code = match (restart_failed || unrun.is_some(), exit_code) {
        (true, 0) => 1,
        (_, code) => code,
    };
    if vm_exited_on_its_own && exit_code > 128 && exit_code != 255 {
        warn!(
            "VM for sandbox '{}' died from signal {}",
            args.sandbox_name,
            exit_code - 128
        );
    }

    end_monitoring(
        &mut capture,
        &mut exec_proxy,
        &mut console_tap,
        Some(exit_code),
    );
    // The activity log keeps the VM's own status; the run failed, whatever
    // that status was.
    let exit_code = if monitoring_stopped.is_some() {
        MONITORING_FAILED_EXIT
    } else {
        exit_code
    };

    broadcast_exit(&subscribers, exit_code);

    // A caller may have removed the sandbox (and a new supervisor taken the
    // name) while this teardown ran: then the directory is no longer ours and
    // the files below belong to the new owner.
    let owned = owns_sandbox_dir(&sandbox_dir);
    if !owned {
        warn!(
            "sandbox dir {} was taken over during teardown; leaving it alone",
            sandbox_dir.display()
        );
    }

    // Teardown is done: only now does the control endpoint go away. The
    // accept thread still holds the listener, so remove the endpoint
    // explicitly, and only while it is still this supervisor's.
    if owned {
        if let Some(b) = &bound {
            b.remove_if_ours(&sandbox_dir);
        }
        let _ = std::fs::remove_file(sandbox_dir.join("supervisor.pid"));
    }

    let run = started_at.clone();
    let mut how = match restart_failed || monitoring_stopped.is_some() {
        true => SandboxState::Error,
        false => SandboxState::Stopped,
    };
    // A failed restart leaves the real `error` state in place; do not overwrite
    // it with a `stopped` state that would hide the failure.
    if owned && !restart_failed {
        let live = live_notices();
        notices.extend(live.texts.iter().cloned());
        let notices = guest_text::clean_all(notices);
        let final_state = SupervisorState {
            sandbox_name: args.sandbox_name.clone(),
            state: if monitoring_stopped.is_some() {
                SandboxState::Error
            } else {
                SandboxState::Stopped
            },
            pid: None,
            exit_code: Some(exit_code),
            started_at,
            config_hash,
            exited_at_ms: Some(now_ms()),
            // The owner is exiting: drop it so a later PID reuse can't read as running.
            supervisor_pid: None,
            // (Its stamp stays: it tells whose end this is.)
            supervisor_created: crate::supervisor::own_creation_stamp(),
            boot: None,
            failure: None,
            workload_ended,
            notices,
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        match unrun {
            Some(reason) => {
                error!(
                    "Sandbox '{}' failed to start: {}",
                    args.sandbox_name, reason.text
                );
                let failure = reason.failure(boot::GUEST);
                write_failed_start(&sandbox_dir, &final_state, failure, exit_code);
                how = SandboxState::Error;
            }
            None => write_state(&sandbox_dir, &final_state),
        }
    }

    // Everyone who was asking gets the answer before the process exits (bounded:
    // a client may not read it).
    end.is(how, exit_code);
    owed::answer_all();

    if owned {
        // One who still waits for this start reads the state a few times a
        // second: a workload that was over at once must have been seen.
        // One who waits for its end, and found no supervisor to ask, a hundred.
        if ephemeral {
            let seen = match running_since.elapsed() < Duration::from_secs(1) {
                true => 500,
                false => 100,
            };
            std::thread::sleep(Duration::from_millis(seen));
        }
        cleanup_after_stop(&sandboxes_root(), &sandbox_dir, ephemeral, &run);
    }

    // (A Windows pipe takes connections until the process ends.)
    owed::answer_all();
    std::process::exit(exit_code);
}

/// The failure of a start that a monitoring layer refused or ended.
fn monitoring_failure(why: &impl std::fmt::Display) -> StartFailure {
    StartFailure {
        phase: boot::VM.to_string(),
        reason: format!("activity monitoring: {why}"),
        disk_damaged: None,
    }
}

/// Stop the exec channel's proxy and close the activity log, once the VM is
/// gone. `exit_code`: the workload's; `None` when it never started.
fn end_monitoring(
    capture: &mut Option<activity::Capture>,
    exec_proxy: &mut Option<exec_proxy::ExecProxy>,
    console_tap: &mut Option<activity::ConsoleTap>,
    exit_code: Option<i32>,
) {
    if let Some(p) = exec_proxy.take() {
        p.stop();
    }
    // The console recorder ends with its last tap.
    drop(console_tap.take());
    match (capture.take(), exit_code) {
        (Some(c), Some(code)) => c.finish(code),
        (Some(c), None) => c.abort(),
        (None, _) => {}
    }
}

/// Log a VM's own end that the collector reads as a monitoring failure.
fn log_unmonitored_end(name: &str, code: i32, e: &impl std::fmt::Display) {
    if code == runtime::MONITOR_STOP_EXIT {
        error!("Sandbox '{name}' stopped by the guest init: {e}");
    } else {
        error!("Sandbox '{name}' ended without the kernel sensor's final drain: {e}");
    }
}

/// The end of the sandbox, for the clients that wait for it or follow its log.
#[derive(Default)]
pub struct End {
    /// The VM is gone: nothing more is written to the log.
    log: AtomicBool,
    /// The answer to a `wait`, once the end is written down.
    how: Mutex<Option<nanosb_protocol::Response>>,
}

impl End {
    pub fn log_ended(&self) -> bool {
        self.log.load(Ordering::SeqCst)
    }

    fn is(&self, state: SandboxState, exit_code: i32) {
        *self.how.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(nanosb_protocol::Response::Wait {
                exit_code,
                exited_at_ms: now_ms(),
                state: proto::map_state(state),
            });
    }

    /// The start in `sandbox_dir` ended with `code`, and its state says how, unless
    /// that could not be written.
    fn is_written(&self, sandbox_dir: &Path, code: i32) {
        self.log.store(true, Ordering::SeqCst);
        let state = written_state(sandbox_dir).filter(|s| !s.state.is_active());
        let (state, code) = match (state, code) {
            (Some(s), _) => (s.state, s.exit_code.unwrap_or(255)),
            (None, 0) => (SandboxState::Stopped, 0),
            (None, code) => (SandboxState::Error, code),
        };
        if self.how.lock().is_ok_and(|how| how.is_none()) {
            self.is(state, code);
        }
    }

    /// Whether this run is over and the sandbox was started again since: a request that
    /// still reaches this process is meant for the new run.
    fn is_past(&self, sandbox_dir: &Path) -> bool {
        self.how.lock().is_ok_and(|how| how.is_some())
            && written_state(sandbox_dir).is_some_and(|s| s.state.is_active())
    }

    /// The state to tell a client. The folder of a sandbox that is being removed
    /// goes when its end is written down, just before `how` is said: that is asked
    /// then, as a file that is gone would read as an `error`.
    fn state(&self, sandbox_dir: &Path) -> SupervisorState {
        if let Some(state) = written_state(sandbox_dir) {
            return reconcile(state);
        }
        let state = read_current_state(sandbox_dir);
        match self.wait(sandbox_dir, Some(1)) {
            nanosb_protocol::Response::Wait {
                exit_code,
                exited_at_ms,
                state: how,
            } => SupervisorState {
                state: match how {
                    nanosb_protocol::SandboxState::Stopped => SandboxState::Stopped,
                    _ => SandboxState::Error,
                },
                exit_code: Some(exit_code),
                exited_at_ms: Some(exited_at_ms),
                ..state
            },
            _ => state,
        }
    }

    /// Wait until the sandbox is over (`stopped` or `error`) and answer how it
    /// ended; `timeout` once `timeout_secs` have passed. A restart in place is no
    /// end. Not only `state.json` is asked: that is gone with a sandbox that was
    /// removed, and is somebody else's once it was started again.
    pub fn wait(&self, sandbox_dir: &Path, timeout_secs: Option<u64>) -> nanosb_protocol::Response {
        // (A limit beyond all time is none.)
        let deadline =
            timeout_secs.and_then(|s| Instant::now().checked_add(Duration::from_secs(s)));
        loop {
            if let Some(how) = self.how.lock().unwrap_or_else(|e| e.into_inner()).clone() {
                return how;
            }
            let state = written_state(sandbox_dir).map(reconcile);
            if let Some(state) = state.filter(|s| !s.state.is_active()) {
                return nanosb_protocol::Response::Wait {
                    exit_code: state.exit_code.unwrap_or(255),
                    exited_at_ms: state.exited_at_ms.unwrap_or_else(now_ms),
                    state: proto::map_state(state.state),
                };
            }
            if deadline.is_some_and(|d| Instant::now() >= d) {
                return nanosb_protocol::Response::Error(nanosb_protocol::ProtocolError::new(
                    nanosb_protocol::ErrorCode::Timeout,
                    "wait timed out",
                ));
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }
}

/// The config hash a supervisor records in `state.json`: the config hash
/// plus a keyed digest of the full env (config + boot env) under the
/// sandbox's `env.salt`, when it has one. Never the env values.
fn recorded_config_hash(
    config_json: &str,
    env: &std::collections::HashMap<String, String>,
    sandbox_dir: &Path,
) -> String {
    let salt = nanosb_host::apply::read_env_salt(sandbox_dir);
    nanosb_host::apply::recorded_hash(config_json, env, salt.as_ref())
}

/// How long a supervisor waits for the guest exec agent of a VM that runs.
/// The default; `NANOSB_GUEST_WAIT_SECS` overrides it ([`guest_wait`]).
const GUEST_WAIT: Duration = Duration::from_secs(90);

/// The env var that overrides [`GUEST_WAIT`] (whole seconds, > 0).
const GUEST_WAIT_ENV: &str = "NANOSB_GUEST_WAIT_SECS";

/// How long to wait for the guest agent: `NANOSB_GUEST_WAIT_SECS` when it
/// is a positive whole number of seconds, else [`GUEST_WAIT`] (an invalid
/// value is logged and ignored).
fn guest_wait() -> Duration {
    guest_wait_from(std::env::var(GUEST_WAIT_ENV).ok().as_deref())
}

fn guest_wait_from(value: Option<&str>) -> Duration {
    match value.map(str::trim) {
        None | Some("") => GUEST_WAIT,
        Some(v) => match v.parse::<u64>() {
            Ok(secs) if secs > 0 => Duration::from_secs(secs),
            _ => {
                warn!(
                    "{GUEST_WAIT_ENV}={v:?} is not a positive number of seconds; using {} s",
                    GUEST_WAIT.as_secs()
                );
                GUEST_WAIT
            }
        },
    }
}

/// How [`wait_for_guest_exec`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum GuestWait {
    /// The exec agent answers (or the sandbox has none).
    Ready,
    /// The VM runs but its agent did not answer within the cap.
    TimedOut,
    /// The VM exited first: the start failed.
    VmExited,
    /// A stop was asked for (control socket or signal) while it waited.
    Stopped,
}

/// Whether `sandbox_dir` still belongs to this supervisor: its `state.json`
/// exists and names no other supervisor process.
fn owns_sandbox_dir(sandbox_dir: &Path) -> bool {
    let me = std::process::id() as i32;
    std::fs::read_to_string(sandbox_dir.join("state.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<SupervisorState>(&s).ok())
        .is_some_and(|st| st.supervisor_pid.is_none_or(|pid| pid == me))
}

/// The exit code a supervisor records for its sandbox.
///
/// `recorded` is the VM process status (`128 + signal` for a signal death).
/// When the VM ended on its own, that status is the truth: a crash (e.g.
/// `134` for SIGABRT) must not be reported as a clean `0`, and an unknown
/// status is `255`. When the stop was requested, the VMM is expected to die
/// from our own signal, so a signal death stays `0`.
fn final_exit_code(vm_exited_on_its_own: bool, recorded: Option<i32>) -> i32 {
    match (vm_exited_on_its_own, recorded) {
        (true, Some(code)) => code,
        (true, None) => 255,
        (false, Some(code)) if code < 128 => code,
        (false, _) => 0,
    }
}

/// Guest-side script that drains dockerd before the VM shuts down.
///
/// `stopped` is written to the status file BEFORE sending TERM: the guest's
/// dockerd supervisor thread is blocked in `wait()` on the still-live daemon,
/// and when it exits that thread reads `stopped` and does not restart it. The
/// status file is replaced atomically through a temp name private to this script.
/// A missing/empty pidfile or a dead pid skips the kill and wait; `sync` always
/// runs. The Docker data disk is then unmounted (or, if still busy, remounted
/// read-only) so its ext4 journal is clean and the next boot needs no
/// recovery. The script always exits 0. POSIX sh + busybox-safe commands only.
const DRAIN_TEMPLATE: &str = r#"STATUS=@STATUS@
mkdir -p @STATUS_DIR@
printf '%s' '{"state":"stopped","restarts":0,"updated_ms":0}' > "$STATUS.drain.$$" \
  && mv -f "$STATUS.drain.$$" "$STATUS"
PID=$(cat @PIDFILE@ 2>/dev/null)
if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
  kill -TERM "$PID" 2>/dev/null
  i=0
  while [ "$i" -lt 15 ] && kill -0 "$PID" 2>/dev/null; do
    sleep 1
    i=$((i + 1))
  done
fi
sync
umount @DATA@ 2>/dev/null || mount -o remount,ro @DATA@ 2>/dev/null
exit 0
"#;

/// Render the drain script for the given status file, pidfile and Docker data
/// root. Production uses [`docker_drain_script`] (the guest paths); tests render
/// it against temp paths.
pub fn drain_script(status_path: &str, pidfile: &str, data_root: &str) -> String {
    let status_dir = std::path::Path::new(status_path)
        .parent()
        .and_then(|p| p.to_str())
        .unwrap_or("/");
    DRAIN_TEMPLATE
        .replace("@STATUS_DIR@", status_dir)
        .replace("@STATUS@", status_path)
        .replace("@PIDFILE@", pidfile)
        .replace("@DATA@", data_root)
}

/// The production drain script (guest paths).
fn docker_drain_script() -> String {
    drain_script(
        runtime::config::DOCKER_STATUS_PATH,
        "/run/docker.pid",
        "/var/lib/docker",
    )
}

/// Cap on the drain script inside the guest.
const DOCKER_DRAIN_SCRIPT_TIMEOUT_SECS: u64 = 20;

/// Upper bound for the drain exec round trip (script itself is capped above).
const DOCKER_DRAIN_IO_TIMEOUT: Duration = Duration::from_secs(25);

/// Time a graceful stop needs at most once any drain is done: the longest
/// stop of any OS (`stop_budget_secs`, Windows' 45 s) plus a margin, the same
/// on every OS as `nanosb apply`'s wait.
const STOP_BASE_WAIT: Duration =
    Duration::from_secs(nanosb_protocol::exec_v2::stop_budget_secs(true) + 5);

/// How long a client must wait for a graceful stop to reach a terminal state:
/// the worst-case dockerd drain plus the normal stop time.
pub const GRACEFUL_STOP_WAIT: Duration =
    Duration::from_secs(DOCKER_DRAIN_IO_TIMEOUT.as_secs() + STOP_BASE_WAIT.as_secs());

/// Whether a stop should drain dockerd first: Docker is enabled, the stop is
/// graceful (not `--force`/kill), and the guest exec agent is reachable.
fn should_drain_docker(config: &SandboxConfig, force: bool, exec_available: bool) -> bool {
    config.docker.as_ref().is_some_and(|d| d.enabled) && !force && exec_available
}

/// Grow the Docker data disk back to `docker.data_size_bytes` before every
/// boot: the supervisor's first boot and an in-place re-boot. A guest discard that reaches the end of the raw image is
/// applied by libkrun's block backend (imago) as a host `truncate` — and
/// `mkfs.ext4` discards the whole device on first boot — so the image can come
/// back shorter than the ext4 inside it, which then fails to mount with "bad
/// geometry". `nanosb apply` regrows it in `create_docker_data_image`, but a
/// respawn from deploy.json and an in-place restart do not. The regrown tail reads as zeroes, which
/// is what the discard promised. No-op without Docker.
fn restore_docker_data_disk(config: &SandboxConfig, sandbox_dir: &Path) {
    if let Err(e) = nanosb_host::deploy::create_docker_data_image(config, sandbox_dir) {
        warn!("failed to restore the Docker data disk size: {}", e);
    }
}

/// Resume a possibly paused (SIGSTOPped) VMM before stopping it. A stopped VMM
/// defers SIGTERM and cannot serve the dockerd drain exec, so without this a
/// graceful stop stalls for the full kill timeout and skips the drain.
/// Harmless when the VM is running.
fn resume_vm_for_stop(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>) {
    let mut guard = sandbox.lock().unwrap();
    if let Some(sb) = guard.as_mut() {
        if let Some(runtime) = sb.runtime_ref() {
            let _ = runtime.resume(sb.id());
        }
    }
}

/// While it lives, a Kill (`force_stop`) ends the sandbox's VM at once. What a
/// graceful stop waits for (dockerd's drain, the guest's sync, the VM's own
/// exit) ends with it.
struct KillWatch(Arc<AtomicBool>);

impl KillWatch {
    fn start(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>, force_stop: &Arc<AtomicBool>) -> Self {
        let pid = sandbox
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|sb| sb.runtime_ref()?.vm_pid(sb.id()));
        Self::of(pid, force_stop.clone())
    }

    fn of(pid: Option<i32>, force_stop: Arc<AtomicBool>) -> Self {
        // Held by its start time: a process that gets the pid after the VM
        // ended is never signalled.
        let vm = pid.and_then(|p| nanosb_platform::process::ProcessHandle::open(p).ok());
        let done = Arc::new(AtomicBool::new(false));
        let over = done.clone();
        std::thread::spawn(move || {
            while !over.load(Ordering::SeqCst) {
                if force_stop.load(Ordering::SeqCst) {
                    info!("killed during a graceful stop");
                    if let Some(vm) = &vm {
                        let _ = vm.terminate(StopKind::Force);
                    }
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Self(done)
    }
}

impl Drop for KillWatch {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// Whether a held guest is released after its save: not after a save that a
/// Stop or Restart ended, whose own save is still to come; after a Kill, which
/// ends the VM anyway.
fn releases(cancelled: bool, killed: bool) -> bool {
    !cancelled || killed
}

/// Whether the end of a run saves the sandbox's work (Windows): not again after
/// a held workload's save. `released`: how long ago the guest was released after
/// that one, `saved`: it brought everything, `ended`: the VM ended by itself.
///
/// A released guest is on its way out: a second save would find it gone and
/// record a failure over the complete one. However long it takes: a complete save
/// ended every program there before its last part, and held the disks.
fn saves_at_end(released: Option<Duration>, saved: bool, ended: bool) -> bool {
    match released {
        // Also where a Stop came while it was finished off, and the guest is still held.
        _ if saved => false,
        Some(_) if ended => false,
        _ => true,
    }
}

/// [`saves_at_end`] of `sandbox` now.
fn saves_now(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    released: Option<Duration>,
    ended: bool,
) -> bool {
    let work = sandbox
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|sb| sb.work_state());
    let saved = matches!(work, Some(runtime::runtime::WorkState::Saved { .. }));
    saves_at_end(released, saved, ended)
}

/// Tells a held guest every 2 s that a save of it goes on, until dropped.
struct KeepAlive {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

/// A [`KeepAlive`] for `sandbox`.
fn keeps_alive(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>) -> Option<KeepAlive> {
    let saver = sandbox.lock().unwrap().as_ref().and_then(|sb| sb.saver());
    saver.map(KeepAlive::start)
}

impl KeepAlive {
    fn start(saver: runtime::runtime::WorkSaver) -> Self {
        Self::every(Duration::from_secs(2), move || {
            saver.signal(runtime::runtime::HoldSignal::Saving)
        })
    }

    fn every(each: Duration, say: impl Fn() + Send + 'static) -> Self {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let thread = std::thread::spawn(move || {
            while !flag.load(Ordering::SeqCst) {
                say();
                let until = Instant::now() + each;
                while Instant::now() < until && !flag.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for KeepAlive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Tells every client how far a save of the sandbox's work got while one runs
/// (`save-progress.json`, [`nanosb_host::supervisor::save_progress`]), so
/// they wait for a save that moves on; removed when dropped.
struct SaveReport {
    stop: Arc<std::sync::atomic::AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    dir: PathBuf,
}

impl SaveReport {
    fn start(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>, dir: &Path) -> Option<Self> {
        let saver = sandbox.lock().unwrap().as_ref().and_then(|sb| sb.saver())?;
        Some(Self::every(dir, Duration::from_millis(500), move || {
            saver.moved()
        }))
    }

    fn every(dir: &Path, each: Duration, moved: impl Fn() -> Option<u64> + Send + 'static) -> Self {
        use nanosb_host::supervisor::save_progress::{self as progress, SaveProgress};
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = stop.clone();
        let at = dir.to_path_buf();
        let thread = std::thread::spawn(move || {
            let mut last: Option<SaveProgress> = None;
            while !flag.load(Ordering::SeqCst) {
                match moved() {
                    Some(bytes) => {
                        let now = progress::now_ms();
                        let next = match last {
                            Some(p) if p.moved_bytes == bytes => p,
                            Some(p) => SaveProgress {
                                moved_bytes: bytes,
                                moved_ms: now,
                                ..p
                            },
                            None => SaveProgress {
                                started_ms: now,
                                moved_bytes: bytes,
                                moved_ms: now,
                            },
                        };
                        if last != Some(next) {
                            if let Err(e) = progress::write(&at, &next) {
                                warn!("recording the save's progress: {e}");
                            }
                        }
                        last = Some(next);
                    }
                    None if last.is_some() => {
                        progress::clear(&at);
                        last = None;
                    }
                    None => {}
                }
                let until = Instant::now() + each;
                while Instant::now() < until && !flag.load(Ordering::SeqCst) {
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });
        Self {
            stop,
            thread: Some(thread),
            dir: dir.to_path_buf(),
        }
    }
}

impl Drop for SaveReport {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        nanosb_host::supervisor::save_progress::clear(&self.dir);
    }
}

/// How often the supervisor looks whether a held workload ended.
const HOLD_LOOK: Duration = Duration::from_secs(1);

/// Save the work of a sandbox whose guest holds its VM up after the workload
/// ended: `state.json` says so meanwhile, the guest is told the save goes on
/// every few seconds, and released at the end. `cancel` ends the save; one a
/// Stop or Restart ended leaves the guest held, for that stop's own save
/// (`killed`: a Kill, which ends the VM anyway). Returns whether the guest
/// was released.
fn save_held_work(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    cancel: &dyn Fn() -> bool,
    killed: &dyn Fn() -> bool,
) -> bool {
    use runtime::runtime::HoldSignal;
    let Some(saver) = sandbox.lock().unwrap().as_ref().and_then(|sb| sb.saver()) else {
        return false;
    };
    let saving = "The workload ended; its work is being saved to the project.".to_string();
    {
        let _live = live_notices();
        let mut told = read_current_state(sandbox_dir);
        told.workload_ended = true;
        told.notices.push(saving.clone());
        write_state(sandbox_dir, &told);
    }
    let report = SaveReport::start(sandbox, sandbox_dir);
    saver.save(false, cancel);
    drop(report);
    {
        let _live = live_notices();
        let mut told = read_current_state(sandbox_dir);
        told.notices.retain(|n| *n != saving);
        write_state(sandbox_dir, &told);
    }
    let release = releases(cancel(), killed());
    if release {
        saver.signal(HoldSignal::Release);
    }
    release
}

/// The run `run` has a guest that works ([`nanosb_host::deploy::record_work_running`]).
fn work_running(sandbox_dir: &Path, run: &str) {
    if let Err(e) = nanosb_host::deploy::record_work_running(sandbox_dir, run) {
        warn!("recording the sandbox's run: {e}");
    }
}

/// Record what the save at the end of the run `run` came to, where one ran;
/// a VM that `ended` by itself with no save left its work on its disk.
fn record_work_of(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    run: &str,
    ended: bool,
) {
    let work = sandbox
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|sb| sb.work_state())
        .map(|w| match w {
            runtime::runtime::WorkState::Saved {
                head,
                to,
                ignored,
                more,
            } => Ok((head, to, ignored, more)),
            runtime::runtime::WorkState::Unsaved(why) => Err((why, false)),
            runtime::runtime::WorkState::Stuck(why) => Err((why, true)),
        });
    // A workload that ran with a guest that never answered changed the disk.
    let ran = sandbox
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|sb| sb.workload_ran());
    if work.is_none() && ran {
        if let Err(e) = nanosb_host::deploy::record_work_ran(sandbox_dir, run) {
            warn!("recording the sandbox's run: {e}");
        }
    }
    let done = match work {
        Some(Ok((head, to, ignored, more))) => {
            nanosb_host::deploy::record_saved(sandbox_dir, run, &head, &to, &ignored, &more)
        }
        Some(Err(why)) => nanosb_host::deploy::record_work(sandbox_dir, run, Err(why)),
        None if ended => nanosb_host::deploy::record_work_ended(sandbox_dir, run),
        None => Ok(()),
    };
    if let Err(e) = done {
        warn!("recording whether the sandbox's work was saved: {e}");
    }
}

/// Kills asked for so far: a second one ends what the first lets finish.
pub(crate) static KILLS: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);

/// How long a kill waits for the guest to write its disk.
const KILL_FLUSH: Duration = Duration::from_secs(nanosb_protocol::exec_v2::KILL_FLUSH_SECS);

/// A kill drops what the guest has not written to its disk yet, up to half a
/// minute of it. Ask it to write first, for [`KILL_FLUSH`] in all, whatever it
/// answers: a convenience, not what keeps the disk sound (its journal does).
/// Only a guest with disks, as a stop. Returns what to tell the user. Not to be
/// called with the sandbox locked.
fn flush_guest_before_kill(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
) -> Option<String> {
    let on_disk = sandbox.lock().unwrap().as_ref().is_some_and(|sb| {
        sb.runtime_ref()
            .is_some_and(|runtime| runtime.writes_to_disks(sb.id()))
    });
    let exec = sandbox_dir.join("exec.sock");
    if !on_disk || !exec.exists() {
        return None;
    }
    let e = runtime::exec::flush_guest(&exec, true, KILL_FLUSH).err()?;
    let notice = runtime::exec::flush_notice("kill", &e);
    warn!("{notice}");
    Some(notice)
}

/// What a stop of the VM left undone, for the user: the notices that its boot did not have.
fn left_undone(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>, known: &[String]) -> Vec<String> {
    let now = sandbox.lock().unwrap();
    let now = now.as_ref().map(|sb| sb.boot_notices()).unwrap_or_default();
    let mut new = guest_text::clean_all(now);
    new.retain(|n| !known.contains(n));
    new
}

/// Drain dockerd when [`should_drain_docker`] says so. The sandbox lock is only
/// held to read the config, never across the drain exec.
fn drain_docker_if_needed(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    force: bool,
) {
    if force {
        return;
    }
    // Asked for only where there is a daemon; and by the file alone, which
    // never waits (the drain itself is limited).
    let exec_available = sandbox_dir.join("exec.sock").exists();
    let drain = sandbox
        .lock()
        .unwrap()
        .as_ref()
        .is_some_and(|sb| should_drain_docker(sb.config(), force, exec_available));
    if drain {
        drain_docker(sandbox_dir);
    }
}

/// Best-effort dockerd drain; failures are logged and never block the stop.
fn drain_docker(sandbox_dir: &Path) {
    let client = ExecClient::new(sandbox_dir.join("exec.sock"));
    let drained = client.within(DOCKER_DRAIN_IO_TIMEOUT, |client| {
        let mut said = String::new();
        let code = client.exec_stream(
            "/bin/sh",
            &["-c", &docker_drain_script()],
            ExecOptions::new().timeout_secs(DOCKER_DRAIN_SCRIPT_TIMEOUT_SECS),
            |chunk| {
                if said.len() < 4096 {
                    said.extend(chunk.data.chars().take(4096));
                }
            },
        )?;
        Ok((code, said))
    });
    match drained {
        Ok((0, _)) => {}
        Ok((code, said)) => warn!("docker drain exited with code {code}: {said}"),
        Err(e) => warn!("docker drain failed: {}", e),
    }
}

/// How long the end of the console of a VM that is gone is waited for.
const BOOT_REST: Duration = Duration::from_secs(2);

/// The last lines of a boot: `said`'s, or those in this process's log.
fn boot_lines(said: Option<&vm_log::Said>) -> Vec<String> {
    said.map_or_else(vm_log::tail, vm_log::Said::lines)
}

/// The console's stderr as it is logged, listened to for what `said` is for.
fn console_stderr(
    stderr: std::io::PipeReader,
    said: Option<&vm_log::Said>,
) -> Box<dyn Read + Send> {
    match said {
        Some(said) => Box::new(said.through(stderr)),
        None => Box::new(stderr),
    }
}

/// Why a start failed whose VM ended before its agent answered (with the last
/// `lines` of that boot), and the VM's exit code; `None` when the workload ran
/// and is simply over, or the VM still runs. The agent answers only once the workload's program was executed, so
/// [`GuestWait::Ready`] needs no second look.
fn never_ran(
    guest: GuestWait,
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    config: &runtime::config::SandboxConfig,
    lines: &dyn Fn() -> Vec<String>,
) -> Option<(vm_log::Reason, Option<i32>)> {
    if guest != GuestWait::VmExited {
        return None;
    }
    let guard = sandbox.lock().unwrap_or_else(|e| e.into_inner());
    let sb = guard.as_ref();
    if sb.is_some_and(|sb| sb.workload_ran()) {
        return None;
    }
    let exit_code = sb.and_then(|sb| sb.vm_exit_code());
    // Without a disk root the guest may have had no way to say that the program
    // ran, and 127 may be its own exit code.
    let disk_root = sb.is_some_and(|sb| sb.has_disk_root());
    let command = config.command.as_deref().filter(|_| disk_root);
    let reason = match config.vsock_socket {
        Some(_) => vm_log::exit_reason(&lines(), exit_code, command),
        None => vm_log::no_run_reason(&lines(), exit_code, command),
    };
    let disk = config.disk_dir.as_ref().filter(|_| disk_root);
    let reason = match disk.map(|dir| dir.join("rw.ext4")) {
        Some(disk) => reason.of_disk(&disk),
        None => reason,
    };
    // A VM that ended with 0 without its workload is no success.
    Some((reason, exit_code.filter(|c| *c != 0)))
}

/// How long one [`guest_agent_answers`] probe waits for the agent's reply.
const AGENT_PROBE_TIMEOUT: Duration = Duration::from_secs(2);

/// Whether the guest exec agent behind `exec_sock` answers. libkrun accepts
/// a connection on the host socket as soon as the VM runs, whether or not
/// the agent listens in the guest, and a stale socket file from a previous
/// VM may linger, so a connect alone proves nothing: the exec channel's
/// handshake does (`ExecClient::probe`, TTY-4 #292).
fn guest_agent_answers(exec_sock: &Path) -> bool {
    match runtime::exec::ExecClient::new(exec_sock)
        .with_io_timeout(AGENT_PROBE_TIMEOUT)
        .probe()
    {
        Ok(version) => {
            info!("guest exec agent ready (exec channel v{})", version);
            true
        }
        Err(_) => false,
    }
}

/// Wait for the guest exec agent behind `exec.sock` to answer
/// ([`guest_agent_answers`]), up to `cap`, checking `vm_exited` and
/// `stopped` on every poll so a VM that dies during boot, or a stop, ends
/// the wait at once. The socket is locked down to 0600 as soon as it
/// appears; polls back off from 10 ms to 500 ms (`retry_backoff`).
fn wait_for_guest_exec(
    config: &runtime::config::SandboxConfig,
    sandbox_dir: &Path,
    cap: Duration,
    vm_exited: &dyn Fn() -> bool,
    stopped: &dyn Fn() -> bool,
) -> GuestWait {
    if config.vsock_socket.is_none() {
        return GuestWait::Ready;
    }
    let exec_sock = sandbox_dir.join("exec.sock");
    let deadline = Instant::now() + cap;
    let started = Instant::now();
    let mut secured = false;
    let mut attempt = 0u32;
    loop {
        if !secured && exec_sock.exists() {
            match runtime::exec::secure_exec_socket(&exec_sock) {
                Ok(()) => secured = true,
                Err(e) => warn!("could not restrict {}: {}", exec_sock.display(), e),
            }
        }
        if guest_agent_answers(&exec_sock) {
            info!(
                "the guest agent answered after {} ms",
                started.elapsed().as_millis()
            );
            return GuestWait::Ready;
        }
        if vm_exited() {
            return GuestWait::VmExited;
        }
        if stopped() {
            return GuestWait::Stopped;
        }
        if Instant::now() > deadline {
            warn!(
                "the guest exec agent did not answer within {}s",
                cap.as_secs()
            );
            return GuestWait::TimedOut;
        }
        attempt += 1;
        std::thread::sleep(runtime::exec::retry_backoff(attempt));
    }
}

/// Whether the sandbox's VM subprocess has exited: its exit code is known,
/// or its pid is gone (killed by a signal). No sandbox counts as exited.
fn vm_has_exited(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>) -> bool {
    let guard = sandbox.lock().unwrap_or_else(|e| e.into_inner());
    let Some(sb) = guard.as_ref() else {
        return true;
    };
    sb.vm_exit_code().is_some() || sb.vm_pid().is_some_and(|pid| !pid_alive(pid))
}

/// Notices since the boot (a live mount), and which boot that is. Who writes a
/// `state.json` that ends or replaces a running one holds the lock meanwhile, and
/// [`add_notice`] holds it from reading the state to writing it: so a late notice
/// never brings back an older state.
static LIVE_NOTICES: Mutex<LiveNotices> = Mutex::new(LiveNotices {
    boot: 0,
    texts: Vec::new(),
});

struct LiveNotices {
    boot: u64,
    texts: Vec<String>,
}

fn live_notices() -> std::sync::MutexGuard<'static, LiveNotices> {
    LIVE_NOTICES.lock().unwrap_or_else(|e| e.into_inner())
}

/// This boot, for [`add_notice`].
#[cfg_attr(not(windows), allow(dead_code))]
fn current_boot() -> u64 {
    live_notices().boot
}

/// The VM restarts in place: its live mounts, and what was said of them, are gone. In
/// one step with the state that says so, or a late notice could bring back the old one.
fn next_boot(sandbox_dir: &Path, starting: &SupervisorState) {
    let mut live = live_notices();
    live.boot += 1;
    live.texts.clear();
    write_state(sandbox_dir, starting);
}

/// Add a notice about `boot` to the running sandbox's state, unless that boot is
/// over by now.
#[cfg_attr(not(windows), allow(dead_code))]
fn add_notice(sandbox_dir: &Path, boot: u64, text: &str) {
    warn!("{text}");
    let mut live = live_notices();
    if live.boot != boot {
        return;
    }
    live.texts.push(text.to_string());
    let mut state = read_current_state(sandbox_dir);
    if state.state == SandboxState::Running {
        state.notices.push(text.to_string());
        state.notices = guest_text::clean_all(state.notices);
        write_state(sandbox_dir, &state);
    }
}

/// The limit of what the sandbox may have on disk, in MiB: what was `given` for it, else what
/// its `own` disk was made with, else the `host`'s default. `None`: no limit.
fn disk_quota_of(given: u64, own: Option<u64>, host: Option<u64>) -> Option<u64> {
    let unlimited = runtime::disk_image::writable_disk_bytes(0) >> 20;
    match (given, own) {
        (0, Some(own)) => Some(own).filter(|mb| *mb != unlimited),
        (0, None) => host,
        (given, _) => Some(given),
    }
}

/// Set the `disk` with which the sandbox boots, and return its limit ([`disk_quota_of`]). The
/// `host`'s default is for a new disk only: one that is there keeps its size, whoever starts
/// the sandbox (0: as it is).
fn set_disk_quota(dir: &Path, config: &mut SandboxConfig, host: Option<u64>) -> Option<u64> {
    use runtime::config::own_disk::OwnDisk;
    // One from before `fresh_rootfs` is kept aside ([`keep_disk_from_before`]).
    let id = nanosb_platform::fs::lasting_id;
    let made_so = OwnDisk::of_disk(dir, id).is_some_and(|own| own.fresh);
    let goes = config.fresh_rootfs && !made_so;
    // (Where its size is not believed the start is refused, and nothing comes of this.)
    let own = OwnDisk::size(dir, config.disk_quota_mb, id).ok().flatten();
    let own = own.filter(|_| !goes).map(|own| own.bytes >> 20);
    let limit = disk_quota_of(config.disk_quota_mb, own, host);
    if own.is_none() {
        config.disk_quota_mb = limit.unwrap_or(0);
    }
    limit
}

/// Before each boot: a disk that `fresh_rootfs` would take now for the first time is kept.
fn keep_disk_from_before(sandbox_dir: &Path, config: &SandboxConfig) -> Result<(), String> {
    use nanosb_host::supervisor::disk_swap::before_boot;
    let told = before_boot(sandbox_dir, config.fresh_rootfs)
        .map_err(|e| format!("the sandbox's disk could not be kept: {e}"))?;
    if let Some(told) = &told {
        // Also where this boot fails and nobody gets its notices.
        warn!("{told}");
    }
    *BOOT_KEPT.lock().unwrap_or_else(|p| p.into_inner()) = told;
    Ok(())
}

/// What [`keep_disk_from_before`] has to tell of this boot.
static BOOT_KEPT: Mutex<Option<String>> = Mutex::new(None);

/// What this boot wants the user to know ([`SupervisorState::notices`]), from
/// the host's side and, once the agent answers, the guest's. Cleaned, as guest
/// text is (the host's names paths the spec chose), and logged.
fn boot_notices(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    agent_answers: bool,
) -> Vec<String> {
    let mut notices = sandbox
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .as_ref()
        .map(|sb| sb.boot_notices())
        .unwrap_or_default();
    // The VM process has the limit of this one.
    let files = nanosb_platform::open_files::most();
    notices.extend(files.and_then(nanosb_platform::open_files::too_few));
    notices.extend(nanosb_host::deploy::older_workspace_notice(sandbox_dir));
    notices.extend(nanosb_host::boot_env::unknown_notice(sandbox_dir));
    let kept = BOOT_KEPT.lock().unwrap_or_else(|p| p.into_inner()).clone();
    notices.extend(kept);
    {
        use nanosb_host::supervisor::disk_swap::{keeps_its_size, size_taken, too_large};
        notices.extend(size_taken(sandbox_dir));
        let of = |(has, given)| keeps_its_size(sandbox_dir, has, given);
        notices.extend(too_large(sandbox_dir).map(of));
    }
    if agent_answers {
        let client =
            ExecClient::new(sandbox_dir.join("exec.sock")).with_io_timeout(AGENT_PROBE_TIMEOUT);
        // Most boots have none, and no file.
        if let Some(json) = guest_text::read_file(&client, runtime::config::BOOT_NOTICES_PATH) {
            notices.extend(guest_text::notices(&json));
        }
    }
    let notices = guest_text::clean_all(notices);
    for n in &notices {
        warn!("{n}");
    }
    notices
}

/// Whether the sandbox has a VM process that still runs.
fn vm_is_running(sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>) -> bool {
    let guard = sandbox.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .is_some_and(|sb| sb.vm_exit_code().is_none() && sb.vm_pid().is_some_and(pid_alive))
}

struct BootedVm {
    stdin_writer: std::io::PipeWriter,
    stdout_read: std::io::PipeReader,
    stderr_read: std::io::PipeReader,
    vm_pid: Option<i32>,
    /// What this boot says, but for what is in this process's log.
    said: Option<vm_log::Said>,
}

type ConsoleParts = (
    ConsoleSpec,
    std::io::PipeWriter,
    std::io::PipeReader,
    std::io::PipeReader,
    std::io::PipeWriter,
    std::io::PipeReader,
    std::io::PipeWriter,
);

/// Windows: the VM driver gets the child-side pipe ends as handle numbers
/// (see `nanosb_platform::pipe`) and duplicates them into the VM process.
#[cfg(not(unix))]
fn make_console() -> std::io::Result<ConsoleParts> {
    use nanosb_platform::pipe::{reader_id, writer_id};
    let (stdin_read, stdin_write) = std::io::pipe()?;
    let (stdout_read, stdout_write) = std::io::pipe()?;
    let (stderr_read, stderr_write) = std::io::pipe()?;
    let spec = ConsoleSpec {
        stdin_fd: reader_id(&stdin_read),
        stdout_fd: writer_id(&stdout_write),
        stderr_fd: writer_id(&stderr_write),
        tty: false,
    };
    Ok((
        spec,
        stdin_write,
        stdin_read,
        stdout_read,
        stdout_write,
        stderr_read,
        stderr_write,
    ))
}

#[cfg(unix)]
fn make_console() -> std::io::Result<ConsoleParts> {
    let (stdin_read, stdin_write) = std::io::pipe()?;
    let (stdout_read, stdout_write) = std::io::pipe()?;
    let (stderr_read, stderr_write) = std::io::pipe()?;
    let spec = ConsoleSpec {
        stdin_fd: stdin_read.as_raw_fd(),
        stdout_fd: stdout_write.as_raw_fd(),
        stderr_fd: stderr_write.as_raw_fd(),
        tty: false,
    };
    Ok((
        spec,
        stdin_write,
        stdin_read,
        stdout_read,
        stdout_write,
        stderr_read,
        stderr_write,
    ))
}

type BootWriter = Box<dyn FnMut(&BootProgress) + Send>;
type Recorder = Arc<Mutex<BootRecorder<BootWriter>>>;

/// A boot recorder that writes `base` (a `Starting` state) with each phase.
fn boot_recorder(sandbox_dir: &Path, base: &SupervisorState) -> Recorder {
    let dir = sandbox_dir.to_path_buf();
    let base = base.clone();
    let write: BootWriter = Box::new(move |p: &BootProgress| {
        let state = SupervisorState {
            boot: Some(p.clone()),
            ..base.clone()
        };
        write_state(&dir, &state);
    });
    Arc::new(Mutex::new(BootRecorder::new(
        write,
        Box::new(|| chrono::Utc::now().to_rfc3339()),
    )))
}

fn lock_recorder(r: &Recorder) -> std::sync::MutexGuard<'_, BootRecorder<BootWriter>> {
    r.lock().unwrap_or_else(|e| e.into_inner())
}

/// The runtime SDK's boot callback, feeding `recorder`.
fn boot_progress_fn(recorder: &Recorder) -> runtime::BootProgressFn {
    let recorder = Arc::clone(recorder);
    Arc::new(move |ev: runtime::BootEvent| {
        lock_recorder(&recorder).record(ev.phase.id(), ev.detail, ev.bytes, Instant::now());
    })
}

fn first_boot(
    rt: &tokio::runtime::Runtime,
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    agent: &RuntimeAgent,
    config: runtime::config::SandboxConfig,
    extra_mounts: Vec<ExtraMount>,
    on_boot: runtime::BootProgressFn,
) -> std::result::Result<BootedVm, String> {
    let its_config = config.clone();
    let sb = rt
        .block_on(RuntimeSandbox::create_with_boot_progress(
            config,
            on_boot.clone(),
        ))
        .map_err(|e| e.to_string())?;
    *sandbox.lock().unwrap() = Some(sb);
    let report = |ev| on_boot(ev);
    boot_existing(
        rt,
        sandbox,
        sandbox_dir,
        agent,
        &its_config,
        extra_mounts,
        &report,
    )
}

fn boot_existing(
    rt: &tokio::runtime::Runtime,
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    agent: &RuntimeAgent,
    config: &SandboxConfig,
    mut extra_mounts: Vec<ExtraMount>,
    report: &dyn Fn(runtime::BootEvent),
) -> std::result::Result<BootedVm, String> {
    // Every boot goes through here, whatever started it. The runtime makes the
    // disk anew below with `fresh_rootfs`: never one with work on it, nor one from before
    // that was asked for.
    nanosb_host::deploy::refuse_disk_loss_at_boot(sandbox_dir, config)?;
    keep_disk_from_before(sandbox_dir, config)?;
    match nanosb_host::deploy::refresh_exec_agent(
        sandbox_dir,
        &mut extra_mounts,
        vm_is_running(sandbox),
        agent,
    ) {
        Ok(nanosb_host::deploy::AgentRefresh::Kept(why)) => {
            warn!("this runtime's guest agent cannot be used ({why}); the sandbox keeps its copy")
        }
        Ok(_) => {}
        Err(e) => return Err(format!("guest agent: {e}")),
    }
    nanosb_host::deploy::mark_state_shares(sandbox_dir, &mut extra_mounts);
    let copying = |n: usize| {
        report(runtime::BootEvent {
            phase: runtime::BootPhase::Rootfs,
            detail: Some(format!("giving the project's clone files of its own ({n})")),
            bytes: None,
        })
    };
    let own = nanosb_host::deploy::own_clone_files(sandbox_dir, &copying)?;
    if own > 0 {
        info!("gave the sandbox's project clone {own} object files of its own");
    }
    let (spec, stdin_writer, stdin_read, stdout_read, stdout_write, stderr_read, stderr_write) =
        make_console().map_err(|e| e.to_string())?;
    vm_log::forget();
    {
        let mut guard = sandbox.lock().unwrap();
        let sb = guard.as_mut().ok_or("sandbox handle missing")?;
        rt.block_on(sb.start_next(Some(spec), extra_mounts))
            .map_err(|e| e.to_string())?;
    }
    drop(stdin_read);
    drop(stdout_write);
    drop(stderr_write);
    let (vm_pid, said) = match sandbox.lock().unwrap().as_ref() {
        Some(sb) => (sb.vm_pid(), sb.boot_output().map(vm_log::Said::new)),
        None => (None, None),
    };
    Ok(BootedVm {
        stdin_writer,
        stdout_read,
        stderr_read,
        vm_pid,
        said,
    })
}

/// The run that began at `run` is over: an ephemeral sandbox's folder goes with
/// it, unless somebody has started the sandbox again since.
fn cleanup_after_stop(sandboxes: &Path, sandbox_dir: &Path, ephemeral: bool, run: &str) {
    use nanosb_host::starting::{hold, REMOVE_WAIT};
    if !ephemeral {
        return;
    }
    let kept = match hold(sandbox_dir, REMOVE_WAIT) {
        Ok(_) if read_current_state(sandbox_dir).started_at != run => "it is another run's".into(),
        Ok(held) => match held.remove(sandboxes) {
            Ok(_) => {
                info!(
                    "ephemeral sandbox stopped; removed {}",
                    sandbox_dir.display()
                );
                return;
            }
            Err(e) => e.to_string(),
        },
        Err(e) => e.to_string(),
    };
    warn!("{} was kept: {kept}", sandbox_dir.display());
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

/// Held from reading `state.json` to writing it, so that no write takes back
/// what [`record_ending`] said.
static STATE_FILE: Mutex<()> = Mutex::new(());

fn write_state(sandbox_dir: &Path, state: &SupervisorState) {
    let _whole = STATE_FILE.lock().unwrap_or_else(|e| e.into_inner());
    // Once told to stop, a supervisor stays so until the sandbox is over.
    let said = written_state(sandbox_dir).filter(|s| {
        state.state.is_active()
            && s.supervisor_pid == state.supervisor_pid
            && s.supervisor_created == state.supervisor_created
    });
    let state = SupervisorState {
        ending: said.as_ref().is_some_and(|s| s.ending),
        stop_asked: said.as_ref().is_some_and(|s| s.stop_asked),
        ..state.clone()
    };
    replace_state(sandbox_dir, &state);
}

/// This supervisor is on its way out ([`SupervisorState::ending`]). Said before
/// a stop is answered, so that whoever starts the sandbox next waits for the end.
/// `asked`: somebody asked for it ([`SupervisorState::stop_asked`]).
fn record_ending(sandbox_dir: &Path, asked: bool) {
    let _whole = STATE_FILE.lock().unwrap_or_else(|e| e.into_inner());
    let me = std::process::id() as i32;
    let ours = |s: &SupervisorState| s.supervisor_pid.is_none_or(|pid| pid == me);
    if let Some(state) = written_state(sandbox_dir)
        .filter(|s| s.state.is_active() && (!s.ending || asked && !s.stop_asked))
        .filter(ours)
    {
        let stop_asked = state.stop_asked || asked;
        let state = SupervisorState {
            ending: true,
            stop_asked,
            ..state
        };
        replace_state(sandbox_dir, &state);
    }
}

/// `state.json` as it is, not reconciled.
fn written_state(sandbox_dir: &Path) -> Option<SupervisorState> {
    let text = std::fs::read(sandbox_dir.join("state.json")).ok()?;
    serde_json::from_slice(&text).ok()
}

/// Only with [`STATE_FILE`] held.
fn replace_state(sandbox_dir: &Path, state: &SupervisorState) {
    let state_path = sandbox_dir.join("state.json");
    if let Ok(json) = serde_json::to_string_pretty(state) {
        // Atomic write: a crash mid-write leaves the previous state.json intact
        // rather than a truncated file.
        let tmp_path = sandbox_dir.join("state.json.tmp");
        if std::fs::write(&tmp_path, &json).is_ok() {
            let _ = sys::restrict_to_user(&tmp_path, false);
            let _ = std::fs::rename(&tmp_path, &state_path);
        }
    }
}

fn write_error_state(sandbox_dir: &Path, name: &str, started_at: &str, config_hash: &str) {
    let state = SupervisorState {
        sandbox_name: name.to_string(),
        state: SandboxState::Error,
        pid: None,
        exit_code: Some(-1),
        started_at: started_at.to_string(),
        config_hash: config_hash.to_string(),
        exited_at_ms: Some(now_ms()),
        supervisor_pid: Some(std::process::id() as i32),
        supervisor_created: crate::supervisor::own_creation_stamp(),
        boot: None,
        failure: None,
        workload_ended: false,
        notices: Vec::new(),
        exec_ready: false,
        ending: false,
        ended_unseen: false,
        stop_asked: false,
    };
    write_state(sandbox_dir, &state);
}

/// A start that failed: `base` (the `Starting` state) as `error`, with the
/// failed phase and its reason ([`StartFailure`]).
fn write_failed_start(
    sandbox_dir: &Path,
    base: &SupervisorState,
    failure: StartFailure,
    exit_code: i32,
) {
    let state = SupervisorState {
        state: SandboxState::Error,
        pid: None,
        exit_code: Some(exit_code),
        exited_at_ms: Some(now_ms()),
        boot: None,
        failure: Some(failure),
        exec_ready: false,
        ..base.clone()
    };
    write_state(sandbox_dir, &state);
}

/// Unix epoch milliseconds.
fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Files the host-side disk check leaves out: the guest's disks in disk
/// mode; the writable one is fixed-size, so the quota is its size (WIN-31).
const QUOTA_EXEMPT_FILES: &[&str] = &["rw.ext4", "boot.ext4"];

/// Recursive on-disk size of a directory tree, in bytes
/// ([`nanosb_platform::sys::file_usage_bytes`] per file).
///
/// This counts allocated space, not the apparent length: the sparse Docker
/// data disk (`docker-data.img`, 20 GiB apparent by default) lives in the
/// sandbox dir and must only count what the guest has actually written.
#[cfg(test)]
pub(crate) fn dir_size(path: &std::path::Path) -> u64 {
    dir_size_skipping(path, &[])
}

/// [`dir_size`] leaving out files named in `skip`.
fn dir_size_skipping(path: &std::path::Path, skip: &[&str]) -> u64 {
    let mut total = 0;
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let p = entry.path();
            if let Ok(meta) = entry.metadata() {
                if meta.is_dir() {
                    total += dir_size_skipping(&p, skip);
                } else if skip.iter().any(|s| entry.file_name() == *s)
                    || nanosb_host::supervisor::disk_swap::is_aside(
                        &entry.file_name().to_string_lossy(),
                    )
                {
                    continue;
                } else {
                    total += nanosb_platform::sys::file_usage_bytes(&p, &meta);
                }
            }
        }
    }
    total
}

/// Whether a pid is alive (or exists but is not signalable, i.e. EPERM).
fn pid_alive(pid: i32) -> bool {
    process::is_alive(pid)
}

/// Decode a `waitpid` status into a deterministic exit code: `128 + signal`
/// when the process was killed by a signal (SIGKILL → 137), the exit status
/// when it exited, else 255.
#[cfg(unix)]
fn decode_status(status: libc::c_int) -> i32 {
    if libc::WIFSIGNALED(status) {
        128 + libc::WTERMSIG(status)
    } else if libc::WIFEXITED(status) {
        libc::WEXITSTATUS(status)
    } else {
        255
    }
}

/// The exit code of `pid` if it is a zombie child of ours (reaping it), else
/// `None` while it is still running.
#[cfg(unix)]
fn reap_zombie(pid: i32) -> Option<i32> {
    let mut status: libc::c_int = 0;
    let rc = unsafe { libc::waitpid(pid, &mut status, libc::WNOHANG) };
    (rc == pid).then(|| decode_status(status))
}

/// Windows has no zombies: a live pid is simply still running.
#[cfg(not(unix))]
fn reap_zombie(_pid: i32) -> Option<i32> {
    None
}

/// Reconcile a persisted state against the live VM pid. A `running` state whose
/// pid is dead is terminal: return `stopped` with a deterministic exit code so
/// a crashed supervisor never leaves a sandbox stuck in `running`.
fn reconcile(state: SupervisorState) -> SupervisorState {
    if state.state != SandboxState::Running {
        return state;
    }
    // While the owning supervisor is alive it is mid-shutdown and will write the
    // real terminal state; never synthesize one that races that write.
    if state.supervisor_pid.map(pid_alive).unwrap_or(false) {
        return state;
    }
    let Some(pid) = state.pid.filter(|&p| p > 0) else {
        return state;
    };
    if pid_alive(pid) {
        // The process exists; a zombie is terminal and carries its real status.
        let Some(code) = reap_zombie(pid) else {
            return state;
        };
        let mut s = state;
        s.state = SandboxState::Stopped;
        s.boot = None;
        s.exit_code = Some(code);
        s.exited_at_ms = Some(now_ms());
        return s;
    }
    // kill(pid, 0) failed (ESRCH): the process is gone and already reaped, so
    // the cause is unknowable — use the deterministic fallback.
    let mut s = state;
    s.state = SandboxState::Stopped;
    s.boot = None;
    s.exit_code = Some(255);
    s.exited_at_ms = Some(now_ms());
    s
}

/// Send console output to attach subscribers. `text` is already decoded
/// with a per-stream `Utf8Carry`, so a character split across reads arrives
/// whole (TTY-6 #294).
fn broadcast_output(subscribers: &Subscribers, text: &str) {
    if text.is_empty() {
        return;
    }
    let legacy = serde_json::to_string(&AttachFrame::Output {
        data: text.to_string(),
    });
    let proto = serde_json::to_string(&nanosb_protocol::Response::Guest(
        nanosb_protocol::GuestEvent::Stdout {
            data: text.to_string(),
        },
    ));
    if let (Ok(legacy), Ok(proto)) = (legacy, proto) {
        broadcast_line(subscribers, &legacy, &proto);
    }
}

fn broadcast_exit(subscribers: &Subscribers, code: i32) {
    let legacy = serde_json::to_string(&AttachFrame::Exit { code });
    let proto = serde_json::to_string(&nanosb_protocol::Response::Guest(
        nanosb_protocol::GuestEvent::Exit { code },
    ));
    if let (Ok(legacy), Ok(proto)) = (legacy, proto) {
        broadcast_line(subscribers, &legacy, &proto);
    }
}

/// Subscribers that attached through the protocol (`attach` verb): they get
/// protocol frames (`{"type":"guest",...}`); the others (legacy CLI attach)
/// get `AttachFrame` lines.
pub(crate) fn protocol_subscribers() -> &'static Mutex<std::collections::HashSet<u64>> {
    static SET: std::sync::OnceLock<Mutex<std::collections::HashSet<u64>>> =
        std::sync::OnceLock::new();
    SET.get_or_init(|| Mutex::new(std::collections::HashSet::new()))
}

fn broadcast_line(subscribers: &Subscribers, legacy: &str, proto: &str) {
    let line = |l: &str| {
        let mut payload = l.as_bytes().to_vec();
        payload.push(b'\n');
        payload
    };
    let (legacy, proto) = (line(legacy), line(proto));
    let protocol_ids = protocol_subscribers()
        .lock()
        .map(|s| s.clone())
        .unwrap_or_default();
    let mut dead: Vec<u64> = Vec::new();
    if let Ok(subs) = subscribers.lock() {
        debug!("broadcast: {} subscriber(s)", subs.len());
        for (id, stream) in subs.iter() {
            let payload = if protocol_ids.contains(id) {
                &proto
            } else {
                &legacy
            };
            if let Ok(mut s) = stream.lock() {
                if let Err(e) = s.write_all(payload) {
                    warn!("broadcast: write failed for subscriber {}: {}", id, e);
                    dead.push(*id);
                }
            }
        }
    }
    if !dead.is_empty() {
        if let Ok(mut subs) = subscribers.lock() {
            subs.retain(|(id, _)| !dead.contains(id));
        }
    }
}

fn log_source_str(source: nanosb_protocol::LogSource) -> &'static str {
    match source {
        nanosb_protocol::LogSource::Stdout => "stdout",
        nanosb_protocol::LogSource::Stderr => "stderr",
        nanosb_protocol::LogSource::Pty => "pty",
        nanosb_protocol::LogSource::System => "system",
    }
}

/// The next `console.jsonl` cursor, shared by the stdout and stderr readers
/// (one sandbox per supervisor process).
fn jsonl_cursor() -> &'static Mutex<u64> {
    static C: std::sync::OnceLock<Mutex<u64>> = std::sync::OnceLock::new();
    C.get_or_init(|| Mutex::new(0))
}

#[allow(clippy::too_many_arguments)]
fn spawn_output_reader<R: Read + Send + 'static>(
    mut reader: R,
    scrollback: Arc<Mutex<ScrollbackRing>>,
    log: Arc<Mutex<ConsoleLog>>,
    logs_dir: PathBuf,
    subscribers: Subscribers,
    source: nanosb_protocol::LogSource,
    activity: Option<activity::ConsoleTap>,
    log_redactor: Arc<nanosb_monitor::Redactor>,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        // Every persisted copy of workload output is redacted (design §8.9).
        // The live attach stream and the in-memory scrollback stay raw: they
        // only go to the sandbox owner and never touch disk.
        let mut redact = log_redactor.stream();
        let source_name = log_source_str(source);
        let mut source_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join(format!("{source_name}.log")))
            .ok();
        let mut jsonl_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("console.jsonl"))
            .ok();
        let mut pending = String::new();
        // One decoder per stream: chunk boundaries never split characters.
        let mut carry = nanosb_protocol::Utf8Carry::new();
        let mut buf = [0u8; 4096];
        loop {
            // To its end, which the VM's end is: what it says while it stops counts.
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let data = &buf[..n];

                    if let Some(tap) = &activity {
                        let stream = matches!(source, nanosb_protocol::LogSource::Stderr);
                        tap.push(usize::from(stream), data);
                    }

                    if let Ok(mut sb) = scrollback.lock() {
                        sb.push(data);
                    }

                    let safe = redact.push(data).into_inner();
                    if let Some(f) = source_file.as_mut() {
                        let _ = f.write_all(&safe);
                        let _ = f.flush();
                    }

                    let text = carry.decode(data);
                    let safe_text = String::from_utf8_lossy(&safe);
                    pending.push_str(&safe_text);
                    while let Some(idx) = pending.find('\n') {
                        let line: String = pending.drain(..=idx).collect();
                        let line = line.trim_end_matches(['\n', '\r']);
                        if let Some(j) = jsonl_file.as_mut() {
                            // stdout and stderr readers share the file and
                            // the cursor: one record per locked write.
                            let mut cursor =
                                jsonl_cursor().lock().unwrap_or_else(|p| p.into_inner());
                            let rec = serde_json::json!({
                                "cursor": *cursor,
                                "source": source_name,
                                "data": line,
                            });
                            let _ = j.write_all(format!("{rec}\n").as_bytes());
                            let _ = j.flush();
                            *cursor += 1;
                        }
                    }

                    log.lock().unwrap_or_else(|e| e.into_inner()).write(&safe);

                    broadcast_output(&subscribers, &text);
                }
                Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }

        // The stream ended: release what the redactor still holds.
        let tail = redact.finish().into_inner();
        if !tail.is_empty() {
            if let Some(f) = source_file.as_mut() {
                let _ = f.write_all(&tail);
                let _ = f.flush();
            }
            log.lock().unwrap_or_else(|e| e.into_inner()).write(&tail);
            pending.push_str(&String::from_utf8_lossy(&tail));
        }
        let mut lines: Vec<String> = pending.split('\n').map(str::to_owned).collect();
        if lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        if let Some(j) = jsonl_file.as_mut() {
            // Same shared cursor and one-record-per-locked-write rule as above.
            for line in lines {
                let mut cursor = jsonl_cursor().lock().unwrap_or_else(|p| p.into_inner());
                let rec = serde_json::json!({
                    "cursor": *cursor,
                    "source": source_name,
                    "data": line.trim_end_matches(['\n', '\r']),
                });
                let _ = j.write_all(format!("{rec}\n").as_bytes());
                *cursor += 1;
            }
            let _ = j.flush();
        }
    })
}

#[allow(clippy::too_many_arguments)]
fn accept_connections(
    conns: boot_control::Conns,
    running: Arc<AtomicBool>,
    stop_requested: Arc<AtomicBool>,
    force_stop: Arc<AtomicBool>,
    scrollback: &Arc<Mutex<ScrollbackRing>>,
    sandbox_dir: &Path,
    sandbox_name: &str,
    started_at: &str,
    config_hash: &str,
    stdin_writer: Arc<Mutex<std::io::PipeWriter>>,
    subscribers: Subscribers,
    next_subscriber_id: Arc<AtomicU64>,
    secrets: Arc<secrets::SecretStore>,
    volumes: Arc<volumes::VolumeRegistry>,
    exec_session: Arc<Mutex<Option<ExecHandle>>>,
    end: Arc<End>,
    restart_requested: Arc<AtomicBool>,
    restart_reply: RestartReply,
    sandbox: Arc<Mutex<Option<RuntimeSandbox>>>,
) {
    let started_at = started_at.to_string();
    let config_hash = config_hash.to_string();
    let sandbox_name = sandbox_name.to_string();
    let sandbox_dir = sandbox_dir.to_path_buf();
    let force = force_stop.clone();
    let dir = sandbox_dir.clone();
    let ending = end.clone();

    let mut on_connection = |stream: LocalStream, owed: owed::Owed| {
        debug!("Control connection accepted");
        let scrollback = scrollback.clone();
        let running = running.clone();
        let stop_requested = stop_requested.clone();
        let force_stop = force_stop.clone();
        let sandbox_dir = sandbox_dir.clone();
        let sandbox_name = sandbox_name.clone();
        let started_at = started_at.clone();
        let config_hash = config_hash.clone();
        let stdin_writer = stdin_writer.clone();
        let subscribers = subscribers.clone();
        let next_subscriber_id = next_subscriber_id.clone();
        let secrets = secrets.clone();
        let volumes = volumes.clone();
        let exec_session = exec_session.clone();
        let end = end.clone();
        let restart_requested = restart_requested.clone();
        let restart_reply = restart_reply.clone();
        let sandbox = sandbox.clone();

        std::thread::spawn(move || {
            handle_connection(
                stream,
                &owed,
                &running,
                &stop_requested,
                &force_stop,
                &scrollback,
                &sandbox_dir,
                &sandbox_name,
                &started_at,
                &config_hash,
                stdin_writer,
                subscribers,
                next_subscriber_id,
                secrets,
                volumes,
                exec_session,
                end,
                restart_requested,
                restart_reply,
                sandbox,
            );
        });
    };
    serve_control_endpoint(&conns, &running, &dir, &force, &ending, &mut on_connection);
}

/// Serve control connections for the life of the process. They come from
/// the endpoint's only accept loop (`boot_control::spawn`, after
/// `BootServer::finish`); a connection that arrives once `running` is false
/// (shutdown in progress) may stop or kill the sandbox, ask its status or wait
/// for its end; any other request is refused, and one that says nothing is closed
/// ([`boot_control::serve_stopping`]). The listener stays open (the accept loop
/// holds it), and the endpoint stays on disk, until the supervisor removes it
/// after teardown; it ends only when every request it was asked is answered
/// ([`owed`]).
fn serve_control_endpoint(
    conns: &boot_control::Conns,
    running: &AtomicBool,
    sandbox_dir: &Path,
    force_stop: &Arc<AtomicBool>,
    end: &Arc<End>,
    mut on_connection: impl FnMut(LocalStream, owed::Owed),
) {
    for (stream, owed) in conns.iter() {
        if running.load(Ordering::SeqCst) {
            on_connection(stream, owed);
        } else {
            let (dir, force_stop) = (sandbox_dir.to_path_buf(), force_stop.clone());
            let end = end.clone();
            std::thread::spawn(move || {
                boot_control::serve_stopping(stream, &owed, &dir, &force_stop, &end)
            });
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: LocalStream,
    owed: &owed::Owed,
    _running: &AtomicBool,
    stop_requested: &AtomicBool,
    force_stop: &AtomicBool,
    scrollback: &Arc<Mutex<ScrollbackRing>>,
    sandbox_dir: &Path,
    _sandbox_name: &str,
    _started_at: &str,
    _config_hash: &str,
    stdin_writer: Arc<Mutex<std::io::PipeWriter>>,
    subscribers: Subscribers,
    next_subscriber_id: Arc<AtomicU64>,
    secrets: Arc<secrets::SecretStore>,
    volumes: Arc<volumes::VolumeRegistry>,
    exec_session: Arc<Mutex<Option<ExecHandle>>>,
    end: Arc<End>,
    restart_requested: Arc<AtomicBool>,
    restart_reply: RestartReply,
    sandbox: Arc<Mutex<Option<RuntimeSandbox>>>,
) {
    // Only our own user may drive the supervisor. The endpoint is user-only
    // as well (0600 socket / user-only pipe DACL); this also covers an
    // endpoint whose permissions were loosened (TTY-9 #297).
    match stream.peer_is_same_user() {
        Ok(true) => {}
        Ok(false) => {
            let _ = stream.write_all(
                serde_json::to_string(&ControlResponse::Error {
                    message: "Permission denied: peer UID mismatch".to_string(),
                })
                .unwrap_or_default()
                .as_bytes(),
            );
            let _ = stream.write_all(b"\n");
            return;
        }
        Err(e) => {
            warn!("control connection: cannot read peer credentials: {}", e);
            return;
        }
    }

    let read_stream = match stream.try_clone() {
        Ok(s) => s,
        Err(e) => {
            debug!("Failed to clone control stream: {}", e);
            return;
        }
    };
    let mut reader = BufReader::new(read_stream);
    let mut line = String::new();
    let mut first = true;

    loop {
        line.clear();
        if !first {
            // The last request has its answer.
            owed.nothing();
        }
        match transport::read_line_bounded(&mut reader, &mut line, transport::MAX_CONTROL_LINE) {
            Ok(0) => break, // EOF
            Ok(_) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }

                if first {
                    first = false;
                    if let Ok(nanosb_protocol::Request::Hello(hello)) =
                        serde_json::from_str::<nanosb_protocol::Request>(trimmed)
                    {
                        let ctx = proto::Ctx {
                            sandbox_dir,
                            sandbox_name: _sandbox_name,
                            started_at: _started_at,
                            config_hash: _config_hash,
                            scrollback,
                            subscribers: &subscribers,
                            stdin_writer: stdin_writer.clone(),
                            stop_requested,
                            force_stop,
                            running: _running,
                            next_subscriber_id: &next_subscriber_id,
                            secrets: secrets.as_ref(),
                            volumes: volumes.as_ref(),
                            exec_session: exec_session.as_ref(),
                            end: end.as_ref(),
                            owed,
                            restart_requested: restart_requested.as_ref(),
                            restart_reply: restart_reply.as_ref(),
                        };
                        proto::serve(stream, reader, &ctx, hello);
                        return;
                    }
                }

                let request: ControlRequest = match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(e) => {
                        let resp = serde_json::to_string(&ControlResponse::Error {
                            message: format!("Invalid request: {}", e),
                        })
                        .unwrap_or_default();
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(b"\n");
                        continue;
                    }
                };

                match request {
                    ControlRequest::Attach {} | ControlRequest::LogsFollow { .. } => owed.nothing(),
                    _ => owed.asked(),
                }
                match request {
                    ControlRequest::Ping {} => {
                        let resp = serde_json::to_string(&ControlResponse::Ok {
                            version: PROTOCOL_VERSION.to_string(),
                        })
                        .unwrap_or_default();
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(b"\n");
                    }
                    ControlRequest::Status {} => {
                        let state = read_current_state(sandbox_dir);
                        let resp = serde_json::to_string(&ControlResponse::Status {
                            state: state.state,
                            pid: state.pid,
                            exit_code: state.exit_code,
                            started_at: state.started_at,
                            config_hash: state.config_hash,
                        })
                        .unwrap_or_default();
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(b"\n");
                    }
                    ControlRequest::Stop { force } => {
                        if force.unwrap_or(false) {
                            KILLS.fetch_add(1, Ordering::SeqCst);
                            force_stop.store(true, Ordering::SeqCst);
                        }
                        stop_requested.store(true, Ordering::SeqCst);
                        record_ending(sandbox_dir, true);
                        let resp = serde_json::to_string(&ControlResponse::Ok {
                            version: PROTOCOL_VERSION.to_string(),
                        })
                        .unwrap_or_default();
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(b"\n");
                    }
                    ControlRequest::Attach {} => {
                        if let Ok(sb) = scrollback.lock() {
                            let data = sb.read_all();
                            if !data.is_empty() {
                                let frame = serde_json::to_string(&AttachFrame::Output {
                                    data: String::from_utf8_lossy(&data).to_string(),
                                })
                                .unwrap_or_default();
                                let _ = stream.write_all(frame.as_bytes());
                                let _ = stream.write_all(b"\n");
                            }
                        }

                        let subscriber_id = next_subscriber_id.fetch_add(1, Ordering::SeqCst);
                        let mut registered = false;
                        if let Ok(clone) = stream.try_clone() {
                            let _ = clone.set_write_timeout(Some(Duration::from_secs(5)));
                            if let Ok(mut subs) = subscribers.lock() {
                                subs.push((subscriber_id, Arc::new(Mutex::new(clone))));
                                registered = true;
                                info!(
                                    "attach: subscriber {} registered (total {})",
                                    subscriber_id,
                                    subs.len()
                                );
                            }
                        }

                        let mut input_line = String::new();
                        loop {
                            input_line.clear();
                            match transport::read_line_bounded(
                                &mut reader,
                                &mut input_line,
                                transport::MAX_CONTROL_LINE,
                            ) {
                                Ok(0) => break,
                                Ok(_) => {
                                    if let Ok(AttachInput::Input { data }) =
                                        serde_json::from_str::<AttachInput>(input_line.trim())
                                    {
                                        if let Ok(mut w) = stdin_writer.lock() {
                                            let _ = w.write_all(data.as_bytes());
                                            let _ = w.flush();
                                        }
                                    }
                                }
                                Err(_) => break,
                            }
                        }

                        if registered {
                            if let Ok(mut subs) = subscribers.lock() {
                                subs.retain(|(id, _)| *id != subscriber_id);
                            }
                            info!("attach: subscriber {} unregistered", subscriber_id);
                        }
                    }
                    ControlRequest::LogsFollow { tail } => {
                        // Send scrollback replay (tail N bytes)
                        if let Some(n) = tail {
                            if let Ok(sb) = scrollback.lock() {
                                let data = sb.read_tail(n);
                                if !data.is_empty() {
                                    let frame = serde_json::to_string(&AttachFrame::Output {
                                        data: String::from_utf8_lossy(&data).to_string(),
                                    })
                                    .unwrap_or_default();
                                    let _ = stream.write_all(frame.as_bytes());
                                    let _ = stream.write_all(b"\n");
                                }
                            }
                        } else {
                            // Send all scrollback
                            if let Ok(sb) = scrollback.lock() {
                                let data = sb.read_all();
                                if !data.is_empty() {
                                    let frame = serde_json::to_string(&AttachFrame::Output {
                                        data: String::from_utf8_lossy(&data).to_string(),
                                    })
                                    .unwrap_or_default();
                                    let _ = stream.write_all(frame.as_bytes());
                                    let _ = stream.write_all(b"\n");
                                }
                            }
                        }

                        // In a real implementation, we'd stream live output here.
                        // For now, send exit and close.
                        let frame = serde_json::to_string(&AttachFrame::Exit { code: 0 })
                            .unwrap_or_default();
                        let _ = stream.write_all(frame.as_bytes());
                        let _ = stream.write_all(b"\n");
                    }
                    ControlRequest::ExposePort { port } => {
                        // Forward to the guest's loopback (Codex's callback binds 127.0.0.1).
                        let result = sandbox
                            .lock()
                            .map_err(|_| "sandbox lock poisoned".to_string())
                            .and_then(|sb| {
                                sb.as_ref()
                                    .ok_or_else(|| "sandbox not started".to_string())
                                    .and_then(|s| s.expose_port_to(port, "127.0.0.1"))
                            });
                        let resp = match result {
                            Ok(()) => serde_json::to_string(&ControlResponse::Ok {
                                version: PROTOCOL_VERSION.to_string(),
                            })
                            .unwrap_or_default(),
                            Err(e) => serde_json::to_string(&ControlResponse::Error {
                                message: format!("expose_port failed: {}", e),
                            })
                            .unwrap_or_default(),
                        };
                        let _ = stream.write_all(resp.as_bytes());
                        let _ = stream.write_all(b"\n");
                    }
                }
            }
            Err(ref e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                debug!("Read error on control connection: {}", e);
                break;
            }
        }
    }
}

/// This process's own creation stamp
/// (`nanosb_platform::process::ProcessHandle::creation_stamp`), read once
/// and written with `supervisor_pid` as `state.json` `supervisor_created`,
/// so a client can tell this supervisor from a later process given the same
/// pid. `None` when it cannot be read (the field is then omitted).
pub(crate) fn own_creation_stamp() -> Option<u64> {
    static STAMP: std::sync::OnceLock<Option<u64>> = std::sync::OnceLock::new();
    *STAMP.get_or_init(|| {
        process::ProcessHandle::open(std::process::id() as i32)
            .and_then(|h| h.creation_stamp())
            .map_err(|e| warn!("cannot read this process's creation stamp: {e}"))
            .ok()
    })
}

/// The `started_at` of an in-place restart's run: the one its `Starting`
/// state (written by the restart handler) names, else `now()`.
fn restart_run_started_at(written: &SupervisorState, now: impl FnOnce() -> String) -> String {
    if written.state == SandboxState::Starting && !written.started_at.is_empty() {
        written.started_at.clone()
    } else {
        now()
    }
}

fn read_current_state(sandbox_dir: &Path) -> SupervisorState {
    let state_path = sandbox_dir.join("state.json");
    let state = std::fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(SupervisorState {
            sandbox_name: String::new(),
            state: SandboxState::Error,
            pid: None,
            exit_code: None,
            started_at: String::new(),
            config_hash: String::new(),
            exited_at_ms: None,
            supervisor_pid: None,
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        });
    reconcile(state)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    /// No chunk is lost when the log begins anew, and a follower that is behind reads
    /// on in the one that was rotated.
    #[test]
    fn a_log_that_begins_anew_loses_nothing() {
        use nanosb_host::supervisor::log_tail::LogTail;
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("console.log"), "the last run's").unwrap();
        std::fs::write(dir.path().join("supervisor.log"), "this one's").unwrap();
        super::begin_logs(dir.path());
        assert!(!dir.path().join("console.log").exists());
        assert!(dir.path().join("supervisor.log").exists());

        let mut log = super::ConsoleLog::open(dir.path()).unwrap();
        log.max = 100;
        let mut tail = LogTail::new(dir.path().join("console.log"));
        let (mut all, mut read) = (String::new(), String::new());
        for i in 0..40 {
            let line = format!("line {i}\n");
            log.write(line.as_bytes());
            all.push_str(&line);
            // Behind by up to seven lines, over a rotation too.
            if i % 7 == 0 {
                read.push_str(&tail.read().unwrap());
            }
        }
        read.push_str(&tail.read().unwrap());
        assert_eq!(read, all);
        assert!(dir.path().join("console.log.3").exists());
    }

    /// What a VM says while it stops is in the log.
    #[test]
    fn a_console_is_read_to_its_end() {
        use std::io::Write;
        let dir = tempfile::tempdir().unwrap();
        let log = super::ConsoleLog::open(dir.path()).unwrap();
        let (from, mut to) = std::io::pipe().unwrap();
        let reader = super::spawn_output_reader(
            from,
            std::sync::Arc::new(std::sync::Mutex::new(super::ScrollbackRing::new(100))),
            std::sync::Arc::new(std::sync::Mutex::new(log)),
            dir.path().to_path_buf(),
            std::sync::Arc::new(std::sync::Mutex::new(Vec::new())),
            nanosb_protocol::LogSource::Stdout,
            None,
            std::sync::Arc::new(nanosb_monitor::Redactor::with_random_key()),
        );
        for _ in 0..50 {
            to.write_all(b"goes on ").unwrap();
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        to.write_all(b"the end").unwrap();
        drop(to);
        reader.join().unwrap();
        let said = std::fs::read_to_string(dir.path().join("console.log")).unwrap();
        assert!(said.ends_with("goes on the end"), "{said}");
    }

    /// The stamp written as `supervisor_created` is this process's own,
    /// read the same way a client reads a live process's
    /// (`ProcessHandle::creation_stamp`).
    #[test]
    fn the_recorded_creation_stamp_is_this_process() {
        let me = nanosb_platform::process::ProcessHandle::open(std::process::id() as i32)
            .unwrap()
            .creation_stamp()
            .unwrap();
        assert_eq!(super::own_creation_stamp(), Some(me));
        assert_eq!(super::own_creation_stamp(), Some(me), "read once, stable");
    }

    /// An in-place restart is a new run: its `Starting` state (written by
    /// the restart handler) names it, and the `Running`, `error` and final
    /// `stopped` states the loop writes for it keep that `started_at`, so a
    /// client can tell the runs apart and match a run's end to it.
    #[test]
    fn a_restart_keeps_the_run_its_starting_state_names() {
        let mut written = super::read_current_state(tempfile::tempdir().unwrap().path());
        written.state = super::SandboxState::Starting;
        written.started_at = "2026-12-13T10:00:00.5Z".into();
        assert_eq!(
            super::restart_run_started_at(&written, || "now".into()),
            "2026-12-13T10:00:00.5Z"
        );
        // Nothing usable written: a fresh time.
        written.started_at.clear();
        assert_eq!(
            super::restart_run_started_at(&written, || "now".into()),
            "now"
        );
        written.started_at = "old".into();
        written.state = super::SandboxState::Running;
        assert_eq!(
            super::restart_run_started_at(&written, || "now".into()),
            "now"
        );
    }

    #[test]
    fn supervisor_records_the_shared_config_hash() {
        // The hash `nanosb apply` compares against (not the legacy raw one).
        let json = r#"{"name":"web","image":"alpine","env":{},"labels":{"nanosb.agent":"x"}}"#;
        let dir = tempfile::tempdir().unwrap();
        let env: std::collections::HashMap<String, String> =
            [("API_KEY".to_string(), "sekret".to_string())].into();
        // No salt (a sandbox from before env digests): the config hash alone.
        assert_eq!(
            super::recorded_config_hash(json, &env, dir.path()),
            nanosb_host::apply::config_hash(json)
        );
        assert_ne!(
            super::recorded_config_hash(json, &env, dir.path()),
            nanosb_host::apply::legacy_config_hash(json)
        );
        // With a salt: the same as `plan_apply` computes, never the value.
        nanosb_host::apply::ensure_env_salt(dir.path()).unwrap();
        let salt = nanosb_host::apply::read_env_salt(dir.path());
        let h = super::recorded_config_hash(json, &env, dir.path());
        assert_eq!(
            h,
            nanosb_host::apply::recorded_hash(json, &env, salt.as_ref())
        );
        assert!(h.starts_with(&nanosb_host::apply::config_hash(json)));
        assert!(!h.contains("sekret"));
    }

    use super::*;
    use nanosb_platform::local::LocalListener;

    #[cfg(unix)]
    #[test]
    fn dir_size_counts_allocated_bytes_of_sparse_files() {
        let dir = std::env::temp_dir().join(format!("nanosb-dir-size-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        // 20 GiB apparent, nothing written: must not count toward the quota.
        std::fs::File::create(dir.join("docker-data.img"))
            .unwrap()
            .set_len(20 * 1024 * 1024 * 1024)
            .unwrap();
        std::fs::write(dir.join("sub/real"), vec![1u8; 64 * 1024]).unwrap();
        let size = dir_size(&dir);
        let _ = std::fs::remove_dir_all(&dir);
        assert!(size >= 64 * 1024, "real data counted: {size}");
        assert!(size < 16 * 1024 * 1024, "sparse image not counted: {size}");
    }

    #[test]
    fn drain_only_on_graceful_stop_with_docker() {
        let mut cfg: SandboxConfig =
            serde_json::from_str(r#"{"name":"t","image":"x"}"#).expect("minimal config parses");
        let docker = |enabled: bool| runtime::config::DockerConfig {
            enabled,
            ..serde_json::from_str("{}").expect("default docker config parses")
        };
        for (docker_cfg, force, exec, want) in [
            (Some(true), false, true, true),
            (Some(true), true, true, false),
            (Some(true), false, false, false),
            (Some(false), false, true, false),
            (None, false, true, false),
        ] {
            cfg.docker = docker_cfg.map(docker);
            assert_eq!(
                should_drain_docker(&cfg, force, exec),
                want,
                "docker={docker_cfg:?} force={force} exec={exec}"
            );
        }
    }

    #[test]
    fn restart_regrows_a_tail_discarded_docker_data_disk() {
        let dir = tempfile::TempDir::new().unwrap();
        let mut cfg: SandboxConfig =
            serde_json::from_str(r#"{"name":"t","image":"x"}"#).expect("minimal config parses");
        let size = 4 * 1024 * 1024;
        cfg.docker = Some(runtime::config::DockerConfig {
            enabled: true,
            data_size_bytes: size,
            ..serde_json::from_str("{}").expect("default docker config parses")
        });
        // What a tail discard leaves behind: the image 64 KiB short.
        let img = dir.path().join("docker-data.img");
        std::fs::File::create(&img)
            .unwrap()
            .set_len(size - 64 * 1024)
            .unwrap();
        restore_docker_data_disk(&cfg, dir.path());
        assert_eq!(std::fs::metadata(&img).unwrap().len(), size);

        // Without Docker nothing is created.
        let plain = tempfile::TempDir::new().unwrap();
        cfg.docker = None;
        restore_docker_data_disk(&cfg, plain.path());
        assert!(!plain.path().join("docker-data.img").exists());
    }

    #[test]
    fn graceful_stop_wait_covers_drain_and_stop() {
        assert!(GRACEFUL_STOP_WAIT >= DOCKER_DRAIN_IO_TIMEOUT + STOP_BASE_WAIT);
        // The guest's own graceful end, then a forced drain, fit the stop.
        assert!(GUEST_STOP_WAIT > GUEST_STOP_WORST);
        assert!(STOP_BASE_WAIT >= GUEST_STOP_WAIT + FORCED_DRAIN_WAIT);
        assert!(DOCKER_DRAIN_IO_TIMEOUT.as_secs() > DOCKER_DRAIN_SCRIPT_TIMEOUT_SECS);
    }

    /// While a save runs its progress is in `save-progress.json`, its time of
    /// growth moving only when it grows; the file goes with the save.
    #[test]
    fn a_save_in_progress_is_told_to_every_client() {
        use nanosb_host::supervisor::save_progress;
        let dir = tempfile::tempdir().unwrap();
        let steps = Arc::new(Mutex::new(vec![Some(5), Some(5), Some(9), None]));
        let next = steps.clone();
        let report = SaveReport::every(dir.path(), Duration::from_millis(20), move || {
            let mut s = next.lock().unwrap();
            if s.len() > 1 {
                s.remove(0)
            } else {
                s[0]
            }
        });
        let mut seen = Vec::new();
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            let p = save_progress::read(dir.path());
            if seen.last() != Some(&p.map(|p| p.moved_bytes)) {
                seen.push(p.map(|p| p.moved_bytes));
            }
            if steps.lock().unwrap().len() == 1 && p.is_none() {
                break;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        assert_eq!(seen.iter().flatten().copied().collect::<Vec<_>>(), [5, 9]);
        assert_eq!(seen.last(), Some(&None), "cleared when no save runs");
        drop(report);
        // A report dropped during a save removes the file.
        let report = SaveReport::every(dir.path(), Duration::from_millis(20), || Some(1));
        std::thread::sleep(Duration::from_millis(100));
        assert!(save_progress::moving(dir.path()).is_some());
        drop(report);
        assert!(save_progress::read(dir.path()).is_none());
    }

    #[test]
    fn host_apply_waits_as_long_as_a_graceful_stop() {
        assert_eq!(
            GRACEFUL_STOP_WAIT.as_secs(),
            nanosb_host::apply::STOP_WAIT_SECS
        );
    }

    #[test]
    fn a_vm_exit_wins_over_a_monitoring_failure() {
        // The failure and the VM's exit seen in the same loop iteration:
        // the exit decides, in either order of arrival.
        assert!(!monitoring_failure_stops(true));
        // The VM still runs: the failure stops it.
        assert!(monitoring_failure_stops(false));
    }

    #[test]
    fn final_exit_code_keeps_crashes_and_requested_stops_apart() {
        // VM ended on its own: report what happened.
        assert_eq!(final_exit_code(true, Some(0)), 0);
        assert_eq!(final_exit_code(true, Some(3)), 3);
        assert_eq!(final_exit_code(true, Some(134)), 134); // SIGABRT
        assert_eq!(final_exit_code(true, None), 255);
        // Requested stop: our own SIGTERM/SIGKILL is not a failure.
        assert_eq!(final_exit_code(false, Some(143)), 0);
        assert_eq!(final_exit_code(false, Some(137)), 0);
        assert_eq!(final_exit_code(false, None), 0);
        assert_eq!(final_exit_code(false, Some(1)), 1);
    }

    #[test]
    fn drain_script_is_posix_and_ordered() {
        let script = docker_drain_script();
        let stopped = script.find("\"state\":\"stopped\"").unwrap();
        let term = script.find("kill -TERM").unwrap();
        assert!(stopped < term, "stopped must be written before TERM");
        assert!(script.contains(runtime::config::DOCKER_STATUS_PATH));
        assert!(script.contains("/run/docker.pid"));
        let sync = script.find("\nsync\n").unwrap();
        let umount = script.find("umount /var/lib/docker").unwrap();
        assert!(
            term < sync && sync < umount,
            "sync, then unmount the data disk"
        );
        assert!(script.contains("mount -o remount,ro /var/lib/docker"));
        assert!(script.trim_end().ends_with("exit 0"));
    }

    /// The pre-refactor production script, verbatim.
    const LEGACY_DRAIN_SCRIPT: &str = r#"STATUS=/run/nanosb/docker-status.json
mkdir -p /run/nanosb
printf '%s' '{"state":"stopped","restarts":0,"updated_ms":0}' > "$STATUS.drain.$$" \
  && mv -f "$STATUS.drain.$$" "$STATUS"
PID=$(cat /run/docker.pid 2>/dev/null)
if [ -n "$PID" ] && kill -0 "$PID" 2>/dev/null; then
  kill -TERM "$PID" 2>/dev/null
  i=0
  while [ "$i" -lt 15 ] && kill -0 "$PID" 2>/dev/null; do
    sleep 1
    i=$((i + 1))
  done
fi
sync
umount /var/lib/docker 2>/dev/null || mount -o remount,ro /var/lib/docker 2>/dev/null
exit 0
"#;

    #[test]
    fn production_drain_script_is_byte_identical_to_legacy() {
        assert_eq!(docker_drain_script(), LEGACY_DRAIN_SCRIPT);
    }

    #[cfg(unix)]
    fn run_drain(status: &Path, pidfile: &Path, data: &Path) -> std::process::ExitStatus {
        let script = drain_script(
            status.to_str().unwrap(),
            pidfile.to_str().unwrap(),
            data.to_str().unwrap(),
        );
        std::process::Command::new("sh")
            .arg("-c")
            .arg(script)
            .status()
            .expect("run sh")
    }

    #[cfg(unix)]
    #[test]
    fn drain_script_without_pidfile_writes_stopped_and_exits_zero() {
        let dir = tempfile::tempdir().unwrap();
        let status = dir.path().join("run/docker-status.json");
        let code = run_drain(&status, &dir.path().join("none.pid"), dir.path());
        assert!(code.success());
        let written = std::fs::read_to_string(&status).unwrap();
        assert!(written.contains("\"state\":\"stopped\""), "{written}");
    }

    #[cfg(unix)]
    #[test]
    fn drain_script_terminates_a_live_pid() {
        let dir = tempfile::tempdir().unwrap();
        // Orphan the target (reparented to init) so it is reaped on death and
        // `kill -0` cannot keep succeeding on a zombie child of this process.
        let out = std::process::Command::new("sh")
            .arg("-c")
            .arg("sleep 30 >/dev/null 2>&1 & echo $!")
            .output()
            .unwrap();
        let pid = String::from_utf8(out.stdout).unwrap().trim().to_string();
        assert!(!pid.is_empty());
        let alive = |pid: &str| {
            std::process::Command::new("kill")
                .args(["-0", pid])
                .stderr(std::process::Stdio::null())
                .status()
                .unwrap()
                .success()
        };
        assert!(alive(&pid), "target must be alive before the drain");
        let pidfile = dir.path().join("docker.pid");
        std::fs::write(&pidfile, &pid).unwrap();
        let status = dir.path().join("status.json");
        let started = std::time::Instant::now();
        let code = run_drain(&status, &pidfile, dir.path());
        let elapsed = started.elapsed();
        assert!(code.success());
        // Under 15 s means the TERM ended the wait loop early; the global
        // `sync` alone can take seconds on a busy CI runner.
        assert!(
            elapsed < Duration::from_secs(14),
            "drain took {elapsed:?}; the 15s wait loop ran to completion"
        );
        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while alive(&pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
        let gone = !alive(&pid);
        if !gone {
            let _ = std::process::Command::new("kill")
                .args(["-9", &pid])
                .status();
        }
        assert!(gone, "sleep process survived the drain");
    }

    #[test]
    fn sandbox_dir_ownership_follows_state_json() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!owns_sandbox_dir(dir.path()), "no state: removed, not ours");
        let mut st = SupervisorState {
            sandbox_name: "x".into(),
            state: SandboxState::Running,
            pid: None,
            exit_code: None,
            started_at: String::new(),
            config_hash: String::new(),
            exited_at_ms: None,
            supervisor_pid: Some(std::process::id() as i32),
            supervisor_created: crate::supervisor::own_creation_stamp(),
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        write_state(dir.path(), &st);
        assert!(owns_sandbox_dir(dir.path()));
        st.supervisor_pid = None;
        write_state(dir.path(), &st);
        assert!(owns_sandbox_dir(dir.path()));
        st.supervisor_pid = Some(std::process::id() as i32 + 1);
        write_state(dir.path(), &st);
        assert!(!owns_sandbox_dir(dir.path()), "another supervisor took it");
    }

    #[test]
    fn dir_size_sums_nested_files() {
        let dir = std::env::temp_dir().join(format!("nsb-dirsize-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        std::fs::write(dir.join("a"), vec![0u8; 100]).unwrap();
        std::fs::write(dir.join("sub").join("b"), vec![0u8; 50]).unwrap();
        // Allocated bytes: whole filesystem blocks (Unix), so at least the 150
        // bytes written and exactly the per-file allocations summed.
        let usage = |p: std::path::PathBuf| {
            nanosb_platform::sys::file_usage_bytes(&p, &std::fs::metadata(&p).unwrap())
        };
        let expected = usage(dir.join("a")) + usage(dir.join("sub").join("b"));
        let size = dir_size(&dir);
        let skipped = dir_size_skipping(&dir, &["b"]);
        assert_eq!(skipped, usage(dir.join("a")));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(size, expected);
        assert!(size >= 150);
    }

    #[test]
    fn deadline_for_zero_timeout_is_none() {
        assert!(
            deadline_for(0).is_none(),
            "timeout_secs == 0 must mean no timeout (unlimited)"
        );
    }

    #[test]
    fn deadline_for_nonzero_timeout_is_some() {
        assert!(
            deadline_for(300).is_some(),
            "explicit timeouts must still produce a deadline"
        );
    }

    /// Yields one chunk per read, so a secret can straddle two reads.
    struct ChunkReader(std::collections::VecDeque<Vec<u8>>);
    impl Read for ChunkReader {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self.0.pop_front() {
                Some(c) => {
                    buf[..c.len()].copy_from_slice(&c);
                    Ok(c.len())
                }
                None => Ok(0),
            }
        }
    }

    #[test]
    fn persisted_raw_logs_are_redacted() {
        let dir = tempfile::tempdir().unwrap();
        let logs = dir.path().to_path_buf();
        let console = ConsoleLog::open(&logs).unwrap();
        let redactor = Arc::new(nanosb_monitor::Redactor::with_random_key());
        redactor.add_env("API_TOKEN", "SuperSecretValue123456");
        let reader = ChunkReader(
            [
                b"token=SuperSecret".to_vec(),
                b"Value123456 done\nnext line\npartial".to_vec(),
            ]
            .into(),
        );
        spawn_output_reader(
            reader,
            Arc::new(Mutex::new(ScrollbackRing::new(4096))),
            Arc::new(Mutex::new(console)),
            logs.clone(),
            Arc::new(Mutex::new(Vec::new())),
            nanosb_protocol::LogSource::Stdout,
            None,
            redactor,
        )
        .join()
        .unwrap();
        for f in ["console.log", "stdout.log", "console.jsonl"] {
            let body = std::fs::read_to_string(logs.join(f)).unwrap();
            assert!(!body.contains("SuperSecret"), "{f} leaked: {body}");
            assert!(body.contains("[REDACTED:"), "{f}: {body}");
            assert!(
                body.contains("next line") && body.contains("partial"),
                "{f}: {body}"
            );
        }
        // jsonl keeps one record per line, including the final partial line.
        let jsonl = std::fs::read_to_string(logs.join("console.jsonl")).unwrap();
        assert_eq!(jsonl.lines().count(), 3, "{jsonl}");
    }

    #[test]
    fn test_scrollback_ring_basic() {
        let mut ring = ScrollbackRing::new(16);
        ring.push(b"hello world");
        let data = ring.read_all();
        assert_eq!(String::from_utf8(data).unwrap(), "hello world");
    }

    #[test]
    fn test_scrollback_ring_wraparound() {
        let mut ring = ScrollbackRing::new(8);
        ring.push(b"12345678");
        ring.push(b"ABCD");
        let data = ring.read_all();
        // After wraparound: first 4 bytes overwritten by "ABCD"
        assert_eq!(String::from_utf8(data).unwrap(), "5678ABCD");
    }

    #[test]
    fn test_scrollback_ring_tail() {
        let mut ring = ScrollbackRing::new(16);
        ring.push(b"hello world");
        let tail = ring.read_tail(5);
        assert_eq!(String::from_utf8(tail).unwrap(), "world");
    }

    #[test]
    fn test_scrollback_ring_empty() {
        let ring = ScrollbackRing::new(16);
        assert!(ring.read_all().is_empty());
        assert!(ring.read_tail(10).is_empty());
    }

    #[test]
    fn test_scrollback_ring_capacity_exact() {
        let mut ring = ScrollbackRing::new(5);
        ring.push(b"hello");
        ring.push(b"world");
        let data = ring.read_all();
        assert_eq!(data.len(), 5);
        assert_eq!(String::from_utf8(data).unwrap(), "world");
    }

    #[test]
    fn test_control_request_deserialize() {
        let json = r#"{"type": "ping"}"#;
        let req: ControlRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, ControlRequest::Ping {}));

        let json = r#"{"type": "status"}"#;
        let req: ControlRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, ControlRequest::Status {}));

        let json = r#"{"type": "stop", "force": true}"#;
        let req: ControlRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, ControlRequest::Stop { force: Some(true) }));

        let json = r#"{"type": "attach"}"#;
        let req: ControlRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(req, ControlRequest::Attach {}));

        let json = r#"{"type": "logs_follow", "tail": 100}"#;
        let req: ControlRequest = serde_json::from_str(json).unwrap();
        assert!(matches!(
            req,
            ControlRequest::LogsFollow { tail: Some(100) }
        ));
    }

    #[test]
    fn test_control_response_serialize() {
        let resp = ControlResponse::Ok {
            version: "0.1.0".to_string(),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains(r#""type":"ok""#));
        assert!(json.contains(r#""version":"0.1.0""#));
    }

    #[test]
    fn test_attach_frame_serialize() {
        let frame = AttachFrame::Output {
            data: "hello".to_string(),
        };
        let json = serde_json::to_string(&frame).unwrap();
        assert!(json.contains(r#""type":"output""#));
        assert!(json.contains(r#""data":"hello""#));
    }

    #[test]
    fn test_attach_input_deserialize() {
        let json = r#"{"type": "input", "data": "ls -la\n"}"#;
        let input: AttachInput = serde_json::from_str(json).unwrap();
        assert!(matches!(input, AttachInput::Input { .. }));

        let json = r#"{"type": "resize", "cols": 80, "rows": 24}"#;
        let input: AttachInput = serde_json::from_str(json).unwrap();
        assert!(matches!(input, AttachInput::Resize { cols: 80, rows: 24 }));
    }

    #[test]
    fn test_ephemeral_cleanup_removes_dir() {
        let tmp = std::env::temp_dir().join(format!("nsb-ephemeral-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = |at: &str| {
            let state = serde_json::json!({
                "sandbox_name": "e", "state": "stopped", "pid": null, "exit_code": 0,
                "started_at": at, "config_hash": "h",
            });
            std::fs::write(tmp.join("state.json"), state.to_string()).unwrap();
        };
        // It was started again and has stopped since.
        state("later");
        cleanup_after_stop(&std::env::temp_dir(), &tmp, true, "this");
        assert!(tmp.exists());
        state("this");
        cleanup_after_stop(&std::env::temp_dir(), &tmp, true, "this");
        assert!(!tmp.exists());
    }

    #[test]
    fn test_non_ephemeral_cleanup_keeps_dir() {
        let tmp = std::env::temp_dir().join(format!("nsb-persistent-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        std::fs::write(tmp.join("state.json"), "{}").unwrap();
        cleanup_after_stop(&std::env::temp_dir(), &tmp, false, "this");
        assert!(tmp.exists());
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn test_log_rotation_paths() {
        // Just verify the rotation logic doesn't panic
        let tmp = std::env::temp_dir().join("nanosb-test-rotation");
        let _ = std::fs::create_dir_all(&tmp);

        // Create a test log file
        let log_path = tmp.join("console.log");
        std::fs::write(&log_path, b"test data").ok();

        rotate_logs(&tmp);

        // After rotation, console.log should be gone (renamed to console.log.1)
        assert!(!log_path.exists());
        assert!(tmp.join("console.log.1").exists());

        // Cleanup
        let _ = std::fs::remove_dir_all(&tmp);
    }

    fn running_state(pid: i32) -> SupervisorState {
        SupervisorState {
            sandbox_name: "t".into(),
            state: SandboxState::Running,
            pid: Some(pid),
            exit_code: None,
            started_at: "now".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: None,
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        }
    }

    /// The control connection's peer check (`handle_connection`) accepts
    /// the connecting user through the platform stream type it uses. The
    /// uid/SID plumbing itself is tested in `nanosb-platform`.
    #[test]
    fn control_peer_is_the_connecting_user() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let _client = LocalStream::connect(&path).unwrap();
        let server = listener.accept().unwrap();
        assert!(server.peer_is_same_user().unwrap());
        #[cfg(unix)]
        assert_eq!(server.peer_uid().unwrap(), unsafe { libc::geteuid() });
    }

    #[test]
    fn reconcile_keeps_live_running_state() {
        let state = running_state(std::process::id() as i32);
        let reconciled = reconcile(state.clone());
        assert_eq!(reconciled.state, SandboxState::Running);
        assert_eq!(reconciled.exit_code, None);
    }

    #[test]
    fn reconcile_keeps_terminal_state() {
        let state = SupervisorState {
            sandbox_name: "t".into(),
            state: SandboxState::Stopped,
            pid: None,
            exit_code: Some(3),
            started_at: "now".into(),
            config_hash: "h".into(),
            exited_at_ms: Some(42),
            supervisor_pid: None,
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        let reconciled = reconcile(state.clone());
        assert_eq!(reconciled, state);
    }

    #[test]
    fn reconcile_keeps_running_state_while_supervisor_alive() {
        let mut state = running_state(999_999_999);
        state.supervisor_pid = Some(std::process::id() as i32);
        let reconciled = reconcile(state.clone());
        assert_eq!(reconciled, state);
    }

    /// Spawn `serve_control_endpoint` on a fresh endpoint, fed by the boot
    /// server's accept loop after the start, as in production; returns the
    /// main thread's listener handle, the endpoint path and a
    /// served-connection count.
    fn spawn_control_endpoint(
        running: bool,
    ) -> (
        tempfile::TempDir,
        Arc<LocalListener>,
        PathBuf,
        Arc<AtomicUsize>,
    ) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("control.sock");
        let listener = Arc::new(LocalListener::bind(&path).unwrap());
        let served = Arc::new(AtomicUsize::new(0));
        let running = Arc::new(AtomicBool::new(running));
        let ctl = Arc::new(boot_control::BootControl {
            sandbox_dir: dir.path().to_path_buf(),
            sandbox_name: "box".into(),
            stop_requested: Arc::new(AtomicBool::new(false)),
            force_stop: Arc::new(AtomicBool::new(false)),
            end: Default::default(),
            booting: AtomicBool::new(true),
        });
        let conns = boot_control::spawn(listener.clone(), ctl.clone()).finish(&ctl);
        let s = served.clone();
        let served_dir = dir.path().to_path_buf();
        // Never returns, as in production.
        std::thread::spawn(move || {
            serve_control_endpoint(
                &conns,
                &running,
                &served_dir,
                &Arc::default(),
                &Arc::default(),
                |_stream, _owed| {
                    s.fetch_add(1, Ordering::SeqCst);
                },
            )
        });
        (dir, listener, path, served)
    }

    #[test]
    fn control_endpoint_serves_connections_while_running() {
        let (_dir, _listener, path, served) = spawn_control_endpoint(true);
        let _c = LocalStream::connect(&path).unwrap();
        let deadline = Instant::now() + Duration::from_secs(5);
        while served.load(Ordering::SeqCst) == 0 {
            assert!(Instant::now() < deadline, "connection was not served");
            std::thread::sleep(Duration::from_millis(10));
        }
    }

    /// The endpoint closes a late connection at once, so the socket may
    /// already be shut down when the timeout is set; macOS then fails
    /// `SO_RCVTIMEO` with EINVAL. A closed connection reads EOF without
    /// blocking, so that error is fine; any other is not.
    fn set_read_timeout_racing_close(s: &LocalStream) {
        if let Err(e) = s.set_read_timeout(Some(Duration::from_secs(5))) {
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{e}");
        }
    }

    #[test]
    fn control_endpoint_survives_shutdown_and_closes_late_connections() {
        // Shutdown has begun (`running == false`) but teardown has not finished:
        // the endpoint must still exist (the helper's `stop_sandbox` and the
        // client's NotRunning check key off it), and a late client must get EOF
        // promptly rather than hang.
        let (_dir, listener, path, served) = spawn_control_endpoint(false);
        let mut late = LocalStream::connect(&path).unwrap();
        set_read_timeout_racing_close(&late);
        let start = Instant::now();
        assert_eq!(
            late.read(&mut [0u8; 1]).unwrap(),
            0,
            "late client must see EOF"
        );
        assert!(start.elapsed() < Duration::from_secs(2));
        assert_eq!(served.load(Ordering::SeqCst), 0);
        assert!(path.exists(), "endpoint removed before teardown finished");

        // A second late client is handled the same way (the accept loop
        // did not exit and drop its listener handle).
        let mut again = LocalStream::connect(&path).unwrap();
        set_read_timeout_racing_close(&again);
        assert_eq!(again.read(&mut [0u8; 1]).unwrap(), 0);
        assert!(path.exists());

        // Teardown complete: the supervisor drops its handle and removes the file.
        drop(listener);
        let _ = std::fs::remove_file(&path);
        assert!(!path.exists());
    }

    /// While the sandbox stops, a Kill still gets through, in either framing; what
    /// needs a sandbox that runs is refused, and a Wait gets the end.
    #[test]
    fn a_kill_is_taken_while_the_sandbox_stops() {
        let again = AtomicBool::new(false);
        let ask = |lines: &[&str]| {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("c.sock");
            let listener = LocalListener::bind(&path).unwrap();
            let force = Arc::new(AtomicBool::new(false));
            let flag = force.clone();
            let over = End::default();
            over.is(SandboxState::Stopped, 3);
            if again.load(Ordering::SeqCst) {
                let next = running_state(std::process::id() as i32);
                write_state(dir.path(), &next);
            }
            let t = std::thread::spawn(move || {
                let stream = listener.accept().unwrap();
                let owed = owed::Owed::accepted();
                boot_control::serve_stopping(stream, &owed, dir.path(), &flag, &over)
            });
            let mut c = LocalStream::connect(&path).unwrap();
            for l in lines {
                let _ = c.write_all(format!("{l}\n").as_bytes());
            }
            let mut out = String::new();
            for _ in lines {
                let mut line = String::new();
                let mut byte = [0u8; 1];
                while matches!(c.read(&mut byte), Ok(1)) && byte[0] != b'\n' {
                    line.push(byte[0] as char);
                }
                out.push_str(&line);
            }
            drop(c);
            t.join().unwrap();
            (force.load(Ordering::SeqCst), out)
        };
        let hello = serde_json::to_string(&nanosb_protocol::Request::Hello(
            nanosb_protocol::HelloRequest::current("test"),
        ))
        .unwrap();
        let req = |r: nanosb_protocol::Request| serde_json::to_string(&r).unwrap();
        let kill = |signal| req(nanosb_protocol::Request::Kill { name: None, signal });
        let (forced, out) = ask(&[&hello, &kill(None)]);
        assert!(
            forced && out.contains("hello_ok") && out.contains("\"ok\""),
            "{out}"
        );
        let (forced, out) = ask(&[&hello, &kill(Some(15))]);
        assert!(!forced && out.contains("\"ok\""), "{out}");
        let stop = serde_json::to_string(&ControlRequest::Stop { force: Some(true) }).unwrap();
        assert!(ask(&[&stop]).0);
        let (forced, out) = ask(&[&hello, &req(nanosb_protocol::Request::Pause { name: None })]);
        assert!(!forced && out.contains("\"invalid_state\""), "{out}");
        assert!(out.contains("is stopping; `pause` works"), "{out}");
        // The folder of one that was removed is gone before its supervisor is.
        let status = req(nanosb_protocol::Request::Status { name: None });
        let (_, out) = ask(&[&hello, &status]);
        assert!(out.contains("\"state\":\"stopped\""), "{out}");
        assert!(out.contains("\"exit_code\":3"), "{out}");
        let wait = req(nanosb_protocol::Request::Wait {
            name: None,
            timeout_secs: None,
        });
        let (forced, out) = ask(&[&hello, &wait, &req(nanosb_protocol::Request::Ping)]);
        assert!(!forced && out.contains("\"exit_code\":3"), "{out}");
        assert!(out.contains("\"pong\""), "{out}");
        // Also a large request is told so, and one that is too long why.
        let write = |len: usize| {
            let data = "A".repeat(len);
            format!(r#"{{"type":"fs_write","path":"/f","append":false,"data_base64":"{data}"}}"#)
        };
        let (_, out) = ask(&[&hello, &write(2 << 20)]);
        assert!(out.contains("is stopping; `fs_write` works"), "{out}");
        let (_, out) = ask(&[&hello, &write(17 << 20)]);
        assert!(out.contains("\"bad_request\""), "{out}");
        // The legacy framing has other words for that, and for the state.
        for other in [&*wait, r#"{"type":"ping"}"#] {
            let (_, out) = ask(&[other]);
            assert!(
                out.contains("error") && out.contains("is stopping"),
                "{out}"
            );
        }
        let (_, out) = ask(&[r#"{"type":"status"}"#]);
        assert!(out.contains("\"exit_code\":3"), "{out}");

        // It was started again meanwhile: a kill is meant for that run.
        again.store(true, Ordering::SeqCst);
        let kill = kill(None);
        for asked in [&[&*hello, &*kill][..], &[&*hello, &*status], &[&*stop]] {
            let (forced, out) = ask(asked);
            assert!(!forced && out.contains("started again"), "{out}");
        }
        // Who waits is told the end that this process knows.
        let (_, out) = ask(&[&hello, &wait]);
        assert!(out.contains("\"exit_code\":3"), "{out}");
    }

    /// Who asks how a sandbox ended while it stops is told so once it has.
    #[test]
    fn a_wait_while_the_sandbox_stops_gets_its_end() {
        use std::io::BufRead;
        let (dir, _listener, path, _) = spawn_control_endpoint(false);
        let state = |text: &str, code: &str| {
            let text = format!(
                r#"{{"sandbox_name":"box","state":"{text}","pid":null,"exit_code":{code},"started_at":"t","config_hash":"h","exited_at_ms":7}}"#
            );
            std::fs::write(dir.path().join("s"), text).unwrap();
            // (Windows refuses it at a moment when the file is being read.)
            let until = Instant::now() + Duration::from_secs(5);
            while let Err(e) = std::fs::rename(dir.path().join("s"), dir.path().join("state.json"))
            {
                assert!(Instant::now() < until, "{e}");
                std::thread::sleep(Duration::from_millis(5));
            }
        };
        state("starting", "null");
        let mut c = LocalStream::connect(&path).unwrap();
        c.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        let mut read = BufReader::new(c.try_clone().unwrap());
        let mut line = String::new();
        let mut ask = |req: &nanosb_protocol::Request| {
            let text = serde_json::to_string(req).unwrap();
            c.write_all(format!("{text}\n").as_bytes()).unwrap();
        };
        let hello = nanosb_protocol::HelloRequest::current("test");
        ask(&nanosb_protocol::Request::Hello(hello));
        read.read_line(&mut line).unwrap();
        ask(&nanosb_protocol::Request::Wait {
            name: None,
            timeout_secs: None,
        });
        std::thread::sleep(Duration::from_millis(200));
        state("stopped", "42");
        line.clear();
        read.read_line(&mut line).unwrap();
        assert!(line.contains(r#""exit_code":42"#), "{line}");
        assert!(line.contains(r#""exited_at_ms":7"#), "{line}");
    }

    /// A Kill during a graceful stop ends the VM at once; without one the
    /// watch leaves it alone.
    #[cfg(unix)]
    #[test]
    fn a_kill_cuts_a_graceful_stop_short() {
        use std::os::unix::process::ExitStatusExt;
        let vm = || {
            std::process::Command::new("sleep")
                .arg("30")
                .spawn()
                .unwrap()
        };
        let force = Arc::new(AtomicBool::new(false));
        let mut child = vm();
        let watch = KillWatch::of(Some(child.id() as i32), force.clone());
        std::thread::sleep(Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_none());
        force.store(true, Ordering::SeqCst);
        assert_eq!(child.wait().unwrap().signal(), Some(libc::SIGKILL));
        drop(watch);

        let mut child = vm();
        let force = Arc::new(AtomicBool::new(false));
        drop(KillWatch::of(Some(child.id() as i32), force.clone()));
        std::thread::sleep(Duration::from_millis(50));
        force.store(true, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert!(child.try_wait().unwrap().is_none(), "its stop was over");
        child.kill().unwrap();
        child.wait().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_marks_dead_running_pid_as_stopped() {
        let mut child = std::process::Command::new("sh")
            .arg("-c")
            .arg("exit 7")
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        assert_eq!(child.wait().unwrap().code(), Some(7));
        // The pid is now dead and reaped; kill(pid, 0) fails with ESRCH.
        let reconciled = reconcile(running_state(pid));
        assert_eq!(reconciled.state, SandboxState::Stopped);
        assert_eq!(reconciled.exit_code, Some(255));
        assert!(reconciled.exited_at_ms.is_some());
    }

    #[cfg(unix)]
    #[test]
    fn reconcile_uses_128_plus_signal_for_killed_zombie() {
        // A zombie killed by SIGKILL must reconcile to 137 (128 + SIGKILL).
        let pid = unsafe { libc::fork() };
        if pid == 0 {
            unsafe {
                libc::kill(libc::getpid(), libc::SIGKILL);
                libc::_exit(1);
            }
        }
        assert!(pid > 0, "fork failed");
        let mut tries = 0;
        while !is_zombie(pid) && tries < 200 {
            std::thread::sleep(Duration::from_millis(10));
            tries += 1;
        }
        assert!(is_zombie(pid), "child never became a zombie");
        let reconciled = reconcile(running_state(pid));
        assert_eq!(reconciled.state, SandboxState::Stopped);
        assert_eq!(reconciled.exit_code, Some(137));
        let mut status: libc::c_int = 0;
        unsafe {
            libc::waitpid(pid, &mut status, 0);
        }
    }

    /// Whether `pid` is a zombie (exited but not yet reaped), via `ps`.
    #[cfg(unix)]
    fn is_zombie(pid: i32) -> bool {
        let out = std::process::Command::new("ps")
            .args(["-o", "state=", "-p", &pid.to_string()])
            .output();
        match out {
            Ok(o) => String::from_utf8_lossy(&o.stdout).trim().starts_with('Z'),
            Err(_) => false,
        }
    }

    fn guest_config() -> runtime::config::SandboxConfig {
        let mut c = runtime::config::SandboxConfig::builder()
            .name("t")
            .image("alpine")
            .build();
        c.vsock_socket = Some("exec.sock".into());
        c
    }

    fn guest_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nsb-guest-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// A VM that exits during boot (a fake child here) ends the guest wait
    /// at once, not after the cap.
    #[test]
    fn a_vm_that_exits_during_boot_ends_the_guest_wait_at_once() {
        let dir = guest_dir("exit");
        #[cfg(unix)]
        let mut vm = std::process::Command::new("sh");
        #[cfg(unix)]
        vm.args(["-c", "sleep 0.2; exit 3"]);
        // `cmd` has no sub-second sleep: this child exits as soon as it starts.
        #[cfg(windows)]
        let mut vm = std::process::Command::new("cmd");
        #[cfg(windows)]
        vm.args(["/C", "exit", "3"]);
        let vm = Mutex::new(vm.spawn().unwrap());
        let t0 = Instant::now();
        let r = wait_for_guest_exec(
            &guest_config(),
            &dir,
            GUEST_WAIT,
            &|| vm.lock().unwrap().try_wait().unwrap().is_some(),
            &|| false,
        );
        assert_eq!(r, GuestWait::VmExited);
        assert!(t0.elapsed() < Duration::from_secs(1), "{:?}", t0.elapsed());
        let _ = std::fs::remove_dir_all(dir);
    }

    /// The exec channel's host end is a Unix socket here (`ExecClient`).
    #[cfg(unix)]
    #[test]
    fn a_vm_that_runs_waits_for_its_agent_up_to_the_cap() {
        use std::os::unix::net::UnixListener;
        let dir = guest_dir("cap");
        let r = wait_for_guest_exec(
            &guest_config(),
            &dir,
            Duration::from_millis(300),
            &|| false,
            &|| false,
        );
        assert_eq!(r, GuestWait::TimedOut);
        // The VM's end of the socket accepts and closes while the agent is
        // not up (as libkrun does): not ready.
        let listener = UnixListener::bind(dir.join("exec.sock")).unwrap();
        let closer = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            drop(s);
            listener
        });
        let r = wait_for_guest_exec(
            &guest_config(),
            &dir,
            Duration::from_millis(300),
            &|| false,
            &|| false,
        );
        assert_eq!(r, GuestWait::TimedOut);
        // An agent that answers ends the wait as ready; no vsock: nothing to wait for.
        drop(closer.join().unwrap());
        std::fs::remove_file(dir.join("exec.sock")).unwrap();
        let listener = UnixListener::bind(dir.join("exec.sock")).unwrap();
        let agent = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut body = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut body).unwrap();
            // The exec channel handshake (`ExecClient::probe`); an agent
            // that does not speak v2 answers it with an error event (v1).
            assert!(String::from_utf8_lossy(&body).contains("hello"), "{body:?}");
            let reply = br#"{"type":"error","message":"unknown request"}"#;
            s.write_all(&(reply.len() as u32).to_le_bytes()).unwrap();
            s.write_all(reply).unwrap();
        });
        let r = wait_for_guest_exec(&guest_config(), &dir, GUEST_WAIT, &|| true, &|| true);
        assert_eq!(r, GuestWait::Ready);
        agent.join().unwrap();
        let mut plain = guest_config();
        plain.vsock_socket = None;
        assert_eq!(
            wait_for_guest_exec(&plain, &dir, GUEST_WAIT, &|| true, &|| false),
            GuestWait::Ready
        );
        let _ = std::fs::remove_dir_all(dir);
    }

    /// A guest whose agent never answers (no `exec.sock` listener): the
    /// control socket still answers `status` and `kill` while the supervisor
    /// waits, the kill ends the wait at once, and without one the wait ends
    /// at the cap (the start then fails, see `vm_log::timeout_reason`).
    #[test]
    fn a_guest_that_never_answers_keeps_the_control_socket_served() {
        use std::io::BufRead;
        let dir = guest_dir("silent");
        write_state(
            &dir,
            &SupervisorState {
                sandbox_name: "box".into(),
                state: SandboxState::Starting,
                pid: None,
                exit_code: None,
                started_at: "t".into(),
                config_hash: "h".into(),
                exited_at_ms: None,
                supervisor_pid: Some(std::process::id() as i32),
                supervisor_created: crate::supervisor::own_creation_stamp(),
                boot: None,
                failure: None,
                workload_ended: false,
                notices: Vec::new(),
                exec_ready: false,
                ending: false,
                ended_unseen: false,
                stop_asked: false,
            },
        );
        let ctl = Arc::new(boot_control::BootControl {
            sandbox_dir: dir.clone(),
            sandbox_name: "box".into(),
            stop_requested: Arc::new(AtomicBool::new(false)),
            force_stop: Arc::new(AtomicBool::new(false)),
            end: Default::default(),
            booting: AtomicBool::new(true),
        });
        let server = boot_control::spawn(boot_control::bind(&dir).unwrap().listener, ctl.clone());

        // No stop: the wait runs to its cap.
        let t0 = Instant::now();
        let r = wait_for_guest_exec(
            &guest_config(),
            &dir,
            Duration::from_millis(400),
            &|| false,
            &|| ctl.stop_requested(),
        );
        assert_eq!(r, GuestWait::TimedOut);
        assert!(t0.elapsed() >= Duration::from_millis(400));

        // A client asks for the state, then kills, while the wait runs.
        let sock = dir.join("control.sock");
        let client = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            let s = LocalStream::connect(&sock).unwrap();
            s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut w = s.try_clone().unwrap();
            let mut r = BufReader::new(s);
            let mut ask = |line: &str| {
                w.write_all(format!("{line}\n").as_bytes()).unwrap();
                let mut resp = String::new();
                r.read_line(&mut resp).unwrap();
                resp
            };
            (
                ask(r#"{"type":"status"}"#),
                ask(r#"{"type":"stop","force":true}"#),
            )
        });
        let t0 = Instant::now();
        let r = wait_for_guest_exec(&guest_config(), &dir, GUEST_WAIT, &|| false, &|| {
            ctl.stop_requested()
        });
        assert_eq!(r, GuestWait::Stopped);
        assert!(t0.elapsed() < Duration::from_secs(5), "{:?}", t0.elapsed());
        let (status, stop) = client.join().unwrap();
        assert!(status.contains("\"starting\""), "{status}");
        assert!(stop.contains("\"ok\""), "{stop}");
        assert!(ctl.force_stop.load(Ordering::SeqCst));

        drop(server.finish(&ctl));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn the_guest_wait_defaults_to_90_s_and_the_env_var_overrides_it() {
        assert_eq!(guest_wait_from(None), Duration::from_secs(90));
        assert_eq!(guest_wait_from(Some("")), Duration::from_secs(90));
        assert_eq!(guest_wait_from(Some(" 15 ")), Duration::from_secs(15));
        assert_eq!(guest_wait_from(Some("0")), Duration::from_secs(90));
        assert_eq!(guest_wait_from(Some("-3")), Duration::from_secs(90));
        assert_eq!(guest_wait_from(Some("soon")), Duration::from_secs(90));
    }

    /// The failed start lands in `state.json` as `error` with the phase
    /// and the VM's reason; the rest of the starting state is kept.
    #[test]
    fn a_failed_start_is_written_with_its_reason() {
        let dir = guest_dir("failed");
        let base = SupervisorState {
            sandbox_name: "box".into(),
            state: SandboxState::Starting,
            pid: None,
            exit_code: None,
            started_at: "t0".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: Some(42),
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        let reason = vm_log::exit_reason(
            &["Couldn't find or load libkrunfw.5.dylib".to_string()],
            Some(1),
            None,
        );
        write_failed_start(&dir, &base, reason.clone().failure(boot::GUEST), 1);
        let read: SupervisorState =
            serde_json::from_str(&std::fs::read_to_string(dir.join("state.json")).unwrap())
                .unwrap();
        assert_eq!(read.state, SandboxState::Error);
        assert_eq!(read.exit_code, Some(1));
        assert!(read.exited_at_ms.is_some());
        assert_eq!(read.sandbox_name, "box");
        let f = read.failure.unwrap();
        assert_eq!(f.phase, "guest");
        assert_eq!(f.reason, reason.text);
        assert_eq!(f.disk_damaged, Some(false));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn a_later_notice_joins_a_running_state_only() {
        let dir = guest_dir("notice");
        let mut state = read_current_state(&dir);
        state.state = SandboxState::Running;
        state.notices = vec!["boot".into()];
        write_state(&dir, &state);
        let boot = current_boot();
        add_notice(
            &dir,
            boot,
            "the owner of /live is not changed: \u{1b}[31mno",
        );
        let notices = read_current_state(&dir).notices;
        assert_eq!(notices.len(), 2);
        assert!(notices[1].starts_with("the owner of /live is not changed: "));
        assert!(!notices[1].contains('\u{1b}'));
        state.state = SandboxState::Stopped;
        write_state(&dir, &state);
        add_notice(&dir, boot, "late");
        assert_eq!(read_current_state(&dir).state, SandboxState::Stopped);
        assert_eq!(read_current_state(&dir).notices, ["boot"]);
        // Nor one of the boot before a restart in place.
        state.state = SandboxState::Starting;
        next_boot(&dir, &state);
        add_notice(&dir, boot, "of the boot before");
        assert_eq!(read_current_state(&dir).state, SandboxState::Starting);
        state.state = SandboxState::Running;
        write_state(&dir, &state);
        add_notice(&dir, boot, "of the boot before");
        assert_eq!(read_current_state(&dir).notices, ["boot"]);
        assert!(live_notices().texts.is_empty());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn write_state_is_atomic_and_roundtrips() {
        let tmp = std::env::temp_dir().join(format!("nsb-state-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        let state = SupervisorState {
            sandbox_name: "t".into(),
            state: SandboxState::Stopped,
            pid: None,
            exit_code: Some(137),
            started_at: "now".into(),
            config_hash: "h".into(),
            exited_at_ms: Some(99),
            supervisor_pid: None,
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        write_state(&tmp, &state);
        assert!(!tmp.join("state.json.tmp").exists());
        let read: SupervisorState =
            serde_json::from_str(&std::fs::read_to_string(tmp.join("state.json")).unwrap())
                .unwrap();
        assert_eq!(read, state);
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A supervisor that was told to stop says so in every state it writes until
    /// the sandbox is over, and only for itself.
    #[test]
    fn a_stop_stays_recorded_until_the_sandbox_is_over() {
        let dir = tempfile::tempdir().unwrap();
        let dir = dir.path();
        let state = |s: SandboxState, supervisor: i32| SupervisorState {
            state: s,
            supervisor_pid: Some(supervisor),
            ..running_state(1)
        };
        let me = std::process::id() as i32;
        write_state(dir, &state(SandboxState::Starting, me));
        assert!(!read_current_state(dir).ending);
        // A teardown of its own accord: on its way out, and not asked to.
        record_ending(dir, false);
        let said = read_current_state(dir);
        assert!(said.ending && !said.stop_asked, "{said:?}");
        record_ending(dir, true);
        let said = read_current_state(dir);
        assert!(said.ending && said.stop_asked, "{said:?}");
        // The boot goes on for a moment.
        write_state(dir, &state(SandboxState::Starting, me));
        write_state(dir, &state(SandboxState::Running, me));
        assert!(read_current_state(dir).ending && read_current_state(dir).stop_asked);
        write_state(dir, &state(SandboxState::Error, me));
        assert!(!read_current_state(dir).ending);
        record_ending(dir, true);
        assert!(!read_current_state(dir).ending, "it is over");
        // Another supervisor's is not this one's.
        write_state(dir, &state(SandboxState::Running, me));
        record_ending(dir, true);
        write_state(dir, &state(SandboxState::Starting, me + 1));
        record_ending(dir, true);
        assert!(!read_current_state(dir).ending);
    }

    /// The runtime's boot events (a fake source here) reach state.json in
    /// order, as `Starting` with the rest of the state intact; nothing is
    /// written once the recorder finished.
    #[test]
    fn boot_phases_are_written_to_state_json_in_order() {
        let tmp = std::env::temp_dir().join(format!("nsb-boot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&tmp);
        std::fs::create_dir_all(&tmp).unwrap();
        let base = SupervisorState {
            sandbox_name: "b".into(),
            state: SandboxState::Starting,
            pid: None,
            exit_code: None,
            started_at: "t0".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: Some(42),
            supervisor_created: None,
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        };
        let read = || -> SupervisorState {
            serde_json::from_str(&std::fs::read_to_string(tmp.join("state.json")).unwrap()).unwrap()
        };
        let recorder = boot_recorder(&tmp, &base);
        let on_boot = boot_progress_fn(&recorder);
        let mut seen = Vec::new();
        let events = [
            runtime::BootEvent::phase(runtime::BootPhase::Image),
            runtime::BootEvent {
                phase: runtime::BootPhase::Image,
                detail: Some("cached".into()),
                bytes: None,
            },
            runtime::BootEvent::phase(runtime::BootPhase::Rootfs),
            runtime::BootEvent::phase(runtime::BootPhase::Network),
            runtime::BootEvent::phase(runtime::BootPhase::Vm),
        ];
        for ev in events {
            on_boot(ev);
            let s = read();
            assert_eq!(s.state, SandboxState::Starting);
            assert_eq!(s.supervisor_pid, Some(42));
            let b = s.boot.unwrap();
            seen.push((b.phase, b.detail));
        }
        lock_recorder(&recorder).record(boot::GUEST, None, None, Instant::now());
        seen.push((read().boot.unwrap().phase, None));
        assert_eq!(
            seen,
            [
                ("image".to_string(), None),
                ("image".to_string(), Some("cached".to_string())),
                ("rootfs".to_string(), None),
                ("network".to_string(), None),
                ("vm".to_string(), None),
                ("guest".to_string(), None),
            ]
        );
        lock_recorder(&recorder).finish();
        on_boot(runtime::BootEvent::phase(runtime::BootPhase::Network));
        assert_eq!(read().boot.unwrap().phase, "guest");
        let _ = std::fs::remove_dir_all(&tmp);
    }

    /// A held guest stays held for a Stop's or Restart's own save.
    #[test]
    fn a_held_guest_is_released_only_after_its_whole_save() {
        assert!(releases(false, false));
        assert!(!releases(true, false));
        assert!(releases(true, true));
    }

    /// The host's default is for a sandbox that has no disk yet; what was given for it wins.
    #[test]
    fn the_hosts_default_changes_no_sandbox() {
        let default = runtime::disk_image::writable_disk_bytes(0) >> 20;
        for (given, own, host, quota) in [
            (0, None, None, None),
            (0, None, Some(256), Some(256)),
            (512, None, Some(256), Some(512)),
            (0, Some(256), None, Some(256)),
            (0, Some(256), Some(100), Some(256)),
            (0, Some(default), Some(100), None),
            (512, Some(256), Some(100), Some(512)),
        ] {
            assert_eq!(disk_quota_of(given, own, host), quota);
        }
    }

    /// The first start of a sandbox of an earlier version, whose guest cut its disk short:
    /// the limit is what the disk has, not what is left of the file. And the first one with
    /// `fresh_rootfs` makes a new disk, as large as the host gives new ones.
    #[test]
    fn the_limit_is_the_size_of_the_disk_that_it_boots_with() {
        use runtime::config::own_disk::OwnDisk;
        let d = tempfile::tempdir().unwrap();
        let disk = d.path().join("rw.ext4");
        runtime::disk_image::create_writable_disk(&disk, 512 << 20).unwrap();
        let file = std::fs::File::options().write(true).open(&disk).unwrap();
        file.set_len(100 << 20).unwrap();
        let quota = |fresh: bool| {
            let mut config = SandboxConfig {
                fresh_rootfs: fresh,
                ..Default::default()
            };
            let limit = set_disk_quota(d.path(), &mut config, Some(256));
            (limit, config.disk_quota_mb)
        };
        assert_eq!(quota(false), (Some(512), 0));
        assert_eq!(quota(true), (Some(256), 256));
        // From then on that one has its size.
        let own = OwnDisk {
            bytes: 512 << 20,
            fresh: true,
            ..Default::default()
        };
        own.write(d.path()).unwrap();
        assert_eq!(quota(true), (Some(512), 0));
    }

    /// A complete save of a held workload stands: no second one is tried on a
    /// guest that is on its way out, whose failure would be recorded over it.
    #[test]
    fn a_complete_save_is_not_followed_by_another() {
        let soon = Some(Duration::from_secs(1));
        let late = Some(Duration::from_secs(300));
        // (released, saved, ended by itself) -> saves
        for (released, saved, ended, saves) in [
            // Released, and the VM ended by itself, whatever the save came to.
            (soon, true, true, false),
            (soon, false, true, false),
            (late, true, true, false),
            // A Stop, a Kill or a Restart in the moment after the release.
            (soon, true, false, false),
            // However long its end takes: nothing worked there since.
            (late, true, false, false),
            // The save failed, or a Kill cut it: once more, while there is time.
            (soon, false, false, true),
            // Not released (a Stop cut the save), or no workload that ended.
            (None, false, false, true),
            (None, true, false, false),
            (None, false, true, true),
        ] {
            assert_eq!(
                saves_at_end(released, saved, ended),
                saves,
                "{released:?}, saved: {saved}, ended: {ended}"
            );
        }
    }

    /// The keep-alive says its word until it is dropped, also through a long
    /// save after the first one ended (a Stop's own), and then no more.
    #[test]
    fn a_keep_alive_lasts_until_dropped() {
        let said = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let n = said.clone();
        let keep = KeepAlive::every(Duration::from_millis(20), move || {
            n.fetch_add(1, Ordering::SeqCst);
        });
        std::thread::sleep(Duration::from_millis(300));
        let during = said.load(Ordering::SeqCst);
        assert!(during >= 5, "{during}");
        drop(keep);
        let after = said.load(Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(100));
        assert_eq!(said.load(Ordering::SeqCst), after);
    }
}
