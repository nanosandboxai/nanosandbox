//! `sessions` tests: synthetic stores per agent in a temp sandbox folder
//! (never the real HOME).

use super::*;
use std::time::SystemTime;

fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// Set `path`'s modification time `secs_ago` seconds back.
fn age(path: &Path, secs_ago: u64) {
    let t = SystemTime::now() - std::time::Duration::from_secs(secs_ago);
    std::fs::File::options()
        .write(true)
        .open(path)
        .unwrap()
        .set_modified(t)
        .unwrap();
}

fn ids(list: &[AgentSession]) -> Vec<&str> {
    list.iter().map(|s| s.id.as_str()).collect()
}

const CLAUDE_DIR: &str = "state/.claude/projects/-home-developer";

fn claude_line(kind: &str, body: &str) -> String {
    format!(r#"{{"type":"{kind}",{body}}}"#)
}

#[test]
fn claude_lists_titles_prompts_and_counts_newest_first() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let p = d.join(CLAUDE_DIR);
    // An agent title wins over the prompt; the last one counts.
    write(
        &p.join("aaaa-1.jsonl"),
        &[
            claude_line(
                "user",
                r#""message":{"role":"user","content":"Fix the parser please"}"#,
            ),
            claude_line(
                "assistant",
                r#""message":{"id":"m1","role":"assistant","content":[]}"#,
            ),
            claude_line(
                "assistant",
                r#""message":{"id":"m1","role":"assistant","content":[]}"#,
            ),
            claude_line(
                "user",
                r#""message":{"role":"user","content":[{"type":"tool_result","content":"x"}]}"#,
            ),
            claude_line(
                "ai-title",
                r#""aiTitle":"First title","sessionId":"aaaa-1""#,
            ),
            claude_line("ai-title", r#""aiTitle":"Parser fix","sessionId":"aaaa-1""#),
        ]
        .join("\n"),
    );
    age(&p.join("aaaa-1.jsonl"), 600);
    // No title: the first prompt (a command block skipped), on one line.
    write(
        &p.join("bbbb-2.jsonl"),
        &[
            claude_line("user", r#""message":{"role":"user","content":"<command-name>/clear</command-name>"}"#),
            claude_line("user", r#""message":{"role":"user","content":[{"type":"text","text":"Add\n  a   test\tfor it"}]}"#),
        ]
        .join("\n"),
    );
    // A custom title wins over the agent's.
    write(
        &p.join("cccc-3.jsonl"),
        &[
            claude_line("user", r#""message":{"role":"user","content":"hello"}"#),
            claude_line("ai-title", r#""aiTitle":"Greeting""#),
            claude_line("custom-title", r#""customTitle":"My name""#),
        ]
        .join("\n"),
    );
    age(&p.join("cccc-3.jsonl"), 1200);
    // No user message (only meta / tool results): not listed.
    write(
        &p.join("dddd-4.jsonl"),
        &[
            claude_line(
                "user",
                r#""isMeta":true,"message":{"role":"user","content":"meta"}"#,
            ),
            claude_line("summary", r#""summary":"x""#),
        ]
        .join("\n"),
    );
    // Another folder's project is not listed.
    write(
        &d.join("state/.claude/projects/-other/eeee.jsonl"),
        &claude_line("user", r#""message":{"content":"hi"}"#),
    );
    let list = list_sessions("claude", d, None);
    assert_eq!(ids(&list), ["bbbb-2", "aaaa-1", "cccc-3"]);
    assert_eq!(list[0].title, "Add a test for it");
    assert_eq!(
        list[0].messages,
        Some(2),
        "a command block is a user message too"
    );
    assert_eq!(list[1].title, "Parser fix");
    assert_eq!(list[1].messages, Some(2), "one prompt, one reply (one id)");
    assert_eq!(list[2].title, "My name");
    assert!(list[0].updated_ms > list[1].updated_ms);
    assert_eq!(list_sessions("oh-my-claude", d, None), list);
    assert!(any_session("claude", d, None));
}

#[test]
fn titles_are_one_line_and_cut() {
    assert_eq!(one_line("  a\n\tb  c "), Some("a b c".into()));
    assert_eq!(one_line(" \n "), None);
    let long = "word ".repeat(40);
    let t = one_line(&long).unwrap();
    assert!(t.chars().count() <= TITLE_CHARS, "{t}");
    assert!(t.ends_with('…'));
    assert_eq!(one_line("a\u{7}b"), Some("ab".into()));
    assert_eq!(title_of(&[None, Some("  "), None]), UNTITLED);
    assert_eq!(
        strip_context("<session_context>x</session_context>\nhi"),
        "\nhi"
    );
    assert_eq!(strip_context("<session_context>\nno end"), "");
}

#[test]
fn session_ids_are_checked() {
    for ok in ["abc", "ses_1.2-3", "20261212_1", &"a".repeat(128)] {
        assert!(valid_session_id(ok), "{ok}");
    }
    for bad in ["", "a b", "a/b", "--x;rm", "ä", &"a".repeat(129), "$(x)"] {
        assert!(!valid_session_id(bad), "{bad}");
    }
}

#[test]
fn gemini_reads_jsonl_and_json_chats_of_the_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let proj = d.join("state/.gemini/tmp/developer");
    write(&proj.join(".project_root"), "/home/developer\n");
    // The context block alone is no prompt: not listed.
    write(
        &proj.join("chats/session-2026-12-12T11-37-aaaa.jsonl"),
        &[
            r#"{"sessionId":"aaaa-1111","projectHash":"h","startTime":"2026-12-12T11:37:00.000Z","lastUpdated":"2026-12-12T11:37:00.000Z","kind":"main"}"#,
            r#"{"id":"u1","timestamp":"t","type":"user","content":[{"text":"<session_context>\nstuff\n</session_context>"}]}"#,
            r#"{"id":"e1","timestamp":"t","type":"error","content":"boom"}"#,
        ]
        .join("\n"),
    );
    // A prompt after the context block; `$set` moves the time.
    write(
        &proj.join("chats/session-2026-12-13T09-00-bbbb.jsonl"),
        &[
            r#"{"sessionId":"bbbb-2222","startTime":"2026-12-13T09:00:00.000Z","lastUpdated":"2026-12-13T09:00:00.000Z"}"#,
            r#"{"type":"user","content":[{"text":"<session_context>c</session_context>\nRename the module"}]}"#,
            r#"{"type":"gemini","content":"ok"}"#,
            r#"{"$set":{"lastUpdated":"2026-12-13T10:00:00.000Z"}}"#,
        ]
        .join("\n"),
    );
    // An older JSON chat with a summary.
    write(
        &proj.join("chats/session-old.json"),
        r#"{"sessionId":"cccc-3333","lastUpdated":"2026-12-01T08:00:00Z","summary":"Old work","messages":[{"type":"user","content":"hello"},{"type":"gemini","content":"hi"}]}"#,
    );
    // Another project's chats.
    write(
        &d.join("state/.gemini/tmp/other/.project_root"),
        "/work/other",
    );
    write(
        &d.join("state/.gemini/tmp/other/chats/session-x.jsonl"),
        &[
            r#"{"sessionId":"zzzz"}"#,
            r#"{"type":"user","content":"hi"}"#,
        ]
        .join("\n"),
    );
    let list = list_sessions("gemini", d, None);
    assert_eq!(ids(&list), ["bbbb-2222", "cccc-3333"]);
    assert_eq!(list[0].title, "Rename the module");
    assert_eq!(list[0].messages, Some(2));
    assert_eq!(
        list[0].updated_ms,
        parse_time("2026-12-13T10:00:00.000Z").unwrap()
    );
    assert_eq!(list[1].title, "Old work");
}

#[test]
fn omo_reads_its_sessions_of_the_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let p = d.join("state/.omo/agent/sessions/--home-developer--");
    // Start-up bookkeeping only: not listed.
    write(
        &p.join("2026-12-13T18-03-53-556Z_0001.jsonl"),
        &[
            r#"{"type":"session","version":3,"id":"0001","timestamp":"t","cwd":"/home/developer"}"#,
            r#"{"type":"thinking_level_change","id":"a","parentId":null,"thinkingLevel":"off"}"#,
        ]
        .join("\n"),
    );
    write(
        &p.join("2026-12-13T19-00-00-000Z_0002.jsonl"),
        &[
            r#"{"type":"session","version":3,"id":"0002","timestamp":"t","cwd":"/home/developer"}"#,
            r#"{"type":"message","id":"b","message":{"role":"user","content":[{"type":"text","text":"Write docs"}]}}"#,
            r#"{"type":"message","id":"c","message":{"role":"assistant","content":[{"type":"text","text":"ok"}]}}"#,
            r#"{"type":"session_info","name":"Docs pass"}"#,
        ]
        .join("\n"),
    );
    write(
        &p.join("bad.jsonl"),
        r#"{"type":"message","message":{"role":"user","content":"x"}}"#,
    );
    let list = list_sessions("oh-my-openagent", d, None);
    assert_eq!(ids(&list), ["0002"]);
    assert_eq!(list[0].title, "Docs pass");
    assert_eq!(list[0].messages, Some(2));
}

#[test]
fn codex_reads_rollouts_of_the_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let s = d.join("state/.codex/sessions/2026/12/13");
    let meta = |id: &str, cwd: &str| {
        format!(
            r#"{{"timestamp":"t","type":"session_meta","payload":{{"id":"{id}","cwd":"{cwd}","instructions":"x"}}}}"#
        )
    };
    write(
        &s.join("rollout-2026-12-13T10-00-00-a.jsonl"),
        &[
            meta("0199-aaaa", "/home/developer"),
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}"#.into(),
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Speed up the build"}}"#.into(),
            r#"{"type":"event_msg","payload":{"type":"agent_message","message":"done"}}"#.into(),
        ]
        .join("\n"),
    );
    // Only context items: not listed.
    write(
        &s.join("rollout-2026-12-13T11-00-00-b.jsonl"),
        &[
            meta("0199-bbbb", "/home/developer"),
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"<environment_context>x</environment_context>"}]}}"#.into(),
        ]
        .join("\n"),
    );
    // Another folder.
    write(
        &s.join("rollout-2026-12-13T12-00-00-c.jsonl"),
        &[
            meta("0199-cccc", "/work/other"),
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"x"}}"#.into(),
        ]
        .join("\n"),
    );
    // Older Codex: response items only.
    write(
        &s.join("rollout-2026-12-13T09-00-00-d.jsonl"),
        &[
            meta("0199-dddd", "/home/developer"),
            r#"{"type":"response_item","payload":{"type":"message","role":"user","content":[{"type":"input_text","text":"Old style prompt"}]}}"#.into(),
        ]
        .join("\n"),
    );
    write(
        &d.join("state/.codex/session_index.jsonl"),
        r#"{"id":"0199-aaaa","thread_name":"Build speed","updated_at":"t"}"#,
    );
    let mut list = list_sessions("codex", d, None);
    list.sort_by(|a, b| a.id.cmp(&b.id));
    assert_eq!(ids(&list), ["0199-aaaa", "0199-dddd"]);
    assert_eq!(list[0].title, "Build speed");
    assert_eq!(list[0].messages, Some(2));
    assert_eq!(list[1].title, "Old style prompt");
    assert_eq!(list_sessions("oh-my-codex", d, None).len(), 2);
}

fn sqlite(path: &Path, sql: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let conn = Connection::open(path).unwrap();
    conn.execute_batch(sql).unwrap();
}

#[test]
fn opencode_lists_top_level_sessions_of_the_cwd_with_a_user_message() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let db = d.join("state/.local_share_opencode/opencode.db");
    sqlite(
        &db,
        "CREATE TABLE session_v2 (id TEXT PRIMARY KEY, parent_id TEXT, directory TEXT NOT NULL, title TEXT, time_updated INTEGER NOT NULL, time_archived INTEGER);
         CREATE TABLE session_message (id TEXT PRIMARY KEY, session_id TEXT NOT NULL, type TEXT NOT NULL, data TEXT);
         INSERT INTO session_v2 VALUES ('ses_a', NULL, '/home/developer', 'Refactor', 1797159281519, NULL);
         INSERT INTO session_v2 VALUES ('ses_b', NULL, '/home/developer', 'Empty one', 1797165120505, NULL);
         INSERT INTO session_v2 VALUES ('ses_c', 'ses_a', '/home/developer', 'Child', 1797165120600, NULL);
         INSERT INTO session_v2 VALUES ('ses_d', NULL, '/work/other', 'Other', 1797165120700, NULL);
         INSERT INTO session_v2 VALUES ('ses_e', NULL, '/home/developer', 'Archived', 1797165120800, 1);
         INSERT INTO session_v2 VALUES ('ses_f', NULL, '/home/developer', '', 1797160000000, NULL);
         INSERT INTO session_message VALUES ('1', 'ses_a', 'user', '{}');
         INSERT INTO session_message VALUES ('2', 'ses_a', 'assistant', '{}');
         INSERT INTO session_message VALUES ('3', 'ses_a', 'idle', '{}');
         INSERT INTO session_message VALUES ('4', 'ses_b', 'idle', '{}');
         INSERT INTO session_message VALUES ('5', 'ses_c', 'user', '{}');
         INSERT INTO session_message VALUES ('6', 'ses_d', 'user', '{}');
         INSERT INTO session_message VALUES ('7', 'ses_e', 'user', '{}');
         INSERT INTO session_message VALUES ('8', 'ses_f', 'user', '{}');",
    );
    let list = list_sessions("opencode", d, None);
    assert_eq!(ids(&list), ["ses_f", "ses_a"]);
    assert_eq!(list[1].title, "Refactor");
    assert_eq!(list[1].messages, Some(2));
    assert_eq!(list[1].updated_ms, 1797159281519);
    assert_eq!(list[0].title, UNTITLED);
}

#[test]
fn opencode_with_only_sessions_without_messages_has_none() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    sqlite(
        &d.join("state/.local_share_opencode/opencode.db"),
        "CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
         CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);
         INSERT INTO session_v2 VALUES ('ses_a', NULL, '/home/developer', 'New', 1);",
    );
    assert!(list_sessions("opencode", d, None).is_empty());
    assert!(!any_session("opencode", d, None));
    // A file that is no database, or one without the tables: nothing, no error.
    write(
        &d.join("state/.local_share_opencode/opencode.db"),
        "not sqlite",
    );
    assert!(list_sessions("opencode", d, None).is_empty());
}

#[test]
fn goose_lists_user_sessions_of_the_cwd() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    sqlite(
        &d.join("state/.local_share_goose/sessions/sessions.db"),
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, name TEXT NOT NULL DEFAULT '', description TEXT NOT NULL DEFAULT '', session_type TEXT NOT NULL DEFAULT 'user', working_dir TEXT NOT NULL, updated_at TIMESTAMP, archived_at TIMESTAMP);
         CREATE TABLE messages (id INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL, role TEXT NOT NULL, content_json TEXT NOT NULL);
         INSERT INTO sessions VALUES ('20261212_1', 'New session', '', 'user', '/home/developer', '2026-12-12 19:55:19', NULL);
         INSERT INTO sessions VALUES ('20261212_2', 'Deploy fix', '', 'user', '/home/developer', '2026-12-12 20:00:00', NULL);
         INSERT INTO sessions VALUES ('20261212_3', '', '', 'user', '/home/developer', '2026-12-12 21:00:00', NULL);
         INSERT INTO sessions VALUES ('20261212_4', 'Sub', '', 'sub_agent', '/home/developer', '2026-12-12 22:00:00', NULL);
         INSERT INTO sessions VALUES ('20261212_5', 'Elsewhere', '', 'user', '/work/other', '2026-12-12 22:00:00', NULL);
         INSERT INTO messages (session_id, role, content_json) VALUES ('20261212_1', 'user', '[{\"type\":\"text\",\"text\":\"Check the logs\"}]');
         INSERT INTO messages (session_id, role, content_json) VALUES ('20261212_1', 'assistant', '[]');
         INSERT INTO messages (session_id, role, content_json) VALUES ('20261212_2', 'user', '[]');
         INSERT INTO messages (session_id, role, content_json) VALUES ('20261212_4', 'user', '[]');
         INSERT INTO messages (session_id, role, content_json) VALUES ('20261212_5', 'user', '[]');",
    );
    let list = list_sessions("goose", d, None);
    assert_eq!(
        ids(&list),
        ["20261212_2", "20261212_1"],
        "no empty, sub-agent or other folder"
    );
    assert_eq!(list[0].title, "Deploy fix");
    assert_eq!(
        list[1].title, "Check the logs",
        "the default name is no title"
    );
    assert_eq!(list[1].messages, Some(2));
    assert_eq!(
        list[1].updated_ms,
        parse_time("2026-12-12T19:55:19Z").unwrap()
    );
}

#[test]
fn crush_reads_its_store_in_the_clone() {
    let dir = tempfile::tempdir().unwrap();
    let clone = dir.path().join("clone");
    sqlite(
        &clone.join(".crush/crush.db"),
        "CREATE TABLE sessions (id TEXT PRIMARY KEY, parent_session_id TEXT, title TEXT, message_count INTEGER, updated_at INTEGER);
         INSERT INTO sessions VALUES ('c1', NULL, 'Crush work', 4, 1797000000);
         INSERT INTO sessions VALUES ('c2', NULL, 'Empty', 0, 1797000100);
         INSERT INTO sessions VALUES ('c3', 'c1', 'Task', 2, 1797000200);",
    );
    let list = list_sessions("crush", dir.path(), Some(&clone));
    assert_eq!(ids(&list), ["c1"]);
    assert_eq!(list[0].updated_ms, 1_797_000_000_000);
    assert_eq!(list[0].messages, Some(4));
    assert!(list_sessions("crush", dir.path(), None).is_empty());
}

#[test]
fn cursor_reads_chat_folders_and_their_meta_name() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let chats = d
        .join("state/.cursor/chats")
        .join(md5_hex(b"/home/developer"));
    let meta = r#"{"agentId":"chat-1","name":"Cursor chat","createdAt":1}"#;
    let hex: String = meta.bytes().map(|b| format!("{b:02x}")).collect();
    sqlite(
        &chats.join("chat-1/store.db"),
        &format!("CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT); INSERT INTO meta VALUES ('0', '{hex}');"),
    );
    write(&chats.join("chat-2/store.db"), "not sqlite");
    age(&chats.join("chat-2/store.db"), 600);
    std::fs::create_dir_all(chats.join("no-store")).unwrap();
    let list = list_sessions("cursor", d, None);
    assert_eq!(ids(&list), ["chat-1", "chat-2"]);
    assert_eq!(list[0].title, "Cursor chat");
    assert_eq!(list[1].title, UNTITLED);
    assert_eq!(list[0].messages, None);
}

#[test]
fn aider_and_unknown_agents_have_none() {
    let dir = tempfile::tempdir().unwrap();
    write(&dir.path().join("state/.aider/.aider.chat.history.md"), "x");
    assert!(list_sessions("aider", dir.path(), None).is_empty());
    assert!(list_sessions("mystery", dir.path(), None).is_empty());
}

#[test]
fn at_most_max_sessions_are_listed() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(CLAUDE_DIR);
    for i in 0..(MAX_SESSIONS + 5) {
        write(
            &p.join(format!("s{i:03}.jsonl")),
            &claude_line("user", r#""message":{"content":"hi"}"#),
        );
    }
    assert_eq!(
        list_sessions("claude", dir.path(), None).len(),
        MAX_SESSIONS
    );
}

#[test]
fn ids_resume_by_id_refuses_are_not_listed() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(CLAUDE_DIR);
    write(
        &p.join("bad id.jsonl"),
        &claude_line("user", r#""message":{"content":"hi"}"#),
    );
    assert!(list_sessions("claude", dir.path(), None).is_empty());
}
