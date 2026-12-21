//! A spawned command and where its output goes.
//!
//! Every command's output flows into a [`Sink`]. A plain exec's sink forwards
//! to its one connection. A persistent session's sink (TTY-8 #296) also keeps
//! the last [`RING_BYTES`] of output so a client that reconnects can catch up,
//! and survives its connection going away.

use std::collections::VecDeque;
use std::io::{Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanosb_protocol::Utf8Carry;

use crate::proto::ExecRequest;
use crate::wire::{OutStream, Writer};

/// Output kept per persistent session for replay on re-attach.
pub const RING_BYTES: usize = 1 << 20;
/// PTY / pipe read size.
const READ_CHUNK: usize = 64 * 1024;
/// After the child exits, how long to wait for its output to drain before
/// reporting `exit` (background children can keep the pipes open forever).
const DRAIN_GRACE: Duration = Duration::from_millis(200);

/// Byte ring holding the most recent output.
pub struct Ring {
    buf: VecDeque<u8>,
    cap: usize,
}

impl Ring {
    pub fn new(cap: usize) -> Self {
        Self {
            buf: VecDeque::with_capacity(cap.min(64 * 1024)),
            cap,
        }
    }

    pub fn push(&mut self, data: &[u8]) {
        if data.len() >= self.cap {
            self.buf.clear();
            self.buf.extend(&data[data.len() - self.cap..]);
            return;
        }
        let overflow = (self.buf.len() + data.len()).saturating_sub(self.cap);
        self.buf.drain(..overflow);
        self.buf.extend(data);
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    /// The last `n` bytes (or everything if fewer are kept).
    pub fn tail(&self, n: usize) -> Vec<u8> {
        let n = n.min(self.buf.len());
        self.buf.iter().skip(self.buf.len() - n).copied().collect()
    }
}

/// Where a command's output goes.
pub struct Sink {
    writer: Option<Writer>,
    ring: Option<Ring>,
    /// Total output bytes produced (stdout + stderr).
    offset: u64,
    carry_out: Utf8Carry,
    carry_err: Utf8Carry,
    exited: Option<i32>,
    detached_at: Option<Instant>,
}

impl Sink {
    /// Forward to `writer` only (plain exec).
    pub fn direct(writer: Writer) -> Self {
        Self {
            writer: Some(writer),
            ring: None,
            offset: 0,
            carry_out: Utf8Carry::new(),
            carry_err: Utf8Carry::new(),
            exited: None,
            detached_at: None,
        }
    }

    /// Forward to `writer` and keep a replay ring (persistent session).
    pub fn session(writer: Writer) -> Self {
        Self {
            ring: Some(Ring::new(RING_BYTES)),
            ..Self::direct(writer)
        }
    }

    pub fn emit(&mut self, stream: OutStream, data: &[u8]) {
        self.offset += data.len() as u64;
        if let Some(ring) = self.ring.as_mut() {
            ring.push(data);
        }
        if let Some(w) = self.writer.as_ref() {
            let carry = match stream {
                OutStream::Stdout => &mut self.carry_out,
                OutStream::Stderr => &mut self.carry_err,
            };
            if w.output(stream, data, carry).is_err() {
                self.lose_writer();
            }
        }
    }

    pub fn exit(&mut self, code: i32) {
        self.exited = Some(code);
        if let Some(w) = self.writer.as_ref() {
            if w.exit(code).is_err() {
                self.lose_writer();
            }
        }
    }

    fn lose_writer(&mut self) {
        self.writer = None;
        self.detached_at = Some(Instant::now());
    }

    /// Detach `writer` if it is the attached one.
    pub fn detach(&mut self, writer: &Writer) {
        if self.writer.as_ref().is_some_and(|w| w.same_conn(writer)) {
            self.lose_writer();
        }
    }

    /// Attach `writer`, replaying every byte after `since` still in the ring,
    /// then the exit code if the process already exited. The sink lock is held
    /// by the caller, so live output cannot interleave with the replay.
    pub fn attach(&mut self, writer: Writer, since: u64) -> Result<(), String> {
        if let Some(ring) = self.ring.as_ref() {
            let wanted = self.offset.saturating_sub(since) as usize;
            let replay = ring.tail(wanted);
            if !replay.is_empty() {
                writer.output(OutStream::Stdout, &replay, &mut Utf8Carry::new())?;
            }
        }
        if let Some(code) = self.exited {
            writer.exit(code)?;
        }
        self.writer = Some(writer);
        self.detached_at = None;
        Ok(())
    }

    pub fn offset(&self) -> u64 {
        self.offset
    }

    pub fn ring_start(&self) -> u64 {
        self.offset - self.ring.as_ref().map(|r| r.len() as u64).unwrap_or(0)
    }

    pub fn exited(&self) -> Option<i32> {
        self.exited
    }

    pub fn attached(&self) -> bool {
        self.writer.is_some()
    }

    pub fn detached_at(&self) -> Option<Instant> {
        self.detached_at
    }
}

/// A running (or finished) command.
pub struct Proc {
    pid: u32,
    tty: bool,
    stdin: Mutex<Option<std::process::ChildStdin>>,
    pty_master: Option<OwnedFd>,
    pub sink: Arc<Mutex<Sink>>,
    done: Arc<AtomicBool>,
}

impl Proc {
    /// Spawn `req`. `announce` runs right before the child is spawned (the
    /// host treats `started` as "will run exactly once" and stops retrying).
    pub fn spawn(
        req: ExecRequest,
        sink: Arc<Mutex<Sink>>,
        announce: impl FnOnce() -> Result<(), String>,
    ) -> Result<Arc<Proc>, String> {
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let (program, args) = if req.shell {
            (
                "/bin/sh".to_string(),
                vec!["-c".to_string(), req.command.clone()],
            )
        } else {
            (req.command.clone(), req.args.clone())
        };
        let mut cmd = Command::new(&program);
        cmd.args(&args);

        let parsed_limits = crate::parse_rlimits(&req.rlimits);
        if !parsed_limits.is_empty() {
            unsafe {
                cmd.pre_exec(move || {
                    for (resource, limit) in &parsed_limits {
                        if libc::setrlimit(*resource, limit) != 0 {
                            return Err(std::io::Error::last_os_error());
                        }
                    }
                    Ok(())
                });
            }
        }

        let mut pty: Option<(OwnedFd, OwnedFd)> = None;
        if req.tty {
            let (master, slave) = openpty(req.cols.max(1), req.rows.max(1))?;
            let dup = |fd: &OwnedFd| -> Result<Stdio, String> {
                fd.try_clone()
                    .map(Stdio::from)
                    .map_err(|e| format!("dup pty: {e}"))
            };
            cmd.stdin(dup(&slave)?);
            cmd.stdout(dup(&slave)?);
            cmd.stderr(dup(&slave)?);
            unsafe {
                cmd.pre_exec(|| {
                    if libc::setsid() < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    if libc::ioctl(0, libc::TIOCSCTTY, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            pty = Some((master, slave));
        } else {
            cmd.stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
        }
        // Before cwd/env: an explicit request env (e.g. HOME) still wins.
        if req.workload_user.unwrap_or_else(default_workload_user) {
            apply_workload_user(&mut cmd);
        }
        if let Some(cwd) = &req.cwd {
            cmd.current_dir(cwd);
        }
        for (k, v) in &req.env {
            cmd.env(k, v);
        }

        announce()?;
        let mut child = cmd
            .spawn()
            .map_err(|e| format!("spawn {}: {}", program, e))?;
        let pid = child.id();
        let readers = Arc::new(AtomicUsize::new(0));

        let mut stdin = None;
        let mut pty_master = None;
        if let Some((master, slave)) = pty {
            // The child owns its own copies of the slave now.
            drop(slave);
            let reader = master
                .try_clone()
                .map_err(|e| format!("dup pty master: {e}"))?;
            spawn_reader(
                std::fs::File::from(reader),
                OutStream::Stdout,
                &sink,
                &readers,
            );
            pty_master = Some(master);
        } else {
            stdin = child.stdin.take();
            if let Some(s) = child.stdout.take() {
                spawn_reader(s, OutStream::Stdout, &sink, &readers);
            }
            if let Some(s) = child.stderr.take() {
                spawn_reader(s, OutStream::Stderr, &sink, &readers);
            }
        }

        let done = Arc::new(AtomicBool::new(false));
        {
            let done = done.clone();
            let sink = sink.clone();
            let timeout = req.timeout_secs;
            let tty = req.tty;
            std::thread::spawn(move || {
                if timeout > 0 {
                    let deadline = Instant::now() + Duration::from_secs(timeout);
                    loop {
                        if let Ok(Some(_)) = child.try_wait() {
                            break;
                        }
                        if Instant::now() >= deadline {
                            kill_tree(pid, tty, libc::SIGKILL);
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(50));
                    }
                }
                let code = match child.wait() {
                    Ok(st) => st.code().unwrap_or(-1),
                    Err(_) => -1,
                };
                // Let the readers forward the tail of the output first, so the
                // host sees all output before `exit`.
                let drain_deadline = Instant::now() + DRAIN_GRACE;
                while readers.load(Ordering::Acquire) > 0 && Instant::now() < drain_deadline {
                    std::thread::sleep(Duration::from_millis(2));
                }
                sink.lock().unwrap_or_else(|p| p.into_inner()).exit(code);
                done.store(true, Ordering::Release);
            });
        }

        Ok(Arc::new(Proc {
            pid,
            tty: req.tty,
            stdin: Mutex::new(stdin),
            pty_master,
            sink,
            done,
        }))
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn is_finished(&self) -> bool {
        self.done.load(Ordering::Acquire)
    }

    pub fn write_stdin(&self, bytes: &[u8]) -> Result<(), String> {
        if let Some(m) = self.pty_master.as_ref() {
            write_all_fd(m.as_raw_fd(), bytes).map_err(|e| format!("pty write: {e}"))
        } else if let Some(si) = self
            .stdin
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .as_mut()
        {
            si.write_all(bytes)
                .and_then(|_| si.flush())
                .map_err(|e| format!("stdin write: {e}"))
        } else {
            Ok(())
        }
    }

    pub fn close_stdin(&self) {
        self.stdin.lock().unwrap_or_else(|p| p.into_inner()).take();
    }

    pub fn signal(&self, signal: i32) {
        unsafe { libc::kill(self.pid as i32, signal) };
    }

    /// SIGKILL the process (and, for a PTY session, its whole process group so
    /// no orphan keeps the PTY open).
    pub fn kill(&self) {
        if !self.is_finished() {
            kill_tree(self.pid, self.tty, libc::SIGKILL);
        }
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        if let Some(m) = self.pty_master.as_ref() {
            let ws = libc::winsize {
                ws_row: rows,
                ws_col: cols,
                ws_xpixel: 0,
                ws_ypixel: 0,
            };
            unsafe { libc::ioctl(m.as_raw_fd(), libc::TIOCSWINSZ, &ws) };
        }
    }
}

/// Run `cmd` as the sandbox's workload user when this agent is root and the
/// host recorded one. std's `uid`/`gid` also clear supplementary groups when
/// dropping from root. HOME/USER/LOGNAME follow the workload's (the init sets
/// them from `KRUN_HOME`/`USER` in this agent's environment); an explicit
/// request env still wins because it is applied afterwards.
/// The sandbox's workload user and whether Docker is on, read once, as early
/// as the agent starts (before the workload exists). Later changes to the
/// file are ignored (design §6.6 item 3; init also makes it root-owned).
struct Identity {
    ids: Option<(u32, u32)>,
    docker: bool,
}

static IDENTITY: std::sync::OnceLock<Identity> = std::sync::OnceLock::new();

fn read_identity(docker: bool) -> Identity {
    use exec_agent::workload_user::{parse_workload_user, WORKLOAD_USER_FILE};
    Identity {
        ids: std::fs::read_to_string(WORKLOAD_USER_FILE)
            .ok()
            .and_then(|body| parse_workload_user(&body)),
        docker,
    }
}

/// Call at agent start (and right after `boot` writes the user file).
pub fn load_identity(docker: bool) {
    let _ = IDENTITY.set(read_identity(docker));
}

fn identity() -> &'static Identity {
    IDENTITY.get_or_init(|| {
        let docker = std::env::var("NANOSB_DOCKER")
            .ok()
            .and_then(|d| serde_json::from_str::<runtime_config::DockerConfig>(&d).ok())
            .is_some_and(|d| d.enabled);
        read_identity(docker)
    })
}

/// A request that does not say whose identity to use runs as the workload
/// user when the sandbox has one and Docker is off: the agent is root in
/// every mode, but a client's effective uid must not change (design §6.6
/// item 1). Docker mode keeps root unless asked.
pub fn default_workload_user() -> bool {
    let id = identity();
    id.ids.is_some() && !id.docker
}

fn apply_workload_user(cmd: &mut std::process::Command) {
    use std::os::unix::process::CommandExt;
    if unsafe { libc::geteuid() } != 0 {
        return; // Already the workload user (or unprivileged): nothing to drop.
    }
    let Some((uid, gid)) = identity().ids else {
        return; // No workload user configured: run as root, like the workload.
    };
    cmd.uid(uid).gid(gid);
    if let Ok(home) = std::env::var("KRUN_HOME") {
        cmd.env("HOME", home);
    }
}

fn kill_tree(pid: u32, tty: bool, sig: i32) {
    unsafe {
        // A PTY child called setsid(), so its pgid is its pid.
        if !(tty && libc::kill(-(pid as i32), sig) == 0) {
            libc::kill(pid as i32, sig);
        }
    }
}

fn spawn_reader<R: Read + Send + 'static>(
    mut src: R,
    stream: OutStream,
    sink: &Arc<Mutex<Sink>>,
    live: &Arc<AtomicUsize>,
) {
    let sink = sink.clone();
    let live = live.clone();
    live.fetch_add(1, Ordering::AcqRel);
    std::thread::spawn(move || {
        let mut buf = vec![0u8; READ_CHUNK];
        loop {
            match src.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => sink
                    .lock()
                    .unwrap_or_else(|p| p.into_inner())
                    .emit(stream, &buf[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // EIO on a PTY master once the slave side is gone.
                Err(_) => break,
            }
        }
        live.fetch_sub(1, Ordering::AcqRel);
    });
}

fn write_all_fd(fd: RawFd, bytes: &[u8]) -> std::io::Result<()> {
    let mut off = 0;
    while off < bytes.len() {
        let n = unsafe {
            libc::write(
                fd,
                bytes[off..].as_ptr() as *const libc::c_void,
                bytes.len() - off,
            )
        };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(std::io::ErrorKind::WriteZero.into());
        }
        off += n as usize;
    }
    Ok(())
}

/// Allocate a pseudo-terminal pair sized `cols` x `rows`.
fn openpty(cols: u16, rows: u16) -> Result<(OwnedFd, OwnedFd), String> {
    let mut master: libc::c_int = -1;
    let mut slave: libc::c_int = -1;
    let ws = libc::winsize {
        ws_row: rows,
        ws_col: cols,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    let ret = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null(),
            &ws,
        )
    };
    if ret < 0 {
        return Err(format!("openpty: {}", std::io::Error::last_os_error()));
    }
    // SAFETY: openpty returned two fresh fds that we now own.
    unsafe { Ok((OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave))) }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_buffer_keeps_last_1mib() {
        let mut r = Ring::new(RING_BYTES);
        let data: Vec<u8> = (0..(RING_BYTES + 4096)).map(|i| (i % 251) as u8).collect();
        for chunk in data.chunks(3000) {
            r.push(chunk);
        }
        assert_eq!(r.len(), RING_BYTES);
        assert_eq!(r.tail(RING_BYTES), data[data.len() - RING_BYTES..]);
        // A single push larger than the ring keeps only its tail.
        let mut r = Ring::new(8);
        r.push(b"0123456789");
        assert_eq!(r.tail(100), b"23456789");
    }
}
