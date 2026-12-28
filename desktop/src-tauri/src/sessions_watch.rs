//! Live Sessions: the sandbox panel's Sessions section and the
//! Conversations sheet follow what the agent saves, without Refresh.
//!
//! An agent keeps its conversations in the sandbox's `state/` folder (Crush
//! in the project clone), which the VM mounts from the host, so its writes
//! reach the host's change notifications, as in [`crate::files_watch`]. (In a home
//! volume they do not: [`spawn_asking`].) One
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
//! every [`SYNC_EVERY`], and a change of it reports the panes. Links are
//! never followed: the guest writes these folders. [`report`]
//! says at once that a pane's agent was opened on another conversation.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant, SystemTime};

use nanosb_host::conversations::Files;
use notify::{EventKind, RecursiveMode, Watcher};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::pty::PtyPanes;
use crate::commands::workspace::Workspace;
use crate::resume::workdir;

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
/// A folder that can't be watched is tried again after this, then twice as
/// long each time, up to [`RETRY_MOST`].
pub const RETRY: Duration = Duration::from_secs(4);
pub const RETRY_MOST: Duration = Duration::from_secs(120);
/// The thread's wake-up while nothing happens.
const TICK: Duration = Duration::from_millis(200);

/// Tell the WebView that pane `pane_id`'s list is to be read again.
pub fn report(app: &AppHandle, pane_id: u32) {
    if let Err(e) = app.emit(SESSIONS_EVENT, pane_id) {
        eprintln!("nanosb-desktop: failed to emit {SESSIONS_EVENT}: {e}");
    }
}

/// A folder of an agent's conversation store.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Root {
    /// The folder the store must stay in (the guest could link it elsewhere).
    base: PathBuf,
    /// The folder, under `base`.
    rel: PathBuf,
    files: Files,
}

impl Root {
    /// The folder's real path, when it is there and no link is on the way
    /// from `base` to it.
    fn real(&self) -> Option<PathBuf> {
        let want = self.base.canonicalize().ok()?.join(&self.rel);
        (want.canonicalize().ok()? == want).then_some(want)
    }
}

/// The folders where `agent` (its `/add` name) keeps the conversations
/// [`crate::sessions`] reads for the sandbox at `sandbox_dir`; none for an
/// agent that lists none. `clone_dir`: the folder mounted at the workdir
/// (Crush). They need not exist yet.
pub fn store_roots(agent: &str, sandbox_dir: &Path, clone_dir: Option<&Path>) -> Vec<Root> {
    if agent == "crush" {
        let in_clone = |c: &Path| Root {
            base: c.to_path_buf(),
            rel: ".crush".into(),
            files: Files::Database("crush.db"),
        };
        return clone_dir.map(in_clone).into_iter().collect();
    }
    let Ok(agent) = agent.parse() else {
        return Vec::new();
    };
    let state = sandbox_dir.join("state");
    nanosb_host::conversations::stores(agent, &workdir(sandbox_dir))
        .into_iter()
        .map(|store| Root {
            base: state.clone(),
            rel: store.state,
            files: store.files,
        })
        .collect()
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
    /// Folders that could not be watched: how long to wait, and until when.
    failed: HashMap<PathBuf, (Duration, Instant)>,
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
    /// changes made while nothing watched. A folder behind a link (the guest
    /// can make one) is never watched; one that can't be watched is tried
    /// again later ([`RETRY`]).
    pub fn sync(
        &mut self,
        watcher: &mut dyn Watcher,
        wanted: &[(u32, Vec<Root>)],
        now: Instant,
    ) -> Vec<u32> {
        let mut next: HashMap<PathBuf, (Files, Identity, Vec<u32>)> = HashMap::new();
        for (pane, roots) in wanted {
            for root in roots {
                let Some((path, id)) = root.real().and_then(|p| identity(&p).map(|i| (p, i)))
                else {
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
        self.failed.retain(|path, _| next.contains_key(path));
        let mut kept = HashMap::new();
        for (path, root) in next {
            let known = self.roots.get(&path).is_some_and(|r| r.1 == root.1);
            if !known {
                let mode = if root.0.depth() > 0 {
                    RecursiveMode::Recursive
                } else {
                    RecursiveMode::NonRecursive
                };
                if self
                    .failed
                    .get(&path)
                    .is_some_and(|(_, until)| now < *until)
                {
                    continue;
                }
                if watcher.watch(&path, mode).is_err() {
                    let wait = self
                        .failed
                        .get(&path)
                        .map_or(RETRY, |(wait, _)| (*wait * 2).min(RETRY_MOST));
                    self.failed.insert(path, (wait, now + wait));
                    continue;
                }
                self.failed.remove(&path);
                // The guest could have put a link there since it was checked.
                if path.canonicalize().ok().as_ref() != Some(&path) {
                    let _ = watcher.unwatch(&path);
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

/// The watcher thread's state, one [`step`](Live::step) per wake-up.
#[derive(Debug, Default)]
pub struct Live {
    watched: Watched,
    throttle: Throttle,
    /// The listing panes, with their report intervals.
    intervals: HashMap<u32, Duration>,
    next_sync: Option<Instant>,
}

impl Live {
    /// Whether the watched folders are to be matched at `now` ([`Live::sync`]).
    fn sync_due(&self, now: Instant) -> bool {
        self.next_sync.is_none_or(|at| now >= at)
    }

    /// Match the watched folders to the panes ([`wanted`]).
    fn sync(
        &mut self,
        watcher: &mut dyn Watcher,
        wanted: Vec<(u32, Duration, Vec<Root>)>,
        now: Instant,
    ) {
        self.intervals = wanted.iter().map(|(id, every, _)| (*id, *every)).collect();
        self.throttle
            .retain(&self.intervals.keys().copied().collect());
        let roots: Vec<(u32, Vec<Root>)> = wanted.into_iter().map(|(id, _, r)| (id, r)).collect();
        for id in self.watched.sync(watcher, &roots, now) {
            self.touch(id, now);
        }
        self.next_sync = Some(now + SYNC_EVERY);
    }

    fn touch(&mut self, id: u32, now: Instant) {
        if let Some(every) = self.intervals.get(&id) {
            self.throttle.touch(id, *every, now);
        }
    }

    /// Take in one event, if any, and `report` the panes that are due.
    fn step(&mut self, event: Option<&notify::Event>, now: Instant, report: &mut dyn FnMut(u32)) {
        let panes: Vec<u32> = match event {
            // The backend dropped events: any pane may have changed.
            Some(e) if e.need_rescan() => self.intervals.keys().copied().collect(),
            Some(e) if is_change(&e.kind) => e
                .paths
                .iter()
                .flat_map(|p| self.watched.panes_for(p))
                .collect(),
            _ => Vec::new(),
        };
        for id in panes {
            self.touch(id, now);
        }
        for id in self.throttle.due(now) {
            report(id);
        }
    }
}

/// Start the watcher thread (a named thread; events go to the WebView).
/// Without a watcher (the backend failed) the panel keeps its Refresh button.
pub fn spawn(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("sessions-watch".into())
        .spawn(move || {
            let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
            let mut watcher = match crate::files_watch::watcher(tx) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!(
                        "nanosb-desktop: no live conversations (file watcher unavailable): {e}"
                    );
                    return;
                }
            };
            let mut live = Live::default();
            loop {
                let now = Instant::now();
                if live.sync_due(now) {
                    live.sync(&mut watcher, wanted(&app.state::<Workspace>()), now);
                    // The listings of panes that are gone.
                    let panes = app.state::<PtyPanes>();
                    panes.lists.retain(|id| live.intervals.contains_key(&id));
                    let used = app.state::<Workspace>().snapshot().panes;
                    let used = used.iter().map(|p| nanosb_client::sandbox_dir(&p.sandbox));
                    let used: HashSet<PathBuf> = used.collect();
                    panes.copies.retain(|dir| used.contains(dir));
                }
                let event = match rx.recv_timeout(TICK) {
                    Ok(Ok(event)) => Some(event),
                    Ok(Err(e)) => {
                        eprintln!("nanosb-desktop: conversation watcher: {e}");
                        None
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                };
                live.step(event.as_ref(), Instant::now(), &mut |id| report(&app, id));
            }
        })?;
    Ok(())
}

/// Start the thread that asks the sandboxes with conversations in their home volume
/// ([`crate::home_talks`]): no change there reaches the watcher.
pub fn spawn_asking(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("sessions-ask".into())
        .spawn(move || {
            let mut asked = crate::home_talks::Asked::default();
            loop {
                std::thread::sleep(crate::home_talks::ASK_EVERY);
                let panes = to_ask(app.state::<Workspace>().snapshot().panes);
                for id in asked.changed(&panes, &crate::home_talks::ask) {
                    report(&app, id);
                }
            }
        })?;
    Ok(())
}

/// The panes whose agent runs and has its conversations in the home volume.
fn to_ask(panes: Vec<crate::store::Pane>) -> Vec<(u32, String, PathBuf)> {
    panes
        .into_iter()
        .filter(|p| p.mode == crate::store::PaneMode::Interactive)
        .filter(|p| p.status == crate::store::PaneStatus::Connected)
        .filter_map(|p| Some((p.id, p.agent?, nanosb_client::sandbox_dir(&p.sandbox))))
        .filter(|(_, agent, dir)| crate::home_talks::in_home_of(agent, dir))
        .collect()
}

#[cfg(test)]
#[path = "sessions_watch_tests.rs"]
mod tests;
