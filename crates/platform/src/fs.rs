//! File primitives with link-safe opening and atomic replacement.
//!
//! The implementation is selected per OS: `O_NOFOLLOW`, `rename(2)` and a
//! directory `fsync` on Unix; `FILE_FLAG_OPEN_REPARSE_POINT` and
//! `MoveFileExW` on Windows.

use std::fs::File;
use std::io;
use std::path::Path;

/// Opens `path` read-only without following a link at its last component.
///
/// A link at `path` is refused with `ErrorKind::InvalidInput`: a symbolic
/// link on Unix; on Windows a symlink, a junction or any other
/// name-surrogate reparse point. Other Windows reparse points (OneDrive /
/// cloud placeholders, dedup, WOF compressed files) are not links and open
/// normally. Links in the parent directories are followed as usual. A
/// missing file is `NotFound`.
pub fn open_nofollow(path: &Path) -> io::Result<File> {
    #[cfg(unix)]
    return crate::fs_unix::open_nofollow(path);
    #[cfg(windows)]
    return crate::fs_windows::open_nofollow(path);
}

/// Atomically replaces `dst` with `tmp` (a fully written and synced file,
/// normally in the same directory). Creates `dst` if it is missing.
///
/// - Unix: `rename(2)`, then `fsync` of `dst`'s directory so the new entry
///   survives a crash. A directory fsync the filesystem does not support
///   (`EINVAL` / `ENOTSUP` / `EOPNOTSUPP`, e.g. some SMB and FUSE mounts)
///   is ignored once the rename succeeded.
/// - Windows: `MoveFileExW(MOVEFILE_REPLACE_EXISTING |
///   MOVEFILE_WRITE_THROUGH)`. A reader holding `dst` open without
///   `FILE_SHARE_DELETE` blocks the move; it is retried with backoff for
///   about a second, then fails with `ErrorKind::ResourceBusy` naming `dst`
///   as in use. A read-only `dst` (`PermissionDenied`) or a directory
///   (`IsADirectory`) fails at once. On failure `tmp` is left in place.
pub fn replace_file(tmp: &Path, dst: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return crate::fs_unix::replace_file(tmp, dst);
    #[cfg(windows)]
    return crate::fs_windows::replace_file(tmp, dst);
}

/// Moves `from` to `to`, where there is no file, for one caller only: of many
/// that take `from` at the same time one has it at its `to`, the others get an
/// error.
///
/// - Unix: `rename(2)`.
/// - Windows: a rename moves the file that was opened, wherever it is by then. Two
///   `std::fs::rename` that both opened `from` both succeed, and the second takes
///   the file away from the first one's `to`. So it is opened for this caller
///   alone: `from` that another program has open is an error, too.
pub fn take_file(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(unix)]
    return std::fs::rename(from, to);
    #[cfg(windows)]
    return crate::fs_windows::take_file(from, to);
}

/// Make the empty folder at `path` one in which names that differ only in case
/// are different files, as the share does when a sandbox starts; folders made in
/// it are the same. An error where the volume can't (FAT).
#[cfg(windows)]
pub fn make_case_sensitive(path: &Path) -> io::Result<()> {
    crate::fs_windows::make_case_sensitive(path)
}

/// What identifies a file or directory on its volume: `(volume, id)`.
///
/// - Unix: `(st_dev, st_ino)`, the inode in the first 8 bytes of `id`
///   (little-endian), the rest zero.
/// - Windows: the 64-bit volume serial and the 128-bit file id from
///   `FileIdInfo` (ReFS ids do not fit the 64-bit file index). A volume
///   that does not serve `FileIdInfo` (some FAT / exFAT volumes, network
///   shares) is an error, never a weaker id: callers handle it as any
///   other I/O error.
///
/// Two paths name the same file exactly when their ids are equal (an id
/// can be reused once its file is deleted).
pub type FileId = (u64, [u8; 16]);

/// The [`FileId`] of an open file.
pub fn file_id(f: &File) -> io::Result<FileId> {
    #[cfg(unix)]
    return crate::fs_unix::file_id(f);
    #[cfg(windows)]
    return crate::fs_windows::file_id(f);
}

/// The [`FileId`] of the file or directory at `path` (links followed, as
/// `std::fs::metadata` does). Works for directories on Windows too, which
/// `File::open` cannot open there.
pub fn path_file_id(path: &Path) -> io::Result<FileId> {
    #[cfg(unix)]
    return crate::fs_unix::path_file_id(path);
    #[cfg(windows)]
    return crate::fs_windows::path_file_id(path);
}

/// What of the file at `path` stays the same while it exists, also when it is renamed: its
/// [`FileId`] without the volume, whose number can be another one after the computer
/// restarted, and when it was made (nanoseconds since 1970), as a new file may get the number
/// of one that is gone.
pub fn lasting_id(path: &Path) -> Option<([u8; 16], Option<u64>)> {
    let (_, id) = path_file_id(path).ok()?;
    let made = std::fs::metadata(path).and_then(|m| m.created()).ok();
    let made = made.and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok());
    Some((id, made.and_then(|d| u64::try_from(d.as_nanos()).ok())))
}

/// Whether the open `lock` is the file at `path`, and not one that was removed: what
/// a lock file that is deleted by its holder has to be asked once it is locked.
/// Where the file system tells no ids, that there is a file is all to go by.
pub fn is_at(lock: &File, path: &Path) -> bool {
    match (file_id(lock), path_file_id(path)) {
        (Ok(held), Ok(there)) => held == there,
        // (Not looked for again: another one's may be there by now.)
        (_, Err(e)) if e.kind() == io::ErrorKind::NotFound => false,
        _ => path.exists(),
    }
}

/// The error for a link refused by [`open_nofollow`] on Windows.
#[cfg(windows)]
pub(crate) fn refused_link(path: &Path) -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        format!(
            "refusing to open {}: it is a link (symlink or junction)",
            path.display()
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn file_ids_name_one_file_and_change_with_it() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("a b é");
        let b = dir.path().join("b");
        std::fs::write(&a, b"a").unwrap();
        std::fs::write(&b, b"b").unwrap();
        let id_a = path_file_id(&a).unwrap();
        assert_eq!(file_id(&File::open(&a).unwrap()).unwrap(), id_a);
        assert_ne!(path_file_id(&b).unwrap(), id_a);
        // Directories too (Windows cannot `File::open` them).
        let sub = dir.path().join("sub");
        std::fs::create_dir(&sub).unwrap();
        let id_sub = path_file_id(&sub).unwrap();
        assert_eq!(path_file_id(&sub).unwrap(), id_sub);
        assert_ne!(id_sub, id_a);
        // The same folder through another spelling of its path.
        let spelled = dir.path().join("sub").join(".");
        assert_eq!(path_file_id(&spelled).unwrap(), id_sub);
        // Hard links share one id; a missing path is NotFound.
        let link = dir.path().join("link");
        std::fs::hard_link(&a, &link).unwrap();
        assert_eq!(path_file_id(&link).unwrap(), id_a);
        let missing = path_file_id(&dir.path().join("none")).unwrap_err();
        assert_eq!(missing.kind(), io::ErrorKind::NotFound);
    }
    use std::io::Read;
    use std::path::{Path, PathBuf};
    #[cfg(windows)]
    use std::time::{Duration, Instant};

    fn read_all(path: &Path) -> String {
        let mut s = String::new();
        open_nofollow(path).unwrap().read_to_string(&mut s).unwrap();
        s
    }

    #[test]
    fn a_file_is_taken_by_one() {
        let dir = tempfile::tempdir().unwrap();
        let from = dir.path().join("spare é");
        for round in 0..200 {
            std::fs::write(&from, "x").unwrap();
            let start = std::sync::Barrier::new(8);
            let took: Vec<PathBuf> = std::thread::scope(|s| {
                let all: Vec<_> = (0..8)
                    .map(|n| {
                        let to = dir.path().join(format!("{round}-{n}"));
                        let (from, start) = (&from, &start);
                        s.spawn(move || {
                            start.wait();
                            take_file(from, &to).is_ok().then_some(to)
                        })
                    })
                    .collect();
                all.into_iter().filter_map(|t| t.join().unwrap()).collect()
            });
            // On Windows they can all have been in each other's way.
            assert!(
                took.len() == 1 || cfg!(windows) && took.is_empty(),
                "{took:?}"
            );
            assert!(took.iter().all(|to| to.exists()), "taken away again");
        }
        let missing = take_file(&dir.path().join("none"), &dir.path().join("to"));
        assert_eq!(missing.unwrap_err().kind(), io::ErrorKind::NotFound);
    }

    /// A directory under `root` whose path is over 260 characters and has
    /// spaces and non-ASCII components.
    fn long_dir(root: &Path) -> PathBuf {
        let mut dir = root.join("a b").join("é");
        while dir.as_os_str().len() < 300 {
            dir.push("long component é x");
        }
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn open_nofollow_reads_a_regular_file() {
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("f.txt");
        std::fs::write(&f, "hello").unwrap();
        assert_eq!(read_all(&f), "hello");
    }

    #[test]
    fn open_nofollow_missing_file_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = open_nofollow(&dir.path().join("none")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
    }

    fn assert_refused(r: std::io::Result<std::fs::File>, link: &Path) {
        let err = r.expect_err("a link must be refused");
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput, "{err}");
        let msg = err.to_string();
        assert!(msg.contains("link"), "{msg}");
        assert!(msg.contains(&link.display().to_string()), "{msg}");
    }

    #[cfg(unix)]
    #[test]
    fn open_nofollow_refuses_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "secret").unwrap();
        let link = dir.path().join("link.txt");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_refused(open_nofollow(&link), &link);
        assert_eq!(read_all(&target), "secret");
    }

    #[cfg(windows)]
    #[test]
    fn open_nofollow_refuses_a_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target.txt");
        std::fs::write(&target, "secret").unwrap();
        let link = dir.path().join("link.txt");
        match std::os::windows::fs::symlink_file(&target, &link) {
            Ok(()) => assert_refused(open_nofollow(&link), &link),
            // ERROR_PRIVILEGE_NOT_HELD: this token may not create symlinks
            // (no Developer Mode); the junction test covers the reparse path.
            Err(e) if e.raw_os_error() == Some(1314) => {
                eprintln!("symlink not permitted here ({e}); junction test covers it");
            }
            Err(e) => panic!("symlink_file: {e}"),
        }
        assert_eq!(read_all(&target), "secret");
    }

    #[cfg(windows)]
    #[test]
    fn open_nofollow_refuses_a_junction() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::create_dir(&target).unwrap();
        std::fs::write(target.join("f.txt"), "x").unwrap();
        let junction = dir.path().join("junction");
        let st = std::process::Command::new("cmd")
            .arg("/C")
            .arg("mklink")
            .arg("/J")
            .arg(&junction)
            .arg(&target)
            .stdout(std::process::Stdio::null())
            .status()
            .unwrap();
        assert!(st.success(), "mklink /J failed: {st}");
        assert_refused(open_nofollow(&junction), &junction);
        // The junction still resolves for normal opens: it is the link
        // itself that open_nofollow refuses.
        assert!(junction.join("f.txt").exists());
    }

    #[test]
    fn replace_file_overwrites() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("settings.json");
        let tmp = dir.path().join(".settings.json.tmp");
        std::fs::write(&dst, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        replace_file(&tmp, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "new");
        assert!(!tmp.exists());
    }

    #[test]
    fn replace_file_creates_a_missing_target() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("new.json");
        let tmp = dir.path().join("new.json.tmp");
        std::fs::write(&tmp, "first").unwrap();
        replace_file(&tmp, &dst).unwrap();
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "first");
        assert!(!tmp.exists());
    }

    #[test]
    fn replace_file_missing_source_is_not_found() {
        let dir = tempfile::tempdir().unwrap();
        let err = replace_file(&dir.path().join("none.tmp"), &dir.path().join("dst")).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::NotFound, "{err}");
    }

    #[test]
    fn replace_file_and_open_nofollow_handle_long_non_ascii_paths() {
        let root = tempfile::tempdir().unwrap();
        let dir = long_dir(root.path());
        let dst = dir.join("état final.json");
        let tmp = dir.join("état final.json.tmp");
        assert!(dst.as_os_str().len() > 260);
        std::fs::write(&dst, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        replace_file(&tmp, &dst).unwrap();
        assert_eq!(read_all(&dst), "new");
        assert!(!tmp.exists());
    }

    /// Opens `path` the way a typical Windows reader does: sharing read
    /// only (no FILE_SHARE_DELETE), which blocks a rename over it.
    #[cfg(windows)]
    fn exclusive_reader(path: &Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn replace_file_waits_for_a_brief_reader() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("settings.json");
        let tmp = dir.path().join("settings.json.tmp");
        std::fs::write(&dst, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        let reader = exclusive_reader(&dst);
        let t = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(200));
            drop(reader);
        });
        let start = Instant::now();
        replace_file(&tmp, &dst).unwrap();
        let took = start.elapsed();
        t.join().unwrap();
        assert!(took >= Duration::from_millis(150), "did not wait: {took:?}");
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "new");
        assert!(!tmp.exists());
    }

    #[cfg(windows)]
    #[test]
    fn replace_file_fails_fast_on_a_read_only_target() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("settings.json");
        let tmp = dir.path().join("settings.json.tmp");
        std::fs::write(&dst, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        let mut perms = std::fs::metadata(&dst).unwrap().permissions();
        perms.set_readonly(true);
        std::fs::set_permissions(&dst, perms.clone()).unwrap();
        let start = Instant::now();
        let result = replace_file(&tmp, &dst);
        let took = start.elapsed();
        #[allow(clippy::permissions_set_readonly_false)]
        perms.set_readonly(false);
        std::fs::set_permissions(&dst, perms).unwrap();
        let err = result.expect_err("a read-only target is not replaced");
        assert!(took < Duration::from_millis(200), "retried: {took:?}");
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied, "{err}");
        let msg = err.to_string();
        assert!(msg.contains("read-only"), "{msg}");
        assert!(msg.contains(&dst.display().to_string()), "{msg}");
        assert_eq!(std::fs::read_to_string(&dst).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "new");
    }

    #[cfg(windows)]
    #[test]
    fn replace_file_fails_fast_on_a_directory_target() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("a dir");
        let tmp = dir.path().join("f.tmp");
        std::fs::create_dir(&dst).unwrap();
        std::fs::write(&tmp, "new").unwrap();
        let start = Instant::now();
        let err = replace_file(&tmp, &dst).expect_err("a directory is not replaced");
        assert!(start.elapsed() < Duration::from_millis(200));
        assert_eq!(err.kind(), std::io::ErrorKind::IsADirectory, "{err}");
        assert!(tmp.exists());
    }

    #[cfg(windows)]
    #[test]
    fn replace_file_gives_up_on_a_reader_that_stays() {
        let dir = tempfile::tempdir().unwrap();
        let dst = dir.path().join("settings.json");
        let tmp = dir.path().join("settings.json.tmp");
        std::fs::write(&dst, "old").unwrap();
        std::fs::write(&tmp, "new").unwrap();
        let _reader = exclusive_reader(&dst);
        let start = Instant::now();
        let err = replace_file(&tmp, &dst).unwrap_err();
        let took = start.elapsed();
        assert!(took < Duration::from_secs(3), "retried too long: {took:?}");
        assert!(
            took >= Duration::from_millis(500),
            "gave up early: {took:?}"
        );
        assert_eq!(err.kind(), std::io::ErrorKind::ResourceBusy, "{err}");
        let msg = err.to_string();
        assert!(msg.contains(&dst.display().to_string()), "{msg}");
        assert!(msg.contains("in use"), "{msg}");
        // Nothing lost: the new content is still in tmp, the old in dst.
        assert_eq!(std::fs::read_to_string(&tmp).unwrap(), "new");
    }
}
