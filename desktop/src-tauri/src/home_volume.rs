//! The home volume of a project in the app ([`nanosb_host::home_volume`]).

use std::path::Path;

use nanosb_client::SandboxClient;

/// Have the sandboxes that write to `disk` write everything to it before it is copied.
/// What the user should know when one could not.
pub fn flush(sandboxes: &Path, disk: &Path) -> Option<String> {
    let socket = nanosb_host::supervisor::nanosb_home().join(crate::runtime_mgr::HELPER_SOCKET);
    let users = nanosb_host::mounts::running_mounts_of(sandboxes, disk);
    let client = SandboxClient::connect(&socket).map_err(|e| e.to_string());
    users.into_iter().find_map(|user| {
        let synced = client.as_ref().map_err(Clone::clone).and_then(|c| {
            let done = c.sandbox(&user.sandbox).exec("sync", &[]);
            done.map_err(|e| e.to_string())
        });
        let why = match synced {
            Ok(done) if done.exit_code == 0 => return None,
            Ok(done) => done.stderr,
            Err(e) => e,
        };
        Some(format!(
            "'{}' did not write everything to its home first, so its last seconds can be missing in the copy: {why}",
            user.sandbox
        ))
    })
}
