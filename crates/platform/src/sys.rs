//! Host facts and file locking.
//!
//! Unix uses `df`, `sysctl` and `/proc`; Windows uses `GlobalMemoryStatusEx`
//! and `GetDiskFreeSpaceExW`.

use std::io;
use std::path::{Path, PathBuf};

/// `NANOSB_HOME` if set and non-empty; else `<user home>/.nanosandbox`
/// (user home = `HOME` on Unix, falling back to `/tmp` when unset;
/// `USERPROFILE` on Windows, falling back to the temp directory).
///
/// On Windows always with `\`: Git Bash gives programs `C:/x` for what is `C:\x`
/// elsewhere, and paths below it are saved, hashed and compared as text
/// (`nanosb apply` would make a running sandbox again, for nothing).
pub fn nanosb_home() -> PathBuf {
    if let Some(dir) = std::env::var_os("NANOSB_HOME").filter(|d| !d.is_empty()) {
        return with_one_separator(PathBuf::from(dir), cfg!(windows));
    }
    user_home().join(".nanosandbox")
}

/// The folders nanosandbox makes in [`nanosb_home`] that sandboxes get shares of.
/// Whoever makes one of them takes its name from here.
pub mod home_dirs {
    /// `sandboxes/<name>/`: a sandbox's records, state and exchange folders.
    pub const SANDBOXES: &str = "sandboxes";
    /// `clones/<16 hex digits>/<id>`: the clones of a project.
    pub const CLONES: &str = "clones";
    /// `volumes/<name>/`, with a `volume.json`.
    pub const VOLUMES: &str = "volumes";
    /// `bundles/<uuid>/`: what one run of a sandbox needs.
    pub const BUNDLES: &str = "bundles";
}

/// `path` with `\` for each `/` on Windows, where both separate folders: one text
/// for it, that Explorer takes too (git says `C:/x`).
pub fn with_one_separator(path: PathBuf, windows: bool) -> PathBuf {
    match path.to_str() {
        Some(p) if windows && p.contains('/') => PathBuf::from(p.replace('/', "\\")),
        _ => path,
    }
}

/// The user's home directory: `HOME` on Unix (`/tmp` when unset),
/// `USERPROFILE` on Windows (the temp directory when unset or empty).
#[cfg(unix)]
pub fn user_home() -> PathBuf {
    PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| "/tmp".into()))
}

/// The user's home directory: `HOME` on Unix (`/tmp` when unset),
/// `USERPROFILE` on Windows (the temp directory when unset or empty).
#[cfg(windows)]
pub fn user_home() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .filter(|d| !d.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
}

/// The user's roaming application data folder, where desktop apps such as
/// Claude Desktop keep their config.
///
/// - Windows: the `FOLDERID_RoamingAppData` known folder
///   (`SHGetKnownFolderPath`, which follows folder redirection), else the
///   `APPDATA` variable when that lookup fails, else `None`.
/// - Unix: `None` (there is no such folder; callers look under the home).
#[cfg(unix)]
pub fn app_data_dir() -> Option<PathBuf> {
    None
}

/// See the Unix variant.
#[cfg(windows)]
pub fn app_data_dir() -> Option<PathBuf> {
    known_roaming_app_data().or_else(|| {
        std::env::var_os("APPDATA")
            .filter(|v| !v.is_empty())
            .map(PathBuf::from)
    })
}

/// `SHGetKnownFolderPath(FOLDERID_RoamingAppData)` for the current user.
///
/// shell32 (and `CoTaskMemFree` in ole32) are loaded from System32 only for
/// this call, never imported: a static shell32 import pulls user32 into
/// every binary of this crate, whose start then fails with
/// `STATUS_DLL_INIT_FAILED` where no desktop can be opened (a Low-integrity
/// child on a private window station, a service).
#[cfg(windows)]
fn known_roaming_app_data() -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::core::{GUID, HRESULT, PWSTR};
    use windows_sys::Win32::Foundation::{FreeLibrary, HANDLE};
    use windows_sys::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_SYSTEM32,
    };
    /// `FOLDERID_RoamingAppData` (KnownFolders.h).
    const ROAMING_APP_DATA: GUID = GUID::from_u128(0x3eb685db_65f9_4cf6_a03a_e3ef65729f3d);
    type GetKnownFolderPath =
        unsafe extern "system" fn(*const GUID, u32, HANDLE, *mut PWSTR) -> HRESULT;
    type TaskMemFree = unsafe extern "system" fn(*const core::ffi::c_void);

    struct Lib(windows_sys::Win32::Foundation::HMODULE);
    impl Drop for Lib {
        fn drop(&mut self) {
            // SAFETY: a module this function loaded.
            unsafe { FreeLibrary(self.0) };
        }
    }
    let load = |name: &str| -> Option<Lib> {
        let wide: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
        // SAFETY: NUL-terminated name; System32 only.
        let m = unsafe {
            LoadLibraryExW(
                wide.as_ptr(),
                std::ptr::null_mut(),
                LOAD_LIBRARY_SEARCH_SYSTEM32,
            )
        };
        (!m.is_null()).then_some(Lib(m))
    };
    let shell32 = load("shell32.dll")?;
    let ole32 = load("ole32.dll")?;
    // SAFETY: NUL-terminated names; the signatures are the documented ones.
    let (get, free) = unsafe {
        let get = GetProcAddress(shell32.0, c"SHGetKnownFolderPath".as_ptr().cast())?;
        let free = GetProcAddress(ole32.0, c"CoTaskMemFree".as_ptr().cast())?;
        (
            std::mem::transmute::<unsafe extern "system" fn() -> isize, GetKnownFolderPath>(get),
            std::mem::transmute::<unsafe extern "system" fn() -> isize, TaskMemFree>(free),
        )
    };
    let mut raw: PWSTR = std::ptr::null_mut();
    // SAFETY: valid GUID and out pointer; a null token means the current
    // user; flags 0 = KF_FLAG_DEFAULT.
    let hr = unsafe { get(&ROAMING_APP_DATA, 0, std::ptr::null_mut(), &mut raw) };
    let path = if hr >= 0 && !raw.is_null() {
        // SAFETY: a NUL-terminated wide string owned until freed below.
        let len = (0..).take_while(|&i| unsafe { *raw.add(i) } != 0).count();
        let wide = unsafe { std::slice::from_raw_parts(raw, len) };
        Some(PathBuf::from(std::ffi::OsString::from_wide(wide)))
    } else {
        None
    };
    // SAFETY: `raw` came from SHGetKnownFolderPath (freed also on failure;
    // null is allowed).
    unsafe { free(raw as *const core::ffi::c_void) };
    path.filter(|p| !p.as_os_str().is_empty())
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

/// Shared advisory lock, released on drop: any number of holders at once,
/// none while an exclusive one ([`lock_exclusive`], [`try_lock_exclusive`])
/// is held. Blocks until it is granted. Creates the file if missing.
/// (`flock(LOCK_SH)` on Unix, `LockFileEx` without
/// `LOCKFILE_EXCLUSIVE_LOCK` on Windows.)
pub fn lock_shared(path: &Path) -> io::Result<std::fs::File> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    f.lock_shared()?;
    Ok(f)
}

/// [`lock_exclusive`] without waiting: `Ok(None)` when another holder
/// (shared or exclusive, in this or another process) has it now.
pub fn try_lock_exclusive(path: &Path) -> io::Result<Option<std::fs::File>> {
    let f = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path)?;
    match f.try_lock() {
        Ok(()) => Ok(Some(f)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
}

/// What to tell the user when `path` can't be locked because of `e`: on a
/// file system without file locks (some network and shared drives) nothing
/// here can work.
pub fn no_lock(path: &Path, e: &io::Error) -> String {
    let none = e.kind() == io::ErrorKind::Unsupported;
    #[cfg(unix)]
    let none = none
        || e.raw_os_error().is_some_and(|c| {
            [libc::ENOLCK, libc::ENOTSUP, libc::ENOSYS, libc::EINVAL].contains(&c)
        });
    if none {
        return format!(
            "the file system of {} has no file locks ({e}). Put NANOSB_HOME on a local disk",
            path.display()
        );
    }
    format!("{} could not be locked: {e}", path.display())
}

/// Whether someone holds the exclusive lock on `path` ([`lock_exclusive`],
/// [`try_lock_exclusive`]) now. The file is not created: one that is missing
/// is not locked. `Err`: it can't be told (no permission, or a file system
/// without locks).
pub fn is_locked(path: &Path) -> io::Result<bool> {
    let f = match std::fs::OpenOptions::new().write(true).open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(e) => return Err(e),
    };
    match f.try_lock_shared() {
        Ok(()) => Ok(false),
        Err(std::fs::TryLockError::WouldBlock) => Ok(true),
        Err(std::fs::TryLockError::Error(e)) => Err(e),
    }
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

/// Create the folder `dir` for the current user alone, with those above it that are
/// missing. On Unix it is never open to others, not even for a moment. One that is
/// there is restricted. An error when others can still enter it.
pub fn create_private_dir(dir: &Path) -> io::Result<()> {
    if let Some(parent) = dir.parent() {
        std::fs::create_dir_all(parent)?;
    }
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(dir)
    };
    #[cfg(not(unix))]
    let created = std::fs::create_dir(dir);
    match created {
        Err(e) if !(e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir()) => return Err(e),
        _ => restrict_to_user(dir, true)?,
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir)?.permissions().mode() & 0o777;
        if mode != 0o700 {
            return Err(io::Error::other(format!(
                "{} has mode {mode:o} after chmod 0700",
                dir.display()
            )));
        }
    }
    Ok(())
}

/// Restrict the log that was opened at `path`: one that was there may be open to
/// others. Only a regular file: `path` may be, or lead to, a device that belongs
/// to everyone, as `/dev/null`.
fn restrict_opened(file: &std::fs::File, path: &Path) -> io::Result<()> {
    if !file.metadata().is_ok_and(|m| m.is_file()) {
        return Ok(());
    }
    // Through the handle, not `path`, which may be another file by now.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = path;
        file.set_permissions(std::fs::Permissions::from_mode(0o600))
    }
    // (A handle that only appends may not change its file's DACL.)
    #[cfg(not(unix))]
    restrict_to_user(path, false)
}

/// Send what this process writes to its standard error, and what the programs do
/// that it starts and that inherit it, to the end of the file `path`, which is
/// made for the current user alone.
pub fn stderr_to_file(path: &Path) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.create(true).append(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let file = options.open(path)?;
    restrict_opened(&file, path)?;
    #[cfg(unix)]
    {
        use std::os::fd::AsRawFd;
        // SAFETY: both are open descriptors of this process.
        if unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) } < 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::IntoRawHandle;
        use windows_sys::Win32::System::Console::{SetStdHandle, STD_ERROR_HANDLE};
        // Given to the process: it stays open for as long.
        // SAFETY: an open handle that nobody else closes.
        if unsafe { SetStdHandle(STD_ERROR_HANDLE, file.into_raw_handle()) } == 0 {
            return Err(io::Error::last_os_error());
        }
    }
    Ok(())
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
        // `\\?\` form: paths over MAX_PATH work too.
        let wide_path = crate::fs_windows::verbatim(path)?;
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
        // `\\?\` form: without it the call fails with ERROR_INVALID_NAME (123)
        // on paths over MAX_PATH.
        let wide_path = crate::fs_windows::verbatim(path)?;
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

    /// Only a regular file is restricted, and only the one that was opened: not a
    /// device (`/dev/null` belongs to everyone), nor what took the path since.
    #[cfg(unix)]
    #[test]
    fn only_the_opened_file_is_restricted() {
        use std::os::unix::fs::PermissionsExt;
        let append = |p: &Path| std::fs::File::options().append(true).open(p).unwrap();
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        let null = Path::new("/dev/null");
        let before = mode(null);
        restrict_opened(&append(null), null).unwrap();
        assert_eq!(mode(null), before);

        let dir = tempfile::tempdir().unwrap();
        let (log, moved) = (dir.path().join("log"), dir.path().join("moved"));
        let make = |p: &Path| {
            std::fs::write(p, "x").unwrap();
            std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o644)).unwrap();
        };
        make(&log);
        let file = append(&log);
        std::fs::rename(&log, &moved).unwrap();
        make(&log);
        restrict_opened(&file, &log).unwrap();
        assert_eq!((mode(&moved), mode(&log)), (0o600, 0o644));
    }

    use std::sync::Mutex;

    static ENV_LOCK: Mutex<()> = Mutex::new(());

    /// The environment for one test alone. Every test that sets or reads
    /// `NANOSB_HOME`, `HOME` or `USERPROFILE` holds it, also through the system: the
    /// known folders of Windows are kept as `%USERPROFILE%\…`. What it set is as
    /// it was once it is dropped, also by a panic.
    struct Env {
        before: Vec<(&'static str, Option<std::ffi::OsString>)>,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Env {
        fn alone() -> Self {
            Self {
                before: Vec::new(),
                _lock: ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner()),
            }
        }

        fn set(&mut self, name: &'static str, to: Option<&std::ffi::OsStr>) {
            self.before.push((name, std::env::var_os(name)));
            put(name, to);
        }
    }

    impl Drop for Env {
        fn drop(&mut self) {
            for (name, value) in self.before.drain(..).rev() {
                put(name, value.as_deref());
            }
        }
    }

    fn put(name: &str, value: Option<&std::ffi::OsStr>) {
        match value {
            Some(v) => std::env::set_var(name, v),
            None => std::env::remove_var(name),
        }
    }

    #[test]
    fn the_environment_is_put_back_after_a_panic() {
        const NAME: &str = "NANOSB_TEST_ENV_GUARD";
        let failed = std::panic::catch_unwind(|| {
            let mut env = Env::alone();
            env.set(NAME, Some("one".as_ref()));
            env.set(NAME, Some("two".as_ref()));
            panic!("a test that fails");
        });
        assert!(failed.is_err());
        let _env = Env::alone();
        assert_eq!(std::env::var_os(NAME), None);
    }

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
        let mut env = Env::alone();
        let dir = tempfile::tempdir().unwrap();
        env.set("NANOSB_HOME", Some(dir.path().as_os_str()));
        assert_eq!(nanosb_home(), dir.path());
    }

    #[test]
    fn a_home_has_one_spelling_whatever_its_separators() {
        let home = |path: &str, windows| with_one_separator(PathBuf::from(path), windows);
        let plain = Path::new(r"C:\Users\me\nsb");
        for path in ["C:/Users/me/nsb", r"C:\Users/me\nsb", r"C:\Users\me\nsb"] {
            // (As text: on Windows the two are equal as paths.)
            assert_eq!(home(path, true).as_os_str(), plain.as_os_str());
        }
        // Elsewhere `\` is a character of a name.
        assert_eq!(home(r"/a\b/c", false).as_os_str(), r"/a\b/c");
    }

    #[test]
    fn nanosb_home_default_ends_with_dot_nanosandbox() {
        let mut env = Env::alone();
        env.set("NANOSB_HOME", None);
        assert_eq!(nanosb_home().file_name().unwrap(), ".nanosandbox");
        assert_eq!(nanosb_home(), user_home().join(".nanosandbox"));
    }

    #[cfg(windows)]
    #[test]
    fn nanosb_home_handles_non_ascii_profile() {
        let mut env = Env::alone();
        let profile = Path::new(r"C:\Users\Mé Ünï");
        env.set("NANOSB_HOME", None);
        env.set("USERPROFILE", Some(profile.as_os_str()));
        assert_eq!(nanosb_home(), profile.join(".nanosandbox"));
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

    #[test]
    fn shared_locks_coexist_and_keep_an_exclusive_one_out() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("swap é.lock");
        let a = lock_shared(&path).unwrap();
        let b = lock_shared(&path).unwrap();
        assert!(try_lock_exclusive(&path).unwrap().is_none(), "two readers");
        drop(a);
        assert!(try_lock_exclusive(&path).unwrap().is_none(), "one reader");
        drop(b);
        // A child another test is starting holds a copy of the lock until it
        // execs.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let x = loop {
            if let Some(x) = try_lock_exclusive(&path).unwrap() {
                break x;
            }
            assert!(std::time::Instant::now() < deadline, "never free");
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(try_lock_exclusive(&path).unwrap().is_none(), "held");
        assert!(is_locked(&path).unwrap() && !is_locked(&dir.path().join("none")).unwrap());
        // A shared lock waits for the exclusive holder.
        let (tx, rx) = std::sync::mpsc::channel();
        let p2 = path.clone();
        let t = std::thread::spawn(move || {
            let _r = lock_shared(&p2).unwrap();
            tx.send(()).unwrap();
        });
        assert!(rx
            .recv_timeout(std::time::Duration::from_millis(200))
            .is_err());
        drop(x);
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

    #[test]
    fn a_private_dir_is_made_or_restricted() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("sandboxes/web");
        create_private_dir(&dir).unwrap();
        std::fs::write(dir.join("a"), "kept").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = || std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode(), 0o700);
            std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o755)).unwrap();
            create_private_dir(&dir).unwrap();
            assert_eq!(mode(), 0o700);
        }
        create_private_dir(&dir).unwrap();
        assert_eq!(std::fs::read(dir.join("a")).unwrap(), b"kept");
        // What is no folder is an error, and stays.
        let e = create_private_dir(&dir.join("a")).unwrap_err();
        assert_eq!(e.kind(), io::ErrorKind::AlreadyExists);
        assert!(create_private_dir(&dir.join("a/b")).is_err());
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

    #[cfg(unix)]
    #[test]
    fn app_data_dir_is_none_on_unix() {
        assert_eq!(app_data_dir(), None);
    }

    /// The known folder itself (not the `APPDATA` variable): an existing,
    /// absolute folder, and what `app_data_dir` returns.
    #[cfg(windows)]
    #[test]
    fn app_data_dir_is_the_roaming_known_folder() {
        let _env = Env::alone();
        let known = known_roaming_app_data().expect("FOLDERID_RoamingAppData");
        assert!(known.is_absolute(), "{}", known.display());
        assert!(known.is_dir(), "{}", known.display());
        assert_eq!(app_data_dir(), Some(known.clone()));
        // The default layout: <profile>\AppData\Roaming.
        let parts: Vec<String> = known
            .components()
            .rev()
            .take(2)
            .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
            .collect();
        assert_eq!(parts, ["roaming", "appdata"], "{}", known.display());
    }

    #[cfg(windows)]
    fn sddl_of(path: &Path) -> String {
        use std::ptr::null_mut;
        use windows_sys::Win32::Foundation::LocalFree;
        use windows_sys::Win32::Security::Authorization::{
            ConvertSecurityDescriptorToStringSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT,
        };
        use windows_sys::Win32::Security::{DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
        let wide = crate::fs_windows::verbatim(path).unwrap();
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
        let _env = Env::alone();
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

    /// A path over MAX_PATH (260), with a space and non-ASCII, outside the
    /// profile: restricted like a short one (no ERROR_INVALID_NAME), and
    /// `secure_socket_file` verifies it.
    #[cfg(windows)]
    #[test]
    fn restrict_to_user_handles_paths_over_max_path() {
        let _env = Env::alone();
        let base = std::env::var_os("NANOSB_TEST_OUTSIDE_DIR")
            .filter(|d| !d.is_empty())
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::path::PathBuf::from(r"C:\ProgramData"));
        let root = base.join(format!("nanosb-acl-long-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let mut dir = root.join("a b é");
        while dir.as_os_str().len() < 280 {
            dir = dir.join("segment-of-a-long-path");
        }
        std::fs::create_dir_all(&dir).unwrap();
        assert!(!is_inside_profile(&dir), "{}", dir.display());
        let file = dir.join("state.json");
        std::fs::write(&file, b"{}").unwrap();
        assert!(file.as_os_str().len() > 260);

        restrict_to_user(&dir, true).unwrap();
        restrict_to_user(&file, false).unwrap();
        let sid = win_acl::user_sid_string().unwrap();
        let dir_sddl = sddl_of(&dir);
        assert!(dir_sddl.starts_with("D:P"), "{dir_sddl}");
        assert_eq!(
            aces(&dir_sddl),
            canonical_aces(&format!("D:P(A;OICI;FA;;;{sid})")),
            "{dir_sddl}"
        );
        let file_sddl = sddl_of(&file);
        assert_eq!(
            aces(&file_sddl),
            canonical_aces(&format!("D:P(A;;FA;;;{sid})")),
            "{file_sddl}"
        );
        // The forward-slash spelling names the same file.
        let slashed = std::path::PathBuf::from(file.to_string_lossy().replace('\\', "/"));
        secure_socket_file(&slashed).unwrap();
        // Still usable by the owner.
        std::fs::write(&file, b"{\"ok\":true}").unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"{\"ok\":true}");
        std::fs::remove_dir_all(&root).unwrap();
    }

    /// Inside the profile nothing changes: the DACL stays inherited.
    #[cfg(windows)]
    #[test]
    fn restrict_to_user_inside_profile_keeps_inherited_dacl() {
        let _env = Env::alone();
        let profile = std::path::PathBuf::from(std::env::var_os("USERPROFILE").unwrap());
        let dir = tempfile::tempdir_in(&profile).unwrap();
        assert!(is_inside_profile(dir.path()));
        let before = sddl_of(dir.path());
        restrict_to_user(dir.path(), true).unwrap();
        assert_eq!(sddl_of(dir.path()), before);
        assert!(!before.starts_with("D:P"), "{before}");
    }
}
