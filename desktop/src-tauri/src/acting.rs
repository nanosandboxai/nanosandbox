//! Doing something to a sandbox with its row saying so ([`crate::activity`]):
//! the action is recorded and published **before** it is sent, and forgotten
//! or left to the runtime's list when it returns.

use crate::activity::Activity;
use crate::dto::SandboxesPatch;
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

#[cfg(test)]
#[path = "acting_tests.rs"]
mod tests;
