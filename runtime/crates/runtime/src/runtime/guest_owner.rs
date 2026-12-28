//! The guest owner of what the runtime itself makes on a directory root or on
//! its own `agent` share.
//!
//! A host user who can chown gives the file that owner. Otherwise (macOS;
//! Linux without `CAP_SETUID`) the owner is recorded in the xattr libkrun's
//! virtiofs servers read; on Linux the server shows an entry of the root share
//! without a record as root's.
//!
//! The tree comes from an image, or from a guest that ran on it before, so no
//! link in it is followed on the host's terms: folders are resolved inside the
//! root ([`resolve_confined_dir`]) and an owner is never given through a link.

use crate::image::{ownership_in_xattrs, resolve_confined_dir, OVERRIDE_STAT};
use runtime_config::RootfsPatchConfig;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::{Component, Path, PathBuf};

type Result<T> = std::result::Result<T, String>;

/// The `agent` share's mode in the guest. Private: only the boot env file (0600)
/// is in it, for init. In a sandbox of an earlier version the agent program is
/// in it too, and one with a `user` runs `/agent/exec-agent` as that user, so
/// others may enter it there; since then the program has a read-only share of its
/// own ([`runtime_config::AGENT_BIN_MOUNT_TAG`]).
pub(super) fn agent_share_mode(extra_mounts: &[runtime_config::ExtraMount]) -> u32 {
    let own_share = runtime_config::AGENT_BIN_MOUNT_TAG;
    match extra_mounts.iter().any(|m| m.tag == own_share) {
        true => 0o700,
        false => 0o755,
    }
}

/// A guest `uid` and `gid` (`None`: not known, the host's is shown).
pub(super) type Owner = (String, Option<String>);

/// Give `path`, made by the runtime, the guest owner `uid:gid` and `mode`. A
/// link is refused. Where the owner is recorded, a Linux host keeps only the
/// server's own access (0700 / 0600), as the server does for what it makes.
pub(super) fn set_guest_owner(path: &Path, uid: &str, gid: Option<&str>, mode: u32) -> Result<()> {
    let fail = |what: &str, e: std::io::Error| format!("{what} {}: {e}", path.display());
    let meta = std::fs::symlink_metadata(path).map_err(|e| fail("cannot stat", e))?;
    if meta.file_type().is_symlink() {
        return Err(format!("{} is a link; refusing to own it", path.display()));
    }
    let chmod = |m: u32| {
        std::fs::set_permissions(path, Permissions::from_mode(m))
            .map_err(|e| fail("cannot chmod", e))
    };
    if !ownership_in_xattrs() {
        let id = |v: &str| {
            v.parse::<u32>()
                .map_err(|_| format!("non-numeric guest id '{v}' for {}", path.display()))
        };
        let g = gid.map(id).transpose()?;
        match std::os::unix::fs::lchown(path, Some(id(uid)?), g) {
            Ok(()) => {}
            // No CAP_CHOWN, or an id the user namespace does not map: the
            // file keeps the runtime's own ids.
            Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM) | Some(libc::EINVAL)) => {
                tracing::warn!("{} keeps its host owner: {e}", path.display());
            }
            Err(e) => return Err(fail("cannot chown", e)),
        }
        return chmod(mode & 0o7777);
    }
    record(path, &override_value(uid, gid, mode))?;
    restrict_host_mode(path, meta.is_dir())
}

/// The recorded value `uid:gid:mode` (`x`: not kept; mode in octal).
fn override_value(uid: &str, gid: Option<&str>, mode: u32) -> String {
    format!("{uid}:{}:{:o}", gid.unwrap_or("x"), mode & 0o7777)
}

fn record(path: &Path, value: &str) -> Result<()> {
    xattr::set(path, OVERRIDE_STAT, value.as_bytes()).map_err(|e| {
        let hint = if e.raw_os_error() == Some(libc::ENOTSUP) {
            " (the file system NANOSB_HOME is on must support user extended attributes)"
        } else {
            ""
        };
        format!(
            "cannot record the guest owner of {}: {e}{hint}",
            path.display()
        )
    })
}

fn restrict_host_mode(path: &Path, dir: bool) -> Result<()> {
    if cfg!(target_os = "linux") {
        let host = if dir { 0o700 } else { 0o600 };
        std::fs::set_permissions(path, Permissions::from_mode(host))
            .map_err(|e| format!("cannot chmod {}: {e}", path.display()))?;
    }
    Ok(())
}

fn recorded(path: &Path) -> Option<String> {
    let v = xattr::get(path, OVERRIDE_STAT).ok().flatten()?;
    String::from_utf8(v).ok()
}

/// Root's (`0:0:755`) for an extracted image root with no owner recorded (an
/// image without a `./` entry): the macOS server would show the host user's,
/// the uid a created workload user has. Only for a root the runtime extracted:
/// a `disk_image` is a file, and a `local_dir` is the user's own folder.
pub(super) fn own_unowned_root(root: &Path, rootfs_source: &str) -> Result<()> {
    if matches!(rootfs_source, "disk_image" | "local_dir")
        || !root.is_dir()
        || !ownership_in_xattrs()
        || recorded(root).is_some()
    {
        return Ok(());
    }
    set_guest_owner(root, "0", Some("0"), 0o755)
}

fn within(path: &Path, home: Option<&str>) -> bool {
    home.is_some_and(|h| h != "/" && path.starts_with(h))
}

/// Make the guest folder `guest_path` and its missing parents. What is made at
/// or under `home` is the workload's (`owner`), the rest root's, all 0755; a
/// folder that exists keeps its owner.
pub(super) fn make_guest_dir(
    root: &Path,
    guest_path: &str,
    home: Option<&str>,
    owner: Option<&Owner>,
) -> Result<()> {
    let bad = || format!("cannot make guest folder '{guest_path}' inside the root");
    let mut guest = PathBuf::from("/");
    let mut host = root.to_path_buf();
    for c in Path::new(guest_path).components() {
        let part = match c {
            Component::Normal(p) => p,
            Component::RootDir | Component::CurDir => continue,
            _ => return Err(bad()),
        };
        guest.push(part);
        let rel = guest.strip_prefix("/").map_err(|_| bad())?;
        if let Some(found) = resolve_confined_dir(root, rel) {
            host = found;
            continue;
        }
        host.push(part);
        // Fails on a file or a dangling link of that name: never followed.
        std::fs::create_dir(&host).map_err(|e| format!("{}: {e}", bad()))?;
        match owner {
            Some((uid, gid)) if within(&guest, home) => {
                set_guest_owner(&host, uid, gid.as_deref(), 0o755)?
            }
            _ => set_guest_owner(&host, "0", Some("0"), 0o755)?,
        }
    }
    Ok(())
}

/// Write `body` to the new file `path`, replacing a file or link of that name.
pub(super) fn write_root_file(path: &Path, body: &[u8], mode: u32) -> Result<()> {
    let fail = |e: std::io::Error| format!("failed to write {}: {e}", path.display());
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(fail(e)),
        _ => {}
    }
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(fail)?;
    std::io::Write::write_all(&mut f, body).map_err(fail)?;
    set_guest_owner(path, "0", Some("0"), mode)
}

/// After `patches` were applied to the host tree: the mode a patch gave a file
/// of the image goes into its record (the guest sees no other), and what a
/// patch made in the workload's home is the workload's, as in disk mode.
pub(super) fn own_patched(
    root: &Path,
    patches: &[RootfsPatchConfig],
    home: Option<&str>,
    owner: Option<&Owner>,
) -> Result<()> {
    if !ownership_in_xattrs() {
        return Ok(());
    }
    for patch in patches {
        let (path, sets_mode, tree) = match patch {
            RootfsPatchConfig::Mkdir { path, mode } => (path, mode.is_some(), false),
            RootfsPatchConfig::Text { path, mode, .. } => (path, mode.is_some(), false),
            RootfsPatchConfig::CopyFile { to, .. } => (to, true, false),
            RootfsPatchConfig::CopyDir { to, .. } => (to, false, true),
            RootfsPatchConfig::Remove { .. } => continue,
        };
        let guest = Path::new("/").join(path);
        let target = runtime_config::patch::root_join(root, path)?;
        let Ok(meta) = std::fs::symlink_metadata(&target) else {
            continue; // removed by a later patch
        };
        if meta.file_type().is_symlink() {
            continue;
        }
        if sets_mode {
            if let Some(old) = recorded(&target) {
                if let Some((ids, _)) = old.rsplit_once(':') {
                    let mode = meta.permissions().mode() & 0o7777;
                    record(&target, &format!("{ids}:{mode:o}"))?;
                    restrict_host_mode(&target, meta.is_dir())?;
                }
            }
        }
        let (Some(owner), true) = (owner, within(&guest, home)) else {
            continue;
        };
        if tree {
            own_unrecorded_tree(&target, owner)?;
        }
        // The target and the parents made for it, up to the home itself.
        let mut at = guest.as_path();
        while within(at, home) {
            let host = runtime_config::patch::root_join(root, &at.to_string_lossy())?;
            own_unrecorded(&host, owner)?;
            let Some(parent) = at.parent() else { break };
            at = parent;
        }
    }
    Ok(())
}

fn own_unrecorded(path: &Path, (uid, gid): &Owner) -> Result<()> {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return Ok(());
    };
    if !(meta.is_dir() || meta.is_file()) || recorded(path).is_some() {
        return Ok(());
    }
    set_guest_owner(path, uid, gid.as_deref(), meta.permissions().mode())
}

fn own_unrecorded_tree(path: &Path, owner: &Owner) -> Result<()> {
    if std::fs::symlink_metadata(path).is_ok_and(|m| m.is_dir()) {
        let entries =
            std::fs::read_dir(path).map_err(|e| format!("read {}: {e}", path.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", path.display()))?;
            own_unrecorded_tree(&entry.path(), owner)?;
        }
    }
    own_unrecorded(path, owner)
}

#[cfg(test)]
#[path = "guest_owner_tests.rs"]
mod tests;
