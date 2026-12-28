//! Persistent PTY sessions (epic #288, TTY-8 #296).
//!
//! A session outlives the connection that opened it: when the connection goes
//! away the process keeps running (per its [`DetachPolicy`]) and its output
//! keeps landing in a replay ring. A later connection re-attaches by id and
//! receives everything after the offset it already has.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use nanosb_protocol::exec_v2::{DetachPolicy, SessionInfo};

use crate::process::{Proc, Sink};
use crate::proto::ExecRequest;
use crate::wire::Writer;

/// How long an exited, detached session is kept so a client can still collect
/// its tail and exit code.
pub const EXITED_RETENTION: Duration = Duration::from_secs(5 * 60);

/// The most sessions there are at once.
pub const MAX_SESSIONS: usize = 16;

struct Entry {
    proc: Arc<Proc>,
    policy: DetachPolicy,
}

/// All persistent sessions of this agent.
pub struct SessionRegistry {
    sessions: Mutex<HashMap<String, Entry>>,
    /// The plain commands that have an id. No sessions: they end with their connection.
    plain: Mutex<HashMap<String, Weak<Proc>>>,
    next: AtomicU64,
    /// Sessions that are being started and are not in `sessions` yet. Changed
    /// only while `sessions` is locked, or by a start that failed.
    starting: AtomicUsize,
}

/// The place of a session that is being started, given back when dropped.
struct Place<'a>(&'a AtomicUsize);

impl Drop for Place<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

impl Default for SessionRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl SessionRegistry {
    pub fn new() -> Self {
        Self {
            sessions: Mutex::new(HashMap::new()),
            plain: Mutex::new(HashMap::new()),
            next: AtomicU64::new(1),
            starting: AtomicUsize::new(0),
        }
    }

    /// Remember the plain command `id` for [`Self::kill_plain`].
    pub fn add_plain(&self, id: String, p: &Arc<Proc>) {
        let mut plain = self.plain.lock().unwrap_or_else(|e| e.into_inner());
        plain.retain(|_, p| p.upgrade().is_some_and(|p| !p.is_finished()));
        plain.insert(id, Arc::downgrade(p));
    }

    /// Kill the plain command `id`, whatever its own connection waits for.
    pub fn kill_plain(&self, id: &str) {
        let plain = self.plain.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(p) = plain.get(id).and_then(Weak::upgrade) {
            p.kill();
        }
    }

    /// A place for one more session. At [`MAX_SESSIONS`], the session that exited
    /// first is forgotten for it, and with none there is an error.
    fn place(&self) -> Result<Place<'_>, String> {
        let mut sessions = self.lock();
        if sessions.len() + self.starting.load(Ordering::Relaxed) >= MAX_SESSIONS {
            let exited = sessions
                .iter()
                // (Only a finished one's sink is free for sure.)
                .filter(|(_, e)| e.proc.is_finished())
                .filter_map(|(id, e)| {
                    let sink = e.proc.sink.lock().unwrap_or_else(|p| p.into_inner());
                    sink.exited_at().map(|at| (at, id.clone()))
                })
                .min();
            let (_, id) = exited.ok_or_else(|| {
                format!("too many sessions: {MAX_SESSIONS} are open, close one first")
            })?;
            sessions.remove(&id);
        }
        self.starting.fetch_add(1, Ordering::Relaxed);
        Ok(Place(&self.starting))
    }

    /// Spawn `req` as a session attached to `writer`, one of at most
    /// [`MAX_SESSIONS`]. `announce` runs right
    /// before the child is spawned (sends `started`).
    pub fn open(
        &self,
        req: ExecRequest,
        policy: DetachPolicy,
        writer: Writer,
        announce: impl FnOnce() -> Result<(), String>,
    ) -> Result<(String, Arc<Proc>), String> {
        let place = self.place()?;
        let id = format!("s{}", self.next.fetch_add(1, Ordering::Relaxed));
        let sink = Arc::new(Mutex::new(Sink::session(writer)));
        let proc = Proc::spawn(req, sink, announce)?;
        let mut sessions = self.lock();
        sessions.insert(
            id.clone(),
            Entry {
                proc: proc.clone(),
                policy,
            },
        );
        drop(place);
        drop(sessions);
        Ok((id, proc))
    }

    /// Attach `writer` to session `id`: sends `SESSION_INFO` (via `info`),
    /// then the replay after `since`, then streams live output. From then on
    /// only the attachment whose number it returns drives the session.
    pub fn attach(
        &self,
        id: &str,
        since: u64,
        writer: Writer,
        info: impl FnOnce(&SessionInfo) -> Result<(), String>,
    ) -> Result<(Arc<Proc>, u64), String> {
        let proc = self
            .lock()
            .get(id)
            .map(|e| e.proc.clone())
            .ok_or_else(|| format!("no such session: {id}"))?;
        let mut sink = proc.sink.lock().unwrap_or_else(|p| p.into_inner());
        let attachment = proc.hand_over(|| {
            info(&info_of(id, &proc, &sink))?;
            sink.attach(writer, since)
        })?;
        drop(sink);
        Ok((proc, attachment))
    }

    /// Detach `writer` from session `id` (the process keeps running).
    pub fn detach(&self, id: &str, writer: &Writer) {
        if let Some(e) = self.lock().get(id) {
            e.proc
                .sink
                .lock()
                .unwrap_or_else(|p| p.into_inner())
                .detach(writer);
        }
    }

    /// Kill and forget session `id`.
    pub fn close(&self, id: &str) -> Result<SessionInfo, String> {
        let e = self
            .lock()
            .remove(id)
            .ok_or_else(|| format!("no such session: {id}"))?;
        e.proc.kill();
        let sink = e.proc.sink.lock().unwrap_or_else(|p| p.into_inner());
        Ok(info_of(id, &e.proc, &sink))
    }

    pub fn info(&self, id: &str) -> Option<SessionInfo> {
        self.lock().get(id).map(|e| {
            let sink = e.proc.sink.lock().unwrap_or_else(|p| p.into_inner());
            info_of(id, &e.proc, &sink)
        })
    }

    pub fn list(&self) -> Vec<SessionInfo> {
        let mut out: Vec<SessionInfo> = self
            .lock()
            .iter()
            .map(|(id, e)| {
                let sink = e.proc.sink.lock().unwrap_or_else(|p| p.into_inner());
                info_of(id, &e.proc, &sink)
            })
            .collect();
        out.sort_by(|a, b| a.id.cmp(&b.id));
        out
    }

    /// Apply detach policies at time `now`: kill sessions detached for longer
    /// than their policy allows and forget exited ones nobody collected.
    pub fn reap(&self, now: Instant) {
        let mut sessions = self.lock();
        sessions.retain(|_, e| {
            let sink = e.proc.sink.lock().unwrap_or_else(|p| p.into_inner());
            let Some(since) = sink.detached_at().filter(|_| !sink.attached()) else {
                return true;
            };
            let idle = now.saturating_duration_since(since);
            if sink.exited().is_some() {
                return idle < EXITED_RETENTION;
            }
            let limit = match e.policy {
                DetachPolicy::KillAfter { grace_secs } => Some(grace_secs),
                DetachPolicy::KeepRunning { idle_limit_secs: 0 } => None,
                DetachPolicy::KeepRunning { idle_limit_secs } => Some(idle_limit_secs),
            };
            if limit.is_some_and(|l| idle >= Duration::from_secs(l)) {
                drop(sink);
                e.proc.kill();
            }
            true
        });
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, HashMap<String, Entry>> {
        self.sessions.lock().unwrap_or_else(|p| p.into_inner())
    }
}

fn info_of(id: &str, proc: &Proc, sink: &Sink) -> SessionInfo {
    SessionInfo {
        id: id.to_string(),
        pid: proc.pid(),
        offset: sink.offset(),
        ring_start: sink.ring_start(),
        exited: sink.exited(),
        attached: sink.attached(),
    }
}
