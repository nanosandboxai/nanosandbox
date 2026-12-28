//! An in-process fake NDJSON helper for tests and the conformance suite.
//!
//! It binds a temporary Unix socket, completes the `hello` handshake, and
//! replays a queue of scripted responses in request order. This gives every SDK
//! (and this reference client) a real, byte-level protocol target that runs in
//! CI without a VM.

use std::collections::VecDeque;
use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use nanosb_platform::local::{LocalListener, LocalStream};
use nanosb_protocol::{
    read_message, write_message, Capability, HelloResponse, Request, Response, PROTOCOL_VERSION,
};

/// A scripted fake helper.
pub struct FakeHelper {
    path: PathBuf,
    queue: Arc<Mutex<VecDeque<String>>>,
    requests: Arc<Mutex<Vec<String>>>,
    helper_version: String,
    handle: Option<JoinHandle<()>>,
    stop: Arc<Mutex<bool>>,
}

impl FakeHelper {
    /// Start a fake helper on a fresh temporary socket.
    pub fn start() -> Self {
        Self::with_version("0.3.0-test")
    }

    /// Start a fake helper advertising `version` and all capabilities.
    pub fn with_version(version: &str) -> Self {
        Self::with_protocol(PROTOCOL_VERSION, version)
    }

    /// Start a fake helper that negotiates protocol `protocol` (e.g. an
    /// incompatible `"2.1.0"`) and reports helper build `version`.
    pub fn with_protocol(protocol: &str, version: &str) -> Self {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("nanosb-fake-{}-{}.sock", std::process::id(), n));
        Self::bind(path, protocol, version)
    }

    /// Start a fake helper listening on `path` (replacing any stale endpoint),
    /// negotiating `protocol` and reporting helper build `version`.
    pub fn bind(path: PathBuf, protocol: &str, version: &str) -> Self {
        let listener = LocalListener::bind(&path).expect("bind fake helper socket");

        let queue: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
        let requests: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(Mutex::new(false));
        let version = version.to_string();
        let q = Arc::clone(&queue);
        let r = Arc::clone(&requests);
        let s = Arc::clone(&stop);
        let v = version.clone();
        let proto = protocol.to_string();
        let handle = std::thread::spawn(move || {
            serve(listener, q, r, &proto, v, s);
        });

        Self {
            path,
            queue,
            requests,
            helper_version: version,
            handle: Some(handle),
            stop,
        }
    }

    /// The socket path clients should dial.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Enqueue a raw JSON response line (replayed in order).
    pub fn push_script(&self, json: &str) {
        self.queue.lock().unwrap().push_back(json.to_string());
    }

    /// Enqueue a typed response.
    pub fn push_response(&self, resp: &Response) {
        let line = serde_json::to_string(resp).unwrap();
        self.push_script(&line);
    }

    /// The helper version this server reports.
    pub fn helper_version(&self) -> &str {
        &self.helper_version
    }

    /// Requests received so far, as JSON frames (excluding `hello`).
    pub fn requests(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl Drop for FakeHelper {
    fn drop(&mut self) {
        *self.stop.lock().unwrap() = true;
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

fn hello_response(protocol: &str, version: &str) -> Response {
    Response::HelloOk(HelloResponse {
        protocol: protocol.to_string(),
        helper_version: version.to_string(),
        capabilities: Capability::all().to_vec(),
    })
}

fn serve(
    listener: LocalListener,
    queue: Arc<Mutex<VecDeque<String>>>,
    requests: Arc<Mutex<Vec<String>>>,
    protocol: &str,
    version: String,
    stop: Arc<Mutex<bool>>,
) {
    while !*stop.lock().unwrap() {
        match listener.accept() {
            Ok(stream) => {
                if *stop.lock().unwrap() {
                    break;
                }
                handle_conn(stream, &queue, &requests, protocol, &version, &stop)
            }
            Err(_) => break,
        }
    }
}

fn handle_conn(
    stream: LocalStream,
    queue: &Arc<Mutex<VecDeque<String>>>,
    requests: &Arc<Mutex<Vec<String>>>,
    protocol: &str,
    version: &str,
    stop: &Arc<Mutex<bool>>,
) {
    let mut writer = stream.try_clone().expect("clone stream");
    let mut reader = BufReader::new(stream);
    let mut scratch = String::new();
    loop {
        if *stop.lock().unwrap() {
            return;
        }
        match read_message::<_, Request>(&mut reader, &mut scratch) {
            Ok(Some(Request::Hello(_))) => {
                let resp = hello_response(protocol, version);
                if write_message(&mut writer, &resp).is_err() {
                    return;
                }
            }
            Ok(Some(req)) => {
                requests
                    .lock()
                    .unwrap()
                    .push(serde_json::to_string(&req).unwrap_or_default());
                if !send_next(queue, &mut writer) {
                    return;
                }
                if is_streaming(&req) && !send_stream_frames(queue, &mut writer) {
                    return;
                }
            }
            Ok(None) => return,
            Err(_) => return,
        }
    }
}

fn send_next(queue: &Arc<Mutex<VecDeque<String>>>, writer: &mut LocalStream) -> bool {
    match queue.lock().unwrap().pop_front() {
        Some(line) => {
            writer.write_all(line.as_bytes()).is_ok()
                && writer.write_all(b"\n").is_ok()
                && writer.flush().is_ok()
        }
        None => {
            let err = Response::Error(nanosb_protocol::ProtocolError::internal(
                "fake helper: no scripted response",
            ));
            write_message(writer, &err).is_ok()
        }
    }
}

fn send_stream_frames(queue: &Arc<Mutex<VecDeque<String>>>, writer: &mut LocalStream) -> bool {
    loop {
        let line = queue.lock().unwrap().pop_front();
        match line {
            Some(l) => {
                let terminal = is_terminal(&l);
                if writer.write_all(l.as_bytes()).is_err()
                    || writer.write_all(b"\n").is_err()
                    || writer.flush().is_err()
                {
                    return false;
                }
                if terminal {
                    return true;
                }
            }
            None => return true,
        }
    }
}

fn is_streaming(req: &Request) -> bool {
    match req {
        Request::ExecStream(_)
        | Request::Attach { .. }
        | Request::MetricsStream { .. }
        | Request::ActivityStream(_)
        | Request::ImagePull(_) => true,
        Request::Logs(spec) => spec.follow,
        _ => false,
    }
}

fn is_terminal(line: &str) -> bool {
    let Ok(v) = serde_json::from_str::<serde_json::Value>(line) else {
        return false;
    };
    let ty = v.get("type").and_then(|t| t.as_str()).unwrap_or("");
    if ty == "guest" {
        matches!(
            v.get("event").and_then(|e| e.as_str()),
            Some("exit") | Some("error")
        )
    } else if ty == "event" {
        v.get("event").and_then(|e| e.as_str()) == Some("done")
    } else {
        false
    }
}
