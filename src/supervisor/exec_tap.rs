//! Off-path decoder for the exec channel (design §6.2): turns the bytes the
//! exec proxy forwards into `exec.*` events and terminal recordings.
//!
//! The proxy hands every chunk here with a non-blocking send *before* it
//! forwards it, so for one connection the decoder sees both directions in
//! causal order (the guest's `hello_ack` always precedes the host's first v2
//! frame). A chunk that cannot be queued is dropped and counted; the
//! connection is then no longer decoded (its framing can't be trusted), but it
//! keeps being forwarded untouched.
//!
//! Only metadata leaves this module: command, arguments, working directory,
//! environment *names*, pids, exit codes, filesystem op + path, byte counts.
//! Environment values are taught to the redactor, never recorded. PTY output is
//! recorded only through the streaming redactor, and only when terminal
//! recording is on. Stdin is counted, never stored.

use nanosb_monitor::{kind, PtyLogWriter, RawEvent, RecorderHandle, Source, StreamRedactor};
use nanosb_protocol::exec_v2::{self, Decoder};
use serde_json::Value;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, Receiver, RecvTimeoutError, SyncSender, TryRecvError};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// Same limit the exec channel itself enforces on a v1 frame.
const MAX_V1_FRAME: usize = 64 * 1024 * 1024;
const QUEUE: usize = 1024;
const TICK: Duration = Duration::from_secs(1);
/// While data flows the decoder polls the queue every [`POLL`] instead of
/// blocking on it: a receiver that is not parked costs the sender (the
/// proxy's hot path) no wake-up. After [`POLLS`] empty polls it blocks
/// again (an idle sandbox costs nothing).
const POLL: Duration = Duration::from_millis(1);
const POLLS: u32 = 50;
const SESSION_LOG_BYTES: u64 = nanosb_monitor::DEFAULT_PTY_SESSION_BYTES;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// Client (host) to guest.
    ToGuest,
    /// Guest to client.
    ToHost,
}

enum Msg {
    Open { conn: u64, client_pid: Option<i32> },
    Data { conn: u64, dir: Dir, bytes: Vec<u8> },
    Close { conn: u64 },
}

/// The proxy's handle: cheap to clone, never blocks.
#[derive(Clone)]
pub struct ExecTap {
    tx: SyncSender<Msg>,
    dropped: Arc<AtomicU64>,
}

impl ExecTap {
    pub fn open(&self, conn: u64, client_pid: Option<i32>) {
        let _ = self.tx.try_send(Msg::Open { conn, client_pid });
    }

    pub fn data(&self, conn: u64, dir: Dir, bytes: &[u8]) {
        let msg = Msg::Data {
            conn,
            dir,
            bytes: bytes.to_vec(),
        };
        if self.tx.try_send(msg).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
            // Tell the decoder this connection lost a chunk. If even this
            // cannot be queued, the decoder notices the gap from `dropped`.
            let _ = self.tx.try_send(Msg::Data {
                conn,
                dir,
                bytes: Vec::new(),
            });
        }
    }

    pub fn close(&self, conn: u64) {
        let _ = self.tx.try_send(Msg::Close { conn });
    }
}

/// Starts the decoder thread. `pty_dir`: where terminal recordings go, or
/// `None` when terminal recording is off.
pub fn start(
    recorder: RecorderHandle,
    pty_dir: Option<PathBuf>,
    record_exec: bool,
) -> (ExecTap, JoinHandle<()>) {
    let (tx, rx) = sync_channel(QUEUE);
    let dropped = Arc::new(AtomicU64::new(0));
    let tap = ExecTap {
        tx,
        dropped: dropped.clone(),
    };
    let thread = std::thread::Builder::new()
        .name("activity-exec".into())
        .spawn(move || run(rx, Rec::new(recorder, record_exec), pty_dir, dropped))
        .expect("spawn exec tap thread");
    (tap, thread)
}

/// The recorder as the decoder sees it. With `exec` off, `exec.*` events are
/// dropped here, while terminal chunks (`pty.*`) and sensor events still go
/// through: terminal recording needs the decoder even when exec events are off.
struct Rec {
    inner: RecorderHandle,
    exec: bool,
}

impl Rec {
    fn new(inner: RecorderHandle, exec: bool) -> Self {
        Self { inner, exec }
    }

    fn record(&self, e: RawEvent) {
        if self.exec || e.src() != Source::Exec {
            self.inner.record(e);
        }
    }

    fn redactor(&self) -> &Arc<nanosb_monitor::Redactor> {
        self.inner.redactor()
    }
}

/// One direction's framing state.
#[derive(Default)]
struct Stream {
    v1: Vec<u8>,
    v2: Decoder,
}

struct Conn {
    to_guest: Stream,
    to_host: Stream,
    v2: bool,
    /// Lost a chunk: framing no longer trusted, stop decoding.
    desync: bool,
    tty: bool,
    stdin_bytes: u64,
    stdout_bytes: u64,
    stderr_bytes: u64,
    started: Instant,
    pty: Option<(PtyLogWriter, StreamRedactor)>,
    pty_pending: u64,
    session: String,
}

fn new_conn(conn: u64) -> Conn {
    Conn {
        to_guest: Stream::default(),
        to_host: Stream::default(),
        v2: false,
        desync: false,
        tty: false,
        stdin_bytes: 0,
        stdout_bytes: 0,
        stderr_bytes: 0,
        started: Instant::now(),
        pty: None,
        pty_pending: 0,
        session: format!("exec-{conn}"),
    }
}

/// One connection decoded in the caller's thread, by the same code the tap
/// thread runs (used by the parser fuzz target, `fuzz/fuzz_targets/exec_tap.rs`).
pub struct SyncConn {
    c: Conn,
    conn: u64,
    pty_dir: Option<PathBuf>,
}

impl SyncConn {
    pub fn open(conn: u64, recorder: &RecorderHandle, pty_dir: Option<PathBuf>) -> Self {
        Rec::new(recorder.clone(), true).record(ev(kind::EXEC_SESSION_OPEN, conn));
        Self {
            c: new_conn(conn),
            conn,
            pty_dir,
        }
    }

    pub fn data(&mut self, dir: Dir, bytes: &[u8], recorder: &RecorderHandle) {
        let recorder = &Rec::new(recorder.clone(), true);
        if !self.c.desync && !bytes.is_empty() {
            feed(
                &mut self.c,
                self.conn,
                dir,
                bytes,
                recorder,
                self.pty_dir.as_deref(),
            );
        }
    }

    pub fn close(self, recorder: &RecorderHandle) {
        let recorder = &Rec::new(recorder.clone(), true);
        finish(self.c, self.conn, recorder);
    }
}

fn ev(k: &'static str, conn: u64) -> RawEvent {
    RawEvent::new(Source::Exec, k).field("conn", conn)
}

fn run(rx: Receiver<Msg>, recorder: Rec, pty_dir: Option<PathBuf>, dropped: Arc<AtomicU64>) {
    let mut conns: HashMap<u64, Conn> = HashMap::new();
    let mut last_tick = Instant::now();
    let mut reported_drops = 0u64;
    let mut empty = POLLS;
    loop {
        let msg = next_msg(&rx, &mut empty);
        match msg {
            Ok(Msg::Open { conn, client_pid }) => {
                let mut e = ev(kind::EXEC_SESSION_OPEN, conn);
                if let Some(pid) = client_pid {
                    // A hint: pids are reused and macOS gives it best-effort.
                    e = e.field("client_pid", pid);
                }
                recorder.record(e);
                conns.insert(conn, new_conn(conn));
            }
            Ok(Msg::Data { conn, dir, bytes }) => {
                let Some(c) = conns.get_mut(&conn) else {
                    continue;
                };
                if c.desync {
                    continue;
                }
                if bytes.is_empty() {
                    c.desync = true;
                    recorder.record(
                        RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                            .field("source", "exec")
                            .field("conn", conn)
                            .field("reason", "queue_full"),
                    );
                    continue;
                }
                feed(c, conn, dir, &bytes, &recorder, pty_dir.as_deref());
            }
            Ok(Msg::Close { conn }) => {
                if let Some(c) = conns.remove(&conn) {
                    finish(c, conn, &recorder);
                }
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if last_tick.elapsed() >= TICK {
            last_tick = Instant::now();
            for (conn, c) in conns.iter_mut() {
                index(c, *conn, &recorder);
            }
            let d = dropped.load(Ordering::Relaxed);
            if d > reported_drops {
                recorder.record(
                    RawEvent::new(Source::Sensor, kind::SENSOR_LOST)
                        .field("source", "exec")
                        .field("count", d - reported_drops),
                );
                reported_drops = d;
            }
        }
    }
    for (conn, c) in conns.drain() {
        finish(c, conn, &recorder);
    }
}

/// The next message: polled while data flows, else a blocking wait of at
/// most [`TICK`]. `Err(Timeout)` also for an empty poll.
fn next_msg(rx: &Receiver<Msg>, empty: &mut u32) -> Result<Msg, RecvTimeoutError> {
    match rx.try_recv() {
        Ok(m) => {
            *empty = 0;
            Ok(m)
        }
        Err(TryRecvError::Disconnected) => Err(RecvTimeoutError::Disconnected),
        Err(TryRecvError::Empty) if *empty < POLLS => {
            *empty += 1;
            std::thread::sleep(POLL);
            Err(RecvTimeoutError::Timeout)
        }
        Err(TryRecvError::Empty) => {
            let m = rx.recv_timeout(TICK);
            if m.is_ok() {
                *empty = 0;
            }
            m
        }
    }
}

/// One `pty.chunk` index event per connection per tick, not one per frame.
fn index(c: &mut Conn, conn: u64, recorder: &Rec) {
    if c.pty_pending > 0 {
        recorder.record(
            RawEvent::new(Source::Pty, kind::PTY_CHUNK)
                .field("session", c.session.as_str())
                .field("conn", conn)
                .field("bytes", std::mem::take(&mut c.pty_pending)),
        );
    }
}

fn finish(mut c: Conn, conn: u64, recorder: &Rec) {
    if let Some((mut log, redactor)) = c.pty.take() {
        let _ = log.append(redactor.finish());
    }
    index(&mut c, conn, recorder);
    recorder.record(
        ev(kind::EXEC_SESSION_CLOSE, conn)
            .field("stdin_bytes", c.stdin_bytes)
            .field("stdout_bytes", c.stdout_bytes)
            .field("stderr_bytes", c.stderr_bytes)
            .field("duration_ms", c.started.elapsed().as_millis() as u64)
            .field("decoded", !c.desync),
    );
}

fn feed(
    c: &mut Conn,
    conn: u64,
    dir: Dir,
    bytes: &[u8],
    recorder: &Rec,
    pty_dir: Option<&std::path::Path>,
) {
    let v2 = c.v2;
    let stream = match dir {
        Dir::ToGuest => &mut c.to_guest,
        Dir::ToHost => &mut c.to_host,
    };
    if v2 {
        stream.v2.push(bytes);
    } else {
        stream.v1.extend_from_slice(bytes);
    }
    loop {
        // The mode can flip mid-chunk (hello_ack), so re-read it each frame.
        let frame = if c.v2 {
            let s = match dir {
                Dir::ToGuest => &mut c.to_guest,
                Dir::ToHost => &mut c.to_host,
            };
            // Bytes queued in v1 before the switch belong to v2 frames.
            if !s.v1.is_empty() {
                let pending = std::mem::take(&mut s.v1);
                s.v2.push(&pending);
            }
            match s.v2.next_frame() {
                Ok(Some(f)) => Frame::V2(f.kind, f.payload),
                Ok(None) => return,
                Err(exec_v2::DecodeError::TooLarge { kind: k, len }) => {
                    recorder.record(
                        ev(kind::EXEC_FRAME_OVERSIZE, conn)
                            .field("frame_kind", k)
                            .field("len", len as u64),
                    );
                    c.desync = true;
                    return;
                }
            }
        } else {
            let s = match dir {
                Dir::ToGuest => &mut c.to_guest,
                Dir::ToHost => &mut c.to_host,
            };
            if s.v1.len() < 4 {
                return;
            }
            let len = u32::from_le_bytes([s.v1[0], s.v1[1], s.v1[2], s.v1[3]]) as usize;
            if len > MAX_V1_FRAME {
                recorder.record(ev(kind::EXEC_FRAME_OVERSIZE, conn).field("len", len as u64));
                c.desync = true;
                return;
            }
            if s.v1.len() < 4 + len {
                return;
            }
            let body: Vec<u8> = s.v1[4..4 + len].to_vec();
            s.v1.drain(..4 + len);
            Frame::V1(body)
        };
        handle(c, conn, dir, frame, recorder, pty_dir);
        if c.desync {
            return;
        }
    }
}

enum Frame {
    V1(Vec<u8>),
    V2(u8, Vec<u8>),
}

fn handle(
    c: &mut Conn,
    conn: u64,
    dir: Dir,
    frame: Frame,
    recorder: &Rec,
    pty_dir: Option<&std::path::Path>,
) {
    use exec_v2::kind as k;
    match (dir, frame) {
        // ---- v1: JSON frames -------------------------------------------------
        (Dir::ToGuest, Frame::V1(body)) => {
            let Ok(v) = serde_json::from_slice::<Value>(&body) else {
                return;
            };
            match v.get("type").and_then(Value::as_str) {
                None if v.get("command").is_some() => request(c, conn, &v, None, recorder, pty_dir),
                Some("stdin") => {
                    let n = v.get("data").and_then(Value::as_str).map_or(0, str::len);
                    c.stdin_bytes += n as u64;
                }
                Some(t) if t.starts_with("fs_") => fs(conn, &v, recorder),
                _ => {} // hello, resize, signal, kill, stdin_close
            }
        }
        (Dir::ToHost, Frame::V1(body)) => {
            let Ok(v) = serde_json::from_slice::<Value>(&body) else {
                return;
            };
            match v.get("type").and_then(Value::as_str) {
                Some("hello_ack") if v.get("version").and_then(Value::as_u64) == Some(2) => {
                    c.v2 = true;
                }
                Some("started") => started(conn, &v, recorder),
                Some("stdout") => {
                    let data = v.get("data").and_then(Value::as_str).unwrap_or("");
                    c.stdout_bytes += data.len() as u64;
                    output(c, data.as_bytes());
                }
                Some("stderr") => {
                    let data = v.get("data").and_then(Value::as_str).unwrap_or("");
                    c.stderr_bytes += data.len() as u64;
                }
                Some("exit") => exited(conn, &v, recorder),
                _ => {}
            }
        }
        // ---- v2: typed frames ------------------------------------------------
        (Dir::ToGuest, Frame::V2(kind, payload)) => match kind {
            k::REQ => {
                if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                    request(c, conn, &v, None, recorder, pty_dir);
                }
            }
            k::SESSION_OPEN => {
                if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                    if let Some(req) = v.get("request") {
                        request(c, conn, req, Some("open"), recorder, pty_dir);
                    }
                }
            }
            k::SESSION_ATTACH => {
                recorder.record(ev(kind::EXEC_SESSION_OPEN, conn).field("op", "attach"));
            }
            k::SESSION_CLOSE => {
                recorder.record(ev(kind::EXEC_SESSION_CLOSE, conn).field("op", "close"));
            }
            k::STDIN => c.stdin_bytes += payload.len() as u64,
            k::FS_REQ => {
                if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                    fs(conn, &v, recorder);
                }
            }
            _ => {}
        },
        (Dir::ToHost, Frame::V2(kind, payload)) => match kind {
            k::STARTED => {
                if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                    started(conn, &v, recorder);
                }
            }
            k::STDOUT => {
                c.stdout_bytes += payload.len() as u64;
                output(c, &payload);
            }
            k::STDERR => c.stderr_bytes += payload.len() as u64,
            k::EXIT => {
                if let Ok(v) = serde_json::from_slice::<Value>(&payload) {
                    exited(conn, &v, recorder);
                }
            }
            _ => {}
        },
    }
}

fn request(
    c: &mut Conn,
    conn: u64,
    v: &Value,
    session: Option<&str>,
    recorder: &Rec,
    pty_dir: Option<&std::path::Path>,
) {
    let redactor = recorder.redactor();
    let mut env_names: Vec<String> = Vec::new();
    if let Some(env) = v.get("env").and_then(Value::as_object) {
        for (name, value) in env {
            // Values seed the redactor (so later output is redacted) and are
            // never recorded.
            if let Some(value) = value.as_str() {
                redactor.add_env(name, value);
            }
            env_names.push(name.clone());
        }
    }
    env_names.sort();
    let command = v.get("command").and_then(Value::as_str).unwrap_or("");
    let mut argv = vec![Value::from(command)];
    if let Some(args) = v.get("args").and_then(Value::as_array) {
        argv.extend(args.iter().cloned());
    }
    c.tty = v.get("tty").and_then(Value::as_bool).unwrap_or(false);
    let mut e = ev(kind::EXEC_REQUEST, conn)
        .field("channel", "exec")
        .field("argv", argv)
        .field(
            "shell",
            v.get("shell").and_then(Value::as_bool).unwrap_or(false),
        )
        .field("tty", c.tty)
        .field("env_names", env_names);
    for key in ["cwd", "user"] {
        if let Some(s) = v.get(key).and_then(Value::as_str) {
            e = e.field(if key == "cwd" { "cwd" } else { "user" }, s);
        }
    }
    for key in ["workload_user", "agent_identity"] {
        if let Some(w) = v.get(key).and_then(Value::as_bool) {
            e = e.field(key, w);
        }
    }
    if let Some(s) = session {
        e = e.field("session", s);
    }
    recorder.record(e);
    if c.tty && c.pty.is_none() {
        if let Some(dir) = pty_dir {
            if let Ok(log) = PtyLogWriter::open(dir, &c.session, SESSION_LOG_BYTES) {
                c.pty = Some((log, recorder.redactor().stream()));
            }
        }
    }
}

fn output(c: &mut Conn, bytes: &[u8]) {
    if let Some((log, redactor)) = c.pty.as_mut() {
        let _ = log.append(redactor.push(bytes));
        c.pty_pending += bytes.len() as u64;
    }
}

fn started(conn: u64, v: &Value, recorder: &Rec) {
    let mut e = ev(kind::EXEC_STARTED, conn);
    // The guest agent reports pid 0 when it does not disclose the pid.
    if let Some(pid) = v.get("pid").and_then(Value::as_u64).filter(|p| *p > 0) {
        e = e.field("pid", pid);
    }
    recorder.record(e);
}

fn exited(conn: u64, v: &Value, recorder: &Rec) {
    let mut e = ev(kind::EXEC_EXIT, conn).field("channel", "exec");
    if let Some(code) = v.get("code").and_then(Value::as_i64) {
        e = e.field("code", code);
    }
    recorder.record(e);
}

fn fs(conn: u64, v: &Value, recorder: &Rec) {
    let op = v
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or("fs")
        .trim_start_matches("fs_")
        .to_owned();
    let mut e = ev(kind::EXEC_FS, conn).field("op", op);
    for key in ["path", "from", "to", "src", "dst"] {
        if let Some(p) = v.get(key).and_then(Value::as_str) {
            e = e.field(
                match key {
                    "from" | "src" => "path",
                    "to" | "dst" => "to",
                    _ => "path",
                },
                p,
            );
        }
    }
    recorder.record(e);
}

/// Best-effort pid of the process on the other end of a unix socket.
#[cfg(unix)]
pub fn peer_pid(s: &std::os::unix::net::UnixStream) -> Option<i32> {
    use std::os::fd::AsRawFd;
    let fd = s.as_raw_fd();
    #[cfg(target_os = "macos")]
    {
        const SOL_LOCAL: libc::c_int = 0;
        const LOCAL_PEERPID: libc::c_int = 0x002;
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: valid fd, out-pointer and length for this option.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                SOL_LOCAL,
                LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut len,
            )
        };
        (rc == 0 && pid > 0).then_some(pid)
    }
    #[cfg(target_os = "linux")]
    {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        // SAFETY: valid fd, out-pointer and length for SO_PEERCRED.
        let rc = unsafe {
            libc::getsockopt(
                fd,
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                (&mut cred as *mut libc::ucred).cast(),
                &mut len,
            )
        };
        (rc == 0 && cred.pid > 0).then_some(cred.pid)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = fd;
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_monitor::{
        ActivityReader, ActivityWriter, Recorder, RecorderOptions, Redactor, WriterOptions,
    };
    use serde_json::json;

    fn v1(v: Value) -> Vec<u8> {
        let body = serde_json::to_vec(&v).unwrap();
        let mut f = (body.len() as u32).to_le_bytes().to_vec();
        f.extend(body);
        f
    }

    struct Harness {
        dir: tempfile::TempDir,
        recorder: Option<Recorder>,
        tap: Option<ExecTap>,
        thread: Option<JoinHandle<()>>,
    }

    impl Harness {
        fn new(pty: bool) -> Self {
            Self::with_exec(pty, true)
        }
        fn with_exec(pty: bool, exec: bool) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let (recorder, handle) = Recorder::start(
                ActivityWriter::open(dir.path(), WriterOptions::default()).unwrap(),
                Arc::new(Redactor::with_random_key()),
                RecorderOptions::default(),
            );
            let (tap, thread) = start(handle, pty.then(|| dir.path().to_path_buf()), exec);
            Self {
                dir,
                recorder: Some(recorder),
                tap: Some(tap),
                thread: Some(thread),
            }
        }
        fn tap(&self) -> &ExecTap {
            self.tap.as_ref().unwrap()
        }
        /// Stops the decoder and returns (kinds, events, all stored bytes).
        fn finish(mut self) -> (Vec<String>, Vec<nanosb_monitor::StoredEvent>, String) {
            drop(self.tap.take());
            self.thread.take().unwrap().join().unwrap();
            self.recorder.take().unwrap().shutdown().unwrap();
            let evs: Vec<_> = ActivityReader::open(self.dir.path())
                .unwrap()
                .iter_from(0)
                .map(|e| e.unwrap())
                .collect();
            let mut all = String::new();
            for e in std::fs::read_dir(self.dir.path()).unwrap() {
                all.push_str(&String::from_utf8_lossy(
                    &std::fs::read(e.unwrap().path()).unwrap(),
                ));
            }
            (evs.iter().map(|e| e.kind.clone()).collect(), evs, all)
        }
    }

    #[test]
    fn v1_command_is_recorded_with_env_names_only() {
        let h = Harness::new(false);
        h.tap().open(1, Some(4242));
        let req = v1(
            json!({"command":"git","args":["push","origin"],"cwd":"/work",
            "env":{"GITHUB_TOKEN":"ghp_SECRETSECRETSECRET123","LANG":"C"},"shell":false,"tty":false}),
        );
        // Split mid-frame to prove reassembly.
        h.tap().data(1, Dir::ToGuest, &req[..7]);
        h.tap().data(1, Dir::ToGuest, &req[7..]);
        h.tap()
            .data(1, Dir::ToHost, &v1(json!({"type":"started","pid":77})));
        h.tap().data(
            1,
            Dir::ToHost,
            &v1(json!({"type":"stdout","data":"token ghp_SECRETSECRETSECRET123\n"})),
        );
        h.tap()
            .data(1, Dir::ToHost, &v1(json!({"type":"exit","code":0})));
        h.tap().close(1);
        let (kinds, evs, all) = h.finish();
        assert_eq!(
            kinds,
            [
                "exec.session.open",
                "exec.request",
                "exec.started",
                "exec.exit",
                "exec.session.close"
            ]
        );
        let req = &evs[1];
        assert_eq!(req.fields["argv"], json!(["git", "push", "origin"]));
        assert_eq!(req.fields["env_names"], json!(["GITHUB_TOKEN", "LANG"]));
        assert_eq!(req.fields["cwd"], "/work");
        assert_eq!(evs[0].fields["client_pid"], 4242);
        assert_eq!(evs[2].fields["pid"], 77);
        assert!(!all.contains("ghp_SECRET"), "env value leaked");
        assert_eq!(evs[4].fields["stdout_bytes"], 32);
    }

    #[test]
    fn v2_negotiation_then_pty_session_is_recorded_redacted() {
        let h = Harness::new(true);
        h.tap().open(2, None);
        h.tap().data(
            2,
            Dir::ToGuest,
            &v1(json!({"type":"hello","versions":[2,1]})),
        );
        h.tap()
            .data(2, Dir::ToHost, &v1(json!({"type":"hello_ack","version":2})));
        let req = json!({"command":"claude","args":[],"tty":true,"cols":80,"rows":24,
            "env":{"ANTHROPIC_API_KEY":"sk-ant-api03-SECRETSECRETSECRET"}});
        h.tap().data(
            2,
            Dir::ToGuest,
            &exec_v2::encode_json(
                exec_v2::kind::SESSION_OPEN,
                &json!({"request": req, "policy": {"mode":"keep"}}),
            ),
        );
        h.tap().data(
            2,
            Dir::ToGuest,
            &exec_v2::encode(exec_v2::kind::STDIN, b"rm -rf /tmp/x\r"),
        );
        h.tap().data(
            2,
            Dir::ToHost,
            &exec_v2::encode_json(exec_v2::kind::STARTED, &json!({"pid":9})),
        );
        h.tap().data(
            2,
            Dir::ToHost,
            &exec_v2::encode(
                exec_v2::kind::STDOUT,
                b"key is sk-ant-api03-SECRETSECRETSECRET ok\r\n",
            ),
        );
        h.tap().data(
            2,
            Dir::ToHost,
            &exec_v2::encode_json(exec_v2::kind::EXIT, &json!({"code":3})),
        );
        h.tap().close(2);
        let (kinds, evs, all) = h.finish();
        assert!(kinds.contains(&"exec.request".to_string()), "{kinds:?}");
        assert!(kinds.contains(&"pty.chunk".to_string()), "{kinds:?}");
        let req = evs.iter().find(|e| e.kind == "exec.request").unwrap();
        assert_eq!(req.fields["session"], "open");
        assert_eq!(req.fields["tty"], true);
        let exit = evs.iter().find(|e| e.kind == "exec.exit").unwrap();
        assert_eq!(exit.fields["code"], 3);
        let close = evs.iter().find(|e| e.kind == "exec.session.close").unwrap();
        assert_eq!(close.fields["stdin_bytes"], 14);
        assert!(all.contains(" ok"), "pty output recorded");
        assert!(!all.contains("sk-ant-api03-SECRET"), "{all}");
        assert!(!all.contains("rm -rf"), "stdin must never be stored");
    }

    #[test]
    fn exec_off_records_no_exec_events_but_pty_still_records() {
        let h = Harness::with_exec(true, false);
        h.tap().open(1, None);
        let req = v1(json!({"command":"sh","shell":true,"tty":true}));
        h.tap().data(1, Dir::ToGuest, &req);
        h.tap()
            .data(1, Dir::ToHost, &v1(json!({"type":"started","pid":5})));
        h.tap()
            .data(1, Dir::ToHost, &v1(json!({"type":"stdout","data":"hi\n"})));
        h.tap()
            .data(1, Dir::ToHost, &v1(json!({"type":"exit","code":0})));
        h.tap().close(1);
        let (kinds, _evs, all) = h.finish();
        assert!(
            !kinds.iter().any(|k| k.starts_with("exec.")),
            "no exec events: {kinds:?}"
        );
        assert!(kinds.contains(&"pty.chunk".to_string()), "{kinds:?}");
        assert!(all.contains("hi"), "terminal output still recorded");
    }

    #[test]
    fn fs_requests_and_oversize_frames() {
        let h = Harness::new(false);
        h.tap().open(3, None);
        h.tap().data(
            3,
            Dir::ToGuest,
            &v1(json!({"type":"fs_write","path":"/home/developer/.bashrc","data_base64":"eA=="})),
        );
        let mut huge = ((MAX_V1_FRAME + 1) as u32).to_le_bytes().to_vec();
        huge.extend([0u8; 8]);
        h.tap().data(3, Dir::ToGuest, &huge);
        // After an oversized frame the connection is not decoded any more.
        h.tap().data(3, Dir::ToGuest, &v1(json!({"command":"ls"})));
        h.tap().close(3);
        let (kinds, evs, _) = h.finish();
        let fs = evs.iter().find(|e| e.kind == "exec.fs").unwrap();
        assert_eq!(
            (fs.fields["op"].as_str(), fs.fields["path"].as_str()),
            (Some("write"), Some("/home/developer/.bashrc"))
        );
        assert!(kinds.contains(&"exec.frame_oversize".to_string()));
        assert!(!kinds.contains(&"exec.request".to_string()));
        assert_eq!(evs.last().unwrap().fields["decoded"], false);
    }

    #[test]
    fn a_dropped_chunk_stops_decoding_but_is_reported() {
        let h = Harness::new(false);
        h.tap().open(4, None);
        h.tap().data(4, Dir::ToGuest, &[]); // what `data` sends after a drop
        h.tap().data(4, Dir::ToGuest, &v1(json!({"command":"ls"})));
        h.tap().close(4);
        let (kinds, _, _) = h.finish();
        assert!(kinds.contains(&"sensor.lost".to_string()));
        assert!(!kinds.contains(&"exec.request".to_string()));
    }

    #[test]
    fn sync_conn_decodes_like_the_tap_thread() {
        let dir = tempfile::tempdir().unwrap();
        let (recorder, handle) = Recorder::start(
            ActivityWriter::open(dir.path(), WriterOptions::default()).unwrap(),
            Arc::new(Redactor::with_random_key()),
            RecorderOptions::default(),
        );
        let req = v1(json!({"command":"ls","args":["-la"],"shell":false,"tty":false}));
        let mut c = SyncConn::open(9, &handle, None);
        c.data(Dir::ToGuest, &req[..5], &handle);
        c.data(Dir::ToGuest, &req[5..], &handle);
        c.data(Dir::ToHost, &v1(json!({"type":"exit","code":2})), &handle);
        c.close(&handle);
        drop(handle);
        recorder.shutdown().unwrap();
        let evs: Vec<_> = ActivityReader::open(dir.path())
            .unwrap()
            .iter_from(0)
            .map(Result::unwrap)
            .filter(|e| e.kind.starts_with("exec."))
            .collect();
        let kinds: Vec<&str> = evs.iter().map(|e| e.kind.as_str()).collect();
        assert_eq!(
            kinds,
            [
                "exec.session.open",
                "exec.request",
                "exec.exit",
                "exec.session.close"
            ]
        );
        assert_eq!(evs[1].fields["argv"], json!(["ls", "-la"]));
        assert_eq!(evs[2].fields["code"], 2);
    }

    #[test]
    fn an_undisclosed_pid_zero_is_not_recorded() {
        let h = Harness::new(false);
        h.tap().open(5, None);
        h.tap()
            .data(5, Dir::ToHost, &v1(json!({"type":"started","pid":0})));
        h.tap().close(5);
        let (_, evs, _) = h.finish();
        let started = evs.iter().find(|e| e.kind == "exec.started").unwrap();
        assert!(!started.fields.contains_key("pid"), "{started:?}");
    }

    #[test]
    fn garbage_never_panics() {
        let h = Harness::new(true);
        let mut x = 0x2545_f491_4f6c_dd1du64;
        for conn in 0..40u64 {
            h.tap().open(conn, None);
            for _ in 0..50 {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                let len = (x % 300) as usize;
                let bytes: Vec<u8> = (0..len).map(|i| (x >> (i % 56)) as u8).collect();
                let dir = if x & 1 == 0 {
                    Dir::ToGuest
                } else {
                    Dir::ToHost
                };
                h.tap().data(conn, dir, &bytes);
            }
            h.tap().close(conn);
        }
        let _ = h.finish();
    }
}
