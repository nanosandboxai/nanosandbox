//! Host facts and file locking.
//!
//! Unix uses `df`, `sysctl` and `/proc`; Windows uses `GlobalMemoryStatusEx`
//! and `GetDiskFreeSpaceExW`.

use std::io;
use std::path::{Path, PathBuf};

/// `NANOSB_HOME` if set and non-empty; else `<user home>/.nanosandbox`
/// (user home = `HOME` on Unix, falling back to `/tmp` when unset;
/// `USERPROFILE` on Windows, falling back to the temp directory).
pub fn nanosb_home() -> PathBuf {
    if let Some(dir) = std::env::var_os("NANOSB_HOME").filter(|d| !d.is_empty()) {
        return PathBuf::from(dir);
    }
    user_home().join(".nanosandbox")
}

#[cfg(unix)]
fn user_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into()))
}

#[cfg(windows)]
fn user_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// Exclusive advisory lock, released on drop. Creates the file if missing.
pub fn lock_exclusive(path: &Path) -> io::Result<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    f.lock()?;
    Ok(f)
}

/// Restrict a file or directory to the current user (0600 / 0700 on Unix;
/// no-op on Windows).
#[cfg(unix)]
pub fn restrict_to_user(path: &Path, is_dir: bool) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mode = if is_dir { 0o700 } else { 0o600 };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
}

/// No-op on Windows: the user profile directory's ACL already restricts
/// access to the current user, and files inherit it.
#[cfg(windows)]
pub fn restrict_to_user(_path: &Path, _is_dir: bool) -> io::Result<()> {
    Ok(())
}

/// Free disk space (bytes) on the filesystem holding `path`; if `path` does
/// not exist, its parent is queried instead.
#[cfg(unix)]
pub fn disk_free_bytes(path: &Path) -> Option<u64> {
    let target = if path.exists() {
        path.to_path_buf()
    } else {
        path.parent()?.to_path_buf()
    };
    let out = std::process::Command::new("df")
        .arg("-P")
        .arg("-k")
        .arg(&target)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().nth(1)?;
    let avail_kb: u64 = line.split_whitespace().nth(3)?.parse().ok()?;
    Some(avail_kb.saturating_mul(1024))
}

/// Free disk space (bytes) available to the caller on the volume holding
/// `path`; for a file or a missing path, its parent directory is queried.
#[cfg(windows)]
pub fn disk_free_bytes(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
    let dir = if path.is_dir() { path } else { path.parent()? };
    let wide: Vec<u16> = dir
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut avail = 0u64;
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    };
    (ok != 0).then_some(avail)
}

#[cfg(windows)]
fn memory_status() -> Option<windows_sys::Win32::System::SystemInformation::MEMORYSTATUSEX> {
    use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
    let mut st: MEMORYSTATUSEX = unsafe { std::mem::zeroed() };
    st.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
    (unsafe { GlobalMemoryStatusEx(&mut st) } != 0).then_some(st)
}

#[cfg(windows)]
pub fn total_memory_bytes() -> Option<u64> {
    memory_status().map(|st| st.ullTotalPhys)
}

#[cfg(windows)]
pub fn available_memory_bytes() -> Option<u64> {
    memory_status().map(|st| st.ullAvailPhys)
}

#[cfg(target_os = "macos")]
pub fn total_memory_bytes() -> Option<u64> {
    let out = std::process::Command::new("sysctl")
        .args(["-n", "hw.memsize"])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    String::from_utf8_lossy(&out.stdout).trim().parse().ok()
}

#[cfg(target_os = "linux")]
pub fn total_memory_bytes() -> Option<u64> {
    meminfo_kb("MemTotal:")
}

#[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
pub fn total_memory_bytes() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
pub fn available_memory_bytes() -> Option<u64> {
    meminfo_kb("MemAvailable:")
}

#[cfg(not(any(target_os = "linux", windows)))]
pub fn available_memory_bytes() -> Option<u64> {
    None
}

#[cfg(target_os = "linux")]
fn meminfo_kb(prefix: &str) -> Option<u64> {
    let content = std::fs::read_to_string("/proc/meminfo").ok()?;
    for line in content.lines() {
        if let Some(rest) = line.strip_prefix(prefix) {
            let kb: u64 = rest.split_whitespace().next()?.parse().ok()?;
            return Some(kb.saturating_mul(1024));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn nanosb_home_honours_env_override() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = tempfile::tempdir().unwrap();
        std::env::set_var("NANOSB_HOME", dir.path());
        let got = nanosb_home();
        std::env::remove_var("NANOSB_HOME");
        assert_eq!(got, dir.path());
    }

    #[test]
    fn nanosb_home_default_ends_with_dot_nanosandbox() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        std::env::remove_var("NANOSB_HOME");
        assert_eq!(nanosb_home().file_name().unwrap(), ".nanosandbox");
    }

    #[cfg(windows)]
    #[test]
    fn nanosb_home_handles_non_ascii_profile() {
        let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let saved = std::env::var_os("USERPROFILE");
        std::env::remove_var("NANOSB_HOME");
        std::env::set_var("USERPROFILE", r"C:\Users\Jan Vaća");
        let got = nanosb_home();
        match saved {
            Some(v) => std::env::set_var("USERPROFILE", v),
            None => std::env::remove_var("USERPROFILE"),
        }
        assert_eq!(got, Path::new(r"C:\Users\Jan Vaća").join(".nanosandbox"));
    }

    #[test]
    fn memory_and_disk_are_plausible() {
        assert!(total_memory_bytes().unwrap() > 256 * 1024 * 1024);
        if let Some(avail) = available_memory_bytes() {
            assert!(avail <= total_memory_bytes().unwrap());
        }
        assert!(disk_free_bytes(&std::env::temp_dir()).unwrap() > 0);
    }

    #[test]
    fn second_exclusive_lock_blocks_until_first_dropped() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.lock");
        let first = lock_exclusive(&path).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        let p2 = path.clone();
        let t = std::thread::spawn(move || {
            let _second = lock_exclusive(&p2).unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_err());
        drop(first);
        rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        t.join().unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn restrict_to_user_sets_modes() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("f");
        std::fs::write(&f, b"x").unwrap();
        restrict_to_user(&f, false).unwrap();
        restrict_to_user(dir.path(), true).unwrap();
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&f), 0o600);
        assert_eq!(mode(dir.path()), 0o700);
    }
}
