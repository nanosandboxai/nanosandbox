//! Whose identity a request runs with.
//!
//! The agent of a disk root stays root (`boot`), so what it does for the host
//! is dropped to the workload user per request: a command gets the uid, gid
//! and home (`Proc::spawn`), a file operation the file-system ids of its
//! thread ([`FsIds`]). The rule is `workload_user::runs_as_workload`.

use std::sync::OnceLock;

use exec_agent::workload_user::{recorded_user, runs_as_workload, WORKLOAD_USER_FILE};

#[cfg(target_os = "linux")]
pub use exec_agent::fs_ids::{FsIds, Ids};
/// The workload user's `(uid, gid)`.
#[cfg(not(target_os = "linux"))]
pub type Ids = (u32, u32);

/// What `boot` set up: the workload user, and whether requests run as that
/// user unless they ask otherwise. Unset on a directory root.
static CHANNEL: OnceLock<(Option<Ids>, bool)> = OnceLock::new();

/// Serve a sandbox whose workload user is `user`; `by_default` is
/// `workload_user::serves_as_workload`. Called once, before serving.
#[cfg(target_os = "linux")]
pub fn configure(user: Option<Ids>, by_default: bool) {
    let _ = CHANNEL.set((user, by_default));
}

/// The workload user the host recorded for a directory root, or why it cannot be
/// told. Read once, by [`remember`] before the workload exists: what changes the
/// file later changes nobody's identity.
static RECORDED: OnceLock<Result<Option<Ids>, String>> = OnceLock::new();

/// Read the workload user of a directory root. Called as the agent starts.
#[cfg(target_os = "linux")]
pub fn remember() {
    recorded();
}

fn recorded() -> &'static Result<Option<Ids>, String> {
    // The host wrote the ids, and the init was told so.
    RECORDED.get_or_init(|| {
        recorded_user(
            std::fs::read_to_string(WORKLOAD_USER_FILE),
            std::env::var("KRUN_CONFIG").is_ok_and(|f| f == WORKLOAD_USER_FILE),
        )
    })
}

/// The ids a request runs with; `None` is the agent's own identity. A
/// configured workload user that cannot be told is an error: the request must
/// not run as root instead.
pub fn for_request(workload_user: bool, agent_identity: bool) -> Result<Option<Ids>, String> {
    let channel = CHANNEL.get().copied();
    let by_default = channel.is_some_and(|(user, by_default)| by_default && user.is_some());
    if !runs_as_workload(by_default, workload_user, agent_identity)
        || unsafe { libc::geteuid() } != 0
    {
        // An agent that is not root is the workload user already.
        return Ok(None);
    }
    match channel {
        Some((user, _)) => Ok(user),
        // A directory root.
        None => recorded().clone(),
    }
}
