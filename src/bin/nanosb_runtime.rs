//! `nanosb-runtime` — the slim protocol helper.
//!
//! A long-lived daemon that owns the sandbox control plane. It listens on a
//! Unix socket (`$HOME/.nanosandbox/helper.sock` by default) and serves the
//! `nanosb-protocol` verb set. Control-plane verbs (create/list/get/remove/…)
//! are handled here directly; sandbox-scoped verbs (exec/fs/logs/attach) are
//! served by that sandbox's supervisor over its own control socket, which this
//! daemon proxies verbatim.

use std::io::BufReader;
use std::path::{Path, PathBuf};

use nanosb_platform::local::{LocalListener, LocalStream};
use nanosb_platform::sys;

use nanosb_protocol::{
    read_message, write_message, Capability, ErrorCode, HelloResponse, ProtocolError, Request,
    Response, SandboxInfo, SandboxList,
};

const HELPER_VERSION: &str = env!("CARGO_PKG_VERSION");

fn send(writer: &mut LocalStream, resp: &Response) -> anyhow::Result<()> {
    write_message(writer, resp)?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();

    #[cfg(unix)]
    if args.get(1).map(String::as_str) == Some("internal-boot-vm") {
        sandbox::handle_boot_vm_subprocess();
    }
    // Windows: the WHP driver re-launches this executable as the VM boot
    // subprocess (`--spec <run dir>\vm-spec.json`).
    #[cfg(windows)]
    if runtime::runtime::is_boot_vm_subprocess() {
        runtime::runtime::handle_boot_vm_subprocess();
    }

    if args.get(1).map(String::as_str) == Some("__supervise") {
        let sandbox_name = args
            .get(2)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("__supervise requires sandbox_name"))?;
        let config_json = args
            .get(3)
            .cloned()
            .ok_or_else(|| anyhow::anyhow!("__supervise requires config_json"))?;
        let extra_mounts_json =
            named_arg(&args, "--extra-mounts-json").unwrap_or_else(|| "[]".into());
        let timeout_secs = named_arg(&args, "--timeout-secs")
            .and_then(|s| s.parse().ok())
            .unwrap_or(3600);
        let foreground = args.iter().any(|a| a == "--foreground");
        nanosb_cli::supervisor::run_supervisor(nanosb_cli::supervisor::SuperviseArgs {
            sandbox_name,
            config_json,
            extra_mounts_json,
            timeout_secs,
            foreground,
        });
    }

    let socket = if let Some(path) = named_arg(&args, "--socket") {
        PathBuf::from(path)
    } else {
        match args.get(1).map(String::as_str) {
            Some("serve") | None => helper_socket(),
            Some(other) => {
                eprintln!("nanosb-runtime: unknown command '{other}'");
                eprintln!("usage: nanosb-runtime serve [--socket PATH]");
                std::process::exit(2);
            }
        }
    };
    serve(&socket)
}

fn named_arg(args: &[String], name: &str) -> Option<String> {
    args.iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1).cloned())
}

fn helper_socket() -> PathBuf {
    sys::nanosb_home().join(nanosb_protocol::HELPER_SOCKET_FILE)
}

fn sandboxes_dir() -> PathBuf {
    sys::nanosb_home().join("sandboxes")
}

fn capabilities() -> Vec<Capability> {
    let mut all = vec![
        Capability::Lifecycle,
        Capability::Exec,
        Capability::Fs,
        Capability::Logs,
        Capability::Metrics,
        Capability::Networking,
        Capability::Handles,
        Capability::Ephemeral,
        Capability::Secrets,
        Capability::Volumes,
        Capability::Snapshots,
        Capability::Pause,
        Capability::Restart,
        Capability::Wait,
    ];
    all.extend(nanosb_cli::supervisor::proto::docker_capabilities(
        runtime::firmware::docker_netfilter_supported(),
    ));
    all.push(Capability::ActivityHost);
    if runtime::firmware::activity_audit_supported() {
        all.push(Capability::ActivityAudit);
    }
    // Without a VM driver (a Windows host without WHP support files) no
    // sandbox can be created or run, so only capabilities whose verbs the
    // helper serves locally are advertised: lifecycle (list/get/ping;
    // create/start answer `unsupported`), handles (labelled, paginated
    // list/get) and wait (answered from the on-disk state). Volume verbs are
    // served by a sandbox's supervisor, as on Unix, so they need a driver.
    if cfg!(unix) || driver_unavailable().is_none() {
        all
    } else {
        all.into_iter()
            .filter(|c| {
                matches!(
                    c,
                    Capability::Lifecycle | Capability::Handles | Capability::Wait
                )
            })
            .collect()
    }
}

/// `Some(unsupported)` when this platform has no VM driver, so verbs that boot
/// or snapshot a VM cannot be served. Unix always has libkrun; probing it here
/// would initialise the driver in the helper, so only non-Unix asks.
fn driver_unavailable() -> Option<ProtocolError> {
    #[cfg(unix)]
    {
        None
    }
    #[cfg(not(unix))]
    {
        let rt = match tokio::runtime::Builder::new_current_thread().build() {
            Ok(rt) => rt,
            Err(e) => return Some(ProtocolError::internal(format!("tokio runtime: {e}"))),
        };
        rt.block_on(runtime::runtime::detect_driver())
            .err()
            .map(|e| ProtocolError::unsupported(e.to_string()))
    }
}

/// Answer a `hello`: negotiate the protocol and advertise the capabilities it
/// allows (no `docker`/`docker_bridge` for a 1.0.0-only peer).
fn hello_response(hello: &nanosb_protocol::HelloRequest) -> Response {
    match hello.negotiate() {
        Some(protocol) => Response::HelloOk(HelloResponse {
            protocol: protocol.to_string(),
            helper_version: HELPER_VERSION.to_string(),
            capabilities: nanosb_protocol::capabilities_for(protocol, capabilities()),
        }),
        None => Response::Error(ProtocolError::new(
            ErrorCode::IncompatibleVersion,
            format!(
                "client range {}..{} incompatible",
                hello.protocol_min, hello.protocol_max
            ),
        )),
    }
}

fn serve(socket: &Path) -> anyhow::Result<()> {
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // `bind` replaces a stale endpoint and restricts it to the current user.
    let listener = LocalListener::bind(socket)?;
    eprintln!("nanosb-runtime: listening on {}", socket.display());
    for conn in listener.incoming() {
        match conn {
            Ok(stream) => {
                std::thread::spawn(move || {
                    if let Err(e) = handle(stream) {
                        eprintln!("nanosb-runtime: connection error: {e}");
                    }
                });
            }
            Err(e) => {
                eprintln!("nanosb-runtime: accept error: {e}");
                // Back off so a persistent accept failure cannot spin a core.
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
    }
    Ok(())
}

fn handle(stream: LocalStream) -> anyhow::Result<()> {
    let mut writer = stream.try_clone()?;
    let mut reader = BufReader::new(stream);
    let mut scratch = String::new();

    loop {
        let req: Request = match read_message(&mut reader, &mut scratch) {
            Ok(Some(r)) => r,
            Ok(None) => return Ok(()),
            Err(e) => {
                let _ = write_message(&mut writer, &Response::Error(e));
                return Ok(());
            }
        };

        if let Request::Hello(hello) = req {
            let resp = hello_response(&hello);
            let refused = matches!(resp, Response::Error(_));
            write_message(&mut writer, &resp)?;
            if refused {
                return Ok(());
            }
            continue;
        }

        if let Err(e) = dispatch(&mut writer, req) {
            let _ = write_message(
                &mut writer,
                &Response::Error(ProtocolError::internal(e.to_string())),
            );
        }
    }
}

fn map_host_state(s: nanosb_cli::supervisor::SandboxState) -> nanosb_protocol::SandboxState {
    use nanosb_cli::supervisor::SandboxState as H;
    use nanosb_protocol::SandboxState as P;
    match s {
        H::Starting => P::Starting,
        H::Running => P::Running,
        H::Stopped => P::Stopped,
        H::Error => P::Error,
    }
}

fn start_or_restart(writer: &mut LocalStream, name: String, restart: bool) -> anyhow::Result<()> {
    use nanosb_cli::supervisor::client::SupervisorClient;
    let client = SupervisorClient::new(&name);
    // A supervisor that is shutting down keeps accepting on its endpoint but
    // answers nothing (its accept thread outlives the VM). One that does not
    // answer a ping is on its way out: wait for it to go, then boot afresh
    // instead of proxying into it.
    if client.is_running() && client.ping().is_err() {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        while client.is_running() && client.ping().is_err() && std::time::Instant::now() < deadline
        {
            std::thread::sleep(std::time::Duration::from_millis(200));
        }
        if client.ping().is_err() {
            let _ = std::fs::remove_file(client.control_socket_path());
        }
    }
    if client.is_running() {
        let req = if restart {
            Request::Restart { name: None }
        } else {
            Request::Start { name: None }
        };
        return proxy(writer, name, req);
    }
    match nanosb_cli::deploy::restart_sandbox(&name, false, 60) {
        Ok(()) => send(
            writer,
            &Response::Ok {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Err(e) => send(
            writer,
            &Response::Error(nanosb_protocol::ProtocolError::invalid_state(format!(
                "{e}"
            ))),
        ),
    }
}

fn dispatch(writer: &mut LocalStream, req: Request) -> anyhow::Result<()> {
    use nanosb_cli::supervisor::client::SupervisorClient;
    if needs_driver(&req) {
        if let Some(err) = driver_unavailable() {
            return send(writer, &Response::Error(err));
        }
    }
    match req {
        Request::Hello(_) => Ok(()),
        Request::Ping => send(
            writer,
            &Response::Pong {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Request::List {
            all,
            limit,
            cursor,
            label,
        } => {
            let (sandboxes, next_cursor) =
                list_sandboxes(all, label.as_deref(), limit, cursor.as_deref());
            send(
                writer,
                &Response::List(SandboxList {
                    sandboxes,
                    next_cursor,
                }),
            )
        }
        Request::Get { name } => match sandbox_info(&name) {
            Some(info) => send(writer, &Response::Sandbox(info)),
            None => send(writer, &Response::Error(not_found(&name))),
        },
        Request::Create(spec) => create(writer, spec.spec),
        Request::Start { name } => start_or_restart(writer, require_name(name)?, false),
        Request::Restart { name } => start_or_restart(writer, require_name(name)?, true),
        Request::Status { name } => {
            let name = require_name(name)?;
            let client = SupervisorClient::new(&name);
            if client.is_running() {
                proxy(writer, name, Request::Status { name: None })
            } else {
                match client.read_state() {
                    Some(st) => send(
                        writer,
                        &Response::Status {
                            state: map_host_state(st.state),
                            pid: st.pid,
                            exit_code: st.exit_code,
                            started_at: Some(st.started_at),
                            config_hash: Some(st.config_hash),
                            // The VM is not running, so there is no guest daemon.
                            docker: None,
                        },
                    ),
                    None => send(writer, &Response::Error(not_found(&name))),
                }
            }
        }
        Request::Wait { name, timeout_secs } => {
            let name = require_name(name)?;
            let client = SupervisorClient::new(&name);
            if client.is_running() {
                proxy(
                    writer,
                    name,
                    Request::Wait {
                        name: None,
                        timeout_secs,
                    },
                )
            } else {
                match client.read_state() {
                    Some(st) => send(
                        writer,
                        &Response::Wait {
                            exit_code: st.exit_code.unwrap_or(0),
                            exited_at_ms: st.exited_at_ms.unwrap_or(0),
                            state: map_host_state(st.state),
                        },
                    ),
                    None => send(writer, &Response::Error(not_found(&name))),
                }
            }
        }
        Request::Stop { name, force } => proxy(
            writer,
            require_name(name)?,
            Request::Stop { name: None, force },
        ),
        Request::Kill { name, signal } => proxy(
            writer,
            require_name(name)?,
            Request::Kill { name: None, signal },
        ),
        Request::Drain { name } => {
            proxy(writer, require_name(name)?, Request::Drain { name: None })
        }
        Request::Touch { name } => {
            proxy(writer, require_name(name)?, Request::Touch { name: None })
        }
        Request::Pause { name } => {
            proxy(writer, require_name(name)?, Request::Pause { name: None })
        }
        Request::Resume { name } => {
            proxy(writer, require_name(name)?, Request::Resume { name: None })
        }
        Request::Modify { name, spec } => proxy(
            writer,
            require_name(name)?,
            Request::Modify { name: None, spec },
        ),
        Request::Remove { name, force } => remove_sandbox(writer, &require_name(name)?, force),
        Request::Exec(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::Exec(s))
        }
        Request::ExecStream(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::ExecStream(s))
        }
        Request::ExecDefault(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::ExecDefault(s))
        }
        Request::Shell(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::Shell(s))
        }
        Request::Attach { name } => {
            proxy(writer, require_name(name)?, Request::Attach { name: None })
        }
        Request::AttachDefault { name } => proxy(
            writer,
            require_name(name)?,
            Request::AttachDefault { name: None },
        ),
        Request::Logs(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::Logs(s))
        }
        // Read from disk: works for a stopped sandbox too.
        Request::Activity(s) => {
            let n = require_name(s.name.clone())?;
            match activity_dir(&sandboxes_dir(), &n) {
                Ok(dir) => send(
                    writer,
                    &nanosb_cli::supervisor::proto::activity_page(&dir, &s),
                ),
                Err(e) => send(writer, &Response::Error(e)),
            }
        }
        Request::ActivityStream(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::ActivityStream(s))
        }
        Request::Metrics { name } => {
            proxy(writer, require_name(name)?, Request::Metrics { name: None })
        }
        Request::MetricsStream { name, interval_ms } => proxy(
            writer,
            require_name(name)?,
            Request::MetricsStream {
                name: None,
                interval_ms,
            },
        ),
        Request::FsRead(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsRead(s))
        }
        Request::FsReadToString(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsReadToString(s))
        }
        Request::FsWrite(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsWrite(s))
        }
        Request::FsWriteStream(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsWriteStream(s))
        }
        Request::FsList(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsList(s))
        }
        Request::FsStat(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsStat(s))
        }
        Request::FsExists(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsExists(s))
        }
        Request::FsMkdir(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsMkdir(s))
        }
        Request::FsRemove(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsRemove(s))
        }
        Request::FsRemoveDir(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsRemoveDir(s))
        }
        Request::FsCopy(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsCopy(s))
        }
        Request::FsRename(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsRename(s))
        }
        Request::FsCopyFromHost(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsCopyFromHost(s))
        }
        Request::FsCopyToHost(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::FsCopyToHost(s))
        }
        Request::SecretSet(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::SecretSet(s))
        }
        Request::SecretList { name } => proxy(
            writer,
            require_name(name)?,
            Request::SecretList { name: None },
        ),
        Request::SecretRemove(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::SecretRemove(s))
        }
        Request::VolumeCreate(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::VolumeCreate(s))
        }
        Request::VolumeList { name } => proxy(
            writer,
            require_name(name)?,
            Request::VolumeList { name: None },
        ),
        Request::VolumeGet(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::VolumeGet(s))
        }
        Request::VolumeRemove(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::VolumeRemove(s))
        }
        Request::MountAdd(mut s) => {
            let n = require_name(s.name.clone())?;
            s.name = None;
            proxy(writer, n, Request::MountAdd(s))
        }
        Request::SnapshotCreate(spec) => snapshot_create(writer, spec),
        Request::SnapshotList => snapshot_list(writer),
        Request::SnapshotRemove { snapshot } => snapshot_remove(writer, &snapshot),
        Request::SnapshotRestore(spec) | Request::SnapshotFork(spec) => {
            snapshot_materialize(writer, spec)
        }
        other => send(
            writer,
            &Response::Error(ProtocolError::unsupported(format!(
                "helper does not serve {other:?}"
            ))),
        ),
    }
}

/// Verbs that can only succeed with a VM: ones the helper serves by booting or
/// snapshotting a VM itself, and proxied ones that act on a running guest
/// (exec, attach, pause/resume, guest fs, metrics, hot mounts). Proxied verbs
/// that are meaningful without a VM (stop, kill, status, wait, logs, secrets,
/// volumes, …) are not listed.
fn needs_driver(req: &Request) -> bool {
    matches!(
        req,
        Request::Create(_)
            | Request::Start { .. }
            | Request::Restart { .. }
            | Request::SnapshotCreate(_)
            | Request::SnapshotRestore(_)
            | Request::SnapshotFork(_)
            | Request::Exec(_)
            | Request::ExecStream(_)
            | Request::ExecDefault(_)
            | Request::Shell(_)
            | Request::Attach { .. }
            | Request::AttachDefault { .. }
            | Request::Pause { .. }
            | Request::Resume { .. }
            | Request::FsRead(_)
            | Request::FsReadToString(_)
            | Request::FsWrite(_)
            | Request::FsWriteStream(_)
            | Request::FsList(_)
            | Request::FsStat(_)
            | Request::FsExists(_)
            | Request::FsMkdir(_)
            | Request::FsRemove(_)
            | Request::FsRemoveDir(_)
            | Request::FsCopy(_)
            | Request::FsRename(_)
            | Request::FsCopyFromHost(_)
            | Request::FsCopyToHost(_)
            | Request::Metrics { .. }
            | Request::MetricsStream { .. }
            | Request::MountAdd(_)
    )
}

/// Fail-closed OCI security-context check (Epic 9 C6 / #162): name the first
/// security-sensitive field this build cannot enforce in-guest, if any.
fn security_rejection(spec: &nanosb_protocol::SandboxSpec) -> Option<ProtocolError> {
    spec.security
        .as_ref()
        .and_then(|s| s.unenforced_field())
        .map(|field| {
            ProtocolError::unsupported(format!(
                "security context field '{field}' is unsupported: this build enforces no in-guest security context"
            ))
        })
}

fn create(writer: &mut LocalStream, spec: nanosb_protocol::SandboxSpec) -> anyhow::Result<()> {
    // This handler is the single central entry point where a protocol
    // `SandboxSpec` becomes a boot; the CLI/supervisor create path
    // (`cmd_run_next`/`cmd_apply`, `deploy_plan_for`) builds a
    // `runtime::config::SandboxConfig` directly and has no `SandboxSpec` surface.
    if let Some(err) = security_rejection(&spec) {
        return send(writer, &Response::Error(err));
    }
    let name = match spec.name.clone() {
        Some(n) => n,
        None => {
            return send(
                writer,
                &Response::Error(ProtocolError::bad_request("spec.name is required")),
            )
        }
    };
    let dir = sandboxes_dir().join(&name);
    if dir.join(nanosb_protocol::STATE_FILE).exists() {
        if !spec.replace {
            return send(
                writer,
                &Response::Error(ProtocolError::invalid_state(format!(
                    "sandbox '{name}' already exists (set replace=true)"
                ))),
            );
        }
        stop_sandbox(&name);
        let _ = nanosb_host::supervisor::remove_sandbox_dir(&dir);
    }
    nanosb_cli::helper::create_sandbox(&spec)?;
    send(
        writer,
        &Response::Ok {
            version: HELPER_VERSION.to_string(),
        },
    )
}

/// The sandbox directory a name refers to, refusing anything that is not one
/// path component (the name comes from a client).
fn activity_dir(root: &std::path::Path, name: &str) -> Result<PathBuf, ProtocolError> {
    if name.is_empty() || name == "." || name == ".." || name.contains(['/', '\\', '\0']) {
        return Err(ProtocolError::bad_request(format!(
            "invalid sandbox name {name:?}"
        )));
    }
    let dir = root.join(name);
    if dir.is_dir() {
        Ok(dir)
    } else {
        Err(not_found(name))
    }
}

fn require_name(name: Option<String>) -> anyhow::Result<String> {
    name.ok_or_else(|| anyhow::anyhow!("sandbox name is required for this verb"))
}

fn not_found(name: &str) -> ProtocolError {
    ProtocolError::not_found(format!("sandbox '{name}' does not exist"))
}

fn snapshot_create(
    writer: &mut LocalStream,
    spec: nanosb_protocol::SnapshotCreateSpec,
) -> anyhow::Result<()> {
    let store = nanosb_cli::supervisor::snapshots::SnapshotStore::new();
    let name = require_name(spec.name.clone())?;
    let dir = sandboxes_dir().join(&name);
    if !dir.exists() {
        return send(writer, &Response::Error(not_found(&name)));
    }
    // Disk mode: the sandbox's writes live on its disk (`rw.ext4`); flush
    // the guest's page cache first so a running sandbox's disk is consistent
    // on the host (best effort; a stopped one has no channel).
    let exec_sock = dir.join("exec.sock");
    if dir.join("rw.ext4").exists() && exec_sock.exists() {
        let client = runtime::exec::ExecClient::new(&exec_sock)
            .with_io_timeout(std::time::Duration::from_secs(10));
        let _ = client.exec("sync", &[]);
    }
    let image = std::fs::read_to_string(dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str::<serde_json::Value>(&s).ok())
        .and_then(|v| v.get("image").and_then(|i| i.as_str()).map(String::from));
    match store.create(&dir, &name, image, spec.dest) {
        Ok(info) => send(writer, &Response::Snapshot(info)),
        Err(e) => send(writer, &Response::Error(e.to_protocol())),
    }
}

fn snapshot_list(writer: &mut LocalStream) -> anyhow::Result<()> {
    let store = nanosb_cli::supervisor::snapshots::SnapshotStore::new();
    send(
        writer,
        &Response::Snapshots {
            snapshots: store.list(),
        },
    )
}

fn snapshot_remove(writer: &mut LocalStream, id: &str) -> anyhow::Result<()> {
    let store = nanosb_cli::supervisor::snapshots::SnapshotStore::new();
    match store.remove(id) {
        Ok(()) => send(
            writer,
            &Response::Ok {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Err(e) => send(writer, &Response::Error(e.to_protocol())),
    }
}

fn snapshot_materialize(
    writer: &mut LocalStream,
    spec: nanosb_protocol::SnapshotRestoreSpec,
) -> anyhow::Result<()> {
    let store = nanosb_cli::supervisor::snapshots::SnapshotStore::new();
    let new_dir = sandboxes_dir().join(&spec.name);
    match store.materialize(&spec.snapshot, &spec.name, &new_dir) {
        Ok(info) => {
            rebind_restored(
                &new_dir,
                &sandboxes_dir().join(&info.sandbox),
                &info.sandbox,
                &spec.name,
            );
            send(
                writer,
                &Response::Ok {
                    version: HELPER_VERSION.to_string(),
                },
            )
        }
        Err(e) => send(writer, &Response::Error(e.to_protocol())),
    }
}

/// Make a materialised sandbox its own: it starts stopped (the captured
/// `state.json` describes the source's supervisor), and its stored spec
/// names it and points at its own directory (exec socket, state mounts)
/// instead of the source's.
fn rebind_restored(new_dir: &Path, old_dir: &Path, old_name: &str, new_name: &str) {
    let _ = std::fs::remove_file(new_dir.join("state.json"));
    let esc = |p: &Path| {
        let s = serde_json::to_string(&p.to_string_lossy()).unwrap_or_default();
        s.trim_matches('"').to_string()
    };
    let (from, to) = (esc(old_dir), esc(new_dir));
    for file in ["deploy.json", "config.json"] {
        let path = new_dir.join(file);
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        // Paths inside the JSON (and inside the JSON strings it embeds).
        let mut text = text.replace(&from, &to);
        let (from2, to2) = (esc(Path::new(&from)), esc(Path::new(&to)));
        text = text.replace(&from2, &to2);
        let quoted = |n: &str| format!("\"name\":\"{n}\"");
        let quoted2 = |n: &str| format!("\\\"name\\\":\\\"{n}\\\"");
        text = text
            .replace(&quoted(old_name), &quoted(new_name))
            .replace(&quoted2(old_name), &quoted2(new_name));
        let _ = std::fs::write(&path, text);
    }
    // Snapshots leave out the per-boot staged agent; stage it again when the
    // spec boots through it.
    let spec = std::fs::read_to_string(new_dir.join("deploy.json")).unwrap_or_default();
    let bin = nanosb_host::deploy::agent_bin_dir(new_dir);
    if spec.contains("exec-agent") && !bin.exists() {
        let _ = std::fs::create_dir_all(new_dir.join("agent"));
        if let Err(e) = nanosb_cli::deploy::stage_exec_agent(&bin) {
            eprintln!("nanosb-runtime: restore: stage exec agent: {e}");
        }
    }
}

fn sandbox_facing_socket(name: &str) -> PathBuf {
    sandboxes_dir()
        .join(name)
        .join(nanosb_protocol::CONTROL_SOCKET_FILE)
}

/// Forward a sandbox-scoped request to the target sandbox's control socket and
/// relay every response frame back verbatim.
fn proxy(writer: &mut LocalStream, name: String, req: Request) -> anyhow::Result<()> {
    // A finished supervisor's endpoint can linger (Windows pipes accept
    // until the process exits) and would only drop the connection.
    if !nanosb_cli::supervisor::client::SupervisorClient::new(&name).is_running() {
        return send(
            writer,
            &Response::Error(ProtocolError::invalid_state(format!(
                "sandbox '{name}' is not running"
            ))),
        );
    }
    let socket = sandbox_facing_socket(&name);
    let stream = match LocalStream::connect(&socket) {
        Ok(s) => s,
        Err(e) => {
            return send(
                writer,
                &Response::Error(ProtocolError::invalid_state(format!(
                    "sandbox '{name}' is not running ({e})"
                ))),
            )
        }
    };
    let mut upstream_writer = stream.try_clone()?;
    let mut upstream_reader = BufReader::new(stream);
    let mut scratch = String::new();
    write_message(
        &mut upstream_writer,
        &Request::Hello(nanosb_protocol::HelloRequest::current("nanosb-runtime")),
    )?;
    let _hello_ok = read_message::<_, Response>(&mut upstream_reader, &mut scratch)?;
    write_message(&mut upstream_writer, &req)?;
    let streaming = request_streams(&req);
    // Streams that take client frames after the opening request (attach
    // input/resize, exec stdin, fs_data chunks): relay those upstream too.
    if matches!(
        req,
        Request::Attach { .. }
            | Request::AttachDefault { .. }
            | Request::ExecStream(_)
            | Request::FsWriteStream(_)
    ) {
        let mut client_in = BufReader::new(writer.try_clone()?);
        let mut upstream = upstream_writer.try_clone()?;
        std::thread::spawn(move || {
            let mut line = String::new();
            while let Ok(Some(frame)) = read_message::<_, Request>(&mut client_in, &mut line) {
                if write_message(&mut upstream, &frame).is_err() {
                    break;
                }
            }
        });
    }
    let mut first = true;
    while let Some(resp) = read_message::<_, Response>(&mut upstream_reader, &mut scratch)? {
        let terminal = if streaming {
            is_stream_terminal(&resp)
        } else {
            first
        };
        first = false;
        write_message(writer, &resp)?;
        if terminal {
            break;
        }
    }
    Ok(())
}

/// A request that yields a multi-frame stream (an opening `ok` ack followed by
/// events until a terminal frame), as opposed to a single response frame.
fn request_streams(req: &Request) -> bool {
    matches!(
        req,
        Request::ExecStream(_)
            | Request::Attach { .. }
            | Request::MetricsStream { .. }
            | Request::FsWriteStream(_)
            | Request::Logs(nanosb_protocol::LogsSpec { follow: true, .. })
            | Request::ActivityStream(_)
    )
}

/// The frame that ends a streamed exchange. The opening `ok` ack is NOT
/// terminal — treating it as terminal truncates every streamed verb.
fn is_stream_terminal(resp: &Response) -> bool {
    matches!(
        resp,
        Response::Guest(nanosb_protocol::GuestEvent::Exit { .. })
            | Response::Guest(nanosb_protocol::GuestEvent::Error { .. })
            | Response::Event(nanosb_protocol::StreamEvent::Done)
            | Response::Error(_)
    )
}

fn list_sandboxes(
    all: bool,
    label: Option<&str>,
    limit: Option<usize>,
    cursor: Option<&str>,
) -> (Vec<SandboxInfo>, Option<String>) {
    let mut out = Vec::new();
    if let Ok(entries) = std::fs::read_dir(sandboxes_dir()) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if let Some(info) = sandbox_info(&name) {
                if !all && !matches!(info.state, nanosb_protocol::SandboxState::Running) {
                    continue;
                }
                if let Some(sel) = label {
                    if !selector_matches(&info.labels, sel) {
                        continue;
                    }
                }
                out.push(info);
            }
        }
    }
    out.sort_by(|a, b| a.name.cmp(&b.name));
    let start = match cursor {
        Some(c) => out
            .iter()
            .position(|s| s.name.as_str() > c)
            .unwrap_or(out.len()),
        None => 0,
    };
    let mut page: Vec<SandboxInfo> = out[start..].to_vec();
    let next_cursor = match limit {
        Some(n) if page.len() > n => {
            page.truncate(n);
            page.last().map(|s| s.name.clone())
        }
        _ => None,
    };
    (page, next_cursor)
}

fn selector_matches(labels: &std::collections::HashMap<String, String>, selector: &str) -> bool {
    for clause in selector.split(',') {
        let (k, v) = clause.split_once('=').unwrap_or((clause, ""));
        match labels.get(k.trim()) {
            Some(val) if v.is_empty() || val == v.trim() => {}
            _ => return false,
        }
    }
    true
}

fn sandbox_info(name: &str) -> Option<SandboxInfo> {
    let dir = sandboxes_dir().join(name);
    let state_raw = std::fs::read_to_string(dir.join(nanosb_protocol::STATE_FILE)).ok()?;
    let state: serde_json::Value = serde_json::from_str(&state_raw).ok()?;
    let config: serde_json::Value = std::fs::read_to_string(dir.join("config.json"))
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or(serde_json::Value::Null);
    let state_enum = match state
        .get("state")
        .and_then(|v| v.as_str())
        .unwrap_or("error")
    {
        "starting" => nanosb_protocol::SandboxState::Starting,
        "running" => nanosb_protocol::SandboxState::Running,
        "stopped" => nanosb_protocol::SandboxState::Stopped,
        _ => nanosb_protocol::SandboxState::Error,
    };
    let labels: std::collections::HashMap<String, String> = config
        .get("labels")
        .and_then(|v| serde_json::from_value(v.clone()).ok())
        .unwrap_or_default();
    let pid = state.get("pid").and_then(|v| v.as_i64()).map(|v| v as i32);
    let live = matches!(state_enum, nanosb_protocol::SandboxState::Running)
        && pid.map(|p| p > 0).unwrap_or(false);
    Some(SandboxInfo {
        name: name.to_string(),
        state: state_enum,
        image: config
            .get("image")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        pid,
        exit_code: state
            .get("exit_code")
            .and_then(|v| v.as_i64())
            .map(|v| v as i32),
        started_at: state
            .get("started_at")
            .and_then(|v| v.as_str())
            .map(String::from),
        config_hash: state
            .get("config_hash")
            .and_then(|v| v.as_str())
            .map(String::from),
        detached: !live,
        ephemeral: config
            .get("ephemeral")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        labels,
    })
}

fn remove_sandbox(writer: &mut LocalStream, name: &str, force: bool) -> anyhow::Result<()> {
    if force {
        stop_sandbox(name);
    }
    let dir = sandboxes_dir().join(name);
    if dir.exists() {
        nanosb_host::supervisor::remove_sandbox_dir(&dir)?;
        send(
            writer,
            &Response::Ok {
                version: HELPER_VERSION.to_string(),
            },
        )
    } else {
        send(writer, &Response::Error(not_found(name)))
    }
}

fn stop_sandbox(name: &str) {
    let socket = sandbox_facing_socket(name);
    let Ok(stream) = LocalStream::connect(&socket) else {
        return;
    };
    let mut writer = match stream.try_clone() {
        Ok(w) => w,
        Err(_) => return,
    };
    let mut reader = BufReader::new(stream);
    let _ = write_message(
        &mut writer,
        &Request::Stop {
            name: None,
            force: true,
        },
    );
    let mut scratch = String::new();
    let _ = read_message::<_, Response>(&mut reader, &mut scratch);
    for _ in 0..50 {
        if !socket.exists() {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
    }
}

#[cfg(test)]
mod tests {

    #[test]
    fn activity_names_cannot_leave_the_sandboxes_dir() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("box")).unwrap();
        assert!(super::activity_dir(d.path(), "box").is_ok());
        for bad in ["", ".", "..", "../etc", "a/b", "a\\b"] {
            let e = super::activity_dir(d.path(), bad).unwrap_err();
            assert_eq!(e.code, nanosb_protocol::ErrorCode::BadRequest, "{bad}");
        }
        let e = super::activity_dir(d.path(), "missing").unwrap_err();
        assert_eq!(e.code, nanosb_protocol::ErrorCode::NotFound);
    }

    use super::{capabilities, driver_unavailable, hello_response, security_rejection};
    use nanosb_protocol::{
        Capability, ErrorCode, HelloRequest, Response, SandboxSpec, SecurityContext,
    };

    /// `Capability` as `nanosb-protocol` 1.0.0 shipped it: strict, no
    /// `#[serde(other)]` (cloud node agent / shim built before Docker).
    #[derive(Debug, serde::Deserialize)]
    #[serde(rename_all = "snake_case")]
    #[allow(dead_code)]
    enum V1Capability {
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
    struct V1HelloOk {
        protocol: String,
        #[allow(dead_code)]
        capabilities: Vec<V1Capability>,
    }

    #[test]
    fn helper_hello_from_v1_peer_parses_with_the_v1_capability_enum() {
        let resp = hello_response(&HelloRequest::new("old-node-agent", "1.0.0"));
        let line = serde_json::to_string(&resp).unwrap();
        let ok: V1HelloOk = serde_json::from_str(&line)
            .unwrap_or_else(|e| panic!("a 1.0.0 consumer must parse {line}: {e}"));
        assert_eq!(ok.protocol, "1.0.0");
    }

    #[test]
    fn helper_hello_from_current_peer_advertises_docker() {
        let Response::HelloOk(ok) = hello_response(&HelloRequest::current("new")) else {
            panic!("expected hello_ok");
        };
        assert_eq!(ok.protocol, nanosb_protocol::PROTOCOL_VERSION_MAX);
        // A Windows helper without the WHP support files serves no VM verb.
        assert_eq!(
            ok.supports(Capability::Docker),
            cfg!(unix) || driver_unavailable().is_none()
        );
    }

    #[test]
    fn helper_hello_refuses_a_disjoint_range() {
        let resp = hello_response(&HelloRequest::new("future", "2.0.0"));
        assert!(matches!(resp, Response::Error(e) if e.code == ErrorCode::IncompatibleVersion));
    }

    #[test]
    fn helper_capabilities_advertise_docker_and_never_unknown() {
        let caps = capabilities();
        let driver = cfg!(unix) || driver_unavailable().is_none();
        assert_eq!(caps.contains(&Capability::Docker), driver);
        assert!(!caps.contains(&Capability::Unknown));
        assert_eq!(
            caps.contains(&Capability::DockerBridge),
            driver && runtime::firmware::docker_netfilter_supported()
        );
    }

    #[test]
    fn security_rejection_names_the_unenforced_field() {
        let mut spec = SandboxSpec::new("alpine");
        spec.security = Some(SecurityContext {
            seccomp_profile: Some("default".into()),
            ..SecurityContext::default()
        });
        let err = security_rejection(&spec).expect("should reject");
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert!(err.message.contains("seccomp_profile"), "{}", err.message);
    }

    #[test]
    fn security_rejection_allows_default_and_run_as_user() {
        let mut spec = SandboxSpec::new("alpine");
        assert!(security_rejection(&spec).is_none());
        spec.security = Some(SecurityContext {
            run_as_user: Some("1000".into()),
            ..SecurityContext::default()
        });
        assert!(security_rejection(&spec).is_none());
    }
}
