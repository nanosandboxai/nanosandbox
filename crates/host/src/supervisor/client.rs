//! Client library for the supervisor control socket.
//!
//! Provides connect/request/attach streams for CLI and TUI use.

use crate::supervisor::{
    sandbox_dir, AttachFrame, ControlRequest, ControlResponse, SupervisorState,
};
use nanosb_platform::local::LocalStream;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Error type for supervisor client operations.
#[derive(Debug)]
pub enum ClientError {
    NotRunning(String),
    ConnectionFailed(String),
    RequestFailed(String),
    ProtocolError(String),
    IoError(std::io::Error),
}

impl std::fmt::Display for ClientError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ClientError::NotRunning(msg) => write!(f, "sandbox not running: {}", msg),
            ClientError::ConnectionFailed(msg) => write!(f, "connection failed: {}", msg),
            ClientError::RequestFailed(msg) => write!(f, "request failed: {}", msg),
            ClientError::ProtocolError(msg) => write!(f, "protocol error: {}", msg),
            ClientError::IoError(e) => write!(f, "io error: {}", e),
        }
    }
}

impl std::error::Error for ClientError {}

impl From<std::io::Error> for ClientError {
    fn from(e: std::io::Error) -> Self {
        ClientError::IoError(e)
    }
}

/// Result type for supervisor client operations.
pub type ClientResult<T> = Result<T, ClientError>;

/// Supervisor client for communicating with a running supervisor.
pub struct SupervisorClient {
    sandbox_name: String,
    sandbox_dir: PathBuf,
}

/// What a sandbox's supervisor does ([`SupervisorClient::life`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Life {
    /// There is none.
    Down,
    /// It is on its way out, and says so in its state: the sandbox is over (a
    /// restart that failed), or it was told to stop.
    Ending,
    /// It runs the sandbox, or starts it.
    Up,
}

/// For the user: a run ended, and nothing says how ([`ended_unseen`]).
pub const ENDED_UNSEEN: &str =
    "It ended without a word: the computer restarted, or its process was killed.";

/// `state` of a run in the sandbox folder `dir` whose supervisor is gone without
/// having written the end (it was killed): that the run is over is known, how it
/// ended is not (255). It lived at least until the last word in its files. One that
/// had been asked to stop ([`SupervisorState::stop_asked`]) was stopped, also while
/// starting, and keeps that word.
pub fn ended_unseen(dir: &Path, state: SupervisorState) -> SupervisorState {
    use crate::supervisor::SandboxState;
    let written = |file: &str| dir.join(file).metadata().and_then(|m| m.modified()).ok();
    let files = ["state.json", "logs/supervisor.log", "logs/console.jsonl"];
    let last = files.into_iter().filter_map(written).max();
    let last = last.unwrap_or_else(std::time::SystemTime::now);
    let last = chrono::DateTime::<chrono::Utc>::from(last);
    SupervisorState {
        state: match state.state {
            SandboxState::Running => SandboxState::Stopped,
            _ if state.stop_asked => SandboxState::Stopped,
            _ => SandboxState::Error,
        },
        pid: None,
        exit_code: Some(255),
        exited_at_ms: Some(last.timestamp_millis() as u64),
        supervisor_pid: None,
        boot: None,
        exec_ready: false,
        ended_unseen: true,
        ..state
    }
}

/// Whether `end`, a terminal state, is the end of the run that `state` was of: the
/// supervisor that wrote it says so by its creation stamp. Where one has none (an
/// earlier version's) that can't be told, and counts as yes.
pub fn is_end_of(end: &SupervisorState, state: &SupervisorState) -> bool {
    let stamps = end.supervisor_created.zip(state.supervisor_created);
    !end.state.is_active() && stamps.is_none_or(|(a, b)| a == b)
}

/// Whether the supervisor process `state` names still runs. Not one that
/// ended and is not reaped yet, nor a later process with its pid (known by its
/// creation stamp, or, where an older state has none, by being younger than
/// the run and another program).
fn supervisor_alive(state: &SupervisorState) -> bool {
    use nanosb_platform::process::ProcessHandle;
    let Some(pid) = state.supervisor_pid.filter(|p| *p > 0) else {
        return false;
    };
    match ProcessHandle::open(pid) {
        Ok(p) => match (state.supervisor_created, p.creation_stamp()) {
            (Some(recorded), Ok(stamp)) => recorded == stamp,
            _ => {
                let started = chrono::DateTime::parse_from_rfc3339(&state.started_at)
                    .map(std::time::SystemTime::from);
                // A supervisor computes `started_at` after it was created, but
                // the clock may have been set back since: alone it proves nothing.
                let younger = match (started, p.creation_time()) {
                    (Ok(started), Ok(created)) => created > started + Duration::from_secs(1),
                    _ => false,
                };
                !younger || super::vm::may_be_ours(pid)
            }
        },
        Err(e) => e.kind() != std::io::ErrorKind::NotFound,
    }
}

/// Whether a server is at the local endpoint `path`.
pub fn is_served(path: &Path) -> bool {
    served(LocalStream::connect(path).map(drop))
}

/// Whether a server is there, by what a connect to it said. (`TimedOut`: on Windows
/// every instance of its pipe stayed busy.)
fn served(connect: std::io::Result<()>) -> bool {
    connect.map_or_else(|e| e.kind() == std::io::ErrorKind::TimedOut, |()| true)
}

impl SupervisorClient {
    /// Create a new client for the given sandbox name. With text that is no name
    /// there is no such sandbox, and its folder can't be used ([`sandbox_dir`]).
    pub fn new(sandbox_name: &str) -> Self {
        Self {
            sandbox_name: sandbox_name.to_string(),
            sandbox_dir: sandbox_dir(sandbox_name),
        }
    }

    /// A client for the sandbox whose state directory is `sandbox_dir` (any
    /// state root, e.g. one a gc scan walks), named after the directory.
    pub fn at(sandbox_dir: PathBuf) -> Self {
        let sandbox_name = sandbox_dir
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        Self {
            sandbox_name,
            sandbox_dir,
        }
    }

    /// Get the sandbox directory path.
    pub fn sandbox_dir(&self) -> &Path {
        &self.sandbox_dir
    }

    /// Get the control socket path.
    pub fn control_socket_path(&self) -> PathBuf {
        self.sandbox_dir.join("control.sock")
    }

    /// Get the console log path.
    pub fn console_log_path(&self) -> PathBuf {
        self.sandbox_dir.join("logs").join("console.log")
    }

    /// Check whether the supervisor is actually alive: a connectable control
    /// socket, or a live owner PID for a non-terminal sandbox.
    pub fn is_running(&self) -> bool {
        self.life() != Life::Down
    }

    /// Whether the supervisor is alive, as [`SupervisorClient::is_running`] says
    /// it, and whether it goes on.
    pub fn life(&self) -> Life {
        // Once for each look: a Windows pipe can be busy for the next one.
        let endpoint = self.control_socket_path();
        let answered = is_served(&endpoint);
        let Some(state) = self.read_state() else {
            return if answered { Life::Up } else { Life::Down };
        };
        let over = !state.state.is_active();
        // The final state (terminal, owner dropped) is written after the
        // endpoint is closed; a Windows pipe instance can still accept
        // until the process exits, so it does not count as running.
        //
        // Without an endpoint a terminal (`stopped`/`error`) state means the
        // supervisor finished, even if its reaped PID was reused by an
        // unrelated process (which would make `kill(pid, 0)` falsely succeed).
        if over && (!answered || state.supervisor_pid.is_none()) {
            return Life::Down;
        }
        match supervisor_alive(&state) {
            true if over || state.ending => Life::Ending,
            true => Life::Up,
            // An older one that its state does not name, or another that has
            // written none yet; unless it has just gone, with its endpoint.
            false if answered && endpoint.exists() => Life::Up,
            false => Life::Down,
        }
    }

    /// Wait up to `within` until nothing of the sandbox runs any more: both
    /// its supervisor and its VM ([`super::vm`]) are gone. Only then
    /// has its guest written its last byte to the shared folders. A stop or
    /// kill is acknowledged long before that.
    pub fn wait_down(&self, within: Duration) -> bool {
        let deadline = std::time::Instant::now() + within;
        loop {
            if !self.is_running() && super::vm::vm_of(&self.sandbox_dir) == super::vm::Vm::Gone {
                return true;
            }
            if std::time::Instant::now() >= deadline {
                return false;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Whether the run whose state was `asked` when it was told to stop is over:
    /// its state is terminal or gone, or another supervisor's by now, as somebody
    /// started the sandbox again at once.
    pub fn over_since(&self, asked: Option<&SupervisorState>) -> bool {
        let owner = |s: &SupervisorState| s.supervisor_pid.zip(Some(s.supervisor_created));
        match self.read_state() {
            None => !self.sandbox_dir.exists(),
            Some(now) if !now.state.is_active() => true,
            Some(now) => match (asked.and_then(owner), owner(&now)) {
                (Some(then), Some(now)) => then != now,
                _ => false,
            },
        }
    }

    /// Read the current state from state.json (works even when supervisor is stopped).
    pub fn read_state(&self) -> Option<SupervisorState> {
        let state_path = self.sandbox_dir.join("state.json");
        std::fs::read_to_string(&state_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
    }

    /// [`SupervisorClient::read_state`], where a run whose supervisor is gone
    /// without having written the end is over too ([`ended_unseen`]).
    pub fn settled_state(&self) -> Option<SupervisorState> {
        let state = self.read_state()?;
        // (Asked of the process first: that takes no connection.)
        if !state.state.is_active() || supervisor_alive(&state) || self.life() != Life::Down {
            return Some(state);
        }
        // It may have written the end since, or somebody has started it again.
        let now = self.read_state()?;
        let owner = |s: &SupervisorState| (s.supervisor_pid, s.supervisor_created);
        Some(
            match now.state.is_active() && owner(&now) == owner(&state) {
                true => ended_unseen(&self.sandbox_dir, now),
                false => now,
            },
        )
    }

    /// What the sandbox's last boot wants the user to know
    /// ([`SupervisorState::notices`]), one line each.
    pub fn boot_notices(&self) -> Vec<String> {
        self.read_state().map(|s| s.notices).unwrap_or_default()
    }

    /// Connect to the control socket.
    fn connect(&self) -> ClientResult<LocalStream> {
        let sock_path = self.control_socket_path();
        if !sock_path.exists() {
            return Err(ClientError::NotRunning(format!(
                "supervisor for '{}' is not running (no control socket at {})",
                self.sandbox_name,
                sock_path.display()
            )));
        }
        let stream = LocalStream::connect(&sock_path).map_err(|e| {
            ClientError::ConnectionFailed(format!("{}: {}", sock_path.display(), e))
        })?;
        stream.set_read_timeout(Some(Duration::from_secs(5))).ok();
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        Ok(stream)
    }

    /// Send a request and read the response.
    fn send_request(&self, request: &ControlRequest) -> ClientResult<ControlResponse> {
        let mut stream = self.connect()?;
        let json = serde_json::to_string(request)
            .map_err(|e| ClientError::ProtocolError(format!("serialize: {}", e)))?;

        stream
            .write_all(json.as_bytes())
            .map_err(|e| ClientError::RequestFailed(format!("write: {}", e)))?;
        stream
            .write_all(b"\n")
            .map_err(|e| ClientError::RequestFailed(format!("write newline: {}", e)))?;

        let mut reader = BufReader::new(&stream);
        let mut line = String::new();
        reader
            .read_line(&mut line)
            .map_err(|e| ClientError::RequestFailed(format!("read: {}", e)))?;

        serde_json::from_str(line.trim())
            .map_err(|e| ClientError::ProtocolError(format!("deserialize: {}", e)))
    }

    /// Ping the supervisor.
    pub fn ping(&self) -> ClientResult<String> {
        match self.send_request(&ControlRequest::Ping {})? {
            ControlResponse::Ok { version } => Ok(version),
            ControlResponse::Error { message } => Err(ClientError::RequestFailed(message)),
            _ => Err(ClientError::ProtocolError(
                "unexpected response".to_string(),
            )),
        }
    }

    /// Get sandbox status.
    pub fn status(&self) -> ClientResult<ControlResponse> {
        self.send_request(&ControlRequest::Status {})
    }

    /// Stop the sandbox. Idempotent: a sandbox that already reached a terminal
    /// state is reported as successfully stopped instead of "not running".
    /// A VM whose supervisor died is ended here ([`super::vm::end_orphan`]).
    pub fn stop(&self, force: bool) -> ClientResult<()> {
        if !self.is_running() {
            return super::vm::end_orphan(&self.sandbox_dir)
                .map(|_| ())
                .map_err(ClientError::RequestFailed);
        }
        match self.send_request(&ControlRequest::Stop { force: Some(force) }) {
            Ok(ControlResponse::Ok { .. }) => Ok(()),
            Ok(ControlResponse::Error { message }) => Err(ClientError::RequestFailed(message)),
            Err(ClientError::NotRunning(msg)) => {
                // The supervisor may have hit its deadline between the liveness
                // check and this request; a terminal state means the stop won.
                if self
                    .read_state()
                    .map(|s| !s.state.is_active())
                    .unwrap_or(true)
                {
                    Ok(())
                } else {
                    Err(ClientError::NotRunning(msg))
                }
            }
            Err(e) => Err(e),
            _ => Err(ClientError::ProtocolError(
                "unexpected response".to_string(),
            )),
        }
    }

    /// Dynamically forward a guest port to the same host port via gvproxy.
    /// The supervisor forwards to the guest's loopback so a callback server
    /// that binds loopback-only is reachable from the host browser.
    pub fn expose_port(&self, port: u16) -> ClientResult<()> {
        match self.send_request(&ControlRequest::ExposePort { port }) {
            Ok(ControlResponse::Ok { .. }) => Ok(()),
            Ok(ControlResponse::Error { message }) => Err(ClientError::RequestFailed(message)),
            _ => Err(ClientError::ProtocolError(
                "unexpected response".to_string(),
            )),
        }
    }

    /// Attach to the console (returns scrollback replay).
    /// In a full implementation, this would return a stream.
    pub fn attach(&self) -> ClientResult<Vec<AttachFrame>> {
        let mut stream = self.connect()?;
        let json = serde_json::to_string(&ControlRequest::Attach {})
            .map_err(|e| ClientError::ProtocolError(format!("serialize: {}", e)))?;

        stream
            .write_all(json.as_bytes())
            .map_err(|e| ClientError::RequestFailed(format!("write: {}", e)))?;
        stream
            .write_all(b"\n")
            .map_err(|e| ClientError::RequestFailed(format!("write newline: {}", e)))?;

        let mut reader = BufReader::new(&stream);
        let mut frames = Vec::new();
        let mut line = String::new();

        loop {
            line.clear();
            match reader.read_line(&mut line) {
                Ok(0) => break,
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(frame) = serde_json::from_str::<AttachFrame>(trimmed) {
                        let is_exit = matches!(frame, AttachFrame::Exit { .. });
                        frames.push(frame);
                        if is_exit {
                            break;
                        }
                    }
                }
                // A read timeout surfaces as `WouldBlock` on Unix and
                // `TimedOut` on Windows named pipes.
                Err(ref e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    break
                }
                Err(e) => return Err(ClientError::RequestFailed(format!("read: {}", e))),
            }
        }

        Ok(frames)
    }

    /// Read console log file directly (works even when supervisor is stopped).
    pub fn read_log_file(&self) -> ClientResult<String> {
        let log_path = self.console_log_path();
        std::fs::read_to_string(&log_path).map_err(ClientError::IoError)
    }

    /// Read the last N bytes from the console log file.
    pub fn read_log_tail(&self, n: usize) -> ClientResult<String> {
        let log_path = self.console_log_path();
        let content = std::fs::read(&log_path).map_err(ClientError::IoError)?;
        let len = content.len();
        let start = len.saturating_sub(n);
        Ok(String::from_utf8_lossy(&content[start..]).to_string())
    }
}

/// A live console attach connection: replay + streamed output + input forwarding.
pub struct AttachConnection {
    writer: LocalStream,
    reader: BufReader<LocalStream>,
}

impl AttachConnection {
    pub fn open(client: &SupervisorClient) -> ClientResult<Self> {
        let stream = client.connect()?;
        stream.set_read_timeout(None).ok();
        stream.set_write_timeout(Some(Duration::from_secs(5))).ok();
        let mut writer = stream.try_clone()?;
        let json = serde_json::to_string(&ControlRequest::Attach {})
            .map_err(|e| ClientError::ProtocolError(format!("serialize: {}", e)))?;
        writer
            .write_all(json.as_bytes())
            .map_err(|e| ClientError::RequestFailed(format!("write: {}", e)))?;
        writer
            .write_all(b"\n")
            .map_err(|e| ClientError::RequestFailed(format!("write newline: {}", e)))?;
        Ok(Self {
            writer,
            reader: BufReader::new(stream),
        })
    }

    pub fn writer_clone(&self) -> ClientResult<LocalStream> {
        self.writer
            .try_clone()
            .map_err(|e| ClientError::ConnectionFailed(format!("clone: {}", e)))
    }

    pub fn next_frame(&mut self) -> ClientResult<Option<AttachFrame>> {
        loop {
            let mut line = String::new();
            match self.reader.read_line(&mut line) {
                Ok(0) => return Ok(None),
                Ok(_) => {
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    if let Ok(frame) = serde_json::from_str::<AttachFrame>(trimmed) {
                        return Ok(Some(frame));
                    }
                }
                Err(e) => return Err(ClientError::RequestFailed(format!("read: {}", e))),
            }
        }
    }

    pub fn send_input(&mut self, data: &str) -> ClientResult<()> {
        let frame = serde_json::json!({ "type": "input", "data": data }).to_string();
        self.writer
            .write_all(frame.as_bytes())
            .map_err(|e| ClientError::RequestFailed(format!("write: {}", e)))?;
        self.writer
            .write_all(b"\n")
            .map_err(|e| ClientError::RequestFailed(format!("write newline: {}", e)))?;
        Ok(())
    }
}

#[cfg(test)]
impl SupervisorClient {
    fn with_sandbox_dir(sandbox_name: &str, sandbox_dir: PathBuf) -> Self {
        Self {
            sandbox_name: sandbox_name.to_string(),
            sandbox_dir,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_platform::local::LocalListener;

    /// A Windows pipe of which every instance is busy has a server, which is
    /// serving others.
    #[test]
    fn a_busy_endpoint_is_a_served_one() {
        use std::io::ErrorKind;
        let says = |kind: ErrorKind| served(Err(kind.into()));
        assert!(served(Ok(())) && says(ErrorKind::TimedOut));
        assert!(!says(ErrorKind::NotFound) && !says(ErrorKind::ConnectionRefused));
    }

    /// Nobody asks a sandbox's endpoint in another way, which would take a busy one
    /// for nobody's.
    #[test]
    fn a_probe_of_an_endpoint_goes_through_is_served() {
        fn walk(dir: &Path, found: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(dir).unwrap().flatten() {
                let path = e.path();
                if path.is_dir() {
                    walk(&path, found);
                } else if path.extension().is_some_and(|e| e == "rs")
                    && !path.ends_with("test_endpoint.rs")
                {
                    let text = std::fs::read_to_string(&path).unwrap();
                    let code = text.split("\nmod tests").next().unwrap_or_default();
                    let code: String = code.split_whitespace().collect();
                    let probes = code.split("LocalStream::connect(").skip(1);
                    if probes
                        .filter_map(|rest| rest.split_once(')'))
                        .any(|(_, then)| then.starts_with(".is_ok") || then.starts_with(".is_err"))
                    {
                        found.push(path);
                    }
                }
            }
        }
        let mut found = Vec::new();
        let host = Path::new(env!("CARGO_MANIFEST_DIR"));
        for dir in ["src", "../../src"] {
            walk(&host.join(dir), &mut found);
        }
        assert_eq!(found, Vec::<PathBuf>::new());
    }

    fn reaped_pid() -> i32 {
        #[cfg(unix)]
        let mut cmd = std::process::Command::new("true");
        #[cfg(windows)]
        let mut cmd = {
            let mut c = std::process::Command::new("cmd");
            c.args(["/C", "exit", "0"]);
            c
        };
        let mut child = cmd.spawn().expect("spawn child");
        let pid = child.id() as i32;
        let _ = child.wait();
        pid
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("nanosb-host-{}-{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn client_with_state(
        name: &str,
        state_str: &str,
        supervisor_pid: Option<i32>,
    ) -> (SupervisorClient, PathBuf) {
        let dir = temp_dir(name);
        let json = serde_json::json!({
            "sandbox_name": name,
            "state": state_str,
            "pid": null,
            "exit_code": null,
            "started_at": "0",
            "config_hash": "",
            "supervisor_pid": supervisor_pid,
        });
        std::fs::write(dir.join("state.json"), json.to_string()).unwrap();
        (SupervisorClient::with_sandbox_dir(name, dir.clone()), dir)
    }

    #[test]
    fn is_running_uses_supervisor_liveness_not_socket_existence() {
        let (dead, dead_dir) = client_with_state("dead", "running", Some(reaped_pid()));
        std::fs::write(dead_dir.join("control.sock"), b"").unwrap();
        assert!(!dead.is_running());

        let (live, live_dir) =
            client_with_state("live", "running", Some(std::process::id() as i32));
        assert!(live.is_running());

        let bound_dir = temp_dir("bound");
        let _listener = LocalListener::bind(&bound_dir.join("control.sock")).unwrap();
        let bound = SupervisorClient::with_sandbox_dir("bound", bound_dir.clone());
        assert!(bound.is_running());

        let _ = std::fs::remove_dir_all(&dead_dir);
        let _ = std::fs::remove_dir_all(&live_dir);
        let _ = std::fs::remove_dir_all(&bound_dir);
    }

    /// A Windows pipe that has served one connection may be busy for the next, so
    /// one look connects once. The state of an earlier version names no supervisor:
    /// the endpoint alone says that it runs.
    #[cfg(unix)]
    #[test]
    fn one_look_connects_once() {
        use std::io::Read;
        let (client, dir) = client_with_state("once", "running", None);
        let listener = LocalListener::bind(&dir.join("control.sock")).unwrap();
        let looks = std::thread::spawn(move || {
            let mut n = 0;
            while listener.accept().unwrap().read(&mut [0]).unwrap() == 0 {
                n += 1;
            }
            n
        });
        assert_eq!(client.life(), Life::Up);
        client.connect().unwrap().write_all(b"x").unwrap();
        assert_eq!(looks.join().unwrap(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A stop is over when somebody has started the sandbox again meanwhile, and
    /// does not wait for the end of that run.
    #[test]
    fn a_stopped_run_is_over_when_another_one_has_begun() {
        let (client, dir) = client_with_state("over", "running", Some(7));
        let asked = client.read_state();
        assert!(!client.over_since(asked.as_ref()));
        let (_, dir2) = client_with_state("over", "running", Some(8));
        assert_eq!(dir, dir2);
        assert!(client.over_since(asked.as_ref()));
        client_with_state("over", "stopped", None);
        assert!(client.over_since(asked.as_ref()));
        // An ephemeral sandbox's folder goes.
        std::fs::remove_dir_all(&dir).unwrap();
        assert!(client.over_since(asked.as_ref()));
    }

    /// A supervisor that was killed leaves `running` behind.
    #[test]
    fn a_run_whose_supervisor_is_gone_is_over() {
        use crate::supervisor::SandboxState;
        for (state, over) in [
            ("running", SandboxState::Stopped),
            ("starting", SandboxState::Error),
        ] {
            let (client, dir) = client_with_state(state, state, Some(reaped_pid()));
            let settled = client.settled_state().unwrap();
            assert_eq!((settled.state, settled.exit_code), (over, Some(255)));
            assert!(settled.exited_at_ms.is_some());
            assert!(settled.ended_unseen);
            assert_eq!(client.settled_state(), Some(settled), "the same each time");
            // One that runs, and one that has written its end, stay as they are.
            client_with_state(state, state, Some(std::process::id() as i32));
            assert_eq!(client.settled_state(), client.read_state());
            client_with_state(state, "stopped", None);
            assert_eq!(client.settled_state(), client.read_state());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// One that was asked to stop was stopped: no error, and nothing to say of a
    /// supervisor that went without a word. One that was only tearing down, as its
    /// program ended, took how that ended with it.
    #[test]
    fn a_supervisor_that_died_while_stopping_was_stopped() {
        use crate::supervisor::SandboxState;
        for state in ["running", "starting"] {
            // (A folder of its own: the test above has one of that name.)
            let name = format!("stopping-{state}");
            let (client, dir) = client_with_state(&name, state, Some(reaped_pid()));
            let mut said = client.read_state().unwrap();
            assert!(!said.gone_without_a_word());
            (said.ending, said.stop_asked) = (true, true);
            std::fs::write(
                dir.join("state.json"),
                serde_json::to_string(&said).unwrap(),
            )
            .unwrap();
            let end = client.settled_state().unwrap();
            assert_eq!(
                (end.state, end.exit_code),
                (SandboxState::Stopped, Some(255))
            );
            assert!(end.ended_unseen && !end.gone_without_a_word(), "{end:?}");
            said.stop_asked = false;
            std::fs::write(
                dir.join("state.json"),
                serde_json::to_string(&said).unwrap(),
            )
            .unwrap();
            let end = client.settled_state().unwrap();
            assert!(end.gone_without_a_word(), "{end:?}");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A `state.json` of a version without `ended_unseen` reads as it says, one of
    /// an end that was seen is written without it, and a reader that does not know a
    /// field passes it over.
    #[test]
    fn ended_unseen_and_the_state_files_of_older_versions() {
        use crate::supervisor::{SandboxState, SupervisorState};
        let (client, dir) = client_with_state("old-end", "stopped", None);
        let old = client.settled_state().unwrap();
        assert!(!old.ended_unseen && !old.gone_without_a_word());
        assert_eq!((old.state, old.exit_code), (SandboxState::Stopped, None));
        let written = serde_json::to_string(&old).unwrap();
        assert!(!written.contains("ended_unseen"), "{written}");
        let _ = std::fs::remove_dir_all(&dir);

        // One that was left saying `running`: it is what nobody saw.
        let (client, dir) = client_with_state("old-run", "running", Some(reaped_pid()));
        let end = client.settled_state().unwrap();
        assert!(end.gone_without_a_word(), "{end:?}");
        let written = serde_json::to_string(&end).unwrap();
        assert!(written.contains("\"ended_unseen\":true"), "{written}");
        let newer = written.replace("\"ended_unseen\"", "\"of_a_newer_version\"");
        let read: SupervisorState = serde_json::from_str(&newer).unwrap();
        assert!(!read.ended_unseen);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn is_running_false_for_terminal_state_even_with_live_pid() {
        // Regression: a stopped/errored sandbox whose recorded supervisor PID was
        // reaped and reused by another process must NOT report as running.
        let live = Some(std::process::id() as i32);
        let (stopped, stopped_dir) = client_with_state("t-stopped", "stopped", live);
        assert!(!stopped.is_running());

        let (errored, errored_dir) = client_with_state("t-error", "error", live);
        assert!(!errored.is_running());

        let _ = std::fs::remove_dir_all(&stopped_dir);
        let _ = std::fs::remove_dir_all(&errored_dir);
    }
}
