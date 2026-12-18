//! Unix file primitives: `O_NOFOLLOW`, `rename(2)` + directory `fsync`.

use std::fs::{File, OpenOptions};
use std::io;
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

fn id_of(meta: &std::fs::Metadata) -> crate::fs::FileId {
    use std::os::unix::fs::MetadataExt;
    let mut id = [0u8; 16];
    id[..8].copy_from_slice(&meta.ino().to_le_bytes());
    (meta.dev(), id)
}

pub fn file_id(f: &File) -> io::Result<crate::fs::FileId> {
    Ok(id_of(&f.metadata()?))
}

pub fn path_file_id(path: &Path) -> io::Result<crate::fs::FileId> {
    Ok(id_of(&std::fs::metadata(path)?))
}

pub fn open_nofollow(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)
        .map_err(|e| {
            // O_NOFOLLOW on a symlink fails with ELOOP (as does a link
            // loop in the parent directories).
            if e.raw_os_error() == Some(libc::ELOOP) {
                io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!(
                        "refusing to open {}: it is a link, or a link loop in its path",
                        path.display()
                    ),
                )
            } else {
                e
            }
        })
}

/// `rename(2)`, then `fsync` of `dst`'s directory so the new entry is
/// durable. Once the rename succeeded, a directory fsync the filesystem
/// does not support (`EINVAL`, `ENOTSUP`, `EOPNOTSUPP`: some SMB, FUSE
/// and other network mounts) is ignored: the replacement itself is done,
/// and such filesystems offer no directory durability to ask for. Any
/// other fsync error is returned.
pub fn replace_file(tmp: &Path, dst: &Path) -> io::Result<()> {
    std::fs::rename(tmp, dst)?;
    let dir = match dst.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    match File::open(dir)?.sync_all() {
        Err(e) if dir_sync_unsupported(&e) => Ok(()),
        other => other,
    }
}

/// Whether a directory `fsync` failed only because the filesystem does not
/// support it.
fn dir_sync_unsupported(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(c) if c == libc::EINVAL || c == libc::ENOTSUP || c == libc::EOPNOTSUPP)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_sync_unsupported_errors_are_ignorable() {
        for code in [libc::EINVAL, libc::ENOTSUP, libc::EOPNOTSUPP] {
            assert!(
                dir_sync_unsupported(&io::Error::from_raw_os_error(code)),
                "{code}"
            );
        }
        for code in [libc::EIO, libc::ENOSPC, libc::EACCES, libc::EBADF] {
            assert!(
                !dir_sync_unsupported(&io::Error::from_raw_os_error(code)),
                "{code}"
            );
        }
        assert!(!dir_sync_unsupported(&io::Error::other("no code")));
    }
}
