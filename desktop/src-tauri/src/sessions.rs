//! The saved conversations of a pane's agent, for the pane's conversation
//! picker (*Conversations*) and resume by id ([`crate::resume`]).
//!
//! [`read_sessions`] reads the agent's own store in the sandbox's state
//! folder (or the project clone, Crush) and lists the conversations of the
//! sandbox's working folder, newest first (store order), at most
//! [`MAX_SESSIONS`]. A conversation without a user message (an agent
//! started and left, an aborted start) is not listed: there is nothing to go
//! back to. Titles are the agent's own title, else the first user prompt on
//! one line ([`TITLE_CHARS`] at most), else [`UNTITLED`]. Titles are user
//! text: they are returned to the WebView only, never logged.
//! [`find_session`] looks up one id (its file or row first, a bounded scan
//! otherwise); [`any_session`] stops at the first conversation (the
//! continue path never parses a whole store).
//!
//! A reader answers [`Unreadable`] when it cannot tell: a SQLite store it
//! cannot copy, open or query, a table missing or not a table, or (for the
//! stores not verified live) conversation files of the working folder none
//! of which it recognises. "No conversation" is only said for a store it
//! read.
//!
//! | agent | store | id | title | verified |
//! |---|---|---|---|---|
//! | claude, oh-my-claude | `state/.claude/projects/<cwd key>/<id>.jsonl` (not `agent-*` sidechains) | file stem | `custom-title`, `ai-title`, `summary`, first prompt | yes |
//! | gemini | `state/.gemini/tmp/<slug>/chats/session-*.jsonl` (`.json`) with `.project_root` = cwd | `sessionId` | `summary`, first prompt (not `<session_context>`) | yes (`.json`: best effort) |
//! | oh-my-openagent | `state/.omo/agent/sessions/<omo key>/<ts>_<id>.jsonl` | first line `id` | `session_info` name, first prompt | store yes, user lines best effort |
//! | opencode | `state/.local_share_opencode/opencode.db` `session_v2` (`directory` = cwd, no parent) | `id` | `title` | yes |
//! | goose | `state/.local_share_goose/sessions/sessions.db` `sessions` (`working_dir` = cwd, `session_type` user) | `id` | `name`, `description`, first prompt | yes |
//! | codex, oh-my-codex | `state/.codex/sessions/**/rollout-*.jsonl` (meta `payload.cwd`) | meta `payload.id` | `session_index.jsonl` name, first prompt | no (best effort) |
//! | cursor | `state/.cursor/chats/<md5(cwd)>/<chat id>/store.db` (with a blob) | folder name | `meta` name | no (best effort) |
//! | crush | `<project clone>/.crush/crush.db` `sessions` | `id` | `title` | no (best effort) |
//! | aider | none | | | |
//!
//! [`delete_session`] (`pane_session_delete`) removes one conversation
//! from a store that keeps one file per conversation ([`can_delete`]:
//! Claude Code and Oh My Claude, Codex and Oh My Codex, Gemini): the
//! file(s) the readers' own listing returns for the id, each a regular file
//! whose canonical path is the same path under the canonical `state/`
//! folder (inside it, no link on the way). Database stores (OpenCode,
//! Crush, Goose, Cursor) and Oh My OpenAgent are never written.
//!
//! The guest's database files are never opened: a store and its `-wal`
//! (never its `-shm`, which a reader would write) are copied into a private
//! temporary folder ([`MAX_DB_BYTES`] at most) and the copy is read, with
//! `trusted_schema` off, the defensive flag on, the tables checked to be
//! tables and a [`QUERY_BUDGET`] after which the query is interrupted. Only
//! regular files are read (no symlink, no FIFO), each at most
//! [`MAX_FILE_BYTES`].

use std::io::{BufRead, BufReader, Read as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rusqlite::config::DbConfig;
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use crate::resume::{claude_project_key, files, md5_hex, newest_first, omo_session_key, workdir};

/// The most conversations listed.
pub const MAX_SESSIONS: usize = 200;
/// The most conversation files looked at.
const MAX_FILES: usize = 400;
/// How much of one conversation file is read (a whole-JSON file larger than
/// this is skipped).
pub const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
/// The most a SQLite store (database and `-wal`) may weigh to be copied.
pub const MAX_DB_BYTES: u64 = 64 * 1024 * 1024;
/// How long the queries on one store may run before they are interrupted.
pub const QUERY_BUDGET: Duration = Duration::from_millis(300);
/// A title's length, in characters, at most.
pub const TITLE_CHARS: usize = 80;
/// The title of a conversation with no title and no readable prompt.
pub const UNTITLED: &str = "Untitled";

/// One saved conversation of a pane's agent.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AgentSession {
    /// The agent's own id for it (what resume by id passes).
    pub id: String,
    /// One line, at most [`TITLE_CHARS`] characters.
    pub title: String,
    /// When it last changed (epoch ms, the store's own clock).
    #[ts(type = "number")]
    pub updated_ms: i64,
    /// Its messages (user and agent), when the store says.
    pub messages: Option<u32>,
}

/// Returned by `pane_sessions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SessionList {
    /// Newest first.
    pub sessions: Vec<AgentSession>,
    /// The conversation the pane's running agent has open: the one written
    /// last since its session opened, else the one it resumed or continued
    /// (`commands::pty::open_conversation`). `None` when the agent does not
    /// run, or its conversation is not saved yet ([`SessionList::unsaved`]).
    pub current: Option<String>,
    /// The running agent has a conversation open that is not saved yet
    /// (agents save one only after its first message): a new one, or one
    /// that is no longer in the list. Then `current` is `None`.
    pub unsaved: bool,
    /// The pane's agent can resume a conversation by id
    /// ([`crate::resume::can_resume_by_id`]); `false`: nothing is listed.
    pub supported: bool,
    /// The store could be read (`false`: [`Unreadable`]; nothing listed).
    pub readable: bool,
    /// A conversation can be deleted (`pane_session_delete`): the agent's
    /// store keeps one file per conversation ([`can_delete`]).
    pub can_delete: bool,
    /// Conversations the pane's running agent may be writing to: their
    /// files changed since its session opened (the newest when that time is
    /// not known). Never deleted while it runs.
    pub in_use: Vec<String>,
}

impl Default for SessionList {
    fn default() -> Self {
        SessionList {
            sessions: Vec::new(),
            current: None,
            unsaved: false,
            supported: false,
            readable: true,
            can_delete: false,
            in_use: Vec::new(),
        }
    }
}

/// The store could not be read, or its format was not recognised: the
/// reader cannot say whether a conversation is saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unreadable;

/// What a reader answers.
pub type Read = Result<Vec<AgentSession>, Unreadable>;

/// What a reader of a store with one file (or folder) per conversation
/// answers: each conversation with the path it was read from.
type Located = Result<Vec<(AgentSession, PathBuf)>, Unreadable>;

/// Whether `id` is a session id resume by id accepts: 1–128 of
/// `A-Z a-z 0-9 _ . -`, not starting with `-` (never read as a flag).
pub fn valid_session_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && !id.starts_with('-')
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// What a read looks for.
#[derive(Debug, Clone, Copy)]
struct Query<'a> {
    /// Only whether there is one: stop at the first, and stop reading a
    /// file at its first prompt.
    any: bool,
    /// Only this conversation.
    id: Option<&'a str>,
    /// No cap: every file and every match (a delete looks for every copy).
    every: bool,
}

impl Query<'_> {
    fn want(&self) -> usize {
        if self.every {
            usize::MAX
        } else if self.any || self.id.is_some() {
            1
        } else {
            MAX_SESSIONS
        }
    }

    fn wants(&self, s: &AgentSession) -> bool {
        self.id.is_none_or(|id| s.id == id)
    }
}

const FULL: Query<'static> = Query {
    any: false,
    id: None,
    every: false,
};

/// The saved conversations of `agent` (its `/add` name) in the working
/// folder of the sandbox at `sandbox_dir`, newest first. `clone_dir`: the
/// folder mounted at the workdir (Crush keeps its store there).
pub fn read_sessions(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> Read {
    let mut out = read(agent, sandbox_dir, clone_dir, FULL)?;
    out.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    out.truncate(MAX_SESSIONS);
    Ok(out)
}

/// When a conversation kept in files was written (epoch ms, the host's clock).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Written {
    /// Its files' newest modification time.
    pub modified_ms: i64,
    /// When its oldest file was created, where the file system says.
    pub created_ms: Option<i64>,
}

impl Written {
    fn of(s: &AgentSession, path: &Path) -> Written {
        let meta = std::fs::symlink_metadata(path).ok();
        Written {
            // A Cursor chat is a folder: what counts is its database
            // (`updated_ms`), not the folder's own time.
            modified_ms: match &meta {
                Some(m) if m.is_dir() => s.updated_ms,
                _ => mtime_ms(path),
            },
            created_ms: meta
                .and_then(|m| m.created().ok())
                .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
                .map(|d| d.as_millis() as i64),
        }
    }

    fn join(self, o: Written) -> Written {
        Written {
            modified_ms: self.modified_ms.max(o.modified_ms),
            created_ms: self.created_ms.min(o.created_ms),
        }
    }
}

/// Whether `agent` keeps its conversations in SQLite: a read copies the
/// store first ([`MAX_DB_BYTES`] at most), so it costs more than a file's.
pub fn database_store(agent: &str) -> bool {
    matches!(agent, "opencode" | "goose" | "crush" | "cursor")
}

/// [`read_sessions`], and when each listed conversation kept in files was
/// written: what tells whether the pane's agent wrote to it since its
/// session opened. Rows of a database store have none (their `updated_ms`
/// says).
pub fn read_sessions_touched(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
) -> Result<
    (
        Vec<AgentSession>,
        std::collections::HashMap<String, Written>,
    ),
    Unreadable,
> {
    let located = read_located(agent, sandbox_dir, clone_dir, FULL)?;
    let mut touched = std::collections::HashMap::new();
    for (s, path) in &located {
        if let Some(p) = path {
            let w = Written::of(s, p);
            let e = touched.entry(s.id.clone()).or_insert(w);
            *e = e.join(w);
        }
    }
    let mut out: Vec<AgentSession> = located.into_iter().map(|(s, _)| s).collect();
    out.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    out.truncate(MAX_SESSIONS);
    touched.retain(|id, _| out.iter().any(|s| &s.id == id));
    Ok((out, touched))
}

/// [`read_sessions`], an unreadable store as none.
pub fn list_sessions(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
) -> Vec<AgentSession> {
    read_sessions(agent, sandbox_dir, clone_dir).unwrap_or_default()
}

/// The saved conversation `id`, if [`read_sessions`] would list it.
pub fn find_session(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
    id: &str,
) -> Result<Option<AgentSession>, Unreadable> {
    if !valid_session_id(id) {
        return Ok(None);
    }
    let q = Query {
        any: false,
        id: Some(id),
        every: false,
    };
    Ok(read(agent, sandbox_dir, clone_dir, q)?
        .into_iter()
        .find(|s| s.id == id))
}

/// Whether [`read_sessions`] would list anything (stops at the first).
pub fn any_session(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
) -> Result<bool, Unreadable> {
    let q = Query {
        any: true,
        id: None,
        every: false,
    };
    Ok(!read(agent, sandbox_dir, clone_dir, q)?.is_empty())
}

fn read(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>, q: Query<'_>) -> Read {
    Ok(read_located(agent, sandbox_dir, clone_dir, q)?
        .into_iter()
        .map(|(s, _)| s)
        .collect())
}

/// [`read`], each conversation with the file it was read from (`None`: a
/// database store's row).
fn read_located(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
    q: Query<'_>,
) -> Result<Vec<(AgentSession, Option<PathBuf>)>, Unreadable> {
    let state = sandbox_dir.join("state");
    let cwd = workdir(sandbox_dir);
    let file = |r: Located| -> Result<Vec<(AgentSession, Option<PathBuf>)>, Unreadable> {
        Ok(r?.into_iter().map(|(s, p)| (s, Some(p))).collect())
    };
    let row = |r: Read| -> Result<Vec<(AgentSession, Option<PathBuf>)>, Unreadable> {
        Ok(r?.into_iter().map(|s| (s, None)).collect())
    };
    let mut out = match agent {
        "claude" | "oh-my-claude" => file(claude(
            &state
                .join(".claude/projects")
                .join(claude_project_key(&cwd)),
            q,
        )),
        "codex" | "oh-my-codex" => file(codex(&state.join(".codex"), &cwd, q)),
        "gemini" => file(gemini(&state.join(".gemini/tmp"), &cwd, q)),
        "oh-my-openagent" => file(omo(
            &state
                .join(".omo/agent/sessions")
                .join(omo_session_key(&cwd)),
            &cwd,
            q,
        )),
        "opencode" => row(opencode(
            &state.join(".local_share_opencode/opencode.db"),
            &cwd,
            q,
        )),
        "goose" => row(goose(
            &state.join(".local_share_goose/sessions/sessions.db"),
            &cwd,
            q,
        )),
        // A chat folder holding a database: never deleted (see `can_delete`).
        "cursor" => file(cursor(
            &state.join(".cursor/chats").join(md5_hex(cwd.as_bytes())),
            q,
        )),
        "crush" => match clone_dir {
            Some(c) => row(crush(&c.join(".crush/crush.db"), q)),
            None => Ok(Vec::new()),
        },
        _ => Ok(Vec::new()),
    }?;
    // Only ids resume by id accepts, and only the one looked for.
    out.retain(|(s, _)| valid_session_id(&s.id) && q.wants(s));
    Ok(out)
}

// ---- delete ---------------------------------------------------------------

/// Whether a conversation of `agent` can be deleted: its store keeps one
/// file per conversation (Claude Code, Codex, Gemini, and Oh My Claude /
/// Oh My Codex on the same stores). Database stores (OpenCode, Crush,
/// Goose, Cursor's chat databases) and Oh My OpenAgent are never written.
pub fn can_delete(agent: &str) -> bool {
    matches!(
        agent,
        "claude" | "oh-my-claude" | "codex" | "oh-my-codex" | "gemini"
    )
}

/// Why [`delete_session`] deleted nothing.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeleteRefused {
    /// The agent's store is not one file per conversation ([`can_delete`]).
    Unsupported,
    /// The readers do not list this id for the sandbox's working folder.
    NotListed,
    /// The store could not be read.
    Unreadable,
    /// The file is not inside the sandbox's state folder.
    Outside,
    /// The path goes through a link (or is not a regular file).
    Link,
    /// Removing the file failed.
    Failed(String),
}

impl DeleteRefused {
    /// In plain words, for the WebView.
    pub fn message(&self) -> String {
        match self {
            DeleteRefused::Unsupported => {
                "This agent's saved conversations can't be deleted from the app.".into()
            }
            DeleteRefused::NotListed => "That conversation is no longer saved.".into(),
            DeleteRefused::Unreadable => "Couldn't read the agent's saved conversations.".into(),
            DeleteRefused::Outside => {
                "That conversation's file is outside the sandbox: not deleted.".into()
            }
            DeleteRefused::Link => "That conversation's file is behind a link: not deleted.".into(),
            DeleteRefused::Failed(e) => format!("Couldn't delete the conversation: {e}"),
        }
    }
}

/// Delete the saved conversation `id` of `agent` in the sandbox at
/// `sandbox_dir`: the file(s) the readers list for it, only when
///
/// - the agent's store keeps one file per conversation ([`can_delete`]);
/// - the readers' own full listing returns `id` (never a path made up
///   from it);
/// - each file is a regular file whose canonical path is the same path
///   under the canonical `state/` folder: inside it, with no link on the
///   way.
///
/// Every file is checked before any is removed.
pub fn delete_session(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
    id: &str,
) -> Result<(), DeleteRefused> {
    if !can_delete(agent) {
        return Err(DeleteRefused::Unsupported);
    }
    if !valid_session_id(id) {
        return Err(DeleteRefused::NotListed);
    }
    // Every copy of the id, past the listing's caps (a Codex id can have
    // more than one rollout); the readers still decide what is listed.
    let q = Query {
        any: false,
        id: Some(id),
        every: true,
    };
    let listed = read_located(agent, sandbox_dir, clone_dir, q)
        .map_err(|Unreadable| DeleteRefused::Unreadable)?;
    let paths: Vec<PathBuf> = listed
        .into_iter()
        .filter(|(s, _)| s.id == id)
        .filter_map(|(_, p)| p)
        .collect();
    if paths.is_empty() {
        return Err(DeleteRefused::NotListed);
    }
    let state = sandbox_dir.join("state");
    let state_real = state.canonicalize().map_err(|_| DeleteRefused::Outside)?;
    for path in &paths {
        let rel = path
            .strip_prefix(&state)
            .map_err(|_| DeleteRefused::Outside)?;
        let real = path.canonicalize().map_err(|_| DeleteRefused::NotListed)?;
        if !real.starts_with(&state_real) {
            return Err(DeleteRefused::Outside);
        }
        if real != state_real.join(rel) || !regular(path) {
            return Err(DeleteRefused::Link);
        }
    }
    // The checks above can go stale (the guest shares `state/`): each
    // remove walks from `state/` again without following a link
    // ([`crate::fsio::remove_beneath`]).
    for path in &paths {
        let rel = path
            .strip_prefix(&state)
            .map_err(|_| DeleteRefused::Outside)?;
        crate::fsio::remove_beneath(&state, rel).map_err(|e| match e {
            crate::fsio::RemoveError::Link | crate::fsio::RemoveError::NotRegular => {
                DeleteRefused::Link
            }
            crate::fsio::RemoveError::NotBeneath => DeleteRefused::Outside,
            crate::fsio::RemoveError::Io(e) => DeleteRefused::Failed(e.to_string()),
        })?;
    }
    Ok(())
}

// ---- shared helpers -------------------------------------------------------

/// `text` on one line (whitespace runs as one space, control characters
/// dropped), at most [`TITLE_CHARS`] characters (cut with "…"); `None` when
/// nothing is left.
pub fn one_line(text: &str) -> Option<String> {
    let flat = text
        .split_whitespace()
        .map(|w| w.chars().filter(|c| !c.is_control()).collect::<String>())
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    if flat.is_empty() {
        return None;
    }
    if flat.chars().count() <= TITLE_CHARS {
        return Some(flat);
    }
    let cut: String = flat.chars().take(TITLE_CHARS - 1).collect();
    Some(format!("{}…", cut.trim_end()))
}

/// The first title that is set, on one line, else [`UNTITLED`].
fn title_of(candidates: &[Option<&str>]) -> String {
    candidates
        .iter()
        .flatten()
        .find_map(|t| one_line(t))
        .unwrap_or_else(|| UNTITLED.to_string())
}

/// `text` without a leading `<session_context>…</session_context>` block
/// (Gemini CLI puts it before the first prompt).
fn strip_context(text: &str) -> &str {
    let t = text.trim_start();
    match t.strip_prefix("<session_context>") {
        Some(rest) => rest
            .find("</session_context>")
            .map(|i| &rest[i + "</session_context>".len()..])
            .unwrap_or(""),
        None => t,
    }
}

/// The text of a message's `content`: a string, or the `text` of its parts
/// (any `type`); `None` when it has no text (only tool results, images).
fn content_text(content: &Value) -> Option<String> {
    match content {
        Value::String(s) => Some(s.clone()),
        Value::Array(parts) => {
            if parts
                .iter()
                .any(|p| p.get("type").and_then(Value::as_str) == Some("tool_result"))
            {
                return None;
            }
            let texts: Vec<&str> = parts
                .iter()
                .filter_map(|p| p.get("text").and_then(Value::as_str))
                .collect();
            (!texts.is_empty()).then(|| texts.join("\n"))
        }
        _ => None,
    }
}

/// A user prompt's text worth showing as a title: not a block the agent or
/// the app added (`<session_context>`, `<command-name>`, `<environment_context>`…).
fn prompt_title(text: &str) -> Option<String> {
    let t = strip_context(text).trim();
    if t.starts_with('<') {
        return None;
    }
    one_line(t)
}

/// Whether `text` is a real prompt (something the user sent): text left
/// once the `<session_context>` block is dropped.
fn is_prompt(text: &str) -> bool {
    !strip_context(text).trim().is_empty()
}

/// Whether `path` is a regular file (not a symlink, FIFO, socket, folder).
pub(crate) fn regular(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_file())
}

/// The first `cap` bytes of the regular file `path` (`None`: not one).
fn read_capped(path: &Path, cap: u64) -> Option<Vec<u8>> {
    if !regular(path) {
        return None;
    }
    let mut buf = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(cap)
        .read_to_end(&mut buf)
        .ok()?;
    Some(buf)
}

/// The JSON lines of the regular file `path` (at most [`MAX_FILE_BYTES`]);
/// lines that do not parse are skipped.
fn jsonl(path: &Path) -> impl Iterator<Item = Value> {
    regular(path)
        .then(|| std::fs::File::open(path).ok())
        .flatten()
        .into_iter()
        .flat_map(|f| {
            BufReader::new(f.take(MAX_FILE_BYTES))
                .split(b'\n')
                .map_while(Result::ok)
        })
        .filter_map(|line| serde_json::from_slice::<Value>(&line).ok())
}

/// `path`'s modification time (epoch ms), 0 when unknown.
fn mtime_ms(path: &Path) -> i64 {
    std::fs::symlink_metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// An RFC 3339 time, or SQLite's `YYYY-MM-DD HH:MM:SS[.fff]` (UTC), as epoch ms.
fn parse_time(text: &str) -> Option<i64> {
    if let Ok(t) = chrono::DateTime::parse_from_rfc3339(text) {
        return Some(t.timestamp_millis());
    }
    ["%Y-%m-%d %H:%M:%S%.f", "%Y-%m-%dT%H:%M:%S%.f"]
        .iter()
        .find_map(|f| chrono::NaiveDateTime::parse_from_str(text, f).ok())
        .map(|t| t.and_utc().timestamp_millis())
}

/// Epoch seconds or ms as ms (a value below 10^11 is taken as seconds).
fn epoch_ms(n: i64) -> i64 {
    if n.abs() < 100_000_000_000 {
        n.saturating_mul(1000)
    } else {
        n
    }
}

/// What reading one conversation file found.
enum Parsed {
    /// A conversation with a user message.
    Session(AgentSession),
    /// A conversation of a format the reader knows, with no user message.
    Empty,
    /// Only its first line (the meta of a format not verified live): the
    /// agent opened it and nothing was sent yet. Listed as [`Parsed::Empty`];
    /// for the continue and resume checks as [`Parsed::Unknown`].
    Bare,
    /// A conversation file of this folder the reader does not recognise.
    Unknown,
    /// Not a conversation of this folder.
    Skip,
}

/// `candidates` (in the order to read them) with the ones whose file name
/// carries `id` (`named(name, id)`) first, when looking one up.
fn id_first(
    mut candidates: Vec<PathBuf>,
    q: Query<'_>,
    named: impl Fn(&str, &str) -> bool,
) -> Vec<PathBuf> {
    if let Some(id) = q.id {
        let has = |p: &PathBuf| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| named(n, id))
        };
        candidates.sort_by_key(|p| !has(p));
    }
    candidates
}

/// The conversations of `candidates`, stopping once `q` has enough;
/// [`Unreadable`] when none was found and some file was not recognised.
fn collect(candidates: Vec<PathBuf>, q: Query<'_>, parse: impl Fn(&Path) -> Parsed) -> Located {
    let mut out = Vec::new();
    let mut unknown = 0usize;
    let cap = if q.every { usize::MAX } else { MAX_FILES };
    for path in candidates.into_iter().take(cap) {
        match parse(&path) {
            Parsed::Session(s) if q.wants(&s) => {
                out.push((s, path));
                if out.len() >= q.want() {
                    break;
                }
            }
            Parsed::Unknown => unknown += 1,
            Parsed::Bare if q.any || q.id.is_some() => unknown += 1,
            _ => {}
        }
    }
    if out.is_empty() && unknown > 0 {
        Err(Unreadable)
    } else {
        Ok(out)
    }
}

fn count(n: usize) -> Option<u32> {
    u32::try_from(n).ok()
}

// ---- JSONL stores ---------------------------------------------------------

/// Claude Code (and Oh My Claude): one transcript per conversation; a
/// sub-agent's sidechain (`agent-*.jsonl`, `isSidechain` lines) and a
/// compaction summary are not conversations to resume.
fn claude(dir: &Path, q: Query<'_>) -> Located {
    let mut found = Vec::new();
    match q.id {
        Some(id) => {
            let path = dir.join(format!("{id}.jsonl"));
            if regular(&path) {
                found.push(path);
            }
        }
        None => files(dir, 0, &|n| n.ends_with(".jsonl"), &mut found),
    }
    collect(newest_first(found), q, |path| {
        let Some(id) = path.file_stem().and_then(|s| s.to_str()) else {
            return Parsed::Skip;
        };
        if id.starts_with("agent-") {
            return Parsed::Skip;
        }
        let (mut custom, mut ai, mut summary, mut prompt) = (None, None, None, None);
        let mut users = 0usize;
        let mut assistants = std::collections::HashSet::new();
        let mut assistant_lines = 0usize;
        for line in jsonl(path) {
            let flag = |k: &str| line.get(k).and_then(Value::as_bool) == Some(true);
            if flag("isSidechain") {
                continue;
            }
            let get = |k: &str| line.get(k).and_then(Value::as_str).map(str::to_string);
            match line.get("type").and_then(Value::as_str) {
                Some("user") => {
                    if flag("isMeta") || flag("isCompactSummary") {
                        continue;
                    }
                    let Some(text) = line
                        .get("message")
                        .and_then(|m| m.get("content"))
                        .and_then(content_text)
                    else {
                        continue;
                    };
                    if !is_prompt(&text) {
                        continue;
                    }
                    users += 1;
                    if prompt.is_none() {
                        prompt = prompt_title(&text);
                    }
                    if q.any {
                        break;
                    }
                }
                Some("assistant") => {
                    assistant_lines += 1;
                    if let Some(mid) = line
                        .get("message")
                        .and_then(|m| m.get("id"))
                        .and_then(Value::as_str)
                    {
                        assistants.insert(mid.to_string());
                    }
                }
                Some("custom-title") => custom = get("customTitle").or(custom),
                Some("ai-title") => ai = get("aiTitle").or(ai),
                Some("summary") => summary = get("summary").or(summary),
                _ => {}
            }
        }
        if users == 0 {
            return Parsed::Empty;
        }
        let replies = if assistants.is_empty() {
            assistant_lines
        } else {
            assistants.len()
        };
        Parsed::Session(AgentSession {
            id: id.to_string(),
            title: title_of(&[
                custom.as_deref(),
                ai.as_deref(),
                summary.as_deref(),
                prompt.as_deref(),
            ]),
            updated_ms: mtime_ms(path),
            messages: count(users + replies),
        })
    })
}

/// Codex (and Oh My Codex): one rollout per conversation, its first line the
/// session meta (`{"type":"session_meta","payload":{"id","cwd",…}}`). Not
/// verified against a live store: read defensively.
fn codex(root: &Path, cwd: &str, q: Query<'_>) -> Located {
    let mut found = Vec::new();
    let pick = |n: &str| n.starts_with("rollout-") && n.ends_with(".jsonl");
    files(&root.join("sessions"), 4, &pick, &mut found);
    let found = id_first(newest_first(found), q, |n, id| {
        n.ends_with(&format!("-{id}.jsonl"))
    });
    // Thread names (`session_index.jsonl`, newer Codex): the last one wins.
    let names: std::collections::HashMap<String, String> = if q.any {
        Default::default()
    } else {
        jsonl(&root.join("session_index.jsonl"))
            .filter_map(|l| {
                let id = l.get("id")?.as_str()?.to_string();
                let name = l.get("thread_name")?.as_str()?.to_string();
                Some((id, name))
            })
            .collect()
    };
    collect(found, q, |path| {
        let mut lines = jsonl(path);
        let Some(meta) = lines.next() else {
            return Parsed::Skip;
        };
        let payload = meta.get("payload");
        let field = |k: &str| payload.and_then(|p| p.get(k)).and_then(Value::as_str);
        if meta.get("type").and_then(Value::as_str) != Some("session_meta")
            || field("cwd") != Some(cwd)
        {
            return Parsed::Skip;
        }
        let Some(id) = field("id").map(str::to_string) else {
            return Parsed::Unknown;
        };
        let (mut events, mut items) = (Vec::new(), Vec::new());
        let (mut event_replies, mut item_replies) = (0usize, 0usize);
        let mut bare = true;
        for line in lines {
            let Some(p) = line.get("payload") else {
                continue;
            };
            let ptype = p.get("type").and_then(Value::as_str);
            bare = false;
            match (line.get("type").and_then(Value::as_str), ptype) {
                (Some("event_msg"), Some("user_message")) => {
                    if let Some(m) = p.get("message").and_then(Value::as_str) {
                        if is_prompt(m) {
                            events.push(m.to_string());
                        }
                    }
                }
                (Some("event_msg"), Some("agent_message")) => event_replies += 1,
                (Some("response_item"), Some("message")) => {
                    match p.get("role").and_then(Value::as_str) {
                        Some("user") => {
                            // Codex also sends its context as user items
                            // (`<environment_context>`, AGENTS.md).
                            if let Some(t) = p.get("content").and_then(content_text) {
                                let t = t.trim();
                                if !t.starts_with('<')
                                    && !t.starts_with("# AGENTS.md")
                                    && is_prompt(t)
                                {
                                    items.push(t.to_string());
                                }
                            }
                        }
                        Some("assistant") => item_replies += 1,
                        _ => {}
                    }
                }
                _ => {}
            }
            if q.any && (!events.is_empty() || !items.is_empty()) {
                break;
            }
        }
        let (prompts, replies) = if events.is_empty() {
            (items, item_replies)
        } else {
            (events, event_replies)
        };
        if prompts.is_empty() {
            // Not verified live: a rollout of this folder whose prompts it
            // can't find may be a format it doesn't know.
            return if bare { Parsed::Bare } else { Parsed::Unknown };
        }
        let prompt = prompts.iter().find_map(|t| prompt_title(t));
        Parsed::Session(AgentSession {
            title: title_of(&[names.get(&id).map(String::as_str), prompt.as_deref()]),
            id,
            updated_ms: mtime_ms(path),
            messages: count(prompts.len() + replies),
        })
    })
}

/// Gemini CLI: a project folder (its `.project_root` the cwd) with one chat
/// file per conversation: JSONL (first line the metadata, `$set` updates),
/// or one JSON object (older versions, best effort; skipped above
/// [`MAX_FILE_BYTES`]).
fn gemini(tmp: &Path, cwd: &str, q: Query<'_>) -> Located {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(tmp).into_iter().flatten().flatten() {
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        let dir = entry.path();
        let is_cwd = read_capped(&dir.join(".project_root"), 4096)
            .is_some_and(|root| String::from_utf8_lossy(&root).trim() == cwd);
        if is_cwd {
            let pick = |n: &str| n.ends_with(".jsonl") || n.ends_with(".json");
            files(&dir.join("chats"), 0, &pick, &mut found);
        }
    }
    // Chat files are named `session-<time>-<first 8 of the id>`.
    let found = id_first(newest_first(found), q, |n, id| {
        n.contains(&id[..id.len().min(8)])
    });
    collect(found, q, |path| {
        let lines: Box<dyn Iterator<Item = Value>> =
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let Some(bytes) = std::fs::symlink_metadata(path)
                    .ok()
                    .filter(|m| m.file_type().is_file() && m.len() <= MAX_FILE_BYTES)
                    .and_then(|_| read_capped(path, MAX_FILE_BYTES))
                else {
                    return Parsed::Skip;
                };
                let Ok(mut whole) = serde_json::from_slice::<Value>(&bytes) else {
                    return Parsed::Skip;
                };
                let messages = whole
                    .as_object_mut()
                    .and_then(|o| o.remove("messages"))
                    .and_then(|m| match m {
                        Value::Array(a) => Some(a),
                        _ => None,
                    })
                    .unwrap_or_default();
                Box::new(std::iter::once(whole).chain(messages))
            } else {
                Box::new(jsonl(path))
            };
        let (mut id, mut updated, mut summary, mut prompt) = (None, None, None, None);
        let (mut users, mut replies) = (0usize, 0usize);
        for line in lines {
            let meta = line.get("$set").unwrap_or(&line);
            if let Some(s) = meta.get("sessionId").and_then(Value::as_str) {
                id.get_or_insert_with(|| s.to_string());
            }
            if let Some(t) = meta
                .get("lastUpdated")
                .and_then(Value::as_str)
                .and_then(parse_time)
            {
                updated = Some(t);
            }
            if let Some(s) = meta.get("summary").and_then(Value::as_str) {
                summary = Some(s.to_string());
            }
            match line.get("type").and_then(Value::as_str) {
                Some("user") => {
                    let Some(text) = line.get("content").and_then(content_text) else {
                        continue;
                    };
                    if !is_prompt(&text) {
                        continue;
                    }
                    users += 1;
                    if prompt.is_none() {
                        prompt = prompt_title(&text);
                    }
                    if q.any && id.is_some() {
                        break;
                    }
                }
                Some("gemini" | "model") => replies += 1,
                _ => {}
            }
        }
        let Some(id) = id else {
            return Parsed::Skip;
        };
        if users == 0 {
            return Parsed::Empty;
        }
        Parsed::Session(AgentSession {
            id,
            title: title_of(&[summary.as_deref(), prompt.as_deref()]),
            updated_ms: updated.unwrap_or_else(|| mtime_ms(path)),
            messages: count(users + replies),
        })
    })
}

/// Oh My OpenAgent: one JSONL per conversation, its first line
/// `{"type":"session","id",…,"cwd"}`; messages are `{"type":"message",
/// "message":{"role",…}}` (best effort: not seen with a user message live,
/// so a session without one is [`Parsed::Unknown`]).
fn omo(dir: &Path, cwd: &str, q: Query<'_>) -> Located {
    let mut found = Vec::new();
    files(dir, 0, &|n| n.ends_with(".jsonl"), &mut found);
    let found = id_first(newest_first(found), q, |n, id| {
        n.ends_with(&format!("_{id}.jsonl"))
    });
    collect(found, q, |path| {
        let (mut id, mut name, mut prompt) = (None, None, None);
        let mut bare = true;
        let (mut users, mut replies) = (0usize, 0usize);
        for (i, line) in jsonl(path).enumerate() {
            let ltype = line.get("type").and_then(Value::as_str);
            if i == 0 {
                if ltype != Some("session") {
                    return Parsed::Skip;
                }
                if line
                    .get("cwd")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c != cwd)
                {
                    return Parsed::Skip;
                }
                id = line.get("id").and_then(Value::as_str).map(str::to_string);
                if q.id.is_some_and(|want| id.as_deref() != Some(want)) {
                    return Parsed::Skip;
                }
                continue;
            }
            bare &= ltype.is_some() && ltype != Some("message");
            match ltype {
                Some("message") => {
                    let Some(m) = line.get("message") else {
                        continue;
                    };
                    match m.get("role").and_then(Value::as_str) {
                        Some("user") => {
                            let Some(text) = m.get("content").and_then(content_text) else {
                                continue;
                            };
                            if !is_prompt(&text) {
                                continue;
                            }
                            users += 1;
                            if prompt.is_none() {
                                prompt = prompt_title(&text);
                            }
                            if q.any {
                                break;
                            }
                        }
                        Some("assistant") => replies += 1,
                        _ => {}
                    }
                }
                Some("session_info") => {
                    if let Some(n) = line
                        .get("name")
                        .or_else(|| line.get("title"))
                        .and_then(Value::as_str)
                    {
                        name = Some(n.to_string());
                    }
                }
                _ => {}
            }
        }
        let Some(id) = id else {
            return Parsed::Unknown;
        };
        if users == 0 {
            return if bare { Parsed::Bare } else { Parsed::Unknown };
        }
        Parsed::Session(AgentSession {
            id,
            title: title_of(&[name.as_deref(), prompt.as_deref()]),
            updated_ms: mtime_ms(path),
            messages: count(users + replies),
        })
    })
}

// ---- SQLite stores --------------------------------------------------------

/// A private copy of a guest's SQLite store, deleted when dropped.
struct DbCopy {
    conn: Connection,
    _dir: TempDir,
}

/// A private temporary folder, removed with what is in it when dropped.
struct TempDir(PathBuf);

impl TempDir {
    fn new() -> Option<TempDir> {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let dir = std::env::temp_dir().join(format!(
            "nsb-sessions-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        #[cfg_attr(windows, allow(unused_mut))]
        let mut builder = std::fs::DirBuilder::new();
        #[cfg(unix)]
        {
            use std::os::unix::fs::DirBuilderExt;
            builder.mode(0o700);
        }
        builder.create(&dir).ok()?;
        Some(TempDir(dir))
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The store `db` copied (with its `-wal`, never its `-shm`) into a private
/// folder and opened there, hardened for a guest-written schema: `Ok(None)`
/// when there is no store, [`Unreadable`] when it is not a regular file, is
/// larger than [`MAX_DB_BYTES`] or can't be copied or opened. The guest's
/// files are only read.
fn open_copy(db: &Path) -> Result<Option<DbCopy>, Unreadable> {
    let meta = match std::fs::symlink_metadata(db) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(Unreadable),
    };
    if !meta.file_type().is_file() {
        return Err(Unreadable);
    }
    let mut wal_name = db.as_os_str().to_owned();
    wal_name.push("-wal");
    let wal = PathBuf::from(wal_name);
    let wal_len = match std::fs::symlink_metadata(&wal) {
        Ok(m) if m.file_type().is_file() => Some(m.len()),
        Ok(_) => return Err(Unreadable),
        Err(_) => None,
    };
    if meta.len() + wal_len.unwrap_or(0) > MAX_DB_BYTES {
        return Err(Unreadable);
    }
    let dir = TempDir::new().ok_or(Unreadable)?;
    let copy = dir.0.join("store.db");
    std::fs::copy(db, &copy).map_err(|_| Unreadable)?;
    if wal_len.is_some() {
        std::fs::copy(&wal, dir.0.join("store.db-wal")).map_err(|_| Unreadable)?;
    }
    // The copy is ours: opened read-write so SQLite can recover its WAL there.
    let conn = Connection::open_with_flags(
        &copy,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .map_err(|_| Unreadable)?;
    conn.busy_timeout(Duration::from_millis(200))
        .map_err(|_| Unreadable)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)
        .map_err(|_| Unreadable)?;
    conn.execute_batch("PRAGMA trusted_schema = OFF;")
        .map_err(|_| Unreadable)?;
    let deadline = Instant::now() + QUERY_BUDGET;
    conn.progress_handler(1000, Some(move || Instant::now() > deadline))
        .map_err(|_| Unreadable)?;
    Ok(Some(DbCopy { conn, _dir: dir }))
}

/// Whether each of `names` is a table (not a view, not missing).
fn tables(conn: &Connection, names: &[&str]) -> bool {
    names.iter().all(|name| {
        conn.query_row(
            "SELECT count(*) FROM sqlite_master WHERE type = 'table' AND name = ?1",
            [name],
            |r| r.get::<_, i64>(0),
        )
        .is_ok_and(|n| n == 1)
    })
}

/// The rows of the first of `sqls` that runs (later ones are fallbacks for
/// older schemas), each as its column values; [`Unreadable`] when none runs.
fn rows(
    conn: &Connection,
    sqls: &[String],
    params: &[&dyn rusqlite::ToSql],
) -> Result<Vec<Vec<SqlValue>>, Unreadable> {
    for sql in sqls {
        let Ok(mut stmt) = conn.prepare(sql) else {
            continue;
        };
        let n = stmt.column_count();
        let Ok(mapped) = stmt.query_map(params, |row| {
            (0..n)
                .map(|i| row.get::<_, SqlValue>(i))
                .collect::<Result<Vec<_>, _>>()
        }) else {
            continue;
        };
        let out: Result<Vec<_>, _> = mapped.collect();
        if let Ok(out) = out {
            return Ok(out);
        }
    }
    Err(Unreadable)
}

fn text(v: Option<&SqlValue>) -> Option<String> {
    match v? {
        SqlValue::Text(s) => Some(s.clone()),
        SqlValue::Integer(i) => Some(i.to_string()),
        _ => None,
    }
}

fn int(v: Option<&SqlValue>) -> Option<i64> {
    match v? {
        SqlValue::Integer(i) => Some(*i),
        SqlValue::Real(r) => Some(*r as i64),
        SqlValue::Text(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A time column: epoch seconds or ms, or a time string.
fn time(v: Option<&SqlValue>) -> i64 {
    match v {
        Some(SqlValue::Text(s)) => parse_time(s.trim())
            .or_else(|| s.trim().parse().ok().map(epoch_ms))
            .unwrap_or(0),
        other => int(other).map(epoch_ms).unwrap_or(0),
    }
}

/// OpenCode: `session_v2` rows of the cwd (top-level ones), with a user
/// message in `session_message`.
fn opencode(db: &Path, cwd: &str, q: Query<'_>) -> Read {
    let Some(copy) = open_copy(db)? else {
        return Ok(Vec::new());
    };
    if !tables(&copy.conn, &["session_v2", "session_message"]) {
        return Err(Unreadable);
    }
    let limit = q.want() as i64;
    let counted = |archived: &str| {
        format!(
            "SELECT s.id, s.title, s.time_updated, \
               (SELECT count(*) FROM session_message m WHERE m.session_id = s.id AND m.type IN ('user', 'assistant')) \
             FROM session_v2 s \
             WHERE s.directory = ?1 AND s.parent_id IS NULL {archived} \
               AND (?3 IS NULL OR s.id = ?3) \
               AND EXISTS (SELECT 1 FROM session_message m WHERE m.session_id = s.id AND m.type = 'user') \
             ORDER BY s.time_updated DESC LIMIT ?2"
        )
    };
    let sqls = [counted("AND s.time_archived IS NULL"), counted("")];
    Ok(rows(&copy.conn, &sqls, &[&cwd, &limit, &q.id])?
        .into_iter()
        .filter_map(|r| {
            Some(AgentSession {
                id: text(r.first())?,
                title: title_of(&[text(r.get(1)).as_deref()]),
                updated_ms: time(r.get(2)),
                messages: int(r.get(3)).and_then(|n| u32::try_from(n).ok()),
            })
        })
        .collect())
}

/// Goose: `sessions` rows of the cwd (user sessions) with a user message
/// in `messages`. Its default name ("New session") is not a title.
fn goose(db: &Path, cwd: &str, q: Query<'_>) -> Read {
    let Some(copy) = open_copy(db)? else {
        return Ok(Vec::new());
    };
    if !tables(&copy.conn, &["sessions", "messages"]) {
        return Err(Unreadable);
    }
    let limit = q.want() as i64;
    let sql = |filters: &str| {
        format!(
            "SELECT s.id, s.name, s.description, s.updated_at, \
               (SELECT count(*) FROM messages m WHERE m.session_id = s.id), \
               (SELECT m.content_json FROM messages m WHERE m.session_id = s.id AND m.role = 'user' ORDER BY m.id LIMIT 1) \
             FROM sessions s \
             WHERE s.working_dir = ?1 {filters} \
               AND (?3 IS NULL OR s.id = ?3) \
               AND EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id AND m.role = 'user') \
             ORDER BY s.updated_at DESC LIMIT ?2"
        )
    };
    let sqls = [
        sql("AND s.session_type = 'user' AND s.archived_at IS NULL"),
        sql("AND s.session_type = 'user'"),
        sql(""),
    ];
    Ok(rows(&copy.conn, &sqls, &[&cwd, &limit, &q.id])?
        .into_iter()
        .filter_map(|r| {
            let name = text(r.get(1)).filter(|n| !n.trim().eq_ignore_ascii_case("new session"));
            let prompt = text(r.get(5))
                .and_then(|j| serde_json::from_str::<Value>(&j).ok())
                .and_then(|v| content_text(&v))
                .and_then(|t| prompt_title(&t));
            Some(AgentSession {
                id: text(r.first())?,
                title: title_of(&[
                    name.as_deref(),
                    text(r.get(2)).as_deref(),
                    prompt.as_deref(),
                ]),
                updated_ms: time(r.get(3)),
                messages: int(r.get(4)).and_then(|n| u32::try_from(n).ok()),
            })
        })
        .collect())
}

/// Crush: `sessions` rows (top-level, with messages) of the store in the
/// project clone (the cwd). Not verified against a live store.
fn crush(db: &Path, q: Query<'_>) -> Read {
    let Some(copy) = open_copy(db)? else {
        return Ok(Vec::new());
    };
    if !tables(&copy.conn, &["sessions"]) {
        return Err(Unreadable);
    }
    let limit = q.want() as i64;
    let sql = |parent: &str| {
        format!(
            "SELECT id, title, updated_at, message_count FROM sessions \
             WHERE message_count > 0 {parent} AND (?2 IS NULL OR id = ?2) \
             ORDER BY updated_at DESC LIMIT ?1"
        )
    };
    let sqls = [sql("AND parent_session_id IS NULL"), sql("")];
    Ok(rows(&copy.conn, &sqls, &[&limit, &q.id])?
        .into_iter()
        .filter_map(|r| {
            Some(AgentSession {
                id: text(r.first())?,
                title: title_of(&[text(r.get(1)).as_deref()]),
                updated_ms: time(r.get(2)),
                messages: int(r.get(3)).and_then(|n| u32::try_from(n).ok()),
            })
        })
        .collect())
}

/// Decode a Cursor `meta` value: hex-encoded JSON, or JSON as it is.
fn cursor_meta(value: &str) -> Option<Value> {
    let v = value.trim();
    let hex =
        v.len().is_multiple_of(2) && !v.is_empty() && v.bytes().all(|b| b.is_ascii_hexdigit());
    if hex {
        let bytes: Option<Vec<u8>> = (0..v.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&v[i..i + 2], 16).ok())
            .collect();
        if let Some(parsed) = bytes.and_then(|b| serde_json::from_slice(&b).ok()) {
            return Some(parsed);
        }
    }
    serde_json::from_str(v).ok()
}

/// Cursor: one folder per chat (its id) with a `store.db` (`meta`, `blobs`):
/// a chat without a blob is empty; the title from `meta` (best effort; not
/// verified against a live store).
fn cursor(dir: &Path, q: Query<'_>) -> Located {
    let chats: Vec<PathBuf> = match q.id {
        Some(id) => vec![dir.join(id)],
        None => std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect(),
    };
    let updated = |p: &Path| {
        ["store.db", "store.db-wal"]
            .iter()
            .map(|f| mtime_ms(&p.join(f)))
            .max()
            .unwrap_or(0)
    };
    let mut chats: Vec<PathBuf> = chats
        .into_iter()
        .filter(|p| regular(&p.join("store.db")))
        .collect();
    chats.sort_by_key(|p| std::cmp::Reverse(updated(p)));
    collect(chats, q, |chat| {
        let Some(id) = chat.file_name().and_then(|n| n.to_str()) else {
            return Parsed::Skip;
        };
        let Ok(Some(copy)) = open_copy(&chat.join("store.db")) else {
            return Parsed::Unknown;
        };
        if !tables(&copy.conn, &["meta", "blobs"]) {
            return Parsed::Unknown;
        }
        let Ok(blobs) = copy
            .conn
            .query_row("SELECT count(*) FROM blobs", [], |r| r.get::<_, i64>(0))
        else {
            return Parsed::Unknown;
        };
        if blobs == 0 {
            return Parsed::Empty;
        }
        let name = rows(&copy.conn, &["SELECT value FROM meta".to_string()], &[])
            .unwrap_or_default()
            .into_iter()
            .find_map(|r| {
                let raw = match r.first()? {
                    SqlValue::Text(s) => s.clone(),
                    SqlValue::Blob(b) => String::from_utf8_lossy(b).into_owned(),
                    _ => return None,
                };
                cursor_meta(&raw)?.get("name")?.as_str().map(str::to_string)
            });
        Parsed::Session(AgentSession {
            id: id.to_string(),
            title: title_of(&[name.as_deref()]),
            updated_ms: updated(chat),
            messages: None,
        })
    })
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
