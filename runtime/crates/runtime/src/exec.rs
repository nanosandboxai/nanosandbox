//! Host-side exec client for next-mode sandboxes over the vsock bridge.
//!
//! libkrun exposes the guest's vsock exec port as a host unix socket
//! (`SandboxConfig::vsock_socket`). This client connects to that socket and
//! speaks the length-prefixed JSON frame protocol implemented by the guest
//! `exec-agent` (`guest/crates/exec-agent`).

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use nanosb_platform::local::LocalStream;
use nanosb_protocol::exec_v2::{self, kind};
use nanosb_protocol::{FsEntry, FsRequest, FsResponse, FsStat, Utf8Carry};

pub use nanosb_protocol::exec_v2::{DetachPolicy, SessionInfo};

use crate::exec_frame::FrameReader;
pub use crate::exec_frame::MAX_FRAME_LEN;

/// Which output stream a chunk came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stream {
    Stdout,
    Stderr,
}

/// A chunk of streamed process output.
#[derive(Debug, Clone)]
pub struct OutputChunk {
    pub stream: Stream,
    pub data: String,
}

/// Options for a single execution.
#[derive(Debug, Clone, Default)]
pub struct ExecOptions {
    /// Working directory inside the guest.
    pub workdir: Option<String>,
    /// Environment variables for the child process.
    pub env: HashMap<String, String>,
    /// Run through `/bin/sh -c` instead of executing directly.
    pub shell: bool,
    /// Kill the process after this many seconds (None/0 = no timeout).
    pub timeout_secs: Option<u64>,
    /// Per-exec resource limits, `RESOURCE=soft:hard` (e.g. `NOFILE=1024:4096`).
    pub rlimits: Vec<String>,
    /// Allocate a PTY (Phase 6).
    pub tty: bool,
    /// Initial PTY columns when `tty` is set.
    pub cols: u16,
    /// Initial PTY rows when `tty` is set.
    pub rows: u16,
    /// Run as the sandbox's workload user (the spec `user`) instead of the
    /// agent's own identity. A root exec agent (resident, as with Docker)
    /// drops to that uid/gid for this session; otherwise it is a no-op.
    pub workload_user: bool,
    /// Run with the agent's own identity (root on a disk root) where the
    /// channel serves as the workload user by default, i.e. a sandbox with no
    /// workload command and no Docker. For the host's own administration of
    /// the guest, never for a caller's command.
    pub agent_identity: bool,
}

impl ExecOptions {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn workdir(mut self, workdir: impl Into<String>) -> Self {
        self.workdir = Some(workdir.into());
        self
    }

    pub fn env(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        self.env.insert(key.into(), value.into());
        self
    }

    pub fn shell(mut self, shell: bool) -> Self {
        self.shell = shell;
        self
    }

    pub fn timeout_secs(mut self, secs: u64) -> Self {
        self.timeout_secs = Some(secs);
        self
    }

    /// Allocate a PTY for the process (interactive programs).
    pub fn tty(mut self, tty: bool) -> Self {
        self.tty = tty;
        if tty && (self.cols == 0 || self.rows == 0) {
            self.cols = 80;
            self.rows = 24;
        }
        self
    }

    /// Set the initial PTY size (used with `tty(true)`).
    pub fn size(mut self, cols: u16, rows: u16) -> Self {
        self.cols = cols;
        self.rows = rows;
        self
    }

    /// Run the command as the sandbox's workload user (see the field).
    pub fn workload_user(mut self, workload_user: bool) -> Self {
        self.workload_user = workload_user;
        self
    }

    /// Run the command with the agent's own identity (see the field).
    pub fn agent_identity(mut self, agent_identity: bool) -> Self {
        self.agent_identity = agent_identity;
        self
    }
}

/// The result of a completed (buffered) execution.
#[derive(Debug, Clone)]
pub struct ExecResult {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
    pub duration_ms: u64,
}

impl ExecResult {
    pub fn success(&self) -> bool {
        self.exit_code == 0
    }
}

/// Error type for exec client operations.
#[derive(Debug)]
pub enum ExecError {
    /// The host socket for the exec channel is missing or unreachable.
    NotAvailable(String),
    /// A frame could not be read/written or was malformed.
    Protocol(String),
    /// The guest agent reported an error.
    Agent(String),
    Io(std::io::Error),
    /// The guest agent refused the connection because it is at its
    /// connection limit (retryable).
    Busy(String),
    /// The guest agent is too old for the requested feature (e.g. persistent
    /// sessions need exec channel v2).
    Unsupported(String),
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecError::NotAvailable(m) => write!(f, "exec channel unavailable: {}", m),
            ExecError::Protocol(m) => write!(f, "exec protocol error: {}", m),
            ExecError::Agent(m) => write!(f, "agent error: {}", m),
            ExecError::Io(e) => write!(f, "io error: {}", e),
            ExecError::Busy(m) => write!(f, "{BUSY}: {m}"),
            ExecError::Unsupported(m) => write!(f, "unsupported by guest agent: {}", m),
        }
    }
}

impl std::error::Error for ExecError {}

impl From<std::io::Error> for ExecError {
    fn from(e: std::io::Error) -> Self {
        ExecError::Io(e)
    }
}

/// How an agent with too many connections begins what it says (`conn_limit.rs`).
const BUSY: &str = "exec agent busy";

fn busy(message: &str) -> ExecError {
    let why = message.strip_prefix(BUSY).unwrap_or(message);
    ExecError::Busy(why.trim_start_matches([':', ' ']).to_string())
}

/// Result alias for exec client operations.
pub type ExecResultT<T> = Result<T, ExecError>;

impl ExecError {
    /// The guest's agent is of a version that does not know the request: asking it
    /// again changes nothing.
    pub fn is_unknown_request(&self) -> bool {
        matches!(self, ExecError::Agent(m) if m.starts_with("unknown frame kind"))
    }

    /// Whether retrying the same request may succeed once the guest agent is up.
    ///
    /// The host exec socket exists from VM start (libkrun's vsock acceptor), so
    /// a connection can succeed before the guest agent binds its port; the first
    /// frame then fails with a reset/EOF. Those are retryable.
    fn is_transient(&self) -> bool {
        match self {
            ExecError::NotAvailable(_) | ExecError::Busy(_) => true,
            ExecError::Io(e) => matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            ),
            ExecError::Protocol(_) | ExecError::Agent(_) | ExecError::Unsupported(_) => false,
        }
    }
}

/// How long to keep retrying a new exec while the resident guest agent finishes
/// coming up (the exec socket precedes the agent's vsock listener).
const EXEC_READY_TIMEOUT: Duration = Duration::from_secs(10);
const EXEC_READY_READ_TIMEOUT: Duration = Duration::from_millis(500);

/// Which exec channel framing a connection speaks (see
/// `docs/protocol/exec-channel.md`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ExecProtocol {
    /// Offer v2 (binary framing, persistent sessions) and fall back to v1 when
    /// the guest agent predates it. The default.
    Auto,
    /// Never offer v2 (escape hatch: `NANOSB_EXEC_PROTOCOL=1`).
    V1,
}

/// Framing negotiated for one connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Wire {
    V1,
    V2,
}

/// A live streaming execution handle.
///
/// Feed control with [`ExecHandle::write_stdin`] / [`ExecHandle::signal`] /
/// [`ExecHandle::kill`]; drain output with [`ExecHandle::next_event`] (text) or
/// [`ExecHandle::next_raw_event`] (exact bytes).
pub struct ExecHandle {
    id: String,
    stream: LocalStream,
    wire: Wire,
    /// Buffered, restartable v1 frame decoder: a read that stops part-way
    /// through a frame (timeout, short read) never loses bytes.
    reader: FrameReader,
    /// Same for v2 frames.
    v2: exec_v2::Decoder,
    /// Events read ahead (readiness probe, session handshake), replayed to the
    /// caller before any further reads.
    pending: VecDeque<RawExecEvent>,
    carry_out: Utf8Carry,
    carry_err: Utf8Carry,
}

/// A write-only clone of an [`ExecHandle`]. Shares the underlying exec socket
/// with the original handle, so it can be moved to another thread to feed
/// stdin/resize/signal while the owner drains output events.
pub struct ExecWriter {
    stream: LocalStream,
    wire: Wire,
}

/// A host -> guest control message.
enum Ctl<'a> {
    Stdin(&'a [u8]),
    StdinClose,
    Signal(i32),
    Resize(u16, u16),
    Kill,
    Detach,
}

/// Encode `ctl` as one complete frame for `wire`, ready for a single write.
fn ctl_frame(wire: Wire, ctl: Ctl<'_>) -> ExecResultT<Vec<u8>> {
    Ok(match wire {
        Wire::V2 => match ctl {
            Ctl::Stdin(b) => {
                let mut out = Vec::with_capacity(b.len() + exec_v2::HEADER_LEN);
                for chunk in b.chunks(exec_v2::MAX_DATA_PAYLOAD) {
                    out.extend_from_slice(&exec_v2::encode(kind::STDIN, chunk));
                }
                out
            }
            Ctl::StdinClose => exec_v2::encode(kind::STDIN_CLOSE, &[]),
            Ctl::Signal(signal) => {
                exec_v2::encode_json(kind::SIGNAL, &serde_json::json!({ "signal": signal }))
            }
            Ctl::Resize(cols, rows) => exec_v2::encode_json(
                kind::RESIZE,
                &serde_json::json!({ "cols": cols, "rows": rows }),
            ),
            Ctl::Kill => exec_v2::encode(kind::KILL, &[]),
            Ctl::Detach => exec_v2::encode(kind::SESSION_DETACH, &[]),
        },
        Wire::V1 => {
            let v = match ctl {
                // JSON strings cannot carry arbitrary bytes: send the exact
                // bytes base64-encoded alongside a lossy copy for agents that
                // predate `data_b64` (TTY-6 #294).
                Ctl::Stdin(b) => match std::str::from_utf8(b) {
                    Ok(text) => serde_json::json!({ "type": "stdin", "data": text }),
                    Err(_) => serde_json::json!({
                        "type": "stdin",
                        "data": String::from_utf8_lossy(b),
                        "data_b64": nanosb_protocol::base64_encode(b),
                    }),
                },
                Ctl::StdinClose => serde_json::json!({ "type": "stdin_close" }),
                Ctl::Signal(signal) => serde_json::json!({ "type": "signal", "signal": signal }),
                Ctl::Resize(cols, rows) => {
                    serde_json::json!({ "type": "resize", "cols": cols, "rows": rows })
                }
                Ctl::Kill => serde_json::json!({ "type": "kill" }),
                Ctl::Detach => {
                    return Err(ExecError::Unsupported(
                        "session detach needs exec channel v2".into(),
                    ))
                }
            };
            v1_frame(&serde_json::to_vec(&v).expect("control serializes"))
        }
    })
}

fn v1_frame(body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + body.len());
    out.extend_from_slice(&(body.len() as u32).to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn send_ctl(stream: &mut LocalStream, wire: Wire, ctl: Ctl<'_>) -> ExecResultT<()> {
    let frame = ctl_frame(wire, ctl)?;
    stream.write_all(&frame)?;
    stream.flush()?;
    Ok(())
}

impl ExecWriter {
    /// Write text to the running process's stdin.
    pub fn write_stdin(&mut self, data: &str) -> ExecResultT<()> {
        self.write_stdin_bytes(data.as_bytes())
    }

    /// Write exact bytes to the running process's stdin (lossless on v2 and
    /// on v1 agents that understand `data_b64`).
    pub fn write_stdin_bytes(&mut self, data: &[u8]) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Stdin(data))
    }

    /// Close the process's stdin (signal EOF to the child).
    pub fn close_stdin(&mut self) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::StdinClose)
    }

    /// Send a POSIX signal number to the process.
    pub fn signal(&mut self, signal: i32) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Signal(signal))
    }

    /// Resize the PTY.
    pub fn resize(&mut self, cols: u16, rows: u16) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Resize(cols, rows))
    }

    /// Kill the process.
    pub fn kill(&mut self) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Kill)
    }

    /// Detach from a persistent session: the process keeps running in the
    /// guest and can be re-attached with [`ExecClient::session_attach`].
    pub fn detach(&mut self) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Detach)
    }

    /// Shut down both directions of the shared exec socket. A reader blocked
    /// in [`ExecHandle::next_event`] on the same connection then sees EOF, so
    /// both halves of a split reader/writer can be torn down from either side.
    pub fn shutdown(&self) -> std::io::Result<()> {
        match self.stream.shutdown(std::net::Shutdown::Both) {
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(()),
            other => other,
        }
    }
}

/// One decoded guest event (text output).
#[derive(Debug, Clone)]
pub enum ExecEvent {
    Started { pid: u32 },
    Output(OutputChunk),
    Exit { code: i32 },
    Error { message: String },
}

/// One decoded guest event with output as exact bytes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RawExecEvent {
    Started {
        pid: u32,
    },
    Stdout(Vec<u8>),
    Stderr(Vec<u8>),
    Exit {
        code: i32,
    },
    Error {
        message: String,
    },
    /// A persistent session's state (v2 only).
    SessionInfo(SessionInfo),
    /// Reply to a session listing (v2 only).
    SessionList(Vec<SessionInfo>),
    /// The disks are written (v2 only).
    Flushed(exec_v2::Flushed),
    /// Nothing but the agent runs, or what still does (v2 only).
    Quiesced(exec_v2::Quiesced),
    /// How far the guest's clock was off (v2 only).
    ClockChecked(exec_v2::ClockChecked),
}

#[derive(Serialize)]
struct ExecRequestWire<'a> {
    #[serde(skip_serializing_if = "Option::is_none")]
    id: Option<&'a str>,
    command: &'a str,
    args: &'a [String],
    shell: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    cwd: Option<&'a str>,
    env: &'a HashMap<String, String>,
    timeout_secs: u64,
    #[serde(default)]
    rlimits: &'a [String],
    tty: bool,
    cols: u16,
    rows: u16,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    workload_user: bool,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    agent_identity: bool,
    #[serde(skip_serializing_if = "str::is_empty")]
    quiet_word: &'a str,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
enum ExecEventWire {
    Started { pid: u32 },
    Stdout { data: String },
    Stderr { data: String },
    Exit { code: i32 },
    Error { message: String },
}

/// What a new connection asks the guest for.
enum Open<'a> {
    /// A plain command bound to this connection (JSON request body).
    Plain(&'a [u8]),
    /// A persistent session (v2 only).
    Session(&'a serde_json::Value, DetachPolicy),
    /// Re-attach to a session (v2 only).
    SessionAttach { id: &'a str, since: u64 },
}

/// The most output [`ExecClient::exec_with`] buffers.
pub const MAX_BUFFERED: usize = 64 << 20;

/// `input` in pieces of at most 64 KiB, none cut within a character.
fn input_chunks(input: &str) -> impl Iterator<Item = &str> {
    let mut rest = input;
    std::iter::from_fn(move || {
        let mut at = rest.len().min(64 * 1024);
        while !rest.is_char_boundary(at) {
            at -= 1;
        }
        let (chunk, left) = rest.split_at(at);
        rest = left;
        (!chunk.is_empty()).then_some(chunk)
    })
}

/// Host-side exec client bound to one sandbox's exec socket.
pub struct ExecClient {
    socket: PathBuf,
    protocol: ExecProtocol,
    /// Read/write timeout applied to every connection (None = unbounded).
    io_timeout: Option<Duration>,
    /// Make directories and streamed files as the sandbox's workload user.
    files_as_user: bool,
    /// Set by [`Self::within`]: its connections are cut when time is up.
    cut: Option<std::sync::Arc<Cut>>,
    /// The word its commands name once it made the guest quiet
    /// ([`Self::quiesce`]).
    quiet: std::sync::Mutex<String>,
    /// Whether the VM stands still now ([`Self::with_standstill`]).
    still: Option<Standstill>,
}

type Standstill = std::sync::Arc<dyn Fn() -> bool + Send + Sync>;

impl ExecClient {
    /// Create a client for the sandbox's exec socket path. Offers exec channel
    /// v2 unless `NANOSB_EXEC_PROTOCOL=1` is set.
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        let protocol = match std::env::var("NANOSB_EXEC_PROTOCOL").as_deref() {
            Ok("1") | Ok("v1") => ExecProtocol::V1,
            _ => ExecProtocol::Auto,
        };
        Self {
            socket: socket.into(),
            protocol,
            io_timeout: None,
            files_as_user: false,
            cut: None,
            quiet: Default::default(),
            still: None,
        }
    }

    /// `still` says whether the VM is suspended now (a pause, a snapshot): that time
    /// does not count when an answer stops in its middle.
    pub fn with_standstill(mut self, still: impl Fn() -> bool + Send + Sync + 'static) -> Self {
        self.still = Some(std::sync::Arc::new(still));
        self
    }

    /// Make directories ([`Self::fs_mkdir`]) and streamed files
    /// ([`Self::fs_write_stream_open`]) as the sandbox's workload user, also
    /// where file operations are root's (Docker, or a spec `command`).
    pub fn files_as_workload_user(mut self, on: bool) -> Self {
        self.files_as_user = on;
        self
    }

    /// Choose which exec channel versions to offer.
    pub fn with_protocol(mut self, protocol: ExecProtocol) -> Self {
        self.protocol = protocol;
        self
    }

    /// Bound every blocking read and write on this client's connections (fs
    /// calls and exec alike) by `timeout`, so a wedged guest agent surfaces as
    /// `Io(TimedOut)` instead of blocking the caller forever (TTY-5 #293).
    pub fn with_io_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = Some(timeout);
        self
    }

    /// True if the host socket exists (the VM has booted with the exec bridge).
    pub fn is_available(&self) -> bool {
        self.socket.exists()
    }

    /// Run a command and buffer its output (see [`Self::exec_with`]).
    pub fn exec(&self, command: &str, args: &[&str]) -> ExecResultT<ExecResult> {
        self.exec_with(command, args, ExecOptions::default())
    }

    /// Run a command with options and buffer its output, at most
    /// [`MAX_BUFFERED`] bytes of stdout and stderr together: past that the
    /// call ends with an error (stream the output instead).
    pub fn exec_with(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
    ) -> ExecResultT<ExecResult> {
        let start = Instant::now();
        Self::collect(self.start(command, args, options)?, start, false)
    }

    /// [`Self::exec_with`], with all of `input` given to the command's stdin, and
    /// then its end. A command that ends without reading it all is no error, and
    /// the call ends with the command.
    pub fn exec_with_input(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
        input: &str,
    ) -> ExecResultT<ExecResult> {
        let start = Instant::now();
        let handle = self.start(command, args, options)?;
        let mut writer = handle.try_clone_writer()?;
        let closer = handle.try_clone_writer()?;
        // Beside the reading of its output: a command that writes while it reads
        // would wait for us, and we for it.
        std::thread::scope(|scope| {
            scope.spawn(move || {
                // (It fails when the command is over, or its VM: what the reader
                // is told.)
                let _ = input_chunks(input)
                    .try_for_each(|chunk| writer.write_stdin(chunk))
                    .and_then(|()| writer.close_stdin());
            });
            let result = Self::collect(handle, start, true);
            let _ = closer.shutdown();
            result
        })
    }

    /// Read a command to its end. `fed`: it is given input, which it may leave.
    fn collect(mut handle: ExecHandle, start: Instant, fed: bool) -> ExecResultT<ExecResult> {
        let mut stdout = String::new();
        let mut stderr = String::new();
        loop {
            match handle.next_event(None)? {
                Some(ExecEvent::Output(chunk)) => {
                    if stdout.len() + stderr.len() + chunk.data.len() > MAX_BUFFERED {
                        return Err(ExecError::Protocol(format!(
                            "the command's output is larger than {} MB",
                            MAX_BUFFERED >> 20
                        )));
                    }
                    match chunk.stream {
                        Stream::Stdout => stdout.push_str(&chunk.data),
                        Stream::Stderr => stderr.push_str(&chunk.data),
                    }
                }
                Some(ExecEvent::Exit { code }) => {
                    return Ok(ExecResult {
                        exit_code: code,
                        stdout,
                        stderr,
                        duration_ms: start.elapsed().as_millis() as u64,
                    });
                }
                // The guest agent's words for input that nobody reads any more.
                Some(ExecEvent::Error { message })
                    if fed && message.starts_with("stdin write:") => {}
                Some(ExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(ExecEvent::Started { .. }) => {}
                None => {
                    return Err(ExecError::Protocol(
                        "connection closed before exit".to_string(),
                    ))
                }
            }
        }
    }

    /// Run a command, invoking `on_chunk` for each output chunk; returns exit code.
    pub fn exec_stream<F>(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
        on_chunk: F,
    ) -> ExecResultT<i32>
    where
        F: FnMut(OutputChunk),
    {
        let mut handle = self.start(command, args, options)?;
        let mut on_chunk = on_chunk;
        loop {
            match handle.next_event(None)? {
                Some(ExecEvent::Output(chunk)) => on_chunk(chunk),
                Some(ExecEvent::Exit { code }) => return Ok(code),
                Some(ExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(ExecEvent::Started { .. }) => {}
                None => {
                    return Err(ExecError::Protocol(
                        "connection closed before exit".to_string(),
                    ))
                }
            }
        }
    }

    fn request_json(
        &self,
        id: Option<&str>,
        command: &str,
        args: &[&str],
        options: &ExecOptions,
    ) -> ExecResultT<Vec<u8>> {
        let word = self.quiet.lock().unwrap_or_else(|p| p.into_inner()).clone();
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let req = ExecRequestWire {
            id,
            command,
            args: &args,
            shell: options.shell,
            cwd: options.workdir.as_deref(),
            env: &options.env,
            timeout_secs: options.timeout_secs.unwrap_or(0),
            rlimits: &options.rlimits,
            tty: options.tty,
            cols: options.cols,
            rows: options.rows,
            workload_user: options.workload_user,
            agent_identity: options.agent_identity,
            quiet_word: &word,
        };
        serde_json::to_vec(&req)
            .map_err(|e| ExecError::Protocol(format!("serialize request: {}", e)))
    }

    /// Start a command and return a streaming handle.
    pub fn start(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
    ) -> ExecResultT<ExecHandle> {
        let id = uuid::Uuid::new_v4().to_string();
        let wire = self.request_json(Some(&id), command, args, &options)?;
        let mut handle = self.open_with_retry(&Open::Plain(&wire))?;
        handle.id = id;
        Ok(handle)
    }

    /// Kill the command with this [`ExecHandle::id`], over a connection of its own.
    /// For one that reads no input while more is written to it: its own connection
    /// takes no Kill then, and the guest may not learn that it was closed. (An agent
    /// of an earlier version ignores it.)
    pub fn end(&self, id: &str) -> ExecResultT<()> {
        let mut h = self.connect_v2_when_free()?;
        let id = serde_json::json!({ "id": id });
        h.send_raw(&exec_v2::encode_json(kind::KILL, &id))?;
        // It has no answer of its own: once the next frame is answered it was read.
        h.sessions().map(drop)
    }

    /// Start a persistent session (exec channel v2): the command keeps running
    /// when this connection drops, per `policy`, and can be re-attached with
    /// [`ExecClient::session_attach`]. Returns the handle and the session id /
    /// pid; output then streams on the handle as for [`ExecClient::start`].
    pub fn session_open(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
        policy: DetachPolicy,
    ) -> ExecResultT<(ExecHandle, SessionInfo)> {
        let body = self.request_json(None, command, args, &options)?;
        let request: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| ExecError::Protocol(format!("serialize request: {}", e)))?;
        let mut handle = self.open_with_retry(&Open::Session(&request, policy))?;
        let info = handle.await_session_info()?;
        Ok((handle, info))
    }

    /// Re-attach to session `id`, receiving every output byte after offset
    /// `since` that the guest still holds (up to 1 MiB), then live output.
    pub fn session_attach(&self, id: &str, since: u64) -> ExecResultT<(ExecHandle, SessionInfo)> {
        let mut handle = self.open_with_retry(&Open::SessionAttach { id, since })?;
        let info = handle.await_session_info()?;
        Ok((handle, info))
    }

    /// List the guest's persistent sessions.
    pub fn session_list(&self) -> ExecResultT<Vec<SessionInfo>> {
        self.connect_v2()?.sessions()
    }

    /// See [`flush_guest`].
    fn flush(&self, hold: bool) -> ExecResultT<()> {
        let mut h = self.connect_v2_when_free()?;
        h.send_raw(&exec_v2::encode_json(kind::FLUSH, &exec_v2::Flush { hold }))?;
        loop {
            match h.next_raw_event(None)? {
                Some(RawExecEvent::Flushed(done)) => {
                    if hold && !done.held {
                        // Written, but a program may still write after this.
                        tracing::warn!("the guest's disks are written, but not all held");
                    }
                    return match done.errors.as_slice() {
                        [] => Ok(()),
                        errors => Err(ExecError::Io(std::io::Error::other(errors.join("; ")))),
                    };
                }
                Some(RawExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(_) => {}
                None => return Err(ExecError::NotAvailable("connection closed".into())),
            }
        }
    }

    /// Tell the guest this computer's time, now. Its agent sets the guest's clock
    /// when that is off by more than a second. An agent of a version that does not
    /// know the request: [`ExecError::is_unknown_request`].
    pub fn tell_time(&self) -> ExecResultT<exec_v2::ClockChecked> {
        let mut h = self.connect_v2()?;
        // Read last, right before it is sent.
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let unix_ms = now.map_or(0, |d| d.as_millis() as u64);
        h.send_raw(&exec_v2::encode_json(
            kind::CLOCK,
            &exec_v2::Clock { unix_ms },
        ))?;
        loop {
            match h.next_raw_event(None)? {
                Some(RawExecEvent::ClockChecked(done)) => return Ok(done),
                Some(RawExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(_) => {}
                None => return Err(ExecError::NotAvailable("connection closed".into())),
            }
        }
    }

    /// End everything in the guest but its agent; programs have `grace` to end by
    /// themselves. Only this client runs commands there after that,
    /// until the VM ends. `Err` also when something still runs, or the agent is of
    /// a version that can't do this.
    pub fn quiesce(&self, grace: Duration) -> ExecResultT<()> {
        let word = uuid::Uuid::new_v4().to_string();
        let mut h = self.connect_v2_when_free()?;
        *self.quiet.lock().unwrap_or_else(|p| p.into_inner()) = word.clone();
        let ask = exec_v2::Quiesce {
            word,
            grace_secs: grace.as_secs(),
        };
        h.send_raw(&exec_v2::encode_json(kind::QUIESCE, &ask))?;
        loop {
            match h.next_raw_event(None)? {
                Some(RawExecEvent::Quiesced(done)) if done.left.is_empty() => return Ok(()),
                Some(RawExecEvent::Quiesced(done)) => {
                    let left = done.left.join(", ");
                    return Err(ExecError::Agent(format!("still running: {left}")));
                }
                Some(RawExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(_) => {}
                None => return Err(ExecError::NotAvailable("connection closed".into())),
            }
        }
    }

    /// Kill and forget session `id`.
    pub fn session_close(&self, id: &str) -> ExecResultT<SessionInfo> {
        let mut h = self.connect_v2()?;
        h.send_raw(&exec_v2::encode_json(
            kind::SESSION_CLOSE,
            &serde_json::json!({ "id": id }),
        ))?;
        h.await_session_info()
    }

    /// A fresh v2 connection (no command started).
    fn connect_v2(&self) -> ExecResultT<ExecHandle> {
        let mut h = ExecHandle::new(self.connect()?);
        if self.protocol == ExecProtocol::V1 || h.negotiate()? != Wire::V2 {
            return Err(ExecError::Unsupported(
                "persistent sessions need exec channel v2".into(),
            ));
        }
        Ok(h)
    }

    /// [`Self::connect_v2`] for what has to be done, as the VM or a command must end: an agent with
    /// too many connections has a free one soon. Until the time of
    /// [`ExecClient::within`] is over, else for [`EXEC_READY_TIMEOUT`].
    fn connect_v2_when_free(&self) -> ExecResultT<ExecHandle> {
        let deadline = Instant::now() + EXEC_READY_TIMEOUT;
        let mut attempt = 0u32;
        loop {
            match self.connect_v2() {
                // (Once the time is over no connection can be made any more.)
                Err(ExecError::Busy(_)) if self.cut.is_some() || Instant::now() < deadline => {
                    attempt += 1;
                    std::thread::sleep(retry_backoff(attempt));
                }
                done => return done,
            }
        }
    }

    fn open_with_retry(&self, open: &Open<'_>) -> ExecResultT<ExecHandle> {
        // No socket means the VM is not up: fail fast. Retry only when the
        // socket exists but the resident agent is not listening yet; within a
        // time limit the agent is known to be up, so a connection that ends
        // means that the VM went away.
        if !self.socket.exists() {
            return Err(ExecError::NotAvailable(format!(
                "no exec socket at {}",
                self.socket.display()
            )));
        }
        let deadline = Instant::now() + EXEC_READY_TIMEOUT;
        let mut attempt = 0u32;
        loop {
            attempt += 1;
            match self.try_open(open) {
                Ok(handle) => return Ok(handle),
                Err(e)
                    if e.is_transient()
                        && Instant::now() < deadline
                        && (self.cut.is_none() || matches!(e, ExecError::Busy(_))) =>
                {
                    std::thread::sleep(retry_backoff(attempt));
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// One attempt: connect, negotiate, send the request, and await the
    /// agent's first event. A reset/EOF here means the resident agent has not
    /// bound its port yet; the caller retries. A read timeout means the agent
    /// is up but has not greeted yet (e.g. an interactive caller that writes
    /// stdin first), so the handle is returned without consuming anything.
    fn try_open(&self, open: &Open<'_>) -> ExecResultT<ExecHandle> {
        let mut handle = ExecHandle::new(self.connect()?);
        if self.protocol == ExecProtocol::Auto {
            handle.negotiate()?;
        }
        let frame = match (open, handle.wire) {
            (Open::Plain(body), Wire::V1) => v1_frame(body),
            (Open::Plain(body), Wire::V2) => exec_v2::encode(kind::REQ, body),
            (Open::Session(request, policy), Wire::V2) => exec_v2::encode_json(
                kind::SESSION_OPEN,
                &serde_json::json!({ "request": request, "policy": policy }),
            ),
            (Open::SessionAttach { id, since }, Wire::V2) => exec_v2::encode_json(
                kind::SESSION_ATTACH,
                &exec_v2::SessionAttach {
                    id: id.to_string(),
                    since: *since,
                },
            ),
            (_, Wire::V1) => {
                return Err(ExecError::Unsupported(
                    "persistent sessions need exec channel v2".into(),
                ))
            }
        };
        handle.send_raw(&frame)?;
        match handle.next_raw_event(Some(EXEC_READY_READ_TIMEOUT)) {
            Ok(Some(RawExecEvent::Error { message })) if message.starts_with(BUSY) => {
                Err(busy(&message))
            }
            Ok(Some(RawExecEvent::Error { message }))
                if matches!(open, Open::SessionAttach { .. }) =>
            {
                Err(ExecError::Agent(message))
            }
            Ok(Some(ev)) => {
                handle.pending.push_back(ev);
                Ok(handle)
            }
            Ok(None) => Err(ExecError::NotAvailable(
                "exec agent closed the connection before starting".to_string(),
            )),
            Err(ExecError::Io(ref e))
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) =>
            {
                Ok(handle)
            }
            Err(e) => Err(e),
        }
    }

    /// Connect to the host exec socket.
    fn connect(&self) -> ExecResultT<LocalStream> {
        if !self.socket.exists() {
            return Err(ExecError::NotAvailable(format!(
                "no exec socket at {}",
                self.socket.display()
            )));
        }
        let stream = LocalStream::connect(&self.socket).map_err(|e| {
            ExecError::NotAvailable(format!("connect {}: {}", self.socket.display(), e))
        })?;
        if let Some(timeout) = self.io_timeout {
            stream
                .set_read_timeout(Some(timeout))
                .and_then(|_| stream.set_write_timeout(Some(timeout)))
                .map_err(|e| ExecError::NotAvailable(format!("set socket timeout: {e}")))?;
        }
        if let Some(cut) = &self.cut {
            cut.track(&stream)?;
        }
        Ok(stream)
    }
}

/// Restrict a sandbox's host exec socket to its owner and verify it (mode
/// 0600 on Unix, a user-only DACL on Windows). Anyone who can connect to it
/// can run commands in the guest, and the socket is created with the
/// process umask (TTY-9 #297).
pub fn secure_exec_socket(path: &std::path::Path) -> std::io::Result<()> {
    nanosb_platform::sys::secure_socket_file(path)
}

impl ExecClient {
    /// Check that the guest agent itself (not just libkrun's vsock acceptor)
    /// answers; returns the exec channel version it speaks (1 or 2). Used as
    /// the readiness signal (TTY-4 #292).
    pub fn probe(&self) -> ExecResultT<u8> {
        let mut h = ExecHandle::new(self.connect()?);
        match self.protocol {
            ExecProtocol::Auto => h.negotiate().map(|w| match w {
                Wire::V1 => 1,
                Wire::V2 => 2,
            }),
            ExecProtocol::V1 => self.fs_exists("/").map(|_| 1),
        }
    }
}

/// Cuts an exec short: its connections, and none after.
#[derive(Default)]
struct Cut {
    done: std::sync::atomic::AtomicBool,
    streams: std::sync::Mutex<Vec<LocalStream>>,
}

impl Cut {
    fn cut(&self) {
        self.done.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut streams = self.streams.lock().unwrap_or_else(|p| p.into_inner());
        for s in streams.drain(..) {
            let _ = s.shutdown(std::net::Shutdown::Both);
        }
    }

    /// Keep a copy of `stream` to cut; `Err` once cut.
    fn track(&self, stream: &LocalStream) -> ExecResultT<()> {
        let mut streams = self.streams.lock().unwrap_or_else(|p| p.into_inner());
        if self.done.load(std::sync::atomic::Ordering::SeqCst) {
            return Err(ExecError::NotAvailable("out of time".into()));
        }
        streams.push(stream.try_clone()?);
        Ok(())
    }
}

impl ExecClient {
    /// Run `f` with this client on a thread of its own and wait for it at most
    /// `within` in all, then close its connections. The guest decides how long
    /// an exec takes and how much it says (a socket timeout only bounds each
    /// read): what must go on without it calls this.
    pub fn within<T: Send + 'static>(
        mut self,
        within: Duration,
        f: impl FnOnce(&ExecClient) -> ExecResultT<T> + Send + 'static,
    ) -> ExecResultT<T> {
        let cut = std::sync::Arc::new(Cut::default());
        self.cut = Some(cut.clone());
        self.io_timeout = Some(self.io_timeout.map_or(within, |t| t.min(within)));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("guest-exec".into())
            .spawn(move || {
                let _ = tx.send(f(&self));
            })?;
        let out = rx.recv_timeout(within).unwrap_or_else(|_| {
            Err(ExecError::NotAvailable(format!(
                "no answer within {} ms",
                within.as_millis()
            )))
        });
        cut.cut();
        out
    }
}

impl ExecClient {
    /// [`ExecClient::within`] for work whose length is not known: it goes on as
    /// long as `moved` changes at least once every `idle`, for `max` in all.
    /// `Err` and its connections cut otherwise.
    pub fn while_moving<T: Send + 'static>(
        mut self,
        idle: Duration,
        max: Duration,
        moved: impl Fn() -> u64,
        cancel: &dyn Fn() -> bool,
        f: impl FnOnce(&ExecClient) -> ExecResultT<T> + Send + 'static,
    ) -> ExecResultT<T> {
        let cut = std::sync::Arc::new(Cut::default());
        self.cut = Some(cut.clone());
        self.io_timeout = Some(self.io_timeout.map_or(max, |t| t.min(max)));
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .name("guest-exec".into())
            .spawn(move || {
                let _ = tx.send(f(&self));
            })?;
        let start = std::time::Instant::now();
        let (mut last, mut since) = (moved(), start);
        let tick = idle.min(Duration::from_millis(200));
        let out = loop {
            match rx.recv_timeout(tick) {
                Ok(out) => break out,
                Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
                    break Err(ExecError::NotAvailable("it ended without an answer".into()))
                }
                Err(_) => {}
            }
            if cancel() {
                break Err(ExecError::NotAvailable("it was ended".into()));
            }
            if start.elapsed() > max {
                break Err(ExecError::NotAvailable(format!(
                    "it took longer than {} s",
                    max.as_secs()
                )));
            }
            let now = moved();
            if now != last {
                (last, since) = (now, std::time::Instant::now());
            } else if since.elapsed() >= idle {
                break Err(ExecError::NotAvailable(format!(
                    "no progress for {} s",
                    idle.as_secs()
                )));
            }
        };
        cut.cut();
        out
    }
}

/// How long a stop, a restart or a snapshot waits for the guest to write its disks.
/// Longer than a page cache of some GiB takes, and shorter than what a stop may take.
pub const FLUSH_WITHIN: Duration = Duration::from_secs(exec_v2::FLUSH_WITHIN_SECS);

/// Ask the guest behind `sock` to write everything to its disks, for `within` in all.
/// `hold`: the VM ends right after this, so the disks take no more writes; a program that
/// writes waits, and is never told that something is written which is then lost.
///
/// The agent does it. An agent without that request runs the image's `sync` program,
/// which holds nothing, and fails if there is none.
pub fn flush_guest(sock: &std::path::Path, hold: bool, within: Duration) -> ExecResultT<()> {
    ExecClient::new(sock).within(within, move |client| match client.flush(hold) {
        Err(ExecError::Unsupported(_) | ExecError::Agent(_)) => {
            match client.exec_stream("sync", &[], ExecOptions::default(), |_| {})? {
                0 => Ok(()),
                code => Err(ExecError::Agent(format!("`sync` ended with code {code}"))),
            }
        }
        done => done,
    })
}

/// For the user: what a failed [`flush_guest`] can mean.
pub fn flush_notice(what: &str, e: &ExecError) -> String {
    format!("The last changes before the {what} may be missing from the sandbox's disk ({e}).")
}

/// How long session list/close/info replies may take.
const EXEC_SESSION_REPLY_TIMEOUT: Duration = Duration::from_secs(10);

/// Delay before retry `attempt` (1-based) while the guest agent comes up:
/// 10 ms doubling to a 500 ms cap, so a ready agent is reached quickly and a
/// slow boot is not hammered (TTY-4 #292).
pub fn retry_backoff(attempt: u32) -> Duration {
    let ms = 10u64.saturating_mul(1u64 << attempt.saturating_sub(1).min(16));
    Duration::from_millis(ms.min(500))
}

impl ExecHandle {
    fn new(stream: LocalStream) -> Self {
        Self {
            id: String::new(),
            stream,
            wire: Wire::V1,
            reader: FrameReader::new(),
            v2: exec_v2::Decoder::new(),
            pending: VecDeque::new(),
            carry_out: Utf8Carry::new(),
            carry_err: Utf8Carry::new(),
        }
    }

    /// What names the command in the guest, for [`ExecClient::end`] (empty for a
    /// session, which has its own).
    pub fn id(&self) -> &str {
        &self.id
    }

    fn sessions(&mut self) -> ExecResultT<Vec<SessionInfo>> {
        self.send_raw(&exec_v2::encode(kind::SESSION_LIST, &[]))?;
        loop {
            match self.next_raw_event(Some(EXEC_SESSION_REPLY_TIMEOUT))? {
                Some(RawExecEvent::SessionList(list)) => return Ok(list),
                Some(RawExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(_) => {}
                None => return Err(ExecError::Protocol("connection closed".into())),
            }
        }
    }

    /// The exec channel version this connection negotiated (1 or 2).
    pub fn protocol_version(&self) -> u8 {
        match self.wire {
            Wire::V1 => 1,
            Wire::V2 => 2,
        }
    }

    /// Offer v2. A v2 agent acks and the connection switches framing; a v1
    /// agent cannot parse the hello and answers with an `error` event, after
    /// which the connection simply continues in v1. An agent of either version that
    /// has too many connections says so in an `error` too, and closes this one.
    fn negotiate(&mut self) -> ExecResultT<Wire> {
        self.send_raw(&v1_frame(&exec_v2::hello_frame()))?;
        let deadline = Instant::now() + EXEC_READY_READ_TIMEOUT;
        let body = loop {
            if let Some(frame) = self
                .reader
                .next_frame()
                .map_err(|e| ExecError::Protocol(e.to_string()))?
            {
                break frame;
            }
            match self.read_some(Some(deadline)) {
                Ok(0) => {
                    return Err(ExecError::NotAvailable(
                        "exec agent closed the connection during the handshake".into(),
                    ))
                }
                Ok(_) => {}
                Err(ExecError::Io(e)) if e.kind() == std::io::ErrorKind::TimedOut => {
                    return Err(ExecError::NotAvailable(
                        "exec agent did not answer the handshake".into(),
                    ))
                }
                Err(e) => return Err(e),
            }
        };
        let reply: serde_json::Value = serde_json::from_slice(&body)
            .map_err(|e| ExecError::Protocol(format!("decode handshake reply: {}", e)))?;
        self.wire = match reply.get("type").and_then(|t| t.as_str()) {
            Some("hello_ack") if reply.get("version").and_then(|v| v.as_u64()) == Some(2) => {
                if !self.reader.is_empty() {
                    return Err(ExecError::Protocol(
                        "unexpected data after handshake".into(),
                    ));
                }
                Wire::V2
            }
            Some("error") => match reply.get("message").and_then(|m| m.as_str()) {
                Some(m) if m.starts_with(BUSY) => return Err(busy(m)),
                _ => Wire::V1,
            },
            _ => {
                return Err(ExecError::Protocol(format!(
                    "unexpected handshake reply: {reply}"
                )))
            }
        };
        Ok(self.wire)
    }

    /// Read until a `SESSION_INFO` arrives; events before it stay queued.
    fn await_session_info(&mut self) -> ExecResultT<SessionInfo> {
        let deadline = Instant::now() + EXEC_SESSION_REPLY_TIMEOUT;
        let mut ahead = Vec::new();
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let ev = match self.next_raw_event(Some(left.max(Duration::from_millis(1)))) {
                Ok(ev) => ev,
                Err(e) => {
                    self.pending.extend(ahead);
                    return Err(e);
                }
            };
            match ev {
                Some(RawExecEvent::SessionInfo(info)) => {
                    // Keep order: queued events, then whatever was already pending.
                    let rest: Vec<_> = self.pending.drain(..).collect();
                    self.pending.extend(ahead);
                    self.pending.extend(rest);
                    return Ok(info);
                }
                Some(RawExecEvent::Error { message }) => return Err(ExecError::Agent(message)),
                Some(other) => ahead.push(other),
                None => return Err(ExecError::Protocol("connection closed".into())),
            }
        }
    }

    fn send_raw(&mut self, frame: &[u8]) -> ExecResultT<()> {
        self.stream.write_all(frame)?;
        self.stream.flush()?;
        Ok(())
    }

    /// One read into the active decoder; `Ok(0)` on EOF. With a deadline, waits
    /// for readability (`poll(2)` on Unix) and fails with `Io(TimedOut)` when it passes.
    fn read_some(&mut self, deadline: Option<Instant>) -> ExecResultT<usize> {
        if let Some(deadline) = deadline {
            if !wait_readable(&self.stream, deadline)? {
                return Err(ExecError::Io(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for exec event",
                )));
            }
        }
        let mut scratch = [0u8; 64 * 1024];
        loop {
            match self.stream.read(&mut scratch) {
                Ok(n) => {
                    match self.wire {
                        Wire::V1 => self.reader.push(&scratch[..n]),
                        Wire::V2 => self.v2.push(&scratch[..n]),
                    }
                    return Ok(n);
                }
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                Err(e) => return Err(ExecError::Io(e)),
            }
        }
    }

    fn decode_buffered(&mut self) -> ExecResultT<Option<RawExecEvent>> {
        match self.wire {
            Wire::V1 => {
                let Some(buf) = self
                    .reader
                    .next_frame()
                    .map_err(|e| ExecError::Protocol(e.to_string()))?
                else {
                    return Ok(None);
                };
                let wire: ExecEventWire = serde_json::from_slice(&buf)
                    .map_err(|e| ExecError::Protocol(format!("decode event: {}", e)))?;
                Ok(Some(match wire {
                    ExecEventWire::Started { pid } => RawExecEvent::Started { pid },
                    ExecEventWire::Stdout { data } => RawExecEvent::Stdout(data.into_bytes()),
                    ExecEventWire::Stderr { data } => RawExecEvent::Stderr(data.into_bytes()),
                    ExecEventWire::Exit { code } => RawExecEvent::Exit { code },
                    ExecEventWire::Error { message } => RawExecEvent::Error { message },
                }))
            }
            Wire::V2 => loop {
                let Some(f) = self
                    .v2
                    .next_frame()
                    .map_err(|e| ExecError::Protocol(e.to_string()))?
                else {
                    return Ok(None);
                };
                let json = |p: &[u8]| -> ExecResultT<serde_json::Value> {
                    serde_json::from_slice(p)
                        .map_err(|e| ExecError::Protocol(format!("decode v2 payload: {}", e)))
                };
                let field_i64 = |v: &serde_json::Value, k: &str| v.get(k).and_then(|x| x.as_i64());
                return Ok(Some(match f.kind {
                    kind::STDOUT => RawExecEvent::Stdout(f.payload),
                    kind::STDERR => RawExecEvent::Stderr(f.payload),
                    kind::STARTED => RawExecEvent::Started {
                        pid: field_i64(&json(&f.payload)?, "pid").unwrap_or(0) as u32,
                    },
                    kind::EXIT => RawExecEvent::Exit {
                        code: field_i64(&json(&f.payload)?, "code").unwrap_or(-1) as i32,
                    },
                    kind::ERROR => RawExecEvent::Error {
                        message: json(&f.payload)?
                            .get("message")
                            .and_then(|m| m.as_str())
                            .unwrap_or("unknown guest error")
                            .to_string(),
                    },
                    kind::SESSION_INFO => {
                        RawExecEvent::SessionInfo(serde_json::from_slice(&f.payload).map_err(
                            |e| ExecError::Protocol(format!("decode session info: {}", e)),
                        )?)
                    }
                    kind::SESSION_LIST_RESP => {
                        #[derive(Deserialize)]
                        struct List {
                            sessions: Vec<SessionInfo>,
                        }
                        let l: List = serde_json::from_slice(&f.payload).map_err(|e| {
                            ExecError::Protocol(format!("decode session list: {}", e))
                        })?;
                        RawExecEvent::SessionList(l.sessions)
                    }
                    kind::FLUSHED => RawExecEvent::Flushed(
                        serde_json::from_slice(&f.payload)
                            .map_err(|e| ExecError::Protocol(format!("decode flushed: {e}")))?,
                    ),
                    kind::QUIESCED => RawExecEvent::Quiesced(
                        serde_json::from_slice(&f.payload)
                            .map_err(|e| ExecError::Protocol(format!("decode quiesced: {e}")))?,
                    ),
                    kind::CLOCK_CHECKED => RawExecEvent::ClockChecked(
                        serde_json::from_slice(&f.payload)
                            .map_err(|e| ExecError::Protocol(format!("decode clock: {e}")))?,
                    ),
                    // Unknown kinds from a newer agent are skipped.
                    _ => continue,
                }));
            },
        }
    }

    fn decoder_empty(&self) -> bool {
        match self.wire {
            Wire::V1 => self.reader.is_empty(),
            Wire::V2 => self.v2.is_empty(),
        }
    }

    /// Read the next event with output as exact bytes.
    ///
    /// `None` or `Some(Duration::ZERO)` blocks until an event or EOF. `Some(t)`
    /// waits at most `t` and then fails with an `Io` error of kind `TimedOut`.
    /// A timeout never loses data: a partially received frame stays buffered
    /// and the next call continues it. The wait uses `poll(2)` on Unix, so
    /// the socket's `SO_RCVTIMEO` is never touched (macOS can reject re-applying
    /// it on a connected socket).
    ///
    /// A frame whose announced length exceeds the limit ([`MAX_FRAME_LEN`] for
    /// v1) fails with [`ExecError::Protocol`] before anything is allocated.
    pub fn next_raw_event(
        &mut self,
        timeout: Option<Duration>,
    ) -> ExecResultT<Option<RawExecEvent>> {
        if let Some(ev) = self.pending.pop_front() {
            return Ok(Some(ev));
        }
        let deadline = timeout.filter(|t| !t.is_zero()).map(|t| Instant::now() + t);
        loop {
            if let Some(ev) = self.decode_buffered()? {
                return Ok(Some(ev));
            }
            if self.read_some(deadline)? == 0 {
                return if self.decoder_empty() {
                    Ok(None)
                } else {
                    Err(ExecError::Protocol(
                        "connection closed mid-frame".to_string(),
                    ))
                };
            }
        }
    }

    /// Read the next event with output decoded as text. A multi-byte UTF-8
    /// character split across frames is reassembled, never mangled.
    pub fn next_event(&mut self, timeout: Option<Duration>) -> ExecResultT<Option<ExecEvent>> {
        loop {
            let ev = match self.next_raw_event(timeout)? {
                Some(ev) => ev,
                None => {
                    // Flush a dangling partial character before EOF.
                    let tail = std::mem::take(&mut self.carry_out).finish();
                    if tail.is_empty() {
                        return Ok(None);
                    }
                    return Ok(Some(ExecEvent::Output(OutputChunk {
                        stream: Stream::Stdout,
                        data: tail,
                    })));
                }
            };
            return Ok(Some(match ev {
                RawExecEvent::Started { pid } => ExecEvent::Started { pid },
                RawExecEvent::Stdout(b) => {
                    let data = self.carry_out.decode(&b);
                    if data.is_empty() {
                        continue;
                    }
                    ExecEvent::Output(OutputChunk {
                        stream: Stream::Stdout,
                        data,
                    })
                }
                RawExecEvent::Stderr(b) => {
                    let data = self.carry_err.decode(&b);
                    if data.is_empty() {
                        continue;
                    }
                    ExecEvent::Output(OutputChunk {
                        stream: Stream::Stderr,
                        data,
                    })
                }
                RawExecEvent::Exit { code } => {
                    let out = std::mem::take(&mut self.carry_out).finish();
                    let err = std::mem::take(&mut self.carry_err).finish();
                    if !out.is_empty() || !err.is_empty() {
                        self.pending.push_front(RawExecEvent::Exit { code });
                        let (stream, data) = if out.is_empty() {
                            (Stream::Stderr, err)
                        } else {
                            if !err.is_empty() {
                                self.pending
                                    .push_front(RawExecEvent::Stderr(err.into_bytes()));
                            }
                            (Stream::Stdout, out)
                        };
                        ExecEvent::Output(OutputChunk { stream, data })
                    } else {
                        ExecEvent::Exit { code }
                    }
                }
                RawExecEvent::Error { message } => ExecEvent::Error { message },
                RawExecEvent::SessionInfo(_)
                | RawExecEvent::SessionList(_)
                | RawExecEvent::Flushed(_)
                | RawExecEvent::Quiesced(_)
                | RawExecEvent::ClockChecked(_) => continue,
            }));
        }
    }

    /// Write text to the running process's stdin.
    pub fn write_stdin(&mut self, data: &str) -> ExecResultT<()> {
        self.write_stdin_bytes(data.as_bytes())
    }

    /// Write exact bytes to the running process's stdin.
    pub fn write_stdin_bytes(&mut self, data: &[u8]) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Stdin(data))
    }

    /// Close the process's stdin (signal EOF to the child).
    pub fn close_stdin(&mut self) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::StdinClose)
    }

    /// Send a POSIX signal number to the process.
    pub fn signal(&mut self, signal: i32) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Signal(signal))
    }

    /// Resize the PTY (Phase 6).
    pub fn resize(&mut self, cols: u16, rows: u16) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Resize(cols, rows))
    }

    /// Kill the process.
    pub fn kill(&mut self) -> ExecResultT<()> {
        send_ctl(&mut self.stream, self.wire, Ctl::Kill)
    }

    /// Clone a write-only handle over the same exec socket. The clone shares
    /// the underlying connection with this handle, so it can be moved to
    /// another thread to feed stdin/resize/signal while this handle drains
    /// output events.
    pub fn try_clone_writer(&self) -> std::io::Result<ExecWriter> {
        Ok(ExecWriter {
            stream: self.stream.try_clone()?,
            wire: self.wire,
        })
    }
}

/// Wait until `stream` is readable (data or EOF) or `deadline` passes.
/// Returns `Ok(false)` on timeout.
fn wait_readable(stream: &LocalStream, deadline: Instant) -> ExecResultT<bool> {
    Ok(stream.wait_readable(deadline)?)
}

/// Read a 4-byte little-endian length prefix; `None` on clean EOF.
fn read_len(stream: &mut LocalStream) -> ExecResultT<Option<usize>> {
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(ExecError::Io(e)),
    }
    Ok(Some(u32::from_le_bytes(len_buf) as usize))
}

/// Send one fs request on an already-open connection and read its response.
/// A socket timeout surfaces as `Io(TimedOut)` on every platform.
fn fs_call_on(
    stream: &mut LocalStream,
    request: &FsRequest,
    stops: &Stops,
) -> ExecResultT<FsResponse> {
    fs_call_inner(stream, request, stops).map_err(|e| match e {
        ExecError::Io(io) if io.kind() == std::io::ErrorKind::WouldBlock => {
            ExecError::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "exec agent did not answer in time",
            ))
        }
        other => other,
    })
}

/// How long an answer that has begun may stop. The agent writes one at once: of one
/// that stops for longer nothing more comes, as a part of it was lost.
const ANSWER_STOPS: Duration = Duration::from_secs(20);

/// The limit for an answer that stops in its middle.
#[derive(Clone)]
struct Stops {
    after: Duration,
    still: Option<Standstill>,
}

impl Stops {
    /// Wait for more of the answer; `false` once the limit has passed while the VM
    /// ran.
    fn more(&self, stream: &LocalStream) -> ExecResultT<bool> {
        // In small steps: one in which the VM went on would count as a whole.
        let step = (self.after / 20).clamp(Duration::from_millis(1), Duration::from_millis(500));
        let mut silent = Duration::ZERO;
        while silent < self.after {
            if wait_readable(stream, Instant::now() + step)? {
                return Ok(true);
            }
            silent = match self.still.as_ref().is_some_and(|still| still()) {
                // It has the whole time again once it goes on.
                true => Duration::ZERO,
                false => silent + step,
            };
        }
        Ok(false)
    }
}

fn fs_call_inner(
    stream: &mut LocalStream,
    request: &FsRequest,
    stops: &Stops,
) -> ExecResultT<FsResponse> {
    let body = serde_json::to_vec(request)
        .map_err(|e| ExecError::Protocol(format!("serialize fs request: {}", e)))?;
    let len = (body.len() as u32).to_le_bytes();
    stream.write_all(&len)?;
    stream.write_all(&body)?;
    stream.flush()?;
    let len = read_len(stream)?
        .ok_or_else(|| ExecError::Protocol("connection closed before fs response".into()))?;
    if len > MAX_FRAME_LEN {
        return Err(ExecError::Protocol(
            crate::exec_frame::FrameTooLarge(len).to_string(),
        ));
    }
    let mut buf = vec![0u8; len];
    let mut got = 0;
    while got < len {
        let n = match stops.more(stream)? {
            true => stream.read(&mut buf[got..])?,
            false => 0,
        };
        if n == 0 {
            return Err(ExecError::Protocol(format!(
                "the answer stopped after {got} of {len} bytes"
            )));
        }
        got += n;
    }
    serde_json::from_slice(&buf)
        .map_err(|e| ExecError::Protocol(format!("decode fs response: {}", e)))
}

impl ExecClient {
    /// A connection for fs calls. [`ExecClient::connect`] already applies
    /// [`ExecClient::with_io_timeout`] once, on the fresh socket (macOS can
    /// reject re-applying `SO_RCVTIMEO`).
    fn connect_fs(&self) -> ExecResultT<LocalStream> {
        self.connect()
    }

    fn stops(&self) -> Stops {
        Stops {
            after: self
                .io_timeout
                .map_or(ANSWER_STOPS, |t| t.min(ANSWER_STOPS)),
            still: self.still.clone(),
        }
    }

    fn simple_call(&self, request: &FsRequest) -> ExecResultT<FsResponse> {
        let mut stream = self.connect_fs()?;
        fs_call_on(&mut stream, request, &self.stops())
    }

    fn fs_ok(resp: FsResponse) -> ExecResultT<()> {
        match resp {
            FsResponse::Ok => Ok(()),
            FsResponse::Error { message } => Err(ExecError::Agent(message)),
            other => Err(ExecError::Protocol(format!(
                "unexpected fs response: {other:?}"
            ))),
        }
    }

    /// Read a file's contents (optionally a byte range).
    pub fn fs_read(
        &self,
        path: &str,
        offset: Option<u64>,
        length: Option<u64>,
    ) -> ExecResultT<Vec<u8>> {
        match self.simple_call(&FsRequest::FsRead {
            path: path.to_string(),
            offset,
            length,
        })? {
            FsResponse::FsData { data_base64 } => nanosb_protocol::base64_decode(&data_base64)
                .ok_or_else(|| ExecError::Protocol("invalid base64 from guest".into())),
            FsResponse::Error { message } => Err(ExecError::Agent(message)),
            other => Err(ExecError::Protocol(format!(
                "unexpected fs response: {other:?}"
            ))),
        }
    }

    /// Read a file as UTF-8 text (lossy on invalid sequences).
    pub fn fs_read_to_string(&self, path: &str) -> ExecResultT<String> {
        Ok(String::from_utf8_lossy(&self.fs_read(path, None, None)?).to_string())
    }

    /// Write bytes to a file.
    pub fn fs_write(
        &self,
        path: &str,
        data: &[u8],
        append: bool,
        mode: Option<u32>,
    ) -> ExecResultT<()> {
        Self::fs_ok(self.simple_call(&FsRequest::FsWrite {
            path: path.to_string(),
            data_base64: nanosb_protocol::base64_encode(data),
            append,
            mode,
        })?)
    }

    /// Open a streamed write to `path`; feed chunks with
    /// [`FsWriteStream::write_chunk`] and finish with [`FsWriteStream::close`].
    pub fn fs_write_stream_open(
        &self,
        path: &str,
        append: bool,
        mode: Option<u32>,
    ) -> ExecResultT<FsWriteStream> {
        let mut stream = self.connect_fs()?;
        Self::fs_ok(fs_call_on(
            &mut stream,
            &FsRequest::FsWriteStreamOpen {
                path: path.to_string(),
                append,
                mode,
                workload_user: self.files_as_user,
            },
            &self.stops(),
        )?)?;
        let stops = self.stops();
        Ok(FsWriteStream { stream, stops })
    }

    /// Write a stream of chunks to a file: open, send each chunk, close.
    pub fn fs_write_stream(
        &self,
        path: &str,
        chunks: impl IntoIterator<Item = Vec<u8>>,
    ) -> ExecResultT<()> {
        let mut ws = self.fs_write_stream_open(path, false, None)?;
        for chunk in chunks {
            ws.write_chunk(&chunk)?;
        }
        ws.close()
    }

    /// List a directory.
    pub fn fs_list(&self, path: &str) -> ExecResultT<Vec<FsEntry>> {
        match self.simple_call(&FsRequest::FsList {
            path: path.to_string(),
        })? {
            FsResponse::FsEntries { entries } => Ok(entries),
            FsResponse::Error { message } => Err(ExecError::Agent(message)),
            other => Err(ExecError::Protocol(format!(
                "unexpected fs response: {other:?}"
            ))),
        }
    }

    /// Stat a path.
    pub fn fs_stat(&self, path: &str) -> ExecResultT<FsStat> {
        match self.simple_call(&FsRequest::FsStat {
            path: path.to_string(),
        })? {
            FsResponse::FsStat { stat } => Ok(stat),
            FsResponse::Error { message } => Err(ExecError::Agent(message)),
            other => Err(ExecError::Protocol(format!(
                "unexpected fs response: {other:?}"
            ))),
        }
    }

    /// Whether a path exists.
    pub fn fs_exists(&self, path: &str) -> ExecResultT<bool> {
        match self.simple_call(&FsRequest::FsExists {
            path: path.to_string(),
        })? {
            FsResponse::FsExists { exists } => Ok(exists),
            FsResponse::Error { message } => Err(ExecError::Agent(message)),
            other => Err(ExecError::Protocol(format!(
                "unexpected fs response: {other:?}"
            ))),
        }
    }

    /// Create a directory.
    pub fn fs_mkdir(&self, path: &str, recursive: bool, mode: Option<u32>) -> ExecResultT<()> {
        Self::fs_ok(self.simple_call(&FsRequest::FsMkdir {
            path: path.to_string(),
            recursive,
            mode,
            workload_user: self.files_as_user,
        })?)
    }

    /// Remove a file.
    pub fn fs_remove(&self, path: &str) -> ExecResultT<()> {
        Self::fs_ok(self.simple_call(&FsRequest::FsRemove {
            path: path.to_string(),
        })?)
    }

    /// Remove a directory.
    pub fn fs_remove_dir(&self, path: &str, recursive: bool) -> ExecResultT<()> {
        Self::fs_ok(self.simple_call(&FsRequest::FsRemoveDir {
            path: path.to_string(),
            recursive,
        })?)
    }

    /// Copy a path inside the guest.
    pub fn fs_copy(&self, from: &str, to: &str) -> ExecResultT<()> {
        Self::fs_ok(self.simple_call(&FsRequest::FsCopy {
            from: from.to_string(),
            to: to.to_string(),
        })?)
    }

    /// Rename a path inside the guest.
    pub fn fs_rename(&self, from: &str, to: &str) -> ExecResultT<()> {
        Self::fs_ok(self.simple_call(&FsRequest::FsRename {
            from: from.to_string(),
            to: to.to_string(),
        })?)
    }
}

/// A live streamed fs write to the guest, opened by
/// [`ExecClient::fs_write_stream_open`].
pub struct FsWriteStream {
    stream: LocalStream,
    stops: Stops,
}

impl FsWriteStream {
    /// Write one chunk to the open stream.
    pub fn write_chunk(&mut self, data: &[u8]) -> ExecResultT<()> {
        ExecClient::fs_ok(fs_call_on(
            &mut self.stream,
            &FsRequest::FsWriteChunk {
                data_base64: nanosb_protocol::base64_encode(data),
            },
            &self.stops,
        )?)
    }

    /// Flush and close the stream.
    pub fn close(mut self) -> ExecResultT<()> {
        ExecClient::fs_ok(fs_call_on(
            &mut self.stream,
            &FsRequest::FsWriteClose,
            &self.stops,
        )?)
    }
}

#[cfg(test)]
mod tests {
    /// Work that moves on is waited for; work that stalls is not.
    #[test]
    fn work_is_waited_for_while_it_moves_on() {
        use std::sync::atomic::{AtomicU64, Ordering};
        let moved = std::sync::Arc::new(AtomicU64::new(0));
        let counter = moved.clone();
        let client = ExecClient::new("/nonexistent/exec.sock");
        let done = client.while_moving(
            // Less than the work takes in all, and far more than one step: a busy
            // machine can sleep twice as long as it was asked to.
            Duration::from_secs(1),
            Duration::from_secs(30),
            || moved.load(Ordering::SeqCst),
            &|| false,
            move |_| {
                for _ in 0..15 {
                    std::thread::sleep(Duration::from_millis(100));
                    counter.fetch_add(1, Ordering::SeqCst);
                }
                Ok(7)
            },
        );
        assert_eq!(done.unwrap(), 7);
        let stalled = ExecClient::new("/nonexistent/exec.sock").while_moving(
            Duration::from_millis(100),
            Duration::from_secs(10),
            || 0,
            &|| false,
            |_| {
                std::thread::sleep(Duration::from_millis(600));
                Ok(())
            },
        );
        assert!(stalled.is_err());
        // Ended from outside at once, whatever it does.
        let t = std::time::Instant::now();
        let ended = ExecClient::new("/nonexistent/exec.sock").while_moving(
            Duration::from_secs(5),
            Duration::from_secs(10),
            || 0,
            &|| t.elapsed() > Duration::from_millis(300),
            |_| {
                std::thread::sleep(Duration::from_secs(3));
                Ok(())
            },
        );
        assert!(ended.is_err() && t.elapsed() < Duration::from_secs(2));
        // And within its time in all, though it moves on.
        let busy = std::sync::Arc::new(AtomicU64::new(0));
        let ticks = busy.clone();
        let t = std::time::Instant::now();
        let long = ExecClient::new("/nonexistent/exec.sock").while_moving(
            Duration::from_secs(5),
            Duration::from_millis(500),
            || busy.load(Ordering::SeqCst),
            &|| false,
            move |_| {
                for _ in 0..60 {
                    std::thread::sleep(Duration::from_millis(50));
                    ticks.fetch_add(1, Ordering::SeqCst);
                }
                Ok(())
            },
        );
        assert!(long.is_err() && t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn io_timeout_bounds_a_silent_agent() {
        // Short path: Unix socket paths are length-limited on macOS.
        let dir = std::env::temp_dir().join(format!("nsb-exec-to-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("exec.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = LocalListener::bind(&sock).unwrap();
        // Accept and hold the connection open without ever replying.
        let holder = std::thread::spawn(move || {
            let s = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(2));
            drop(s);
            drop(listener);
        });
        let client = ExecClient::new(&sock).with_io_timeout(Duration::from_millis(200));
        let start = std::time::Instant::now();
        let res = client.fs_read_to_string("/x");
        assert!(res.is_err());
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "{:?}",
            start.elapsed()
        );
        holder.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;
    use nanosb_platform::local::LocalListener;
    use std::io::Write;
    /// Spawn a fake agent on a temp socket; returns (path, join-handle).
    /// The same for each of the next `n` connections.
    fn fake_agents<F>(n: usize, handler: F) -> (PathBuf, std::thread::JoinHandle<()>)
    where
        F: Fn(&mut LocalStream) + Send + Sync + 'static,
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let k = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("nsb-y{}-{}.sock", std::process::id(), k));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(&path).unwrap();
        let handler = std::sync::Arc::new(handler);
        let h = std::thread::spawn(move || {
            let mut served = Vec::new();
            for _ in 0..n {
                let Ok(mut s) = listener.accept() else {
                    break;
                };
                let handler = handler.clone();
                served.push(std::thread::spawn(move || {
                    answer_hello_like_v1_guest(&mut s);
                    handler(&mut s);
                }));
            }
            for t in served {
                let _ = t.join();
            }
        });
        (path, h)
    }

    fn fake_agent<F>(handler: F) -> (PathBuf, std::thread::JoinHandle<()>)
    where
        F: FnOnce(&mut LocalStream) + Send + 'static,
    {
        // Unix socket paths are length-limited on macOS, so keep this short and
        // unique per test (an atomic counter avoids nanosecond collisions).
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("nsb-x{}-{}.sock", std::process::id(), n));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(&path).unwrap();
        let path_c = path.clone();
        let h = std::thread::spawn(move || {
            if let Ok(mut s) = listener.accept() {
                answer_hello_like_v1_guest(&mut s);
                handler(&mut s);
            }
        });
        (path_c, h)
    }

    /// A guest that says nothing, and one that never stops talking, are waited
    /// for the given time in all, not per read.
    #[test]
    fn a_flush_ends_in_time_whatever_the_guest_does() {
        let done = Duration::from_secs(1);
        let (sock, _hung) = fake_agent(|_| std::thread::sleep(Duration::from_secs(20)));
        let t = Instant::now();
        assert!(flush_guest(&sock, true, Duration::from_millis(300)).is_err());
        assert!(t.elapsed() < done, "{:?}", t.elapsed());

        // An old agent: the flush is refused, then `sync` runs on another connection.
        let (sock, talking) = fake_agents(2, |s| {
            let mut len = [0u8; 4];
            if s.read_exact(&mut len).is_err() {
                return;
            }
            let _ = std::io::copy(
                &mut s.try_clone().unwrap().take(u32::from_le_bytes(len) as u64),
                &mut std::io::sink(),
            );
            let line = serde_json::json!({"type": "stdout", "data": "x".repeat(60_000)});
            let body = serde_json::to_vec(&line).unwrap();
            let started = Instant::now();
            while started.elapsed() < Duration::from_secs(2)
                && s.write_all(&(body.len() as u32).to_le_bytes()).is_ok()
                && s.write_all(&body).is_ok()
            {}
        });
        let t = Instant::now();
        assert!(flush_guest(&sock, true, Duration::from_millis(300)).is_err());
        assert!(t.elapsed() < done, "{:?}", t.elapsed());
        // Its connection was closed: the guest can't go on talking.
        talking.join().unwrap();
        assert!(t.elapsed() < done, "{:?}", t.elapsed());
    }

    /// A v2 agent writes its disks and says what failed; the host waits for that.
    #[test]
    fn a_flush_waits_for_the_agent_and_says_what_failed() {
        for (errors, ok) in [
            (vec![], true),
            (vec!["/data: Input/output error".to_string()], false),
        ] {
            let path = std::env::temp_dir().join(format!("nsb-f{}-{ok}.sock", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let listener = LocalListener::bind(&path).unwrap();
            let reply = errors.clone();
            let agent = std::thread::spawn(move || {
                let mut s = listener.accept().unwrap();
                let _hello = read_frame(&mut s);
                write_frame(
                    &mut s,
                    &serde_json::to_value(exec_v2::HelloAck::v2()).unwrap(),
                );
                let mut head = [0u8; exec_v2::HEADER_LEN];
                s.read_exact(&mut head).unwrap();
                let mut body = vec![0; u32::from_le_bytes(head[2..6].try_into().unwrap()) as usize];
                s.read_exact(&mut body).unwrap();
                assert_eq!(head[0], kind::FLUSH);
                let asked: exec_v2::Flush = serde_json::from_slice(&body).unwrap();
                assert!(asked.hold);
                // It takes a while, but answers within the time.
                std::thread::sleep(Duration::from_millis(300));
                let done = exec_v2::Flushed {
                    errors: reply,
                    held: true,
                };
                s.write_all(&exec_v2::encode_json(kind::FLUSHED, &done))
                    .unwrap();
            });
            let got = flush_guest(&path, true, Duration::from_secs(5));
            assert_eq!(got.is_ok(), ok, "{got:?}");
            if !ok {
                assert!(got
                    .unwrap_err()
                    .to_string()
                    .contains("/data: Input/output error"));
            }
            agent.join().unwrap();
        }
    }

    /// A stop at a moment when the agent has too many connections still has the disks
    /// written, and the programs ended.
    #[test]
    fn a_busy_agent_is_asked_again_before_the_vm_ends() {
        for (n, flushes) in [(0, true), (1, false)] {
            let path = std::env::temp_dir().join(format!("nsb-b{}-{n}.sock", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let listener = LocalListener::bind(&path).unwrap();
            let agent = std::thread::spawn(move || {
                for _ in 0..3 {
                    let mut s = listener.accept().unwrap();
                    let _hello = read_frame(&mut s);
                    let busy = "exec agent busy: too many connections";
                    write_frame(
                        &mut s,
                        &serde_json::json!({ "type": "error", "message": busy }),
                    );
                }
                let mut s = listener.accept().unwrap();
                let _hello = read_frame(&mut s);
                let ack = serde_json::to_value(exec_v2::HelloAck::v2()).unwrap();
                write_frame(&mut s, &ack);
                let mut head = [0u8; exec_v2::HEADER_LEN];
                s.read_exact(&mut head).unwrap();
                let mut body = vec![0; u32::from_le_bytes(head[2..6].try_into().unwrap()) as usize];
                s.read_exact(&mut body).unwrap();
                let answer = match head[0] {
                    kind::FLUSH => exec_v2::encode_json(
                        kind::FLUSHED,
                        &exec_v2::Flushed {
                            errors: Vec::new(),
                            held: true,
                        },
                    ),
                    kind::QUIESCE => {
                        exec_v2::encode_json(kind::QUIESCED, &exec_v2::Quiesced::default())
                    }
                    other => panic!("{other:#04x}"),
                };
                s.write_all(&answer).unwrap();
            });
            match flushes {
                true => flush_guest(&path, true, Duration::from_secs(5)).unwrap(),
                false => ExecClient::new(&path).quiesce(Duration::ZERO).unwrap(),
            }
            agent.join().unwrap();
            let _ = std::fs::remove_file(&path);
        }
        // One that stays busy holds nothing up past the time.
        let path = std::env::temp_dir().join(format!("nsb-b{}-2.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(&path).unwrap();
        std::thread::spawn(move || {
            while let Ok(mut s) = listener.accept() {
                let _hello = read_frame(&mut s);
                let busy = serde_json::json!({ "type": "error", "message": "exec agent busy" });
                write_frame(&mut s, &busy);
            }
        });
        let start = Instant::now();
        assert!(flush_guest(&path, true, Duration::from_millis(400)).is_err());
        assert!(start.elapsed() < Duration::from_secs(3));
        let _ = std::fs::remove_file(&path);
    }

    /// The guest is told this computer's time, and an agent that does not know the
    /// request says so.
    #[test]
    fn a_guest_is_told_the_time() {
        use std::io::{Read, Write};
        let checked = exec_v2::ClockChecked {
            off_ms: -3_600_000,
            set: true,
            ..Default::default()
        };
        let older = serde_json::json!({ "message": "unknown frame kind 0x34" });
        for (n, answer) in [
            exec_v2::encode_json(kind::CLOCK_CHECKED, &checked),
            exec_v2::encode_json(kind::ERROR, &older),
        ]
        .into_iter()
        .enumerate()
        {
            let path = std::env::temp_dir().join(format!("nsb-c{}-{n}.sock", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let listener = LocalListener::bind(&path).unwrap();
            let agent = std::thread::spawn(move || {
                let mut s = listener.accept().unwrap();
                let _hello = read_frame(&mut s);
                let ack = serde_json::to_value(exec_v2::HelloAck::v2()).unwrap();
                write_frame(&mut s, &ack);
                let mut head = [0u8; exec_v2::HEADER_LEN];
                s.read_exact(&mut head).unwrap();
                let mut body = vec![0; u32::from_le_bytes(head[2..6].try_into().unwrap()) as usize];
                s.read_exact(&mut body).unwrap();
                assert_eq!(head[0], kind::CLOCK);
                s.write_all(&answer).unwrap();
                serde_json::from_slice::<exec_v2::Clock>(&body).unwrap()
            });
            let got = ExecClient::new(&path).tell_time();
            let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
            let late = now.unwrap().as_millis() as u64 - agent.join().unwrap().unix_ms;
            assert!(late < 60_000, "{late}");
            match n {
                0 => assert_eq!(got.unwrap(), checked),
                _ => assert!(got.unwrap_err().is_unknown_request()),
            }
            let _ = std::fs::remove_file(&path);
        }
    }

    /// An agent with too many connections is not one of an old version.
    #[test]
    fn a_busy_agent_is_not_an_old_one() {
        let path = std::env::temp_dir().join(format!("nsb-cb{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(&path).unwrap();
        let agent = std::thread::spawn(move || {
            let mut s = listener.accept().unwrap();
            let _hello = read_frame(&mut s);
            let busy = "exec agent busy: too many connections";
            write_frame(
                &mut s,
                &serde_json::json!({ "type": "error", "message": busy }),
            );
        });
        let got = ExecClient::new(&path).tell_time().unwrap_err();
        assert!(matches!(got, ExecError::Busy(_)), "{got:?}");
        assert_eq!(got.to_string(), "exec agent busy: too many connections");
        assert!(!got.is_unknown_request());
        agent.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    /// Only a guest in which nothing is left is quiet; an agent that doesn't know the
    /// request says so. The client's own commands name the word from then on.
    #[test]
    fn a_guest_is_quiet_only_when_its_agent_says_so() {
        use std::io::{Read, Write};
        let quiesced = |left: &[&str]| {
            let left = left.iter().map(|l| l.to_string()).collect();
            exec_v2::encode_json(kind::QUIESCED, &exec_v2::Quiesced { left })
        };
        let older = serde_json::json!({ "message": "unknown frame kind 0x32" });
        for (n, answer, why) in [
            (0, quiesced(&[]), None),
            (1, quiesced(&["node (7)"]), Some("still running: node (7)")),
            (
                2,
                exec_v2::encode_json(kind::ERROR, &older),
                Some("unknown frame"),
            ),
        ] {
            let path = std::env::temp_dir().join(format!("nsb-q{}-{n}.sock", std::process::id()));
            let _ = std::fs::remove_file(&path);
            let listener = LocalListener::bind(&path).unwrap();
            let agent = std::thread::spawn(move || {
                let mut s = listener.accept().unwrap();
                let _hello = read_frame(&mut s);
                write_frame(
                    &mut s,
                    &serde_json::to_value(exec_v2::HelloAck::v2()).unwrap(),
                );
                let mut head = [0u8; exec_v2::HEADER_LEN];
                s.read_exact(&mut head).unwrap();
                let mut body = vec![0; u32::from_le_bytes(head[2..6].try_into().unwrap()) as usize];
                s.read_exact(&mut body).unwrap();
                assert_eq!(head[0], kind::QUIESCE);
                s.write_all(&answer).unwrap();
                serde_json::from_slice::<exec_v2::Quiesce>(&body).unwrap()
            });
            let client = ExecClient::new(&path);
            let got = client.quiesce(Duration::from_secs(2));
            let asked = agent.join().unwrap();
            assert_eq!(asked.grace_secs, 2);
            match why {
                None => got.unwrap(),
                Some(why) => assert!(got.unwrap_err().to_string().contains(why)),
            }
            let sent = client
                .request_json(None, "id", &[], &ExecOptions::new())
                .unwrap();
            let sent: serde_json::Value = serde_json::from_slice(&sent).unwrap();
            assert_eq!(sent["quiet_word"], asked.word.as_str());
            let _ = std::fs::remove_file(&path);
        }
    }

    /// If the next frame is the v2 hello, consume it and answer exactly like a
    /// pre-v2 guest agent does (it cannot parse the frame and reports an
    /// error). Every legacy test therefore also covers the v1 fallback.
    fn answer_hello_like_v1_guest(s: &mut LocalStream) {
        let peek = |s: &LocalStream, buf: &mut [u8]| -> usize {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                let n = s.peek(buf).unwrap_or(0);
                if n >= buf.len() || n == 0 || Instant::now() > deadline {
                    return n;
                }
                std::thread::sleep(Duration::from_millis(1));
            }
        };
        let mut len = [0u8; 4];
        if peek(s, &mut len) < 4 {
            return;
        }
        let n = u32::from_le_bytes(len) as usize;
        let mut whole = vec![0u8; 4 + n];
        if n > 4096 || peek(s, &mut whole) < 4 + n {
            return;
        }
        let is_hello = serde_json::from_slice::<serde_json::Value>(&whole[4..])
            .ok()
            .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(|t| t == "hello"))
            .unwrap_or(false);
        if is_hello {
            let _ = read_frame(s);
            write_frame(
                s,
                &serde_json::json!({"type": "error", "message": "missing field `command`"}),
            );
        }
    }

    fn write_frame(s: &mut LocalStream, v: &serde_json::Value) {
        let body = serde_json::to_vec(v).unwrap();
        s.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
        s.write_all(&body).unwrap();
        s.flush().unwrap();
    }

    fn read_frame(s: &mut LocalStream) -> serde_json::Value {
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut buf).unwrap();
        serde_json::from_slice(&buf).unwrap()
    }

    #[test]
    fn exec_unavailable_without_socket() {
        let client = ExecClient::new("/nonexistent/does-not-exist.sock");
        assert!(!client.is_available());
        let err = client.exec("echo", &["hi"]).unwrap_err();
        assert!(matches!(err, ExecError::NotAvailable(_)), "{:?}", err);
    }

    #[test]
    fn exec_buffers_stdout_and_exit() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            write_frame(s, &serde_json::json!({"type":"stdout","data":"hello\n"}));
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        let res = client.exec("echo", &["hello"]).unwrap();
        assert_eq!(res.stdout, "hello\n");
        assert_eq!(res.exit_code, 0);
        assert!(res.success());
        h.join().unwrap();
    }

    /// All of the input reaches the command, while it writes as much, and then
    /// its end. (`input` is not cut within a character.)
    #[test]
    fn exec_gives_the_input_and_its_end() {
        let input = "x\u{20ac}".repeat(1 << 20);
        let (path, h) = fake_agent(|s| {
            assert_eq!(read_frame(s)["command"], "cat");
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            loop {
                let frame = read_frame(s);
                match frame["type"].as_str().unwrap() {
                    "stdin" => write_frame(
                        s,
                        &serde_json::json!({"type":"stdout","data":frame["data"]}),
                    ),
                    "stdin_close" => break,
                    other => panic!("{other}"),
                }
            }
            write_frame(s, &serde_json::json!({"type":"exit","code":3}));
        });
        let client = ExecClient::new(&path);
        let res = client
            .exec_with_input("cat", &[], ExecOptions::default(), &input)
            .unwrap();
        assert!(
            res.stdout == input,
            "{} of {}",
            res.stdout.len(),
            input.len()
        );
        assert_eq!(res.exit_code, 3);
        h.join().unwrap();
    }

    /// Without any input there is only its end.
    #[test]
    fn exec_with_empty_input_gives_the_end() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            assert_eq!(read_frame(s)["type"], "stdin_close");
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        client
            .exec_with_input("cat", &[], ExecOptions::default(), "")
            .unwrap();
        h.join().unwrap();
    }

    /// A command that reads nothing, while the input fills every buffer: the call
    /// ends with it. What the guest says of the rest of the input is no failure.
    #[test]
    fn exec_ends_with_a_command_that_reads_no_input() {
        let (over, wait) = std::sync::mpsc::channel::<()>();
        let (path, h) = fake_agent(move |s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            std::thread::sleep(Duration::from_millis(200));
            write_frame(
                s,
                &serde_json::json!({"type":"error","message":"stdin write: Broken pipe (os error 32)"}),
            );
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
            // It keeps the connection.
            let _ = wait.recv();
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let input = "x".repeat(8 << 20);
            let client = ExecClient::new(&path);
            tx.send(client.exec_with_input("true", &[], ExecOptions::default(), &input))
        });
        let res = rx.recv_timeout(Duration::from_secs(10)).expect("it hangs");
        assert_eq!(res.unwrap().exit_code, 0);
        drop(over);
        h.join().unwrap();
    }

    /// A guest that ignores Kill and stays silent: closing the exec socket
    /// from the writer half ends the reader's wait, so its thread returns.
    #[test]
    fn closing_the_exec_socket_ends_a_silent_guests_stream() {
        let (path, guest) = fake_agent(|s| {
            let _req = read_frame(s);
            // Reads what comes (the Kill) and never answers.
            let mut buf = [0u8; 4096];
            while matches!(std::io::Read::read(s, &mut buf), Ok(n) if n > 0) {}
        });
        let client = ExecClient::new(&path);
        let mut handle = client
            .start("sleep", &["1000"], ExecOptions::default())
            .unwrap();
        let mut writer = handle.try_clone_writer().unwrap();
        let reader = std::thread::spawn(move || while let Ok(Some(_)) = handle.next_event(None) {});
        writer.kill().unwrap();
        std::thread::sleep(Duration::from_millis(200));
        assert!(
            !reader.is_finished(),
            "a silent guest keeps the reader waiting"
        );
        writer.shutdown().unwrap();
        let t = Instant::now();
        while !reader.is_finished() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(reader.is_finished(), "the reader still waits");
        reader.join().unwrap();
        // The guest reads its end once the writer is gone too, as in the
        // supervisor, which drops it right after the shutdown (Windows: a
        // named pipe cannot half-close, so its peer sees the end only when
        // every clone is closed; Unix: already at the shutdown). Bounded, so
        // a regression fails here instead of hanging the run.
        drop(writer);
        let t = Instant::now();
        while !guest.is_finished() && t.elapsed() < Duration::from_secs(5) {
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(guest.is_finished(), "the guest never read its end");
        guest.join().unwrap();
    }

    #[test]
    fn buffered_output_has_a_limit() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            let chunk = "x".repeat(1 << 20);
            for _ in 0..(MAX_BUFFERED >> 20) + 2 {
                write_frame(s, &serde_json::json!({"type":"stdout","data":chunk}));
            }
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        let err = client.exec("yes", &[]).unwrap_err();
        assert!(err.to_string().contains("larger than 64 MB"), "{err}");
        drop(client);
        let _ = h.join();
    }

    #[test]
    fn exec_stream_reports_chunks_and_code() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"stdout","data":"a"}));
            write_frame(s, &serde_json::json!({"type":"stderr","data":"e"}));
            write_frame(s, &serde_json::json!({"type":"exit","code":3}));
        });
        let client = ExecClient::new(&path);
        let mut out = String::new();
        let mut err = String::new();
        let code = client
            .exec_stream("x", &[], ExecOptions::default(), |c| match c.stream {
                Stream::Stdout => out.push_str(&c.data),
                Stream::Stderr => err.push_str(&c.data),
            })
            .unwrap();
        assert_eq!(out, "a");
        assert_eq!(err, "e");
        assert_eq!(code, 3);
        h.join().unwrap();
    }

    #[test]
    fn exec_surfaces_agent_error() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"error","message":"boom"}));
        });
        let client = ExecClient::new(&path);
        let err = client.exec("x", &[]).unwrap_err();
        assert!(
            matches!(&err, ExecError::Agent(m) if m == "boom"),
            "{:?}",
            err
        );
        h.join().unwrap();
    }

    /// The identity flags are on the wire only when asked for: the guest's
    /// own default (`exec-agent` `identity.rs`) applies otherwise.
    #[test]
    fn exec_request_carries_an_identity_only_when_asked() {
        let json = |o: ExecOptions| {
            String::from_utf8(
                ExecClient::new("/none")
                    .request_json(None, "id", &[], &o)
                    .unwrap(),
            )
            .unwrap()
        };
        let plain = json(ExecOptions::new());
        assert!(!plain.contains("workload_user") && !plain.contains("agent_identity"));
        let user = json(ExecOptions::new().workload_user(true));
        assert!(user.contains(r#""workload_user":true"#) && !user.contains("agent_identity"));
        let agent = json(ExecOptions::new().agent_identity(true));
        assert!(agent.contains(r#""agent_identity":true"#) && !agent.contains("workload_user"));
    }

    #[test]
    fn exec_request_serializes_shell_and_cwd() {
        let (path, h) = fake_agent(|s| {
            let req = read_frame(s);
            // echo the decoded request back as stdout for assertion
            let text = serde_json::to_string(&req).unwrap();
            write_frame(s, &serde_json::json!({"type":"stdout","data":text}));
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        let opts = ExecOptions::new()
            .shell(true)
            .workdir("/tmp")
            .env("K", "V")
            .timeout_secs(9);
        let res = client.exec_with("echo hi", &[], opts).unwrap();
        assert!(res.stdout.contains("\"shell\":true"), "{}", res.stdout);
        assert!(res.stdout.contains("\"cwd\":\"/tmp\""), "{}", res.stdout);
        assert!(res.stdout.contains("\"timeout_secs\":9"), "{}", res.stdout);
        assert!(res.stdout.contains("\"K\":\"V\""), "{}", res.stdout);
        h.join().unwrap();
    }

    #[test]
    fn write_stdin_sends_control_frame() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            let ctl = read_frame(s);
            let text = serde_json::to_string(&ctl).unwrap();
            write_frame(s, &serde_json::json!({"type":"stdout","data":text}));
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("cat", &[], ExecOptions::default()).unwrap();
        handle.write_stdin("data-here").unwrap();
        // Drain until exit, capturing stdout.
        let mut out = String::new();
        loop {
            match handle.next_event(None).unwrap() {
                Some(ExecEvent::Output(c)) => out.push_str(&c.data),
                Some(ExecEvent::Exit { .. }) => break,
                Some(_) => {}
                None => break,
            }
        }
        assert!(out.contains("\"type\":\"stdin\""), "{}", out);
        assert!(out.contains("data-here"), "{}", out);
        h.join().unwrap();
    }

    #[test]
    fn writer_clone_feeds_stdin_and_resize_from_another_thread() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            let stdin = read_frame(s);
            assert_eq!(stdin["type"], "stdin");
            assert_eq!(stdin["data"], "typed");
            let resize = read_frame(s);
            assert_eq!(resize["type"], "resize");
            assert_eq!(resize["cols"], 120);
            assert_eq!(resize["rows"], 40);
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("cat", &[], ExecOptions::default()).unwrap();
        let mut writer = handle.try_clone_writer().unwrap();
        let t = std::thread::spawn(move || {
            writer.write_stdin("typed").unwrap();
            writer.resize(120, 40).unwrap();
        });
        // Drain until exit; the writer thread's frames are consumed by the agent.
        loop {
            match handle.next_event(None).unwrap() {
                Some(ExecEvent::Exit { .. }) => break,
                Some(_) => {}
                None => break,
            }
        }
        t.join().unwrap();
        h.join().unwrap();
    }

    #[test]
    fn fs_write_stream_sends_open_chunks_close() {
        let (path, h) = fake_agent(|s| {
            let open = read_frame(s);
            assert_eq!(open["type"], "fs_write_stream_open");
            assert_eq!(open["path"], "/tmp/stream.bin");
            write_frame(s, &serde_json::json!({"type":"ok"}));
            for expected in [b"hello ".as_slice(), b"world".as_slice()] {
                let chunk = read_frame(s);
                assert_eq!(chunk["type"], "fs_write_chunk");
                let data =
                    nanosb_protocol::base64_decode(chunk["data_base64"].as_str().unwrap()).unwrap();
                assert_eq!(data, expected);
                write_frame(s, &serde_json::json!({"type":"ok"}));
            }
            let close = read_frame(s);
            assert_eq!(close["type"], "fs_write_close");
            write_frame(s, &serde_json::json!({"type":"ok"}));
        });
        let client = ExecClient::new(&path);
        client
            .fs_write_stream(
                "/tmp/stream.bin",
                vec![b"hello ".to_vec(), b"world".to_vec()],
            )
            .unwrap();
        h.join().unwrap();
    }

    #[test]
    fn fs_write_stream_empty_sends_open_and_close() {
        let (path, h) = fake_agent(|s| {
            let open = read_frame(s);
            assert_eq!(open["type"], "fs_write_stream_open");
            write_frame(s, &serde_json::json!({"type":"ok"}));
            let close = read_frame(s);
            assert_eq!(close["type"], "fs_write_close");
            write_frame(s, &serde_json::json!({"type":"ok"}));
        });
        let client = ExecClient::new(&path);
        client
            .fs_write_stream("/tmp/empty.bin", Vec::<Vec<u8>>::new())
            .unwrap();
        h.join().unwrap();
    }

    #[test]
    fn fs_write_stream_surfaces_agent_error_on_open() {
        let (path, h) = fake_agent(|s| {
            let _open = read_frame(s);
            write_frame(
                s,
                &serde_json::json!({"type":"error","message":"disk full"}),
            );
        });
        let client = ExecClient::new(&path);
        let err = client
            .fs_write_stream("/tmp/x", vec![b"a".to_vec()])
            .unwrap_err();
        assert!(
            matches!(&err, ExecError::Agent(m) if m == "disk full"),
            "{:?}",
            err
        );
        h.join().unwrap();
    }

    #[test]
    fn fs_write_stream_chunk_error_aborts() {
        let (path, h) = fake_agent(|s| {
            let _open = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"ok"}));
            let _chunk = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"error","message":"no space"}));
        });
        let client = ExecClient::new(&path);
        let err = client
            .fs_write_stream("/tmp/x", vec![b"a".to_vec(), b"b".to_vec()])
            .unwrap_err();
        assert!(
            matches!(&err, ExecError::Agent(m) if m == "no space"),
            "{:?}",
            err
        );
        h.join().unwrap();
    }

    // ── Restartable frame reader + frame cap (epic #288: TTY-3 #291, TTY-9 #297) ──

    /// Poll `next_event` with a short timeout, tolerating timeouts, until an
    /// event or the overall deadline.
    fn next_event_patiently(h: &mut ExecHandle, step: Duration) -> Option<ExecEvent> {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            match h.next_event(Some(step)) {
                Ok(ev) => return ev,
                Err(ExecError::Io(e))
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                    ) && Instant::now() < deadline => {}
                Err(e) => panic!("unexpected error: {e}"),
            }
        }
    }

    #[test]
    fn next_event_survives_split_frame_with_delay() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            let body =
                serde_json::to_vec(&serde_json::json!({"type":"stdout","data":"hello"})).unwrap();
            s.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(200));
            s.write_all(&body).unwrap();
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("sh", &[], ExecOptions::new()).unwrap();
        let mut saw = Vec::new();
        loop {
            match next_event_patiently(&mut handle, Duration::from_millis(50)) {
                Some(ExecEvent::Output(c)) => saw.push(c.data),
                Some(ExecEvent::Exit { code }) => {
                    assert_eq!(code, 0);
                    break;
                }
                Some(_) => {}
                None => panic!("EOF before exit"),
            }
        }
        assert_eq!(saw, vec!["hello".to_string()]);
        h.join().unwrap();
    }

    #[test]
    fn next_event_timeout_mid_body_resumes() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            let body =
                serde_json::to_vec(&serde_json::json!({"type":"stdout","data":"split-body"}))
                    .unwrap();
            let mut f = (body.len() as u32).to_le_bytes().to_vec();
            f.extend_from_slice(&body);
            let mid = f.len() / 2;
            s.write_all(&f[..mid]).unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(150));
            s.write_all(&f[mid..]).unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(100));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("sh", &[], ExecOptions::new()).unwrap();
        // Consume `started` (replayed from the readiness probe).
        assert!(matches!(
            handle.next_event(Some(Duration::from_millis(50))),
            Ok(Some(ExecEvent::Started { .. }))
        ));
        // Half a frame is buffered: this read must time out, not fail.
        match handle.next_event(Some(Duration::from_millis(50))) {
            Err(ExecError::Io(e)) => assert!(matches!(
                e.kind(),
                std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
            )),
            other => panic!("expected timeout, got {other:?}"),
        }
        match next_event_patiently(&mut handle, Duration::from_millis(50)) {
            Some(ExecEvent::Output(c)) => assert_eq!(c.data, "split-body"),
            other => panic!("expected output, got {other:?}"),
        }
        h.join().unwrap();
    }

    #[test]
    fn next_event_rejects_oversized_frame() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            s.write_all(&u32::MAX.to_le_bytes()).unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("sh", &[], ExecOptions::new()).unwrap();
        assert!(matches!(
            handle.next_event(None),
            Ok(Some(ExecEvent::Started { .. }))
        ));
        let t0 = Instant::now();
        match handle.next_event(None) {
            Err(ExecError::Protocol(m)) => assert!(m.contains("too large"), "{m}"),
            other => panic!("expected protocol error, got {other:?}"),
        }
        assert!(t0.elapsed() < Duration::from_secs(1));
        h.join().unwrap();
    }

    /// An answer of which a part was lost on the way is told, and not waited for
    /// without end; one that comes slowly is.
    #[test]
    fn an_answer_that_stops_in_its_middle_is_an_error() {
        for whole in [true, false] {
            let (path, h) = fake_agents(1, move |s| {
                read_frame(s);
                let answer = serde_json::json!({"type": "ok"}).to_string();
                s.write_all(&(answer.len() as u32).to_le_bytes()).unwrap();
                let some = if whole { answer.len() } else { 5 };
                for byte in &answer.as_bytes()[..some] {
                    s.write_all(&[*byte]).unwrap();
                    std::thread::sleep(Duration::from_millis(50));
                }
                let _ = s.read(&mut [0u8; 1]);
            });
            // The limit of the client counts when it is the shorter one.
            let client = ExecClient::new(&path).with_io_timeout(Duration::from_millis(400));
            let began = Instant::now();
            let answer = client.simple_call(&FsRequest::FsWriteClose);
            assert!(began.elapsed() < Duration::from_secs(3));
            match (whole, answer) {
                (true, Ok(_)) => {}
                (false, Err(e)) => {
                    assert!(e.to_string().contains("stopped after 5 of 13 bytes"), "{e}")
                }
                (_, answer) => panic!("whole: {whole}: {answer:?}"),
            }
            h.join().unwrap();
        }
    }

    /// While the VM is suspended nothing comes, and that is no loss.
    #[test]
    fn an_answer_goes_on_after_the_vm_stood_still() {
        use std::sync::atomic::{AtomicBool, Ordering};
        let still = std::sync::Arc::new(AtomicBool::new(false));
        let paused = still.clone();
        let (path, h) = fake_agents(1, move |s| {
            read_frame(s);
            let answer = serde_json::json!({"type": "ok"}).to_string();
            s.write_all(&(answer.len() as u32).to_le_bytes()).unwrap();
            s.write_all(&answer.as_bytes()[..5]).unwrap();
            paused.store(true, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(2900));
            paused.store(false, Ordering::SeqCst);
            // Less than the limit, though not with a part of the time before.
            std::thread::sleep(Duration::from_millis(1400));
            s.write_all(&answer.as_bytes()[5..]).unwrap();
        });
        let client = ExecClient::new(&path)
            .with_io_timeout(Duration::from_secs(2))
            .with_standstill(move || still.load(Ordering::SeqCst));
        client.simple_call(&FsRequest::FsWriteClose).unwrap();
        h.join().unwrap();
    }

    #[test]
    fn fs_call_rejects_oversized_frame() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            s.write_all(&u32::MAX.to_le_bytes()).unwrap();
            s.flush().unwrap();
            std::thread::sleep(Duration::from_millis(300));
        });
        let client = ExecClient::new(&path);
        match client.fs_stat("/etc/hostname") {
            Err(ExecError::Protocol(m)) => assert!(m.contains("too large"), "{m}"),
            other => panic!("expected protocol error, got {other:?}"),
        }
        h.join().unwrap();
    }

    #[test]
    fn next_event_blocks_without_timeout_after_probe() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            // Longer than the 500 ms readiness-probe timeout.
            std::thread::sleep(Duration::from_millis(700));
            write_frame(s, &serde_json::json!({"type":"exit","code":7}));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("sh", &[], ExecOptions::new()).unwrap();
        assert!(matches!(
            handle.next_event(None),
            Ok(Some(ExecEvent::Started { .. }))
        ));
        match handle.next_event(None) {
            Ok(Some(ExecEvent::Exit { code })) => assert_eq!(code, 7),
            other => panic!("expected exit after blocking, got {other:?}"),
        }
        h.join().unwrap();
    }

    // ---- exec channel v2 (TTY-7 #295) and sessions (TTY-8 #296) ----

    /// Fake v2 agent: acks the hello, then hands the stream to `handler`.
    /// Accepts `conns` connections in sequence.
    fn fake_v2_agent<F>(conns: usize, handler: F) -> (PathBuf, std::thread::JoinHandle<()>)
    where
        F: Fn(usize, &mut LocalStream) + Send + 'static,
    {
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("nsb-v{}-{}.sock", std::process::id(), n));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(&path).unwrap();
        let h = std::thread::spawn(move || {
            for i in 0..conns {
                let Ok(mut s) = listener.accept() else {
                    return;
                };
                let hello = read_frame(&mut s);
                assert_eq!(hello["type"], "hello");
                write_frame(
                    &mut s,
                    &serde_json::json!({"type": "hello_ack", "version": 2}),
                );
                handler(i, &mut s);
            }
        });
        (path, h)
    }

    fn v2_read(s: &mut LocalStream) -> exec_v2::Frame {
        let mut h = [0u8; exec_v2::HEADER_LEN];
        s.read_exact(&mut h).unwrap();
        let (kind, flags, len) = exec_v2::parse_header(&h).unwrap();
        let mut payload = vec![0u8; len];
        s.read_exact(&mut payload).unwrap();
        exec_v2::Frame {
            kind,
            flags,
            payload,
        }
    }

    fn v2_write(s: &mut LocalStream, k: u8, payload: &[u8]) {
        s.write_all(&exec_v2::encode(k, payload)).unwrap();
    }

    fn v2_json(s: &mut LocalStream, k: u8, v: serde_json::Value) {
        v2_write(s, k, &serde_json::to_vec(&v).unwrap());
    }

    /// A command is killed by its id over another connection, while its own takes
    /// nothing.
    #[test]
    fn end_names_the_command_on_a_connection_of_its_own() {
        let (say, ids) = std::sync::mpsc::channel();
        let (path, h) = fake_v2_agent(2, move |i, s| {
            let id = |f: &exec_v2::Frame| {
                let json: serde_json::Value = serde_json::from_slice(&f.payload).unwrap();
                json["id"].as_str().expect("an id").to_string()
            };
            let f = v2_read(s);
            assert_eq!(f.kind, [kind::REQ, kind::KILL][i]);
            say.send(id(&f)).unwrap();
            if i == 0 {
                return v2_json(s, kind::STARTED, serde_json::json!({"pid": 1}));
            }
            assert_eq!(v2_read(s).kind, kind::SESSION_LIST);
            let none = serde_json::json!({"sessions": []});
            v2_json(s, kind::SESSION_LIST_RESP, none);
        });
        let client = ExecClient::new(&path);
        let handle = client.start("cat", &[], ExecOptions::new()).unwrap();
        client.end(handle.id()).unwrap();
        h.join().unwrap();
        let ids: Vec<String> = ids.iter().collect();
        assert_eq!(ids, [handle.id(), handle.id()]);
        assert!(!handle.id().is_empty());
    }

    #[test]
    fn handshake_v2_with_v2_guest() {
        let (path, h) = fake_v2_agent(1, |_, s| {
            let req = v2_read(s);
            assert_eq!(req.kind, kind::REQ);
            let body: serde_json::Value = serde_json::from_slice(&req.payload).unwrap();
            assert_eq!(body["command"], "echo");
            v2_json(s, kind::STARTED, serde_json::json!({"pid": 7}));
            // An emoji split across two STDOUT frames must not be mangled.
            let emoji = "😀".as_bytes();
            v2_write(s, kind::STDOUT, &emoji[..2]);
            v2_write(s, kind::STDOUT, &emoji[2..]);
            v2_write(s, kind::STDERR, b"warn");
            v2_json(s, kind::EXIT, serde_json::json!({"code": 4}));
        });
        let client = ExecClient::new(&path).with_protocol(ExecProtocol::Auto);
        let res = client.exec("echo", &[]).unwrap();
        assert_eq!(res.stdout, "😀");
        assert_eq!(res.stderr, "warn");
        assert_eq!(res.exit_code, 4);
        h.join().unwrap();
    }

    #[test]
    fn handshake_falls_back_to_v1_guest() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            let _ = read_frame(s);
        });
        let client = ExecClient::new(&path).with_protocol(ExecProtocol::Auto);
        let mut handle = client.start("sh", &[], ExecOptions::default()).unwrap();
        assert_eq!(handle.protocol_version(), 1);
        handle.kill().unwrap();
        h.join().unwrap();
    }

    #[test]
    fn forced_v1_sends_no_hello() {
        let (path, h) = fake_agent(|s| {
            let first = read_frame(s);
            assert_eq!(first["command"], "true", "first frame must be the request");
            write_frame(s, &serde_json::json!({"type":"exit","code":0}));
        });
        let client = ExecClient::new(&path).with_protocol(ExecProtocol::V1);
        assert_eq!(client.exec("true", &[]).unwrap().exit_code, 0);
        h.join().unwrap();
    }

    #[test]
    fn v1_non_utf8_stdin_is_sent_as_b64() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(s, &serde_json::json!({"type":"started","pid":1}));
            let text = read_frame(s);
            assert_eq!(text, serde_json::json!({"type": "stdin", "data": "héllo"}));
            let raw = read_frame(s);
            assert_eq!(raw["type"], "stdin");
            assert_eq!(
                nanosb_protocol::base64_decode(raw["data_b64"].as_str().unwrap()).unwrap(),
                vec![0xff, b'a', 0xc3]
            );
            assert_eq!(raw["data"], "\u{FFFD}a\u{FFFD}");
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("cat", &[], ExecOptions::default()).unwrap();
        let mut w = handle.try_clone_writer().unwrap();
        w.write_stdin("héllo").unwrap();
        w.write_stdin_bytes(&[0xff, b'a', 0xc3]).unwrap();
        h.join().unwrap();
        drop(handle.next_event(None));
    }

    #[test]
    fn v2_stdin_and_controls_are_binary_frames() {
        let (path, h) = fake_v2_agent(1, |_, s| {
            assert_eq!(v2_read(s).kind, kind::REQ);
            v2_json(s, kind::STARTED, serde_json::json!({"pid": 1}));
            let f = v2_read(s);
            assert_eq!(
                (f.kind, f.payload.as_slice()),
                (kind::STDIN, &[0u8, 0xff, 0x80][..])
            );
            let f = v2_read(s);
            assert_eq!(f.kind, kind::RESIZE);
            let r: serde_json::Value = serde_json::from_slice(&f.payload).unwrap();
            assert_eq!(
                (r["cols"].as_u64(), r["rows"].as_u64()),
                (Some(100), Some(30))
            );
            assert_eq!(v2_read(s).kind, kind::STDIN_CLOSE);
            assert_eq!(v2_read(s).kind, kind::KILL);
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("cat", &[], ExecOptions::default()).unwrap();
        assert_eq!(handle.protocol_version(), 2);
        let mut w = handle.try_clone_writer().unwrap();
        w.write_stdin_bytes(&[0, 0xff, 0x80]).unwrap();
        w.resize(100, 30).unwrap();
        w.close_stdin().unwrap();
        handle.kill().unwrap();
        h.join().unwrap();
    }

    #[test]
    fn raw_events_keep_exact_bytes() {
        let (path, h) = fake_v2_agent(1, |_, s| {
            let _ = v2_read(s);
            v2_write(s, kind::STDOUT, &[0xff, 0xfe, 0x00]);
            v2_json(s, kind::EXIT, serde_json::json!({"code": 0}));
        });
        let client = ExecClient::new(&path);
        let mut handle = client.start("x", &[], ExecOptions::default()).unwrap();
        assert_eq!(
            handle.next_raw_event(None).unwrap(),
            Some(RawExecEvent::Stdout(vec![0xff, 0xfe, 0x00]))
        );
        assert_eq!(
            handle.next_raw_event(None).unwrap(),
            Some(RawExecEvent::Exit { code: 0 })
        );
        h.join().unwrap();
    }

    #[test]
    fn session_open_then_attach_since_offset() {
        let (path, h) = fake_v2_agent(2, |i, s| {
            let f = v2_read(s);
            let info = |offset: u64| serde_json::json!({"id": "s1", "pid": 42, "offset": offset, "ring_start": 0, "attached": true});
            if i == 0 {
                assert_eq!(f.kind, kind::SESSION_OPEN);
                let open: serde_json::Value = serde_json::from_slice(&f.payload).unwrap();
                assert_eq!(open["request"]["command"], "sh");
                assert_eq!(open["policy"]["mode"], "kill_after");
                v2_json(s, kind::STARTED, serde_json::json!({"pid": 0}));
                v2_json(s, kind::SESSION_INFO, info(0));
                v2_write(s, kind::STDOUT, b"hello");
            } else {
                assert_eq!(f.kind, kind::SESSION_ATTACH);
                let a: serde_json::Value = serde_json::from_slice(&f.payload).unwrap();
                assert_eq!(a, serde_json::json!({"id": "s1", "since": 5}));
                v2_json(s, kind::SESSION_INFO, info(9));
                v2_write(s, kind::STDOUT, b"more");
                assert_eq!(v2_read(s).kind, kind::SESSION_DETACH);
            }
        });
        let client = ExecClient::new(&path);
        let (mut handle, info) = client
            .session_open(
                "sh",
                &[],
                ExecOptions::new().tty(true),
                DetachPolicy::KillAfter { grace_secs: 30 },
            )
            .unwrap();
        assert_eq!((info.id.as_str(), info.pid), ("s1", 42));
        // `started` (read before the info) is still delivered, in order.
        assert!(matches!(
            handle.next_raw_event(None).unwrap(),
            Some(RawExecEvent::Started { .. })
        ));
        assert_eq!(
            handle.next_raw_event(None).unwrap(),
            Some(RawExecEvent::Stdout(b"hello".to_vec()))
        );
        drop(handle);

        let (mut handle, info) = client.session_attach("s1", 5).unwrap();
        assert_eq!(info.offset, 9);
        assert_eq!(
            handle.next_raw_event(None).unwrap(),
            Some(RawExecEvent::Stdout(b"more".to_vec()))
        );
        handle.try_clone_writer().unwrap().detach().unwrap();
        h.join().unwrap();
    }

    #[test]
    fn session_attach_unknown_id_is_agent_error() {
        let (path, h) = fake_v2_agent(1, |_, s| {
            let _ = v2_read(s);
            v2_json(
                s,
                kind::ERROR,
                serde_json::json!({"message": "no such session: s9"}),
            );
        });
        let err = ExecClient::new(&path)
            .session_attach("s9", 0)
            .err()
            .expect("error");
        assert!(
            matches!(&err, ExecError::Agent(m) if m.contains("s9")),
            "{err:?}"
        );
        h.join().unwrap();
    }

    #[test]
    fn sessions_on_v1_guest_are_unsupported() {
        let (path, h) = fake_agent(|_s| {});
        let err = ExecClient::new(&path)
            .session_open("sh", &[], ExecOptions::default(), DetachPolicy::default())
            .err()
            .expect("error");
        assert!(matches!(err, ExecError::Unsupported(_)), "{err:?}");
        h.join().unwrap();
    }

    #[test]
    fn busy_agent_maps_to_busy_error() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            write_frame(
                s,
                &serde_json::json!({"type":"error","message":"exec agent busy: too many connections"}),
            );
        });
        let client = ExecClient::new(&path);
        let err = client.try_open(&Open::Plain(b"{}")).err().expect("busy");
        assert!(matches!(err, ExecError::Busy(_)), "{err:?}");
        assert!(err.is_transient());
        h.join().unwrap();
    }

    #[test]
    fn fs_call_times_out_on_silent_guest() {
        let (path, h) = fake_agent(|s| {
            let _req = read_frame(s);
            std::thread::sleep(Duration::from_millis(600));
        });
        let client = ExecClient::new(&path).with_io_timeout(Duration::from_millis(100));
        let t0 = Instant::now();
        let err = client.fs_exists("/").unwrap_err();
        assert!(
            matches!(&err, ExecError::Io(e) if e.kind() == std::io::ErrorKind::TimedOut),
            "{err:?}"
        );
        assert!(t0.elapsed() < Duration::from_secs(1));
        h.join().unwrap();
    }

    #[test]
    fn retry_backoff_sequence() {
        let ms: Vec<u64> = (1..=9)
            .map(|a| retry_backoff(a).as_millis() as u64)
            .collect();
        assert_eq!(ms, vec![10, 20, 40, 80, 160, 320, 500, 500, 500]);
        assert_eq!(retry_backoff(u32::MAX), Duration::from_millis(500));
    }

    #[cfg(unix)]
    #[test]
    fn secure_exec_socket_sets_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("exec.sock");
        let _l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        secure_exec_socket(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    #[test]
    fn probe_reports_negotiated_version() {
        let (path, h) = fake_v2_agent(1, |_, _| {});
        assert_eq!(ExecClient::new(&path).probe().unwrap(), 2);
        h.join().unwrap();
        let (path, h) = fake_agent(|_| {});
        assert_eq!(ExecClient::new(&path).probe().unwrap(), 1);
        h.join().unwrap();
    }
}
