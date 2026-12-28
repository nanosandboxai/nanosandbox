//! The control protocol verb set.
//!
//! `Request` is client -> helper; `Response` is helper -> client. One request
//! yields one immediate `Response`; verbs that stream (exec_stream, attach,
//! logs follow, metrics_stream, fs write/read stream) then emit additional
//! `Response::Guest` / `Response::Event` frames terminated by an exit/done.
//!
//! Sandbox-scoped verbs carry an optional `name`. On a per-sandbox socket the
//! name may be omitted (the socket is already bound to one sandbox); on the
//! global helper socket it is required. This keeps the legacy per-sandbox
//! control frames wire-compatible.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

use crate::error::ProtocolError;
use crate::hello::{HelloRequest, HelloResponse};
use crate::types::{
    DockerStatus, ExecResult, FsEntry, FsStat, GuestEvent, ImageInfo, ImagePruneResult,
    ImagePullProgress, LogLine, LogSource, Metrics, ModifySpec, MountSpec, Rlimit, SandboxInfo,
    SandboxList, SandboxSpec, SandboxState, SecretEntry, SnapshotInfo, VolumeInfo, VolumeSpec,
};

/// Client -> helper request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Request {
    // ── handshake ──────────────────────────────────────────────────────
    Hello(HelloRequest),
    Ping,

    // ── lifecycle & handles ────────────────────────────────────────────
    Status {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Create(Box<CreateRequest>),
    Start {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The environment of a stopped sandbox, whose values are not saved: what
        /// it was given at its create, as far as the helper can't find it again
        /// (it then refuses, with the names). Only for a helper with
        /// [`Capability::StartEnv`](crate::Capability::StartEnv).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<HashMap<String, String>>,
    },
    /// Re-boot the sandbox: a running sandbox is stopped and re-started in
    /// place; a stopped sandbox with a persisted spec is started by the helper.
    Restart {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// The environment of a stopped sandbox, whose values are not saved: what
        /// it was given at its create, as far as the helper can't find it again
        /// (it then refuses, with the names). Only for a helper with
        /// [`Capability::StartEnv`](crate::Capability::StartEnv).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        env: Option<HashMap<String, String>>,
    },
    Stop {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        force: bool,
    },
    Kill {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Signal selector, not an arbitrary delivery path. `None` (or `SIGKILL`)
        /// force-stops immediately; `SIGTERM` requests a graceful stop. Any other
        /// signal is rejected with `unsupported`.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        signal: Option<i32>,
    },
    /// Block until the sandbox reaches a terminal state (`stopped`/`error`).
    Wait {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        /// Max seconds to wait; `None` waits indefinitely.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        timeout_secs: Option<u64>,
    },
    Remove {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default)]
        force: bool,
        /// Remove it also with a workspace on its own disk (Windows), which is
        /// refused otherwise: what the project lacks of it is lost.
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        discard_unsaved: bool,
    },
    Get {
        name: String,
    },
    List {
        #[serde(default)]
        all: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<usize>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cursor: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        label: Option<String>,
    },
    Modify {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        spec: ModifySpec,
    },
    Drain {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Touch {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Pause {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    Resume {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },

    // ── execution ──────────────────────────────────────────────────────
    Exec(Box<ExecRequest>),
    ExecStream(Box<ExecRequest>),
    ExecDefault(Box<ExecDefaultRequest>),
    Shell(Box<ShellRequest>),
    Attach {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    AttachDefault {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    AttachInput {
        data: String,
    },
    AttachResize {
        cols: u16,
        rows: u16,
    },
    /// Write raw bytes to the workload's console stdin (PID 1 stdin).
    ConsoleInput {
        data: String,
    },
    /// Close the workload's console stdin (signal EOF, e.g. so `cat` exits).
    ConsoleInputClose,
    /// Body frame for a tty `exec_stream`: live stdin bytes.
    ExecInput {
        data: String,
    },
    /// Body frame for a tty `exec_stream`: PTY resize.
    ExecResize {
        cols: u16,
        rows: u16,
    },

    // ── filesystem ─────────────────────────────────────────────────────
    FsRead(FsPathSpec),
    FsReadToString(FsPathSpec),
    FsWrite(FsWriteSpec),
    FsWriteStream(FsWriteStreamSpec),
    /// Body frame for `FsWriteStream` (base64) or `AttachInput`-style streams.
    FsData {
        data_base64: String,
        eof: bool,
    },
    FsList(FsPathSpec),
    FsStat(FsPathSpec),
    FsExists(FsPathSpec),
    FsMkdir(FsMkdirSpec),
    FsRemove(FsPathSpec),
    FsRemoveDir(FsRemoveDirSpec),
    FsCopy(FsCopySpec),
    FsRename(FsCopySpec),
    FsCopyFromHost(FsTransferSpec),
    FsCopyToHost(FsTransferSpec),

    // ── observability ──────────────────────────────────────────────────
    Logs(LogsSpec),
    /// Recorded activity events (gated by the `activity_host` capability).
    Activity(ActivitySpec),
    /// Recorded activity: the backlog from `since`, then new events as they
    /// are written, until the sandbox stops (`activity_host`).
    ActivityStream(ActivitySpec),
    Metrics {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    MetricsStream {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        interval_ms: Option<u64>,
    },

    // ── storage / volumes ──────────────────────────────────────────────
    VolumeCreate(VolumeCreateSpec),
    VolumeList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    VolumeGet(VolumeRef),
    VolumeRemove(VolumeRef),
    /// Mount a volume into a running sandbox.
    MountAdd(MountAddSpec),

    // ── secrets ────────────────────────────────────────────────────────
    SecretSet(SecretSetSpec),
    SecretList {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    SecretRemove(SecretRef),

    // ── snapshots / pause-resume ───────────────────────────────────────
    SnapshotCreate(SnapshotCreateSpec),
    SnapshotList,
    SnapshotRestore(SnapshotRestoreSpec),
    SnapshotFork(SnapshotRestoreSpec),
    SnapshotRemove {
        snapshot: String,
    },

    // ── images (helper-only, `images` capability) ─────────────────────
    /// List cached OCI images.
    ImageList,
    /// Pull an image; streams `event: image_pull` frames until `event: done`.
    ImagePull(ImagePullSpec),
    /// Remove a cached image (`invalid_state` while a sandbox uses it).
    ImageRemove(ImageRemoveSpec),
    /// Remove every cached image no sandbox uses.
    ImagePrune,
}

/// Helper -> client response. Exactly one non-stream `Response` answers each
/// request; streaming verbs then emit `Guest`/`Event` frames.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Response {
    // handshake
    HelloOk(HelloResponse),
    Pong {
        version: String,
    },

    // generic acks (wire-compatible with the legacy `ok`)
    Ok {
        version: String,
    },
    Error(ProtocolError),

    // lifecycle
    Status {
        state: SandboxState,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        pid: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        exit_code: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        started_at: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        config_hash: Option<String>,
        /// In-VM Docker daemon status; present only when Docker is enabled.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        docker: Option<DockerStatus>,
    },
    /// Answer to `wait`: the terminal exit code, when the sandbox exited, and
    /// the terminal state.
    Wait {
        exit_code: i32,
        exited_at_ms: u64,
        state: SandboxState,
    },
    Sandbox(SandboxInfo),
    List(SandboxList),

    // execution
    ExecResult(ExecResult),

    // filesystem
    FsData {
        data_base64: String,
        eof: bool,
    },
    FsContent {
        content: String,
    },
    FsEntries {
        entries: Vec<FsEntry>,
    },
    FsStat(FsStat),
    FsExists {
        exists: bool,
    },

    // observability
    Metrics(Metrics),
    Logs {
        lines: Vec<LogLine>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_cursor: Option<u64>,
    },
    /// Activity events as stored (redacted; strings are guest-chosen and
    /// must be sanitised before display). `next_seq` resumes the read.
    Activity {
        events: Vec<serde_json::Value>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        next_seq: Option<u64>,
    },

    // storage / secrets
    Volumes {
        volumes: Vec<VolumeInfo>,
    },
    Volume(VolumeInfo),
    Secrets {
        secrets: Vec<SecretEntry>,
    },

    // snapshots
    Snapshot(SnapshotInfo),
    Snapshots {
        snapshots: Vec<SnapshotInfo>,
    },

    // images
    Images {
        images: Vec<ImageInfo>,
    },
    ImagePruned(ImagePruneResult),

    // streaming
    /// A proxied guest event (exec / attach).
    Guest(GuestEvent),
    /// A generic stream event (logs follow, metrics_stream).
    Event(StreamEvent),
}

/// A generic streaming event.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", rename_all = "snake_case")]
pub enum StreamEvent {
    Log(LogLine),
    Metrics(Metrics),
    /// One recorded activity event (activity_stream).
    Activity {
        record: serde_json::Value,
    },
    /// Progress of an `image_pull`.
    ImagePull(ImagePullProgress),
    /// The stream ended cleanly.
    Done,
}

/// The `create` request body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CreateRequest {
    pub spec: SandboxSpec,
}

/// A fully-qualified execution request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExecRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default)]
    pub shell: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    /// For `exec`: all the input of the command, which then gets its end.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stdin: Option<String>,
    #[serde(default)]
    pub rlimits: Vec<Rlimit>,
    /// Allocate a PTY for the process (interactive programs).
    #[serde(default)]
    pub tty: bool,
    /// Initial PTY columns when `tty` is set.
    #[serde(default)]
    pub cols: u16,
    /// Initial PTY rows when `tty` is set.
    #[serde(default)]
    pub rows: u16,
    /// Run as the sandbox's workload user (the spec `user`) with that user's
    /// home, also where the sandbox's exec runs as root (Docker, or a spec
    /// `command`). Without a spec `user` it changes nothing. A helper that
    /// predates the field ignores it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workload_user: bool,
}

impl ExecRequest {
    pub fn new(command: impl Into<String>) -> Self {
        Self {
            name: None,
            command: command.into(),
            args: Vec::new(),
            cwd: None,
            env: std::collections::HashMap::new(),
            user: None,
            shell: false,
            timeout_secs: None,
            stdin: None,
            rlimits: Vec::new(),
            tty: false,
            cols: 0,
            rows: 0,
            workload_user: false,
        }
    }
}

/// Execute the sandbox's configured default workload, with optional overrides.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExecDefaultRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// Extra arguments appended to the default command.
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
    #[serde(default)]
    pub rlimits: Vec<Rlimit>,
}

/// A shell-script execution request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ShellRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub script: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cwd: Option<String>,
    #[serde(default)]
    pub env: std::collections::HashMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub user: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_secs: Option<u64>,
}

/// A path-scoped filesystem request.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsPathSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub offset: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<u64>,
}

/// A buffered write.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsWriteSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    pub data_base64: String,
    #[serde(default)]
    pub append: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
}

/// The opening frame of a streamed write; `FsData` frames follow.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsWriteStreamSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    #[serde(default)]
    pub append: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// Act as the sandbox's workload user, so what is created is that user's,
    /// also where file verbs are root's (Docker, or a spec `command`). A helper
    /// that predates the field ignores it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workload_user: bool,
}

/// mkdir with recursion + mode.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsMkdirSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mode: Option<u32>,
    /// Act as the sandbox's workload user, so what is created is that user's,
    /// also where file verbs are root's (Docker, or a spec `command`). A helper
    /// that predates the field ignores it.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workload_user: bool,
}

/// rmdir with recursion.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsRemoveDirSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub path: String,
    #[serde(default)]
    pub recursive: bool,
}

/// copy / rename inside the guest.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsCopySpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub from: String,
    pub to: String,
}

/// host <-> guest transfer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FsTransferSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub host_path: String,
    pub guest_path: String,
}

/// Logs query.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct LogsSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub follow: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source: Option<LogSource>,
}

/// Activity read: events with `seq >= since`, at most `limit` of them.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivitySpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub since: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<usize>,
}

/// Create a named volume.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeCreateSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub volume: VolumeSpec,
}

/// Reference a named volume within a sandbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VolumeRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub volume: String,
}

/// Mount an existing volume into a running sandbox.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MountAddSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub mount: MountSpec,
}

/// Set a named secret (value is never persisted).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretSetSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub key: String,
    pub value: String,
}

/// Reference a named secret.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SecretRef {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub key: String,
}

/// Create a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotCreateSpec {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dest: Option<String>,
    #[serde(default)]
    pub include_memory: bool,
}

/// Restore or fork from a snapshot.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SnapshotRestoreSpec {
    pub snapshot: String,
    pub name: String,
}

/// Pull an image into the helper's cache.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImagePullSpec {
    pub reference: String,
}

/// Remove a cached image. `force` removes it even when stopped sandboxes use
/// it; an image used by a running sandbox is never removed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ImageRemoveSpec {
    pub reference: String,
    #[serde(default)]
    pub force: bool,
}

#[cfg(test)]
mod tests {

    #[test]
    fn activity_verbs_round_trip() {
        let req = Request::Activity(ActivitySpec {
            name: Some("b".into()),
            since: Some(7),
            limit: Some(50),
        });
        let json = serde_json::to_string(&req).unwrap();
        assert_eq!(
            json,
            r#"{"type":"activity","name":"b","since":7,"limit":50}"#
        );
        assert_eq!(serde_json::from_str::<Request>(&json).unwrap(), req);
        let stream =
            serde_json::from_str::<Request>(r#"{"type":"activity_stream","name":"b"}"#).unwrap();
        assert!(matches!(
            stream,
            Request::ActivityStream(ActivitySpec { since: None, .. })
        ));
        let resp = Response::Activity {
            events: vec![serde_json::json!({"seq": 7})],
            next_seq: Some(8),
        };
        assert_eq!(
            serde_json::from_str::<Response>(&serde_json::to_string(&resp).unwrap()).unwrap(),
            resp
        );
        let ev = StreamEvent::Activity {
            record: serde_json::json!({"seq": 9, "kind": "net.dns"}),
        };
        let json = serde_json::to_string(&ev).unwrap();
        assert!(json.contains(r#""event":"activity""#));
        assert_eq!(serde_json::from_str::<StreamEvent>(&json).unwrap(), ev);
    }

    use super::*;

    fn roundtrip(req: &Request) -> Request {
        let s = serde_json::to_string(req).unwrap();
        serde_json::from_str(&s).unwrap()
    }

    fn roundtrip_resp(resp: &Response) -> Response {
        let s = serde_json::to_string(resp).unwrap();
        serde_json::from_str(&s).unwrap()
    }

    #[test]
    fn status_without_docker_is_wire_identical() {
        let resp = Response::Status {
            state: SandboxState::Running,
            pid: Some(4242),
            exit_code: None,
            started_at: None,
            config_hash: None,
            docker: None,
        };
        assert_eq!(
            serde_json::to_string(&resp).unwrap(),
            r#"{"type":"status","state":"running","pid":4242}"#
        );
    }

    #[test]
    fn restart_round_trips_with_and_without_name() {
        assert_eq!(
            serde_json::to_string(&Request::Restart {
                name: Some("box".into()),
                env: None,
            })
            .unwrap(),
            r#"{"type":"restart","name":"box"}"#
        );
        assert_eq!(
            serde_json::to_string(&Request::Restart {
                name: None,
                env: None
            })
            .unwrap(),
            r#"{"type":"restart"}"#
        );
        assert_eq!(
            roundtrip(&Request::Restart {
                name: Some("box".into()),
                env: None,
            }),
            Request::Restart {
                name: Some("box".into()),
                env: None,
            }
        );
    }

    /// `env: {}` says "it has none", which is not the same as saying nothing.
    #[test]
    fn a_start_says_the_environment_it_is_given() {
        for (env, wire) in [
            (HashMap::new(), r#"{"type":"start","name":"box","env":{}}"#),
            (
                HashMap::from([("K".to_string(), "v".to_string())]),
                r#"{"type":"start","name":"box","env":{"K":"v"}}"#,
            ),
        ] {
            let start = Request::Start {
                name: Some("box".into()),
                env: Some(env),
            };
            assert_eq!(serde_json::to_string(&start).unwrap(), wire);
            assert_eq!(roundtrip(&start), start);
        }
    }

    #[test]
    fn status_with_docker_round_trips() {
        let resp = Response::Status {
            state: SandboxState::Running,
            pid: Some(4242),
            exit_code: None,
            started_at: None,
            config_hash: None,
            docker: Some(DockerStatus {
                state: crate::types::DockerState::Failed,
                error: Some("dockerd exited".into()),
                restarts: 3,
                updated_ms: 1000,
            }),
        };
        let json = serde_json::to_string(&resp).unwrap();
        assert!(json.contains(r#""docker":{"state":"failed""#), "{json}");
        assert_eq!(roundtrip_resp(&resp), resp);
    }

    #[test]
    fn legacy_lifecycle_frames_still_parse() {
        for (frame, want) in [
            (
                r#"{"type":"start"}"#,
                Request::Start {
                    name: None,
                    env: None,
                },
            ),
            (r#"{"type":"pause"}"#, Request::Pause { name: None }),
            (r#"{"type":"resume"}"#, Request::Resume { name: None }),
        ] {
            assert_eq!(serde_json::from_str::<Request>(frame).unwrap(), want);
        }
    }

    #[test]
    fn legacy_status_frame_still_parses() {
        // The legacy CLI sends `{"type":"status"}` with no name.
        let req: Request = serde_json::from_str("{\"type\":\"status\"}").unwrap();
        assert_eq!(req, Request::Status { name: None });
    }

    #[test]
    fn legacy_kill_frame_still_parses() {
        // A kill frame written before the `signal` field must still decode.
        let req: Request = serde_json::from_str("{\"type\":\"kill\"}").unwrap();
        assert_eq!(
            req,
            Request::Kill {
                name: None,
                signal: None
            }
        );
        let req: Request = serde_json::from_str("{\"type\":\"kill\",\"name\":\"box\"}").unwrap();
        assert_eq!(
            req,
            Request::Kill {
                name: Some("box".into()),
                signal: None
            }
        );
    }

    #[test]
    fn kill_with_signal_roundtrips() {
        let req = Request::Kill {
            name: Some("box".into()),
            signal: Some(15),
        };
        assert_eq!(roundtrip(&req), req);
        // The signal is omitted when None (additive wire compatibility).
        let json = serde_json::to_string(&Request::Kill {
            name: None,
            signal: None,
        })
        .unwrap();
        assert!(!json.contains("signal"), "{json}");
    }

    #[test]
    fn wait_request_roundtrips() {
        for req in [
            Request::Wait {
                name: None,
                timeout_secs: None,
            },
            Request::Wait {
                name: Some("box".into()),
                timeout_secs: Some(30),
            },
        ] {
            assert_eq!(roundtrip(&req), req);
        }
        let req: Request = serde_json::from_str("{\"type\":\"wait\"}").unwrap();
        assert_eq!(
            req,
            Request::Wait {
                name: None,
                timeout_secs: None
            }
        );
    }

    #[test]
    fn exec_input_and_resize_roundtrip() {
        for req in [
            Request::ExecInput {
                data: "ls\n".into(),
            },
            Request::ExecResize {
                cols: 120,
                rows: 40,
            },
        ] {
            assert_eq!(roundtrip(&req), req);
        }
    }

    #[test]
    fn exec_request_tty_fields_roundtrip_and_default() {
        let mut e = ExecRequest::new("cat");
        e.tty = true;
        e.cols = 120;
        e.rows = 40;
        assert_eq!(
            roundtrip(&Request::Exec(Box::new(e))),
            Request::Exec(Box::new(ExecRequest {
                name: None,
                command: "cat".into(),
                args: Vec::new(),
                cwd: None,
                env: std::collections::HashMap::new(),
                user: None,
                shell: false,
                timeout_secs: None,
                stdin: None,
                rlimits: Vec::new(),
                tty: true,
                cols: 120,
                rows: 40,
                workload_user: false,
            }))
        );
        // A legacy exec frame without tty/cols/rows must decode with defaults.
        let legacy = r#"{"type":"exec","command":"echo","args":[]}"#;
        let req: Request = serde_json::from_str(legacy).unwrap();
        let Request::Exec(spec) = req else {
            panic!("expected exec");
        };
        assert!(!spec.tty);
        assert_eq!(spec.cols, 0);
        assert_eq!(spec.rows, 0);
        assert!(!spec.workload_user);
    }

    /// Additive: absent from the wire unless asked for, so an older helper
    /// sees the request it always did.
    #[test]
    fn exec_request_workload_user_is_optional_on_the_wire() {
        let mut e = ExecRequest::new("id");
        let wire = serde_json::to_string(&Request::ExecStream(Box::new(e.clone()))).unwrap();
        assert!(!wire.contains("workload_user"), "{wire}");
        e.workload_user = true;
        let req = Request::ExecStream(Box::new(e));
        let wire = serde_json::to_string(&req).unwrap();
        assert!(wire.contains(r#""workload_user":true"#), "{wire}");
        assert_eq!(roundtrip(&req), req);
    }

    #[test]
    fn wait_response_roundtrips() {
        let resp = Response::Wait {
            exit_code: 137,
            exited_at_ms: 1234,
            state: SandboxState::Stopped,
        };
        assert_eq!(roundtrip_resp(&resp), resp);
    }

    #[test]
    fn legacy_ping_and_ok_and_error() {
        assert_eq!(
            serde_json::from_str::<Request>("{\"type\":\"ping\"}").unwrap(),
            Request::Ping
        );
        let ok: Response = serde_json::from_str("{\"type\":\"ok\",\"version\":\"1.0.0\"}").unwrap();
        assert_eq!(
            ok,
            Response::Ok {
                version: "1.0.0".into()
            }
        );
        // Legacy error had only `message`; `code` is a required superset field,
        // so a legacy bare error must still decode with a defaulted code.
        let err: Response =
            serde_json::from_str("{\"type\":\"error\",\"code\":\"internal\",\"message\":\"boom\"}")
                .unwrap();
        assert!(matches!(err, Response::Error(e) if e.message == "boom"));
    }

    #[test]
    fn request_variants_roundtrip() {
        let mut e = ExecRequest::new("echo");
        e.args = vec!["hi".into()];
        e.shell = true;
        for req in [
            Request::Ping,
            Request::Hello(HelloRequest::new("test", "1.0.0")),
            Request::Status { name: None },
            Request::Status {
                name: Some("s".into()),
            },
            Request::Exec(Box::new(e)),
            Request::FsList(FsPathSpec {
                name: None,
                path: "/etc".into(),
                offset: None,
                length: None,
            }),
            Request::SnapshotList,
        ] {
            assert_eq!(roundtrip(&req), req);
        }
    }

    #[test]
    fn image_verbs_round_trip_on_the_wire() {
        use crate::types::{ImageInfo, ImagePruneResult, ImagePullProgress};
        for (req, wire) in [
            (Request::ImageList, r#"{"type":"image_list"}"#),
            (
                Request::ImagePull(ImagePullSpec {
                    reference: "alpine:3.20".into(),
                }),
                r#"{"type":"image_pull","reference":"alpine:3.20"}"#,
            ),
            (
                Request::ImageRemove(ImageRemoveSpec {
                    reference: "alpine:3.20".into(),
                    force: true,
                }),
                r#"{"type":"image_remove","reference":"alpine:3.20","force":true}"#,
            ),
            (Request::ImagePrune, r#"{"type":"image_prune"}"#),
        ] {
            assert_eq!(serde_json::to_string(&req).unwrap(), wire);
            assert_eq!(roundtrip(&req), req);
        }
        // `force` defaults to false when omitted.
        assert_eq!(
            serde_json::from_str::<Request>(r#"{"type":"image_remove","reference":"a"}"#).unwrap(),
            Request::ImageRemove(ImageRemoveSpec {
                reference: "a".into(),
                force: false
            })
        );

        let list = Response::Images {
            images: vec![ImageInfo {
                reference: "docker.io/library/alpine:3.20".into(),
                digest: "sha256:abc".into(),
                size_bytes: 3_400_000,
                pulled_at_ms: 1_700_000_000_000,
                used_by: vec!["box".into()],
                used_by_unknown: false,
            }],
        };
        let json = serde_json::to_string(&list).unwrap();
        assert!(
            json.starts_with(r#"{"type":"images","images":[{"reference":"#),
            "{json}"
        );
        assert_eq!(roundtrip_resp(&list), list);
        // `used_by` is optional on the wire.
        let bare: Response = serde_json::from_str(
            r#"{"type":"images","images":[{"reference":"r","digest":"d","size_bytes":1,"pulled_at_ms":2}]}"#,
        )
        .unwrap();
        assert!(matches!(bare, Response::Images { images } if images[0].used_by.is_empty()));

        let pruned = Response::ImagePruned(ImagePruneResult {
            removed: vec!["docker.io/library/node:20".into()],
            freed_bytes: 42,
        });
        assert_eq!(
            serde_json::to_string(&pruned).unwrap(),
            r#"{"type":"image_pruned","removed":["docker.io/library/node:20"],"freed_bytes":42}"#
        );
        assert_eq!(roundtrip_resp(&pruned), pruned);

        let progress = Response::Event(StreamEvent::ImagePull(ImagePullProgress {
            layer: "sha256:l1".into(),
            current: 10,
            total: 20,
            done: false,
        }));
        assert_eq!(
            serde_json::to_string(&progress).unwrap(),
            r#"{"type":"event","event":"image_pull","layer":"sha256:l1","current":10,"total":20,"done":false}"#
        );
        assert_eq!(roundtrip_resp(&progress), progress);
    }

    #[test]
    fn response_variants_roundtrip() {
        for resp in [
            Response::Pong {
                version: "1".into(),
            },
            Response::FsExists { exists: true },
            Response::ExecResult(ExecResult {
                exit_code: 0,
                stdout: "x".into(),
                stderr: String::new(),
                duration_ms: 3,
            }),
            Response::Guest(GuestEvent::Stdout { data: "y".into() }),
            Response::Event(StreamEvent::Done),
        ] {
            assert_eq!(roundtrip_resp(&resp), resp);
        }
    }
}
