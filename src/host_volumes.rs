//! The volumes of this host without a sandbox: what the helper answers and
//! `nanosb volume` does.

use std::path::Path;

use nanosb_protocol::{CheckpointReason, ProtocolError, Request, Response};

use crate::supervisor::volumes::{self, VolumeError, VolumeRegistry};

/// Answer a volume verb that names no sandbox from the host's `registry`.
/// `sandboxes_root` holds the sandboxes that may use the volume.
pub fn respond(registry: &VolumeRegistry, sandboxes_root: &Path, req: &Request) -> Response {
    match req {
        Request::VolumeCheckpoint(_)
        | Request::VolumeCheckpoints(_)
        | Request::VolumeRestore(_)
        | Request::VolumeCopy(_) => shared_volume(registry, sandboxes_root, req),
        _ => plain(registry, sandboxes_root, req),
    }
}

/// Answer a verb that any volume has, exactly as a supervisor would
/// ([`volumes::respond`]), except that removing a volume a
/// running sandbox under `sandboxes_root` mounts is refused (`invalid_state`,
/// naming the sandboxes).
fn plain(registry: &VolumeRegistry, sandboxes_root: &Path, req: &Request) -> Response {
    if let Request::VolumeRemove(r) = req {
        if let Ok(info) = registry.get(&r.volume) {
            if let Some(backing) = info.disk_image.or(info.dir) {
                let mut users: Vec<String> =
                    nanosb_host::mounts::running_mounts_of(sandboxes_root, Path::new(&backing))
                        .into_iter()
                        .map(|m| m.sandbox)
                        .collect();
                users.dedup();
                if !users.is_empty() {
                    return Response::Error(ProtocolError::invalid_state(format!(
                        "volume '{}' is mounted by running sandbox(es): {}; stop them first",
                        info.name,
                        users.join(", ")
                    )));
                }
            }
        }
    }
    volumes::respond(registry, req)
}

/// Answer a verb for the versions of a shared volume.
fn shared_volume(registry: &VolumeRegistry, sandboxes_root: &Path, req: &Request) -> Response {
    let result = match req {
        Request::VolumeCheckpoint(r) => registry.shared(&r.volume).and_then(|v| {
            let flush = || flush_users(sandboxes_root, &v.disk());
            let saved = v.checkpoint(CheckpointReason::Manual, &flush)?;
            Ok(Response::VolumeCheckpoint(saved))
        }),
        Request::VolumeCheckpoints(r) => registry.shared(&r.volume).and_then(|v| {
            Ok(Response::VolumeCheckpoints {
                checkpoints: v.checkpoints()?,
            })
        }),
        Request::VolumeRestore(r) => registry.shared(&r.volume).and_then(|v| {
            v.restore(&r.checkpoint)?;
            registry.get(&r.volume).map(Response::Volume)
        }),
        Request::VolumeCopy(r) => registry.shared(&r.volume).and_then(|v| {
            let flush = || flush_users(sandboxes_root, &v.disk());
            registry
                .copy(&r.volume, &r.new_name, &flush)
                .map(Response::Volume)
        }),
        _ => Err(VolumeError::Invalid(
            "not a verb of a shared volume".to_string(),
        )),
    };
    result.unwrap_or_else(|e| Response::Error(e.to_protocol()))
}

/// Ask the sandboxes that have the disk to write everything to it. What the
/// user should know when one could not.
pub fn flush_users(sandboxes_root: &Path, disk: &Path) -> Option<String> {
    nanosb_host::mounts::running_mounts_of(sandboxes_root, disk)
        .into_iter()
        .filter_map(|m| {
            let exec = nanosb_host::supervisor::sandbox_dir(&m.sandbox).join("exec.sock");
            let e = runtime::exec::flush_guest(&exec, false, runtime::exec::FLUSH_WITHIN).err()?;
            Some(runtime::exec::flush_notice("save", &e))
        })
        .next()
}
