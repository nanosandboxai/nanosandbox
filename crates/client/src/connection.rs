//! The wire connection: dial, handshake, and request/response exchange.

use std::io::{BufReader, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use nanosb_platform::local::LocalStream;
use nanosb_protocol::{
    read_message, write_message, Capability, HelloRequest, HelloResponse, Request, Response,
    PROTOCOL_VERSION,
};

use crate::error::{Error, Result};

/// The default per-request timeout for non-streaming calls.
const DEFAULT_TIMEOUT: Duration = Duration::from_secs(30);

/// A single connection to a helper or sandbox control socket.
pub struct Connection {
    stream: LocalStream,
    reader: BufReader<LocalStream>,
    capabilities: HelloResponse,
    scratch: String,
    /// The last send failed because the other side had hung up. (Not by its
    /// timeout: then that one is still there, and says nothing.)
    pub(crate) hung_up: bool,
}

/// Notes whether a write failed because the other side hung up.
struct Noting<'a> {
    to: &'a mut LocalStream,
    hung_up: bool,
}

impl Write for Noting<'_> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.to
            .write(buf)
            .inspect_err(|e| self.hung_up = is_hang_up(e))
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.to.flush()
    }
}

fn is_hang_up(e: &std::io::Error) -> bool {
    use std::io::ErrorKind::{BrokenPipe, ConnectionReset, NotConnected};
    // ERROR_PIPE_NOT_CONNECTED has no kind.
    let not_connected = cfg!(windows) && e.raw_os_error() == Some(233);
    not_connected || matches!(e.kind(), BrokenPipe | ConnectionReset | NotConnected)
}

impl Connection {
    /// Dial `path` and complete the `hello` handshake.
    pub fn dial(path: &Path) -> Result<Self> {
        Self::dial_with_timeout(path, DEFAULT_TIMEOUT)
    }

    /// [`Connection::dial`] with a custom read/write timeout (covers the
    /// handshake and every later call on this connection).
    pub fn dial_with_timeout(path: &Path, timeout: Duration) -> Result<Self> {
        let stream = LocalStream::connect(path)
            .map_err(|e| Error::connect(format!("{}: {e}", path.display())))?;
        stream.set_read_timeout(Some(timeout)).ok();
        stream.set_write_timeout(Some(timeout)).ok();
        let reader = BufReader::new(stream.try_clone()?);
        let mut conn = Self {
            stream,
            reader,
            capabilities: HelloResponse {
                protocol: PROTOCOL_VERSION.to_string(),
                helper_version: String::new(),
                capabilities: Vec::new(),
            },
            scratch: String::new(),
            hung_up: false,
        };
        conn.handshake(nanosb_protocol::CLIENT_NAME)?;
        Ok(conn)
    }

    /// Send the opening frame and validate the negotiated protocol version.
    pub fn handshake(&mut self, client: &str) -> Result<&HelloResponse> {
        let hello = HelloRequest::current(client);
        write_message(&mut self.stream, &Request::Hello(hello))?;
        let resp = self.recv_response()?;
        match resp {
            Response::HelloOk(h) => {
                if !nanosb_protocol::version_in_range(
                    &h.protocol,
                    PROTOCOL_VERSION,
                    nanosb_protocol::PROTOCOL_VERSION_MAX,
                ) {
                    return Err(Error::Unsupported(format!(
                        "helper speaks protocol {} but this client requires {}..{}",
                        h.protocol,
                        PROTOCOL_VERSION,
                        nanosb_protocol::PROTOCOL_VERSION_MAX
                    )));
                }
                self.capabilities = h;
                Ok(&self.capabilities)
            }
            Response::Error(e) => Err(Error::Protocol(e)),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// The negotiated capability set.
    pub fn capabilities(&self) -> &HelloResponse {
        &self.capabilities
    }

    /// Ensure the helper supports `cap`, else return an error.
    pub fn require(&self, cap: Capability) -> Result<()> {
        if self.capabilities.supports(cap) {
            Ok(())
        } else {
            Err(Error::Unsupported(format!(
                "helper does not advertise capability '{}'",
                cap.as_str()
            )))
        }
    }

    fn recv_response(&mut self) -> Result<Response> {
        match read_message::<_, Response>(&mut self.reader, &mut self.scratch)? {
            Some(r) => Ok(r),
            None => Err(Error::Unexpected("connection closed".into())),
        }
    }

    /// Send a request without reading a response.
    pub fn send(&mut self, req: &Request) -> Result<()> {
        let mut to = Noting {
            to: &mut self.stream,
            hung_up: false,
        };
        let sent = write_message(&mut to, req);
        self.hung_up = to.hung_up;
        Ok(sent?)
    }

    /// The next response frame of a stream without a read timeout, waited for until
    /// `deadline` at most.
    pub(crate) fn next_response_until(&mut self, deadline: Instant) -> Result<Option<Response>> {
        // (macOS sets nothing on a socket whose other side is gone; a read of it
        // ends by itself.)
        let _ = self.set_read_timeout(deadline.saturating_duration_since(Instant::now()));
        let next = self.next_response();
        let _ = self.clear_read_timeout();
        next
    }

    /// Read the next response frame (`None` on clean EOF).
    pub fn next_response(&mut self) -> Result<Option<Response>> {
        Ok(read_message::<_, Response>(
            &mut self.reader,
            &mut self.scratch,
        )?)
    }

    /// Send a request and read exactly one response; a `Response::Error` becomes
    /// `Err`.
    pub fn call(&mut self, req: &Request) -> Result<Response> {
        self.send(req)?;
        match self.recv_response()? {
            Response::Error(e) => Err(Error::Protocol(e)),
            other => Ok(other),
        }
    }

    /// Send a streaming request, read its opening ack, and return `Ok(())` so
    /// the caller can drain frames with [`Connection::next_response`].
    pub fn call_stream(&mut self, req: &Request) -> Result<()> {
        self.send(req)?;
        match self.recv_response()? {
            Response::Ok { .. } => Ok(()),
            Response::Error(e) => Err(Error::Protocol(e)),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Take the connection apart into its write half and its buffered read
    /// half (plus the read scratch buffer). Both halves refer to the same
    /// socket, so a frame buffered by the reader is never lost.
    pub(crate) fn into_parts(self) -> (LocalStream, BufReader<LocalStream>, String) {
        (self.stream, self.reader, self.scratch)
    }

    /// Disable read timeouts (for long-lived streams).
    pub fn clear_read_timeout(&mut self) -> Result<()> {
        self.stream.set_read_timeout(None)?;
        Ok(())
    }

    /// Bound the next reads by `timeout`.
    pub fn set_read_timeout(&mut self, timeout: Duration) -> Result<()> {
        self.stream
            .set_read_timeout(Some(timeout.max(Duration::from_millis(1))))?;
        Ok(())
    }
}

/// Probe a helper socket: dial it, send `hello` with an open-ended protocol
/// range, and return the helper's reply **without** checking that its protocol
/// version is one this client speaks. Front ends use this to tell "nothing is
/// listening" ([`Error::Connect`]) apart from "a helper is listening but is
/// incompatible" (an `Ok` whose `protocol` is out of range), so they can report
/// the incompatible helper instead of replacing it. Every read/write is bounded
/// by `timeout`.
pub fn probe_hello(path: &Path, timeout: Duration) -> Result<HelloResponse> {
    let stream = LocalStream::connect(path)
        .map_err(|e| Error::connect(format!("{}: {e}", path.display())))?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut hello = HelloRequest::new(nanosb_protocol::CLIENT_NAME, PROTOCOL_VERSION);
    hello.protocol_min = "0.0.0".to_string();
    hello.protocol_max = PROBE_PROTOCOL_MAX.to_string();
    write_message(&mut writer, &Request::Hello(hello))?;
    let mut scratch = String::new();
    match read_message::<_, Response>(&mut reader, &mut scratch)? {
        Some(Response::HelloOk(h)) => Ok(h),
        Some(Response::Error(e)) => Err(Error::Protocol(e)),
        Some(other) => Err(Error::unexpected(format!("{other:?}"))),
        None => Err(Error::Unexpected("connection closed".into())),
    }
}

/// Upper bound sent by [`probe_hello`]: high enough that any helper answers.
const PROBE_PROTOCOL_MAX: &str = "65535.65535.65535";

/// Resolve the default helper daemon socket path (`<nanosb home>/helper.sock`;
/// a per-user named pipe derived from that path on Windows).
pub fn default_helper_socket() -> PathBuf {
    nanosb_home().join(nanosb_protocol::HELPER_SOCKET_FILE)
}

/// Resolve a sandbox's control socket path
/// (`<nanosb home>/sandboxes/<name>/control.sock`).
pub fn sandbox_control_socket(name: &str) -> PathBuf {
    sandbox_dir(name).join(nanosb_protocol::CONTROL_SOCKET_FILE)
}

/// Resolve a sandbox's state directory. For text that is no sandbox name, a
/// path that can't be used ([`nanosb_protocol::dir_of`]).
pub fn sandbox_dir(name: &str) -> PathBuf {
    nanosb_protocol::dir_of(&nanosb_home().join("sandboxes"), name)
}

/// The nanosandbox state home: `NANOSB_HOME` if set and non-empty, else
/// `.nanosandbox` under the user's home (`$HOME` on Unix, `%USERPROFILE%` on
/// Windows). See [`nanosb_platform::sys::nanosb_home`].
pub fn nanosb_home() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}
