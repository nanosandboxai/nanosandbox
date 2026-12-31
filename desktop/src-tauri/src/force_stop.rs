//! Stopping a sandbox whose supervisor does not answer.
//!
//! Stop / Kill / Remove / Recreate go through the helper, which forwards
//! them to the sandbox's own control socket. That fails in two ways
//! ([`should_force`]): the socket refuses the connection (a supervisor that
//! died and left a stale socket and a `running` state behind, or an older
//! one that serves no socket while it starts), which the helper answers with
//! `invalid_state` "… is not running (Connection refused …)"; or the
//! supervisor accepts but never answers, so the request times out. The
//! request used to stop there with the raw text.
//!
//! [`force_stop`] is the fallback: it reads the processes `state.json`
//! records and stops **only** those, and only after checking they are this
//! sandbox's:
//!
//! - the supervisor (`supervisor_pid`) only when its command line is
//!   `… __supervise <sandbox> …`;
//! - its VM (`internal-boot-vm`) and network (`gvproxy`) processes only as
//!   children of that verified supervisor.
//!
//! On Windows the process table has no command lines (Toolhelp32 gives the
//! image path only), and a pid is reused quickly, so neither the image nor
//! the parent pid proves anything. There the recorded pid is acted on only
//! while it is **proven** to be the process serving this sandbox's own
//! control pipe (`<sandbox>/control.sock`): a connection to the pipe is held
//! for the whole stop, its server pid (`GetNamedPipeServerProcessId`, after
//! the platform's check that the server runs as this user) must be the
//! recorded `supervisor_pid`, and before each signal the server's end must
//! still be open (the process that holds it has not exited, so its pid has
//! not been reused). Children are never signalled by pid on Windows: the
//! supervisor holds its VM and `gvproxy` in kill-on-close Job Objects, so
//! they end with it. Without that proof nothing is signalled: a recorded pid
//! that now runs another program means the supervisor is gone (recorded
//! `stopped`); one that still runs the runtime's image is refused with an
//! error. `SIGTERM` is the supervisor's stop event, `SIGKILL`
//! `TerminateProcess`.
//!
//! The supervisor gets `SIGTERM` first (its own clean shutdown: VM stopped,
//! state written, socket removed) and [`TERM_GRACE`]; then the process table
//! is read again and only the processes that still pass those checks (a
//! child still under that supervisor, or the same pid with the same command
//! line) get `SIGKILL`. A state that still says the sandbox runs (same
//! supervisor, same start) is then recorded `stopped` (exit code 137), the
//! way the runtime's own reconcile records a dead VM, and the socket
//! removed if nothing answers on it.
//! A supervisor that is gone may have left its VM: that one is ended first
//! (`nanosb_host::supervisor::vm`), and when it is not certain what runs the
//! stop is refused and nothing is recorded.
//! When no live process is this sandbox's, nothing is signalled: the state
//! is recorded as over with nobody having seen how (`ended_unseen`, exit code
//! 255, `error` while it was starting) and the caller goes on as for a
//! stopped sandbox.

use std::path::Path;
use std::time::{Duration, Instant};

use nanosb_host::supervisor::{SandboxState, SupervisorState};
pub use nanosb_platform::process::StopKind;

use crate::error::{ApiError, ApiErrorCode};

/// How long the supervisor has to stop cleanly after `SIGTERM`.
pub const TERM_GRACE: Duration = Duration::from_secs(5);
/// How long `SIGKILL`ed processes have to disappear.
pub const KILL_GRACE: Duration = Duration::from_secs(3);

/// How [`force_stop`] ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forced {
    /// No live process was this sandbox's: it was not running.
    NothingRunning,
    /// Its supervisor (and VM) were stopped by signal.
    Stopped,
}

/// One process on the host.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Proc {
    pub pid: i32,
    pub ppid: i32,
    /// The command line; only the image path when `exe_only`.
    pub command: String,
    /// The command line is not known (Windows): `command` is the image path.
    pub exe_only: bool,
}

/// The host's processes (a seam for the tests).
pub trait Processes {
    /// Live processes (zombies left out).
    fn list(&self) -> Vec<Proc>;
    /// `SIGTERM` (graceful) or `SIGKILL` (force).
    fn signal(&self, pid: i32, kind: StopKind);
    /// A connection to the control socket `sock`, held as the proof of
    /// which process serves it; `None` when nothing could be connected.
    fn serving(&self, sock: &Path) -> Option<Box<dyn Served + '_>>;
    /// Live process `pid`, held (`nanosb_platform::process::ProcessHandle`).
    /// `NotFound` only when there is no such process; any other error (access
    /// denied: another user's, or one running with higher rights) says
    /// nothing about whether it exited.
    fn open(&self, pid: i32) -> std::io::Result<Box<dyn Held + '_>>;
}

/// One process held open: acting on it never reaches another process that
/// later gets its pid.
pub trait Held {
    /// When it was created, wall-clock (`None`: cannot be read). Only ever
    /// used to rule a process out.
    fn created(&self) -> Option<std::time::SystemTime>;
    /// Its creation stamp (`ProcessHandle::creation_stamp`; `None`: cannot
    /// be read), compared for equality with `state.json`
    /// `supervisor_created`.
    fn stamp(&self) -> Option<u64>;
    /// The stop event / `SIGTERM` (graceful) or `TerminateProcess` /
    /// `SIGKILL` (force), to this process only.
    fn signal(&self, kind: StopKind);
    /// Wait up to `within` for it to exit; `true` once it has (an error
    /// reads as "not seen to exit").
    fn wait_exit(&self, within: Duration) -> bool;
}

impl Held for nanosb_platform::process::ProcessHandle {
    fn created(&self) -> Option<std::time::SystemTime> {
        self.creation_time().ok()
    }
    fn stamp(&self) -> Option<u64> {
        self.creation_stamp().ok()
    }
    fn signal(&self, kind: StopKind) {
        if let Err(e) = self.terminate(kind) {
            eprintln!(
                "nanosb-desktop: cannot stop process {} ({kind:?}): {e}",
                self.pid()
            );
        }
    }
    fn wait_exit(&self, within: Duration) -> bool {
        nanosb_platform::process::ProcessHandle::wait_exit(self, within).unwrap_or(false)
    }
}

/// A held connection to a sandbox's control socket (see the module docs).
pub trait Served {
    /// The pid of the process serving the socket (`server_pid`).
    fn pid(&self) -> Option<i32>;
    /// Whether the server's end is still open: the process that serves it
    /// has not exited, so its pid still names it.
    fn open(&self) -> bool;
}

/// [`Served`] over a real connection (`nanosb_platform::local`).
pub struct SocketProof(nanosb_platform::local::LocalStream);

impl SocketProof {
    /// Connect to `sock` (`None`: nothing serves it, or it cannot be told who).
    pub fn connect(sock: &Path) -> Option<Self> {
        nanosb_platform::local::LocalStream::connect(sock)
            .ok()
            .map(Self)
    }
}

impl Served for SocketProof {
    fn pid(&self) -> Option<i32> {
        nanosb_platform::local::server_pid(&self.0)
            .ok()
            .and_then(|p| i32::try_from(p).ok())
    }

    fn open(&self) -> bool {
        stream_open(&self.0)
    }
}

/// Whether the server's end of `stream` is still open: nothing to read (it
/// is alive and silent) or data waiting; end of stream or an error (a
/// broken pipe, a reset socket) mean the server's process let go of it.
pub(crate) fn stream_open(stream: &nanosb_platform::local::LocalStream) -> bool {
    match stream.wait_readable(Instant::now() + Duration::from_millis(20)) {
        Ok(false) => true,
        Ok(true) => matches!(stream.peek(&mut [0u8; 1]), Ok(n) if n > 0),
        Err(_) => false,
    }
}

/// [`Processes`] of this host: `ps` and `kill(2)`; on Windows Toolhelp32 and
/// `nanosb_platform::process::terminate`.
pub struct SystemProcesses;

#[cfg(windows)]
impl Processes for SystemProcesses {
    fn list(&self) -> Vec<Proc> {
        match nanosb_platform::process::list_processes() {
            Ok(procs) => procs
                .into_iter()
                .filter_map(|p| {
                    Some(Proc {
                        pid: i32::try_from(p.pid).ok()?,
                        ppid: i32::try_from(p.ppid).ok()?,
                        exe_only: p.cmdline.is_none(),
                        command: p
                            .cmdline
                            .unwrap_or_else(|| p.exe.to_string_lossy().into_owned()),
                    })
                })
                .collect(),
            Err(e) => {
                eprintln!("nanosb-desktop: cannot list processes: {e}");
                Vec::new()
            }
        }
    }

    fn signal(&self, pid: i32, kind: StopKind) {
        if pid > 4 {
            if let Err(e) = nanosb_platform::process::terminate(pid, kind) {
                eprintln!("nanosb-desktop: cannot stop process {pid} ({kind:?}): {e}");
            }
        }
    }

    fn serving(&self, sock: &Path) -> Option<Box<dyn Served + '_>> {
        SocketProof::connect(sock).map(|p| Box::new(p) as Box<dyn Served>)
    }

    fn open(&self, pid: i32) -> std::io::Result<Box<dyn Held + '_>> {
        nanosb_platform::process::ProcessHandle::open(pid).map(|h| Box::new(h) as Box<dyn Held>)
    }
}

#[cfg(unix)]
impl Processes for SystemProcesses {
    fn list(&self) -> Vec<Proc> {
        let mut ps = std::process::Command::new("ps");
        ps.args(["-A", "-ww", "-o", "pid=,ppid=,stat=,command="]);
        // macOS: no socket of this app is handed to `ps` (see
        // `nanosb_platform::process::no_inherited_fds`).
        nanosb_platform::process::no_inherited_fds(&mut ps);
        let out = match ps.output() {
            Ok(o) if o.status.success() => o.stdout,
            Ok(o) => {
                eprintln!("nanosb-desktop: ps failed: {}", o.status);
                return Vec::new();
            }
            Err(e) => {
                eprintln!("nanosb-desktop: ps failed: {e}");
                return Vec::new();
            }
        };
        parse_ps(&String::from_utf8_lossy(&out))
    }

    fn signal(&self, pid: i32, kind: StopKind) {
        let signal = match kind {
            StopKind::Graceful => libc::SIGTERM,
            StopKind::Force => libc::SIGKILL,
        };
        if pid > 1 {
            // SAFETY: kill(2) with a pid > 1 and a plain signal number.
            unsafe {
                libc::kill(pid, signal);
            }
        }
    }

    fn serving(&self, sock: &Path) -> Option<Box<dyn Served + '_>> {
        SocketProof::connect(sock).map(|p| Box::new(p) as Box<dyn Served>)
    }

    fn open(&self, pid: i32) -> std::io::Result<Box<dyn Held + '_>> {
        nanosb_platform::process::ProcessHandle::open(pid).map(|h| Box::new(h) as Box<dyn Held>)
    }
}

/// `ps -o pid=,ppid=,stat=,command=` lines, zombies (`Z…`) left out.
pub fn parse_ps(text: &str) -> Vec<Proc> {
    text.lines()
        .filter_map(|line| {
            let mut rest = line.trim_start();
            let mut field = || {
                let end = rest.find(char::is_whitespace)?;
                let (f, r) = rest.split_at(end);
                rest = r.trim_start();
                Some(f)
            };
            let pid = field()?.parse().ok()?;
            let ppid = field()?.parse().ok()?;
            let stat = field()?;
            (!stat.starts_with('Z')).then(|| Proc {
                pid,
                ppid,
                command: rest.trim_end().to_string(),
                exe_only: false,
            })
        })
        .collect()
}

/// Whether `command` is the supervisor of `sandbox` (`… __supervise <sandbox> …`).
pub fn is_supervisor_of(command: &str, sandbox: &str) -> bool {
    let words: Vec<&str> = command.split_whitespace().collect();
    words
        .windows(2)
        .any(|w| w[0] == "__supervise" && w[1] == sandbox)
}

/// Whether `command` is a supervisor's VM or network child.
fn is_sandbox_child(command: &str) -> bool {
    command
        .split_whitespace()
        .any(|w| w == "internal-boot-vm" || w.ends_with("/gvproxy") || w == "gvproxy")
}

/// The file stem of an image path, lower case (`C:\x\GvProxy.exe` → `gvproxy`).
fn image_stem(exe: &str) -> String {
    let name = exe.rsplit(['/', '\\']).next().unwrap_or(exe);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name).to_string()
}

/// Whether the image is the runtime's (`nanosb-runtime` or `nanosb`).
fn is_runtime_image(exe: &str) -> bool {
    matches!(image_stem(exe).as_str(), "nanosb-runtime" | "nanosb")
}

/// The words for a sandbox that was stopped this way.
pub fn forced_notice(sandbox: &str) -> String {
    format!("{sandbox} stopped answering, so it was stopped by force.")
}

fn read_state(dir: &Path) -> Option<SupervisorState> {
    std::fs::read_to_string(dir.join("state.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
}

/// Record `stopped` for the state `before` described, which the app has just killed
/// (137), also where [`end_vm`](nanosb_host::supervisor::vm::end_vm) wrote that nobody
/// saw the end; unless `state.json`
/// changed meanwhile (a new supervisor, or the old one's own final write):
/// the file is checked when read and again, byte for byte, right before the
/// new one replaces it. The socket is removed only when nothing answers on
/// it.
fn record_stopped(dir: &Path, before: &SupervisorState) -> Result<(), ApiError> {
    let path = dir.join("state.json");
    let Ok(raw) = std::fs::read(&path) else {
        return Ok(());
    };
    match serde_json::from_slice::<SupervisorState>(&raw) {
        Ok(now)
            if now.started_at == before.started_at
                && (now.ended_unseen
                    || now.state.is_active() && now.supervisor_pid == before.supervisor_pid) => {}
        _ => return Ok(()),
    }
    let stopped = SupervisorState {
        state: SandboxState::Stopped,
        pid: None,
        exit_code: Some(137),
        exited_at_ms: Some(now_ms()),
        supervisor_pid: None,
        boot: None,
        failure: None,
        exec_ready: false,
        ..before.clone()
    };
    let json = serde_json::to_string_pretty(&stopped)
        .map_err(|e| ApiError::internal(format!("could not record the stop: {e}")))?;
    let tmp = dir.join("state.json.force-stop.tmp");
    let failed = |e: std::io::Error| ApiError::internal(format!("could not record the stop: {e}"));
    std::fs::write(&tmp, json)
        .and_then(|()| crate::fsio::make_private(&tmp))
        .map_err(failed)?;
    if std::fs::read(&path).ok().as_deref() != Some(raw.as_slice()) {
        // Someone wrote it meanwhile: theirs stands.
        let _ = std::fs::remove_file(&tmp);
        return Ok(());
    }
    crate::fsio::rename_into_place(&tmp, &path).map_err(failed)?;
    let sock = dir.join("control.sock");
    if socket_served(&sock) {
        return Ok(());
    }
    match std::fs::remove_file(&sock) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(ApiError::internal(format!(
            "could not remove the stale control socket: {e}"
        ))),
    }
}

/// Whether something answers on the control socket `sock`, or it is already
/// gone (nothing to remove).
#[cfg(unix)]
fn socket_served(sock: &Path) -> bool {
    match std::os::unix::net::UnixStream::connect(sock) {
        // Served: it is not the dead supervisor's.
        Ok(_) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// Windows: the endpoint is a marker file plus a named pipe. A pipe that
/// accepts, or whose instances are all busy, is served; a marker without a
/// pipe (connect fails) is stale. No marker: already gone. Probed without
/// the platform's 5 s wait for a busy pipe ([`crate::stopping::probe_pipe`]).
#[cfg(windows)]
fn socket_served(sock: &Path) -> bool {
    match crate::stopping::probe_pipe(sock) {
        Ok(()) => true,
        Err(_) => !sock.exists(),
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// Whether none of `procs_before` is still there (same pid, same command
/// line: a reused pid is another process).
fn all_gone(procs: &dyn Processes, before: &[Proc], within: Duration) -> bool {
    let deadline = Instant::now() + within;
    loop {
        let live = procs.list();
        if !before.iter().any(|b| {
            live.iter()
                .any(|l| l.pid == b.pid && l.command == b.command)
        }) {
            return true;
        }
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// Of `children` (seen under supervisor `sup` before it was signalled),
/// those still there: under `sup`, or the same pid with the same command.
fn still_children(live: &[Proc], sup: i32, children: &[Proc]) -> Vec<i32> {
    children
        .iter()
        .filter(|c| {
            live.iter()
                .any(|l| l.pid == c.pid && (l.ppid == sup || l.command == c.command))
        })
        .map(|c| c.pid)
        .collect()
}

/// Stop sandbox `name` (folder `dir`) whose supervisor did not answer: see
/// the module docs. `term_grace` / `kill_grace` are [`TERM_GRACE`] /
/// [`KILL_GRACE`] outside the tests.
pub fn force_stop(
    dir: &Path,
    name: &str,
    procs: &dyn Processes,
    term_grace: Duration,
    kill_grace: Duration,
) -> Result<Forced, ApiError> {
    let Some(state) = read_state(dir) else {
        return Ok(Forced::NothingRunning);
    };
    if !state.state.is_active() {
        return Ok(Forced::NothingRunning);
    }
    let live = procs.list();
    let Some(sup) = state
        .supervisor_pid
        .and_then(|pid| live.iter().find(|p| p.pid == pid))
        .cloned()
    else {
        return without_supervisor(dir);
    };
    if sup.exe_only {
        return force_stop_proven(dir, name, &state, &sup, procs, term_grace, kill_grace);
    }
    if !is_supervisor_of(&sup.command, name) {
        return without_supervisor(dir);
    }
    // Its children now: once it is gone they are re-parented.
    let children: Vec<Proc> = live
        .iter()
        .filter(|p| p.ppid == sup.pid && is_sandbox_child(&p.command))
        .cloned()
        .collect();
    eprintln!(
        "nanosb-desktop: {name} did not answer; stopping supervisor {} by signal",
        sup.pid
    );
    procs.signal(sup.pid, StopKind::Graceful);
    let mut all = children.clone();
    all.push(sup.clone());
    if !all_gone(procs, &all, term_grace) {
        // Read the table again: signal only what still passes the checks.
        let live = procs.list();
        for c in still_children(&live, sup.pid, &children) {
            procs.signal(c, StopKind::Force);
        }
        if live
            .iter()
            .any(|l| l.pid == sup.pid && is_supervisor_of(&l.command, name))
        {
            procs.signal(sup.pid, StopKind::Force);
        }
        if !all_gone(procs, &all, kill_grace) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{name} stopped answering and could not be stopped. Try again."),
            ));
        }
    }
    // A VM the process table did not show under it.
    without_supervisor(dir)?;
    record_stopped(dir, &state)?;
    Ok(Forced::Stopped)
}

/// The supervisor is gone. Its VM may not be: that one is ended first
/// (`nanosb_host::supervisor::vm`), and while it can't be, or it is not
/// certain what runs, the sandbox is not recorded as stopped, so nothing of
/// it is saved, deleted or started again.
fn without_supervisor(dir: &Path) -> Result<Forced, ApiError> {
    use nanosb_host::supervisor::vm::{end_vm, Orphan};
    // Not `end_orphan`: a process that was given the supervisor's pid would
    // pass for it there.
    match end_vm(dir) {
        Ok(Orphan::Ended) => Ok(Forced::Stopped),
        Ok(_) => Ok(Forced::NothingRunning),
        Err(why) => Err(ApiError::new(ApiErrorCode::Conflict, why)),
    }
}

/// How much later than `state.json` `started_at` a process must have been
/// created to be ruled out as the supervisor: Windows stamps a process's
/// creation with the system time at a clock tick (up to ~15.6 ms early).
pub const CREATION_MARGIN: Duration = Duration::from_millis(20);

/// Whether a process created at `created` was created after the recorded
/// supervisor computed `started_at` (by more than [`CREATION_MARGIN`]), so
/// it cannot be that supervisor: the supervisor exists before it computes
/// `started_at`. Only ever used to rule a process **out**: a wall-clock
/// time before `started_at` proves nothing (the clock may have stepped
/// back since). `false` when either time cannot be read.
fn created_after_start(created: Option<std::time::SystemTime>, started_at: &str) -> bool {
    let (Some(created), Ok(started)) = (created, chrono::DateTime::parse_from_rfc3339(started_at))
    else {
        return false;
    };
    created > std::time::SystemTime::from(started) + CREATION_MARGIN
}

/// The words for a stop that was refused because the process could not be
/// told apart from the supervisor.
fn not_sure(name: &str) -> ApiError {
    ApiError::new(
        ApiErrorCode::Conflict,
        format!(
            "{name} stopped answering, and the app could not make sure which process runs it, so nothing was stopped. Try again in a moment."
        ),
    )
}

/// [`force_stop`] when the process table has no command lines (Windows).
/// The recorded pid P is opened as a process handle (`ProcessHandle`: while
/// held, its pid cannot be reused) and is the supervisor only when
///
/// - a connection to the sandbox's own control pipe names P as the server
///   and is still open after the handle was opened (so the handle was opened
///   on that live server), or
/// - its creation stamp **equals** `state.json` `supervisor_created`, which
///   the supervisor recorded from its own process (both sides read the same
///   kernel field, so clock changes cannot matter).
///
/// It is ruled out (a reused pid: the supervisor is gone, so `stopped` is
/// recorded and nothing signalled) when its stamp differs from a recorded
/// `supervisor_created`, or it was created after `started_at`
/// ([`created_after_start`]). Only "no such process" means it exited; a
/// process the app may not open (access denied) running the runtime's image
/// is refused. Anything else that cannot be told is refused for a
/// runtime-image process and is a reused pid otherwise. The supervisor is
/// stopped through the handle and its exit confirmed on the handle before
/// `stopped` is recorded. Its children end with it (kill-on-close jobs);
/// none is signalled by pid.
fn force_stop_proven(
    dir: &Path,
    name: &str,
    state: &SupervisorState,
    sup: &Proc,
    procs: &dyn Processes,
    term_grace: Duration,
    kill_grace: Duration,
) -> Result<Forced, ApiError> {
    let proof = procs
        .serving(&dir.join("control.sock"))
        .filter(|p| p.pid() == Some(sup.pid) && p.open());
    let held = match procs.open(sup.pid) {
        Ok(held) => held,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            // Exited since the table was read.
            return without_supervisor(dir);
        }
        Err(e) if is_runtime_image(&sup.command) => {
            // Alive, but not ours to open: maybe the supervisor started with
            // higher rights (an administrator shell). Never guessed.
            eprintln!("nanosb-desktop: cannot open process {}: {e}", sup.pid);
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!(
                    "{name} stopped answering, and its process runs with rights this app does not have (it may have been started from an administrator window), so nothing was stopped. Stop it from there."
                ),
            ));
        }
        Err(_) => {
            // Another program this user may not open: not the supervisor.
            return without_supervisor(dir);
        }
    };
    let by_pipe = proof
        .as_ref()
        .is_some_and(|p| p.open() && p.pid() == Some(sup.pid));
    drop(proof);
    let reused = |held: Box<dyn Held + '_>| -> Result<Forced, ApiError> {
        drop(held);
        without_supervisor(dir)
    };
    let by_stamp = match (state.supervisor_created, held.stamp()) {
        (Some(recorded), Some(now)) if recorded == now => true,
        // Another process now has the pid.
        (Some(_), Some(_)) if !by_pipe => return reused(held),
        _ => false,
    };
    if !by_pipe && !by_stamp {
        if created_after_start(held.created(), &state.started_at) {
            return reused(held);
        }
        if is_runtime_image(&sup.command) {
            return Err(not_sure(name));
        }
        // The pid now runs another program: the supervisor is gone.
        return reused(held);
    }
    eprintln!(
        "nanosb-desktop: {name} did not answer; stopping supervisor {} ({})",
        sup.pid,
        if by_pipe {
            "it serves the sandbox's control pipe"
        } else {
            "its creation stamp is the one state.json records"
        }
    );
    held.signal(StopKind::Graceful);
    if !held.wait_exit(term_grace) {
        held.signal(StopKind::Force);
        if !held.wait_exit(kill_grace) {
            return Err(ApiError::new(
                ApiErrorCode::Conflict,
                format!("{name} stopped answering and could not be stopped. Try again."),
            ));
        }
    }
    drop(held);
    without_supervisor(dir)?;
    record_stopped(dir, state)?;
    Ok(Forced::Stopped)
}

/// Whether the helper's answer `e` to a stop/kill means the sandbox's own
/// socket did not answer: `invalid_state` (the helper's "not running": the
/// socket refused the connection) or a timeout (it accepted and never
/// answered). A helper that cannot be reached is not one of them, and neither is
/// a sandbox that was started again meanwhile: its new run was not asked yet.
pub fn should_force(e: &nanosb_client::Error) -> bool {
    use nanosb_client::Error;
    use nanosb_protocol::ErrorCode;
    match e {
        Error::Protocol(p) => {
            !p.started_again && matches!(p.code, ErrorCode::InvalidState | ErrorCode::Timeout)
        }
        Error::Timeout(_) => true,
        Error::Io(io) => matches!(
            io.kind(),
            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
        ),
        _ => false,
    }
}

/// After the helper answered `e` to a stop/kill of `name`: when the sandbox
/// did not answer ([`should_force`]), [`force_stop`] it; any other error is
/// returned as is.
pub fn after_refused(name: &str, e: nanosb_client::Error) -> Result<Forced, ApiError> {
    if matches!(&e, nanosb_client::Error::Protocol(p) if p.started_again) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{name} was started again meanwhile and was left running. Try again if the new run should stop, too."),
        ));
    }
    if !should_force(&e) {
        return Err(e.into());
    }
    let dir = nanosb_host::supervisor::sandbox_dir(name);
    force_stop(&dir, name, &SystemProcesses, TERM_GRACE, KILL_GRACE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// A process table that obeys signals: `SIGKILL` always ends a
    /// process, `SIGTERM` only those in `term_ends` (with their children).
    struct FakeProcs {
        procs: RefCell<Vec<Proc>>,
        term_ends: Vec<i32>,
        signals: RefCell<Vec<(i32, StopKind)>>,
        /// The pid serving the sandbox's control socket, if any: its
        /// connection stays open while that pid is in the table (and,
        /// with `drops_on_term`, until it gets its stop event).
        server: Option<i32>,
        /// Every process's creation time (`None`: cannot be read).
        created: Option<std::time::SystemTime>,
        /// Every process's creation stamp (`None`: cannot be read).
        stamp: Option<u64>,
        /// What opening a process fails with, if it does.
        open_error: Option<std::io::ErrorKind>,
        /// The server closes its connections on the stop event but keeps
        /// running (N2).
        drops_on_term: bool,
        dropped: RefCell<bool>,
    }

    struct FakeProof<'a> {
        pid: i32,
        procs: &'a FakeProcs,
    }

    impl Served for FakeProof<'_> {
        fn pid(&self) -> Option<i32> {
            Some(self.pid)
        }
        fn open(&self) -> bool {
            !*self.procs.dropped.borrow()
                && self.procs.procs.borrow().iter().any(|p| p.pid == self.pid)
        }
    }

    struct FakeHeld<'a> {
        pid: i32,
        procs: &'a FakeProcs,
    }

    impl Held for FakeHeld<'_> {
        fn created(&self) -> Option<std::time::SystemTime> {
            self.procs.created
        }
        fn stamp(&self) -> Option<u64> {
            self.procs.stamp
        }
        fn signal(&self, kind: StopKind) {
            Processes::signal(self.procs, self.pid, kind);
        }
        fn wait_exit(&self, _within: Duration) -> bool {
            !self.procs.procs.borrow().iter().any(|p| p.pid == self.pid)
        }
    }

    impl Processes for FakeProcs {
        fn list(&self) -> Vec<Proc> {
            self.procs.borrow().clone()
        }
        fn signal(&self, pid: i32, signal: StopKind) {
            self.signals.borrow_mut().push((pid, signal));
            if signal == StopKind::Graceful && self.drops_on_term {
                *self.dropped.borrow_mut() = true;
            }
            if signal == StopKind::Force {
                self.procs.borrow_mut().retain(|p| p.pid != pid);
            } else if self.term_ends.contains(&pid) {
                // A clean shutdown takes its VM and network with it.
                self.procs
                    .borrow_mut()
                    .retain(|p| p.pid != pid && p.ppid != pid);
            }
        }
        fn serving(&self, _sock: &Path) -> Option<Box<dyn Served + '_>> {
            self.server
                .filter(|_| !*self.dropped.borrow())
                .map(|pid| Box::new(FakeProof { pid, procs: self }) as Box<dyn Served>)
        }
        fn open(&self, pid: i32) -> std::io::Result<Box<dyn Held + '_>> {
            if let Some(kind) = self.open_error {
                return Err(kind.into());
            }
            if !self.procs.borrow().iter().any(|p| p.pid == pid) {
                return Err(std::io::ErrorKind::NotFound.into());
            }
            Ok(Box::new(FakeHeld { pid, procs: self }))
        }
    }

    fn p(pid: i32, ppid: i32, command: &str) -> Proc {
        Proc {
            pid,
            ppid,
            command: command.into(),
            exe_only: false,
        }
    }

    /// The VM pid `state.json` records. The process table here is made up,
    /// but the VM check after a stop (`supervisor::vm::end_vm`) asks the
    /// real OS about the recorded pid, so it must be one no process can
    /// have: above Linux's `PID_MAX_LIMIT` (2^22) and macOS's 99 999, and
    /// far past any Windows pid in use. (A small pid such as 20 is a kernel
    /// thread on Linux, which then reads as a VM that may still run.)
    const RECORDED_VM: i32 = i32::MAX & !3;

    fn sandbox(state: &str, supervisor: i32) -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            format!(
                r#"{{"sandbox_name":"box","state":"{state}","pid":{RECORDED_VM},"exit_code":null,"started_at":"t","config_hash":"h","supervisor_pid":{supervisor}}}"#
            ),
        )
        .unwrap();
        // A stale socket file (Windows: a pipe's marker file with no pipe).
        #[cfg(unix)]
        stale_unix_socket(&dir.path().join("control.sock"));
        #[cfg(windows)]
        std::fs::write(dir.path().join("control.sock"), b"").unwrap();
        dir
    }

    /// A Unix socket file nothing can ever connect to: bound, never
    /// listening, closed. A bound-and-dropped `UnixListener` is not that:
    /// while another test forks a child (a `pre_exec` spawn), the child holds
    /// a copy of every open fd, the listener included, until its `exec`
    /// closes them, and a `connect` in that window succeeds through the
    /// copy, so the socket reads as served. A socket that never listened
    /// refuses every `connect`, whoever holds a copy.
    #[cfg(unix)]
    fn stale_unix_socket(path: &Path) {
        use std::os::unix::ffi::OsStrExt;
        let bytes = path.as_os_str().as_bytes();
        // SAFETY: socket(2), bind(2) and close(2) on a zeroed sockaddr_un
        // holding a path shorter than sun_path.
        unsafe {
            let mut addr: libc::sockaddr_un = std::mem::zeroed();
            assert!(bytes.len() < addr.sun_path.len(), "socket path too long");
            addr.sun_family = libc::AF_UNIX as libc::sa_family_t;
            for (d, s) in addr.sun_path.iter_mut().zip(bytes) {
                *d = *s as libc::c_char;
            }
            let fd = libc::socket(libc::AF_UNIX, libc::SOCK_STREAM, 0);
            assert!(fd >= 0, "socket: {}", std::io::Error::last_os_error());
            let rc = libc::bind(
                fd,
                &addr as *const _ as *const libc::sockaddr,
                std::mem::size_of::<libc::sockaddr_un>() as libc::socklen_t,
            );
            let err = std::io::Error::last_os_error();
            libc::close(fd);
            assert_eq!(rc, 0, "bind: {err}");
        }
        assert!(std::os::unix::net::UnixStream::connect(path).is_err());
    }

    fn table(term_ends: Vec<i32>) -> FakeProcs {
        FakeProcs {
            procs: RefCell::new(vec![
                p(
                    10,
                    1,
                    "/x/nanosb-runtime __supervise box {\"name\":\"box\"} --timeout-secs 0",
                ),
                p(20, 10, "/x/nanosb-runtime internal-boot-vm"),
                p(
                    21,
                    10,
                    "/h/.nanosandbox/bin/gvproxy --listen-vfkit unixgram:///tmp/a",
                ),
                p(
                    30,
                    1,
                    "/x/nanosb-runtime __supervise other {} --timeout-secs 0",
                ),
                p(31, 30, "/x/nanosb-runtime internal-boot-vm"),
            ]),
            term_ends,
            signals: RefCell::new(Vec::new()),
            server: None,
            created: None,
            stamp: None,
            open_error: None,
            drops_on_term: false,
            dropped: RefCell::new(false),
        }
    }

    const SHORT: Duration = Duration::from_millis(200);

    /// The supervisor was killed and its VM still runs: it is ended before
    /// the sandbox is recorded as stopped. While it can't be told what runs,
    /// nothing is recorded, so nothing is saved or deleted.
    #[cfg(unix)]
    #[test]
    fn a_dead_supervisors_vm_is_ended_first() {
        let orphan = |arg: &str| {
            std::process::Command::new("sh")
                .args(["-c", "sleep 60; :", arg])
                .spawn()
                .unwrap()
        };
        // A run begins before its VM does.
        let began = chrono::Utc::now().to_rfc3339();
        let mut vm = orphan("internal-boot-vm");
        let dir = sandbox("running", 999_999);
        let mut state = state_of(dir.path());
        state.pid = Some(vm.id() as i32);
        state.started_at = began;
        let write = |state: &SupervisorState| {
            let json = serde_json::to_string(state).unwrap();
            std::fs::write(dir.path().join("state.json"), json).unwrap();
        };
        write(&state);
        let procs = table(Vec::new());
        let stop = || force_stop(dir.path(), "box", &procs, SHORT, SHORT);
        assert_eq!(stop().unwrap(), Forced::Stopped);
        assert!(!vm.wait().unwrap().success());
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        assert!(procs.signals.borrow().is_empty());

        // The supervisor's pid was given to another program, and its state
        // has no stamp to tell: the VM is looked for all the same.
        let began = chrono::Utc::now().to_rfc3339();
        let mut vm = orphan("internal-boot-vm");
        let mut other = orphan("other");
        state.pid = Some(vm.id() as i32);
        state.supervisor_pid = Some(other.id() as i32);
        state.started_at = began;
        write(&state);
        let reused = table(Vec::new());
        *reused.procs.borrow_mut() = vec![p(other.id() as i32, 1, "sh -c sleep")];
        let stopped = force_stop(dir.path(), "box", &reused, SHORT, SHORT).unwrap();
        assert_eq!(stopped, Forced::Stopped);
        assert!(!vm.wait().unwrap().success());
        assert!(other.try_wait().unwrap().is_none());
        let _ = other.kill();
        let _ = other.wait();

        let lock = dir.path().join(nanosb_host::supervisor::vm::LOCK_FILE);
        let _held = nanosb_platform::sys::lock_exclusive(&lock).unwrap();
        write(&state);
        let e = stop().unwrap_err();
        assert!(e.message.contains("nothing was changed"), "{}", e.message);
        assert_eq!(state_of(dir.path()).state, SandboxState::Running);
    }

    fn state_of(dir: &Path) -> SupervisorState {
        read_state(dir).unwrap()
    }

    #[test]
    fn a_supervisor_that_ends_on_sigterm_is_not_killed() {
        let dir = sandbox("running", 10);
        let procs = table(vec![10]);
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        assert_eq!(*procs.signals.borrow(), vec![(10, StopKind::Graceful)]);
        // The other sandbox is untouched.
        assert_eq!(
            procs.list().iter().map(|p| p.pid).collect::<Vec<_>>(),
            vec![30, 31]
        );
        let st = state_of(dir.path());
        assert_eq!(st.state, SandboxState::Stopped);
        assert_eq!(st.supervisor_pid, None);
        assert!(!dir.path().join("control.sock").exists());
    }

    #[test]
    fn a_wedged_supervisor_and_its_vm_are_killed_only_they() {
        let dir = sandbox("starting", 10);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        let sent = procs.signals.borrow().clone();
        assert_eq!(
            sent,
            vec![
                (10, StopKind::Graceful),
                (20, StopKind::Force),
                (21, StopKind::Force),
                (10, StopKind::Force)
            ]
        );
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        assert_eq!(state_of(dir.path()).exit_code, Some(137));
    }

    #[test]
    fn a_recorded_pid_that_is_another_process_is_never_signalled() {
        // pid 30 is another sandbox's supervisor (a reused pid).
        let dir = sandbox("running", 30);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
        let end = state_of(dir.path());
        assert_eq!(
            (end.state, end.exit_code, end.ended_unseen),
            (SandboxState::Stopped, Some(255), true),
            "nobody saw that end: it was no kill"
        );
        // A dead supervisor: nothing to signal either.
        let dir = sandbox("running", 99);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
    }

    /// A table without command lines (Windows): image paths only. 10 is
    /// `box`'s supervisor with its VM (20) and gvproxy (21) in its jobs; 30
    /// another runtime process; 40 an unrelated program.
    fn exe_table(term_ends: Vec<i32>, server: Option<i32>) -> FakeProcs {
        let exe = |pid, ppid, image: &str| Proc {
            pid,
            ppid,
            command: image.into(),
            exe_only: true,
        };
        FakeProcs {
            procs: RefCell::new(vec![
                exe(10, 1, r"C:\Program Files\Nanosandbox\nanosb-runtime.exe"),
                exe(20, 10, r"C:\Program Files\Nanosandbox\nanosb-runtime.exe"),
                exe(21, 10, r"C:\Users\é x\.nanosandbox\bin\GVPROXY.EXE"),
                exe(30, 1, r"C:\Program Files\Nanosandbox\nanosb-runtime.exe"),
                exe(40, 1, r"C:\Windows\notepad.exe"),
            ]),
            term_ends,
            signals: RefCell::new(Vec::new()),
            server,
            created: None,
            stamp: None,
            open_error: None,
            drops_on_term: false,
            dropped: RefCell::new(false),
        }
    }

    /// Proven (it serves the sandbox's socket): stopped by its stop event,
    /// or killed when it ignores it; its children are never signalled.
    #[test]
    fn without_command_lines_only_the_proven_server_of_the_socket_is_stopped() {
        let dir = sandbox("running", 10);
        let procs = exe_table(vec![10], Some(10));
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        assert_eq!(*procs.signals.borrow(), vec![(10, StopKind::Graceful)]);
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);

        let dir = sandbox("starting", 10);
        let procs = exe_table(Vec::new(), Some(10));
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        assert_eq!(
            *procs.signals.borrow(),
            vec![(10, StopKind::Graceful), (10, StopKind::Force)]
        );
    }

    /// A reused pid that runs the runtime's own image (another sandbox's
    /// supervisor, the helper, the user's CLI) is never signalled: the
    /// socket is served by another pid, or by none.
    #[test]
    fn a_reused_pid_with_the_runtime_image_is_never_signalled() {
        for server in [None, Some(10)] {
            let dir = sandbox("running", 30);
            let procs = exe_table(Vec::new(), server);
            let err = force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap_err();
            assert_eq!(err.code, ApiErrorCode::Conflict);
            assert!(
                err.message.contains("nothing was stopped"),
                "{}",
                err.message
            );
            assert!(procs.signals.borrow().is_empty(), "{server:?}");
            // Nothing recorded: it may still be running.
            assert_eq!(state_of(dir.path()).state, SandboxState::Running);
        }
    }

    /// A reused pid running another program: the supervisor is gone, so the
    /// stop is recorded and nothing signalled.
    #[test]
    fn a_reused_pid_running_another_program_is_recorded_stopped() {
        let dir = sandbox("running", 40);
        let procs = exe_table(Vec::new(), None);
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
    }

    /// `box` with an RFC 3339 `started_at` (`2026-12-17T10:00:00Z`) and
    /// supervisor `sup`, its marker left without a pipe.
    fn dated_sandbox(sup: i32) -> tempfile::TempDir {
        let dir = sandbox("running", sup);
        let mut st = state_of(dir.path());
        st.started_at = "2026-12-17T10:00:00Z".into();
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::to_string(&st).unwrap(),
        )
        .unwrap();
        dir
    }

    fn at(rfc: &str) -> Option<std::time::SystemTime> {
        Some(chrono::DateTime::parse_from_rfc3339(rfc).unwrap().into())
    }

    /// N1: the supervisor crashed and its pid now runs another runtime
    /// process (the helper, another sandbox's supervisor, the CLI), created
    /// after the run started: the stop is recorded, nothing signalled, and
    /// the sandbox can be removed.
    #[test]
    fn a_runtime_process_created_after_the_run_started_is_not_the_supervisor() {
        // No pipe, or one another process serves.
        for server in [None, Some(10)] {
            let dir = dated_sandbox(30);
            let mut procs = exe_table(Vec::new(), server);
            procs.created = at("2026-12-17T10:00:05Z");
            assert_eq!(
                force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
                Forced::NothingRunning,
                "{server:?}"
            );
            assert!(procs.signals.borrow().is_empty());
            assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        }
    }

    /// `box` as [`dated_sandbox`], with `supervisor_created` = `stamp`.
    fn stamped_sandbox(sup: i32, stamp: u64) -> tempfile::TempDir {
        let dir = dated_sandbox(sup);
        let mut st = state_of(dir.path());
        st.supervisor_created = Some(stamp);
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::to_string(&st).unwrap(),
        )
        .unwrap();
        dir
    }

    /// P1: a wall-clock creation time before `started_at` proves nothing
    /// (the clock may have stepped back, and a reused pid then looks
    /// older): with no pipe and no recorded stamp, a runtime-image process
    /// created a second "before" the run is never signalled.
    #[test]
    fn a_creation_time_before_the_run_never_proves_the_supervisor() {
        let dir = dated_sandbox(10);
        let mut procs = exe_table(Vec::new(), None);
        procs.created = at("2026-12-17T09:59:59Z");
        procs.stamp = Some(7);
        let err = force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(procs.signals.borrow().is_empty());
        assert_eq!(state_of(dir.path()).state, SandboxState::Running);
    }

    /// P1: the exact match. The stamp `state.json` records equals the held
    /// process's: it is the supervisor, stopped through the handle even
    /// with no pipe. A different stamp is another process with that pid:
    /// recorded `stopped`, never signalled, whatever its creation time says.
    #[test]
    fn the_recorded_creation_stamp_decides_exactly() {
        let dir = stamped_sandbox(10, 1234);
        let mut procs = exe_table(Vec::new(), None);
        procs.stamp = Some(1234);
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        assert_eq!(
            *procs.signals.borrow(),
            vec![(10, StopKind::Graceful), (10, StopKind::Force)]
        );

        let dir = stamped_sandbox(10, 1234);
        let mut procs = exe_table(Vec::new(), None);
        procs.stamp = Some(5678);
        // A clock step made it look older than the run: still not ours.
        procs.created = at("2026-12-17T09:00:00Z");
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
    }

    /// Q1: a recorded stamp with no stamp readable now (or the reverse) is
    /// not a mismatch: it falls back to the pipe proof, never to "reused".
    #[test]
    fn an_unreadable_stamp_is_not_a_mismatch() {
        let dir = stamped_sandbox(10, 1234);
        let procs = exe_table(Vec::new(), None);
        let err = force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(procs.signals.borrow().is_empty());
        assert_eq!(state_of(dir.path()).state, SandboxState::Running);
        // With the pipe proof it is stopped.
        let dir = stamped_sandbox(10, 1234);
        let procs = exe_table(vec![10], Some(10));
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
    }

    /// P3: only "no such process" means it exited. A runtime-image process
    /// the app may not open is refused and nothing is recorded; another
    /// program it may not open is not the supervisor.
    #[test]
    fn only_a_missing_process_counts_as_exited() {
        let dir = sandbox("running", 10);
        let mut procs = exe_table(Vec::new(), None);
        procs.open_error = Some(std::io::ErrorKind::PermissionDenied);
        let err = force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("rights"), "{}", err.message);
        assert!(procs.signals.borrow().is_empty());
        assert_eq!(state_of(dir.path()).state, SandboxState::Running);

        let dir = sandbox("running", 40);
        let mut procs = exe_table(Vec::new(), None);
        procs.open_error = Some(std::io::ErrorKind::PermissionDenied);
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
    }

    /// A state written before `supervisor_created` existed reads as `None`
    /// and is written back without the field.
    #[test]
    fn an_older_state_without_the_stamp_still_reads() {
        let dir = sandbox("running", 10);
        let raw = std::fs::read_to_string(dir.path().join("state.json")).unwrap();
        assert!(!raw.contains("supervisor_created"));
        let st = state_of(dir.path());
        assert_eq!(st.supervisor_created, None);
        assert!(!serde_json::to_string(&st)
            .unwrap()
            .contains("supervisor_created"));
    }

    /// N2: the supervisor closes its connection on the stop event but keeps
    /// running. That is not an exit: it is killed through its handle, and
    /// `stopped` is recorded only once the handle shows it exited; one that
    /// never exits is an error and nothing is recorded.
    #[test]
    fn a_closed_connection_is_not_taken_as_an_exit() {
        let dir = sandbox("running", 10);
        let mut procs = exe_table(Vec::new(), Some(10));
        procs.drops_on_term = true;
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::Stopped
        );
        assert_eq!(
            *procs.signals.borrow(),
            vec![(10, StopKind::Graceful), (10, StopKind::Force)]
        );
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);

        /// A process that survives even the kill.
        struct Immortal<'a>(&'a FakeProcs);
        impl Processes for Immortal<'_> {
            fn list(&self) -> Vec<Proc> {
                self.0.list()
            }
            fn signal(&self, pid: i32, kind: StopKind) {
                self.0.signals.borrow_mut().push((pid, kind));
            }
            fn serving(&self, sock: &Path) -> Option<Box<dyn Served + '_>> {
                self.0.serving(sock)
            }
            fn open(&self, pid: i32) -> std::io::Result<Box<dyn Held + '_>> {
                struct Stays<'a>(&'a FakeProcs, i32);
                impl Held for Stays<'_> {
                    fn created(&self) -> Option<std::time::SystemTime> {
                        None
                    }
                    fn stamp(&self) -> Option<u64> {
                        None
                    }
                    fn signal(&self, kind: StopKind) {
                        self.0.signals.borrow_mut().push((self.1, kind));
                    }
                    fn wait_exit(&self, _within: Duration) -> bool {
                        false
                    }
                }
                Ok(Box::new(Stays(self.0, pid)))
            }
        }
        let dir = sandbox("running", 10);
        let procs = exe_table(Vec::new(), Some(10));
        let err = force_stop(dir.path(), "box", &Immortal(&procs), SHORT, SHORT).unwrap_err();
        assert!(
            err.message.contains("could not be stopped"),
            "{}",
            err.message
        );
        assert_eq!(state_of(dir.path()).state, SandboxState::Running);
    }

    /// The real handle (`ProcessHandle`): a child created after an earlier
    /// `started_at` is ruled out, a later `started_at` rules nothing out,
    /// its stamp reads the same twice, and the kill is seen on the handle.
    #[test]
    fn a_real_process_handle_rules_out_stamps_and_stops_a_process() {
        let before = chrono::Utc::now() - chrono::Duration::seconds(5);
        #[cfg(unix)]
        let mut cmd = {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        };
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"])
                .stdout(std::process::Stdio::null());
            c
        };
        nanosb_platform::process::no_inherited_fds(&mut cmd);
        let mut child = cmd.spawn().unwrap();
        let held = SystemProcesses.open(child.id() as i32).expect("held");
        let after = chrono::Utc::now() + chrono::Duration::seconds(5);
        assert!(created_after_start(held.created(), &before.to_rfc3339()));
        assert!(!created_after_start(held.created(), &after.to_rfc3339()));
        assert!(!created_after_start(held.created(), "t"));
        let stamp = held.stamp().expect("stamp");
        assert_eq!(
            SystemProcesses.open(child.id() as i32).unwrap().stamp(),
            Some(stamp)
        );
        held.signal(StopKind::Force);
        let _ = child.wait();
        assert!(held.wait_exit(Duration::from_secs(5)));
        let gone = SystemProcesses
            .open(child.id() as i32)
            .err()
            .map(|e| e.kind());
        assert!(
            matches!(gone, Some(std::io::ErrorKind::NotFound) | None),
            "{gone:?}"
        );
    }

    /// The real proof: a connection to a live listener names this process
    /// and stays open; once the listener is gone it is not open.
    #[test]
    fn a_socket_proof_names_the_server_and_sees_it_go() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("control.sock");
        assert!(SocketProof::connect(&sock).is_none());
        let listener = nanosb_platform::local::LocalListener::bind(&sock).unwrap();
        let proof = SocketProof::connect(&sock).unwrap();
        assert_eq!(proof.pid(), Some(std::process::id() as i32));
        assert!(proof.open());
        let accepted = listener.accept().unwrap();
        assert!(proof.open());
        drop(accepted);
        drop(listener);
        let deadline = Instant::now() + Duration::from_secs(5);
        while proof.open() {
            assert!(
                Instant::now() < deadline,
                "still open after the server let go"
            );
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn image_names_are_read_from_either_separator() {
        assert_eq!(image_stem(r"C:\x\GvProxy.exe"), "gvproxy");
        assert_eq!(image_stem("/x/nanosb-runtime"), "nanosb-runtime");
        assert!(is_runtime_image(r"D:\a b\é\NANOSB.EXE"));
        assert!(!is_runtime_image(r"C:\x\nanosb-runtime-old.exe"));
    }

    #[test]
    fn a_stopped_sandbox_is_left_alone() {
        let dir = sandbox("stopped", 10);
        let procs = table(Vec::new());
        assert_eq!(
            force_stop(dir.path(), "box", &procs, SHORT, SHORT).unwrap(),
            Forced::NothingRunning
        );
        assert!(procs.signals.borrow().is_empty());
        assert!(dir.path().join("control.sock").exists());
    }

    #[test]
    fn a_refused_or_unanswered_request_falls_back_a_missing_helper_does_not() {
        use nanosb_client::Error;
        use nanosb_protocol::ProtocolError;
        assert!(should_force(&Error::Protocol(
            ProtocolError::invalid_state(
                "sandbox 'box' is not running (Connection refused (os error 61))"
            )
        )));
        assert!(should_force(&Error::Io(std::io::Error::from(
            std::io::ErrorKind::WouldBlock
        ))));
        assert!(should_force(&Error::Timeout("no answer".into())));
        assert!(!should_force(&Error::Connect("helper.sock".into())));
        assert!(!should_force(&Error::Protocol(ProtocolError::not_found(
            "box"
        ))));
        let e = after_refused("box", Error::Connect("helper.sock".into())).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::RuntimeUnavailable);
        // Started again meanwhile: the new run is well, and nothing of it is touched.
        let again = ProtocolError::started_again("'box' was started again meanwhile");
        assert!(!should_force(&Error::Protocol(again.clone())));
        let e = after_refused("box", Error::Protocol(again)).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::Conflict);
        assert!(e.message.contains("was left running"), "{}", e.message);
    }

    /// Between SIGTERM and SIGKILL the supervisor exits and its pids are
    /// reused: nothing that no longer passes the checks is killed.
    #[test]
    fn processes_are_checked_again_before_sigkill() {
        struct Reused {
            calls: RefCell<u32>,
            signals: RefCell<Vec<(i32, StopKind)>>,
        }
        impl Processes for Reused {
            fn list(&self) -> Vec<Proc> {
                let n = {
                    let mut c = self.calls.borrow_mut();
                    *c += 1;
                    *c
                };
                if n == 1 {
                    // Before SIGTERM: the sandbox's own processes.
                    vec![
                        p(10, 1, "/x/nanosb-runtime __supervise box {}"),
                        p(20, 10, "/x/nanosb-runtime internal-boot-vm"),
                        p(21, 10, "/x/gvproxy --listen-vfkit unixgram:///tmp/a"),
                    ]
                } else {
                    // Afterwards: 10 and 21 are other programs now; 20 is
                    // still the VM, re-parented.
                    vec![
                        p(10, 1, "/usr/bin/vim notes.txt"),
                        p(20, 1, "/x/nanosb-runtime internal-boot-vm"),
                        p(21, 1, "/usr/bin/top"),
                    ]
                }
            }
            fn signal(&self, pid: i32, signal: StopKind) {
                self.signals.borrow_mut().push((pid, signal));
            }
            fn serving(&self, _sock: &Path) -> Option<Box<dyn Served + '_>> {
                None
            }
            fn open(&self, _pid: i32) -> std::io::Result<Box<dyn Held + '_>> {
                Err(std::io::ErrorKind::NotFound.into())
            }
        }
        let dir = sandbox("running", 10);
        let procs = Reused {
            calls: RefCell::new(0),
            signals: RefCell::new(Vec::new()),
        };
        // 20 never goes away here, so the stop is reported as failed.
        assert!(force_stop(dir.path(), "box", &procs, SHORT, SHORT).is_err());
        assert_eq!(
            *procs.signals.borrow(),
            vec![(10, StopKind::Graceful), (20, StopKind::Force)]
        );
    }

    #[test]
    fn the_stop_is_not_recorded_over_a_newer_state_nor_a_served_socket_removed() {
        let dir = sandbox("running", 99);
        let before = state_of(dir.path());
        // A new supervisor started meanwhile and serves the socket.
        std::fs::remove_file(dir.path().join("control.sock")).unwrap();
        let _live = crate::fsio::Served::at(&dir.path().join("control.sock"));
        let mut newer = before.clone();
        newer.supervisor_pid = Some(1234);
        newer.started_at = "later".into();
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::to_string(&newer).unwrap(),
        )
        .unwrap();
        record_stopped(dir.path(), &before).unwrap();
        assert_eq!(state_of(dir.path()), newer);
        // Same state as before, but a live socket: the state is recorded,
        // the socket kept.
        std::fs::write(
            dir.path().join("state.json"),
            serde_json::to_string(&before).unwrap(),
        )
        .unwrap();
        record_stopped(dir.path(), &before).unwrap();
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
        assert!(
            nanosb_platform::local::LocalStream::connect(&dir.path().join("control.sock")).is_ok()
        );
    }

    #[test]
    fn ps_lines_are_read_and_zombies_dropped() {
        let text = "  10     1 Ss   /x/nanosb-runtime __supervise box {\"a\": 1}\n  20    10 Z    (nanosb-runtime)\n 21 10 S /bin/gvproxy -listen unix:///tmp/x\n";
        assert_eq!(
            parse_ps(text),
            vec![
                p(10, 1, "/x/nanosb-runtime __supervise box {\"a\": 1}"),
                p(21, 10, "/bin/gvproxy -listen unix:///tmp/x"),
            ]
        );
        assert!(is_supervisor_of("/x/nanosb __supervise box {}", "box"));
        assert!(!is_supervisor_of("/x/nanosb __supervise box-2 {}", "box"));
        assert!(!is_supervisor_of("/x/editor box __supervise", "box"));
    }

    /// The real process table: a stand-in "supervisor" (a shell whose
    /// command line names the sandbox) that ignores SIGTERM, with a VM
    /// child, is killed with its child; an unrelated process is not.
    #[cfg(unix)]
    #[test]
    fn system_processes_kill_a_wedged_supervisor_and_its_child() {
        use std::process::{Command, Stdio};
        let script = "trap '' TERM; sh -c 'trap \"\" TERM; while :; do sleep 0.1; done' internal-boot-vm & while :; do sleep 0.1; done";
        // Children that inherit no socket of a parallel test (macOS).
        let spawn = |cmd: &mut Command| {
            nanosb_platform::process::no_inherited_fds(cmd);
            cmd.spawn().unwrap()
        };
        let mut sup = spawn(
            Command::new("sh")
                .args(["-c", script, "__supervise", "__supervise", "fs-test-box"])
                .stdout(Stdio::null()),
        );
        let mut bystander = spawn(Command::new("sleep").arg("30"));
        let pid = sup.id() as i32;
        // Wait for the child to appear.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !SystemProcesses
            .list()
            .iter()
            .any(|p| p.ppid == pid && is_sandbox_child(&p.command))
        {
            assert!(Instant::now() < deadline, "child never started");
            std::thread::sleep(Duration::from_millis(50));
        }
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            format!(
                r#"{{"sandbox_name":"fs-test-box","state":"running","pid":null,"exit_code":null,"started_at":"t","config_hash":"h","supervisor_pid":{pid}}}"#
            ),
        )
        .unwrap();
        let r = force_stop(
            dir.path(),
            "fs-test-box",
            &SystemProcesses,
            Duration::from_millis(300),
            Duration::from_secs(3),
        );
        let _ = sup.wait();
        assert_eq!(r.unwrap(), Forced::Stopped);
        assert!(!SystemProcesses.list().iter().any(|p| p.ppid == pid));
        assert!(
            bystander.try_wait().unwrap().is_none(),
            "bystander untouched"
        );
        let _ = bystander.kill();
        let _ = bystander.wait();
        assert_eq!(state_of(dir.path()).state, SandboxState::Stopped);
    }
}
