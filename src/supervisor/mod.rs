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
use runtime::exec::ExecHandle;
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
    // The writable disk of a disk-image sandbox lives with the sandbox, so
    // stop/start keeps it and snapshots copy it (WIN-31).
    // Its size is the disk quota, so the host-wide default applies to it.
    #[cfg(windows)]
    {
        config.disk_dir = Some(sandbox_dir.clone());
        if config.disk_quota_mb == 0 {
            config.disk_quota_mb = nanosb_host::capacity::sandbox_disk_quota_mb().unwrap_or(0);
        }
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
    let extra_mounts: Vec<ExtraMount> =
        serde_json::from_str(&args.extra_mounts_json).unwrap_or_default();

    // Compute config hash (simple SHA256 of the serialized config)
    let config_hash = {
        use sha2::{Digest, Sha256};
        let mut hasher = Sha256::new();
        hasher.update(args.config_json.as_bytes());
        hasher
            .finalize()
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect::<String>()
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

    let config_disk_quota_mb = (config.disk_quota_mb > 0).then_some(config.disk_quota_mb);

    // The sandbox handle is shared with the control-socket handler thread so it
    // can expose ports on demand (e.g. an OAuth callback port). `RuntimeSandbox`
    // is `Send`, so `Arc<Mutex<Option<RuntimeSandbox>>>` is `Send + Sync`. The
    // `Option` lets the owner `take()` the sandbox out for the consuming
    // `destroy()` while the handle stays shared.
    let sandbox: Arc<Mutex<Option<RuntimeSandbox>>> = Arc::new(Mutex::new(None));
    let booted = match first_boot(&rt, &sandbox, config.clone(), extra_mounts.clone()) {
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
    let exec_ready = wait_for_guest_exec(&sandbox_dir, &config);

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
        exec_ready,
    };
    write_state(&sandbox_dir, &state);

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
    let mut restart_failed_at = Instant::now();
    loop {
        if stop_requested.load(Ordering::SeqCst) || STOP_SIGNAL.load(Ordering::SeqCst) {
            info!("Stop requested for sandbox '{}'", args.sandbox_name);
            break;
        }
        if restart_requested.swap(false, Ordering::SeqCst) {
            info!("Restart requested for sandbox '{}'", args.sandbox_name);
            {
                let mut guard = sandbox.lock().unwrap();
                if let Some(sb) = guard.as_mut() {
                    if let Some(runtime) = sb.runtime_ref() {
                        // A SIGSTOPped VMM defers SIGTERM; SIGCONT first so the
                        // graceful stop is not stalled for the full kill timeout.
                        let _ = runtime.resume(sb.id());
                    }
                    let _ = rt.block_on(sb.stop());
                }
            }
            for t in vm_threads.drain(..) {
                let _ = t.join();
            }
            *exec_session.lock().unwrap() = None;
            let outcome = match boot_existing(&rt, &sandbox, extra_mounts.clone()) {
                Ok(booted) => {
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
                        ),
                    ];
                    let exec_ready = wait_for_guest_exec(&sandbox_dir, &config);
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
            break;
        }
        if deadline.is_some_and(|d| Instant::now() > d) {
            warn!(
                "Sandbox '{}' timed out after {}s, stopping VM",
                args.sandbox_name, args.timeout_secs
            );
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
                    break;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(200));
    }

    // Cleanup
    // The accept thread keeps running (blocked in `accept`) so late clients
    // get EOF and the endpoint lives until teardown ends; see
    // `serve_control_endpoint`.
    running.store(false, Ordering::SeqCst);
    if let Some(tx) = restart_reply.lock().unwrap().take() {
        let _ = tx.send(Err("sandbox is stopping".to_string()));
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

    // Protocol v1.0.0 exit-code contract: 255 when the cause is unknowable.
    let exit_code = vm_exit_code.unwrap_or(255);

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
            state: SandboxState::Stopped,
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

/// Wait until the in-guest exec agent answers on the exec socket, locking the
/// socket down to 0600 as soon as it appears. Returns whether the agent
/// answered (recorded as `exec_ready` in `state.json`).
///
/// The socket can exist (and even accept) before the guest agent listens, and
/// a stale file from a previous VM may linger, so readiness is a real
/// handshake (`ExecClient::probe`), retried with exponential back-off
/// (10 ms doubling to 500 ms) instead of a fixed 100 ms poll (TTY-4 #292).
fn wait_for_guest_exec(sandbox_dir: &Path, config: &runtime::config::SandboxConfig) -> bool {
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

/// Whether a pid is alive (or exists but is not signalable, i.e. EPERM).
/// Recursive logical size of a directory tree, in bytes.
/// Files the host-side disk check leaves out. Windows: the guest's disks;
/// the writable one is fixed-size, so the quota is its size (WIN-31).
#[cfg(windows)]
const QUOTA_EXEMPT_FILES: &[&str] = &["rw.ext4", "boot.ext4"];
#[cfg(not(windows))]
const QUOTA_EXEMPT_FILES: &[&str] = &[];

#[cfg(test)]
fn dir_size(path: &std::path::Path) -> u64 {
    dir_size_skipping(path, &[])
}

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
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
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

                    if let Ok(mut sb) = scrollback.lock() {
                        sb.push(data);
                    }

                    if let Some(f) = source_file.as_mut() {
                        let _ = f.write_all(data);
                        let _ = f.flush();
                    }

                    let text = carry.decode(data);
                    pending.push_str(&text);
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
                                    let _ = lf2.write_all(data);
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
                        if force.unwrap_or(false) {
                            force_stop.store(true, Ordering::SeqCst);
                        }
                        stop_requested.store(true, Ordering::SeqCst);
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
        assert_eq!(dir_size(&dir), 150);
        assert_eq!(dir_size_skipping(&dir, &["b"]), 100);
        let _ = std::fs::remove_dir_all(&dir);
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
