//! Supervisor state + control-socket protocol types (no FFI).

pub mod boot;
pub mod client;
pub mod disk_swap;
pub mod log_tail;
pub mod save_progress;
pub mod vm;

use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// Base directory for sandbox state: ~/.nanosandbox/sandboxes/{name}/
pub const SANDBOXES_DIR: &str = ".nanosandbox/sandboxes";

/// The nanosandbox state root: `$NANOSB_HOME` when set and non-empty, else
/// `~/.nanosandbox`. An empty `NANOSB_HOME` counts as unset (it would
/// otherwise make every state path relative to the working directory).
pub fn nanosb_home() -> PathBuf {
    nanosb_platform::sys::nanosb_home()
}

/// Base directory for sandbox state: `<NANOSB_HOME>/sandboxes`.
pub fn sandboxes_root() -> PathBuf {
    nanosb_home().join(nanosb_platform::sys::home_dirs::SANDBOXES)
}

/// The folder of the sandbox called `name`, always one below
/// [`sandboxes_root`]: text that is no name gives a path that can't be used
/// ([`nanosb_protocol::dir_of`]).
pub fn sandbox_dir(name: &str) -> PathBuf {
    nanosb_protocol::dir_of(&sandboxes_root(), name)
}

/// Where `monitor.keep: true` activity logs go when their sandbox is removed from
/// the folder `sandboxes`: `<NANOSB_HOME>/monitor/kept`.
pub fn kept_activity_root(sandboxes: &std::path::Path) -> PathBuf {
    let home = sandboxes.parent().unwrap_or(sandboxes);
    home.join("monitor").join("kept")
}

/// If the `config.json` of the sandbox in `dir` sets `monitor.keep`, move its
/// `activity/` log to `<root>/<sandbox>-<unix ms>/` (activity-monitoring design
/// §7) and return that path. For [`crate::starting::Held::remove_anyway`], which
/// every removal goes through.
pub(crate) fn keep_activity(
    dir: &std::path::Path,
    root: &std::path::Path,
) -> std::io::Result<Option<PathBuf>> {
    let keep = std::fs::read(dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|c| c.get("monitor")?.get("keep")?.as_bool())
        .unwrap_or(false);
    let activity = dir.join("activity");
    if !keep || !activity.is_dir() {
        return Ok(None);
    }
    let name = dir
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sandbox".into());
    let ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    std::fs::create_dir_all(root)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(root, std::fs::Permissions::from_mode(0o700));
    }
    let dest = root.join(format!("{name}-{ms}"));
    // Same filesystem (both under NANOSB_HOME): a rename, never a copy.
    std::fs::rename(&activity, &dest)?;
    Ok(Some(dest))
}

#[cfg(test)]
mod keep_tests {
    use super::keep_activity;

    #[test]
    fn keep_moves_the_activity_log_out_and_otherwise_leaves_it() {
        let base = std::env::temp_dir().join(format!("nanosb-keep-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let root = base.join("kept");
        let sb = base.join("box");
        std::fs::create_dir_all(sb.join("activity")).unwrap();
        std::fs::write(sb.join("activity/activity.jsonl"), b"{}").unwrap();
        std::fs::write(sb.join("config.json"), br#"{"monitor":{"keep":false}}"#).unwrap();
        assert_eq!(keep_activity(&sb, &root).unwrap(), None);
        assert!(sb.join("activity").is_dir());
        std::fs::write(
            sb.join("config.json"),
            br#"{"monitor":{"enabled":true,"keep":true}}"#,
        )
        .unwrap();
        let kept = keep_activity(&sb, &root).unwrap().unwrap();
        assert!(kept.starts_with(&root));
        assert!(kept
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("box-"));
        assert!(kept.join("activity.jsonl").is_file());
        assert!(!sb.join("activity").exists());
        // No config or no activity: nothing to keep.
        assert_eq!(keep_activity(&base.join("none"), &root).unwrap(), None);
        let _ = std::fs::remove_dir_all(&base);
    }
}

/// Sandbox state as seen by the supervisor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SandboxState {
    Starting,
    Running,
    Stopped,
    Error,
}

impl SandboxState {
    /// Whether the sandbox is live (`Starting`/`Running`), i.e. not terminal.
    pub fn is_active(self) -> bool {
        matches!(self, SandboxState::Starting | SandboxState::Running)
    }
}

/// Supervisor state persisted to `state.json`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SupervisorState {
    pub sandbox_name: String,
    pub state: SandboxState,
    pub pid: Option<i32>,
    pub exit_code: Option<i32>,
    pub started_at: String,
    pub config_hash: String,
    /// Unix epoch milliseconds when the sandbox reached a terminal state.
    #[serde(default)]
    pub exited_at_ms: Option<u64>,
    /// The supervisor process that owns this state. `reconcile` uses it to
    /// avoid finalizing a sandbox whose owner is still shutting it down.
    #[serde(default)]
    pub supervisor_pid: Option<i32>,
    /// The supervisor process's own creation stamp
    /// (`nanosb_platform::process::ProcessHandle::creation_stamp`), read by
    /// the supervisor at start and written with `supervisor_pid`. With the
    /// pid it names that one process exactly: a later process given the same
    /// pid has another stamp, whatever the clock did. Additive: omitted from
    /// the file when `None`, and older files read as `None`.
    ///
    /// The encoding is pinned (a contract between runtime versions; a change
    /// needs a new field name), `docs/protocol/protocol.md`:
    /// - Windows: the `GetProcessTimes` creation FILETIME as
    ///   `(dwHighDateTime << 32) | dwLowDateTime`;
    /// - macOS: `pbi_start_tvsec * 1_000_000 + pbi_start_tvusec`
    ///   (`proc_pidinfo` `PROC_PIDTBSDINFO`);
    /// - Linux: FNV-1a 64 (offset `0xcbf29ce484222325`, prime
    ///   `0x100000001b3`) over the trimmed text of
    ///   `/proc/sys/kernel/random/boot_id`, then the `starttime` ticks
    ///   (`/proc/<pid>/stat` field 22) as 8 little-endian bytes; no field
    ///   when the boot id cannot be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub supervisor_created: Option<u64>,
    /// The boot phase while `Starting` ([`boot`] lists the ids); `None` once
    /// `Running` or terminal, and in a `state.json` from before boot phases.
    /// Omitted from the file when `None`, so older readers see no change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub boot: Option<BootProgress>,
    /// Why a start failed (a terminal `error` state written while the
    /// sandbox was still starting): the boot phase that failed and the
    /// reason, e.g. the VM's last log lines when it exited before its guest
    /// exec agent answered. Omitted from the file when `None`, so older
    /// readers see no change.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failure: Option<StartFailure>,
    /// The workload ended by itself (no stop was asked for), so a start that is
    /// still waited for has not failed: the sandbox ran and finished with
    /// `exit_code`. Omitted from the file when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub workload_ended: bool,
    /// What this boot wants the user to know, in plain words: a mount that
    /// failed, an entry in the sandbox that was moved. Omitted when empty.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<String>,
    /// True once the in-guest exec agent answered a handshake on the exec
    /// socket (not merely once the socket exists). Additive: older state
    /// files read as `false` (epic #288, TTY-4 #292).
    #[serde(default)]
    pub exec_ready: bool,
    /// The supervisor is on its way out while `state` still says `starting` or
    /// `running`: it was told to stop, or the sandbox ended. It never runs the
    /// sandbox again ([`client::Life::Ending`]). Omitted from the file when
    /// false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ending: bool,
    /// Nobody saw how the run ended, as its supervisor went without a word (the
    /// computer restarted, or it was killed): the `exit_code` 255 is none of its
    /// program ([`client::ended_unseen`]). Omitted from the file when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub ended_unseen: bool,
    /// Somebody asked for the stop that is under way (beside [`Self::ending`],
    /// which a supervisor also says when its program ended by itself). Omitted
    /// from the file when false.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub stop_asked: bool,
}

impl SupervisorState {
    /// Whether the user is told [`client::ENDED_UNSEEN`]: nobody saw the end, and
    /// nobody had asked for it.
    pub fn gone_without_a_word(&self) -> bool {
        self.ended_unseen && !self.stop_asked
    }
}

/// What a [`StartFailure::reason`] says when the guest kernel found the
/// sandbox's own disk damaged. No start repairs it: it has to be replaced
/// ([`disk_swap`]).
pub const DISK_DAMAGED: &str = "the sandbox's disk is damaged: give it a new one with `nanosb restart --new-disk <sandbox>` (installed packages and other files on the disk are lost; conversations and sign-ins are kept)";

/// Whether the sandbox in `dir` last failed to start because of its own disk
/// ([`StartFailure::disk_damaged`]).
pub fn disk_damaged(dir: &std::path::Path) -> bool {
    client::SupervisorClient::at(dir.to_path_buf())
        .read_state()
        .and_then(|s| s.failure)
        .is_some_and(|f| f.disk_damaged())
}

/// A failed start (`state.json` `failure`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StartFailure {
    /// The boot phase id that failed ([`boot::PHASES`]).
    pub phase: String,
    /// Why, in the runtime's words (one or more lines).
    pub reason: String,
    /// The sandbox's own disk is damaged. `None`: written by a version that said
    /// so only at the beginning of `reason` ([`DISK_DAMAGED`]), or not a failure
    /// of the guest's boot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disk_damaged: Option<bool>,
}

impl StartFailure {
    /// Whether the sandbox's disk is sound, but was made over another image than the root is
    /// now. It has files that are nowhere else.
    pub fn over_another_image(&self) -> bool {
        self.reason.contains(runtime_config::ROOT_IMAGE_CHANGED)
    }

    /// Whether the start failed on the sandbox's own disk, so that a new one helps: it is
    /// damaged, or was made over another image than the root is now.
    pub fn disk_damaged(&self) -> bool {
        self.over_another_image()
            || self
                .disk_damaged
                .unwrap_or_else(|| self.reason.starts_with(DISK_DAMAGED))
    }
}

impl SupervisorState {
    /// What a front door says when this state ends a start: the recorded
    /// failure's reason, else a pointer to `supervisor.log`.
    pub fn start_failure_message(&self) -> String {
        match &self.failure {
            Some(f) => format!("sandbox failed to start: {}", f.reason),
            None => format!(
                "sandbox failed to start (state: {:?}; see supervisor.log)",
                self.state
            ),
        }
    }
}

/// A `Starting` sandbox's current boot phase (`state.json` `boot`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BootProgress {
    /// Stable phase id ([`boot::PHASES`]).
    pub phase: String,
    /// Detail, e.g. `cached` or `pulling <ref> 45/120 MB` for `image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
    /// When the phase started (rfc3339).
    pub phase_started_at: String,
    /// Image pull bytes so far (`image`, while layers download).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_done: Option<u64>,
    /// Image pull bytes in all (`image`, while layers download).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bytes_total: Option<u64>,
}

/// Request from a client to the supervisor.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlRequest {
    #[serde(rename_all = "snake_case")]
    Status {},
    #[serde(rename_all = "snake_case")]
    Stop { force: Option<bool> },
    #[serde(rename_all = "snake_case")]
    Attach {},
    #[serde(rename_all = "snake_case")]
    LogsFollow { tail: Option<usize> },
    #[serde(rename_all = "snake_case")]
    Ping {},
    /// Forward a guest port to the same host port via gvproxy (loopback).
    #[serde(rename_all = "snake_case")]
    ExposePort { port: u16 },
}

/// Response from the supervisor to a client.
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlResponse {
    #[serde(rename_all = "snake_case")]
    Status {
        state: SandboxState,
        pid: Option<i32>,
        exit_code: Option<i32>,
        started_at: String,
        config_hash: String,
    },
    #[serde(rename_all = "snake_case")]
    Ok { version: String },
    #[serde(rename_all = "snake_case")]
    Error { message: String },
}

/// Frame sent to an attach client (output from VM).
#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachFrame {
    #[serde(rename_all = "snake_case")]
    Output { data: String },
    #[serde(rename_all = "snake_case")]
    Exit { code: i32 },
}

/// Frame received from an attach client (input to VM).
#[derive(Debug, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum AttachInput {
    #[serde(rename_all = "snake_case")]
    Input { data: String },
    #[serde(rename_all = "snake_case")]
    Resize { cols: u16, rows: u16 },
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The function production code calls, with `NANOSB_HOME` set, empty
    /// and unset (the user home comes from the platform on every OS).
    #[test]
    fn empty_nanosb_home_counts_as_unset() {
        let _guard = crate::GUEST_BIN_ENV_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("NANOSB_HOME");
        let default = nanosb_platform::sys::user_home().join(".nanosandbox");

        std::env::set_var("NANOSB_HOME", "");
        let empty = nanosb_home();
        std::env::remove_var("NANOSB_HOME");
        let unset = nanosb_home();
        let state = std::env::temp_dir().join("nanosb-state-root");
        std::env::set_var("NANOSB_HOME", &state);
        let set = nanosb_home();
        let roots = sandboxes_root();
        match saved {
            Some(v) => std::env::set_var("NANOSB_HOME", v),
            None => std::env::remove_var("NANOSB_HOME"),
        }

        assert_eq!(empty, default);
        assert_eq!(unset, default);
        assert_eq!(set, state);
        assert_eq!(roots, state.join("sandboxes"));
    }

    fn state(boot: Option<BootProgress>) -> SupervisorState {
        SupervisorState {
            sandbox_name: "a".into(),
            state: SandboxState::Starting,
            pid: None,
            exit_code: None,
            started_at: "t0".into(),
            config_hash: "h".into(),
            exited_at_ms: None,
            supervisor_pid: Some(7),
            supervisor_created: None,
            boot,
            failure: None,
            workload_ended: false,
            notices: Vec::new(),
            exec_ready: false,
            ending: false,
            ended_unseen: false,
            stop_asked: false,
        }
    }

    /// `supervisor_created` is additive: omitted when `None`, an older file
    /// without it reads as `None`, and a value round-trips exactly.
    #[test]
    fn the_supervisor_creation_stamp_is_optional_and_exact() {
        let plain = state(None);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("supervisor_created"), "{json}");
        let old = r#"{"sandbox_name":"a","state":"running","pid":null,"exit_code":null,"started_at":"t0","config_hash":"h","supervisor_pid":7}"#;
        let read: SupervisorState = serde_json::from_str(old).unwrap();
        assert_eq!(read.supervisor_created, None);
        let stamped = SupervisorState {
            supervisor_created: Some(u64::MAX - 3),
            ..plain
        };
        let json = serde_json::to_string(&stamped).unwrap();
        assert!(
            json.contains("\"supervisor_created\":18446744073709551612"),
            "{json}"
        );
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            stamped
        );
    }

    #[test]
    fn state_round_trips_with_and_without_boot() {
        let plain = state(None);
        let json = serde_json::to_string(&plain).unwrap();
        assert!(!json.contains("boot"), "no boot key when None: {json}");
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            plain
        );

        let booting = state(Some(BootProgress {
            phase: boot::IMAGE.into(),
            detail: Some("pulling alpine 1/3 MB".into()),
            phase_started_at: "t1".into(),
            bytes_done: Some(1),
            bytes_total: Some(3),
        }));
        let json = serde_json::to_string(&booting).unwrap();
        assert!(json.contains(r#""phase":"image""#), "{json}");
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            booting
        );
    }

    #[test]
    fn a_state_json_from_before_boot_phases_loads() {
        let old = r#"{"sandbox_name":"a","state":"starting","pid":null,"exit_code":null,"started_at":"t0","config_hash":"h"}"#;
        let s: SupervisorState = serde_json::from_str(old).unwrap();
        assert_eq!(s.boot, None);
        // A minimal boot (no detail / bytes) loads too.
        let minimal = r#"{"sandbox_name":"a","state":"starting","pid":null,"exit_code":null,"started_at":"t0","config_hash":"h","boot":{"phase":"vm","phase_started_at":"t2"}}"#;
        let s: SupervisorState = serde_json::from_str(minimal).unwrap();
        assert_eq!(s.boot.unwrap().phase, "vm");
    }

    #[test]
    fn a_failed_start_round_trips_and_names_its_reason() {
        let mut failed = state(None);
        failed.state = SandboxState::Error;
        failed.failure = Some(StartFailure {
            phase: boot::GUEST.into(),
            reason: "the VM exited before its guest agent answered: Couldn't find or load libkrunfw.5.dylib".into(), disk_damaged: None });
        let json = serde_json::to_string(&failed).unwrap();
        assert!(json.contains(r#""failure":{"phase":"guest""#), "{json}");
        assert_eq!(
            serde_json::from_str::<SupervisorState>(&json).unwrap(),
            failed
        );
        assert!(failed
            .start_failure_message()
            .ends_with("Couldn't find or load libkrunfw.5.dylib"));
        // Without a recorded failure: no `failure` key, the log is named.
        let plain = state(None);
        assert!(!serde_json::to_string(&plain).unwrap().contains("failure"));
        assert!(plain.start_failure_message().contains("supervisor.log"));
    }

    #[test]
    fn control_request_expose_port_round_trips() {
        let req = ControlRequest::ExposePort { port: 1455 };
        let json = serde_json::to_string(&req).unwrap();
        assert!(json.contains(r#""type":"expose_port""#));
        assert!(json.contains(r#""port":1455"#));
        let back: ControlRequest = serde_json::from_str(&json).unwrap();
        assert!(matches!(back, ControlRequest::ExposePort { port: 1455 }));
    }
}
