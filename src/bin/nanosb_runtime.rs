//! `nanosb-runtime` — the slim protocol helper.
//!
//! A long-lived daemon that owns the sandbox control plane. It listens on a
//! Unix socket (`$HOME/.nanosandbox/helper.sock` by default) and serves the
//! `nanosb-protocol` verb set. Control-plane verbs (create/list/get/remove/…)
//! are handled here directly; sandbox-scoped verbs (exec/fs/logs/attach) are
//! served by that sandbox's supervisor over its own control socket, which this
//! daemon proxies verbatim.

use std::collections::HashMap;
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
    sandbox::clone_worker::run_if_asked();
    let args: Vec<String> = std::env::args().collect();
    // The helper, a supervisor or the VM itself.
    nanosb_platform::open_files::raise();

    #[cfg(unix)]
    if args.get(1).map(String::as_str) == Some("internal-boot-vm") {
        sandbox::handle_boot_vm_subprocess();
    }
    // Can this executable, signed as it is, load the VM firmware?
    #[cfg(target_os = "macos")]
    if args.get(1).map(String::as_str) == Some("internal-check-firmware") {
        if let Err(e) = runtime::runtime::check_firmware_loads() {
            eprintln!("nanosb-runtime: cannot load the VM firmware: {e}");
            std::process::exit(1);
        }
        println!("ok");
        return Ok(());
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

    if args.get(1).map(String::as_str) == Some("--version") {
        // Read by the desktop app to pick the newer of its bundled and an
        // installed helper (0.3.0 helpers exit 2 here: "unknown command").
        println!("nanosb-runtime {HELPER_VERSION}");
        return Ok(());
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
    capabilities_with_driver(cfg!(unix) || driver_unavailable().is_none())
}

/// The capabilities of a helper that has (`driver`) or lacks a VM driver.
fn capabilities_with_driver(driver: bool) -> Vec<Capability> {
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
        Capability::Images,
        Capability::FsWriteRelay,
        Capability::HostVolumes,
        Capability::StartEnv,
    ];
    all.extend(nanosb_cli::supervisor::proto::docker_capabilities(
        runtime::firmware::docker_netfilter_supported(),
    ));
    // Without a VM driver (a Windows host without WHP support files) no
    // sandbox can be created or run, so only capabilities whose verbs the
    // helper serves locally are advertised: lifecycle (list/get/ping;
    // create/start answer `unsupported`), handles (labelled, paginated
    // list/get) and wait (answered from the on-disk state). Volume verbs are
    // served by a sandbox's supervisor, as on Unix, so they need a driver.
    if driver {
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
/// allows (no `docker`/`docker_bridge` for a 1.0.0-only peer, none added
/// after 0.3.0 for a client that did not opt in to unknown capabilities).
fn hello_response(hello: &nanosb_protocol::HelloRequest) -> Response {
    hello_response_with(hello, capabilities())
}

/// [`hello_response`] for a helper serving `served`.
fn hello_response_with(hello: &nanosb_protocol::HelloRequest, served: Vec<Capability>) -> Response {
    match hello.negotiate() {
        Some(protocol) => Response::HelloOk(HelloResponse {
            protocol: protocol.to_string(),
            helper_version: HELPER_VERSION.to_string(),
            // Capabilities added after 0.3.0 only for clients that ignore
            // unknown ones (older Rust clients reject them); docker ones only
            // from protocol 1.1.0.
            capabilities: nanosb_protocol::capabilities_for(
                protocol,
                hello.offered_capabilities(&served),
            ),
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

/// Bind the helper socket, unless a live helper already answers on it.
///
/// Returns `Ok(None)` when a connection to `socket` succeeds: another helper
/// (started by another front end) owns it and must not be replaced. Only a
/// stale endpoint (nothing accepting) is replaced by the bind.
fn bind_unless_served(socket: &Path) -> std::io::Result<Option<LocalListener>> {
    if nanosb_host::supervisor::client::is_served(socket) {
        return Ok(None);
    }
    LocalListener::bind(socket).map(Some)
}

fn serve(socket: &Path) -> anyhow::Result<()> {
    if let Some(parent) = socket.parent() {
        std::fs::create_dir_all(parent)?;
    }
    // `bind_unless_served` leaves a live helper alone; its `bind` replaces a
    // stale endpoint and restricts it to the current user.
    let Some(listener) = bind_unless_served(socket)? else {
        eprintln!("nanosb-runtime: already serving on {}", socket.display());
        return Ok(());
    };
    eprintln!("nanosb-runtime: listening on {}", socket.display());
    runtime::image::warm_registry_roots();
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

        let result = match req {
            // The client streams `fs_data` frames after the opening ack, so
            // this verb needs the client's side too (`dispatch` only relays
            // the sandbox's responses).
            Request::FsWriteStream(mut s) => match require_name(s.name.take()) {
                Ok(n) => relay_fs_write(
                    &mut reader,
                    &mut writer,
                    &sandbox_facing_socket(&n),
                    &n,
                    Request::FsWriteStream(s),
                ),
                Err(e) => Err(e),
            },
            req => dispatch(&mut writer, req),
        };
        if let Err(e) = result {
            let e = match e.downcast::<NoName>() {
                Ok(NoName(e)) => e,
                Err(e) => ProtocolError::internal(e.to_string()),
            };
            let _ = write_message(&mut writer, &Response::Error(e));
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

fn start_or_restart(
    writer: &mut LocalStream,
    name: String,
    env: Option<HashMap<String, String>>,
    restart: bool,
) -> anyhow::Result<()> {
    use nanosb_cli::supervisor::client::{Life, SupervisorClient};
    let client = SupervisorClient::new(&name);
    // One who hung up (its read timed out) gets no sandbox later that it does not
    // know of.
    let caller = writer.try_clone()?;
    let gone = || peer_closed(&caller);
    // A supervisor that is on its way out is waited for, and the sandbox booted
    // afresh instead of proxying into it. One of an earlier version does not
    // record that, but it answers no ping (its accept thread outlives the VM).
    let leaves = || match client.life() {
        Life::Down => false,
        Life::Ending => true,
        Life::Up => client.ping().is_err(),
    };
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    let mut left = leaves();
    while left && std::time::Instant::now() < deadline {
        if gone() {
            anyhow::bail!("the start of '{name}' was given up by its client");
        }
        std::thread::sleep(std::time::Duration::from_millis(100));
        left = leaves();
    }
    if left && client.life() == Life::Up {
        let _ = std::fs::remove_file(client.control_socket_path());
    }
    if client.life() == Life::Up {
        // It has the environment it was started with.
        if env.is_some_and(|env| !env.is_empty()) {
            let why =
                format!("sandbox '{name}' is running: stop it to start it with another `env`");
            return send(writer, &Response::Error(ProtocolError::invalid_state(why)));
        }
        let req = if restart {
            Request::Restart {
                name: None,
                env: None,
            }
        } else {
            Request::Start {
                name: None,
                env: None,
            }
        };
        return proxy(writer, name, req);
    }
    match nanosb_cli::deploy::restart_unless(
        &name,
        nanosb_cli::deploy::StartEnv {
            given: env.as_ref(),
            ..Default::default()
        },
        nanosb_cli::deploy::SUPERVISOR_START_TIMEOUT_SECS,
        &gone,
    ) {
        Ok(()) => send(
            writer,
            &Response::Ok {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Err(e) => {
            let mut why = e.to_string();
            if e.is::<nanosb_cli::deploy::EnvMissing>() {
                why.push_str(": pass them as `env` to `start` or `restart`");
            }
            send(writer, &Response::Error(ProtocolError::invalid_state(why)))
        }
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
        Request::Get { name } => {
            let name = require_name(Some(name))?;
            match sandbox_info(&name) {
                Some(info) => send(writer, &Response::Sandbox(info)),
                None => send(writer, &Response::Error(not_found(&name))),
            }
        }
        Request::Create(spec) => create(writer, spec.spec),
        Request::Start { name, env } => start_or_restart(writer, require_name(name)?, env, false),
        Request::Restart { name, env } => start_or_restart(writer, require_name(name)?, env, true),
        Request::Status { name } => {
            let name = require_name(name)?;
            let client = SupervisorClient::new(&name);
            if client.is_running() {
                proxy(writer, name, Request::Status { name: None })
            } else {
                match client.read_state() {
                    Some(st) => send(writer, &status_of(st)),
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
                    Some(st) => send(writer, &end_of(st)),
                    None => send(writer, &Response::Error(not_found(&name))),
                }
            }
        }
        Request::Stop { name, force } => {
            let name = require_name(name)?;
            match end_orphan(&name) {
                Some(done) => send(writer, &done),
                None => proxy(writer, name, Request::Stop { name: None, force }),
            }
        }
        Request::Kill { name, signal } => {
            let name = require_name(name)?;
            match end_orphan(&name) {
                Some(done) => send(writer, &done),
                None => proxy(writer, name, Request::Kill { name: None, signal }),
            }
        }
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
        Request::Remove {
            name,
            force,
            discard_unsaved,
        } => remove_sandbox(writer, &require_name(name)?, force, discard_unsaved),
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
        // Without a sandbox name the helper serves the host volume registry
        // itself; with one it proxies to that sandbox's supervisor as before.
        req @ (Request::VolumeCreate(_)
        | Request::VolumeList { .. }
        | Request::VolumeGet(_)
        | Request::VolumeRemove(_))
            if volume_sandbox(&req).is_none() =>
        {
            let registry = nanosb_cli::supervisor::volumes::VolumeRegistry::new();
            send(writer, &host_volume(&registry, &sandboxes_dir(), &req))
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
        Request::ImageList => image_list(writer),
        Request::ImagePull(spec) => image_pull(writer, spec.reference),
        Request::ImageRemove(spec) => image_remove(writer, &spec.reference, spec.force),
        Request::ImagePrune => image_prune(writer),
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
        Some(n) => require_name(Some(n))?,
        None => {
            return send(
                writer,
                &Response::Error(ProtocolError::bad_request("spec.name is required")),
            )
        }
    };
    let dir = nanosb_host::supervisor::sandbox_dir(&name);
    let replaced = dir.join(nanosb_protocol::STATE_FILE).exists();
    if nanosb_host::starting::preparing(&dir) {
        let why = nanosb_host::starting::being_started(&name);
        return send(writer, &Response::Error(ProtocolError::invalid_state(why)));
    }
    // One without a state too (restored, or a fork that never ran). Before
    // anything is stopped: `replace` is no leave to lose work.
    if let Err(why) = nanosb_host::deploy::refuse_removal(&dir) {
        let why = format!("{why}; or remove it with `discard_unsaved` first");
        return send(writer, &Response::Error(ProtocolError::invalid_state(why)));
    }
    if replaced {
        if !spec.replace {
            return send(
                writer,
                &Response::Error(ProtocolError::invalid_state(format!(
                    "sandbox '{name}' already exists (set replace=true)"
                ))),
            );
        }
        stop_sandbox(&name);
        if let Some(refused @ Response::Error(_)) = end_orphan(&name) {
            return send(writer, &refused);
        }
        if let Err(e) = remove_folder(&dir, false) {
            return send(writer, &Response::Error(e));
        }
    }
    // (One it was to replace is gone: that is not left half done.)
    let caller = writer.try_clone()?;
    let gone = || !replaced && peer_closed(&caller);
    nanosb_cli::helper::create_sandbox(&spec, &gone)?;
    send(
        writer,
        &Response::Ok {
            version: HELPER_VERSION.to_string(),
        },
    )
}

/// The sandbox a volume verb targets (`None` = the host registry).
fn volume_sandbox(req: &Request) -> Option<&str> {
    match req {
        Request::VolumeCreate(s) => s.name.as_deref(),
        Request::VolumeList { name } => name.as_deref(),
        Request::VolumeGet(r) | Request::VolumeRemove(r) => r.name.as_deref(),
        _ => None,
    }
}

/// Answer a name-less volume verb from the host `registry`, exactly as a
/// supervisor would ([`volumes::respond`]), except that removing a volume a
/// running sandbox under `sandboxes_root` mounts is refused (`invalid_state`,
/// naming the sandboxes).
///
/// [`volumes::respond`]: nanosb_cli::supervisor::volumes::respond
fn host_volume(
    registry: &nanosb_cli::supervisor::volumes::VolumeRegistry,
    sandboxes_root: &Path,
    req: &Request,
) -> Response {
    if let Request::VolumeRemove(r) = req {
        if let Ok(info) = registry.get(&r.volume) {
            if let Some(backing) = info.disk_image.or(info.dir) {
                let mut users: Vec<String> =
                    nanosb_host::mounts::running_mounts_of(sandboxes_root, Path::new(&backing))
                        .into_iter()
                        .map(|m| m.sandbox)
                        .collect();
                users.dedup();
                if !users.is_empty() {
                    return Response::Error(ProtocolError::invalid_state(format!(
                        "volume '{}' is mounted by running sandbox(es): {}; stop them first",
                        info.name,
                        users.join(", ")
                    )));
                }
            }
        }
    }
    nanosb_cli::supervisor::volumes::respond(registry, req)
}

/// A request names a sandbox with text that is no name: answered as it is,
/// where any other error of a verb is `internal`.
#[derive(Debug)]
struct NoName(ProtocolError);

impl std::fmt::Display for NoName {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl std::error::Error for NoName {}

/// The sandbox a request is about, before anything is done with its name.
fn require_name(name: Option<String>) -> anyhow::Result<String> {
    let name = name.ok_or_else(|| anyhow::anyhow!("sandbox name is required for this verb"))?;
    nanosb_protocol::check_sandbox_name(&name).map_err(NoName)?;
    Ok(name)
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
    let dir = nanosb_host::supervisor::sandbox_dir(&name);
    if !dir.exists() {
        return send(writer, &Response::Error(not_found(&name)));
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
    let spec = nanosb_protocol::SnapshotRestoreSpec {
        name: require_name(Some(spec.name))?,
        ..spec
    };
    let new_dir = nanosb_host::supervisor::sandbox_dir(&spec.name);
    // Never over a sandbox that runs or is being started.
    let _starting = match nanosb_host::starting::claim(&new_dir) {
        Ok(claim) => claim,
        Err(e) => {
            return send(
                writer,
                &Response::Error(ProtocolError::invalid_state(e.to_string())),
            )
        }
    };
    if let Err(why) = nanosb_host::deploy::refuse_removal(&new_dir) {
        return send(writer, &Response::Error(ProtocolError::invalid_state(why)));
    }
    match store.materialize(&spec.snapshot, &spec.name, &new_dir) {
        Ok(info) => {
            rebind_restored(
                &new_dir,
                &nanosb_host::supervisor::sandbox_dir(&info.sandbox),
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

fn image_store() -> Result<nanosb_cli::images::RuntimeImageStore, ProtocolError> {
    nanosb_cli::images::RuntimeImageStore::open_default()
        .map_err(|e| ProtocolError::io(format!("open image cache: {e}")))
}

fn image_list(writer: &mut LocalStream) -> anyhow::Result<()> {
    use nanosb_cli::images;
    let res = image_store().and_then(|store| {
        // Listing tolerates a config-less sandbox dir (a create in
        // progress): `used_by` is then marked unknown. Removal fails closed.
        let scan = images::scan_sandbox_uses(&sandboxes_dir())?;
        images::list(&store, &scan.uses, !scan.unknown.is_empty())
    });
    match res {
        Ok(images) => send(writer, &Response::Images { images }),
        Err(e) => send(writer, &Response::Error(e)),
    }
}

fn image_remove(writer: &mut LocalStream, reference: &str, force: bool) -> anyhow::Result<()> {
    use nanosb_cli::images;
    let res = image_store().and_then(|store| {
        images::check_same_root(store.cache_root(), &sys::nanosb_home())?;
        images::remove_locked(
            &store,
            || images::sandbox_uses(&sandboxes_dir()),
            reference,
            force,
        )
    });
    match res {
        Ok(_) => send(
            writer,
            &Response::Ok {
                version: HELPER_VERSION.to_string(),
            },
        ),
        Err(e) => send(writer, &Response::Error(e)),
    }
}

fn image_prune(writer: &mut LocalStream) -> anyhow::Result<()> {
    use nanosb_cli::images;
    let res = image_store().and_then(|store| {
        images::check_same_root(store.cache_root(), &sys::nanosb_home())?;
        images::prune_locked(&store, || images::sandbox_uses(&sandboxes_dir()))
    });
    match res {
        Ok(r) => send(writer, &Response::ImagePruned(r)),
        Err(e) => send(writer, &Response::Error(e)),
    }
}

/// Whether the peer of `stream` has hung up (EOF on a non-consuming peek).
fn peer_closed(stream: &LocalStream) -> bool {
    // Poll without blocking; a pending byte is left for the reader.
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(1);
    match stream.wait_readable(deadline) {
        Ok(false) => false,
        Ok(true) => {
            let mut byte = [0u8; 1];
            !matches!(stream.peek(&mut byte), Ok(n) if n > 0)
        }
        Err(e) => !matches!(
            e.kind(),
            std::io::ErrorKind::WouldBlock
                | std::io::ErrorKind::TimedOut
                | std::io::ErrorKind::Interrupted
        ),
    }
}

/// `image_pull`: ack, stream `event: image_pull` frames, end with
/// `event: done` (or an `error`). A client hang-up aborts the pull.
fn image_pull(writer: &mut LocalStream, reference: String) -> anyhow::Result<()> {
    use nanosb_cli::images::{run_cancellable_pull, start_runtime_pull, PullOutcome};
    use nanosb_protocol::StreamEvent;
    if reference.trim().is_empty() {
        return send(
            writer,
            &Response::Error(ProtocolError::bad_request("reference is required")),
        );
    }
    send(
        writer,
        &Response::Ok {
            version: HELPER_VERSION.to_string(),
        },
    )?;
    let sink_stream = std::sync::Mutex::new(writer.try_clone()?);
    let probe = writer.try_clone()?;
    let outcome = run_cancellable_pull(
        start_runtime_pull(reference.clone()),
        move |p| {
            let mut w = sink_stream.lock().unwrap_or_else(|e| e.into_inner());
            write_message(&mut *w, &Response::Event(StreamEvent::ImagePull(p))).is_ok()
        },
        move || peer_closed(&probe),
        std::time::Duration::from_millis(200),
    );
    match outcome {
        PullOutcome::Completed => send(writer, &Response::Event(StreamEvent::Done)),
        PullOutcome::Failed(msg) => send(
            writer,
            &Response::Error(ProtocolError::io(format!("pull '{reference}': {msg}"))),
        ),
        PullOutcome::Cancelled => {
            eprintln!("nanosb-runtime: pull of '{reference}' cancelled by the client");
            Ok(())
        }
    }
}

/// Make a materialised sandbox its own: it starts stopped (the captured
/// `state.json` describes the source's supervisor), and its stored spec
/// names it and points at its own directory (exec socket, state mounts)
/// instead of the source's.
fn rebind_restored(new_dir: &Path, old_dir: &Path, old_name: &str, new_name: &str) {
    if let Err(e) = nanosb_host::boot_env::forked(new_dir, old_name) {
        eprintln!("nanosb-runtime: restore: {}: {e}", new_dir.display());
    }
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
        // (The same text where nothing is escaped: once is enough, or a new
        // name that begins with the old one would be named twice.)
        if from2 != from {
            text = text.replace(&from2, &to2);
        }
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
    if spec.contains("exec-agent") && !new_dir.join("agent").exists() {
        if let Err(e) = nanosb_cli::deploy::stage_exec_agent(&new_dir.join("agent")) {
            eprintln!("nanosb-runtime: restore: stage exec agent: {e}");
        }
    }
}

fn sandbox_facing_socket(name: &str) -> PathBuf {
    nanosb_host::supervisor::sandbox_dir(name).join(nanosb_protocol::CONTROL_SOCKET_FILE)
}

/// Forward a sandbox-scoped request to the target sandbox's control socket and
/// relay every response frame back verbatim. A supervisor that ends, or is ended,
/// before it answers leaves its last word in the sandbox's folder.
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
    let mut answered = false;
    let gone = match LocalStream::connect(&sandbox_facing_socket(&name)) {
        Ok(stream) => match relay(writer, stream, &req, &mut answered) {
            Ok(()) if answered => return Ok(()),
            // The client has a part of its answer, or is gone itself.
            Err(e) if answered => return Err(e),
            _ => ProtocolError::new(
                ErrorCode::Transport,
                format!("transport: sandbox '{name}' closed the connection without an answer"),
            ),
        },
        Err(e) => ProtocolError::invalid_state(format!("sandbox '{name}' is not running ({e})")),
    };
    let end = match req {
        Request::Wait { timeout_secs, .. } => ended(&name, timeout_secs).map(end_of),
        Request::Status { .. } => ended(&name, None).map(status_of),
        _ => None,
    };
    send(writer, &end.unwrap_or(Response::Error(gone)))
}

/// The state a supervisor that went away left, once it is gone: its last act is to
/// write it. `None` when it is not gone within `timeout_secs`, or some seconds.
fn ended(
    name: &str,
    timeout_secs: Option<u64>,
) -> Option<nanosb_host::supervisor::SupervisorState> {
    let client = nanosb_cli::supervisor::client::SupervisorClient::new(name);
    let within = std::time::Duration::from_secs(timeout_secs.unwrap_or(15).min(15));
    let until = std::time::Instant::now() + within;
    while client.is_running() {
        if std::time::Instant::now() >= until {
            return None;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    client.read_state()
}

/// The answer to `wait` for a sandbox that is over.
fn end_of(st: nanosb_host::supervisor::SupervisorState) -> Response {
    Response::Wait {
        exit_code: st.exit_code.unwrap_or(0),
        exited_at_ms: st.exited_at_ms.unwrap_or(0),
        state: map_host_state(st.state),
    }
}

/// The answer to `status` for a sandbox that is over.
fn status_of(st: nanosb_host::supervisor::SupervisorState) -> Response {
    Response::Status {
        state: map_host_state(st.state),
        pid: st.pid,
        exit_code: st.exit_code,
        started_at: Some(st.started_at),
        config_hash: Some(st.config_hash),
        // The VM is not running, so there is no guest daemon.
        docker: None,
    }
}

/// Ask `upstream` for `req`, and pass on what it says; `answered` once it has said
/// something.
fn relay(
    writer: &mut LocalStream,
    upstream: LocalStream,
    req: &Request,
    answered: &mut bool,
) -> anyhow::Result<()> {
    let mut upstream_writer = upstream.try_clone()?;
    let mut upstream_reader = BufReader::new(upstream);
    let mut scratch = String::new();
    write_message(
        &mut upstream_writer,
        &Request::Hello(nanosb_protocol::HelloRequest::current("nanosb-runtime")),
    )?;
    let _hello_ok = read_message::<_, Response>(&mut upstream_reader, &mut scratch)?;
    write_message(&mut upstream_writer, req)?;
    let streaming = req.streams();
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
    while let Some(resp) = read_message::<_, Response>(&mut upstream_reader, &mut scratch)? {
        let terminal = if streaming {
            is_stream_terminal(&resp)
        } else {
            true
        };
        *answered = true;
        write_message(writer, &resp)?;
        if terminal {
            break;
        }
    }
    Ok(())
}

/// Relay a streamed fs write (`fs_write_stream`, then the client's `fs_data`
/// frames) to the sandbox at `socket`: each frame goes up, its ack comes back
/// down. Ends after the `eof` frame's ack, on an error or on either side's EOF.
fn relay_fs_write(
    client: &mut BufReader<LocalStream>,
    writer: &mut LocalStream,
    socket: &Path,
    name: &str,
    req: Request,
) -> anyhow::Result<()> {
    let stream = match LocalStream::connect(socket) {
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
        &Request::Hello(nanosb_protocol::HelloRequest::new(
            "nanosb-runtime",
            nanosb_protocol::PROTOCOL_VERSION,
        )),
    )?;
    let _hello_ok = read_message::<_, Response>(&mut upstream_reader, &mut scratch)?;
    let mut frame = req;
    loop {
        let last = matches!(frame, Request::FsData { eof: true, .. });
        write_message(&mut upstream_writer, &frame)?;
        let Some(resp) = read_message::<_, Response>(&mut upstream_reader, &mut scratch)? else {
            return Ok(());
        };
        let failed = !matches!(resp, Response::Ok { .. });
        send(writer, &resp)?;
        if failed || last {
            return Ok(());
        }
        frame = match read_message::<_, Request>(client, &mut scratch)? {
            Some(f) => f,
            None => return Ok(()),
        };
    }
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
            // (Also one whose name is refused now.)
            let Some(dir) = nanosb_protocol::folder_named(&sandboxes_dir(), &name) else {
                continue;
            };
            if let Some(info) = sandbox_info_unpaused(&dir, &name) {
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
    // One look at the process table for all of them.
    let pids: Vec<i32> = page
        .iter()
        .filter(|i| !i.detached)
        .filter_map(|i| i.pid)
        .collect();
    let paused = nanosb_platform::process::suspended_among(&pids).unwrap_or_default();
    for info in &mut page {
        let suspended = !info.detached && info.pid.is_some_and(|p| paused.contains(&p));
        if let Some(dir) = nanosb_protocol::folder_named(&sandboxes_dir(), &info.name) {
            tell_suspended(info, &dir, suspended);
        }
    }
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
    sandbox_info_in(&nanosb_host::supervisor::sandbox_dir(name), name)
}

/// What the sandbox folder `dir` of `name` says about it.
fn sandbox_info_in(dir: &Path, name: &str) -> Option<SandboxInfo> {
    let mut info = sandbox_info_unpaused(dir, name)?;
    let suspended = !info.detached
        && info
            .pid
            .is_some_and(nanosb_cli::supervisor::proto::process_is_stopped);
    tell_suspended(&mut info, dir, suspended);
    Some(info)
}

/// Whether the sandbox in `dir` is paused, or suspended for a snapshot that
/// is being taken (nobody may resume it then).
fn tell_suspended(info: &mut SandboxInfo, dir: &Path, suspended: bool) {
    info.snapshotting = !info.detached && nanosb_cli::supervisor::snapshots::being_taken(dir);
    info.paused = suspended && !info.snapshotting;
    info.held = suspended && info.snapshotting;
}

/// [`sandbox_info_in`] without looking whether its VM is paused.
fn sandbox_info_unpaused(dir: &Path, name: &str) -> Option<SandboxInfo> {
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
        paused: false,
        snapshotting: false,
        held: false,
    })
}

/// The answer to a stop of `name` whose supervisor died and left its VM: it
/// is ended here. `None`: there is no such VM, ask the supervisor.
fn end_orphan(name: &str) -> Option<Response> {
    match nanosb_host::supervisor::vm::end_orphan(&nanosb_host::supervisor::sandbox_dir(name)) {
        Ok(nanosb_host::supervisor::vm::Orphan::None) => None,
        Ok(_) => Some(Response::Ok {
            version: HELPER_VERSION.to_string(),
        }),
        Err(e) => Some(Response::Error(ProtocolError::invalid_state(e))),
    }
}

fn remove_sandbox(
    writer: &mut LocalStream,
    name: &str,
    force: bool,
    discard_unsaved: bool,
) -> anyhow::Result<()> {
    let dir = nanosb_host::supervisor::sandbox_dir(name);
    // Before it is stopped: `force` is no leave to lose work. (One that is being
    // started is refused below, with that.)
    if !discard_unsaved && !nanosb_host::starting::preparing(&dir) {
        if let Err(why) = nanosb_host::deploy::refuse_removal(&dir) {
            return send(writer, &Response::Error(ProtocolError::invalid_state(why)));
        }
    }
    if force {
        stop_sandbox(name);
    }
    // Never under a VM that still writes to it.
    if let Some(refused @ Response::Error(_)) = end_orphan(name) {
        return send(writer, &refused);
    }
    if dir.exists() {
        if let Err(e) = remove_folder(&dir, discard_unsaved) {
            return send(writer, &Response::Error(e));
        }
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

/// Delete the sandbox folder `dir`, refused while the sandbox is being started,
/// and without `discard_unsaved` while its disk may have what its project lacks.
fn remove_folder(dir: &Path, discard_unsaved: bool) -> Result<(), ProtocolError> {
    use nanosb_host::starting::{hold, REMOVE_WAIT};
    let held = hold(dir, REMOVE_WAIT).map_err(|e| ProtocolError::invalid_state(e.to_string()))?;
    if !discard_unsaved {
        nanosb_host::deploy::refuse_removal(dir).map_err(ProtocolError::invalid_state)?;
    }
    held.remove_anyway(&sandboxes_dir())
        .map_err(|e| ProtocolError::io(format!("cannot remove {}: {e}", dir.display())))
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
    use super::{
        bind_unless_served, capabilities, driver_unavailable, hello_response, rebind_restored,
        relay_fs_write, security_rejection,
    };

    /// A fork or a restored snapshot of a sandbox with a project works in the
    /// same clone as the one it was taken of, on Windows too: its config still
    /// says `shared` and its mount still names the clone. Its own folder is
    /// named once, though its name begins with the source's (as the app's forks').
    #[test]
    fn a_fork_keeps_the_clone_as_its_workspace() {
        let tmp = tempfile::tempdir().unwrap();
        let (old, new) = (tmp.path().join("one"), tmp.path().join("one-fork"));
        std::fs::create_dir(&new).unwrap();
        let clone = tmp.path().join("clones/a1");
        let config = serde_json::json!({
            "name": "one", "workspace_mode": "shared",
            "project": {"path": tmp.path(), "mount_point": "/home/developer/app"},
        })
        .to_string();
        let mounts = serde_json::json!([
            {"tag": "nanosb-0", "host_path": clone, "target": "/home/developer/app"},
            {"tag": "nanosb-1", "host_path": old.join("state"), "target": "/home/developer/.x"},
        ]);
        let deploy = serde_json::json!({
            "config_json": config, "extra_mounts_json": mounts.to_string()
        });
        std::fs::write(new.join("config.json"), &config).unwrap();
        std::fs::write(new.join("deploy.json"), deploy.to_string()).unwrap();

        rebind_restored(&new, &old, "one", "one-fork");

        let read = |f: &str| -> serde_json::Value {
            serde_json::from_str(&std::fs::read_to_string(new.join(f)).unwrap()).unwrap()
        };
        let deploy = read("deploy.json");
        let inner = |k: &str| -> serde_json::Value {
            serde_json::from_str(deploy[k].as_str().unwrap()).unwrap()
        };
        for config in [read("config.json"), inner("config_json")] {
            assert_eq!(config["name"], "one-fork");
            assert_eq!(config["workspace_mode"], "shared");
        }
        let mounts = inner("extra_mounts_json");
        assert_eq!(mounts[0]["host_path"], serde_json::json!(clone));
        assert_eq!(mounts[1]["host_path"], serde_json::json!(new.join("state")));
    }
    use nanosb_protocol::{
        Capability, ErrorCode, HelloRequest, Response, SandboxSpec, SecurityContext,
    };

    /// A connected client/server pair of local streams (a Unix socket or a
    /// named pipe), and the directory holding the endpoint.
    fn local_pair() -> (
        tempfile::TempDir,
        nanosb_platform::local::LocalStream,
        nanosb_platform::local::LocalStream,
    ) {
        use nanosb_platform::local::{LocalListener, LocalStream};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pair.sock");
        let listener = LocalListener::bind(&path).unwrap();
        let client = LocalStream::connect(&path).unwrap();
        let server = listener.accept().unwrap();
        (dir, client, server)
    }

    /// Send `hello` to a helper connection and return the advertised
    /// capability strings.
    fn hello_caps(hello: serde_json::Value) -> Vec<String> {
        use std::io::{BufRead, Write};
        let (_dir, mut client, server) = local_pair();
        let t = std::thread::spawn(move || super::handle(server));
        writeln!(client, "{hello}").unwrap();
        let mut line = String::new();
        std::io::BufReader::new(client.try_clone().unwrap())
            .read_line(&mut line)
            .unwrap();
        drop(client);
        let _ = t.join();
        let v: serde_json::Value = serde_json::from_str(&line).unwrap();
        assert_eq!(v["type"], "hello_ok", "{line}");
        v["capabilities"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c.as_str().unwrap().to_string())
            .collect()
    }

    /// Rust clients up to 0.3.0 reject unknown capabilities: an old-style
    /// hello gets the 0.3.0 list, a client that opts in gets `images`.
    #[test]
    fn images_is_advertised_only_to_opted_in_clients() {
        let v = nanosb_protocol::PROTOCOL_VERSION;
        let old = serde_json::json!({
            "type": "hello", "client": "nanosb-client", "sdk_version": "0.3.0",
            "protocol_min": v, "protocol_max": v,
        });
        let caps = hello_caps(old.clone());
        assert!(caps.contains(&"lifecycle".to_string()), "{caps:?}");
        assert!(!caps.contains(&"images".to_string()), "{caps:?}");
        assert!(!caps.contains(&"fs_write_relay".to_string()), "{caps:?}");
        assert!(!caps.contains(&"host_volumes".to_string()), "{caps:?}");
        assert!(!caps.contains(&"start_env".to_string()), "{caps:?}");

        let new = serde_json::to_value(nanosb_protocol::Request::Hello(
            nanosb_protocol::HelloRequest::new("nanosb-client", v),
        ))
        .unwrap();
        let caps = hello_caps(new.clone());
        if cfg!(unix) || driver_unavailable().is_none() {
            assert!(caps.contains(&"images".to_string()), "{caps:?}");
            assert!(caps.contains(&"fs_write_relay".to_string()), "{caps:?}");
            assert!(caps.contains(&"host_volumes".to_string()), "{caps:?}");
            assert!(caps.contains(&"start_env".to_string()), "{caps:?}");
        } else {
            // A Windows host without WHP support files: only the verbs the
            // helper serves itself, to every client.
            assert_eq!(caps, ["lifecycle", "handles", "wait"], "{caps:?}");
        }

        // The opt-in itself, on a helper with a driver (every host).
        let offered = |hello: serde_json::Value| -> Vec<Capability> {
            let req: nanosb_protocol::Request = serde_json::from_value(hello).unwrap();
            let nanosb_protocol::Request::Hello(h) = req else {
                panic!("not a hello");
            };
            match super::hello_response_with(&h, super::capabilities_with_driver(true)) {
                Response::HelloOk(ok) => ok.capabilities,
                other => panic!("{other:?}"),
            }
        };
        let opted_in = offered(new);
        for c in [
            Capability::Images,
            Capability::FsWriteRelay,
            Capability::HostVolumes,
        ] {
            assert!(opted_in.contains(&c), "{opted_in:?}");
        }
        let legacy = offered(old);
        assert!(legacy.contains(&Capability::Lifecycle), "{legacy:?}");
        for c in [
            Capability::Images,
            Capability::FsWriteRelay,
            Capability::HostVolumes,
        ] {
            assert!(!legacy.contains(&c), "{legacy:?}");
        }
    }

    /// Regression: the helper relayed only the sandbox's side of
    /// `fs_write_stream`, so the client's `fs_data` frames were never read and
    /// every upload through the helper hung until the client timed out.
    #[test]
    fn fs_write_stream_relays_the_clients_data_frames() {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{
            base64_decode, base64_encode, read_message, write_message, FsWriteStreamSpec, Request,
            Response,
        };
        use std::io::BufReader;

        let ok = || Response::Ok {
            version: "test".into(),
        };
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("control.sock");
        let listener = LocalListener::bind(&socket).unwrap();
        // A fake supervisor: hello, the stream request, then data until eof.
        let sandbox = std::thread::spawn(move || {
            let stream = listener.accept().unwrap();
            let mut w = stream.try_clone().unwrap();
            let mut r = BufReader::new(stream);
            let mut s = String::new();
            let hello: Request = read_message(&mut r, &mut s).unwrap().unwrap();
            assert!(matches!(hello, Request::Hello(_)));
            write_message(&mut w, &ok()).unwrap();
            let open: Request = read_message(&mut r, &mut s).unwrap().unwrap();
            assert!(matches!(open, Request::FsWriteStream(ref o) if o.name.is_none()));
            write_message(&mut w, &ok()).unwrap();
            let mut got = Vec::new();
            loop {
                match read_message::<_, Request>(&mut r, &mut s).unwrap().unwrap() {
                    Request::FsData { data_base64, eof } => {
                        got.extend(base64_decode(&data_base64).unwrap());
                        write_message(&mut w, &ok()).unwrap();
                        if eof {
                            return got;
                        }
                    }
                    other => panic!("unexpected {other:?}"),
                }
            }
        });

        let (_pair_dir, mut app, helper_side) = local_pair();
        let relay = std::thread::spawn(move || {
            let mut w = helper_side.try_clone().unwrap();
            let mut r = BufReader::new(helper_side);
            let req = Request::FsWriteStream(FsWriteStreamSpec {
                name: None,
                path: "/tmp/f".into(),
                append: false,
                mode: None,
                workload_user: false,
            });
            relay_fs_write(&mut r, &mut w, &socket, "sb", req).unwrap();
        });
        let mut app_r = BufReader::new(app.try_clone().unwrap());
        let mut s = String::new();
        let mut ack = || {
            read_message::<_, Response>(&mut app_r, &mut s)
                .unwrap()
                .unwrap()
        };
        assert!(matches!(ack(), Response::Ok { .. }), "open ack");
        for (chunk, eof) in [(&b"hello "[..], false), (&b"world"[..], true)] {
            let frame = Request::FsData {
                data_base64: base64_encode(chunk),
                eof,
            };
            write_message(&mut app, &frame).unwrap();
            assert!(matches!(ack(), Response::Ok { .. }), "chunk ack");
        }
        relay.join().unwrap();
        assert_eq!(sandbox.join().unwrap(), b"hello world");
    }

    #[test]
    fn serve_leaves_a_live_helper_socket_alone() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        let live =
            std::sync::Arc::new(nanosb_platform::local::LocalListener::bind(&socket).unwrap());
        // Accept like a live helper: a Windows pipe instance serves one
        // client (the probe), a Unix socket queues connects without accept.
        let accepting = live.clone();
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                accepting.accept().unwrap();
            }
        });
        assert!(bind_unless_served(&socket).unwrap().is_none());
        assert!(
            nanosb_platform::local::LocalStream::connect(&socket).is_ok(),
            "the live helper's endpoint must not be replaced"
        );
        server.join().unwrap();
        drop(live);
    }

    /// A Unix socket file outlives its listener; a named pipe does not.
    #[cfg(unix)]
    #[test]
    fn serve_replaces_a_stale_socket_file() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("helper.sock");
        drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
        assert!(socket.exists(), "stale socket file left behind");
        // A child another test is starting holds a copy of the closed listener
        // until it execs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut listener = bind_unless_served(&socket).unwrap();
        while listener.is_none() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(5));
            listener = bind_unless_served(&socket).unwrap();
        }
        assert!(listener.is_some(), "a stale file must be replaced");
        assert!(nanosb_platform::local::LocalStream::connect(&socket).is_ok());
    }

    #[test]
    fn serve_binds_a_fresh_path() {
        let dir = tempfile::tempdir().unwrap();
        assert!(bind_unless_served(&dir.path().join("helper.sock"))
            .unwrap()
            .is_some());
    }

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
        // The hello a 1.0.0 consumer sends: no `accept_unknown_capabilities`
        // (`HelloRequest::new` opts in, as this crate's client does).
        let hello: HelloRequest = serde_json::from_str(
            r#"{"client":"old-node-agent","sdk_version":"0.2.0","protocol_min":"1.0.0","protocol_max":"1.0.0"}"#,
        )
        .unwrap();
        assert!(!hello.accept_unknown_capabilities);
        let resp = hello_response(&hello);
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

    /// The helper's `list` / `get` say `paused` while the VM process named
    /// by `state.json` is suspended; a stopped sandbox never is.
    #[test]
    fn sandbox_info_reports_a_paused_vm() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = std::process::Command::new(if cfg!(windows) { "ping" } else { "sleep" })
            .args(if cfg!(windows) {
                &["-n", "30", "127.0.0.1"][..]
            } else {
                &["30"][..]
            })
            .stdout(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let pid = child.id() as i32;
        let write = |state: &str| {
            std::fs::write(
                dir.path().join(nanosb_protocol::STATE_FILE),
                format!(r#"{{"state":"{state}","pid":{pid},"started_at":"t"}}"#),
            )
            .unwrap();
        };
        write("running");
        let paused = || super::sandbox_info_in(dir.path(), "a").unwrap().paused;
        let before = paused();
        nanosb_platform::process::suspend(pid).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while !paused() && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let during = paused();
        write("stopped");
        let stopped = paused();
        let _ = nanosb_platform::process::resume(pid);
        let _ = child.kill();
        let _ = child.wait();
        assert_eq!((before, during, stopped), (false, true, false));
    }

    mod volumes {
        use super::super::{host_volume, volume_sandbox};
        use nanosb_cli::supervisor::volumes::VolumeRegistry;
        use nanosb_protocol::{
            ErrorCode, Request, Response, VolumeCreateSpec, VolumeRef, VolumeSpec,
        };

        /// A scratch `$NANOSB_HOME`: its registry and sandboxes root.
        fn home() -> (tempfile::TempDir, VolumeRegistry, std::path::PathBuf) {
            let dir = tempfile::tempdir().unwrap();
            let reg = VolumeRegistry::with_root(dir.path().join("volumes"));
            let sandboxes = dir.path().join("sandboxes");
            (dir, reg, sandboxes)
        }

        fn create(name: &str) -> Request {
            Request::VolumeCreate(VolumeCreateSpec {
                name: None,
                volume: VolumeSpec {
                    name: name.into(),
                    dir: None,
                    disk_image: None,
                    fstype: None,
                    quota_bytes: None,
                },
            })
        }

        fn vref(volume: &str) -> VolumeRef {
            VolumeRef {
                name: None,
                volume: volume.into(),
            }
        }

        fn error_code(resp: Response) -> ErrorCode {
            match resp {
                Response::Error(e) => e.code,
                other => panic!("expected an error, got {other:?}"),
            }
        }

        #[test]
        fn named_requests_go_to_the_sandbox_and_nameless_to_the_host() {
            let named = Request::VolumeList {
                name: Some("sb".into()),
            };
            assert_eq!(volume_sandbox(&named), Some("sb"));
            let mut r = vref("v");
            r.name = Some("sb".into());
            assert_eq!(volume_sandbox(&Request::VolumeRemove(r)), Some("sb"));
            assert_eq!(volume_sandbox(&Request::VolumeList { name: None }), None);
            assert_eq!(volume_sandbox(&Request::VolumeGet(vref("v"))), None);
            assert_eq!(volume_sandbox(&create("v")), None);
        }

        #[test]
        fn create_list_get_remove_without_a_sandbox() {
            let (_home, reg, sandboxes) = home();
            let run = |req: &Request| host_volume(&reg, &sandboxes, req);
            assert!(matches!(
                run(&Request::VolumeList { name: None }),
                Response::Volumes { ref volumes } if volumes.is_empty()
            ));
            let Response::Volume(v) = run(&create("data")) else {
                panic!("create failed")
            };
            assert_eq!(v.name, "data");
            assert!(std::path::Path::new(v.dir.as_deref().unwrap()).is_dir());
            match run(&Request::VolumeList { name: None }) {
                Response::Volumes { volumes } => {
                    assert_eq!(volumes.len(), 1);
                    assert_eq!(volumes[0].name, "data");
                }
                other => panic!("{other:?}"),
            }
            assert!(matches!(
                run(&Request::VolumeGet(vref("data"))),
                Response::Volume(ref g) if g.name == "data"
            ));
            assert!(matches!(
                run(&Request::VolumeRemove(vref("data"))),
                Response::Ok { .. }
            ));
            assert_eq!(
                error_code(run(&Request::VolumeGet(vref("data")))),
                ErrorCode::NotFound
            );
            assert_eq!(
                error_code(run(&Request::VolumeRemove(vref("data")))),
                ErrorCode::NotFound
            );
        }

        #[test]
        fn duplicate_create_is_invalid_state() {
            let (_home, reg, sandboxes) = home();
            assert!(matches!(
                host_volume(&reg, &sandboxes, &create("dup")),
                Response::Volume(_)
            ));
            assert_eq!(
                error_code(host_volume(&reg, &sandboxes, &create("dup"))),
                ErrorCode::InvalidState
            );
        }

        /// A volume whose create was cut short (no `volume.json`): create
        /// says so, and a name-less remove frees the name.
        #[test]
        fn an_incomplete_volume_can_be_removed_without_a_sandbox() {
            let (_home, reg, sandboxes) = home();
            let marker = reg.root().join("half");
            std::fs::create_dir_all(&marker).unwrap();
            // Backdate it: a fresh marker is a create still in progress.
            let old = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
            // `filetime` opens a directory on Windows too (`File::open` cannot).
            filetime::set_file_mtime(&marker, filetime::FileTime::from_system_time(old)).unwrap();
            match host_volume(&reg, &sandboxes, &create("half")) {
                Response::Error(e) => {
                    assert_eq!(e.code, ErrorCode::InvalidState);
                    assert!(e.message.contains("incomplete"), "{}", e.message);
                }
                other => panic!("{other:?}"),
            }
            assert!(matches!(
                host_volume(&reg, &sandboxes, &Request::VolumeRemove(vref("half"))),
                Response::Ok { .. }
            ));
            assert!(matches!(
                host_volume(&reg, &sandboxes, &create("half")),
                Response::Volume(_)
            ));
        }

        /// A sandbox counts as running while its control socket is served.
        #[test]
        fn remove_is_refused_while_a_running_sandbox_mounts_the_volume() {
            let (_home, reg, sandboxes) = home();
            let Response::Volume(v) = host_volume(&reg, &sandboxes, &create("pg")) else {
                panic!("create failed")
            };
            let backing = v.dir.unwrap();
            for (name, guest) in [("pg-test", "/var/lib/pg"), ("idle", "/data")] {
                let dir = sandboxes.join(name);
                std::fs::create_dir_all(&dir).unwrap();
                let cfg = serde_json::json!({
                    "mounts": [{"host_path": backing, "container_path": guest}]
                });
                std::fs::write(dir.join("config.json"), cfg.to_string()).unwrap();
            }
            let socket = sandboxes
                .join("pg-test")
                .join(nanosb_protocol::CONTROL_SOCKET_FILE);
            let live = nanosb_platform::local::LocalListener::bind(&socket).unwrap();

            match host_volume(&reg, &sandboxes, &Request::VolumeRemove(vref("pg"))) {
                Response::Error(e) => {
                    assert_eq!(e.code, ErrorCode::InvalidState);
                    assert!(e.message.contains("pg-test"), "{}", e.message);
                    assert!(!e.message.contains("idle"), "{}", e.message);
                }
                other => panic!("expected a refusal, got {other:?}"),
            }
            assert!(
                reg.get("pg").is_ok(),
                "a refused remove must keep the volume"
            );

            drop(live);
            let _ = std::fs::remove_file(&socket);
            assert!(matches!(
                host_volume(&reg, &sandboxes, &Request::VolumeRemove(vref("pg"))),
                Response::Ok { .. }
            ));
        }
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
