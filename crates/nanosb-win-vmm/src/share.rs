//! Host-side preparation of a virtio-fs share on NTFS (WIN-71).
//!
//! Only a share that asks for it ([`crate::Share::case_sensitive`]), one of
//! nanosandbox's own directories, is changed. The user's are left as they are:
//! libkrun opens names there as Windows does, so `A` finds `a` in the guest too,
//! as in a guest on macOS. An earlier version changed them; such a directory
//! stays case-sensitive, and what an interrupted run of it moved aside is moved
//! back ([`put_back_interrupted`]).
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
//!
//! NTFS may set the flag only on an *empty* directory: a clean Windows 11
//! (and GitHub's windows-latest) refuses a directory with entries with
//! ERROR_DIR_NOT_EMPTY. Such a directory is emptied into a marked staging
//! sibling on the same volume (`<parent>\.nanosb-cs-<name>-<n>`, the first
//! free `n`; renames only, nothing copied), flagged, and refilled; entries
//! keep their identity, attributes and times. If a move fails everything is
//! moved back. A marked staging directory left by an interrupted run is moved
//! back before anything else; a directory without the marker is never used.
//! An entry another program holds open without FILE_SHARE_DELETE cannot be
//! moved: the share fails to prepare with that path, and nothing changes.
//!
//! A volume that cannot make folders case-sensitive (FAT32, exFAT: no
//! case-sensitive search) is left as it is too: there names that differ only
//! in case are one name, as Windows has them.
//!
//! A read-only share is always left as it is: the host directory may be one the user
//! can only read (owned by SYSTEM or Administrators), where neither the flag
//! nor the DACL can change. libkrun opens the root with FILE_READ_ATTRIBUTES
//! and serves entries read-only, so read access is all it needs;
//! [`check_readable`] makes a share the user cannot list fail at boot with
//! the reason.
use std::ffi::OsString;
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::{Path, PathBuf};

use windows_sys::Win32::Foundation::{
    LocalFree, ERROR_ACCESS_DENIED, ERROR_DIR_NOT_EMPTY, ERROR_SUCCESS, GENERIC_READ,
    INVALID_HANDLE_VALUE,
};
use windows_sys::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, SetEntriesInAclW, SetNamedSecurityInfoW, EXPLICIT_ACCESS_W,
    GRANT_ACCESS, NO_MULTIPLE_TRUSTEE, SE_FILE_OBJECT, TRUSTEE_IS_NAME, TRUSTEE_IS_USER, TRUSTEE_W,
};
use windows_sys::Win32::Security::{
    ACL, CONTAINER_INHERIT_ACE, DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR,
};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, FileCaseSensitiveInfo, GetFileInformationByHandleEx,
    GetVolumeInformationByHandleW, MoveFileExW, SetFileInformationByHandle,
    FILE_CASE_SENSITIVE_INFO, FILE_DELETE_CHILD, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_READ_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_READ,
    FILE_SHARE_WRITE, FILE_WRITE_ATTRIBUTES, OPEN_EXISTING,
};

const FILE_CS_FLAG_CASE_SENSITIVE_DIR: u32 = 0x1;
/// `FILE_CASE_SENSITIVE_SEARCH` of the volume flags.
const CASE_SENSITIVE_SEARCH: u32 = 0x1;

/// Whether a volume with these flags can make a folder case-sensitive.
fn has_case_sensitive_dirs(volume_flags: u32) -> bool {
    volume_flags & CASE_SENSITIVE_SEARCH != 0
}

/// The flags of the volume that `root` is on, as the walk opens it: a link or junction itself,
/// not its target. Needs no more than to read its attributes.
fn volume_flags(root: &Path) -> io::Result<u32> {
    #[cfg(test)]
    if let Some(flags) = tests::VOLUME_FLAGS.with(|flags| flags.get()) {
        return Ok(flags);
    }
    let wide: Vec<u16> = root.as_os_str().encode_wide().chain(Some(0)).collect();
    let h = unsafe {
        CreateFileW(
            wide.as_ptr(),
            FILE_READ_ATTRIBUTES,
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
    let h = unsafe { OwnedHandle::from_raw_handle(h) };
    let mut flags = 0u32;
    let ok = unsafe {
        GetVolumeInformationByHandleW(
            h.as_raw_handle(),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            &mut flags,
            std::ptr::null_mut(),
            0,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(flags)
}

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

/// Whether `dir` is case-sensitive; sets the flag when it is not (emptying
/// and refilling a directory NTFS refuses because it has entries).
fn ensure_case_sensitive(dir: &Path) -> io::Result<bool> {
    recover_staging(dir)?;
    if is_case_sensitive(dir)? {
        return Ok(false);
    }
    match set_case_sensitive(dir) {
        Err(e) if e.raw_os_error() == Some(ERROR_DIR_NOT_EMPTY as i32) => {
            set_case_sensitive_by_emptying(dir)?
        }
        r => r?,
    }
    Ok(true)
}

fn read_flags(h: &OwnedHandle) -> io::Result<FILE_CASE_SENSITIVE_INFO> {
    let mut info = FILE_CASE_SENSITIVE_INFO { Flags: 0 };
    let ok = unsafe {
        GetFileInformationByHandleEx(
            h.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&raw mut info).cast(),
            std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(info)
}

fn is_case_sensitive(dir: &Path) -> io::Result<bool> {
    Ok(read_flags(&open_dir(dir)?)?.Flags & FILE_CS_FLAG_CASE_SENSITIVE_DIR != 0)
}

fn set_case_sensitive(dir: &Path) -> io::Result<()> {
    let h = open_dir(dir)?;
    let mut info = read_flags(&h)?;
    info.Flags |= FILE_CS_FLAG_CASE_SENSITIVE_DIR;
    let ok = unsafe {
        SetFileInformationByHandle(
            h.as_raw_handle(),
            FileCaseSensitiveInfo,
            (&raw const info).cast(),
            std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

const STAGING_PREFIX: &str = ".nanosb-cs-";
/// Written into a staging directory first: only a directory holding it is
/// ever treated as ours (recovered, skipped by the walk).
const STAGING_MARKER: &str = ".nanosb-cs-staging";

fn is_staging(dir: &Path) -> bool {
    dir.join(STAGING_MARKER).is_file()
}

/// Staging sibling names for `dir`, `<parent>\.nanosb-cs-<name>-<n>`, in
/// the order they are tried: fixed, so an interrupted run is found again;
/// several, so a user directory that happens to have the first name is
/// stepped over rather than used.
const STAGING_SLOTS: u32 = 8;

fn staging_candidates(dir: &Path) -> io::Result<Vec<PathBuf>> {
    let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!(
                "{} is not empty and has no parent to stage its entries in",
                dir.display()
            ),
        ));
    };
    Ok((0..STAGING_SLOTS)
        .map(|n| {
            let mut staged = OsString::from(STAGING_PREFIX);
            staged.push(name);
            staged.push(format!("-{n}"));
            parent.join(staged)
        })
        .collect())
}

/// Creates the first free staging candidate and marks it as ours.
fn create_staging(dir: &Path) -> io::Result<PathBuf> {
    for staging in staging_candidates(dir)? {
        match std::fs::create_dir(&staging) {
            Ok(()) => {}
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("create {}: {e}", staging.display()),
                ))
            }
        }
        // Only this directory, just created and empty, is ever removed here.
        if let Err(e) = std::fs::write(staging.join(STAGING_MARKER), b"") {
            let _ = std::fs::remove_dir(&staging);
            return Err(io::Error::new(
                e.kind(),
                format!("mark {}: {e}", staging.display()),
            ));
        }
        return Ok(staging);
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        format!(
            "no free staging name next to {} ({STAGING_PREFIX}<name>-0..{} all exist)",
            dir.display(),
            STAGING_SLOTS - 1
        ),
    ))
}

/// Rename without replacing anything; both paths on the same volume.
fn move_no_replace(from: &Path, to: &Path) -> io::Result<()> {
    if unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 0) } == 0 {
        let e = io::Error::last_os_error();
        return Err(io::Error::new(
            e.kind(),
            format!("move {} to {}: {e}", from.display(), to.display()),
        ));
    }
    Ok(())
}

fn entry_names(dir: &Path) -> io::Result<Vec<OsString>> {
    std::fs::read_dir(dir)?
        .map(|e| e.map(|e| e.file_name()))
        .filter(|n| !matches!(n, Ok(n) if n == STAGING_MARKER))
        .collect()
}

fn remove_staging(staging: &Path) -> io::Result<()> {
    std::fs::remove_file(staging.join(STAGING_MARKER))?;
    std::fs::remove_dir(staging)
}

/// Moves `names` from `from` to `to`; on the first failure moves back the
/// ones already moved and returns the failure.
fn move_all(names: &[OsString], from: &Path, to: &Path) -> io::Result<()> {
    for (i, n) in names.iter().enumerate() {
        if let Err(e) = move_no_replace(&from.join(n), &to.join(n)) {
            for done in names[..i].iter().rev() {
                move_no_replace(&to.join(done), &from.join(done)).map_err(|b| {
                    io::Error::new(
                        b.kind(),
                        format!(
                            "{e}; and moving back failed: {b} (entries left in {})",
                            to.display()
                        ),
                    )
                })?;
            }
            return Err(e);
        }
    }
    Ok(())
}

/// Empty `dir` into its staging sibling, set the flag, move the entries back.
fn set_case_sensitive_by_emptying(dir: &Path) -> io::Result<()> {
    let names = entry_names(dir)?;
    let staging = create_staging(dir)?;
    crate::log::line(&format!(
        "{} is not empty: moving {} entries through {} to make it case-sensitive",
        dir.display(),
        names.len(),
        staging.display()
    ));
    if let Err(e) = move_all(&names, dir, &staging) {
        let _ = remove_staging(&staging);
        return Err(e);
    }
    let flagged = set_case_sensitive(dir);
    // Back in either case; nothing may stay in the staging directory.
    move_all(&names, &staging, dir).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("{e} (remaining entries are in {})", staging.display()),
        )
    })?;
    remove_staging(&staging)?;
    flagged
}

/// Move back what an interrupted [`set_case_sensitive_by_emptying`] left in
/// a staging sibling of `dir`.
fn recover_staging(dir: &Path) -> io::Result<()> {
    let Ok(candidates) = staging_candidates(dir) else {
        return Ok(());
    };
    for staging in candidates.iter().filter(|c| is_staging(c)) {
        let names = entry_names(staging)?;
        crate::log::line(&format!(
            "moving {} entries back from {} (left by an interrupted run)",
            names.len(),
            staging.display()
        ));
        move_all(&names, staging, dir)?;
        remove_staging(staging)?;
    }
    Ok(())
}

/// Move back what an interrupted run that made `root` case-sensitive left in
/// staging directories beside it and in its tree; nothing else is changed.
///
/// Cheap at every start: that run went from the top down and changed a directory
/// before it looked below it, so only directories that are case-sensitive can hold
/// staging. One that never was costs a look at its flag and its own staging names,
/// however large its tree is.
///
/// Entries that can't be moved (a program has one open) stay where they are, all
/// of a directory's or none, and no start fails for it: the returned notices say
/// where they are.
pub fn put_back_interrupted(root: &Path) -> PutBack {
    let mut done = PutBack::default();
    done.one(root);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        if !is_case_sensitive(&dir).unwrap_or(false) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        let mut below = Vec::new();
        let mut staged = false;
        for entry in entries.flatten() {
            let is_dir = entry
                .file_type()
                .is_ok_and(|t| t.is_dir() && !t.is_symlink());
            if !is_dir {
                continue;
            }
            let name = entry.file_name();
            if name.to_string_lossy().starts_with(STAGING_PREFIX) && is_staging(&entry.path()) {
                staged = true;
            } else {
                below.push(entry.path());
            }
        }
        // Rare: only then is each looked for by its own staging names.
        for sub in below.iter().filter(|_| staged) {
            done.one(sub);
        }
        stack.extend(below);
    }
    done
}

/// What [`put_back_interrupted`] did.
#[derive(Debug, Default)]
pub struct PutBack {
    /// How many directories got their entries back.
    pub dirs: usize,
    /// For the user: what is still not back, and where it is.
    pub notices: Vec<String>,
}

impl PutBack {
    fn one(&mut self, dir: &Path) {
        let staged: Vec<PathBuf> = staging_candidates(dir)
            .unwrap_or_default()
            .into_iter()
            .filter(|c| is_staging(c))
            .collect();
        if staged.is_empty() {
            return;
        }
        match recover_staging(dir) {
            Ok(()) => self.dirs += 1,
            Err(e) => {
                let left: Vec<String> = staged
                    .iter()
                    .filter(|s| is_staging(s))
                    .map(|s| s.display().to_string())
                    .collect();
                self.notices.push(format!(
                    "Some files of {} are not in it: an earlier start that was cut off left them in {}, and they could not be moved back ({e}). Close the programs that have them open, then start the sandbox again.",
                    dir.display(),
                    left.join(", ")
                ));
            }
        }
    }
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
        if rc != ERROR_SUCCESS {
            Err(io::Error::from_raw_os_error(rc as i32))
        } else {
            Ok(())
        }
    };
    unsafe { LocalFree(sd) };
    result
}

/// Make `root` and every directory below it case-sensitive (reparse points are
/// not followed). Returns (directories seen, directories changed). See the
/// module comment for the delete-child grant on ACCESS_DENIED.
pub fn make_tree_case_sensitive(root: &Path) -> io::Result<(usize, usize)> {
    make_tree_case_sensitive_with(root, volume_flags(root))
}

/// As [`make_tree_case_sensitive`], with the flags of the volume (or why they could not be
/// read). Without them the walk goes on, and fails or is granted as it does on its own.
fn make_tree_case_sensitive_with(
    root: &Path,
    flags: io::Result<u32>,
) -> io::Result<(usize, usize)> {
    match flags {
        Ok(flags) if !has_case_sensitive_dirs(flags) => {
            crate::log::line(&format!(
                "{}: the volume has no case-sensitive folders (flags {flags:#x}); left as it is",
                root.display()
            ));
            return Ok((0, 0));
        }
        Ok(_) => {}
        Err(e) => crate::log::line(&format!("volume of {}: {e}", root.display())),
    }
    match walk(root) {
        Err(e) if e.raw_os_error() == Some(ERROR_ACCESS_DENIED as i32) => {
            crate::log::line(&format!(
                "case sensitivity denied ({e}); granting current user delete-child on {}",
                root.display()
            ));
            grant_self_delete_child(root).map_err(|g| {
                io::Error::new(
                    g.kind(),
                    format!("grant delete-child on {}: {g}", root.display()),
                )
            })?;
            walk(root)
        }
        r => r,
    }
}

/// Fails unless the user can list `root` (and read its first entry): all
/// a read-only share needs. Changes nothing.
pub fn check_readable(root: &Path) -> io::Result<()> {
    std::fs::read_dir(root)?.next().transpose()?;
    Ok(())
}

fn walk(root: &Path) -> io::Result<(usize, usize)> {
    let (mut seen, mut changed) = (0, 0);
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        seen += 1;
        let set = ensure_case_sensitive(&dir).map_err(|e| match e.raw_os_error() {
            // Keep the raw code so the caller can recognise ACCESS_DENIED.
            Some(code) => {
                crate::log::line(&format!("case sensitivity on {}: {e}", dir.display()));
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
            if ft.is_dir() && !ft.is_symlink() && !is_staging(&entry.path()) {
                stack.push(entry.path());
            }
        }
    }
    Ok((seen, changed))
}

#[cfg(test)]
mod tests {
    use super::*;

    thread_local! {
        /// What the volume says it has, instead of asking it.
        pub(super) static VOLUME_FLAGS: std::cell::Cell<Option<u32>> = const { std::cell::Cell::new(None) };
    }
    use std::os::windows::fs::OpenOptionsExt;

    fn tree(root: &Path) {
        std::fs::create_dir_all(root.join("sub").join("deep")).unwrap();
        std::fs::write(root.join("a.txt"), b"a").unwrap();
        std::fs::write(root.join("Name With Space Vaća.txt"), b"n").unwrap();
        std::fs::write(root.join("sub").join("inner.txt"), b"inner").unwrap();
        std::fs::write(root.join("sub").join("deep").join("x"), b"x").unwrap();
    }

    fn assert_tree(root: &Path) {
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"a");
        assert_eq!(
            std::fs::read(root.join("Name With Space Vaća.txt")).unwrap(),
            b"n"
        );
        assert_eq!(
            std::fs::read(root.join("sub").join("inner.txt")).unwrap(),
            b"inner"
        );
        assert_eq!(
            std::fs::read(root.join("sub").join("deep").join("x")).unwrap(),
            b"x"
        );
    }

    fn no_staging_left(parent: &Path) {
        let left: Vec<_> = std::fs::read_dir(parent)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .filter(|n| n.to_string_lossy().starts_with(STAGING_PREFIX))
            .collect();
        assert!(left.is_empty(), "staging left behind: {left:?}");
    }

    /// NTFS has case-sensitive search; FAT32 and exFAT have only case-preserved and Unicode
    /// names, and their folders are left as they are.
    #[test]
    fn only_a_volume_with_case_sensitive_search_is_changed() {
        const CASE_PRESERVED: u32 = 0x2;
        const UNICODE: u32 = 0x4;
        assert!(!has_case_sensitive_dirs(CASE_PRESERVED | UNICODE));
        assert!(has_case_sensitive_dirs(0x1 | CASE_PRESERVED | UNICODE));
        let t = tempfile::tempdir().unwrap();
        assert!(has_case_sensitive_dirs(volume_flags(t.path()).unwrap()));
        // A tree on a volume as FAT32 has it: nothing is changed, and that is no error.
        let root = t.path().join("share");
        tree(&root);
        let fat = Ok(CASE_PRESERVED | UNICODE);
        assert_eq!(make_tree_case_sensitive_with(&root, fat).unwrap(), (0, 0));
        assert!(!is_case_sensitive(&root).unwrap());
        // Flags that cannot be read: the walk goes on as before.
        let unread = Err(io::Error::from_raw_os_error(ERROR_ACCESS_DENIED as i32));
        assert_eq!(make_tree_case_sensitive_with(&root, unread).unwrap().0, 3);
        assert!(is_case_sensitive(&root).unwrap());
    }

    /// The volume is asked, and a share on one as FAT32 is left as it is.
    #[test]
    fn the_volume_of_a_share_is_asked() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        VOLUME_FLAGS.with(|flags| flags.set(Some(0x2 | 0x4)));
        let made = make_tree_case_sensitive(&root);
        VOLUME_FLAGS.with(|flags| flags.set(None));
        assert_eq!(made.unwrap(), (0, 0));
        assert!(!is_case_sensitive(&root).unwrap());
    }

    /// A junction as the root is asked about itself, as the walk opens it, not its target:
    /// one whose target is gone still answers.
    #[test]
    fn a_junction_as_the_root_is_asked_about_itself() {
        let t = tempfile::tempdir().unwrap();
        let (link, target) = (t.path().join("link"), t.path().join("gone"));
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &target])
            .output()
            .unwrap();
        assert!(made.status.success(), "{made:?}");
        assert!(has_case_sensitive_dirs(volume_flags(&link).unwrap()));
    }

    #[test]
    fn populated_tree_becomes_case_sensitive_with_contents_kept() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        let (seen, changed) = make_tree_case_sensitive(&root).unwrap();
        assert_eq!((seen, changed), (3, 3));
        for d in [
            root.clone(),
            root.join("sub"),
            root.join("sub").join("deep"),
        ] {
            assert!(is_case_sensitive(&d).unwrap(), "{}", d.display());
        }
        assert_tree(&root);
        no_staging_left(t.path());
        // Names that differ only in case are now distinct files.
        std::fs::write(root.join("A.txt"), b"A").unwrap();
        assert_eq!(std::fs::read(root.join("a.txt")).unwrap(), b"a");
        assert_eq!(std::fs::read(root.join("A.txt")).unwrap(), b"A");
        // A second run changes nothing.
        assert_eq!(make_tree_case_sensitive(&root).unwrap(), (3, 0));
    }

    /// The path a clean Windows takes (ERROR_DIR_NOT_EMPTY), forced here so
    /// it runs on any machine.
    #[test]
    fn emptying_and_refilling_keeps_every_entry() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        set_case_sensitive_by_emptying(&root).unwrap();
        assert!(is_case_sensitive(&root).unwrap());
        assert_tree(&root);
        no_staging_left(t.path());
    }

    #[test]
    fn interrupted_run_is_recovered() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("stayed"), b"1").unwrap();
        let staging = staging_candidates(&root).unwrap().remove(0);
        std::fs::create_dir_all(staging.join("moved-dir")).unwrap();
        std::fs::write(staging.join(STAGING_MARKER), b"").unwrap();
        std::fs::write(staging.join("moved"), b"2").unwrap();
        make_tree_case_sensitive(&root).unwrap();
        assert_eq!(std::fs::read(root.join("stayed")).unwrap(), b"1");
        assert_eq!(std::fs::read(root.join("moved")).unwrap(), b"2");
        assert!(root.join("moved-dir").is_dir());
        assert!(!root.join(STAGING_MARKER).exists());
        assert!(is_case_sensitive(&root.join("moved-dir")).unwrap());
        no_staging_left(t.path());
    }

    /// Moves up to `most` entries of `dir` to a staging directory of its, as a
    /// run that was cut off leaves them.
    fn cut_off(dir: &Path, most: usize) -> PathBuf {
        let staging = staging_candidates(dir).unwrap().remove(0);
        std::fs::create_dir(&staging).unwrap();
        std::fs::write(staging.join(STAGING_MARKER), b"").unwrap();
        for name in entry_names(dir).unwrap().iter().take(most) {
            move_no_replace(&dir.join(name), &staging.join(name)).unwrap();
        }
        staging
    }

    /// A share that is left as it is gets back what an earlier, interrupted run
    /// moved out of it, at the top and below, and stays as it is otherwise.
    #[test]
    fn a_directory_left_as_it_is_gets_its_entries_back() {
        // Cut off at the top: nothing is case-sensitive yet.
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        assert_eq!(put_back_interrupted(&root).dirs, 0);
        cut_off(&root, 1);
        let done = put_back_interrupted(&root);
        assert_eq!((done.dirs, done.notices.len()), (1, 0));
        assert_tree(&root);
        for dir in [&root, &root.join("sub"), &root.join("sub").join("deep")] {
            assert!(!is_case_sensitive(dir).unwrap(), "{}", dir.display());
        }
        no_staging_left(t.path());

        // Cut off below: what is above is case-sensitive by then.
        for dir in [&root, &root.join("sub")] {
            ensure_case_sensitive(dir).unwrap();
        }
        let deep = root.join("sub").join("deep");
        cut_off(&deep, 9);
        // Not ours, whatever it is called.
        let lookalike = root.join(format!("{STAGING_PREFIX}sub-3"));
        std::fs::create_dir(&lookalike).unwrap();
        let done = put_back_interrupted(&root);
        assert_eq!((done.dirs, done.notices.len()), (1, 0));
        assert_tree(&root);
        assert!(lookalike.is_dir() && !is_case_sensitive(&deep).unwrap());
        no_staging_left(&root.join("sub"));
        assert_eq!(put_back_interrupted(&root).dirs, 0);
    }

    /// What can't be moved back stays whole in one place, and the notice names it.
    #[test]
    fn entries_in_use_are_named_and_stop_nothing() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        let staging = cut_off(&root, 9);
        let held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(staging.join("a.txt"))
            .unwrap();
        let done = put_back_interrupted(&root);
        assert_eq!((done.dirs, done.notices.len()), (0, 1));
        let said = &done.notices[0];
        for part in [root.display().to_string(), staging.display().to_string()] {
            assert!(said.contains(&part), "{said}");
        }
        assert_tree(&staging);
        drop(held);
        assert_eq!(put_back_interrupted(&root).dirs, 1);
        assert_tree(&root);
        no_staging_left(t.path());
    }

    /// A directory that never was case-sensitive is not walked at every start,
    /// however large it is.
    #[test]
    fn a_tree_that_was_never_changed_is_not_walked() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        // Found only by looking below, where no run can have been.
        let below = cut_off(&root.join("sub"), 1);
        assert_eq!(put_back_interrupted(&root).dirs, 0);
        assert!(below.is_dir());
    }

    #[test]
    fn lookalike_directory_without_marker_is_left_alone() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        let lookalike = staging_candidates(&root).unwrap().remove(0);
        std::fs::create_dir(&lookalike).unwrap();
        std::fs::write(lookalike.join("mine"), b"user data").unwrap();
        make_tree_case_sensitive(&root).unwrap();
        // Forced through the emptying path with the first name taken.
        std::fs::create_dir(root.join("full")).unwrap();
        std::fs::write(root.join("full").join("f"), b"f").unwrap();
        let taken = staging_candidates(&root.join("full")).unwrap().remove(0);
        std::fs::create_dir(&taken).unwrap();
        set_case_sensitive_by_emptying(&root.join("full")).unwrap();
        assert!(
            taken.is_dir() && std::fs::read_dir(&taken).unwrap().next().is_none(),
            "empty lookalike changed"
        );
        assert_eq!(std::fs::read(root.join("full").join("f")).unwrap(), b"f");
        assert_eq!(std::fs::read(lookalike.join("mine")).unwrap(), b"user data");
        assert!(!root.join("mine").exists());
        assert_tree(&root);
    }

    /// A file held open without FILE_SHARE_DELETE cannot be moved: the call
    /// fails naming it, and the directory is exactly as it was.
    #[test]
    fn entry_in_use_fails_and_changes_nothing() {
        let t = tempfile::tempdir().unwrap();
        let root = t.path().join("share");
        tree(&root);
        for i in 0..5 {
            std::fs::write(root.join(format!("f{i}")), b"f").unwrap();
        }
        let _held = std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(root.join("f2"))
            .unwrap();
        let e = set_case_sensitive_by_emptying(&root).unwrap_err();
        assert!(e.to_string().contains("f2"), "{e}");
        assert!(!is_case_sensitive(&root).unwrap());
        assert_tree(&root);
        for i in 0..5 {
            assert!(root.join(format!("f{i}")).is_file(), "f{i} missing");
        }
        no_staging_left(t.path());
    }
}
