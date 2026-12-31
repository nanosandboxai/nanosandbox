//! The terminal of a sandbox in one of the add-on's places: the add-on's
//! program, started once more for it ([`crate::addon_run`]).

use std::collections::HashMap;
use std::sync::mpsc::{RecvTimeoutError, SyncSender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::addon;
use crate::addon_run::{long, start, thread, AddOnAct, AddOnView, Cfg, Fault, Runner};

const MAX_OPEN: usize = 8;
/// What the page may have and not yet have drawn; then the program waits.
const MAX_IN_FLIGHT: usize = 4 * 1024 * 1024;
/// How long the program has to end once its input is closed.
const LEAVES: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 5 });
const STEP: Duration = Duration::from_millis(250);

/// A line of the program, handed on as it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum AddOnTerminalEvent {
    /// Connected: it takes what is typed.
    Live,
    /// Not connected; it tries again by itself.
    Again,
    Data {
        b64: String,
        /// It was on a screen before: the terminal's own answers to it are not sent.
        #[serde(default)]
        replayed: bool,
    },
    /// Output was lost: empty the screen, then write `modes`.
    Reset { modes: String },
    /// The last one.
    End {
        code: Option<i32>,
        error: Option<String>,
    },
}

#[derive(Debug, Clone, Copy, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
pub struct AddOnTerminalSize {
    pub cols: u16,
    pub rows: u16,
}

/// What of a sandbox a terminal shows.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize, TS)]
#[ts(export, export_to = "../src/ipc/bindings/")]
#[serde(tag = "is", rename_all = "snake_case")]
pub enum AddOnTerminalOf {
    /// Its agent, as it runs.
    Agent,
    /// Its agent, started anew with a saved conversation; without one, with a new one.
    Session {
        id: Option<String>,
    },
    Shell,
}

impl AddOnTerminalOf {
    /// What a sandbox `can` for it.
    fn act(&self) -> AddOnAct {
        match self {
            Self::Shell => AddOnAct::Shell,
            _ => AddOnAct::Terminal,
        }
    }

    /// The program's last words.
    fn args(&self) -> Result<Vec<&str>, String> {
        Ok(match self {
            Self::Agent => vec![],
            Self::Shell => vec!["shell"],
            Self::Session { id: None } => vec!["new"],
            Self::Session { id: Some(id) } if is_session(id) => vec!["session", id],
            _ => return Err("This conversation can't be opened.".into()),
        })
    }
}

/// An agent's own id for a conversation, which is no option of a program.
pub fn is_session(id: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.');
    id.len() <= 128 && id.starts_with(|c: char| c.is_ascii_alphanumeric()) && id.chars().all(plain)
}

#[derive(Default)]
struct Flow {
    sent: usize,
    drawn: usize,
    closed: Option<Instant>,
}

type Shared = Arc<(Mutex<Flow>, Condvar)>;

fn lock(flow: &Shared) -> MutexGuard<'_, Flow> {
    flow.0.lock().unwrap_or_else(PoisonError::into_inner)
}

struct Open {
    place: String,
    to: SyncSender<String>,
    flow: Shared,
}

impl Open {
    /// (Dropped, it closes the program's input.)
    fn leave(self) {
        lock(&self.flow).closed = Some(Instant::now());
        self.flow.1.notify_all();
    }
}

#[derive(Default)]
struct All {
    /// By the number the page has for each.
    open: HashMap<u32, Open>,
    last: u32,
    /// Programs that run or start, also those that were closed and still end.
    running: usize,
    /// Counts the pages: a new one closes all of the last one's.
    page: u32,
}

/// The open terminals.
#[derive(Default, Clone)]
pub struct Terminals(Arc<Mutex<All>>);

/// One of [`MAX_OPEN`], until it is dropped.
struct Slot(Terminals);

impl Drop for Slot {
    fn drop(&mut self) {
        self.0.lock().running -= 1;
    }
}

impl Terminals {
    fn lock(&self) -> MutexGuard<'_, All> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page that asks now, for [`Self::open`].
    pub fn page(&self) -> u32 {
        self.lock().page
    }

    fn slot(&self) -> Option<Slot> {
        let mut all = self.lock();
        if all.running >= MAX_OPEN {
            return None;
        }
        all.running += 1;
        Some(Slot(self.clone()))
    }

    /// Open `what` of `sandbox` in `place` for `page`. `show` gets every event; the
    /// last one is an `End`.
    pub fn open(
        &self,
        runner: &Runner,
        cfg: &Cfg,
        page: u32,
        (place, sandbox, what): (&str, &str, &AddOnTerminalOf),
        size: AddOnTerminalSize,
        show: impl Fn(AddOnTerminalEvent) + Send + 'static,
    ) -> Result<u32, Fault> {
        let refused = |why: String| Fault::Refused(why);
        let more = what.args().map_err(refused)?;
        if !runner.offers(place, sandbox, what.act()) {
            return Err(refused("This isn't possible any more.".into()));
        }
        let slot = self
            .slot()
            .ok_or_else(|| refused("Too many terminals are open. Close one first.".into()))?;
        // Checked again before every start.
        let found = addon::newest(&cfg.dirs, &cfg.trust, &cfg.system, &cfg.seen(), |_, why| {
            eprintln!("nanosb-desktop: the add-on's terminal was not started: {why}")
        });
        let addon = found.ok_or_else(|| refused("The add-on can't be started.".into()))?;
        let mut args = vec!["--format", "1", "terminal", place, sandbox];
        args.extend(more);
        let mut running = start(&addon.program, &cfg.home, &args).map_err(refused)?;
        let to = running.input().map_err(refused)?;
        let lines = running.output().map_err(refused)?;
        to.try_send(sized(size)).ok();

        let flow = Shared::default();
        let id = {
            let mut all = self.lock();
            if all.page != page {
                return Err(refused("The window was loaded again.".into()));
            }
            // (Asked under the lock: a place that leaves after this closes it, see `keep`.)
            if !runner.offers(place, sandbox, what.act()) {
                return Err(refused("This isn't possible any more.".into()));
            }
            all.last += 1;
            let id = all.last;
            let flow = flow.clone();
            let place = place.to_string();
            all.open.insert(id, Open { place, to, flow });
            id
        };
        let all = self.clone();
        thread("addon-terminal", move || {
            let _slot = slot;
            // Dropped at the end of this, the program is ended.
            let _running = running;
            let mut end = AddOnTerminalEvent::End {
                code: None,
                error: Some("The add-on ended.".into()),
            };
            // (Checked at every line too: a program may never stop talking.)
            while lock(&flow).closed.is_none_or(|at| at.elapsed() <= LEAVES) {
                let line = match lines.recv_timeout(STEP) {
                    Ok(line) => line,
                    Err(RecvTimeoutError::Disconnected) => break,
                    Err(RecvTimeoutError::Timeout) => continue,
                };
                match serde_json::from_str(&line) {
                    Ok(AddOnTerminalEvent::End { code, error }) => {
                        let error = error.as_deref().map(long);
                        end = AddOnTerminalEvent::End { code, error };
                        break;
                    }
                    Ok(event) => {
                        if wait_for_room(&flow, &event) {
                            show(event);
                        }
                    }
                    // (A line this app does not read is skipped.)
                    Err(_) => {}
                }
            }
            all.lock().open.remove(&id);
            show(end);
        })
        .map_err(|why| {
            self.lock().open.remove(&id);
            refused(why)
        })?;
        Ok(id)
    }

    fn tell(&self, id: u32, line: String) -> bool {
        let all = self.lock();
        let open = all.open.get(&id);
        open.is_some_and(|open| open.to.try_send(line).is_ok())
    }

    /// `false` when it is not taken.
    pub fn input(&self, id: u32, b64: &str) -> bool {
        let line = serde_json::json!({ "is": "data", "b64": b64 });
        self.tell(id, line.to_string())
    }

    pub fn resize(&self, id: u32, size: AddOnTerminalSize) -> bool {
        self.tell(id, sized(size))
    }

    /// The page has drawn `bytes` of `b64` in all.
    pub fn drawn(&self, id: u32, bytes: usize) {
        if let Some(open) = self.lock().open.get(&id) {
            let mut flow = lock(&open.flow);
            flow.drawn = flow.drawn.max(bytes);
            open.flow.1.notify_all();
        }
    }

    /// Leave it: its input closes, and what runs in the sandbox goes on.
    pub fn close(&self, id: u32) {
        if let Some(open) = self.lock().open.remove(&id) {
            open.leave();
        }
    }

    /// Close those of the places that are not in the view any more, such as after
    /// signing out: the page may be busy, and nothing of them stays open.
    pub fn keep(&self, view: Option<&AddOnView>) {
        let there = |place: &str| view.is_some_and(|v| v.places.iter().any(|p| p.id == place));
        let mut all = self.lock();
        for (_, open) in all.open.extract_if(|_, open| !there(&open.place)) {
            open.leave();
        }
    }

    pub fn close_all(&self) {
        let mut all = self.lock();
        all.page += 1;
        for (_, open) in all.open.drain() {
            open.leave();
        }
    }
}

fn sized(AddOnTerminalSize { cols, rows }: AddOnTerminalSize) -> String {
    serde_json::json!({ "is": "size", "cols": cols, "rows": rows }).to_string()
}

/// `false` once the page has left.
fn wait_for_room(flow: &Shared, event: &AddOnTerminalEvent) -> bool {
    let mut now = lock(flow);
    while now.closed.is_none() && now.sent.saturating_sub(now.drawn) > MAX_IN_FLIGHT {
        now = flow.1.wait(now).unwrap_or_else(PoisonError::into_inner);
    }
    if let AddOnTerminalEvent::Data { b64, .. } = event {
        now.sent += b64.len();
    }
    now.closed.is_none()
}
