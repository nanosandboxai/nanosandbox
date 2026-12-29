//! Host-side preparation of a virtio-fs share on NTFS (WIN-71).
//!
//! Linux needs names that differ only in case to be distinct files. NTFS can
//! do that per directory (`FILE_CS_FLAG_CASE_SENSITIVE_DIR`, the flag WSL and
//! `fsutil file setCaseSensitiveInfo` use). Directories created inside a
//! case-sensitive directory inherit the flag, so it is enough to set it once on
//! every existing directory of the tree before the share is exposed.
//!
//! No admin and no Developer Mode needed. NTFS requires write-attributes,
//! create-files, create-folders and *delete-child* (FILE_DELETE_CHILD) on the
//! directory. A folder a normal user creates outside the profile (C:\dev\x,
//! C:\src\x) inherits "Modify" for Authenticated Users, which lacks
//! delete-child, so setting the flag fails with ACCESS_DENIED (WIN-71). The
//! user owns that folder, and an owner may always change its DACL: on
//! ACCESS_DENIED we grant the current user FILE_DELETE_CHILD on the share root
//! (inherited by subdirectories) and retry. The user could already delete
//! every child one by one (Modify includes DELETE), so this widens nothing.
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;

use windows_sys::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_SUCCESS, GENERIC_READ, INVALID_HANDLE_VALUE, LocalFree,
};
use windows_sys::Win32::Security::Authorization::{
    EXPLICIT_ACCESS_W, GRANT_ACCESS, GetNamedSecurityInfoW, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT,
    SetEntriesInAclW, SetNamedSecurityInfoW, TRUSTEE_IS_NAME, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FILE_CASE_SENSITIVE_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_DELETE_CHILD, FILE_SHARE_DELETE, FILE_SHARE_READ, FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES,
    FileCaseSensitiveInfo,
    GetFileInformationByHandleEx, OPEN_EXISTING, SetFileInformationByHandle,
};

const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 0x1;

fn open_dir(p: &Path) -> io::Result<OwnedHandle> {
    let wide: Vec<u16> = p.as_os_str().encode_wide().chain(Some(0)).collect();
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            GENERIC_READ | FILE_WRITE_ATTRIBUTES,
            FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE,
            std::ptr::null(),
            OPEN_EXISTING,
            FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT,
            std::ptr::null_mut(),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(h) })
}

/// Whether `dir` is case-sensitive; sets the flag when it is not.
fn ensure_case_sensitive(dir: &Path) -> io::Result<bool> {
    let h = open_dir(dir)?;
    let mut info = FILE_CASE_SENSITIVE_INFO { Flags: 0 };
    let size = std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32;
    let ok = unsafe {
        GetFileInformationByHandleEx(h.as_raw_handle(), FileCaseSensitiveInfo, (&raw mut info).cast(), size)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    if info.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0 {
        return Ok(false);
    }
    info.Flags |= FILE_CS_FLAG_CASE_SENSITIVE_DIR;
    let ok = unsafe {
        SetFileInformationByHandle(h.as_raw_handle(), FileCaseSensitiveInfo, (&raw const info).cast(), size)
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(true)
}

fn wide(p: &Path) -> Vec<u16> {
    p.as_os_str().encode_wide().chain(Some(0)).collect()
}

/// Add an ACE granting the current user FILE_DELETE_CHILD on `dir`,
/// inherited by subdirectories (existing ones too: SetNamedSecurityInfoW
/// propagates inheritable ACEs).
fn grant_self_delete_child(dir: &Path) -> io::Result<()> {
    let path = wide(dir);
    let mut name: Vec<u16> = "CURRENT_USER".encode_utf16().chain(Some(0)).collect();
    let mut old_dacl: *mut ACL = std::ptr::null_mut();
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let rc = unsafe {
        GetNamedSecurityInfoW(
            path.as_ptr(),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut old_dacl,
            std::ptr::null_mut(),
            &mut sd,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc as i32));
    }
    let access = EXPLICIT_ACCESS_W {
        grfAccessPermissions: FILE_DELETE_CHILD,
        grfAccessMode: GRANT_ACCESS,
        grfInheritance: CONTAINER_INHERIT_ACE,
        Trustee: TRUSTEE_W {
            pMultipleTrustee: std::ptr::null_mut(),
            MultipleTrusteeOperation: NO_MULTIPLE_TRUSTEE,
            TrusteeForm: TRUSTEE_IS_NAME,
            TrusteeType: TRUSTEE_IS_USER,
            ptstrName: name.as_mut_ptr(),
        },
    };
    let mut new_dacl: *mut ACL = std::ptr::null_mut();
    let rc = unsafe { SetEntriesInAclW(1, &access, old_dacl, &mut new_dacl) };
    let result = if rc != ERROR_SUCCESS {
        Err(io::Error::from_raw_os_error(rc as i32))
    } else {
        let rc = unsafe {
            SetNamedSecurityInfoW(
                path.as_ptr(),
                SE_FILE_OBJECT,
                DACL_SECURITY_INFORMATION,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                new_dacl,
                std::ptr::null(),
            )
        };
        unsafe { LocalFree(new_dacl.cast()) };
        if rc != ERROR_SUCCESS { Err(io::Error::from_raw_os_error(rc as i32)) } else { Ok(()) }
    };
    unsafe { LocalFree(sd) };
    result
}

/// Make `root` and every directory below it case-sensitive (reparse points are
/// not followed). Returns (directories seen, directories changed). See the
/// module comment for the delete-child grant on ACCESS_DENIED.
pub fn make_tree_case_sensitive(root: &Path) -> io::Result<(usize, usize)> {
    match walk(root) {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            eprintln!("[host] case sensitivity denied ({e}); granting current user delete-child on {}", root.display());
            grant_self_delete_child(root)
                .map_err(|g| io::Error::new(g.kind(), format!("grant delete-child on {}: {g}", root.display())))?;
            walk(root)
        }
        r => r,
    }
}

fn walk(root: &Path) -> io::Result<(usize, usize)> {
    let (mut seen, mut changed) = (0, 0);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        seen += 1;
        let set = ensure_case_sensitive(&dir).map_err(|e| match e.raw_os_error() {
            // Keep the raw code so the caller can recognise ACCESS_DENIED.
            Some(code) => {
                eprintln!("[host] case sensitivity on {}: {e}", dir.display());
                io::Error::from_raw_os_error(code)
            }
            None => io::Error::new(e.kind(), format!("{}: {e}", dir.display())),
        })?;
        if set {
            changed += 1;
        }
        for entry in std::fs::read_dir(&dir)? {
            let entry = entry?;
            let ft = entry.file_type()?;
            if ft.is_dir() && !ft.is_symlink() {
                stack.push(entry.path());
            }
        }
    }
    Ok((seen, changed))
}
