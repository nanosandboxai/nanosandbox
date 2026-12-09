//! Drawer Logs tab: follow a sandbox's log stream into a WebView channel, and
//! the Overview's last few lines.
//!
//! A follow runs on its own thread. `logs_stop` (the drawer closed, the tab
//! changed, another sandbox was selected) hangs up the stream's socket from
//! the IPC thread, so the blocked reader returns at once and the thread ends;
//! no thread outlives its stream.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use nanosb_client::protocol::{LogLine, LogSource};
use nanosb_client::{LogStream, LogStreamCloser, SandboxClient};
use serde::{Deserialize, Serialize};
use tauri::ipc::Channel;
use tauri::{AppHandle, Manager};
use ts_rs::TS;

use super::sandboxes::{blocking, connect, require_cap};
use crate::error::{ApiError, ApiErrorCode};

/// Lines a fresh follow starts with (the tail of the log).
pub const LOG_TAIL: usize = 500;

/// The most history lines a follow asks for (the Logs tab keeps 2000).
pub const MAX_FOLLOW_TAIL: usize = 2000;

/// One log line as the WebView sees it. `cursor` is a string (a `u64` does
/// not fit a JS number); pass the last one back to `logs_follow` to resume.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LogLineDto {
    pub cursor: String,
    /// Milliseconds since the epoch; 0 when the runtime did not stamp it.
    #[ts(type = "number")]
    pub timestamp_ms: u64,
    /// `stdout` | `stderr` | `pty` | `system`.
    pub source: String,
    pub data: String,
}

impl From<LogLine> for LogLineDto {
    fn from(l: LogLine) -> Self {
        let source = match l.source {
            LogSource::Stdout => "stdout",
            LogSource::Stderr => "stderr",
            LogSource::Pty => "pty",
            LogSource::System => "system",
        };
        Self {
            cursor: l.cursor.to_string(),
            timestamp_ms: l.timestamp_ms,
            source: source.to_string(),
            data: l.data,
        }
    }
}

/// What a follow sends on its channel.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[serde(tag = "kind")]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub enum LogEvent {
    Line {
        line: LogLineDto,
    },
    /// The stream ended: the sandbox stopped, it was stopped by `logs_stop`
    /// (`error` is null), or it failed (`error` says why).
    End {
        error: Option<String>,
    },
}

/// Returned by `logs_follow`; pass to `logs_stop`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct LogsHandle {
    pub id: u32,
}

/// Where a follow delivers its events (a seam for tests).
pub trait LogSink: Send + 'static {
    fn send(&mut self, ev: LogEvent) -> Result<(), String>;
}

impl LogSink for Channel<LogEvent> {
    fn send(&mut self, ev: LogEvent) -> Result<(), String> {
        Channel::send(self, ev).map_err(|e| e.to_string())
    }
}

/// Where a follow starts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FollowRequest {
    /// Lines of history to send first (fresh follows only).
    pub tail: Option<usize>,
    /// The runtime cursor to start at (resumes only).
    pub start: Option<u64>,
    /// The last line the WebView has; anything at or before it is dropped.
    pub last: Option<u64>,
}

/// The request for a follow that resumes after `cursor` (the last line the
/// WebView has). Without a cursor it starts from the last [`LOG_TAIL`] lines.
/// The runtime's cursor is the index of the first line to send, so resuming
/// asks for `last + 1` (and drops anything at or before `last`, should a
/// runtime resend it).
pub fn follow_request(cursor: Option<&str>) -> Result<FollowRequest, ApiError> {
    match cursor {
        None => Ok(FollowRequest {
            tail: Some(LOG_TAIL),
            start: None,
            last: None,
        }),
        Some(c) => {
            let last: u64 = c.parse().map_err(|_| {
                ApiError::new(ApiErrorCode::Conflict, format!("invalid log cursor '{c}'"))
            })?;
            Ok(FollowRequest {
                tail: None,
                start: Some(last.saturating_add(1)),
                last: Some(last),
            })
        }
    }
}

/// A running follow: its socket closer and its reader thread.
pub struct Follow {
    closer: LogStreamCloser,
    stopping: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl Follow {
    /// Hang up and wait for the reader thread to end.
    pub fn stop(self) {
        self.stopping.store(true, Ordering::SeqCst);
        if let Err(e) = self.closer.close() {
            eprintln!("nanosb-desktop: closing a log stream failed: {e}");
        }
        if self.thread.join().is_err() {
            eprintln!("nanosb-desktop: a log stream thread panicked");
        }
    }

    /// Whether the reader thread has ended.
    pub fn is_finished(&self) -> bool {
        self.thread.is_finished()
    }
}

/// Deliver `stream` to `sink` until it ends, skipping lines at or before
/// `last`, then send [`LogEvent::End`].
fn pump(mut stream: LogStream, last: Option<u64>, mut sink: impl LogSink, stopping: &AtomicBool) {
    let error = loop {
        match stream.next() {
            Ok(Some(line)) => {
                if last.is_some_and(|l| line.cursor <= l) {
                    continue;
                }
                if let Err(e) = sink.send(LogEvent::Line { line: line.into() }) {
                    // The WebView is gone: nothing left to deliver to.
                    eprintln!("nanosb-desktop: log channel closed: {e}");
                    return;
                }
            }
            Ok(None) => break None,
            // A hang-up we asked for is a clean end, not a failure.
            Err(_) if stopping.load(Ordering::SeqCst) => break None,
            Err(e) => break Some(e.to_string()),
        }
    };
    if let Err(e) = sink.send(LogEvent::End { error }) {
        eprintln!("nanosb-desktop: log channel closed: {e}");
    }
}

/// Start following `sandbox`'s logs on `client` (after `cursor`, if given).
pub fn start_follow(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    cursor: Option<&str>,
    sink: impl LogSink,
) -> Result<Follow, ApiError> {
    start_follow_tail(client, capabilities, sandbox, cursor, None, sink)
}

/// [`start_follow`], where a fresh follow first sends the last `tail` lines
/// (`None` = [`LOG_TAIL`]; `/logs n` asks for `n`).
pub fn start_follow_tail(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    cursor: Option<&str>,
    tail: Option<usize>,
    sink: impl LogSink,
) -> Result<Follow, ApiError> {
    require_cap(capabilities, "logs")?;
    let mut req = follow_request(cursor)?;
    if req.tail.is_some() {
        if let Some(n) = tail {
            req.tail = Some(n.clamp(1, MAX_FOLLOW_TAIL));
        }
    }
    let FollowRequest { tail, start, last } = req;
    let stream = client
        .sandbox(sandbox.to_string())
        .logs_stream(tail, start, None)?;
    let closer = stream.closer()?;
    let stopping = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&stopping);
    let thread = std::thread::Builder::new()
        .name(format!("logs-{sandbox}"))
        .spawn(move || pump(stream, last, sink, &flag))
        .map_err(|e| ApiError::internal(format!("spawn log reader: {e}")))?;
    Ok(Follow {
        closer,
        stopping,
        thread,
    })
}

/// The last `n` lines of `sandbox`'s log (the Overview's Recent logs).
pub fn recent(
    client: &SandboxClient,
    capabilities: &[String],
    sandbox: &str,
    n: usize,
) -> Result<Vec<LogLineDto>, ApiError> {
    require_cap(capabilities, "logs")?;
    let lines = client.sandbox(sandbox.to_string()).logs(Some(n))?;
    Ok(lines.into_iter().map(LogLineDto::from).collect())
}

/// Every open follow, by handle id.
#[derive(Default)]
pub struct LogStreams {
    next: AtomicU32,
    open: Mutex<HashMap<u32, Follow>>,
}

impl LogStreams {
    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Follow>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Track `follow`; also forgets follows whose stream already ended.
    pub fn insert(&self, follow: Follow) -> LogsHandle {
        let id = self.next.fetch_add(1, Ordering::Relaxed) + 1;
        let mut open = self.lock();
        let ended: Vec<u32> = open
            .iter()
            .filter(|(_, f)| f.is_finished())
            .map(|(id, _)| *id)
            .collect();
        for id in ended {
            if let Some(f) = open.remove(&id) {
                f.stop();
            }
        }
        open.insert(id, follow);
        LogsHandle { id }
    }

    /// Stop `handle`'s follow; `false` when it is not open.
    pub fn stop(&self, handle: LogsHandle) -> bool {
        let follow = self.lock().remove(&handle.id);
        match follow {
            Some(f) => {
                f.stop();
                true
            }
            None => false,
        }
    }

    /// How many follows are tracked.
    pub fn len(&self) -> usize {
        self.lock().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Follow `sandbox`'s logs, resuming after `cursor` when given. Lines go to
/// `on_line`; stop with `logs_stop`.
#[tauri::command]
pub async fn logs_follow(
    app: AppHandle,
    sandbox: String,
    cursor: Option<String>,
    tail: Option<usize>,
    on_line: Channel<LogEvent>,
) -> Result<LogsHandle, ApiError> {
    blocking(move || {
        let (_, status) = connect(&app)?;
        require_cap(&status.capabilities, "logs")?;
        // Straight to the sandbox's control socket (spec §4.2), like
        // terminals; it exists only while the sandbox runs.
        let client = SandboxClient::for_sandbox(&sandbox).map_err(|e| match e {
            nanosb_client::Error::Connect(_) => ApiError::new(
                ApiErrorCode::Conflict,
                format!("{sandbox} is not running: its logs stream only while it runs"),
            ),
            other => other.into(),
        })?;
        let follow = start_follow_tail(
            &client,
            &status.capabilities,
            &sandbox,
            cursor.as_deref(),
            tail,
            on_line,
        )?;
        Ok(app.state::<LogStreams>().insert(follow))
    })
    .await
}

/// End a follow started by `logs_follow` (idempotent).
#[tauri::command]
pub async fn logs_stop(app: AppHandle, handle: LogsHandle) -> Result<(), ApiError> {
    blocking(move || {
        app.state::<LogStreams>().stop(handle);
        Ok(())
    })
    .await
}

/// The last `n` (≤ 50) lines of `sandbox`'s log.
#[tauri::command]
pub async fn logs_recent(
    app: AppHandle,
    sandbox: String,
    n: usize,
) -> Result<Vec<LogLineDto>, ApiError> {
    blocking(move || {
        let (client, status) = connect(&app)?;
        recent(&client, &status.capabilities, &sandbox, n.min(50))
    })
    .await
}

/// Lines a creating pane's Show log reveals.
pub const BOOT_LOG_LINES: usize = 40;

/// The most of the boot log read from its end (a long-lived sandbox's
/// supervisor log grows; only its tail matters).
const BOOT_LOG_WINDOW: u64 = 64 * 1024;

/// The last `n` lines of the supervisor log a sandbox writes from its first
/// moment (`<sandboxes_root>/<sandbox>/logs/supervisor.log`: image pull,
/// network, VM boot), terminal colour codes removed. No log yet (the create
/// has not spawned the supervisor): no lines. `sandbox` must be a plain
/// name; the path is never taken from the WebView.
pub fn boot_log_tail(
    sandboxes_root: &std::path::Path,
    sandbox: &str,
    n: usize,
) -> Result<Vec<String>, ApiError> {
    use std::io::{Read, Seek, SeekFrom};
    if sandbox.is_empty()
        || sandbox == "."
        || sandbox == ".."
        || sandbox.contains(['/', '\\', '\0'])
    {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            format!("not a sandbox name: {sandbox:?}"),
        ));
    }
    let path = sandboxes_root
        .join(sandbox)
        .join("logs")
        .join("supervisor.log");
    let mut file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(ApiError::internal(format!("read {}: {e}", path.display()))),
    };
    let len = file
        .metadata()
        .map_err(|e| ApiError::internal(format!("read {}: {e}", path.display())))?
        .len();
    let start = len.saturating_sub(BOOT_LOG_WINDOW);
    let mut buf = Vec::new();
    file.seek(SeekFrom::Start(start))
        .and_then(|_| file.read_to_end(&mut buf))
        .map_err(|e| ApiError::internal(format!("read {}: {e}", path.display())))?;
    let text = String::from_utf8_lossy(&buf);
    let mut lines: Vec<&str> = text.lines().collect();
    if start > 0 && !lines.is_empty() {
        // The window starts mid-line.
        lines.remove(0);
    }
    let from = lines.len().saturating_sub(n);
    Ok(lines[from..].iter().map(|l| strip_ansi(l)).collect())
}

/// `s` without ANSI escape sequences (CSI `ESC [ … letter`, and lone ESCs).
fn strip_ansi(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\u{1b}' {
            out.push(c);
            continue;
        }
        if chars.peek() == Some(&'[') {
            chars.next();
            for c in chars.by_ref() {
                if c.is_ascii_alphabetic() {
                    break;
                }
            }
        }
    }
    out
}

/// The last [`BOOT_LOG_LINES`] lines of pane `pane_id`'s boot log (its
/// sandbox resolved here, never named by the WebView).
#[tauri::command]
pub async fn pane_boot_log(app: AppHandle, pane_id: u32) -> Result<Vec<String>, ApiError> {
    let sandbox = app
        .state::<crate::commands::workspace::Workspace>()
        .sandbox_of(pane_id)?;
    blocking(move || {
        boot_log_tail(
            &nanosb_host::supervisor::sandboxes_root(),
            &sandbox,
            BOOT_LOG_LINES,
        )
    })
    .await
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::{Duration, Instant};

    use nanosb_client::protocol::{Response, StreamEvent};
    use nanosb_client::testserver::FakeHelper;

    use super::*;

    #[test]
    fn boot_log_tail_is_the_last_lines_without_colour_codes() {
        let root = tempfile::tempdir().unwrap();
        assert_eq!(
            boot_log_tail(root.path(), "sb", 40).unwrap(),
            Vec::<String>::new()
        );
        let logs = root.path().join("sb/logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut text = String::new();
        for i in 0..60 {
            text.push_str(&format!(
                "\u{1b}[2m2026-12-09T10:00:{i:02}Z\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m line {i}\n"
            ));
        }
        std::fs::write(logs.join("supervisor.log"), text).unwrap();
        let tail = boot_log_tail(root.path(), "sb", BOOT_LOG_LINES).unwrap();
        assert_eq!(tail.len(), 40);
        assert_eq!(tail[0], "2026-12-09T10:00:20Z  INFO line 20");
        assert_eq!(tail[39], "2026-12-09T10:00:59Z  INFO line 59");
    }

    #[test]
    fn boot_log_tail_reads_only_the_end_of_a_long_log() {
        let root = tempfile::tempdir().unwrap();
        let logs = root.path().join("big/logs");
        std::fs::create_dir_all(&logs).unwrap();
        let mut text = "x".repeat(200 * 1024);
        text.push_str("\nlast one\n");
        std::fs::write(logs.join("supervisor.log"), text).unwrap();
        assert_eq!(boot_log_tail(root.path(), "big", 3).unwrap(), ["last one"]);
    }

    #[test]
    fn boot_log_tail_refuses_a_path() {
        let root = tempfile::tempdir().unwrap();
        for bad in ["", "..", ".", "../etc", "a/b"] {
            let err = boot_log_tail(root.path(), bad, 40).unwrap_err();
            assert_eq!(err.code, ApiErrorCode::NotFound, "{bad:?}");
        }
    }

    struct Collect(mpsc::Sender<LogEvent>);

    impl LogSink for Collect {
        fn send(&mut self, ev: LogEvent) -> Result<(), String> {
            self.0.send(ev).map_err(|e| e.to_string())
        }
    }

    fn line(cursor: u64, data: &str) -> Response {
        Response::Event(StreamEvent::Log(LogLine {
            cursor,
            timestamp_ms: 1_700_000_000_000,
            source: LogSource::System,
            data: data.into(),
        }))
    }

    fn caps() -> Vec<String> {
        vec!["lifecycle".into(), "logs".into()]
    }

    fn recv(rx: &mpsc::Receiver<LogEvent>) -> LogEvent {
        rx.recv_timeout(Duration::from_secs(5)).expect("log event")
    }

    #[test]
    fn logs_follow_resumes_from_cursor() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&line(41, "already shown"));
        h.push_response(&line(42, "next"));
        h.push_response(&line(43, "after"));
        h.push_response(&Response::Event(StreamEvent::Done));
        let client = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let follow = start_follow(&client, &caps(), "box", Some("41"), Collect(tx)).unwrap();
        let got: Vec<LogEvent> = (0..3).map(|_| recv(&rx)).collect();
        let data: Vec<String> = got
            .iter()
            .filter_map(|e| match e {
                LogEvent::Line { line } => Some(format!("{}:{}", line.cursor, line.data)),
                LogEvent::End { .. } => None,
            })
            .collect();
        assert_eq!(data, vec!["42:next", "43:after"], "{got:?}");
        assert_eq!(got[2], LogEvent::End { error: None });
        follow.stop();
        let req = &h.requests()[0];
        assert!(req.contains(r#""cursor":42"#), "resumes after 41: {req}");
        assert!(req.contains(r#""follow":true"#), "{req}");
        assert!(!req.contains("tail"), "a resume sends no tail: {req}");
    }

    #[test]
    fn logs_n_asks_for_n_lines_of_history() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&Response::Event(StreamEvent::Done));
        let client = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let follow =
            start_follow_tail(&client, &caps(), "box", None, Some(20), Collect(tx)).unwrap();
        assert_eq!(recv(&rx), LogEvent::End { error: None });
        follow.stop();
        let req = &h.requests()[0];
        assert!(req.contains(r#""tail":20"#), "{req}");

        // A resume ignores the tail: it continues after its cursor.
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&Response::Event(StreamEvent::Done));
        let (tx, rx) = mpsc::channel();
        let follow =
            start_follow_tail(&client, &caps(), "box", Some("3"), Some(20), Collect(tx)).unwrap();
        assert_eq!(recv(&rx), LogEvent::End { error: None });
        follow.stop();
        let req = h.requests().last().cloned().unwrap();
        assert!(!req.contains("tail"), "{req}");
    }

    #[test]
    fn a_fresh_follow_starts_from_the_tail() {
        assert_eq!(
            follow_request(None).unwrap(),
            FollowRequest {
                tail: Some(LOG_TAIL),
                start: None,
                last: None
            }
        );
        assert_eq!(
            follow_request(Some("9")).unwrap(),
            FollowRequest {
                tail: None,
                start: Some(10),
                last: Some(9)
            }
        );
        let bad = follow_request(Some("x")).unwrap_err();
        assert_eq!(bad.code, ApiErrorCode::Conflict);
    }

    #[test]
    fn logs_stop_ends_the_stream_and_its_thread() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&line(0, "hello"));
        // No `done`: the stream would stay open forever.
        let client = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let streams = LogStreams::default();
        let follow = start_follow(&client, &caps(), "box", None, Collect(tx)).unwrap();
        let handle = streams.insert(follow);
        assert!(matches!(recv(&rx), LogEvent::Line { .. }));
        assert_eq!(streams.len(), 1);

        let start = Instant::now();
        assert!(streams.stop(handle), "the follow was open");
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "stop returns promptly (the reader thread was joined)"
        );
        assert_eq!(recv(&rx), LogEvent::End { error: None });
        assert!(streams.is_empty());
        assert!(!streams.stop(handle), "a second stop is a no-op");
        // The fake helper's connection was hung up too: dropping it returns.
    }

    #[test]
    fn a_failed_stream_reports_why() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&Response::Error(
            nanosb_client::protocol::ProtocolError::invalid_state("sandbox stopped"),
        ));
        let client = SandboxClient::connect(h.path()).unwrap();
        let (tx, rx) = mpsc::channel();
        let follow = start_follow(&client, &caps(), "box", None, Collect(tx)).unwrap();
        match recv(&rx) {
            LogEvent::End { error: Some(e) } => assert!(e.contains("sandbox stopped"), "{e}"),
            other => panic!("expected an error end, got {other:?}"),
        }
        follow.stop();
    }

    #[test]
    fn recent_returns_the_last_lines() {
        let h = FakeHelper::start();
        h.push_response(&Response::Logs {
            lines: vec![LogLine {
                cursor: 3,
                timestamp_ms: 0,
                source: LogSource::Stdout,
                data: "ready".into(),
            }],
            next_cursor: Some(4),
        });
        let client = SandboxClient::connect(h.path()).unwrap();
        let got = recent(&client, &caps(), "box", 4).unwrap();
        assert_eq!(got[0].data, "ready");
        assert_eq!(got[0].cursor, "3");
        assert_eq!(got[0].source, "stdout");
        assert!(h.requests()[0].contains(r#""tail":4"#));
    }
}
