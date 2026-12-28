//! The conformance server: a standalone superset of the in-process FakeHelper.

use nanosb_platform::local::{LocalListener, LocalStream};
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nanosb_protocol::{
    write_message, Capability, ErrorCode, HelloResponse, ProtocolError, Request, Response,
    PROTOCOL_VERSION,
};
use serde_json::Value;

use crate::matcher::{is_terminal_frame, names_no_sandbox, partial_match, required_capability};
use crate::scenario::{Scenario, Step};

/// What a driver sends, on a connection of its own, when it has driven the
/// scenario. Not a request of the protocol.
pub const FINISH: &str = "conformance_finish";

/// A running conformance server on a Unix stream socket.
pub struct ConformanceServer {
    path: PathBuf,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl ConformanceServer {
    /// Start a server for `scenario`. `socket` overrides the default temp path;
    /// `caps` overrides the scenario's advertised capabilities.
    pub fn start(
        scenario: Scenario,
        socket: Option<PathBuf>,
        caps: Option<Vec<Capability>>,
    ) -> std::io::Result<Self> {
        let path = match socket {
            Some(p) => p,
            None => default_socket_path(&scenario.id),
        };
        let listener = LocalListener::bind(&path)?;

        let caps = caps.unwrap_or_else(|| parse_caps(&scenario.capabilities));
        let steps = Arc::new(scenario.steps);
        let progress = Arc::new(Mutex::new(Progress::default()));
        let stop = Arc::new(AtomicBool::new(false));

        let caps_t = caps.clone();
        let steps_t = Arc::clone(&steps);
        let progress_t = Arc::clone(&progress);
        let stop_t = Arc::clone(&stop);
        let handle = std::thread::spawn(move || {
            serve(listener, caps_t, steps_t, progress_t, stop_t);
        });

        Ok(Self {
            path,
            stop,
            handle: Some(handle),
        })
    }

    /// The socket path drivers should dial.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ConformanceServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the blocking accept so the serve thread observes `stop`; it then
        // drops the listener, which removes the socket file.
        if LocalStream::connect(&self.path).is_ok() {
            if let Some(h) = self.handle.take() {
                let _ = h.join();
            }
        } else {
            // The serve thread cannot be woken, so joining could block
            // forever: leave it detached and remove the endpoint ourselves.
            let _ = std::fs::remove_file(&self.path);
        }
    }
}

/// How far the scenario is.
#[derive(Default)]
struct Progress {
    /// The next step.
    next: usize,
    /// The first request that was not the next step's.
    unexpected: Option<String>,
}

impl Progress {
    /// The answer to [`FINISH`]: `ok` when every request was the next step's
    /// and none is left, except optional ones.
    fn finish(&self, steps: &[Step]) -> Value {
        if let Some(req) = &self.unexpected {
            return error_frame("internal", &format!("not the next step: {req}"));
        }
        match steps.iter().skip(self.next).position(|s| !s.optional) {
            Some(n) => {
                let i = self.next + n;
                let ty = steps[i].expect.as_ref().map_or("any", |e| {
                    e.get("type").and_then(Value::as_str).unwrap_or("any")
                });
                error_frame("internal", &format!("step {} ({ty}) was left out", i + 1))
            }
            None => serde_json::json!({ "type": "ok", "version": PROTOCOL_VERSION }),
        }
    }
}

fn is_finish(line: &str) -> bool {
    serde_json::from_str::<Value>(line).is_ok_and(|v| v["type"] == FINISH)
}

fn serve(
    listener: LocalListener,
    caps: Vec<Capability>,
    steps: Arc<Vec<Step>>,
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
) {
    while !stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok(stream) => {
                if stop.load(Ordering::SeqCst) {
                    break;
                }
                let caps = caps.clone();
                let steps = Arc::clone(&steps);
                let progress = Arc::clone(&progress);
                let stop = Arc::clone(&stop);
                std::thread::spawn(move || handle_conn(stream, caps, steps, progress, stop));
            }
            Err(_) => break,
        }
    }
}

fn handle_conn(
    stream: LocalStream,
    caps: Vec<Capability>,
    steps: Arc<Vec<Step>>,
    progress: Arc<Mutex<Progress>>,
    stop: Arc<AtomicBool>,
) {
    let mut writer = stream.try_clone().expect("clone stream");
    let read_socket = match stream.try_clone() {
        Ok(s) => s,
        Err(_) => return,
    };
    // A dedicated blocking reader thread feeds lines over a channel. This
    // avoids SO_RCVTIMEO + BufReader, which on macOS can wedge a socket after a
    // timed-out read; deadlines are enforced with `recv_timeout` instead.
    let (tx, rx) = mpsc::channel::<String>();
    // The connection ends when its last handle is closed, and the reader has
    // one: it must end with this function, also while the client is silent.
    let served = Arc::new(());
    let serving = Arc::downgrade(&served);
    std::thread::spawn(move || read_lines(read_socket, &tx, || serving.strong_count() > 0));
    // Set once this connection said `hello`; step timeouts only fire then.
    let mut greeted = false;
    // The stream this connection has open, whose body frames it takes.
    let mut open: Option<OpenStream> = None;
    loop {
        if stop.load(Ordering::SeqCst) {
            return;
        }
        let (req, typed) = match next_request(&rx, &steps, &progress, &mut writer, greeted) {
            Some(r) => r,
            None => return,
        };
        match open {
            // Only the stream's own frames are read; the rest gets no answer.
            Some(OpenStream::Attach | OpenStream::Exec) if OpenStream::of_body(&typed) != open => {
                continue;
            }
            Some(OpenStream::FsWrite) if OpenStream::of_body(&typed) != open => {
                let refusal = error_frame(
                    "invalid_state",
                    &format!("expected fs_data frame during fs_write_stream, got {req}"),
                );
                open = None;
                if write_frame(&mut writer, &refusal).is_err() {
                    return;
                }
                continue;
            }
            _ => {}
        }
        let ty = req.get("type").and_then(Value::as_str).unwrap_or("");
        if ty == "hello" {
            // Like the helper: capabilities added after 0.3.0 only for a
            // client that opted in to unknown ones.
            let opted_in = req
                .get("accept_unknown_capabilities")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let advertised: Vec<Capability> = caps
                .iter()
                .copied()
                .filter(|c| opted_in || !c.requires_opt_in())
                .collect();
            if write_message(&mut writer, &hello_response(&advertised)).is_err() {
                return;
            }
            greeted = true;
            continue;
        }
        if let Some(need) = required_capability(ty) {
            if !caps.contains(&need) {
                if write_frame(
                    &mut writer,
                    &error_frame("unsupported", &format!("verb `{ty}` is not advertised")),
                )
                .is_err()
                {
                    return;
                }
                continue;
            }
        }
        if let Some(refusal) = refusal(&typed, open) {
            if write_message(&mut writer, &Response::Error(refusal)).is_err() {
                return;
            }
            continue;
        }
        let mut guard = progress.lock().unwrap();
        let idx = find_step(&steps, guard.next, &req);
        match idx {
            Some(i) => {
                let step = &steps[i];
                guard.next = i + 1;
                drop(guard);
                if let Some(d) = step.delay_ms {
                    std::thread::sleep(Duration::from_millis(d));
                }
                if !send_respond(&mut writer, &step.respond) {
                    return;
                }
                open = OpenStream::after(&typed, &step.respond, open);
            }
            None => {
                guard.unexpected.get_or_insert_with(|| req.to_string());
                drop(guard);
                if write_frame(
                    &mut writer,
                    &error_frame("internal", "no scripted response"),
                )
                .is_err()
                {
                    return;
                }
            }
        }
    }
}

/// Send the lines of `stream` to `tx` until its end, or until `serving` says
/// that nobody serves the connection any more (seen within 50 ms).
fn read_lines(stream: LocalStream, tx: &mpsc::Sender<String>, serving: impl Fn() -> bool) {
    const POLL: Duration = Duration::from_millis(50);
    let mut reader = BufReader::new(stream);
    let mut line = Vec::new();
    loop {
        while reader.buffer().is_empty() {
            match reader.get_ref().wait_readable(Instant::now() + POLL) {
                Ok(true) => break,
                Ok(false) if serving() => {}
                _ => return,
            }
        }
        let (used, whole) = match reader.fill_buf() {
            Err(_) => return,
            Ok([]) => {
                // The end; a last line may lack its newline.
                let _ = tx.send(String::from_utf8_lossy(&line).into_owned());
                return;
            }
            Ok(data) => {
                let end = data.iter().position(|&b| b == b'\n');
                let used = end.map_or(data.len(), |i| i + 1);
                line.extend_from_slice(&data[..used]);
                (used, end.is_some())
            }
        };
        reader.consume(used);
        if whole {
            let text = String::from_utf8_lossy(&line).into_owned();
            line.clear();
            if tx.send(text).is_err() {
                return;
            }
        }
    }
}

/// A stream that takes body frames from the client.
#[derive(Debug, Clone, Copy, PartialEq)]
enum OpenStream {
    Attach,
    Exec,
    FsWrite,
}

impl OpenStream {
    /// The stream `req` is a body frame of.
    fn of_body(req: &Request) -> Option<Self> {
        match req {
            Request::AttachInput { .. } | Request::AttachResize { .. } => Some(Self::Attach),
            Request::ExecInput { .. } | Request::ExecResize { .. } => Some(Self::Exec),
            Request::FsData { .. } => Some(Self::FsWrite),
            _ => None,
        }
    }

    /// The stream that is open after `req` was answered with `frames`.
    fn after(req: &Request, frames: &[Value], open: Option<Self>) -> Option<Self> {
        let ended = frames
            .iter()
            .any(|f| is_terminal_frame(f) || f["type"] == "error");
        match req {
            _ if ended => None,
            Request::Attach { .. } | Request::AttachDefault { .. } => Some(Self::Attach),
            Request::ExecStream(_) => Some(Self::Exec),
            Request::FsWriteStream(_) => Some(Self::FsWrite),
            Request::FsData { eof: true, .. } => None,
            _ => open,
        }
    }
}

/// The helper's answer to a request it can read and does not serve
/// (`src/bin/nanosb_runtime.rs`, `dispatch` and `create`), if `req` is one.
fn refusal(req: &Request, open: Option<OpenStream>) -> Option<ProtocolError> {
    let body_of = OpenStream::of_body(req);
    let console = matches!(
        req,
        Request::ConsoleInput { .. } | Request::ConsoleInputClose
    );
    if console || (body_of.is_some() && body_of != open) {
        return Some(ProtocolError::unsupported(format!(
            "helper does not serve {req:?}"
        )));
    }
    if let Request::Create(create) = req {
        return create
            .spec
            .name
            .is_none()
            .then(|| ProtocolError::bad_request("spec.name is required"));
    }
    names_no_sandbox(req)
        .then(|| ProtocolError::bad_request("sandbox name is required for this verb"))
}

/// Read one request line from the reader channel, also as the protocol's type.
/// Returns `None` on EOF, and after a request the helper could not read: like
/// the helper, that is answered `bad_request` and the connection ends.
///
/// When the current step has a `timeout_ms`, a wait that exceeds it answers
/// with a `timeout` error frame and advances the cursor — but only on a
/// connection that has said `hello` (`greeted`): a connection that never speaks
/// (the Windows SDKs' identity pin, protocol.md §2.1) must not take the step's
/// timeout from the client that is waiting for it.
fn next_request(
    rx: &mpsc::Receiver<String>,
    steps: &[Step],
    progress: &Mutex<Progress>,
    writer: &mut LocalStream,
    greeted: bool,
) -> Option<(Value, Request)> {
    const POLL: Duration = Duration::from_millis(50);
    let mut wait_cursor: Option<usize> = None;
    let mut deadline: Option<Instant> = None;
    loop {
        let cur = progress.lock().unwrap().next;
        if wait_cursor != Some(cur) {
            wait_cursor = Some(cur);
            deadline = steps
                .get(cur)
                .and_then(|s| s.timeout_ms)
                .filter(|_| greeted)
                .map(|ms| Instant::now() + Duration::from_millis(ms));
        }
        match rx.recv_timeout(POLL) {
            Ok(line) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                if is_finish(trimmed) {
                    let answer = progress.lock().unwrap().finish(steps);
                    write_frame(writer, &answer).ok()?;
                    continue;
                }
                let read = serde_json::from_str::<Request>(trimmed)
                    .and_then(|typed| Ok((serde_json::from_str(trimmed)?, typed)));
                match read {
                    Ok(request) => return Some(request),
                    Err(e) => {
                        let refusal =
                            ProtocolError::new(ErrorCode::BadRequest, format!("decode frame: {e}"));
                        let _ = write_message(writer, &Response::Error(refusal));
                        return None;
                    }
                }
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {
                if let Some(d) = deadline {
                    if Instant::now() >= d {
                        let mut guard = progress.lock().unwrap();
                        if steps.get(guard.next).and_then(|s| s.timeout_ms).is_some() {
                            if write_frame(
                                writer,
                                &error_frame("timeout", "step wait budget elapsed"),
                            )
                            .is_err()
                            {
                                return None;
                            }
                            guard.next += 1;
                        }
                        continue;
                    }
                }
                continue;
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => return None,
        }
    }
}

/// The step `req` takes: the next one, or a later one if every step before it
/// is optional.
fn find_step(steps: &[Step], next: usize, req: &Value) -> Option<usize> {
    for (i, step) in steps.iter().enumerate().skip(next) {
        if step.expect.as_ref().is_none_or(|e| partial_match(e, req)) {
            return Some(i);
        }
        if !step.optional {
            break;
        }
    }
    None
}

/// Write a step's response frames. A list is flushed back-to-back, stopping
/// early at a terminal frame (the streaming contract).
fn send_respond(writer: &mut LocalStream, frames: &[Value]) -> bool {
    for frame in frames {
        if write_frame(writer, frame).is_err() {
            return false;
        }
        if is_terminal_frame(frame) {
            break;
        }
    }
    true
}

fn write_frame(writer: &mut LocalStream, frame: &Value) -> std::io::Result<()> {
    let line = serde_json::to_string(frame).map_err(|e| std::io::Error::other(e.to_string()))?;
    writer.write_all(line.as_bytes())?;
    writer.write_all(b"\n")?;
    writer.flush()
}

fn hello_response(caps: &[Capability]) -> Response {
    Response::HelloOk(HelloResponse {
        protocol: PROTOCOL_VERSION.to_string(),
        helper_version: env!("CARGO_PKG_VERSION").to_string(),
        capabilities: caps.to_vec(),
    })
}

fn error_frame(code: &str, message: &str) -> Value {
    serde_json::json!({ "type": "error", "code": code, "message": message })
}

fn parse_caps(names: &[String]) -> Vec<Capability> {
    names
        .iter()
        .filter_map(|n| Capability::all().iter().find(|c| c.as_str() == n).copied())
        .collect()
}

fn default_socket_path(id: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let safe: String = id
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    std::env::temp_dir().join(format!(
        "nanosb-conf-{}-{}-{}.sock",
        std::process::id(),
        n,
        safe
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scenario::Scenario;
    use nanosb_protocol::{HelloRequest, Request};
    use std::io::ErrorKind;
    use std::time::Instant;

    /// Longest a test waits for the server.
    const LIMIT: Duration = Duration::from_secs(10);

    fn scenario_with(steps: Vec<Value>, caps: Vec<&str>) -> Scenario {
        Scenario {
            id: "test".into(),
            description: String::new(),
            capabilities: caps.into_iter().map(str::to_string).collect(),
            steps: steps
                .into_iter()
                .map(|v| serde_json::from_value(v).unwrap())
                .collect(),
            assert: Value::Null,
        }
    }

    fn connect(path: &Path) -> (LocalStream, BufReader<LocalStream>) {
        let stream = LocalStream::connect(path).unwrap();
        stream.set_read_timeout(Some(LIMIT)).unwrap();
        let reader = BufReader::new(stream.try_clone().unwrap());
        (stream, reader)
    }

    /// The next frame, `None` once the server has hung up. A server that does
    /// neither in time fails the test.
    fn next_frame(reader: &mut BufReader<LocalStream>) -> Option<Value> {
        let mut line = String::new();
        match reader.read_line(&mut line) {
            Ok(0) => None,
            Ok(_) => Some(serde_json::from_str(&line).unwrap()),
            Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                panic!("the server neither answered nor hung up in time")
            }
            Err(_) => None,
        }
    }

    fn hello(stream: &mut LocalStream, reader: &mut BufReader<LocalStream>) -> Response {
        let req = Request::Hello(HelloRequest::new("test", PROTOCOL_VERSION));
        write_message(stream, &req).unwrap();
        serde_json::from_value(read_resp(reader)).unwrap()
    }

    fn send_req(stream: &mut LocalStream, req: &Value) {
        let line = serde_json::to_string(req).unwrap();
        stream.write_all(line.as_bytes()).unwrap();
        stream.write_all(b"\n").unwrap();
        stream.flush().unwrap();
    }

    fn read_resp(reader: &mut BufReader<LocalStream>) -> Value {
        next_frame(reader).expect("the server hung up")
    }

    #[test]
    fn hello_handshake_advertises_version_and_capabilities() {
        let s = scenario_with(vec![], vec!["lifecycle", "exec"]);
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        let resp = hello(&mut stream, &mut reader);
        let Response::HelloOk(h) = resp else {
            panic!("expected hello_ok, got {resp:?}");
        };
        assert_eq!(h.protocol, PROTOCOL_VERSION);
        assert_eq!(
            h.capabilities,
            vec![Capability::Lifecycle, Capability::Exec]
        );
    }

    /// An old-style hello (no `accept_unknown_capabilities`) does not get
    /// capabilities added after 0.3.0; a new one does.
    #[test]
    fn hello_withholds_opt_in_capabilities_from_old_clients() {
        let s = scenario_with(vec![], vec!["lifecycle", "images"]);
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        let old = serde_json::json!({
            "type": "hello", "client": "old", "sdk_version": "0.3.0",
            "protocol_min": PROTOCOL_VERSION, "protocol_max": PROTOCOL_VERSION,
        });
        write_message(&mut stream, &old).unwrap();
        let raw = read_resp(&mut reader);
        assert_eq!(raw["capabilities"], serde_json::json!(["lifecycle"]));

        let (mut stream, mut reader) = connect(server.path());
        let Response::HelloOk(h) = hello(&mut stream, &mut reader) else {
            panic!("expected hello_ok");
        };
        assert_eq!(
            h.capabilities,
            vec![Capability::Lifecycle, Capability::Images]
        );
    }

    #[test]
    fn ordered_replay_consumes_steps_in_order() {
        let s = scenario_with(
            vec![
                serde_json::json!({"expect": {"type": "ping"}, "respond": {"type": "pong", "version": "1"}}),
                serde_json::json!({"expect": {"type": "status"}, "respond": {"type": "status", "state": "running"}}),
            ],
            vec!["lifecycle"],
        );
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);

        send_req(&mut stream, &serde_json::json!({"type": "ping"}));
        assert_eq!(read_resp(&mut reader)["type"], "pong");

        send_req(
            &mut stream,
            &serde_json::json!({"type": "status", "name": "box"}),
        );
        assert_eq!(read_resp(&mut reader)["state"], "running");
    }

    #[test]
    fn non_matching_request_skips_to_next_step() {
        let s = scenario_with(
            vec![
                serde_json::json!({"expect": {"type": "exec", "command": "echo"}, "respond": {"type": "exec_result", "exit_code": 0, "stdout": "hi", "stderr": "", "duration_ms": 1}}),
            ],
            vec!["exec"],
        );
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);

        send_req(
            &mut stream,
            &serde_json::json!({"type": "exec", "name": "box", "command": "ls"}),
        );
        let resp = read_resp(&mut reader);
        assert_eq!(resp["type"], "error");
        assert_eq!(resp["code"], "internal");
    }

    #[test]
    fn streaming_flush_sends_all_frames_and_stops_at_terminal() {
        let s = scenario_with(
            vec![serde_json::json!({
                "expect": {"type": "exec_stream"},
                "respond": [
                    {"type": "ok", "version": "1"},
                    {"type": "guest", "event": "stdout", "data": "a"},
                    {"type": "guest", "event": "exit", "code": 0},
                    {"type": "guest", "event": "stdout", "data": "never"}
                ]
            })],
            vec!["exec"],
        );
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);

        send_req(
            &mut stream,
            &serde_json::json!({"type": "exec_stream", "name": "box", "command": "x"}),
        );
        assert_eq!(read_resp(&mut reader)["type"], "ok");
        assert_eq!(read_resp(&mut reader)["event"], "stdout");
        let last = read_resp(&mut reader);
        assert_eq!(last["event"], "exit");
        assert_eq!(last["code"], 0);
    }

    #[test]
    fn capability_gating_rejects_unadvertised_verb() {
        let s = scenario_with(vec![], vec!["lifecycle"]);
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);

        send_req(
            &mut stream,
            &serde_json::json!({"type": "exec", "name": "box", "command": "x"}),
        );
        let resp = read_resp(&mut reader);
        assert_eq!(resp["type"], "error");
        assert_eq!(resp["code"], "unsupported");
    }

    #[test]
    fn per_step_timeout_answers_timeout_error() {
        let s = scenario_with(
            vec![serde_json::json!({
                "expect": {"type": "ping"},
                "respond": {"type": "pong", "version": "1"},
                "timeout_ms": 100
            })],
            vec!["lifecycle"],
        );
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let start = Instant::now();
        let resp = read_resp(&mut reader);
        assert_eq!(resp["type"], "error");
        assert_eq!(resp["code"], "timeout");
        assert!(start.elapsed() < Duration::from_secs(5));
    }

    /// An idle connection that never says `hello` (the Windows SDKs' identity
    /// pin) must not take the step's timeout frame from the greeted client.
    #[test]
    fn idle_connection_without_hello_does_not_take_the_step_timeout() {
        let s = scenario_with(
            vec![serde_json::json!({
                "expect": {"type": "ping"},
                "respond": {"type": "pong", "version": "1"},
                "timeout_ms": 300
            })],
            vec!["lifecycle"],
        );
        let server = ConformanceServer::start(s, None, None).unwrap();
        // The pin connects first, so it is the first to wait on the step.
        let (pin, mut pin_reader) = connect(server.path());
        pin.set_read_timeout(Some(Duration::from_millis(1500)))
            .unwrap();
        std::thread::sleep(Duration::from_millis(100));

        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let resp = read_resp(&mut reader);
        assert_eq!(resp["type"], "error");
        assert_eq!(resp["code"], "timeout");

        // The pin got nothing: its read times out (or ends) without a frame.
        let mut line = String::new();
        match pin_reader.read_line(&mut line) {
            Ok(0) | Err(_) => {}
            Ok(_) => panic!("idle pin received a frame: {line}"),
        }
    }

    #[test]
    fn request_with_no_scripted_response_gets_internal_error() {
        let s = scenario_with(vec![], vec!["lifecycle"]);
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);

        send_req(&mut stream, &serde_json::json!({"type": "ping"}));
        let resp = read_resp(&mut reader);
        assert_eq!(resp["type"], "error");
        assert_eq!(resp["code"], "internal");
    }

    /// The answers to `reqs`, sent one after another on one connection whose
    /// scenario accepts anything; `None` once the server has hung up.
    fn answers(reqs: &[Value]) -> Vec<Option<Value>> {
        let ok = serde_json::json!({"respond": {"type": "ok", "version": "1"}});
        let caps = vec!["lifecycle", "exec", "fs", "wait", "volumes", "snapshots"];
        let s = scenario_with(vec![ok; reqs.len()], caps);
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);
        reqs.iter()
            .map(|req| {
                let line = format!("{req}\n");
                stream.write_all(line.as_bytes()).ok()?;
                next_frame(&mut reader)
            })
            .collect()
    }

    fn codes(answers: &[Option<Value>]) -> Vec<&str> {
        answers
            .iter()
            .map(|a| match a {
                None => "closed",
                Some(a) => a["code"].as_str().unwrap_or(a["type"].as_str().unwrap()),
            })
            .collect()
    }

    fn two_chunks() -> Scenario {
        let ok = serde_json::json!({"type": "ok", "version": "1"});
        let chunk = |data: &str, eof: bool| {
            serde_json::json!({
                "expect": {"type": "fs_data", "data_base64": data, "eof": eof}, "respond": ok
            })
        };
        scenario_with(
            vec![
                serde_json::json!({"expect": {"type": "fs_write_stream"}, "respond": ok}),
                chunk("Y2h1bmsx", false),
                chunk("Y2h1bmsy", true),
            ],
            vec!["fs"],
        )
    }

    /// The answer to each request, then to `conformance_finish` on a
    /// connection of its own.
    fn run_and_finish(scenario: Scenario, reqs: &[Value]) -> (Vec<Value>, Value) {
        let server = ConformanceServer::start(scenario, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);
        let got = reqs
            .iter()
            .map(|r| {
                send_req(&mut stream, r);
                read_resp(&mut reader)
            })
            .collect();
        let (mut stream, mut reader) = connect(server.path());
        send_req(&mut stream, &serde_json::json!({"type": FINISH}));
        (got, read_resp(&mut reader))
    }

    /// A client that leaves out a step, in the middle or at the end, does not
    /// pass: here, one that drops a chunk of a streamed write.
    #[test]
    fn a_step_that_is_left_out_fails_the_scenario() {
        let open = serde_json::json!({"type": "fs_write_stream", "name": "box", "path": "/a"});
        let first = serde_json::json!({"type": "fs_data", "data_base64": "Y2h1bmsx", "eof": false});
        let last = serde_json::json!({"type": "fs_data", "data_base64": "Y2h1bmsy", "eof": true});

        let (got, end) = run_and_finish(two_chunks(), &[open.clone(), first.clone(), last.clone()]);
        assert!(got.iter().all(|r| r["type"] == "ok"), "{got:?}");
        assert_eq!(end["type"], "ok", "{end}");

        let (got, end) = run_and_finish(two_chunks(), &[open.clone(), last]);
        assert_eq!(got[1]["code"], "internal", "{got:?}");
        assert_eq!(end["type"], "error", "{end}");

        let (_, end) = run_and_finish(two_chunks(), &[open, first]);
        assert_eq!(end["type"], "error", "{end}");
        assert!(end["message"].as_str().unwrap().contains("step 3"), "{end}");
    }

    /// Only a step marked `optional` can be left out.
    #[test]
    fn an_optional_step_can_be_left_out() {
        let step = |ty: &str| {
            serde_json::json!({
                "expect": {"type": ty}, "optional": true, "respond": {"type": "ok", "version": "1"}
            })
        };
        let s = scenario_with(
            vec![step("list"), step("ping"), step("list")],
            vec!["lifecycle"],
        );
        let (got, end) = run_and_finish(s, &[serde_json::json!({"type": "ping"})]);
        assert_eq!(got[0]["type"], "ok");
        assert_eq!(end["type"], "ok", "{end}");
    }

    /// Like the helper: a request that is not one of the protocol's is
    /// answered `bad_request`, and the connection ends.
    #[test]
    fn a_request_the_helper_cannot_read_is_refused_and_hung_up_on() {
        let ping = serde_json::json!({"type": "ping"});
        for bad in [
            // a wrong type
            serde_json::json!({"type": "wait", "name": "box", "timeout_secs": 30.0}),
            serde_json::json!({"type": "create", "spec": {"name": "box", "image": "a", "cpus": "2"}}),
            serde_json::json!({"type": "volume_create", "name": "box", "volume": {"name": "v", "quota_bytes": 1.5}}),
            // a missing field
            serde_json::json!({"type": "exec", "name": "box", "args": []}),
            serde_json::json!({"type": "create", "spec": {"name": "box"}}),
            // an unknown verb, no verb
            serde_json::json!({"type": "frobnicate", "name": "box"}),
            serde_json::json!({"name": "box"}),
        ] {
            let got = answers(&[ping.clone(), bad.clone(), ping.clone()]);
            assert_eq!(codes(&got), ["ok", "bad_request", "closed"], "{bad}");
        }
        // It hangs up by itself, not at the client's next request.
        let s = scenario_with(vec![], vec!["lifecycle"]);
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        send_req(&mut stream, &serde_json::json!({"type": "frobnicate"}));
        assert_eq!(read_resp(&mut reader)["code"], "bad_request");
        assert_eq!(next_frame(&mut reader), None);
        // Unknown fields and null for an optional field are fine.
        let fine = serde_json::json!({
            "type": "snapshot_create", "name": "box", "dest": null, "later": 1
        });
        assert_eq!(codes(&answers(&[fine])), ["ok"]);
    }

    /// Like the helper: a sandbox's verb without the sandbox's name is refused
    /// and the connection goes on.
    #[test]
    fn a_request_without_its_sandbox_name_is_refused() {
        let got = answers(&[
            serde_json::json!({"type": "exec", "command": "ls"}),
            serde_json::json!({"type": "snapshot_create"}),
            serde_json::json!({"type": "create", "spec": {"image": "a"}}),
            // The host's own volumes have no sandbox.
            serde_json::json!({"type": "volume_list"}),
        ]);
        assert_eq!(
            codes(&got),
            ["bad_request", "bad_request", "bad_request", "ok"]
        );
    }

    /// Like the helper: `attach_input` and the other body frames only mean
    /// something on the connection of their stream, while it is open.
    #[test]
    fn a_body_frame_outside_its_stream_is_refused() {
        let input = serde_json::json!({"type": "attach_input", "data": "x"});
        let data =
            |eof: bool| serde_json::json!({"type": "fs_data", "data_base64": "", "eof": eof});
        let write = serde_json::json!({"type": "fs_write_stream", "name": "box", "path": "/a"});
        assert_eq!(
            codes(&answers(std::slice::from_ref(&input))),
            ["unsupported"]
        );
        assert_eq!(
            codes(&answers(&[write, data(false), data(true), data(true)])),
            ["ok", "ok", "ok", "unsupported"]
        );

        // An ended attach takes no more input.
        let s = scenario_with(
            vec![serde_json::json!({
                "expect": {"type": "attach"},
                "respond": [{"type": "ok", "version": "1"},
                            {"type": "guest", "event": "exit", "code": 0}]
            })],
            vec!["exec"],
        );
        let server = ConformanceServer::start(s, None, None).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        hello(&mut stream, &mut reader);
        send_req(
            &mut stream,
            &serde_json::json!({"type": "attach", "name": "box"}),
        );
        assert_eq!(read_resp(&mut reader)["type"], "ok");
        assert_eq!(read_resp(&mut reader)["event"], "exit");
        send_req(&mut stream, &input);
        assert_eq!(read_resp(&mut reader)["code"], "unsupported");
    }

    /// Like the helper: while an attach or an exec streams, only its own body
    /// frames are read; any other request gets no answer. An exec takes input
    /// with and without a terminal.
    #[test]
    fn an_open_stream_ignores_other_requests() {
        let body = |stream: &str, text: &str| match stream {
            "attach" => serde_json::json!({"type": "attach_input", "data": text}),
            _ => serde_json::json!({"type": "exec_input", "data": text}),
        };
        for (stream, tty) in [
            ("attach", false),
            ("exec_stream", false),
            ("exec_stream", true),
        ] {
            let ok = |v: &str| serde_json::json!({"type": "ok", "version": v});
            let s = scenario_with(
                vec![
                    serde_json::json!({"expect": {"type": stream}, "respond": ok("open")}),
                    serde_json::json!({"expect": body(stream, "1"), "respond": ok("1")}),
                    serde_json::json!({"expect": body(stream, "2"), "respond": ok("2")}),
                ],
                vec!["lifecycle", "exec", "fs"],
            );
            let server = ConformanceServer::start(s, None, None).unwrap();
            let (mut stream_conn, mut reader) = connect(server.path());
            hello(&mut stream_conn, &mut reader);
            let open = serde_json::json!({
                "type": stream, "name": "box", "command": "cat", "tty": tty
            });
            let mut got = Vec::new();
            for req in [open, body(stream, "1")] {
                send_req(&mut stream_conn, &req);
                got.push(read_resp(&mut reader)["version"].clone());
            }
            send_req(&mut stream_conn, &serde_json::json!({"type": "ping"}));
            send_req(
                &mut stream_conn,
                &serde_json::json!({"type": "fs_data", "data_base64": "", "eof": false}),
            );
            send_req(&mut stream_conn, &body(stream, "2"));
            got.push(read_resp(&mut reader)["version"].clone());
            assert_eq!(got, ["open", "1", "2"], "{stream}, tty {tty}");
        }
    }

    /// Like the helper: a streamed write takes only its chunks; anything else
    /// is refused and ends it.
    #[test]
    fn a_streamed_write_ends_with_a_request_that_is_no_chunk() {
        let got = answers(&[
            serde_json::json!({"type": "fs_write_stream", "name": "box", "path": "/a"}),
            serde_json::json!({"type": "ping"}),
            serde_json::json!({"type": "fs_data", "data_base64": "", "eof": false}),
        ]);
        assert_eq!(codes(&got), ["ok", "invalid_state", "unsupported"]);
    }

    #[test]
    fn capabilities_override_wins_over_scenario() {
        let s = scenario_with(vec![], vec!["exec"]);
        let server = ConformanceServer::start(s, None, Some(vec![Capability::Lifecycle])).unwrap();
        let (mut stream, mut reader) = connect(server.path());
        let resp = hello(&mut stream, &mut reader);
        let Response::HelloOk(h) = resp else {
            panic!("expected hello_ok");
        };
        assert_eq!(h.capabilities, vec![Capability::Lifecycle]);
    }
}
