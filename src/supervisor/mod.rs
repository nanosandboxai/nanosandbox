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
#[cfg(unix)]
pub mod exec_proxy;
#[cfg(unix)]
pub mod exec_tap;
pub mod proto;
pub mod secrets;
pub mod snapshots;
pub mod transport;
pub mod volumes;

pub use nanosb_host::supervisor::client;
pub use nanosb_host::supervisor::{
    nanosb_home, sandboxes_root, AttachFrame, AttachInput, ControlRequest, ControlResponse,
    SandboxState, SupervisorState, SANDBOXES_DIR,
};

use nanosb_platform::local::{LocalListener, LocalStream};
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
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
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
    /// A timeout, the disk quota, a forced or second stop: the relay drains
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
/// (no relay that announced the drain), a forced or second stop came, or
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
    let _ = tracing_subscriber::fmt().with_env_filter("info").try_init();

    // Install signal handlers early so a `kill` (SIGTERM/SIGINT) drains the
    // loop and runs the same cleanup as a graceful stop.
    process::install_stop_handler(&STOP_SIGNAL);

    // Reject an empty sandbox name before touching the filesystem: `join("")`
    // resolves to the sandboxes root, so the sandbox would share its config,
    // state, logs, and control socket with every other empty-name sandbox and
    // with the root itself. Fail loudly instead of corrupting shared state.
    if args.sandbox_name.trim().is_empty() {
        eprintln!("Error: sandbox name cannot be empty");
        std::process::exit(1);
    }

    // Detach from the parent process group unless the caller owns us
    // (`nanosb supervise --foreground` keeps us in the caller's tree).
    if !args.foreground {
        process::detach_current_process();
    }

    let sandbox_dir = sandboxes_root().join(&args.sandbox_name);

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
    // (A directory root ignores `disk_dir`; its quota is the host-side check
    // below, which applies the same default.)
    config.disk_dir = Some(sandbox_dir.clone());
    if config.disk_quota_mb == 0 {
        config.disk_quota_mb = nanosb_host::capacity::sandbox_disk_quota_mb().unwrap_or(0);
    }
    if let Ok(boot_env_json) = std::env::var("NANOSB_BOOT_ENV") {
        if let Ok(extra) =
            serde_json::from_str::<std::collections::HashMap<String, String>>(&boot_env_json)
        {
            config.env.extend(extra);
        }
        std::env::remove_var("NANOSB_BOOT_ENV");
    }

    // Parse extra mounts
    #[allow(unused_mut)]
    let mut extra_mounts: Vec<ExtraMount> =
        serde_json::from_str(&args.extra_mounts_json).unwrap_or_default();

    // Canonical hash of the config this supervisor runs (boot env merged in),
    // the same value `nanosb apply` computes to decide `unchanged`.
    let config_hash = match crate::deploy::config_hash(&config) {
        Ok(h) => h,
        Err(e) => {
            eprintln!("Failed to hash sandbox config: {}", e);
            std::process::exit(1);
        }
    };

    let started_at = chrono::Utc::now().to_rfc3339();
    let supervisor_pid = Some(std::process::id() as i32);

    // Drop the pre-flight reservation for this sandbox so its own request is not
    // double-counted; the running supervisor is counted from state.json instead.
    nanosb_host::capacity::release_reservation(&args.sandbox_name);
    if let Err(e) = nanosb_host::capacity::check_admission(config.memory_mb as u64, config.cpus) {
        error!("admission denied for '{}': {}", args.sandbox_name, e);
        eprintln!("admission denied: {e}");
        write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
        std::process::exit(1);
    }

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
        exec_ready: false,
    };
    write_state(&sandbox_dir, &state);

    // Boot the VM through the runtime SDK (image pull, gvproxy, VM subprocess).
    let rt = match tokio::runtime::Runtime::new() {
        Ok(rt) => rt,
        Err(e) => {
            error!("Failed to create tokio runtime: {}", e);
            write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
            std::process::exit(1);
        }
    };

    // Before the boot, so the first packet is recorded. The capture maps
    // virtiofs share tags to guest paths, so it sees the extra mounts too.
    let capture_config = {
        let mut c = config.clone();
        c.extra_mounts = extra_mounts.clone();
        c
    };
    let capture = match activity::Capture::start(&sandbox_dir, &capture_config) {
        Ok(c) => c,
        Err(e) => {
            error!("Failed to start activity monitoring: {e:#}");
            write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
            std::process::exit(1);
        }
    };
    #[allow(unused_mut)]
    let mut capture = capture;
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
                error!(
                    "Failed to start activity monitoring: monitoring layer 'proc' is on but \
                     cannot run: the guest agent that runs the kernel-sensor relay: {e:#}"
                );
                if let Some(c) = capture.take() {
                    c.abort();
                }
                write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
                std::process::exit(1);
            }
        }
    }
    let console_tap = capture.as_ref().and_then(|c| c.console());
    // With monitoring on, the supervisor owns exec.sock and libkrun listens on
    // a private socket next to it (design §6.2); clients see no difference.
    #[allow(unused_mut)]
    let mut boot_config = config.clone();
    #[cfg(unix)]
    let exec_proxy = match (capture.as_mut(), config.vsock_socket.as_deref()) {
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
                    // A layer that is on and cannot run refuses the start.
                    error!("Failed to start activity monitoring: {e:#}");
                    if let Some(c) = capture.take() {
                        c.abort();
                    }
                    write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
                    std::process::exit(1);
                }
            }
        }
        _ => None,
    };
    // Redacts every persisted copy of workload output, monitored or not.
    let log_redactor = match &capture {
        Some(c) => c.redactor(),
        None => activity::seeded_redactor(&sandbox_dir, &config),
    };

    let config_disk_quota_mb = (config.disk_quota_mb > 0).then_some(config.disk_quota_mb);

    // The sandbox handle is shared with the control-socket handler thread so it
    // can expose ports on demand (e.g. an OAuth callback port). `RuntimeSandbox`
    // is `Send`, so `Arc<Mutex<Option<RuntimeSandbox>>>` is `Send + Sync`. The
    // `Option` lets the owner `take()` the sandbox out for the consuming
    // `destroy()` while the handle stays shared.
    let sandbox: Arc<Mutex<Option<RuntimeSandbox>>> = Arc::new(Mutex::new(None));
    let booted = match first_boot(&rt, &sandbox, boot_config, extra_mounts.clone()) {
        Ok(booted) => booted,
        Err(e) => {
            error!("Failed to start sandbox (next mode): {}", e);
            if let Some(sb) = sandbox.lock().unwrap().take() {
                let _ = rt.block_on(sb.destroy());
            }
            write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
            std::process::exit(1);
        }
    };
    let vm_pid = booted.vm_pid;
    if let Some(c) = &capture {
        c.workload_started(&config, vm_pid);
    }
    let monitoring_failed = || capture.as_ref().and_then(|c| c.layer_failure());
    let exec_ready = wait_for_guest_exec(&sandbox_dir, &config, || {
        monitoring_failed().is_some()
            || sandbox
                .lock()
                .unwrap()
                .as_ref()
                .and_then(|sb| sb.vm_exit_code())
                .is_some()
    });

    // Update state with PID. A monitoring layer that already failed, or a
    // VM that already ended unmonitored (the guest init stops it when the
    // relay is not ready), never reports the sandbox as running: the loop
    // below ends it as a monitoring failure.
    // Logged once: the post-loop check sees the same failure again.
    let unmonitored_logged = std::cell::Cell::new(false);
    let ended_unmonitored = || {
        let code = sandbox
            .lock()
            .unwrap()
            .as_ref()
            .and_then(|sb| sb.vm_exit_code());
        code.is_some_and(
            |c| match capture.as_ref().and_then(|cap| cap.vm_ended_on_its_own(c)) {
                Some(e) => {
                    if !unmonitored_logged.replace(true) {
                        log_unmonitored_end(&args.sandbox_name, c, &e);
                    }
                    true
                }
                None => false,
            },
        )
    };
    if monitoring_failed().is_none() && !ended_unmonitored() {
        let state = SupervisorState {
            sandbox_name: args.sandbox_name.clone(),
            state: SandboxState::Running,
            pid: vm_pid,
            exit_code: None,
            started_at: started_at.clone(),
            config_hash: config_hash.clone(),
            exited_at_ms: None,
            supervisor_pid,
            exec_ready,
        };
        write_state(&sandbox_dir, &state);
    }

    // Start the timeout clock only now that the VM is running, so image pull,
    // rootfs extraction, and boot time are not charged against the budget.
    // A timeout of 0 means "no timeout" (unlimited).
    let mut deadline = deadline_for(args.timeout_secs);

    // Set up console log file
    let log_path = logs_dir.join("console.log");
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log_path)
        .unwrap_or_else(|e| {
            error!("Failed to open console log: {}", e);
            std::process::exit(1);
        });
    let _ = sys::restrict_to_user(&log_path, false);

    // Shared state between threads
    let scrollback = Arc::new(Mutex::new(ScrollbackRing::new(SCROLLBACK_CAPACITY)));
    let running = Arc::new(AtomicBool::new(true));
    let stop_requested = Arc::new(AtomicBool::new(false));
    let force_stop = Arc::new(AtomicBool::new(false));
    let log_file = Arc::new(Mutex::new(log_file));
    let current_log_size = Arc::new(Mutex::new(0u64));
    let stdin_writer = Arc::new(Mutex::new(booted.stdin_writer));
    let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
    let next_subscriber_id = Arc::new(AtomicU64::new(1));
    let secrets = Arc::new(secrets::SecretStore::new());
    let volumes = Arc::new(volumes::VolumeRegistry::new());
    let exec_session: Arc<Mutex<Option<ExecHandle>>> = Arc::new(Mutex::new(None));
    // In-flight `wait` handlers; the supervisor drains them before exiting so a
    // blocking wait always receives its terminal response.
    let active_waiters = Arc::new(AtomicUsize::new(0));
    let restart_requested = Arc::new(AtomicBool::new(false));
    type RestartReply = std::sync::mpsc::Sender<std::result::Result<(), String>>;
    let restart_reply: Arc<Mutex<Option<RestartReply>>> = Arc::new(Mutex::new(None));

    // Start control socket listener
    let control_sock_path = sandbox_dir.join("control.sock");
    // `bind` replaces a stale endpoint and restricts it to the current user.
    // The main thread keeps one handle until teardown completes, so the
    // endpoint outlives the accept thread's shutdown handling.
    let listener = match bind_control_endpoint(&control_sock_path) {
        Ok(l) => Some(Arc::new(l)),
        Err(e) => {
            error!(
                "Failed to bind control socket: {} — continuing without control socket",
                e
            );
            None
        }
    };

    let mut vm_threads = vec![
        spawn_output_reader(
            booted.stdout_read,
            running.clone(),
            scrollback.clone(),
            log_file.clone(),
            current_log_size.clone(),
            logs_dir.clone(),
            subscribers.clone(),
            nanosb_protocol::LogSource::Stdout,
            console_tap.clone(),
            log_redactor.clone(),
        ),
        spawn_output_reader(
            booted.stderr_read,
            running.clone(),
            scrollback.clone(),
            log_file.clone(),
            current_log_size.clone(),
            logs_dir.clone(),
            subscribers.clone(),
            nanosb_protocol::LogSource::Stderr,
            console_tap.clone(),
            log_redactor.clone(),
        ),
    ];

    // Not joined: it blocks in `accept` until the process exits.
    let _accept_thread = listener.clone().map(|listener| {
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
        let active_waiters = active_waiters.clone();
        let restart_requested = restart_requested.clone();
        let restart_reply = restart_reply.clone();
        let sandbox = sandbox.clone();
        std::thread::spawn(move || {
            accept_connections(
                &listener,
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
                active_waiters,
                restart_requested,
                restart_reply,
                sandbox,
            );
        })
    });

    let disk_quota_mb = config_disk_quota_mb.or_else(nanosb_host::capacity::sandbox_disk_quota_mb);
    let mut last_disk_check = Instant::now();
    let mut monitored_paths: Vec<std::path::PathBuf> = vec![sandbox_dir.clone()];
    if let Some(bundle) = sandbox.lock().unwrap().as_ref().unwrap().bundle_path() {
        monitored_paths.push(bundle.clone());
    }
    let mut restart_failed = false;
    // The VM ended without a stop request (workload exit or a VMM crash).
    let mut vm_exited_on_its_own = false;
    // A monitoring layer that is on stopped running (fail closed).
    let mut monitoring_stopped = false;
    // How the host ends the VM, for the kernel sensor's last records.
    let mut host_stop = HostStop::None;
    let mut restart_failed_at = Instant::now();
    loop {
        if let Some(e) = capture.as_ref().and_then(|c| c.layer_failure()) {
            let vm_exited = !restart_failed && vm_threads.iter().all(|t| t.is_finished());
            if monitoring_failure_stops(vm_exited) {
                // The cause is already in the activity log; the workload
                // must not go on unmonitored, so the VM goes down without a
                // drain.
                error!("Stopping sandbox '{}': {e}", args.sandbox_name);
                monitoring_stopped = true;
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
                        monitoring_stopped = true;
                        force_stop.store(true, Ordering::SeqCst);
                        if let Some(tx) = restart_reply.lock().unwrap().take() {
                            let _ = tx.send(Err(format!("monitoring failure: {e}")));
                        }
                        break;
                    }
                } else {
                    c.drain_before_kill(FORCED_DRAIN_WAIT);
                }
            }
            {
                let mut guard = sandbox.lock().unwrap();
                if let Some(sb) = guard.as_mut() {
                    let _ = rt.block_on(sb.stop());
                }
            }
            for t in vm_threads.drain(..) {
                let _ = t.join();
            }
            *exec_session.lock().unwrap() = None;
            restore_docker_data_disk(&config, &sandbox_dir);
            if let Some(c) = &capture {
                c.vm_rebooting();
            }
            let outcome = match boot_existing(&rt, &sandbox, extra_mounts.clone()) {
                Ok(booted) => {
                    if let Some(c) = &capture {
                        c.vm_started(booted.vm_pid);
                    }
                    *stdin_writer.lock().unwrap() = booted.stdin_writer;
                    vm_threads = vec![
                        spawn_output_reader(
                            booted.stdout_read,
                            running.clone(),
                            scrollback.clone(),
                            log_file.clone(),
                            current_log_size.clone(),
                            logs_dir.clone(),
                            subscribers.clone(),
                            nanosb_protocol::LogSource::Stdout,
                            console_tap.clone(),
                            log_redactor.clone(),
                        ),
                        spawn_output_reader(
                            booted.stderr_read,
                            running.clone(),
                            scrollback.clone(),
                            log_file.clone(),
                            current_log_size.clone(),
                            logs_dir.clone(),
                            subscribers.clone(),
                            nanosb_protocol::LogSource::Stderr,
                            console_tap.clone(),
                            log_redactor.clone(),
                        ),
                    ];
                    let failed = || {
                        capture
                            .as_ref()
                            .is_some_and(|c| c.layer_failure().is_some())
                    };
                    let exec_ready = wait_for_guest_exec(&sandbox_dir, &config, || {
                        failed()
                            || sandbox
                                .lock()
                                .unwrap()
                                .as_ref()
                                .and_then(|sb| sb.vm_exit_code())
                                .is_some()
                    });
                    // As at the first boot: a sandbox whose monitoring
                    // already failed is never reported as running.
                    if !failed() && !ended_unmonitored() {
                        write_state(
                            &sandbox_dir,
                            &SupervisorState {
                                sandbox_name: args.sandbox_name.clone(),
                                state: SandboxState::Running,
                                pid: booted.vm_pid,
                                exit_code: None,
                                started_at: chrono::Utc::now().to_rfc3339(),
                                config_hash: config_hash.clone(),
                                exited_at_ms: None,
                                supervisor_pid,
                                exec_ready,
                            },
                        );
                    }
                    deadline = deadline_for(args.timeout_secs);
                    restart_failed = false;
                    Ok(())
                }
                Err(e) => {
                    error!("Failed to restart sandbox '{}': {}", args.sandbox_name, e);
                    write_error_state(&sandbox_dir, &args.sandbox_name, &started_at, &config_hash);
                    restart_failed = true;
                    restart_failed_at = Instant::now();
                    Err(e)
                }
            };
            if let Some(tx) = restart_reply.lock().unwrap().take() {
                let _ = tx.send(outcome);
            }
            continue;
        }
        if restart_failed {
            if restart_failed_at.elapsed() > Duration::from_secs(60) {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
            continue;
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

    // Cleanup
    // The accept thread keeps running (blocked in `accept`) so late clients
    // get EOF and the endpoint lives until teardown ends; see
    // `serve_control_endpoint`.
    running.store(false, Ordering::SeqCst);
    if let Some(c) = &capture {
        c.vm_stopping();
    }
    if let Some(tx) = restart_reply.lock().unwrap().take() {
        let _ = tx.send(Err("sandbox is stopping".to_string()));
    }
    let force = force_stop.load(Ordering::SeqCst);
    // A paused VM can neither answer the drain exec nor act on SIGTERM.
    resume_vm_for_stop(&sandbox);
    // Drain dockerd first so its data disk is cleanly synced before the VM goes
    // down. Skipped on a forced stop/kill or when the guest agent is unreachable.
    drain_docker_if_needed(&sandbox, &sandbox_dir, force);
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
                        monitoring_stopped = true;
                    }
                } else {
                    c.drain_before_kill(FORCED_DRAIN_WAIT);
                }
            }
            HostStop::Forced => c.drain_before_kill(FORCED_DRAIN_WAIT),
            HostStop::None => {}
        }
    }
    let force = force_stop.load(Ordering::SeqCst);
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
    for t in vm_threads {
        let _ = t.join();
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

    if let Some(sb) = sandbox.lock().unwrap().take() {
        let _ = rt.block_on(sb.destroy());
    }

    // A VM that ended on its own was monitored to its end only if the
    // kernel-sensor relay sent its final drain (proc layer on): otherwise
    // the guest init stopped it (exit 122), or it ended past init's drain
    // (a reboot from the workload). That is a monitoring failure.
    if vm_exited_on_its_own && !monitoring_stopped {
        let code = vm_exit_code.unwrap_or(255);
        if let Some(e) = capture.as_ref().and_then(|c| c.vm_ended_on_its_own(code)) {
            if !unmonitored_logged.get() {
                log_unmonitored_end(&args.sandbox_name, code, &e);
            }
            monitoring_stopped = true;
        }
    }

    // A VM that ended on its own reports its status; a requested stop
    // (graceful or kill, on every OS) records 0. See `final_exit_code`.
    let exit_code = final_exit_code(vm_exited_on_its_own, vm_exit_code);
    if vm_exited_on_its_own && exit_code > 128 && exit_code != 255 {
        warn!(
            "VM for sandbox '{}' died from signal {}",
            args.sandbox_name,
            exit_code - 128
        );
    }

    #[cfg(unix)]
    if let Some(p) = exec_proxy {
        p.stop();
    }
    drop(console_tap);
    if let Some(c) = capture {
        c.finish(exit_code);
    }
    // The activity log keeps the VM's own status; the run failed, whatever
    // that status was.
    let exit_code = if monitoring_stopped {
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
    // accept thread still holds a handle, so remove the file explicitly.
    drop(listener);
    if owned {
        let _ = std::fs::remove_file(&control_sock_path);
        let _ = std::fs::remove_file(sandbox_dir.join("supervisor.pid"));
    }

    // A failed restart leaves the real `error` state in place; do not overwrite
    // it with a `stopped` state that would hide the failure.
    if owned && !restart_failed {
        let final_state = SupervisorState {
            sandbox_name: args.sandbox_name.clone(),
            state: if monitoring_stopped {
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
            exec_ready: false,
        };
        write_state(&sandbox_dir, &final_state);
    }

    // Drain in-flight `wait` handlers so a blocking wait receives its terminal
    // response before the process exits (bounded to avoid a wedged client).
    let drain_deadline = Instant::now() + Duration::from_secs(5);
    while active_waiters.load(Ordering::SeqCst) > 0 && Instant::now() < drain_deadline {
        std::thread::sleep(Duration::from_millis(50));
    }

    if owned {
        cleanup_after_stop(&sandbox_dir, ephemeral);
    }

    std::process::exit(exit_code);
}

/// Log a VM's own end that the collector reads as a monitoring failure.
fn log_unmonitored_end(name: &str, code: i32, e: &impl std::fmt::Display) {
    if code == runtime::MONITOR_STOP_EXIT {
        error!("Sandbox '{name}' stopped by the guest init: {e}");
    } else {
        error!("Sandbox '{name}' ended without the kernel sensor's final drain: {e}");
    }
}

/// Bind the control endpoint. A previous supervisor of the same sandbox
/// name that is still exiting can hold the endpoint (Windows keeps a pipe
/// name alive until its owner is gone): wait up to 10 s for it to go.
fn bind_control_endpoint(path: &Path) -> std::io::Result<LocalListener> {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match LocalListener::bind(path) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && Instant::now() < deadline => {
                debug!("control endpoint busy ({e}); retrying");
                std::thread::sleep(Duration::from_millis(100));
            }
            other => return other,
        }
    }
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

/// Time a graceful stop normally needs once any drain is done.
const STOP_BASE_WAIT: Duration = Duration::from_secs(20);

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

/// Drain dockerd when [`should_drain_docker`] says so. The sandbox lock is only
/// held to read the config, never across the drain exec.
fn drain_docker_if_needed(
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    sandbox_dir: &Path,
    force: bool,
) {
    let exec_available = ExecClient::new(sandbox_dir.join("exec.sock")).is_available();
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
    let client =
        ExecClient::new(sandbox_dir.join("exec.sock")).with_io_timeout(DOCKER_DRAIN_IO_TIMEOUT);
    match client.exec_with(
        "/bin/sh",
        &["-c", &docker_drain_script()],
        ExecOptions::new().timeout_secs(DOCKER_DRAIN_SCRIPT_TIMEOUT_SECS),
    ) {
        Ok(r) if r.success() => {}
        Ok(r) => warn!(
            "docker drain exited with code {}: {}",
            r.exit_code, r.stderr
        ),
        Err(e) => warn!("docker drain failed: {}", e),
    }
}

/// Wait until the in-guest exec agent answers on the exec socket, locking the
/// socket down to 0600 as soon as it appears. Returns whether the agent
/// answered (recorded as `exec_ready` in `state.json`).
///
/// The socket can exist (and even accept) before the guest agent listens, and
/// a stale file from a previous VM may linger, so readiness is a real
/// handshake (`ExecClient::probe`), retried with exponential back-off
/// (10 ms doubling to 500 ms) instead of a fixed 100 ms poll (TTY-4 #292).
///
/// Gives up early once `vm_exited()` says the VM is gone (a workload that
/// ends at once): waiting out the 30 s would only delay `create`/`start`
/// past the client's timeout.
fn wait_for_guest_exec(
    sandbox_dir: &Path,
    config: &runtime::config::SandboxConfig,
    vm_exited: impl Fn() -> bool,
) -> bool {
    if config.vsock_socket.is_none() {
        return false;
    }
    let exec_sock = sandbox_dir.join("exec.sock");
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut secured = false;
    let mut attempt = 0u32;
    loop {
        if !secured && exec_sock.exists() {
            match runtime::exec::secure_exec_socket(&exec_sock) {
                Ok(()) => secured = true,
                Err(e) => warn!("could not restrict {}: {}", exec_sock.display(), e),
            }
        }
        match runtime::exec::ExecClient::new(&exec_sock).probe() {
            Ok(version) => {
                info!("guest exec agent ready (exec channel v{})", version);
                return true;
            }
            Err(e) if Instant::now() > deadline => {
                warn!("guest exec agent not ready after 30s: {}", e);
                return false;
            }
            Err(e) if vm_exited() => {
                info!("VM exited before the guest exec agent answered: {}", e);
                return false;
            }
            Err(_) => {}
        }
        attempt += 1;
        std::thread::sleep(runtime::exec::retry_backoff(attempt));
    }
}

struct BootedVm {
    stdin_writer: std::io::PipeWriter,
    stdout_read: std::io::PipeReader,
    stderr_read: std::io::PipeReader,
    vm_pid: Option<i32>,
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

fn first_boot(
    rt: &tokio::runtime::Runtime,
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    config: runtime::config::SandboxConfig,
    extra_mounts: Vec<ExtraMount>,
) -> std::result::Result<BootedVm, String> {
    let sb = rt
        .block_on(RuntimeSandbox::create(config))
        .map_err(|e| e.to_string())?;
    *sandbox.lock().unwrap() = Some(sb);
    boot_existing(rt, sandbox, extra_mounts)
}

fn boot_existing(
    rt: &tokio::runtime::Runtime,
    sandbox: &Arc<Mutex<Option<RuntimeSandbox>>>,
    extra_mounts: Vec<ExtraMount>,
) -> std::result::Result<BootedVm, String> {
    let (spec, stdin_writer, stdin_read, stdout_read, stdout_write, stderr_read, stderr_write) =
        make_console().map_err(|e| e.to_string())?;
    {
        let mut guard = sandbox.lock().unwrap();
        let sb = guard.as_mut().ok_or("sandbox handle missing")?;
        rt.block_on(sb.start_next(Some(spec), extra_mounts))
            .map_err(|e| e.to_string())?;
    }
    drop(stdin_read);
    drop(stdout_write);
    drop(stderr_write);
    let vm_pid = sandbox.lock().unwrap().as_ref().and_then(|sb| sb.vm_pid());
    Ok(BootedVm {
        stdin_writer,
        stdout_read,
        stderr_read,
        vm_pid,
    })
}

fn cleanup_after_stop(sandbox_dir: &Path, ephemeral: bool) {
    if ephemeral {
        info!(
            "ephemeral sandbox stopped; removing {}",
            sandbox_dir.display()
        );
        let _ = std::fs::remove_dir_all(sandbox_dir);
    }
}

// ---------------------------------------------------------------------------
// Helper functions
// ---------------------------------------------------------------------------

fn write_state(sandbox_dir: &Path, state: &SupervisorState) {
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
        exec_ready: false,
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
#[cfg(any(test, feature = "tui"))]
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
                } else if skip.iter().any(|s| entry.file_name() == *s) {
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
        s.exit_code = Some(code);
        s.exited_at_ms = Some(now_ms());
        return s;
    }
    // kill(pid, 0) failed (ESRCH): the process is gone and already reaped, so
    // the cause is unknowable — use the deterministic fallback.
    let mut s = state;
    s.state = SandboxState::Stopped;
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
    running: Arc<AtomicBool>,
    scrollback: Arc<Mutex<ScrollbackRing>>,
    log_file: Arc<Mutex<std::fs::File>>,
    current_log_size: Arc<Mutex<u64>>,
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
            if !running.load(Ordering::SeqCst) {
                let _ = reader.read(&mut buf);
                break;
            }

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

                    if let Ok(lf) = log_file.lock() {
                        if let Ok(mut size) = current_log_size.lock() {
                            *size += n as u64;
                            if *size >= LOG_MAX_BYTES {
                                drop(lf);
                                drop(size);
                                rotate_logs(&logs_dir);
                                let log_path = logs_dir.join("console.log");
                                if let Ok(new_file) = std::fs::OpenOptions::new()
                                    .create(true)
                                    .append(true)
                                    .open(&log_path)
                                {
                                    if let Ok(mut lf2) = log_file.lock() {
                                        *lf2 = new_file;
                                    }
                                }
                                if let Ok(mut size) = current_log_size.lock() {
                                    *size = 0;
                                }
                            } else {
                                drop(size);
                                drop(lf);
                                if let Ok(mut lf2) = log_file.lock() {
                                    let _ = lf2.write_all(&safe);
                                    let _ = lf2.flush();
                                }
                            }
                        }
                    }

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
            if let Ok(mut lf) = log_file.lock() {
                let _ = lf.write_all(&tail);
                let _ = lf.flush();
            }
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
    listener: &LocalListener,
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
    active_waiters: Arc<AtomicUsize>,
    restart_requested: Arc<AtomicBool>,
    restart_reply: RestartReply,
    sandbox: Arc<Mutex<Option<RuntimeSandbox>>>,
) {
    let started_at = started_at.to_string();
    let config_hash = config_hash.to_string();
    let sandbox_name = sandbox_name.to_string();
    let sandbox_dir = sandbox_dir.to_path_buf();

    serve_control_endpoint(listener, &running, |stream| {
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
        let active_waiters = active_waiters.clone();
        let restart_requested = restart_requested.clone();
        let restart_reply = restart_reply.clone();
        let sandbox = sandbox.clone();

        std::thread::spawn(move || {
            handle_connection(
                stream,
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
                active_waiters,
                restart_requested,
                restart_reply,
                sandbox,
            );
        });
    });
}

/// Accept control connections for the life of the process. `accept` blocks;
/// a connection accepted once `running` is false (shutdown in progress) is
/// closed unanswered, so a late client gets EOF instead of hanging. The
/// listener itself stays open, and the endpoint stays on disk, until the
/// supervisor removes it after teardown.
fn serve_control_endpoint(
    listener: &LocalListener,
    running: &AtomicBool,
    mut on_connection: impl FnMut(LocalStream),
) {
    loop {
        match listener.accept() {
            Ok(stream) => {
                if running.load(Ordering::SeqCst) {
                    on_connection(stream);
                }
            }
            Err(e) => {
                if running.load(Ordering::SeqCst) {
                    debug!("Accept error: {}", e);
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn handle_connection(
    mut stream: LocalStream,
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
    active_waiters: Arc<AtomicUsize>,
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
                            active_waiters: active_waiters.as_ref(),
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
                        // A second stop while the first is under way is a
                        // forced one.
                        let again = stop_requested.swap(true, Ordering::SeqCst);
                        if force.unwrap_or(false) || again {
                            force_stop.store(true, Ordering::SeqCst);
                        }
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
            exec_ready: false,
        });
    reconcile(state)
}

// ---------------------------------------------------------------------------
// Tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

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
            exec_ready: false,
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
        let console = std::fs::File::create(logs.join("console.log")).unwrap();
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
            Arc::new(AtomicBool::new(true)),
            Arc::new(Mutex::new(ScrollbackRing::new(4096))),
            Arc::new(Mutex::new(console)),
            Arc::new(Mutex::new(0)),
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
        std::fs::write(tmp.join("state.json"), "{}").unwrap();
        cleanup_after_stop(&tmp, true);
        assert!(!tmp.exists());
    }

    #[test]
    fn test_non_ephemeral_cleanup_keeps_dir() {
        let tmp = std::env::temp_dir().join(format!("nsb-persistent-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&tmp);
        std::fs::write(tmp.join("state.json"), "{}").unwrap();
        cleanup_after_stop(&tmp, false);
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
            exec_ready: false,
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
            exec_ready: false,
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

    /// Spawn `serve_control_endpoint` on a fresh endpoint; returns the main
    /// thread's listener handle, the endpoint path and a served-connection count.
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
        let (l, s) = (listener.clone(), served.clone());
        // Never returns; the thread stays blocked in `accept`, as in production.
        std::thread::spawn(move || {
            serve_control_endpoint(&l, &running, |_stream| {
                s.fetch_add(1, Ordering::SeqCst);
            })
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
            exec_ready: false,
        };
        write_state(&tmp, &state);
        assert!(!tmp.join("state.json.tmp").exists());
        let read: SupervisorState =
            serde_json::from_str(&std::fs::read_to_string(tmp.join("state.json")).unwrap())
                .unwrap();
        assert_eq!(read, state);
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
