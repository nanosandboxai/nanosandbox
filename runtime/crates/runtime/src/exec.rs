//! Host-side exec client for next-mode sandboxes over the vsock bridge.
//!
//! libkrun exposes the guest's vsock exec port as a host unix socket
//! (`SandboxConfig::vsock_socket`). This client connects to that socket and
//! speaks the length-prefixed JSON frame protocol implemented by the guest
//! `exec-agent` (`guest/crates/exec-agent`).

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use nanosb_protocol::{FsEntry, FsRequest, FsResponse, FsStat};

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
}

impl std::fmt::Display for ExecError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ExecError::NotAvailable(m) => write!(f, "exec channel unavailable: {}", m),
            ExecError::Protocol(m) => write!(f, "exec protocol error: {}", m),
            ExecError::Agent(m) => write!(f, "agent error: {}", m),
            ExecError::Io(e) => write!(f, "io error: {}", e),
        }
    }
}

impl std::error::Error for ExecError {}

impl From<std::io::Error> for ExecError {
    fn from(e: std::io::Error) -> Self {
        ExecError::Io(e)
    }
}

/// Result alias for exec client operations.
pub type ExecResultT<T> = Result<T, ExecError>;

impl ExecError {
    /// Whether retrying the same request may succeed once the guest agent is up.
    ///
    /// The host exec socket exists from VM start (libkrun's vsock acceptor), so
    /// a connection can succeed before the guest agent binds its port; the first
    /// frame then fails with a reset/EOF. Those are retryable.
    fn is_transient(&self) -> bool {
        match self {
            ExecError::NotAvailable(_) => true,
            ExecError::Io(e) => matches!(
                e.kind(),
                std::io::ErrorKind::ConnectionReset
                    | std::io::ErrorKind::ConnectionRefused
                    | std::io::ErrorKind::BrokenPipe
                    | std::io::ErrorKind::UnexpectedEof
            ),
            ExecError::Protocol(_) | ExecError::Agent(_) => false,
        }
    }
}

/// How long to keep retrying a new exec while the resident guest agent finishes
/// coming up (the exec socket precedes the agent's vsock listener).
const EXEC_READY_TIMEOUT: Duration = Duration::from_secs(10);
const EXEC_READY_RETRY_INTERVAL: Duration = Duration::from_millis(50);
const EXEC_READY_READ_TIMEOUT: Duration = Duration::from_millis(500);

/// A live streaming execution handle.
///
/// Feed control with [`ExecHandle::write_stdin`] / [`ExecHandle::signal`] /
/// [`ExecHandle::kill`]; drain output events with [`ExecHandle::next_chunk`].
pub struct ExecHandle {
    stream: UnixStream,
    applied_timeout: Option<Duration>,
    /// Event read during the readiness probe in [`ExecClient::start`], replayed
    /// to the caller before any further reads.
    pending: Option<ExecEvent>,
}

/// A write-only clone of an [`ExecHandle`]. Shares the underlying exec socket
/// with the original handle, so it can be moved to another thread to feed
/// stdin/resize/signal while the owner drains output events.
pub struct ExecWriter {
    stream: UnixStream,
}

impl ExecWriter {
    /// Write bytes to the running process's stdin.
    pub fn write_stdin(&mut self, data: &str) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "stdin", "data": data });
        write_frame_to(&mut self.stream, &serde_json::to_vec(&ctl).unwrap())
    }

    /// Close the process's stdin (signal EOF to the child).
    pub fn close_stdin(&mut self) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "stdin_close" });
        write_frame_to(&mut self.stream, &serde_json::to_vec(&ctl).unwrap())
    }

    /// Send a POSIX signal number to the process.
    pub fn signal(&mut self, signal: i32) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "signal", "signal": signal });
        write_frame_to(&mut self.stream, &serde_json::to_vec(&ctl).unwrap())
    }

    /// Resize the PTY.
    pub fn resize(&mut self, cols: u16, rows: u16) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "resize", "cols": cols, "rows": rows });
        write_frame_to(&mut self.stream, &serde_json::to_vec(&ctl).unwrap())
    }

    /// Kill the process.
    pub fn kill(&mut self) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "kill" });
        write_frame_to(&mut self.stream, &serde_json::to_vec(&ctl).unwrap())
    }
}

/// One decoded guest event.
#[derive(Debug, Clone)]
pub enum ExecEvent {
    Started { pid: u32 },
    Output(OutputChunk),
    Exit { code: i32 },
    Error { message: String },
}

#[derive(Serialize)]
struct ExecRequestWire<'a> {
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

/// Host-side exec client bound to one sandbox's exec socket.
pub struct ExecClient {
    socket: PathBuf,
    /// Read/write timeout applied to every connection (None = unbounded).
    io_timeout: Option<Duration>,
}

impl ExecClient {
    /// Create a client for the sandbox's exec socket path.
    pub fn new(socket: impl Into<PathBuf>) -> Self {
        Self {
            socket: socket.into(),
            io_timeout: None,
        }
    }

    /// Bound every read and write on this client's connections, so a wedged
    /// guest agent yields an error instead of blocking the caller forever.
    pub fn with_io_timeout(mut self, timeout: Duration) -> Self {
        self.io_timeout = Some(timeout);
        self
    }

    /// True if the host socket exists (the VM has booted with the exec bridge).
    pub fn is_available(&self) -> bool {
        self.socket.exists()
    }

    /// Run a command and buffer all output.
    pub fn exec(&self, command: &str, args: &[&str]) -> ExecResultT<ExecResult> {
        self.exec_with(command, args, ExecOptions::default())
    }

    /// Run a command with options and buffer all output.
    pub fn exec_with(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
    ) -> ExecResultT<ExecResult> {
        let start = Instant::now();
        let mut handle = self.start(command, args, options)?;
        let mut stdout = String::new();
        let mut stderr = String::new();
        loop {
            match handle.next_event(None)? {
                Some(ExecEvent::Output(chunk)) => match chunk.stream {
                    Stream::Stdout => stdout.push_str(&chunk.data),
                    Stream::Stderr => stderr.push_str(&chunk.data),
                },
                Some(ExecEvent::Exit { code }) => {
                    return Ok(ExecResult {
                        exit_code: code,
                        stdout,
                        stderr,
                        duration_ms: start.elapsed().as_millis() as u64,
                    });
                }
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

    /// Start a command and return a streaming handle.
    pub fn start(
        &self,
        command: &str,
        args: &[&str],
        options: ExecOptions,
    ) -> ExecResultT<ExecHandle> {
        let args: Vec<String> = args.iter().map(|s| s.to_string()).collect();
        let req = ExecRequestWire {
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
        };
        let wire = serde_json::to_vec(&req)
            .map_err(|e| ExecError::Protocol(format!("serialize request: {}", e)))?;

        // No socket means the VM is not up: fail fast. Retry only when the
        // socket exists but the resident agent is not listening yet.
        if !self.socket.exists() {
            return Err(ExecError::NotAvailable(format!(
                "no exec socket at {}",
                self.socket.display()
            )));
        }

        let deadline = Instant::now() + EXEC_READY_TIMEOUT;
        loop {
            match self.try_start(&wire) {
                Ok(handle) => return Ok(handle),
                Err(e) if e.is_transient() && Instant::now() < deadline => {
                    std::thread::sleep(EXEC_READY_RETRY_INTERVAL);
                }
                Err(e) => return Err(e),
            }
        }
    }

    /// One attempt: connect, send the request, and await the agent's `Started`
    /// event. A reset/EOF here means the resident agent has not bound its port
    /// yet; the caller retries. A read timeout means the agent is up but has not
    /// greeted yet (e.g. an interactive caller that writes stdin first), so the
    /// handle is returned without consuming anything.
    fn try_start(&self, wire: &[u8]) -> ExecResultT<ExecHandle> {
        let stream = self.connect()?;
        let mut handle = ExecHandle {
            stream,
            applied_timeout: None,
            pending: None,
        };
        handle.write_frame(wire)?;
        match handle.next_event(Some(EXEC_READY_READ_TIMEOUT)) {
            Ok(Some(ev)) => {
                handle.pending = Some(ev);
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

    /// Connect to the host exec socket, retrying while the VM finishes booting.
    fn connect(&self) -> ExecResultT<UnixStream> {
        if !self.socket.exists() {
            return Err(ExecError::NotAvailable(format!(
                "no exec socket at {}",
                self.socket.display()
            )));
        }
        let stream = UnixStream::connect(&self.socket).map_err(|e| {
            ExecError::NotAvailable(format!("connect {}: {}", self.socket.display(), e))
        })?;
        if let Some(timeout) = self.io_timeout {
            stream
                .set_read_timeout(Some(timeout))
                .and_then(|_| stream.set_write_timeout(Some(timeout)))
                .map_err(|e| ExecError::NotAvailable(format!("set socket timeout: {e}")))?;
        }
        Ok(stream)
    }
}

impl ExecHandle {
    /// Read the next event. `timeout` bounds the wait for a single frame.
    ///
    /// The read timeout is applied once, at the first read: on macOS,
    /// `set_read_timeout` returns `EINVAL` if called again after the socket has
    /// already delivered data, so re-applying it per frame is not safe.
    pub fn next_event(&mut self, timeout: Option<Duration>) -> ExecResultT<Option<ExecEvent>> {
        if let Some(ev) = self.pending.take() {
            return Ok(Some(ev));
        }
        let want = timeout.unwrap_or(Duration::ZERO);
        if self.applied_timeout != Some(want) {
            let res = if want.is_zero() {
                self.stream.set_read_timeout(None)
            } else {
                self.stream.set_read_timeout(Some(want))
            };
            if res.is_ok() {
                self.applied_timeout = Some(want);
            }
        }
        let len = match read_len(&mut self.stream) {
            Ok(Some(n)) => n,
            Ok(None) => return Ok(None),
            Err(e) => return Err(e),
        };
        let mut buf = vec![0u8; len];
        self.stream.read_exact(&mut buf)?;
        let wire: ExecEventWire = serde_json::from_slice(&buf)
            .map_err(|e| ExecError::Protocol(format!("decode event: {}", e)))?;
        Ok(Some(match wire {
            ExecEventWire::Started { pid } => ExecEvent::Started { pid },
            ExecEventWire::Stdout { data } => ExecEvent::Output(OutputChunk {
                stream: Stream::Stdout,
                data,
            }),
            ExecEventWire::Stderr { data } => ExecEvent::Output(OutputChunk {
                stream: Stream::Stderr,
                data,
            }),
            ExecEventWire::Exit { code } => ExecEvent::Exit { code },
            ExecEventWire::Error { message } => ExecEvent::Error { message },
        }))
    }

    /// Write bytes to the running process's stdin.
    pub fn write_stdin(&mut self, data: &str) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "stdin", "data": data });
        self.write_frame(&serde_json::to_vec(&ctl).unwrap())
    }

    /// Close the process's stdin (signal EOF to the child).
    pub fn close_stdin(&mut self) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "stdin_close" });
        self.write_frame(&serde_json::to_vec(&ctl).unwrap())
    }

    /// Send a POSIX signal number to the process.
    pub fn signal(&mut self, signal: i32) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "signal", "signal": signal });
        self.write_frame(&serde_json::to_vec(&ctl).unwrap())
    }

    /// Resize the PTY (Phase 6).
    pub fn resize(&mut self, cols: u16, rows: u16) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "resize", "cols": cols, "rows": rows });
        self.write_frame(&serde_json::to_vec(&ctl).unwrap())
    }

    /// Kill the process.
    pub fn kill(&mut self) -> ExecResultT<()> {
        let ctl = serde_json::json!({ "type": "kill" });
        self.write_frame(&serde_json::to_vec(&ctl).unwrap())
    }

    /// Clone a write-only handle over the same exec socket. The clone shares
    /// the underlying connection with this handle, so it can be moved to
    /// another thread to feed stdin/resize/signal while this handle drains
    /// output events.
    pub fn try_clone_writer(&self) -> std::io::Result<ExecWriter> {
        Ok(ExecWriter {
            stream: self.stream.try_clone()?,
        })
    }

    fn write_frame(&mut self, body: &[u8]) -> ExecResultT<()> {
        write_frame_to(&mut self.stream, body)
    }
}

/// Write one length-prefixed JSON frame to an exec socket.
fn write_frame_to(stream: &mut UnixStream, body: &[u8]) -> ExecResultT<()> {
    let len = (body.len() as u32).to_le_bytes();
    stream.write_all(&len)?;
    stream.write_all(body)?;
    stream.flush()?;
    Ok(())
}

/// Read a 4-byte little-endian length prefix; `None` on clean EOF.
fn read_len(stream: &mut UnixStream) -> ExecResultT<Option<usize>> {
    let mut len_buf = [0u8; 4];
    match stream.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(ExecError::Io(e)),
    }
    Ok(Some(u32::from_le_bytes(len_buf) as usize))
}

/// Send one fs request on an already-open connection and read its response.
fn fs_call_on(stream: &mut UnixStream, request: &FsRequest) -> ExecResultT<FsResponse> {
    let body = serde_json::to_vec(request)
        .map_err(|e| ExecError::Protocol(format!("serialize fs request: {}", e)))?;
    let len = (body.len() as u32).to_le_bytes();
    stream.write_all(&len)?;
    stream.write_all(&body)?;
    stream.flush()?;
    let len = read_len(stream)?
        .ok_or_else(|| ExecError::Protocol("connection closed before fs response".into()))?;
    let mut buf = vec![0u8; len];
    stream.read_exact(&mut buf)?;
    serde_json::from_slice(&buf)
        .map_err(|e| ExecError::Protocol(format!("decode fs response: {}", e)))
}

impl ExecClient {
    fn simple_call(&self, request: &FsRequest) -> ExecResultT<FsResponse> {
        let mut stream = self.connect()?;
        fs_call_on(&mut stream, request)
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
        let mut stream = self.connect()?;
        Self::fs_ok(fs_call_on(
            &mut stream,
            &FsRequest::FsWriteStreamOpen {
                path: path.to_string(),
                append,
                mode,
            },
        )?)?;
        Ok(FsWriteStream { stream })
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
    stream: UnixStream,
}

impl FsWriteStream {
    /// Write one chunk to the open stream.
    pub fn write_chunk(&mut self, data: &[u8]) -> ExecResultT<()> {
        ExecClient::fs_ok(fs_call_on(
            &mut self.stream,
            &FsRequest::FsWriteChunk {
                data_base64: nanosb_protocol::base64_encode(data),
            },
        )?)
    }

    /// Flush and close the stream.
    pub fn close(mut self) -> ExecResultT<()> {
        ExecClient::fs_ok(fs_call_on(&mut self.stream, &FsRequest::FsWriteClose)?)
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn io_timeout_bounds_a_silent_agent() {
        let dir = std::env::temp_dir().join(format!("nsb-exec-to-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let sock = dir.join("exec.sock");
        let _ = std::fs::remove_file(&sock);
        let listener = std::os::unix::net::UnixListener::bind(&sock).unwrap();
        // Accept and hold the connection open without ever replying.
        let holder = std::thread::spawn(move || {
            let (s, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_secs(2));
            drop(s);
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
    use std::io::Write;
    use std::os::unix::net::UnixListener;
    /// Spawn a fake agent on a temp socket; returns (path, join-handle).
    fn fake_agent<F>(handler: F) -> (PathBuf, std::thread::JoinHandle<()>)
    where
        F: FnOnce(&mut UnixStream) + Send + 'static,
    {
        // Unix socket paths are length-limited on macOS, so keep this short and
        // unique per test (an atomic counter avoids nanosecond collisions).
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("nsb-x{}-{}.sock", std::process::id(), n));
        let _ = std::fs::remove_file(&path);
        let listener = UnixListener::bind(&path).unwrap();
        let path_c = path.clone();
        let h = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener.accept() {
                handler(&mut s);
            }
        });
        (path_c, h)
    }

    fn write_frame(s: &mut UnixStream, v: &serde_json::Value) {
        let body = serde_json::to_vec(v).unwrap();
        s.write_all(&(body.len() as u32).to_le_bytes()).unwrap();
        s.write_all(&body).unwrap();
        s.flush().unwrap();
    }

    fn read_frame(s: &mut UnixStream) -> serde_json::Value {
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
}
