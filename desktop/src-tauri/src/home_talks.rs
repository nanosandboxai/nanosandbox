//! The conversations of a sandbox that has them in its home volume: the host cannot read
//! that disk, so the app reads a copy that the running sandbox gives
//! ([`nanosb_host::conversations`]). Of any other sandbox its own `state/` is read, as it
//! is.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use nanosb_host::conversations::{
    changes, in_home, stores, workdir, Copy, Extent, Guest, Running, Store,
};
use sandbox::AgentType;

/// Where the conversations of a sandbox are read now.
pub struct Place<'a> {
    /// A folder laid out as the sandbox's: its own, or a copy.
    pub dir: &'a Path,
    /// A copy: when a file was made is not known.
    pub copied: bool,
    /// The copy lacks some, which the next read adds.
    pub more: bool,
    guest: Option<(&'a dyn Guest, &'a [Store], &'a mut Copy)>,
}

impl<'a> Place<'a> {
    /// The sandbox's own folder.
    pub fn own(dir: &'a Path) -> Self {
        Self {
            dir,
            copied: false,
            more: false,
            guest: None,
        }
    }

    /// Delete the conversation file `path` (from `state/`) of a copy, in the sandbox too.
    /// `None`: it is no copy, and nothing was done.
    pub fn remove(&mut self, path: &Path) -> Option<Result<(), String>> {
        let (guest, stores, copy) = self.guest.as_mut()?;
        Some(copy.remove(*guest, stores, path))
    }
}

/// The copies of the sandboxes that have been read, by their folder. They go with the
/// app, or with their last pane.
#[derive(Default)]
pub struct Copies(Mutex<HashMap<PathBuf, Slot>>);

/// Held while the copy is brought up to date and read.
type Slot = Arc<Mutex<Option<Copy>>>;

impl Copies {
    fn all(&self) -> MutexGuard<'_, HashMap<PathBuf, Slot>> {
        self.0.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// `read` the conversations of `agent` in the sandbox at `sandbox_dir`. The error says
    /// why a sandbox that has them in its home volume did not give them.
    pub fn read<T>(
        &self,
        agent: &str,
        sandbox_dir: &Path,
        extent: Extent,
        read: impl FnOnce(&mut Place<'_>) -> T,
    ) -> Result<T, String> {
        let agent = agent.parse().ok().filter(|a| in_home(sandbox_dir, *a));
        let Some(agent) = agent else {
            return Ok(read(&mut Place::own(sandbox_dir)));
        };
        let guest = Running::in_dir(sandbox_dir)?;
        self.read_from(&guest, agent, sandbox_dir, extent, read)
    }

    fn read_from<T>(
        &self,
        guest: &dyn Guest,
        agent: AgentType,
        sandbox_dir: &Path,
        extent: Extent,
        read: impl FnOnce(&mut Place<'_>) -> T,
    ) -> Result<T, String> {
        let cwd = workdir(sandbox_dir);
        let stores = stores(agent, &cwd);
        let slot = self.all().entry(sandbox_dir.into()).or_default().clone();
        let mut slot = slot.lock().unwrap_or_else(|p| p.into_inner());
        let copy = match &mut *slot {
            Some(copy) => copy,
            none => none.insert(Copy::new(&cwd).map_err(|e| e.to_string())?),
        };
        let more = copy.update(guest, &stores, extent)?;
        let dir = copy.dir().to_path_buf();
        Ok(read(&mut Place {
            dir: &dir,
            copied: true,
            more,
            guest: Some((guest, &stores, copy)),
        }))
    }

    /// Drop the copies of the sandboxes that have no pane any more.
    pub fn retain(&self, keep: impl Fn(&Path) -> bool) {
        self.all().retain(|dir, _| keep(dir));
    }
}

/// Whether the sandbox at `dir` has the conversations of `agent`, by its `/add` name, in
/// its home volume ([`in_home`]).
pub fn in_home_of(agent: &str, dir: &Path) -> bool {
    agent.parse().is_ok_and(|a| in_home(dir, a))
}

/// How often a running sandbox is asked whether its conversations changed: nothing tells
/// the host of a write to the volume.
pub const ASK_EVERY: Duration = Duration::from_secs(5);

/// The panes whose sandbox has its conversations in the home volume, and what each said
/// the last time.
#[derive(Default)]
pub struct Asked(HashMap<u32, String>);

impl Asked {
    /// Ask the sandboxes of `panes` (a pane, its agent, its sandbox's folder), and answer
    /// the panes whose conversations are not what they were.
    pub fn changed(
        &mut self,
        panes: &[(u32, String, PathBuf)],
        ask: &dyn Fn(&str, &Path) -> Result<String, String>,
    ) -> Vec<u32> {
        self.0.retain(|id, _| panes.iter().any(|(p, ..)| p == id));
        let mut out = Vec::new();
        for (id, agent, dir) in panes {
            // One that does not answer now is asked again; its list says why.
            if let Ok(now) = ask(agent, dir) {
                if self
                    .0
                    .insert(*id, now.clone())
                    .is_some_and(|was| was != now)
                {
                    out.push(*id);
                }
            }
        }
        out
    }
}

/// What the running sandbox at `dir` says of its conversations ([`changes`]).
pub fn ask(agent: &str, dir: &Path) -> Result<String, String> {
    let agent: AgentType = agent.parse()?;
    changes(&Running::in_dir(dir)?, &stores(agent, &workdir(dir)))
}

#[cfg(test)]
#[path = "home_talks_tests.rs"]
mod tests;
