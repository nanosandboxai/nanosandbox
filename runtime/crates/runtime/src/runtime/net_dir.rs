//! The folder of a Windows sandbox's gvproxy: its two AF_UNIX sockets and its
//! log.
//!
//! Windows takes socket paths of at most [`MAX_SOCKET_PATH`] bytes, and the
//! sandbox's own run dir (`<NANOSB_HOME>\bundles\<id>\run`) adds 49 to the
//! home's. Where the sockets do not fit there, the folder is a short one
//! below `%TEMP%`, removed with the sandbox's network ([`NetDir`]).
//!
//! Compiled on every system for its tests; only the Windows driver uses it.

use std::io;
use std::path::{Path, PathBuf};

use tracing::warn;

/// Longest AF_UNIX path in bytes: `sun_path` has 108 with its NUL.
const MAX_SOCKET_PATH: usize = 107;
/// The longer one of the two names that gvproxy's sockets have.
const LONGEST_SOCKET: &str = "gvproxy-api.sock";

/// Where the network folder of sandbox `id` is: in its `run_dir`, or below
/// `temp` when a socket's path there would be too long.
fn net_dir(run_dir: &Path, temp: &Path, id: &str) -> PathBuf {
    let dir = run_dir.join("net");
    if socket_len(&dir) <= MAX_SOCKET_PATH {
        dir
    } else {
        temp_dir(temp, id)
    }
}

/// The length in bytes of the longest socket path in `dir`.
fn socket_len(dir: &Path) -> usize {
    dir.join(LONGEST_SOCKET).as_os_str().len()
}

/// The folder of sandbox `id` below `temp`: `nsb-` and the first 12 hex
/// digits of the id.
fn temp_dir(temp: &Path, id: &str) -> PathBuf {
    let tag: String = id
        .chars()
        .filter(char::is_ascii_hexdigit)
        .take(12)
        .collect();
    temp.join(format!("nsb-{tag}"))
}

/// A sandbox's network folder. One below `%TEMP%` is removed when this is
/// dropped, so gvproxy must have ended by then; one in the run dir goes with
/// the sandbox's bundle.
#[derive(Debug)]
pub struct NetDir {
    path: PathBuf,
    in_temp: bool,
}

impl NetDir {
    /// The folder for sandbox `id`. One below `temp` is created here, empty
    /// and for this user only.
    pub fn new(run_dir: &Path, temp: &Path, id: &str) -> Result<Self, String> {
        let path = net_dir(run_dir, temp, id);
        let len = socket_len(&path);
        if len > MAX_SOCKET_PATH {
            return Err(format!(
                "the path of the sandbox's network socket has {len} bytes, and Windows allows at most {MAX_SOCKET_PATH}: {}. Set NANOSB_HOME or TEMP to a shorter folder",
                path.join(LONGEST_SOCKET).display()
            ));
        }
        let in_temp = !path.starts_with(run_dir);
        if in_temp {
            remove(&path).map_err(|e| format!("clear {}: {e}", path.display()))?;
        }
        let dir = Self { path, in_temp };
        if in_temp {
            std::fs::create_dir(&dir.path)
                .and_then(|()| nanosb_platform::sys::restrict_to_user(&dir.path, true))
                .map_err(|e| format!("create {}: {e}", dir.path.display()))?;
        }
        Ok(dir)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for NetDir {
    fn drop(&mut self) {
        if self.in_temp {
            remove_or_warn(&self.path);
        }
    }
}

/// Remove what a killed supervisor left below `temp` of sandbox `id`. Called
/// when the sandbox's orphaned bundle is removed.
pub fn forget(temp: &Path, id: &str) {
    remove_or_warn(&temp_dir(temp, id));
}

fn remove_or_warn(dir: &Path) {
    if let Err(e) = remove(dir) {
        warn!("network folder {}: {e}", dir.display());
    }
}

fn remove(dir: &Path) -> io::Result<()> {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "0f8fad5b-d9cb-469f-a165-70867728950e";

    fn run_dir(home: &str) -> PathBuf {
        Path::new(home).join("bundles").join(ID).join("run")
    }

    #[test]
    fn a_short_home_keeps_its_net_folder() {
        let run = run_dir(r"C:\Users\jan\.nanosandbox");
        assert_eq!(net_dir(&run, Path::new(r"C:\T"), ID), run.join("net"));
        // The last length that fits, and the first that does not.
        let run = run_dir(&"h".repeat(37));
        assert_eq!(socket_len(&run.join("net")), MAX_SOCKET_PATH);
        assert_eq!(net_dir(&run, Path::new("t"), ID), run.join("net"));
        let run = run_dir(&"h".repeat(38));
        assert!(net_dir(&run, Path::new("t"), ID).starts_with("t"));
    }

    #[test]
    fn a_long_home_moves_the_sockets_to_temp() {
        let temp = Path::new(r"C:\Users\jan\AppData\Local\Temp");
        let run = run_dir(r"C:\actions-runner\_work\_temp\nanosb-home");
        let dir = net_dir(&run, temp, ID);
        assert_eq!(dir, temp.join("nsb-0f8fad5bd9cb"));
        assert!(socket_len(&dir) <= MAX_SOCKET_PATH);
    }

    #[test]
    fn bytes_count_not_characters() {
        // 30 characters, 60 bytes.
        let run = run_dir(&"ü".repeat(30));
        assert!(run.to_string_lossy().chars().count() + 21 <= MAX_SOCKET_PATH);
        assert!(net_dir(&run, Path::new("t"), ID).starts_with("t"));
    }

    /// A run dir that is too long, and its temp dir.
    fn long(d: &Path) -> (PathBuf, PathBuf) {
        let run = d.join("h".repeat(100)).join("run");
        (run, d.to_path_buf())
    }

    /// A temp dir with a path short enough for a socket below it (macOS' own
    /// is long).
    fn short_temp() -> tempfile::TempDir {
        let base = if cfg!(unix) {
            PathBuf::from("/tmp")
        } else {
            std::env::temp_dir()
        };
        tempfile::tempdir_in(base).unwrap()
    }

    #[test]
    fn the_temp_folder_starts_empty_and_goes_with_the_network() {
        let d = short_temp();
        let (run, temp) = long(d.path());
        // Left by a supervisor that was killed.
        let left = temp.join("nsb-0f8fad5bd9cb");
        std::fs::create_dir(&left).unwrap();
        std::fs::write(left.join("gvproxy-vm.sock"), "").unwrap();

        let dir = NetDir::new(&run, &temp, ID).unwrap();
        assert_eq!(dir.path(), left);
        assert_eq!(std::fs::read_dir(&left).unwrap().count(), 0);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&left).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
        }
        std::fs::write(left.join("gvproxy.log"), "x").unwrap();
        drop(dir);
        assert!(!left.exists());
        assert!(temp.exists());
    }

    #[test]
    fn a_folder_in_the_run_dir_stays_for_the_bundles_removal() {
        let d = short_temp();
        let dir = NetDir::new(d.path(), Path::new("t"), ID).unwrap();
        assert_eq!(dir.path(), d.path().join("net"));
        std::fs::create_dir(dir.path()).unwrap();
        let path = dir.path().to_path_buf();
        drop(dir);
        assert!(path.exists());
    }

    #[test]
    fn a_temp_that_is_too_long_as_well_is_an_error() {
        let d = short_temp();
        let (run, _) = long(d.path());
        let temp = d.path().join("t".repeat(100));
        let socket = temp.join("nsb-0f8fad5bd9cb").join(LONGEST_SOCKET);
        let e = NetDir::new(&run, &temp, ID).expect_err("too long");
        assert!(e.contains(&socket.display().to_string()), "{e}");
        let len = socket.as_os_str().len();
        assert!(e.contains(&format!("{len} bytes")), "{e}");
        assert!(e.contains("at most 107"), "{e}");
        assert!(!temp.exists());
    }

    #[test]
    fn the_folder_of_a_killed_sandbox_is_forgotten() {
        let d = tempfile::tempdir().unwrap();
        let (left, other) = (d.path().join("nsb-0f8fad5bd9cb"), d.path().join("nsb-1"));
        for dir in [&left, &other] {
            std::fs::create_dir(dir).unwrap();
        }
        forget(d.path(), ID);
        assert!(!left.exists() && other.exists());
        // None left: nothing to do.
        forget(d.path(), ID);
    }
}
