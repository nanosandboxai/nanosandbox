//! Doing something to a sandbox with its row saying so ([`crate::activity`]):
//! the action is recorded and published **before** it is sent, and forgotten
//! or left to the runtime's list when it returns.

use std::cell::Cell;

use crate::activity::Activity;
use crate::agents::{SandboxKiller, Teardown};
use crate::commands::workspace::Workspace;
use crate::dto::{SandboxRowState, SandboxesPatch};
use crate::error::ApiError;
use crate::watchers::Watchers;

/// What acting needs from the app (the Tauri app, or a test).
pub trait Host: Clone {
    fn watchers(&self) -> impl std::ops::Deref<Target = Watchers>;
    /// Send a change of the rows to the frontend.
    fn emit(&self, patch: &SandboxesPatch);
    /// Whether the supervisor of `name` still runs: its state is not final
    /// and it answers.
    fn alive(&self, name: &str) -> bool;
    /// The run of `name` its `state.json` names (`started_at`, ms).
    fn run(&self, name: &str) -> Option<u64>;
    /// Record in the sandbox `name` that the app asked its run to stop
    /// ([`crate::stopped::mark_requested`]).
    fn mark_stop(&self, name: &str);
}

fn publish(host: &impl Host) {
    host.watchers().publish(&|p| host.emit(p));
}

/// An action recorded over a sandbox's row until [`Acting::end`]; dropped
/// without it, the action counts as failed.
pub struct Acting<H: Host> {
    host: H,
    name: String,
    id: u64,
    ended: bool,
}

impl<H: Host> Acting<H> {
    fn new(host: &H, name: &str, id: u64) -> Self {
        publish(host);
        Self {
            host: host.clone(),
            name: name.to_string(),
            id,
            ended: false,
        }
    }

    /// Record the create half of a Recreate on `name`, whose stop was just
    /// sent: its row shows Stopping, then Restarting until the end.
    pub fn recreating(host: &H, name: &str) -> Self {
        let id = host
            .watchers()
            .follow(name, Activity::Restart, host.run(name));
        Self::new(host, name, id)
    }

    /// The request returned; `took`: the sandbox took it. Lists at once.
    pub fn end(mut self, took: bool) {
        self.finish(took);
    }

    /// The sandbox is gone: so is its row.
    fn removed(mut self) {
        self.ended = true;
        self.host.watchers().removed(&self.name);
        publish(&self.host);
    }

    fn finish(&mut self, took: bool) {
        if std::mem::replace(&mut self.ended, true) {
            return;
        }
        self.host.watchers().end(&self.name, self.id, took);
        publish(&self.host);
    }
}

impl<H: Host> Drop for Acting<H> {
    fn drop(&mut self) {
        self.finish(false);
    }
}

/// Run `request` with `what` recorded on `name`: its row shows it from now
/// until the runtime's list says it happened (a Remove's row goes when it
/// returns); a refused or failed request puts the real state back.
/// `Conflict` without running it when the state does not allow it.
pub fn with_activity<H: Host, T>(
    host: &H,
    name: &str,
    what: Activity,
    request: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let alive = host.alive(name);
    let id = host.watchers().begin(name, what, alive, host.run(name))?;
    act(host, name, what, alive, id, request)
}

fn act<H: Host, T>(
    host: &H,
    name: &str,
    what: Activity,
    alive: bool,
    id: u64,
    request: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    let acting = Acting::new(host, name, id);
    let result = request();
    if what == Activity::Remove && result.is_ok() {
        acting.removed();
        return result;
    }
    if what == Activity::Snapshot {
        // Over, however it ended.
        acting.end(false);
        return result;
    }
    let stops = matches!(what, Activity::Stop | Activity::Remove);
    // A stop that failed on a sandbox that did stop: the list says so next.
    acting.end(result.is_ok() || (stops && alive && !host.alive(name)));
    result
}

/// [`with_activity`] for a stop, also of a sandbox that has stopped (its
/// pane is closed, its work saved): that shows nothing, unless it `saves`
/// work, when nothing may start it meanwhile.
pub fn with_stop<H: Host, T>(
    host: &H,
    name: &str,
    what: Activity,
    saves: bool,
    request: impl FnOnce() -> Result<T, ApiError>,
) -> Result<T, ApiError> {
    if what != Activity::Stop || host.alive(name) {
        return with_activity(host, name, what, request);
    }
    host.watchers().allow(name, what, false)?;
    if !saves {
        return request();
    }
    let id = host.watchers().follow(name, what, host.run(name));
    act(host, name, what, false, id, request)
}

/// A stop the app sends to a sandbox: tells its row, and records it in the
/// sandbox, as soon as the sandbox took it. Saving its work can take much
/// longer: meanwhile the app may be closed, or the sandbox started again by
/// the CLI, whose new run nobody asked to stop.
pub struct StopTaken<'a, H: Host> {
    host: &'a H,
    name: &'a str,
    /// It ran: ending it is the app's doing, not a crash it had before.
    ran: bool,
    recorded: Cell<bool>,
}

impl<'a, H: Host> StopTaken<'a, H> {
    pub fn new(host: &'a H, name: &'a str) -> Self {
        Self {
            host,
            name,
            ran: host.alive(name),
            recorded: Cell::new(false),
        }
    }

    /// The sandbox took the stop.
    pub fn taken(&self) {
        self.host.watchers().stop_sent(self.name);
        self.record();
    }

    /// Record the stop, unless it already is, or the sandbox had ended before
    /// it (a crash stays a crash).
    pub fn record(&self) {
        if self.ran && !self.recorded.replace(true) {
            self.host.mark_stop(self.name);
        }
    }

    /// `killer`, whose kill is [`StopTaken::taken`] once acknowledged.
    pub fn killer<'k>(&'k self, killer: &'k dyn SandboxKiller) -> impl SandboxKiller + 'k {
        TellingKiller {
            killer,
            taken: self,
        }
    }
}

struct TellingKiller<'a, H: Host> {
    killer: &'a dyn SandboxKiller,
    taken: &'a StopTaken<'a, H>,
}

impl<H: Host> SandboxKiller for TellingKiller<'_, H> {
    fn kill(&self, sandbox: &str) -> Result<(), ApiError> {
        self.killer.kill(sandbox)?;
        self.taken.taken();
        Ok(())
    }
    fn wait_down(&self, sandbox: &str, within: std::time::Duration) -> bool {
        self.killer.wait_down(sandbox, within)
    }
    fn sandbox_dir(&self, sandbox: &str) -> std::path::PathBuf {
        self.killer.sandbox_dir(sandbox)
    }
}

/// Kills panes with their sandboxes' rows saying so (`/destroy`).
pub struct ShownKiller<'a, H: Host> {
    pub host: &'a H,
    pub killer: &'a dyn SandboxKiller,
}

impl<H: Host> ShownKiller<'_, H> {
    /// [`Workspace::kill_pane`], also of a sandbox that has stopped; its row
    /// says Stopping until the pane's clone is saved.
    pub fn kill_pane(&self, ws: &Workspace, id: u32) -> Result<(String, Teardown), ApiError> {
        let name = ws.sandbox_of(id)?;
        let taken = StopTaken::new(self.host, &name);
        with_stop(self.host, &name, Activity::Stop, ws.has_clone(id), || {
            ws.kill_pane(id, &taken.killer(self.killer))
        })
    }
}

/// The remove's runtime calls, telling the row once the stop was taken:
/// from then on its state follows the sandbox, however the remove ends.
pub struct TellingOps<'a, H: Host, O: crate::remove::RemoveOps> {
    pub ops: &'a O,
    pub taken: &'a StopTaken<'a, H>,
}

impl<H: Host, O: crate::remove::RemoveOps> crate::remove::RemoveOps for TellingOps<'_, H, O> {
    fn state(&self, name: &str) -> Result<SandboxRowState, ApiError> {
        self.ops.state(name)
    }
    fn stop(&self, name: &str) -> Result<(), ApiError> {
        self.ops.stop(name)?;
        self.taken.taken();
        Ok(())
    }
    fn wait_stopped(&self, name: &str, timeout: std::time::Duration) -> Result<(), ApiError> {
        self.ops.wait_stopped(name, timeout)?;
        // Removing from now on.
        self.taken.host.watchers().nudge();
        Ok(())
    }
    fn remove(&self, name: &str) -> Result<(), ApiError> {
        self.ops.remove(name)
    }
}

#[cfg(test)]
#[path = "acting_tests.rs"]
pub(crate) mod tests;
