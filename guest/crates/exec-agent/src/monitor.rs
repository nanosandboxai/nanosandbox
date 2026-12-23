//! `exec-agent monitor <port> [ready-fd]`: the guest relay of the eBPF
//! kernel sensor (design `docs/plans/2026-12-21-ebpf-kernel-sensor-design.md`
//! §4.1–4.4).
//!
//! Started as root by init before the workload (`KRUN_MONITOR`), it
//! 1. in disk mode, listens on [`ROOT_SOCKET`] first (below);
//! 2. dials the host on vsock `port`, sends hello v2 and waits for the
//!    host's Ack (the host accepts exactly one relay connection per boot);
//! 3. sets its own `oom_score_adj` to −1000 and loads the sensor
//!    (`ksensor_object`): resolves `KOFF` from the kernel's BTF and refuses
//!    to load on any unresolved entry or field of another size, writes
//!    `RELAY_TGID` and `SENSOR_IDS` before attaching anything, attaches
//!    every `sys_exit_*` program, then the hooks
//!    (`ksensor_common::programs`); only a `sys_exit_*` whose syscall the
//!    guest arch lacks is skipped;
//! 4. fills `WATCHED` with the watched directories and tags the mounts that
//!    already sit inside them (`TAG_REQ` + `statfs(2)`, design §4.2);
//! 5. writes one byte to `ready-fd`, so init starts the workload only now;
//! 6. forwards every ring-buffer record as a Record frame, and a heartbeat
//!    with the lost-record count every 2 s.
//!
//! Any failure in 1–4 is sent as an Error frame and the relay exits without
//! the ready byte: never a silently empty sensor. A ready byte init no
//! longer waits for (`EPIPE`: init gave up after 30 s) is an Error frame and
//! an exit too. Later fail paths send the records still in the ring first.
//! It is never restarted.
//!
//! The ready fd is init's control socket (fork init `feat/init-wait-relay`;
//! a pipe from an older init is closed after the byte). The relay shuts it
//! down on every exit path ([`end_ctl`]), and init then stops the VM at
//! once; at the workload's end init sends [`END_BYTE`], and the relay
//! drains its ring and a last heartbeat before it answers [`DRAINED_BYTE`]
//! ([`drain_on_end`]).
//!
//! Disk mode (the relay runs as `/.nanosb/exec-agent`): init's root is the
//! boot dir, and `exec-agent boot` switches into the image's root later.
//! Boot connects first thing (ruling R17); after the switch it hands the
//! relay the new root's directory fd on that connection (`SCM_RIGHTS`, one
//! byte) and waits for its ack byte; with the relay configured it refuses
//! to start the workload without the ack (ruling R16). The relay resolves
//! the watched directories in that root, enters it (`chroot`) and tags the
//! mounts inside watched directories there. It fails closed too: the first
//! connection decides and must arrive within 30 s of the ready byte (a peer
//! that is not a root process running the relay's executable is an Error
//! frame and an exit); a verified boot may take as long as its setup needs,
//! but a connection closed before the root, or a failed handoff, is an
//! Error frame and an exit as well.
//!
//! `exec-agent monitor --to-file <path> [ready-fd]` runs the same relay
//! but writes the frame stream (hello v2 first) to `path` instead of the
//! host: an in-guest diagnostic (it needs a guest without a running sensor,
//! whose tamper rules refuse a second loader).

#![cfg(target_os = "linux")]

use crate::vsock::VsockStream;
use aya::{
    maps::{Array, HashMap, Map, MapData, PerCpuArray, RingBuf},
    programs::{links::FdLink, Program},
    Btf, Ebpf, EbpfLoader, Endianness, Pod,
};
use ksensor_common::{btf, decide, kern, programs as plan, sysno, ABI_VERSION};
use nanosb_protocol::activity_relay::{self as wire, Frame, Kind, SensorStatus};
use std::ffi::CString;
use std::io::{self, Read, Write};
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, FromRawFd, IntoRawFd, OwnedFd, RawFd};
use std::time::{Duration, Instant};

/// Directories whose writes are recorded (the sensor's own list).
pub const WATCHED_DIRS: [&str; 6] = decide::WATCHED_DIRS;

/// Abstract unix socket on which a disk-mode relay takes the new root from
/// `exec-agent boot` (one connection, from a root process running this
/// same executable).
pub const ROOT_SOCKET: &str = "nanosb-ksensor-root";

/// Where the exec agent runs from in disk mode (`runtime::disk_boot::GUEST_AGENT`).
const DISK_MODE_AGENT: &str = "/.nanosb/exec-agent";

/// The byte boot sends with the root fd, and the relay's ack.
const HANDOFF_BYTE: u8 = b'R';
const ACK_BYTE: u8 = b'A';

/// How long boot waits for the relay's ack after sending the root (the
/// relay only resolves the watched directories and tags the mounts).
const ACK_TIMEOUT: Duration = Duration::from_secs(60);

/// How long boot retries connecting to a configured relay that does not
/// listen yet.
const CONNECT_DEADLINE: Duration = Duration::from_secs(60);

/// How long a disk-mode relay waits, after its ready byte, for boot's
/// connection to arrive (R17: boot connects first thing; the root itself
/// follows after boot's setup, with no deadline).
const CONNECT_WINDOW: Duration = Duration::from_secs(30);

/// Longest error text sent (verifier logs are long; the end says why).
const MAX_ERROR: usize = 4096;

#[cfg(target_arch = "aarch64")]
const ARCH: (sysno::Arch, &str) = (sysno::Arch::Aarch64, "aarch64");
#[cfg(target_arch = "x86_64")]
const ARCH: (sysno::Arch, &str) = (sysno::Arch::X86_64, "x86_64");

/// `KOFF` as aya plain data.
#[repr(transparent)]
#[derive(Clone, Copy)]
struct Koff(kern::KernelOffsets);
// SAFETY: `KernelOffsets` is `#[repr(C)]` `[u32; N]`, no padding, any bit
// pattern valid.
unsafe impl Pod for Koff {}

/// A relay failure on cue, for the live check `relay-failure-e2e.sh` only:
/// compiled in when the build sets `NANOSB_RELAY_TEST` to `error` (an Error
/// frame), `exit`, `hang` (no more frames), `noheartbeat` (records keep
/// flowing, heartbeats stop), `vanish` (ends like an uncatchable SIGKILL,
/// without `end_ctl`), `freeze` (stops itself, ticks included), `nodrain`
/// (never answers init's drain request; at any time), each [`TEST_AFTER`] after the ready byte, or before
/// it: `nohello` (dials the host 120 s late), `early` (exits without the
/// ready byte), `nofifo` (the tick thread's SCHED_FIFO request is one the
/// kernel refuses) and `nocpu` (binds the cpu controller to a cgroup v1
/// hierarchy, so init's `+cpu` fails). `None` in every normal build.
const TEST_FAILURE: Option<&str> = option_env!("NANOSB_RELAY_TEST");
const TEST_AFTER: Duration = Duration::from_secs(10);

pub fn main(args: &[String]) -> ! {
    // A fatal signal or a panic ends the relay as well: init must hear of
    // it first.
    end_ctl_on_fatal_signals();
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        end_ctl();
        default_hook(info)
    }));
    let code = match run(args) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("exec-agent monitor: {e}");
            1
        }
    };
    end_ctl();
    std::process::exit(code)
}

/// Start the thread that ticks init every [`TICK`]: a thread of its own,
/// so a slow host link (back-pressure on the stream) never looks like a
/// stalled relay; a frozen or starved relay stops ticking as a whole.
///
/// Part of the sensor's start, before the ready byte: the thread first
/// becomes realtime (`policy`, [`tick_fifo`]), so load inside the guest
/// does not delay a tick, and a refusal fails the start (no ready byte, an
/// Error frame; init starts no workload). Init's 2.5 s watchdog is sized
/// for a realtime tick; with a normal-priority one, a busy guest could
/// make init stop a healthy sandbox. The thread ticks once the control
/// socket is in [`CTL_FD`] and ends with `end_ctl`.
fn start_ticks(policy: impl FnOnce() -> io::Result<()> + Send + 'static) -> Result<(), String> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("ctl-tick".into())
        .spawn(move || {
            let set = policy();
            let ok = set.is_ok();
            let _ = tx.send(set);
            if ok {
                ticks()
            }
        })
        .map_err(|e| format!("tick thread: {e}"))?;
    match rx.recv() {
        Ok(Ok(())) => Ok(()),
        Ok(Err(e)) => Err(format!(
            "tick thread: SCHED_FIFO refused ({e}); init's watchdog needs a realtime tick"
        )),
        Err(_) => Err("tick thread: ended before it was set up".into()),
    }
}

/// Make the calling thread SCHED_FIFO 1 (the relay is root; the sensor
/// refuses this change to others). A kernel with `RT_GROUP_SCHED` refuses
/// it (EPERM) to a task in a cpu cgroup without realtime runtime; the
/// firmware's activity overlay keeps that option off.
fn tick_fifo() -> io::Result<()> {
    // The kernel's `struct sched_param` is the priority alone. Test hook
    // `nofifo`: priority 0, which the kernel refuses for SCHED_FIFO.
    let prio: libc::c_int = if TEST_FAILURE == Some("nofifo") { 0 } else { 1 };
    // The raw syscall: musl's wrapper returns ENOSYS.
    // SAFETY: sets the calling thread's policy (pid 0 = this thread) from a
    // valid `sched_param`.
    let r = unsafe {
        libc::syscall(
            libc::SYS_sched_setscheduler,
            0,
            libc::SCHED_FIFO,
            &prio as *const libc::c_int,
        )
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ticks() {
    loop {
        std::thread::sleep(TICK);
        let fd = CTL_FD.load(std::sync::atomic::Ordering::SeqCst);
        if fd == CTL_PENDING {
            // Before the ready byte.
            continue;
        }
        if fd < 0 {
            return;
        }
        let b = TICK_BYTE;
        // SAFETY: a one-byte send on the control socket (never closed
        // while the relay lives).
        unsafe {
            libc::send(
                fd,
                (&b as *const u8).cast(),
                1,
                libc::MSG_DONTWAIT | libc::MSG_NOSIGNAL,
            )
        };
    }
}

/// Init's control socket, once the ready byte is sent ([`CTL_PENDING`]
/// before that; -1: ended).
static CTL_FD: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(CTL_PENDING);
/// [`CTL_FD`] before the ready byte: the tick thread waits.
const CTL_PENDING: RawFd = -2;

/// Tell init the relay is ending: shut the control socket down, so init
/// reads its end now and stops the VM. Its close at the process's exit would
/// come too late: an exiting process releases its files last-opened first,
/// so the socket goes only after the ~120 eBPF links, each of whose detach
/// waits for an RCU grace period (over 6 s measured on aarch64).
fn end_ctl() {
    let fd = CTL_FD.swap(-1, std::sync::atomic::Ordering::SeqCst);
    if fd >= 0 {
        // SAFETY: shutdown(2) on an fd this process holds open; it is not
        // closed here (its owner closes it).
        unsafe { libc::shutdown(fd, libc::SHUT_RDWR) };
    }
}

/// Signals whose default action ends the process: their handler shuts
/// the control socket down ([`end_ctl`]), then the signal ends the relay
/// as it would have. (SIGKILL cannot be caught; the sensor refuses it to
/// every guest process, and the relay is never the OOM killer's choice.)
const FATAL_SIGNALS: [libc::c_int; 11] = [
    libc::SIGSEGV,
    libc::SIGBUS,
    libc::SIGILL,
    libc::SIGFPE,
    libc::SIGABRT,
    libc::SIGTRAP,
    libc::SIGSYS,
    libc::SIGTERM,
    libc::SIGINT,
    libc::SIGHUP,
    libc::SIGQUIT,
];

extern "C" fn on_fatal_signal(sig: libc::c_int) {
    end_ctl(); // an atomic swap and shutdown(2): async-signal-safe
               // SAFETY: restore the default action and re-raise: the process ends
               // with the signal's own status.
    unsafe {
        libc::signal(sig, libc::SIG_DFL);
        libc::raise(sig);
    }
}

fn end_ctl_on_fatal_signals() {
    for sig in FATAL_SIGNALS {
        // SAFETY: installs a handler that only calls async-signal-safe code.
        unsafe {
            let mut sa: libc::sigaction = std::mem::zeroed();
            sa.sa_sigaction = on_fatal_signal as extern "C" fn(libc::c_int) as usize;
            sa.sa_flags = libc::SA_RESETHAND;
            libc::sigemptyset(&mut sa.sa_mask);
            libc::sigaction(sig, &sa, std::ptr::null_mut());
        }
    }
}

fn run(args: &[String]) -> Result<(), String> {
    // Disk mode: listen before anything slow (the host's Ack, loading the
    // sensor), so boot reaches a late relay sooner; boot waits for it
    // (ruling R16). A failure here is reported once the stream is open.
    let handoff = if disk_mode() {
        Handoff::listen(ROOT_SOCKET)
            .map(Some)
            .map_err(|e| format!("root handoff socket: {e}"))
    } else {
        Ok(None)
    };
    if args.first().map(String::as_str) == Some("--to-file") {
        let path = args.get(1).ok_or("--to-file needs a path")?;
        let ready: Option<RawFd> = args.get(2).and_then(|f| f.parse().ok()).map(move_high);
        let mut out = std::fs::File::create(path).map_err(|e| format!("{path}: {e}"))?;
        out.write_all(&hello_frame(ready_is_socket(ready)))
            .map_err(|e| format!("{path}: {e}"))?;
        return serve(&mut out, ready, handoff);
    }
    let port: u32 = args
        .first()
        .and_then(|p| p.parse().ok())
        .unwrap_or(wire::PORT);
    // First of all: the control socket becomes the highest fd (I1).
    let ready: Option<RawFd> = args.get(1).and_then(|f| f.parse().ok()).map(move_high);

    if let Some(mode) = TEST_FAILURE {
        // Also the marker release builds are checked for (release.yml,
        // build-runtime-bundle.sh): this text is only in hook builds.
        eprintln!("exec-agent monitor: relay test hook '{mode}' compiled in (NANOSB_RELAY_TEST)");
    }
    if TEST_FAILURE == Some("early") {
        return Err("relay test hook: exit before the ready byte".into());
    }
    if TEST_FAILURE == Some("nohello") {
        std::thread::sleep(Duration::from_secs(120));
    }
    // No host collector, or not accepted: nothing would receive the
    // records. No ready byte (init goes on when the pipe closes; the host
    // reports the missing sensor, and in disk mode boot refuses to start
    // the workload without the relay's ack).
    let mut host = VsockStream::connect_host(port)?;
    host.write_all(&hello_frame(ready_is_socket(ready)))
        .map_err(|e| e.to_string())?;
    host.set_read_timeout(10)?;
    let mut dec = wire::Decoder::new();
    let mut b = [0u8; 64];
    loop {
        let n = host
            .read(&mut b)
            .map_err(|e| format!("waiting for the host: {e}"))?;
        if n == 0 {
            return Err("host closed the relay connection (not accepted)".into());
        }
        dec.push(&b[..n]);
        if let Ok(Some(Frame::Ack)) = dec.next_frame() {
            break;
        }
    }
    serve(&mut host, ready, handoff)
}

/// The hello; `drain`: init passed a control socket, so it drains the relay
/// at the workload's end and the stream ends with a final heartbeat.
fn hello_frame(drain: bool) -> Vec<u8> {
    let hello = wire::Hello::sensor(ARCH.1, std::process::id(), ABI_VERSION).with_drain(drain);
    wire::encode(
        Kind::Hello,
        &serde_json::to_vec(&hello).expect("hello serializes"),
    )
}

fn ready_is_socket(ready: Option<RawFd>) -> bool {
    // SAFETY: borrowed only for the fstat; init passed us this fd.
    ready.is_some_and(|fd| is_socket(unsafe { BorrowedFd::borrow_raw(fd) }))
}

/// Highest fd number the control socket is moved to (below
/// `RLIMIT_NOFILE`, capped so the fd table stays small).
const CTL_FD_CEILING: libc::rlim_t = 4096;

/// Move `fd` to the highest number this process may use and return it (the
/// same fd if that fails).
///
/// An exiting task closes its fds in ascending order and releases the files
/// last-closed first, so the highest fd is released first: the control
/// socket's end then reaches init at once on every death of the relay, an
/// uncatchable SIGKILL (`cgroup.kill`, the OOM killer) included, before the
/// ~120 eBPF link releases that take seconds (each trampoline detach waits
/// for an RCU grace period). Every fd the relay opens later is a lower one
/// (the kernel hands out the lowest free number).
///
/// This is kernel behaviour, not an ABI: `close_files` walks the fd table
/// upwards, `fput` queues each release with `task_work_add`, and
/// `task_work_run` runs that list newest first (checked in the 6.12 and
/// 7.3 sources; live on 6.12 with test hook `vanish`). Should it change,
/// the host's 6 s heartbeat gap is the backstop.
fn move_high(fd: RawFd) -> RawFd {
    let mut lim: libc::rlimit = unsafe { std::mem::zeroed() };
    // SAFETY: a valid out-pointer.
    if unsafe { libc::getrlimit(libc::RLIMIT_NOFILE, &mut lim) } != 0 || lim.rlim_cur < 2 {
        return fd;
    }
    let top = (lim.rlim_cur.min(CTL_FD_CEILING) - 1) as libc::c_int;
    if fd >= top {
        return fd;
    }
    // SAFETY: duplicates an fd init passed us; the original is closed only
    // when the duplicate exists.
    let high = unsafe { libc::fcntl(fd, libc::F_DUPFD_CLOEXEC, top) };
    if high < 0 {
        return fd;
    }
    unsafe { libc::close(fd) };
    high
}

fn disk_mode() -> bool {
    std::env::current_exe()
        .map(|p| p == std::path::Path::new(DISK_MODE_AGENT))
        .unwrap_or(false)
}

/// Write init's ready byte. An error (`EPIPE`: init stopped waiting and
/// closed its end) means the workload may already run.
///
/// A unix socket (init's control socket, fork init since `feat/init-wait-relay`)
/// stays open and is returned: init sends [`END_BYTE`] on it when the
/// workload ended, and the relay answers [`DRAINED_BYTE`] once its ring is
/// drained ([`drain_on_end`]). Anything else (a pipe, a file) is closed.
fn signal_ready(ready: Option<RawFd>) -> io::Result<Option<OwnedFd>> {
    let Some(fd) = ready else {
        return Ok(None);
    };
    // SAFETY: init passed us this fd; we own it from here on.
    let fd = unsafe { OwnedFd::from_raw_fd(fd) };
    write_byte(fd.as_fd(), b'1')?;
    Ok(is_socket(fd.as_fd()).then_some(fd))
}

fn is_socket(fd: BorrowedFd<'_>) -> bool {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    // SAFETY: valid fd and a writable stat buffer.
    unsafe {
        libc::fstat(fd.as_raw_fd(), &mut st) == 0 && st.st_mode & libc::S_IFMT == libc::S_IFSOCK
    }
}

/// Init's request on the control socket: the workload ended, drain. A
/// nonce byte follows; the answer repeats it, so no earlier answer can pass
/// for this one.
const END_BYTE: u8 = b'E';
/// The relay's answer: every record in the ring, a final heartbeat, and the
/// host's Ack of it.
const DRAINED_BYTE: u8 = b'D';

/// The relay's request to init: end the workload (a graceful host stop).
const STOP_BYTE: u8 = b'S';
/// The relay's liveness tick to init, every [`TICK`].
const TICK_BYTE: u8 = b'T';
/// How often the relay ticks; init stops the VM after about 2.5 s without
/// a byte (25 checks; the relay frozen, starved or stuck).
const TICK: Duration = Duration::from_millis(100);

/// How long the relay waits for the host's Ack of its final heartbeat.
const FINAL_ACK_WAIT: Duration = Duration::from_secs(2);

/// The relay's stream to the host.
trait HostLink: Write {
    /// Wait at most `timeout` for the host's Ack (of the final heartbeat).
    /// `Ok(false)`: none came in time (an older host).
    /// Frames read meanwhile that are not the Ack go to `backlog` (the
    /// forward loop handles them), decoded with the stream's `dec`.
    fn wait_ack(
        &mut self,
        timeout: Duration,
        dec: &mut wire::Decoder,
        backlog: &mut Vec<Frame>,
    ) -> Result<bool, String>;

    /// The fd to poll for host frames (`Drain`, `Stop`); none for a file.
    fn host_fd(&self) -> Option<RawFd> {
        None
    }

    /// The host frames that arrived, without blocking.
    fn host_frames(&mut self, _dec: &mut wire::Decoder) -> Result<Vec<Frame>, String> {
        Ok(Vec::new())
    }
}

impl HostLink for VsockStream {
    fn host_fd(&self) -> Option<RawFd> {
        Some(self.as_raw_fd())
    }

    fn host_frames(&mut self, dec: &mut wire::Decoder) -> Result<Vec<Frame>, String> {
        let mut b = [0u8; 256];
        loop {
            // SAFETY: reads into a valid buffer.
            let n = unsafe {
                libc::recv(
                    self.as_raw_fd(),
                    b.as_mut_ptr().cast(),
                    b.len(),
                    libc::MSG_DONTWAIT,
                )
            };
            match n {
                0 => return Err("the host closed the relay's stream".into()),
                n if n < 0 => match io::Error::last_os_error().kind() {
                    io::ErrorKind::Interrupted => continue,
                    io::ErrorKind::WouldBlock => break,
                    e => return Err(format!("host read: {e}")),
                },
                n => dec.push(&b[..n as usize]),
            }
        }
        let mut frames = Vec::new();
        while let Some(f) = dec.next_frame().map_err(|e| format!("host frame: {e:?}"))? {
            frames.push(f);
        }
        Ok(frames)
    }

    fn wait_ack(
        &mut self,
        timeout: Duration,
        dec: &mut wire::Decoder,
        backlog: &mut Vec<Frame>,
    ) -> Result<bool, String> {
        self.set_read_timeout(timeout.as_secs().max(1))?;
        let mut b = [0u8; 256];
        let start = Instant::now();
        while start.elapsed() < timeout {
            match self.read(&mut b) {
                Ok(0) => return Err("host closed the stream before the final Ack".into()),
                Ok(n) => {
                    dec.push(&b[..n]);
                    let mut acked = false;
                    while let Some(f) =
                        dec.next_frame().map_err(|e| format!("host frame: {e:?}"))?
                    {
                        match f {
                            Frame::Ack if !acked => acked = true,
                            other => backlog.push(other),
                        }
                    }
                    if acked {
                        return Ok(true);
                    }
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(false)
                }
                Err(e) => return Err(format!("waiting for the final Ack: {e}")),
            }
        }
        Ok(false)
    }
}

/// `--to-file`: nobody answers.
impl HostLink for std::fs::File {
    fn wait_ack(
        &mut self,
        _timeout: Duration,
        _dec: &mut wire::Decoder,
        _backlog: &mut Vec<Frame>,
    ) -> Result<bool, String> {
        Ok(true)
    }
}

/// How often the relay checks that it is still in its own cgroups.
const CGROUP_CHECK: Duration = Duration::from_millis(10);

/// Close the ready pipe without the byte.
fn withhold_ready(ready: Option<RawFd>) {
    if let Some(fd) = ready {
        // SAFETY: as in `signal_ready`.
        drop(unsafe { OwnedFd::from_raw_fd(fd) });
    }
}

/// An Error frame with at most `MAX_ERROR` bytes of `msg` (its end, cut at
/// a character boundary).
fn error_frame(msg: &str) -> Vec<u8> {
    let mut start = msg.len().saturating_sub(MAX_ERROR);
    while !msg.is_char_boundary(start) {
        start += 1;
    }
    wire::encode(Kind::Error, &msg.as_bytes()[start..])
}

/// Send an Error frame; the error returned names `msg` (and the write
/// failure, if the frame could not be sent).
fn fail(out: &mut impl Write, msg: String) -> String {
    match out.write_all(&error_frame(&msg)).and_then(|()| out.flush()) {
        Ok(()) => msg,
        Err(w) => format!("{msg} (Error frame not sent: {w})"),
    }
}

/// Start the sensor, then forward its records to `out` until `out` fails.
fn serve(
    out: &mut impl HostLink,
    ready: Option<RawFd>,
    handoff: Result<Option<Handoff>, String>,
) -> Result<(), String> {
    // Ticks only for an init that watches them (a control socket).
    let ticks = ready_is_socket(ready);
    serve_with(out, ready, || start(handoff, ticks), forward)
}

/// The ordering rule (R6): `start` runs to completion before the ready
/// byte; a failed start sends an Error frame and no ready byte; a ready
/// byte nobody waits for any more is an Error too (the workload may have
/// started unrecorded).
fn serve_with<W: HostLink, S>(
    out: &mut W,
    ready: Option<RawFd>,
    start: impl FnOnce() -> Result<S, String>,
    run: impl FnOnce(&mut W, S, Option<BorrowedFd<'static>>) -> Result<(), String>,
) -> Result<(), String> {
    let started = match start() {
        Ok(s) => s,
        Err(e) => {
            withhold_ready(ready);
            return Err(fail(out, format!("sensor start: {e}")));
        }
    };
    let ctl = match signal_ready(ready) {
        Ok(ctl) => ctl,
        Err(e) => return Err(fail(out, format!("late start: init stopped waiting ({e})"))),
    };
    // Kept open until the process ends (never closed, so CTL_FD never
    // names a reused fd number); `end_ctl` only shuts it down.
    let ctl = ctl.map(|c| {
        let fd = c.into_raw_fd();
        CTL_FD.store(fd, std::sync::atomic::Ordering::SeqCst);
        // SAFETY: `fd` is open for the rest of the process's life.
        unsafe { BorrowedFd::borrow_raw(fd) }
    });
    let r = run(out, started, ctl);
    end_ctl();
    r
}

/// What `start` hands to `forward`.
struct Started {
    sensor: Sensor,
    events: RingBuf<MapData>,
    handoff: Option<Handoff>,
    /// The relay's own cgroup directory (none without cgroup v2).
    cgroup_dir: Option<std::fs::File>,
}

/// Everything before the ready byte. `ticks`: init watches the relay's
/// ticks (it passed a control socket).
fn start(handoff: Result<Option<Handoff>, String>, ticks: bool) -> Result<Started, String> {
    // Never the OOM killer's choice.
    std::fs::write("/proc/self/oom_score_adj", "-1000")
        .map_err(|e| format!("oom_score_adj: {e}"))?;
    // Its own cgroup, out of the root cgroup that entrypoints empty.
    let cgroup_dir = own_cgroup(CGROUP_ROOT)?;
    // In that cgroup, and before init enables the cpu controller (after
    // the ready byte): the realtime tick thread.
    if ticks {
        start_ticks(tick_fifo)?;
    }
    if TEST_FAILURE == Some("nocpu") {
        test_take_cpu()?;
    }
    let handoff = handoff?;
    let mut sensor = Sensor::load(exec_agent::ksensor_object::object())?;
    let events = RingBuf::try_from(sensor.ebpf.take_map("EVENTS").ok_or("no EVENTS")?)
        .map_err(e("EVENTS"))?;
    let root = open_dir_path(libc::AT_FDCWD, "/")?;
    sensor.watch(&resolve_watched(root.as_fd()))?;
    sensor.tag_startup_mounts()?;
    Ok(Started {
        sensor,
        events,
        handoff,
        cgroup_dir,
    })
}

/// The loaded and attached sensor.
struct Sensor {
    ebpf: Ebpf,
    /// Attached links (dropping one detaches its program).
    links: Vec<FdLink>,
    /// Programs attached.
    programs: u32,
    /// `WATCHED` keys the relay put in.
    watched: Vec<[u64; 2]>,
    ringbuf_bytes: u32,
}

fn e<E: std::fmt::Debug>(what: &str) -> impl FnOnce(E) -> String + '_ {
    move |err| format!("{what}: {err:?}")
}

impl Sensor {
    fn load(object: &[u8]) -> Result<Self, String> {
        if object.is_empty() {
            return Err("no sensor object in this build".into());
        }
        let raw = std::fs::read("/sys/kernel/btf/vmlinux")
            .map_err(|e| format!("/sys/kernel/btf/vmlinux: {e}"))?;
        let koff = resolve_koff(&raw)?;
        let kbtf = Btf::parse(&raw, Endianness::default()).map_err(e("kernel BTF"))?;
        let mut ebpf = EbpfLoader::new()
            .btf(Some(&kbtf))
            .override_global("KOFF", &Koff(koff), true)
            .load(object)
            .map_err(e("load object"))?;
        check_program_set(ebpf.programs().map(|(n, _)| n))?;

        // Before anything is attached: the relay's tgid (or `lsm/bpf`
        // refuses its own later calls) and the ids of the sensor's maps.
        Array::<_, u32>::try_from(ebpf.map_mut("RELAY_TGID").ok_or("no RELAY_TGID")?)
            .map_err(e("RELAY_TGID"))?
            .set(0, std::process::id(), 0)
            .map_err(e("RELAY_TGID"))?;
        let mut ids = Vec::new();
        for (name, m) in ebpf.maps() {
            ids.push((
                map_id(m).map_err(|err| format!("map {name}: {err}"))?,
                decide_kind::MAP,
            ));
        }
        let ringbuf_bytes = match ebpf.map("EVENTS") {
            Some(Map::RingBuf(d)) => d.info().map_err(e("EVENTS"))?.max_entries(),
            _ => return Err("no EVENTS ring buffer".into()),
        };
        let mut s = Self {
            ebpf,
            links: Vec::new(),
            programs: 0,
            watched: Vec::new(),
            ringbuf_bytes,
        };
        for (id, k) in ids {
            s.note_id(id, k)?;
        }

        // `sys_exit_*` first, so no hook starts a record whose exit is not
        // watched yet; then the hooks.
        let (arch, _) = ARCH;
        for (o, name) in plan::SYS_EXIT_NAMES {
            if sysno::nr_of(arch, *o).is_none() {
                // The arch has no such syscall: nothing can call it.
                continue;
            }
            let f = plan::syscall_fn(*o).ok_or_else(|| format!("{name}: no kernel function"))?;
            let target = format!("{}{f}", arch.wrapper_prefix());
            s.attach(name, At::FExit(&target), &kbtf)?;
        }
        for (name, at) in plan::HOOKS {
            s.attach(name, At::from(*at), &kbtf)?;
        }
        Ok(s)
    }

    fn note_id(&mut self, id: u32, kind: u8) -> Result<(), String> {
        let mut m = HashMap::<_, u32, u8>::try_from(
            self.ebpf.map_mut("SENSOR_IDS").ok_or("no SENSOR_IDS")?,
        )
        .map_err(e("SENSOR_IDS"))?;
        let old = match m.get(&id, 0) {
            Ok(k) => k,
            Err(aya::maps::MapError::KeyNotFound) => 0,
            Err(err) => return Err(format!("SENSOR_IDS get: {err:?}")),
        };
        m.insert(id, old | kind, 0).map_err(e("SENSOR_IDS insert"))
    }

    /// Load program `name` for `at` and note its id, then attach it and
    /// note the link's id.
    fn attach(&mut self, name: &str, at: At<'_>, btf: &Btf) -> Result<(), String> {
        let what = |step: &str| format!("{name} ({at:?}) {step}");
        let p = self
            .ebpf
            .program_mut(name)
            .ok_or_else(|| format!("{name}: not in the object"))?;
        match (p, at) {
            (Program::Lsm(l), At::Lsm(h)) => l.load(h, btf),
            (Program::BtfTracePoint(t), At::TpBtf(h)) => t.load(h, btf),
            (Program::FEntry(f), At::FEntry(h)) => f.load(h, btf),
            (Program::FExit(f), At::FExit(h)) => f.load(h, btf),
            _ => return Err(what("has another program type")),
        }
        .map_err(e(&what("load")))?;
        let prog_id = self
            .ebpf
            .program(name)
            .ok_or_else(|| what("vanished"))?
            .info()
            .map_err(e(&what("info")))?
            .id();
        self.note_id(prog_id, decide_kind::PROG)?;
        let p = self
            .ebpf
            .program_mut(name)
            .ok_or_else(|| what("vanished"))?;
        let link: FdLink = match p {
            Program::Lsm(l) => {
                let id = l.attach().map_err(e(&what("attach")))?;
                l.take_link(id).map_err(e(&what("link")))?.into()
            }
            Program::BtfTracePoint(t) => {
                let id = t.attach().map_err(e(&what("attach")))?;
                t.take_link(id).map_err(e(&what("link")))?.into()
            }
            Program::FEntry(f) => {
                let id = f.attach().map_err(e(&what("attach")))?;
                f.take_link(id).map_err(e(&what("link")))?.into()
            }
            Program::FExit(f) => {
                let id = f.attach().map_err(e(&what("attach")))?;
                f.take_link(id).map_err(e(&what("link")))?.into()
            }
            _ => return Err(what("has another program type")),
        };
        let link_id = link.info().map_err(e(&what("link info")))?.id();
        self.links.push(link);
        self.programs += 1;
        self.note_id(link_id, decide_kind::LINK)
    }

    /// Replace the watched directories (`WATCHED`) with `dirs`.
    fn watch(&mut self, dirs: &[(u8, [u64; 2])]) -> Result<(), String> {
        let mut m =
            HashMap::<_, [u64; 2], u8>::try_from(self.ebpf.map_mut("WATCHED").ok_or("no WATCHED")?)
                .map_err(e("WATCHED"))?;
        for k in self.watched.drain(..) {
            m.remove(&k).map_err(e("WATCHED remove"))?;
        }
        for (idx, key) in dirs {
            m.insert(key, idx, 0).map_err(e("WATCHED insert"))?;
            self.watched.push(*key);
        }
        if dirs.is_empty() {
            return Err("none of the watched directories exists".into());
        }
        Ok(())
    }

    fn tag_request(&mut self, v: u32) -> Result<(), String> {
        Array::<_, u32>::try_from(self.ebpf.map_mut("TAG_REQ").ok_or("no TAG_REQ")?)
            .map_err(e("TAG_REQ"))?
            .set(0, v, 0)
            .map_err(e("TAG_REQ"))
    }

    /// Tag every mount whose mount point is a watched directory or below
    /// one (design §4.2): `TAG_REQ = index + 1`, `statfs(2)` of the mount
    /// point (`lsm/sb_statfs` tags that mount's root with the superblock or
    /// inode address only the kernel knows), `TAG_REQ = 0`. The kernel
    /// emits the overflow record itself if a table is full.
    fn tag_startup_mounts(&mut self) -> Result<usize, String> {
        let info = std::fs::read_to_string("/proc/self/mountinfo")
            .map_err(|e| format!("mountinfo: {e}"))?;
        let mut n = 0;
        for mp in mount_points(&info) {
            let Some(idx) = watched_index_of(&mp) else {
                continue;
            };
            self.tag_request(idx as u32 + 1)?;
            let r = statfs(&mp);
            self.tag_request(0)?;
            r.map_err(|e| format!("start-up tag of {mp}: {e}"))?;
            n += 1;
        }
        Ok(n)
    }

    /// Records lost, summed over CPUs.
    fn lost(&self) -> Result<Vec<u64>, String> {
        let m = PerCpuArray::<_, u64>::try_from(self.ebpf.map("LOST").ok_or("no LOST")?)
            .map_err(e("LOST"))?;
        Ok(m.get(&0, 0).map_err(e("LOST"))?.iter().copied().collect())
    }

    /// Disk mode: the image's root from boot. Watch its directories, enter
    /// it, tag the mounts inside watched directories there.
    fn take_root(&mut self, root: BorrowedFd<'_>) -> Result<(), String> {
        self.watch(&resolve_watched(root))?;
        if unsafe { libc::fchdir(root.as_raw_fd()) } != 0 {
            return Err(format!("fchdir new root: {}", io::Error::last_os_error()));
        }
        let dot = CString::new(".").expect("no NUL");
        if unsafe { libc::chroot(dot.as_ptr()) } != 0 {
            return Err(format!("chroot new root: {}", io::Error::last_os_error()));
        }
        std::env::set_current_dir("/").map_err(|e| format!("chdir / in new root: {e}"))?;
        self.tag_startup_mounts().map(|_| ())
    }
}

/// Where a program attaches (the plan's [`plan::Attach`], with a computed
/// target for the syscall exits).
#[derive(Debug, Clone, Copy)]
enum At<'a> {
    Lsm(&'a str),
    TpBtf(&'a str),
    FEntry(&'a str),
    FExit(&'a str),
}

impl From<plan::Attach> for At<'static> {
    fn from(a: plan::Attach) -> Self {
        match a {
            plan::Attach::Lsm(h) => Self::Lsm(h),
            plan::Attach::TpBtf(h) => Self::TpBtf(h),
            plan::Attach::FEntry(h) => Self::FEntry(h),
            plan::Attach::FExit(h) => Self::FExit(h),
        }
    }
}

/// The `SENSOR_IDS` kind bits.
mod decide_kind {
    pub use ksensor_common::bpf::sensor_id::{LINK, MAP, PROG};
}

fn map_id(m: &Map) -> Result<u32, String> {
    let d: &MapData = match m {
        Map::Array(d)
        | Map::HashMap(d)
        | Map::LruHashMap(d)
        | Map::PerCpuArray(d)
        | Map::PerCpuHashMap(d)
        | Map::RingBuf(d) => d,
        other => return Err(format!("unexpected map type {other:?}")),
    };
    Ok(d.info().map_err(e("map info"))?.id())
}

/// Resolve `KOFF` from raw kernel BTF; refuse on any unresolved entry, on
/// a field whose size differs from what the programs read, and when
/// neither anonymous-namespace marker resolves.
fn resolve_koff(raw: &[u8]) -> Result<kern::KernelOffsets, String> {
    let n = btf::type_count(raw).map_err(e("kernel BTF"))?;
    let mut scratch = vec![0u32; n + 1];
    let mut failed = [None; kern::COUNT];
    let koff = btf::resolve_all(raw, &mut scratch, &mut failed).map_err(e("kernel BTF"))?;
    let missing: Vec<String> = (0..kern::COUNT)
        .filter_map(|i| failed[i].map(|f| format!("{:?} ({f:?})", kern::SPECS[i])))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "{} kernel layout entries unresolved: {}",
            missing.len(),
            missing.join(", ")
        ));
    }
    if koff.v[kern::MNT_NS_SEQ] == u32::MAX && koff.v[kern::MNT_NS_IS_ANON] == u32::MAX {
        return Err("neither mnt_namespace.seq nor mnt_namespace.is_anon exists".into());
    }
    let mut sizes = [0u32; kern::COUNT];
    btf::field_sizes(raw, &mut scratch, &mut sizes).map_err(e("kernel BTF"))?;
    let wrong: Vec<String> = kern::size_mismatches(&sizes)
        .map(|(i, want, got)| format!("{:?} is {got} bytes, read as {want}", kern::SPECS[i]))
        .collect();
    if !wrong.is_empty() {
        return Err(format!("kernel field sizes differ: {}", wrong.join(", ")));
    }
    Ok(koff)
}

/// The object must hold exactly the programs of the plan.
fn check_program_set<'a>(names: impl Iterator<Item = &'a str>) -> Result<(), String> {
    let mut have: Vec<&str> = names.collect();
    have.sort_unstable();
    let mut want: Vec<&str> = plan::SYS_EXIT_NAMES
        .iter()
        .map(|(_, n)| *n)
        .chain(plan::HOOKS.iter().map(|(n, _)| *n))
        .collect();
    want.sort_unstable();
    if have != want {
        let extra: Vec<_> = have.iter().filter(|n| !want.contains(n)).collect();
        let absent: Vec<_> = want.iter().filter(|n| !have.contains(n)).collect();
        return Err(format!(
            "the object's programs differ from the plan: unknown {extra:?}, absent {absent:?}"
        ));
    }
    Ok(())
}

/// Open `path` as an `O_PATH` directory: relative to `dir`, never leaving
/// it (absolute symlinks and `..` resolve inside `dir`), or as the process
/// sees it when `dir` is `AT_FDCWD`.
fn open_dir_path(dir: RawFd, path: &str) -> Result<OwnedFd, String> {
    #[repr(C)]
    struct OpenHow {
        flags: u64,
        mode: u64,
        resolve: u64,
    }
    const RESOLVE_IN_ROOT: u64 = 0x10;
    let rel = if dir == libc::AT_FDCWD {
        path
    } else {
        path.trim_start_matches('/')
    };
    let c = CString::new(if rel.is_empty() { "." } else { rel }).map_err(|e| e.to_string())?;
    let how = OpenHow {
        flags: (libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC) as u64,
        mode: 0,
        resolve: if dir == libc::AT_FDCWD {
            0
        } else {
            RESOLVE_IN_ROOT
        },
    };
    let fd = unsafe {
        libc::syscall(
            libc::SYS_openat2,
            dir,
            c.as_ptr(),
            &how as *const OpenHow,
            std::mem::size_of::<OpenHow>(),
        )
    };
    if fd < 0 {
        return Err(format!("{path}: {}", io::Error::last_os_error()));
    }
    // SAFETY: a new fd we own.
    Ok(unsafe { OwnedFd::from_raw_fd(fd as RawFd) })
}

/// The `WATCHED` entries of the watched directories as they exist under
/// `root` (index into [`WATCHED_DIRS`], key); missing directories are
/// skipped.
pub fn resolve_watched(root: BorrowedFd<'_>) -> Vec<(u8, [u64; 2])> {
    let mut out = Vec::new();
    for (i, d) in WATCHED_DIRS.iter().enumerate() {
        let Ok(fd) = open_dir_path(root.as_raw_fd(), d) else {
            continue;
        };
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        if unsafe { libc::fstat(fd.as_raw_fd(), &mut st) } != 0 {
            continue;
        }
        let key = decide::watch_key(decide::kernel_dev(st.st_dev), st.st_ino);
        out.push((i as u8, key));
    }
    out
}

/// Mount points in `/proc/self/mountinfo` text (field 5, octal escapes
/// such as `\040` decoded).
fn mount_points(info: &str) -> impl Iterator<Item = String> + '_ {
    info.lines()
        .filter_map(|l| l.split(' ').nth(4))
        .map(unescape_octal)
}

fn unescape_octal(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\'
            && i + 3 < b.len()
            && b[i + 1..i + 4].iter().all(|c| (b'0'..=b'7').contains(c))
        {
            out.push((b[i + 1] - b'0') << 6 | (b[i + 2] - b'0') << 3 | (b[i + 3] - b'0'));
            i += 4;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// The watched directory a mount point is, or is under.
fn watched_index_of(mount_point: &str) -> Option<usize> {
    WATCHED_DIRS.iter().position(|d| {
        mount_point == *d
            || mount_point
                .strip_prefix(d)
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn statfs(path: &str) -> io::Result<()> {
    let c = CString::new(path).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut st: libc::statfs = unsafe { std::mem::zeroed() };
    if unsafe { libc::statfs(c.as_ptr(), &mut st) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// The heartbeat status: `lost` summed over CPUs.
fn sensor_status(lost_per_cpu: &[u64], ringbuf_bytes: u32, programs: u32) -> SensorStatus {
    SensorStatus {
        lost: lost_per_cpu.iter().fold(0u64, |a, b| a.saturating_add(*b)),
        ringbuf_bytes,
        programs,
        last: false,
    }
}

/// One ring-buffer record as a Record frame (record type = its `kind`).
fn push_record(item: &[u8], frame: &mut u64, out: &mut Vec<u8>) {
    *frame += 1;
    let kind = match item {
        [a, b, ..] => u16::from_le_bytes([*a, *b]),
        // Not a record; sent as type 0 so the host counts it malformed.
        _ => 0,
    };
    out.extend(wire::sensor_record(*frame, kind, item));
}

/// Flush `buf` to the host when it is this large.
const FLUSH_AT: usize = 256 * 1024;

/// Whether boot's connection is overdue (R17): `waited` since the ready
/// byte without it.
fn connect_overdue(waited: Duration) -> bool {
    waited >= CONNECT_WINDOW
}

/// Where the disk-mode root handoff stands.
enum RootHandoff {
    /// Not disk mode, or done.
    None,
    /// Waiting for boot's connection (deadline: [`CONNECT_WINDOW`]).
    Listening(Handoff),
    /// Boot connected and was verified; waiting for the root (no deadline:
    /// boot sends it after its setup and fails closed itself).
    Verified(OwnedFd),
}

fn forward(
    out: &mut impl HostLink,
    started: Started,
    ctl: Option<BorrowedFd<'static>>,
) -> Result<(), String> {
    let Started {
        mut sensor,
        events: mut rb,
        handoff,
        cgroup_dir,
    } = started;
    let mut weight_checked = Instant::now() - Duration::from_secs(1);
    let mut handoff = match handoff {
        Some(h) => RootHandoff::Listening(h),
        None => RootHandoff::None,
    };
    let mut ctl = ctl;
    let mut host_dec = wire::Decoder::new();
    // Host frames read while waiting for an Ack (handled next round).
    let mut host_backlog: Vec<Frame> = Vec::new();
    let cgroups = Cgroups::open("/proc/self/cgroup");
    // Init stays in the root cgroup; the sensor refuses to move it (design
    // §4.4). Leaving it anyway ends the relay (defence in depth).
    let init_cgroups = Cgroups::open("/proc/1/cgroup");
    let mut cgroup_checked = Instant::now();
    let ready_at = Instant::now();
    let mut frame: u64 = 0;
    let mut buf: Vec<u8> = Vec::new();
    let beat = Duration::from_secs(wire::HEARTBEAT_SECS);
    let mut last_beat = Instant::now() - beat;
    loop {
        let test_due = TEST_FAILURE.is_some() && ready_at.elapsed() >= TEST_AFTER;
        match TEST_FAILURE {
            Some("error") if test_due => {
                return Err(fail_after_drain(
                    out,
                    &mut rb,
                    &mut frame,
                    &mut buf,
                    "late start: test hook (relay-failure-e2e)".into(),
                ));
            }
            Some("exit") if test_due => {
                end_ctl();
                std::process::exit(3)
            }
            // Stops the whole relay (its tick thread too) without ending it.
            Some("freeze") if test_due => unsafe {
                libc::raise(libc::SIGSTOP);
            },
            // Ends like an uncatchable SIGKILL: no handler, no `end_ctl`.
            Some("vanish") if test_due => unsafe {
                libc::syscall(libc::SYS_exit_group, 3);
            },
            Some("hang") if test_due => loop {
                std::thread::sleep(Duration::from_secs(3600));
            },
            _ => {}
        }
        while rb.next_into(&mut frame, &mut buf) {
            if buf.len() >= FLUSH_AT {
                break;
            }
        }
        if last_beat.elapsed() >= beat && !(test_due && TEST_FAILURE == Some("noheartbeat")) {
            last_beat = Instant::now();
            let lost = match sensor.lost() {
                Ok(l) => l,
                Err(e) => {
                    return Err(fail_after_drain(
                        out,
                        &mut rb,
                        &mut frame,
                        &mut buf,
                        format!("lost counter: {e}"),
                    ))
                }
            };
            let status = sensor_status(&lost, sensor.ringbuf_bytes, sensor.programs);
            frame += 1;
            buf.extend(wire::sensor_heartbeat(frame, &status));
        }
        if cgroup_checked.elapsed() >= CGROUP_CHECK {
            cgroup_checked = Instant::now();
            if let Some(now) = cgroups.as_ref().and_then(Cgroups::moved) {
                // Guest root moved the relay out of its own cgroup (recorded
                // by the sensor as cgroup_move): end, init stops the VM.
                return Err(fail_after_drain(
                    out,
                    &mut rb,
                    &mut frame,
                    &mut buf,
                    format!("tamper: the relay was moved out of its own cgroup ({now})"),
                ));
            }
            if let Some(now) = init_cgroups.as_ref().and_then(Cgroups::moved) {
                return Err(fail_after_drain(
                    out,
                    &mut rb,
                    &mut frame,
                    &mut buf,
                    format!("tamper: init was moved out of its cgroup ({now})"),
                ));
            }
        }
        if weight_checked.elapsed() >= Duration::from_secs(1) {
            weight_checked = Instant::now();
            if let Some(d) = &cgroup_dir {
                hold_cpu_weight(d);
            }
        }
        send_buf(out, &mut buf)?;
        if matches!(handoff, RootHandoff::Listening(_)) && connect_overdue(ready_at.elapsed()) {
            return Err(fail_after_drain(
                out,
                &mut rb,
                &mut frame,
                &mut buf,
                format!(
                    "disk-mode root: boot did not connect within {} s",
                    CONNECT_WINDOW.as_secs()
                ),
            ));
        }

        let wait = poll_wait(beat, last_beat.elapsed());
        let mut fds = vec![libc::pollfd {
            fd: rb.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        let handoff_fd = match &handoff {
            RootHandoff::Listening(h) => Some(h.listener.as_raw_fd()),
            RootHandoff::Verified(c) => Some(c.as_raw_fd()),
            RootHandoff::None => None,
        };
        let handoff_at = handoff_fd.map(|fd| {
            fds.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            fds.len() - 1
        });
        let ctl_at = ctl.as_ref().map(|c| {
            fds.push(libc::pollfd {
                fd: c.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            });
            fds.len() - 1
        });
        let host_at = out.host_fd().map(|fd| {
            fds.push(libc::pollfd {
                fd,
                events: libc::POLLIN,
                revents: 0,
            });
            fds.len() - 1
        });
        let r = unsafe {
            libc::poll(
                fds.as_mut_ptr(),
                fds.len() as libc::nfds_t,
                wait.as_millis() as i32,
            )
        };
        if r < 0 {
            let err = io::Error::last_os_error();
            if err.kind() != io::ErrorKind::Interrupted {
                return Err(fail_after_drain(
                    out,
                    &mut rb,
                    &mut frame,
                    &mut buf,
                    format!("poll: {err}"),
                ));
            }
            continue;
        }
        // Init's control socket: the workload ended (or init closed it).
        if let Some(c) = ctl.filter(|_| ctl_at.is_some_and(|i| fds[i].revents != 0)) {
            match ctl_request(c) {
                // Test hook: never answer init's drain (init stops the VM).
                Ctl::End(_) if TEST_FAILURE == Some("nodrain") => {}
                Ctl::End(nonce) => {
                    drain_on_end(
                        out,
                        &mut rb,
                        &mut frame,
                        &mut buf,
                        (c, nonce),
                        (&mut host_dec, &mut host_backlog),
                        || {
                            Ok(sensor_status(
                                &sensor.lost()?,
                                sensor.ringbuf_bytes,
                                sensor.programs,
                            ))
                        },
                    )
                    .map_err(|e| fail(out, format!("end-of-workload drain: {e}")))?;
                    last_beat = Instant::now();
                }
                Ctl::Ignore => {}
                // Not polled any more; it stays open: init reads its
                // shutdown (`end_ctl`) as the relay ending.
                Ctl::Closed => ctl = None,
            }
        }
        // The host: `Drain` before it kills the VM, `Stop` for a graceful
        // stop (init ends the workload and drains the relay itself).
        let mut frames = std::mem::take(&mut host_backlog);
        if host_at.is_some_and(|i| fds[i].revents != 0) {
            frames.extend(out.host_frames(&mut host_dec)?);
        }
        {
            for f in frames {
                match f {
                    Frame::Drain => {
                        let lost = sensor
                            .lost()
                            .map_err(|e| fail(out, format!("lost counter: {e}")))?;
                        drain_for_host(out, &mut rb, &mut frame, &mut buf, || {
                            sensor_status(&lost, sensor.ringbuf_bytes, sensor.programs)
                        })?;
                        last_beat = Instant::now();
                    }
                    Frame::Stop => {
                        if let Some(c) = ctl {
                            let _ = write_bytes(c, &[STOP_BYTE]);
                        }
                    }
                    // The Ack of a final heartbeat, or anything else.
                    _ => {}
                }
            }
        }
        if handoff_at.is_none_or(|i| fds[i].revents == 0) {
            continue;
        }
        // The first connection decides (R16): a peer that is not boot, a
        // connection closed before the root, or a failed handoff ends the
        // relay; the listener closes at the first connection.
        let step = match std::mem::replace(&mut handoff, RootHandoff::None) {
            RootHandoff::Listening(h) => h.accept().map(|conn| {
                handoff = RootHandoff::Verified(conn);
            }),
            RootHandoff::Verified(conn) => recv_root(conn.as_fd())
                .map_err(|e| format!("receive root: {e}"))
                .and_then(|root| sensor.take_root(root.as_fd()))
                .and_then(|()| write_byte(conn.as_fd(), ACK_BYTE).map_err(|e| format!("ack: {e}"))),
            RootHandoff::None => Ok(()),
        };
        if let Err(err) = step {
            return Err(fail_after_drain(
                out,
                &mut rb,
                &mut frame,
                &mut buf,
                format!("disk-mode root: {err}"),
            ));
        }
    }
}

/// Where records wait to be sent: the sensor's ring buffer (a queue in
/// tests).
trait Ring {
    /// Move the next record, if any, into `buf` as a Record frame.
    fn next_into(&mut self, frame: &mut u64, buf: &mut Vec<u8>) -> bool;
}

impl Ring for RingBuf<MapData> {
    fn next_into(&mut self, frame: &mut u64, buf: &mut Vec<u8>) -> bool {
        match self.next() {
            Some(item) => {
                push_record(&item, frame, buf);
                true
            }
            None => false,
        }
    }
}

/// Send `buf` to the host and empty it. An error means the host is gone:
/// relay death is terminal.
fn send_buf(out: &mut impl Write, buf: &mut Vec<u8>) -> Result<(), String> {
    if !buf.is_empty() {
        out.write_all(buf).map_err(|e| format!("host write: {e}"))?;
        out.flush().map_err(|e| format!("host write: {e}"))?;
        buf.clear();
    }
    Ok(())
}

/// Send every record still in `ring` (and what `buf` holds), in chunks of
/// at most about [`FLUSH_AT`].
fn drain_all(
    out: &mut impl Write,
    ring: &mut impl Ring,
    frame: &mut u64,
    buf: &mut Vec<u8>,
) -> Result<(), String> {
    while ring.next_into(frame, buf) {
        if buf.len() >= FLUSH_AT {
            send_buf(out, buf)?;
        }
    }
    send_buf(out, buf)
}

/// A relay failure (I3): first the records still waiting in the ring (with
/// batched wake-ups up to 20 ms or 1 MiB of them), then the Error frame,
/// which is attempted even when the drain could not be sent (fail closed).
fn fail_after_drain(
    out: &mut impl Write,
    ring: &mut impl Ring,
    frame: &mut u64,
    buf: &mut Vec<u8>,
    msg: String,
) -> String {
    match drain_all(out, ring, frame, buf) {
        Ok(()) => fail(out, msg),
        Err(e) => fail(
            out,
            format!("{msg} (records left in the ring not sent: {e})"),
        ),
    }
}

/// The workload ended (init's [`END_BYTE`] and `nonce`): send every record
/// left in the ring and the final heartbeat (`last`, its `lost` read after
/// the drain), wait for the host's Ack of it ([`FINAL_ACK_WAIT`]), then
/// answer [`DRAINED_BYTE`] and `nonce` so init may power off. An error
/// leaves init without the answer: it stops the VM as a monitoring failure.
fn drain_on_end(
    out: &mut impl HostLink,
    ring: &mut impl Ring,
    frame: &mut u64,
    buf: &mut Vec<u8>,
    (ctl, nonce): (BorrowedFd<'_>, u8),
    host: (&mut wire::Decoder, &mut Vec<Frame>),
    status: impl FnOnce() -> Result<SensorStatus, String>,
) -> Result<(), String> {
    drain_all(out, ring, frame, buf)?;
    let status = SensorStatus {
        last: true,
        ..status()?
    };
    *frame += 1;
    buf.extend(wire::sensor_heartbeat(*frame, &status));
    send_buf(out, buf)?;
    // Only an Ack proves the host holds the final heartbeat; without one
    // (an older host) init is answered anyway, and a host that needed the
    // marker reports the run as unmonitored at its end.
    out.wait_ack(FINAL_ACK_WAIT, host.0, host.1)?;
    write_bytes(ctl, &[DRAINED_BYTE, nonce]).map_err(|e| format!("drained answer: {e}"))
}

/// The host's `Drain` (a forced stop is coming): every record left in the
/// ring and a final heartbeat, then forwarding goes on until the VM is
/// killed. The host acks the heartbeat; that Ack is read and ignored.
fn drain_for_host(
    out: &mut impl HostLink,
    ring: &mut impl Ring,
    frame: &mut u64,
    buf: &mut Vec<u8>,
    status: impl FnOnce() -> SensorStatus,
) -> Result<(), String> {
    drain_all(out, ring, frame, buf)?;
    let status = SensorStatus {
        last: true,
        ..status()
    };
    *frame += 1;
    buf.extend(wire::sensor_heartbeat(*frame, &status));
    send_buf(out, buf)
}

/// What init sent on the control socket.
#[derive(Debug, PartialEq, Eq)]
enum Ctl {
    /// [`END_BYTE`] and its nonce.
    End(u8),
    /// A stray byte, or nothing after all (`EINTR`, `EAGAIN`): keep polling.
    Ignore,
    /// The socket ended or failed: stop polling it.
    Closed,
}

fn ctl_request(c: BorrowedFd<'_>) -> Ctl {
    let mut b = [0u8; 16];
    let n = loop {
        // SAFETY: reads into a valid buffer.
        let n = unsafe {
            libc::recv(
                c.as_raw_fd(),
                b.as_mut_ptr().cast(),
                b.len(),
                libc::MSG_DONTWAIT,
            )
        };
        if n < 0 && io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
            continue;
        }
        break n;
    };
    if n == 0 {
        return Ctl::Closed;
    }
    if n < 0 {
        return match io::Error::last_os_error().kind() {
            io::ErrorKind::WouldBlock => Ctl::Ignore,
            _ => Ctl::Closed,
        };
    }
    let got = &b[..n as usize];
    // `E` may follow stray bytes in the same read; its nonce comes with it,
    // or next if the two came apart.
    match got.iter().position(|x| *x == END_BYTE) {
        Some(i) if i + 1 < got.len() => Ctl::End(got[i + 1]),
        Some(_) => match read_byte(c) {
            Ok(nonce) => Ctl::End(nonce),
            Err(_) => Ctl::Closed,
        },
        None => Ctl::Ignore,
    }
}

fn write_bytes(fd: BorrowedFd<'_>, b: &[u8]) -> io::Result<()> {
    // SAFETY: writes from a valid buffer.
    let n = unsafe { libc::write(fd.as_raw_fd(), b.as_ptr().cast(), b.len()) };
    if n != b.len() as isize {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Where init mounts cgroup v2.
const CGROUP_ROOT: &str = "/sys/fs/cgroup";
/// The relay's own cgroup under [`CGROUP_ROOT`]. Entrypoints that empty the
/// root cgroup (`docker:dind`, kind, k3s) do not move it; its control files
/// are refused to everyone but the relay (design §4.4).
const RELAY_CGROUP: &str = "nanosb-relay";

/// Move this process into its own cgroup ([`RELAY_CGROUP`]). Without cgroup
/// v2 (no `cgroup.controllers`) the relay stays where it is.
fn own_cgroup(root: &str) -> Result<Option<std::fs::File>, String> {
    if !std::path::Path::new(&format!("{root}/cgroup.controllers")).exists() {
        return Ok(None);
    }
    let dir = format!("{root}/{RELAY_CGROUP}");
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {}
        Err(e) => return Err(format!("relay cgroup {dir}: {e}")),
    }
    std::fs::write(
        format!("{dir}/cgroup.procs"),
        std::process::id().to_string(),
    )
    .map_err(|e| format!("relay cgroup {dir}: {e}"))?;
    // Kept: in disk mode the image's root has the workload's own view of
    // /sys/fs/cgroup, where this directory does not show.
    std::fs::File::open(&dir)
        .map(Some)
        .map_err(|e| format!("relay cgroup {dir}: {e}"))
}

/// Test hook `nocpu`: bind the cpu controller to a cgroup v1 hierarchy
/// before init enables it for cgroup v2, so that init's `+cpu` fails (as it
/// does on a kernel with `RT_GROUP_SCHED` while the tick thread is
/// realtime) and init refuses the start.
fn test_take_cpu() -> Result<(), String> {
    let dir = c"/dev/nanosb-test-cpu";
    // SAFETY: valid NUL-terminated strings.
    let r = unsafe {
        libc::mkdir(dir.as_ptr(), 0o700);
        libc::mount(
            c"cgroup".as_ptr(),
            dir.as_ptr(),
            c"cgroup".as_ptr(),
            0,
            c"cpu".as_ptr().cast(),
        )
    };
    if r != 0 {
        return Err(format!(
            "relay test hook nocpu: cgroup v1 cpu mount: {}",
            io::Error::last_os_error()
        ));
    }
    Ok(())
}

/// The relay's `cpu.weight`: the most (10000), so that siblings with the
/// cpu controller on cannot starve its forwarding. Only the relay may
/// write its cgroup's controls. Nothing to do without the cpu controller.
fn hold_cpu_weight(dir: &std::fs::File) {
    // SAFETY: openat on a directory fd this process holds.
    let fd = unsafe {
        libc::openat(
            dir.as_raw_fd(),
            c"cpu.weight".as_ptr(),
            libc::O_RDWR | libc::O_CLOEXEC,
        )
    };
    if fd < 0 {
        return;
    }
    // SAFETY: a fresh fd.
    let mut f = unsafe { std::fs::File::from_raw_fd(fd) };
    let mut cur = String::new();
    if f.read_to_string(&mut cur).is_ok() && cur.trim() != "10000" {
        let _ = f.write_all(b"10000");
    }
}

/// The relay's cgroup v2 membership (the `0::` line of `/proc/self/cgroup`)
/// as it was at start. Only leaving it counts: a cgroup v1 hierarchy
/// mounted meanwhile adds lines and moves nothing. No LSM hook can refuse
/// a move; the sensor records it (`proc.tamper`, op `cgroup_move`).
struct Cgroups {
    file: std::fs::File,
    start: Vec<u8>,
}

impl Cgroups {
    fn open(path: &str) -> Option<Self> {
        let file = std::fs::File::open(path).ok()?;
        let start = Self::read(&file)?;
        Some(Self { file, start })
    }

    fn read(file: &std::fs::File) -> Option<Vec<u8>> {
        use std::os::unix::fs::FileExt;
        let mut b = vec![0u8; 4096];
        let n = file.read_at(&mut b, 0).ok()?;
        b.truncate(n);
        Some(v2_line(&b).to_vec())
    }

    /// The new cgroup v2 membership, if the relay left its own.
    fn moved(&self) -> Option<String> {
        let now = Self::read(&self.file)?;
        (now != self.start).then(|| String::from_utf8_lossy(&now).trim().to_string())
    }
}

/// The `0::<path>` line of a `/proc/<pid>/cgroup` (empty if none).
fn v2_line(file: &[u8]) -> &[u8] {
    file.split(|b| *b == b'\n')
        .find(|l| l.starts_with(b"0::"))
        .unwrap_or(b"")
}

/// How long the forward loop may sleep in `poll`: until the next heartbeat
/// is due, but never longer than the drain interval, since records arrive
/// without waking the relay (`ksensor_common::wake`, design §4.3), and at
/// least 10 ms.
fn poll_wait(beat: Duration, since_beat: Duration) -> Duration {
    beat.saturating_sub(since_beat).clamp(
        Duration::from_millis(10),
        Duration::from_millis(ksensor_common::wake::DRAIN_MS),
    )
}

// ── Root handoff (disk mode) ────────────────────────────────────────────

fn abstract_addr(name: &str) -> (libc::sockaddr_un, libc::socklen_t) {
    let mut a: libc::sockaddr_un = unsafe { std::mem::zeroed() };
    a.sun_family = libc::AF_UNIX as libc::sa_family_t;
    // sun_path[0] = 0: the abstract namespace.
    for (i, b) in name.bytes().enumerate() {
        a.sun_path[i + 1] = b as libc::c_char;
    }
    let len = std::mem::size_of::<libc::sa_family_t>() + 1 + name.len();
    (a, len as libc::socklen_t)
}

fn unix_socket() -> io::Result<OwnedFd> {
    let fd = unsafe { libc::socket(libc::AF_UNIX, libc::SOCK_STREAM | libc::SOCK_CLOEXEC, 0) };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: a new fd we own.
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// A disk-mode relay's side of the root handoff, set up before the ready
/// byte (boot, started only after it, always finds the socket).
struct Handoff {
    listener: OwnedFd,
    /// `/proc`, opened before boot moves it into the new root (the relay's
    /// own root, the boot dir, has no `/proc` after that).
    proc: OwnedFd,
    /// (dev, ino) of the relay's executable.
    exe: (u64, u64),
}

impl Handoff {
    fn listen(name: &str) -> io::Result<Self> {
        let proc = open_dir_path(libc::AT_FDCWD, "/proc").map_err(io::Error::other)?;
        let exe = stat_at(proc.as_fd(), "self/exe")?;
        let s = unix_socket()?;
        let (a, len) = abstract_addr(name);
        let r = unsafe {
            libc::bind(
                s.as_raw_fd(),
                &a as *const libc::sockaddr_un as *const libc::sockaddr,
                len,
            )
        };
        if r != 0 || unsafe { libc::listen(s.as_raw_fd(), 1) } != 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self {
            listener: s,
            proc,
            exe,
        })
    }

    /// Accept one connection: boot's, verified. An error when the peer is
    /// not a root process running the relay's executable.
    fn accept(&self) -> Result<OwnedFd, String> {
        let fd = unsafe {
            libc::accept4(
                self.listener.as_raw_fd(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                libc::SOCK_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(format!("accept: {}", io::Error::last_os_error()));
        }
        // SAFETY: a new fd we own.
        let conn = unsafe { OwnedFd::from_raw_fd(fd) };
        check_peer(
            peer_cred(conn.as_fd()),
            |pid| stat_at(self.proc.as_fd(), &format!("{pid}/exe")),
            self.exe,
        )?;
        // The root comes later; once the connection is readable it is
        // all there (or closed), so a short timeout only guards the read.
        set_timeout(conn.as_fd(), libc::SO_RCVTIMEO, Duration::from_secs(5))
            .map_err(|e| format!("timeout: {e}"))?;
        Ok(conn)
    }
}

/// The handoff peer must be root and run the relay's executable `want`
/// (dev, ino); `exe_of(pid)` stats a pid's executable.
fn check_peer(
    cred: Option<(i32, u32)>,
    exe_of: impl Fn(i32) -> io::Result<(u64, u64)>,
    want: (u64, u64),
) -> Result<(), String> {
    let (pid, uid) = cred.ok_or("peer credentials unavailable")?;
    if uid != 0 {
        return Err(format!("peer pid {pid} runs as uid {uid}, not root"));
    }
    match exe_of(pid) {
        Ok(exe) if exe == want => Ok(()),
        Ok(_) => Err(format!("peer pid {pid} runs another executable")),
        Err(e) => Err(format!("peer pid {pid} executable: {e}")),
    }
}

/// (dev, ino) of `path` under `dir`, following symlinks.
fn stat_at(dir: BorrowedFd<'_>, path: &str) -> io::Result<(u64, u64)> {
    let c = CString::new(path).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    if unsafe { libc::fstatat(dir.as_raw_fd(), c.as_ptr(), &mut st, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((st.st_dev, st.st_ino))
}

fn set_timeout(fd: BorrowedFd<'_>, opt: libc::c_int, t: Duration) -> io::Result<()> {
    let tv = libc::timeval {
        tv_sec: t.as_secs() as _,
        tv_usec: t.subsec_micros() as _,
    };
    let r = unsafe {
        libc::setsockopt(
            fd.as_raw_fd(),
            libc::SOL_SOCKET,
            opt,
            &tv as *const libc::timeval as *const libc::c_void,
            std::mem::size_of::<libc::timeval>() as libc::socklen_t,
        )
    };
    if r != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// (pid, uid) of a unix socket's peer.
fn peer_cred(conn: BorrowedFd<'_>) -> Option<(i32, u32)> {
    let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
    let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
    let r = unsafe {
        libc::getsockopt(
            conn.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut cred as *mut libc::ucred as *mut libc::c_void,
            &mut len,
        )
    };
    (r == 0).then_some((cred.pid, cred.uid))
}

fn write_byte(fd: BorrowedFd<'_>, b: u8) -> io::Result<()> {
    let n = unsafe { libc::write(fd.as_raw_fd(), &b as *const u8 as *const libc::c_void, 1) };
    if n != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn read_byte(fd: BorrowedFd<'_>) -> io::Result<u8> {
    let mut b = 0u8;
    let n = unsafe { libc::read(fd.as_raw_fd(), &mut b as *mut u8 as *mut libc::c_void, 1) };
    match n {
        1 => Ok(b),
        0 => Err(io::Error::from(io::ErrorKind::UnexpectedEof)),
        _ => Err(io::Error::last_os_error()),
    }
}

const CMSG_BUF: usize = 64;

/// Send `root` (one `SCM_RIGHTS` fd with [`HANDOFF_BYTE`]).
pub fn send_root(sock: BorrowedFd<'_>, root: BorrowedFd<'_>) -> io::Result<()> {
    let mut byte = HANDOFF_BYTE;
    let mut iov = libc::iovec {
        iov_base: &mut byte as *mut u8 as *mut libc::c_void,
        iov_len: 1,
    };
    let mut cbuf = [0u64; CMSG_BUF / 8];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = unsafe { libc::CMSG_SPACE(std::mem::size_of::<RawFd>() as u32) } as _;
    unsafe {
        let c = libc::CMSG_FIRSTHDR(&msg);
        (*c).cmsg_level = libc::SOL_SOCKET;
        (*c).cmsg_type = libc::SCM_RIGHTS;
        (*c).cmsg_len = libc::CMSG_LEN(std::mem::size_of::<RawFd>() as u32) as _;
        std::ptr::write_unaligned(libc::CMSG_DATA(c) as *mut RawFd, root.as_raw_fd());
    }
    let n = unsafe { libc::sendmsg(sock.as_raw_fd(), &msg, libc::MSG_NOSIGNAL) };
    if n != 1 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

/// Receive the fd [`send_root`] sent.
pub fn recv_root(sock: BorrowedFd<'_>) -> io::Result<OwnedFd> {
    let mut byte = 0u8;
    let mut iov = libc::iovec {
        iov_base: &mut byte as *mut u8 as *mut libc::c_void,
        iov_len: 1,
    };
    let mut cbuf = [0u64; CMSG_BUF / 8];
    let mut msg: libc::msghdr = unsafe { std::mem::zeroed() };
    msg.msg_iov = &mut iov;
    msg.msg_iovlen = 1;
    msg.msg_control = cbuf.as_mut_ptr() as *mut libc::c_void;
    msg.msg_controllen = CMSG_BUF as _;
    let n = unsafe { libc::recvmsg(sock.as_raw_fd(), &mut msg, libc::MSG_CMSG_CLOEXEC) };
    if n < 0 {
        return Err(io::Error::last_os_error());
    }
    if n == 0 {
        return Err(io::Error::new(
            io::ErrorKind::UnexpectedEof,
            "connection closed before the root arrived",
        ));
    }
    if byte != HANDOFF_BYTE {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "not a root handoff",
        ));
    }
    let mut got: Option<OwnedFd> = None;
    unsafe {
        let mut c = libc::CMSG_FIRSTHDR(&msg);
        while !c.is_null() {
            if (*c).cmsg_level == libc::SOL_SOCKET && (*c).cmsg_type == libc::SCM_RIGHTS {
                let fd = std::ptr::read_unaligned(libc::CMSG_DATA(c) as *const RawFd);
                // A second fd would be closed with the first's owner gone.
                if got.is_none() {
                    got = Some(OwnedFd::from_raw_fd(fd));
                } else {
                    libc::close(fd);
                }
            }
            c = libc::CMSG_NXTHDR(&msg, c);
        }
    }
    got.ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "no fd in the root handoff"))
}

/// One attempt to reach the relay.
#[derive(Debug, PartialEq, Eq)]
pub enum Attempt<T> {
    /// Nobody listens (yet).
    NoListener,
    /// Connected.
    Connected(T),
    /// Connecting failed otherwise.
    Failed(String),
}

/// One connection attempt to the abstract socket `name`.
fn try_connect(name: &str) -> Attempt<OwnedFd> {
    let s = match unix_socket() {
        Ok(s) => s,
        Err(e) => return Attempt::Failed(format!("socket: {e}")),
    };
    let (a, len) = abstract_addr(name);
    let r = unsafe {
        libc::connect(
            s.as_raw_fd(),
            &a as *const libc::sockaddr_un as *const libc::sockaddr,
            len,
        )
    };
    if r != 0 {
        let err = io::Error::last_os_error();
        return match err.raw_os_error() {
            Some(libc::ECONNREFUSED) | Some(libc::ENOENT) => Attempt::NoListener,
            _ => Attempt::Failed(format!("connect: {err}")),
        };
    }
    Attempt::Connected(s)
}

/// The boot side's decision (R16, R17). With the relay configured
/// (`relay_configured`) boot must reach it: a relay that does not listen
/// yet (still starting) is retried with backoff until `deadline`, then the
/// start fails. Without it, a relay that listens all the same is used;
/// nobody listening is fine (`Ok(None)`).
pub fn connect_with<T>(
    relay_configured: bool,
    deadline: Duration,
    mut attempt: impl FnMut() -> Attempt<T>,
    mut sleep: impl FnMut(Duration),
    elapsed: impl Fn() -> Duration,
) -> Result<Option<T>, String> {
    let mut pause = Duration::from_millis(50);
    loop {
        match attempt() {
            Attempt::Connected(c) => return Ok(Some(c)),
            Attempt::Failed(e) => return Err(e),
            Attempt::NoListener if !relay_configured => return Ok(None),
            Attempt::NoListener if elapsed() >= deadline => {
                return Err(format!(
                    "the sensor relay is configured but did not listen within {} s",
                    deadline.as_secs()
                ))
            }
            Attempt::NoListener => {
                sleep(pause);
                pause = (pause * 2).min(Duration::from_secs(1));
            }
        }
    }
}

/// Boot's connection to the relay, made first thing (R17): the relay
/// verifies boot when it arrives, then waits for the root.
pub struct RelayConn(OwnedFd);

impl RelayConn {
    /// After the root switch: send the new root and wait for the ack.
    pub fn hand_root(self) -> Result<(), String> {
        let root = open_dir_path(libc::AT_FDCWD, "/")?;
        hand_root_on(self.0.as_fd(), root.as_fd(), ACK_TIMEOUT)
    }
}

fn hand_root_on(
    conn: BorrowedFd<'_>,
    root: BorrowedFd<'_>,
    ack_timeout: Duration,
) -> Result<(), String> {
    send_root(conn, root).map_err(|e| format!("send root: {e}"))?;
    set_timeout(conn, libc::SO_RCVTIMEO, ack_timeout).map_err(|e| format!("timeout: {e}"))?;
    match read_byte(conn) {
        Ok(ACK_BYTE) => Ok(()),
        Ok(b) => Err(format!("unexpected ack byte {b:#x}")),
        Err(e) => Err(format!("no ack: {e}")),
    }
}

/// Whether init was asked to start the sensor relay: `KRUN_MONITOR` on the
/// kernel command line (libkrun passes init's environment there, each
/// variable as a `"KEY=value"` token before the `--` that starts the
/// workload's arguments; init removes it from its own environment before
/// the workload).
pub fn relay_configured(cmdline: &str) -> bool {
    const KEY: &str = "KRUN_MONITOR=";
    cmdline
        .split_ascii_whitespace()
        .take_while(|t| *t != "--")
        .map(|t| t.trim_matches('"'))
        .any(|t| t.starts_with(KEY) && t.len() > KEY.len())
}

/// Disk mode, called by `exec-agent boot` first thing: connect to the
/// sensor relay, which verifies boot now. `Ok(None)` only when the relay is
/// not configured and nobody listens. An error means the workload must not
/// start (R16).
pub fn connect_relay() -> Result<Option<RelayConn>, String> {
    let configured = std::fs::read_to_string("/proc/cmdline")
        .map(|c| relay_configured(&c))
        .map_err(|e| format!("/proc/cmdline: {e}"))?;
    let t0 = Instant::now();
    connect_with(
        configured,
        CONNECT_DEADLINE,
        || try_connect(ROOT_SOCKET),
        std::thread::sleep,
        || t0.elapsed(),
    )
    .map(|c| c.map(RelayConn))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::MetadataExt;

    #[test]
    fn the_relay_drains_often_and_never_delays_a_heartbeat() {
        let beat = Duration::from_secs(wire::HEARTBEAT_SECS);
        let drain = Duration::from_millis(ksensor_common::wake::DRAIN_MS);
        let ms = Duration::from_millis;
        // Records arrive without a wake-up: never sleep past one drain.
        assert_eq!(poll_wait(beat, ms(0)), drain);
        assert_eq!(poll_wait(beat, beat / 2), drain);
        // A heartbeat due sooner than the drain interval is not delayed.
        assert_eq!(poll_wait(beat, beat - ms(15)), ms(15));
        // Overdue or nearly due: the 10 ms floor, no busy loop.
        assert_eq!(poll_wait(beat, beat - ms(3)), ms(10));
        assert_eq!(poll_wait(beat, beat + ms(100)), ms(10));
    }

    fn tempdir(tag: &str) -> std::path::PathBuf {
        let d = std::env::temp_dir().join(format!("ea-mon-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    fn key_of(p: &std::path::Path) -> [u64; 2] {
        let m = std::fs::metadata(p).unwrap();
        decide::watch_key(decide::kernel_dev(m.dev()), m.ino())
    }

    #[test]
    fn resolve_watched_skips_missing_dirs() {
        let root = tempdir("skip");
        std::fs::create_dir_all(root.join("tmp")).unwrap();
        std::fs::create_dir_all(root.join("usr/local/bin")).unwrap();
        let fd = open_dir_path(libc::AT_FDCWD, root.to_str().unwrap()).unwrap();
        let got = resolve_watched(fd.as_fd());
        assert_eq!(
            got,
            vec![
                (0, key_of(&root.join("tmp"))),
                (5, key_of(&root.join("usr/local/bin")))
            ]
        );
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn resolve_watched_uses_given_root_not_process_root() {
        let root = tempdir("root");
        for d in WATCHED_DIRS {
            std::fs::create_dir_all(root.join(&d[1..])).unwrap();
        }
        // An absolute symlink resolves inside the given root, not in ours.
        std::fs::remove_dir(root.join("run")).unwrap();
        std::fs::create_dir_all(root.join("var/run")).unwrap();
        std::os::unix::fs::symlink("/var/run", root.join("run")).unwrap();
        let fd = open_dir_path(libc::AT_FDCWD, root.to_str().unwrap()).unwrap();
        let got = resolve_watched(fd.as_fd());
        assert_eq!(got.len(), 6);
        for (i, key) in &got {
            let want = match WATCHED_DIRS[*i as usize] {
                "/run" => key_of(&root.join("var/run")),
                d => key_of(&root.join(&d[1..])),
            };
            assert_eq!(*key, want, "{}", WATCHED_DIRS[*i as usize]);
            if std::path::Path::new(WATCHED_DIRS[*i as usize]).exists() {
                assert_ne!(
                    *key,
                    key_of(std::path::Path::new(WATCHED_DIRS[*i as usize]))
                );
            }
        }
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn handoff_round_trip_passes_fd_and_acks() {
        let dir = tempdir("handoff");
        let mut sv = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                    0,
                    sv.as_mut_ptr(),
                )
            },
            0
        );
        let (a, b) = unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) };
        let want = key_of(&dir);
        let relay = std::thread::spawn(move || {
            let root = recv_root(b.as_fd()).unwrap();
            let mut st: libc::stat = unsafe { std::mem::zeroed() };
            assert_eq!(unsafe { libc::fstat(root.as_raw_fd(), &mut st) }, 0);
            write_byte(b.as_fd(), ACK_BYTE).unwrap();
            decide::watch_key(decide::kernel_dev(st.st_dev), st.st_ino)
        });
        let root = open_dir_path(libc::AT_FDCWD, dir.to_str().unwrap()).unwrap();
        send_root(a.as_fd(), root.as_fd()).unwrap();
        assert_eq!(read_byte(a.as_fd()).unwrap(), ACK_BYTE);
        assert_eq!(relay.join().unwrap(), want, "the same directory arrived");
        // A plain byte without an fd is refused.
        let mut sv = [0; 2];
        unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                0,
                sv.as_mut_ptr(),
            )
        };
        let (a, b) = unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) };
        write_byte(a.as_fd(), HANDOFF_BYTE).unwrap();
        assert!(recv_root(b.as_fd()).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn boot_without_a_configured_relay_goes_on_when_nobody_listens() {
        let mut tries = 0;
        let r = connect_with::<()>(
            false,
            Duration::from_secs(60),
            || {
                tries += 1;
                Attempt::NoListener
            },
            |_| panic!("no retry"),
            || Duration::ZERO,
        );
        assert_eq!((r, tries), (Ok(None), 1));
        // Nobody listens on an unused name: a real attempt says so.
        assert!(matches!(
            try_connect("nanosb-test-nobody"),
            Attempt::NoListener
        ));
    }

    #[test]
    fn boot_waits_for_a_late_relay_then_fails_closed() {
        // A configured relay that listens on the third try: connected.
        let mut n = 0;
        let mut slept = Vec::new();
        let r = connect_with(
            true,
            Duration::from_secs(60),
            || {
                n += 1;
                if n < 3 {
                    Attempt::NoListener
                } else {
                    Attempt::Connected(7)
                }
            },
            |d| slept.push(d),
            || Duration::ZERO,
        );
        assert_eq!(r, Ok(Some(7)));
        assert_eq!(
            slept,
            [Duration::from_millis(50), Duration::from_millis(100)]
        );
        // Never listening: an error at the deadline, never Ok(None).
        let clock = std::cell::Cell::new(Duration::ZERO);
        let r = connect_with::<()>(
            true,
            Duration::from_secs(60),
            || Attempt::NoListener,
            |d| clock.set(clock.get() + d),
            || clock.get(),
        );
        let e = r.unwrap_err();
        assert!(e.contains("did not listen within 60 s"), "{e}");
        assert!(clock.get() >= Duration::from_secs(60));
        // A failed connect is an error at once, configured or not.
        for configured in [true, false] {
            let r = connect_with::<()>(
                configured,
                Duration::from_secs(60),
                || Attempt::Failed("connect: EACCES".into()),
                |_| panic!("no retry"),
                || Duration::ZERO,
            );
            assert_eq!(r, Err("connect: EACCES".into()));
        }
    }

    #[test]
    fn relay_configured_from_the_kernel_command_line() {
        // As libkrun writes it (seen in the guest): quoted tokens.
        assert!(relay_configured(
            r#"console=hvc0 "KRUN_NEXT_MODE=1" "KRUN_MONITOR=/.nanosb/exec-agent:1025" "sysctl.kernel.kptr_restrict=2" -- sh"#
        ));
        assert!(relay_configured("KRUN_MONITOR=/a:1025 quiet"));
        assert!(!relay_configured(
            r#"console=hvc0 "KRUN_NEXT_MODE=1" -- sh"#
        ));
        assert!(!relay_configured(r#""KRUN_MONITOR=" quiet"#));
        assert!(!relay_configured("XKRUN_MONITOR=/a"));
        // The workload's own arguments do not count.
        assert!(!relay_configured("quiet -- echo KRUN_MONITOR=/x"));
    }

    #[test]
    fn handoff_peer_must_be_root_running_the_relay() {
        let exe = |pid: i32| -> io::Result<(u64, u64)> {
            match pid {
                10 => Ok((1, 2)),
                11 => Ok((1, 3)),
                _ => Err(io::Error::from(io::ErrorKind::NotFound)),
            }
        };
        assert_eq!(check_peer(Some((10, 0)), exe, (1, 2)), Ok(()));
        assert!(check_peer(Some((10, 1000)), exe, (1, 2))
            .unwrap_err()
            .contains("not root"));
        assert!(check_peer(Some((11, 0)), exe, (1, 2))
            .unwrap_err()
            .contains("another executable"));
        assert!(check_peer(Some((12, 0)), exe, (1, 2))
            .unwrap_err()
            .contains("executable"));
        assert!(check_peer(None, exe, (1, 2)).is_err());
    }

    #[test]
    fn handoff_connect_first_root_later_over_a_real_socket() {
        // R17: boot connects (and is verified) first; the root comes later
        // on the same connection. The test binary is both sides: as root the
        // peer check passes; as another user the peer is rejected at once.
        let name = format!("nanosb-test-handoff-{}", std::process::id());
        let h = Handoff::listen(&name).unwrap();
        let Attempt::Connected(boot) = try_connect(&name) else {
            panic!("listening")
        };
        let verified = h.accept();
        if unsafe { libc::geteuid() } != 0 {
            assert!(verified.unwrap_err().contains("not root"));
            return;
        }
        let conn = verified.unwrap();
        drop(h); // the listener closes after the first connection
        assert!(matches!(try_connect(&name), Attempt::NoListener));
        // Boot's setup takes as long as it takes; then the root and the ack.
        let dir = tempdir("r17");
        let sender = std::thread::spawn({
            let dir = dir.clone();
            move || {
                std::thread::sleep(Duration::from_millis(300));
                let root = open_dir_path(libc::AT_FDCWD, dir.to_str().unwrap()).unwrap();
                hand_root_on(boot.as_fd(), root.as_fd(), Duration::from_secs(5))
            }
        });
        let root = recv_root(conn.as_fd()).unwrap();
        let mut st: libc::stat = unsafe { std::mem::zeroed() };
        assert_eq!(unsafe { libc::fstat(root.as_raw_fd(), &mut st) }, 0);
        assert_eq!(
            decide::watch_key(decide::kernel_dev(st.st_dev), st.st_ino),
            key_of(&dir)
        );
        write_byte(conn.as_fd(), ACK_BYTE).unwrap();
        assert_eq!(sender.join().unwrap(), Ok(()));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_connection_closed_before_the_root_is_an_error() {
        let _fork = no_fork();
        let mut sv = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                    0,
                    sv.as_mut_ptr(),
                )
            },
            0
        );
        let (a, b) = unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) };
        drop(a);
        let e = recv_root(b.as_fd()).unwrap_err();
        assert!(e.to_string().contains("closed before the root"), "{e}");
        // Boot's side: no ack (the relay went away) is an error.
        let mut sv = [0; 2];
        unsafe {
            libc::socketpair(
                libc::AF_UNIX,
                libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                0,
                sv.as_mut_ptr(),
            )
        };
        let (a, b) = unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) };
        let relay = std::thread::spawn(move || {
            let _ = recv_root(b.as_fd());
            drop(b);
        });
        let root = open_dir_path(libc::AT_FDCWD, "/").unwrap();
        let e = hand_root_on(a.as_fd(), root.as_fd(), Duration::from_secs(5)).unwrap_err();
        assert!(e.starts_with("no ack"), "{e}");
        relay.join().unwrap();
    }

    #[test]
    fn connect_window_only() {
        assert!(!connect_overdue(Duration::from_secs(29)));
        assert!(connect_overdue(CONNECT_WINDOW));
    }

    fn pipe() -> (OwnedFd, RawFd) {
        let mut p = [0; 2];
        assert_eq!(
            unsafe { libc::pipe2(p.as_mut_ptr(), libc::O_CLOEXEC | libc::O_NONBLOCK) },
            0
        );
        (unsafe { OwnedFd::from_raw_fd(p[0]) }, p[1])
    }

    fn pending(fd: &OwnedFd) -> Vec<u8> {
        let mut b = [0u8; 8];
        let n = unsafe { libc::read(fd.as_raw_fd(), b.as_mut_ptr() as *mut libc::c_void, 8) };
        b[..n.max(0) as usize].to_vec()
    }

    fn frames(out: &[u8]) -> Vec<Frame> {
        let mut dec = wire::Decoder::new();
        dec.push(&hello_frame(false));
        dec.push(out);
        dec.next_frame().unwrap();
        std::iter::from_fn(|| dec.next_frame().unwrap()).collect()
    }

    #[test]
    fn serve_signals_ready_only_after_start_and_never_after_a_failed_one() {
        let _fork = no_fork();
        // A failing start: one Error frame, no ready byte, pipe closed.
        let (r, w) = pipe();
        let mut out = Vec::new();
        let ran = std::cell::Cell::new(false);
        let e = serve_with(
            &mut out,
            Some(w),
            || Err::<(), _>("KOFF unresolved".to_string()),
            |_, _, _| {
                ran.set(true);
                Ok(())
            },
        )
        .unwrap_err();
        assert_eq!(e, "sensor start: KOFF unresolved");
        assert!(!ran.get());
        assert_eq!(pending(&r), b"", "no ready byte, write end closed");
        assert_eq!(
            frames(&out),
            [Frame::Error("sensor start: KOFF unresolved".into())]
        );

        // A succeeding start: nothing in the pipe while it runs, the byte after.
        let (r, w) = pipe();
        let mut out = Vec::new();
        serve_with(
            &mut out,
            Some(w),
            || {
                assert_eq!(pending(&r), b"", "start runs before the ready byte");
                Ok(7)
            },
            |_, s, ctl| {
                assert_eq!(s, 7);
                assert!(ctl.is_none(), "a pipe is closed after the byte");
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(pending(&r), b"1");
        assert!(out.is_empty());

        // Init stopped waiting (its end closed): an Error frame, no forwarding.
        let (r, w) = pipe();
        drop(r);
        let mut out = Vec::new();
        let e = serve_with(
            &mut out,
            Some(w),
            || Ok(()),
            |_, _, _| panic!("must not run"),
        )
        .unwrap_err();
        assert!(e.starts_with("late start: init stopped waiting"), "{e}");
        assert!(matches!(&frames(&out)[..], [Frame::Error(m)] if m == &e));
    }

    /// Records waiting in a queue, as the ring holds them.
    struct Queue(std::collections::VecDeque<Vec<u8>>);
    impl Ring for Queue {
        fn next_into(&mut self, frame: &mut u64, buf: &mut Vec<u8>) -> bool {
            match self.0.pop_front() {
                Some(r) => {
                    push_record(&r, frame, buf);
                    true
                }
                None => false,
            }
        }
    }

    fn queue(n: usize, size: usize) -> Queue {
        Queue(
            (0..n)
                .map(|i| {
                    let mut r = vec![i as u8; size];
                    r[..2].copy_from_slice(&ksensor_common::kind::FILE_CHANGE.to_le_bytes());
                    r
                })
                .collect(),
        )
    }

    impl HostLink for Vec<u8> {
        fn wait_ack(
            &mut self,
            _timeout: Duration,
            _dec: &mut wire::Decoder,
            _backlog: &mut Vec<Frame>,
        ) -> Result<bool, String> {
            Ok(true)
        }
    }

    impl HostLink for Breaks {
        fn wait_ack(
            &mut self,
            _timeout: Duration,
            _dec: &mut wire::Decoder,
            _backlog: &mut Vec<Frame>,
        ) -> Result<bool, String> {
            Err("host write: gone".into())
        }
    }

    /// A host link that takes `ok` bytes, then fails every write.
    struct Breaks {
        got: Vec<u8>,
        ok: usize,
    }
    impl Write for Breaks {
        fn write(&mut self, b: &[u8]) -> io::Result<usize> {
            if self.got.len() >= self.ok {
                return Err(io::Error::from(io::ErrorKind::BrokenPipe));
            }
            let n = b.len().min(self.ok - self.got.len());
            self.got.extend_from_slice(&b[..n]);
            Ok(n)
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_failing_relay_sends_the_ring_before_its_error_frame() {
        // I3 (a): 600 records of 4 KiB (more than one FLUSH_AT chunk) wait
        // in the ring, plus a heartbeat already in `buf`.
        let mut ring = queue(600, 4096);
        let mut frame = 1;
        let mut buf = wire::sensor_heartbeat(1, &sensor_status(&[0], 8 << 20, 61));
        let mut out = Vec::new();
        let e = fail_after_drain(
            &mut out,
            &mut ring,
            &mut frame,
            &mut buf,
            "poll: EBADF".into(),
        );
        assert_eq!(e, "poll: EBADF");
        assert!(ring.0.is_empty() && buf.is_empty());
        let got = frames(&out);
        assert_eq!(got.len(), 602);
        assert!(matches!(got[0], Frame::SensorHeartbeat { frame: 1, .. }));
        assert!(got[1..601].iter().enumerate().all(
            |(i, f)| matches!(f, Frame::SensorRecord { frame, .. } if *frame == i as u64 + 2)
        ));
        assert_eq!(got[601], Frame::Error("poll: EBADF".into()));

        // A host link that breaks during the drain: the Error frame is
        // still attempted, and the error says the drain was not sent.
        let mut ring = queue(600, 4096);
        let mut frame = 0;
        let mut out = Breaks {
            got: Vec::new(),
            ok: 100,
        };
        let e = fail_after_drain(&mut out, &mut ring, &mut frame, &mut Vec::new(), "x".into());
        assert!(
            e.starts_with("x (records left in the ring not sent: host write"),
            "{e}"
        );
        assert!(e.contains("Error frame not sent"), "{e}");
    }

    #[test]
    fn the_workload_end_drains_then_answers_init() {
        // I3 (b): init's END_BYTE -> every record, a last heartbeat, then
        // DRAINED_BYTE on the control socket, in that order.
        let mut sv = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                    0,
                    sv.as_mut_ptr(),
                )
            },
            0
        );
        let (init, relay) = unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) };
        assert!(is_socket(relay.as_fd()));
        let mut ring = queue(3, 64);
        let mut frame = 4;
        let mut out = Vec::new();
        let mut buf = Vec::new();
        drain_on_end(
            &mut out,
            &mut ring,
            &mut frame,
            &mut buf,
            (relay.as_fd(), 0x5a),
            (&mut wire::Decoder::new(), &mut Vec::new()),
            || Ok(sensor_status(&[2, 3], 8 << 20, 61)),
        )
        .unwrap();
        assert_eq!(read_byte(init.as_fd()).unwrap(), DRAINED_BYTE);
        assert_eq!(
            read_byte(init.as_fd()).unwrap(),
            0x5a,
            "the nonce is echoed"
        );
        let got = frames(&out);
        assert_eq!(got.len(), 4);
        assert!(matches!(got[0], Frame::SensorRecord { frame: 5, .. }));
        assert!(matches!(got[2], Frame::SensorRecord { frame: 7, .. }));
        assert!(
            matches!(&got[3], Frame::SensorHeartbeat { frame: 8, status } if status.lost == 5 && status.last),
            "the final heartbeat: {:?}",
            got[3]
        );

        // The host is gone: no answer, so init stops the VM (fail closed).
        let mut ring = queue(3, 64);
        let mut out = Breaks {
            got: Vec::new(),
            ok: 0,
        };
        let e = drain_on_end(
            &mut out,
            &mut ring,
            &mut 0,
            &mut Vec::new(),
            (relay.as_fd(), 1),
            (&mut wire::Decoder::new(), &mut Vec::new()),
            || panic!("no heartbeat without the records"),
        )
        .unwrap_err();
        assert!(e.starts_with("host write"), "{e}");
        let mut pfd = libc::pollfd {
            fd: init.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        assert_eq!(unsafe { libc::poll(&mut pfd, 1, 0) }, 0, "no DRAINED_BYTE");
    }

    #[test]
    fn init_requests_are_read_with_their_nonce_and_strays_ignored() {
        let _fork = no_fork();
        let mut sv = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                    0,
                    sv.as_mut_ptr(),
                )
            },
            0
        );
        let (init, relay) = unsafe { (OwnedFd::from_raw_fd(sv[0]), OwnedFd::from_raw_fd(sv[1])) };
        assert_eq!(ctl_request(relay.as_fd()), Ctl::Ignore, "nothing waiting");
        write_bytes(init.as_fd(), b"x").unwrap();
        assert_eq!(ctl_request(relay.as_fd()), Ctl::Ignore, "a stray byte");
        write_bytes(init.as_fd(), &[END_BYTE, 7]).unwrap();
        assert_eq!(ctl_request(relay.as_fd()), Ctl::End(7));
        write_bytes(init.as_fd(), &[b'x', END_BYTE, 8]).unwrap();
        assert_eq!(
            ctl_request(relay.as_fd()),
            Ctl::End(8),
            "E after a stray byte"
        );
        write_bytes(init.as_fd(), &[END_BYTE]).unwrap();
        let w = std::thread::spawn({
            let fd = init.as_raw_fd();
            move || {
                std::thread::sleep(Duration::from_millis(50));
                write_bytes(unsafe { BorrowedFd::borrow_raw(fd) }, &[9]).unwrap();
            }
        });
        assert_eq!(ctl_request(relay.as_fd()), Ctl::End(9), "a split nonce");
        w.join().unwrap();
        drop(init);
        assert_eq!(ctl_request(relay.as_fd()), Ctl::Closed);
    }

    #[test]
    fn only_the_cgroup_v2_line_counts() {
        assert_eq!(v2_line(b"0::/nanosb-relay\n"), b"0::/nanosb-relay");
        // A v1 hierarchy mounted later adds a line; the v2 one is the same.
        assert_eq!(
            v2_line(b"1:name=systemd:/\n0::/nanosb-relay\n"),
            b"0::/nanosb-relay"
        );
        assert_eq!(v2_line(b"0::/x\n"), b"0::/x");
        assert_eq!(v2_line(b"1:name=systemd:/\n"), b"");
    }

    #[test]
    fn the_hosts_drain_sends_the_ring_and_a_final_heartbeat() {
        let mut ring = queue(3, 64);
        let mut frame = 10;
        let mut out = Vec::new();
        drain_for_host(&mut out, &mut ring, &mut frame, &mut Vec::new(), || {
            sensor_status(&[1], 8 << 20, 61)
        })
        .unwrap();
        let got = frames(&out);
        assert_eq!(got.len(), 4);
        assert!(matches!(got[0], Frame::SensorRecord { frame: 11, .. }));
        assert!(matches!(&got[3], Frame::SensorHeartbeat { frame: 14, status } if status.last));
    }

    #[test]
    fn the_control_socket_moves_above_every_other_fd() {
        let (r, w) = pipe();
        let high = move_high(w);
        assert!(high > w, "{high} > {w}");
        // A later fd gets a lower number.
        let (r2, w2) = pipe();
        assert!(w2 < high && r2.as_raw_fd() < high);
        // The pipe still works under its new number.
        write_byte(unsafe { BorrowedFd::borrow_raw(high) }, b'1').unwrap();
        assert_eq!(pending(&r), b"1");
        unsafe {
            libc::close(high);
            libc::close(w2);
        }
    }

    /// Tests that read a peer's close as EOF hold this shared; the test
    /// that forks holds it exclusively: its child holds a copy of every fd
    /// of the test process (other tests' sockets and pipes too) until it
    /// is gone, so a close in a test running alongside would not be seen.
    /// (The tests' sockets are close-on-exec for the same reason: a process
    /// another test starts would keep them open for its whole life.)
    static FORK: std::sync::RwLock<()> = std::sync::RwLock::new(());

    fn no_fork() -> std::sync::RwLockReadGuard<'static, ()> {
        FORK.read().unwrap_or_else(|p| p.into_inner())
    }

    #[test]
    fn a_fatal_signal_shuts_the_control_socket_down_first() {
        let _fork = FORK.write().unwrap_or_else(|p| p.into_inner());
        // The child holds one end; the parent keeps a dup of it, so the
        // parent's end reads EOF only if the child shut the socket down
        // (its exit alone would leave the socket open through the dup).
        let mut sv = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                    0,
                    sv.as_mut_ptr(),
                )
            },
            0
        );
        let keep = unsafe { libc::dup(sv[1]) };
        let pid = unsafe { libc::fork() };
        assert!(pid >= 0);
        if pid == 0 {
            // No core dump: the child ends at once (a core_pattern pipe on
            // the host would keep it, and its fds, alive meanwhile).
            unsafe { libc::prctl(libc::PR_SET_DUMPABLE, 0) };
            CTL_FD.store(sv[1], std::sync::atomic::Ordering::SeqCst);
            end_ctl_on_fatal_signals();
            unsafe { libc::raise(libc::SIGSEGV) };
            unsafe { libc::_exit(0) };
        }
        let mut status = 0;
        assert_eq!(unsafe { libc::waitpid(pid, &mut status, 0) }, pid);
        assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGSEGV);
        let init = unsafe { OwnedFd::from_raw_fd(sv[0]) };
        let err = read_byte(init.as_fd()).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
        unsafe { libc::close(keep) };
    }

    #[test]
    fn a_refused_tick_policy_fails_the_start() {
        // The policy runs on the tick thread; its refusal is the start's
        // error (serve_with then withholds the ready byte and sends an
        // Error frame: `serve_signals_ready_only_after_start_...`).
        let on = std::sync::Arc::new(std::sync::Mutex::new(None));
        let seen = on.clone();
        let e = start_ticks(move || {
            *seen.lock().unwrap() = std::thread::current().name().map(str::to_owned);
            Err(io::Error::from_raw_os_error(libc::EPERM))
        })
        .unwrap_err();
        assert!(e.starts_with("tick thread: SCHED_FIFO refused ("), "{e}");
        assert!(e.contains("Operation not permitted"), "{e}");
        assert_eq!(on.lock().unwrap().as_deref(), Some("ctl-tick"));

        let (r, w) = pipe();
        let mut out = Vec::new();
        let e = serve_with(
            &mut out,
            Some(w),
            || start_ticks(|| Err(io::Error::from_raw_os_error(libc::EPERM))),
            |_, _, _| panic!("must not run"),
        )
        .unwrap_err();
        assert!(
            e.starts_with("sensor start: tick thread: SCHED_FIFO refused"),
            "{e}"
        );
        assert_eq!(pending(&r), b"", "no ready byte");
        assert!(matches!(&frames(&out)[..], [Frame::Error(m)] if m == &e));
    }

    #[test]
    fn a_pipe_is_closed_after_the_ready_byte_a_socket_stays_open() {
        let (r, w) = pipe();
        assert!(signal_ready(Some(w)).unwrap().is_none());
        assert_eq!(pending(&r), b"1");
        let mut sv = [0; 2];
        assert_eq!(
            unsafe {
                libc::socketpair(
                    libc::AF_UNIX,
                    libc::SOCK_STREAM | libc::SOCK_CLOEXEC,
                    0,
                    sv.as_mut_ptr(),
                )
            },
            0
        );
        let init = unsafe { OwnedFd::from_raw_fd(sv[0]) };
        let ctl = signal_ready(Some(sv[1])).unwrap().expect("socket kept");
        assert_eq!(read_byte(init.as_fd()).unwrap(), b'1');
        write_byte(init.as_fd(), END_BYTE).unwrap();
        assert_eq!(read_byte(ctl.as_fd()).unwrap(), END_BYTE);
    }

    #[test]
    fn error_frames_are_cut_at_a_character_boundary() {
        // 2-byte chars at odd offsets and an even total length: the plain
        // byte cut (len - MAX_ERROR) falls inside a character, so the cut
        // must move forward one byte.
        let msg = format!("x{}y", "é".repeat(MAX_ERROR / 2 + 8));
        assert!(!msg.is_char_boundary(msg.len() - MAX_ERROR));
        let f = error_frame(&msg);
        let len = u32::from_le_bytes([f[1], f[2], f[3], f[4]]) as usize;
        assert_eq!(len, MAX_ERROR - 1);
        let text = std::str::from_utf8(&f[5..]).expect("valid UTF-8");
        assert!(msg.ends_with(text));
    }

    #[test]
    fn ringbuf_bytes_become_record_frames() {
        // Records as the ring buffer hands them out (kind first, u16 LE).
        let exec = {
            let mut r = vec![0u8; 64];
            r[..2].copy_from_slice(&ksensor_common::kind::EXIT.to_le_bytes());
            r[8] = 42;
            r
        };
        let file = {
            let mut r = vec![7u8; 584];
            r[..2].copy_from_slice(&ksensor_common::kind::FILE_CHANGE.to_le_bytes());
            r
        };
        let items: Vec<&[u8]> = vec![&exec, &file, &[9]];
        let mut frame = 0;
        let mut out = Vec::new();
        for i in &items {
            push_record(i, &mut frame, &mut out);
        }
        let mut dec = wire::Decoder::new();
        dec.push(&hello_frame(false));
        dec.push(&out);
        assert!(
            matches!(dec.next_frame(), Ok(Some(Frame::Hello(h))) if h.v == wire::HELLO_V2 && h.abi == Some(ABI_VERSION))
        );
        let mut got = Vec::new();
        while let Ok(Some(f)) = dec.next_frame() {
            got.push(f);
        }
        assert_eq!(
            got,
            vec![
                Frame::SensorRecord {
                    frame: 1,
                    record_type: ksensor_common::kind::EXIT,
                    bytes: exec.clone()
                },
                Frame::SensorRecord {
                    frame: 2,
                    record_type: ksensor_common::kind::FILE_CHANGE,
                    bytes: file.clone()
                },
                Frame::SensorRecord {
                    frame: 3,
                    record_type: 0,
                    bytes: vec![9]
                },
            ]
        );
    }

    #[test]
    fn heartbeat_reports_lost_sum_over_cpus() {
        let s = sensor_status(&[3, 0, 5, u64::MAX], 8 << 20, 120);
        assert_eq!(s.lost, u64::MAX, "saturates");
        let s = sensor_status(&[3, 0, 5, 1], 8 << 20, 120);
        assert_eq!(
            s,
            SensorStatus {
                lost: 9,
                ringbuf_bytes: 8 << 20,
                programs: 120,
                last: false,
            }
        );
        let mut dec = wire::Decoder::new();
        dec.push(&hello_frame(false));
        dec.push(&wire::sensor_heartbeat(4, &s));
        dec.next_frame().unwrap();
        assert_eq!(
            dec.next_frame().unwrap(),
            Some(Frame::SensorHeartbeat {
                frame: 4,
                status: s
            })
        );
    }

    #[test]
    fn mountinfo_mount_points_inside_watched_dirs() {
        let info = "22 1 0:21 / / rw - virtiofs root rw\n\
                    30 22 0:30 / /tmp rw - tmpfs tmpfs rw\n\
                    31 22 0:31 /data/proj /root/p rw - ext4 /dev/vdb rw\n\
                    32 22 0:31 /x /etc/hostname rw - ext4 /dev/vdb rw\n\
                    33 22 0:32 / /tmpx rw - tmpfs t rw\n\
                    34 22 0:33 / /run/a\\040b rw - tmpfs t rw\n";
        let tagged: Vec<(String, usize)> = mount_points(info)
            .filter_map(|m| watched_index_of(&m).map(|i| (m, i)))
            .collect();
        assert_eq!(
            tagged,
            vec![
                ("/tmp".to_string(), 0),
                ("/root/p".to_string(), 4),
                ("/etc/hostname".to_string(), 3),
                ("/run/a b".to_string(), 2),
            ]
        );
    }

    #[test]
    fn the_object_holds_exactly_the_planned_programs() {
        let all: Vec<&str> = plan::SYS_EXIT_NAMES
            .iter()
            .map(|(_, n)| *n)
            .chain(plan::HOOKS.iter().map(|(n, _)| *n))
            .collect();
        assert!(check_program_set(all.iter().copied()).is_ok());
        let err = check_program_set(all.iter().copied().skip(1).chain(["rogue"])).unwrap_err();
        assert!(err.contains("rogue") && err.contains(all[0]), "{err}");
    }

    #[test]
    fn koff_refuses_unresolved_entries_and_names_them() {
        assert!(resolve_koff(b"nope").unwrap_err().starts_with("kernel BTF"));
        // The running kernel's BTF with one field name broken: refused,
        // naming the entry. Skipped where the kernel has no BTF.
        let Ok(raw) = std::fs::read("/sys/kernel/btf/vmlinux") else {
            eprintln!("no kernel BTF; skipped");
            return;
        };
        let pat = b"\0d_sb\0";
        let i = raw
            .windows(pat.len())
            .position(|w| w == pat)
            .expect("d_sb in the kernel's BTF strings");
        let mut bad = raw.clone();
        bad[i + 4] = b'X';
        let e = resolve_koff(&bad).unwrap_err();
        assert!(e.contains("kernel layout entries unresolved"), "{e}");
        assert!(e.contains(r#"Field("dentry", "d_sb")"#), "{e}");
    }
}
