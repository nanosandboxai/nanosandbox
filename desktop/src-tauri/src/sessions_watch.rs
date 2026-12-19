//! Live Sessions: the sandbox panel's Sessions section and the
//! Conversations sheet follow what the agent saves, without Refresh.
//!
//! An agent keeps its conversations in the sandbox's `state/` folder (Crush
//! in the project clone), which the VM mounts from the host, so its writes
//! reach the host's change notifications, as in [`crate::files_watch`]. One
//! thread watches each pane's store folders ([`store_roots`]); a change to a
//! file a reader of [`crate::sessions`] uses ([`Root::counts`]: never the
//! agent's caches and logs) marks the pane, and the WebView gets
//! [`SESSIONS_EVENT`] with the pane id, then reads the list again
//! (`pane_sessions`).
//!
//! An agent writes all the time while it answers and a read of a database
//! store copies it, so a busy pane is reported at most every
//! [`FILES_EVERY`] / [`DATABASE_EVERY`] ([`Throttle`]); the report after its
//! last write always goes out. A store folder appears with the first
//! conversation: the watched set is matched to the panes and to what exists
//! every [`SYNC_EVERY`], and a change of it reports the panes. [`report`]
//! says at once that a pane's agent was opened on another conversation.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use notify::{EventKind, RecursiveMode, Watcher};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::workspace::Workspace;
use crate::resume::{claude_project_key, md5_hex, omo_session_key, workdir};

/// Event to the WebView: a pane's conversations, or the one it has open,
/// may differ (payload: the pane id).
pub const SESSIONS_EVENT: &str = "app://pane-sessions";
/// Quiet time after a store's last change before its pane is reported.
pub const DEBOUNCE: Duration = Duration::from_millis(400);
/// A busy pane is reported at most this often (a store of files).
pub const FILES_EVERY: Duration = Duration::from_secs(2);
/// A busy pane is reported at most this often (a database store: a read copies it).
pub const DATABASE_EVERY: Duration = Duration::from_secs(5);
/// How often the watched folders are matched to the panes and to what exists.
pub const SYNC_EVERY: Duration = Duration::from_secs(2);
/// The thread's wake-up while nothing happens.
const TICK: Duration = Duration::from_millis(200);

/// Tell the WebView that pane `pane_id`'s list is to be read again.
pub fn report(app: &AppHandle, pane_id: u32) {
    if let Err(e) = app.emit(SESSIONS_EVENT, pane_id) {
        eprintln!("nanosb-desktop: failed to emit {SESSIONS_EVENT}: {e}");
    }
}

/// Which paths under a watched folder hold conversations.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Files {
    /// `<id>.jsonl` in the folder itself, not a sub-agent's `agent-*`.
    Jsonl,
    /// `**/rollout-*.jsonl` (Codex).
    Rollouts,
    /// Codex's `session_index.jsonl` (the titles).
    CodexIndex,
    /// `<project>/chats/*.jsonl` / `.json`, `<project>/.project_root` (Gemini).
    GeminiChats,
    /// `<chat>/store.db` with its `-wal`, and a chat folder (Cursor).
    CursorChats,
    /// This database and its `-wal` (its `-shm` changes on every read).
    Database(&'static str),
}

/// A folder of an agent's conversation store.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Root {
    /// The folder the store must stay in (the guest could link it elsewhere).
    base: PathBuf,
    path: PathBuf,
    files: Files,
}

impl Files {
    fn recursive(self) -> bool {
        matches!(
            self,
            Files::Rollouts | Files::GeminiChats | Files::CursorChats
        )
    }

    /// Whether a change at `rel` (under the folder) can alter the list.
    pub fn counts(self, rel: &Path) -> bool {
        let parts: Vec<_> = rel
            .components()
            .filter_map(|c| match c {
                Component::Normal(p) => Some(p.to_string_lossy()),
                _ => None,
            })
            .collect();
        let parts: Vec<&str> = parts.iter().map(|p| p.as_ref()).collect();
        let db = |name: &str, db: &str| {
            name.strip_prefix(db)
                .is_some_and(|r| matches!(r, "" | "-wal"))
        };
        match (self, parts.as_slice()) {
            (Files::Jsonl, [f]) => f.ends_with(".jsonl") && !f.starts_with("agent-"),
            (Files::Rollouts, [.., f]) => f.starts_with("rollout-") && f.ends_with(".jsonl"),
            (Files::CodexIndex, [f]) => *f == "session_index.jsonl",
            (Files::GeminiChats, [_, "chats", f]) => f.ends_with(".jsonl") || f.ends_with(".json"),
            (Files::GeminiChats, [_, ".project_root"]) => true,
            (Files::CursorChats, [_]) => true,
            (Files::CursorChats, [_, f]) => db(f, "store.db"),
            (Files::Database(name), [f]) => db(f, name),
            _ => false,
        }
    }
}

/// The folders where `agent` (its `/add` name) keeps the conversations
/// [`crate::sessions`] reads for the sandbox at `sandbox_dir`; none for an
/// agent that lists none. `clone_dir`: the folder mounted at the workdir
/// (Crush). They need not exist yet.
pub fn store_roots(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> Vec<Root> {
    let state = sandbox_dir.join("state");
    let cwd = workdir(sandbox_dir);
    let at = |rel: PathBuf, files: Files| Root {
        path: state.join(rel),
        base: state.clone(),
        files,
    };
    match agent {
        "claude" | "oh-my-claude" => vec![at(
            Path::new(".claude/projects").join(claude_project_key(&cwd)),
            Files::Jsonl,
        )],
        "codex" | "oh-my-codex" => vec![
            at(".codex/sessions".into(), Files::Rollouts),
            at(".codex".into(), Files::CodexIndex),
        ],
        "gemini" => vec![at(".gemini/tmp".into(), Files::GeminiChats)],
        "oh-my-openagent" => vec![at(
            Path::new(".omo/agent/sessions").join(omo_session_key(&cwd)),
            Files::Jsonl,
        )],
        "opencode" => vec![at(
            ".local_share_opencode".into(),
            Files::Database("opencode.db"),
        )],
        "goose" => vec![at(
            ".local_share_goose/sessions".into(),
            Files::Database("sessions.db"),
        )],
        "cursor" => vec![at(
            Path::new(".cursor/chats").join(md5_hex(cwd.as_bytes())),
            Files::CursorChats,
        )],
        "crush" => clone_dir
            .map(|c| Root {
                base: c.to_path_buf(),
                path: c.join(".crush"),
                files: Files::Database("crush.db"),
            })
            .into_iter()
            .collect(),
        _ => Vec::new(),
    }
}

/// How often a busy pane of `agent` is reported.
pub fn every(agent: &str) -> Duration {
    if crate::sessions::database_store(agent) {
        DATABASE_EVERY
    } else {
        FILES_EVERY
    }
}

/// A pane's changes: when the waiting ones began and last came, and when it
/// was last reported.
#[derive(Debug)]
struct Busy {
    every: Duration,
    waiting: Option<(Instant, Instant)>,
    reported: Option<Instant>,
}

/// Panes whose changes wait to be reported.
#[derive(Debug, Default)]
pub struct Throttle {
    panes: HashMap<u32, Busy>,
}

impl Throttle {
    /// A change for `pane` at `now`, reported at most every `every`.
    pub fn touch(&mut self, pane: u32, every: Duration, now: Instant) {
        let b = self.panes.entry(pane).or_insert(Busy {
            every,
            waiting: None,
            reported: None,
        });
        b.every = every;
        b.waiting = Some((b.waiting.map_or(now, |(first, _)| first), now));
    }

    /// The panes to report at `now`: quiet for [`DEBOUNCE`], or changing for
    /// their `every`; and not within `every` of their last report. A change
    /// that has to wait is never dropped.
    pub fn due(&mut self, now: Instant) -> Vec<u32> {
        let mut out = Vec::new();
        for (id, b) in &mut self.panes {
            let Some((first, last)) = b.waiting else {
                continue;
            };
            let settled =
                now.duration_since(last) >= DEBOUNCE || now.duration_since(first) >= b.every;
            let rested = b
                .reported
                .is_none_or(|at| now.duration_since(at) >= b.every);
            if settled && rested {
                b.waiting = None;
                b.reported = Some(now);
                out.push(*id);
            }
        }
        out.sort_unstable();
        out
    }

    /// Forget the panes that are gone.
    pub fn retain(&mut self, panes: &HashSet<u32>) {
        self.panes.retain(|id, _| panes.contains(id));
    }
}

/// What tells a folder from another one later at the same path.
type Identity = (Option<SystemTime>, u64);

fn identity(path: &Path) -> Option<Identity> {
    let meta = std::fs::metadata(path).ok().filter(|m| m.is_dir())?;
    #[cfg(unix)]
    let ino = std::os::unix::fs::MetadataExt::ino(&meta);
    #[cfg(not(unix))]
    let ino = 0;
    Some((meta.created().ok(), ino))
}

/// The watched folders: canonical path → its files, what it is, its panes.
#[derive(Debug, Default)]
pub struct Watched {
    roots: HashMap<PathBuf, (Files, Identity, Vec<u32>)>,
}

impl Watched {
    /// The panes whose store a change at `path` is in.
    pub fn panes_for(&self, path: &Path) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .roots
            .iter()
            .filter(|(root, (files, _, _))| {
                path.strip_prefix(root).is_ok_and(|rel| files.counts(rel))
            })
            .flat_map(|(_, (_, _, panes))| panes.iter().copied())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// Match the watched folders to `wanted`: watch the new ones (a store
    /// that appeared, one deleted and made again), unwatch the gone ones.
    /// Answers the panes whose folders changed: their list may differ, with
    /// changes made while nothing watched. A folder outside its base (a
    /// link the guest made) is never watched.
    pub fn sync(&mut self, watcher: &mut dyn Watcher, wanted: &[(u32, Vec<Root>)]) -> Vec<u32> {
        let mut next: HashMap<PathBuf, (Files, Identity, Vec<u32>)> = HashMap::new();
        for (pane, roots) in wanted {
            for root in roots {
                let (Ok(base), Ok(path)) = (root.base.canonicalize(), root.path.canonicalize())
                else {
                    continue;
                };
                let Some(id) = identity(&path).filter(|_| path.starts_with(&base)) else {
                    continue;
                };
                next.entry(path)
                    .or_insert((root.files, id, Vec::new()))
                    .2
                    .push(*pane);
            }
        }
        let mut changed: Vec<u32> = Vec::new();
        for (path, (_, id, panes)) in &self.roots {
            if next.get(path).is_none_or(|n| n.1 != *id) {
                let _ = watcher.unwatch(path);
                changed.extend(panes);
            }
        }
        let mut kept = HashMap::new();
        for (path, root) in next {
            let known = self.roots.get(&path).is_some_and(|r| r.1 == root.1);
            if !known {
                let mode = if root.0.recursive() {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                // Tried again on the next sync.
                if watcher.watch(&path, mode).is_err() {
                    continue;
                }
                changed.extend(&root.2);
            }
            kept.insert(path, root);
        }
        self.roots = kept;
        changed.sort_unstable();
        changed.dedup();
        changed
    }
}

/// Whether an event of `kind` is a change. Opening and closing a file is
/// not (on Linux the app's own reads of a store send those).
pub fn is_change(kind: &EventKind) -> bool {
    !matches!(kind, EventKind::Access(_))
}

/// The workspace's agent panes that list conversations: each with its
/// report interval and store folders.
fn wanted(ws: &Workspace) -> Vec<(u32, Duration, Vec<Root>)> {
    ws.snapshot()
        .panes
        .into_iter()
        .filter(|p| p.mode == crate::store::PaneMode::Interactive)
        .filter_map(|p| {
            let agent = p.agent?;
            // A Folder-mode Crush's store is in the user's own folder: not listed.
            if p.folder && agent == "crush" {
                return None;
            }
            let dir = nanosb_client::sandbox_dir(&p.sandbox);
            let clone = (agent == "crush")
                .then(|| crate::resume::clone_dir(&dir))
                .flatten();
            let roots = store_roots(&agent, &dir, clone.as_deref());
            (!roots.is_empty()).then(|| (p.id, every(&agent), roots))
        })
        .collect()
}

/// Start the watcher thread (a named thread; events go to the WebView).
/// Without a watcher (the backend failed) the panel keeps its Refresh button.
pub fn spawn(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("sessions-watch".into())
        .spawn(move || {
            let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
            let mut watcher = match notify::recommended_watcher(tx) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!(
                        "nanosb-desktop: no live conversations (file watcher unavailable): {e}"
                    );
                    return;
                }
            };
            let mut watched = Watched::default();
            let mut throttle = Throttle::default();
            let mut intervals: HashMap<u32, Duration> = HashMap::new();
            let mut next_sync = Instant::now();
            loop {
                let now = Instant::now();
                if now >= next_sync {
                    let mut roots = Vec::new();
                    intervals.clear();
                    for (id, every, r) in wanted(&app.state::<Workspace>()) {
                        intervals.insert(id, every);
                        roots.push((id, r));
                    }
                    throttle.retain(&intervals.keys().copied().collect());
                    for id in watched.sync(&mut watcher, &roots) {
                        if let Some(every) = intervals.get(&id) {
                            throttle.touch(id, *every, now);
                        }
                    }
                    next_sync = now + SYNC_EVERY;
                }
                match rx.recv_timeout(TICK) {
                    Ok(Ok(event)) => {
                        let at = Instant::now();
                        // The backend dropped events: any pane may have changed.
                        let panes: Vec<u32> = if event.need_rescan() {
                            intervals.keys().copied().collect()
                        } else if is_change(&event.kind) {
                            event
                                .paths
                                .iter()
                                .flat_map(|p| watched.panes_for(p))
                                .collect()
                        } else {
                            Vec::new()
                        };
                        for id in panes {
                            if let Some(every) = intervals.get(&id) {
                                throttle.touch(id, *every, at);
                            }
                        }
                    }
                    Ok(Err(e)) => eprintln!("nanosb-desktop: conversation watcher: {e}"),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                for id in throttle.due(Instant::now()) {
                    report(&app, id);
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
#[path = "sessions_watch_tests.rs"]
mod tests;
