//! Agent conversation resume for terminal panes.
//!
//! A pane runs the command saved once in `<sandbox>/desktop-pane.json`, so
//! without this every open (Start, Restart, Recreate, a reconnect, a pane
//! restored after a relaunch) would start the agent on a new conversation
//! although its last one is still on disk. At `pty_open`, when the pane's
//! agent has a conversation saved ([`has_conversation`]), its command gets
//! the agent's own "continue the latest conversation" flag
//! ([`resume_args`]). The flags are added only with a detected
//! conversation: several agents exit when there is none to continue
//! (Claude Code, Goose, Cursor, Oh My Claude).
//!
//! Where each agent keeps its conversations (pinned image versions):
//!
//! | agent | flag | store |
//! |---|---|---|
//! | claude | `--continue` | `state/.claude/projects/<cwd key>/*.jsonl` |
//! | codex | `resume --last` (subcommand) | `state/.codex/sessions/**/rollout-*.jsonl` |
//! | gemini | `--resume latest` | `state/.gemini/tmp/*/chats/*` |
//! | opencode | `--continue` | `state/.local_share_opencode/opencode.db` |
//! | goose | `session --resume` | `state/.local_share_goose/sessions/sessions.db` |
//! | cursor | `--continue` | `state/.cursor/chats/<md5(cwd)>/*` |
//! | crush | `--continue` | `<project clone>/.crush/crush.db` |
//! | oh-my-openagent | `-c` | `state/.omo/agent/sessions/*/*.jsonl` |
//! | oh-my-codex | `resume --last` after `--direct` | as codex |
//! | oh-my-claude | `launch --continue` | as claude |
//! | aider | none (no real session) | |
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

/// Whether `dir` holds a file accepted by `pick`, looking `depth` folders
/// down at most.
fn any_file(dir: &Path, depth: usize, pick: &dyn Fn(&str) -> bool) -> bool {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return false;
    };
    for entry in entries.flatten() {
        let Ok(kind) = entry.file_type() else {
            continue;
        };
        if kind.is_file() && pick(&entry.file_name().to_string_lossy()) {
            return true;
        }
        if kind.is_dir() && depth > 0 && any_file(&entry.path(), depth - 1, pick) {
            return true;
        }
    }
    false
}

/// Whether `dir` has any entry.
fn non_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.next().is_some())
}

/// Whether the agent `agent` (its `/add` name) of the sandbox at
/// `sandbox_dir` has a conversation to continue. `clone_dir`: the folder
/// mounted at its workdir (crush keeps its store there).
pub fn has_conversation(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> bool {
    let state = sandbox_dir.join("state");
    let jsonl = |n: &str| n.ends_with(".jsonl");
    match agent {
        "claude" | "oh-my-claude" => any_file(
            &state
                .join(".claude/projects")
                .join(claude_project_key(&workdir(sandbox_dir))),
            0,
            &jsonl,
        ),
        "codex" | "oh-my-codex" => any_file(&state.join(".codex/sessions"), 4, &|n| {
            n.starts_with("rollout-") && n.ends_with(".jsonl")
        }),
        "gemini" => std::fs::read_dir(state.join(".gemini/tmp"))
            .into_iter()
            .flatten()
            .flatten()
            .any(|p| any_file(&p.path().join("chats"), 0, &|_| true)),
        "opencode" => state.join(".local_share_opencode/opencode.db").is_file(),
        "goose" => state
            .join(".local_share_goose/sessions/sessions.db")
            .is_file(),
        "cursor" => non_empty(
            &state
                .join(".cursor/chats")
                .join(md5_hex(workdir(sandbox_dir).as_bytes())),
        ),
        "crush" => clone_dir.is_some_and(|c| c.join(".crush/crush.db").is_file()),
        "oh-my-openagent" => any_file(&state.join(".omo/agent/sessions"), 1, &jsonl),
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
        // `sh -c <configure script> sh goose session`: `--resume` follows
        // `session`, inside the wrapper.
        ("goose", "sh" | "goose") => {
            let goose = if prog == "goose" {
                0
            } else {
                (a.len() >= 4 && a[0] == "-c" && a[3] == "goose").then_some(4)?
            };
            (a.get(goose).map(String::as_str) == Some("session") && !has("--resume"))
                .then(|| with(cmd, goose + 1, &["--resume"]))
        }
        _ => None,
    }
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
    has_conversation(agent, sandbox_dir, clone_dir).then_some(resumed)
}

/// What a pane opens with: `cmd` with the continue flag
/// ([`resume_args`]) unless `fresh` (a new conversation was asked for) or
/// the pane has no agent. The flag says whether it continues.
pub fn launch_command(
    cmd: PaneCommand,
    agent: Option<&str>,
    fresh: bool,
    sandbox_dir: &Path,
) -> (PaneCommand, bool) {
    if fresh {
        return (cmd, false);
    }
    let Some(agent) = agent else {
        return (cmd, false);
    };
    match resume_args(agent, &cmd, sandbox_dir, clone_dir(sandbox_dir).as_deref()) {
        Some(resumed) => (resumed, true),
        None => (cmd, false),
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

    fn cmd(program: &str, args: &[&str]) -> PaneCommand {
        PaneCommand {
            program: program.into(),
            args: args.iter().map(|s| s.to_string()).collect(),
        }
    }

    const CODEX_WRAPPER: &str =
        "command -v ps >/dev/null 2>&1 || set -- \"$@\" --no-daemon; exec \"$@\"";
    const GOOSE_SCRIPT: &str =
        "if [ -z \"$GOOSE_PROVIDER\" ]; then goose configure; fi; exec \"$@\"";

    /// One row per agent: its pane command as `AgentCommandBuilder` builds
    /// it, and the command that continues the last conversation.
    #[test]
    fn continue_command_table() {
        let rows: Vec<(&str, PaneCommand, Option<PaneCommand>)> = vec![
            (
                "claude",
                cmd(
                    "claude",
                    &["--dangerously-skip-permissions", "--model", "opus"],
                ),
                Some(cmd(
                    "claude",
                    &[
                        "--continue",
                        "--dangerously-skip-permissions",
                        "--model",
                        "opus",
                    ],
                )),
            ),
            (
                "codex",
                cmd(
                    "sh",
                    &["-c", CODEX_WRAPPER, "sh", "codex", "-a", "on-request"],
                ),
                Some(cmd(
                    "sh",
                    &[
                        "-c",
                        CODEX_WRAPPER,
                        "sh",
                        "codex",
                        "resume",
                        "--last",
                        "-a",
                        "on-request",
                    ],
                )),
            ),
            (
                "codex",
                cmd("sh", &["-c", CODEX_WRAPPER, "sh", "codex"]),
                Some(cmd(
                    "sh",
                    &["-c", CODEX_WRAPPER, "sh", "codex", "resume", "--last"],
                )),
            ),
            (
                "codex",
                cmd("codex", &[]),
                Some(cmd("codex", &["resume", "--last"])),
            ),
            (
                "gemini",
                cmd("gemini", &["--skip-trust", "--approval-mode", "yolo"]),
                Some(cmd(
                    "gemini",
                    &[
                        "--resume",
                        "latest",
                        "--skip-trust",
                        "--approval-mode",
                        "yolo",
                    ],
                )),
            ),
            (
                "opencode",
                cmd("opencode", &["--auto"]),
                Some(cmd("opencode", &["--continue", "--auto"])),
            ),
            (
                "goose",
                cmd("sh", &["-c", GOOSE_SCRIPT, "sh", "goose", "session"]),
                Some(cmd(
                    "sh",
                    &["-c", GOOSE_SCRIPT, "sh", "goose", "session", "--resume"],
                )),
            ),
            (
                "cursor",
                cmd("cursor-agent", &["--trust", "--force"]),
                Some(cmd("cursor-agent", &["--continue", "--trust", "--force"])),
            ),
            (
                "crush",
                cmd("crush", &["--yolo"]),
                Some(cmd("crush", &["--continue", "--yolo"])),
            ),
            (
                "oh-my-openagent",
                cmd("omo", &["--permission-preset", "full-access"]),
                Some(cmd("omo", &["-c", "--permission-preset", "full-access"])),
            ),
            (
                "oh-my-codex",
                cmd("omx", &["--direct", "-m", "gpt-5", "--yolo"]),
                Some(cmd(
                    "omx",
                    &["--direct", "resume", "--last", "-m", "gpt-5", "--yolo"],
                )),
            ),
            (
                "oh-my-claude",
                cmd("omc", &["launch", "--madmax"]),
                Some(cmd("omc", &["launch", "--continue", "--madmax"])),
            ),
            // No continue flag.
            (
                "aider",
                cmd(
                    "aider",
                    &["--read", "/home/developer/.aider/CONVENTIONS.md"],
                ),
                None,
            ),
            // Not the agent's own command: a custom `sandbox.command`, a shell.
            ("claude", cmd("/bin/sh", &["-l"]), None),
            ("codex", cmd("sh", &["-c", "echo hi"]), None),
            (
                "goose",
                cmd("sh", &["-c", GOOSE_SCRIPT, "sh", "goose", "run"]),
                None,
            ),
            ("oh-my-claude", cmd("omc", &["ask", "claude"]), None),
            ("opencode", cmd("opencode", &["run", "x"]), None),
            // Already resuming.
            ("claude", cmd("claude", &["--continue"]), None),
            (
                "codex",
                cmd("sh", &["-c", CODEX_WRAPPER, "sh", "codex", "resume", "abc"]),
                None,
            ),
            ("goose", cmd("goose", &["session", "--resume"]), None),
            // Unknown agent.
            ("mystery", cmd("mystery", &[]), None),
        ];
        for (agent, pane, want) in rows {
            assert_eq!(continue_command(agent, &pane), want, "{agent}: {pane:?}");
        }
    }

    fn touch(path: &Path) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, b"x").unwrap();
    }

    /// Where each agent's saved conversation is found (and that an empty
    /// sandbox has none).
    #[test]
    fn detects_each_agents_conversation() {
        let cursor_key = md5_hex(b"/home/developer");
        let rows: Vec<(&str, String)> = vec![
            (
                "claude",
                "state/.claude/projects/-home-developer/0b9c.jsonl".into(),
            ),
            (
                "oh-my-claude",
                "state/.claude/projects/-home-developer/0b9c.jsonl".into(),
            ),
            (
                "codex",
                "state/.codex/sessions/2026/12/13/rollout-2026-12-13T10-00-00-abc.jsonl".into(),
            ),
            (
                "oh-my-codex",
                "state/.codex/sessions/2026/12/13/rollout-x.jsonl".into(),
            ),
            (
                "gemini",
                "state/.gemini/tmp/4f2a/chats/session-1.json".into(),
            ),
            ("opencode", "state/.local_share_opencode/opencode.db".into()),
            (
                "goose",
                "state/.local_share_goose/sessions/sessions.db".into(),
            ),
            (
                "cursor",
                format!("state/.cursor/chats/{cursor_key}/c1/store.db"),
            ),
            (
                "oh-my-openagent",
                "state/.omo/agent/sessions/--home-developer--/s.jsonl".into(),
            ),
        ];
        for (agent, file) in rows {
            let dir = tempfile::tempdir().unwrap();
            assert!(
                !has_conversation(agent, dir.path(), None),
                "{agent}: none yet"
            );
            touch(&dir.path().join(&file));
            assert!(has_conversation(agent, dir.path(), None), "{agent}: {file}");
        }
    }

    #[test]
    fn near_misses_are_not_conversations() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        // Claude: another cwd's project, or a non-jsonl file.
        touch(&d.join("state/.claude/projects/-other/a.jsonl"));
        touch(&d.join("state/.claude/projects/-home-developer/notes.txt"));
        assert!(!has_conversation("claude", d, None));
        // Codex: a session file without the rollout prefix.
        touch(&d.join("state/.codex/sessions/2026/x.jsonl"));
        assert!(!has_conversation("codex", d, None));
        // Gemini: a project folder without chats.
        touch(&d.join("state/.gemini/tmp/4f2a/logs.json"));
        assert!(!has_conversation("gemini", d, None));
        // Cursor: another cwd's chats folder; an empty one for this cwd.
        touch(&d.join("state/.cursor/chats/0000/c1/store.db"));
        std::fs::create_dir_all(
            d.join("state/.cursor/chats")
                .join(md5_hex(b"/home/developer")),
        )
        .unwrap();
        assert!(!has_conversation("cursor", d, None));
        // Goose's old path is not where goose 1.57 keeps its sessions.
        touch(&d.join("state/.config_goose/data/sessions/sessions.db"));
        assert!(!has_conversation("goose", d, None));
        // Aider keeps no session.
        touch(&d.join("state/.aider/.aider.chat.history.md"));
        assert!(!has_conversation("aider", d, None));
    }

    /// The cwd comes from `config.json`; Claude's and Cursor's stores are
    /// keyed by it.
    #[test]
    fn a_custom_workdir_keys_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        std::fs::write(d.join("config.json"), r#"{"workdir":"/work/app"}"#).unwrap();
        assert_eq!(workdir(d), "/work/app");
        touch(&d.join("state/.claude/projects/-home-developer/a.jsonl"));
        assert!(!has_conversation("claude", d, None));
        touch(&d.join("state/.claude/projects/-work-app/a.jsonl"));
        assert!(has_conversation("claude", d, None));
        touch(
            &d.join("state/.cursor/chats")
                .join(md5_hex(b"/work/app"))
                .join("c/store.db"),
        );
        assert!(has_conversation("cursor", d, None));
    }

    /// Crush keeps its store in the project clone (the folder mounted at
    /// the workdir), read from `deploy.json`.
    #[test]
    fn crush_reads_its_store_in_the_clone() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let clone = d.join("clone");
        std::fs::create_dir_all(&clone).unwrap();
        let mounts = serde_json::json!([
            {"tag": "agent", "host_path": d.join("agent"), "target": "/agent", "readonly": false},
            {"tag": "nanosb-0", "host_path": clone, "target": "/home/developer", "readonly": false},
        ]);
        std::fs::write(
            d.join("deploy.json"),
            serde_json::json!({"extra_mounts_json": mounts.to_string()}).to_string(),
        )
        .unwrap();
        assert_eq!(clone_dir(d).as_deref(), Some(clone.as_path()));
        assert!(!has_conversation("crush", d, clone_dir(d).as_deref()));
        touch(&clone.join(".crush/crush.db"));
        assert!(has_conversation("crush", d, clone_dir(d).as_deref()));
        // Without a clone, nothing to find.
        assert!(!has_conversation("crush", d, None));
    }

    #[test]
    fn resume_args_needs_a_conversation() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pane = cmd("claude", &["--model", "opus"]);
        assert_eq!(resume_args("claude", &pane, d, None), None);
        touch(&d.join("state/.claude/projects/-home-developer/a.jsonl"));
        assert_eq!(
            resume_args("claude", &pane, d, None),
            Some(cmd("claude", &["--continue", "--model", "opus"]))
        );
        // A custom command never gets the flag.
        assert_eq!(
            resume_args("claude", &cmd("/bin/sh", &["-l"]), d, None),
            None
        );
    }

    /// The open path: continue by default, the pane command as it is for a
    /// new conversation, a shell pane or no conversation.
    #[test]
    fn launch_command_chooses_resume_or_fresh() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let pane = cmd("cursor-agent", &["--trust"]);
        assert_eq!(
            launch_command(pane.clone(), Some("cursor"), false, d),
            (pane.clone(), false),
            "no conversation yet"
        );
        touch(
            &d.join("state/.cursor/chats")
                .join(md5_hex(b"/home/developer"))
                .join("c/store.db"),
        );
        assert_eq!(
            launch_command(pane.clone(), Some("cursor"), false, d),
            (cmd("cursor-agent", &["--continue", "--trust"]), true)
        );
        assert_eq!(
            launch_command(pane.clone(), Some("cursor"), true, d),
            (pane.clone(), false),
            "a new conversation was asked for"
        );
        assert_eq!(
            launch_command(pane.clone(), None, false, d),
            (pane, false),
            "no agent"
        );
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
