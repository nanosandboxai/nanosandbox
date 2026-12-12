//! Connection framing for the exec channel: v1 (length-prefixed JSON) and the
//! negotiated v2 binary framing (`nanosb_protocol::exec_v2`).

use std::io::{Read, Write};
use std::sync::{Arc, Mutex};

use nanosb_protocol::exec_v2::{self, kind};
use nanosb_protocol::{FsResponse, Utf8Carry};

use crate::proto::ExecEvent;

/// Largest v1 frame (both directions).
pub const MAX_V1_FRAME: usize = 64 * 1024 * 1024;

/// A bidirectional byte stream the agent serves (vsock in production, a unix
/// socketpair in tests).
pub trait Conn: Read + Write + Send + 'static {
    /// A second handle on the same connection, for a dedicated reader.
    fn try_clone_conn(&self) -> Result<Self, String>
    where
        Self: Sized;
}

#[cfg(target_os = "linux")]
impl Conn for crate::vsock::VsockStream {
    fn try_clone_conn(&self) -> Result<Self, String> {
        self.try_clone()
    }
}

impl Conn for std::os::unix::net::UnixStream {
    fn try_clone_conn(&self) -> Result<Self, String> {
        self.try_clone().map_err(|e| format!("clone: {e}"))
    }
}

/// Which framing a connection speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    V1,
    V2,
}

/// Which output stream a chunk belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutStream {
    Stdout,
    Stderr,
}

/// Shared, mutex-guarded writer: output threads and the serve loop interleave
/// whole frames safely (each frame goes out in a single `write_all`).
#[derive(Clone)]
pub struct Writer {
    out: Arc<Mutex<Box<dyn Write + Send>>>,
    mode: Mode,
}

impl Writer {
    pub fn new(out: Box<dyn Write + Send>, mode: Mode) -> Self {
        Self {
            out: Arc::new(Mutex::new(out)),
            mode,
        }
    }

    /// The same underlying connection, speaking `mode`.
    pub fn with_mode(&self, mode: Mode) -> Self {
        Self {
            out: self.out.clone(),
            mode,
        }
    }

    /// Whether two writers share the same connection.
    pub fn same_conn(&self, other: &Writer) -> bool {
        Arc::ptr_eq(&self.out, &other.out)
    }

    fn write_raw(&self, bytes: &[u8]) -> Result<(), String> {
        let mut w = self.out.lock().unwrap_or_else(|p| p.into_inner());
        w.write_all(bytes)
            .and_then(|_| w.flush())
            .map_err(|e| format!("write: {e}"))
    }

    /// Send a v1 frame (length prefix + JSON) regardless of mode; used for the
    /// handshake reply and for v1 connections.
    pub fn v1_json<T: serde::Serialize>(&self, value: &T) -> Result<(), String> {
        let json = serde_json::to_vec(value).map_err(|e| format!("serialize: {e}"))?;
        let mut frame = Vec::with_capacity(4 + json.len());
        frame.extend_from_slice(&(json.len() as u32).to_le_bytes());
        frame.extend_from_slice(&json);
        self.write_raw(&frame)
    }

    /// Send a v2 frame with a JSON payload.
    pub fn v2_json<T: serde::Serialize>(&self, k: u8, value: &T) -> Result<(), String> {
        self.write_raw(&exec_v2::encode_json(k, value))
    }

    fn event(&self, ev: &ExecEvent) -> Result<(), String> {
        match self.mode {
            Mode::V1 => self.v1_json(ev),
            Mode::V2 => match ev {
                ExecEvent::Started { pid } => {
                    self.v2_json(kind::STARTED, &serde_json::json!({ "pid": pid }))
                }
                ExecEvent::Exit { code } => {
                    self.v2_json(kind::EXIT, &serde_json::json!({ "code": code }))
                }
                ExecEvent::Error { message } => {
                    self.v2_json(kind::ERROR, &serde_json::json!({ "message": message }))
                }
                ExecEvent::Stdout { data } => {
                    self.write_raw(&exec_v2::encode(kind::STDOUT, data.as_bytes()))
                }
                ExecEvent::Stderr { data } => {
                    self.write_raw(&exec_v2::encode(kind::STDERR, data.as_bytes()))
                }
            },
        }
    }

    pub fn started(&self, pid: u32) -> Result<(), String> {
        self.event(&ExecEvent::Started { pid })
    }

    pub fn exit(&self, code: i32) -> Result<(), String> {
        self.event(&ExecEvent::Exit { code })
    }

    pub fn error(&self, message: impl Into<String>) -> Result<(), String> {
        self.event(&ExecEvent::Error {
            message: message.into(),
        })
    }

    /// Send process output. v2 sends the raw bytes; v1 must send JSON
    /// strings, so `carry` holds back an incomplete UTF-8 sequence for the
    /// next chunk instead of mangling it.
    pub fn output(
        &self,
        stream: OutStream,
        bytes: &[u8],
        carry: &mut Utf8Carry,
    ) -> Result<(), String> {
        match self.mode {
            Mode::V2 => {
                let k = match stream {
                    OutStream::Stdout => kind::STDOUT,
                    OutStream::Stderr => kind::STDERR,
                };
                for chunk in bytes.chunks(exec_v2::MAX_DATA_PAYLOAD) {
                    self.write_raw(&exec_v2::encode(k, chunk))?;
                }
                Ok(())
            }
            Mode::V1 => {
                let data = carry.decode(bytes);
                if data.is_empty() {
                    return Ok(());
                }
                self.event(&match stream {
                    OutStream::Stdout => ExecEvent::Stdout { data },
                    OutStream::Stderr => ExecEvent::Stderr { data },
                })
            }
        }
    }

    /// Send an fs response in this connection's framing.
    pub fn fs(&self, resp: &FsResponse) -> Result<(), String> {
        match self.mode {
            Mode::V1 => self.v1_json(resp),
            Mode::V2 => self.v2_json(kind::FS_RESP, resp),
        }
    }
}

/// Read one v1 frame; `None` on clean EOF.
pub fn read_v1<R: Read>(r: &mut R) -> Result<Option<Vec<u8>>, String> {
    let mut len_buf = [0u8; 4];
    match r.read_exact(&mut len_buf) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(format!("read len: {e}")),
    }
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > MAX_V1_FRAME {
        return Err(format!("frame too large: {len}"));
    }
    let mut buf = vec![0u8; len];
    r.read_exact(&mut buf)
        .map_err(|e| format!("read body: {e}"))?;
    Ok(Some(buf))
}

/// Read one v2 frame; `None` on clean EOF. Oversized lengths are rejected from
/// the header alone.
pub fn read_v2<R: Read>(r: &mut R) -> Result<Option<exec_v2::Frame>, String> {
    let mut h = [0u8; exec_v2::HEADER_LEN];
    match r.read_exact(&mut h) {
        Ok(()) => {}
        Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
        Err(e) => return Err(format!("read header: {e}")),
    }
    let (k, flags, len) = exec_v2::parse_header(&h).map_err(|e| e.to_string())?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)
        .map_err(|e| format!("read body: {e}"))?;
    Ok(Some(exec_v2::Frame {
        kind: k,
        flags,
        payload,
    }))
}
