//! Live Changed files: the sandbox panel's list follows what the agent
//! writes, without Refresh.
//!
//! The agent works in the pane's project clone, which the VM mounts from
//! the host, so its writes reach the host's file system and its change
//! notifications (FSEvents on macOS, inotify on Linux, through `notify`).
//! One thread watches every pane's clone, and a Folder pane's folder
//! (`folder_changes`), recursively; a change that can
//! alter `git status` ([`counts`]: anything but git's own internals, except
//! the index, `HEAD` and refs) marks the pane, and once its changes settle
//! ([`DEBOUNCE`], or at the latest [`MAX_WAIT`] into a burst) the WebView
//! gets [`FILES_EVENT`] with the pane id; the panel then reads the list
//! again (`pane_changed_files`). A clone that nothing looks at for a while
//! (`sandbox::looks`) is reported when that is over. The watched set follows the workspace's
//! panes ([`SYNC_EVERY`]). Without a watcher (the backend failed) the
//! panel keeps its Refresh button; nothing else depends on it.

use std::collections::{HashMap, HashSet};
use std::path::{Component, Path, PathBuf};
use std::sync::mpsc;
use std::time::{Duration, Instant};

use notify::{RecursiveMode, Watcher};
use tauri::{AppHandle, Emitter, Manager};

use crate::commands::workspace::Workspace;

/// Event to the WebView: a pane's changed files may differ (payload: the pane id).
pub const FILES_EVENT: &str = "app://pane-files";
/// Quiet time after a pane's last change before it is reported.
pub const DEBOUNCE: Duration = Duration::from_millis(400);
/// A burst of changes is still reported this often.
pub const MAX_WAIT: Duration = Duration::from_secs(2);
/// How often the watched clones are matched to the workspace's panes.
pub const SYNC_EVERY: Duration = Duration::from_secs(3);
/// The thread's wake-up while nothing happens.
const TICK: Duration = Duration::from_millis(200);

/// Whether a change at `path` (inside the clone at `root`) can alter its
/// `git status`: any path but git's own internals, of which only the index,
/// `HEAD` and refs count (staging, commits, branch moves).
pub fn counts(root: &Path, path: &Path) -> bool {
    let Ok(rel) = path.strip_prefix(root) else {
        return false;
    };
    let mut parts = rel.components().filter_map(|c| match c {
        Component::Normal(p) => Some(p.to_string_lossy()),
        _ => None,
    });
    // A multi-repo clone holds a `.git` per sub-repo: look at the first `.git`.
    while let Some(p) = parts.next() {
        if p == ".git" {
            return match parts.next().as_deref() {
                Some("index") | Some("HEAD") | Some("refs") | Some("packed-refs") => true,
                // The `.git` entry itself (created or removed).
                None => true,
                _ => false,
            };
        }
    }
    true
}

/// Panes whose changes wait to be reported: first and last change seen.
#[derive(Debug, Default)]
pub struct Pending {
    panes: HashMap<u32, (Instant, Instant)>,
    /// Those whose clone nothing looks at for now.
    waiting: HashSet<u32>,
}

impl Pending {
    /// A change for `pane` at `now`.
    pub fn touch(&mut self, pane: u32, now: Instant) {
        self.panes
            .entry(pane)
            .and_modify(|e| e.1 = now)
            .or_insert((now, now));
    }

    /// Nothing looks at the clones of the panes `waiting` now: they are not
    /// reported until that is over, and then in any case.
    pub fn hold(&mut self, waiting: HashSet<u32>, now: Instant) {
        for over in std::mem::take(&mut self.waiting).difference(&waiting) {
            self.touch(*over, now);
        }
        self.waiting = waiting;
    }

    /// The panes to report at `now` (quiet for [`DEBOUNCE`], or waiting
    /// [`MAX_WAIT`]); they are taken out.
    pub fn due(&mut self, now: Instant) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .panes
            .iter()
            .filter(|(id, _)| !self.waiting.contains(id))
            .filter(|(_, (first, last))| {
                now.duration_since(*last) >= DEBOUNCE || now.duration_since(*first) >= MAX_WAIT
            })
            .map(|(id, _)| *id)
            .collect();
        out.sort_unstable();
        for id in &out {
            self.panes.remove(id);
        }
        out
    }
}

/// The watched clones: canonical root → the panes on it.
#[derive(Debug, Default)]
pub struct Roots {
    roots: HashMap<PathBuf, Vec<u32>>,
}

impl Roots {
    /// The panes whose clone holds `path` and for which it [`counts`].
    pub fn panes_for(&self, path: &Path) -> Vec<u32> {
        let mut out: Vec<u32> = self
            .roots
            .iter()
            .filter(|(root, _)| counts(root, path))
            .flat_map(|(_, ids)| ids.iter().copied())
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }

    /// The panes whose clone nothing looks at for now.
    pub fn waiting(&self) -> HashSet<u32> {
        let waits = |root: &Path| sandbox::looks::waiting(root).is_some();
        let roots = self.roots.iter().filter(|(root, _)| waits(root));
        roots.flat_map(|(_, ids)| ids.iter().copied()).collect()
    }

    /// Match the watched clones to `wanted` (pane id, clone root): watch the
    /// new ones, unwatch the gone ones. A root that can't be watched (gone,
    /// unreadable) is left out and tried again on the next sync.
    pub fn sync(&mut self, watcher: &mut dyn Watcher, wanted: &[(u32, PathBuf)]) {
        let mut next: HashMap<PathBuf, Vec<u32>> = HashMap::new();
        for (id, root) in wanted {
            // FSEvents reports resolved paths (`/private/var`, not `/var`).
            let Ok(root) = root.canonicalize() else {
                continue;
            };
            next.entry(root).or_default().push(*id);
        }
        for root in self.roots.keys() {
            if !next.contains_key(root) {
                let _ = watcher.unwatch(root);
            }
        }
        let mut kept = HashMap::new();
        for (root, ids) in next {
            if self.roots.contains_key(&root)
                || watcher.watch(&root, RecursiveMode::Recursive).is_ok()
            {
                kept.insert(root, ids);
            }
        }
        self.roots = kept;
    }
}

/// The watcher of folders a sandbox writes to: links under a watched folder
/// are never followed (on Linux notify would walk and watch what a guest's
/// link points at, the host's `/` included). The watched folder itself may
/// be reached through a link: it is canonicalised first.
pub fn watcher(
    tx: mpsc::Sender<notify::Result<notify::Event>>,
) -> notify::Result<notify::RecommendedWatcher> {
    notify::RecommendedWatcher::new(tx, notify::Config::default().with_follow_symlinks(false))
}

/// Start the watcher thread (a named thread; events go to the WebView).
pub fn spawn(app: AppHandle) -> std::io::Result<()> {
    std::thread::Builder::new()
        .name("files-watch".into())
        .spawn(move || {
            let (tx, rx) = mpsc::channel::<notify::Result<notify::Event>>();
            let mut watcher = match watcher(tx) {
                Ok(w) => w,
                Err(e) => {
                    eprintln!(
                        "nanosb-desktop: no live changed files (file watcher unavailable): {e}"
                    );
                    return;
                }
            };
            let mut roots = Roots::default();
            let mut pending = Pending::default();
            let mut next_sync = Instant::now();
            loop {
                let now = Instant::now();
                if now >= next_sync {
                    let ws = app.state::<Workspace>();
                    let mut wanted: Vec<(u32, PathBuf)> = ws
                        .commit_inputs()
                        .into_iter()
                        .filter_map(|(id, input)| input.worktree.map(|w| (id, w)))
                        .collect();
                    // Folder panes: the folder itself (`folder_changes`).
                    wanted.extend(
                        ws.snapshot()
                            .panes
                            .into_iter()
                            .filter(|p| p.folder)
                            .flat_map(|p| {
                                let all = p.project.into_iter().chain(p.folders);
                                all.map(move |f| (p.id, PathBuf::from(f)))
                            }),
                    );
                    roots.sync(&mut watcher, &wanted);
                    next_sync = now + SYNC_EVERY;
                }
                match rx.recv_timeout(TICK) {
                    Ok(Ok(event)) => {
                        let at = Instant::now();
                        for path in &event.paths {
                            for id in roots.panes_for(path) {
                                pending.touch(id, at);
                            }
                        }
                    }
                    Ok(Err(e)) => eprintln!("nanosb-desktop: file watcher: {e}"),
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                    Err(mpsc::RecvTimeoutError::Disconnected) => return,
                }
                pending.hold(roots.waiting(), Instant::now());
                for id in pending.due(Instant::now()) {
                    let _ = app.emit(FILES_EVENT, id);
                }
            }
        })?;
    Ok(())
}

#[cfg(test)]
#[path = "files_watch_tests.rs"]
mod tests;
