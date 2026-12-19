use super::*;

const HOME_KEY: &str = "-home-developer";

/// Whether a change at `rel` under `root_rel`'s folder counts for `agent`.
fn counts(agent: &str, rel: &str) -> bool {
    let d = Path::new("/sb");
    store_roots(agent, d, Some(Path::new("/clone")))
        .iter()
        .any(|r| {
            Path::new(rel)
                .strip_prefix(&r.path)
                .is_ok_and(|p| r.files.counts(p))
        })
}

/// Per agent: the files its reader lists from count, its caches, logs and
/// sub-agents' files do not.
#[test]
fn only_the_agents_own_store_counts() {
    let cursor = format!("/sb/state/.cursor/chats/{}", md5_hex(b"/home/developer"));
    let yes: Vec<(&str, String)> = vec![
        (
            "claude",
            format!("/sb/state/.claude/projects/{HOME_KEY}/a.jsonl"),
        ),
        (
            "oh-my-claude",
            format!("/sb/state/.claude/projects/{HOME_KEY}/a.jsonl"),
        ),
        (
            "codex",
            "/sb/state/.codex/sessions/2026/12/19/rollout-1-a.jsonl".into(),
        ),
        ("codex", "/sb/state/.codex/session_index.jsonl".into()),
        (
            "oh-my-codex",
            "/sb/state/.codex/sessions/2026/12/19/rollout-1-a.jsonl".into(),
        ),
        (
            "gemini",
            "/sb/state/.gemini/tmp/p/chats/session-1.jsonl".into(),
        ),
        (
            "gemini",
            "/sb/state/.gemini/tmp/p/chats/session-1.json".into(),
        ),
        ("gemini", "/sb/state/.gemini/tmp/p/.project_root".into()),
        (
            "oh-my-openagent",
            "/sb/state/.omo/agent/sessions/--home-developer--/1_a.jsonl".into(),
        ),
        (
            "opencode",
            "/sb/state/.local_share_opencode/opencode.db".into(),
        ),
        (
            "opencode",
            "/sb/state/.local_share_opencode/opencode.db-wal".into(),
        ),
        (
            "goose",
            "/sb/state/.local_share_goose/sessions/sessions.db-wal".into(),
        ),
        ("cursor", format!("{cursor}/chat-1/store.db")),
        ("cursor", format!("{cursor}/chat-1/store.db-wal")),
        ("cursor", format!("{cursor}/chat-1")),
        ("crush", "/clone/.crush/crush.db".into()),
        ("crush", "/clone/.crush/crush.db-wal".into()),
    ];
    for (agent, path) in &yes {
        assert!(counts(agent, path), "{agent}: {path}");
    }
    let no: Vec<(&str, String)> = vec![
        (
            "claude",
            format!("/sb/state/.claude/projects/{HOME_KEY}/agent-1.jsonl"),
        ),
        (
            "claude",
            format!("/sb/state/.claude/projects/{HOME_KEY}/a/subagents/x.jsonl"),
        ),
        (
            "claude",
            format!("/sb/state/.claude/projects/{HOME_KEY}/memory/MEMORY.md"),
        ),
        (
            "claude",
            "/sb/state/.claude/projects/-elsewhere/a.jsonl".into(),
        ),
        ("claude", "/sb/state/.claude/statsig/cache.json".into()),
        ("claude", "/sb/state/.claude/history.jsonl".into()),
        ("codex", "/sb/state/.codex/log/codex-tui.log".into()),
        ("codex", "/sb/state/.codex/logs_1.sqlite-wal".into()),
        ("gemini", "/sb/state/.gemini/tmp/p/logs.json".into()),
        ("gemini", "/sb/state/.gemini/settings.json".into()),
        (
            "opencode",
            "/sb/state/.local_share_opencode/opencode.db-shm".into(),
        ),
        (
            "opencode",
            "/sb/state/.local_share_opencode/log/x.log".into(),
        ),
        (
            "goose",
            "/sb/state/.local_share_goose/sessions/sessions.db-shm".into(),
        ),
        ("cursor", format!("{cursor}/chat-1/store.db-shm")),
        ("crush", "/clone/.crush/logs/crush.log".into()),
        ("crush", "/clone/src/main.rs".into()),
        ("aider", "/sb/state/.aider.chat.history.md".into()),
    ];
    for (agent, path) in &no {
        assert!(!counts(agent, path), "{agent}: {path}");
    }
    assert!(store_roots("crush", Path::new("/sb"), None).is_empty());
    assert!(store_roots("aider", Path::new("/sb"), None).is_empty());
}

#[test]
fn opening_a_file_is_no_change() {
    use notify::event::{AccessKind, AccessMode, CreateKind, ModifyKind, RemoveKind};
    assert!(!is_change(&EventKind::Access(AccessKind::Open(
        AccessMode::Any
    ))));
    assert!(is_change(&EventKind::Create(CreateKind::File)));
    assert!(is_change(&EventKind::Modify(ModifyKind::Any)));
    assert!(is_change(&EventKind::Remove(RemoveKind::File)));
}

/// Writes every 100 ms for 11 s: reported at most once per interval, and
/// once more after the last write.
#[test]
fn a_busy_pane_is_capped_and_its_last_change_reported() {
    assert_eq!(every("claude"), FILES_EVERY);
    for agent in ["opencode", "crush", "goose", "cursor"] {
        assert_eq!(every(agent), DATABASE_EVERY, "{agent}");
    }
    for every in [FILES_EVERY, DATABASE_EVERY] {
        let t0 = Instant::now();
        let mut t = Throttle::default();
        let mut reports = Vec::new();
        let mut last_write = t0;
        for tick in 0..300u32 {
            let now = t0 + Duration::from_millis(100) * tick;
            if tick < 110 {
                t.touch(1, every, now);
                last_write = now;
            }
            if !t.due(now).is_empty() {
                reports.push(now);
            }
        }
        for w in reports.windows(2) {
            assert!(w[1] - w[0] >= every, "{every:?}: {:?}", w[1] - w[0]);
        }
        let busy = reports.iter().filter(|r| **r <= last_write).count();
        assert!(busy >= 2, "{every:?}: reported while busy: {busy}");
        let last = *reports.last().unwrap();
        assert!(last >= last_write + DEBOUNCE, "{every:?}");
        assert!(last <= last_write + every + DEBOUNCE, "{every:?}");
    }
}

#[test]
fn a_single_change_is_reported_once_it_settles() {
    let t0 = Instant::now();
    let mut t = Throttle::default();
    t.touch(1, FILES_EVERY, t0);
    assert!(t.due(t0 + DEBOUNCE / 2).is_empty());
    assert_eq!(t.due(t0 + DEBOUNCE), vec![1]);
    assert!(t.due(t0 + DEBOUNCE * 9).is_empty());
    // A pane that is gone is forgotten.
    t.touch(1, FILES_EVERY, t0 + DEBOUNCE);
    t.retain(&HashSet::new());
    assert!(t.due(t0 + FILES_EVERY * 5).is_empty());
}

struct Live {
    rx: mpsc::Receiver<notify::Result<notify::Event>>,
    watcher: notify::RecommendedWatcher,
    watched: Watched,
}

impl Live {
    fn new() -> Live {
        let (tx, rx) = mpsc::channel();
        Live {
            rx,
            watcher: notify::recommended_watcher(tx).unwrap(),
            watched: Watched::default(),
        }
    }

    fn sync(&mut self, wanted: &[(u32, Vec<Root>)]) -> Vec<u32> {
        self.watched.sync(&mut self.watcher, wanted)
    }

    /// The panes reported by what happens within `wait` (until one is, with `first`).
    fn panes(&self, wait: Duration, first: bool) -> Vec<u32> {
        let deadline = Instant::now() + wait;
        let mut seen = Vec::new();
        while Instant::now() < deadline && (!first || seen.is_empty()) {
            if let Ok(Ok(ev)) = self.rx.recv_timeout(Duration::from_millis(100)) {
                if is_change(&ev.kind) {
                    for p in &ev.paths {
                        seen.extend(self.watched.panes_for(p));
                    }
                }
            }
        }
        seen.dedup();
        seen
    }
}

/// A fresh sandbox has no store folder: once the agent makes it, its pane
/// is reported (the first conversation may be in it already) and later
/// writes reach it; a deleted and remade one is watched again.
#[test]
fn a_store_folder_that_appears_later_is_picked_up() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    std::fs::create_dir_all(d.join("state/.claude")).unwrap();
    let wanted = vec![(7, store_roots("claude", d, None))];
    let mut live = Live::new();
    assert!(live.sync(&wanted).is_empty());
    let store = d.join("state/.claude/projects").join(HOME_KEY);
    std::fs::create_dir_all(&store).unwrap();
    std::fs::write(store.join("a.jsonl"), "{}").unwrap();
    assert_eq!(live.sync(&wanted), vec![7]);
    assert!(live.sync(&wanted).is_empty(), "nothing new");
    // Watching may start a moment after `watch` returns: drain what it finds.
    live.panes(Duration::from_millis(700), false);
    std::fs::write(store.join("a.jsonl"), "{}\n{}").unwrap();
    assert_eq!(live.panes(Duration::from_secs(10), true), vec![7]);
    live.panes(Duration::from_millis(700), false);
    std::fs::remove_file(store.join("a.jsonl")).unwrap();
    assert_eq!(live.panes(Duration::from_secs(10), true), vec![7]);
    // Gone, then made again.
    std::fs::remove_dir_all(&store).unwrap();
    assert_eq!(live.sync(&wanted), vec![7]);
    std::fs::create_dir_all(&store).unwrap();
    assert_eq!(live.sync(&wanted), vec![7]);
    live.panes(Duration::from_millis(700), false);
    std::fs::write(store.join("b.jsonl"), "{}").unwrap();
    assert_eq!(live.panes(Duration::from_secs(10), true), vec![7]);
}

/// Reading a database store (a copy of it) is no change to it: the read a
/// report causes never causes the next report.
#[test]
fn reading_a_store_reports_nothing() {
    let dir = tempfile::tempdir().unwrap();
    let d = dir.path();
    let store = d.join("state/.local_share_opencode");
    std::fs::create_dir_all(&store).unwrap();
    rusqlite::Connection::open(store.join("opencode.db"))
        .unwrap()
        .execute_batch(
            "CREATE TABLE session_v2 (id TEXT, parent_id TEXT, directory TEXT, title TEXT, time_updated INTEGER);
             CREATE TABLE session_message (id TEXT, session_id TEXT, type TEXT);",
        )
        .unwrap();
    let mut live = Live::new();
    live.sync(&[(3, store_roots("opencode", d, None))]);
    live.panes(Duration::from_millis(1500), false);
    assert_eq!(
        crate::sessions::read_sessions("opencode", d, None),
        Ok(vec![])
    );
    assert!(live.panes(Duration::from_millis(1500), false).is_empty());
}

/// The guest can make its store a link: a folder outside the sandbox is
/// not watched.
#[cfg(unix)]
#[test]
fn a_store_linked_outside_the_sandbox_is_not_watched() {
    let dir = tempfile::tempdir().unwrap();
    let outside = dir.path().join("outside");
    let d = dir.path().join("sb");
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::create_dir_all(d.join("state/.claude/projects")).unwrap();
    std::os::unix::fs::symlink(&outside, d.join("state/.claude/projects").join(HOME_KEY)).unwrap();
    let mut live = Live::new();
    assert!(live
        .sync(&[(1, store_roots("claude", &d, None))])
        .is_empty());
    assert!(live.watched.roots.is_empty());
}
