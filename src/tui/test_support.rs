//! Test-only helpers shared by the TUI transport tests: a fake in-guest exec
//! agent on a unix socket and a tiny latency histogram.
//!
//! The fake agent speaks the exec channel's v1 wire format (4-byte LE length
//! prefix + JSON body), so `connect_exec_pty` and `runtime::exec` can be
//! exercised end-to-end without a VM.

use nanosb_platform::local::{LocalListener, LocalStream};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// What the fake agent does after it reads the start request.
#[derive(Clone, Debug)]
pub enum FakeScript {
    /// Reply `started`, then echo every `stdin` frame back as `stdout`.
    EchoStdin,
    /// Reply `started`, then never send anything else.
    Silent,
    /// Reply `started`, stream `total` bytes of output in `chunk`-sized
    /// `stdout` frames, then send `END-MARKER` and keep the session open.
    Burst { total: usize, chunk: usize },
    /// Reply `started`, then send a `stdout` frame whose length prefix and
    /// body are written `delay` apart, followed by a second normal frame.
    SplitFrame { delay: Duration },
    /// Send a `0xFFFF_FFFF` length prefix and nothing else.
    OversizedLen,
}

/// A running fake exec agent. Dropping it removes the socket directory.
pub struct FakeExecAgent {
    /// Path of the unix socket to hand to `ExecClient` / `connect_exec_pty`.
    pub path: PathBuf,
    /// Every frame received from the host after the start request, with the
    /// instant it was decoded.
    pub received: Arc<Mutex<Vec<(Instant, serde_json::Value)>>>,
    /// Set once the host closes its side of the connection.
    pub eof: Arc<AtomicBool>,
    _dir: tempfile::TempDir,
}

impl FakeExecAgent {
    /// Number of frames received so far.
    pub fn received_len(&self) -> usize {
        self.received.lock().unwrap().len()
    }

    /// Wait until at least `n` frames were received or `timeout` elapses.
    pub fn wait_for_frames(&self, n: usize, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if self.received_len() >= n {
                return true;
            }
            std::thread::sleep(Duration::from_micros(200));
        }
        self.received_len() >= n
    }

    /// All `stdin` payloads received, concatenated in order.
    pub fn stdin_data(&self) -> String {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.get("type").and_then(|t| t.as_str()) == Some("stdin"))
            .filter_map(|(_, v)| v.get("data").and_then(|d| d.as_str()).map(str::to_string))
            .collect()
    }

    /// All `resize` frames received, as `(cols, rows)`.
    pub fn resizes(&self) -> Vec<(u64, u64)> {
        self.received
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, v)| v.get("type").and_then(|t| t.as_str()) == Some("resize"))
            .map(|(_, v)| {
                (
                    v.get("cols").and_then(|c| c.as_u64()).unwrap_or(0),
                    v.get("rows").and_then(|r| r.as_u64()).unwrap_or(0),
                )
            })
            .collect()
    }
}

/// Start a fake exec agent that serves connections with `script`.
pub fn spawn_fake_exec_agent(script: FakeScript) -> FakeExecAgent {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exec.sock");
    let listener = LocalListener::bind(&path).unwrap();
    let received = Arc::new(Mutex::new(Vec::new()));
    let eof = Arc::new(AtomicBool::new(false));
    {
        let received = received.clone();
        let eof = eof.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let received = received.clone();
                let eof = eof.clone();
                let script = script.clone();
                std::thread::spawn(move || serve(stream, script, received, eof));
            }
        });
    }
    FakeExecAgent {
        path,
        received,
        eof,
        _dir: dir,
    }
}

fn serve(
    mut s: LocalStream,
    script: FakeScript,
    received: Arc<Mutex<Vec<(Instant, serde_json::Value)>>>,
    eof: Arc<AtomicBool>,
) {
    let Some(first) = read_frame(&mut s) else {
        return;
    };
    if is_hello(&first) {
        // Answer the v2 offer exactly like a pre-v2 guest agent: it cannot
        // parse the frame and reports an error, then keeps serving v1.
        let _ = write_json(
            &mut s,
            &serde_json::json!({"type": "error", "message": "missing field `command`"}),
        );
        if read_frame(&mut s).is_none() {
            return;
        }
    }
    if let FakeScript::OversizedLen = script {
        let _ = s.write_all(&u32::MAX.to_le_bytes());
        // Keep the connection open so the host must reject on the length alone.
        std::thread::sleep(Duration::from_secs(2));
        return;
    }
    if write_json(&mut s, &serde_json::json!({"type": "started", "pid": 1})).is_err() {
        return;
    }
    match &script {
        FakeScript::Burst { total, chunk } => {
            let mut w = s.try_clone().unwrap();
            let (total, chunk) = (*total, *chunk);
            std::thread::spawn(move || {
                let piece = "a".repeat(chunk);
                let mut sent = 0;
                while sent < total {
                    let n = chunk.min(total - sent);
                    let v = serde_json::json!({"type": "stdout", "data": &piece[..n]});
                    if write_json(&mut w, &v).is_err() {
                        return;
                    }
                    sent += n;
                }
                let _ = write_json(
                    &mut w,
                    &serde_json::json!({"type": "stdout", "data": "END-MARKER"}),
                );
            });
        }
        FakeScript::SplitFrame { delay } => {
            let body = serde_json::to_vec(&serde_json::json!({"type": "stdout", "data": "first"}))
                .unwrap();
            let _ = s.write_all(&(body.len() as u32).to_le_bytes());
            let _ = s.flush();
            std::thread::sleep(*delay);
            let _ = s.write_all(&body);
            let _ = write_json(
                &mut s,
                &serde_json::json!({"type": "stdout", "data": "second"}),
            );
        }
        _ => {}
    }
    loop {
        let Some(frame) = read_frame(&mut s) else {
            eof.store(true, Ordering::SeqCst);
            return;
        };
        let now = Instant::now();
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(&frame) else {
            continue;
        };
        if let FakeScript::EchoStdin = script {
            if v.get("type").and_then(|t| t.as_str()) == Some("stdin") {
                let data = v.get("data").cloned().unwrap_or_default();
                let _ = write_json(&mut s, &serde_json::json!({"type": "stdout", "data": data}));
            }
        }
        received.lock().unwrap().push((now, v));
    }
}

fn is_hello(frame: &[u8]) -> bool {
    serde_json::from_slice::<serde_json::Value>(frame)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(|t| t == "hello"))
        .unwrap_or(false)
}

fn read_frame(s: &mut LocalStream) -> Option<Vec<u8>> {
    let mut len = [0u8; 4];
    s.read_exact(&mut len).ok()?;
    let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
    s.read_exact(&mut buf).ok()?;
    Some(buf)
}

fn write_json(s: &mut LocalStream, v: &serde_json::Value) -> std::io::Result<()> {
    let body = serde_json::to_vec(v).unwrap();
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&(body.len() as u32).to_le_bytes());
    frame.extend_from_slice(&body);
    s.write_all(&frame)?;
    s.flush()
}

/// Latency samples with percentile helpers (no external dependency).
#[derive(Default, Debug)]
pub struct Histogram(Vec<Duration>);

impl Histogram {
    pub fn push(&mut self, d: Duration) {
        self.0.push(d);
    }

    fn pct(&self, p: f64) -> Duration {
        if self.0.is_empty() {
            return Duration::ZERO;
        }
        let mut v = self.0.clone();
        v.sort();
        let idx = ((v.len() as f64 - 1.0) * p).round() as usize;
        v[idx]
    }

    pub fn p50(&self) -> Duration {
        self.pct(0.50)
    }

    pub fn p95(&self) -> Duration {
        self.pct(0.95)
    }

    pub fn max(&self) -> Duration {
        self.pct(1.0)
    }

    /// One Markdown table row: `| name | p50 | p95 | max | n |`.
    pub fn to_markdown_row(&self, name: &str) -> String {
        format!(
            "| {} | {:.2} ms | {:.2} ms | {:.2} ms | {} |",
            name,
            self.p50().as_secs_f64() * 1e3,
            self.p95().as_secs_f64() * 1e3,
            self.max().as_secs_f64() * 1e3,
            self.0.len()
        )
    }
}

/// A fake v2 guest agent with one persistent session (`s1`), for the
/// reattach tests (epic #288, TTY-8 #296). It echoes stdin as output, keeps
/// every output byte in a ring, and survives connections coming and going.
pub struct FakeSessionAgent {
    pub path: PathBuf,
    state: Arc<Mutex<SessState>>,
    _dir: tempfile::TempDir,
}

#[derive(Default)]
struct SessState {
    alive: bool,
    ring: Vec<u8>,
    opens: usize,
    attaches: Vec<(String, u64)>,
    stdin: Vec<u8>,
    attached: Option<LocalStream>,
    /// Which connection `attached` belongs to.
    attached_conn: u64,
    next_conn: u64,
}

impl SessState {
    fn emit(&mut self, data: &[u8]) {
        self.ring.extend_from_slice(data);
        if let Some(s) = self.attached.as_mut() {
            let _ = s.write_all(&nanosb_protocol::exec_v2::encode(
                nanosb_protocol::exec_v2::kind::STDOUT,
                data,
            ));
        }
    }

    fn info(&self) -> serde_json::Value {
        serde_json::json!({
            "id": "s1", "pid": 42, "offset": self.ring.len(), "ring_start": 0,
            "attached": self.attached.is_some(), "exited": null,
        })
    }
}

impl FakeSessionAgent {
    /// Output produced by the agent (e.g. while no client is attached).
    pub fn inject(&self, data: &[u8]) {
        self.state.lock().unwrap().emit(data);
    }

    /// Number of `SESSION_OPEN`s (new agent processes) seen.
    pub fn opens(&self) -> usize {
        self.state.lock().unwrap().opens
    }

    /// Every `SESSION_ATTACH` as `(id, since)`.
    pub fn attaches(&self) -> Vec<(String, u64)> {
        self.state.lock().unwrap().attaches.clone()
    }

    /// Exact stdin bytes received.
    pub fn stdin(&self) -> Vec<u8> {
        self.state.lock().unwrap().stdin.clone()
    }

    /// Whether a connection is attached to the session right now.
    pub fn is_attached(&self) -> bool {
        self.state.lock().unwrap().attached.is_some()
    }

    /// Make the session disappear (agent exited and was reaped).
    pub fn forget_session(&self) {
        let mut st = self.state.lock().unwrap();
        st.alive = false;
        st.ring.clear();
    }

    /// Wait until `f` holds or `timeout` passes.
    pub fn wait(&self, timeout: Duration, f: impl Fn(&FakeSessionAgent) -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            if f(self) {
                return true;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        f(self)
    }
}

/// Start a [`FakeSessionAgent`].
pub fn spawn_fake_session_agent() -> FakeSessionAgent {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exec.sock");
    let listener = LocalListener::bind(&path).unwrap();
    let state = Arc::new(Mutex::new(SessState::default()));
    {
        let state = state.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let state = state.clone();
                std::thread::spawn(move || serve_session(stream, state));
            }
        });
    }
    FakeSessionAgent {
        path,
        state,
        _dir: dir,
    }
}

fn serve_session(mut s: LocalStream, state: Arc<Mutex<SessState>>) {
    use nanosb_protocol::exec_v2::{self, kind};
    let Some(first) = read_frame(&mut s) else {
        return;
    };
    if !is_hello(&first) {
        return;
    }
    if write_json(
        &mut s,
        &serde_json::json!({"type": "hello_ack", "version": 2}),
    )
    .is_err()
    {
        return;
    }
    let me = s.try_clone().unwrap();
    let conn = {
        let mut st = state.lock().unwrap();
        st.next_conn += 1;
        st.next_conn
    };
    let send = |s: &mut LocalStream, k: u8, v: serde_json::Value| {
        let _ = s.write_all(&exec_v2::encode_json(k, &v));
    };
    loop {
        let mut h = [0u8; exec_v2::HEADER_LEN];
        if s.read_exact(&mut h).is_err() {
            break;
        }
        let Ok((k, _, len)) = exec_v2::parse_header(&h) else {
            break;
        };
        let mut payload = vec![0u8; len];
        if s.read_exact(&mut payload).is_err() {
            break;
        }
        let mut st = state.lock().unwrap();
        match k {
            kind::SESSION_LIST => {
                let list = if st.alive && st.opens > 0 {
                    vec![st.info()]
                } else {
                    vec![]
                };
                send(
                    &mut s,
                    kind::SESSION_LIST_RESP,
                    serde_json::json!({ "sessions": list }),
                );
            }
            kind::SESSION_OPEN => {
                st.opens += 1;
                st.alive = true;
                st.ring.clear();
                send(&mut s, kind::STARTED, serde_json::json!({"pid": 0}));
                st.attached = Some(me.try_clone().unwrap());
                st.attached_conn = conn;
                let info = st.info();
                send(&mut s, kind::SESSION_INFO, info);
            }
            kind::SESSION_ATTACH => {
                let a: serde_json::Value = serde_json::from_slice(&payload).unwrap();
                let id = a["id"].as_str().unwrap_or_default().to_string();
                let since = a["since"].as_u64().unwrap_or(0);
                if st.alive && id == "s1" {
                    st.attaches.push((id, since));
                    let info = st.info();
                    send(&mut s, kind::SESSION_INFO, info);
                    let from = (since as usize).min(st.ring.len());
                    if from < st.ring.len() {
                        let replay = st.ring[from..].to_vec();
                        let _ = s.write_all(&exec_v2::encode(kind::STDOUT, &replay));
                    }
                    st.attached = Some(me.try_clone().unwrap());
                    st.attached_conn = conn;
                } else {
                    send(
                        &mut s,
                        kind::ERROR,
                        serde_json::json!({"message": format!("no such session: {id}")}),
                    );
                }
            }
            kind::STDIN => {
                st.stdin.extend_from_slice(&payload);
                st.emit(&payload);
            }
            _ => {}
        }
    }
    let mut st = state.lock().unwrap();
    if st.attached_conn == conn {
        st.attached = None;
    }
}
