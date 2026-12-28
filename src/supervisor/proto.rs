//! Serves the `nanosb-protocol` verb set on a supervisor control connection.
//!
//! A connection is served in "new" mode only when its opening frame is a
//! `hello`; a connection that opens with a legacy `ControlRequest` keeps the
//! original framing. This keeps the CLI/TUI wire-compatible while letting SDK
//! clients speak the versioned protocol.

use std::io::{BufReader, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanosb_platform::local::LocalStream;
use nanosb_platform::process;
use nanosb_protocol::{
    base64_encode, Capability, DockerStatus, ExecResult, FsWriteStreamSpec, GuestEvent,
    HelloRequest, HelloResponse, LogLine, LogSource, Metrics, ModifySpec, Request, Response,
    SandboxInfo, SecretRef, SecretSetSpec, StreamEvent, PROTOCOL_VERSION,
};
use runtime::exec::{ExecClient, ExecEvent, ExecHandle, ExecOptions};

use crate::supervisor::secrets::SecretStore;
use crate::supervisor::volumes::{self, VolumeRegistry};
use crate::supervisor::{now_ms, read_current_state, ScrollbackRing, Subscribers};

pub(crate) fn map_state(s: crate::supervisor::SandboxState) -> nanosb_protocol::SandboxState {
    use crate::supervisor::SandboxState as S;
    use nanosb_protocol::SandboxState as P;
    match s {
        S::Starting => P::Starting,
        S::Running => P::Running,
        S::Stopped => P::Stopped,
        S::Error => P::Error,
    }
}

/// Per-connection context borrowed from the supervisor.
pub struct Ctx<'a> {
    pub sandbox_dir: &'a std::path::Path,
    pub sandbox_name: &'a str,
    pub started_at: &'a str,
    pub config_hash: &'a str,
    pub scrollback: &'a Arc<Mutex<ScrollbackRing>>,
    pub subscribers: &'a Subscribers,
    pub stdin_writer: Arc<Mutex<std::io::PipeWriter>>,
    pub stop_requested: &'a AtomicBool,
    pub force_stop: &'a AtomicBool,
    pub running: &'a AtomicBool,
    pub next_subscriber_id: &'a Arc<AtomicU64>,
    pub secrets: &'a SecretStore,
    pub volumes: &'a VolumeRegistry,
    pub exec_session: &'a Mutex<Option<ExecHandle>>,
    /// The sandbox's end, for a `wait` and a followed log.
    pub end: &'a super::End,
    /// What this connection is still owed when the supervisor ends.
    pub owed: &'a super::owed::Owed,
    /// Set by a restart handler; the lifecycle loop re-boots the VM.
    pub restart_requested: &'a AtomicBool,
    /// One-shot reply slot owned by the restart handler that set the flag.
    pub restart_reply: &'a Mutex<Option<std::sync::mpsc::Sender<std::result::Result<(), String>>>>,
}

const HELPER_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Whether this sandbox was started with the resident exec agent wired up.
///
/// Exec is advertised only when the exec channel is configured (the guest agent
/// is resident), so a client can fail loudly instead of hitting a reset.
fn exec_configured(ctx: &Ctx) -> bool {
    std::fs::read_to_string(ctx.sandbox_dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| {
            v.get("vsock_socket")
                .and_then(|s| s.as_str())
                .map(String::from)
        })
        .is_some_and(|s| !s.is_empty())
}

/// Docker capabilities shared by the per-sandbox supervisor and the helper:
/// `docker` always, plus `docker_bridge` when the guest kernel carries the
/// netfilter overlay.
pub fn docker_capabilities(netfilter: bool) -> Vec<Capability> {
    let mut caps = vec![Capability::Docker];
    if netfilter {
        caps.push(Capability::DockerBridge);
    }
    caps
}

fn capabilities(ctx: &Ctx) -> Vec<Capability> {
    let mut caps = vec![
        Capability::Lifecycle,
        Capability::Fs,
        Capability::Logs,
        Capability::Metrics,
        Capability::Networking,
        Capability::Handles,
        Capability::Ephemeral,
        Capability::Secrets,
        Capability::Volumes,
        Capability::Pause,
        Capability::Restart,
        Capability::Wait,
    ];
    caps.extend(docker_capabilities(
        runtime::firmware::docker_netfilter_supported(),
    ));
    caps.push(Capability::ActivityHost);
    if runtime::firmware::kernel_sensor_supported() {
        caps.push(Capability::KernelSensor);
    }
    if exec_configured(ctx) {
        caps.push(Capability::Exec);
        caps.push(Capability::ExecPty);
    }
    caps
}

/// Serve a "new mode" connection: `hello` already parsed from the first frame.
pub fn serve(
    mut stream: LocalStream,
    mut reader: BufReader<LocalStream>,
    ctx: &Ctx,
    hello: HelloRequest,
) {
    let Some(protocol) = hello.negotiate() else {
        let err = Response::Error(nanosb_protocol::ProtocolError::new(
            nanosb_protocol::ErrorCode::IncompatibleVersion,
            format!(
                "helper speaks {}..{} but client range is {}..{}",
                PROTOCOL_VERSION,
                nanosb_protocol::PROTOCOL_VERSION_MAX,
                hello.protocol_min,
                hello.protocol_max
            ),
        ));
        let _ = send(&mut stream, &err);
        return;
    };
    let hello_ok = Response::HelloOk(HelloResponse {
        protocol: protocol.to_string(),
        helper_version: HELPER_VERSION.to_string(),
        capabilities: nanosb_protocol::capabilities_for(protocol, capabilities(ctx)),
    });
    if send(&mut stream, &hello_ok).is_err() {
        return;
    }
    ctx.owed.greeted();

    let mut scratch = String::new();
    // Read while a command ran, and none of its input: the next request.
    let mut next = None;
    let mut after_stream = false;
    loop {
        scratch.clear();
        let read = match next.take() {
            Some(req) => Ok(Some(req)),
            None => super::transport::read_request_line(
                &mut reader,
                &mut scratch,
                super::transport::MAX_REQUEST_LINE,
            )
            .map(|n| (n > 0).then(|| std::mem::take(&mut scratch))),
        };
        match read {
            Ok(None) => break,
            Ok(Some(line)) => {
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let req: Request = match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(e) => {
                        let _ = send(
                            &mut stream,
                            &Response::Error(nanosb_protocol::ProtocolError::bad_request(format!(
                                "invalid request: {e}"
                            ))),
                        );
                        continue;
                    }
                };
                // Input that was under way when its command ended: the client
                // reads no answer to it any more.
                if after_stream && is_exec_input(&req) {
                    continue;
                }
                after_stream = matches!(req, Request::ExecStream(_));
                // The supervisor stays until this is answered. Not for a stream
                // that ends when its client says so: a console is told the exit,
                // an upload has its client to wait for.
                match req {
                    Request::Attach { .. }
                    | Request::AttachDefault { .. }
                    | Request::FsWriteStream(_) => ctx.owed.nothing(),
                    _ => ctx.owed.asked(),
                }
                let done = handle(&mut stream, &mut reader, ctx, req, &mut next);
                ctx.owed.nothing();
                if done.is_err() {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                if after_stream && was_input(&scratch) {
                    continue;
                }
                if send(&mut stream, &too_long(&e)).is_err() {
                    break;
                }
            }
            Err(_) => break,
        }
    }
}

/// The answer to a line that can't be taken (`e`): it is too long, or no text.
pub fn too_long(e: &std::io::Error) -> Response {
    Response::Error(nanosb_protocol::ProtocolError::bad_request(format!(
        "{e}; send a large file with `fs_write_stream` and the input of a running \
         command in smaller frames"
    )))
}

/// Whether a line that can't be taken was input of a stream, by its `ends`
/// ([`super::transport::read_request_line`]): clients write a frame's type first, or
/// last, as the data comes before it by the alphabet.
pub fn was_input(ends: &str) -> bool {
    let ends: String = ends.split_whitespace().collect();
    [r#""type":"exec_input""#, r#""type":"attach_input""#]
        .iter()
        .any(|kind| ends.starts_with(&format!("{{{kind}")) || ends.ends_with(&format!("{kind}}}")))
}

/// A body frame of an `exec_stream`.
fn is_exec_input(req: &Request) -> bool {
    matches!(req, Request::ExecInput { .. } | Request::ExecResize { .. })
}

fn send(stream: &mut LocalStream, resp: &Response) -> std::io::Result<()> {
    let mut buf = serde_json::to_string(resp).unwrap_or_default().into_bytes();
    buf.push(b'\n');
    stream.write_all(&buf)?;
    stream.flush()
}

fn send_error(stream: &mut LocalStream, code: nanosb_protocol::ErrorCode, msg: impl Into<String>) {
    let _ = send(
        stream,
        &Response::Error(nanosb_protocol::ProtocolError::new(code, msg)),
    );
}

fn unsupported(stream: &mut LocalStream, msg: impl Into<String>) -> std::io::Result<()> {
    send_error(stream, nanosb_protocol::ErrorCode::Unsupported, msg);
    Ok(())
}

/// Socket read/write timeout for the guest read behind `status`, so a wedged
/// exec agent can never hang the response.
const DOCKER_STATUS_TIMEOUT: Duration = Duration::from_secs(3);

/// Docker daemon status for the `status` response and `nanosb describe`.
///
/// `None` unless the VM is `Running` and not paused (SIGSTOPped): a stopped or
/// exited sandbox has no guest daemon, and a paused VM cannot answer, so the
/// guest read would only stall for [`DOCKER_STATUS_TIMEOUT`]. This matches the
/// helper, which reports `docker: None` once the VM is not running.
pub fn docker_status_for(
    sandbox_dir: &std::path::Path,
    state: &crate::supervisor::SupervisorState,
) -> Option<DockerStatus> {
    if state.state != crate::supervisor::SandboxState::Running
        || state.pid.is_some_and(process_is_stopped)
    {
        return None;
    }
    docker_status_in(sandbox_dir)
}

#[cfg(test)]
fn docker_status(ctx: &Ctx) -> Option<DockerStatus> {
    docker_status_in(ctx.sandbox_dir)
}

/// Read the guest Docker status file for a sandbox directory.
///
/// `None` unless `config.json` enables Docker. When enabled but the guest
/// cannot be read (exec unavailable, file not written yet, call timed out) the
/// daemon is reported as `Starting`; an unparseable status file is `Failed`.
/// Callers gate on the VM state via [`docker_status_for`].
fn docker_status_in(sandbox_dir: &std::path::Path) -> Option<DockerStatus> {
    let enabled = std::fs::read_to_string(sandbox_dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v["docker"]["enabled"].as_bool())
        .unwrap_or(false);
    if !enabled {
        return None;
    }
    let client =
        ExecClient::new(sandbox_dir.join("exec.sock")).with_io_timeout(DOCKER_STATUS_TIMEOUT);
    match super::guest_text::read_file(&client, runtime::config::DOCKER_STATUS_PATH) {
        Some(raw) => {
            let mut status = serde_json::from_slice(&raw).unwrap_or_else(|_| DockerStatus {
                state: nanosb_protocol::DockerState::Failed,
                error: Some("unreadable docker status".into()),
                restarts: 0,
                updated_ms: now_ms(),
            });
            status.error = status.error.map(|e| super::guest_text::clean(&e));
            Some(status)
        }
        _ => Some(DockerStatus {
            state: nanosb_protocol::DockerState::Starting,
            error: None,
            restarts: 0,
            updated_ms: now_ms(),
        }),
    }
}

/// True when `pid` is stopped (a `pause`d VM: SIGSTOP on Unix,
/// every thread suspended on Windows). If the state cannot be read, the VM counts
/// as not stopped and the guest read relies on [`DOCKER_STATUS_TIMEOUT`].
pub fn process_is_stopped(pid: i32) -> bool {
    nanosb_platform::process::is_suspended(pid).unwrap_or(false)
}

fn exec_client(ctx: &Ctx) -> ExecClient {
    let dir = ctx.sandbox_dir.to_path_buf();
    // (Suspended by a pause, or for a snapshot's copy.)
    let still = move || read_current_state(&dir).pid.is_some_and(process_is_stopped);
    ExecClient::new(ctx.sandbox_dir.join("exec.sock")).with_standstill(still)
}

/// Answer `req`. `next`: a line that was read meanwhile and is the next request.
fn handle(
    stream: &mut LocalStream,
    reader: &mut BufReader<LocalStream>,
    ctx: &Ctx,
    req: Request,
    next: &mut Option<String>,
) -> std::io::Result<()> {
    use nanosb_protocol::ErrorCode;
    match req {
        Request::Hello(hello) => {
            // A repeated hello renegotiates; out of range, keep the baseline
            // (no 1.1.0-only capability values).
            let protocol = hello.negotiate().unwrap_or(PROTOCOL_VERSION);
            let resp = Response::HelloOk(HelloResponse {
                protocol: protocol.to_string(),
                helper_version: HELPER_VERSION.to_string(),
                capabilities: nanosb_protocol::capabilities_for(protocol, capabilities(ctx)),
            });
            send(stream, &resp)
        }
        Request::Ping => send(
            stream,
            &Response::Pong {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Request::Status { .. } => {
            let state = ctx.end.state(ctx.sandbox_dir);
            let docker = docker_status_for(ctx.sandbox_dir, &state);
            send(
                stream,
                &Response::Status {
                    state: map_state(state.state),
                    pid: state.pid,
                    exit_code: state.exit_code,
                    started_at: Some(state.started_at),
                    config_hash: Some(state.config_hash),
                    docker,
                },
            )
        }
        Request::Get { .. } => {
            let info = sandbox_info(ctx);
            send(stream, &Response::Sandbox(info))
        }
        Request::List { .. } => send(
            stream,
            &Response::List(nanosb_protocol::SandboxList {
                sandboxes: vec![sandbox_info(ctx)],
                next_cursor: None,
            }),
        ),
        Request::Stop { force, .. } => ack_stop(stream, ctx, force),
        Request::Kill { signal, .. } => handle_kill(stream, ctx, signal),
        Request::Wait { timeout_secs, .. } => {
            send(stream, &ctx.end.wait(ctx.sandbox_dir, timeout_secs))
        }
        Request::Remove { force, .. } => ack_stop(stream, ctx, force),
        Request::Drain { .. } => ack_stop(stream, ctx, false),
        Request::Touch { .. } => send(
            stream,
            &Response::Ok {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Request::Restart { .. } => handle_restart(stream, ctx),
        Request::Pause { .. } => pause_vm(stream, ctx),
        Request::Resume { .. } => resume_vm(stream, ctx),
        Request::Exec(spec) => {
            let identity = exec_identity(spec.user.as_deref(), spec.workload_user);
            let (command, args) =
                as_user(spec.user.as_deref(), spec.command, spec.args, spec.shell);
            exec_buffered(
                stream,
                ctx,
                command,
                args,
                spec.cwd,
                spec.env,
                spec.shell,
                spec.timeout_secs,
                spec.rlimits,
                identity,
                spec.stdin,
            )
        }
        Request::Shell(spec) => exec_buffered(
            stream,
            ctx,
            spec.script,
            Vec::new(),
            spec.cwd,
            spec.env,
            true,
            spec.timeout_secs,
            Vec::new(),
            ExecIdentity::Sandbox,
            None,
        ),
        Request::ExecDefault(spec) => exec_default(stream, ctx, *spec),
        Request::ExecStream(spec) => {
            let opts = ExecOptions {
                workdir: spec.cwd.clone(),
                env: spec.env.clone(),
                shell: spec.shell,
                timeout_secs: spec.timeout_secs,
                rlimits: spec
                    .rlimits
                    .iter()
                    .map(|r| {
                        format!(
                            "{}={}:{}",
                            r.resource.to_uppercase(),
                            r.soft.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            r.hard.map(|v| v.to_string()).unwrap_or_else(|| "-".into())
                        )
                    })
                    .collect(),
                tty: spec.tty,
                cols: spec.cols,
                rows: spec.rows,
                workload_user: spec.workload_user,
                agent_identity: false,
            };
            let args: Vec<String> = spec.args.clone();
            let argrefs: Vec<&str> = args.iter().map(String::as_str).collect();
            *next = stream_exec_stream(stream, reader, ctx, &spec.command, &argrefs, opts)?;
            Ok(())
        }
        Request::Attach { .. } | Request::AttachDefault { .. } => {
            stream_attach(stream, reader, ctx)
        }
        Request::Logs(spec) => handle_logs(stream, ctx, spec),
        Request::Activity(spec) => send(stream, &activity_page(ctx.sandbox_dir, &spec)),
        Request::ActivityStream(spec) => stream_activity(stream, ctx, spec),
        Request::Metrics { .. } => send(stream, &Response::Metrics(sample_metrics(ctx))),
        Request::FsRead(p) if !p.path.starts_with('/') => {
            send_error(
                stream,
                ErrorCode::BadRequest,
                format!("guest path must be absolute: {:?}", p.path),
            );
            Ok(())
        }
        Request::FsRead(p) => {
            let c = exec_client(ctx);
            match c.fs_read(&p.path, p.offset, p.length) {
                Ok(bytes) => send(
                    stream,
                    &Response::FsData {
                        data_base64: base64_encode(&bytes),
                        eof: true,
                    },
                ),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsReadToString(p) => {
            let c = exec_client(ctx);
            match c.fs_read_to_string(&p.path) {
                Ok(content) => send(stream, &Response::FsContent { content }),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsWrite(w) => {
            let data = match nanosb_protocol::base64_decode(&w.data_base64) {
                Some(d) => d,
                None => {
                    send_error(stream, ErrorCode::BadRequest, "invalid base64 payload");
                    return Ok(());
                }
            };
            let c = exec_client(ctx);
            match c.fs_write(&w.path, &data, w.append, w.mode) {
                Ok(()) => ack_ok(stream),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsWriteStream(spec) => fs_write_stream(stream, reader, ctx, spec),
        Request::FsData { .. } => {
            send_error(
                stream,
                ErrorCode::InvalidState,
                "fs_data frame without an open fs_write_stream",
            );
            Ok(())
        }
        Request::FsList(p) => {
            let c = exec_client(ctx);
            match c.fs_list(&p.path) {
                Ok(entries) => send(stream, &Response::FsEntries { entries }),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsStat(p) => {
            let c = exec_client(ctx);
            match c.fs_stat(&p.path) {
                Ok(stat) => send(stream, &Response::FsStat(stat)),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsExists(p) => {
            let c = exec_client(ctx);
            match c.fs_exists(&p.path) {
                Ok(exists) => send(stream, &Response::FsExists { exists }),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsMkdir(p) => {
            let c = exec_client(ctx).files_as_workload_user(p.workload_user);
            match c.fs_mkdir(&p.path, p.recursive, p.mode) {
                Ok(()) => ack_ok(stream),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsRemove(p) => {
            let c = exec_client(ctx);
            match c.fs_remove(&p.path) {
                Ok(()) => ack_ok(stream),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsRemoveDir(p) => {
            let c = exec_client(ctx);
            match c.fs_remove_dir(&p.path, p.recursive) {
                Ok(()) => ack_ok(stream),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsCopy(p) => {
            let c = exec_client(ctx);
            match c.fs_copy(&p.from, &p.to) {
                Ok(()) => ack_ok(stream),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsRename(p) => {
            let c = exec_client(ctx);
            match c.fs_rename(&p.from, &p.to) {
                Ok(()) => ack_ok(stream),
                Err(e) => Err(send_agent_error(stream, e)),
            }
        }
        Request::FsCopyFromHost(p) => fs_copy_from_host(stream, ctx, &p.host_path, &p.guest_path),
        Request::FsCopyToHost(p) => fs_copy_to_host(stream, ctx, &p.guest_path, &p.host_path),
        Request::Create(_) => unsupported(stream, "verb is served by the helper daemon"),
        Request::Start { .. } => handle_start(stream, ctx),
        Request::Modify { spec, .. } => handle_modify(stream, ctx, spec),
        req @ (Request::VolumeCreate(_)
        | Request::VolumeList { .. }
        | Request::VolumeGet(_)
        | Request::VolumeRemove(_)) => send(stream, &volumes::respond(ctx.volumes, &req)),
        #[cfg(windows)]
        Request::MountAdd(spec) => match mount_add(ctx, &spec.mount) {
            Ok(()) => ack_ok(stream),
            Err((code, msg)) => {
                send_error(stream, code, msg);
                Ok(())
            }
        },
        #[cfg(not(windows))]
        Request::MountAdd(_) => unsupported(
            stream,
            "live mounts are not supported by this engine; declare mounts at create time",
        ),
        Request::SecretSet(spec) => handle_secret_set(stream, ctx, spec),
        Request::SecretList { .. } => {
            let secrets = ctx.secrets.list();
            send(stream, &Response::Secrets { secrets })
        }
        Request::SecretRemove(spec) => handle_secret_remove(stream, ctx, spec),
        Request::SnapshotCreate(_)
        | Request::SnapshotRestore(_)
        | Request::SnapshotFork(_)
        | Request::SnapshotRemove { .. } => {
            unsupported(stream, "snapshots are not available in this build")
        }
        Request::SnapshotList => send(
            stream,
            &Response::Snapshots {
                snapshots: Vec::new(),
            },
        ),
        Request::ImageList
        | Request::ImagePull(_)
        | Request::ImageRemove(_)
        | Request::ImagePrune => unsupported(
            stream,
            "image verbs are served by the nanosb-runtime helper, not a sandbox supervisor",
        ),
        Request::MetricsStream { interval_ms, .. } => stream_metrics(stream, ctx, interval_ms),
        Request::AttachInput { data } => attach_input(stream, ctx, data),
        Request::AttachResize { cols, rows } => attach_resize(stream, ctx, cols, rows),
        Request::ConsoleInput { data } => console_input(stream, ctx, data),
        Request::ConsoleInputClose => console_input_close(stream, ctx),
        Request::ExecInput { .. } => {
            send_error(
                stream,
                ErrorCode::InvalidState,
                "exec_input frame without an open tty exec_stream",
            );
            Ok(())
        }
        Request::ExecResize { .. } => {
            send_error(
                stream,
                ErrorCode::InvalidState,
                "exec_resize frame without an open tty exec_stream",
            );
            Ok(())
        }
    }
}

/// Windows `mount_add`: the VM driver shares `<sandbox dir>\hot` at
/// `/.nanosb/hot` from boot. A live bind mount links the host path into it
/// with a directory junction (no privilege needed; virtio-fs follows it) and
/// bind-mounts the link at the target in the guest over the exec channel.
/// What is mounted is given to the workload user there, the share itself is not.
/// A tmpfs mount is made in the guest directly. Disk images cannot be added
/// live (no block-device hotplug).
#[cfg(windows)]
fn mount_add(
    ctx: &Ctx,
    m: &nanosb_protocol::MountSpec,
) -> std::result::Result<(), (nanosb_protocol::ErrorCode, String)> {
    use nanosb_protocol::ErrorCode as C;
    let bad = |msg: String| (C::BadRequest, msg);
    let target = m.guest_path.as_str();
    if !target.starts_with('/') {
        return Err(bad(format!(
            "mount target must be an absolute guest path: {target:?}"
        )));
    }
    if m.disk_image.is_some() {
        return Err((
            C::Unsupported,
            "disk images cannot be attached to a running sandbox; declare them at create time"
                .into(),
        ));
    }
    let client = exec_client(ctx).with_io_timeout(Duration::from_secs(30));
    // Mounting takes root, whoever the sandbox's workload runs as.
    let as_root = || ExecOptions::new().agent_identity(true);
    let run = |cmd: &str, args: &[&str]| -> std::result::Result<(), (C, String)> {
        match client.exec_with(cmd, args, as_root()) {
            Ok(r) if r.exit_code == 0 => Ok(()),
            Ok(r) => Err((
                C::Internal,
                format!("{cmd} {}: {}", args.join(" "), r.stderr.trim()),
            )),
            Err(e) => Err((C::InvalidState, format!("exec channel: {e}"))),
        }
    };
    let tmpfs = m.tmpfs || matches!(m.mount_type, nanosb_protocol::MountType::Tmpfs);
    if tmpfs {
        run("mkdir", &["-p", target])?;
        let opts = if m.readonly { "ro" } else { "rw" };
        return run("mount", &["-t", "tmpfs", "-o", opts, "tmpfs", target]);
    }
    let host = std::fs::canonicalize(&m.host_path)
        .map_err(|e| bad(format!("mount source {}: {e}", m.host_path)))?;
    let (dir, file) = if host.is_file() {
        let name = host
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .ok_or_else(|| bad(format!("mount source {}", host.display())))?;
        (
            host.parent()
                .map(std::path::Path::to_path_buf)
                .unwrap_or_default(),
            Some(name),
        )
    } else {
        (host.clone(), None)
    };
    if m.readonly {
        // The link sits in a share that root in the guest can write to.
        return Err((
            C::Unsupported,
            "a running sandbox cannot get a read-only mount on Windows: root in the sandbox \
             could still write to it. Add the mount when you create the sandbox"
                .into(),
        ));
    }
    // `mklink` wants a plain drive path, not the `\\?\` form.
    let dir_s = dir.to_string_lossy().to_string();
    let dir_s = dir_s.strip_prefix(r"\\?\").unwrap_or(&dir_s).to_string();
    let hot = ctx.sandbox_dir.join("hot");
    std::fs::create_dir_all(&hot).map_err(|e| (C::Io, format!("{}: {e}", hot.display())))?;
    let n = std::fs::read_dir(&hot).map(|d| d.count()).unwrap_or(0);
    let link_name = format!("m{n}");
    let st = std::process::Command::new("cmd")
        .args(["/c", "mklink", "/J"])
        .arg(hot.join(&link_name))
        .arg(&dir_s)
        .stdout(std::process::Stdio::null())
        .status()
        .map_err(|e| (C::Io, format!("mklink: {e}")))?;
    if !st.success() {
        return Err((C::Io, format!("mklink /J {link_name} -> {dir_s} failed")));
    }
    let source = match &file {
        Some(name) => format!("/.nanosb/hot/{link_name}/{name}"),
        None => format!("/.nanosb/hot/{link_name}"),
    };
    match &file {
        Some(_) => {
            let parent = target.rsplit_once('/').map(|(p, _)| p).unwrap_or("/");
            run(
                "mkdir",
                &["-p", if parent.is_empty() { "/" } else { parent }],
            )?;
            run("touch", &[target])?;
        }
        None => run("mkdir", &["-p", target])?,
    }
    run("mount", &["-o", "bind", &source, target])?;
    give_live_mount(ctx, target, &source, (m.uid, m.gid));
    Ok(())
}

/// Give what was mounted to the spec's owner, else to the workload user: the hot
/// share is root's, and so is all in it without an owner of its own. A failure
/// is a notice, as at boot. A folder with many files takes a while, so this goes
/// on in the background once [`GIVE_WAIT`] is over.
#[cfg(windows)]
fn give_live_mount(ctx: &Ctx, target: &str, source: &str, owner: (Option<u32>, Option<u32>)) {
    let dir = ctx.sandbox_dir.to_path_buf();
    let boot = super::current_boot();
    let what = format!("the owner of the live mount {target} is not changed");
    // An agent kept from an earlier version takes the verb for a start.
    let agent = std::fs::read(nanosb_host::deploy::agent_bin_dir(&dir).join("exec-agent"))
        .or_else(|_| std::fs::read(dir.join("agent").join("exec-agent")))
        .unwrap_or_default();
    if !knows_give(&agent) {
        super::add_notice(
            &dir,
            boot,
            &format!("{what}: this sandbox's guest agent is older"),
        );
        return;
    }
    let id = |id: Option<u32>| id.map_or("-".to_string(), |id| id.to_string());
    let args = [
        "give".to_string(),
        source.to_string(),
        id(owner.0),
        id(owner.1),
    ];
    let client = exec_client(ctx).with_io_timeout(Duration::from_secs(3600));
    let (done, wait) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let root = ExecOptions::new().agent_identity(true);
        let failed = match client.exec_with(GUEST_AGENT, &args, root) {
            Ok(r) if r.exit_code == 0 => None,
            Ok(r) => Some(r.stderr.trim().to_string()),
            Err(e) => Some(e.to_string()),
        };
        if let Some(why) = failed {
            super::add_notice(&dir, boot, &format!("{what}: {why}"));
        }
        let _ = done.send(());
    });
    let _ = wait.recv_timeout(GIVE_WAIT);
}

/// How long `mount_add` waits for the owner before it answers.
#[cfg(windows)]
const GIVE_WAIT: Duration = Duration::from_secs(10);

/// Whether the guest agent in `file` knows the verb `give`.
#[cfg_attr(not(windows), allow(dead_code))]
fn knows_give(file: &[u8]) -> bool {
    let mark = runtime::config::AGENT_KNOWS_GIVE.as_bytes();
    file.windows(mark.len()).any(|w| w == mark)
}

/// The agent's copy in the guest's tmpfs.
#[cfg(windows)]
const GUEST_AGENT: &str = "/.nanosb/exec-agent";

fn ack_ok(stream: &mut LocalStream) -> std::io::Result<()> {
    send(
        stream,
        &Response::Ok {
            version: HELPER_VERSION.to_string(),
        },
    )
}

fn ack_stop(stream: &mut LocalStream, ctx: &Ctx, force: bool) -> std::io::Result<()> {
    if force {
        super::KILLS.fetch_add(1, Ordering::SeqCst);
        ctx.force_stop.store(true, Ordering::SeqCst);
    }
    ctx.stop_requested.store(true, Ordering::SeqCst);
    super::record_ending(ctx.sandbox_dir, true);
    ack_ok(stream)
}

/// POSIX signal numbers as carried by the protocol's `kill` verb (fixed by the
/// wire format, so they are the same on every host OS).
const SIGTERM: i32 = 15;
const SIGKILL: i32 = 9;

/// `kill` with an optional signal. `None`/`SIGKILL` force-stop; `SIGTERM`
/// requests a graceful stop; any other signal is `unsupported` (never silently
/// ignored).
fn handle_kill(stream: &mut LocalStream, ctx: &Ctx, signal: Option<i32>) -> std::io::Result<()> {
    match signal {
        None | Some(SIGKILL) => ack_stop(stream, ctx, true),
        Some(SIGTERM) => ack_stop(stream, ctx, false),
        Some(other) => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::Unsupported,
                format!("kill signal {other} is not supported; use SIGTERM (15) or SIGKILL (9)"),
            );
            Ok(())
        }
    }
}

/// Pausing a paused VM changes nothing.
fn pause_vm(stream: &mut LocalStream, ctx: &Ctx) -> std::io::Result<()> {
    // Not while a snapshot has the VM suspended: it resumes it afterwards.
    let Some(_hold) = snapshot_hold(stream, ctx) else {
        return Ok(());
    };
    control_vm(stream, ctx, |pid| {
        if process_is_stopped(pid) {
            return Ok(());
        }
        process::suspend(pid)
    })
}

fn resume_vm(stream: &mut LocalStream, ctx: &Ctx) -> std::io::Result<()> {
    // The guest would write to the disks while they are copied.
    let Some(_hold) = snapshot_hold(stream, ctx) else {
        return Ok(());
    };
    control_vm(stream, ctx, process::resume)
}

/// The sandbox's snapshot hold; while a snapshot has it, `None` and the
/// client is told.
fn snapshot_hold(stream: &mut LocalStream, ctx: &Ctx) -> Option<super::snapshots::Hold> {
    match super::snapshots::hold(ctx.sandbox_dir) {
        Ok(hold) => Some(hold),
        Err(e) => {
            let e = e.to_protocol();
            send_error(stream, e.code, e.message);
            None
        }
    }
}

/// Apply `op` to the VM pid from the persisted state, and say so if it failed.
fn control_vm(
    stream: &mut LocalStream,
    ctx: &Ctx,
    op: fn(i32) -> std::io::Result<()>,
) -> std::io::Result<()> {
    let state = read_current_state(ctx.sandbox_dir);
    match state.pid {
        Some(pid) if process::is_alive(pid) => match op(pid) {
            Ok(()) => ack_ok(stream),
            Err(e) => {
                let why = format!("the VM could not be paused or resumed: {e}");
                send_error(stream, nanosb_protocol::ErrorCode::Io, why);
                Ok(())
            }
        },
        _ => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::InvalidState,
                "sandbox has no running VM",
            );
            Ok(())
        }
    }
}

fn handle_start(stream: &mut LocalStream, ctx: &Ctx) -> std::io::Result<()> {
    let state = read_current_state(ctx.sandbox_dir);
    match state.state {
        crate::supervisor::SandboxState::Running | crate::supervisor::SandboxState::Starting => {
            ack_ok(stream)
        }
        _ => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::InvalidState,
                format!(
                    "sandbox '{}' is not running; start it through the helper (nanosb-runtime)",
                    ctx.sandbox_name
                ),
            );
            Ok(())
        }
    }
}

fn handle_restart(stream: &mut LocalStream, ctx: &Ctx) -> std::io::Result<()> {
    let state = read_current_state(ctx.sandbox_dir);
    if matches!(
        state.state,
        crate::supervisor::SandboxState::Stopped | crate::supervisor::SandboxState::Error
    ) {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            format!(
                "sandbox '{}' is not running; start it through the helper (nanosb-runtime)",
                ctx.sandbox_name
            ),
        );
        return Ok(());
    }

    // Before anything of it is stopped: the boot refuses too, but then it is down.
    let config = std::fs::read(ctx.sandbox_dir.join("config.json")).unwrap_or_default();
    if let Ok(config) = serde_json::from_slice(&config) {
        if let Err(why) = nanosb_host::deploy::refuse_disk_loss(ctx.sandbox_dir, &config) {
            send_error(stream, nanosb_protocol::ErrorCode::InvalidState, why);
            return Ok(());
        }
    }

    let (tx, rx) = std::sync::mpsc::channel();
    {
        let mut slot = ctx.restart_reply.lock().unwrap();
        if slot.is_some() {
            drop(slot);
            send_error(
                stream,
                nanosb_protocol::ErrorCode::InvalidState,
                "restart already in progress",
            );
            return Ok(());
        }
        *slot = Some(tx);
    }

    // Starting is written before the flag so an in-flight `wait` never observes
    // a terminal state during the re-boot.
    super::next_boot(
        ctx.sandbox_dir,
        &crate::supervisor::SupervisorState {
            sandbox_name: ctx.sandbox_name.to_string(),
            state: crate::supervisor::SandboxState::Starting,
            pid: None,
            exit_code: None,
            started_at: chrono::Utc::now().to_rfc3339(),
            config_hash: ctx.config_hash.to_string(),
            exited_at_ms: None,
            supervisor_pid: Some(std::process::id() as i32),
            supervisor_created: crate::supervisor::own_creation_stamp(),
            boot: None,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        },
    );
    ctx.restart_requested.store(true, Ordering::SeqCst);

    match rx.recv_timeout(std::time::Duration::from_secs(900)) {
        Ok(Ok(())) => ack_ok(stream),
        Ok(Err(msg)) => {
            send_error(stream, nanosb_protocol::ErrorCode::Internal, msg);
            Ok(())
        }
        Err(_) => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::Timeout,
                "restart timed out",
            );
            Ok(())
        }
    }
}

fn handle_modify(stream: &mut LocalStream, ctx: &Ctx, spec: ModifySpec) -> std::io::Result<()> {
    match apply_modify(ctx.sandbox_dir, &spec) {
        Ok(()) => ack_ok(stream),
        Err(e) => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::Internal,
                format!("modify failed: {e}"),
            );
            Ok(())
        }
    }
}

fn apply_modify(sandbox_dir: &std::path::Path, spec: &ModifySpec) -> std::io::Result<()> {
    let path = sandbox_dir.join("config.json");
    let mut cfg: serde_json::Value = std::fs::read_to_string(&path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_else(|| serde_json::json!({}));
    if let Some(v) = spec.idle_timeout_secs {
        cfg["idle_timeout_secs"] = serde_json::json!(v);
    }
    if let Some(v) = spec.max_duration_secs {
        cfg["max_duration_secs"] = serde_json::json!(v);
    }
    if !spec.labels.is_empty() {
        let labels = cfg
            .as_object_mut()
            .map(|o| o.entry("labels").or_insert_with(|| serde_json::json!({})));
        if let Some(serde_json::Value::Object(map)) = labels {
            for (k, v) in &spec.labels {
                map.insert(k.clone(), serde_json::json!(v));
            }
        }
    }
    let json = serde_json::to_string_pretty(&cfg)?;
    std::fs::write(&path, json)
}

fn handle_secret_set(
    stream: &mut LocalStream,
    ctx: &Ctx,
    spec: SecretSetSpec,
) -> std::io::Result<()> {
    ctx.secrets.set(spec.key, spec.value);
    ack_ok(stream)
}

fn handle_secret_remove(
    stream: &mut LocalStream,
    ctx: &Ctx,
    spec: SecretRef,
) -> std::io::Result<()> {
    ctx.secrets.remove(&spec.key);
    ack_ok(stream)
}

fn ensure_exec_session(ctx: &Ctx) -> Result<(), String> {
    let c = exec_client(ctx);
    if !c.is_available() {
        return Err("exec channel is not available".to_string());
    }
    let mut session = ctx
        .exec_session
        .lock()
        .map_err(|_| "interactive session lock poisoned".to_string())?;
    if session.is_none() {
        let handle = c
            .start("/bin/sh", &[], ExecOptions::default().tty(true))
            .map_err(|e| format!("cannot start interactive session: {e}"))?;
        *session = Some(handle);
    }
    Ok(())
}

fn drain_session(h: &mut ExecHandle) {
    while let Ok(Some(_)) = h.next_event(Some(Duration::ZERO)) {}
}

fn attach_input(stream: &mut LocalStream, ctx: &Ctx, data: String) -> std::io::Result<()> {
    if let Err(msg) = ensure_exec_session(ctx) {
        send_error(stream, nanosb_protocol::ErrorCode::InvalidState, msg);
        return Ok(());
    }
    let write_result = {
        let mut session = match ctx.exec_session.lock() {
            Ok(s) => s,
            Err(_) => {
                send_error(
                    stream,
                    nanosb_protocol::ErrorCode::InvalidState,
                    "interactive session lock poisoned",
                );
                return Ok(());
            }
        };
        let Some(h) = session.as_mut() else {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::InvalidState,
                "interactive session unavailable",
            );
            return Ok(());
        };
        let r = h.write_stdin(&data);
        drain_session(h);
        r
    };
    if let Err(e) = write_result {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            format!("stdin write failed: {e}"),
        );
        return Ok(());
    }
    ack_ok(stream)
}

fn console_input(stream: &mut LocalStream, ctx: &Ctx, data: String) -> std::io::Result<()> {
    let result = match ctx.stdin_writer.lock() {
        Ok(mut w) => w.write_all(data.as_bytes()).and_then(|_| w.flush()),
        Err(_) => Err(std::io::Error::other("stdin writer poisoned")),
    };
    match result {
        Ok(()) => ack_ok(stream),
        Err(e) => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::Io,
                format!("stdin write failed: {e}"),
            );
            Ok(())
        }
    }
}

fn console_input_close(stream: &mut LocalStream, ctx: &Ctx) -> std::io::Result<()> {
    let Ok(mut w) = ctx.stdin_writer.lock() else {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            "stdin writer poisoned",
        );
        return Ok(());
    };
    let (_, dummy) = std::io::pipe()?;
    let old = std::mem::replace(&mut *w, dummy);
    drop(old);
    drop(w);
    ack_ok(stream)
}

fn attach_resize(stream: &mut LocalStream, ctx: &Ctx, cols: u16, rows: u16) -> std::io::Result<()> {
    if let Err(msg) = ensure_exec_session(ctx) {
        send_error(stream, nanosb_protocol::ErrorCode::InvalidState, msg);
        return Ok(());
    }
    let resize_result = {
        let mut session = match ctx.exec_session.lock() {
            Ok(s) => s,
            Err(_) => {
                send_error(
                    stream,
                    nanosb_protocol::ErrorCode::InvalidState,
                    "interactive session lock poisoned",
                );
                return Ok(());
            }
        };
        let Some(h) = session.as_mut() else {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::InvalidState,
                "interactive session unavailable",
            );
            return Ok(());
        };
        h.resize(cols, rows)
    };
    if let Err(e) = resize_result {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            format!("resize failed: {e}"),
        );
        return Ok(());
    }
    ack_ok(stream)
}

fn sandbox_info(ctx: &Ctx) -> SandboxInfo {
    let state = read_current_state(ctx.sandbox_dir);
    let config: serde_json::Value = std::fs::read_to_string(ctx.sandbox_dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let live = matches!(state.state, crate::supervisor::SandboxState::Running)
        && state.pid.map(|p| p > 0).unwrap_or(false);
    let suspended = live && state.pid.is_some_and(process_is_stopped);
    let snapshotting = live && super::snapshots::being_taken(ctx.sandbox_dir);
    SandboxInfo {
        name: ctx.sandbox_name.to_string(),
        state: map_state(state.state),
        image: config
            .get("image")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        pid: state.pid,
        exit_code: state.exit_code,
        started_at: Some(state.started_at),
        config_hash: Some(state.config_hash),
        detached: !live,
        ephemeral: config
            .get("ephemeral")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        labels: std::collections::HashMap::new(),
        paused: suspended && !snapshotting,
        snapshotting,
        held: suspended && snapshotting,
    }
}

/// The identity a buffered exec runs with in the guest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExecIdentity {
    /// The sandbox's own: the workload user, or root beside a spec `command`
    /// and with Docker (the guest agent decides, `workload_user.rs`).
    Sandbox,
    /// The workload user, asked for (`ExecRequest.workload_user`).
    Workload,
    /// The guest agent's: what [`as_user`]'s `su` starts from.
    Agent,
}

/// The identity of an `exec` request. An explicit `user` is honoured on
/// Windows only, through `su` ([`as_user`]), which needs root; elsewhere it
/// is ignored, as it always was.
fn exec_identity(user: Option<&str>, workload_user: bool) -> ExecIdentity {
    if cfg!(windows) && user.is_some_and(|u| !u.is_empty()) {
        ExecIdentity::Agent
    } else if workload_user {
        ExecIdentity::Workload
    } else {
        ExecIdentity::Sandbox
    }
}

/// Windows: run an exec as `user` (started as root, see [`exec_identity`])
/// by wrapping it in `su`, which keeps the environment and the working
/// directory. Root, or no user, runs the command as is.
#[cfg(windows)]
fn as_user(
    user: Option<&str>,
    command: String,
    args: Vec<String>,
    shell: bool,
) -> (String, Vec<String>) {
    let Some(u) = user.filter(|u| !u.is_empty() && *u != "root" && *u != "0") else {
        return (command, args);
    };
    let quote = |a: &str| format!("'{}'", a.replace('\'', "'\\''"));
    let line = if shell {
        std::iter::once(command)
            .chain(args)
            .collect::<Vec<_>>()
            .join(" ")
    } else {
        std::iter::once(command.as_str())
            .chain(args.iter().map(String::as_str))
            .map(quote)
            .collect::<Vec<_>>()
            .join(" ")
    };
    (
        "su".into(),
        vec!["-s".into(), "/bin/sh".into(), u.into(), "-c".into(), line],
    )
}

#[cfg(not(windows))]
fn as_user(
    _user: Option<&str>,
    command: String,
    args: Vec<String>,
    _shell: bool,
) -> (String, Vec<String>) {
    (command, args)
}

#[allow(clippy::too_many_arguments)]
fn exec_buffered(
    stream: &mut LocalStream,
    ctx: &Ctx,
    command: String,
    args: Vec<String>,
    cwd: Option<String>,
    env: std::collections::HashMap<String, String>,
    shell: bool,
    timeout_secs: Option<u64>,
    rlimits: Vec<nanosb_protocol::Rlimit>,
    identity: ExecIdentity,
    stdin: Option<String>,
) -> std::io::Result<()> {
    let c = exec_client(ctx);
    if !c.is_available() {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            "exec channel is not available (start the sandbox with --exec)",
        );
        return Ok(());
    }
    let opts = ExecOptions {
        workdir: cwd,
        env,
        shell,
        timeout_secs,
        rlimits: rlimits
            .iter()
            .map(|r| {
                format!(
                    "{}={}:{}",
                    r.resource.to_uppercase(),
                    r.soft.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                    r.hard.map(|v| v.to_string()).unwrap_or_else(|| "-".into())
                )
            })
            .collect(),
        workload_user: identity == ExecIdentity::Workload,
        agent_identity: identity == ExecIdentity::Agent,
        ..ExecOptions::default()
    };
    let argrefs: Vec<&str> = args.iter().map(String::as_str).collect();
    let ended = match stdin {
        Some(input) => c.exec_with_input(&command, &argrefs, opts, &input),
        None => c.exec_with(&command, &argrefs, opts),
    };
    match ended {
        Ok(r) => send(
            stream,
            &Response::ExecResult(ExecResult {
                exit_code: r.exit_code,
                stdout: r.stdout,
                stderr: r.stderr,
                duration_ms: r.duration_ms,
            }),
        ),
        Err(e) => Err(send_agent_error(stream, e)),
    }
}

/// Execute the sandbox's configured default workload with optional overrides.
fn exec_default(
    stream: &mut LocalStream,
    ctx: &Ctx,
    spec: nanosb_protocol::ExecDefaultRequest,
) -> std::io::Result<()> {
    let config: serde_json::Value = std::fs::read_to_string(ctx.sandbox_dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let configured = config
        .get("command")
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty() && !s.ends_with("exec-agent"));
    let (command, mut args) = match configured {
        Some(cmd) => (
            cmd.to_string(),
            config
                .get("command_args")
                .and_then(|v| v.as_array())
                .map(|a| {
                    a.iter()
                        .filter_map(|x| x.as_str().map(String::from))
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default(),
        ),
        None => ("/bin/sh".to_string(), Vec::new()),
    };
    args.extend(spec.args);
    let env = spec.env;
    exec_buffered(
        stream,
        ctx,
        command,
        args,
        spec.cwd,
        env,
        false,
        spec.timeout_secs,
        spec.rlimits,
        ExecIdentity::Sandbox,
        None,
    )
}

/// Run a command and stream it. Returns a line the client sent meanwhile that is
/// no input of the command.
fn stream_exec_stream(
    stream: &mut LocalStream,
    reader: &mut BufReader<LocalStream>,
    ctx: &Ctx,
    command: &str,
    args: &[&str],
    opts: ExecOptions,
) -> std::io::Result<Option<String>> {
    let c = exec_client(ctx);
    if !c.is_available() {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            "exec channel is not available",
        );
        return Ok(None);
    }
    ack_ok(stream)?;
    let mut handle = match c.start(command, args, opts) {
        Ok(h) => h,
        Err(e) => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::Io,
                format!("cannot start exec: {e}"),
            );
            return Ok(None);
        }
    };

    // All client-bound frames (guest output, input acks, terminal) go through
    // one locked writer so the output loop and the tty input reader cannot
    // interleave frames on the wire.
    let out = Mutex::new(stream.try_clone()?);
    let done = AtomicBool::new(false);

    let writers = handle
        .try_clone_writer()
        .and_then(|w| Ok((w, handle.try_clone_writer()?)));
    let (writer, connection) = match writers {
        Ok(w) => w,
        Err(e) => {
            send_error(
                stream,
                nanosb_protocol::ErrorCode::Io,
                format!("cannot clone exec writer: {e}"),
            );
            return Ok(None);
        }
    };
    // Share `serve`'s BufReader so frames pipelined behind the exec_stream
    // request (still in its buffer) are not lost to a raw-fd clone.
    let _ = reader
        .get_ref()
        .set_read_timeout(Some(Duration::from_millis(200)));
    let id = handle.id().to_string();
    let (over, taken) = (AtomicBool::new(false), AtomicU64::new(0));
    let client = reader.get_ref().try_clone()?;
    // The command may take nothing, so its connection takes no Kill either.
    // Once: the guest may be slow to answer, or never do.
    let asked = AtomicBool::new(false);
    let end = || {
        let _ = connection.shutdown();
        if asked.swap(true, Ordering::SeqCst) {
            return;
        }
        if let Err(e) = c.end(&id) {
            tracing::warn!("ending a command whose stream is over: {e}");
        }
    };
    let input_reader = &mut *reader;
    let next = std::thread::scope(|scope| -> std::io::Result<_> {
        let input =
            scope.spawn(|| exec_input_reader(input_reader, writer, &out, &done, &over, &taken));
        let watch = scope.spawn(|| {
            if client_left(&client, &taken, &over) {
                end();
            }
        });
        let result = exec_output_loop(&mut handle, &out, &done);
        over.store(true, Ordering::SeqCst);
        watch.thread().unpark();
        // Nobody reads the output any more: libkrun waits for a reader of what still
        // comes, which holds up the whole sandbox, and input may still be written.
        match result {
            Ok(true) => drop(connection.shutdown()),
            // The client left, or the guest's error was the last frame: the command
            // may go on.
            _ => end(),
        }
        done.store(true, Ordering::SeqCst);
        let next = input.join().unwrap_or_default();
        result.map(|_| next)
    })?;
    let _ = reader.get_ref().set_read_timeout(None);
    Ok(next)
}

/// Send `resp` unless the stream's last frame is out (`done`). With `out` locked,
/// so two threads that share the client's socket cannot splice their frames.
fn say(out: &Mutex<LocalStream>, done: &AtomicBool, resp: &Response) -> std::io::Result<()> {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    match done.load(Ordering::SeqCst) {
        true => Ok(()),
        false => send(&mut out, resp),
    }
}

/// [`say`] the stream's last frame.
fn say_last(out: &Mutex<LocalStream>, done: &AtomicBool, resp: &Response) -> std::io::Result<()> {
    let mut out = out.lock().unwrap_or_else(|e| e.into_inner());
    match done.swap(true, Ordering::SeqCst) {
        true => Ok(()),
        false => send(&mut out, resp),
    }
}

/// Stream guest output frames to the client until the exec terminates; `true` when
/// that was the command's exit. `done` is set with the last frame: nothing is sent
/// behind it.
fn exec_output_loop(
    handle: &mut ExecHandle,
    out: &Mutex<LocalStream>,
    done: &AtomicBool,
) -> std::io::Result<bool> {
    let (code, err_msg) = loop {
        match handle.next_event(None) {
            Ok(Some(ExecEvent::Output(chunk))) => {
                let ev = match chunk.stream {
                    runtime::exec::Stream::Stdout => GuestEvent::Stdout { data: chunk.data },
                    runtime::exec::Stream::Stderr => GuestEvent::Stderr { data: chunk.data },
                };
                say(out, done, &Response::Guest(ev))?;
            }
            Ok(Some(ExecEvent::Exit { code: c })) => break (Some(c), None),
            Ok(Some(ExecEvent::Error { message })) => break (None, Some(message)),
            Ok(Some(ExecEvent::Started { .. })) => {}
            Ok(None) => break (None, None),
            Err(e) => break (None, Some(e.to_string())),
        }
    };
    let exit = match (code, err_msg) {
        (Some(c), _) => GuestEvent::Exit { code: c },
        (None, Some(m)) => GuestEvent::Error { message: m },
        (None, None) => GuestEvent::Error {
            message: "exec stream closed before exit".to_string(),
        },
    };
    say_last(out, done, &Response::Guest(exit)).map(|()| code.is_some())
}

/// How long input that a client left behind may lie without any of it being taken.
const LEFT_BEHIND: Duration = Duration::from_millis(500);

/// Waits until the stream is `over`, or its client has left: `true`. What the
/// client sent before it left is still handed on while somebody takes it (`taken`
/// counts the frames); who reads it notices the end behind it, unless he waits for
/// one who takes nothing. Unparked, it looks at once.
pub fn client_left(client: &LocalStream, taken: &AtomicU64, over: &AtomicBool) -> bool {
    let mut left: Option<(Instant, u64)> = None;
    while !over.load(Ordering::SeqCst) {
        let now = taken.load(Ordering::SeqCst);
        left = match left {
            _ if !client.hung_up() => None,
            Some((since, then)) if then == now => Some((since, then)),
            _ => Some((Instant::now(), now)),
        };
        if left.is_some_and(|(since, _)| since.elapsed() >= LEFT_BEHIND) {
            return true;
        }
        std::thread::park_timeout(Duration::from_millis(100));
    }
    false
}

/// How long a guest has to answer a Kill with its exit once the client is gone.
const EXIT_GRACE: Duration = Duration::from_millis(1500);

/// What ends an exec whose client went away.
trait EndExec {
    fn kill(&mut self);
    /// Close the exec socket: the output loop then reads its end.
    fn shutdown(&mut self);
}

impl EndExec for runtime::exec::ExecWriter {
    fn kill(&mut self) {
        let _ = runtime::exec::ExecWriter::kill(self);
    }
    fn shutdown(&mut self) {
        let _ = runtime::exec::ExecWriter::shutdown(self);
    }
}

/// The client is gone, or was told the end: Kill the guest's process, give it
/// `grace` to say it exited (`done`: the output loop ended), else close the exec socket, so no
/// thread or connection waits on a guest that stays silent.
fn end_after_client_left(exec: &mut impl EndExec, done: &AtomicBool, grace: Duration) {
    exec.kill();
    let until = Instant::now() + grace;
    while Instant::now() < until {
        if done.load(Ordering::SeqCst) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    exec.shutdown();
}

/// Forward `exec_input`/`exec_resize` frames from the shared control reader to
/// the exec handle while [`exec_output_loop`] streams (until it is `over`). Acks
/// only a successful write. Input that can't be taken ends the stream with an
/// error instead of a false `ok`, and the command with it. Returns a line that is
/// no such frame: the next request.
fn exec_input_reader(
    reader: &mut BufReader<LocalStream>,
    mut writer: runtime::exec::ExecWriter,
    out: &Mutex<LocalStream>,
    done: &AtomicBool,
    over: &AtomicBool,
    taken: &AtomicU64,
) -> Option<String> {
    let mut line = String::new();
    while !done.load(Ordering::SeqCst) {
        let max = super::transport::MAX_REQUEST_LINE;
        let refusal = match super::transport::read_request_line(reader, &mut line, max) {
            // Client gone (exec-scoped kill or timeout): stop the guest process
            // so the single-threaded agent can serve the next exec, and end
            // the stream even if the guest never says it exited.
            Ok(0) => {
                end_after_client_left(&mut writer, over, EXIT_GRACE);
                break;
            }
            Ok(_) => {
                let line = std::mem::take(&mut line);
                let result = match serde_json::from_str::<Request>(line.trim()) {
                    Ok(Request::ExecInput { data }) => writer.write_stdin(&data),
                    Ok(Request::ExecResize { cols, rows }) => writer.resize(cols, rows),
                    _ if line.trim().is_empty() => continue,
                    _ => return Some(line),
                };
                match result {
                    Ok(()) => {
                        taken.fetch_add(1, Ordering::SeqCst);
                        let version = HELPER_VERSION.to_string();
                        let _ = say(out, done, &Response::Ok { version });
                        continue;
                    }
                    Err(e) => Response::Error(nanosb_protocol::ProtocolError::io(format!(
                        "exec input failed: {e}"
                    ))),
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => too_long(&e),
            Err(ref e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue
            }
            Err(_) => break,
        };
        let _ = say_last(out, done, &refusal);
        end_after_client_left(&mut writer, over, EXIT_GRACE);
        break;
    }
    None
}

fn stream_attach(
    stream: &mut LocalStream,
    reader: &mut BufReader<LocalStream>,
    ctx: &Ctx,
) -> std::io::Result<()> {
    ack_ok(stream)?;
    if let Ok(sb) = ctx.scrollback.lock() {
        let data = sb.read_all();
        if !data.is_empty() {
            send(
                stream,
                &Response::Guest(GuestEvent::Stdout {
                    data: String::from_utf8_lossy(&data).to_string(),
                }),
            )?;
        }
    }
    let subscriber_id = ctx.next_subscriber_id.fetch_add(1, Ordering::SeqCst);
    let mut registered = false;
    if let Ok(clone) = stream.try_clone() {
        let _ = clone.set_write_timeout(Some(Duration::from_secs(5)));
        if let Ok(mut subs) = ctx.subscribers.lock() {
            if let Ok(mut p) = super::protocol_subscribers().lock() {
                p.insert(subscriber_id);
            }
            subs.push((subscriber_id, Arc::new(Mutex::new(clone))));
            registered = true;
        }
    }
    let mut input = String::new();
    let mut refusal = None;
    loop {
        input.clear();
        let max = super::transport::MAX_REQUEST_LINE;
        match super::transport::read_request_line(reader, &mut input, max) {
            Ok(0) => break,
            Ok(_) => {
                if let Ok(parsed) = serde_json::from_str::<nanosb_protocol::Request>(input.trim()) {
                    match parsed {
                        Request::AttachInput { data } => {
                            if let Ok(mut w) = ctx.stdin_writer.lock() {
                                let _ = w.write_all(data.as_bytes());
                                let _ = w.flush();
                            }
                            ack_ok(stream)?;
                        }
                        Request::AttachResize { cols, rows } => {
                            attach_resize(stream, ctx, cols, rows)?
                        }
                        _ => {}
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                refusal = Some(too_long(&e));
                break;
            }
            Err(_) => break,
        }
    }
    if registered {
        if let Ok(mut subs) = ctx.subscribers.lock() {
            subs.retain(|(id, _)| *id != subscriber_id);
        }
        if let Ok(mut p) = super::protocol_subscribers().lock() {
            p.remove(&subscriber_id);
        }
    }
    // Behind the last output: the console ends for this client.
    match refusal {
        Some(refusal) => send(stream, &refusal),
        None => Ok(()),
    }
}

fn log_source_name(source: LogSource) -> &'static str {
    match source {
        LogSource::Stdout => "stdout",
        LogSource::Stderr => "stderr",
        LogSource::Pty => "pty",
        LogSource::System => "system",
    }
}

fn log_source_from_name(name: &str) -> LogSource {
    match name {
        "stderr" => LogSource::Stderr,
        "pty" => LogSource::Pty,
        "system" => LogSource::System,
        _ => LogSource::Stdout,
    }
}

/// Parse the `console.jsonl` sidecar (one `{cursor,source,data}` record per line).
fn read_jsonl_logs(path: &std::path::Path) -> Vec<LogLine> {
    std::fs::read_to_string(path)
        .map(|content| {
            content
                .lines()
                .filter(|l| !l.trim().is_empty())
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .map(|v| LogLine {
                    cursor: v.get("cursor").and_then(|x| x.as_u64()).unwrap_or(0),
                    timestamp_ms: 0,
                    source: log_source_from_name(
                        v.get("source").and_then(|x| x.as_str()).unwrap_or("stdout"),
                    ),
                    data: v
                        .get("data")
                        .and_then(|x| x.as_str())
                        .unwrap_or("")
                        .to_string(),
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The log of the sandbox in `dir` as it is now: of one stream, or of all.
pub fn read_logs(dir: &std::path::Path, source: Option<LogSource>) -> Vec<LogLine> {
    let logs = dir.join("logs");
    match source {
        Some(source) => {
            std::fs::read_to_string(logs.join(format!("{}.log", log_source_name(source))))
                .unwrap_or_default()
                .lines()
                .enumerate()
                .map(|(i, l)| LogLine {
                    cursor: i as u64,
                    timestamp_ms: 0,
                    source,
                    data: l.to_string(),
                })
                .collect()
        }
        None => read_jsonl_logs(&logs.join("console.jsonl")),
    }
}

/// Where in a log of `len` lines `spec` begins.
pub fn log_start(spec: &nanosb_protocol::LogsSpec, len: usize) -> usize {
    match (spec.cursor, spec.tail) {
        (Some(cursor), _) => (cursor as usize).min(len),
        (None, Some(tail)) => len.saturating_sub(tail),
        (None, None) => 0,
    }
}

fn handle_logs(
    stream: &mut LocalStream,
    ctx: &Ctx,
    spec: nanosb_protocol::LogsSpec,
) -> std::io::Result<()> {
    // Asked before it is read, so what is read after the end is all of it.
    let mut ended = ctx.end.log_ended();
    let mut lines = read_logs(ctx.sandbox_dir, spec.source);
    let mut seen = log_start(&spec, lines.len());
    if !spec.follow {
        return send(
            stream,
            &Response::Logs {
                next_cursor: Some(lines.len() as u64),
                lines: lines.split_off(seen),
            },
        );
    }
    ack_ok(stream)?;
    loop {
        for line in lines.drain(seen.min(lines.len())..) {
            send(stream, &Response::Event(StreamEvent::Log(line)))?;
            seen += 1;
        }
        if ended {
            return send(stream, &Response::Event(StreamEvent::Done));
        }
        std::thread::sleep(Duration::from_millis(200));
        ended = ctx.end.log_ended();
        lines = read_logs(ctx.sandbox_dir, spec.source);
    }
}

/// Default and maximum events per `activity` page.
pub const ACTIVITY_PAGE: usize = 1000;
pub const ACTIVITY_PAGE_MAX: usize = 10_000;

/// One page of a sandbox's activity log: events with `seq >= since`. Served
/// from disk, so it also works for a stopped sandbox (the helper uses it).
pub fn activity_page(
    sandbox_dir: &std::path::Path,
    spec: &nanosb_protocol::ActivitySpec,
) -> Response {
    let since = spec.since.unwrap_or(0);
    let limit = spec
        .limit
        .unwrap_or(ACTIVITY_PAGE)
        .clamp(1, ACTIVITY_PAGE_MAX);
    let dir = sandbox_dir.join("activity");
    let reader = match nanosb_monitor::ActivityReader::open(&dir) {
        Ok(r) => r,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Response::Activity {
                events: Vec::new(),
                next_seq: Some(since),
            }
        }
        Err(e) => {
            return Response::Error(nanosb_protocol::ProtocolError::internal(format!(
                "read activity log: {e}"
            )))
        }
    };
    let mut events = Vec::new();
    let mut next = since;
    // Unreadable lines are skipped here; `nanosb activity verify` reports them.
    for ev in reader.iter_from(since).flatten().take(limit) {
        next = ev.seq + 1;
        if let Ok(v) = serde_json::to_value(&ev) {
            events.push(v);
        }
    }
    Response::Activity {
        events,
        next_seq: Some(next),
    }
}

/// The backlog from `since`, then new events every half second until the
/// sandbox stops.
fn stream_activity(
    stream: &mut LocalStream,
    ctx: &Ctx,
    spec: nanosb_protocol::ActivitySpec,
) -> std::io::Result<()> {
    ack_ok(stream)?;
    let mut next = spec.since.unwrap_or(0);
    loop {
        let page = activity_page(
            ctx.sandbox_dir,
            &nanosb_protocol::ActivitySpec {
                since: Some(next),
                limit: Some(ACTIVITY_PAGE_MAX),
                ..Default::default()
            },
        );
        if let Response::Activity { events, next_seq } = page {
            for record in events {
                send(stream, &Response::Event(StreamEvent::Activity { record }))?;
            }
            next = next_seq.unwrap_or(next);
        }
        if !ctx.running.load(Ordering::SeqCst) {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    send(stream, &Response::Event(StreamEvent::Done))
}

fn stream_metrics(
    stream: &mut LocalStream,
    ctx: &Ctx,
    interval_ms: Option<u64>,
) -> std::io::Result<()> {
    ack_ok(stream)?;
    let interval = Duration::from_millis(interval_ms.unwrap_or(1000).max(100));
    while ctx.running.load(Ordering::SeqCst) {
        send(
            stream,
            &Response::Event(StreamEvent::Metrics(sample_metrics(ctx))),
        )?;
        // In steps: the supervisor stays until this stream has its end.
        let next = Instant::now() + interval;
        while ctx.running.load(Ordering::SeqCst) && Instant::now() < next {
            std::thread::sleep(interval.min(Duration::from_millis(100)));
        }
    }
    send(stream, &Response::Event(StreamEvent::Done))
}

/// The VM process's CPU use between two samples, whoever asks for them.
static CPU: nanosb_platform::usage::CpuMeter = nanosb_platform::usage::CpuMeter::new();

/// How long a sample waits for the guest to say what it uses.
const GUEST_MEMORY_TIMEOUT: Duration = Duration::from_millis(500);

fn sample_metrics(ctx: &Ctx) -> Metrics {
    let state = read_current_state(ctx.sandbox_dir);
    let used = state.pid.and_then(|pid| {
        let used = nanosb_platform::usage::of(pid)?;
        Some((CPU.percent(pid, used.cpu, Instant::now()), used.memory))
    });
    let (cpu_percent, host_memory) = used.unwrap_or_default();
    // A paused guest answers nothing: no wait for it.
    let guest = state
        .pid
        .filter(|pid| !process_is_stopped(*pid))
        .and_then(|_| guest_memory(ctx));
    let (cpus, memory_size) = size_of_sandbox(ctx.sandbox_dir);
    Metrics {
        cpu_percent,
        cpus,
        memory_used_bytes: match guest {
            // The system does not say what the VM process holds there.
            Some((used, _)) if cfg!(windows) => used,
            _ => host_memory,
        },
        guest_memory_used_bytes: guest.map(|(used, _)| used),
        memory_total_bytes: match memory_size {
            0 => guest.map_or(0, |(_, total)| total),
            size => size,
        },
        disk_used_bytes: disk_use(ctx.sandbox_dir),
        disk_total_bytes: 0,
        net_rx_bytes: 0,
        net_tx_bytes: 0,
        timestamp_ms: std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis() as u64)
            .unwrap_or(0),
    }
}

/// The vCPUs and the memory in bytes the sandbox was made with (0: not known).
fn size_of_sandbox(dir: &std::path::Path) -> (u32, u64) {
    let config: serde_json::Value = std::fs::read(dir.join("config.json"))
        .ok()
        .and_then(|text| serde_json::from_slice(&text).ok())
        .unwrap_or_default();
    let number = |key: &str| config[key].as_u64().unwrap_or(0);
    (
        u32::try_from(number("cpus")).unwrap_or(0),
        number("memory_mb").saturating_mul(1024 * 1024),
    )
}

/// `(used, total)` bytes of the guest's memory.
fn guest_memory(ctx: &Ctx) -> Option<(u64, u64)> {
    let text = exec_client(ctx)
        .with_io_timeout(GUEST_MEMORY_TIMEOUT)
        .fs_read_to_string("/proc/meminfo")
        .ok()?;
    memory_in_use(&text)
}

/// `(used, total)` bytes of a `/proc/meminfo`: used is what is not available
/// to a program that asks for more, so without the file cache.
fn memory_in_use(meminfo: &str) -> Option<(u64, u64)> {
    let field = |name: &str| {
        let line = meminfo.lines().find(|l| l.starts_with(name))?;
        let kb: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
        kb.checked_mul(1024)
    };
    let total = field("MemTotal:")?;
    Some((total.saturating_sub(field("MemAvailable:")?), total))
}

/// What the files below `path` take on the disk. A disk image has holes: its
/// size is the most it can hold.
fn disk_use(path: &std::path::Path) -> u64 {
    let entries = std::fs::read_dir(path).into_iter().flatten().flatten();
    entries
        .map(|entry| match entry.metadata() {
            Ok(meta) if meta.is_dir() => disk_use(&entry.path()),
            Ok(meta) => nanosb_platform::sparse::allocated(&entry.path(), &meta),
            Err(_) => 0,
        })
        .sum()
}

fn fs_copy_from_host(
    stream: &mut LocalStream,
    ctx: &Ctx,
    host_path: &str,
    guest_path: &str,
) -> std::io::Result<()> {
    let c = exec_client(ctx);
    let host = std::path::Path::new(host_path);
    if !host.exists() {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::NotFound,
            format!("host path {host_path} does not exist"),
        );
        return Ok(());
    }
    if host.is_dir() {
        if let Err(e) = c.fs_mkdir(guest_path, true, None) {
            return Err(send_agent_error(stream, e));
        }
        for entry in walk(host) {
            let rel = entry.strip_prefix(host).unwrap_or(&entry);
            let target = std::path::Path::new(guest_path).join(rel);
            let target_str = target.to_string_lossy().to_string();
            if entry.is_dir() {
                let _ = c.fs_mkdir(&target_str, true, None);
            } else if let Ok(data) = std::fs::read(&entry) {
                if let Err(e) = c.fs_write(&target_str, &data, false, None) {
                    return Err(send_agent_error(stream, e));
                }
            }
        }
    } else {
        let data = std::fs::read(host).map_err(std::io::Error::other)?;
        if let Err(e) = c.fs_write(guest_path, &data, false, None) {
            return Err(send_agent_error(stream, e));
        }
    }
    ack_ok(stream)
}

fn fs_copy_to_host(
    stream: &mut LocalStream,
    ctx: &Ctx,
    guest_path: &str,
    host_path: &str,
) -> std::io::Result<()> {
    let c = exec_client(ctx);
    match c.fs_stat(guest_path) {
        Ok(stat) if stat.is_dir => {
            let _ = std::fs::create_dir_all(host_path);
            if let Ok(entries) = c.fs_list(guest_path) {
                for e in entries {
                    if e.is_dir {
                        let _ =
                            std::fs::create_dir_all(std::path::Path::new(host_path).join(&e.name));
                    } else if !e.is_symlink {
                        if let Ok(data) = c.fs_read(&e.path, None, None) {
                            let _ =
                                std::fs::write(std::path::Path::new(host_path).join(&e.name), data);
                        }
                    }
                }
            }
        }
        Ok(_) => {
            let data = c
                .fs_read(guest_path, None, None)
                .map_err(std::io::Error::other)?;
            std::fs::write(host_path, data).map_err(std::io::Error::other)?;
        }
        Err(e) => return Err(send_agent_error(stream, e)),
    }
    ack_ok(stream)
}

/// Serve a streamed fs write: open the guest stream, then read `FsData`
/// frames from the connection until `eof`, acking each chunk.
fn fs_write_stream(
    stream: &mut LocalStream,
    reader: &mut BufReader<LocalStream>,
    ctx: &Ctx,
    spec: FsWriteStreamSpec,
) -> std::io::Result<()> {
    let c = exec_client(ctx).files_as_workload_user(spec.workload_user);
    if !c.is_available() {
        send_error(
            stream,
            nanosb_protocol::ErrorCode::InvalidState,
            "exec channel is not available",
        );
        return Ok(());
    }
    let mut ws = match c.fs_write_stream_open(&spec.path, spec.append, spec.mode) {
        Ok(ws) => ws,
        Err(e) => return Err(send_agent_error(stream, e)),
    };
    ack_ok(stream)?;
    let mut input = String::new();
    loop {
        input.clear();
        let max = super::transport::MAX_REQUEST_LINE;
        match super::transport::read_request_line(reader, &mut input, max) {
            Ok(0) => break,
            Ok(_) => {
                let trimmed = input.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let req: Request = match serde_json::from_str(trimmed) {
                    Ok(r) => r,
                    Err(e) => {
                        send_error(
                            stream,
                            nanosb_protocol::ErrorCode::BadRequest,
                            format!("invalid request during fs_write_stream: {e}"),
                        );
                        break;
                    }
                };
                match req {
                    Request::FsData { data_base64, eof } => {
                        let bytes = match nanosb_protocol::base64_decode(&data_base64) {
                            Some(d) => d,
                            None => {
                                send_error(
                                    stream,
                                    nanosb_protocol::ErrorCode::BadRequest,
                                    "invalid base64 payload",
                                );
                                break;
                            }
                        };
                        if let Err(e) = ws.write_chunk(&bytes) {
                            return Err(send_agent_error(stream, e));
                        }
                        if eof {
                            if let Err(e) = ws.close() {
                                return Err(send_agent_error(stream, e));
                            }
                            return ack_ok(stream);
                        }
                        ack_ok(stream)?;
                    }
                    other => {
                        send_error(
                            stream,
                            nanosb_protocol::ErrorCode::InvalidState,
                            format!(
                                "expected fs_data frame during fs_write_stream, got {}",
                                serde_json::to_string(&other).unwrap_or_default()
                            ),
                        );
                        break;
                    }
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::InvalidData => {
                return send(stream, &too_long(&e));
            }
            Err(_) => break,
        }
    }
    Ok(())
}

fn walk(root: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if let Ok(entries) = std::fs::read_dir(&dir) {
            for entry in entries.flatten() {
                let p = entry.path();
                out.push(p.clone());
                if p.is_dir() {
                    stack.push(p);
                }
            }
        }
    }
    out
}

fn send_agent_error(stream: &mut LocalStream, e: runtime::exec::ExecError) -> std::io::Error {
    let msg = e.to_string();
    let _ = send(
        stream,
        &Response::Error(nanosb_protocol::ProtocolError::io(msg)),
    );
    std::io::Error::other("guest agent error")
}

#[cfg(test)]
mod tests {

    #[test]
    fn activity_page_reads_ranges_and_handles_a_missing_log() {
        use nanosb_monitor::{kind, ActivityWriter, RawEvent, Redactor, Source, WriterOptions};
        let d = tempfile::tempdir().unwrap();
        let none = activity_page(d.path(), &nanosb_protocol::ActivitySpec::default());
        assert_eq!(
            none,
            Response::Activity {
                events: vec![],
                next_seq: Some(0)
            }
        );
        let r = Redactor::with_random_key();
        let mut w =
            ActivityWriter::open(&d.path().join("activity"), WriterOptions::default()).unwrap();
        for i in 0..5 {
            w.append(r.apply(RawEvent::new(Source::Exec, kind::EXEC_REQUEST).field("n", i)))
                .unwrap();
        }
        let page = |since, limit| {
            activity_page(
                d.path(),
                &nanosb_protocol::ActivitySpec {
                    name: None,
                    since,
                    limit,
                },
            )
        };
        let Response::Activity { events, next_seq } = page(Some(2), Some(2)) else {
            panic!()
        };
        let seqs: Vec<u64> = events.iter().map(|e| e["seq"].as_u64().unwrap()).collect();
        assert_eq!((seqs, next_seq), (vec![2, 3], Some(4)));
        assert_eq!(events[0]["kind"], "exec.request");
        let Response::Activity { events, next_seq } = page(Some(4), None) else {
            panic!()
        };
        assert_eq!((events.len(), next_seq), (2, Some(6)));
    }

    /// A guest that ignores the Kill: its socket is closed after the grace;
    /// one that exits in time keeps it.
    #[test]
    fn a_guest_that_stays_silent_after_its_client_left_is_closed() {
        #[derive(Default)]
        struct Seen(Vec<&'static str>);
        impl super::EndExec for Seen {
            fn kill(&mut self) {
                self.0.push("kill");
            }
            fn shutdown(&mut self) {
                self.0.push("shutdown");
            }
        }
        let done = std::sync::atomic::AtomicBool::new(false);
        let mut seen = Seen::default();
        let t = std::time::Instant::now();
        super::end_after_client_left(&mut seen, &done, std::time::Duration::from_millis(100));
        assert_eq!(seen.0, ["kill", "shutdown"]);
        assert!(t.elapsed() < std::time::Duration::from_secs(1));
        done.store(true, std::sync::atomic::Ordering::SeqCst);
        let mut honest = Seen::default();
        super::end_after_client_left(&mut honest, &done, std::time::Duration::from_secs(5));
        assert_eq!(honest.0, ["kill"]);
    }

    use super::*;
    use std::io::BufRead;

    #[test]
    fn memory_in_use_leaves_out_what_the_guest_can_free() {
        let text = "MemTotal:  2033724 kB\nMemFree:  1287472 kB\nMemAvailable:  1588740 kB\n";
        let kb = 1024;
        assert_eq!(
            memory_in_use(text),
            Some(((2033724 - 1588740) * kb, 2033724 * kb))
        );
        assert_eq!(memory_in_use("MemTotal: 5 kB\n"), None);
        assert_eq!(memory_in_use(""), None);
    }

    #[test]
    fn a_disk_image_counts_with_what_it_holds() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir(d.path().join("logs")).unwrap();
        std::fs::write(d.path().join("logs/a.log"), vec![1; 100_000]).unwrap();
        let image = std::fs::File::create(d.path().join("rw.ext4")).unwrap();
        nanosb_platform::sparse::mark_sparse(&image);
        image.set_len(8 << 30).unwrap();
        let used = disk_use(d.path());
        assert!((100_000..64 << 20).contains(&used), "{used}");
    }

    #[test]
    fn the_size_of_a_sandbox_comes_from_its_config() {
        let d = tempfile::tempdir().unwrap();
        assert_eq!(size_of_sandbox(d.path()), (0, 0));
        std::fs::write(
            d.path().join("config.json"),
            r#"{"cpus": 2, "memory_mb": 2048}"#,
        )
        .unwrap();
        assert_eq!(size_of_sandbox(d.path()), (2, 2 << 30));
    }

    #[test]
    fn console_input_close_signals_eof() {
        use std::io::Read;
        let (mut reader, writer) = std::io::pipe().unwrap();
        let stdin_writer = Arc::new(Mutex::new(writer));
        stdin_writer.lock().unwrap().write_all(b"hi").unwrap();
        {
            let mut w = stdin_writer.lock().unwrap();
            let (_, dummy) = std::io::pipe().unwrap();
            let old = std::mem::replace(&mut *w, dummy);
            drop(old);
        }
        let mut buf = Vec::new();
        reader.read_to_end(&mut buf).unwrap();
        assert_eq!(buf, b"hi");
    }

    struct TestHarness {
        dir: std::path::PathBuf,
        stop_requested: AtomicBool,
        force_stop: AtomicBool,
        running: AtomicBool,
        end: crate::supervisor::End,
        owed: crate::supervisor::owed::Owed,
        scrollback: Arc<Mutex<ScrollbackRing>>,
        subscribers: Subscribers,
        stdin_writer: Arc<Mutex<std::io::PipeWriter>>,
        next_subscriber_id: Arc<AtomicU64>,
        secrets: SecretStore,
        volumes: VolumeRegistry,
        exec_session: Mutex<Option<ExecHandle>>,
        restart_requested: AtomicBool,
        restart_reply: Mutex<Option<std::sync::mpsc::Sender<std::result::Result<(), String>>>>,
    }

    impl TestHarness {
        fn new() -> Self {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let n = SEQ.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("nsb-proto-{}-{}", std::process::id(), n));
            let _ = std::fs::create_dir_all(&dir);
            let scrollback = Arc::new(Mutex::new(ScrollbackRing::new(1024)));
            let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
            let (_, stdin_writer) = std::io::pipe().unwrap();
            let stop_requested = AtomicBool::new(false);
            let force_stop = AtomicBool::new(false);
            let running = AtomicBool::new(true);
            let next_subscriber_id = Arc::new(AtomicU64::new(0));
            let secrets = SecretStore::new();
            let volumes = VolumeRegistry::with_root(dir.join("volumes"));
            let exec_session = Mutex::new(None::<ExecHandle>);
            Self {
                dir,
                stop_requested,
                force_stop,
                running,
                end: Default::default(),
                owed: crate::supervisor::owed::Owed::accepted(),
                scrollback,
                subscribers,
                stdin_writer: Arc::new(Mutex::new(stdin_writer)),
                next_subscriber_id,
                secrets,
                volumes,
                exec_session,
                restart_requested: AtomicBool::new(false),
                restart_reply: Mutex::new(None),
            }
        }

        fn ctx(&self) -> Ctx<'_> {
            Ctx {
                sandbox_dir: &self.dir,
                sandbox_name: "t",
                started_at: "now",
                config_hash: "hash",
                scrollback: &self.scrollback,
                subscribers: &self.subscribers,
                stdin_writer: self.stdin_writer.clone(),
                stop_requested: &self.stop_requested,
                force_stop: &self.force_stop,
                running: &self.running,
                next_subscriber_id: &self.next_subscriber_id,
                secrets: &self.secrets,
                volumes: &self.volumes,
                exec_session: &self.exec_session,
                end: &self.end,
                owed: &self.owed,
                restart_requested: &self.restart_requested,
                restart_reply: &self.restart_reply,
            }
        }

        fn write_state(&self, state: crate::supervisor::SandboxState, exit_code: Option<i32>) {
            let s = crate::supervisor::SupervisorState {
                sandbox_name: "t".into(),
                state,
                pid: None,
                exit_code,
                started_at: "now".into(),
                config_hash: "hash".into(),
                exited_at_ms: Some(1234),
                supervisor_pid: None,
                supervisor_created: None,
                boot: None,
                failure: None,
                workload_ended: false,
                notices: Vec::new(),
                exec_ready: false,
                ending: false,
                ended_unseen: false,
                stop_asked: false,
            };
            crate::supervisor::write_state(&self.dir, &s);
        }
    }

    impl Drop for TestHarness {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    /// A connected (server, client) pair over a short-lived local endpoint.
    fn pair() -> (LocalStream, LocalStream) {
        use nanosb_platform::local::LocalListener;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        // Socket paths are length-limited on macOS: keep the name short.
        let path = std::env::temp_dir().join(format!("nsb-p{}-{}.sock", std::process::id(), n));
        let listener = LocalListener::bind(&path).unwrap();
        let client = LocalStream::connect(&path).unwrap();
        let server = listener.accept().unwrap();
        (server, client)
    }

    /// One frame a fake guest agent reads (v1), and one it writes.
    fn guest_read(s: &mut LocalStream) -> serde_json::Value {
        use std::io::Read;
        let mut len = [0u8; 4];
        s.read_exact(&mut len).unwrap();
        let mut frame = vec![0u8; u32::from_le_bytes(len) as usize];
        s.read_exact(&mut frame).unwrap();
        serde_json::from_slice(&frame).unwrap()
    }

    fn guest_write(s: &mut LocalStream, event: serde_json::Value) {
        let event = event.to_string();
        s.write_all(&(event.len() as u32).to_le_bytes()).unwrap();
        s.write_all(event.as_bytes()).unwrap();
    }

    /// The next command a fake guest agent is asked to run, and has started.
    fn guest_starts(listener: &nanosb_platform::local::LocalListener) -> LocalStream {
        let mut s = listener.accept().unwrap();
        assert_eq!(guest_read(&mut s)["type"], "hello");
        guest_write(
            &mut s,
            serde_json::json!({"type": "error", "message": "v1"}),
        );
        assert_eq!(guest_read(&mut s)["command"], "cat");
        guest_write(&mut s, serde_json::json!({"type": "started", "pid": 1}));
        s
    }

    fn recv_resp(stream: &mut LocalStream) -> Response {
        let mut line = String::new();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        reader.read_line(&mut line).unwrap();
        serde_json::from_str(line.trim()).unwrap()
    }

    /// A caller's exec gets the sandbox's identity, or the workload user on
    /// request. Only Windows acts on `user`, through `su`, which takes root.
    #[test]
    fn an_older_agent_is_not_asked_to_give() {
        assert!(!knows_give(b""));
        assert!(!knows_give(b"\x7fELF exec-agent give boot relay"));
        let mark = runtime::config::AGENT_KNOWS_GIVE;
        assert!(knows_give(format!("\x7fELF..{mark}..").as_bytes()));
    }

    #[test]
    fn exec_identity_per_request() {
        assert_eq!(exec_identity(None, false), ExecIdentity::Sandbox);
        assert_eq!(exec_identity(Some(""), false), ExecIdentity::Sandbox);
        assert_eq!(exec_identity(None, true), ExecIdentity::Workload);
        let (plain, asked) = if cfg!(windows) {
            (ExecIdentity::Agent, ExecIdentity::Agent)
        } else {
            (ExecIdentity::Sandbox, ExecIdentity::Workload)
        };
        for user in ["nobody", "root"] {
            assert_eq!(exec_identity(Some(user), false), plain, "{user}");
            assert_eq!(exec_identity(Some(user), true), asked, "{user}");
        }
    }

    #[test]
    fn docker_status_none_when_docker_disabled() {
        let h = TestHarness::new();
        std::fs::write(
            h.dir.join("config.json"),
            r#"{"name":"t","image":"alpine"}"#,
        )
        .unwrap();
        assert!(docker_status(&h.ctx()).is_none());
        std::fs::write(
            h.dir.join("config.json"),
            r#"{"name":"t","image":"alpine","docker":{"enabled":false}}"#,
        )
        .unwrap();
        assert!(docker_status(&h.ctx()).is_none());
    }

    #[test]
    fn docker_status_starting_when_exec_unavailable() {
        let h = TestHarness::new();
        std::fs::write(
            h.dir.join("config.json"),
            r#"{"name":"t","image":"alpine","docker":{"enabled":true}}"#,
        )
        .unwrap();
        let st = docker_status(&h.ctx()).expect("docker enabled");
        assert_eq!(st.state, nanosb_protocol::DockerState::Starting);
    }

    fn status_docker(h: &TestHarness) -> Option<DockerStatus> {
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        let mut reader = BufReader::new(server.try_clone().unwrap());
        handle(
            &mut server,
            &mut reader,
            &ctx,
            Request::Status { name: None },
            &mut None,
        )
        .unwrap();
        match recv_resp(&mut client) {
            Response::Status { docker, .. } => docker,
            other => panic!("unexpected response: {other:?}"),
        }
    }

    fn enable_docker(h: &TestHarness) {
        std::fs::write(
            h.dir.join("config.json"),
            r#"{"name":"t","image":"alpine","docker":{"enabled":true}}"#,
        )
        .unwrap();
    }

    #[test]
    fn status_reports_no_docker_when_sandbox_not_running() {
        let h = TestHarness::new();
        enable_docker(&h);
        for state in [
            crate::supervisor::SandboxState::Stopped,
            crate::supervisor::SandboxState::Error,
            crate::supervisor::SandboxState::Starting,
        ] {
            h.write_state(state, Some(0));
            assert!(
                status_docker(&h).is_none(),
                "docker must be None while {state:?}"
            );
        }
    }

    #[test]
    fn status_reports_docker_when_running() {
        let h = TestHarness::new();
        enable_docker(&h);
        h.write_state(crate::supervisor::SandboxState::Running, None);
        let st = status_docker(&h).expect("running docker sandbox");
        assert_eq!(st.state, nanosb_protocol::DockerState::Starting);
    }

    #[test]
    fn status_skips_docker_probe_while_vm_paused() {
        let h = TestHarness::new();
        enable_docker(&h);
        // A long-lived stand-in for the VM process.
        let mut child = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        }
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
        let pid = child.id() as i32;
        nanosb_platform::process::suspend(pid).unwrap();
        // Suspension is asynchronous (SIGSTOP delivery); wait until reported.
        let deadline = std::time::Instant::now() + Duration::from_secs(5);
        while !process_is_stopped(pid) && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let mut s = crate::supervisor::read_current_state(&h.dir);
        s.state = crate::supervisor::SandboxState::Running;
        s.pid = Some(pid);
        crate::supervisor::write_state(&h.dir, &s);

        let paused = status_docker(&h);

        nanosb_platform::process::resume(pid).unwrap();
        let _ = child.kill();
        let _ = child.wait();
        assert!(paused.is_none(), "paused VM must not be probed");
    }

    /// `get` and `list` say `paused` while the VM process is suspended (the
    /// state stays `running`), and no longer once it is resumed.
    #[test]
    fn get_and_list_report_a_paused_vm() {
        let h = TestHarness::new();
        let mut child = if cfg!(windows) {
            let mut c = std::process::Command::new("ping");
            c.args(["-n", "30", "127.0.0.1"]);
            c
        } else {
            let mut c = std::process::Command::new("sleep");
            c.arg("30");
            c
        }
        .stdout(std::process::Stdio::null())
        .spawn()
        .unwrap();
        let pid = child.id() as i32;
        let mut s = crate::supervisor::read_current_state(&h.dir);
        s.state = crate::supervisor::SandboxState::Running;
        s.pid = Some(pid);
        crate::supervisor::write_state(&h.dir, &s);
        let ask = |req: Request| {
            let ctx = h.ctx();
            let (mut server, mut client) = pair();
            let mut reader = BufReader::new(server.try_clone().unwrap());
            handle(&mut server, &mut reader, &ctx, req, &mut None).unwrap();
            recv_resp(&mut client)
        };
        // What get and list say, once they agree. They can disagree for a
        // moment: a process another test forks while this one probes the
        // snapshot lock (`being_taken`) holds a copy of that probe's lock
        // until it has started its program.
        let seen = || {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            loop {
                let Response::Sandbox(get) = ask(Request::Get { name: "t".into() }) else {
                    panic!("not a sandbox")
                };
                let Response::List(mut list) = ask(Request::List {
                    all: true,
                    label: None,
                    limit: None,
                    cursor: None,
                }) else {
                    panic!("not a list")
                };
                let listed = list.sandboxes.remove(0);
                assert_eq!(get.state, nanosb_protocol::SandboxState::Running);
                let agree = (get.paused, get.snapshotting) == (listed.paused, listed.snapshotting);
                if (agree && !get.snapshotting) || std::time::Instant::now() > deadline {
                    assert_eq!((get.state, get.paused), (listed.state, listed.paused));
                    return get.paused;
                }
                std::thread::sleep(Duration::from_millis(10));
            }
        };
        let wait_for = |want: bool| {
            let deadline = std::time::Instant::now() + Duration::from_secs(10);
            while process_is_stopped(pid) != want && std::time::Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            seen()
        };
        let before = seen();
        let paused = {
            assert!(matches!(
                ask(Request::Pause { name: None }),
                Response::Ok { .. }
            ));
            let paused = wait_for(true);
            // Twice: one resume is still enough.
            assert!(matches!(
                ask(Request::Pause { name: None }),
                Response::Ok { .. }
            ));
            paused
        };
        let resumed = {
            assert!(matches!(
                ask(Request::Resume { name: None }),
                Response::Ok { .. }
            ));
            wait_for(false)
        };
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(
            (before, paused, resumed),
            (false, true, false),
            "pid {pid} stopped now: {}",
            process_is_stopped(pid)
        );
    }

    /// A pause or resume that did not work is not told as done.
    #[test]
    fn a_failed_pause_is_said() {
        use nanosb_protocol::ErrorCode;
        let h = TestHarness::new();
        let answer = |pid: i32, op: fn(i32) -> std::io::Result<()>| {
            let mut s = crate::supervisor::read_current_state(&h.dir);
            s.state = crate::supervisor::SandboxState::Running;
            s.pid = Some(pid);
            crate::supervisor::write_state(&h.dir, &s);
            let (mut server, mut client) = pair();
            control_vm(&mut server, &h.ctx(), op).unwrap();
            recv_resp(&mut client)
        };
        let me = std::process::id() as i32;
        assert!(matches!(answer(me, |_| Ok(())), Response::Ok { .. }));
        for (pid, code) in [(me, ErrorCode::Io), (i32::MAX - 7, ErrorCode::InvalidState)] {
            let refused = answer(pid, |_| Err(std::io::Error::other("not now")));
            let Response::Error(e) = refused else {
                panic!("{refused:?}")
            };
            assert_eq!(e.code, code, "{e}");
            assert_eq!(e.message.contains("not now"), pid == me, "{e}");
        }
    }

    /// `Capability` exactly as `nanosb-protocol` 1.0.0 shipped it (before the
    /// Docker capabilities): strict, no `#[serde(other)]`. Consumers built
    /// against it (cloud node agent, containerd shim) fail on any newer value.
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    pub(crate) enum V1Capability {
        Lifecycle,
        Exec,
        Fs,
        Logs,
        Metrics,
        Volumes,
        Secrets,
        Snapshots,
        Pause,
        Restart,
        Networking,
        Handles,
        Ephemeral,
        Signal,
        Wait,
        ExecPty,
    }

    #[derive(Debug, serde::Deserialize)]
    #[allow(dead_code)]
    pub(crate) struct V1HelloOk {
        pub protocol: String,
        pub capabilities: Vec<V1Capability>,
    }

    /// Run `serve` with `hello` and return the raw `hello_ok` line.
    fn serve_hello_line(hello: HelloRequest) -> String {
        let h = TestHarness::new();
        let ctx = h.ctx();
        let (server, client) = pair();
        let reader = BufReader::new(server.try_clone().unwrap());
        let mut line = String::new();
        std::thread::scope(|scope| {
            scope.spawn(|| serve(server, reader, &ctx, hello));
            BufReader::new(client.try_clone().unwrap())
                .read_line(&mut line)
                .unwrap();
            drop(client);
        });
        line
    }

    #[test]
    fn hello_from_v1_peer_parses_with_the_v1_capability_enum() {
        let line = serve_hello_line(HelloRequest::new("old-shim", "1.0.0"));
        let ok: V1HelloOk = serde_json::from_str(line.trim())
            .unwrap_or_else(|e| panic!("a 1.0.0 consumer must parse {line}: {e}"));
        assert_eq!(ok.protocol, "1.0.0");
    }

    #[test]
    fn hello_from_current_peer_advertises_docker() {
        let line = serve_hello_line(HelloRequest::current(nanosb_protocol::CLIENT_NAME));
        let Response::HelloOk(ok) = serde_json::from_str(line.trim()).unwrap() else {
            panic!("expected hello_ok: {line}");
        };
        assert_eq!(ok.protocol, nanosb_protocol::PROTOCOL_VERSION_MAX);
        assert!(ok.supports(Capability::Docker));
    }

    #[test]
    fn docker_capabilities_gate_bridge_on_netfilter() {
        assert_eq!(docker_capabilities(false), vec![Capability::Docker]);
        assert_eq!(
            docker_capabilities(true),
            vec![Capability::Docker, Capability::DockerBridge]
        );
    }

    #[test]
    fn capabilities_include_docker_and_never_unknown() {
        let h = TestHarness::new();
        let caps = capabilities(&h.ctx());
        assert!(caps.contains(&Capability::Docker));
        assert!(!caps.contains(&Capability::Unknown));
    }

    #[test]
    fn capabilities_are_truthful() {
        let h = TestHarness::new();
        let caps = capabilities(&h.ctx());
        for cap in [Capability::Pause, Capability::Restart, Capability::Wait] {
            assert!(caps.contains(&cap), "missing {cap:?}");
        }
        assert!(!caps.contains(&Capability::Signal));
        assert!(!caps.contains(&Capability::Snapshots));
        assert!(!caps.contains(&Capability::Images));
    }

    #[test]
    fn start_on_a_stopped_sandbox_points_at_the_helper() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Stopped, Some(0));
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        handle_start(&mut server, &ctx).unwrap();
        match recv_resp(&mut client) {
            Response::Error(e) => {
                assert_eq!(e.code, nanosb_protocol::ErrorCode::InvalidState);
                assert!(e.message.contains("through the helper"), "{e:?}");
            }
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn restart_on_a_stopped_sandbox_points_at_the_helper() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Stopped, Some(0));
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        handle_restart(&mut server, &ctx).unwrap();
        match recv_resp(&mut client) {
            Response::Error(e) => {
                assert_eq!(e.code, nanosb_protocol::ErrorCode::InvalidState);
                assert!(e.message.contains("through the helper"), "{e:?}");
            }
            other => panic!("{other:?}"),
        }
        assert!(!h.restart_requested.load(Ordering::SeqCst));
    }

    /// A restart that would delete the disk with a project's work (`fresh_rootfs`,
    /// Windows) is refused while the sandbox still runs, and it goes on.
    #[test]
    fn a_restart_that_would_lose_work_stops_nothing() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Running, None);
        let ctx = h.ctx();
        let config = runtime::SandboxConfig {
            fresh_rootfs: true,
            ..Default::default()
        };
        let config = serde_json::to_string(&config).unwrap();
        std::fs::write(ctx.sandbox_dir.join("config.json"), config).unwrap();
        std::fs::write(ctx.sandbox_dir.join("rw.ext4"), "disk").unwrap();
        let why = Err(("the disk was full".to_string(), false));
        nanosb_host::deploy::record_work(ctx.sandbox_dir, "t", why).unwrap();
        let (mut server, mut client) = pair();
        // (Without the check it waits 15 minutes for a restart.)
        handle_restart(&mut server, &ctx).unwrap();
        match recv_resp(&mut client) {
            Response::Error(e) => {
                assert_eq!(e.code, nanosb_protocol::ErrorCode::InvalidState);
                assert!(e.message.contains("fresh_rootfs"), "{e:?}");
            }
            other => panic!("{other:?}"),
        }
        assert!(!h.restart_requested.load(Ordering::SeqCst));
        let state = read_current_state(ctx.sandbox_dir).state;
        assert_eq!(state, crate::supervisor::SandboxState::Running);
    }

    #[test]
    fn kill_with_unsupported_signal_errors() {
        let h = TestHarness::new();
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        handle_kill(&mut server, &ctx, Some(99)).unwrap();
        let resp = recv_resp(&mut client);
        assert!(matches!(
            resp,
            Response::Error(e) if e.code == nanosb_protocol::ErrorCode::Unsupported
        ));
        assert!(!h.stop_requested.load(Ordering::SeqCst));
    }

    #[cfg(unix)]
    #[test]
    fn kill_with_sigterm_is_graceful() {
        let h = TestHarness::new();
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        handle_kill(&mut server, &ctx, Some(libc::SIGTERM)).unwrap();
        assert!(matches!(recv_resp(&mut client), Response::Ok { .. }));
        assert!(h.stop_requested.load(Ordering::SeqCst));
        assert!(!h.force_stop.load(Ordering::SeqCst));
    }

    /// Whoever starts the sandbox right after the answer reads that this
    /// supervisor is on its way out.
    #[test]
    fn a_stop_is_recorded_before_it_is_answered() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Running, None);
        assert!(!crate::supervisor::read_current_state(&h.dir).ending);
        let (mut server, mut client) = pair();
        ack_stop(&mut server, &h.ctx(), false).unwrap();
        assert!(matches!(recv_resp(&mut client), Response::Ok { .. }));
        assert!(crate::supervisor::read_current_state(&h.dir).ending);
    }

    #[test]
    fn kill_without_signal_force_stops() {
        let h = TestHarness::new();
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        handle_kill(&mut server, &ctx, None).unwrap();
        assert!(matches!(recv_resp(&mut client), Response::Ok { .. }));
        assert!(h.stop_requested.load(Ordering::SeqCst));
        assert!(h.force_stop.load(Ordering::SeqCst));
    }

    #[test]
    fn wait_on_already_terminal_state_returns_immediately() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Stopped, Some(137));
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        send(&mut server, &ctx.end.wait(ctx.sandbox_dir, Some(5))).unwrap();
        let resp = recv_resp(&mut client);
        assert!(matches!(
            resp,
            Response::Wait {
                exit_code: 137,
                exited_at_ms: 1234,
                state: nanosb_protocol::SandboxState::Stopped
            }
        ));
    }

    /// A sandbox that was removed has no state any more, and one that was started
    /// again has another run's: who waited still gets how this run ended.
    #[test]
    fn a_wait_does_not_depend_on_the_file() {
        use crate::supervisor::SandboxState as S;
        for again in [false, true] {
            let h = TestHarness::new();
            h.write_state(S::Running, None);
            let answer = std::thread::scope(|scope| {
                let wait = scope.spawn(|| h.end.wait(&h.dir, Some(10)));
                std::fs::remove_file(h.dir.join("state.json")).unwrap();
                if again {
                    h.write_state(S::Running, None);
                }
                std::thread::sleep(Duration::from_millis(120));
                assert!(!wait.is_finished(), "it still runs");
                h.end.is(S::Stopped, 3);
                wait.join().unwrap()
            });
            assert!(
                matches!(answer, Response::Wait { exit_code: 3, .. }),
                "{answer:?}"
            );
        }
    }

    /// A body frame that is too long is not left unanswered: the stream ends with
    /// what is wrong, its command too, and the connection serves the next request.
    #[test]
    fn a_body_frame_that_is_too_long_ends_its_stream() {
        use nanosb_platform::local::LocalListener;
        use std::io::Read;
        let long = "x".repeat(super::super::transport::MAX_REQUEST_LINE);
        let data = |kind: &str, field: &str| format!(r#"{{"type":"{kind}","{field}":"{long}"}}"#);
        for (open, frame) in [
            (
                r#"{"type":"exec_stream","command":"cat"}"#,
                data("exec_input", "data"),
            ),
            (r#"{"type":"attach"}"#, data("attach_input", "data")),
        ] {
            // (Never given back: a stream that does not end keeps its thread.)
            let h: &TestHarness = Box::leak(Box::new(TestHarness::new()));
            let listener = LocalListener::bind(&h.dir.join("exec.sock")).unwrap();
            // A guest that says nothing; its connection ends with the command.
            let (gone, ended) = std::sync::mpsc::channel();
            std::thread::spawn(move || {
                let mut all = Vec::new();
                let _ = guest_starts(&listener).read_to_end(&mut all);
                let _ = gone.send(());
            });
            let (server, client) = pair();
            let limit = Some(Duration::from_secs(10));
            client.set_read_timeout(limit).unwrap();
            client.set_write_timeout(limit).unwrap();
            std::thread::spawn(move || {
                let reader = BufReader::new(server.try_clone().unwrap());
                let hello = HelloRequest::new("test", PROTOCOL_VERSION);
                serve(server, reader, &h.ctx(), hello);
            });
            {
                let mut writer = client.try_clone().unwrap();
                let mut reader = BufReader::new(client);
                let mut next = || {
                    let mut line = String::new();
                    reader.read_line(&mut line).expect("no answer in time");
                    serde_json::from_str::<Response>(line.trim()).unwrap()
                };
                assert!(matches!(next(), Response::HelloOk(_)));
                writer.write_all(format!("{open}\n").as_bytes()).unwrap();
                assert!(matches!(next(), Response::Ok { .. }));
                writer.write_all(format!("{frame}\n").as_bytes()).unwrap();
                match next() {
                    Response::Error(e) => {
                        assert_eq!(e.code, nanosb_protocol::ErrorCode::BadRequest, "{e}");
                        assert!(e.message.contains("smaller frames"), "{e}");
                    }
                    other => panic!("{other:?}"),
                }
                writer.write_all(b"{\"type\":\"ping\"}\n").unwrap();
                assert!(matches!(next(), Response::Pong { .. }), "{open}");
            }
            if open.contains("exec") {
                let within = Duration::from_secs(5);
                ended.recv_timeout(within).expect("the command runs on");
            }
            let _ = std::fs::remove_dir_all(&h.dir);
        }
    }

    /// Metrics that come once a minute do not keep the supervisor a minute.
    #[test]
    fn metrics_end_with_the_sandbox_whatever_their_interval() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Running, None);
        let (mut server, client) = pair();
        std::thread::scope(|scope| {
            let stream = scope.spawn(|| stream_metrics(&mut server, &h.ctx(), Some(3_000)));
            std::thread::sleep(Duration::from_millis(700));
            let since = Instant::now();
            h.running.store(false, Ordering::SeqCst);
            stream.join().unwrap().unwrap();
            let took = since.elapsed();
            assert!(took < Duration::from_secs(1), "{took:?}");
        });
        let last = BufReader::new(client).lines().map_while(Result::ok);
        let last = last.take(3).last().unwrap();
        assert!(last.contains("done"), "{last}");
    }

    /// Who follows the log gets what is written while the sandbox stops, then
    /// the end.
    #[test]
    fn a_follow_ends_with_the_last_lines() {
        let h = TestHarness::new();
        std::fs::create_dir_all(h.dir.join("logs")).unwrap();
        let write = |lines: &[&str]| {
            let text: String = lines
                .iter()
                .enumerate()
                .map(|(n, l)| {
                    format!("{{\"cursor\":{n},\"source\":\"stdout\",\"data\":\"{l}\"}}\n")
                })
                .collect();
            std::fs::write(h.dir.join("logs/console.jsonl"), text).unwrap();
        };
        write(&["one"]);
        let (mut server, client) = pair();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        let mut reader = BufReader::new(client);
        let mut next = || {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            serde_json::from_str::<Response>(line.trim()).unwrap()
        };
        let data = |resp: Response| match resp {
            Response::Event(StreamEvent::Log(line)) => line.data,
            other => panic!("{other:?}"),
        };
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let spec = serde_json::from_str(r#"{"follow":true}"#).unwrap();
                handle_logs(&mut server, &h.ctx(), spec).unwrap()
            });
            assert!(matches!(next(), Response::Ok { .. }));
            assert_eq!(data(next()), "one");
            // It is told to stop, and says something before it does.
            h.running.store(false, Ordering::SeqCst);
            std::thread::sleep(Duration::from_millis(300));
            write(&["one", "bye"]);
            h.end.log.store(true, Ordering::SeqCst);
            assert_eq!(data(next()), "bye");
            assert_eq!(next(), Response::Event(StreamEvent::Done));
        });
    }

    /// After a command's last frame the connection serves the next request,
    /// however soon it comes, and drops input that was under way.
    #[test]
    fn a_command_that_ended_leaves_the_connection_usable() {
        use nanosb_platform::local::LocalListener;
        const ROUNDS: usize = 20;
        let h = TestHarness::new();
        let listener = LocalListener::bind(&h.dir.join("exec.sock")).unwrap();
        let (server, client) = pair();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        // A guest whose command ends with its first input. (Not waited for: a test
        // that fails sends it nothing more.)
        std::thread::spawn(move || {
            for _ in 0..ROUNDS {
                let mut s = guest_starts(&listener);
                assert_eq!(guest_read(&mut s)["type"], "stdin");
                guest_write(&mut s, serde_json::json!({"type": "exit", "code": 0}));
            }
        });
        std::thread::scope(|scope| {
            scope.spawn(|| {
                let reader = BufReader::new(server.try_clone().unwrap());
                let hello = HelloRequest::new("test", PROTOCOL_VERSION);
                serve(server.try_clone().unwrap(), reader, &h.ctx(), hello);
            });
            let mut writer = client.try_clone().unwrap();
            let mut reader = BufReader::new(client);
            let mut next = || {
                let mut line = String::new();
                reader.read_line(&mut line).expect("no answer in time");
                serde_json::from_str::<Response>(line.trim()).unwrap()
            };
            let mut say = |lines: &[&str]| {
                let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
                writer.write_all(text.as_bytes()).unwrap();
            };
            assert!(matches!(next(), Response::HelloOk(_)));
            let exec = r#"{"type":"exec_stream","command":"cat"}"#;
            let input = r#"{"type":"exec_input","data":"x"}"#;
            let ping = r#"{"type":"ping"}"#;
            for round in 0..ROUNDS {
                match round % 2 {
                    0 => say(&[exec, input]),
                    _ => say(&[exec, input, ping]),
                }
                // The ack of the input may be too late to be said.
                while next() != Response::Guest(GuestEvent::Exit { code: 0 }) {}
                if round % 2 == 0 {
                    say(&[input, ping]);
                }
                let answer = next();
                assert!(
                    matches!(answer, Response::Pong { .. }),
                    "{round}: {answer:?}"
                );
            }
            drop((writer, reader));
        });
    }

    /// Also input that is too long: the exit is the only last frame.
    #[test]
    fn input_that_is_too_long_and_too_late_is_not_answered() {
        use nanosb_platform::local::LocalListener;
        let h: &TestHarness = Box::leak(Box::new(TestHarness::new()));
        let listener = LocalListener::bind(&h.dir.join("exec.sock")).unwrap();
        std::thread::spawn(move || {
            let mut s = guest_starts(&listener);
            guest_write(&mut s, serde_json::json!({"type": "exit", "code": 0}));
        });
        let (server, client) = pair();
        client
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        std::thread::spawn(move || {
            let reader = BufReader::new(server.try_clone().unwrap());
            let hello = HelloRequest::new("test", PROTOCOL_VERSION);
            serve(server, reader, &h.ctx(), hello);
        });
        let mut writer = client.try_clone().unwrap();
        let mut reader = BufReader::new(client);
        let mut next = || {
            let mut line = String::new();
            reader.read_line(&mut line).expect("no answer in time");
            serde_json::from_str::<Response>(line.trim()).unwrap()
        };
        assert!(matches!(next(), Response::HelloOk(_)));
        writer
            .write_all(b"{\"type\":\"exec_stream\",\"command\":\"cat\"}\n")
            .unwrap();
        while next() != Response::Guest(GuestEvent::Exit { code: 0 }) {}
        let long = "x".repeat(super::super::transport::MAX_REQUEST_LINE);
        let (kind, data) = (r#""type": "exec_input""#, format!(r#""data": "{long}""#));
        writer
            .write_all(
                format!("{{{kind}, {data}}}\n{{{data}, {kind}}}\n{{\"type\":\"ping\"}}\n")
                    .as_bytes(),
            )
            .unwrap();
        let answer = next();
        assert!(matches!(answer, Response::Pong { .. }), "{answer:?}");
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    /// A guest that says what went wrong while the command goes on (it closed its
    /// input, say): the stream is over, so nobody reads the output any more. The
    /// command ends with it, and the connection serves the next request.
    #[test]
    fn a_command_ends_with_the_error_that_ends_its_stream() {
        use nanosb_platform::local::LocalListener;
        let h: &TestHarness = Box::leak(Box::new(TestHarness::new()));
        let listener = LocalListener::bind(&h.dir.join("exec.sock")).unwrap();
        let (server, client) = pair();
        let limit = Some(Duration::from_secs(5));
        client.set_read_timeout(limit).unwrap();
        std::thread::spawn(move || {
            let reader = BufReader::new(server.try_clone().unwrap());
            let hello = HelloRequest::new("test", PROTOCOL_VERSION);
            serve(server, reader, &h.ctx(), hello);
        });
        let mut writer = client.try_clone().unwrap();
        writer
            .write_all(b"{\"type\":\"exec_stream\",\"command\":\"cat\"}\n")
            .unwrap();
        let mut guest = guest_starts(&listener);
        // More than the connection holds: the supervisor is stuck with it.
        let input = serde_json::json!({"type": "exec_input", "data": "x".repeat(4 << 20)});
        writer.write_all(format!("{input}\n").as_bytes()).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        let (gone, ended) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let error = serde_json::json!({"type": "error", "message": "Broken pipe"});
            guest_write(&mut guest, error);
            let said = serde_json::json!({"type": "stdout", "data": "y"}).to_string();
            let said = [&(said.len() as u32).to_le_bytes(), said.as_bytes()].concat();
            while guest.write_all(&said).is_ok() {}
            let _ = gone.send(());
        });
        let mut reader = BufReader::new(client);
        let mut next = || {
            let mut line = String::new();
            reader.read_line(&mut line).expect("no answer in time");
            serde_json::from_str::<Response>(line.trim()).unwrap()
        };
        assert!(matches!(next(), Response::HelloOk(_)));
        assert!(matches!(next(), Response::Ok { .. }));
        let last = next();
        assert!(
            matches!(last, Response::Guest(GuestEvent::Error { .. })),
            "{last:?}"
        );
        writer.write_all(b"{\"type\":\"ping\"}\n").unwrap();
        assert!(matches!(next(), Response::Pong { .. }));
        let within = Duration::from_secs(5);
        ended.recv_timeout(within).expect("the command goes on");
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    /// The same with output that the client did not read either (a terminal echoes):
    /// the output ends first then. libkrun waits for who reads it, and with it the
    /// whole sandbox.
    #[test]
    fn a_command_ends_when_its_client_leaves_behind_unread_output() {
        use nanosb_platform::local::LocalListener;
        let h: &TestHarness = Box::leak(Box::new(TestHarness::new()));
        let listener = LocalListener::bind(&h.dir.join("exec.sock")).unwrap();
        let (server, client) = pair();
        let (over, served) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(server.try_clone().unwrap());
            let hello = HelloRequest::new("test", PROTOCOL_VERSION);
            serve(server, reader, &h.ctx(), hello);
            let _ = over.send("the supervisor");
        });
        let mut writer = client.try_clone().unwrap();
        writer
            .write_all(b"{\"type\":\"exec_stream\",\"command\":\"cat\"}\n")
            .unwrap();
        // A guest that reads nothing, and writes until its connection ends once the
        // supervisor is stuck with the input.
        let (stuck, go) = std::sync::mpsc::channel::<()>();
        let mut guest = guest_starts(&listener);
        let said = serde_json::json!({"type": "stdout", "data": "x".repeat(1000)}).to_string();
        let said = [&(said.len() as u32).to_le_bytes(), said.as_bytes()].concat();
        std::thread::spawn(move || {
            let _ = go.recv();
            while guest.write_all(&said).is_ok() {}
        });
        let data = "x".repeat(1000);
        let input = serde_json::json!({"type": "exec_input", "data": data}).to_string() + "\n";
        let limit = Some(Duration::from_millis(500));
        writer.set_write_timeout(limit).unwrap();
        while writer.write_all(input.as_bytes()).is_ok() {}
        stuck.send(()).unwrap();
        std::thread::sleep(Duration::from_millis(500));
        drop((writer, client));
        let within = Duration::from_secs(5);
        served.recv_timeout(within).expect("the command goes on");
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    /// A client that leaves behind input that its command does not take, on the
    /// sandbox's own socket: the command's connection ends, though the supervisor
    /// still writes to it and the client's end is behind what was not read.
    #[test]
    fn a_command_ends_when_its_client_leaves_behind_unread_input() {
        use nanosb_platform::local::LocalListener;
        let h: &TestHarness = Box::leak(Box::new(TestHarness::new()));
        let listener = LocalListener::bind(&h.dir.join("exec.sock")).unwrap();
        let (server, client) = pair();
        let (over, served) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let reader = BufReader::new(server.try_clone().unwrap());
            let hello = HelloRequest::new("test", PROTOCOL_VERSION);
            serve(server, reader, &h.ctx(), hello);
            let _ = over.send(());
        });
        let mut writer = client.try_clone().unwrap();
        writer
            .write_all(b"{\"type\":\"exec_stream\",\"command\":\"cat\"}\n")
            .unwrap();
        // A guest that reads nothing.
        let guest = guest_starts(&listener);
        // It is asked once, on a connection of its own, to end the command.
        let asked = std::sync::Arc::new(AtomicU64::new(0));
        let count = asked.clone();
        std::thread::spawn(move || {
            let mut kept = Vec::new();
            while let Ok(s) = listener.accept() {
                count.fetch_add(1, Ordering::SeqCst);
                kept.push(s);
            }
        });
        let data = "x".repeat(1000);
        let input = serde_json::json!({"type": "exec_input", "data": data}).to_string() + "\n";
        let limit = Some(Duration::from_millis(500));
        writer.set_write_timeout(limit).unwrap();
        while writer.write_all(input.as_bytes()).is_ok() {}
        drop((writer, client));
        let within = Duration::from_secs(5);
        served.recv_timeout(within).expect("the command goes on");
        assert_eq!(asked.load(Ordering::SeqCst), 1);
        drop(guest);
        let _ = std::fs::remove_dir_all(&h.dir);
    }

    #[test]
    fn wait_times_out_when_not_terminal() {
        let h = TestHarness::new();
        h.write_state(crate::supervisor::SandboxState::Running, None);
        let ctx = h.ctx();
        let (mut server, mut client) = pair();
        send(&mut server, &ctx.end.wait(ctx.sandbox_dir, Some(1))).unwrap();
        let resp = recv_resp(&mut client);
        assert!(matches!(
            resp,
            Response::Error(e) if e.code == nanosb_protocol::ErrorCode::Timeout
        ));
    }

    #[test]
    fn jsonl_logs_preserve_per_line_source() {
        let dir = std::env::temp_dir().join(format!("nsb-logsrc-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("console.jsonl");
        std::fs::write(
            &path,
            "{\"cursor\":0,\"source\":\"stdout\",\"data\":\"out\"}\n\
             {\"cursor\":1,\"source\":\"stderr\",\"data\":\"err\"}\n",
        )
        .unwrap();
        let logs = read_jsonl_logs(&path);
        assert_eq!(logs.len(), 2);
        assert_eq!(logs[0].source, LogSource::Stdout);
        assert_eq!(logs[1].source, LogSource::Stderr);
        assert_eq!(logs[1].data, "err");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn log_source_name_roundtrips() {
        for s in [
            LogSource::Stdout,
            LogSource::Stderr,
            LogSource::Pty,
            LogSource::System,
        ] {
            assert_eq!(log_source_from_name(log_source_name(s)), s);
        }
    }

    #[test]
    fn apply_modify_writes_mutable_fields() {
        let dir = std::env::temp_dir().join(format!("nsb-modify-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join("config.json"),
            r#"{"name":"t","image":"alpine","labels":{"a":"1"}}"#,
        )
        .unwrap();

        let mut spec = ModifySpec {
            idle_timeout_secs: Some(120),
            max_duration_secs: Some(3600),
            ..Default::default()
        };
        spec.labels.insert("b".to_string(), "2".to_string());
        apply_modify(&dir, &spec).unwrap();

        let cfg: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap())
                .unwrap();
        assert_eq!(cfg["idle_timeout_secs"], 120);
        assert_eq!(cfg["max_duration_secs"], 3600);
        assert_eq!(cfg["labels"]["a"], "1");
        assert_eq!(cfg["labels"]["b"], "2");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_modify_preserves_other_fields() {
        let dir = std::env::temp_dir().join(format!("nsb-modify2-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        std::fs::write(
            dir.join("config.json"),
            r#"{"name":"t","image":"alpine","cpus":2}"#,
        )
        .unwrap();

        let mut spec = ModifySpec::default();
        spec.labels.insert("env".to_string(), "prod".to_string());
        apply_modify(&dir, &spec).unwrap();

        let cfg: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(dir.join("config.json")).unwrap())
                .unwrap();
        assert_eq!(cfg["name"], "t");
        assert_eq!(cfg["image"], "alpine");
        assert_eq!(cfg["cpus"], 2);
        assert_eq!(cfg["labels"]["env"], "prod");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn fs_write_stream_streams_chunks_to_guest() {
        use nanosb_platform::local::LocalListener;
        use std::io::{Read, Write};

        let dir = std::env::temp_dir().join(format!("nsb-fsws-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);

        // Fake guest exec agent on the sandbox's exec socket.
        let exec_sock = dir.join("exec.sock");
        let listener = LocalListener::bind(&exec_sock).unwrap();
        let agent = std::thread::spawn(move || {
            let mut s = listener.accept().unwrap();
            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut buf).unwrap();
            let open: serde_json::Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(open["type"], "fs_write_stream_open");
            assert_eq!(open["path"], "/tmp/guest.bin");
            let resp = serde_json::to_vec(&serde_json::json!({"type":"ok"})).unwrap();
            s.write_all(&(resp.len() as u32).to_le_bytes()).unwrap();
            s.write_all(&resp).unwrap();
            s.flush().unwrap();

            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut buf).unwrap();
            let chunk: serde_json::Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(chunk["type"], "fs_write_chunk");
            let data =
                nanosb_protocol::base64_decode(chunk["data_base64"].as_str().unwrap()).unwrap();
            assert_eq!(data, b"hello ");
            let resp = serde_json::to_vec(&serde_json::json!({"type":"ok"})).unwrap();
            s.write_all(&(resp.len() as u32).to_le_bytes()).unwrap();
            s.write_all(&resp).unwrap();
            s.flush().unwrap();

            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut buf).unwrap();
            let chunk: serde_json::Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(chunk["type"], "fs_write_chunk");
            let data =
                nanosb_protocol::base64_decode(chunk["data_base64"].as_str().unwrap()).unwrap();
            assert_eq!(data, b"world");
            let resp = serde_json::to_vec(&serde_json::json!({"type":"ok"})).unwrap();
            s.write_all(&(resp.len() as u32).to_le_bytes()).unwrap();
            s.write_all(&resp).unwrap();
            s.flush().unwrap();

            let mut len = [0u8; 4];
            s.read_exact(&mut len).unwrap();
            let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
            s.read_exact(&mut buf).unwrap();
            let close: serde_json::Value = serde_json::from_slice(&buf).unwrap();
            assert_eq!(close["type"], "fs_write_close");
            let resp = serde_json::to_vec(&serde_json::json!({"type":"ok"})).unwrap();
            s.write_all(&(resp.len() as u32).to_le_bytes()).unwrap();
            s.write_all(&resp).unwrap();
            s.flush().unwrap();
        });

        let scrollback = Arc::new(Mutex::new(ScrollbackRing::new(1024)));
        let subscribers: Subscribers = Arc::new(Mutex::new(Vec::new()));
        let (_, stdin_writer) = std::io::pipe().unwrap();
        let stop_requested = AtomicBool::new(false);
        let force_stop = AtomicBool::new(false);
        let running = AtomicBool::new(true);
        let next_subscriber_id = Arc::new(AtomicU64::new(0));
        let secrets = SecretStore::new();
        let volumes = VolumeRegistry::with_root(dir.join("volumes"));
        let exec_session = Mutex::new(None::<ExecHandle>);
        let end = crate::supervisor::End::default();
        let restart_requested = AtomicBool::new(false);
        let restart_reply: Mutex<Option<std::sync::mpsc::Sender<std::result::Result<(), String>>>> =
            Mutex::new(None);
        let ctx = Ctx {
            sandbox_dir: &dir,
            sandbox_name: "t",
            started_at: "now",
            config_hash: "hash",
            scrollback: &scrollback,
            subscribers: &subscribers,
            stdin_writer: Arc::new(Mutex::new(stdin_writer)),
            stop_requested: &stop_requested,
            force_stop: &force_stop,
            running: &running,
            next_subscriber_id: &next_subscriber_id,
            secrets: &secrets,
            volumes: &volumes,
            exec_session: &exec_session,
            end: &end,
            owed: &crate::supervisor::owed::Owed::accepted(),
            restart_requested: &restart_requested,
            restart_reply: &restart_reply,
        };

        let (server, client) = pair();
        let server_clone = server.try_clone().unwrap();
        let reader = BufReader::new(server_clone);
        let hello_server = HelloRequest::new("test", PROTOCOL_VERSION);

        let mut client = client;
        let mut client_reader = BufReader::new(client.try_clone().unwrap());
        let mut line = String::new();
        let send_req = |client: &mut LocalStream, req: &Request| {
            client
                .write_all(serde_json::to_string(req).unwrap().as_bytes())
                .unwrap();
            client.write_all(b"\n").unwrap();
            client.flush().unwrap();
        };
        let recv_resp =
            |client_reader: &mut BufReader<LocalStream>, line: &mut String| -> Response {
                line.clear();
                client_reader.read_line(line).unwrap();
                serde_json::from_str(line.trim()).unwrap()
            };

        std::thread::scope(|scope| {
            scope.spawn(move || {
                serve(server, reader, &ctx, hello_server);
            });

            // `serve` answers the handshake immediately (the caller consumed
            // the hello frame), so the client only reads the HelloOk.
            assert!(matches!(
                recv_resp(&mut client_reader, &mut line),
                Response::HelloOk(_)
            ));

            send_req(
                &mut client,
                &Request::FsWriteStream(FsWriteStreamSpec {
                    name: None,
                    path: "/tmp/guest.bin".to_string(),
                    append: false,
                    mode: None,
                    workload_user: false,
                }),
            );
            assert!(matches!(
                recv_resp(&mut client_reader, &mut line),
                Response::Ok { .. }
            ));

            send_req(
                &mut client,
                &Request::FsData {
                    data_base64: nanosb_protocol::base64_encode(b"hello "),
                    eof: false,
                },
            );
            assert!(matches!(
                recv_resp(&mut client_reader, &mut line),
                Response::Ok { .. }
            ));

            send_req(
                &mut client,
                &Request::FsData {
                    data_base64: nanosb_protocol::base64_encode(b"world"),
                    eof: true,
                },
            );
            assert!(matches!(
                recv_resp(&mut client_reader, &mut line),
                Response::Ok { .. }
            ));

            drop(client);
            drop(client_reader);
        });
        agent.join().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
