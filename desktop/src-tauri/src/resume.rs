//! Agent conversation resume for terminal panes.
//!
//! A pane runs the command saved once in `<sandbox>/desktop-pane.json`, so
//! without this every open (Start, Restart, Recreate, a reconnect, a pane
//! restored after a relaunch) would start the agent on a new conversation
//! although its last one is still on disk. At `pty_open`, when the pane's
//! agent has a conversation saved ([`has_conversation`]: one the
//! conversation picker lists, [`crate::sessions`]), its command gets the
//! agent's own "continue the latest conversation" flag ([`resume_args`]).
//! The flags are added only with a detected conversation: several agents
//! exit when there is none to continue (Claude Code, Goose, Cursor, Oh My
//! Claude). A conversation chosen in the picker is opened by id instead
//! ([`resume_by_id_command`], checked by [`resume_by_id`]).
//!
//! | agent | continue flag | resume-by-id flag | store |
//! |---|---|---|---|
//! | claude | `--continue` | `--resume <id>` | `state/.claude/projects/<cwd key>/*.jsonl` |
//! | codex | `resume --last` (subcommand) | `resume <id>` | `state/.codex/sessions/**/rollout-*.jsonl` |
//! | gemini | `--resume latest` | `--resume <id>` | `state/.gemini/tmp/*/chats/*` |
//! | opencode | `--continue` | `--session <id>` | `state/.local_share_opencode/opencode.db` |
//! | goose | `session --resume` (in-guest check) | `session --resume --session-id <id>` | `state/.local_share_goose/sessions/sessions.db` |
//! | cursor | `--continue` | `--resume <id>` | `state/.cursor/chats/<md5(cwd)>/*` |
//! | crush | `--continue` | `--session <id>` | `<project clone>/.crush/crush.db` |
//! | oh-my-openagent | `-c` | `--session <id>` | `state/.omo/agent/sessions/*/*.jsonl` |
//! | oh-my-codex | `resume <newest id>` after `--direct` | `resume <id>` after `--direct` | as codex |
//! | oh-my-claude | `launch --continue` | `launch --resume <id>` | as claude |
//! | aider | none (no real session) | none | |
//!
//! The cwd is the sandbox's `workdir` (`config.json`, default the guest
//! home); the project clone is the host folder mounted there
//! (`deploy.json`). Pure apart from reading those files.

use std::path::{Path, PathBuf};

use crate::commands::pty::PaneCommand;

/// The guest folder the agent runs in: `config.json`'s `workdir`, else the
/// guest home.
pub fn workdir(sandbox_dir: &Path) -> String {
    std::fs::read(sandbox_dir.join("config.json"))
        .ok()
        .and_then(|b| serde_json::from_slice::<serde_json::Value>(&b).ok())
        .and_then(|v| v.get("workdir")?.as_str().map(str::to_string))
        .filter(|w| !w.is_empty())
        .unwrap_or_else(|| sandbox::deploy::GUEST_HOME.to_string())
}

/// The host folder mounted at the agent's workdir (the project clone, or
/// a folder-mode pane's folder), from the supervisor's `deploy.json`.
pub fn clone_dir(sandbox_dir: &Path) -> Option<PathBuf> {
    let cwd = workdir(sandbox_dir);
    let deploy: serde_json::Value =
        serde_json::from_slice(&std::fs::read(sandbox_dir.join("deploy.json")).ok()?).ok()?;
    let mounts: Vec<serde_json::Value> =
        serde_json::from_str(deploy.get("extra_mounts_json")?.as_str()?).ok()?;
    mounts.iter().find_map(|m| {
        (m.get("target")?.as_str()? == cwd)
            .then(|| m.get("host_path")?.as_str().map(PathBuf::from))
            .flatten()
    })
}

/// Claude Code's project key for `cwd`: every non-alphanumeric character
/// becomes `-` (`/home/developer` → `-home-developer`).
pub fn claude_project_key(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

/// The files under `dir` (at most `depth` folders down) accepted by `pick`.
pub(crate) fn files(dir: &Path, depth: usize, pick: &dyn Fn(&str) -> bool, out: &mut Vec<PathBuf>) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() && pick(&entry.file_name().to_string_lossy()) {
            out.push(entry.path());
        } else if kind.is_dir() && depth > 0 {
            files(&entry.path(), depth - 1, pick, out);
        }
    }
}

/// How much of a conversation file is read to judge it.
const PEEK_BYTES: u64 = 64 * 1024;

/// The first [`PEEK_BYTES`] of `path` (lossy UTF-8; empty when unreadable).
pub(crate) fn peek(path: &Path) -> String {
    use std::io::Read;
    let mut buf = Vec::new();
    if let Ok(f) = std::fs::File::open(path) {
        let _ = f.take(PEEK_BYTES).read_to_end(&mut buf);
    }
    String::from_utf8_lossy(&buf).into_owned()
}

/// `paths` newest first (by modification time).
pub(crate) fn newest_first(mut paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mtime = |p: &PathBuf| std::fs::metadata(p).and_then(|m| m.modified()).ok();
    paths.sort_by_key(|p| std::cmp::Reverse(mtime(p)));
    paths
}

/// Whether a Codex rollout was recorded in `cwd`: its first line is the
/// session meta (`{"type":"session_meta","payload":{"cwd":…,…}}`);
/// `resume --last` picks only sessions of the current folder. The meta can
/// be longer than what is read (long instructions), so the `"cwd"` field is
/// looked for in the text read rather than the line parsed whole.
pub(crate) fn rollout_in(text: &str, cwd: &str) -> bool {
    let first = text.lines().next().unwrap_or("");
    let mut rest = first;
    while let Some(i) = rest.find("\"cwd\"") {
        rest = &rest[i + 5..];
        let value = rest
            .trim_start()
            .strip_prefix(':')
            .map(str::trim_start)
            .and_then(|v| v.strip_prefix('"'))
            .and_then(json_string);
        if value.as_deref() == Some(cwd) {
            return true;
        }
    }
    false
}

/// The JSON string starting at `s` (just after its opening quote),
/// unescaped; `None` when it is cut off or malformed.
pub(crate) fn json_string(s: &str) -> Option<String> {
    let mut out = String::new();
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => return Some(out),
            '\\' => match chars.next()? {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                'b' => out.push('\u{8}'),
                'f' => out.push('\u{c}'),
                'u' => {
                    let hex: String = chars.by_ref().take(4).collect();
                    out.push(char::from_u32(u32::from_str_radix(&hex, 16).ok()?)?);
                }
                other => out.push(other),
            },
            c => out.push(c),
        }
    }
    None
}

/// Whether an open that adds the continue flag surely continues a
/// conversation. Goose's wrapper decides in the guest (it may start
/// fresh), so its open only *may* continue (`PtyHandle.resume_uncertain`).
pub fn resume_is_certain(agent: &str) -> bool {
    agent != "goose"
}

/// Oh My OpenAgent's sessions folder name for `cwd` (its session manager:
/// the leading separator dropped, `/`, `\\` and `:` as `-`, between `--`).
pub fn omo_session_key(cwd: &str) -> String {
    let trimmed = cwd.strip_prefix(['/', '\\']).unwrap_or(cwd);
    format!("--{}--", trimmed.replace(['/', '\\', ':'], "-"))
}

/// Whether the agent `agent` (its `/add` name) of the sandbox at
/// `sandbox_dir` has a conversation to continue in its working folder:
/// one the conversation picker lists ([`crate::sessions::any_session`]: of
/// this folder, with a user message). When its reader can't tell (an
/// unreadable store, a format it does not recognise), the existence check
/// it had before the readers decides ([`store_exists`]), so continuing
/// never regresses. `clone_dir`: the folder mounted at its workdir (crush
/// keeps its store there). Goose's store is only a hint: its wrapper asks
/// goose itself ([`continue_command`]), so its file is enough.
pub fn has_conversation(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> bool {
    match agent {
        "goose" => sandbox_dir
            .join("state/.local_share_goose/sessions/sessions.db")
            .is_file(),
        _ => crate::sessions::any_session(agent, sandbox_dir, clone_dir)
            .unwrap_or_else(|_| store_exists(agent, sandbox_dir, clone_dir)),
    }
}

/// How much of a conversation file [`store_exists`] reads.
const EXISTS_FILES: usize = 20;

/// The existence check continue used before the session readers: a store
/// (file, folder or a rollout of this folder) is there. Used only when a
/// reader answers [`crate::sessions::Unreadable`].
pub fn store_exists(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> bool {
    let state = sandbox_dir.join("state");
    let cwd = workdir(sandbox_dir);
    let mut found = Vec::new();
    let non_empty = |dir: &Path| std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some());
    match agent {
        "codex" | "oh-my-codex" => {
            let pick = |n: &str| n.starts_with("rollout-") && n.ends_with(".jsonl");
            files(&state.join(".codex/sessions"), 4, &pick, &mut found);
            found.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
            found
                .iter()
                .take(EXISTS_FILES)
                .any(|p| rollout_in(&peek(p), &cwd))
        }
        "opencode" => state.join(".local_share_opencode/opencode.db").is_file(),
        "cursor" => non_empty(&state.join(".cursor/chats").join(md5_hex(cwd.as_bytes()))),
        "crush" => clone_dir.is_some_and(|c| c.join(".crush/crush.db").is_file()),
        "oh-my-openagent" => {
            let dir = state
                .join(".omo/agent/sessions")
                .join(omo_session_key(&cwd));
            files(&dir, 0, &|n| n.ends_with(".jsonl"), &mut found);
            !found.is_empty()
        }
        // Claude and Gemini are read whole (never unreadable).
        _ => false,
    }
}

/// Insert `extra` into `args` at `at`.
fn with(cmd: &PaneCommand, at: usize, extra: &[&str]) -> PaneCommand {
    let mut args = cmd.args.clone();
    args.splice(at..at, extra.iter().map(|s| s.to_string()));
    PaneCommand {
        program: cmd.program.clone(),
        args,
    }
}

/// The program's file name (`/usr/bin/claude` → `claude`).
fn program(cmd: &PaneCommand) -> &str {
    Path::new(&cmd.program)
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or(&cmd.program)
}

/// `cmd` with the agent's continue-the-latest-conversation flag inserted
/// where that agent takes it, without looking at the disk. `None` for an
/// agent with no such flag (aider), a command that is not that agent's
/// interactive pane command (a custom `sandbox.command`, a shell), or one
/// that already resumes.
pub fn continue_command(agent: &str, cmd: &PaneCommand) -> Option<PaneCommand> {
    let a = &cmd.args;
    let prog = program(cmd);
    let has = |flag: &str| a.iter().any(|x| x == flag);
    match (agent, prog) {
        ("claude", "claude") if !has("--continue") && !has("-c") && !has("--resume") => {
            Some(with(cmd, 0, &["--continue"]))
        }
        ("gemini", "gemini") if !has("--resume") && !has("-r") => {
            Some(with(cmd, 0, &["--resume", "latest"]))
        }
        ("opencode", "opencode") if a.first().is_none_or(|x| x.starts_with('-')) => {
            (!has("--continue") && !has("-c")).then(|| with(cmd, 0, &["--continue"]))
        }
        ("cursor", "cursor-agent") if !has("--continue") && !has("--resume") => {
            Some(with(cmd, 0, &["--continue"]))
        }
        ("crush", "crush") if a.first().is_none_or(|x| x.starts_with('-')) => {
            (!has("--continue") && !has("-C")).then(|| with(cmd, 0, &["--continue"]))
        }
        ("oh-my-openagent", "omo") if !has("-c") && !has("--continue") && !has("-p") => {
            Some(with(cmd, 0, &["-c"]))
        }
        ("oh-my-claude", "omc") if a.first().map(String::as_str) == Some("launch") => {
            (!has("--continue") && !has("--resume")).then(|| with(cmd, 1, &["--continue"]))
        }
        // `omx --direct …`: omx drops `--direct` and passes the rest to
        // codex, so `resume --last` goes right after it.
        ("oh-my-codex", "omx") if !has("resume") => match a.iter().position(|x| x == "--direct") {
            Some(i) => Some(with(cmd, i + 1, &["resume", "--last"])),
            None => a
                .first()
                .is_none_or(|x| x.starts_with('-'))
                .then(|| with(cmd, 0, &["resume", "--last"])),
        },
        // `sh -c <no-ps wrapper> sh codex …`: the subcommand goes right
        // after `codex`; the wrapper still appends `--no-daemon` last.
        ("codex", "sh") if !has("resume") => (a.len() >= 4 && a[0] == "-c" && a[3] == "codex")
            .then(|| with(cmd, 4, &["resume", "--last"])),
        ("codex", "codex") if !has("resume") && a.first().is_none_or(|x| x.starts_with('-')) => {
            Some(with(cmd, 0, &["resume", "--last"]))
        }
        // `sh -c <configure script> sh goose session`: the script first
        // asks goose whether it has a user session ([`GOOSE_RESUME_CHECK`])
        // and only then adds `--resume`, which exits when there is none.
        ("goose", "sh") if !has("--resume") => {
            let wrapped = a.len() == 5
                && a[0] == "-c"
                && a[3] == "goose"
                && a[4] == "session"
                && !a[1].starts_with(GOOSE_RESUME_CHECK);
            wrapped.then(|| {
                let mut args = a.clone();
                args[1] = format!("{GOOSE_RESUME_CHECK} {}", a[1]);
                PaneCommand {
                    program: cmd.program.clone(),
                    args,
                }
            })
        }
        ("goose", "goose") if a.len() == 1 && a[0] == "session" => Some(PaneCommand {
            program: "sh".into(),
            args: vec![
                "-c".into(),
                format!("{GOOSE_RESUME_CHECK} exec \"$@\""),
                "sh".into(),
                cmd.program.clone(),
                "session".into(),
            ],
        }),
        _ => None,
    }
}

/// The start of goose's resume-capable wrapper script (`"$@"` is `goose
/// session`): `--resume` only when goose lists a user session. goose
/// 1.57's `session list --format json` prints `"session_type":"user"` for
/// one, compact (`serde_json::to_string`); spacing is tolerated anyway. Its
/// `--resume` picks the newest user session and exits when there is none.
pub const GOOSE_RESUME_CHECK: &str = "if goose session list --format json 2>/dev/null | grep -Eq '\"session_type\"[[:space:]]*:[[:space:]]*\"user\"'; then set -- \"$@\" --resume; fi;";

/// `cmd` with the agent's "resume this conversation" flag and `id`
/// inserted where [`continue_command`] puts its continue flag, without
/// looking at the disk or at `id` ([`resume_by_id`] checks both). `None`
/// for an agent with no such flag (aider), a command that is not that
/// agent's interactive pane command, or one that already resumes.
pub fn resume_by_id_command(agent: &str, cmd: &PaneCommand, id: &str) -> Option<PaneCommand> {
    let a = &cmd.args;
    let prog = program(cmd);
    let has = |flag: &str| a.iter().any(|x| x == flag);
    let first_is_flag = a.first().is_none_or(|x| x.starts_with('-'));
    match (agent, prog) {
        ("claude", "claude")
            if !has("--continue") && !has("-c") && !has("--resume") && !has("-r") =>
        {
            Some(with(cmd, 0, &["--resume", id]))
        }
        ("gemini", "gemini") if !has("--resume") && !has("-r") => {
            Some(with(cmd, 0, &["--resume", id]))
        }
        ("opencode", "opencode") if first_is_flag => {
            (!has("--continue") && !has("-c") && !has("--session") && !has("-s"))
                .then(|| with(cmd, 0, &["--session", id]))
        }
        ("cursor", "cursor-agent") if !has("--continue") && !has("--resume") => {
            Some(with(cmd, 0, &["--resume", id]))
        }
        ("crush", "crush") if first_is_flag => {
            (!has("--continue") && !has("-C") && !has("--session") && !has("-s"))
                .then(|| with(cmd, 0, &["--session", id]))
        }
        ("oh-my-openagent", "omo")
            if !has("-c") && !has("--continue") && !has("-p") && !has("--session") =>
        {
            Some(with(cmd, 0, &["--session", id]))
        }
        ("oh-my-claude", "omc") if a.first().map(String::as_str) == Some("launch") => {
            (!has("--continue") && !has("--resume")).then(|| with(cmd, 1, &["--resume", id]))
        }
        ("oh-my-codex", "omx") if !has("resume") => match a.iter().position(|x| x == "--direct") {
            Some(i) => Some(with(cmd, i + 1, &["resume", id])),
            None => first_is_flag.then(|| with(cmd, 0, &["resume", id])),
        },
        ("codex", "sh") if !has("resume") => {
            (a.len() >= 4 && a[0] == "-c" && a[3] == "codex").then(|| with(cmd, 4, &["resume", id]))
        }
        ("codex", "codex") if !has("resume") && first_is_flag => {
            Some(with(cmd, 0, &["resume", id]))
        }
        // `sh -c <configure script> sh goose session`: the flags go after
        // `session`, inside the wrapper (no in-guest check: the id is known).
        ("goose", "sh") if !has("--resume") => {
            let wrapped = a.len() == 5
                && a[0] == "-c"
                && a[3] == "goose"
                && a[4] == "session"
                && !a[1].starts_with(GOOSE_RESUME_CHECK);
            wrapped.then(|| with(cmd, 5, &["--resume", "--session-id", id]))
        }
        ("goose", "goose") if a.len() == 1 && a[0] == "session" => {
            Some(with(cmd, 1, &["--resume", "--session-id", id]))
        }
        _ => None,
    }
}

/// Whether a pane of `agent` running `cmd` can open a saved conversation
/// by id (the pane's *Conversations*); not Crush in a Folder-mode pane
/// (its store would be in the user's own folder).
pub fn can_resume_by_id(agent: &str, cmd: &PaneCommand, folder: bool) -> bool {
    !(folder && agent == "crush") && resume_by_id_command(agent, cmd, "id").is_some()
}

/// The command a pane opens with to resume conversation `id` of `agent`:
/// [`resume_by_id_command`] once `id` is a valid session id
/// ([`crate::sessions::valid_session_id`]) and still saved in the
/// sandbox's working folder ([`crate::sessions::find_session`]); else
/// why not, in plain words.
pub fn resume_by_id(
    agent: &str,
    cmd: &PaneCommand,
    id: &str,
    folder: bool,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
) -> Result<PaneCommand, Refusal> {
    if !crate::sessions::valid_session_id(id) {
        return Err(Refusal::Gone(INVALID_ID.into()));
    }
    if !can_resume_by_id(agent, cmd, folder) {
        return Err(Refusal::Gone(CANT_RESUME.into()));
    }
    match crate::sessions::find_session(agent, sandbox_dir, clone_dir, id) {
        Ok(Some(_)) => {}
        Ok(None) => return Err(Refusal::Gone(NOT_SAVED.into())),
        Err(_) => return Err(Refusal::Retry(UNREADABLE.into())),
    }
    resume_by_id_command(agent, cmd, id).ok_or_else(|| Refusal::Gone(CANT_RESUME.into()))
}

/// Why a chosen conversation can't be opened.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// It never will be (gone, an invalid id, a pane that can't resume):
    /// the request is dropped.
    Gone(String),
    /// Not now (its store could not be read): the request is kept, try again.
    Retry(String),
}

impl Refusal {
    pub fn message(&self) -> &str {
        match self {
            Refusal::Gone(m) | Refusal::Retry(m) => m,
        }
    }
}

pub const INVALID_ID: &str = "That conversation id is not valid.";
pub const CANT_RESUME: &str = "This pane can't open a saved conversation.";
pub const NOT_SAVED: &str = "That conversation is no longer saved in this sandbox.";
pub const UNREADABLE: &str = "Couldn't read the agent's saved conversations. Try again.";

/// Whether a pane of `agent` running `cmd` can continue a conversation at
/// all (the agent has a continue flag and `cmd` is its own pane command;
/// not Crush in a Folder-mode pane, whose store is in the user's folder):
/// what the UI offers *New conversation* for ([`crate::store::Pane::resumable`]).
pub fn can_continue(agent: &str, cmd: &PaneCommand, folder: bool) -> bool {
    !(folder && agent == "crush") && continue_command(agent, cmd).is_some()
}

/// The command a pane of `agent` opens with to continue its last
/// conversation: [`continue_command`] when the agent has one saved
/// ([`has_conversation`]); `None` to run `cmd` as it is (no conversation,
/// no continue flag, or not the agent's own pane command).
pub fn resume_args(
    agent: &str,
    cmd: &PaneCommand,
    sandbox_dir: &Path,
    clone_dir: Option<&Path>,
) -> Option<PaneCommand> {
    let resumed = continue_command(agent, cmd)?;
    // OMX 0.31 takes `--last` only for a conversation in its own log, which
    // its hooks write, and exits without one; an id it hands to codex.
    if agent == "oh-my-codex" {
        if let Ok(newest) = crate::sessions::newest_interactive(agent, sandbox_dir, clone_dir) {
            return resume_by_id_command(agent, cmd, &newest?.id);
        }
    }
    has_conversation(agent, sandbox_dir, clone_dir).then_some(resumed)
}

/// Which conversation a pane's next open starts its agent on.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Conversation {
    /// The latest one, when there is one ([`resume_args`]): the default.
    #[default]
    Continue,
    /// A new one (*New conversation*, *Start new conversation*).
    Fresh,
    /// This saved one, by id (the pane's *Conversations*).
    Resume(String),
}

/// What an open started the agent on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Opened {
    /// The pane command as it is (a new conversation, a shell, no agent).
    AsIs,
    /// Its latest conversation (the continue flag).
    Continued,
    /// The saved conversation with this id.
    Resumed(String),
}

/// What a pane opens with for `conv`: [`Conversation::Continue`] adds the
/// continue flag ([`resume_args`]) unless the pane has no agent or cannot
/// continue ([`can_continue`]: Crush in a Folder-mode pane never continues
/// a store in the user's own folder); [`Conversation::Fresh`] runs `cmd` as
/// it is; [`Conversation::Resume`] resumes that id ([`resume_by_id`]) or
/// says why it can't (never a silent fallback to another conversation).
pub fn launch_command(
    cmd: PaneCommand,
    agent: Option<&str>,
    conv: &Conversation,
    folder: bool,
    sandbox_dir: &Path,
) -> Result<(PaneCommand, Opened), Refusal> {
    match conv {
        Conversation::Fresh => Ok((cmd, Opened::AsIs)),
        Conversation::Resume(id) => {
            let Some(agent) = agent else {
                return Err(Refusal::Gone(CANT_RESUME.into()));
            };
            let clone = clone_dir(sandbox_dir);
            resume_by_id(agent, &cmd, id, folder, sandbox_dir, clone.as_deref())
                .map(|c| (c, Opened::Resumed(id.clone())))
        }
        Conversation::Continue => {
            let Some(agent) = agent.filter(|a| !(folder && *a == "crush")) else {
                return Ok((cmd, Opened::AsIs));
            };
            Ok(
                match resume_args(agent, &cmd, sandbox_dir, clone_dir(sandbox_dir).as_deref()) {
                    Some(resumed) => (resumed, Opened::Continued),
                    None => (cmd, Opened::AsIs),
                },
            )
        }
    }
}

/// MD5 of `data` as lower-case hex (Cursor names a cwd's chats folder by
/// it). Small enough to keep here rather than add a crate for one digest.
pub fn md5_hex(data: &[u8]) -> String {
    const S: [u32; 64] = [
        7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 7, 12, 17, 22, 5, 9, 14, 20, 5, 9, 14, 20, 5,
        9, 14, 20, 5, 9, 14, 20, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 4, 11, 16, 23, 6, 10,
        15, 21, 6, 10, 15, 21, 6, 10, 15, 21, 6, 10, 15, 21,
    ];
    let k: Vec<u32> = (0..64)
        .map(|i| ((i as f64 + 1.0).sin().abs() * 4_294_967_296.0) as u32)
        .collect();
    let mut msg = data.to_vec();
    let bits = (data.len() as u64).wrapping_mul(8);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bits.to_le_bytes());
    let (mut a0, mut b0, mut c0, mut d0) =
        (0x67452301u32, 0xefcdab89u32, 0x98badcfeu32, 0x10325476u32);
    for chunk in msg.chunks(64) {
        let m: Vec<u32> = chunk
            .chunks(4)
            .map(|w| u32::from_le_bytes([w[0], w[1], w[2], w[3]]))
            .collect();
        let (mut a, mut b, mut c, mut d) = (a0, b0, c0, d0);
        for i in 0..64 {
            let (f, g) = match i / 16 {
                0 => ((b & c) | (!b & d), i),
                1 => ((d & b) | (!d & c), (5 * i + 1) % 16),
                2 => (b ^ c ^ d, (3 * i + 5) % 16),
                _ => (c ^ (b | !d), (7 * i) % 16),
            };
            let f = f.wrapping_add(a).wrapping_add(k[i]).wrapping_add(m[g]);
            a = d;
            d = c;
            c = b;
            b = b.wrapping_add(f.rotate_left(S[i]));
        }
        a0 = a0.wrapping_add(a);
        b0 = b0.wrapping_add(b);
        c0 = c0.wrapping_add(c);
        d0 = d0.wrapping_add(d);
    }
    [a0, b0, c0, d0]
        .iter()
        .flat_map(|w| w.to_le_bytes())
        .map(|b| format!("{b:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sandbox::config::{AgentType, Permissions};
    use sandbox::deploy::AgentCommandBuilder;

    fn cmd(program: &str, args: &[&str]) -> PaneCommand {
        PaneCommand {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    /// The interactive pane command `AgentCommandBuilder` writes for `agent`
    /// (what `desktop-pane.json` holds).
    fn pane_of(agent: &str, permissions: Permissions, model: Option<&str>) -> PaneCommand {
        let t: AgentType = agent.parse().unwrap();
        let c = AgentCommandBuilder::build(&t, "", false, true, permissions, model);
        PaneCommand {
            program: c.binary,
            args: c.args,
        }
    }

    /// `pane` with `extra` inserted at `at`.
    fn ins(pane: &PaneCommand, at: usize, extra: &[&str]) -> PaneCommand {
        with(pane, at, extra)
    }

    /// One row per agent, from its real pane command: where the continue
    /// flag goes.
    #[test]
    fn continue_command_table() {
        use Permissions::{AllowAll, Default as Plain};
        let claude = pane_of("claude", AllowAll, Some("opus"));
        let codex = pane_of("codex", Permissions::AcceptEdits, None);
        assert_eq!(
            (
                codex.program.as_str(),
                codex.args[0].as_str(),
                codex.args[3].as_str()
            ),
            ("sh", "-c", "codex")
        );
        let codex_plain = pane_of("codex", Plain, None);
        let gemini = pane_of("gemini", AllowAll, None);
        let opencode = pane_of("opencode", AllowAll, None);
        let cursor = pane_of("cursor", AllowAll, None);
        let crush = pane_of("crush", AllowAll, None);
        let omo = pane_of("oh-my-openagent", AllowAll, None);
        let omx = pane_of("oh-my-codex", AllowAll, Some("gpt-5"));
        let omc = pane_of("oh-my-claude", AllowAll, None);
        let aider = pane_of("aider", Plain, None);
        let rows: Vec<(&str, &PaneCommand, Option<PaneCommand>)> = vec![
            ("claude", &claude, Some(ins(&claude, 0, &["--continue"]))),
            // `sh -c <no-ps wrapper> sh codex …`: the subcommand after `codex`.
            ("codex", &codex, Some(ins(&codex, 4, &["resume", "--last"]))),
            (
                "codex",
                &codex_plain,
                Some(ins(&codex_plain, 4, &["resume", "--last"])),
            ),
            (
                "gemini",
                &gemini,
                Some(ins(&gemini, 0, &["--resume", "latest"])),
            ),
            (
                "opencode",
                &opencode,
                Some(ins(&opencode, 0, &["--continue"])),
            ),
            ("cursor", &cursor, Some(ins(&cursor, 0, &["--continue"]))),
            ("crush", &crush, Some(ins(&crush, 0, &["--continue"]))),
            ("oh-my-openagent", &omo, Some(ins(&omo, 0, &["-c"]))),
            (
                "oh-my-codex",
                &omx,
                Some(ins(&omx, 1, &["resume", "--last"])),
            ),
            ("oh-my-claude", &omc, Some(ins(&omc, 1, &["--continue"]))),
            ("aider", &aider, None),
        ];
        for (agent, pane, want) in rows {
            assert_eq!(continue_command(agent, pane), want, "{agent}: {pane:?}");
        }
        assert_eq!(omx.args[0], "--direct");
        assert_eq!(
            continue_command("codex", &cmd("codex", &[])),
            Some(cmd("codex", &["resume", "--last"]))
        );
    }

    /// One row per agent, from its real pane command: where the resume-by-id
    /// flag and the id go (the continue flag's place).
    #[test]
    fn resume_by_id_command_table() {
        use Permissions::{AllowAll, Default as Plain};
        let id = "s-1";
        let claude = pane_of("claude", AllowAll, Some("opus"));
        let codex = pane_of("codex", Permissions::AcceptEdits, None);
        let codex_plain = pane_of("codex", Plain, None);
        let gemini = pane_of("gemini", AllowAll, None);
        let opencode = pane_of("opencode", AllowAll, None);
        let goose = pane_of("goose", Plain, None);
        let cursor = pane_of("cursor", AllowAll, None);
        let crush = pane_of("crush", AllowAll, None);
        let omo = pane_of("oh-my-openagent", AllowAll, None);
        let omx = pane_of("oh-my-codex", AllowAll, Some("gpt-5"));
        let omc = pane_of("oh-my-claude", AllowAll, None);
        let aider = pane_of("aider", Plain, None);
        let rows: Vec<(&str, &PaneCommand, Option<PaneCommand>)> = vec![
            ("claude", &claude, Some(ins(&claude, 0, &["--resume", id]))),
            ("codex", &codex, Some(ins(&codex, 4, &["resume", id]))),
            (
                "codex",
                &codex_plain,
                Some(ins(&codex_plain, 4, &["resume", id])),
            ),
            ("gemini", &gemini, Some(ins(&gemini, 0, &["--resume", id]))),
            (
                "opencode",
                &opencode,
                Some(ins(&opencode, 0, &["--session", id])),
            ),
            (
                "goose",
                &goose,
                Some(ins(&goose, 5, &["--resume", "--session-id", id])),
            ),
            ("cursor", &cursor, Some(ins(&cursor, 0, &["--resume", id]))),
            ("crush", &crush, Some(ins(&crush, 0, &["--session", id]))),
            (
                "oh-my-openagent",
                &omo,
                Some(ins(&omo, 0, &["--session", id])),
            ),
            ("oh-my-codex", &omx, Some(ins(&omx, 1, &["resume", id]))),
            ("oh-my-claude", &omc, Some(ins(&omc, 1, &["--resume", id]))),
            ("aider", &aider, None),
        ];
        for (agent, pane, want) in rows {
            assert_eq!(
                resume_by_id_command(agent, pane, id),
                want,
                "{agent}: {pane:?}"
            );
        }
        // The goose wrapper keeps its script; the flags follow `session`.
        let g = resume_by_id_command("goose", &goose, id).unwrap();
        assert_eq!(g.args[1], goose.args[1]);
        assert_eq!(
            g.args[3..],
            ["goose", "session", "--resume", "--session-id", id]
        );
        assert_eq!(
            resume_by_id_command("goose", &cmd("goose", &["session"]), id),
            Some(cmd("goose", &["session", "--resume", "--session-id", id]))
        );
        assert_eq!(
            resume_by_id_command("codex", &cmd("codex", &[]), id),
            Some(cmd("codex", &["resume", id]))
        );
        // Commands that already resume, or are not the agent's: left alone.
        for (agent, pane) in [
            ("claude", cmd("claude", &["--continue"])),
            ("claude", cmd("/bin/sh", &["-l"])),
            ("opencode", cmd("opencode", &["run", "x"])),
            ("goose", cmd("goose", &["session", "--resume"])),
            ("oh-my-claude", cmd("omc", &["ask"])),
        ] {
            assert_eq!(
                resume_by_id_command(agent, &pane, id),
                None,
                "{agent}: {pane:?}"
            );
        }
        assert!(can_resume_by_id("crush", &crush, false));
        assert!(!can_resume_by_id("crush", &crush, true));
        assert!(!can_resume_by_id("aider", &aider, false));
    }

    /// Resume by id needs a valid id that the picker lists now.
    #[test]
    fn resume_by_id_checks_the_id_and_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pane = cmd("claude", &["--model", "opus"]);
        write(
            &d.join("state/.claude/projects/-home-developer/abc-1.jsonl"),
            USER_LINE,
        );
        assert_eq!(
            resume_by_id("claude", &pane, "abc-1", false, d, None),
            Ok(cmd("claude", &["--resume", "abc-1", "--model", "opus"]))
        );
        let err = |id: &str| resume_by_id("claude", &pane, id, false, d, None).unwrap_err();
        let gone = |m: &str| Refusal::Gone(m.into());
        assert_eq!(err("gone-2"), gone(NOT_SAVED));
        assert_eq!(err("a;b"), gone(INVALID_ID));
        assert_eq!(err(""), gone(INVALID_ID));
        assert_eq!(err("-abc"), gone(INVALID_ID), "never read as a flag");
        assert_eq!(
            resume_by_id("aider", &cmd("aider", &[]), "abc-1", false, d, None).unwrap_err(),
            gone(CANT_RESUME)
        );
        // A store that can't be read: try again (the request is kept), never "gone".
        let db = d.join("state/.local_share_opencode/opencode.db");
        write(&db, "not a database");
        assert_eq!(
            resume_by_id("opencode", &cmd("opencode", &[]), "ses_a", false, d, None).unwrap_err(),
            Refusal::Retry(UNREADABLE.into())
        );
    }

    /// A reader that can't tell (an unreadable store, a format it does not
    /// know) leaves continue to the existence check it had before the
    /// readers, so an unverified reader never stops an agent continuing.
    #[test]
    fn an_unreadable_store_falls_back_to_the_existence_check() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // OpenCode: a database it can't read.
        write(
            &d.join("state/.local_share_opencode/opencode.db"),
            "garbage",
        );
        assert!(has_conversation("opencode", d, None));
        // Oh My OpenAgent: a session whose user lines it doesn't recognise.
        write(
            &d.join("state/.omo/agent/sessions/--home-developer--/t_s1.jsonl"),
            "{\"type\":\"session\",\"id\":\"s1\",\"cwd\":\"/home/developer\"}\n{\"type\":\"turn\",\"who\":\"me\"}",
        );
        assert!(has_conversation("oh-my-openagent", d, None));
        // Codex: a rollout of this folder in a layout it doesn't know.
        write(
            &d.join("state/.codex/sessions/2026/rollout-x.jsonl"),
            &format!("{CODEX_META}\n{{\"kind\":\"prompt\",\"text\":\"hi\"}}"),
        );
        assert!(has_conversation("codex", d, None));
        // Cursor: a chat whose store it can't read.
        write(
            &d.join("state/.cursor/chats")
                .join(md5_hex(b"/home/developer"))
                .join("c/store.db"),
            "x",
        );
        assert!(has_conversation("cursor", d, None));
        // Crush: an unreadable store in the clone.
        let clone = d.join("clone");
        write(&clone.join(".crush/crush.db"), "x");
        assert!(has_conversation("crush", d, Some(&clone)));
    }

    /// Goose: its real wrapper gets the in-guest check before its script;
    /// `--resume` is added by the script only when goose lists a session.
    #[test]
    fn goose_asks_goose_inside_its_wrapper() {
        let goose = pane_of("goose", Permissions::Default, None);
        assert_eq!(
            goose.args[3..],
            ["goose".to_string(), "session".to_string()]
        );
        let resumed = continue_command("goose", &goose).unwrap();
        assert_eq!(resumed.program, "sh");
        assert_eq!(resumed.args[0], "-c");
        assert_eq!(
            resumed.args[1],
            format!("{GOOSE_RESUME_CHECK} {}", goose.args[1])
        );
        assert_eq!(
            resumed.args[2..],
            goose.args[2..],
            "no --resume on the host side"
        );
        assert!(GOOSE_RESUME_CHECK.contains("goose session list --format json"));
        assert!(GOOSE_RESUME_CHECK.contains("grep -Eq"));
        assert!(GOOSE_RESUME_CHECK.ends_with(r#"set -- "$@" --resume; fi;"#));
        assert_eq!(continue_command("goose", &resumed), None, "never twice");
        // A bare `goose session` is wrapped.
        let bare = continue_command("goose", &cmd("goose", &["session"])).unwrap();
        assert_eq!(bare.args[1], format!("{GOOSE_RESUME_CHECK} exec \"$@\""));
        assert_eq!(bare.args[3..], ["goose".to_string(), "session".to_string()]);
    }

    /// Run the goose check's script with `goose session list` replaced by
    /// `json`: the arguments goose would get. The script runs in the Linux
    /// guest; the host's `/bin/sh` stands in (Unix hosts only).
    #[cfg(unix)]
    fn goose_args_with(json: &str) -> String {
        let check = GOOSE_RESUME_CHECK.replace(
            "goose session list --format json 2>/dev/null",
            "printf '%s' \"$GOOSE_JSON\"",
        );
        let out = std::process::Command::new("/bin/sh")
            .args([
                "-c",
                &format!("{check} echo \"$@\""),
                "sh",
                "goose",
                "session",
            ])
            .env("GOOSE_JSON", json)
            .output()
            .unwrap();
        String::from_utf8(out.stdout).unwrap().trim().to_string()
    }

    /// goose 1.57 prints `session list --format json` compact
    /// (`serde_json::to_string`); a pretty form matches too.
    #[cfg(unix)]
    #[test]
    fn goose_check_reads_compact_and_pretty_json() {
        let compact =
            r#"[{"id":"20261213_1","working_dir":"/home/developer","session_type":"user"}]"#;
        let pretty = "[\n  {\n    \"id\": \"20261213_1\",\n    \"session_type\": \"user\"\n  }\n]";
        assert_eq!(goose_args_with(compact), "goose session --resume");
        assert_eq!(goose_args_with(pretty), "goose session --resume");
        assert_eq!(goose_args_with("[]"), "goose session");
        assert_eq!(
            goose_args_with(r#"[{"id":"x","session_type":"sub_agent"}]"#),
            "goose session"
        );
    }

    /// Only Goose's continue is a guess (its wrapper decides in the guest).
    #[test]
    fn only_goose_may_continue() {
        assert!(!resume_is_certain("goose"));
        for agent in [
            "claude",
            "codex",
            "gemini",
            "opencode",
            "cursor",
            "crush",
            "oh-my-openagent",
            "oh-my-codex",
            "oh-my-claude",
        ] {
            assert!(resume_is_certain(agent), "{agent}");
        }
    }

    /// A Codex session meta longer than the 64 KB read (long instructions):
    /// the cwd near its start still counts.
    #[test]
    fn a_long_codex_session_meta_still_counts() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let meta = format!(
            r#"{{"timestamp":"t","type":"session_meta","payload":{{"id":"a","cwd": "/home/developer","instructions":"{}"}}}}"#,
            "x".repeat(100 * 1024)
        );
        let long = format!(
            "{meta}\n{}",
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"hi"}}"#
        );
        write(&d.join("state/.codex/sessions/2026/rollout-a.jsonl"), &long);
        assert!(has_conversation("codex", d, None));
        assert!(rollout_in(
            r#"{"payload":{"cwd" : "/home/developer"}}"#,
            "/home/developer"
        ));
        assert!(rollout_in(
            r#"{"payload":{"cwd":"\/home\/developer"}}"#,
            "/home/developer"
        ));
        assert!(!rollout_in(
            r#"{"payload":{"cwd":"/home/developer/sub"}}"#,
            "/home/developer"
        ));
        assert!(!rollout_in(
            r#"{"payload":{"cwdx":"/home/developer"}}"#,
            "/home/developer"
        ));
        assert!(rollout_in(
            r#"{"payload":{"cwd":"/w/a \"q\""}}"#,
            r#"/w/a "q""#
        ));
    }

    #[test]
    fn other_commands_are_left_alone() {
        let goose_script = pane_of("goose", Permissions::Default, None).args[1].clone();
        let rows: Vec<(&str, PaneCommand)> = vec![
            ("claude", cmd("/bin/sh", &["-l"])),
            ("codex", cmd("sh", &["-c", "echo hi"])),
            (
                "goose",
                cmd("sh", &["-c", &goose_script, "sh", "goose", "run"]),
            ),
            ("goose", cmd("goose", &["session", "--resume"])),
            ("oh-my-claude", cmd("omc", &["ask", "claude"])),
            ("opencode", cmd("opencode", &["run", "x"])),
            ("claude", cmd("claude", &["--continue"])),
            (
                "codex",
                cmd("sh", &["-c", "w", "sh", "codex", "resume", "abc"]),
            ),
            ("mystery", cmd("mystery", &[])),
        ];
        for (agent, pane) in rows {
            assert_eq!(continue_command(agent, &pane), None, "{agent}: {pane:?}");
        }
    }

    fn write(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    const USER_LINE: &str =
        r#"{"parentUuid":null,"type":"user","message":{"role":"user","content":"hi"}}"#;
    const CODEX_META: &str = r#"{"timestamp":"2026-12-13T10:00:00Z","type":"session_meta","payload":{"id":"abc","cwd":"/home/developer"}}"#;
    /// A Codex rollout of `/home/developer` with one prompt.
    const CODEX_ROLLOUT: &str = concat!(
        r#"{"timestamp":"2026-12-13T10:00:00Z","type":"session_meta","payload":{"id":"abc","cwd":"/home/developer"}}"#,
        "\n",
        r#"{"type":"event_msg","payload":{"type":"user_message","message":"hi"}}"#
    );
    const GEMINI_CHAT: &str = concat!(
        r#"{"sessionId":"g1","lastUpdated":"2026-12-13T10:00:00Z"}"#,
        "\n",
        r#"{"type":"user","content":[{"text":"hi"}]}"#
    );
    const OMO_SESSION: &str = concat!(
        r#"{"type":"session","id":"o1","cwd":"/home/developer"}"#,
        "\n",
        r#"{"type":"message","message":{"role":"user","content":"hi"}}"#
    );

    /// Where each agent's saved conversation is found, in the sandbox's
    /// working folder (and that an empty sandbox has none).
    #[test]
    fn detects_each_agents_conversation() {
        let cursor_key = md5_hex(b"/home/developer");
        let rows: Vec<(&str, Vec<(String, &str)>)> = vec![
            (
                "claude",
                vec![(
                    "state/.claude/projects/-home-developer/0b9c.jsonl".into(),
                    USER_LINE,
                )],
            ),
            (
                "oh-my-claude",
                vec![(
                    "state/.claude/projects/-home-developer/0b9c.jsonl".into(),
                    USER_LINE,
                )],
            ),
            (
                "codex",
                vec![(
                    "state/.codex/sessions/2026/12/13/rollout-2026-12-13T10-00-00-abc.jsonl".into(),
                    CODEX_ROLLOUT,
                )],
            ),
            (
                "oh-my-codex",
                vec![(
                    "state/.codex/sessions/2026/12/13/rollout-x.jsonl".into(),
                    CODEX_ROLLOUT,
                )],
            ),
            (
                "gemini",
                vec![
                    (
                        "state/.gemini/tmp/home-developer/.project_root".into(),
                        "/home/developer\n",
                    ),
                    (
                        "state/.gemini/tmp/home-developer/chats/session-1.jsonl".into(),
                        GEMINI_CHAT,
                    ),
                ],
            ),
            (
                "goose",
                vec![("state/.local_share_goose/sessions/sessions.db".into(), "x")],
            ),
            (
                "cursor",
                vec![(format!("state/.cursor/chats/{cursor_key}/c1/store.db"), "x")],
            ),
            (
                "oh-my-openagent",
                vec![(
                    "state/.omo/agent/sessions/--home-developer--/s.jsonl".into(),
                    OMO_SESSION,
                )],
            ),
        ];
        for (agent, files) in rows {
            let dir = tempfile::tempdir().unwrap();
            assert!(
                !has_conversation(agent, dir.path(), None),
                "{agent}: none yet"
            );
            for (file, text) in &files {
                write(&dir.path().join(file), text);
            }
            assert!(
                has_conversation(agent, dir.path(), None),
                "{agent}: {files:?}"
            );
        }
    }

    #[test]
    fn near_misses_are_not_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // Claude: another cwd's project, a non-jsonl file, a transcript with no user message.
        write(&d.join("state/.claude/projects/-other/a.jsonl"), USER_LINE);
        write(
            &d.join("state/.claude/projects/-home-developer/notes.txt"),
            USER_LINE,
        );
        write(
            &d.join("state/.claude/projects/-home-developer/empty.jsonl"),
            r#"{"type":"summary","summary":"x"}"#,
        );
        assert!(!has_conversation("claude", d, None));
        // Codex: no rollout prefix; a rollout of another folder.
        write(&d.join("state/.codex/sessions/2026/x.jsonl"), CODEX_ROLLOUT);
        write(
            &d.join("state/.codex/sessions/2026/rollout-y.jsonl"),
            &CODEX_ROLLOUT.replace("/home/developer", "/work/other"),
        );
        assert!(!has_conversation("codex", d, None));
        // A rollout of this folder without a prompt the (unverified) reader
        // knows: it can't tell, so the old existence check continues.
        write(
            &d.join("state/.codex/sessions/2026/rollout-z.jsonl"),
            CODEX_META,
        );
        assert!(has_conversation("codex", d, None));
        // Gemini: another project's chats; this project without chats.
        write(
            &d.join("state/.gemini/tmp/other/.project_root"),
            "/work/other",
        );
        write(
            &d.join("state/.gemini/tmp/other/chats/session-1.json"),
            "{}",
        );
        write(
            &d.join("state/.gemini/tmp/home-developer/.project_root"),
            "/home/developer",
        );
        assert!(!has_conversation("gemini", d, None));
        // Cursor: another cwd's chats folder; an empty one for this cwd.
        write(&d.join("state/.cursor/chats/0000/c1/store.db"), "x");
        std::fs::create_dir_all(
            d.join("state/.cursor/chats")
                .join(md5_hex(b"/home/developer")),
        )
        .unwrap();
        assert!(!has_conversation("cursor", d, None));
        // Oh My OpenAgent: another folder's sessions.
        write(
            &d.join("state/.omo/agent/sessions/--work-other--/s.jsonl"),
            "{}",
        );
        assert!(!has_conversation("oh-my-openagent", d, None));
        // Goose's old path is not where goose 1.57 keeps its sessions.
        write(
            &d.join("state/.config_goose/data/sessions/sessions.db"),
            "x",
        );
        assert!(!has_conversation("goose", d, None));
        // Aider keeps no session.
        write(&d.join("state/.aider/.aider.chat.history.md"), "x");
        assert!(!has_conversation("aider", d, None));
    }

    /// Claude: a user message after a long first part still counts, and
    /// newer transcripts without one do not hide an older conversation.
    #[test]
    fn claude_finds_a_conversation_past_empty_newer_files() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let proj = d.join("state/.claude/projects/-home-developer");
        let late = format!("{}\n{USER_LINE}", "x".repeat(PEEK_BYTES as usize));
        write(&proj.join("late.jsonl"), &late);
        assert!(has_conversation("claude", d, None));
        std::fs::remove_file(proj.join("late.jsonl")).unwrap();
        write(&proj.join("old.jsonl"), USER_LINE);
        let old = std::time::SystemTime::now() - std::time::Duration::from_secs(3600);
        std::fs::File::options()
            .write(true)
            .open(proj.join("old.jsonl"))
            .unwrap()
            .set_modified(old)
            .unwrap();
        for i in 0..8 {
            write(&proj.join(format!("new{i}.jsonl")), r#"{"type":"summary"}"#);
        }
        assert!(has_conversation("claude", d, None));
    }

    /// OpenCode: a database is not a conversation; a session of this folder
    /// with a user message is (the picker and the continue flag agree).
    #[test]
    fn opencode_needs_a_session_of_this_folder() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let db = d.join("state/.local_share_opencode/opencode.db");
        std::fs::create_dir_all(db.parent().unwrap()).unwrap();
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute_batch(
            "CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
             CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);
             INSERT INTO session_v2 VALUES ('ses_o', NULL, '/work/other', 't', 2);
             INSERT INTO session_message VALUES ('1', 'ses_o', 'user');
             INSERT INTO session_v2 VALUES ('ses_e', NULL, '/home/developer', 't', 1);",
        )
        .unwrap();
        assert!(!has_conversation("opencode", d, None));
        let pane = cmd("opencode", &[]);
        assert_eq!(resume_args("opencode", &pane, d, None), None);
        conn.execute_batch("INSERT INTO session_message VALUES ('2', 'ses_e', 'user');")
            .unwrap();
        assert!(has_conversation("opencode", d, None));
        assert_eq!(
            crate::sessions::list_sessions("opencode", d, None).len(),
            1,
            "agrees with the picker"
        );
        // Goose keeps its may-continue rule: the file is enough (its
        // wrapper asks goose in the guest).
        write(
            &d.join("state/.local_share_goose/sessions/sessions.db"),
            "x",
        );
        assert!(has_conversation("goose", d, None));
    }

    #[test]
    fn omo_keys_its_sessions_by_folder() {
        assert_eq!(omo_session_key("/home/developer"), "--home-developer--");
        assert_eq!(omo_session_key("/work/my app"), "--work-my app--");
    }

    /// The cwd comes from `config.json`; the stores are keyed by it.
    #[test]
    fn a_custom_workdir_keys_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        write(&d.join("config.json"), r#"{"workdir":"/work/app"}"#);
        assert_eq!(workdir(d), "/work/app");
        write(
            &d.join("state/.claude/projects/-home-developer/a.jsonl"),
            USER_LINE,
        );
        assert!(!has_conversation("claude", d, None));
        write(
            &d.join("state/.claude/projects/-work-app/a.jsonl"),
            USER_LINE,
        );
        assert!(has_conversation("claude", d, None));
        write(
            &d.join("state/.cursor/chats")
                .join(md5_hex(b"/work/app"))
                .join("c/store.db"),
            "x",
        );
        assert!(has_conversation("cursor", d, None));
        write(
            &d.join("state/.codex/sessions/2026/rollout-a.jsonl"),
            &CODEX_ROLLOUT.replace("/home/developer", "/work/app"),
        );
        assert!(has_conversation("codex", d, None));
    }

    fn with_clone(d: &Path) -> PathBuf {
        let clone = d.join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        let mounts = serde_json::json!([
            {"tag": "agent", "host_path": d.join("agent"), "target": "/agent", "readonly": false},
            {"tag": "nanosb-0", "host_path": clone, "target": "/home/developer", "readonly": false},
        ]);
        write(
            &d.join("deploy.json"),
            &serde_json::json!({"extra_mounts_json": mounts.to_string()}).to_string(),
        );
        clone
    }

    /// A Crush store with one conversation.
    fn crush_db(clone: &Path) {
        std::fs::create_dir_all(clone.join(".crush")).unwrap();
        rusqlite::Connection::open(clone.join(".crush/crush.db"))
            .unwrap()
            .execute_batch(
                "CREATE TABLE sessions (id TEXT, parent_session_id TEXT, title TEXT, message_count INTEGER, updated_at INTEGER);
                 INSERT INTO sessions VALUES ('c1', NULL, 't', 2, 1);",
            )
            .unwrap();
    }

    /// Crush keeps its store in the project clone (the folder mounted at
    /// the workdir), read from `deploy.json`.
    #[test]
    fn crush_reads_its_store_in_the_clone() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let clone = with_clone(d);
        assert_eq!(clone_dir(d).as_deref(), Some(clone.as_path()));
        assert!(!has_conversation("crush", d, clone_dir(d).as_deref()));
        crush_db(&clone);
        assert!(has_conversation("crush", d, clone_dir(d).as_deref()));
        assert!(!has_conversation("crush", d, None));
    }

    /// Folder mode: the store would be in the user's own folder, so Crush
    /// never continues there (and New conversation is not offered).
    #[test]
    fn crush_in_a_folder_pane_never_continues() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let clone = with_clone(d);
        crush_db(&clone);
        let crush = pane_of("crush", Permissions::Default, None);
        assert_eq!(
            launch_command(
                crush.clone(),
                Some("crush"),
                &Conversation::Continue,
                false,
                d
            )
            .unwrap()
            .1,
            Opened::Continued
        );
        assert_eq!(
            launch_command(
                crush.clone(),
                Some("crush"),
                &Conversation::Continue,
                true,
                d
            ),
            Ok((crush.clone(), Opened::AsIs))
        );
        assert!(can_continue("crush", &crush, false));
        assert!(!can_continue("crush", &crush, true));
        assert!(can_continue(
            "claude",
            &pane_of("claude", Permissions::Default, None),
            true
        ));
        assert!(!can_continue(
            "aider",
            &pane_of("aider", Permissions::Default, None),
            false
        ));
        assert!(!can_continue("claude", &cmd("/bin/sh", &["-l"]), false));
    }

    #[test]
    fn resume_args_needs_a_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pane = cmd("claude", &["--model", "opus"]);
        assert_eq!(resume_args("claude", &pane, d, None), None);
        write(
            &d.join("state/.claude/projects/-home-developer/a.jsonl"),
            USER_LINE,
        );
        assert_eq!(
            resume_args("claude", &pane, d, None),
            Some(cmd("claude", &["--continue", "--model", "opus"]))
        );
        assert_eq!(
            resume_args("claude", &cmd("/bin/sh", &["-l"]), d, None),
            None
        );
    }

    /// OMX 0.31 takes `resume --last` only with its own log of the
    /// conversation, which needs its hooks, and exits without: it continues
    /// the newest saved conversation by id.
    #[test]
    fn omx_continues_the_newest_conversation_by_id() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pane = pane_of("oh-my-codex", Permissions::AllowAll, None);
        assert_eq!(resume_args("oh-my-codex", &pane, d, None), None);
        for (day, id) in [("13", "older"), ("14", "newest")] {
            let text = CODEX_ROLLOUT
                .replace("\"abc\"", &format!("\"{id}\""))
                .replace("2026-12-13", &format!("2026-12-{day}"));
            let file = d.join(format!(
                "state/.codex/sessions/2026/12/{day}/rollout-2026-12-{day}T10-00-00-{id}.jsonl"
            ));
            write(&file, &text);
            let at = std::time::UNIX_EPOCH
                + std::time::Duration::from_secs(1_797_000_000 + day.parse::<u64>().unwrap());
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(at)
                .unwrap();
        }
        assert_eq!(
            resume_args("oh-my-codex", &pane, d, None),
            Some(ins(&pane, 1, &["resume", "newest"]))
        );
        // As `resume --last`: not what `exec` or a sub-agent wrote last.
        for (name, source) in [
            ("15", r#""exec""#),
            (
                "16",
                r#"{"subagent":{"thread_spawn":{"parent_thread_id":"newest"}}}"#,
            ),
        ] {
            let text = CODEX_ROLLOUT.replace(
                r#""id":"abc""#,
                &format!(r#""id":"helper-{name}","source":{source}"#),
            );
            write(
                &d.join(format!(
                    "state/.codex/sessions/2026/12/{name}/rollout-{name}.jsonl"
                )),
                &text,
            );
        }
        assert_eq!(
            resume_args("oh-my-codex", &pane, d, None),
            Some(ins(&pane, 1, &["resume", "newest"]))
        );
        let only = tempfile::tempdir().unwrap();
        let helper = CODEX_ROLLOUT.replace(r#""id":"abc""#, r#""id":"abc","source":"exec""#);
        write(
            &only.path().join("state/.codex/sessions/rollout-1.jsonl"),
            &helper,
        );
        assert_eq!(resume_args("oh-my-codex", &pane, only.path(), None), None);
        // Codex itself has no such log.
        let codex = pane_of("codex", Permissions::AllowAll, None);
        assert_eq!(
            resume_args("codex", &codex, d, None),
            Some(ins(&codex, 4, &["resume", "--last"]))
        );
    }

    /// The open path: continue by default, the pane command as it is for a
    /// new conversation, no agent or no conversation.
    #[test]
    fn launch_command_chooses_resume_or_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pane = cmd("cursor-agent", &["--trust"]);
        let (cont, fresh) = (Conversation::Continue, Conversation::Fresh);
        assert_eq!(
            launch_command(pane.clone(), Some("cursor"), &cont, false, d),
            Ok((pane.clone(), Opened::AsIs))
        );
        let store = d
            .join("state/.cursor/chats")
            .join(md5_hex(b"/home/developer"))
            .join("c/store.db");
        std::fs::create_dir_all(store.parent().unwrap()).unwrap();
        rusqlite::Connection::open(&store)
            .unwrap()
            .execute_batch(
                "CREATE TABLE meta (key TEXT, value TEXT); CREATE TABLE blobs (id TEXT, data BLOB);
                 INSERT INTO blobs VALUES ('b', x'00');",
            )
            .unwrap();
        assert_eq!(
            launch_command(pane.clone(), Some("cursor"), &cont, false, d),
            Ok((
                cmd("cursor-agent", &["--continue", "--trust"]),
                Opened::Continued
            ))
        );
        assert_eq!(
            launch_command(pane.clone(), Some("cursor"), &fresh, false, d),
            Ok((pane.clone(), Opened::AsIs))
        );
        assert_eq!(
            launch_command(pane.clone(), None, &cont, false, d),
            Ok((pane.clone(), Opened::AsIs))
        );
        // A chosen conversation: resumed by id, or refused (never another one).
        assert_eq!(
            launch_command(
                pane.clone(),
                Some("cursor"),
                &Conversation::Resume("c".into()),
                false,
                d
            ),
            Ok((
                cmd("cursor-agent", &["--resume", "c", "--trust"]),
                Opened::Resumed("c".into())
            ))
        );
        assert!(launch_command(
            pane.clone(),
            Some("cursor"),
            &Conversation::Resume("gone".into()),
            false,
            d
        )
        .is_err());
        assert!(launch_command(pane, None, &Conversation::Resume("c".into()), false, d).is_err());
    }

    #[test]
    fn md5_matches_known_digests() {
        assert_eq!(md5_hex(b""), "d41d8cd98f00b204e9800998ecf8427e");
        assert_eq!(md5_hex(b"abc"), "900150983cd24fb0d6963f7d28e17f72");
        // `printf /home/developer | md5`
        assert_eq!(
            md5_hex(b"/home/developer"),
            "7a3e66771f39177e415a6bfbd066c092"
        );
        // RFC 1321's two-block vector.
        assert_eq!(
            md5_hex(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            "57edf4a22be3c955ac49da2e2107b67a"
        );
    }
}
