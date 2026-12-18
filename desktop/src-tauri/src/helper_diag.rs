//! Start-up diagnostics for the `nanosb-runtime` helper: the Unix-socket path
//! limit (checked before any spawn; Unix only — a Windows named pipe's name
//! is a hash of the path and has no such limit) and the helper's log, whose last line
//! explains a helper that exited or never answered.
//!
//! The spawned helper's stderr goes to `$NANOSB_HOME/logs/helper.log`
//! (appended), not to a pipe: the helper is detached and outlives the app, and
//! a pipe whose reader is gone would hit it with `SIGPIPE`/`EPIPE` on its next
//! write. A file never does, and it keeps the message for later. On a failed
//! start the app reads only the bytes written since the spawn (bounded to the
//! last [`TAIL_BYTES`]).
//!
//! Start-up errors are a one-line summary, then the paths on further lines;
//! the UI shows the first line and keeps the rest under "Details".

use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

#[cfg(unix)]
use crate::error::ApiError;

/// `sizeof(sockaddr_un.sun_path)`, including the terminating NUL: 104 on
/// macOS, 108 on Linux.
#[cfg(unix)]
pub const SUN_PATH_LEN: usize =
    std::mem::size_of::<libc::sockaddr_un>() - std::mem::offset_of!(libc::sockaddr_un, sun_path);

/// The helper's log, relative to `$NANOSB_HOME`.
pub const HELPER_LOG: &str = "logs/helper.log";
/// At most this much of the log is read on a failed start.
pub const TAIL_BYTES: u64 = 16 * 1024;
/// A log over this size is truncated before the next spawn.
const LOG_ROTATE_BYTES: u64 = 1024 * 1024;
/// The quoted line is cut to this many characters.
const LINE_MAX_CHARS: usize = 300;

/// `$NANOSB_HOME/logs/helper.log`.
pub fn helper_log_path(nanosb_home: &Path) -> PathBuf {
    nanosb_home.join(HELPER_LOG)
}

/// `RuntimeUnavailable` when `socket` cannot be bound: its bytes plus the
/// terminating NUL do not fit `sun_path` (`limit`, see [`SUN_PATH_LEN`]).
#[cfg(unix)]
pub fn socket_path_error(socket: &Path, limit: usize) -> Option<ApiError> {
    use std::os::unix::ffi::OsStrExt;
    let n = socket.as_os_str().as_bytes().len();
    (n >= limit).then(|| {
        ApiError::runtime_unavailable(format!(
            "NANOSB_HOME path is too long for a Unix socket ({n} bytes, limit {limit}). \
             Use a shorter NANOSB_HOME.\nSocket: {}",
            socket.display()
        ))
    })
}

/// Open `log` for appending, creating it private (0600). An existing file
/// keeps its mode, so a stricter one is never loosened.
#[cfg(unix)]
pub fn open_log(log: &Path) -> io::Result<std::fs::File> {
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(log)
}

/// Open `log` for appending; a file it creates is restricted to the user
/// (`nanosb_platform::sys::restrict_to_user`: a no-op inside the profile,
/// whose ACL already does that). An existing file keeps its ACL.
#[cfg(windows)]
pub fn open_log(log: &Path) -> io::Result<std::fs::File> {
    let existed = log.exists();
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log)?;
    if !existed {
        crate::fsio::restrict(log, false)?;
    }
    Ok(file)
}

/// Make the log ready for a spawn: create its directory (0700, only the
/// directories it creates), truncate it when it has grown past 1 MiB, and
/// return its length — where this spawn's output starts.
pub fn prepare_log(log: &Path) -> io::Result<u64> {
    if let Some(dir) = log.parent() {
        create_private_dir(dir)?;
    }
    let file = open_log(log)?;
    let len = file.metadata()?.len();
    if len > LOG_ROTATE_BYTES {
        truncate_log(&file, log)?;
        return Ok(0);
    }
    Ok(len)
}

/// `dir` and its missing parents, the ones it creates 0700 (Unix) / restricted
/// to the user (Windows, see `restrict_to_user`).
#[cfg(unix)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt;
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(dir)
}

#[cfg(windows)]
fn create_private_dir(dir: &Path) -> io::Result<()> {
    // The missing folders, outermost first: each one this call creates is
    // restricted, as `DirBuilder::mode(0o700)` does on Unix.
    let missing: Vec<&Path> = dir.ancestors().take_while(|d| !d.is_dir()).collect();
    for d in missing.into_iter().rev() {
        match std::fs::create_dir(d) {
            Ok(()) => crate::fsio::restrict(d, true)?,
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && d.is_dir() => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}

/// Empty the log through its append handle (Unix, as before).
#[cfg(unix)]
fn truncate_log(file: &std::fs::File, _log: &Path) -> io::Result<()> {
    file.set_len(0)
}

/// An append-only handle may not truncate on Windows (`SetEndOfFile` needs
/// write access): a plain write handle does.
#[cfg(windows)]
fn truncate_log(_file: &std::fs::File, log: &Path) -> io::Result<()> {
    std::fs::OpenOptions::new()
        .write(true)
        .open(log)?
        .set_len(0)
}

/// The last non-empty line written to `log` after `from`, reading at most
/// [`TAIL_BYTES`]. `None` when there is none or the log cannot be read.
pub fn log_tail(log: &Path, from: u64) -> Option<String> {
    let mut file = std::fs::File::open(log).ok()?;
    let len = file.metadata().ok()?.len();
    let start = from.max(len.saturating_sub(TAIL_BYTES));
    if start >= len {
        return None;
    }
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    file.take(TAIL_BYTES).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let line = text.lines().map(str::trim).rfind(|l| !l.is_empty())?;
    Some(if line.chars().count() > LINE_MAX_CHARS {
        format!("{}…", line.chars().take(LINE_MAX_CHARS).collect::<String>())
    } else {
        line.to_string()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn sun_path_len_is_the_platform_limit() {
        #[cfg(target_os = "macos")]
        assert_eq!(SUN_PATH_LEN, 104);
        #[cfg(target_os = "linux")]
        assert_eq!(SUN_PATH_LEN, 108);
    }

    #[test]
    fn log_tail_reads_only_this_spawns_last_line() {
        let dir = tempfile::tempdir().unwrap();
        let log = helper_log_path(dir.path());
        assert_eq!(prepare_log(&log).unwrap(), 0);
        std::fs::write(&log, "old failure\n").unwrap();
        let from = prepare_log(&log).unwrap();
        assert_eq!(
            log_tail(&log, from),
            None,
            "an earlier spawn's output is not this one's"
        );
        std::fs::write(&log, "old failure\nstarting\nError: bind failed\n\n").unwrap();
        assert_eq!(log_tail(&log, from).as_deref(), Some("Error: bind failed"));
        let long = "x".repeat(400);
        std::fs::write(&log, format!("{long}\n")).unwrap();
        let tail = log_tail(&log, 0).unwrap();
        assert_eq!(tail.chars().count(), LINE_MAX_CHARS + 1);
    }

    #[cfg(unix)]
    fn mode(p: &Path) -> u32 {
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(p).unwrap().permissions().mode() & 0o777
    }

    #[cfg(unix)]
    #[test]
    fn helper_log_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let log = helper_log_path(dir.path());
        prepare_log(&log).unwrap();
        assert_eq!(mode(log.parent().unwrap()), 0o700);
        assert_eq!(mode(&log), 0o600);
        // Existing, stricter modes are kept (not loosened to 0600 / 0700).
        let dir_path = log.parent().unwrap();
        std::fs::set_permissions(&log, std::fs::Permissions::from_mode(0o200)).unwrap();
        std::fs::set_permissions(dir_path, std::fs::Permissions::from_mode(0o300)).unwrap();
        let again = prepare_log(&log);
        let (dir_mode, log_mode) = (mode(dir_path), mode(&log));
        std::fs::set_permissions(dir_path, std::fs::Permissions::from_mode(0o700)).unwrap();
        again.unwrap();
        assert_eq!((dir_mode, log_mode), (0o300, 0o200));
    }

    /// Windows: the log and its folder are created and usable (the ACL
    /// `restrict_to_user` sets is not observable inside the profile).
    #[cfg(windows)]
    #[test]
    fn helper_log_is_created_and_appended() {
        let dir = tempfile::tempdir().unwrap();
        let log = helper_log_path(&dir.path().join("a b").join("é"));
        assert_eq!(prepare_log(&log).unwrap(), 0);
        use std::io::Write;
        open_log(&log).unwrap().write_all(b"one\n").unwrap();
        open_log(&log).unwrap().write_all(b"two\n").unwrap();
        assert_eq!(std::fs::read_to_string(&log).unwrap(), "one\ntwo\n");
        assert_eq!(prepare_log(&log).unwrap(), 8);
    }

    #[test]
    fn a_large_log_is_truncated_before_a_spawn() {
        let dir = tempfile::tempdir().unwrap();
        let log = helper_log_path(dir.path());
        std::fs::create_dir_all(log.parent().unwrap()).unwrap();
        std::fs::write(&log, vec![b'a'; LOG_ROTATE_BYTES as usize + 1]).unwrap();
        assert_eq!(prepare_log(&log).unwrap(), 0);
        assert_eq!(std::fs::metadata(&log).unwrap().len(), 0);
    }
}
