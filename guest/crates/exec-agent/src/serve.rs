//! Serving one host connection: v1 (length-prefixed JSON) or, after the
//! handshake, v2 binary framing with persistent sessions.

use std::sync::{Arc, Mutex};

use nanosb_protocol::exec_v2::{
    self, kind, Clock, Flush, Hello, HelloAck, Quiesce, SessionAttach, SessionOpen,
};
use nanosb_protocol::FsRequest;

use crate::fs::{handle_fs, FsStreamState};
use crate::process::{Proc, Sink, FIRST_ATTACHMENT};
use crate::proto::{ExecControl, ExecRequest};
use crate::session::SessionRegistry;
use crate::wire::{read_v1, read_v2, Conn, Mode, Writer};

/// Serve one connection until the host closes it.
pub fn serve<C: Conn>(conn: C, registry: &SessionRegistry) -> Result<(), String> {
    let mut reader = conn.try_clone_conn()?;
    let writer = Writer::new(Box::new(conn), Mode::V1);

    let Some(first) = read_v1(&mut reader)? else {
        return Ok(());
    };
    if is_v2_hello(&first) {
        let greeted = std::time::Instant::now();
        writer.v1_json(&HelloAck::v2())?;
        return serve_v2(reader, writer.with_mode(Mode::V2), registry, greeted);
    }
    serve_v1(reader, writer, registry, first)
}

fn is_v2_hello(frame: &[u8]) -> bool {
    serde_json::from_slice::<Hello>(frame)
        .is_ok_and(|h| h.kind == "hello" && h.versions.contains(&exec_v2::EXEC_CHANNEL_VERSION))
}

/// Start `req` as a plain (connection-bound) command.
fn start_plain(
    mut req: ExecRequest,
    writer: &Writer,
    registry: &SessionRegistry,
) -> Result<Arc<Proc>, String> {
    let sink = Arc::new(Mutex::new(Sink::direct(writer.clone())));
    let w = writer.clone();
    let id = req.id.take();
    let p = Proc::spawn(req, sink, move || w.started(0))?;
    if let Some(id) = id {
        registry.add_plain(id, &p);
    }
    Ok(p)
}

/// v1: one JSON request, then controls for it; fs requests at any time.
fn serve_v1<R: std::io::Read>(
    reader: R,
    writer: Writer,
    registry: &SessionRegistry,
    first: Vec<u8>,
) -> Result<(), String> {
    let mut active = None;
    let ended = frames_v1(reader, writer, registry, first, &mut active);
    // However it ended, also as nothing could be written any more.
    if let Some(p) = active {
        p.kill();
    }
    ended
}

fn frames_v1<R: std::io::Read>(
    mut reader: R,
    writer: Writer,
    registry: &SessionRegistry,
    first: Vec<u8>,
    active: &mut Option<Arc<Proc>>,
) -> Result<(), String> {
    let mut fs_stream: Option<FsStreamState> = None;
    let mut next = Some(first);

    loop {
        let bytes = match next.take() {
            Some(b) => b,
            None => match read_v1(&mut reader)? {
                Some(b) => b,
                None => return Ok(()),
            },
        };

        if let Ok(ctl) = serde_json::from_slice::<ExecControl>(&bytes) {
            if let Some(p) = active.as_ref() {
                if let Err(e) = apply_control(p, ctl) {
                    writer.error(e)?;
                }
            }
            continue;
        }
        if let Ok(fs) = serde_json::from_slice::<FsRequest>(&bytes) {
            if let Err(e) = handle_fs(fs, &mut fs_stream, &writer) {
                writer.fs(&nanosb_protocol::FsResponse::error(e))?;
            }
            continue;
        }
        let req: ExecRequest = match serde_json::from_slice(&bytes) {
            Ok(r) => r,
            Err(e) => {
                writer.error(e.to_string())?;
                continue;
            }
        };
        if active.as_ref().is_some_and(|p| !p.is_finished()) {
            writer.error("a command is already running")?;
            continue;
        }
        *active = None;
        match start_plain(req, &writer, registry) {
            Ok(p) => *active = Some(p),
            Err(e) => {
                writer.error(e)?;
                writer.exit(127)?;
            }
        }
    }
}

fn apply_control(p: &Proc, ctl: ExecControl) -> Result<(), String> {
    match ctl {
        ExecControl::Stdin { data, data_b64 } => {
            let bytes = data_b64
                .as_deref()
                .and_then(nanosb_protocol::base64_decode)
                .unwrap_or_else(|| data.into_bytes());
            p.write_stdin(&bytes)
        }
        ExecControl::StdinClose => {
            p.close_stdin();
            Ok(())
        }
        ExecControl::Signal { signal } => {
            p.signal(signal);
            Ok(())
        }
        ExecControl::Kill => {
            p.kill();
            Ok(())
        }
        ExecControl::Resize { cols, rows } => {
            p.resize(cols, rows);
            Ok(())
        }
    }
}

#[derive(serde::Deserialize)]
struct ResizeMsg {
    cols: u16,
    rows: u16,
}

#[derive(serde::Deserialize)]
struct SignalMsg {
    signal: i32,
}

#[derive(serde::Deserialize)]
struct IdMsg {
    id: String,
}

/// What a v2 connection is driving.
enum Target {
    None,
    Plain(Arc<Proc>),
    /// A session, and which of its attachments this connection is.
    Session(String, Arc<Proc>, u64),
}

impl Target {
    fn proc(&self) -> Option<&Arc<Proc>> {
        match self {
            Target::None => None,
            Target::Plain(p) | Target::Session(_, p, _) => Some(p),
        }
    }

    /// Write input to it. A session takes it only from the client attached to
    /// it: once a newer one is, this one's is dropped (as in [`Self::drive`]).
    fn write_stdin(&self, bytes: &[u8]) -> Result<(), String> {
        match self {
            Target::None => Ok(()),
            Target::Plain(p) => p.write_stdin(bytes),
            Target::Session(_, p, attachment) => p.write_attached(*attachment, bytes),
        }
    }

    /// Do `act`, which must not wait, to the process this connection drives.
    fn drive(&self, act: impl FnOnce(&Proc)) {
        match self {
            Target::None => {}
            Target::Plain(p) => act(p),
            Target::Session(_, p, attachment) => {
                p.if_attached(*attachment, || act(p));
            }
        }
    }

    /// Leave the current target: a plain command dies with its connection, a
    /// session is only detached.
    fn release(&mut self, registry: &SessionRegistry, writer: &Writer) {
        match std::mem::replace(self, Target::None) {
            Target::Plain(p) => p.kill(),
            Target::Session(id, ..) => registry.detach(&id, writer),
            Target::None => {}
        }
    }
}

fn json<T: serde::de::DeserializeOwned>(payload: &[u8]) -> Result<T, String> {
    serde_json::from_slice(payload).map_err(|e| format!("bad payload: {e}"))
}

/// v2: binary frames; plain commands, fs requests and persistent sessions. `greeted`:
/// just before the handshake was answered.
fn serve_v2<R: std::io::Read>(
    reader: R,
    writer: Writer,
    registry: &SessionRegistry,
    greeted: std::time::Instant,
) -> Result<(), String> {
    let mut target = Target::None;
    let ended = frames_v2(reader, &writer, registry, &mut target, greeted);
    // However it ended, also as nothing could be written any more.
    target.release(registry, &writer);
    ended
}

fn frames_v2<R: std::io::Read>(
    mut reader: R,
    writer: &Writer,
    registry: &SessionRegistry,
    target: &mut Target,
    greeted: std::time::Instant,
) -> Result<(), String> {
    let mut fs_stream: Option<FsStreamState> = None;

    loop {
        let frame = match read_v2(&mut reader) {
            Ok(Some(f)) => f,
            Ok(None) => return Ok(()),
            Err(e) => return Err(e),
        };
        let busy = || target.proc().is_some_and(|p| !p.is_finished());
        let result: Result<(), String> = match frame.kind {
            kind::REQ => {
                if busy() {
                    Err("a command is already running".into())
                } else {
                    match json::<ExecRequest>(&frame.payload) {
                        Ok(req) => {
                            target.release(registry, writer);
                            match start_plain(req, writer, registry) {
                                Ok(p) => {
                                    *target = Target::Plain(p);
                                    Ok(())
                                }
                                Err(e) => writer.error(e).and_then(|_| writer.exit(127)),
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
            }
            kind::STDIN => target.write_stdin(&frame.payload),
            kind::STDIN_CLOSE => {
                target.drive(Proc::close_stdin);
                Ok(())
            }
            kind::KILL => {
                // With an id: another connection's, which can't read a frame now.
                match json::<IdMsg>(&frame.payload) {
                    Ok(m) => registry.kill_plain(&m.id),
                    Err(_) => target.drive(Proc::kill),
                }
                Ok(())
            }
            kind::RESIZE => json::<ResizeMsg>(&frame.payload).map(|m| {
                target.drive(|p| p.resize(m.cols, m.rows));
            }),
            kind::SIGNAL => json::<SignalMsg>(&frame.payload).map(|m| {
                target.drive(|p| p.signal(m.signal));
            }),
            kind::FS_REQ => match json::<FsRequest>(&frame.payload) {
                Ok(fs) => handle_fs(fs, &mut fs_stream, writer)
                    .or_else(|e| writer.fs(&nanosb_protocol::FsResponse::error(e))),
                Err(e) => writer.fs(&nanosb_protocol::FsResponse::error(e)),
            },
            kind::SESSION_OPEN => {
                if busy() {
                    Err("a command is already running".into())
                } else {
                    let parsed = json::<SessionOpen>(&frame.payload).and_then(|o| {
                        serde_json::from_value::<ExecRequest>(o.request)
                            .map(|r| (r, o.policy))
                            .map_err(|e| format!("bad request: {e}"))
                    });
                    match parsed {
                        Ok((req, policy)) => {
                            target.release(registry, writer);
                            let w = writer.clone();
                            match registry.open(req, policy, writer.clone(), move || w.started(0)) {
                                Ok((id, p)) => {
                                    let info = registry.info(&id);
                                    *target = Target::Session(id, p, FIRST_ATTACHMENT);
                                    match info {
                                        Some(i) => writer.v2_json(kind::SESSION_INFO, &i),
                                        None => Ok(()),
                                    }
                                }
                                Err(e) => writer.error(e).and_then(|_| writer.exit(127)),
                            }
                        }
                        Err(e) => Err(e),
                    }
                }
            }
            kind::SESSION_ATTACH => match json::<SessionAttach>(&frame.payload) {
                Ok(a) => {
                    target.release(registry, writer);
                    let w = writer.clone();
                    registry
                        .attach(&a.id, a.since, writer.clone(), move |info| {
                            w.v2_json(kind::SESSION_INFO, info)
                        })
                        .map(|(p, attachment)| *target = Target::Session(a.id, p, attachment))
                }
                Err(e) => Err(e),
            },
            kind::SESSION_DETACH => {
                if let Target::Session(id, ..) = &*target {
                    registry.detach(id, writer);
                    *target = Target::None;
                }
                Ok(())
            }
            kind::FLUSH => match json::<Flush>(&frame.payload) {
                Ok(f) => writer.v2_json(kind::FLUSHED, &crate::flush::run(f.hold)),
                Err(e) => Err(e),
            },
            kind::QUIESCE => match json::<Quiesce>(&frame.payload) {
                Ok(q) => writer.v2_json(kind::QUIESCED, &crate::quiet::run(&q)),
                Err(e) => Err(e),
            },
            kind::CLOCK => match json::<Clock>(&frame.payload) {
                Ok(c) => writer.v2_json(kind::CLOCK_CHECKED, &crate::clock::run(&c, greeted)),
                Err(e) => Err(e),
            },
            kind::SESSION_LIST => writer.v2_json(
                kind::SESSION_LIST_RESP,
                &serde_json::json!({ "sessions": registry.list() }),
            ),
            kind::SESSION_CLOSE => json::<IdMsg>(&frame.payload)
                .and_then(|m| registry.close(&m.id))
                .and_then(|info| writer.v2_json(kind::SESSION_INFO, &info)),
            other => Err(format!("unknown frame kind {other:#04x}")),
        };
        if let Err(e) = result {
            // A write failure means the connection is gone; anything else is
            // reported to the host and the connection keeps serving.
            if e.starts_with("write:") {
                return Err(e);
            }
            writer.error(e)?;
        }
    }
}
