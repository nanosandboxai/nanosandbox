//! The saved conversations of a pane's agent, for the pane's conversation
//! picker (*Conversations*) and resume by id ([`crate::resume`]).
//!
//! [`list_sessions`] reads the agent's own store in the sandbox's state
//! folder (or the project clone, Crush) and lists the conversations of the
//! sandbox's working folder, newest first, at most [`MAX_SESSIONS`]. A
//! conversation without a user message (an agent started and left, an
//! aborted start) is not listed: there is nothing to go back to. Titles are
//! the agent's own title, else the first user prompt on one line
//! ([`TITLE_CHARS`] at most), else [`UNTITLED`]. Titles are user text: they
//! are returned to the WebView only, never logged.
//!
//! | agent | store | id | title | verified |
//! |---|---|---|---|---|
//! | claude, oh-my-claude | `state/.claude/projects/<cwd key>/<id>.jsonl` | file stem | `custom-title`, `ai-title`, `summary`, first prompt | yes |
//! | gemini | `state/.gemini/tmp/<slug>/chats/session-*.jsonl` (`.json`) with `.project_root` = cwd | `sessionId` | `summary`, first prompt (not `<session_context>`) | yes (`.json`: best effort) |
//! | oh-my-openagent | `state/.omo/agent/sessions/<omo key>/<ts>_<id>.jsonl` | first line `id` | `session_info` name, first prompt | store yes, user lines best effort |
//! | opencode | `state/.local_share_opencode/opencode.db` `session_v2` (`directory` = cwd, no parent) | `id` | `title` | yes |
//! | goose | `state/.local_share_goose/sessions/sessions.db` `sessions` (`working_dir` = cwd, `session_type` user) | `id` | `name`, `description`, first prompt | yes |
//! | codex, oh-my-codex | `state/.codex/sessions/**/rollout-*.jsonl` (meta `cwd`) | meta `payload.id` | `session_index.jsonl` name, first prompt | no (best effort) |
//! | cursor | `state/.cursor/chats/<md5(cwd)>/<chat id>/store.db` | folder name | `meta` name | no (best effort) |
//! | crush | `<project clone>/.crush/crush.db` `sessions` | `id` | `title` | no (best effort) |
//! | aider | none | | | |
//!
//! SQLite stores are opened read-only (never written), with a short busy
//! timeout; a missing table or column gives an empty list, never an error.

use std::io::{BufRead, BufReader, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OpenFlags};
use serde::Serialize;
use serde_json::Value;
use ts_rs::TS;

use crate::resume::{
    claude_project_key, files, md5_hex, newest_first, omo_session_key, peek, rollout_in, workdir,
};

/// The most conversations listed.
pub const MAX_SESSIONS: usize = 200;
/// The most conversation files looked at.
const MAX_FILES: usize = 400;
/// How much of one conversation file is read.
const MAX_FILE_BYTES: u64 = 8 * 1024 * 1024;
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
    /// When it last changed (epoch ms).
    #[ts(type = "number")]
    pub updated_ms: i64,
    /// Its messages (user and agent), when the store says.
    pub messages: Option<u32>,
}

/// Returned by `pane_sessions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct SessionList {
    /// Newest first.
    pub sessions: Vec<AgentSession>,
    /// The conversation the pane's agent runs, best effort: the one it
    /// resumed, else the newest once it continued or started one.
    pub current: Option<String>,
    /// The pane's agent can resume a conversation by id
    /// ([`crate::resume::can_resume_by_id`]); `false`: nothing is listed.
    pub supported: bool,
}

/// Whether `id` is a session id resume by id accepts: 1–128 of
/// `A-Z a-z 0-9 _ . -`.
pub fn valid_session_id(id: &str) -> bool {
    (1..=128).contains(&id.len())
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'.' | b'-'))
}

/// How much a reader reads.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Depth {
    /// Every conversation (up to [`MAX_SESSIONS`]), with its title and count.
    Full,
    /// Only whether there is one: stop at the first.
    Any,
}

impl Depth {
    fn want(self) -> usize {
        match self {
            Depth::Full => MAX_SESSIONS,
            Depth::Any => 1,
        }
    }
}

/// The saved conversations of `agent` (its `/add` name) in the working
/// folder of the sandbox at `sandbox_dir`, newest first. `clone_dir`: the
/// folder mounted at the workdir (Crush keeps its store there).
pub fn list_sessions(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
) -> Vec<AgentSession> {
    let mut out = read(agent, sandbox_dir, clone_dir, Depth::Full);
    out.sort_by(|a, b| {
        b.updated_ms
            .cmp(&a.updated_ms)
            .then_with(|| a.id.cmp(&b.id))
    });
    out.truncate(MAX_SESSIONS);
    out
}

/// Whether [`list_sessions`] would list anything (stops at the first).
pub fn any_session(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> bool {
    !read(agent, sandbox_dir, clone_dir, Depth::Any).is_empty()
}

fn read(
    agent: &str,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
    depth: Depth,
) -> Vec<AgentSession> {
    let state = sandbox_dir.join("state");
    let cwd = workdir(sandbox_dir);
    let mut out = match agent {
        "claude" | "oh-my-claude" => claude(
            &state
                .join(".claude/projects")
                .join(claude_project_key(&cwd)),
            depth,
        ),
        "codex" | "oh-my-codex" => codex(&state.join(".codex"), &cwd, depth),
        "gemini" => gemini(&state.join(".gemini/tmp"), &cwd, depth),
        "oh-my-openagent" => omo(
            &state
                .join(".omo/agent/sessions")
                .join(omo_session_key(&cwd)),
            &cwd,
            depth,
        ),
        "opencode" => opencode(
            &state.join(".local_share_opencode/opencode.db"),
            &cwd,
            depth,
        ),
        "goose" => goose(
            &state.join(".local_share_goose/sessions/sessions.db"),
            &cwd,
            depth,
        ),
        "cursor" => cursor(
            &state.join(".cursor/chats").join(md5_hex(cwd.as_bytes())),
            depth,
        ),
        "crush" => clone_dir
            .map(|c| crush(&c.join(".crush/crush.db"), depth))
            .unwrap_or_default(),
        _ => Vec::new(),
    };
    // Only ids resume by id accepts.
    out.retain(|s| valid_session_id(&s.id));
    out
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

/// The JSON lines of `path` (at most [`MAX_FILE_BYTES`]); lines that do not
/// parse are skipped.
fn jsonl(path: &Path) -> impl Iterator<Item = Value> {
    std::fs::File::open(path)
        .ok()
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
    std::fs::metadata(path)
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

/// The parsed conversations of `candidates` (newest first), stopping once
/// `depth` has enough.
fn collect(
    candidates: Vec<PathBuf>,
    depth: Depth,
    parse: impl Fn(&Path) -> Option<AgentSession>,
) -> Vec<AgentSession> {
    let mut out = Vec::new();
    for path in candidates.into_iter().take(MAX_FILES) {
        if let Some(s) = parse(&path) {
            out.push(s);
            if out.len() >= depth.want() {
                break;
            }
        }
    }
    out
}

fn count(n: usize) -> Option<u32> {
    u32::try_from(n).ok()
}

// ---- JSONL stores ---------------------------------------------------------

/// Claude Code (and Oh My Claude): one transcript per conversation.
fn claude(dir: &Path, depth: Depth) -> Vec<AgentSession> {
    let mut found = Vec::new();
    files(dir, 0, &|n| n.ends_with(".jsonl"), &mut found);
    collect(newest_first(found), depth, |path| {
        let id = path.file_stem()?.to_str()?.to_string();
        let (mut custom, mut ai, mut summary, mut prompt) = (None, None, None, None);
        let mut users = 0usize;
        let mut assistants = std::collections::HashSet::new();
        let mut assistant_lines = 0usize;
        for line in jsonl(path) {
            let get = |k: &str| line.get(k).and_then(Value::as_str).map(str::to_string);
            match line.get("type").and_then(Value::as_str) {
                Some("user") => {
                    if line.get("isMeta").and_then(Value::as_bool) == Some(true) {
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
                    if depth == Depth::Any {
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
            return None;
        }
        let replies = if assistants.is_empty() {
            assistant_lines
        } else {
            assistants.len()
        };
        Some(AgentSession {
            id,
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

/// The first string value of `key` in the first line of `text` (a long
/// line need not be read whole: see [`rollout_in`]).
fn first_line_field(text: &str, key: &str) -> Option<String> {
    let first = text.lines().next()?;
    let pat = format!("\"{key}\"");
    let i = first.find(&pat)?;
    let rest = first[i + pat.len()..].trim_start().strip_prefix(':')?;
    crate::resume::json_string(rest.trim_start().strip_prefix('"')?)
}

/// Codex (and Oh My Codex): one rollout per conversation, its first line the
/// session meta. Not verified against a live store: read defensively.
fn codex(root: &Path, cwd: &str, depth: Depth) -> Vec<AgentSession> {
    let mut found = Vec::new();
    let pick = |n: &str| n.starts_with("rollout-") && n.ends_with(".jsonl");
    files(&root.join("sessions"), 4, &pick, &mut found);
    // Names carry the time (rollout-YYYY-MM-DDThh-mm-ss-…): newest first.
    found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    // Thread names (`session_index.jsonl`, newer Codex): the last one wins.
    let names: std::collections::HashMap<String, String> = if depth == Depth::Full {
        jsonl(&root.join("session_index.jsonl"))
            .filter_map(|l| {
                let id = l.get("id")?.as_str()?.to_string();
                let name = l.get("thread_name")?.as_str()?.to_string();
                Some((id, name))
            })
            .collect()
    } else {
        Default::default()
    };
    collect(found, depth, |path| {
        let head = peek(path);
        if !rollout_in(&head, cwd) {
            return None;
        }
        let id = first_line_field(&head, "id")?;
        let (mut events, mut items) = (Vec::new(), Vec::new());
        let (mut event_replies, mut item_replies) = (0usize, 0usize);
        for line in jsonl(path) {
            let Some(p) = line.get("payload") else {
                continue;
            };
            let ptype = p.get("type").and_then(Value::as_str);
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
            if depth == Depth::Any && (!events.is_empty() || !items.is_empty()) {
                break;
            }
        }
        let (prompts, replies) = if events.is_empty() {
            (items, item_replies)
        } else {
            (events, event_replies)
        };
        if prompts.is_empty() {
            return None;
        }
        let prompt = prompts.iter().find_map(|t| prompt_title(t));
        Some(AgentSession {
            title: title_of(&[names.get(&id).map(String::as_str), prompt.as_deref()]),
            id,
            updated_ms: mtime_ms(path),
            messages: count(prompts.len() + replies),
        })
    })
}

/// Gemini CLI: a project folder (its `.project_root` the cwd) with one chat
/// file per conversation: JSONL (first line the metadata, `$set` updates),
/// or one JSON object (older versions, best effort).
fn gemini(tmp: &Path, cwd: &str, depth: Depth) -> Vec<AgentSession> {
    let mut found = Vec::new();
    for entry in std::fs::read_dir(tmp).into_iter().flatten().flatten() {
        let dir = entry.path();
        let is_cwd =
            std::fs::read_to_string(dir.join(".project_root")).is_ok_and(|root| root.trim() == cwd);
        if is_cwd {
            let pick = |n: &str| n.ends_with(".jsonl") || n.ends_with(".json");
            files(&dir.join("chats"), 0, &pick, &mut found);
        }
    }
    collect(newest_first(found), depth, |path| {
        let lines: Box<dyn Iterator<Item = Value>> =
            if path.extension().and_then(|e| e.to_str()) == Some("json") {
                let whole: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
                let mut head = whole.clone();
                if let Some(o) = head.as_object_mut() {
                    o.remove("messages");
                }
                let messages = whole
                    .get("messages")
                    .and_then(Value::as_array)
                    .cloned()
                    .unwrap_or_default();
                Box::new(std::iter::once(head).chain(messages))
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
                    if depth == Depth::Any && id.is_some() {
                        break;
                    }
                }
                Some("gemini" | "model") => replies += 1,
                _ => {}
            }
        }
        if users == 0 {
            return None;
        }
        Some(AgentSession {
            id: id?,
            title: title_of(&[summary.as_deref(), prompt.as_deref()]),
            updated_ms: updated.unwrap_or_else(|| mtime_ms(path)),
            messages: count(users + replies),
        })
    })
}

/// Oh My OpenAgent: one JSONL per conversation, its first line
/// `{"type":"session","id",…,"cwd"}`; messages are `{"type":"message",
/// "message":{"role",…}}` (best effort: not seen with a user message live).
fn omo(dir: &Path, cwd: &str, depth: Depth) -> Vec<AgentSession> {
    let mut found = Vec::new();
    files(dir, 0, &|n| n.ends_with(".jsonl"), &mut found);
    collect(newest_first(found), depth, |path| {
        let (mut id, mut name, mut prompt) = (None, None, None);
        let (mut users, mut replies) = (0usize, 0usize);
        for (i, line) in jsonl(path).enumerate() {
            let ltype = line.get("type").and_then(Value::as_str);
            if i == 0 {
                if ltype != Some("session") {
                    return None;
                }
                if line
                    .get("cwd")
                    .and_then(Value::as_str)
                    .is_some_and(|c| c != cwd)
                {
                    return None;
                }
                id = line.get("id").and_then(Value::as_str).map(str::to_string);
                continue;
            }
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
                            if depth == Depth::Any {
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
        if users == 0 {
            return None;
        }
        Some(AgentSession {
            id: id?,
            title: title_of(&[name.as_deref(), prompt.as_deref()]),
            updated_ms: mtime_ms(path),
            messages: count(users + replies),
        })
    })
}

// ---- SQLite stores --------------------------------------------------------

/// `path` opened read-only (never written), with a short busy timeout.
fn open_db(path: &Path) -> Option<Connection> {
    if !path.is_file() {
        return None;
    }
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )
    .ok()?;
    conn.busy_timeout(Duration::from_millis(200)).ok()?;
    Some(conn)
}

/// The rows of the first of `sqls` that runs (later ones are fallbacks for
/// older schemas), each as its column values; empty when none runs.
fn rows(conn: &Connection, sqls: &[String], params: &[&dyn rusqlite::ToSql]) -> Vec<Vec<SqlValue>> {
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
            return out;
        }
    }
    Vec::new()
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
fn opencode(db: &Path, cwd: &str, depth: Depth) -> Vec<AgentSession> {
    let Some(conn) = open_db(db) else {
        return Vec::new();
    };
    let limit = depth.want() as i64;
    let counted = |archived: &str| {
        format!(
            "SELECT s.id, s.title, s.time_updated, \
               (SELECT count(*) FROM session_message m WHERE m.session_id = s.id AND m.type IN ('user', 'assistant')) \
             FROM session_v2 s \
             WHERE s.directory = ?1 AND s.parent_id IS NULL {archived} \
               AND EXISTS (SELECT 1 FROM session_message m WHERE m.session_id = s.id AND m.type = 'user') \
             ORDER BY s.time_updated DESC LIMIT ?2"
        )
    };
    let sqls = [counted("AND s.time_archived IS NULL"), counted("")];
    rows(&conn, &sqls, &[&cwd, &limit])
        .into_iter()
        .filter_map(|r| {
            Some(AgentSession {
                id: text(r.first())?,
                title: title_of(&[text(r.get(1)).as_deref()]),
                updated_ms: time(r.get(2)),
                messages: int(r.get(3)).and_then(|n| u32::try_from(n).ok()),
            })
        })
        .collect()
}

/// Goose: `sessions` rows of the cwd (user sessions) with a user message
/// in `messages`. Its default name ("New session") is not a title.
fn goose(db: &Path, cwd: &str, depth: Depth) -> Vec<AgentSession> {
    let Some(conn) = open_db(db) else {
        return Vec::new();
    };
    let limit = depth.want() as i64;
    let sql = |filters: &str| {
        format!(
            "SELECT s.id, s.name, s.description, s.updated_at, \
               (SELECT count(*) FROM messages m WHERE m.session_id = s.id), \
               (SELECT m.content_json FROM messages m WHERE m.session_id = s.id AND m.role = 'user' ORDER BY m.id LIMIT 1) \
             FROM sessions s \
             WHERE s.working_dir = ?1 {filters} \
               AND EXISTS (SELECT 1 FROM messages m WHERE m.session_id = s.id AND m.role = 'user') \
             ORDER BY s.updated_at DESC LIMIT ?2"
        )
    };
    let sqls = [
        sql("AND s.session_type = 'user' AND s.archived_at IS NULL"),
        sql("AND s.session_type = 'user'"),
        sql(""),
    ];
    rows(&conn, &sqls, &[&cwd, &limit])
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
        .collect()
}

/// Crush: `sessions` rows (top-level, with messages) of the store in the
/// project clone (the cwd). Not verified against a live store.
fn crush(db: &Path, depth: Depth) -> Vec<AgentSession> {
    let Some(conn) = open_db(db) else {
        return Vec::new();
    };
    let limit = depth.want() as i64;
    let sqls = [
        "SELECT id, title, updated_at, message_count FROM sessions \
         WHERE parent_session_id IS NULL AND message_count > 0 \
         ORDER BY updated_at DESC LIMIT ?1"
            .to_string(),
        "SELECT id, title, updated_at, message_count FROM sessions \
         WHERE message_count > 0 ORDER BY updated_at DESC LIMIT ?1"
            .to_string(),
    ];
    rows(&conn, &sqls, &[&limit])
        .into_iter()
        .filter_map(|r| {
            Some(AgentSession {
                id: text(r.first())?,
                title: title_of(&[text(r.get(1)).as_deref()]),
                updated_ms: time(r.get(2)),
                messages: int(r.get(3)).and_then(|n| u32::try_from(n).ok()),
            })
        })
        .collect()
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

/// Cursor: one folder per chat (its id) with a `store.db`; the title from
/// its `meta` table (best effort; not verified against a live store).
fn cursor(dir: &Path, depth: Depth) -> Vec<AgentSession> {
    let mut chats: Vec<PathBuf> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.join("store.db").is_file())
        .collect();
    let updated = |p: &Path| {
        ["store.db", "store.db-wal"]
            .iter()
            .map(|f| mtime_ms(&p.join(f)))
            .max()
            .unwrap_or(0)
    };
    chats.sort_by_key(|p| std::cmp::Reverse(updated(p)));
    collect(chats, depth, |chat| {
        let id = chat.file_name()?.to_str()?.to_string();
        let name = if depth == Depth::Full {
            open_db(&chat.join("store.db")).and_then(|conn| {
                let sqls = ["SELECT value FROM meta".to_string()];
                rows(&conn, &sqls, &[]).into_iter().find_map(|r| {
                    let raw = match r.first()? {
                        SqlValue::Text(s) => s.clone(),
                        SqlValue::Blob(b) => String::from_utf8_lossy(b).into_owned(),
                        _ => return None,
                    };
                    cursor_meta(&raw)?.get("name")?.as_str().map(str::to_string)
                })
            })
        } else {
            None
        };
        Some(AgentSession {
            id,
            title: title_of(&[name.as_deref()]),
            updated_ms: updated(chat),
            messages: None,
        })
    })
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
