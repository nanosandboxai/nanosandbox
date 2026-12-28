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

use crate::identity::{self, FsIds};
use crate::proto::ExecRequest;
use crate::wire::{OutStream, Writer};

/// Output kept per persistent session for replay on re-attach.
pub const RING_BYTES: usize = 1 << 20;
/// PTY / pipe read size.
const READ_CHUNK: usize = 64 * 1024;
/// After the child exits, how long to wait for its output to drain before
/// reporting `exit` (background children can keep the pipes open forever).
const DRAIN_GRACE: Duration = Duration::from_millis(200);
/// How long a session's input waits before it is offered again to a program
/// that did not take it.
const INPUT_RETRY: Duration = Duration::from_millis(10);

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
    exited_at: Option<Instant>,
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
            exited_at: None,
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
        self.exited_at = Some(Instant::now());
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

    pub fn exited_at(&self) -> Option<Instant> {
        self.exited_at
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
    /// The attachment of a session that may drive it: [`FIRST_ATTACHMENT`],
    /// and one more with each client that attaches. Held only for what never
    /// waits, and locked after `sink`, never before it.
    attachment: Mutex<u64>,
    done: Arc<AtomicBool>,
}

/// The attachment of the client that opened a session.
pub const FIRST_ATTACHMENT: u64 = 0;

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

        // Input of a session is written without waiting, see `write_attached`.
        let session = {
            let sink = sink.lock().unwrap_or_else(|p| p.into_inner());
            sink.ring.is_some()
        };
        // Until it has started.
        let _may = crate::quiet::may(&req.quiet_word)?;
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

        let ids = identity::for_request(req.workload_user, req.agent_identity)?;
        // The PTY and the pipes belong to the user too, so the command can
        // open them again (`/dev/stdout`, `$(tty)`). Held until the spawn.
        let fs_ids = FsIds::enter(ids)?;
        let mut pty: Option<(OwnedFd, OwnedFd)> = None;
        if req.tty {
            let (master, slave) = openpty(req.cols.max(1), req.rows.max(1))?;
            if session {
                set_nonblocking(master.as_raw_fd())?;
            }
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
        if let Some(ids) = ids {
            drop_to(&mut cmd, ids);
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
        drop(fs_ids);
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
            if let Some(s) = stdin.as_ref().filter(|_| session) {
                set_nonblocking(s.as_raw_fd())?;
            }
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
            attachment: Mutex::new(FIRST_ATTACHMENT),
            done,
        }))
    }

    /// Give the session to another client with `attach`, and return the number of
    /// its attachment. The older client's input ends before `attach`, so before the
    /// new one knows that it is attached, and goes on if that fails. The caller has
    /// `sink` locked all the while: one client attaches after the other.
    pub fn hand_over(&self, attach: impl FnOnce() -> Result<(), String>) -> Result<u64, String> {
        let current = || self.attachment.lock().unwrap_or_else(|p| p.into_inner());
        let mine = {
            let mut current = current();
            *current += 1;
            *current
        };
        attach().inspect_err(|_| *current() = mine - 1)?;
        Ok(mine)
    }

    /// Run `act` if `attachment` is the session's current one. No other client
    /// attaches meanwhile, so `act` must not wait for anything.
    pub fn if_attached<T>(&self, attachment: u64, act: impl FnOnce() -> T) -> Option<T> {
        let current = self.attachment.lock().unwrap_or_else(|p| p.into_inner());
        (*current == attachment).then(act)
    }

    /// Write input to a session as its `attachment`. Once another client has
    /// attached, what is left of `bytes` is dropped.
    pub fn write_attached(&self, attachment: u64, mut bytes: &[u8]) -> Result<(), String> {
        // As in `write_stdin`; the host knows them by these words.
        let what = match self.pty_master {
            Some(_) => "pty write",
            None => "stdin write",
        };
        while !bytes.is_empty() {
            match self.if_attached(attachment, || self.write_now(bytes)) {
                None => return Ok(()),
                Some(Ok(0)) => return Err(format!("{what}: nothing was taken")),
                Some(Ok(n)) => bytes = &bytes[n..],
                Some(Err(e)) if e.kind() == std::io::ErrorKind::Interrupted => {}
                // The program does not read now.
                Some(Err(e)) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(INPUT_RETRY)
                }
                Some(Err(e)) => return Err(format!("{what}: {e}")),
            }
        }
        Ok(())
    }

    /// Write as much of `bytes` as a session's program takes without waiting.
    /// Closed input takes everything, as in [`Self::write_stdin`].
    fn write_now(&self, bytes: &[u8]) -> std::io::Result<usize> {
        if let Some(m) = self.pty_master.as_ref() {
            write_fd(m.as_raw_fd(), bytes)
        } else {
            match &mut *self.stdin.lock().unwrap_or_else(|p| p.into_inner()) {
                Some(si) => si.write(bytes),
                None => Ok(bytes.len()),
            }
        }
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

/// Run `cmd` with the workload user's `ids`. std's `uid`/`gid` also clear
/// supplementary groups when dropping from root. HOME/USER/LOGNAME follow the
/// workload's (the init and `boot` set `KRUN_HOME`/`USER` in this agent's
/// environment); an explicit request env still wins because it is applied
/// afterwards.
fn drop_to(cmd: &mut std::process::Command, (uid, gid): identity::Ids) {
    use std::os::unix::process::CommandExt;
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

fn spawn_reader<R: Read + AsRawFd + Send + 'static>(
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
                // The PTY of a session shares its flags with the input's side.
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    wait_readable(src.as_raw_fd())
                }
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
        match write_fd(fd, &bytes[off..]) {
            Ok(0) => return Err(std::io::ErrorKind::WriteZero.into()),
            Ok(n) => off += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

fn write_fd(fd: RawFd, bytes: &[u8]) -> std::io::Result<usize> {
    let n = unsafe { libc::write(fd, bytes.as_ptr() as *const libc::c_void, bytes.len()) };
    usize::try_from(n).map_err(|_| std::io::Error::last_os_error())
}

fn set_nonblocking(fd: RawFd) -> Result<(), String> {
    let set = unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFL);
        flags >= 0 && libc::fcntl(fd, libc::F_SETFL, flags | libc::O_NONBLOCK) >= 0
    };
    if set {
        Ok(())
    } else {
        Err(format!(
            "session input: {}",
            std::io::Error::last_os_error()
        ))
    }
}

/// Wait until `fd` has something to read or has ended. An error shows in the
/// read that follows.
fn wait_readable(fd: RawFd) {
    let mut poll = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };
    unsafe { libc::poll(&mut poll, 1, -1) };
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
