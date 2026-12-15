//! The control socket while the sandbox starts.
//!
//! The supervisor binds `control.sock` as soon as it starts (removing a stale
//! file a dead supervisor left behind), before the image pull and the VM boot,
//! so a client is never refused while the sandbox is `starting`. Until the
//! guest agent answers, this server answers the lifecycle verbs only:
//!
//! - `ping`, `status` (from `state.json`);
//! - `stop`, `kill`, `remove`, `drain`: acknowledged at once and recorded in
//!   the supervisor's stop flags; the start ends as soon as the current boot
//!   step returns (the guest wait checks them every 100 ms) and the sandbox is
//!   recorded `stopped`, never `running`;
//! - anything else: `invalid_state` ("… is starting"), so a client can tell a
//!   starting sandbox from one that is not running.
//!
//! Both framings are served: a connection that opens with `hello` speaks the
//! versioned protocol, any other the legacy `ControlRequest` framing. When the
//! start is over the full server ([`super::accept_connections`]) takes the
//! same listener over.

use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use nanosb_protocol::{Capability, HelloResponse, ProtocolError, Request, Response};

use super::{read_current_state, ControlRequest, ControlResponse, PROTOCOL_VERSION};

const HELPER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What the boot-time server shares with the supervisor.
pub struct BootControl {
    pub sandbox_dir: PathBuf,
    pub sandbox_name: String,
    /// The supervisor's own stop flags: a stop that arrives just as the start
    /// ends is still seen by the lifecycle loop.
    pub stop_requested: Arc<AtomicBool>,
    pub force_stop: Arc<AtomicBool>,
    /// True while the sandbox starts; the accept loop ends when it is cleared.
    pub booting: AtomicBool,
}

impl BootControl {
    /// Whether a stop was asked for (control socket or SIGTERM/SIGINT).
    pub fn stop_requested(&self) -> bool {
        self.stop_requested.load(Ordering::SeqCst)
    }

    fn request_stop(&self, force: bool) {
        if force {
            self.force_stop.store(true, Ordering::SeqCst);
        }
        self.stop_requested.store(true, Ordering::SeqCst);
    }

    fn starting(&self, what: &str) -> String {
        format!(
            "sandbox '{}' is starting; {what} works once it runs",
            self.sandbox_name
        )
    }
}

/// Why [`bind`] did not bind.
#[derive(Debug)]
pub enum BindError {
    /// A live supervisor already serves this sandbox's `control.sock`.
    AlreadySupervised,
    /// The socket could not be probed, removed or bound.
    Io(std::io::Error),
}

impl std::fmt::Display for BindError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BindError::AlreadySupervised => {
                write!(
                    f,
                    "the sandbox is already supervised (its control socket answers)"
                )
            }
            BindError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// The socket a supervisor bound: its listener and the file's identity, so
/// only that file is ever removed ([`remove_if_ours`]).
pub struct Bound {
    pub listener: UnixListener,
    dev: u64,
    ino: u64,
}

impl Bound {
    /// Remove `sandbox_dir/control.sock` only if it is still this socket.
    pub fn remove_if_ours(&self, sandbox_dir: &std::path::Path) {
        remove_if_same(&sandbox_dir.join("control.sock"), self.dev, self.ino);
    }
}

fn remove_if_same(path: &std::path::Path, dev: u64, ino: u64) {
    use std::os::unix::fs::MetadataExt;
    if let Ok(m) = std::fs::symlink_metadata(path) {
        if m.dev() == dev && m.ino() == ino {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Bind `control.sock` in `sandbox_dir` (0600). A file that already exists
/// is probed first: one a live supervisor answers on is never touched
/// ([`BindError::AlreadySupervised`]); only a stale one (connection
/// refused) is replaced. Any other probe error is returned as is.
pub fn bind(sandbox_dir: &std::path::Path) -> Result<Bound, BindError> {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let path = sandbox_dir.join("control.sock");
    match UnixStream::connect(&path) {
        Ok(_) => return Err(BindError::AlreadySupervised),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => {
            std::fs::remove_file(&path).map_err(BindError::Io)?;
        }
        Err(e) => return Err(BindError::Io(e)),
    }
    let listener = UnixListener::bind(&path).map_err(BindError::Io)?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let m = std::fs::symlink_metadata(&path).map_err(BindError::Io)?;
    Ok(Bound {
        listener,
        dev: m.dev(),
        ino: m.ino(),
    })
}

/// Serve `listener` on a thread until `ctl.booting` is cleared. Each
/// connection is served on its own thread.
pub fn spawn(listener: UnixListener, ctl: Arc<BootControl>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let _ = listener.set_nonblocking(true);
        while ctl.booting.load(Ordering::SeqCst) {
            match listener.accept() {
                Ok((stream, _)) => {
                    let ctl = ctl.clone();
                    std::thread::spawn(move || serve(stream, &ctl));
                }
                Err(_) => std::thread::sleep(Duration::from_millis(20)),
            }
        }
    })
}

fn write_line<T: serde::Serialize>(stream: &mut UnixStream, msg: &T) -> std::io::Result<()> {
    let mut buf = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    buf.push(b'\n');
    stream.write_all(&buf)?;
    stream.flush()
}

/// Serve one connection in boot mode.
pub fn serve(stream: UnixStream, ctl: &BootControl) {
    let _ = stream.set_nonblocking(false);
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut versioned: Option<bool> = None;
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) | Err(_) => return,
            Ok(_) => {}
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let versioned = *versioned.get_or_insert_with(|| {
            matches!(
                serde_json::from_str::<Request>(trimmed),
                Ok(Request::Hello(_))
            )
        });
        let sent = if versioned {
            match serde_json::from_str::<Request>(trimmed) {
                Ok(req) => write_line(&mut out, &answer(ctl, req)),
                Err(e) => write_line(
                    &mut out,
                    &Response::Error(ProtocolError::bad_request(format!("invalid request: {e}"))),
                ),
            }
        } else {
            match serde_json::from_str::<ControlRequest>(trimmed) {
                Ok(req) => write_line(&mut out, &answer_legacy(ctl, req)),
                Err(e) => write_line(
                    &mut out,
                    &ControlResponse::Error {
                        message: format!("Invalid request: {e}"),
                    },
                ),
            }
        };
        if sent.is_err() {
            return;
        }
    }
}

/// The versioned protocol's answer to `req` while the sandbox starts.
pub fn answer(ctl: &BootControl, req: Request) -> Response {
    match req {
        Request::Hello(hello) => {
            if !hello.accepts(nanosb_protocol::PROTOCOL_VERSION) {
                return Response::Error(ProtocolError::new(
                    nanosb_protocol::ErrorCode::IncompatibleVersion,
                    format!(
                        "helper speaks {} but client range is {}..{}",
                        nanosb_protocol::PROTOCOL_VERSION,
                        hello.protocol_min,
                        hello.protocol_max
                    ),
                ));
            }
            Response::HelloOk(HelloResponse {
                protocol: nanosb_protocol::PROTOCOL_VERSION.to_string(),
                helper_version: HELPER_VERSION.to_string(),
                capabilities: vec![Capability::Lifecycle],
            })
        }
        Request::Ping => Response::Pong {
            version: HELPER_VERSION.to_string(),
        },
        Request::Status { .. } => {
            let state = read_current_state(&ctl.sandbox_dir);
            Response::Status {
                state: super::proto::map_state(state.state),
                pid: state.pid,
                exit_code: state.exit_code,
                started_at: Some(state.started_at),
                config_hash: Some(state.config_hash),
                // dockerd starts after the guest does: none while starting.
                docker: None,
            }
        }
        Request::Stop { force, .. } | Request::Remove { force, .. } => {
            ctl.request_stop(force);
            ok()
        }
        Request::Drain { .. } => {
            ctl.request_stop(false);
            ok()
        }
        Request::Kill { signal, .. } => match signal {
            None | Some(libc::SIGKILL) => {
                ctl.request_stop(true);
                ok()
            }
            Some(libc::SIGTERM) => {
                ctl.request_stop(false);
                ok()
            }
            Some(other) => Response::Error(ProtocolError::unsupported(format!(
                "kill signal {other} is not supported; use SIGTERM (15) or SIGKILL (9)"
            ))),
        },
        other => Response::Error(ProtocolError::invalid_state(
            ctl.starting(&format!("`{}`", verb(&other))),
        )),
    }
}

/// The legacy framing's answer to `req` while the sandbox starts.
pub fn answer_legacy(ctl: &BootControl, req: ControlRequest) -> ControlResponse {
    match req {
        ControlRequest::Ping {} => ControlResponse::Ok {
            version: PROTOCOL_VERSION.to_string(),
        },
        ControlRequest::Status {} => {
            let state = read_current_state(&ctl.sandbox_dir);
            ControlResponse::Status {
                state: state.state,
                pid: state.pid,
                exit_code: state.exit_code,
                started_at: state.started_at,
                config_hash: state.config_hash,
            }
        }
        ControlRequest::Stop { force } => {
            ctl.request_stop(force.unwrap_or(false));
            ControlResponse::Ok {
                version: PROTOCOL_VERSION.to_string(),
            }
        }
        ControlRequest::Attach {} | ControlRequest::LogsFollow { .. } => ControlResponse::Error {
            message: ctl.starting("its console"),
        },
        ControlRequest::ExposePort { .. } => ControlResponse::Error {
            message: ctl.starting("exposing a port"),
        },
    }
}

fn ok() -> Response {
    Response::Ok {
        version: HELPER_VERSION.to_string(),
    }
}

/// The request's verb (its serde tag) for a message.
fn verb(req: &Request) -> String {
    serde_json::to_value(req)
        .ok()
        .and_then(|v| v.get("type").and_then(|t| t.as_str()).map(String::from))
        .unwrap_or_else(|| "this request".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::BufRead;

    fn ctl(dir: &std::path::Path) -> Arc<BootControl> {
        Arc::new(BootControl {
            sandbox_dir: dir.to_path_buf(),
            sandbox_name: "box".into(),
            stop_requested: Arc::new(AtomicBool::new(false)),
            force_stop: Arc::new(AtomicBool::new(false)),
            booting: AtomicBool::new(true),
        })
    }

    fn roundtrip(sock: &std::path::Path, lines: &[String]) -> Vec<String> {
        let s = UnixStream::connect(sock).unwrap();
        s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut w = s.try_clone().unwrap();
        let mut r = BufReader::new(s);
        lines
            .iter()
            .map(|l| {
                w.write_all(format!("{l}\n").as_bytes()).unwrap();
                let mut resp = String::new();
                r.read_line(&mut resp).unwrap();
                resp
            })
            .collect()
    }

    #[test]
    fn bind_replaces_a_stale_socket_file() {
        let dir = tempfile::tempdir().unwrap();
        // A dead supervisor's socket: the file exists, nobody listens.
        drop(UnixListener::bind(dir.path().join("control.sock")).unwrap());
        assert!(UnixStream::connect(dir.path().join("control.sock")).is_err());
        let b = bind(dir.path()).unwrap();
        assert!(UnixStream::connect(dir.path().join("control.sock")).is_ok());
        // A second supervisor never steals a live socket.
        assert!(matches!(
            bind(dir.path()),
            Err(BindError::AlreadySupervised)
        ));
        assert!(UnixStream::connect(dir.path().join("control.sock")).is_ok());
        b.remove_if_ours(dir.path());
        assert!(!dir.path().join("control.sock").exists());
    }

    #[test]
    fn only_the_socket_a_supervisor_bound_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let ours = bind(dir.path()).unwrap();
        drop(ours.listener);
        // Another supervisor replaced the stale file meanwhile.
        let theirs = bind(dir.path()).unwrap();
        let stale = Bound {
            listener: UnixListener::bind(dir.path().join("other.sock")).unwrap(),
            dev: ours.dev,
            ino: ours.ino,
        };
        stale.remove_if_ours(dir.path());
        assert!(UnixStream::connect(dir.path().join("control.sock")).is_ok());
        theirs.remove_if_ours(dir.path());
        assert!(!dir.path().join("control.sock").exists());
    }

    #[test]
    fn a_starting_sandbox_answers_status_and_stop_on_both_framings() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("state.json"),
            r#"{"sandbox_name":"box","state":"starting","pid":null,"exit_code":null,"started_at":"t","config_hash":"h"}"#,
        )
        .unwrap();
        let c = ctl(dir.path());
        let t = spawn(bind(dir.path()).unwrap().listener, c.clone());
        let sock = dir.path().join("control.sock");

        let hello = serde_json::to_string(&Request::Hello(nanosb_protocol::HelloRequest::new(
            "test",
            nanosb_protocol::PROTOCOL_VERSION,
        )))
        .unwrap();
        let status = serde_json::to_string(&Request::Status { name: None }).unwrap();
        let exec = serde_json::to_string(&Request::Metrics { name: None }).unwrap();
        let kill = serde_json::to_string(&Request::Kill {
            name: None,
            signal: None,
        })
        .unwrap();
        let r = roundtrip(&sock, &[hello, status, exec, kill]);
        assert!(r[0].contains("\"hello_ok\""), "{}", r[0]);
        assert!(r[1].contains("\"starting\""), "{}", r[1]);
        assert!(r[2].contains("invalid_state"), "{}", r[2]);
        assert!(r[2].contains("is starting"), "{}", r[2]);
        assert!(r[3].contains("\"ok\""), "{}", r[3]);
        assert!(c.stop_requested() && c.force_stop.load(Ordering::SeqCst));

        let r = roundtrip(
            &sock,
            &[
                r#"{"type":"status"}"#.to_string(),
                r#"{"type":"attach"}"#.to_string(),
                r#"{"type":"stop"}"#.to_string(),
            ],
        );
        assert!(r[0].contains("\"starting\""), "{}", r[0]);
        assert!(r[1].contains("is starting"), "{}", r[1]);
        assert!(r[2].contains("\"ok\""), "{}", r[2]);

        c.booting.store(false, Ordering::SeqCst);
        t.join().unwrap();
    }
}
