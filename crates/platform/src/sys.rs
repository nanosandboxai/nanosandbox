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

/// Restrict `path` to the current user.
///
/// Inside the user profile this is a no-op: the profile's ACL already limits
/// access to the user (plus SYSTEM and Administrators) and files inherit it.
/// Anywhere else — e.g. `NANOSB_HOME` on another drive or under `C:\dev`,
/// where `BUILTIN\Users` often has access — the path gets a **protected**
/// DACL granting only the current token user full control (inherited by
/// children for a directory), so the parent's ACEs no longer apply.
#[cfg(windows)]
pub fn restrict_to_user(path: &Path, is_dir: bool) -> io::Result<()> {
    if is_inside_profile(path) {
        return Ok(());
    }
    win_acl::set_user_only_dacl(path, is_dir)
}

/// Mark a file executable by everyone (mode 0755 on Unix). Windows has no
/// exec bit: no-op.
#[cfg(unix)]
pub fn set_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755))
}

/// See the Unix variant.
#[cfg(windows)]
pub fn set_executable(_path: &Path) -> io::Result<()> {
    Ok(())
}

/// Restrict a socket file created by another component (e.g. libkrun's
/// guest exec socket) to the current user, then read the result back and
/// fail if it is not exactly that. Anyone who can connect to such a socket
/// can act inside the sandbox.
///
/// Unix: mode 0600. Windows: a protected DACL with one full-control ACE for
/// the current token user, applied even inside the profile (AF_UNIX sockets
/// on Windows check the socket file's DACL on connect).
#[cfg(unix)]
pub fn secure_socket_file(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
    let mode = std::fs::metadata(path)?.permissions().mode() & 0o777;
    if mode != 0o600 {
        return Err(io::Error::other(format!(
            "socket {} has mode {:o} after chmod 0600",
            path.display(),
            mode
        )));
    }
    Ok(())
}

/// See the Unix variant.
#[cfg(windows)]
pub fn secure_socket_file(path: &Path) -> io::Result<()> {
    win_acl::set_user_only_dacl(path, false)?;
    win_acl::verify_user_only_dacl(path)
}

/// True if `path` (resolved) lies under the user profile directory.
#[cfg(windows)]
fn is_inside_profile(path: &Path) -> bool {
    let Some(profile) = std::env::var_os("USERPROFILE").filter(|p| !p.is_empty()) else {
        return false;
    };
    let norm = |p: &Path| -> Option<String> {
        let c = std::fs::canonicalize(p).ok()?;
        let s = c.to_string_lossy().to_lowercase();
        Some(s.trim_end_matches('\\').to_string() + "\\")
    };
    match (norm(path), norm(Path::new(&profile))) {
        (Some(p), Some(home)) => p.starts_with(&home),
        _ => false,
    }
}

#[cfg(windows)]
pub(crate) mod win_acl {
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use std::ptr::null_mut;
    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Authorization::{
        ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
        GetNamedSecurityInfoW, SetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT,
    };
    use windows_sys::Win32::Security::{
        EqualSid, GetAce, GetSecurityDescriptorControl, GetSecurityDescriptorDacl,
        ACCESS_ALLOWED_ACE, ACL, DACL_SECURITY_INFORMATION, PROTECTED_DACL_SECURITY_INFORMATION,
        PSECURITY_DESCRIPTOR, PSID, SE_DACL_PROTECTED,
    };
    use windows_sys::Win32::Storage::FileSystem::FILE_ALL_ACCESS;

    const ACCESS_ALLOWED_ACE_TYPE: u8 = 0;

    /// Fails unless `path` has a protected DACL holding exactly one allow
    /// ACE, for the current token user, granting full control.
    pub(super) fn verify_user_only_dacl(path: &Path) -> io::Result<()> {
        let user = crate::local_windows::TokenUser::current()?;
        let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        let bad = |why: &str| {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                format!(
                    "{} is not restricted to the current user: {why}",
                    path.display()
                ),
            ))
        };
        unsafe {
            let mut dacl: *mut ACL = null_mut();
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let rc = GetNamedSecurityInfoW(
                wide_path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                &mut dacl,
                null_mut(),
                &mut sd,
            );
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
            let verdict = (|| {
                let mut control = 0u16;
                let mut revision = 0u32;
                if GetSecurityDescriptorControl(sd, &mut control, &mut revision) == 0 {
                    return Err(io::Error::last_os_error());
                }
                if control & SE_DACL_PROTECTED == 0 {
                    return bad("DACL is not protected");
                }
                if dacl.is_null() {
                    return bad("NULL DACL");
                }
                if (*dacl).AceCount != 1 {
                    return bad("DACL does not hold exactly one ACE");
                }
                let mut ace: *mut core::ffi::c_void = null_mut();
                if GetAce(dacl, 0, &mut ace) == 0 {
                    return Err(io::Error::last_os_error());
                }
                let ace = ace as *const ACCESS_ALLOWED_ACE;
                if (*ace).Header.AceType != ACCESS_ALLOWED_ACE_TYPE {
                    return bad("ACE is not an allow ACE");
                }
                if (*ace).Mask & FILE_ALL_ACCESS != FILE_ALL_ACCESS {
                    return bad("ACE does not grant full control");
                }
                let sid = std::ptr::addr_of!((*ace).SidStart) as PSID;
                if EqualSid(sid, user.sid()) == 0 {
                    return bad("ACE is for another account");
                }
                Ok(())
            })();
            LocalFree(sd as _);
            verdict
        }
    }

    pub(crate) fn user_sid_string() -> io::Result<String> {
        let user = crate::local_windows::TokenUser::current()?;
        unsafe {
            let mut s: *mut u16 = null_mut();
            if ConvertSidToStringSidW(user.sid(), &mut s) == 0 {
                return Err(io::Error::last_os_error());
            }
            let len = (0..).take_while(|&i| *s.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
            LocalFree(s as _);
            Ok(out)
        }
    }

    pub(super) fn set_user_only_dacl(path: &Path, is_dir: bool) -> io::Result<()> {
        // FA = FILE_ALL_ACCESS; OICI = inherited by files and subdirectories.
        let flags = if is_dir { "OICI" } else { "" };
        let sddl = format!("D:P(A;{flags};FA;;;{})", user_sid_string()?);
        let wide_sddl: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let wide_path: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            if ConvertStringSecurityDescriptorToSecurityDescriptorW(
                wide_sddl.as_ptr(),
                SDDL_REVISION_1,
                &mut sd,
                null_mut(),
            ) == 0
            {
                return Err(io::Error::last_os_error());
            }
            let mut present = 0;
            let mut defaulted = 0;
            let mut dacl: *mut ACL = null_mut();
            let got = GetSecurityDescriptorDacl(sd, &mut present, &mut dacl, &mut defaulted);
            let rc = if got == 0 {
                io::Error::last_os_error().raw_os_error().unwrap_or(1) as u32
            } else {
                SetNamedSecurityInfoW(
                    wide_path.as_ptr(),
                    SE_FILE_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    null_mut(),
                    null_mut(),
                    dacl,
                    null_mut(),
                )
            };
            LocalFree(sd as _);
            if rc != 0 {
                return Err(io::Error::from_raw_os_error(rc as i32));
            }
            Ok(())
        }
    }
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

/// Bytes a file counts against a disk quota: the space it occupies on disk,
/// so a sparse disk image counts what was written, not its nominal size.
/// Unix: allocated 512-byte blocks. Windows: `GetCompressedFileSizeW`, or the
/// file's length if that query fails.
#[cfg(unix)]
pub fn file_usage_bytes(_path: &Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512)
}

/// See the Unix variant.
#[cfg(windows)]
pub fn file_usage_bytes(path: &Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{GetCompressedFileSizeW, INVALID_FILE_SIZE};
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut high = 0u32;
    let low = unsafe { GetCompressedFileSizeW(wide.as_ptr(), &mut high) };
    if low == INVALID_FILE_SIZE && io::Error::last_os_error().raw_os_error() != Some(0) {
        return meta.len();
    }
    (u64::from(high) << 32) | u64::from(low)
}

/// Mark `file` sparse, so ranges never written take no host disk space (a
/// Docker data disk of many GiB costs only what the guest writes). Unix: a
/// file extended with `set_len` is sparse already, so this does nothing.
/// Windows: NTFS allocates an extended file unless it carries the sparse
/// attribute (`FSCTL_SET_SPARSE`); call it before `set_len`.
#[cfg(unix)]
pub fn set_sparse(_file: &std::fs::File) -> io::Result<()> {
    Ok(())
}

/// See the Unix variant.
#[cfg(windows)]
pub fn set_sparse(file: &std::fs::File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut returned = 0u32;
    // SAFETY: `file` owns a valid handle for the call; no buffers are passed
    // (a null input buffer means "set sparse").
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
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
pub(crate) mod tests {
    use super::*;
    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn set_sparse_keeps_an_extended_file_unallocated() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("disk.img");
        let f = std::fs::File::create(&p).unwrap();
        set_sparse(&f).unwrap();
        f.set_len(1 << 30).unwrap();
        drop(f);
        let meta = std::fs::metadata(&p).unwrap();
        assert_eq!(meta.len(), 1 << 30);
        // Nothing was written: far less than the nominal size is allocated.
        assert!(file_usage_bytes(&p, &meta) < 64 << 20);
    }

    #[test]
    fn set_executable_marks_a_file_runnable() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("tool");
        std::fs::write(&p, b"#!/bin/sh\n").unwrap();
        set_executable(&p).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&p).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o755);
        }
        assert!(set_executable(&dir.path().join("missing")).is_err() || cfg!(windows));
    }

    #[test]
    fn file_usage_counts_written_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("f");
        std::fs::write(&p, vec![7u8; 8192]).unwrap();
        let meta = std::fs::metadata(&p).unwrap();
        let used = file_usage_bytes(&p, &meta);
        assert!((8192..1 << 20).contains(&used), "{used}");
    }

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

    #[cfg(unix)]
    #[test]
    fn secure_socket_file_sets_0600() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("exec.sock");
        let _l = std::os::unix::net::UnixListener::bind(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o777)).unwrap();
        secure_socket_file(&path).unwrap();
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }

    /// Inside the profile too (unlike `restrict_to_user`): protected DACL,
    /// exactly the user's full-control ACE.
    #[cfg(windows)]
    #[test]
    fn secure_socket_file_sets_protected_user_only_dacl() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("exec.sock");
        std::fs::write(&path, b"").unwrap();
        assert!(win_acl::verify_user_only_dacl(&path).is_err());
        secure_socket_file(&path).unwrap();
        let sid = win_acl::user_sid_string().unwrap();
        let sddl = sddl_of(&path);
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert_eq!(
            aces(&sddl),
            canonical_aces(&format!("D:P(A;;FA;;;{sid})")),
            "{sddl}"
        );
        // Still usable by the owner.
        std::fs::write(&path, b"x").unwrap();
    }

    #[cfg(windows)]
    fn sddl_of(path: &Path) -> String {
        use std::os::windows::ffi::OsStrExt;
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
        unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            let rc = GetNamedSecurityInfoW(
                wide.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                null_mut(),
                null_mut(),
                null_mut(),
                null_mut(),
                &mut sd,
            );
            assert_eq!(rc, 0, "GetNamedSecurityInfoW {}", path.display());
            let mut s: *mut u16 = null_mut();
            assert_ne!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut s,
                    null_mut(),
                ),
                0
            );
            let len = (0..).take_while(|&i| *s.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
            LocalFree(s as _);
            LocalFree(sd as _);
            out
        }
    }

    /// The ACE part (`(…)…`) of `sddl` in Windows' canonical form, so raw SIDs
    /// compare equal to aliases such as `LA`.
    #[cfg(windows)]
    pub(crate) fn canonical_aces(sddl: &str) -> String {
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW,
            ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        let wide: Vec<u16> = sddl.encode_utf16().chain(Some(0)).collect();
        let out = unsafe {
            let mut sd: PSECURITY_DESCRIPTOR = null_mut();
            assert_ne!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr(),
                    SDDL_REVISION_1,
                    &mut sd,
                    null_mut()
                ),
                0
            );
            let mut s: *mut u16 = null_mut();
            assert_ne!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    sd,
                    SDDL_REVISION_1,
                    DACL_SECURITY_INFORMATION,
                    &mut s,
                    null_mut(),
                ),
                0
            );
            let len = (0..).take_while(|&i| *s.add(i) != 0).count();
            let out = String::from_utf16_lossy(std::slice::from_raw_parts(s, len));
            LocalFree(s as _);
            LocalFree(sd as _);
            out
        };
        aces(&out).to_string()
    }

    #[cfg(windows)]
    pub(crate) fn aces(sddl: &str) -> &str {
        &sddl[sddl.find('(').expect("DACL has ACEs")..]
    }

    /// Outside the profile: protected DACL with one full-control ACE for the
    /// current user (inheritable on a directory), and children inherit it.
    /// Base dir: `NANOSB_TEST_OUTSIDE_DIR` (e.g. on another drive), default
    /// `C:\ProgramData` — both writable by a standard user, neither in the
    /// profile.
    #[cfg(windows)]
    #[test]
    fn restrict_to_user_outside_profile_sets_protected_user_dacl() {
        let base = std::env::var_os("NANOSB_TEST_OUTSIDE_DIR")
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData"));
        let root = base.join(format!("nanosb-acl-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        assert!(
            !is_inside_profile(&root),
            "{} must be outside the profile",
            root.display()
        );
        let file = root.join("state.json");
        std::fs::write(&file, b"{}").unwrap();

        restrict_to_user(&root, true).unwrap();
        restrict_to_user(&file, false).unwrap();

        let sid = win_acl::user_sid_string().unwrap();
        // Protected ("P"), exactly the user's full-control ACE.
        let dir_sddl = sddl_of(&root);
        assert!(dir_sddl.starts_with("D:P"), "{dir_sddl}");
        assert_eq!(
            aces(&dir_sddl),
            canonical_aces(&format!("D:P(A;OICI;FA;;;{sid})")),
            "{dir_sddl}"
        );
        let file_sddl = sddl_of(&file);
        assert!(file_sddl.starts_with("D:P"), "{file_sddl}");
        assert_eq!(
            aces(&file_sddl),
            canonical_aces(&format!("D:P(A;;FA;;;{sid})")),
            "{file_sddl}"
        );

        // A file created later inherits only the user's ACE.
        let later = root.join("later.log");
        std::fs::write(&later, b"x").unwrap();
        let later_sddl = sddl_of(&later);
        assert_eq!(
            aces(&later_sddl),
            canonical_aces(&format!("D:(A;ID;FA;;;{sid})")),
            "{later_sddl}"
        );

        // Still fully usable by the owner.
        std::fs::write(&file, b"{\"ok\":true}").unwrap();
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Inside the profile nothing changes: the DACL stays inherited.
    #[cfg(windows)]
    #[test]
    fn restrict_to_user_inside_profile_keeps_inherited_dacl() {
        let profile = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        let dir = tempfile::tempdir_in(&profile).unwrap();
        assert!(is_inside_profile(dir.path()));
        let before = sddl_of(dir.path());
        restrict_to_user(dir.path(), true).unwrap();
        assert_eq!(sddl_of(dir.path()), before);
        assert!(!before.starts_with("D:P"), "{before}");
    }
}
