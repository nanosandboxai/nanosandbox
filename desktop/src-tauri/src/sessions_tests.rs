//! `sessions` tests: synthetic stores per agent in a temp sandbox folder
//! (never the real HOME).

use super::*;
use crate::home_talks::Place;
use std::path::PathBuf;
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
    assert_eq!(any_session("claude", d, None), Ok(true));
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

/// A store that has a table of a module our SQLite lacks, beside those we read, is
/// read all the same: full text search is left out (`LIBSQLITE3_FLAGS` in
/// `.cargo/config.toml`). `no_such` is one that every SQLite lacks, however it is
/// built.
#[test]
fn a_store_with_a_table_of_a_missing_module_is_read() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let db = d.join("state/.local_share_opencode/opencode.db");
    sqlite(
        &db,
        "CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
         CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);
         INSERT INTO session_v2 VALUES ('ses_a', NULL, '/home/developer', 'Refactor', 1);
         INSERT INTO session_message VALUES ('1', 'ses_a', 'user');
         PRAGMA writable_schema = ON;
         INSERT INTO sqlite_master (type, name, tbl_name, rootpage, sql) VALUES
           ('table', 'search', 'search', 0, 'CREATE VIRTUAL TABLE search USING no_such(text)'),
           ('trigger', 'indexed', 'session_message', 0, 'CREATE TRIGGER indexed AFTER INSERT ON session_message BEGIN INSERT INTO search VALUES (new.id); END');",
    );
    let conn = Connection::open(&db).unwrap();
    let used = conn.query_row("SELECT count(*) FROM search", [], |r| r.get::<_, i64>(0));
    assert_eq!(used.unwrap_err().to_string(), "no such module: no_such");
    let list = list_sessions("opencode", d, None);
    assert_eq!(ids(&list), ["ses_a"]);
    assert_eq!(list[0].title, "Refactor");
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
    assert_eq!(any_session("opencode", d, None), Ok(false));
    // A file that is no database: unreadable (never "no conversation").
    write(
        &d.join("state/.local_share_opencode/opencode.db"),
        "not sqlite",
    );
    assert_eq!(read_sessions("opencode", d, None), Err(Unreadable));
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
        &format!(
            "CREATE TABLE meta (key TEXT PRIMARY KEY, value TEXT); INSERT INTO meta VALUES ('0', '{hex}');
             CREATE TABLE blobs (id TEXT PRIMARY KEY, data BLOB); INSERT INTO blobs VALUES ('b1', x'00');"
        ),
    );
    // An empty chat (no blob): not listed. One it can't read: skipped.
    sqlite(
        &chats.join("chat-3/store.db"),
        "CREATE TABLE meta (key TEXT, value TEXT); CREATE TABLE blobs (id TEXT, data BLOB);",
    );
    write(&chats.join("chat-2/store.db"), "not sqlite");
    age(&chats.join("chat-2/store.db"), 600);
    std::fs::create_dir_all(chats.join("no-store")).unwrap();
    let list = list_sessions("cursor", d, None);
    assert_eq!(ids(&list), ["chat-1"]);
    assert_eq!(list[0].title, "Cursor chat");
    assert_eq!(list[0].messages, None);
    assert_eq!(
        find_session("cursor", d, None, "chat-1")
            .unwrap()
            .map(|s| s.id),
        Some("chat-1".into())
    );
    assert_eq!(find_session("cursor", d, None, "chat-3"), Ok(None));
    assert_eq!(find_session("cursor", d, None, "chat-2"), Err(Unreadable));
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

/// The guest's database files are never opened: only copies are read, so
/// the store, its `-wal` and its `-shm` stay byte- and mtime-unchanged while
/// the agent (a writer holding the WAL open) keeps working.
#[test]
fn the_guests_database_files_are_never_touched() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let db = d.join("state/.local_share_opencode/opencode.db");
    std::fs::create_dir_all(db.parent().unwrap()).unwrap();
    let writer = Connection::open(&db).unwrap();
    writer
        .execute_batch(
            "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0;
             CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
             CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);
             INSERT INTO session_v2 VALUES ('ses_w', NULL, '/home/developer', 'In the WAL', 5);
             INSERT INTO session_message VALUES ('1', 'ses_w', 'user');",
        )
        .unwrap();
    let side = |ext: &str| {
        let mut p = db.as_os_str().to_owned();
        p.push(ext);
        PathBuf::from(p)
    };
    let snap = |p: &Path| {
        let m = std::fs::metadata(p).unwrap();
        (std::fs::read(p).unwrap(), m.modified().unwrap(), m.len())
    };
    let files = [db.clone(), side("-wal"), side("-shm")];
    for f in &files {
        assert!(f.is_file(), "{f:?}");
    }
    let before: Vec<_> = files.iter().map(|f| snap(f)).collect();
    std::thread::sleep(std::time::Duration::from_millis(20));
    // Read through every path: the list, the continue check, the lookup.
    let list = list_sessions("opencode", d, None);
    assert_eq!(ids(&list), ["ses_w"], "rows still in the WAL are read");
    assert_eq!(any_session("opencode", d, None), Ok(true));
    assert!(find_session("opencode", d, None, "ses_w")
        .unwrap()
        .is_some());
    let after: Vec<_> = files.iter().map(|f| snap(f)).collect();
    assert!(before == after, "the guest's files changed");
    drop(writer);
}

/// A malformed store never fails the UI: unreadable (SQLite) or skipped
/// (JSON lines), never a panic; a view where a table is expected is refused.
#[test]
fn malformed_stores_are_unreadable_or_skipped() {
    let opencode = "state/.local_share_opencode/opencode.db";
    let goose = "state/.local_share_goose/sessions/sessions.db";
    let cases: Vec<(&str, &str, &str)> = vec![
        ("opencode", opencode, "CREATE TABLE other (x);"),
        (
            "opencode",
            opencode,
            "CREATE TABLE real (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
             CREATE VIEW session_v2 AS SELECT * FROM real;
             CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);",
        ),
        (
            "opencode",
            opencode,
            "CREATE TABLE session_v2 (id TEXT); CREATE TABLE session_message (id TEXT);",
        ),
        ("goose", goose, "CREATE TABLE sessions (id TEXT);"),
    ];
    for (agent, path, sql) in cases {
        let dir = tempfile::tempdir().unwrap();
        sqlite(&dir.path().join(path), sql);
        assert_eq!(
            read_sessions(agent, dir.path(), None),
            Err(Unreadable),
            "{agent}: {sql}"
        );
    }
    // A folder or a symlink where the database should be: unreadable.
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(dir.path().join(opencode)).unwrap();
    assert_eq!(read_sessions("opencode", dir.path(), None), Err(Unreadable));
    // JSON lines: truncated, invalid UTF-8, not objects: skipped lines.
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(CLAUDE_DIR).join("m-1.jsonl");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    let mut bytes = b"[1,2]\n\"str\"\n\xff\xfe\n{\"type\":\"user\",\"message\":{\"content\":\"ok\"}}\n{\"type\":\"us".to_vec();
    bytes.extend_from_slice(b"\n");
    std::fs::write(&p, bytes).unwrap();
    let list = list_sessions("claude", dir.path(), None);
    assert_eq!(ids(&list), ["m-1"]);
    assert_eq!(list[0].title, "ok");
}

/// Only regular files are read: a FIFO or a symlink in the guest's state
/// never blocks or redirects a read.
#[cfg(unix)]
#[test]
fn special_files_are_not_read() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let proj = d.join("state/.gemini/tmp/developer");
    std::fs::create_dir_all(proj.join("chats")).unwrap();
    // A FIFO as `.project_root` and as the Codex index: never opened.
    let fifo = |p: &Path| {
        let c = std::ffi::CString::new(p.to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0);
    };
    fifo(&proj.join(".project_root"));
    assert_eq!(read_sessions("gemini", d, None), Ok(vec![]));
    std::fs::create_dir_all(d.join("state/.codex")).unwrap();
    fifo(&d.join("state/.codex/session_index.jsonl"));
    assert_eq!(read_sessions("codex", d, None), Ok(vec![]));
    // A symlinked transcript is not followed.
    let outside = d.join("outside.jsonl");
    write(
        &outside,
        &claude_line("user", r#""message":{"content":"hi"}"#),
    );
    std::fs::create_dir_all(d.join(CLAUDE_DIR)).unwrap();
    std::os::unix::fs::symlink(&outside, d.join(CLAUDE_DIR).join("ln.jsonl")).unwrap();
    assert!(list_sessions("claude", d, None).is_empty());
    assert_eq!(find_session("claude", d, None, "ln"), Ok(None));
}

/// Claude: a sub-agent's sidechain, sidechain lines and a compaction
/// summary are not conversations to resume.
#[test]
fn claude_skips_sidechains_and_compaction_summaries() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join(CLAUDE_DIR);
    write(
        &p.join("agent-1a2b.jsonl"),
        &claude_line("user", r#""message":{"content":"task"}"#),
    );
    write(
        &p.join("side-1.jsonl"),
        &claude_line("user", r#""isSidechain":true,"message":{"content":"sub"}"#),
    );
    write(
        &p.join("main-1.jsonl"),
        &[
            claude_line("user", r#""isCompactSummary":true,"message":{"content":"This session is being continued"}"#),
            claude_line("user", r#""message":{"content":"Real prompt"}"#),
        ]
        .join("\n"),
    );
    let list = list_sessions("claude", dir.path(), None);
    assert_eq!(ids(&list), ["main-1"]);
    assert_eq!(list[0].title, "Real prompt");
    assert_eq!(list[0].messages, Some(1));
}

/// One id is looked up by its file or row, and only a listed one is found.
#[test]
fn find_session_looks_up_one_id() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let p = d.join(CLAUDE_DIR);
    write(
        &p.join("a-1.jsonl"),
        &claude_line("user", r#""message":{"content":"one"}"#),
    );
    write(&p.join("b-2.jsonl"), r#"{"type":"summary","summary":"x"}"#);
    assert_eq!(
        find_session("claude", d, None, "a-1")
            .unwrap()
            .unwrap()
            .title,
        "one"
    );
    assert_eq!(
        find_session("claude", d, None, "b-2"),
        Ok(None),
        "no user message"
    );
    assert_eq!(find_session("claude", d, None, "zz"), Ok(None));
    assert_eq!(find_session("claude", d, None, "--help"), Ok(None));
    let s = d.join("state/.codex/sessions/2026/12/13");
    write(
        &s.join("rollout-2026-12-13T10-00-00-0199-aaaa.jsonl"),
        &[
            r#"{"type":"session_meta","payload":{"git":{"id":"not-this"},"id":"0199-aaaa","cwd":"/home/developer"}}"#,
            r#"{"type":"event_msg","payload":{"type":"user_message","message":"Go"}}"#,
        ]
        .join("\n"),
    );
    assert_eq!(
        find_session("codex", d, None, "0199-aaaa")
            .unwrap()
            .map(|s| s.id),
        Some("0199-aaaa".into()),
        "the id is the meta's payload.id"
    );
    sqlite(
        &d.join("state/.local_share_goose/sessions/sessions.db"),
        "CREATE TABLE sessions (id TEXT, name TEXT, description TEXT, session_type TEXT, working_dir TEXT, updated_at TEXT, archived_at TEXT);
         CREATE TABLE messages (id INTEGER PRIMARY KEY, session_id TEXT, role TEXT, content_json TEXT);
         INSERT INTO sessions VALUES ('g1', 'One', '', 'user', '/home/developer', '2026-12-12 10:00:00', NULL);
         INSERT INTO sessions VALUES ('g2', 'Two', '', 'user', '/home/developer', '2026-12-12 11:00:00', NULL);
         INSERT INTO messages (session_id, role, content_json) VALUES ('g1', 'user', '[]'), ('g2', 'user', '[]');",
    );
    assert_eq!(
        find_session("goose", d, None, "g1").unwrap().unwrap().title,
        "One"
    );
    assert_eq!(find_session("goose", d, None, "g3"), Ok(None));
}

/// Gemini: a whole-JSON chat larger than the cap is skipped, not read.
#[test]
fn an_oversize_gemini_json_chat_is_skipped() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let proj = d.join("state/.gemini/tmp/developer");
    write(&proj.join(".project_root"), "/home/developer");
    let big = format!(
        r#"{{"sessionId":"big-1","pad":"{}","messages":[{{"type":"user","content":"hi"}}]}}"#,
        "x".repeat(MAX_FILE_BYTES as usize)
    );
    write(&proj.join("chats/session-big.json"), &big);
    assert!(list_sessions("gemini", d, None).is_empty());
}

// ---- delete ---------------------------------------------------------------

/// A Claude Code conversation file under the sandbox's projects folder.
fn claude_chat(d: &Path, id: &str) -> PathBuf {
    let path = d.join(CLAUDE_DIR).join(format!("{id}.jsonl"));
    write(
        &path,
        &claude_line("user", r#""message":{"role":"user","content":"Hello"}"#),
    );
    path
}

/// Only the agents that keep one file per conversation can delete one.
#[test]
fn can_delete_only_file_per_conversation_stores() {
    for agent in ["claude", "oh-my-claude", "codex", "oh-my-codex", "gemini"] {
        assert!(can_delete(agent), "{agent}");
    }
    for agent in [
        "opencode",
        "crush",
        "goose",
        "cursor",
        "oh-my-openagent",
        "aider",
        "",
    ] {
        assert!(!can_delete(agent), "{agent}");
    }
}

/// Claude Code, Codex and Gemini: the delete removes the file the reader
/// listed for the id, and nothing else.
#[test]
fn delete_removes_the_conversation_file_per_agent() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // Claude Code: `<id>.jsonl`.
    let a = claude_chat(d, "aaaa-1");
    let b = claude_chat(d, "bbbb-2");
    assert_eq!(
        delete_session("claude", &mut Place::own(d), None, "aaaa-1"),
        Ok(())
    );
    assert!(!a.exists());
    assert!(b.exists());
    assert_eq!(ids(&list_sessions("claude", d, None)), ["bbbb-2"]);
    // Codex: its rollout file, found by the meta's id.
    let s = d.join("state/.codex/sessions/2026/12/13");
    let rollout = |file: &str, id: &str| {
        let p = s.join(file);
        write(
            &p,
            &[
                format!(
                    r#"{{"type":"session_meta","payload":{{"id":"{id}","cwd":"/home/developer"}}}}"#
                ),
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"Go"}}"#.into(),
            ]
            .join("\n"),
        );
        p
    };
    let r1 = rollout("rollout-2026-12-13T10-00-00-0199-aaaa.jsonl", "0199-aaaa");
    let r2 = rollout("rollout-2026-12-13T11-00-00-0199-bbbb.jsonl", "0199-bbbb");
    assert_eq!(
        delete_session("codex", &mut Place::own(d), None, "0199-aaaa"),
        Ok(())
    );
    assert!(!r1.exists());
    assert!(r2.exists());
    assert_eq!(
        delete_session("oh-my-codex", &mut Place::own(d), None, "0199-bbbb"),
        Ok(())
    );
    assert!(!r2.exists());
    // Gemini: its chat file, found by `sessionId`.
    let proj = d.join("state/.gemini/tmp/developer");
    write(&proj.join(".project_root"), "/home/developer");
    let chat = proj.join("chats/session-2026-12-13T09-00-cccc.jsonl");
    write(
        &chat,
        &[
            r#"{"sessionId":"cccc-3333"}"#,
            r#"{"type":"user","content":"Rename it"}"#,
        ]
        .join("\n"),
    );
    let other = proj.join("chats/session-2026-12-13T10-00-dddd.jsonl");
    write(
        &other,
        &[
            r#"{"sessionId":"dddd-4444"}"#,
            r#"{"type":"user","content":"Keep me"}"#,
        ]
        .join("\n"),
    );
    assert_eq!(
        delete_session("gemini", &mut Place::own(d), None, "cccc-3333"),
        Ok(())
    );
    assert!(!chat.exists());
    assert!(other.exists());
    assert!(proj.join(".project_root").exists());
}

/// An id the readers' own listing does not return is never deleted: an
/// invalid one, one of another folder, one not saved, and a database
/// store's.
#[test]
fn delete_refuses_an_id_the_list_does_not_return() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let a = claude_chat(d, "aaaa-1");
    for id in ["", "../aaaa-1", "-rf", "aaaa-1/../../x", "zzzz"] {
        assert_eq!(
            delete_session("claude", &mut Place::own(d), None, id),
            Err(DeleteRefused::NotListed),
            "{id:?}"
        );
    }
    // A conversation of another folder.
    let other = d.join("state/.claude/projects/-work-other/eeee-5.jsonl");
    write(
        &other,
        &claude_line("user", r#""message":{"role":"user","content":"x"}"#),
    );
    assert_eq!(
        delete_session("claude", &mut Place::own(d), None, "eeee-5"),
        Err(DeleteRefused::NotListed)
    );
    assert!(other.exists());
    // A conversation file with no prompt is not listed either.
    let empty = d.join(CLAUDE_DIR).join("ffff-6.jsonl");
    write(&empty, r#"{"type":"summary","summary":"s"}"#);
    assert_eq!(
        delete_session("claude", &mut Place::own(d), None, "ffff-6"),
        Err(DeleteRefused::NotListed)
    );
    assert!(empty.exists());
    // A database store is never written.
    assert_eq!(
        delete_session("goose", &mut Place::own(d), None, "g1"),
        Err(DeleteRefused::Unsupported)
    );
    assert!(a.exists());
}

/// A conversation folder that leads out of the sandbox's state folder
/// (a symlinked projects folder) is refused; the file stays.
#[cfg(unix)]
#[test]
fn delete_refuses_a_path_outside_the_state_folder() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let outside = tempfile::tempdir().unwrap();
    let target = outside.path().join("aaaa-1.jsonl");
    write(
        &target,
        &claude_line("user", r#""message":{"role":"user","content":"Hello"}"#),
    );
    std::fs::create_dir_all(d.join("state/.claude/projects")).unwrap();
    std::os::unix::fs::symlink(outside.path(), d.join(CLAUDE_DIR)).unwrap();
    // The reader follows the folder: it lists the conversation.
    assert_eq!(ids(&list_sessions("claude", d, None)), ["aaaa-1"]);
    assert_eq!(
        delete_session("claude", &mut Place::own(d), None, "aaaa-1"),
        Err(DeleteRefused::Outside)
    );
    assert!(target.exists());
}

/// Links are never deleted through: a symlinked conversation file is not
/// listed (so not deleted), and a folder link that stays inside the state
/// folder is refused as a link.
#[cfg(unix)]
#[test]
fn delete_refuses_links() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    // The file itself a link.
    let real = d.join("state/elsewhere/aaaa-1.jsonl");
    write(
        &real,
        &claude_line("user", r#""message":{"role":"user","content":"Hello"}"#),
    );
    std::fs::create_dir_all(d.join(CLAUDE_DIR)).unwrap();
    std::os::unix::fs::symlink(&real, d.join(CLAUDE_DIR).join("aaaa-1.jsonl")).unwrap();
    assert_eq!(
        delete_session("claude", &mut Place::own(d), None, "aaaa-1"),
        Err(DeleteRefused::NotListed)
    );
    assert!(real.exists());
    // The projects folder a link to another folder inside state/.
    let dir2 = tempfile::tempdir().unwrap();
    let d2 = dir2.path();
    let inner = d2.join("state/moved/bbbb-2.jsonl");
    write(
        &inner,
        &claude_line("user", r#""message":{"role":"user","content":"Hi"}"#),
    );
    std::fs::create_dir_all(d2.join("state/.claude/projects")).unwrap();
    std::os::unix::fs::symlink(d2.join("state/moved"), d2.join(CLAUDE_DIR)).unwrap();
    assert_eq!(ids(&list_sessions("claude", d2, None)), ["bbbb-2"]);
    assert_eq!(
        delete_session("claude", &mut Place::own(d2), None, "bbbb-2"),
        Err(DeleteRefused::Link)
    );
    assert!(inner.exists());
}

/// A delete looks for the id past the listing's caps: every Codex rollout
/// of that id goes, even beyond [`MAX_SESSIONS`] / [`MAX_FILES`].
#[test]
fn delete_removes_every_copy_past_the_listing_cap() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let s = d.join("state/.codex/sessions/2026/12/13");
    let n = MAX_FILES + 10;
    for i in 0..n {
        write(
            &s.join(format!("rollout-2026-12-13T10-00-{i:04}-0199-dup.jsonl")),
            &[
                r#"{"type":"session_meta","payload":{"id":"0199-dup","cwd":"/home/developer"}}"#,
                r#"{"type":"event_msg","payload":{"type":"user_message","message":"Go"}}"#,
            ]
            .join("\n"),
        );
    }
    assert_eq!(
        delete_session("codex", &mut Place::own(d), None, "0199-dup"),
        Ok(())
    );
    assert_eq!(std::fs::read_dir(&s).unwrap().count(), 0);
}

fn cached(agent: &str, d: &Path, c: &mut ListCache) -> Vec<AgentSession> {
    read_sessions_touched(agent, d, Some(d), Some(c)).unwrap().0
}

/// A second listing reads only the file that changed, drops a deleted one
/// and answers as a listing from disk does; one bounded by the files there.
#[test]
fn a_listing_reads_again_only_what_changed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for i in 0..5 {
        let p = claude_chat(d, &format!("c{i}"));
        age(&p, 100 + i);
    }
    let mut c = ListCache::default();
    let first = cached("claude", d, &mut c);
    assert_eq!((first.len(), c.reads), (5, 5));
    assert_eq!(cached("claude", d, &mut c), first);
    assert_eq!(c.reads, 5, "nothing changed");
    let p = d.join(CLAUDE_DIR).join("c3.jsonl");
    write(
        &p,
        &claude_line("user", r#""message":{"content":"Another title"}"#),
    );
    let now = cached("claude", d, &mut c);
    assert_eq!(c.reads, 6);
    assert_eq!(
        (now[0].id.as_str(), now[0].title.as_str()),
        ("c3", "Another title")
    );
    assert_eq!(now, read_sessions("claude", d, None).unwrap());
    // Replaced by another file of the same size and time: its inode differs.
    let times = std::fs::metadata(&p).unwrap().modified().unwrap();
    let other = d.join("other");
    write(
        &other,
        &claude_line("user", r#""message":{"content":"Another tible"}"#),
    );
    std::fs::File::options()
        .write(true)
        .open(&other)
        .unwrap()
        .set_modified(times)
        .unwrap();
    std::fs::rename(&other, &p).unwrap();
    if cfg!(unix) {
        assert_eq!(cached("claude", d, &mut c)[0].title, "Another tible");
    }
    std::fs::remove_file(&p).unwrap();
    assert_eq!(cached("claude", d, &mut c).len(), 4);
    assert_eq!(c.files.len(), 4, "only what is there is kept");
}

/// A database is copied again only when it (or its `-wal`) changed; of
/// Cursor's chats only the changed one.
#[test]
fn a_database_is_read_again_only_when_it_changed() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let db = d.join(".crush/crush.db");
    sqlite(
        &db,
        "CREATE TABLE sessions (id TEXT, parent_session_id TEXT, title TEXT, message_count INTEGER, updated_at INTEGER, created_at INTEGER);
         INSERT INTO sessions VALUES ('a', NULL, 'A', 1, 1797159000, 1797158000);",
    );
    let mut c = ListCache::default();
    let (list, written) = read_sessions_touched("crush", d, Some(d), Some(&mut c)).unwrap();
    assert_eq!(ids(&list), ["a"]);
    assert_eq!(written["a"].created_ms, Some(1_797_158_000_000));
    assert!(!written["a"].file);
    cached("crush", d, &mut c);
    assert_eq!(c.reads, 1);
    sqlite(
        &db,
        "INSERT INTO sessions VALUES ('b', NULL, 'B', 1, 1797159100, 1797159100);",
    );
    assert_eq!(ids(&cached("crush", d, &mut c)), ["b", "a"]);
    assert_eq!(c.reads, 2);

    let chats = d
        .join("state/.cursor/chats")
        .join(md5_hex(b"/home/developer"));
    let blob = |id: &str, n: u32| {
        sqlite(
            &chats.join(id).join("store.db"),
            &format!("CREATE TABLE IF NOT EXISTS meta (key TEXT, value TEXT); CREATE TABLE IF NOT EXISTS blobs (id TEXT, data BLOB); INSERT INTO blobs VALUES ('{n}', x'00');"),
        )
    };
    for id in ["x", "y", "z"] {
        blob(id, 1);
    }
    let mut c = ListCache::default();
    assert_eq!(cached("cursor", d, &mut c).len(), 3);
    blob("y", 2);
    assert_eq!(cached("cursor", d, &mut c).len(), 3);
    assert_eq!(c.reads, 4);
}

/// The panel and the sheet ask at once: one read. A renamed Codex
/// conversation shows its name though its rollout did not change.
#[test]
fn panes_share_one_listing_and_codex_names_stay_fresh() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    for i in 0..4 {
        claude_chat(d, &format!("c{i}"));
    }
    let caches = ListCaches::default();
    std::thread::scope(|s| {
        for _ in 0..2 {
            s.spawn(|| {
                let c = caches.of(1);
                assert_eq!(cached("claude", d, &mut c.lock().unwrap()).len(), 4);
            });
        }
    });
    assert_eq!(caches.of(1).lock().unwrap().reads, 4);
    caches.retain(|id| id != 1);
    assert_eq!(
        caches.of(1).lock().unwrap().reads,
        0,
        "dropped with its pane"
    );

    write(
        &d.join("state/.codex/sessions/2026/01/01/rollout-1-a.jsonl"),
        "{\"type\":\"session_meta\",\"payload\":{\"id\":\"a\",\"cwd\":\"/home/developer\"}}\n{\"type\":\"event_msg\",\"payload\":{\"type\":\"user_message\",\"message\":\"hi\"}}",
    );
    let mut c = ListCache::default();
    assert_eq!(cached("codex", d, &mut c)[0].title, "hi");
    write(
        &d.join("state/.codex/session_index.jsonl"),
        r#"{"id":"a","thread_name":"Renamed"}"#,
    );
    assert_eq!(cached("codex", d, &mut c)[0].title, "Renamed");
    assert_eq!(c.reads, 1);
}

/// Past the budget the newest are listed, the rest with the next listings;
/// a store is never called empty because of it.
#[test]
fn a_listing_over_its_budget_keeps_the_newest() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let dirp = d.join(CLAUDE_DIR);
    for i in 0..6u64 {
        age(&claude_chat(d, &format!("c{i}")), 100 + i);
    }
    let size = std::fs::metadata(dirp.join("c0.jsonl")).unwrap().len();
    let cell = RefCell::new(ListCache::default());
    let q = Query {
        budget: size * 2,
        cache: Some(&cell),
        ..FULL
    };
    let list = || -> Vec<String> {
        claude(&dirp, q)
            .unwrap()
            .into_iter()
            .map(|(s, _)| s.id)
            .collect()
    };
    assert_eq!(list(), ["c0", "c1"]);
    assert!(cell.borrow().more());
    assert_eq!(list(), ["c0", "c1", "c2", "c3"]);
    assert!(cell.borrow().more());
    assert_eq!(list().len(), 6);
    assert!(!cell.borrow().more(), "nothing left out");
    // The newest hold no conversation: can't tell, not "none".
    let empty = r#"{"type":"assistant","message":{}}"#;
    for i in 0..3 {
        write(&dirp.join(format!("e{i}.jsonl")), empty);
    }
    let q = Query { budget: 1, ..FULL };
    assert!(claude(&dirp, q).is_err());
}

/// Not a check but a measurement (`--ignored --nocapture`): one read of 50
/// conversations of 5 MB, one of them being written.
#[test]
#[ignore = "a measurement: writes 250 MB"]
fn measure_one_read() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let p = d.join(CLAUDE_DIR);
    let line = claude_line(
        "assistant",
        &format!(
            r#""message":{{"id":"m","role":"assistant","content":[{{"type":"text","text":"{}"}}]}}"#,
            "lorem ipsum ".repeat(200)
        ),
    );
    let mut body = claude_line("user", r#""message":{"content":"hi"}"#);
    while body.len() < 5 * 1024 * 1024 {
        body.push('\n');
        body.push_str(&line);
    }
    for i in 0..50 {
        write(&p.join(format!("c{i}.jsonl")), &body);
    }
    let time = |what: &str, f: &mut dyn FnMut()| {
        let t = Instant::now();
        f();
        eprintln!("{what}: {:?}", t.elapsed());
    };
    let mut c = ListCache::default();
    for _ in 0..2 {
        time("every file (before)", &mut || {
            assert_eq!(read_sessions("claude", d, None).unwrap().len(), 50);
        });
    }
    time("first, filling the cache", &mut || {
        drop(cached("claude", d, &mut c))
    });
    time("nothing changed", &mut || drop(cached("claude", d, &mut c)));
    for i in 0..2 {
        write(
            &p.join("c7.jsonl"),
            &format!("{body}\n{}", line.repeat(i + 1)),
        );
        time("one changed", &mut || drop(cached("claude", d, &mut c)));
    }
}

/// Files that can't be made out are read every time: when they alone use up
/// the budget, reading again would never end, so it is not asked for.
#[test]
fn a_listing_that_gets_no_further_asks_for_no_more() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let store = d.join("state/.codex/sessions");
    let meta = r#"{"type":"session_meta","payload":{"cwd":"/home/developer"}}"#;
    write(&store.join("rollout-9-x.jsonl"), meta);
    write(&store.join("rollout-1-a.jsonl"), meta);
    age(&store.join("rollout-1-a.jsonl"), 100);
    let cell = RefCell::new(ListCache::default());
    let q = Query {
        budget: 1,
        cache: Some(&cell),
        ..FULL
    };
    assert!(codex(&d.join("state/.codex"), "/home/developer", q).is_err());
    assert!(!cell.borrow().more());
}

/// The guest chooses ids and titles: an id resume can't take is never kept,
/// whatever its length, and a title only at its listed length.
#[test]
fn the_cache_keeps_no_long_strings() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let long = "x".repeat(1024 * 1024);
    let rollout = |id: &str| {
        format!(
            "{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"{id}\",\"cwd\":\"/home/developer\"}}}}\n{{\"type\":\"event_msg\",\"payload\":{{\"type\":\"user_message\",\"message\":\"{long}\"}}}}"
        )
    };
    let store = d.join("state/.codex/sessions");
    write(&store.join("rollout-1-a.jsonl"), &rollout("a"));
    write(&store.join("rollout-2-b.jsonl"), &rollout(&long));
    let mut c = ListCache::default();
    assert_eq!(ids(&cached("codex", d, &mut c)), ["a"]);
    assert_eq!(c.files.len(), 2);
    for (_, parsed) in c.files.values() {
        if let Parsed::Session(s) = parsed {
            assert_eq!(s.id, "a");
            assert!(
                s.title.capacity() <= 4 * TITLE_CHARS + 16,
                "{}",
                s.title.capacity()
            );
        }
    }
    sqlite(
        &d.join(".crush/crush.db"),
        &format!(
            "CREATE TABLE sessions (id TEXT, parent_session_id TEXT, title TEXT, message_count INTEGER, updated_at INTEGER);
             INSERT INTO sessions VALUES ('a', NULL, '{long}', 1, 2), ('{long}', NULL, 'B', 1, 1);"
        ),
    );
    let mut c = ListCache::default();
    assert_eq!(ids(&cached("crush", d, &mut c)), ["a"]);
    let rows = &c.rows.as_ref().unwrap().2;
    assert_eq!(rows.len(), 1);
    assert!(rows[0].0.title.capacity() <= 4 * TITLE_CHARS + 16);
}

/// A skipped file costs what was read of it: Codex's other folders little,
/// one whose single line is long all of it.
#[test]
fn a_skipped_file_counts_the_bytes_read() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let store = d.join("state/.codex/sessions");
    let elsewhere = |pad: &str| {
        format!("{{\"type\":\"session_meta\",\"payload\":{{\"id\":\"e\",\"cwd\":\"/elsewhere\",\"pad\":\"{pad}\"}}}}\n")
    };
    let long = "x".repeat(1024 * 1024);
    let read = |text: &str| {
        write(&store.join("rollout-1-e.jsonl"), text);
        let before = BYTES_READ.with(Cell::get);
        codex(&d.join("state/.codex"), "/home/developer", FULL).unwrap();
        BYTES_READ.with(Cell::get) - before
    };
    assert!(read(&format!("{}{long}", elsewhere(""))) <= 64 * 1024);
    assert!(read(&elsewhere(&long)) >= 1024 * 1024);
}

/// Rewritten with its size and modification time put back: still read again.
#[cfg(unix)]
#[test]
fn a_file_with_its_time_put_back_is_read_again() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let p = d.join(CLAUDE_DIR).join("a.jsonl");
    let chat = |t: &str| claude_line("user", &format!(r#""message":{{"content":"{t}"}}"#));
    write(&p, &chat("one"));
    age(&p, 100);
    let at = std::fs::metadata(&p).unwrap().modified().unwrap();
    let mut c = ListCache::default();
    assert_eq!(cached("claude", d, &mut c)[0].title, "one");
    write(&p, &chat("two"));
    std::fs::File::options()
        .write(true)
        .open(&p)
        .unwrap()
        .set_modified(at)
        .unwrap();
    assert_eq!(cached("claude", d, &mut c)[0].title, "two");
}
