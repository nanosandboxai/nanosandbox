//! `SandboxClient` and the `Sandbox` handle — the reference protocol client.

use std::collections::HashMap;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use nanosb_protocol::{
    Capability, DockerStatus, ExecDefaultRequest, ExecRequest, ExecResult, FsEntry, FsMkdirSpec,
    FsPathSpec, FsStat, FsTransferSpec, FsWriteSpec, FsWriteStreamSpec, GuestEvent, HelloResponse,
    ImageInfo, ImagePruneResult, ImagePullProgress, ImagePullSpec, ImageRemoveSpec, LogLine,
    LogSource, LogsSpec, Metrics, ModifySpec, MountSpec,
    Request::{self, *},
    Response, SandboxInfo, SandboxList, SandboxSpec, SandboxState, SecretEntry, SharedVolumeRef,
    SnapshotInfo, StreamEvent, VolumeCheckpointInfo, VolumeCopySpec, VolumeInfo, VolumeRestoreSpec,
    VolumeSpec,
};

use crate::builder::SandboxBuilder;
use crate::connection::{default_helper_socket, nanosb_home, sandbox_control_socket, Connection};
use crate::error::{Error, Result};

/// How long a call that copies disks may take.
const COPY_TIMEOUT: Duration = Duration::from_secs(30 * 60);

fn shared(volume: &str) -> SharedVolumeRef {
    SharedVolumeRef {
        volume: volume.to_string(),
    }
}

/// The backend a client talks to.
#[derive(Debug, Clone)]
pub enum Backend {
    /// A local Unix-socket helper or sandbox control socket.
    Local {
        socket: PathBuf,
        /// When set, requests omit `name` (the socket is bound to one sandbox).
        sandbox: Option<String>,
    },
    /// A future remote HTTPS backend (D6).
    Cloud { endpoint: String },
}

/// A protocol client. Cloneable; each call dials the socket and re-negotiates.
#[derive(Debug, Clone)]
pub struct SandboxClient {
    backend: Backend,
    caps: Vec<Capability>,
    /// Per-call read/write timeout; `None` keeps the 30 s default.
    timeout: Option<Duration>,
}

/// Drop [`Capability::Unknown`] entries (capabilities from a newer helper that
/// this client does not understand) so [`SandboxClient::capabilities`] lists
/// only what this client can gate on.
fn known_capabilities(caps: &[Capability]) -> Vec<Capability> {
    caps.iter()
        .copied()
        .filter(|c| *c != Capability::Unknown)
        .collect()
}

impl SandboxClient {
    /// Connect to the default global helper daemon (`$HOME/.nanosandbox/helper.sock`).
    pub fn local() -> Result<Self> {
        Self::connect(default_helper_socket())
    }

    /// Connect to an arbitrary socket path.
    pub fn connect(socket: impl Into<PathBuf>) -> Result<Self> {
        let socket = socket.into();
        let conn = Connection::dial(&socket)?;
        let caps = known_capabilities(&conn.capabilities().capabilities);
        Ok(Self {
            backend: Backend::Local {
                socket,
                sandbox: None,
            },
            caps,
            timeout: None,
        })
    }

    /// Probe `socket` with a bounded `hello` and return the helper's versions
    /// and capabilities without enforcing protocol compatibility (see
    /// [`crate::connection::probe_hello`]). `Err(Error::Connect(_))` means
    /// nothing is listening.
    pub fn probe(socket: &std::path::Path, timeout: Duration) -> Result<HelloResponse> {
        crate::connection::probe_hello(socket, timeout)
    }

    /// Connect to a specific sandbox's control socket.
    pub fn for_sandbox(name: impl Into<String>) -> Result<Self> {
        let name = name.into();
        let socket = sandbox_control_socket(&name);
        let conn = Connection::dial(&socket)?;
        let caps = known_capabilities(&conn.capabilities().capabilities);
        Ok(Self {
            backend: Backend::Local {
                socket,
                sandbox: Some(name),
            },
            caps,
            timeout: None,
        })
    }

    /// A stub Cloud client (D6). All verbs return `Unsupported` until WS-cloud.
    pub fn cloud(endpoint: impl Into<String>) -> Self {
        Self {
            backend: Backend::Cloud {
                endpoint: endpoint.into(),
            },
            caps: Vec::new(),
            timeout: None,
        }
    }

    /// Capabilities advertised by the connected helper.
    pub fn capabilities(&self) -> &[Capability] {
        &self.caps
    }

    /// Whether the connected helper supports `cap`. Always false for
    /// [`Capability::Unknown`] (a capability newer than this client).
    pub fn supports(&self, cap: Capability) -> bool {
        cap != Capability::Unknown && self.caps.contains(&cap)
    }

    /// Ensure the connected helper supports `cap`, else return an error.
    pub fn require(&self, cap: Capability) -> Result<()> {
        if self.supports(cap) {
            Ok(())
        } else {
            Err(Error::Unsupported(format!(
                "helper does not advertise capability '{}'",
                cap.as_str()
            )))
        }
    }

    fn socket(&self) -> Result<(&PathBuf, &Option<String>)> {
        match &self.backend {
            Backend::Local { socket, sandbox } => Ok((socket, sandbox)),
            Backend::Cloud { .. } => Err(Error::Unsupported(
                "cloud backend is not implemented yet".into(),
            )),
        }
    }

    /// Open a fresh negotiated connection.
    fn open(&self) -> Result<Connection> {
        let (socket, _) = self.socket()?;
        match self.timeout {
            Some(t) => Connection::dial_with_timeout(socket, t),
            None => Connection::dial(socket),
        }
    }

    /// A copy of this client whose calls (including the `hello` handshake)
    /// time out after `timeout` instead of 30 s. Streams clear the read
    /// timeout themselves and are unaffected.
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.timeout = Some(timeout);
        self
    }

    /// Resolve a `name` for a request: use the explicit name, else the socket's
    /// bound sandbox, else error.
    fn resolve_name(&self, name: Option<&str>) -> Result<Option<String>> {
        if let Some(n) = name {
            return Ok(Some(n.to_string()));
        }
        let (_, bound) = self.socket()?;
        if let Some(b) = bound {
            return Ok(Some(b.clone()));
        }
        Ok(None)
    }

    fn name_arg(&self, name: Option<&str>) -> Result<Option<String>> {
        Ok(self
            .resolve_name(name)?
            .filter(|_| matches!(&self.backend, Backend::Local { sandbox: None, .. })))
    }

    fn call(&self, req: &Request) -> Result<Response> {
        self.open()?.call(req)
    }

    // ── lifecycle ──────────────────────────────────────────────────────

    /// Ping the helper; returns its version string.
    pub fn ping(&self) -> Result<String> {
        match self.call(&Ping)? {
            Response::Pong { version } | Response::Ok { version } => Ok(version),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Create a sandbox and return a handle bound to it.
    pub fn create(&self, spec: SandboxSpec) -> Result<Sandbox> {
        let name = spec
            .name
            .clone()
            .ok_or_else(|| Error::unexpected("spec.name is required to create"))?;
        // A shared volume that is only read is copied first, and one to write to
        // may still be saved after the last sandbox stopped.
        let client = if spec.mounts.iter().any(|m| m.volume.is_some()) {
            self.copying()
        } else {
            self.clone()
        };
        let req = Create(Box::new(nanosb_protocol::CreateRequest { spec }));
        match client.call(&req)? {
            Response::Ok { .. } | Response::Sandbox(_) => Ok(Sandbox::bound(self.clone(), name)),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Create from a [`SandboxBuilder`].
    pub fn create_with(&self, builder: SandboxBuilder) -> Result<Sandbox> {
        self.create(builder.build())
    }

    /// Get a handle for an existing sandbox by name.
    pub fn sandbox(&self, name: impl Into<String>) -> Sandbox {
        Sandbox::bound(self.clone(), name.into())
    }

    /// List sandboxes (running only unless `all`).
    pub fn list(&self, all: bool) -> Result<Vec<SandboxInfo>> {
        match self.call(&List {
            all,
            limit: None,
            cursor: None,
            label: None,
        })? {
            Response::List(l) => Ok(l.sandboxes),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// List sandboxes filtered by a label selector.
    pub fn list_with_label(&self, label: &str, all: bool) -> Result<Vec<SandboxInfo>> {
        match self.call(&List {
            all,
            limit: None,
            cursor: None,
            label: Some(label.to_string()),
        })? {
            Response::List(l) => Ok(l.sandboxes),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// List one page of sandboxes with `limit`/`cursor`/`label`; returns the
    /// page plus the `next_cursor` for the following page.
    pub fn list_page(
        &self,
        limit: Option<usize>,
        cursor: Option<String>,
        label: Option<&str>,
    ) -> Result<SandboxList> {
        match self.call(&List {
            all: true,
            limit,
            cursor,
            label: label.map(String::from),
        })? {
            Response::List(l) => Ok(l),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Get a sandbox's info.
    pub fn get(&self, name: &str) -> Result<SandboxInfo> {
        match self.call(&Get {
            name: name.to_string(),
        })? {
            Response::Sandbox(info) => Ok(info),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    // ── volumes (sandbox-independent surface mirrored per language) ─────
    //
    // Host-level: these send no sandbox `name`, so the helper answers from
    // the host volume registry (`$NANOSB_HOME/volumes`) with no sandbox
    // running. The per-sandbox [`Sandbox::volume_list`] & co. are unchanged.

    /// List every volume in the host registry.
    pub fn volume_list(&self) -> Result<Vec<VolumeInfo>> {
        match self.call(&VolumeList { name: None })? {
            Response::Volumes { volumes } => Ok(volumes),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Create a volume in the host registry (`invalid_state` if the name is
    /// taken).
    pub fn volume_create(&self, volume: VolumeSpec) -> Result<VolumeInfo> {
        match self.call(&VolumeCreate(nanosb_protocol::VolumeCreateSpec {
            name: None,
            volume,
        }))? {
            Response::Volume(v) => Ok(v),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Get one volume from the host registry.
    pub fn volume_get(&self, volume: &str) -> Result<VolumeInfo> {
        match self.call(&VolumeGet(nanosb_protocol::VolumeRef {
            name: None,
            volume: volume.to_string(),
        }))? {
            Response::Volume(v) => Ok(v),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// The host path backing a volume: its disk image or directory, else the
    /// resolved `$NANOSB_HOME/volumes/<name>` path.
    pub fn volume_fs(&self, volume: &str) -> Result<PathBuf> {
        let info = self.volume_get(volume)?;
        Ok(match info.disk_image.or(info.dir) {
            Some(path) => PathBuf::from(path),
            None => nanosb_home().join("volumes").join(volume),
        })
    }

    /// Remove a volume from the host registry. The helper refuses
    /// (`invalid_state`) while a running sandbox mounts it.
    pub fn volume_remove(&self, volume: &str) -> Result<()> {
        // Waits while a version of the volume is saved.
        match self
            .copying()
            .call(&VolumeRemove(nanosb_protocol::VolumeRef {
                name: None,
                volume: volume.to_string(),
            }))? {
            Response::Ok { .. } => Ok(()),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    // ── shared volumes ─────────────────────────────────────────────────

    /// This client for a call that may copy a whole disk, where the host cannot
    /// clone files. A longer limit of the caller stays.
    fn copying(&self) -> Self {
        let limit = self.timeout.map_or(COPY_TIMEOUT, |t| t.max(COPY_TIMEOUT));
        self.clone().with_timeout(limit)
    }

    /// Save the present content of a shared volume as a version. A sandbox
    /// that uses it goes on; where the host cannot clone files it must be
    /// stopped first (`invalid_state`).
    pub fn volume_checkpoint(&self, volume: &str) -> Result<VolumeCheckpointInfo> {
        match self.copying().call(&VolumeCheckpoint(shared(volume)))? {
            Response::VolumeCheckpoint(c) => Ok(c),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// The saved versions of a shared volume, newest first.
    pub fn volume_checkpoints(&self, volume: &str) -> Result<Vec<VolumeCheckpointInfo>> {
        match self.call(&VolumeCheckpoints(shared(volume)))? {
            Response::VolumeCheckpoints { checkpoints } => Ok(checkpoints),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Make a saved version the content of a shared volume that no sandbox
    /// uses. What it holds now is saved as a version first.
    pub fn volume_restore(&self, volume: &str, checkpoint: &str) -> Result<VolumeInfo> {
        match self.copying().call(&VolumeRestore(VolumeRestoreSpec {
            volume: volume.to_string(),
            checkpoint: checkpoint.to_string(),
        }))? {
            Response::Volume(v) => Ok(v),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Make the shared volume `new_name` with the present content of
    /// `volume`. Later changes to one do not reach the other.
    pub fn volume_copy(&self, volume: &str, new_name: &str) -> Result<VolumeInfo> {
        match self.copying().call(&VolumeCopy(VolumeCopySpec {
            volume: volume.to_string(),
            new_name: new_name.to_string(),
        }))? {
            Response::Volume(v) => Ok(v),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    // ── snapshots ──────────────────────────────────────────────────────

    /// List snapshots known to the helper.
    pub fn snapshots(&self) -> Result<Vec<SnapshotInfo>> {
        match self.call(&SnapshotList)? {
            Response::Snapshots { snapshots } => Ok(snapshots),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    // ── images (helper-only, `images` capability) ──────────────────────

    /// List the helper's cached OCI images, with the sandboxes using each.
    pub fn image_list(&self) -> Result<Vec<ImageInfo>> {
        self.require(Capability::Images)?;
        match self.call(&ImageList)? {
            Response::Images { images } => Ok(images),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Pull `reference`, invoking `on_progress` for each progress frame until
    /// the pull completes. Use [`Self::image_pull_stream`] to cancel from
    /// another thread.
    pub fn image_pull<F>(&self, reference: &str, mut on_progress: F) -> Result<()>
    where
        F: FnMut(ImagePullProgress),
    {
        let mut stream = self.image_pull_stream(reference)?;
        while let Some(p) = stream.next()? {
            on_progress(p);
        }
        Ok(())
    }

    /// Start a pull and return its progress stream. Closing the stream (via
    /// [`ImagePullStream::closer`]) hangs up, which makes the helper abort the
    /// pull; nothing partial is left marked as cached.
    pub fn image_pull_stream(&self, reference: &str) -> Result<ImagePullStream> {
        self.require(Capability::Images)?;
        let mut conn = self.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&ImagePull(ImagePullSpec {
            reference: reference.to_string(),
        }))?;
        let (stream, reader, scratch) = conn.into_parts();
        Ok(ImagePullStream {
            stream,
            reader,
            scratch,
            ended: false,
        })
    }

    /// Remove a cached image. The helper answers `invalid_state` while a
    /// sandbox uses it (unless `force`; never while a running one does).
    pub fn image_remove(&self, reference: &str, force: bool) -> Result<()> {
        self.require(Capability::Images)?;
        match self.call(&ImageRemove(ImageRemoveSpec {
            reference: reference.to_string(),
            force,
        }))? {
            Response::Ok { .. } => Ok(()),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Remove every cached image no sandbox uses.
    pub fn image_prune(&self) -> Result<ImagePruneResult> {
        self.require(Capability::Images)?;
        match self.call(&ImagePrune)? {
            Response::ImagePruned(r) => Ok(r),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }
}

fn is_stream_end(ev: &GuestEvent) -> bool {
    matches!(ev, GuestEvent::Exit { .. } | GuestEvent::Error { .. })
}

/// A handle bound to a specific sandbox.
#[derive(Debug, Clone)]
pub struct Sandbox {
    client: SandboxClient,
    name: String,
    files_as_user: bool,
}

impl Sandbox {
    fn bound(client: SandboxClient, name: String) -> Self {
        Self {
            client,
            name,
            files_as_user: false,
        }
    }

    /// Make directories and streamed writes of this handle as the sandbox's
    /// `user`, so that user can edit them, also where file calls are root's
    /// (Docker, or a spec `command`). An older helper ignores it.
    pub fn files_as_workload_user(mut self) -> Self {
        self.files_as_user = true;
        self
    }

    /// The sandbox name.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The underlying client.
    pub fn client(&self) -> &SandboxClient {
        &self.client
    }

    fn name_arg(&self) -> Result<Option<String>> {
        self.client.name_arg(Some(&self.name))
    }

    // ── lifecycle ──────────────────────────────────────────────────────

    /// Current lifecycle state.
    pub fn state(&self) -> Result<SandboxState> {
        match self.client.call(&Status {
            name: self.name_arg()?,
        })? {
            Response::Status { state, .. } => Ok(state),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// In-VM Docker daemon status; `None` when Docker is not enabled for the
    /// sandbox (or the guest has not reported yet).
    pub fn docker_status(&self) -> Result<Option<DockerStatus>> {
        match self.client.call(&Status {
            name: self.name_arg()?,
        })? {
            Response::Status { docker, .. } => Ok(docker),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Full info (`get`).
    pub fn info(&self) -> Result<SandboxInfo> {
        self.client.get(&self.name)
    }

    /// Start the sandbox. A running sandbox acks immediately; a stopped sandbox
    /// has no supervisor, so the request falls back to the helper, which starts
    /// it from its persisted spec. Its environment is in no file: when the helper
    /// can't find a part of it again, the start is refused with the names; give
    /// it with [`Self::start_with_env`].
    pub fn start(&self) -> Result<()> {
        if self.is_helper_bound() {
            return self.ack(Start {
                name: self.name_arg()?,
                env: None,
            });
        }
        let req = Start {
            name: self.name_arg()?,
            env: None,
        };
        match self.ack(req) {
            Err(e) if e.is_missing_endpoint() => {
                self.on_helper()?.sandbox(self.name.clone()).ack(Start {
                    name: Some(self.name.clone()),
                    env: None,
                })
            }
            other => other,
        }
    }

    /// Re-boot the sandbox. A running sandbox restarts in place (same supervisor
    /// and socket); a stopped sandbox is started by the helper from its spec.
    ///
    /// The ack is read without the default 30 s per-request timeout: an
    /// in-place restart drains dockerd, stops, re-boots and waits for the guest
    /// exec agent, which can take longer. The supervisor bounds the wait itself
    /// (it answers `timeout` after 900 s), so the call cannot hang forever on a
    /// live supervisor.
    pub fn restart(&self) -> Result<()> {
        if self.is_helper_bound() {
            self.client.require(Capability::Restart)?;
            return self.ack_unbounded(Restart {
                name: self.name_arg()?,
                env: None,
            });
        }
        let req = Restart {
            name: self.name_arg()?,
            env: None,
        };
        match self.ack_unbounded(req) {
            Err(e) if e.is_missing_endpoint() => {
                let helper = self.on_helper()?;
                helper.require(Capability::Restart)?;
                helper.sandbox(self.name.clone()).ack_unbounded(Restart {
                    name: Some(self.name.clone()),
                    env: None,
                })
            }
            other => other,
        }
    }

    /// [`Self::start`] of a stopped sandbox with the environment it had at its
    /// create, or the part of it that the helper can't find. Refused for one that
    /// runs, and by a helper that would ignore it.
    pub fn start_with_env(&self, env: &HashMap<String, String>) -> Result<()> {
        self.stopped_with_env(env, |name, env| Start { name, env })
    }

    /// [`Self::start_with_env`], waiting as long as [`Self::restart`] does.
    pub fn restart_with_env(&self, env: &HashMap<String, String>) -> Result<()> {
        self.stopped_with_env(env, |name, env| Restart { name, env })
    }

    fn stopped_with_env(
        &self,
        env: &HashMap<String, String>,
        req: fn(Option<String>, Option<HashMap<String, String>>) -> Request,
    ) -> Result<()> {
        let helper = match self.is_helper_bound() {
            true => self.client.clone(),
            false => self.on_helper()?,
        };
        helper.require(Capability::StartEnv)?;
        let req = req(Some(self.name.clone()), Some(env.clone()));
        helper.sandbox(self.name.clone()).ack_unbounded(req)
    }

    fn is_helper_bound(&self) -> bool {
        matches!(&self.client.backend, Backend::Local { sandbox: None, .. })
    }

    fn on_helper(&self) -> Result<SandboxClient> {
        match SandboxClient::local() {
            Ok(client) => Ok(client),
            Err(e) => Err(Error::Protocol(
                nanosb_protocol::ProtocolError::invalid_state(format!(
                    "helper is not running; cannot start stopped sandbox '{}': {e}",
                    self.name
                )),
            )),
        }
    }

    pub fn stop(&self, force: bool) -> Result<()> {
        self.ack(Stop {
            name: self.name_arg()?,
            force,
        })
    }

    pub fn kill(&self) -> Result<()> {
        self.ack(Kill {
            name: self.name_arg()?,
            signal: None,
        })
    }

    /// Kill the sandbox with a signal selector: `SIGTERM` requests a graceful
    /// stop, `SIGKILL` force-stops immediately. Any other signal is rejected
    /// locally; the wire surface does not deliver arbitrary signals.
    pub fn kill_with(&self, signal: i32) -> Result<()> {
        const SIGKILL: i32 = 9;
        const SIGTERM: i32 = 15;
        if signal != SIGTERM && signal != SIGKILL {
            return Err(Error::Protocol(nanosb_protocol::ProtocolError::new(
                nanosb_protocol::ErrorCode::Unsupported,
                format!("kill signal {signal} is not supported; use SIGTERM (15) or SIGKILL (9)"),
            )));
        }
        self.client.require(Capability::Lifecycle)?;
        self.ack(Kill {
            name: self.name_arg()?,
            signal: Some(signal),
        })
    }

    /// Block until the sandbox reaches a terminal state (`stopped`/`error`),
    /// returning `(exit_code, exited_at_ms, state)`. `timeout` bounds the wait;
    /// `None` waits indefinitely. Requires the `wait` capability.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<(i32, u64, SandboxState)> {
        self.client.require(Capability::Wait)?;
        let timeout_secs = timeout.map(|d| d.as_secs().max(1));
        match self.client.call(&Wait {
            name: self.name_arg()?,
            timeout_secs,
        })? {
            Response::Wait {
                exit_code,
                exited_at_ms,
                state,
            } => Ok((exit_code, exited_at_ms, state)),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Refused for a sandbox whose workspace is on its own disk (Windows,
    /// `nanosb apply`), whatever `force` says: [`Self::remove_anyway`].
    pub fn remove(&self, force: bool) -> Result<()> {
        self.ack(Remove {
            name: self.name_arg()?,
            force,
            discard_unsaved: false,
        })
    }

    /// [`Self::remove`] also with work only the sandbox's disk has: it is lost.
    /// Only on the user's word.
    pub fn remove_anyway(&self, force: bool) -> Result<()> {
        self.ack(Remove {
            name: self.name_arg()?,
            force,
            discard_unsaved: true,
        })
    }

    /// Request a graceful drain.
    pub fn drain(&self) -> Result<()> {
        self.ack(Drain {
            name: self.name_arg()?,
        })
    }

    /// Keepalive touch.
    pub fn touch(&self) -> Result<()> {
        self.ack(Touch {
            name: self.name_arg()?,
        })
    }

    pub fn pause(&self) -> Result<()> {
        self.client.require(Capability::Pause)?;
        self.ack(Pause {
            name: self.name_arg()?,
        })
    }

    pub fn resume(&self) -> Result<()> {
        self.client.require(Capability::Pause)?;
        self.ack(Resume {
            name: self.name_arg()?,
        })
    }

    /// Modify mutable sandbox settings.
    pub fn modify(&self, spec: ModifySpec) -> Result<()> {
        self.ack(Modify {
            name: self.name_arg()?,
            spec,
        })
    }

    /// Poll `state()` until the sandbox is `Stopped`, or return `Timeout` once
    /// `timeout` elapses. An `Error` state is surfaced immediately.
    pub fn wait_until_stopped(&self, timeout: Duration) -> Result<SandboxState> {
        let deadline = Instant::now() + timeout;
        loop {
            match self.state() {
                Ok(SandboxState::Stopped) => return Ok(SandboxState::Stopped),
                Ok(SandboxState::Error) => {
                    return Err(Error::unexpected(
                        "sandbox entered error state while waiting",
                    ))
                }
                Ok(_) => {}
                // A dropped connection mid-teardown (a supervisor still
                // shutting down) is not stopped yet: keep polling until the
                // final state is recorded.
                Err(Error::Protocol(p))
                    if p.code == nanosb_protocol::ErrorCode::Transport
                        || p.message.starts_with("transport:") => {}
                // A stopped sandbox's control socket is gone; any other
                // failure means it stopped.
                Err(_) => return Ok(SandboxState::Stopped),
            }
            if Instant::now() >= deadline {
                return Err(Error::Timeout(format!(
                    "sandbox '{}' did not stop within {timeout:?}",
                    self.name
                )));
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    fn ack(&self, req: Request) -> Result<()> {
        match self.client.call(&req)? {
            Response::Ok { .. } => Ok(()),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// [`Self::ack`] without the connection's read timeout, for requests the
    /// server bounds itself (see [`Self::restart`]).
    fn ack_unbounded(&self, req: Request) -> Result<()> {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        match conn.call(&req)? {
            Response::Ok { .. } => Ok(()),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    // ── execution ──────────────────────────────────────────────────────

    /// Run a command and buffer its output.
    pub fn exec(&self, command: &str, args: &[&str]) -> Result<ExecResult> {
        let mut req = ExecRequest::new(command);
        req.name = self.name_arg()?;
        req.args = args.iter().map(|s| s.to_string()).collect();
        self.exec_with(req)
    }

    /// Run a command with full options.
    pub fn exec_with(&self, req: ExecRequest) -> Result<ExecResult> {
        match self.client.call(&Exec(Box::new(req)))? {
            Response::ExecResult(r) => Ok(r),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Run a script through the guest shell.
    pub fn shell(&self, script: &str) -> Result<ExecResult> {
        let req = nanosb_protocol::ShellRequest {
            name: self.name_arg()?,
            script: script.to_string(),
            cwd: None,
            env: HashMap::new(),
            user: None,
            timeout_secs: None,
        };
        match self.client.call(&Shell(Box::new(req)))? {
            Response::ExecResult(r) => Ok(r),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Run a script through the guest shell, streaming events via `exec_stream`
    /// with the `shell` flag set.
    pub fn shell_stream<F>(&self, script: &str, on_event: F) -> Result<i32>
    where
        F: FnMut(GuestEvent),
    {
        let mut req = ExecRequest::new(script);
        req.name = self.name_arg()?;
        req.shell = true;
        self.exec_stream(req, on_event)
    }

    /// Run a command, invoking `on_event` for each streamed guest event and
    /// returning the exit code.
    pub fn exec_stream<F>(&self, req: ExecRequest, mut on_event: F) -> Result<i32>
    where
        F: FnMut(GuestEvent),
    {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&ExecStream(Box::new(req)))?;
        let mut code = -1;
        while let Some(resp) = conn.next_response()? {
            match resp {
                Response::Guest(ev) => {
                    let end = is_stream_end(&ev);
                    if let GuestEvent::Exit { code: c } = ev {
                        code = c;
                    }
                    if let GuestEvent::Error { ref message } = ev {
                        let msg = message.clone();
                        on_event(ev);
                        return Err(Error::unexpected(msg));
                    }
                    on_event(ev);
                    if end {
                        break;
                    }
                }
                Response::Error(e) => return Err(Error::Protocol(e)),
                _ => {}
            }
        }
        Ok(code)
    }

    /// Run a command, giving each guest event to `on_event` until it answers
    /// `false`, the command ends, or `deadline` passes. Then the connection is
    /// closed, which ends the guest's process: nothing goes on in the
    /// background. `Some(code)` when the command ended by itself.
    pub fn exec_stream_until<F>(
        &self,
        req: ExecRequest,
        deadline: Instant,
        on_event: F,
    ) -> Result<Option<i32>>
    where
        F: FnMut(GuestEvent) -> bool,
    {
        self.exec_stream_with_input_until(req, "", deadline, on_event)
    }

    /// [`Sandbox::exec_stream_until`] with `input` sent to the command's
    /// stdin first, as `exec_input` frames of at most [`INPUT_CHUNK`]
    /// bytes each (a frame stays well under the helper's line limit, JSON
    /// escapes included). The wire has no end of input for an exec: the
    /// command reads as many bytes as it is told (`head -c <n>`).
    pub fn exec_stream_with_input_until<F>(
        &self,
        mut req: ExecRequest,
        input: &str,
        deadline: Instant,
        mut on_event: F,
    ) -> Result<Option<i32>>
    where
        F: FnMut(GuestEvent) -> bool,
    {
        if req.name.is_none() {
            req.name = self.name_arg()?;
        }
        let mut conn = self.client.open()?;
        conn.call_stream(&ExecStream(Box::new(req)))?;
        let mut deadline = deadline;
        // The command can end before it has read all, and the helper hangs up after it:
        // how it ended, and what it said, is there to read then.
        let mut cut_off = None;
        for data in input_chunks(input, INPUT_CHUNK) {
            let data = data.to_string();
            if let Err(e) = conn.send(&ExecInput { data }) {
                if !conn.hung_up {
                    return Err(e);
                }
                deadline = deadline.min(Instant::now() + HANG_UP_WAIT);
                cut_off = Some(e);
                break;
            }
        }
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                if let Some(e) = cut_off {
                    return Err(e);
                }
                return Err(Error::Timeout("the command did not end in time".into()));
            }
            match conn.set_read_timeout(left) {
                // macOS says so of a socket whose other side is gone: a read of it ends
                // by itself.
                Err(Error::Io(e)) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                set => set?,
            }
            let next = conn.next_response();
            if !matches!(next, Ok(Some(_))) {
                if let Some(e) = cut_off {
                    return Err(e);
                }
            }
            let resp = match next {
                Ok(r) => r,
                // A read the deadline cut short (whatever the transport calls
                // it; a Windows pipe's timer may fire a tick before it).
                Err(_) if Instant::now() + TIMER_SLACK >= deadline => {
                    return Err(Error::Timeout("the command did not end in time".into()));
                }
                Err(e) => return Err(e),
            };
            match resp {
                Some(Response::Guest(GuestEvent::Exit { code })) => return Ok(Some(code)),
                Some(Response::Guest(GuestEvent::Error { message })) => {
                    return Err(Error::unexpected(message))
                }
                Some(Response::Guest(ev)) => {
                    if !on_event(ev) {
                        return Ok(None);
                    }
                }
                Some(Response::Error(e)) => return Err(Error::Protocol(e)),
                Some(_) => {}
                None => return Ok(None),
            }
        }
    }

    /// Attach to the sandbox console, invoking `on_event` for each frame.
    pub fn attach<F>(&self, mut on_event: F) -> Result<()>
    where
        F: FnMut(GuestEvent),
    {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&Attach {
            name: self.name_arg()?,
        })?;
        while let Some(resp) = conn.next_response()? {
            match resp {
                Response::Guest(ev) => {
                    let end = is_stream_end(&ev);
                    on_event(ev);
                    if end {
                        break;
                    }
                }
                Response::Error(e) => return Err(Error::Protocol(e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Execute the sandbox's configured default workload, with optional
    /// overrides (extra args, env, cwd, rlimits).
    pub fn exec_default(&self, req: ExecDefaultRequest) -> Result<ExecResult> {
        let mut req = req;
        req.name = self.name_arg()?;
        match self.client.call(&Request::ExecDefault(Box::new(req)))? {
            Response::ExecResult(r) => Ok(r),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Attach to the sandbox's default interactive workload.
    pub fn attach_default<F>(&self, mut on_event: F) -> Result<()>
    where
        F: FnMut(GuestEvent),
    {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&Request::AttachDefault {
            name: self.name_arg()?,
        })?;
        while let Some(resp) = conn.next_response()? {
            match resp {
                Response::Guest(ev) => {
                    let end = is_stream_end(&ev);
                    on_event(ev);
                    if end {
                        break;
                    }
                }
                Response::Error(e) => return Err(Error::Protocol(e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Open a live attach session, returning a handle that can drive input and
    /// resize on the same connection while reading console events.
    pub fn attach_session(&self) -> Result<AttachSession> {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&Attach {
            name: self.name_arg()?,
        })?;
        Ok(AttachSession {
            conn,
            pending: std::collections::VecDeque::new(),
            ended: false,
        })
    }

    /// Open a tty `exec_stream` session: the command runs on a PTY and the
    /// returned handle can send live stdin and resize frames on the same
    /// connection while reading guest events. Requires the `exec_pty`
    /// capability. The request's `tty` flag is forced on; set `cols`/`rows`
    /// for the initial PTY size.
    pub fn exec_pty(&self, mut req: ExecRequest) -> Result<ExecPtySession> {
        self.client.require(Capability::ExecPty)?;
        req.name = self.name_arg()?;
        req.tty = true;
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&ExecStream(Box::new(req)))?;
        Ok(ExecPtySession {
            conn,
            pending: std::collections::VecDeque::new(),
            ended: false,
        })
    }

    /// Write raw bytes to the workload's console stdin (PID 1 stdin).
    pub fn write_stdin(&self, data: &str) -> Result<()> {
        self.ack(Request::ConsoleInput {
            data: data.to_string(),
        })
    }

    /// Close the workload's console stdin, signalling EOF (so `cat` exits).
    pub fn close_stdin(&self) -> Result<()> {
        self.ack(Request::ConsoleInputClose)
    }

    // ── observability ──────────────────────────────────────────────────

    /// Fetch the current metrics snapshot.
    pub fn metrics(&self) -> Result<Metrics> {
        match self.client.call(&Request::Metrics {
            name: self.name_arg()?,
        })? {
            Response::Metrics(m) => Ok(m),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Stream metrics snapshots, invoking `on_event` until the stream ends.
    pub fn metrics_stream<F>(&self, interval_ms: Option<u64>, mut on_event: F) -> Result<()>
    where
        F: FnMut(Metrics),
    {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&MetricsStream {
            name: self.name_arg()?,
            interval_ms,
        })?;
        while let Some(resp) = conn.next_response()? {
            match resp {
                Response::Event(StreamEvent::Metrics(m)) => on_event(m),
                Response::Event(StreamEvent::Done) => break,
                Response::Error(e) => return Err(Error::Protocol(e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Read buffered log lines (respecting `tail`/`cursor`).
    pub fn logs(&self, tail: Option<usize>) -> Result<Vec<LogLine>> {
        let req = LogsSpec {
            name: self.name_arg()?,
            follow: false,
            tail,
            cursor: None,
            source: None,
        };
        match self.client.call(&Logs(req))? {
            Response::Logs { lines, .. } => Ok(lines),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Follow logs, invoking `on_line` until the stream ends.
    pub fn logs_follow<F>(&self, tail: Option<usize>, mut on_line: F) -> Result<()>
    where
        F: FnMut(LogLine),
    {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&Logs(LogsSpec {
            name: self.name_arg()?,
            follow: true,
            tail,
            cursor: None,
            source: None,
        }))?;
        while let Some(resp) = conn.next_response()? {
            match resp {
                Response::Event(StreamEvent::Log(line)) => on_line(line),
                Response::Event(StreamEvent::Done) => break,
                Response::Error(e) => return Err(Error::Protocol(e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Read buffered log lines with `tail`/`cursor`/`source` filters.
    pub fn logs_with(
        &self,
        tail: Option<usize>,
        cursor: Option<u64>,
        source: Option<LogSource>,
    ) -> Result<Vec<LogLine>> {
        let req = LogsSpec {
            name: self.name_arg()?,
            follow: false,
            tail,
            cursor,
            source,
        };
        match self.client.call(&Logs(req))? {
            Response::Logs { lines, .. } => Ok(lines),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Follow logs with `tail`/`cursor`/`source` filters, invoking `on_line`
    /// until the stream ends.
    pub fn logs_follow_with<F>(
        &self,
        tail: Option<usize>,
        cursor: Option<u64>,
        source: Option<LogSource>,
        mut on_line: F,
    ) -> Result<()>
    where
        F: FnMut(LogLine),
    {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&Logs(LogsSpec {
            name: self.name_arg()?,
            follow: true,
            tail,
            cursor,
            source,
        }))?;
        while let Some(resp) = conn.next_response()? {
            match resp {
                Response::Event(StreamEvent::Log(line)) => on_line(line),
                Response::Event(StreamEvent::Done) => break,
                Response::Error(e) => return Err(Error::Protocol(e)),
                _ => {}
            }
        }
        Ok(())
    }

    /// Open a log follow stream that can be ended from another thread: read
    /// lines with [`LogStream::next`], and call [`LogStreamCloser::close`]
    /// (from [`LogStream::closer`]) to hang up — a reader blocked in `next`
    /// then returns `None` promptly.
    pub fn logs_stream(
        &self,
        tail: Option<usize>,
        cursor: Option<u64>,
        source: Option<LogSource>,
    ) -> Result<LogStream> {
        let mut conn = self.client.open()?;
        conn.clear_read_timeout()?;
        conn.call_stream(&Logs(LogsSpec {
            name: self.name_arg()?,
            follow: true,
            tail,
            cursor,
            source,
        }))?;
        let (stream, reader, scratch) = conn.into_parts();
        Ok(LogStream {
            stream,
            reader,
            scratch,
            ended: false,
        })
    }

    // ── filesystem ─────────────────────────────────────────────────────

    fn fs_path(&self, path: &str) -> Result<FsPathSpec> {
        Ok(FsPathSpec {
            name: self.name_arg()?,
            path: path.to_string(),
            offset: None,
            length: None,
        })
    }

    /// Read a file's bytes.
    pub fn fs_read(&self, path: &str) -> Result<Vec<u8>> {
        let mut spec = self.fs_path(path)?;
        spec.offset = None;
        spec.length = None;
        match self.client.call(&FsRead(spec))? {
            Response::FsData { data_base64, .. } => nanosb_protocol::base64_decode(&data_base64)
                .ok_or_else(|| Error::unexpected("invalid base64 from helper")),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Read a file's bytes between `offset` and `offset+length`.
    pub fn fs_read_range(&self, path: &str, offset: u64, length: u64) -> Result<Vec<u8>> {
        let mut spec = self.fs_path(path)?;
        spec.offset = Some(offset);
        spec.length = Some(length);
        match self.client.call(&FsRead(spec))? {
            Response::FsData { data_base64, .. } => nanosb_protocol::base64_decode(&data_base64)
                .ok_or_else(|| Error::unexpected("invalid base64 from helper")),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Read a file in `chunk_size`-byte chunks via `FsRead` offset/length,
    /// invoking `on_chunk` for each chunk until the file is exhausted.
    pub fn fs_read_stream<F>(&self, path: &str, chunk_size: usize, mut on_chunk: F) -> Result<()>
    where
        F: FnMut(&[u8]),
    {
        let chunk_size = chunk_size.max(1) as u64;
        let mut offset = 0u64;
        loop {
            let chunk = self.fs_read_range(path, offset, chunk_size)?;
            if chunk.is_empty() {
                break;
            }
            on_chunk(&chunk);
            if (chunk.len() as u64) < chunk_size {
                break;
            }
            offset += chunk.len() as u64;
        }
        Ok(())
    }

    /// Read a file as UTF-8 text.
    pub fn fs_read_to_string(&self, path: &str) -> Result<String> {
        match self.client.call(&FsReadToString(self.fs_path(path)?))? {
            Response::FsContent { content } => Ok(content),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Write bytes to a file (creating it).
    pub fn fs_write(&self, path: &str, data: &[u8]) -> Result<()> {
        self.fs_write_opts(path, data, false, None)
    }

    fn fs_write_opts(
        &self,
        path: &str,
        data: &[u8],
        append: bool,
        mode: Option<u32>,
    ) -> Result<()> {
        let spec = FsWriteSpec {
            name: self.name_arg()?,
            path: path.to_string(),
            data_base64: nanosb_protocol::base64_encode(data),
            append,
            mode,
        };
        self.ack(FsWrite(spec))
    }

    /// Write a stream, chunking the payload.
    pub fn fs_write_stream(&self, path: &str, data: &[u8], chunk_size: usize) -> Result<()> {
        let mut conn = self.client.open()?;
        conn.call_stream(&FsWriteStream(FsWriteStreamSpec {
            name: self.name_arg()?,
            path: path.to_string(),
            append: false,
            mode: None,
            workload_user: self.files_as_user,
        }))?;
        let chunk_size = chunk_size.max(1);
        let chunks: Vec<&[u8]> = data.chunks(chunk_size).collect();
        if chunks.is_empty() {
            conn.call(&FsData {
                data_base64: String::new(),
                eof: true,
            })?;
            return Ok(());
        }
        for (i, chunk) in chunks.iter().enumerate() {
            let last = i + 1 == chunks.len();
            match conn.call(&FsData {
                data_base64: nanosb_protocol::base64_encode(chunk),
                eof: last,
            })? {
                Response::Ok { .. } => {}
                other => return Err(Error::unexpected(format!("{other:?}"))),
            }
        }
        Ok(())
    }

    /// Write everything `reader` yields to `path` as one `fs_write_stream`,
    /// `chunk_size` bytes per frame, calling `on_progress` with the running
    /// total after each acknowledged chunk. Returns the bytes written.
    pub fn fs_write_from_reader<R, F>(
        &self,
        path: &str,
        mut reader: R,
        chunk_size: usize,
        mut on_progress: F,
    ) -> Result<u64>
    where
        R: std::io::Read,
        F: FnMut(u64),
    {
        let mut conn = self.client.open()?;
        conn.call_stream(&FsWriteStream(FsWriteStreamSpec {
            name: self.name_arg()?,
            path: path.to_string(),
            append: false,
            mode: None,
            workload_user: self.files_as_user,
        }))?;
        let mut buf = vec![0u8; chunk_size.max(1)];
        let mut next = read_full(&mut reader, &mut buf)?;
        let mut total = 0u64;
        loop {
            let chunk = buf[..next].to_vec();
            // Read ahead so the last chunk carries `eof`.
            let after = if next == 0 {
                0
            } else {
                read_full(&mut reader, &mut buf)?
            };
            let eof = after == 0;
            match conn.call(&FsData {
                data_base64: nanosb_protocol::base64_encode(&chunk),
                eof,
            })? {
                Response::Ok { .. } => {}
                other => return Err(Error::unexpected(format!("{other:?}"))),
            }
            total += chunk.len() as u64;
            on_progress(total);
            if eof {
                return Ok(total);
            }
            next = after;
        }
    }

    /// List a directory.
    pub fn fs_list(&self, path: &str) -> Result<Vec<FsEntry>> {
        match self.client.call(&FsList(self.fs_path(path)?))? {
            Response::FsEntries { entries } => Ok(entries),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Stat a path.
    pub fn fs_stat(&self, path: &str) -> Result<FsStat> {
        match self.client.call(&FsStat(self.fs_path(path)?))? {
            Response::FsStat(s) => Ok(s),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Whether a path exists.
    pub fn fs_exists(&self, path: &str) -> Result<bool> {
        match self.client.call(&FsExists(self.fs_path(path)?))? {
            Response::FsExists { exists } => Ok(exists),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// Create a directory.
    pub fn fs_mkdir(&self, path: &str, recursive: bool) -> Result<()> {
        self.ack(FsMkdir(FsMkdirSpec {
            name: self.name_arg()?,
            path: path.to_string(),
            recursive,
            mode: None,
            workload_user: self.files_as_user,
        }))
    }

    /// Remove a file.
    pub fn fs_remove(&self, path: &str) -> Result<()> {
        self.ack(FsRemove(self.fs_path(path)?))
    }

    /// Remove a directory.
    pub fn fs_remove_dir(&self, path: &str, recursive: bool) -> Result<()> {
        self.ack(FsRemoveDir(nanosb_protocol::FsRemoveDirSpec {
            name: self.name_arg()?,
            path: path.to_string(),
            recursive,
        }))
    }

    /// Copy a path inside the guest.
    pub fn fs_copy(&self, from: &str, to: &str) -> Result<()> {
        self.ack(FsCopy(nanosb_protocol::FsCopySpec {
            name: self.name_arg()?,
            from: from.to_string(),
            to: to.to_string(),
        }))
    }

    /// Rename a path inside the guest.
    pub fn fs_rename(&self, from: &str, to: &str) -> Result<()> {
        self.ack(FsRename(nanosb_protocol::FsCopySpec {
            name: self.name_arg()?,
            from: from.to_string(),
            to: to.to_string(),
        }))
    }

    /// Copy a host file/dir into the sandbox.
    pub fn fs_copy_from_host(&self, host_path: &str, guest_path: &str) -> Result<()> {
        self.ack(FsCopyFromHost(FsTransferSpec {
            name: self.name_arg()?,
            host_path: host_path.to_string(),
            guest_path: guest_path.to_string(),
        }))
    }

    /// Copy a guest file/dir out to the host.
    pub fn fs_copy_to_host(&self, guest_path: &str, host_path: &str) -> Result<()> {
        self.ack(FsCopyToHost(FsTransferSpec {
            name: self.name_arg()?,
            host_path: host_path.to_string(),
            guest_path: guest_path.to_string(),
        }))
    }

    // ── volumes ────────────────────────────────────────────────────────

    pub fn volume_create(&self, volume: VolumeSpec) -> Result<VolumeInfo> {
        match self
            .client
            .call(&VolumeCreate(nanosb_protocol::VolumeCreateSpec {
                name: self.name_arg()?,
                volume,
            }))? {
            Response::Volume(v) => Ok(v),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    pub fn volume_list(&self) -> Result<Vec<VolumeInfo>> {
        match self.client.call(&VolumeList {
            name: self.name_arg()?,
        })? {
            Response::Volumes { volumes } => Ok(volumes),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    pub fn volume_get(&self, volume: &str) -> Result<VolumeInfo> {
        match self.client.call(&VolumeGet(nanosb_protocol::VolumeRef {
            name: self.name_arg()?,
            volume: volume.to_string(),
        }))? {
            Response::Volume(v) => Ok(v),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    /// The host directory backing a volume: `VolumeInfo.dir` when the helper
    /// reports one, else the resolved `$NANOSB_HOME/volumes/<name>` path.
    pub fn volume_fs(&self, name: &str) -> Result<PathBuf> {
        let info = self.volume_get(name)?;
        if let Some(dir) = info.dir {
            return Ok(PathBuf::from(dir));
        }
        Ok(nanosb_home().join("volumes").join(name))
    }

    pub fn volume_remove(&self, volume: &str) -> Result<()> {
        self.ack(VolumeRemove(nanosb_protocol::VolumeRef {
            name: self.name_arg()?,
            volume: volume.to_string(),
        }))
    }

    /// Mount an existing volume/dir into the running sandbox.
    pub fn mount_add(&self, mount: MountSpec) -> Result<()> {
        self.ack(MountAdd(nanosb_protocol::MountAddSpec {
            name: self.name_arg()?,
            mount,
        }))
    }

    // ── secrets ────────────────────────────────────────────────────────

    pub fn secret_set(&self, key: &str, value: &str) -> Result<()> {
        self.ack(SecretSet(nanosb_protocol::SecretSetSpec {
            name: self.name_arg()?,
            key: key.to_string(),
            value: value.to_string(),
        }))
    }

    pub fn secret_list(&self) -> Result<Vec<SecretEntry>> {
        match self.client.call(&SecretList {
            name: self.name_arg()?,
        })? {
            Response::Secrets { secrets } => Ok(secrets),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    pub fn secret_remove(&self, key: &str) -> Result<()> {
        self.ack(SecretRemove(nanosb_protocol::SecretRef {
            name: self.name_arg()?,
            key: key.to_string(),
        }))
    }

    // ── snapshots ──────────────────────────────────────────────────────

    /// Copies the sandbox's disks, which can take minutes on a host that can't
    /// clone files: waited for at least 30 minutes, whatever the client's timeout.
    pub fn snapshot_create(&self, dest: Option<&str>) -> Result<SnapshotInfo> {
        match self
            .client
            .copying()
            .call(&SnapshotCreate(nanosb_protocol::SnapshotCreateSpec {
                name: self.name_arg()?,
                dest: dest.map(String::from),
                include_memory: false,
            }))? {
            Response::Snapshot(s) => Ok(s),
            other => Err(Error::unexpected(format!("{other:?}"))),
        }
    }

    pub fn snapshot_restore(&self, snapshot: &str, name: &str) -> Result<()> {
        self.ack(SnapshotRestore(nanosb_protocol::SnapshotRestoreSpec {
            snapshot: snapshot.to_string(),
            name: name.to_string(),
        }))
    }

    pub fn snapshot_fork(&self, snapshot: &str, name: &str) -> Result<()> {
        self.ack(SnapshotFork(nanosb_protocol::SnapshotRestoreSpec {
            snapshot: snapshot.to_string(),
            name: name.to_string(),
        }))
    }

    pub fn snapshot_remove(&self, snapshot: &str) -> Result<()> {
        self.ack(SnapshotRemove {
            snapshot: snapshot.to_string(),
        })
    }
}

/// A live attach session: drive console input/resize and read guest events on
/// the same connection. `read_events` returns `None` once the stream ends.
pub struct AttachSession {
    conn: Connection,
    pending: std::collections::VecDeque<GuestEvent>,
    ended: bool,
}

impl AttachSession {
    /// Send raw bytes to the guest console.
    pub fn send_input(&mut self, bytes: &[u8]) -> Result<()> {
        input_frames(bytes, |data| self.control(&AttachInput { data }))
    }

    /// Resize the attached PTY.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        self.control(&AttachResize { cols, rows })
    }

    /// Send a control request and wait for its `ok` ack, buffering any
    /// interleaved console events so they are not lost or mistaken for the ack.
    fn control(&mut self, req: &Request) -> Result<()> {
        if self.ended {
            return Err(Error::unexpected("attach stream has ended"));
        }
        if let Err(e) = self.conn.send(req) {
            return Err(self.send_failed(e));
        }
        loop {
            match self.conn.next_response()? {
                None => return Err(Error::unexpected("attach stream closed before ack")),
                Some(Response::Ok { .. }) => return Ok(()),
                Some(Response::Error(e)) => {
                    self.ended = true; // nothing follows an error
                    return Err(Error::Protocol(e));
                }
                Some(Response::Guest(ev)) => {
                    if is_stream_end(&ev) {
                        // Kept for `read_events`, like the output before it.
                        self.ended = true;
                        if matches!(ev, GuestEvent::Exit { .. }) {
                            self.pending.push_back(ev);
                        }
                        return Err(Error::unexpected("attach stream ended before ack"));
                    }
                    self.pending.push_back(ev);
                }
                Some(_) => {}
            }
        }
    }

    /// Sending failed with `e`. A helper that hung up may have said why: reads
    /// what it sent, and returns its error if there is one.
    fn send_failed(&mut self, e: Error) -> Error {
        let until = Instant::now() + HANG_UP_WAIT;
        while self.conn.hung_up && !self.ended && Instant::now() < until {
            match self.conn.next_response_until(until) {
                Ok(Some(Response::Error(said))) => {
                    self.ended = true;
                    return Error::Protocol(said);
                }
                Ok(Some(Response::Guest(ev))) => {
                    self.ended = is_stream_end(&ev);
                    if !self.ended || matches!(ev, GuestEvent::Exit { .. }) {
                        self.pending.push_back(ev);
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        e
    }

    /// Read the next guest event, or `None` when the attach stream has ended.
    /// The workload's `Exit` event (with its code) is returned before the
    /// end.
    pub fn read_events(&mut self) -> Result<Option<GuestEvent>> {
        if let Some(ev) = self.pending.pop_front() {
            return Ok(Some(ev));
        }
        if self.ended {
            return Ok(None);
        }
        while let Some(resp) = self.conn.next_response()? {
            match resp {
                Response::Guest(ev) => {
                    if is_stream_end(&ev) {
                        self.ended = true;
                        return Ok(matches!(ev, GuestEvent::Exit { .. }).then_some(ev));
                    }
                    return Ok(Some(ev));
                }
                Response::Error(e) => {
                    self.ended = true;
                    return Err(Error::Protocol(e));
                }
                _ => {}
            }
        }
        Ok(None)
    }
}

/// The most text of one `exec_input` or `attach_input` frame: a longer input is
/// sent in several, as the helper refuses a frame that is too long.
pub const INPUT_CHUNK: usize = 64 * 1024;

/// How early a read timeout may end before the deadline it was set for and
/// still be that deadline: a Windows pipe's timer runs in ticks of about
/// 16 ms.
const TIMER_SLACK: Duration = Duration::from_millis(50);

/// How long what the helper said before it hung up is waited for: it is there
/// already, or never comes.
const HANG_UP_WAIT: Duration = Duration::from_secs(1);

/// Send all of `input`, as text, in frames; an empty one too is a frame.
fn input_frames(input: &[u8], mut send: impl FnMut(String) -> Result<()>) -> Result<()> {
    let text = String::from_utf8_lossy(input);
    if text.is_empty() {
        return send(String::new());
    }
    for piece in input_chunks(&text, INPUT_CHUNK) {
        send(piece.to_string())?;
    }
    Ok(())
}

/// `text` in pieces of at most `max` bytes, each cut at a character's start.
fn input_chunks(text: &str, max: usize) -> impl Iterator<Item = &str> {
    let mut rest = text;
    std::iter::from_fn(move || {
        if rest.is_empty() {
            return None;
        }
        let mut at = rest.len().min(max.max(4));
        while !rest.is_char_boundary(at) {
            at -= 1;
        }
        let (piece, tail) = rest.split_at(at);
        rest = tail;
        Some(piece)
    })
}

/// A live tty exec session: drive stdin/resize and read guest events on the
/// same connection. `read_events` returns `None` once the stream ends.
pub struct ExecPtySession {
    conn: Connection,
    pending: std::collections::VecDeque<GuestEvent>,
    ended: bool,
}

impl ExecPtySession {
    /// Send raw bytes to the guest process's stdin.
    pub fn send_input(&mut self, bytes: &[u8]) -> Result<()> {
        input_frames(bytes, |data| self.control(&ExecInput { data }))
    }

    /// Resize the exec PTY.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        self.control(&ExecResize { cols, rows })
    }

    /// Send a control request and wait for its `ok` ack, buffering any
    /// interleaved guest events so they are not lost or mistaken for the ack.
    fn control(&mut self, req: &Request) -> Result<()> {
        if self.ended {
            return Err(Error::unexpected("exec pty stream has ended"));
        }
        if let Err(e) = self.conn.send(req) {
            return Err(self.send_failed(e));
        }
        loop {
            match self.conn.next_response()? {
                None => return Err(Error::unexpected("exec pty stream closed before ack")),
                Some(Response::Ok { .. }) => return Ok(()),
                Some(Response::Error(e)) => {
                    self.ended = true; // nothing follows an error
                    return Err(Error::Protocol(e));
                }
                Some(Response::Guest(ev)) => {
                    self.ended = is_stream_end(&ev);
                    self.pending.push_back(ev);
                    if self.ended {
                        return Err(Error::unexpected("exec pty stream ended before ack"));
                    }
                }
                Some(_) => {}
            }
        }
    }

    /// Sending failed with `e`. A helper that hung up may have said why: reads
    /// what it sent, and returns its error if there is one.
    fn send_failed(&mut self, e: Error) -> Error {
        let until = Instant::now() + HANG_UP_WAIT;
        while self.conn.hung_up && !self.ended && Instant::now() < until {
            match self.conn.next_response_until(until) {
                Ok(Some(Response::Error(said))) => {
                    self.ended = true;
                    return Error::Protocol(said);
                }
                Ok(Some(Response::Guest(ev))) => {
                    self.ended = is_stream_end(&ev);
                    self.pending.push_back(ev);
                }
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
        }
        e
    }

    /// Read the next guest event, or `None` when the exec stream has ended.
    pub fn read_events(&mut self) -> Result<Option<GuestEvent>> {
        if let Some(ev) = self.pending.pop_front() {
            return Ok((!is_stream_end(&ev)).then_some(ev));
        }
        if self.ended {
            return Ok(None);
        }
        while let Some(resp) = self.conn.next_response()? {
            match resp {
                Response::Guest(ev) => {
                    self.ended = is_stream_end(&ev);
                    return Ok((!self.ended).then_some(ev));
                }
                Response::Error(e) => {
                    self.ended = true;
                    return Err(Error::Protocol(e));
                }
                _ => {}
            }
        }
        Ok(None)
    }
}

impl ExecPtySession {
    /// Split the session into an independent reader and writer so output can
    /// be read on one thread while input/resize frames are written from
    /// another. Events buffered by an earlier `send_input`/`resize` ack wait
    /// are handed to the reader first.
    ///
    /// After a split the writer no longer waits for acks: the supervisor's
    /// `ok` replies arrive on the read side and [`PtyReader::next`] drops them;
    /// an input failure surfaces there as an `Err`.
    pub fn split(self) -> Result<(PtyReader, PtyWriter)> {
        let (stream, reader, scratch) = self.conn.into_parts();
        Ok((
            PtyReader {
                reader,
                scratch,
                pending: self.pending,
                ended: self.ended,
            },
            PtyWriter { stream },
        ))
    }
}

/// The read half of a split [`ExecPtySession`].
pub struct PtyReader {
    reader: std::io::BufReader<nanosb_platform::local::LocalStream>,
    scratch: String,
    pending: std::collections::VecDeque<GuestEvent>,
    ended: bool,
}

impl PtyReader {
    /// Block for the next guest event. The terminal event (`exit` or `error`)
    /// is returned once, then `None`; `None` also on EOF (the stream was
    /// closed, e.g. by [`PtyWriter::shutdown`]). Acks for writer frames are
    /// consumed silently; an error frame (e.g. a failed input write) is `Err`.
    // Fallible (`Result<Option<_>>`), so it cannot be `Iterator::next`.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<GuestEvent>> {
        if let Some(ev) = self.pending.pop_front() {
            return Ok(Some(ev));
        }
        if self.ended {
            return Ok(None);
        }
        loop {
            let frame =
                nanosb_protocol::read_message::<_, Response>(&mut self.reader, &mut self.scratch)?;
            match frame {
                None => {
                    self.ended = true;
                    return Ok(None);
                }
                Some(Response::Guest(ev)) => {
                    self.ended = is_stream_end(&ev);
                    return Ok(Some(ev));
                }
                Some(Response::Error(e)) => {
                    self.ended = true; // nothing follows an error
                    return Err(Error::Protocol(e));
                }
                // `ok` acks for frames the writer sent, and anything else
                // a newer helper may interleave.
                Some(_) => {}
            }
        }
    }
}

/// The write half of a split [`ExecPtySession`]: fire-and-forget frames.
pub struct PtyWriter {
    stream: nanosb_platform::local::LocalStream,
}

impl PtyWriter {
    /// Send raw bytes to the guest process's stdin.
    ///
    /// The wire carries stdin as a JSON string, so invalid UTF-8 (only a
    /// binary paste can produce it; terminal keystrokes are UTF-8) is replaced
    /// with U+FFFD — the same lossy conversion as
    /// [`ExecPtySession::send_input`].
    pub fn input(&mut self, bytes: &[u8]) -> Result<()> {
        input_frames(bytes, |data| {
            nanosb_protocol::write_message(&mut self.stream, &ExecInput { data })?;
            Ok(())
        })
    }

    /// Resize the exec PTY.
    pub fn resize(&mut self, cols: u16, rows: u16) -> Result<()> {
        nanosb_protocol::write_message(&mut self.stream, &ExecResize { cols, rows })?;
        Ok(())
    }

    /// Close the session's socket in both directions. The supervisor treats
    /// the hang-up as "client gone" and kills the guest process; a reader
    /// blocked in [`PtyReader::next`] returns `None`.
    pub fn shutdown(&self) -> Result<()> {
        match self.stream.shutdown(std::net::Shutdown::Both) {
            Ok(()) => Ok(()),
            // Already closed by the peer: nothing left to shut down.
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// Fill `buf` from `reader` (fewer bytes only at end of input).
fn read_full(reader: &mut impl std::io::Read, buf: &mut [u8]) -> Result<usize> {
    let mut n = 0;
    while n < buf.len() {
        match reader.read(&mut buf[n..]) {
            Ok(0) => break,
            Ok(k) => n += k,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.into()),
        }
    }
    Ok(n)
}

/// A follow stream of log lines (see [`Sandbox::logs_stream`]).
pub struct LogStream {
    stream: nanosb_platform::local::LocalStream,
    reader: std::io::BufReader<nanosb_platform::local::LocalStream>,
    scratch: String,
    ended: bool,
}

impl LogStream {
    /// Block for the next line. `None` once the stream is done or closed
    /// (by the helper, or by a [`LogStreamCloser`]).
    // Fallible (`Result<Option<_>>`), so it cannot be `Iterator::next`.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<LogLine>> {
        while !self.ended {
            match nanosb_protocol::read_message::<_, Response>(&mut self.reader, &mut self.scratch)
            {
                Ok(Some(Response::Event(StreamEvent::Log(line)))) => return Ok(Some(line)),
                Ok(Some(Response::Event(StreamEvent::Done))) | Ok(None) => self.ended = true,
                Ok(Some(Response::Error(e))) => {
                    self.ended = true;
                    return Err(Error::Protocol(e));
                }
                Ok(Some(_)) => {}
                Err(e) => {
                    self.ended = true;
                    return Err(e.into());
                }
            }
        }
        Ok(None)
    }

    /// A handle that ends this stream from another thread.
    pub fn closer(&self) -> Result<LogStreamCloser> {
        Ok(LogStreamCloser {
            stream: self.stream.try_clone()?,
        })
    }
}

/// Ends a [`LogStream`] from another thread.
pub struct LogStreamCloser {
    stream: nanosb_platform::local::LocalStream,
}

impl LogStreamCloser {
    /// Shut the stream's socket down in both directions; a reader blocked in
    /// [`LogStream::next`] returns promptly.
    pub fn close(&self) -> Result<()> {
        match self.stream.shutdown(std::net::Shutdown::Both) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotConnected => Ok(()),
            Err(e) => Err(e.into()),
        }
    }
}

/// A stream of `image_pull` progress (see [`SandboxClient::image_pull_stream`]).
pub struct ImagePullStream {
    stream: nanosb_platform::local::LocalStream,
    reader: std::io::BufReader<nanosb_platform::local::LocalStream>,
    scratch: String,
    ended: bool,
}

impl ImagePullStream {
    /// Block for the next progress frame. `Ok(None)` once the pull completed;
    /// `Err` when it failed or the stream was closed before completion.
    // Fallible (`Result<Option<_>>`), so it cannot be `Iterator::next`.
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Option<ImagePullProgress>> {
        while !self.ended {
            match nanosb_protocol::read_message::<_, Response>(&mut self.reader, &mut self.scratch)
            {
                Ok(Some(Response::Event(StreamEvent::ImagePull(p)))) => return Ok(Some(p)),
                Ok(Some(Response::Event(StreamEvent::Done))) => self.ended = true,
                Ok(Some(Response::Error(e))) => {
                    self.ended = true;
                    return Err(Error::Protocol(e));
                }
                Ok(None) => {
                    self.ended = true;
                    return Err(Error::unexpected("image pull ended before completing"));
                }
                Ok(Some(_)) => {}
                Err(e) => {
                    self.ended = true;
                    return Err(e.into());
                }
            }
        }
        Ok(None)
    }

    /// A handle that hangs up this pull from another thread (the helper then
    /// aborts it).
    pub fn closer(&self) -> Result<LogStreamCloser> {
        Ok(LogStreamCloser {
            stream: self.stream.try_clone()?,
        })
    }
}

/// The default `$NANOSB_HOME` root, exposed for SDK parity.
pub fn home() -> PathBuf {
    nanosb_home()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testserver::FakeHelper;

    #[test]
    fn probe_reports_an_out_of_range_helper_without_rejecting_it() {
        let h = FakeHelper::with_protocol("2.1.0", "9.0.0");
        let hello = SandboxClient::probe(h.path(), Duration::from_millis(500)).unwrap();
        assert_eq!(hello.protocol, "2.1.0");
        assert_eq!(hello.helper_version, "9.0.0");
        assert!(hello.supports(Capability::Lifecycle));
    }

    #[test]
    fn probe_of_a_missing_socket_is_a_connect_error() {
        let dir = tempfile::tempdir().unwrap();
        let err = SandboxClient::probe(&dir.path().join("none.sock"), Duration::from_millis(500))
            .unwrap_err();
        assert!(matches!(err, Error::Connect(_)), "{err:?}");
    }

    #[test]
    fn a_copying_call_never_shortens_the_callers_limit() {
        let c = SandboxClient::cloud("https://example.test");
        assert_eq!(c.copying().timeout, Some(COPY_TIMEOUT));
        let short = c.clone().with_timeout(Duration::from_secs(1));
        assert_eq!(short.copying().timeout, Some(COPY_TIMEOUT));
        let long = c.with_timeout(COPY_TIMEOUT * 2);
        assert_eq!(long.copying().timeout, Some(COPY_TIMEOUT * 2));
    }

    #[test]
    fn known_capabilities_drops_unknown() {
        let caps = [Capability::Lifecycle, Capability::Unknown, Capability::Exec];
        assert_eq!(
            known_capabilities(&caps),
            vec![Capability::Lifecycle, Capability::Exec]
        );
    }

    #[test]
    fn client_handshakes_and_pings() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"pong","version":"0.3.0-test"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        assert!(c.supports(Capability::Lifecycle));
        assert_eq!(c.ping().unwrap(), "0.3.0-test");
    }

    #[test]
    fn a_start_with_an_environment_goes_to_the_helper() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let env = HashMap::from([("KEY".to_string(), "v".to_string())]);
        c.sandbox("box").start_with_env(&env).unwrap();
        let want = r#"{"type":"start","name":"box","env":{"KEY":"v"}}"#;
        let reqs = h.requests();
        assert!(reqs.iter().any(|r| r.trim() == want), "{reqs:?}");
    }

    #[test]
    fn restart_on_a_running_sandbox_sends_restart() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        c.sandbox("box").restart().unwrap();
        let reqs = h.requests();
        assert!(
            reqs.iter().any(|r| r.contains(r#""type":"restart""#)),
            "{reqs:?}"
        );
    }

    fn log_event(cursor: u64, data: &str) -> Response {
        Response::Event(StreamEvent::Log(LogLine {
            cursor,
            timestamp_ms: 0,
            source: LogSource::Stdout,
            data: data.into(),
        }))
    }

    #[test]
    fn a_closed_log_stream_ends_promptly() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_response(&log_event(7, "hello"));
        // No `done`: the stream stays open until the client hangs up.
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut stream = c.sandbox("box").logs_stream(None, Some(7), None).unwrap();
        assert_eq!(stream.next().unwrap().unwrap().data, "hello");
        let closer = stream.closer().unwrap();
        let reader = std::thread::spawn(move || stream.next());
        std::thread::sleep(Duration::from_millis(50));
        closer.close().unwrap();
        let start = Instant::now();
        let end = reader.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(matches!(end, Ok(None) | Err(_)), "{end:?}");
        assert!(h.requests()[0].contains(r#""cursor":7"#));
    }

    #[test]
    fn image_verbs_round_trip_against_the_fake_helper() {
        let h = FakeHelper::start();
        h.push_script(
            r#"{"type":"images","images":[{"reference":"docker.io/library/alpine:3.20","digest":"sha256:a","size_bytes":3,"pulled_at_ms":4,"used_by":["box"]}]}"#,
        );
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(
            r#"{"type":"image_pruned","removed":["docker.io/library/node:20"],"freed_bytes":9}"#,
        );
        let c = SandboxClient::connect(h.path()).unwrap();
        assert!(c.supports(Capability::Images));
        let images = c.image_list().unwrap();
        assert_eq!(images[0].used_by, vec!["box"]);
        c.image_remove("alpine:3.20", true).unwrap();
        let pruned = c.image_prune().unwrap();
        assert_eq!(pruned.freed_bytes, 9);
        let reqs = h.requests();
        assert_eq!(reqs[0], r#"{"type":"image_list"}"#);
        assert_eq!(
            reqs[1],
            r#"{"type":"image_remove","reference":"alpine:3.20","force":true}"#
        );
        assert_eq!(reqs[2], r#"{"type":"image_prune"}"#);
    }

    #[test]
    fn image_remove_conflict_surfaces_as_invalid_state() {
        let h = FakeHelper::start();
        h.push_script(
            r#"{"type":"error","code":"invalid_state","message":"image 'x' is used by sandbox(es): box"}"#,
        );
        let c = SandboxClient::connect(h.path()).unwrap();
        let err = c.image_remove("x", false).unwrap_err();
        assert!(
            matches!(&err, Error::Protocol(p) if p.code == nanosb_protocol::ErrorCode::InvalidState),
            "{err:?}"
        );
    }

    #[test]
    fn image_pull_streams_progress_until_done() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"event","event":"image_pull","layer":"sha256:l","current":5,"total":10,"done":false}"#);
        h.push_script(r#"{"type":"event","event":"image_pull","layer":"sha256:l","current":10,"total":10,"done":true}"#);
        h.push_script(r#"{"type":"event","event":"done"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut seen = Vec::new();
        c.image_pull("alpine", |p| seen.push(p)).unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].done);
        assert_eq!(
            h.requests()[0],
            r#"{"type":"image_pull","reference":"alpine"}"#
        );
    }

    #[test]
    fn a_closed_image_pull_ends_promptly_with_an_error() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        // No `done`: the pull is still running when the client hangs up.
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut stream = c.image_pull_stream("alpine").unwrap();
        let closer = stream.closer().unwrap();
        let reader = std::thread::spawn(move || stream.next());
        std::thread::sleep(Duration::from_millis(50));
        closer.close().unwrap();
        let start = Instant::now();
        let end = reader.join().unwrap();
        assert!(start.elapsed() < Duration::from_secs(2));
        assert!(
            end.is_err(),
            "an aborted pull must not look complete: {end:?}"
        );
    }

    #[test]
    fn image_verbs_require_the_images_capability() {
        let c = SandboxClient::cloud("https://x");
        assert!(matches!(c.image_list(), Err(Error::Unsupported(_))));
        assert!(matches!(c.image_prune(), Err(Error::Unsupported(_))));
    }

    #[test]
    fn fs_write_from_reader_streams_chunks_with_progress() {
        let h = FakeHelper::start();
        for _ in 0..4 {
            h.push_script(r#"{"type":"ok","version":"1"}"#);
        }
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut seen = Vec::new();
        let n = c
            .sandbox("box")
            .fs_write_from_reader("/tmp/f", &b"abcdefgh"[..], 3, |t| seen.push(t))
            .unwrap();
        assert_eq!(n, 8);
        assert_eq!(seen, vec![3, 6, 8]);
        let reqs = h.requests();
        assert!(reqs[0].contains(r#""type":"fs_write_stream""#), "{reqs:?}");
        assert!(reqs[3].contains(r#""eof":true"#), "{reqs:?}");
        assert!(reqs[2].contains(r#""eof":false"#), "{reqs:?}");
    }

    #[test]
    fn kill_with_rejects_an_unsupported_signal_without_a_connection() {
        let c = SandboxClient::cloud("unused");
        let err = c.sandbox("box").kill_with(10).unwrap_err();
        assert!(matches!(err, Error::Protocol(_)), "{err:?}");
        assert!(err.to_string().contains("SIGTERM"));
    }

    #[test]
    fn pause_and_resume_require_the_pause_capability() {
        let c = SandboxClient::cloud("unused");
        assert!(matches!(
            c.sandbox("box").pause().unwrap_err(),
            Error::Unsupported(_)
        ));
        assert!(matches!(
            c.sandbox("box").resume().unwrap_err(),
            Error::Unsupported(_)
        ));
    }

    #[test]
    fn client_lists_sandboxes() {
        let h = FakeHelper::start();
        h.push_script(
            r#"{"type":"list","sandboxes":[{"name":"a","state":"running","image":"alpine","detached":false,"ephemeral":false,"labels":{}}]}"#,
        );
        let c = SandboxClient::connect(h.path()).unwrap();
        let list = c.list(false).unwrap();
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].name, "a");
        assert_eq!(list[0].state, SandboxState::Running);
    }

    #[test]
    fn sandbox_exec_round_trips() {
        let h = FakeHelper::start();
        h.push_script(
            r#"{"type":"exec_result","exit_code":0,"stdout":"hi\n","stderr":"","duration_ms":2}"#,
        );
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let r = sb.exec("echo", &["hi"]).unwrap();
        assert_eq!(r.stdout, "hi\n");
        assert_eq!(r.exit_code, 0);
    }

    #[test]
    fn fs_write_then_read() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"fs_data","data_base64":"aGVsbG8=","eof":true}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        sb.fs_write("/tmp/x", b"hello").unwrap();
        assert_eq!(sb.fs_read("/tmp/x").unwrap(), b"hello");
    }

    #[test]
    fn exec_stream_collects_events() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"guest","event":"stdout","data":"a"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut out = String::new();
        let code = sb
            .exec_stream(ExecRequest::new("x"), |ev| {
                if let GuestEvent::Stdout { data } = ev {
                    out.push_str(&data);
                }
            })
            .unwrap();
        assert_eq!(code, 0);
        assert_eq!(out, "a");
    }

    #[test]
    fn metrics_stream_collects_snapshots() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"event","event":"metrics","cpu_percent":1.5,"memory_used_bytes":10,"memory_total_bytes":100,"disk_used_bytes":0,"disk_total_bytes":0,"net_rx_bytes":0,"net_tx_bytes":0,"timestamp_ms":0}"#);
        h.push_script(r#"{"type":"event","event":"done"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut count = 0;
        sb.metrics_stream(Some(100), |m| {
            if m.cpu_percent > 0.0 {
                count += 1;
            }
        })
        .unwrap();
        assert_eq!(count, 1);
    }

    #[test]
    fn attach_session_drives_input_resize_and_reads_events() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#); // attach ack
        h.push_script(r#"{"type":"ok","version":"1"}"#); // send_input ack
        h.push_script(r#"{"type":"ok","version":"1"}"#); // resize ack
        h.push_script(r#"{"type":"guest","event":"stdout","data":"hi"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut session = sb.attach_session().unwrap();
        session.send_input(b"x").unwrap();
        session.resize(80, 24).unwrap();
        let mut out = String::new();
        while let Some(ev) = session.read_events().unwrap() {
            if let GuestEvent::Stdout { data } = ev {
                out.push_str(&data);
            }
        }
        assert_eq!(out, "hi");
    }

    /// A large input goes in frames, none cut within a character; an empty one is
    /// still a frame.
    #[test]
    fn sessions_send_large_input_in_frames() {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{read_message, write_message, PROTOCOL_VERSION};
        let ok = || Response::Ok {
            version: "test".into(),
        };
        let text = "x\u{20ac}".repeat(40_000);
        type Send = fn(&Sandbox, &[&[u8]]);
        let attach: Send = |sb, inputs| {
            let mut session = sb.attach_session().unwrap();
            inputs.iter().for_each(|i| session.send_input(i).unwrap());
        };
        let pty: Send = |sb, inputs| {
            let mut session = sb.exec_pty(ExecRequest::new("cat")).unwrap();
            inputs.iter().for_each(|i| session.send_input(i).unwrap());
        };
        let split: Send = |sb, inputs| {
            let session = sb.exec_pty(ExecRequest::new("cat")).unwrap();
            let (_reader, mut writer) = session.split().unwrap();
            inputs.iter().for_each(|i| writer.input(i).unwrap());
        };
        for (n, send) in [attach, pty, split].into_iter().enumerate() {
            let file = format!("nsb-frames{}-{n}.sock", std::process::id());
            let path = std::env::temp_dir().join(file);
            let listener = LocalListener::bind(&path).unwrap();
            // Two connections: the client's first look, and the session.
            let helper = std::thread::spawn(move || {
                let mut frames = Vec::new();
                for _ in 0..2 {
                    let stream = listener.accept().unwrap();
                    let mut w = stream.try_clone().unwrap();
                    let mut r = std::io::BufReader::new(stream);
                    let mut line = String::new();
                    while let Ok(Some(req)) = read_message(&mut r, &mut line) {
                        let answer = match req {
                            Request::Hello(_) => Response::HelloOk(HelloResponse {
                                protocol: PROTOCOL_VERSION.into(),
                                helper_version: "test".into(),
                                capabilities: Capability::all().to_vec(),
                            }),
                            Request::AttachInput { data } | Request::ExecInput { data } => {
                                frames.push(data);
                                ok()
                            }
                            _ => ok(),
                        };
                        let _ = write_message(&mut w, &answer);
                    }
                }
                frames
            });
            let client = SandboxClient::connect(&path).unwrap();
            send(&client.sandbox("a"), &[text.as_bytes(), b""]);
            drop(client);
            let frames = helper.join().unwrap();
            assert_eq!(frames.len(), 4, "three, and the empty one");
            assert!(frames.iter().all(|f| f.len() <= INPUT_CHUNK), "too long");
            assert!(frames.concat() == text, "damaged");
            let _ = std::fs::remove_file(&path);
        }
    }

    /// A console that ends while an input waits for its ack: the input fails,
    /// and the output, the exit and the end are still there to read.
    #[test]
    fn attach_session_keeps_an_end_that_comes_before_an_ack() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#); // attach ack
        h.push_script(r#"{"type":"guest","event":"stdout","data":"last"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":3}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut session = c.sandbox("a").attach_session().unwrap();
        assert!(session.send_input(b"x").is_err());
        let last = session.read_events().unwrap();
        assert!(matches!(last, Some(GuestEvent::Stdout { data }) if data == "last"));
        let exit = session.read_events().unwrap();
        assert!(matches!(exit, Some(GuestEvent::Exit { code: 3 })));
        assert_eq!(session.read_events().unwrap(), None);
    }

    const ERROR: &str = r#"{"type":"error","code":"io","message":"gone"}"#;
    const LAST: &str = r#"{"type":"guest","event":"stdout","data":"last"}"#;

    /// An error ends the stream (the helper sends nothing more and keeps the
    /// connection open), so a further read must not ask the connection again:
    /// the fake helper would answer an input with another error.
    #[test]
    fn an_error_frame_ends_an_attach_session() {
        // The error answers an input, or is met while reading.
        for by_input in [true, false] {
            let h = FakeHelper::start();
            h.push_script(r#"{"type":"ok","version":"1"}"#);
            h.push_script(LAST);
            h.push_script(ERROR);
            let c = SandboxClient::connect(h.path()).unwrap();
            let mut session = c.sandbox("a").attach_session().unwrap();
            session
                .conn
                .set_read_timeout(Duration::from_secs(5))
                .unwrap();
            if by_input {
                let err = session.send_input(b"x").unwrap_err();
                assert_eq!(err.code(), Some(nanosb_protocol::ErrorCode::Io));
            }
            let last = session.read_events().unwrap();
            assert!(matches!(last, Some(GuestEvent::Stdout { .. })));
            if !by_input {
                assert!(session.read_events().is_err());
            }
            assert_eq!(session.read_events().unwrap(), None);
            assert_eq!(session.read_events().unwrap(), None);
        }
    }

    /// A helper that says why it hangs up while an input goes out: that is what
    /// the input fails with, whether it had gone out by then or not.
    #[test]
    fn an_error_during_a_send_that_fails_is_not_lost() {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{read_message, write_message, PROTOCOL_VERSION};
        use std::io::{Read, Write};
        type Send = fn(&Sandbox) -> (Result<()>, Result<Option<GuestEvent>>);
        let attach: Send = |sb| {
            let mut session = sb.attach_session().unwrap();
            session.resize(1, 24).unwrap();
            (
                session.send_input(&[b'x'; INPUT_CHUNK]),
                session.read_events(),
            )
        };
        let pty: Send = |sb| {
            let mut session = sb.exec_pty(ExecRequest::new("cat")).unwrap();
            session.resize(1, 24).unwrap();
            (
                session.send_input(&[b'x'; INPUT_CHUNK]),
                session.read_events(),
            )
        };
        for (n, send) in [attach, pty].into_iter().enumerate() {
            let file = format!("nsb-hungup{}-{n}.sock", std::process::id());
            let path = std::env::temp_dir().join(file);
            let listener = LocalListener::bind(&path).unwrap();
            // Two connections: the client's first look, and the session.
            let helper = std::thread::spawn(move || {
                for _ in 0..2 {
                    let stream = listener.accept().unwrap();
                    let mut w = stream.try_clone().unwrap();
                    let mut r = std::io::BufReader::new(stream);
                    let mut line = String::new();
                    while let Ok(Some(req)) = read_message(&mut r, &mut line) {
                        let answer = match req {
                            Request::Hello(_) => Response::HelloOk(HelloResponse {
                                protocol: PROTOCOL_VERSION.into(),
                                helper_version: "test".into(),
                                capabilities: Capability::all().to_vec(),
                            }),
                            _ => Response::Ok {
                                version: "test".into(),
                            },
                        };
                        write_message(&mut w, &answer).unwrap();
                        if matches!(
                            req,
                            Request::AttachResize { .. } | Request::ExecResize { .. }
                        ) {
                            r.read_exact(&mut [0]).unwrap();
                            w.write_all(format!("{LAST}\n{ERROR}\n").as_bytes())
                                .unwrap();
                            break;
                        }
                    }
                }
            });
            let client = SandboxClient::connect(&path).unwrap();
            let (sent, read) = send(&client.sandbox("a"));
            let err = sent.unwrap_err();
            assert_eq!(err.code(), Some(nanosb_protocol::ErrorCode::Io), "{err}");
            assert!(matches!(read, Ok(Some(GuestEvent::Stdout { .. }))));
            helper.join().unwrap();
            let _ = std::fs::remove_file(&path);
        }
    }

    /// A session that is attached to a helper of its own, with a write timeout of
    /// 300 ms; the helper has answered and leaves its end to the test.
    fn attached(name: &str) -> (AttachSession, nanosb_platform::local::LocalStream) {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{read_message, write_message, PROTOCOL_VERSION};
        let path = std::env::temp_dir().join(format!("nsb-{name}{}.sock", std::process::id()));
        let listener = LocalListener::bind(&path).unwrap();
        let helper = std::thread::spawn(move || {
            let mut stream = listener.accept().unwrap();
            let mut r = std::io::BufReader::new(stream.try_clone().unwrap());
            let _: Option<Request> = read_message(&mut r, &mut String::new()).unwrap();
            let hello = Response::HelloOk(HelloResponse {
                protocol: PROTOCOL_VERSION.into(),
                helper_version: "test".into(),
                capabilities: Capability::all().to_vec(),
            });
            write_message(&mut stream, &hello).unwrap();
            stream
        });
        let mut conn = Connection::dial_with_timeout(&path, Duration::from_millis(300)).unwrap();
        conn.clear_read_timeout().unwrap();
        let session = AttachSession {
            conn,
            pending: Default::default(),
            ended: false,
        };
        let _ = std::fs::remove_file(&path);
        (session, helper.join().unwrap())
    }

    /// A helper that is there but reads nothing: the send fails by its own limit.
    #[test]
    fn a_send_to_a_helper_that_stalls_ends() {
        let (mut session, _helper) = attached("stall");
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            // The first ones fit into the connection: they wait for no ack.
            while session
                .conn
                .send(&AttachResize { cols: 1, rows: 1 })
                .is_ok()
            {}
            let _ = tx.send(session.send_input(&[b'x'; INPUT_CHUNK]).unwrap_err());
        });
        let err = rx.recv_timeout(Duration::from_secs(10)).expect("it hangs");
        assert_eq!(err.code(), Some(nanosb_protocol::ErrorCode::Transport));
    }

    /// A write that says that the helper hung up, while the connection does not end:
    /// a reason is waited for a moment only.
    #[test]
    fn a_reason_that_never_comes_is_not_waited_for() {
        let (mut session, _helper) = attached("silent");
        session.conn.hung_up = true;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(session.send_failed(Error::unexpected("write")).to_string());
        });
        let err = rx.recv_timeout(Duration::from_secs(10)).expect("it hangs");
        assert!(err.contains("write"), "{err}");
    }

    /// Nor is a helper listened to for ever that goes on talking of other things.
    #[test]
    fn a_helper_that_goes_on_talking_is_not_listened_to_for_ever() {
        use std::io::Write;
        let (mut session, mut helper) = attached("talk");
        session.conn.hung_up = true;
        std::thread::spawn(move || {
            // Without a pause: each read has something at once.
            let much = format!("{LAST}\n").repeat(1000);
            while helper.write_all(much.as_bytes()).is_ok() {}
        });
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(session.send_failed(Error::unexpected("write")).to_string());
        });
        let err = rx
            .recv_timeout(Duration::from_secs(3))
            .expect("longer than the limit");
        assert!(err.contains("write"), "{err}");
    }

    /// Input after the end fails at once: nothing is sent, and no answer of a
    /// helper that sends nothing more is waited for.
    #[test]
    fn a_session_that_ended_takes_no_more_input() {
        let ended = |r: Result<()>| {
            let err = r.unwrap_err();
            assert_eq!(err.code(), None, "{err}");
        };
        let start = || {
            let h = FakeHelper::start();
            h.push_script(r#"{"type":"ok","version":"1"}"#);
            h.push_script(r#"{"type":"guest","event":"exit","code":0}"#);
            let c = SandboxClient::connect(h.path()).unwrap();
            (h, c.sandbox("a"))
        };

        let (h, sb) = start();
        let mut session = sb.attach_session().unwrap();
        while session.read_events().unwrap().is_some() {}
        ended(session.send_input(b"x"));
        ended(session.resize(80, 24));
        assert_eq!(h.requests().len(), 1, "only the attach was sent");

        let (h, sb) = start();
        let mut session = sb.exec_pty(ExecRequest::new("cat")).unwrap();
        while session.read_events().unwrap().is_some() {}
        ended(session.send_input(b"x"));
        ended(session.resize(80, 24));
        assert_eq!(h.requests().len(), 1, "only the exec was sent");
    }

    #[test]
    fn an_error_frame_ends_an_exec_pty_session() {
        for by_input in [true, false] {
            let h = FakeHelper::start();
            h.push_script(r#"{"type":"ok","version":"1"}"#);
            h.push_script(LAST);
            h.push_script(ERROR);
            let c = SandboxClient::connect(h.path()).unwrap();
            let mut session = c.sandbox("a").exec_pty(ExecRequest::new("cat")).unwrap();
            session
                .conn
                .set_read_timeout(Duration::from_secs(5))
                .unwrap();
            if by_input {
                assert!(session.send_input(b"x").is_err());
                // Also for the reader of a session split after that.
                let (mut reader, _writer) = session.split().unwrap();
                assert!(matches!(
                    reader.next().unwrap(),
                    Some(GuestEvent::Stdout { .. })
                ));
                assert_eq!(reader.next().unwrap(), None);
                continue;
            }
            assert!(matches!(
                session.read_events().unwrap(),
                Some(GuestEvent::Stdout { .. })
            ));
            assert!(session.read_events().is_err());
            assert_eq!(session.read_events().unwrap(), None);
            assert_eq!(session.read_events().unwrap(), None);
        }
    }

    #[test]
    fn exec_pty_session_keeps_an_end_that_comes_before_an_ack() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#); // exec_stream ack
        h.push_script(r#"{"type":"guest","event":"stdout","data":"last"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":3}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut session = c.sandbox("a").exec_pty(ExecRequest::new("cat")).unwrap();
        assert!(session.send_input(b"x").is_err());
        let last = session.read_events().unwrap();
        assert!(matches!(last, Some(GuestEvent::Stdout { data }) if data == "last"));
        assert_eq!(session.read_events().unwrap(), None);
        assert_eq!(session.read_events().unwrap(), None);
    }

    #[test]
    fn kill_with_sends_signal() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        sb.kill_with(15).unwrap();
    }

    #[test]
    fn wait_returns_terminal_exit() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"wait","exit_code":137,"exited_at_ms":1234,"state":"stopped"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let (code, at, state) = sb.wait(Some(Duration::from_secs(30))).unwrap();
        assert_eq!(code, 137);
        assert_eq!(at, 1234);
        assert_eq!(state, SandboxState::Stopped);
    }

    #[test]
    fn exec_pty_session_drives_input_resize_and_reads_events() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#); // exec_stream ack
        h.push_script(r#"{"type":"ok","version":"1"}"#); // send_input ack
        h.push_script(r#"{"type":"ok","version":"1"}"#); // resize ack
        h.push_script(r#"{"type":"guest","event":"stdout","data":"echo"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut req = ExecRequest::new("cat");
        req.cols = 120;
        req.rows = 40;
        let mut session = sb.exec_pty(req).unwrap();
        session.send_input(b"x").unwrap();
        session.resize(120, 40).unwrap();
        let mut out = String::new();
        while let Some(ev) = session.read_events().unwrap() {
            if let GuestEvent::Stdout { data } = ev {
                out.push_str(&data);
            }
        }
        assert_eq!(out, "echo");
    }

    #[test]
    fn logs_with_cursor_and_source() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"logs","lines":[{"cursor":5,"timestamp_ms":0,"source":"stdout","data":"x"}],"next_cursor":6}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let lines = sb
            .logs_with(Some(10), Some(5), Some(LogSource::Stdout))
            .unwrap();
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].cursor, 5);
    }

    #[test]
    fn logs_follow_with_cursor_and_source() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"event","event":"log","cursor":5,"timestamp_ms":0,"source":"stdout","data":"x"}"#);
        h.push_script(r#"{"type":"event","event":"done"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut out = String::new();
        sb.logs_follow_with(Some(10), Some(5), Some(LogSource::Stdout), |l| {
            out.push_str(&l.data)
        })
        .unwrap();
        assert_eq!(out, "x");
    }

    #[test]
    fn list_page_returns_next_cursor() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"list","sandboxes":[{"name":"a","state":"running","image":"alpine","detached":false,"ephemeral":false,"labels":{}}],"next_cursor":"abc"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let page = c
            .list_page(Some(10), Some("prev".into()), Some("team=sdk"))
            .unwrap();
        assert_eq!(page.sandboxes.len(), 1);
        assert_eq!(page.next_cursor.as_deref(), Some("abc"));
    }

    #[test]
    fn wait_until_stopped_polls_until_stopped() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"status","state":"running"}"#);
        h.push_script(r#"{"type":"status","state":"stopped"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let state = sb.wait_until_stopped(Duration::from_secs(5)).unwrap();
        assert_eq!(state, SandboxState::Stopped);
    }

    #[test]
    fn shell_stream_runs_script() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        h.push_script(r#"{"type":"guest","event":"stdout","data":"hi"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut out = String::new();
        let code = sb
            .shell_stream("echo hi", |ev| {
                if let GuestEvent::Stdout { data } = ev {
                    out.push_str(&data);
                }
            })
            .unwrap();
        assert_eq!(code, 0);
        assert_eq!(out, "hi");
    }

    #[test]
    fn fs_read_stream_chunks() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"fs_data","data_base64":"aGVsbG8=","eof":true}"#);
        h.push_script(r#"{"type":"fs_data","data_base64":"","eof":true}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        let mut out = Vec::new();
        sb.fs_read_stream("/tmp/x", 3, |chunk| out.extend_from_slice(chunk))
            .unwrap();
        assert_eq!(out, b"hello");
    }

    #[test]
    fn host_volume_calls_send_no_sandbox_name() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"volumes","volumes":[]}"#);
        h.push_script(r#"{"type":"volume","name":"data","dir":"/tmp/vol-data","used_bytes":0}"#);
        h.push_script(r#"{"type":"volume","name":"data","dir":"/tmp/vol-data","used_bytes":0}"#);
        h.push_script(r#"{"type":"volume","name":"img","disk_image":"/v/img.raw","used_bytes":0}"#);
        h.push_script(r#"{"type":"ok","version":"1"}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        assert!(c.volume_list().unwrap().is_empty());
        let spec = crate::VolumeBuilder::new("data").build();
        assert_eq!(c.volume_create(spec).unwrap().name, "data");
        assert_eq!(
            c.volume_get("data").unwrap().dir.as_deref(),
            Some("/tmp/vol-data")
        );
        assert_eq!(c.volume_fs("img").unwrap(), PathBuf::from("/v/img.raw"));
        c.volume_remove("data").unwrap();
        let reqs = h.requests();
        let kinds: Vec<serde_json::Value> = reqs
            .iter()
            .map(|r| serde_json::from_str::<serde_json::Value>(r).unwrap())
            .collect();
        let types: Vec<&str> = kinds.iter().map(|v| v["type"].as_str().unwrap()).collect();
        assert_eq!(
            types,
            [
                "volume_list",
                "volume_create",
                "volume_get",
                "volume_get",
                "volume_remove"
            ]
        );
        assert!(
            kinds.iter().all(|v| v.get("name").is_none()),
            "host-level calls must omit the sandbox name: {reqs:?}"
        );
    }

    #[test]
    fn host_volume_remove_surfaces_the_refusal() {
        let h = FakeHelper::start();
        h.push_script(
            r#"{"type":"error","code":"invalid_state","message":"volume 'pg' is mounted by running sandbox(es): pg-test; stop them first"}"#,
        );
        let c = SandboxClient::connect(h.path()).unwrap();
        let err = c.volume_remove("pg").unwrap_err();
        assert!(err.to_string().contains("pg-test"), "{err}");
    }

    #[test]
    fn shared_volume_calls() {
        let h = FakeHelper::start();
        let version =
            r#"{"id":"c1","volume":"home","created_at_ms":5,"reason":"stop","disk_bytes":64}"#;
        h.push_script(&version.replacen('{', r#"{"type":"volume_checkpoint","#, 1));
        h.push_script(&format!(
            r#"{{"type":"volume_checkpoints","checkpoints":[{version}]}}"#
        ));
        let volume = r#"{"type":"volume","name":"home","used_bytes":0,"managed":true}"#;
        h.push_script(volume);
        h.push_script(volume);
        let c = SandboxClient::connect(h.path()).unwrap();
        let saved = c.volume_checkpoint("home").unwrap();
        assert_eq!(c.volume_checkpoints("home").unwrap(), [saved]);
        assert!(c.volume_restore("home", "c1").unwrap().managed);
        c.volume_copy("home", "home 2").unwrap();
        let sent: Vec<serde_json::Value> = h
            .requests()
            .iter()
            .map(|r| serde_json::from_str(r).unwrap())
            .collect();
        assert_eq!(
            sent[sent.len() - 2],
            serde_json::json!({"type":"volume_restore","volume":"home","checkpoint":"c1"})
        );
        assert_eq!(
            sent[sent.len() - 1],
            serde_json::json!({"type":"volume_copy","volume":"home","new_name":"home 2"})
        );
    }

    #[test]
    fn volume_fs_returns_host_dir() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"volume","name":"data","dir":"/tmp/vol-data","used_bytes":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        assert_eq!(
            sb.volume_fs("data").unwrap(),
            PathBuf::from("/tmp/vol-data")
        );
    }

    #[test]
    fn volume_fs_falls_back_to_home() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"volume","name":"data","used_bytes":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let sb = c.sandbox("a");
        assert_eq!(
            sb.volume_fs("data").unwrap(),
            nanosb_home().join("volumes").join("data")
        );
    }

    /// A reactive exec-pty server: echoes each `exec_input` as stdout after
    /// acking it, and ends the stream with `exit 7` after a resize. Unlike
    /// [`FakeHelper`] it only produces output in response to input, so a reader
    /// blocked on the socket proves the writer can make progress concurrently.
    fn echo_pty_server() -> (PathBuf, std::thread::JoinHandle<()>) {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{read_message, write_message};
        use std::io::BufReader;
        static SEQ: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        let n = SEQ.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("nanosb-echo-pty-{}-{n}.sock", std::process::id()));
        let listener = LocalListener::bind(&path).unwrap();
        let handle = std::thread::spawn(move || {
            // Connection 1: `connect`'s capability handshake. Connection 2: the session.
            for _ in 0..2 {
                let stream = listener.accept().unwrap();
                let mut w = stream.try_clone().unwrap();
                let mut r = BufReader::new(stream);
                let mut scratch = String::new();
                let ok = || Response::Ok {
                    version: "1".into(),
                };
                while let Ok(Some(req)) = read_message::<_, Request>(&mut r, &mut scratch) {
                    let out: Vec<Response> = match req {
                        Request::Hello(_) => vec![Response::HelloOk(HelloResponse {
                            protocol: nanosb_protocol::PROTOCOL_VERSION.to_string(),
                            helper_version: "test".into(),
                            capabilities: Capability::all().to_vec(),
                        })],
                        Request::ExecStream(_) => vec![ok()],
                        Request::ExecInput { data } => vec![
                            ok(),
                            Response::Guest(GuestEvent::Stdout {
                                data: format!("echo:{data}"),
                            }),
                        ],
                        Request::ExecResize { .. } => {
                            vec![ok(), Response::Guest(GuestEvent::Exit { code: 7 })]
                        }
                        _ => vec![],
                    };
                    for resp in out {
                        write_message(&mut w, &resp).unwrap();
                    }
                }
            }
        });
        (path, handle)
    }

    /// A guest that never stops writing: `exec_stream_until` ends at its
    /// deadline, or when it is told to, and the connection is closed then
    /// (the server's next writes fail).
    #[test]
    fn a_stream_that_never_ends_is_closed_at_its_deadline() {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{read_message, write_message};
        use std::io::BufReader;
        let path = std::env::temp_dir().join(format!("nanosb-forever-{}.sock", std::process::id()));
        let listener = LocalListener::bind(&path).unwrap();
        let (closed_tx, closed_rx) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            // `connect`'s handshake, then two exec streams.
            for _ in 0..3 {
                let stream = listener.accept().unwrap();
                let mut w = stream.try_clone().unwrap();
                let mut r = BufReader::new(stream);
                let mut scratch = String::new();
                while let Ok(Some(req)) = read_message::<_, Request>(&mut r, &mut scratch) {
                    if !matches!(req, Request::ExecStream(_)) {
                        let hello = Response::HelloOk(HelloResponse {
                            protocol: nanosb_protocol::PROTOCOL_VERSION.to_string(),
                            helper_version: "test".into(),
                            capabilities: Capability::all().to_vec(),
                        });
                        write_message(&mut w, &hello).unwrap();
                        continue;
                    }
                    write_message(
                        &mut w,
                        &Response::Ok {
                            version: "1".into(),
                        },
                    )
                    .unwrap();
                    // Output until the client is gone.
                    loop {
                        let out = Response::Guest(GuestEvent::Stdout {
                            data: "x".repeat(4096),
                        });
                        if write_message(&mut w, &out).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    closed_tx.send(true).unwrap();
                    break;
                }
            }
        });
        let c = SandboxClient::connect(&path).unwrap();
        let sb = c.sandbox("a");
        let t = Instant::now();
        let deadline = Instant::now() + Duration::from_millis(300);
        let e = sb
            .exec_stream_until(ExecRequest::new("yes"), deadline, |_| true)
            .unwrap_err();
        assert!(matches!(e, Error::Timeout(_)), "{e:?}");
        assert!(t.elapsed() < Duration::from_secs(2));
        let closed = closed_rx.recv_timeout(Duration::from_secs(5));
        assert_eq!(closed, Ok(true), "the server sees the connection closed");
        // Told to stop: the same.
        let mut seen = 0;
        let far = Instant::now() + Duration::from_secs(30);
        let r = sb.exec_stream_until(ExecRequest::new("yes"), far, |_| {
            seen += 1;
            seen < 3
        });
        assert_eq!(r.unwrap(), None);
        assert_eq!(closed_rx.recv_timeout(Duration::from_secs(5)), Ok(true));
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    /// The input goes to the command's stdin before its output is read, in
    /// frames the helper takes, cut only between characters.
    #[test]
    fn an_exec_gets_its_input_in_frames() {
        use nanosb_platform::local::LocalListener;
        use nanosb_protocol::{read_message, write_message};
        use std::io::BufReader;
        let path = std::env::temp_dir().join(format!("nanosb-input-{}.sock", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let listener = LocalListener::bind(&path).unwrap();
        let input = "é".repeat(100_000) + "end";
        let want = input.len();
        let server = std::thread::spawn(move || {
            let mut got = String::new();
            let mut frames = 0;
            for _ in 0..2 {
                let stream = listener.accept().unwrap();
                let mut w = stream.try_clone().unwrap();
                let mut r = BufReader::new(stream);
                let mut scratch = String::new();
                while let Ok(Some(req)) = read_message::<_, Request>(&mut r, &mut scratch) {
                    let ok = Response::Ok {
                        version: "1".into(),
                    };
                    match req {
                        Request::ExecStream(_) => write_message(&mut w, &ok).unwrap(),
                        Request::ExecInput { data } => {
                            assert!(data.len() <= INPUT_CHUNK);
                            frames += 1;
                            got.push_str(&data);
                            write_message(&mut w, &ok).unwrap();
                            if got.len() == want {
                                let out = Response::Guest(GuestEvent::Stdout {
                                    data: "done".into(),
                                });
                                write_message(&mut w, &out).unwrap();
                                let exit = Response::Guest(GuestEvent::Exit { code: 3 });
                                write_message(&mut w, &exit).unwrap();
                            }
                        }
                        _ => {
                            let hello = Response::HelloOk(HelloResponse {
                                protocol: nanosb_protocol::PROTOCOL_VERSION.to_string(),
                                helper_version: "test".into(),
                                capabilities: Capability::all().to_vec(),
                            });
                            write_message(&mut w, &hello).unwrap();
                        }
                    }
                }
            }
            (got, frames)
        });
        let c = SandboxClient::connect(&path).unwrap();
        let sb = c.sandbox("a");
        let mut out = String::new();
        let deadline = Instant::now() + Duration::from_secs(20);
        let code = sb
            .exec_stream_with_input_until(ExecRequest::new("head"), &input, deadline, |ev| {
                if let GuestEvent::Stdout { data } = ev {
                    out.push_str(&data);
                }
                true
            })
            .unwrap();
        assert_eq!((code, &*out), (Some(3), "done"));
        let (got, frames) = server.join().unwrap();
        assert_eq!(got, input);
        assert!(frames >= 4, "{frames}");
        let _ = std::fs::remove_file(&path);
        assert_eq!(input_chunks("", 4).count(), 0);
        assert_eq!(input_chunks("abcéd", 4).collect::<Vec<_>>(), ["abc", "éd"]);
    }

    /// A command that ends before it has read its input: the user gets its answer, not
    /// that a pipe broke. Without one it is the broken pipe.
    #[test]
    fn a_command_that_refuses_its_input_is_heard() {
        use crate::protocol::{read_message, write_message};
        use nanosb_platform::local::LocalListener;
        use std::io::BufReader;
        for answers in [true, false] {
            let file = format!("nsb-refuses-{answers}-{}.sock", std::process::id());
            let path = std::env::temp_dir().join(file);
            let listener = LocalListener::bind(&path).unwrap();
            let server = std::thread::spawn(move || {
                for _ in 0..2 {
                    let stream = listener.accept().unwrap();
                    let mut w = stream.try_clone().unwrap();
                    let mut r = BufReader::new(stream);
                    let mut scratch = String::new();
                    while let Ok(Some(req)) = read_message::<_, Request>(&mut r, &mut scratch) {
                        if !matches!(req, Request::ExecStream(_)) {
                            let hello = Response::HelloOk(HelloResponse {
                                protocol: nanosb_protocol::PROTOCOL_VERSION.to_string(),
                                helper_version: "test".into(),
                                capabilities: Capability::all().to_vec(),
                            });
                            write_message(&mut w, &hello).unwrap();
                            continue;
                        }
                        let ok = Response::Ok {
                            version: "1".into(),
                        };
                        write_message(&mut w, &ok).unwrap();
                        if answers {
                            let out = GuestEvent::Stdout {
                                data: "changed".into(),
                            };
                            for ev in [out, GuestEvent::Exit { code: 3 }] {
                                write_message(&mut w, &Response::Guest(ev)).unwrap();
                            }
                        }
                        // It hangs up in the middle of the input.
                        break;
                    }
                }
            });
            let c = SandboxClient::connect(&path).unwrap();
            let mut out = String::new();
            let input = "x".repeat(8 << 20);
            let ended = c.sandbox("a").exec_stream_with_input_until(
                ExecRequest::new("head"),
                &input,
                Instant::now() + Duration::from_secs(20),
                |ev| {
                    if let GuestEvent::Stdout { data } = ev {
                        out.push_str(&data);
                    }
                    true
                },
            );
            match answers {
                true => assert_eq!((ended.unwrap(), &*out), (Some(3), "changed")),
                false => {
                    let why = ended.unwrap_err().to_string();
                    assert!(why.contains("write: "), "{why}");
                }
            }
            server.join().unwrap();
            let _ = std::fs::remove_file(&path);
        }
    }

    #[test]
    fn split_reader_writer_interleave() {
        let (path, server) = echo_pty_server();
        let c = SandboxClient::connect(&path).unwrap();
        let session = c.sandbox("a").exec_pty(ExecRequest::new("cat")).unwrap();
        let (mut reader, mut writer) = session.split().unwrap();
        // The reader blocks on the socket before any output exists.
        let reading = std::thread::spawn(move || {
            let mut events = Vec::new();
            while let Some(ev) = reader.next().unwrap() {
                events.push(ev);
            }
            events
        });
        std::thread::sleep(Duration::from_millis(50));
        writer.input(b"hi").unwrap();
        writer.resize(80, 24).unwrap();
        let events = reading.join().unwrap();
        assert_eq!(
            events,
            vec![
                GuestEvent::Stdout {
                    data: "echo:hi".into()
                },
                GuestEvent::Exit { code: 7 },
            ]
        );
        drop(writer);
        server.join().unwrap();
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn split_keeps_events_buffered_during_an_ack_wait() {
        let h = FakeHelper::start();
        h.push_script(r#"{"type":"ok","version":"1"}"#); // exec_stream ack
        h.push_script(r#"{"type":"guest","event":"stdout","data":"early"}"#);
        h.push_script(r#"{"type":"ok","version":"1"}"#); // send_input ack
        h.push_script(r#"{"type":"guest","event":"stdout","data":"late"}"#);
        h.push_script(r#"{"type":"guest","event":"exit","code":0}"#);
        let c = SandboxClient::connect(h.path()).unwrap();
        let mut session = c.sandbox("a").exec_pty(ExecRequest::new("cat")).unwrap();
        session.send_input(b"x").unwrap(); // buffers "early" while waiting for the ack
        let (mut reader, _writer) = session.split().unwrap();
        let mut out = Vec::new();
        while let Some(ev) = reader.next().unwrap() {
            out.push(ev);
        }
        assert_eq!(
            out,
            vec![
                GuestEvent::Stdout {
                    data: "early".into()
                },
                GuestEvent::Stdout {
                    data: "late".into()
                },
                GuestEvent::Exit { code: 0 },
            ]
        );
    }
}
