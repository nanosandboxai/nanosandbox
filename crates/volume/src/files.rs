//! Putting finished files in place so that they are whole or not there, also
//! after a power cut.

use std::io;
use std::path::Path;

use tempfile::TempPath;

/// Move the synced file `tmp` to `dst`, which must not exist
/// (`AlreadyExists`), and make the new name durable.
pub(crate) fn place(tmp: TempPath, dst: &Path) -> io::Result<()> {
    tmp.persist_noclobber(dst).map_err(|e| e.error)?;
    sync_parent(dst)
}

/// Make a new name in the folder of `path` survive a power cut.
#[cfg(unix)]
pub(crate) fn sync_parent(path: &Path) -> io::Result<()> {
    let dir = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    match std::fs::File::open(dir)?.sync_all() {
        // Some network and FUSE file systems cannot sync a folder; there is
        // nothing more to ask of them (as `nanosb_platform::fs::replace_file`).
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::InvalidInput | io::ErrorKind::Unsupported
            ) =>
        {
            Ok(())
        }
        other => other,
    }
}

/// Windows cannot sync a folder; NTFS keeps names in its journal.
#[cfg(not(unix))]
pub(crate) fn sync_parent(_path: &Path) -> io::Result<()> {
    Ok(())
}
