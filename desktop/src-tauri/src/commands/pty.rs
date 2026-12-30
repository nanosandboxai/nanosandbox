//! Terminal pane commands: open an exec-pty session in a sandbox and bridge it
//! to a WebView channel ([`crate::pty_bridge`]).
//!
//! Per pane: a reader thread runs the bridge (guest output → channel), and a
//! writer thread owns the [`PtyWriter`] so keystrokes and resizes reach the
//! socket in order without blocking the IPC thread. Closing a pane drops its
//! writer channel; the writer thread then shuts the socket down, the
//! supervisor kills the guest process, and the reader thread emits
//! [`PTY_EXIT_EVENT`].

use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, MutexGuard};

use nanosb_client::protocol::{ExecRequest, GuestEvent};
use nanosb_client::{PtyReader, PtyWriter, SandboxClient};
use nanosb_host::conversations::Extent;
use serde::{Deserialize, Serialize};
use tauri::ipc::{Channel, InvokeResponseBody};
use tauri::{AppHandle, Emitter, Manager, State};
use ts_rs::TS;

use crate::error::{ApiError, ApiErrorCode};
use crate::home_talks::{Copies, Place};
use crate::pty_bridge::{Bridge, PtyItem, PtySink};
use crate::resume::{Conversation, Opened, Refusal};
use crate::sessions::{AgentSession, ListCache, SessionList, Written};
use crate::store::PaneStatus;

use super::workspace;

/// Event name carrying a [`PtyExit`] when a pane's process ends.
pub const PTY_EXIT_EVENT: &str = "app://pty-exit";

/// The per-sandbox file naming the program a terminal pane runs (written by
/// the desktop's agent creation before the supervisor starts, by a fork,
/// and by [`pane_command`] when it had to derive it). Absent and no agent
/// known → [`DEFAULT_PANE_COMMAND`].
pub const PANE_COMMAND_FILE: &str = "desktop-pane.json";

/// What a pane runs when the sandbox has no [`PANE_COMMAND_FILE`] and no
/// agent is known.
pub const DEFAULT_PANE_COMMAND: (&str, &[&str]) = ("/bin/sh", &["-l"]);

/// Returned by `pty_open`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PtyHandle {
    pub pane_id: u32,
    /// The display name of the agent this session starts (its pane command,
    /// [`PANE_COMMAND_FILE`]); `None` for a shell ([`is_shell`]). Every open
    /// starts the command anew, so the WebView waits for this agent to be
    /// ready before it shows the terminal ([`session_agent`]).
    pub agent: Option<String>,
    /// The agent continues its last conversation ([`crate::resume`]): the
    /// pane says so while it starts.
    pub resumed: bool,
    /// The agent only *may* continue (Goose: its wrapper asks goose in the
    /// guest and may start fresh, [`crate::resume::resume_is_certain`]).
    pub resume_uncertain: bool,
    /// The agent opens a conversation chosen in the pane's *Conversations*
    /// (`resumed` is set too): a failure is shown, never followed by an
    /// automatic new conversation.
    pub resumed_by_id: bool,
}

/// Payload of [`PTY_EXIT_EVENT`]. `code` is `None` when the stream closed
/// without an exit status; `error` says why the stream failed, if it did
/// (including a failed keystroke/resize write). `bytes` is the total output
/// sent on the pane's channel, so the WebView can show the exit only after
/// rendering everything before it (the event and the channel are not ordered
/// with each other).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct PtyExit {
    pub pane_id: u32,
    pub code: Option<i32>,
    pub error: Option<String>,
    #[ts(type = "number")]
    pub bytes: u64,
    /// The session ended because its sandbox stopped (or a stop the app
    /// asked for is under way), not because the terminal was lost.
    pub stopped: bool,
}

/// The [`PtyExit`] for a finished bridge run. A stream error wins over the
/// writer's failure (it is the root cause); otherwise a writer failure
/// explains why the stream ended.
pub fn exit_event(
    pane_id: u32,
    end: Result<Option<PtyItem>, String>,
    writer_failure: Option<String>,
    bytes: u64,
) -> PtyExit {
    let (code, error) = match end {
        Ok(Some(PtyItem::End { code, error })) => (code, error),
        Ok(_) => (None, None),
        Err(e) => (None, Some(e)),
    };
    PtyExit {
        pane_id,
        code,
        error: error.or(writer_failure),
        bytes,
        stopped: false,
    }
}

/// Contents of [`PANE_COMMAND_FILE`]: the agent's interactive PTY command.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
pub struct PaneCommand {
    pub program: String,
    #[serde(default)]
    pub args: Vec<String>,
}

/// The command a pane in the sandbox at `sandbox_dir` runs: its
/// [`PANE_COMMAND_FILE`]. When that is missing (a create cut off before it
/// was written by an older version of the app), the interactive command of
/// the agent its `nanosb.agent` label names (else `agent`, the pane's), with
/// its `nanosb.model`, for an interactive sandbox only ([`derived_pane_command`]),
/// written back to the file unless one appeared meanwhile, so every later
/// open and Reconnect reads it and the pane can continue conversations.
/// Otherwise (no agent known, not interactive, not created yet) it is
/// [`DEFAULT_PANE_COMMAND`] and nothing is written.
pub fn pane_command(sandbox_dir: &Path, agent: Option<&str>) -> Result<PaneCommand, ApiError> {
    if let Some(cmd) = read_pane_command(sandbox_dir)? {
        return Ok(cmd);
    }
    let Some(cmd) = derived_pane_command(sandbox_dir, agent) else {
        return Ok(shell_command());
    };
    // A file that appeared meanwhile (a create's or a Fork's) wins.
    match write_pane_command_if_absent(sandbox_dir, &cmd) {
        Ok(true) => Ok(cmd),
        Ok(false) => Ok(read_pane_command(sandbox_dir)?.unwrap_or(cmd)),
        Err(e) => {
            eprintln!(
                "nanosb-desktop: cannot write {}: {e}",
                sandbox_dir.join(PANE_COMMAND_FILE).display()
            );
            Ok(cmd)
        }
    }
}

/// The sandbox's [`PANE_COMMAND_FILE`]; `None` when it has none.
pub fn read_pane_command(sandbox_dir: &Path) -> Result<Option<PaneCommand>, ApiError> {
    let path = sandbox_dir.join(PANE_COMMAND_FILE);
    match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice(&bytes).map(Some).map_err(|e| {
            ApiError::internal(format!("invalid pane command {}: {e}", path.display()))
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(ApiError::internal(format!(
            "read pane command {}: {e}",
            path.display()
        ))),
    }
}

/// [`DEFAULT_PANE_COMMAND`] as a [`PaneCommand`].
pub fn shell_command() -> PaneCommand {
    PaneCommand {
        program: DEFAULT_PANE_COMMAND.0.to_string(),
        args: DEFAULT_PANE_COMMAND
            .1
            .iter()
            .map(|a| a.to_string())
            .collect(),
    }
}

/// The interactive command of the sandbox's agent: the `nanosb.agent` label
/// of its `config.json` (with `nanosb.model`), else `agent`; built as the
/// create builds it (`AgentCommandBuilder`, default permissions). `None`
/// when no known agent is named, and for a sandbox that is not interactive
/// (its `config.json` `command` is not the exec agent, the interactive
/// wiring), or whose `config.json` can't be read (not created yet).
pub fn derived_pane_command(sandbox_dir: &Path, agent: Option<&str>) -> Option<PaneCommand> {
    let config = std::fs::read_to_string(sandbox_dir.join("config.json"))
        .ok()
        .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())?;
    let interactive = config.get("command").and_then(|c| c.as_str())
        == Some(nanosb_host::deploy::EXEC_AGENT_GUEST_PATH);
    if !interactive {
        return None;
    }
    let labels = config.get("labels");
    let label = |key: &str| {
        labels
            .and_then(|l| l.get(key))
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    let name = label(crate::dto::label_keys::AGENT).or_else(|| agent.map(str::to_string))?;
    let agent_type: sandbox::AgentType = name.parse().ok()?;
    let model = label(crate::dto::label_keys::MODEL);
    let built = sandbox::deploy::AgentCommandBuilder::build(
        &agent_type,
        "",
        false,
        true,
        sandbox::Permissions::default(),
        model.as_deref(),
    );
    Some(PaneCommand {
        program: built.binary,
        args: built.args,
    })
}

/// A temp file for `cmd` in `dir`, named per write (pid + a counter), so
/// two writers never share one.
fn pane_command_temp(dir: &Path, cmd: &PaneCommand) -> std::io::Result<std::path::PathBuf> {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!(
        ".{PANE_COMMAND_FILE}.{}.{n}.tmp",
        std::process::id()
    ));
    std::fs::write(&tmp, serde_json::to_vec(cmd)?)?;
    Ok(tmp)
}

/// Write `cmd` as the [`PANE_COMMAND_FILE`] in `dir` (atomic: a temp file,
/// then a rename; a create and a Fork own the file, so it replaces one).
pub fn write_pane_command(dir: &Path, cmd: &PaneCommand) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let tmp = pane_command_temp(dir, cmd)?;
    std::fs::rename(&tmp, dir.join(PANE_COMMAND_FILE)).inspect_err(|_| {
        let _ = std::fs::remove_file(&tmp);
    })
}

/// Write `cmd` as the [`PANE_COMMAND_FILE`] in the existing `dir` only if it
/// has none (atomic, never replacing one that appeared meanwhile: a hard
/// link fails on an existing name). `Ok(false)`: one was there.
pub fn write_pane_command_if_absent(dir: &Path, cmd: &PaneCommand) -> std::io::Result<bool> {
    let tmp = pane_command_temp(dir, cmd)?;
    let linked = std::fs::hard_link(&tmp, dir.join(PANE_COMMAND_FILE));
    let _ = std::fs::remove_file(&tmp);
    match linked {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// Shells a pane command may run instead of an agent (by file name).
const SHELLS: &[&str] = &["sh", "bash", "zsh", "fish", "dash"];

fn shell_name(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .is_some_and(|n| SHELLS.contains(&n.to_string_lossy().as_ref()))
}

/// The agents' programs (`AgentCommandBuilder`, one per `/add` agent).
const AGENT_PROGRAMS: &[&str] = &[
    "claude",
    "codex",
    "goose",
    "cursor-agent",
    "opencode",
    "aider",
    "gemini",
    "crush",
    "omo",
    "omx",
    "omc",
];

/// The agent a shell wrapper runs: `sh -c <script> <$0> <agent> …` (how
/// Codex and Goose panes start, `AgentCommandBuilder`), when `<agent>` is
/// one of [`AGENT_PROGRAMS`]; anything else (`bash -c … bash node`) stays a
/// shell pane.
pub fn wrapped_program(cmd: &PaneCommand) -> Option<&str> {
    let a = &cmd.args;
    let agent = |p: &str| {
        Path::new(p)
            .file_name()
            .is_some_and(|n| AGENT_PROGRAMS.contains(&n.to_string_lossy().as_ref()))
    };
    (shell_name(&cmd.program) && a.len() >= 4 && a[0] == "-c" && agent(&a[3]))
        .then(|| a[3].as_str())
}

/// Whether `cmd` runs a shell ([`DEFAULT_PANE_COMMAND`], or any of
/// [`SHELLS`] with any arguments) rather than an agent a shell wrapper
/// starts ([`wrapped_program`]): a shell pane, no agent to wait for.
pub fn is_shell(cmd: &PaneCommand) -> bool {
    shell_name(&cmd.program) && wrapped_program(cmd).is_none()
}

/// The display name of the agent a session running `cmd` starts, for a pane
/// whose agent is `agent` (its `/add` name): `None` for a shell ([`is_shell`]);
/// else the agent's product name, or the program's file name when the pane
/// names no agent.
pub fn session_agent(cmd: &PaneCommand, agent: Option<&str>) -> Option<String> {
    if is_shell(cmd) {
        return None;
    }
    let program = wrapped_program(cmd).unwrap_or(&cmd.program);
    Some(match agent {
        Some(name) => super::agents::agent_label(name),
        None => Path::new(program)
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| program.to_string()),
    })
}

/// The exec request for a pane: `tty` with the initial size and the terminal
/// environment xterm.js emulates, started in `cwd` (the sandbox's `workdir`:
/// its project's folder, where the agent's workspace trust is kept). It runs
/// as the sandbox's workload user, never as the guest's root: the agent's data
/// lives in that user's home, which the sandbox's `state/` is mounted into.
pub fn pane_request(cmd: PaneCommand, cols: u16, rows: u16, cwd: String) -> ExecRequest {
    let mut req = ExecRequest::new(cmd.program);
    req.args = cmd.args;
    req.cwd = Some(cwd);
    req.workload_user = true;
    req.tty = true;
    req.cols = cols.max(1);
    req.rows = rows.max(1);
    req.env.insert("TERM".into(), "xterm-256color".into());
    req.env.insert("COLORTERM".into(), "truecolor".into());
    req
}

/// Map one guest event to a bridge item (`None` = nothing to deliver).
pub fn pty_item(ev: GuestEvent) -> Option<PtyItem> {
    match ev {
        GuestEvent::Stdout { data } | GuestEvent::Stderr { data } => {
            Some(PtyItem::Data(data.into_bytes()))
        }
        GuestEvent::Exit { code } => Some(PtyItem::End {
            code: Some(code),
            error: None,
        }),
        GuestEvent::Error { message } => Some(PtyItem::End {
            code: None,
            error: Some(message),
        }),
        GuestEvent::Started { .. } => None,
    }
}

/// Pull the next bridge item from the exec-pty stream (blocking).
fn next_item(reader: &mut PtyReader) -> PtyItem {
    loop {
        match reader.next() {
            Ok(Some(ev)) => {
                if let Some(item) = pty_item(ev) {
                    return item;
                }
            }
            Ok(None) => {
                return PtyItem::End {
                    code: None,
                    error: None,
                }
            }
            Err(e) => {
                return PtyItem::End {
                    code: None,
                    error: Some(e.to_string()),
                }
            }
        }
    }
}

/// Sends coalesced output as a raw `ArrayBuffer` (a `Channel<Vec<u8>>` would
/// JSON-encode every byte as a number).
struct ChannelSink(Channel<InvokeResponseBody>);

impl PtySink for ChannelSink {
    fn send(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.0
            .send(InvokeResponseBody::Raw(bytes))
            .map_err(|e| e.to_string())
    }
}

enum WriterMsg {
    Input(Vec<u8>),
    Resize(u16, u16),
}

/// The write half of a pane's session (a seam for tests).
pub trait PtyWrite {
    fn input(&mut self, bytes: &[u8]) -> Result<(), String>;
    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), String>;
    /// Hang up both directions (the supervisor kills the guest process).
    fn shutdown(&mut self) -> Result<(), String>;
}

impl PtyWrite for PtyWriter {
    fn input(&mut self, bytes: &[u8]) -> Result<(), String> {
        PtyWriter::input(self, bytes).map_err(|e| e.to_string())
    }
    fn resize(&mut self, cols: u16, rows: u16) -> Result<(), String> {
        PtyWriter::resize(self, cols, rows).map_err(|e| e.to_string())
    }
    fn shutdown(&mut self) -> Result<(), String> {
        PtyWriter::shutdown(self).map_err(|e| e.to_string())
    }
}

/// Why a pane's writer thread stopped early, read by the reader thread when it
/// reports the exit.
#[derive(Clone, Default)]
pub struct WriterFailure(Arc<Mutex<Option<String>>>);

impl WriterFailure {
    fn set(&self, msg: String) {
        *self.0.lock().unwrap_or_else(|p| p.into_inner()) = Some(msg);
    }

    pub fn take(&self) -> Option<String> {
        self.0.lock().unwrap_or_else(|p| p.into_inner()).take()
    }
}

struct Pane {
    /// Distinguishes a reopened pane from the one a finishing thread owned.
    generation: u64,
    /// Its record's [`OpenSession::token`].
    open: u64,
    writer: Sender<WriterMsg>,
    bridge: Bridge,
}

/// What a pane's last open started its agent on. Which conversation the
/// agent has open now is [`open_conversation`]'s to say: it may have moved
/// on since (`/clear`, `/resume` inside it).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CurrentSession {
    /// It resumed this one.
    Id(String),
    /// It continued its latest one.
    Latest,
    /// It started a new one: *New conversation*, or nothing saved to
    /// continue ([`Opened::AsIs`]; a shell and an agent that can't resume
    /// open that way too, but their panes list no conversations).
    New,
}

/// A pane's open session: what it started the agent on, and when.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenSession {
    /// This open's own number: two opens of one pane can overlap, and the
    /// one that ends must not take the other's record with it.
    pub token: u64,
    pub started: CurrentSession,
    /// Epoch ms (the host's clock), taken before the agent was started.
    pub opened_ms: i64,
}

/// A conversation that existed before a pane's session opened and was
/// written within this of the open does not count as written by the new
/// agent: the pane's previous agent may still be saving it as it ends (a
/// switch or New conversation replaces a running agent).
pub const HANDOVER_MS: i64 = 2_000;

/// When the agent whose session opened at `since` wrote the conversation
/// last written at `w` (`None`: not since). One whose creation time is not
/// known may be older, so it counts only after the handover. (A resumed one
/// needs no write to be current.)
fn written_since(w: &Written, since: i64) -> Option<i64> {
    let handover =
        w.modified_ms < since.saturating_add(HANDOVER_MS) && w.created_ms.is_none_or(|c| c < since);
    (w.modified_ms >= since && !handover).then_some(w.modified_ms)
}

/// The conversation the agent of a pane whose session is `open` has open
/// among `sessions` (newest first); `None`: one that is not saved yet.
///
/// 1. The one written last since the session opened (it follows a `/clear`
///    or `/resume` inside the agent);
/// 2. else the one it resumed, if it is listed;
/// 3. else, when it continued its latest one, the newest listed.
pub fn open_conversation(
    open: &OpenSession,
    sessions: &[AgentSession],
    written: &HashMap<String, Written>,
) -> Option<String> {
    let mut newest: Option<(i64, &AgentSession)> = None;
    for s in sessions {
        if let Some(at) = written
            .get(&s.id)
            .and_then(|w| written_since(w, open.opened_ms))
        {
            if newest.is_none_or(|(t, _)| at > t) {
                newest = Some((at, s));
            }
        }
    }
    if let Some((_, s)) = newest {
        return Some(s.id.clone());
    }
    match &open.started {
        CurrentSession::Id(id) => sessions.iter().find(|s| &s.id == id),
        CurrentSession::Latest => sessions.first(),
        CurrentSession::New => None,
    }
    .map(|s| s.id.clone())
}

/// The pending conversation requests, with the order they were made in.
#[derive(Default)]
struct Requests {
    /// Each pane's pending request and its number.
    pending: HashMap<u32, (u64, Conversation)>,
    /// The number of each pane's latest request (pending or taken).
    latest: HashMap<u32, u64>,
    next: u64,
    /// The one each pane's open took and has not recorded yet.
    taken: HashMap<u32, (u64, Conversation)>,
}

/// Every open terminal pane, by the WebView's pane id.
#[derive(Default)]
pub struct PtyPanes {
    panes: Mutex<HashMap<u32, Pane>>,
    next_generation: AtomicU64,
    /// Panes whose next open starts a conversation other than the latest
    /// ([`PtyPanes::request`]): a new one, or one chosen by id.
    requests: Mutex<Requests>,
    /// Each pane's open session; none once it is closed.
    open: Mutex<HashMap<u32, OpenSession>>,
    /// What each pane's last conversation listing parsed.
    pub lists: crate::sessions::ListCaches,
    /// The conversations that only the sandboxes themselves can read.
    pub copies: crate::home_talks::Copies,
}

impl PtyPanes {
    fn requests(&self) -> MutexGuard<'_, Requests> {
        self.requests.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Pane `pane_id`'s next open starts its agent on `conv`, once (it
    /// replaces an earlier request; [`Conversation::Continue`] clears it).
    pub fn request(&self, pane_id: u32, conv: Conversation) {
        let mut r = self.requests();
        r.next += 1;
        let n = r.next;
        r.latest.insert(pane_id, n);
        if conv == Conversation::Continue {
            r.pending.remove(&pane_id);
        } else {
            r.pending.insert(pane_id, (n, conv));
        }
    }

    /// Pane `pane_id`'s next open starts its agent on a new conversation
    /// (no continue flag), once.
    pub fn request_fresh(&self, pane_id: u32) {
        self.request(pane_id, Conversation::Fresh);
    }

    /// The conversation pane `pane_id`'s next open starts (the latest one
    /// unless something else was asked for).
    pub fn requested(&self, pane_id: u32) -> Conversation {
        self.requests()
            .pending
            .get(&pane_id)
            .map(|(_, c)| c.clone())
            .unwrap_or_default()
    }

    /// Take pane `pane_id`'s request for an open (with its number).
    fn take_request(&self, pane_id: u32) -> Option<(u64, Conversation)> {
        let mut r = self.requests();
        let taken = r.pending.remove(&pane_id);
        if let Some(t) = &taken {
            r.taken.insert(pane_id, t.clone());
        }
        taken
    }

    /// The open that took request `n` is done with it.
    fn request_done(&self, pane_id: u32, n: u64) {
        let mut r = self.requests();
        if r.taken.get(&pane_id).is_some_and(|(t, _)| *t == n) {
            r.taken.remove(&pane_id);
        }
    }

    /// The saved conversation pane `pane_id` is about to open (asked for,
    /// its sandbox still starts, or its open under way).
    pub fn about_to_open(&self, pane_id: u32) -> Option<String> {
        let r = self.requests();
        let asked = r.pending.get(&pane_id).or_else(|| r.taken.get(&pane_id));
        match asked {
            Some((_, Conversation::Resume(id))) => Some(id.clone()),
            _ => None,
        }
    }

    /// Put back a request an open took and could not use, unless a newer
    /// one was made meanwhile (which wins).
    fn restore_request(&self, pane_id: u32, n: u64, conv: Conversation) {
        let mut r = self.requests();
        if r.latest.get(&pane_id) == Some(&n) && !r.pending.contains_key(&pane_id) {
            r.pending.insert(pane_id, (n, conv));
        }
    }

    /// Drop pane `pane_id`'s request: a start failed, its terminal closed.
    pub fn clear_request(&self, pane_id: u32) {
        self.requests().pending.remove(&pane_id);
    }

    fn open_sessions(&self) -> MutexGuard<'_, HashMap<u32, OpenSession>> {
        self.open.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// Record what pane `pane_id`'s open starts its agent on ([`start_agent`]).
    fn set_open(&self, pane_id: u32, opened: &Opened, opened_ms: i64) -> OpenSession {
        let started = match opened {
            Opened::Resumed(id) => CurrentSession::Id(id.clone()),
            Opened::Continued => CurrentSession::Latest,
            Opened::AsIs => CurrentSession::New,
        };
        let open = OpenSession {
            token: self.generation(),
            started,
            opened_ms,
        };
        self.open_sessions().insert(pane_id, open.clone());
        open
    }

    /// Pane `pane_id`'s open session (`None`: closed, ended or not opened yet).
    pub fn open_session(&self, pane_id: u32) -> Option<OpenSession> {
        self.open_sessions().get(&pane_id).cloned()
    }

    /// The open `token` of pane `pane_id` failed or ended: drop its record,
    /// unless a later open's is there.
    fn forget_open(&self, pane_id: u32, token: u64) {
        let mut open = self.open_sessions();
        if open.get(&pane_id).is_some_and(|o| o.token == token) {
            open.remove(&pane_id);
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<u32, Pane>> {
        self.panes.lock().unwrap_or_else(|p| p.into_inner())
    }

    fn generation(&self) -> u64 {
        self.next_generation.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn send(&self, pane_id: u32, msg: WriterMsg) -> Result<(), ApiError> {
        let panes = self.lock();
        let pane = panes.get(&pane_id).ok_or_else(|| not_open(pane_id))?;
        pane.writer
            .send(msg)
            .map_err(|_| ApiError::new(ApiErrorCode::Conflict, "the terminal session has ended"))
    }

    /// Drop a pane: its writer thread shuts the socket down.
    /// Whether pane `pane_id` has an open session (its stream has not ended).
    pub(crate) fn has_session(&self, pane_id: u32) -> bool {
        self.lock().contains_key(&pane_id)
    }

    pub(crate) fn close(&self, pane_id: u32) -> bool {
        // Both under the panes' lock, as `adopt_session` puts them there.
        let mut panes = self.lock();
        self.open_sessions().remove(&pane_id);
        match panes.remove(&pane_id) {
            Some(pane) => {
                pane.bridge.stop();
                true
            }
            None => false,
        }
    }

    /// Drop `pane_id` only if it is still the session `generation` opened;
    /// `false` when it was already closed or replaced.
    fn close_generation(&self, pane_id: u32, generation: u64) -> bool {
        let mut panes = self.lock();
        if panes.get(&pane_id).map(|p| p.generation) != Some(generation) {
            return false;
        }
        if let Some(pane) = panes.remove(&pane_id) {
            self.forget_open(pane_id, pane.open);
        }
        true
    }
}

/// The bit that makes a session key the shell of a pane beside its agent (the
/// panel's *Shell* view): keystrokes, sizes and the exit go by that key. The
/// shell says nothing about its pane: its status stays its agent's.
pub const SHELL_BIT: u32 = 1 << 31;

/// The pane whose shell `key` is; `None` for a pane's own session.
pub fn shell_of(key: u32) -> Option<u32> {
    (key & SHELL_BIT != 0).then_some(key & !SHELL_BIT)
}

fn not_open(pane_id: u32) -> ApiError {
    ApiError::new(
        ApiErrorCode::NotFound,
        format!("terminal pane {pane_id} is not open"),
    )
}

/// Own the pane's writer: forward keystrokes and resizes in order. On a
/// failed write, record why (it reaches the WebView in [`PtyExit::error`]) and
/// hang up so the reader sees the end of the stream.
fn writer_loop(mut writer: impl PtyWrite, rx: mpsc::Receiver<WriterMsg>, failure: WriterFailure) {
    for msg in rx.iter() {
        let res = match msg {
            WriterMsg::Input(bytes) => writer
                .input(&bytes)
                .map_err(|e| format!("terminal input failed: {e}")),
            WriterMsg::Resize(cols, rows) => writer
                .resize(cols, rows)
                .map_err(|e| format!("terminal resize failed: {e}")),
        };
        if let Err(e) = res {
            failure.set(e);
            break;
        }
    }
    // Pane closed (or a write failed): hang up so the guest process is
    // killed and the reader sees EOF.
    if let Err(e) = writer.shutdown() {
        eprintln!("nanosb-desktop: terminal shutdown failed: {e}");
    }
}

/// Open a terminal in `sandbox` running its pane command; output streams to
/// `on_data` as raw bytes. Reopening an open `pane_id` replaces its session.
#[tauri::command]
pub async fn pty_open(
    app: AppHandle,
    pane_id: u32,
    sandbox: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<PtyHandle, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        open_blocking(app, pane_id, sandbox, cols, rows, on_data)
    })
    .await
    .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

fn open_blocking(
    app: AppHandle,
    pane_id: u32,
    sandbox: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<PtyHandle, ApiError> {
    // A failed create keeps its failed step and its cause: its sandbox
    // does not exist, so there is no terminal to open (and the open must
    // not replace the cause with a connect failure).
    let pane = shell_of(pane_id).unwrap_or(pane_id);
    refuse_failed_create(&app.state::<workspace::Workspace>(), pane, &sandbox)?;
    // A paused one opens it once it is resumed (the pane asks again then):
    // its guest would not answer, and its current session stays.
    // The helper as last checked: an open never waits for one.
    let helper = app
        .state::<crate::runtime_mgr::RuntimeMonitor>()
        .status()
        .and_then(|s| SandboxClient::connect(&s.helper_socket).ok());
    if let Some(client) = helper {
        super::sandboxes::refuse_paused(&client, &sandbox, "open its terminal")?;
    }
    if shell_of(pane_id).is_some() {
        return open_shell(app, pane_id, sandbox, cols, rows, on_data);
    }
    // Drop any existing session first, then go back to Loading: the old
    // session's reader thread (still running after a reconnect or reattach)
    // must find its generation gone, or its late exit would mark the new
    // session Exited. Loading is written before the open, so the open's
    // outcome below can only replace it — never a fast exit the new reader
    // thread already reported.
    if reset_for_open(
        &app.state::<PtyPanes>(),
        &app.state::<workspace::Workspace>(),
        pane_id,
    ) {
        workspace::emit(&app);
    }
    let res = open_session(app.clone(), pane_id, sandbox.clone(), cols, rows, on_data);
    let status = match &res {
        Ok(_) => PaneStatus::Connected,
        // A sandbox that is not running shows what happened (Start, not a
        // terminal error line); any other failure stays an error.
        Err(e) => crate::stopped::status_if_stopped(
            &nanosb_host::supervisor::sandboxes_root(),
            &sandbox,
            false,
        )
        .unwrap_or_else(|| PaneStatus::Error {
            msg: e.message.clone(),
        }),
    };
    workspace::report_open_status(&app, pane_id, status);
    res
}

/// `Conflict` when pane `pane_id`'s create failed ([`workspace::Workspace::create_failed`]).
pub(crate) fn refuse_failed_create(
    ws: &workspace::Workspace,
    pane_id: u32,
    sandbox: &str,
) -> Result<(), ApiError> {
    if ws.create_failed(pane_id) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            format!("{sandbox} was not created, so it has no terminal"),
        ));
    }
    Ok(())
}

/// Close `pane_id`'s current session (if any) **before** marking the pane
/// `Loading`. `false` when the pane is gone.
pub(crate) fn reset_for_open(panes: &PtyPanes, ws: &workspace::Workspace, pane_id: u32) -> bool {
    panes.close(pane_id);
    ws.set_status(
        pane_id,
        PaneStatus::Loading {
            step: "Attaching terminal".into(),
        },
    )
}

/// The workspace status for a finished session.
pub fn exit_status(exit: &PtyExit) -> PaneStatus {
    match (&exit.error, exit.code) {
        (Some(msg), _) => PaneStatus::Error { msg: msg.clone() },
        (None, code) => PaneStatus::Exited { code },
    }
}

/// What a session's reader does when its stream ends.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SessionEnd {
    /// The pane's status is not the session's to change: a stop the app
    /// asked for is under way (`Stopping`) or already settled it (`Stopped`,
    /// or still stopping after its grace), or a restart is under way
    /// ([`crate::restart`]). `stopped`: the session
    /// ended because its sandbox stopped.
    Leave { stopped: bool },
    /// The process exited with a status: report it now.
    Report(PaneStatus),
    /// The stream ended without an exit status: wait this long for the
    /// sandbox to stop ([`ended_status`]) before calling it a lost terminal.
    AwaitStop(std::time::Duration),
}

/// How a session that ended in `exit` is handled, its pane showing
/// `current` (`None`: the pane is gone).
pub fn session_end(current: Option<&PaneStatus>, exit: &PtyExit) -> SessionEnd {
    match current {
        Some(PaneStatus::Stopping | PaneStatus::Stopped { .. }) => {
            return SessionEnd::Leave { stopped: true }
        }
        Some(s) if crate::restart::is_restarting(s) => return SessionEnd::Leave { stopped: true },
        Some(s) if crate::stopped::is_still_stopping(s) => {
            return SessionEnd::Leave { stopped: false }
        }
        _ => {}
    }
    match exit.code {
        Some(_) => SessionEnd::Report(exit_status(exit)),
        None => SessionEnd::AwaitStop(crate::stopped::STOP_GRACE),
    }
}

/// The status of a session that ended without an exit status: `stopped`
/// once its sandbox has stopped, else the lost terminal ([`exit_status`]).
pub fn ended_status(exit: &PtyExit, stopped: Option<PaneStatus>) -> PaneStatus {
    stopped.unwrap_or_else(|| exit_status(exit))
}

/// The command a pane opens with for `conv`, and what it starts the agent
/// on: [`crate::resume::launch_command`]; a shell runs as it is (and
/// cannot open a chosen conversation).
pub fn open_command(
    cmd: PaneCommand,
    agent: Option<&str>,
    conv: &Conversation,
    folder: bool,
    sandbox_dir: &Path,
) -> Result<(PaneCommand, Opened), Refusal> {
    let agent = if is_shell(&cmd) { None } else { agent };
    crate::resume::launch_command(cmd, agent, conv, folder, sandbox_dir)
}

/// [`open_command`], with the conversations read where they are ([`Copies::read`]). When
/// the sandbox does not give them, a chosen conversation can be tried again, and the
/// latest one is not known: the agent starts a new one, and the saved ones stay.
fn open_saved(
    copies: &Copies,
    cmd: PaneCommand,
    agent: Option<&str>,
    conv: &Conversation,
    folder: bool,
    sandbox_dir: &Path,
) -> Result<(PaneCommand, Opened), Refusal> {
    let reads = agent.filter(|_| !is_shell(&cmd)).unwrap_or("");
    let extent = match conv {
        // Nothing is read.
        Conversation::Fresh => return open_command(cmd, agent, conv, folder, sandbox_dir),
        Conversation::Continue => Extent::Newest,
        Conversation::Resume(_) => Extent::All,
    };
    let open = |dir: &Path| open_command(cmd.clone(), agent, conv, folder, dir);
    match copies.read(reads, sandbox_dir, extent, |at| open(at.dir)) {
        Ok(opened) => opened,
        Err(why) if *conv == Conversation::Continue => {
            eprintln!(
                "nanosb-desktop: {}: its agent starts a new conversation, the saved ones \
                 could not be read: {why}",
                sandbox_dir.display()
            );
            Ok((cmd, Opened::AsIs))
        }
        Err(why) => Err(Refusal::Retry(why)),
    }
}

/// Run an open of pane `pane_id` with the conversation asked for
/// ([`PtyPanes::request`]), taken for this open. The open that reaches the
/// agent uses it up. One that fails with `keep` (the sandbox, a store that
/// could not be read) puts it back, unless a newer request was made
/// meanwhile, so an automatic reconnect (a lost terminal, a runtime
/// restart) still opens what was asked for; a chosen conversation that can
/// never be opened is dropped. A failed start and `pty_close` drop it too.
pub fn with_request<T, E>(
    panes: &PtyPanes,
    pane_id: u32,
    open: impl FnOnce(&Conversation) -> Result<T, (E, bool)>,
) -> Result<T, E> {
    let taken = panes.take_request(pane_id);
    let conv = taken.as_ref().map(|(_, c)| c.clone()).unwrap_or_default();
    let n = taken.as_ref().map(|(n, _)| *n);
    let res = match open(&conv) {
        Ok(v) => Ok(v),
        Err((e, keep)) => {
            if let (true, Some((n, conv))) = (keep, taken) {
                panes.restore_request(pane_id, n, conv);
            }
            Err(e)
        }
    };
    if let Some(n) = n {
        panes.request_done(pane_id, n);
    }
    res
}

/// Start the agent of pane `pane_id` (`start`) on `opened`. It is recorded
/// right before, with the time then, so a conversation the agent saves at
/// once counts as written by it; the record goes if it does not start.
fn start_agent<T, E>(
    panes: &PtyPanes,
    pane_id: u32,
    opened: &Opened,
    start: impl FnOnce() -> Result<T, E>,
) -> Result<(OpenSession, T), E> {
    let open = panes.set_open(pane_id, opened, now_ms());
    match start() {
        Ok(v) => Ok((open, v)),
        Err(e) => {
            panes.forget_open(pane_id, open.token);
            Err(e)
        }
    }
}

/// Make the started session `open` the pane's: its writer thread, its place
/// among the panes (with its record, whatever an overlapping open left
/// there), its reader thread (`spawn_reader`); then `report` the pane.
fn adopt_session<W: PtyWrite + Send + 'static>(
    panes: &PtyPanes,
    pane_id: u32,
    open: OpenSession,
    (writer, failure): (W, WriterFailure),
    spawn_reader: impl FnOnce(u64, Bridge) -> std::io::Result<()>,
    report: impl FnOnce(u32),
) -> Result<(), ApiError> {
    let generation = panes.generation();
    let token = open.token;
    let bridge = Bridge::new();
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name(format!("pty-write-{pane_id}"))
        .spawn(move || writer_loop(writer, rx, failure))
        .map_err(|e| {
            panes.forget_open(pane_id, token);
            ApiError::internal(format!("spawn terminal writer: {e}"))
        })?;
    {
        let mut map = panes.lock();
        panes.open_sessions().insert(pane_id, open);
        let pane = Pane {
            generation,
            open: token,
            writer: tx,
            bridge: bridge.clone(),
        };
        if let Some(old) = map.insert(pane_id, pane) {
            old.bridge.stop();
        }
    }
    if let Err(e) = spawn_reader(generation, bridge) {
        panes.close_generation(pane_id, generation);
        return Err(ApiError::internal(format!("spawn terminal reader: {e}")));
    }
    report(pane_id);
    Ok(())
}

/// Open a login shell in `sandbox` under the key `key` ([`SHELL_BIT`]), beside
/// the pane's agent. Reopening replaces it.
fn open_shell(
    app: AppHandle,
    key: u32,
    sandbox: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<PtyHandle, ApiError> {
    let on_sandbox = |e| ApiError::from_sandbox(&sandbox, "its shell opens only while it runs", e);
    let panes = app.state::<PtyPanes>();
    panes.close(key);
    let cwd = crate::resume::workdir(&nanosb_client::sandbox_dir(&sandbox));
    let client = SandboxClient::for_sandbox(&sandbox).map_err(on_sandbox)?;
    let (open, (mut reader, writer)) = start_agent(&panes, key, &Opened::AsIs, || {
        client
            .sandbox(sandbox.clone())
            .exec_pty(pane_request(shell_command(), cols, rows, cwd))?
            .split()
    })
    .map_err(on_sandbox)?;
    let failure = WriterFailure::default();
    let writer_failure = failure.clone();
    let app_for_thread = app.clone();
    let spawn_reader = move |generation: u64, bridge: Bridge| {
        std::thread::Builder::new()
            .name(format!("shell-read-{}", key & !SHELL_BIT))
            .spawn(move || {
                let end = bridge
                    .run(|| next_item(&mut reader), ChannelSink(on_data))
                    .map_err(|e| e.to_string());
                let panes = app_for_thread.state::<PtyPanes>();
                // One the WebView closed or reopened does not want this exit.
                if !panes.close_generation(key, generation) {
                    return;
                }
                let exit = exit_event(key, end, failure.take(), bridge.stats().sent);
                if let Err(e) = app_for_thread.emit(PTY_EXIT_EVENT, &exit) {
                    eprintln!("nanosb-desktop: failed to emit {PTY_EXIT_EVENT}: {e}");
                }
            })
            .map(|_| ())
    };
    adopt_session(
        &panes,
        key,
        open,
        (writer, writer_failure),
        spawn_reader,
        |_| (),
    )?;
    Ok(PtyHandle {
        pane_id: key,
        agent: None,
        resumed: false,
        resume_uncertain: false,
        resumed_by_id: false,
    })
}

fn open_session(
    app: AppHandle,
    pane_id: u32,
    sandbox: String,
    cols: u16,
    rows: u16,
    on_data: Channel<InvokeResponseBody>,
) -> Result<PtyHandle, ApiError> {
    let sandbox_dir = nanosb_client::sandbox_dir(&sandbox);
    let (pane_agent, folder) = app
        .state::<workspace::Workspace>()
        .snapshot()
        .panes
        .into_iter()
        .find(|p| p.id == pane_id)
        .map(|p| (p.agent, p.folder))
        .unwrap_or((None, false));
    let cmd = pane_command(&sandbox_dir, pane_agent.as_deref())?;
    let agent = session_agent(&cmd, pane_agent.as_deref());
    let panes = app.state::<PtyPanes>();
    // Straight to the sandbox's control socket: a failure there means the
    // sandbox is not running, not that the runtime is unreachable.
    let on_sandbox =
        |e| ApiError::from_sandbox(&sandbox, "its terminal opens only while it runs", e);
    let kept = |e| (on_sandbox(e), true);
    let (opened, open, mut reader, writer) = with_request(&panes, pane_id, |conv| {
        let agent = pane_agent.as_deref();
        let (cmd, opened) = open_saved(&panes.copies, cmd, agent, conv, folder, &sandbox_dir)
            .map_err(refusal_error)?;
        let client = SandboxClient::for_sandbox(&sandbox).map_err(kept)?;
        let (open, (reader, writer)) = start_agent(&panes, pane_id, &opened, || {
            let session = client.sandbox(sandbox.clone()).exec_pty(pane_request(
                cmd,
                cols,
                rows,
                crate::resume::workdir(&sandbox_dir),
            ))?;
            session.split()
        })
        .map_err(kept)?;
        Ok::<_, (ApiError, bool)>((opened, open, reader, writer))
    })?;
    let resumed = opened != Opened::AsIs;
    let resumed_by_id = matches!(opened, Opened::Resumed(_));

    let failure = WriterFailure::default();
    let writer_failure = failure.clone();
    let app_for_thread = app.clone();
    let spawn_reader = move |generation: u64, bridge: Bridge| {
        std::thread::Builder::new()
            .name(format!("pty-read-{pane_id}"))
            .spawn(move || {
                let end = bridge
                    .run(
                        || {
                            let item = next_item(&mut reader);
                            if matches!(item, PtyItem::Data(_)) {
                                crate::timing::output(pane_id);
                            }
                            item
                        },
                        ChannelSink(on_data),
                    )
                    .map_err(|e| e.to_string());
                // A pane the WebView closed or reopened does not want this exit.
                if !app_for_thread
                    .state::<PtyPanes>()
                    .close_generation(pane_id, generation)
                {
                    return;
                }
                let mut exit = exit_event(pane_id, end, failure.take(), bridge.stats().sent);
                let ws = app_for_thread.state::<workspace::Workspace>();
                let emit_exit = |exit: &PtyExit| {
                    if let Err(e) = app_for_thread.emit(PTY_EXIT_EVENT, exit) {
                        eprintln!("nanosb-desktop: failed to emit {PTY_EXIT_EVENT}: {e}");
                    }
                };
                let status = match session_end(ws.status_of(pane_id).as_ref(), &exit) {
                    SessionEnd::Leave { stopped } => {
                        exit.stopped = stopped;
                        emit_exit(&exit);
                        None
                    }
                    SessionEnd::Report(status) => {
                        emit_exit(&exit);
                        Some(status)
                    }
                    // A stream that ended without an exit status may mean the
                    // sandbox is stopping (from the TUI or CLI, or it crashed):
                    // once it has, the pane shows that (Start), never the lost
                    // stream as a failure first. The terminal is told at once
                    // (it takes no more keystrokes); the status follows.
                    SessionEnd::AwaitStop(grace) => {
                        emit_exit(&exit);
                        let stopped = crate::stopped::wait_stopped(
                            &nanosb_host::supervisor::sandboxes_root(),
                            &sandbox,
                            grace,
                            false,
                        );
                        // Reopened meanwhile (`/reconnect`): the new session
                        // owns the pane; this end is stale.
                        if app_for_thread
                            .state::<PtyPanes>()
                            .lock()
                            .contains_key(&pane_id)
                        {
                            return;
                        }
                        Some(ended_status(&exit, stopped))
                    }
                };
                // Not over a stop the app asked for meanwhile (it sets what comes next).
                if let Some(status) = status {
                    if ws.end_session(pane_id, status) {
                        workspace::emit(&app_for_thread);
                    }
                }
            })
            .map(|_| ())
    };
    adopt_session(
        &panes,
        pane_id,
        open,
        (writer, writer_failure),
        spawn_reader,
        // The pane's conversation is another one now: its list is read again.
        |id| crate::sessions_watch::report(&app, id),
    )?;
    Ok(PtyHandle {
        pane_id,
        agent,
        resumed,
        resume_uncertain: resumed
            && !resumed_by_id
            && pane_agent
                .as_deref()
                .is_some_and(|a| !crate::resume::resume_is_certain(a)),
        resumed_by_id,
    })
}

/// The pane's next open starts its agent on a new conversation (the pane
/// menu's *New conversation*); the WebView then reopens the terminal.
#[tauri::command]
pub fn pane_new_conversation(panes: State<'_, PtyPanes>, id: u32) {
    panes.request_fresh(id);
}

/// A chosen conversation's [`Refusal`] as the open's error, and whether its
/// request is kept: [`Refusal::Gone`] (`NotFound`) never will be opened and
/// is dropped; [`Refusal::Retry`] (`Conflict`) is kept for the next open.
pub fn refusal_error(r: Refusal) -> (ApiError, bool) {
    match r {
        Refusal::Gone(m) => (ApiError::new(ApiErrorCode::NotFound, m), false),
        Refusal::Retry(m) => (ApiError::new(ApiErrorCode::Conflict, m), true),
    }
}

/// The pane's next open resumes the saved conversation `session_id` (the
/// pane's *Conversations*); the WebView then reopens the terminal. The id
/// is checked against the agent's store when the terminal opens.
#[tauri::command]
pub fn pane_resume_session(
    panes: State<'_, PtyPanes>,
    id: u32,
    session_id: String,
) -> Result<(), ApiError> {
    request_resume(&panes, id, session_id)
}

/// [`pane_resume_session`]: refuse an id resume by id never accepts.
pub fn request_resume(panes: &PtyPanes, id: u32, session_id: String) -> Result<(), ApiError> {
    if !crate::sessions::valid_session_id(&session_id) {
        return Err(ApiError::new(
            ApiErrorCode::NotFound,
            crate::resume::INVALID_ID,
        ));
    }
    panes.request(id, Conversation::Resume(session_id));
    Ok(())
}

/// The saved conversations of pane `id`'s agent, newest first
/// ([`crate::sessions::read_sessions_touched`]), and the one it has open
/// ([`open_conversation`]).
/// `supported: false` (nothing listed) for a pane that can't open a saved
/// conversation: a shell, a headless pane, an agent with no resume by id.
/// [`crate::sessions_watch`] says when to read it again.
#[tauri::command]
pub async fn pane_sessions(app: AppHandle, id: u32) -> Result<SessionList, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let pane = app
            .state::<workspace::Workspace>()
            .snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, format!("pane {id} not found")))?;
        let dir = nanosb_client::sandbox_dir(&pane.sandbox);
        let interactive = pane.mode == crate::store::PaneMode::Interactive;
        let panes = app.state::<PtyPanes>();
        let running = pane_running(&pane.status).then(|| Running {
            open: panes.open_session(id),
            opening: panes.about_to_open(id),
        });
        let cache = panes.lists.of(id);
        let agent = pane.agent.as_deref().filter(|_| interactive);
        let read = |at: &mut Place<'_>| {
            let running = running.as_ref();
            // (Always after the lock of the copy, as in a delete.)
            let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
            session_list(agent, pane.folder, &dir, at, running, Some(&mut cache))
        };
        let list = panes
            .copies
            .read(agent.unwrap_or(""), &dir, Extent::All, read);
        let starts = matches!(pane.status, PaneStatus::Loading { .. });
        Ok(list.unwrap_or_else(|why| not_read(agent, pane.folder, &dir, why, starts)))
    })
    .await
    .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

/// The host clock, epoch ms.
fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// A pane whose agent runs or is starting (`Connected` or loading), with
/// its open session (`None`: not opened yet, or just ended). Only the app's
/// own panes are seen: a TUI or CLI attached to the same sandbox is not.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Running {
    pub open: Option<OpenSession>,
    /// The saved conversation it is about to open ([`PtyPanes::about_to_open`]).
    pub opening: Option<String>,
}

impl Running {
    /// The saved conversation its agent was started on.
    fn started_on(&self) -> Option<&str> {
        match &self.open.as_ref()?.started {
            CurrentSession::Id(id) => Some(id),
            _ => None,
        }
    }
}

/// Read the store again this long after a read of a database store failed:
/// the copy may have caught the agent's SQLite mid-write.
const DB_RETRY: std::time::Duration = std::time::Duration::from_millis(150);

/// The [`SessionList`] of a pane whose sandbox did not give its conversations, and `why`.
/// One that `starts` gives them soon: nothing is listed yet.
fn not_read(
    agent: Option<&str>,
    folder: bool,
    sandbox_dir: &Path,
    why: String,
    starts: bool,
) -> SessionList {
    match listing_agent(agent, folder, sandbox_dir) {
        None => SessionList::default(),
        Some(_) if starts => SessionList {
            supported: true,
            ..SessionList::default()
        },
        Some(_) => SessionList {
            supported: true,
            readable: false,
            why: Some(why),
            ..SessionList::default()
        },
    }
}

/// `agent`, if a pane of it in the sandbox at `sandbox_dir` lists conversations.
fn listing_agent<'a>(agent: Option<&'a str>, folder: bool, sandbox_dir: &Path) -> Option<&'a str> {
    let cmd = pane_command(sandbox_dir, agent).ok()?;
    agent.filter(|a| !is_shell(&cmd) && crate::resume::can_resume_by_id(a, &cmd, folder))
}

/// The [`SessionList`] of a pane of `agent` in the sandbox at
/// `sandbox_dir`, whose conversations are read at `at`. `running` (`None`: a stopped pane, whose agent has no
/// conversation open): `current` is the conversation its agent has open
/// ([`open_conversation`]), or `unsaved` says it is not saved yet; `in_use`
/// names the conversations whose files changed since its session opened (the
/// newest one when no session is open): the agent may be writing to them (a
/// `/clear` or `/resume` inside it moves it to another file), the one it was
/// started on, and the one the pane is about to open. `cache`: what the pane's last listing parsed
/// (`None`: everything is read from disk).
pub fn session_list(
    agent: Option<&str>,
    folder: bool,
    sandbox_dir: &Path,
    at: &Place<'_>,
    running: Option<&Running>,
    mut cache: Option<&mut ListCache>,
) -> SessionList {
    let Some(agent) = listing_agent(agent, folder, sandbox_dir) else {
        return SessionList::default();
    };
    let clone = crate::resume::clone_dir(sandbox_dir);
    let mut read = || {
        crate::sessions::read_sessions_touched(
            agent,
            at.dir,
            clone.as_deref(),
            cache.as_deref_mut(),
        )
    };
    let read = read().or_else(|e| {
        if !crate::sessions::database_store(agent) {
            return Err(e);
        }
        std::thread::sleep(DB_RETRY);
        read()
    });
    let partial = at.more || cache.is_some_and(|c| c.more());
    let Ok((sessions, mut written)) = read else {
        return SessionList {
            supported: true,
            readable: false,
            partial,
            ..SessionList::default()
        };
    };
    if at.copied {
        // What the disk says is when the copy was made.
        let files = written.values_mut().filter(|w| w.file);
        files.for_each(|w| w.created_ms = None);
    }
    let open = running.and_then(|r| r.open.as_ref());
    let current = open.and_then(|o| open_conversation(o, &sessions, &written));
    let mut in_use: Vec<String> = match (running, open) {
        (None, _) => Vec::new(),
        (Some(_), Some(o)) => sessions
            .iter()
            .filter(|s| {
                written
                    .get(&s.id)
                    .is_some_and(|w| w.file && w.modified_ms >= o.opened_ms)
            })
            .map(|s| s.id.clone())
            .collect(),
        (Some(_), None) => written
            .iter()
            .filter(|(_, w)| w.file)
            .max_by_key(|(id, w)| (w.modified_ms, std::cmp::Reverse((*id).clone())))
            .map(|(id, _)| vec![id.clone()])
            .unwrap_or_default(),
    };
    let started = running.and_then(Running::started_on);
    for id in running
        .and_then(|r| r.opening.as_deref())
        .into_iter()
        .chain(started)
        .map(str::to_string)
    {
        if !in_use.contains(&id) && sessions.iter().any(|s| s.id == id) {
            in_use.push(id);
        }
    }
    SessionList {
        sessions,
        // One it resumed may only be left out of a partial list.
        unsaved: open.is_some() && current.is_none() && !(partial && started.is_some()),
        partial,
        current,
        supported: true,
        readable: true,
        why: None,
        can_delete: crate::sessions::can_delete(agent),
        in_use,
    }
}

/// Delete the saved conversation `session_id` of pane `id`'s agent from
/// its own store ([`crate::sessions::delete_session`]: only a file the
/// readers list, inside the sandbox's state folder, no link) and answer
/// the pane's list again. Refused for the conversation the pane's running
/// agent has open, and for an agent whose store is a database.
#[tauri::command]
pub async fn pane_session_delete(
    app: AppHandle,
    id: u32,
    session_id: String,
) -> Result<SessionList, ApiError> {
    tauri::async_runtime::spawn_blocking(move || {
        let pane = app
            .state::<workspace::Workspace>()
            .snapshot()
            .panes
            .into_iter()
            .find(|p| p.id == id)
            .ok_or_else(|| ApiError::new(ApiErrorCode::NotFound, format!("pane {id} not found")))?;
        let dir = nanosb_client::sandbox_dir(&pane.sandbox);
        let interactive = pane.mode == crate::store::PaneMode::Interactive;
        let panes = app.state::<PtyPanes>();
        let running = pane_running(&pane.status).then(|| Running {
            open: panes.open_session(id),
            opening: panes.about_to_open(id),
        });
        let agent = pane.agent.as_deref().filter(|_| interactive);
        let cache = panes.lists.of(id);
        let delete = |at: &mut Place<'_>| {
            let running = running.as_ref();
            session_delete(agent, pane.folder, &dir, at, running, &session_id, &cache)
        };
        panes
            .copies
            .read(agent.unwrap_or(""), &dir, Extent::All, delete)
            .unwrap_or_else(|why| Err(ApiError::new(ApiErrorCode::Conflict, why)))
    })
    .await
    .map_err(|e| ApiError::internal(format!("task failed: {e}")))?
}

/// Whether a pane in `status` runs its agent (its conversation is in use).
fn pane_running(status: &crate::store::PaneStatus) -> bool {
    matches!(
        status,
        crate::store::PaneStatus::Connected | crate::store::PaneStatus::Loading { .. }
    )
}

/// [`pane_session_delete`] for a pane of `agent` in the sandbox at
/// `sandbox_dir`; `running`: its agent runs (its open conversation, and
/// any conversation written since its session opened, are kept). What may go
/// is decided on a listing from disk; `cache` serves only the answer.
pub fn session_delete(
    agent: Option<&str>,
    folder: bool,
    sandbox_dir: &Path,
    at: &mut Place<'_>,
    running: Option<&Running>,
    session_id: &str,
    cache: &Mutex<ListCache>,
) -> Result<SessionList, ApiError> {
    use crate::sessions::DeleteRefused;
    let list = session_list(agent, folder, sandbox_dir, at, running, None);
    let agent = agent
        .filter(|_| list.supported && list.can_delete)
        .ok_or_else(|| {
            ApiError::new(
                ApiErrorCode::Unsupported,
                DeleteRefused::Unsupported.message(),
            )
        })?;
    // Whatever the list says: it may leave out the one the agent resumed.
    let started = running.and_then(Running::started_on);
    if [list.current.as_deref(), started].contains(&Some(session_id)) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "That conversation is open in this pane. Switch to another one first.",
        ));
    }
    if running.and_then(|r| r.opening.as_deref()) == Some(session_id) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "This pane is about to open that conversation.",
        ));
    }
    if list.in_use.iter().any(|id| id == session_id) {
        return Err(ApiError::new(
            ApiErrorCode::Conflict,
            "The agent in this pane is writing to that conversation. Stop the pane or switch it first.",
        ));
    }
    let clone = crate::resume::clone_dir(sandbox_dir);
    crate::sessions::delete_session(agent, at, clone.as_deref(), session_id).map_err(|r| {
        let code = match r {
            DeleteRefused::NotListed => ApiErrorCode::NotFound,
            DeleteRefused::Unsupported => ApiErrorCode::Unsupported,
            DeleteRefused::Failed(_) => ApiErrorCode::Internal,
            _ => ApiErrorCode::Conflict,
        };
        ApiError::new(code, r.message())
    })?;
    let mut cache = cache.lock().unwrap_or_else(|p| p.into_inner());
    Ok(session_list(
        Some(agent),
        folder,
        sandbox_dir,
        at,
        running,
        Some(&mut cache),
    ))
}

/// Keystrokes (UTF-8 from xterm.js) for a pane.
#[tauri::command]
pub fn pty_input(panes: State<'_, PtyPanes>, pane_id: u32, data: Vec<u8>) -> Result<(), ApiError> {
    crate::timing::input(pane_id);
    panes.send(pane_id, WriterMsg::Input(data))
}

/// Resize a pane's PTY.
#[tauri::command]
pub fn pty_resize(
    panes: State<'_, PtyPanes>,
    pane_id: u32,
    cols: u16,
    rows: u16,
) -> Result<(), ApiError> {
    panes.send(pane_id, WriterMsg::Resize(cols.max(1), rows.max(1)))
}

/// The WebView has rendered `total` bytes of a pane's output since it opened
/// (flow control for the bridge; see [`crate::pty_bridge`]). Cumulative, so a
/// lost ack is repaired by the next one.
#[tauri::command]
pub fn pty_ack(panes: State<'_, PtyPanes>, pane_id: u32, total: u64) {
    if let Some(pane) = panes.lock().get(&pane_id) {
        pane.bridge.ack_total(total);
    }
}

/// Close a pane's session (kills the process it runs). Closing an unknown or
/// already-ended pane is not an error.
#[tauri::command]
pub fn pty_close(panes: State<'_, PtyPanes>, pane_id: u32) {
    panes.close(pane_id);
    // A conversation asked for is not carried to a later pane session.
    panes.clear_request(pane_id);
    panes.lists.retain(|id| id != pane_id);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A pane's shell has a session of its own: neither replaces nor closes
    /// the other.
    #[test]
    fn a_shell_is_a_session_beside_its_panes_agent() {
        assert_eq!((shell_of(7), shell_of(7 | SHELL_BIT)), (None, Some(7)));
        let panes = PtyPanes::default();
        panes.set_open(7, &Opened::AsIs, 1);
        panes.set_open(7 | SHELL_BIT, &Opened::AsIs, 2);
        panes.close(7 | SHELL_BIT);
        assert_eq!(panes.open_session(7).map(|o| o.opened_ms), Some(1));
        assert!(panes.open_session(7 | SHELL_BIT).is_none());
    }

    /// [`session_list`] with nothing cached.
    fn listed(
        agent: Option<&str>,
        folder: bool,
        dir: &Path,
        running: Option<&Running>,
    ) -> SessionList {
        session_list(agent, folder, dir, &Place::own(dir), running, None)
    }

    fn deleted(
        agent: Option<&str>,
        folder: bool,
        dir: &Path,
        running: Option<&Running>,
        id: &str,
    ) -> Result<SessionList, ApiError> {
        session_delete(
            agent,
            folder,
            dir,
            &mut Place::own(dir),
            running,
            id,
            &Mutex::default(),
        )
    }

    /// The interactive pane command `AgentCommandBuilder` writes for `agent`.
    fn real_pane(agent: &str) -> PaneCommand {
        let t: sandbox::config::AgentType = agent.parse().unwrap();
        let c = sandbox::deploy::AgentCommandBuilder::build(
            &t,
            "",
            false,
            true,
            sandbox::config::Permissions::Default,
            None,
        );
        PaneCommand {
            program: c.binary,
            args: c.args,
        }
    }

    /// The sandbox does not give its conversations (it does not run): the latest one is
    /// not known, and a chosen one can be tried again.
    #[test]
    fn a_pane_opens_without_the_conversations_of_its_home() {
        let dir = tempfile::tempdir().unwrap();
        let mut home = sandbox::Mount::bind("/v/shop/disk.raw", "/home/developer");
        home.volume = Some("shop".into());
        home.on_top = vec![".claude/projects".into()];
        let config = serde_json::json!({ "mounts": [home] });
        std::fs::write(dir.path().join("config.json"), config.to_string()).unwrap();
        let claude = PaneCommand {
            program: "claude".into(),
            args: vec![],
        };
        let open = |conv: Conversation| {
            let (copies, cmd) = (Copies::default(), claude.clone());
            open_saved(&copies, cmd, Some("claude"), &conv, false, dir.path())
        };
        let as_is = Ok((claude.clone(), Opened::AsIs));
        assert_eq!(open(Conversation::Continue), as_is);
        assert_eq!(open(Conversation::Fresh), as_is);
        let why = nanosb_host::conversations::NOT_RUNNING.to_string();
        let chosen = open(Conversation::Resume("a-1".into()));
        assert_eq!(chosen, Err(Refusal::Retry(why.clone())));

        pane_file(dir.path(), &claude);
        let list = |agent, starts| not_read(agent, false, dir.path(), why.clone(), starts);
        let stopped = list(Some("claude"), false);
        assert!(stopped.supported && !stopped.readable);
        assert_eq!(stopped.why, Some(why.clone()));
        assert!(list(Some("claude"), true).readable);
        assert!(!list(None, false).supported);
    }

    fn pane_file(dir: &Path, cmd: &PaneCommand) {
        let text = serde_json::to_string(cmd).unwrap();
        std::fs::write(dir.join(PANE_COMMAND_FILE), text).unwrap();
    }

    /// A conversation asked for (New conversation, a chosen one, Start
    /// with either) is consumed by the open that reaches the agent and kept
    /// by one that fails (an automatic reconnect after a lost terminal or a
    /// runtime restart still opens it); a failed start and `pty_close` drop it.
    #[test]
    fn a_requested_conversation_is_consumed_by_the_open_that_works() {
        let panes = PtyPanes::default();
        let asked = |c: &Conversation| Ok::<_, ((), bool)>(c.clone());
        let fails = |keep: bool| move |c: &Conversation| Err::<(), _>((c.clone(), keep));
        assert_eq!(with_request(&panes, 7, asked), Ok(Conversation::Continue));
        panes.request_fresh(7);
        assert_eq!(panes.requested(8), Conversation::Continue, "per pane");
        // The open fails (the sandbox): kept for the next one.
        assert_eq!(
            with_request(&panes, 7, fails(true)),
            Err(Conversation::Fresh)
        );
        assert_eq!(panes.requested(7), Conversation::Fresh);
        // The next open runs fresh and works: consumed.
        assert_eq!(with_request(&panes, 7, asked), Ok(Conversation::Fresh));
        assert_eq!(
            with_request(&panes, 7, asked),
            Ok(Conversation::Continue),
            "once"
        );
        // A chosen conversation replaces a new one; closing drops it.
        panes.request_fresh(7);
        request_resume(&panes, 7, "abc".into()).unwrap();
        assert_eq!(panes.requested(7), Conversation::Resume("abc".into()));
        // One that can never be opened is dropped.
        assert!(with_request(&panes, 7, fails(false)).is_err());
        assert_eq!(panes.requested(7), Conversation::Continue);
        request_resume(&panes, 7, "abc".into()).unwrap();
        panes.clear_request(7);
        assert_eq!(panes.requested(7), Conversation::Continue);
        // An id resume by id never accepts is refused at once.
        assert!(request_resume(&panes, 7, "a b".into()).is_err());
        assert!(request_resume(&panes, 7, "-x".into()).is_err());
        assert_eq!(panes.requested(7), Conversation::Continue);
        // Continue clears a request left behind (Start's Continue last conversation).
        panes.request_fresh(7);
        panes.request(7, Conversation::Continue);
        assert_eq!(panes.requested(7), Conversation::Continue);
    }

    /// A request made while an open runs is never wiped by that open's
    /// outcome: its success does not consume it, its failure does not
    /// put the older one back over it.
    #[test]
    fn a_newer_request_made_during_an_open_wins() {
        let panes = PtyPanes::default();
        panes.request_fresh(3);
        let got = with_request(&panes, 3, |c: &Conversation| {
            request_resume(&panes, 3, "new".into()).unwrap();
            Ok::<_, ((), bool)>(c.clone())
        });
        assert_eq!(got, Ok(Conversation::Fresh));
        assert_eq!(panes.requested(3), Conversation::Resume("new".into()));
        let failed = with_request(&panes, 3, |_c: &Conversation| {
            panes.request_fresh(3);
            Err::<(), _>(((), true))
        });
        assert!(failed.is_err());
        assert_eq!(
            panes.requested(3),
            Conversation::Fresh,
            "the newer one stays"
        );
        // A newer request made and used up meanwhile: the old one is not restored.
        request_resume(&panes, 3, "x".into()).unwrap();
        let failed = with_request(&panes, 3, |_c: &Conversation| {
            panes.request_fresh(3);
            let _ = with_request(&panes, 3, |c: &Conversation| Ok::<_, ((), bool)>(c.clone()));
            Err::<(), _>(((), true))
        });
        assert!(failed.is_err());
        assert_eq!(panes.requested(3), Conversation::Continue);
    }

    /// What an open records: split by what the agent was started on, gone
    /// once the pane closes.
    #[test]
    fn an_open_session_is_recorded_until_the_pane_closes() {
        let panes = PtyPanes::default();
        assert_eq!(panes.open_session(1), None);
        for (opened, started) in [
            (
                Opened::Resumed("old".into()),
                CurrentSession::Id("old".into()),
            ),
            (Opened::Continued, CurrentSession::Latest),
            (Opened::AsIs, CurrentSession::New),
        ] {
            let open = panes.set_open(1, &opened, 5);
            assert_eq!((&open.started, open.opened_ms), (&started, 5));
            assert_eq!(panes.open_session(1), Some(open));
        }
        assert_eq!(panes.open_session(2), None, "per pane");
        panes.close(1);
        assert_eq!(panes.open_session(1), None);
    }

    /// A Claude sandbox: its pane command and conversations (written `secs`
    /// ago; a negative one is ahead).
    struct Claude {
        dir: tempfile::TempDir,
        now: i64,
    }

    impl Claude {
        fn new(chats: &[(&str, i64)]) -> Claude {
            let dir = tempfile::tempdir().unwrap();
            let c = Claude { dir, now: now_ms() };
            std::fs::write(c.path().join("config.json"), INTERACTIVE_CONFIG).unwrap();
            std::fs::write(
                c.path().join(PANE_COMMAND_FILE),
                r#"{"program":"claude","args":[]}"#,
            )
            .unwrap();
            std::fs::create_dir_all(c.projects()).unwrap();
            for (id, secs_ago) in chats {
                c.chat(id, *secs_ago);
            }
            c
        }
        fn path(&self) -> &Path {
            self.dir.path()
        }
        fn projects(&self) -> std::path::PathBuf {
            self.path().join("state/.claude/projects/-home-developer")
        }
        fn chat(&self, id: &str, secs_ago: i64) {
            let p = self.projects().join(format!("{id}.jsonl"));
            std::fs::write(&p, r#"{"type":"user","message":{"content":"hi"}}"#).unwrap();
            let t = std::time::UNIX_EPOCH
                + std::time::Duration::from_millis((self.now - secs_ago * 1000) as u64);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        }
        /// `(current, unsaved)` of a running pane opened `secs` ago.
        fn open(&self, started: CurrentSession, secs_ago: i64) -> (Option<String>, bool) {
            let running = running(started, self.now - secs_ago * 1000);
            let list = listed(Some("claude"), false, self.path(), Some(&running));
            assert!(list.readable);
            (list.current, list.unsaved)
        }
    }

    fn running(started: CurrentSession, opened_ms: i64) -> Running {
        Running {
            open: Some(OpenSession {
                token: 0,
                started,
                opened_ms,
            }),
            opening: None,
        }
    }

    fn id(id: &str) -> CurrentSession {
        CurrentSession::Id(id.into())
    }

    /// Rule 4: a new conversation beside older saved ones is not the newest
    /// old one; it is unsaved until the agent writes it.
    #[test]
    fn a_new_conversation_is_unsaved_until_the_agent_writes_it() {
        let c = Claude::new(&[]);
        assert_eq!(c.open(CurrentSession::New, 60), (None, true));
        let c = Claude::new(&[("old", 3600), ("older", 7200)]);
        assert_eq!(c.open(CurrentSession::New, 60), (None, true));
        c.chat("fresh", 5);
        assert_eq!(
            c.open(CurrentSession::New, 60),
            (Some("fresh".into()), false)
        );
        // A stopped pane has neither.
        let list = listed(Some("claude"), false, c.path(), None);
        assert_eq!((list.current, list.unsaved), (None, false));
        // Nor one whose session is not open yet (its sandbox starts).
        let list = listed(Some("claude"), false, c.path(), Some(&Running::default()));
        assert_eq!((list.current, list.unsaved), (None, false));
    }

    /// Rules 2 and 3: nothing written yet since the open.
    #[test]
    fn a_resumed_or_continued_conversation_is_current_before_it_is_written() {
        let c = Claude::new(&[("new", 3600), ("old", 7200)]);
        assert_eq!(c.open(id("old"), 60), (Some("old".into()), false));
        assert_eq!(
            c.open(CurrentSession::Latest, 60),
            (Some("new".into()), false)
        );
        // A resumed id that is gone; continued with nothing listed.
        assert_eq!(c.open(id("gone"), 60), (None, true));
        assert_eq!(
            Claude::new(&[]).open(CurrentSession::Latest, 60),
            (None, true)
        );
    }

    /// Rule 1: the conversation written last since the open, whatever the
    /// pane opened: a `/clear` (a new file) and a `/resume` (an old one).
    #[test]
    fn current_follows_the_agent_to_the_conversation_it_writes() {
        let c = Claude::new(&[("a", 3600), ("b", 7200)]);
        c.chat("a", 30);
        assert_eq!(c.open(id("a"), 60), (Some("a".into()), false));
        c.chat("cleared", 10);
        for started in [id("a"), CurrentSession::Latest, CurrentSession::New] {
            assert_eq!(c.open(started, 60), (Some("cleared".into()), false));
        }
        c.chat("b", 5);
        assert_eq!(c.open(id("a"), 60), (Some("b".into()), false));
    }

    /// The open time is taken before the agent starts: a conversation it
    /// creates right then counts; an older one its predecessor still saves
    /// as it ends does not.
    #[test]
    fn a_file_written_right_at_start_counts_but_not_the_last_agents_goodbye() {
        let s = |id: &str| AgentSession {
            id: id.into(),
            title: "t".into(),
            updated_ms: 0,
            messages: None,
        };
        let list = [s("left"), s("fresh")];
        let open = OpenSession {
            token: 0,
            started: CurrentSession::New,
            opened_ms: 10_000,
        };
        let at = |modified_ms: i64, created_ms: Option<i64>| Written {
            modified_ms,
            created_ms,
            file: true,
        };
        let current = |w: &[(&str, Written)]| {
            let w = w.iter().map(|(i, w)| (i.to_string(), *w)).collect();
            open_conversation(&open, &list, &w)
        };
        assert_eq!(
            current(&[("fresh", at(10_000, Some(10_000)))]).as_deref(),
            Some("fresh")
        );
        assert_eq!(current(&[("left", at(10_300, Some(500)))]), None);
        assert_eq!(
            current(&[
                ("left", at(10_300, Some(500))),
                ("fresh", at(10_100, Some(10_050)))
            ])
            .as_deref(),
            Some("fresh")
        );
        // Written later (a /resume in the agent), or no creation time known:
        // only past the handover.
        assert_eq!(
            current(&[("left", at(13_000, Some(500)))]).as_deref(),
            Some("left")
        );
        assert_eq!(
            current(&[("left", at(12_300, None))]).as_deref(),
            Some("left")
        );
        assert_eq!(current(&[("left", at(10_300, None))]), None);
    }

    /// A database store: its rows' own update times, Goose's in whole seconds.
    #[test]
    fn current_in_a_database_store_is_the_row_updated_since_the_open() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("config.json"), INTERACTIVE_CONFIG).unwrap();
        std::fs::write(
            d.join(PANE_COMMAND_FILE),
            r#"{"program":"opencode","args":[]}"#,
        )
        .unwrap();
        let store = d.join("state/.local_share_opencode");
        std::fs::create_dir_all(&store).unwrap();
        let t = 1_797_159_000_500i64;
        let db = rusqlite::Connection::open(store.join("opencode.db")).unwrap();
        db.execute_batch(&format!(
            "CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER, time_archived INTEGER);
             CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);
             INSERT INTO session_v2 VALUES ('old', NULL, '/home/developer', 'Old', {}, NULL);
             INSERT INTO session_message VALUES ('1', 'old', 'user');",
            t - 60_000
        ))
        .unwrap();
        let list = |started: CurrentSession| {
            let l = listed(Some("opencode"), false, d, Some(&running(started, t)));
            (l.current, l.unsaved)
        };
        assert_eq!(list(CurrentSession::New), (None, true));
        assert_eq!(list(CurrentSession::Latest), (Some("old".into()), false));
        let save = |id: &str, at: i64| {
            db.execute(
                "UPDATE session_v2 SET time_updated = ?1 WHERE id = ?2",
                (at, id),
            )
            .unwrap();
        };
        // The agent that answered in `old` saves it as it ends: not the new
        // agent's. (No creation time in this table: by the window alone.)
        save("old", t + 900);
        assert_eq!(list(CurrentSession::New), (None, true));
        db.execute_batch(
            "INSERT INTO session_v2 VALUES ('other', NULL, '/home/developer', 'Other', 5, NULL);
             INSERT INTO session_message VALUES ('3', 'other', 'user');",
        )
        .unwrap();
        assert_eq!(list(id("other")), (Some("other".into()), false));
        // The resumed one, saved at once.
        assert_eq!(list(id("old")), (Some("old".into()), false));
        // A /resume inside the agent, later.
        save("old", t + HANDOVER_MS);
        assert_eq!(list(CurrentSession::New), (Some("old".into()), false));
        save("old", t - 60_000);
        // With a creation time, one made since the open counts at once.
        db.execute_batch("ALTER TABLE session_v2 ADD COLUMN time_created INTEGER")
            .unwrap();
        db.execute_batch(&format!(
            "UPDATE session_v2 SET time_created = 5;
             INSERT INTO session_v2 VALUES ('new', NULL, '/home/developer', 'New', {0}, NULL, {0});
             INSERT INTO session_message VALUES ('2', 'new', 'user');",
            t + 900
        ))
        .unwrap();
        save("old", t + 950);
        assert_eq!(list(CurrentSession::New), (Some("new".into()), false));
        assert_eq!(list(id("old")), (Some("new".into()), false));
    }

    /// Goose and Crush keep whole seconds: a conversation saved in the
    /// click's own second, before or just after it, is not the new agent's.
    #[test]
    fn rows_saved_in_the_second_of_the_click_are_not_the_new_agents() {
        let since = 1_797_159_000_500i64;
        let second = since - 500;
        let row = |modified_ms, created_ms| Written {
            modified_ms,
            created_ms,
            file: false,
        };
        for at in [second, second + 1000, second + 2000] {
            for created in [None, Some(second - 60_000), Some(second)] {
                assert_eq!(
                    written_since(&row(at, created), since),
                    None,
                    "{at} {created:?}"
                );
            }
        }
        assert!(written_since(&row(second + 2000, Some(second + 1000)), since).is_some());
        assert!(written_since(&row(second + 3000, None), since).is_some());
    }

    /// Two opens of one pane overlap: the first fails late and must not take
    /// the second's record (its conversation could be deleted under it).
    #[test]
    fn a_late_failure_keeps_the_record_of_a_newer_open() {
        let panes = PtyPanes::default();
        let first = start_agent(&panes, 1, &Opened::Continued, || {
            // While the first still waits for its agent, the second opens.
            panes.close(1);
            start_agent(&panes, 1, &Opened::Resumed("b".into()), || Ok::<_, ()>(())).unwrap();
            Err::<(), _>("gone")
        });
        assert!(first.is_err());
        assert_eq!(panes.open_session(1).unwrap().started, id("b"));
        // Alone, a failed open leaves none.
        assert!(start_agent(&panes, 2, &Opened::AsIs, || Err::<(), _>(())).is_err());
        assert_eq!(panes.open_session(2), None);
    }

    struct NoWriter;
    impl PtyWrite for NoWriter {
        fn input(&mut self, _: &[u8]) -> Result<(), String> {
            Ok(())
        }
        fn resize(&mut self, _: u16, _: u16) -> Result<(), String> {
            Ok(())
        }
        fn shutdown(&mut self) -> Result<(), String> {
            Ok(())
        }
    }

    /// The open's wiring: recorded, with the time, before the agent starts;
    /// reported once the session is the pane's; gone when it ends.
    #[test]
    fn an_open_is_recorded_before_the_agent_starts_and_reported_after() {
        let panes = PtyPanes::default();
        let before = now_ms();
        let (open, ()) = start_agent(&panes, 1, &Opened::AsIs, || {
            let open = panes.open_session(1).expect("recorded before the start");
            assert_eq!(open.started, CurrentSession::New);
            assert!(open.opened_ms >= before);
            std::thread::sleep(std::time::Duration::from_millis(20));
            Ok::<_, ()>(())
        })
        .unwrap();
        assert!(open.opened_ms <= now_ms() - 20);
        let writer = || (NoWriter, WriterFailure::default());
        let mut reported = Vec::new();
        let mut generation = 0;
        adopt_session(
            &panes,
            1,
            open.clone(),
            writer(),
            |g, _| {
                generation = g;
                Ok(())
            },
            |id| {
                assert!(panes.has_session(id));
                assert_eq!(panes.open_session(id).as_ref(), Some(&open));
                reported.push(id);
            },
        )
        .unwrap();
        assert_eq!(reported, [1]);
        // An overlapping open that ends up the pane's brings its own record.
        let (late, ()) = start_agent(&panes, 1, &Opened::Continued, || Ok::<_, ()>(())).unwrap();
        start_agent(&panes, 1, &Opened::AsIs, || Ok::<_, ()>(())).unwrap();
        adopt_session(&panes, 1, late.clone(), writer(), |_, _| Ok(()), |_| ()).unwrap();
        assert_eq!(panes.open_session(1), Some(late));
        // The replaced session's end changes nothing.
        assert!(!panes.close_generation(1, generation));
        assert!(panes.open_session(1).is_some());
        // A reader that can't start: no session, no record, no report.
        let (open, ()) = start_agent(&panes, 2, &Opened::AsIs, || Ok::<_, ()>(())).unwrap();
        let refused = |_: u64, _: Bridge| Err(std::io::Error::other("no threads"));
        let res = adopt_session(&panes, 2, open, writer(), refused, |_| panic!("reported"));
        assert!(res.is_err());
        assert!(!panes.has_session(2) && panes.open_session(2).is_none());
    }

    /// A conversation chosen for a stopped pane can't be deleted while its
    /// sandbox boots, nor while the open that took the request is under way.
    #[test]
    fn a_conversation_about_to_open_is_in_use() {
        let c = Claude::new(&[("new", 60), ("chosen", 7200), ("free", 7300)]);
        let panes = PtyPanes::default();
        request_resume(&panes, 1, "chosen".into()).unwrap();
        let running = || Running {
            open: None,
            opening: panes.about_to_open(1),
        };
        let list = listed(Some("claude"), false, c.path(), Some(&running()));
        assert_eq!(list.in_use, ["new", "chosen"]);
        let del = |sid: &str| deleted(Some("claude"), false, c.path(), Some(&running()), sid);
        assert_eq!(del("chosen").unwrap_err().code, ApiErrorCode::Conflict);
        with_request(&panes, 1, |_| {
            assert_eq!(panes.about_to_open(1).as_deref(), Some("chosen"));
            assert!(del("chosen").is_err());
            Ok::<_, ((), bool)>(())
        })
        .unwrap();
        assert_eq!(panes.about_to_open(1), None);
        del("chosen").unwrap();
        request_resume(&panes, 1, "free".into()).unwrap();
        panes.clear_request(1);
        assert_eq!(panes.about_to_open(1), None);
    }

    /// The conversation a pane was started on is refused even when the list
    /// does not have it (left out for its budget; here: no message in it).
    #[test]
    fn delete_refuses_the_conversation_the_pane_was_started_on_unlisted() {
        let c = Claude::new(&[("a", 60)]);
        let p = c.projects().join("b.jsonl");
        std::fs::write(&p, r#"{"type":"assistant","message":{}}"#).unwrap();
        let run = running(id("b"), i64::MAX);
        let list = listed(Some("claude"), false, c.path(), Some(&run));
        assert!(list.sessions.iter().all(|s| s.id != "b"));
        let err = deleted(Some("claude"), false, c.path(), Some(&run), "b").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(p.exists());
    }

    /// A delete decides on the disk, not on what the last listing parsed;
    /// its answer lacks the conversation.
    #[test]
    fn delete_does_not_trust_the_cache() {
        let c = Claude::new(&[("a", 60), ("b", 120)]);
        let cache = Mutex::new(ListCache::default());
        let list = |cache: &Mutex<ListCache>| {
            session_list(
                Some("claude"),
                false,
                c.path(),
                &Place::own(c.path()),
                None,
                Some(&mut cache.lock().unwrap()),
            )
        };
        assert_eq!(list(&cache).sessions.len(), 2);
        // Gone behind the app's back: listed from disk, refused.
        std::fs::remove_file(c.projects().join("b.jsonl")).unwrap();
        let err = session_delete(
            Some("claude"),
            false,
            c.path(),
            &mut Place::own(c.path()),
            None,
            "b",
            &cache,
        )
        .unwrap_err();
        assert_eq!(err.code, ApiErrorCode::NotFound);
        let after = session_delete(
            Some("claude"),
            false,
            c.path(),
            &mut Place::own(c.path()),
            None,
            "a",
            &cache,
        )
        .unwrap();
        assert!(after.sessions.is_empty());
        assert!(list(&cache).sessions.is_empty());
    }

    /// Codex writes its session's first line when it opens: nothing sent
    /// yet, so the conversation is unsaved, not unreadable.
    #[test]
    fn a_session_file_with_only_its_first_line_is_an_unsaved_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("config.json"), INTERACTIVE_CONFIG).unwrap();
        for (agent, program, file, first, more) in [
            (
                "codex",
                "codex",
                "state/.codex/sessions/2026/12/19/rollout-1-a.jsonl",
                r#"{"type":"session_meta","payload":{"id":"a","cwd":"/home/developer"}}"#,
                r#"{"type":"event_msg","payload":{"type":"something_new"}}"#,
            ),
            (
                "oh-my-openagent",
                "omo",
                "state/.omo/agent/sessions/--home-developer--/1_a.jsonl",
                r#"{"type":"session","id":"a","cwd":"/home/developer"}"#,
                r#"{"type":"message","message":{"role":"other"}}"#,
            ),
        ] {
            std::fs::write(
                d.join(PANE_COMMAND_FILE),
                format!(r#"{{"program":"{program}","args":[]}}"#),
            )
            .unwrap();
            let f = d.join(file);
            std::fs::create_dir_all(f.parent().unwrap()).unwrap();
            std::fs::write(&f, first).unwrap();
            let run = running(CurrentSession::New, 1);
            let list = listed(Some(agent), false, d, Some(&run));
            assert!(list.readable && list.unsaved, "{agent}");
            // Continue still can't tell (unchanged).
            assert!(crate::sessions::any_session(agent, d, None).is_err());
            // Messages it does not recognise: can't tell either.
            std::fs::write(&f, format!("{first}\n{more}")).unwrap();
            let list = listed(Some(agent), false, d, Some(&run));
            assert!(!list.readable && !list.unsaved, "{agent}");
        }
    }

    /// `pane_sessions`: listed for an agent pane that can resume by id;
    /// unsupported (nothing listed) for a shell or Aider.
    #[test]
    fn session_lists_need_an_agent_that_resumes_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::create_dir_all(d.join("state/.claude/projects/-home-developer")).unwrap();
        std::fs::write(
            d.join("state/.claude/projects/-home-developer/abc.jsonl"),
            r#"{"type":"user","message":{"content":"hi"}}"#,
        )
        .unwrap();
        // No pane command and no agent known: a login shell.
        assert_eq!(listed(None, false, d, None), SessionList::default());
        // Not created yet (no config.json): still the shell.
        assert_eq!(
            listed(Some("claude"), false, d, None),
            SessionList::default()
        );
        // An interactive sandbox with no pane command: the pane's agent's
        // command (derived, as the open runs it).
        std::fs::write(d.join("config.json"), INTERACTIVE_CONFIG).unwrap();
        assert!(listed(Some("claude"), false, d, None).supported);
        std::fs::remove_file(d.join(PANE_COMMAND_FILE)).unwrap();
        std::fs::write(
            d.join(PANE_COMMAND_FILE),
            r#"{"program":"claude","args":[]}"#,
        )
        .unwrap();
        let list = listed(
            Some("claude"),
            false,
            d,
            Some(&running(CurrentSession::Latest, i64::MAX)),
        );
        assert!(list.supported);
        assert_eq!(list.sessions.len(), 1);
        assert_eq!(list.current.as_deref(), Some("abc"));
        // A resumed id no longer listed is not current.
        let gone = running(id("gone"), i64::MAX);
        assert_eq!(listed(Some("claude"), false, d, Some(&gone)).current, None);
        assert!(!listed(None, false, d, None).supported);
        std::fs::write(
            d.join(PANE_COMMAND_FILE),
            r#"{"program":"aider","args":[]}"#,
        )
        .unwrap();
        assert!(!listed(Some("aider"), false, d, None).supported);
    }

    /// `can_delete`: only for an agent whose store keeps one file per
    /// conversation (Claude Code, Codex, Gemini), never a database store.
    #[test]
    fn session_lists_say_whether_a_conversation_can_be_deleted() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("config.json"), INTERACTIVE_CONFIG).unwrap();
        for (agent, program, can) in [
            ("claude", "claude", true),
            ("codex", "codex", true),
            ("gemini", "gemini", true),
            ("opencode", "opencode", false),
            ("cursor", "cursor-agent", false),
        ] {
            std::fs::write(
                d.join(PANE_COMMAND_FILE),
                format!(r#"{{"program":"{program}","args":[]}}"#),
            )
            .unwrap();
            let list = listed(Some(agent), false, d, None);
            assert!(list.supported, "{agent}");
            assert_eq!(list.can_delete, can, "{agent}");
        }
        assert!(!SessionList::default().can_delete);
    }

    /// The open time of a pane whose agent wrote nothing since.
    const IDLE: i64 = i64::MAX;

    /// A running agent may move to another file (`/clear`, `/resume`
    /// inside it) while the pane still names the one it opened: every
    /// conversation written since the session opened is in use and kept;
    /// Attach stays (only the list says so). Without an open time, the
    /// newest file is kept.
    #[test]
    fn delete_refuses_a_conversation_written_since_the_pane_opened() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("config.json"), INTERACTIVE_CONFIG).unwrap();
        std::fs::write(
            d.join(PANE_COMMAND_FILE),
            r#"{"program":"claude","args":[]}"#,
        )
        .unwrap();
        let projects = d.join("state/.claude/projects/-home-developer");
        std::fs::create_dir_all(&projects).unwrap();
        let chat = |id: &str, secs_ago: u64| {
            let p = projects.join(format!("{id}.jsonl"));
            std::fs::write(&p, r#"{"type":"user","message":{"content":"hi"}}"#).unwrap();
            let t = std::time::SystemTime::now() - std::time::Duration::from_secs(secs_ago);
            std::fs::File::options()
                .write(true)
                .open(&p)
                .unwrap()
                .set_modified(t)
                .unwrap();
        };
        chat("x", 3600);
        chat("old", 7200);
        let opened = now_ms() - 60_000;
        // After the open the agent moved to y (a /clear): y is written now.
        chat("y", 0);
        let x = running(id("x"), opened);
        let list = listed(Some("claude"), false, d, Some(&x));
        assert_eq!(list.in_use, ["y", "x"]);
        assert_eq!(list.current.as_deref(), Some("y"));
        let err = deleted(Some("claude"), false, d, Some(&x), "y").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(projects.join("y.jsonl").exists());
        // Not written since: it may go.
        let list = deleted(Some("claude"), false, d, Some(&x), "old").unwrap();
        assert!(!projects.join("old.jsonl").exists());
        assert_eq!(list.in_use, ["y", "x"]);
        // Nor the one the pane was opened on, though the agent left it.
        assert!(deleted(Some("claude"), false, d, Some(&x), "x").is_err());
        // Written since, then left for another one: still in use.
        chat("z", 0);
        let list = listed(Some("claude"), false, d, Some(&x));
        assert_eq!(list.in_use.len(), 3);
        assert!(deleted(Some("claude"), false, d, Some(&x), "y").is_err());
        std::fs::remove_file(projects.join("z.jsonl")).unwrap();
        // No session open yet: the newest file is in use.
        let starting = Running::default();
        assert_eq!(
            listed(Some("claude"), false, d, Some(&starting)).in_use,
            ["y"]
        );
        // A stopped pane: nothing in use, y may go.
        assert!(listed(Some("claude"), false, d, None).in_use.is_empty());
        deleted(Some("claude"), false, d, None, "y").unwrap();
        assert!(!projects.join("y.jsonl").exists());
    }

    /// `pane_session_delete`: deletes a listed conversation and answers the
    /// fresh list; refuses the conversation a running agent has open (a
    /// stopped pane's may go), an unknown id, and a pane that can't list.
    #[test]
    fn session_delete_refuses_the_open_conversation_of_a_running_agent() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("config.json"), INTERACTIVE_CONFIG).unwrap();
        std::fs::write(
            d.join(PANE_COMMAND_FILE),
            r#"{"program":"claude","args":[]}"#,
        )
        .unwrap();
        let projects = d.join("state/.claude/projects/-home-developer");
        std::fs::create_dir_all(&projects).unwrap();
        for id in ["aaa", "bbb", "ccc"] {
            std::fs::write(
                projects.join(format!("{id}.jsonl")),
                r#"{"type":"user","message":{"content":"hi"}}"#,
            )
            .unwrap();
        }
        let open = running(id("aaa"), IDLE);
        let idle = running(CurrentSession::New, IDLE);
        let err = deleted(Some("claude"), false, d, Some(&open), "aaa").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(projects.join("aaa.jsonl").exists());
        // Another one goes; the answer is the list without it.
        let list = deleted(Some("claude"), false, d, Some(&open), "bbb").unwrap();
        assert!(!projects.join("bbb.jsonl").exists());
        let mut ids: Vec<_> = list.sessions.iter().map(|s| s.id.as_str()).collect();
        ids.sort();
        assert_eq!(ids, ["aaa", "ccc"]);
        assert_eq!(list.current.as_deref(), Some("aaa"));
        assert!(list.can_delete);
        // A stopped pane runs no conversation: its last one may go.
        deleted(Some("claude"), false, d, None, "aaa").unwrap();
        assert!(!projects.join("aaa.jsonl").exists());
        // Unknown id.
        let err = deleted(Some("claude"), false, d, Some(&idle), "zzz").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::NotFound);
        // A database store, a shell.
        std::fs::write(
            d.join(PANE_COMMAND_FILE),
            r#"{"program":"opencode","args":[]}"#,
        )
        .unwrap();
        let err = deleted(Some("opencode"), false, d, Some(&idle), "g1").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Unsupported);
        let err = deleted(None, false, d, Some(&idle), "ccc").unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Unsupported);
        assert!(projects.join("ccc.jsonl").exists());
    }

    /// The open path: continue the agent's last conversation by default,
    /// open fresh once a new conversation was asked for, a shell never.
    /// Codex and Goose run through `sh -c <wrapper> sh <agent>`: still
    /// their agent, not a shell.
    #[test]
    fn open_continues_unless_a_new_conversation_was_asked_for() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let claude = PaneCommand {
            program: "claude".into(),
            args: vec!["--model".into(), "opus".into()],
        };
        std::fs::create_dir_all(d.join("state/.claude/projects/-home-developer")).unwrap();
        std::fs::write(
            d.join("state/.claude/projects/-home-developer/a.jsonl"),
            r#"{"type":"user","message":{"content":"hi"}}"#,
        )
        .unwrap();
        let (cont, fresh) = (Conversation::Continue, Conversation::Fresh);
        let (cmd, opened) = open_command(claude.clone(), Some("claude"), &cont, false, d).unwrap();
        assert_eq!(opened, Opened::Continued);
        assert_eq!(cmd.args, vec!["--continue", "--model", "opus"]);
        assert_eq!(
            open_command(claude.clone(), Some("claude"), &fresh, false, d),
            Ok((claude.clone(), Opened::AsIs))
        );
        // A chosen conversation: by id, or refused when it is not saved.
        let (cmd, opened) = open_command(
            claude.clone(),
            Some("claude"),
            &Conversation::Resume("a".into()),
            false,
            d,
        )
        .unwrap();
        assert_eq!(opened, Opened::Resumed("a".into()));
        assert_eq!(cmd.args, vec!["--resume", "a", "--model", "opus"]);
        assert!(open_command(
            claude.clone(),
            Some("claude"),
            &Conversation::Resume("b".into()),
            false,
            d
        )
        .is_err());
        let shell = PaneCommand {
            program: "/bin/sh".into(),
            args: vec!["-l".into()],
        };
        assert_eq!(
            open_command(shell.clone(), Some("claude"), &cont, false, d),
            Ok((shell.clone(), Opened::AsIs))
        );
        assert!(open_command(
            shell,
            Some("claude"),
            &Conversation::Resume("a".into()),
            false,
            d
        )
        .is_err());

        // Codex's real wrapper: resumed with a rollout of this folder.
        let codex = real_pane("codex");
        std::fs::create_dir_all(d.join("state/.codex/sessions/2026/12/13")).unwrap();
        std::fs::write(
            d.join("state/.codex/sessions/2026/12/13/rollout-2026-12-13T10-00-00-a.jsonl"),
            concat!(
                r#"{"type":"session_meta","payload":{"id":"a","cwd":"/home/developer"}}"#,
                "\n",
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"hi"}}"#
            ),
        )
        .unwrap();
        let (cmd, opened) = open_command(codex.clone(), Some("codex"), &cont, false, d).unwrap();
        assert_eq!(
            opened,
            Opened::Continued,
            "codex resumes through its wrapper"
        );
        assert_eq!(cmd.args[3..6], ["codex", "resume", "--last"]);

        // Goose's real wrapper: the in-guest check is added.
        let goose = real_pane("goose");
        std::fs::create_dir_all(d.join("state/.local_share_goose/sessions")).unwrap();
        std::fs::write(d.join("state/.local_share_goose/sessions/sessions.db"), "x").unwrap();
        let (cmd, opened) = open_command(goose.clone(), Some("goose"), &cont, false, d).unwrap();
        assert_eq!(
            opened,
            Opened::Continued,
            "goose resumes through its wrapper"
        );
        assert!(cmd.args[1].starts_with(crate::resume::GOOSE_RESUME_CHECK));
    }

    /// Codex and Goose panes run `sh -c <wrapper> sh <agent> …`: the agent,
    /// so the pane waits for it ("Starting Codex"), not a shell.
    #[test]
    fn wrapped_agents_are_not_shells() {
        let codex = real_pane("codex");
        let goose = real_pane("goose");
        assert_eq!(codex.program, "sh");
        assert_eq!(goose.program, "sh");
        assert!(!is_shell(&codex));
        assert!(!is_shell(&goose));
        assert_eq!(
            session_agent(&codex, Some("codex")).as_deref(),
            Some("Codex")
        );
        assert_eq!(
            session_agent(&goose, Some("goose")).as_deref(),
            Some("Goose")
        );
        // With no agent named, the program after the `$0` placeholder.
        assert_eq!(session_agent(&codex, None).as_deref(), Some("codex"));
        assert_eq!(session_agent(&goose, None).as_deref(), Some("goose"));
        // A shell wrapping something that is not a known agent, a shell
        // wrapping a shell, or a plain script, stays a shell.
        let bash = PaneCommand {
            program: "bash".into(),
            args: ["-c", "exec \"$@\"", "bash", "node", "server.js"]
                .iter()
                .map(|a| a.to_string())
                .collect(),
        };
        assert!(is_shell(&bash));
        assert_eq!(wrapped_program(&bash), None);
        assert_eq!(session_agent(&bash, Some("claude")), None);
        let cmd = |args: &[&str]| PaneCommand {
            program: "/bin/sh".into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        assert!(is_shell(&cmd(&["-c", "exec \"$@\"", "sh", "bash", "-l"])));
        assert!(is_shell(&cmd(&["-c", "run-agent"])));
        assert!(is_shell(&cmd(&["-l"])));
    }

    #[test]
    fn reconnect_closes_the_old_session_before_loading() {
        use crate::store::NewPane;
        let ws = workspace::Workspace::default();
        let id = ws.add(NewPane::default(), None);
        ws.set_status(id, PaneStatus::Connected);
        let panes = PtyPanes::default();
        let old = panes.generation();
        let (tx, _rx) = mpsc::channel();
        panes.lock().insert(
            id,
            Pane {
                open: 0,
                generation: old,
                writer: tx,
                bridge: Bridge::new(),
            },
        );

        assert!(reset_for_open(&panes, &ws, id));
        assert!(panes.lock().get(&id).is_none(), "old session closed");
        let status = ws.snapshot().panes[0].status.clone();
        assert_eq!(
            status,
            PaneStatus::Loading {
                step: "Attaching terminal".into()
            }
        );
        // The old session's reader finishing now is told it was replaced, so
        // it reports nothing and cannot mark the new session Exited.
        assert!(!panes.close_generation(id, old));
        assert!(!reset_for_open(&panes, &ws, 99), "unknown pane");
    }

    /// `config.json` of an interactive sandbox (its command is the exec
    /// agent), with no agent label.
    const INTERACTIVE_CONFIG: &str = r#"{"command":"/agent/exec-agent","labels":{}}"#;

    #[test]
    fn no_agent_known_falls_back_to_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        let cmd = pane_command(dir.path(), None).unwrap();
        assert_eq!(cmd.program, "/bin/sh");
        assert_eq!(cmd.args, vec!["-l".to_string()]);
        // An interactive sandbox without an agent label, and a pane naming
        // none or an unknown one: the shell, and nothing is written.
        std::fs::write(dir.path().join("config.json"), INTERACTIVE_CONFIG).unwrap();
        assert_eq!(pane_command(dir.path(), None).unwrap(), shell_command());
        assert_eq!(
            pane_command(dir.path(), Some("not-an-agent")).unwrap(),
            shell_command()
        );
        assert!(!dir.path().join(PANE_COMMAND_FILE).exists());
    }

    /// A sandbox whose create was cut off before it wrote its pane command
    /// (the app restarted while the VM booted) runs its agent, not a shell,
    /// and the command is written back for the next open and Reconnect.
    #[test]
    fn missing_pane_file_uses_the_agent_label_and_writes_it() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"name":"claude-1","command":"/agent/exec-agent","labels":{"nanosb.agent":"claude","nanosb.model":"opus"}}"#,
        )
        .unwrap();
        // The label wins over the pane's agent.
        let cmd = pane_command(dir.path(), Some("aider")).unwrap();
        let built = sandbox::deploy::AgentCommandBuilder::build(
            &sandbox::AgentType::Claude,
            "",
            false,
            true,
            sandbox::Permissions::default(),
            Some("opus"),
        );
        assert_eq!(cmd.program, "claude");
        assert_eq!(cmd.args, built.args);
        assert!(!is_shell(&cmd));
        assert_eq!(read_pane_command(dir.path()).unwrap(), Some(cmd.clone()));
        // No temp file is left behind.
        let left: Vec<_> = std::fs::read_dir(dir.path())
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(left.is_empty(), "{left:?}");

        // No label: the pane's agent; a wrapped agent (Goose) stays an agent.
        let other = tempfile::tempdir().unwrap();
        std::fs::write(other.path().join("config.json"), INTERACTIVE_CONFIG).unwrap();
        let goose = pane_command(other.path(), Some("goose")).unwrap();
        assert_eq!(wrapped_program(&goose), Some("goose"));
        assert!(other.path().join(PANE_COMMAND_FILE).is_file());
    }

    /// Only an interactive sandbox gets a derived command: a headless or
    /// plain one (its command is not the exec agent) and one not created yet
    /// (no config.json) open the shell, and nothing is written.
    #[test]
    fn a_sandbox_that_is_not_interactive_keeps_the_shell() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("config.json"),
            r#"{"command":"claude","labels":{"nanosb.agent":"claude"}}"#,
        )
        .unwrap();
        assert_eq!(
            pane_command(dir.path(), Some("claude")).unwrap(),
            shell_command()
        );
        assert!(!dir.path().join(PANE_COMMAND_FILE).exists());
        let creating = tempfile::tempdir().unwrap();
        let new = creating.path().join("new");
        assert_eq!(pane_command(&new, Some("codex")).unwrap(), shell_command());
        assert!(!new.exists());
    }

    /// The write-back never replaces a pane command that appeared meanwhile
    /// (a create's or a Fork's wins).
    #[test]
    fn the_write_back_never_replaces_a_pane_command() {
        let dir = tempfile::tempdir().unwrap();
        let theirs = PaneCommand {
            program: "codex".into(),
            args: vec![],
        };
        let mine = PaneCommand {
            program: "claude".into(),
            args: vec![],
        };
        write_pane_command(dir.path(), &theirs).unwrap();
        assert!(!write_pane_command_if_absent(dir.path(), &mine).unwrap());
        assert_eq!(read_pane_command(dir.path()).unwrap(), Some(theirs));
        let fresh = tempfile::tempdir().unwrap();
        assert!(write_pane_command_if_absent(fresh.path(), &mine).unwrap());
        assert_eq!(read_pane_command(fresh.path()).unwrap(), Some(mine));
        let left = std::fs::read_dir(dir.path()).unwrap().count();
        assert_eq!(left, 1, "only the pane command, no temp file");
    }

    #[test]
    fn pane_command_reads_the_agent_command() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(PANE_COMMAND_FILE),
            r#"{"program":"claude","args":["--continue"]}"#,
        )
        .unwrap();
        let cmd = pane_command(dir.path(), Some("aider")).unwrap();
        assert_eq!(
            cmd,
            PaneCommand {
                program: "claude".into(),
                args: vec!["--continue".into()]
            }
        );
    }

    #[test]
    fn a_malformed_pane_command_is_an_error_not_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(PANE_COMMAND_FILE), "{").unwrap();
        let err = pane_command(dir.path(), Some("claude")).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Internal);
        assert!(err.message.contains(PANE_COMMAND_FILE), "{}", err.message);
    }

    #[test]
    fn session_agent_names_the_agent_or_none_for_a_login_shell() {
        let cmd = |program: &str, args: &[&str]| PaneCommand {
            program: program.into(),
            args: args.iter().map(|a| a.to_string()).collect(),
        };
        assert_eq!(session_agent(&cmd("/bin/sh", &["-l"]), Some("codex")), None);
        assert_eq!(
            session_agent(&cmd("codex", &[]), Some("codex")).as_deref(),
            Some("Codex")
        );
        assert_eq!(
            session_agent(&cmd("claude", &["--continue"]), Some("claude")).as_deref(),
            Some("Claude Code")
        );
        // Any common shell, with any arguments, is a shell pane (no agent to wait for).
        for (program, args) in [
            ("/bin/sh", &["-c", "run-agent"][..]),
            ("/bin/bash", &["-l"][..]),
            ("zsh", &[][..]),
            ("/usr/bin/fish", &["--login"][..]),
            ("/bin/dash", &[][..]),
        ] {
            assert_eq!(
                session_agent(&cmd(program, args), Some("claude")),
                None,
                "{program}"
            );
        }
        assert_eq!(
            session_agent(&cmd("/usr/local/bin/goose", &["session"]), None).as_deref(),
            Some("goose")
        );
    }

    #[test]
    fn pane_request_is_a_tty_with_terminal_env() {
        let req = pane_request(
            PaneCommand {
                program: "/bin/sh".into(),
                args: vec!["-l".into()],
            },
            0,
            40,
            "/home/developer/my-app".into(),
        );
        assert!(req.tty);
        // Never the guest's root: the agent's data is in the user's home.
        assert!(req.workload_user);
        assert_eq!(req.user, None);
        assert_eq!(req.cwd.as_deref(), Some("/home/developer/my-app"));
        assert_eq!((req.cols, req.rows), (1, 40));
        assert_eq!(
            req.env.get("TERM").map(String::as_str),
            Some("xterm-256color")
        );
    }

    #[test]
    fn guest_events_map_to_bridge_items() {
        assert_eq!(pty_item(GuestEvent::Started { pid: 1 }), None);
        assert_eq!(
            pty_item(GuestEvent::Stderr { data: "e".into() }),
            Some(PtyItem::Data(b"e".to_vec()))
        );
        assert_eq!(
            pty_item(GuestEvent::Exit { code: 3 }),
            Some(PtyItem::End {
                code: Some(3),
                error: None
            })
        );
        assert_eq!(
            pty_item(GuestEvent::Error {
                message: "boom".into()
            }),
            Some(PtyItem::End {
                code: None,
                error: Some("boom".into())
            })
        );
    }

    /// A writer whose `input` fails; records what reached it.
    #[derive(Default)]
    struct FailingWriter {
        log: Arc<Mutex<Vec<String>>>,
    }

    impl PtyWrite for FailingWriter {
        fn input(&mut self, _: &[u8]) -> Result<(), String> {
            self.log.lock().unwrap().push("input".into());
            Err("broken pipe".into())
        }
        fn resize(&mut self, cols: u16, rows: u16) -> Result<(), String> {
            self.log
                .lock()
                .unwrap()
                .push(format!("resize {cols}x{rows}"));
            Ok(())
        }
        fn shutdown(&mut self) -> Result<(), String> {
            self.log.lock().unwrap().push("shutdown".into());
            Ok(())
        }
    }

    #[test]
    fn writer_failure_is_recorded_and_hangs_up() {
        let writer = FailingWriter::default();
        let log = Arc::clone(&writer.log);
        let failure = WriterFailure::default();
        let (tx, rx) = mpsc::channel();
        tx.send(WriterMsg::Resize(80, 24)).unwrap();
        tx.send(WriterMsg::Input(b"x".to_vec())).unwrap();
        tx.send(WriterMsg::Resize(90, 30)).unwrap(); // never reached
        writer_loop(writer, rx, failure.clone());
        assert_eq!(
            *log.lock().unwrap(),
            vec!["resize 80x24", "input", "shutdown"]
        );
        assert_eq!(
            failure.take().as_deref(),
            Some("terminal input failed: broken pipe")
        );
    }

    #[test]
    fn exit_event_surfaces_writer_failure_and_byte_total() {
        // The stream ended without its own error: the writer's failure is why.
        let exit = exit_event(
            4,
            Ok(Some(PtyItem::End {
                code: None,
                error: None,
            })),
            Some("terminal input failed: broken pipe".into()),
            1234,
        );
        assert_eq!(
            exit,
            PtyExit {
                pane_id: 4,
                code: None,
                error: Some("terminal input failed: broken pipe".into()),
                bytes: 1234,
                stopped: false,
            }
        );
        // A stream error wins over the writer's (it is the root cause).
        let exit = exit_event(
            4,
            Ok(Some(PtyItem::End {
                code: Some(2),
                error: Some("socket reset".into()),
            })),
            Some("terminal input failed: broken pipe".into()),
            0,
        );
        assert_eq!(exit.error.as_deref(), Some("socket reset"));
        assert_eq!(exit.code, Some(2));
        // Bridge failure (flusher panic) is an error too.
        let exit = exit_event(4, Err("pty flusher panicked".into()), None, 0);
        assert_eq!(exit.error.as_deref(), Some("pty flusher panicked"));
    }

    fn lost(error: Option<&str>) -> PtyExit {
        PtyExit {
            pane_id: 1,
            code: None,
            error: error.map(String::from),
            bytes: 0,
            stopped: false,
        }
    }

    fn plain_stop() -> PaneStatus {
        PaneStatus::Stopped {
            code: Some(0),
            failed: false,
            reason: None,
            startable: true,
        }
    }

    /// A stop the app asked for (Stop, Kill, Remove, Recreate) set the pane
    /// `Stopping`: the stream's end, with or without an error or a code,
    /// leaves it so (the stop resolves it), never `Error` / `Exited`.
    #[test]
    fn a_stream_end_during_a_requested_stop_leaves_the_pane_stopping() {
        let stopping = PaneStatus::Stopping;
        assert_eq!(
            session_end(Some(&stopping), &lost(Some("stream closed"))),
            SessionEnd::Leave { stopped: true }
        );
        assert_eq!(
            session_end(Some(&stopping), &lost(None)),
            SessionEnd::Leave { stopped: true }
        );
        let mut coded = lost(None);
        coded.code = Some(137);
        assert_eq!(
            session_end(Some(&stopping), &coded),
            SessionEnd::Leave { stopped: true }
        );
    }

    /// Any other end without an exit status (stopped from the TUI or CLI,
    /// crashed, or a dropped terminal): the sandbox is waited for first, so
    /// one that is stopping shows `Stopped` directly; only one still
    /// running after the grace is a dropped terminal (`Error` / `Exited`).
    #[test]
    fn an_unrequested_end_waits_for_the_sandbox_before_an_error() {
        let live = PaneStatus::Connected;
        let exit = lost(Some("stream closed"));
        assert_eq!(
            session_end(Some(&live), &exit),
            SessionEnd::AwaitStop(crate::stopped::STOP_GRACE)
        );
        assert_eq!(
            session_end(Some(&live), &lost(None)),
            SessionEnd::AwaitStop(crate::stopped::STOP_GRACE)
        );
        // Stopped within the grace: Stopped, never the stream's error.
        assert_eq!(ended_status(&exit, Some(plain_stop())), plain_stop());
        // Still running after it: the dropped terminal.
        assert_eq!(
            ended_status(&exit, None),
            PaneStatus::Error {
                msg: "stream closed".into()
            }
        );
        assert_eq!(
            ended_status(&lost(None), None),
            PaneStatus::Exited { code: None }
        );
    }

    /// A stop the app asked for settled first (Stopped, or still stopping
    /// after its grace), the stream's end handled later: nothing changes;
    /// the unrequested rule (a 137 is Failed) is never applied to it.
    #[test]
    fn a_stream_end_after_the_stop_settled_changes_nothing() {
        let settled = PaneStatus::Stopped {
            code: Some(137),
            failed: false,
            reason: None,
            startable: true,
        };
        assert_eq!(
            session_end(Some(&settled), &lost(Some("stream closed"))),
            SessionEnd::Leave { stopped: true }
        );
        let still = PaneStatus::Error {
            msg: "box is still stopping after 30 s.".into(),
        };
        assert_eq!(
            session_end(Some(&still), &lost(None)),
            SessionEnd::Leave { stopped: false }
        );
        // Any other Error pane whose session ends is handled as usual.
        let genuine = PaneStatus::Error {
            msg: "terminal input failed: broken pipe".into(),
        };
        assert_eq!(
            session_end(Some(&genuine), &lost(None)),
            SessionEnd::AwaitStop(crate::stopped::STOP_GRACE)
        );
    }

    /// A restart the app asked for: the session's end is not an error; the
    /// restart reattaches the terminal once the sandbox is back.
    #[test]
    fn a_stream_end_during_a_restart_changes_nothing() {
        let restarting = PaneStatus::Loading {
            step: crate::restart::RESTART_STEP.into(),
        };
        assert_eq!(
            session_end(Some(&restarting), &lost(Some("stream closed"))),
            SessionEnd::Leave { stopped: true }
        );
        use crate::store::NewPane;
        let ws = workspace::Workspace::default();
        let id = ws.add(NewPane::default(), None);
        ws.set_status(id, restarting.clone());
        assert!(!ws.end_session(id, PaneStatus::Exited { code: None }));
        assert_eq!(ws.snapshot().panes[0].status, restarting);
    }

    #[test]
    fn an_exit_status_is_reported_at_once() {
        let mut exit = lost(None);
        exit.code = Some(3);
        assert_eq!(
            session_end(Some(&PaneStatus::Connected), &exit),
            SessionEnd::Report(PaneStatus::Exited { code: Some(3) })
        );
        // A pane that is gone gets nothing to wait for either.
        assert_eq!(
            session_end(None, &exit),
            SessionEnd::Report(PaneStatus::Exited { code: Some(3) })
        );
    }

    /// The session's end never replaces a stop in progress (a Stop clicked
    /// while the reader waited) and is not reported over a newer session.
    #[test]
    fn a_session_end_does_not_replace_a_stop_in_progress() {
        use crate::store::NewPane;
        let ws = workspace::Workspace::default();
        let id = ws.add(NewPane::default(), None);
        ws.set_status(id, PaneStatus::Stopping);
        assert!(!ws.end_session(id, PaneStatus::Exited { code: None }));
        assert_eq!(ws.snapshot().panes[0].status, PaneStatus::Stopping);
        ws.set_status(id, PaneStatus::Connected);
        assert!(ws.end_session(id, plain_stop()));
        assert_eq!(ws.snapshot().panes[0].status, plain_stop());
        assert!(!ws.end_session(99, plain_stop()), "unknown pane");
    }

    #[test]
    fn closing_an_unknown_pane_is_a_no_op_and_input_is_not_found() {
        let panes = PtyPanes::default();
        assert!(!panes.close(9));
        let err = panes.send(9, WriterMsg::Input(b"x".to_vec())).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::NotFound);
    }
}
