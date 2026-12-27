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
//! versioned protocol, any other the legacy `ControlRequest` framing. This
//! server's accept loop is the endpoint's only one: when the start is over it
//! passes every connection on to the full server
//! ([`super::accept_connections`]; see [`BootServer::finish`]).
//!
//! The endpoint is a [`LocalListener`]: a Unix socket, or a named pipe on
//! Windows.

use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
#[cfg(windows)]
use std::time::Instant;

use nanosb_platform::local::{LocalListener, LocalStream};

use nanosb_protocol::{Capability, HelloResponse, ProtocolError, Request, Response};

use super::owed::Owed;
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
    /// How the sandbox ended, for who asks then.
    pub end: Arc<super::End>,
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
            super::KILLS.fetch_add(1, Ordering::SeqCst);
            self.force_stop.store(true, Ordering::SeqCst);
        }
        self.stop_requested.store(true, Ordering::SeqCst);
        super::record_ending(&self.sandbox_dir, true);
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
    /// The endpoint belongs to another user (Unix: a socket file this user
    /// may not open, e.g. one a `sudo` run left; Windows: a pipe whose server
    /// is not this user). It is never taken over.
    OwnedByAnotherUser,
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
            BindError::OwnedByAnotherUser => write!(
                f,
                "the control socket is owned by another user; remove it as that user"
            ),
            BindError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// The endpoint a supervisor bound: its listener (shared with the accept
/// threads; it is never dropped before the process exits, since dropping
/// the last handle removes the endpoint) and, on Unix, the socket file's
/// identity, so only that file is ever removed ([`Bound::remove_if_ours`]).
pub struct Bound {
    pub listener: Arc<LocalListener>,
    #[cfg(unix)]
    dev: u64,
    #[cfg(unix)]
    ino: u64,
}

impl Bound {
    /// Remove `sandbox_dir/control.sock` only if it is still this socket
    /// (on Windows, the endpoint's marker file).
    pub fn remove_if_ours(&self, sandbox_dir: &std::path::Path) {
        let path = sandbox_dir.join("control.sock");
        #[cfg(unix)]
        remove_if_same(&path, self.dev, self.ino);
        #[cfg(not(unix))]
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(unix)]
fn remove_if_same(path: &std::path::Path, dev: u64, ino: u64) {
    use std::os::unix::fs::MetadataExt;
    if let Ok(m) = std::fs::symlink_metadata(path) {
        if m.dev() == dev && m.ino() == ino {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// Bind `control.sock` in `sandbox_dir` (current user only). An endpoint that
/// already exists is probed first: one a live supervisor answers on is never
/// touched ([`BindError::AlreadySupervised`]); only a stale one (nothing
/// accepting) is replaced. Any other probe error is returned as is.
pub fn bind(sandbox_dir: &std::path::Path) -> Result<Bound, BindError> {
    let path = sandbox_dir.join("control.sock");
    if let Some(e) = probe_outcome(LocalStream::connect(&path).map(drop)) {
        return Err(e);
    }
    let listener = bind_endpoint(&path).map_err(BindError::Io)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let m = std::fs::symlink_metadata(&path).map_err(BindError::Io)?;
        Ok(Bound {
            listener: Arc::new(listener),
            dev: m.dev(),
            ino: m.ino(),
        })
    }
    #[cfg(not(unix))]
    Ok(Bound {
        listener: Arc::new(listener),
    })
}

/// What a probe connect to an existing endpoint means for [`bind`]: `None`
/// when nothing serves it (bind may go ahead).
///
/// - It answers: [`BindError::AlreadySupervised`].
/// - `NotFound` / `ConnectionRefused`: stale or absent, so `None`.
/// - `TimedOut` (Windows: every pipe instance stayed busy, so a live server
///   is serving others): [`BindError::AlreadySupervised`], never a second
///   supervisor without a control endpoint.
/// - `PermissionDenied`: [`BindError::OwnedByAnotherUser`] (never taken over).
/// - Anything else: [`BindError::Io`].
fn probe_outcome(probe: std::io::Result<()>) -> Option<BindError> {
    use std::io::ErrorKind;
    match probe {
        Ok(()) => Some(BindError::AlreadySupervised),
        Err(e) => match e.kind() {
            ErrorKind::NotFound | ErrorKind::ConnectionRefused => None,
            ErrorKind::TimedOut => Some(BindError::AlreadySupervised),
            ErrorKind::PermissionDenied => Some(BindError::OwnedByAnotherUser),
            _ => Some(BindError::Io(e)),
        },
    }
}

/// [`LocalListener::bind`] (it replaces a stale endpoint and restricts it to
/// the current user).
#[cfg(unix)]
fn bind_endpoint(path: &std::path::Path) -> std::io::Result<LocalListener> {
    LocalListener::bind(path)
}

/// [`LocalListener::bind`]. A previous supervisor of the same sandbox name
/// that is still exiting can hold the endpoint (Windows keeps a pipe name
/// alive until its owner is gone): wait up to 10 s for it to go.
#[cfg(windows)]
fn bind_endpoint(path: &std::path::Path) -> std::io::Result<LocalListener> {
    let deadline = Instant::now() + std::time::Duration::from_secs(10);
    loop {
        match LocalListener::bind(path) {
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse && Instant::now() < deadline => {
                tracing::debug!("control endpoint busy ({e}); retrying");
                std::thread::sleep(std::time::Duration::from_millis(100));
            }
            other => return other,
        }
    }
}

/// Connections as they were accepted, each with what it is owed.
pub type Conns = mpsc::Receiver<(LocalStream, Owed)>;

/// The endpoint's only accept loop (see [`spawn`]).
pub struct BootServer {
    conns: Conns,
}

impl BootServer {
    /// End boot mode. Clears `ctl.booting`; from then on every connection the
    /// endpoint accepts goes, in order, to the returned receiver, which the
    /// full server drains ([`super::accept_connections`]). Never blocks.
    ///
    /// There is a single accept loop for the life of the process, so no
    /// connection is taken by a stale thread and dropped, and on Windows no
    /// second `accept` queues behind the first. A connection that arrives
    /// once the receiver is dropped is served as one to a sandbox that stops
    /// ([`serve_stopping`]).
    pub fn finish(self, ctl: &BootControl) -> Conns {
        ctl.booting.store(false, Ordering::SeqCst);
        self.conns
    }
}

/// Accept on `listener` for the life of the process. While `ctl.booting` is
/// set each connection is served here, on its own thread; once
/// [`BootServer::finish`] cleared it, each is passed to the full server.
pub fn spawn(listener: Arc<LocalListener>, ctl: Arc<BootControl>) -> BootServer {
    let (tx, conns) = mpsc::channel();
    std::thread::spawn(move || loop {
        match listener.accept() {
            Ok(stream) => {
                let owed = Owed::accepted();
                if ctl.booting.load(Ordering::SeqCst) {
                    let ctl = ctl.clone();
                    std::thread::spawn(move || serve(stream, &owed, &ctl));
                } else if let Err(mpsc::SendError((stream, owed))) = tx.send((stream, owed)) {
                    // With no full server the start has ended.
                    serve_after(stream, owed, &ctl);
                }
            }
            Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
        }
    });
    BootServer { conns }
}

fn write_line<T: serde::Serialize>(stream: &mut LocalStream, msg: &T) -> std::io::Result<()> {
    let mut buf = serde_json::to_vec(msg).map_err(std::io::Error::other)?;
    buf.push(b'\n');
    stream.write_all(&buf)?;
    stream.flush()
}

/// Serve one connection in boot mode.
pub fn serve(stream: LocalStream, owed: &Owed, ctl: &BootControl) {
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
        owed.asked();
        let hello = matches!(serde_json::from_str(trimmed), Ok(Request::Hello(_)));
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
        owed.answered(hello);
    }
}

/// Serve the connections of a start that ended before the full server took them.
pub fn serve_rest(conns: Option<Conns>, ctl: Arc<BootControl>) {
    let Some(conns) = conns else { return };
    std::thread::spawn(move || {
        for (stream, owed) in conns.iter() {
            serve_after(stream, owed, &ctl);
        }
    });
}

fn serve_after(stream: LocalStream, owed: Owed, ctl: &Arc<BootControl>) {
    let ctl = ctl.clone();
    std::thread::spawn(move || {
        serve_stopping(stream, &owed, &ctl.sandbox_dir, &ctl.force_stop, &ctl.end)
    });
}

/// Serve one connection while the sandbox stops: a Kill (or a forced stop)
/// sets `force_stop`, which cuts the graceful stop short, a Stop is
/// acknowledged, as it is under way, the status is told, and a Wait gets how the
/// sandbox ended. Any other request is answered `invalid_state`, in the legacy
/// framing an error: none is left without an answer.
pub fn serve_stopping(
    stream: LocalStream,
    owed: &Owed,
    sandbox_dir: &std::path::Path,
    force_stop: &AtomicBool,
    end: &super::End,
) {
    if !stream.peer_is_same_user().unwrap_or(false) {
        return;
    }
    let _ = stream.set_read_timeout(Some(super::owed::TO_ASK));
    let Ok(mut out) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    let mut versioned = false;
    loop {
        line.clear();
        let max = super::transport::MAX_REQUEST_LINE;
        match super::transport::read_request_line(&mut reader, &mut line, max) {
            Ok(n) if n > 0 => {}
            Err(e) if versioned && e.kind() == std::io::ErrorKind::InvalidData => {
                if write_line(&mut out, &super::proto::too_long(&e)).is_err() {
                    return;
                }
                continue;
            }
            _ => return,
        }
        if line.trim().is_empty() {
            continue;
        }
        owed.asked();
        let mut greeted = false;
        // The legacy framing's Stop reads as this protocol's, too.
        let asked = serde_json::from_str::<Request>(line.trim());
        // (A `wait` is told how this run ended, which this process knows.)
        let past = end.is_past(sandbox_dir) && !matches!(asked, Ok(Request::Wait { .. }));
        let answer = match asked {
            Ok(Request::Hello(hello)) => {
                (versioned, greeted) = (true, true);
                greet(&hello, vec![Capability::Lifecycle, Capability::Wait])
            }
            _ if past => Response::Error(ProtocolError::invalid_state(
                "the sandbox was started again, and its last run is only ending; try again",
            )),
            Ok(Request::Stop { force, .. }) => stop_faster(force, force_stop),
            Ok(Request::Kill { signal, .. }) => match signal {
                None | Some(SIGKILL) => stop_faster(true, force_stop),
                Some(SIGTERM) => ok(),
                Some(other) => no_such_signal(other),
            },
            Ok(req) if versioned => match req {
                Request::Ping => pong(),
                Request::Status { .. } => status(end.state(sandbox_dir)),
                Request::Remove { force, .. } => stop_faster(force, force_stop),
                Request::Drain { .. } => ok(),
                Request::Wait { timeout_secs, .. } => end.wait(sandbox_dir, timeout_secs),
                other => Response::Error(ProtocolError::invalid_state(format!(
                    "{STOPPING}; `{}` works once it runs again",
                    verb(&other)
                ))),
            },
            Err(e) if versioned => {
                Response::Error(ProtocolError::bad_request(format!("invalid request: {e}")))
            }
            _ => match serde_json::from_str::<ControlRequest>(line.trim()) {
                Ok(ControlRequest::Stop { force }) => {
                    stop_faster(force.unwrap_or(false), force_stop)
                }
                Ok(ControlRequest::Status {}) => status(end.state(sandbox_dir)),
                // A ping asks whether it goes on.
                _ => Response::Error(ProtocolError::invalid_state(STOPPING)),
            },
        };
        let sent = match (versioned, answer) {
            (true, answer) => write_line(&mut out, &answer),
            (false, Response::Ok { .. }) => write_line(
                &mut out,
                &ControlResponse::Ok {
                    version: PROTOCOL_VERSION.to_string(),
                },
            ),
            (false, Response::Status { .. }) => {
                write_line(&mut out, &status_legacy(end.state(sandbox_dir)))
            }
            (false, other) => {
                let message = match other {
                    Response::Error(e) => e.message,
                    _ => STOPPING.to_string(),
                };
                write_line(&mut out, &ControlResponse::Error { message })
            }
        };
        if sent.is_err() {
            return;
        }
        owed.answered(greeted);
    }
}

/// How the refusal of a request begins that a sandbox did not take, as it stops.
pub const STOPPING: &str = "the sandbox is stopping";

/// A stop while one is under way: with `force`, that one is cut short.
fn stop_faster(force: bool, force_stop: &AtomicBool) -> Response {
    if force {
        super::KILLS.fetch_add(1, Ordering::SeqCst);
        force_stop.store(true, Ordering::SeqCst);
    }
    ok()
}

/// The versioned protocol's answer to `req` while the sandbox starts.
pub fn answer(ctl: &BootControl, req: Request) -> Response {
    match req {
        Request::Hello(hello) => greet(&hello, vec![Capability::Lifecycle]),
        Request::Ping => pong(),
        Request::Status { .. } => status(read_current_state(&ctl.sandbox_dir)),
        Request::Stop { force, .. } | Request::Remove { force, .. } => {
            ctl.request_stop(force);
            ok()
        }
        Request::Drain { .. } => {
            ctl.request_stop(false);
            ok()
        }
        Request::Kill { signal, .. } => match signal {
            None | Some(SIGKILL) => {
                ctl.request_stop(true);
                ok()
            }
            Some(SIGTERM) => {
                ctl.request_stop(false);
                ok()
            }
            Some(other) => no_such_signal(other),
        },
        other => Response::Error(ProtocolError::invalid_state(
            ctl.starting(&format!("`{}`", verb(&other))),
        )),
    }
}

/// The protocol's signal numbers (the Unix ones on every host).
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

/// The legacy framing's answer to `req` while the sandbox starts.
pub fn answer_legacy(ctl: &BootControl, req: ControlRequest) -> ControlResponse {
    match req {
        ControlRequest::Ping {} => ControlResponse::Ok {
            version: PROTOCOL_VERSION.to_string(),
        },
        ControlRequest::Status {} => status_legacy(read_current_state(&ctl.sandbox_dir)),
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

/// `state` for a client. No Docker: dockerd starts after the guest does, and
/// ends before it.
fn status(state: super::SupervisorState) -> Response {
    Response::Status {
        state: super::proto::map_state(state.state),
        pid: state.pid,
        exit_code: state.exit_code,
        started_at: Some(state.started_at),
        config_hash: Some(state.config_hash),
        docker: None,
    }
}

fn status_legacy(state: super::SupervisorState) -> ControlResponse {
    ControlResponse::Status {
        state: state.state,
        pid: state.pid,
        exit_code: state.exit_code,
        started_at: state.started_at,
        config_hash: state.config_hash,
    }
}

fn greet(hello: &nanosb_protocol::HelloRequest, capabilities: Vec<Capability>) -> Response {
    if hello.accepts(nanosb_protocol::PROTOCOL_VERSION) {
        return Response::HelloOk(HelloResponse {
            protocol: nanosb_protocol::PROTOCOL_VERSION.to_string(),
            helper_version: HELPER_VERSION.to_string(),
            capabilities,
        });
    }
    Response::Error(ProtocolError::new(
        nanosb_protocol::ErrorCode::IncompatibleVersion,
        format!(
            "helper speaks {} but client range is {}..{}",
            nanosb_protocol::PROTOCOL_VERSION,
            hello.protocol_min,
            hello.protocol_max
        ),
    ))
}

fn pong() -> Response {
    Response::Pong {
        version: HELPER_VERSION.to_string(),
    }
}

fn no_such_signal(signal: i32) -> Response {
    Response::Error(ProtocolError::unsupported(format!(
        "kill signal {signal} is not supported; use SIGTERM (15) or SIGKILL (9)"
    )))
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
            end: Default::default(),
            booting: AtomicBool::new(true),
        })
    }

    fn roundtrip(sock: &std::path::Path, lines: &[String]) -> Vec<String> {
        let s = LocalStream::connect(sock).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(5)))
            .unwrap();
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

    /// A Unix socket file outlives its listener (a named pipe does not).
    #[cfg(unix)]
    #[test]
    fn bind_replaces_a_stale_socket_file() {
        use std::os::unix::net::{UnixListener, UnixStream};
        let dir = tempfile::tempdir().unwrap();
        // A dead supervisor's socket: the file exists, nobody listens.
        drop(UnixListener::bind(dir.path().join("control.sock")).unwrap());
        // (A process that another test starts has a copy of the listener until it
        // runs its program.)
        let nobody = (0..1000).any(|_| {
            let gone = UnixStream::connect(dir.path().join("control.sock")).is_err();
            if !gone {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            gone
        });
        assert!(nobody, "somebody listens");
        let b = bind(dir.path()).unwrap();
        assert!(LocalStream::connect(&dir.path().join("control.sock")).is_ok());
        // A second supervisor never steals a live socket.
        assert!(matches!(
            bind(dir.path()),
            Err(BindError::AlreadySupervised)
        ));
        assert!(LocalStream::connect(&dir.path().join("control.sock")).is_ok());
        b.remove_if_ours(dir.path());
        assert!(!dir.path().join("control.sock").exists());
    }

    #[test]
    fn a_busy_or_foreign_endpoint_counts_as_supervised() {
        use std::io::{Error, ErrorKind};
        let probe = |k: ErrorKind| probe_outcome(Err(Error::from(k)));
        assert!(matches!(
            probe_outcome(Ok(())),
            Some(BindError::AlreadySupervised)
        ));
        assert!(probe(ErrorKind::NotFound).is_none());
        assert!(probe(ErrorKind::ConnectionRefused).is_none());
        assert!(matches!(
            probe(ErrorKind::TimedOut),
            Some(BindError::AlreadySupervised)
        ));
        let foreign = probe(ErrorKind::PermissionDenied);
        assert!(matches!(foreign, Some(BindError::OwnedByAnotherUser)));
        assert!(foreign
            .unwrap()
            .to_string()
            .contains("owned by another user"));
        assert!(matches!(probe(ErrorKind::Other), Some(BindError::Io(_))));
    }

    #[test]
    fn a_live_endpoint_is_never_taken() {
        let dir = tempfile::tempdir().unwrap();
        let b = bind(dir.path()).unwrap();
        // Accept like the supervisor's loop: a Windows pipe instance serves
        // one client (the probe below), a Unix socket queues without accept.
        let listener = b.listener.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                listener.accept().unwrap();
            }
        });
        assert!(matches!(
            bind(dir.path()),
            Err(BindError::AlreadySupervised)
        ));
        assert!(LocalStream::connect(&dir.path().join("control.sock")).is_ok());
        server.join().unwrap();
        drop(b);
    }

    #[cfg(unix)]
    #[test]
    fn only_the_socket_a_supervisor_bound_is_removed() {
        let dir = tempfile::tempdir().unwrap();
        let sock = dir.path().join("control.sock");
        // A supervisor keeps its listener for its whole life, and a bound
        // socket keeps its file's inode allocated, so the identity it
        // recorded is never reused while it can still call
        // `remove_if_ours`. (A test that dropped the listener first would
        // let Linux hand the same inode number to the next socket.)
        let ours = bind(dir.path()).unwrap();
        // Its file goes (replaced as stale) and another supervisor binds the name.
        std::fs::remove_file(&sock).unwrap();
        let theirs = bind(dir.path()).unwrap();
        ours.remove_if_ours(dir.path());
        assert!(LocalStream::connect(&sock).is_ok());
        theirs.remove_if_ours(dir.path());
        assert!(!sock.exists());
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
        assert!(read_current_state(dir.path()).ending);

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

        // Finishing ends boot mode: later connections go to the full
        // server's receiver, in order.
        let conns = t.finish(&c);
        let _late = LocalStream::connect(&sock).unwrap();
        assert!(
            conns
                .recv_timeout(std::time::Duration::from_secs(5))
                .is_ok(),
            "a connection after the start goes to the full server"
        );
    }

    /// `remove --force` of a starting sandbox deletes its dir, `control.sock`
    /// included: the hand-off must still return at once (it used to join the
    /// blocked accept thread forever).
    #[test]
    fn the_hand_off_returns_when_the_control_socket_is_gone() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctl(dir.path());
        let bound = bind(dir.path()).unwrap();
        let server = spawn(Arc::clone(&bound.listener), c.clone());
        let _ = std::fs::remove_file(dir.path().join("control.sock"));
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(server.finish(&c));
        });
        rx.recv_timeout(std::time::Duration::from_secs(10))
            .expect("the boot-control hand-off hung");
        drop(bound);
    }

    /// After the start, no connection is lost to the boot thread: every one
    /// reaches the full server, and none waits behind a second acceptor.
    #[test]
    fn every_connection_after_the_start_reaches_the_full_server() {
        let dir = tempfile::tempdir().unwrap();
        let c = ctl(dir.path());
        let bound = bind(dir.path()).unwrap();
        let conns = spawn(Arc::clone(&bound.listener), c.clone()).finish(&c);
        let sock = dir.path().join("control.sock");
        let clients: Vec<_> = (0..3)
            .map(|_| LocalStream::connect(&sock).unwrap())
            .collect();
        for i in 0..clients.len() {
            conns
                .recv_timeout(std::time::Duration::from_secs(5))
                .unwrap_or_else(|e| panic!("connection {i} was not handed over: {e}"));
        }
        drop(bound);
    }

    /// A client of a start that ended without a full server is answered, whether
    /// somebody still has the connections or not.
    #[test]
    fn a_start_that_ended_still_answers() {
        for rest in [true, false] {
            let dir = tempfile::tempdir().unwrap();
            std::fs::write(
                dir.path().join("state.json"),
                r#"{"sandbox_name":"box","state":"error","pid":null,"exit_code":1,"started_at":"t","config_hash":"h","exited_at_ms":7}"#,
            )
            .unwrap();
            let c = ctl(dir.path());
            let bound = bind(dir.path()).unwrap();
            let conns = spawn(Arc::clone(&bound.listener), c.clone()).finish(&c);
            serve_rest(rest.then_some(conns), c.clone());
            let hello = Request::Hello(nanosb_protocol::HelloRequest::current("test"));
            let wait = Request::Wait {
                name: None,
                timeout_secs: Some(5),
            };
            let asks = [hello, wait].map(|r| serde_json::to_string(&r).unwrap());
            let said = roundtrip(&dir.path().join("control.sock"), &asks);
            assert!(said[0].contains("hello_ok"), "{said:?}");
            assert!(said[1].contains(r#""exited_at_ms":7"#), "{said:?}");
        }
    }
}
