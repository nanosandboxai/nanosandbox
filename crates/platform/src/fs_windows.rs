//! Windows file primitives: `FILE_FLAG_OPEN_REPARSE_POINT` and
//! `MoveFileExW` with a bounded retry while the target is in use.

use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io;
use std::os::windows::ffi::OsStrExt;
use std::os::windows::fs::OpenOptionsExt;
use std::path::Path;
use std::time::{Duration, Instant};

use std::os::windows::io::AsRawHandle;
use windows_sys::Win32::Foundation::{
    GetLastError, ERROR_ACCESS_DENIED, ERROR_LOCK_VIOLATION, ERROR_SHARING_VIOLATION, HANDLE,
};
use windows_sys::Win32::Storage::FileSystem::{
    FileAttributeTagInfo, FileIdInfo, FileRenameInfo, GetFileAttributesW,
    GetFileInformationByHandleEx, MoveFileExW, SetFileInformationByHandle, DELETE,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, FILE_RENAME_INFO, INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING,
    MOVEFILE_WRITE_THROUGH,
};

/// `IO_REPARSE_TAG_MOUNT_POINT` (junctions, volume mount points) and
/// `IO_REPARSE_TAG_SYMLINK` from `winnt.h`; defined here so the crate does
/// not pull in the whole `Win32_System_SystemServices` feature.
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
const IO_REPARSE_TAG_AF_UNIX: u32 = 0x8000_0023;
/// The name-surrogate bit (`IsReparseTagNameSurrogate`): the reparse point
/// stands for another named entity, i.e. it is a link of some kind.
const REPARSE_TAG_NAME_SURROGATE: u32 = 0x2000_0000;

/// How long [`replace_file`] keeps retrying a target that is in use.
const REPLACE_RETRY: Duration = Duration::from_millis(1000);
const REPLACE_FIRST_STEP: Duration = Duration::from_millis(10);
const REPLACE_MAX_STEP: Duration = Duration::from_millis(200);

/// Whether a reparse tag is a link: a symlink, a junction / mount point, or
/// any other name surrogate. Cloud placeholders (OneDrive), dedup and WOF
/// compressed files are not.
fn is_link_tag(tag: u32) -> bool {
    tag == IO_REPARSE_TAG_SYMLINK
        || tag == IO_REPARSE_TAG_MOUNT_POINT
        || tag & REPARSE_TAG_NAME_SURROGATE != 0
}

fn raw(f: &File) -> HANDLE {
    f.as_raw_handle() as HANDLE
}

/// Reparse tag of the opened handle (`FileAttributeTagInfo`), `None` when
/// it is not a reparse point.
fn reparse_tag(f: &File) -> io::Result<Option<u32>> {
    // SAFETY: plain data; all-zero is valid.
    let mut info: FILE_ATTRIBUTE_TAG_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; `info` is writable for the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            raw(f),
            FileAttributeTagInfo,
            (&mut info as *mut FILE_ATTRIBUTE_TAG_INFO).cast(),
            std::mem::size_of::<FILE_ATTRIBUTE_TAG_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT != 0).then_some(info.ReparseTag))
}

/// Whether the opened entry itself (`FILE_FLAG_OPEN_REPARSE_POINT`) is a link
/// ([`is_link_tag`]).
pub(crate) fn is_link(f: &File) -> io::Result<bool> {
    Ok(reparse_tag(f)?.is_some_and(is_link_tag))
}

/// Whether the opened entry itself is a socket file, which nothing can be read from.
pub(crate) fn is_socket(f: &File) -> io::Result<bool> {
    Ok(reparse_tag(f)? == Some(IO_REPARSE_TAG_AF_UNIX))
}

/// (64-bit volume serial, 128-bit file id) from `FileIdInfo`: what
/// identifies a file on Windows, ReFS included (whose ids do not fit the
/// 64-bit `nFileIndex`). There is no fallback: a filesystem that does not
/// serve `FileIdInfo` (some FAT / exFAT volumes, network shares) gives the
/// error, and the caller treats it like any other I/O error.
pub fn file_id(f: &File) -> io::Result<(u64, [u8; 16])> {
    // SAFETY: plain data; all-zero is valid.
    let mut info: FILE_ID_INFO = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; `info` is writable for the size passed.
    let ok = unsafe {
        GetFileInformationByHandleEx(
            raw(f),
            FileIdInfo,
            (&mut info as *mut FILE_ID_INFO).cast(),
            std::mem::size_of::<FILE_ID_INFO>() as u32,
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((info.VolumeSerialNumber, info.FileId.Identifier))
}

/// [`file_id`] of `path`, a directory included: opened for its attributes
/// only (`FILE_READ_ATTRIBUTES`, `BACKUP_SEMANTICS`), sharing everything,
/// links followed.
pub fn path_file_id(path: &Path) -> io::Result<(u64, [u8; 16])> {
    /// `FILE_READ_ATTRIBUTES` from `winnt.h`.
    const FILE_READ_ATTRIBUTES: u32 = 0x0080;
    let f = OpenOptions::new()
        .access_mode(FILE_READ_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    file_id(&f).map_err(|e| {
        io::Error::new(
            e.kind(),
            format!("cannot read the file id of {}: {e}", path.display()),
        )
    })
}

/// `Err` for an NT status that is an error.
fn nt(status: i32) -> io::Result<()> {
    use windows_sys::Win32::Foundation::RtlNtStatusToDosError;
    if status >= 0 {
        return Ok(());
    }
    // SAFETY: takes any status.
    let code = unsafe { RtlNtStatusToDosError(status) };
    Err(io::Error::from_raw_os_error(code as i32))
}

/// Store in the open file `f` (`FILE_WRITE_EA`) whether its owner may run it, as
/// WSL and the runtime's share do ([`crate::lx`]).
pub fn set_executable(f: &File, executable: bool) -> io::Result<()> {
    use windows_sys::Wdk::Storage::FileSystem::NtSetEaFile;
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    let entry = crate::lx::ea_entry(crate::lx::MODE, &crate::lx::mode(executable));
    let (list, len) = (crate::lx::words(&entry), entry.len() as u32);
    // SAFETY: plain data; all-zero is valid.
    let mut done: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; `list` holds `len` bytes, aligned to four.
    nt(unsafe { NtSetEaFile(raw(f), &mut done, list.as_ptr().cast(), len) })
}

/// Whether the owner of the open file `f` (`FILE_READ_EA`) may run it. `None`: it
/// has no mode, as a file Windows made.
pub fn executable(f: &File) -> io::Result<Option<bool>> {
    use windows_sys::Wdk::Storage::FileSystem::NtQueryEaFile;
    use windows_sys::Win32::Foundation::{
        STATUS_EAS_NOT_SUPPORTED, STATUS_INVALID_DEVICE_REQUEST, STATUS_NONEXISTENT_EA_ENTRY,
        STATUS_NOT_SUPPORTED, STATUS_NO_EAS_ON_FILE,
    };
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    let question = crate::lx::ea_question(crate::lx::MODE);
    let (ask, len) = (crate::lx::words(&question), question.len() as u32);
    let mut answer = [0u32; 16];
    // SAFETY: plain data; all-zero is valid.
    let mut done: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; both lists are aligned to four and as long as said.
    let status = unsafe {
        NtQueryEaFile(
            raw(f),
            &mut done,
            answer.as_mut_ptr().cast(),
            std::mem::size_of_val(&answer) as u32,
            false,
            ask.as_ptr().cast(),
            len,
            std::ptr::null(),
            true,
        )
    };
    // None on this file, or none on this volume (FAT, a network share).
    if matches!(
        status,
        STATUS_NO_EAS_ON_FILE
            | STATUS_NONEXISTENT_EA_ENTRY
            | STATUS_EAS_NOT_SUPPORTED
            | STATUS_NOT_SUPPORTED
            | STATUS_INVALID_DEVICE_REQUEST
    ) {
        return Ok(None);
    }
    nt(status)?;
    Ok(crate::lx::executable(&crate::lx::bytes(
        &answer,
        done.Information,
    )))
}

/// The reparse point of the open file `f`, as the file system keeps it.
pub fn reparse_point(f: &File) -> io::Result<Vec<u8>> {
    use windows_sys::Win32::System::Ioctl::FSCTL_GET_REPARSE_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let mut out = vec![0u8; crate::lx::REPARSE_MAX];
    let mut n = 0u32;
    // SAFETY: valid handle; `out` is writable for the length given.
    let ok = unsafe {
        DeviceIoControl(
            raw(f),
            FSCTL_GET_REPARSE_POINT,
            std::ptr::null(),
            0,
            out.as_mut_ptr().cast(),
            out.len() as u32,
            &mut n,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return Err(io::Error::last_os_error());
    }
    out.truncate(n as usize);
    Ok(out)
}

/// The names in the open folder `dir` that have extended attributes or are
/// reparse points, as its listing says: no file is opened. `None`: it has more
/// than `max` names.
pub fn names_with_more(
    dir: &File,
    max: usize,
) -> io::Result<Option<std::collections::HashSet<std::ffi::OsString>>> {
    use std::mem::offset_of;
    use std::os::windows::ffi::OsStringExt;
    use windows_sys::Win32::Foundation::ERROR_NO_MORE_FILES;
    use windows_sys::Win32::Storage::FileSystem::{
        FileIdBothDirectoryInfo, FileIdBothDirectoryRestartInfo, FILE_ID_BOTH_DIR_INFO as Entry,
    };
    // Aligned to eight, as the entries are.
    let mut buf = vec![0u64; 8 << 10];
    let len = std::mem::size_of_val(&buf[..]);
    let mut out = std::collections::HashSet::new();
    let mut class = FileIdBothDirectoryRestartInfo;
    let mut names = 0;
    loop {
        // SAFETY: valid handle; `buf` is writable for the size passed.
        let ok = unsafe {
            GetFileInformationByHandleEx(raw(dir), class, buf.as_mut_ptr().cast(), len as u32)
        };
        class = FileIdBothDirectoryInfo;
        if ok == 0 {
            let e = io::Error::last_os_error();
            return match e.raw_os_error() {
                Some(c) if c == ERROR_NO_MORE_FILES as i32 => Ok(Some(out)),
                _ => Err(e),
            };
        }
        // SAFETY: the same bytes, any value of which is a `u8`.
        let bytes = unsafe { std::slice::from_raw_parts(buf.as_ptr().cast::<u8>(), len) };
        let mut at = 0;
        loop {
            let word = |field: usize| {
                let b = bytes.get(at + field..at + field + 4);
                b.map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
            };
            let more = word(offset_of!(Entry, EaSize)) != 0
                || word(offset_of!(Entry, FileAttributes)) & FILE_ATTRIBUTE_REPARSE_POINT != 0;
            let name = at + offset_of!(Entry, FileName);
            let chars = word(offset_of!(Entry, FileNameLength)) as usize;
            if let (true, Some(name)) = (more, bytes.get(name..name + chars)) {
                let wide: Vec<u16> = name
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|c| u16::from_le_bytes(*c))
                    .collect();
                out.insert(std::ffi::OsString::from_wide(&wide));
            }
            names += 1;
            if names > max {
                return Ok(None);
            }
            match word(offset_of!(Entry, NextEntryOffset)) as usize {
                0 => break,
                next => at += next,
            }
        }
    }
}

/// Make the new, empty file `f`, open for writing, a link to `target` that the
/// guest follows, as the share makes one where Windows' own is not allowed.
pub fn make_link(f: &File, target: &[u8]) -> io::Result<()> {
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
    use windows_sys::Win32::System::IO::DeviceIoControl;
    let point = crate::lx::link(target).ok_or(io::ErrorKind::InvalidFilename)?;
    let mut n = 0u32;
    // SAFETY: valid handle; `point` is readable for the length given.
    let ok = unsafe {
        DeviceIoControl(
            raw(f),
            FSCTL_SET_REPARSE_POINT,
            point.as_ptr().cast(),
            point.len() as u32,
            std::ptr::null_mut(),
            0,
            &mut n,
            std::ptr::null_mut(),
        )
    };
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// See [`crate::fs::make_case_sensitive`].
pub fn make_case_sensitive(path: &Path) -> io::Result<()> {
    use windows_sys::Win32::Storage::FileSystem::{
        FileCaseSensitiveInfo, SetFileInformationByHandle, FILE_CASE_SENSITIVE_INFO,
        FILE_GENERIC_READ, FILE_WRITE_ATTRIBUTES,
    };
    /// `FILE_CS_FLAG_CASE_SENSITIVE_DIR` from `winnt.h`.
    const CASE_SENSITIVE_DIR: u32 = 1;
    let f = OpenOptions::new()
        .access_mode(FILE_GENERIC_READ | FILE_WRITE_ATTRIBUTES)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let info = FILE_CASE_SENSITIVE_INFO {
        Flags: CASE_SENSITIVE_DIR,
    };
    // SAFETY: valid handle; `info` is readable for the size passed.
    let ok = unsafe {
        SetFileInformationByHandle(
            raw(&f),
            FileCaseSensitiveInfo,
            (&raw const info).cast(),
            std::mem::size_of::<FILE_CASE_SENSITIVE_INFO>() as u32,
        )
    };
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Opens `path` without following a link at its last component.
///
/// The entry is first opened itself (`FILE_FLAG_OPEN_REPARSE_POINT`) and
/// its reparse tag read. A link tag ([`is_link_tag`]) is refused. Any
/// other reparse point (a OneDrive/cloud placeholder, a dedup or a WOF
/// compressed file) is opened again normally, so its filter driver serves
/// the data; the reopen must be the same file (volume serial and file
/// index), else the entry was swapped meanwhile and it is refused too.
///
/// A non-link reparse point whose tag no driver handles cannot be opened
/// normally (Windows fails the open); it is then an error naming the path
/// and the tag, not a link refusal. It is never returned as the raw
/// reparse-point handle, whose reads would not give the file's content.
pub fn open_nofollow(path: &Path) -> io::Result<File> {
    // OPEN_REPARSE_POINT opens a link itself instead of its target;
    // BACKUP_SEMANTICS lets that work for directory links (junctions).
    let entry = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)?;
    let Some(tag) = reparse_tag(&entry)? else {
        return Ok(entry);
    };
    if is_link_tag(tag) {
        return Err(crate::fs::refused_link(path));
    }
    let data = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS)
        .open(path)
        .map_err(|e| {
            io::Error::new(
                e.kind(),
                format!(
                    "cannot open {}: it is a reparse point (tag {tag:#010x}) that is not \
                     a link, and no driver here serves its content: {e}",
                    path.display()
                ),
            )
        })?;
    if file_id(&data)? != file_id(&entry)? {
        return Err(crate::fs::refused_link(path));
    }
    Ok(data)
}

pub fn replace_file(tmp: &Path, dst: &Path) -> io::Result<()> {
    let from = verbatim(tmp)?;
    let to = verbatim(dst)?;
    let deadline = Instant::now() + REPLACE_RETRY;
    let mut step = REPLACE_FIRST_STEP;
    loop {
        // SAFETY: both are NUL-terminated wide strings that outlive the call.
        let ok = unsafe {
            MoveFileExW(
                from.as_ptr(),
                to.as_ptr(),
                MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
            )
        };
        if ok != 0 {
            return Ok(());
        }
        // SAFETY: no preconditions; read right after the failed call.
        let err = unsafe { GetLastError() };
        if err == ERROR_ACCESS_DENIED {
            if let Some(why) = never_writable(&to) {
                return Err(io::Error::new(
                    if why == "a directory" {
                        io::ErrorKind::IsADirectory
                    } else {
                        io::ErrorKind::PermissionDenied
                    },
                    format!(
                        "could not replace {}: it is {why}; the new content is still in {}",
                        dst.display(),
                        tmp.display()
                    ),
                ));
            }
        }
        let in_use = matches!(
            err,
            ERROR_SHARING_VIOLATION | ERROR_ACCESS_DENIED | ERROR_LOCK_VIOLATION
        );
        if !in_use {
            return Err(io::Error::from_raw_os_error(err as i32));
        }
        let now = Instant::now();
        if now >= deadline {
            let os = io::Error::from_raw_os_error(err as i32);
            return Err(io::Error::new(
                io::ErrorKind::ResourceBusy,
                format!(
                    "could not replace {}: it is in use by another program ({os}); \
                     the new content is still in {}",
                    dst.display(),
                    tmp.display()
                ),
            ));
        }
        std::thread::sleep(step.min(deadline - now));
        step = (step * 2).min(REPLACE_MAX_STEP);
    }
}

pub fn take_file(from: &Path, to: &Path) -> io::Result<()> {
    // Shared with nobody: fails while another one has it open to move it, and
    // nobody else can open it until it is moved.
    let file = OpenOptions::new()
        .access_mode(DELETE)
        .share_mode(0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(from)?;
    rename_open(&file, to)
}

/// Rename the file open in `file` (with `DELETE` access) to `to`, where there is
/// none.
fn rename_open(file: &File, to: &Path) -> io::Result<()> {
    let to = verbatim(to)?;
    let size = std::mem::offset_of!(FILE_RENAME_INFO, FileName) + to.len() * 2;
    // All zero: nothing is replaced, and the name is a whole path. (u64: aligned.)
    let mut buf = vec![0u64; size.div_ceil(8)];
    let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buf` is aligned for the struct and has room for it with the name and
    // its NUL; the handle is valid.
    let ok = unsafe {
        (&raw mut (*info).FileNameLength).write(((to.len() - 1) * 2) as u32);
        (&raw mut (*info).FileName)
            .cast::<u16>()
            .copy_from_nonoverlapping(to.as_ptr(), to.len());
        SetFileInformationByHandle(raw(file), FileRenameInfo, info.cast(), size as u32)
    };
    match ok {
        0 => Err(io::Error::last_os_error()),
        _ => Ok(()),
    }
}

/// Why `dst` (a NUL-terminated wide path) can never be replaced by
/// retrying: it is read-only or a directory. `None` if neither (or its
/// attributes cannot be read), so the caller keeps retrying.
fn never_writable(dst: &[u16]) -> Option<&'static str> {
    // SAFETY: NUL-terminated wide string that outlives the call.
    let attrs = unsafe { GetFileAttributesW(dst.as_ptr()) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        None
    } else if attrs & FILE_ATTRIBUTE_DIRECTORY != 0 {
        Some("a directory")
    } else if attrs & FILE_ATTRIBUTE_READONLY != 0 {
        Some("read-only")
    } else {
        None
    }
}

/// NUL-terminated `\\?\` form of `path`, made absolute and normalised
/// first, so paths over `MAX_PATH` work without long-path opt-in. A path
/// that is already `\\?\` is not normalised by Windows: its `/` separators
/// and `.` / `..` components are resolved here (see [`normalise_verbatim`]).
pub(crate) fn verbatim(path: &Path) -> io::Result<Vec<u16>> {
    if let Some(fixed) = path.to_str().and_then(normalise_verbatim) {
        return Ok(OsString::from(fixed).encode_wide().chain(Some(0)).collect());
    }
    let abs = std::path::absolute(path)?;
    let wide: Vec<u16> = abs.as_os_str().encode_wide().collect();
    let s = OsString::from(r"\\?\");
    let unc = OsString::from(r"\\?\UNC\");
    let starts = |p: &str| {
        let p: Vec<u16> = p.encode_utf16().collect();
        wide.starts_with(&p)
    };
    let mut out: Vec<u16> = if starts(r"\\?\") || starts(r"\\.\") {
        wide.clone()
    } else if starts(r"\\") {
        unc.encode_wide().chain(wide[2..].iter().copied()).collect()
    } else {
        s.encode_wide().chain(wide.iter().copied()).collect()
    };
    out.push(0);
    Ok(out)
}

/// A `\\?\` path (`\\?\C:\…`, `\\?\UNC\server\share\…`) with `/` taken as
/// `\` and `.` / `..` components resolved lexically (`..` never climbs above
/// the drive or share), or `None` when `s` is not such a path or needs
/// nothing. Component names are otherwise kept exactly (a trailing dot or
/// space stays: the verbatim namespace allows them).
fn normalise_verbatim(s: &str) -> Option<String> {
    let (prefix, rest, roots) = if let Some(r) = s.strip_prefix(r"\\?\UNC\") {
        (r"\\?\UNC\", r, 2)
    } else {
        (r"\\?\", s.strip_prefix(r"\\?\")?, 1)
    };
    let needs = rest.contains('/') || rest.split(['\\', '/']).any(|c| c == "." || c == "..");
    if !needs {
        return None;
    }
    let mut parts = rest.split(['\\', '/']);
    let root: Vec<&str> = parts.by_ref().take(roots).collect();
    let mut kept: Vec<&str> = Vec::new();
    for c in parts {
        match c {
            "" | "." => {}
            ".." => {
                kept.pop();
            }
            name => kept.push(name),
        }
    }
    let mut out = format!("{prefix}{}", root.join(r"\"));
    if kept.is_empty() {
        out.push('\\');
    }
    for c in kept {
        out.push('\\');
        out.push_str(c);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Why there is a [`take_file`]: of two renames that have both opened the file
    /// the second takes it from where the first one put it.
    #[test]
    fn a_file_that_another_one_is_moving_is_not_taken() {
        let dir = tempfile::tempdir().unwrap();
        let [spare, first, second] = ["spare", "first", "second"].map(|n| dir.path().join(n));
        // A rename (`MoveFileExW`) in the middle: it has opened the file.
        let moving = |path: &Path| {
            OpenOptions::new()
                .access_mode(DELETE)
                .share_mode(7)
                .open(path)
                .unwrap()
        };
        std::fs::write(&spare, "x").unwrap();
        let other = moving(&spare);
        std::fs::rename(&spare, &first).unwrap();
        assert!(first.exists());
        rename_open(&other, &second).unwrap();
        drop(other);
        assert!(!first.exists() && second.exists(), "the premise is wrong");

        std::fs::rename(&second, &spare).unwrap();
        let other = moving(&spare);
        let refused = take_file(&spare, &first).unwrap_err();
        assert_eq!(refused.raw_os_error(), Some(ERROR_SHARING_VIOLATION as i32));
        rename_open(&other, &second).unwrap();
        drop(other);
        assert!(!first.exists() && second.exists());

        take_file(&second, &first).unwrap();
        assert!(first.exists() && !second.exists());
        // Nothing is replaced.
        std::fs::write(&spare, "y").unwrap();
        take_file(&spare, &first).unwrap_err();
        assert_eq!(std::fs::read_to_string(&first).unwrap(), "x");
    }

    #[test]
    fn verbatim_paths_are_normalised_too() {
        let v = |p: &str| text(&verbatim(Path::new(p)).unwrap());
        assert_eq!(v(r"\\?\C:/a/b"), r"\\?\C:\a\b");
        assert_eq!(v(r"\\?\C:\a\.\b\..\c"), r"\\?\C:\a\c");
        assert_eq!(v(r"\\?\C:\a\..\..\.."), r"\\?\C:\");
        assert_eq!(v(r"\\?\UNC\srv\share/x/../y"), r"\\?\UNC\srv\share\y");
        // Nothing to resolve: kept exactly, trailing dot included.
        assert_eq!(v(r"\\?\C:\a\name."), r"\\?\C:\a\name.");
        assert_eq!(v(r"\\.\pipe\x"), r"\\.\pipe\x");
        let long = format!(r"\\?\C:/{}/f", "s".repeat(300));
        assert_eq!(v(&long), format!(r"\\?\C:\{}\f", "s".repeat(300)));
    }

    fn text(w: &[u16]) -> String {
        String::from_utf16(&w[..w.len() - 1]).unwrap()
    }

    use std::io::Read;

    /// 256 KiB of compressible text.
    fn compressible() -> String {
        "nanosandbox test data ".repeat(256 * 1024 / 22)
    }

    fn entry_tag(path: &Path) -> Option<u32> {
        let entry = OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(path)
            .unwrap();
        reparse_tag(&entry).unwrap()
    }

    /// WOF compression (the `compact /EXE` mechanism) applied through
    /// `WofSetFileDataLocation`, which a normal user may call on a file it
    /// can write. The file is then WOF-backed (`IO_REPARSE_TAG_WOF`, not a
    /// link): `open_nofollow` must open it and read the real content.
    /// The WOF filter presents such a file as a normal file: even through
    /// `FILE_FLAG_OPEN_REPARSE_POINT` no reparse tag is seen (VM run,
    /// 2026-12-17), so the tag is logged, not asserted.
    #[test]
    fn open_nofollow_reads_a_wof_compressed_file() {
        use windows_sys::Win32::Foundation::FALSE;
        use windows_sys::Win32::Storage::FileSystem::{
            WofIsExternalFile, WofSetFileDataLocation, FILE_PROVIDER_COMPRESSION_LZX,
            FILE_PROVIDER_COMPRESSION_XPRESS4K, WOF_PROVIDER_FILE,
        };
        use windows_sys::Win32::System::Ioctl::FILE_PROVIDER_EXTERNAL_INFO_V1;
        const FILE_SHARE_READ: u32 = 1;

        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("compressed.txt");
        let content = compressible();
        std::fs::write(&f, &content).unwrap();
        let mut results = Vec::new();
        for algorithm in [
            FILE_PROVIDER_COMPRESSION_XPRESS4K,
            FILE_PROVIDER_COMPRESSION_LZX,
        ] {
            let h = OpenOptions::new()
                .read(true)
                .share_mode(FILE_SHARE_READ)
                .open(&f)
                .unwrap();
            let info = FILE_PROVIDER_EXTERNAL_INFO_V1 {
                Version: 1,
                Algorithm: algorithm,
                Flags: 0,
            };
            // SAFETY: valid handle; `info` is a V1 struct of the size passed.
            let hr = unsafe {
                WofSetFileDataLocation(
                    raw(&h),
                    WOF_PROVIDER_FILE,
                    (&info as *const FILE_PROVIDER_EXTERNAL_INFO_V1).cast(),
                    std::mem::size_of::<FILE_PROVIDER_EXTERNAL_INFO_V1>() as u32,
                )
            };
            results.push(format!(
                "algorithm {algorithm}: HRESULT {:#010x}",
                hr as u32
            ));
            if hr >= 0 {
                break;
            }
        }
        let wide: Vec<u16> = f.as_os_str().encode_wide().chain([0]).collect();
        let mut external = FALSE;
        let mut provider = 0u32;
        // SAFETY: NUL-terminated path; optional outputs are null.
        let hr = unsafe {
            WofIsExternalFile(
                wide.as_ptr(),
                &mut external,
                &mut provider,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        assert!(
            hr >= 0 && external != FALSE && provider == WOF_PROVIDER_FILE,
            "WOF compression did not apply: {results:?}; WofIsExternalFile {:#010x} \
             external={external} provider={provider}",
            hr as u32
        );
        eprintln!(
            "WOF file: tag seen through OPEN_REPARSE_POINT = {:?}",
            entry_tag(&f)
        );
        let mut read = String::new();
        open_nofollow(&f)
            .expect("a WOF file is not a link")
            .read_to_string(&mut read)
            .unwrap();
        assert_eq!(read, content);
    }

    /// A reparse point with a third-party, non-name-surrogate tag set with
    /// `FSCTL_SET_REPARSE_POINT` (needs only write access). It is not a link,
    /// so it must not be refused as one; no driver handles the tag, so the
    /// normal open fails and `open_nofollow` reports that clearly.
    #[test]
    fn open_nofollow_reports_an_unhandled_non_link_reparse_point() {
        use windows_sys::Win32::System::Ioctl::FSCTL_SET_REPARSE_POINT;
        use windows_sys::Win32::System::IO::DeviceIoControl;
        // Third-party tag: Microsoft bit (31) and name-surrogate bit (29) clear.
        const TEST_TAG: u32 = 0x0000_7E57;
        const TEST_GUID: [u8; 16] = *b"nanosb-test-tag!";

        let dir = tempfile::tempdir().unwrap();
        let f = dir.path().join("tagged.bin");
        std::fs::write(&f, b"payload").unwrap();
        let data = b"nanosb12";
        let mut buf = Vec::new();
        buf.extend_from_slice(&TEST_TAG.to_le_bytes());
        buf.extend_from_slice(&(data.len() as u16).to_le_bytes());
        buf.extend_from_slice(&0u16.to_le_bytes());
        buf.extend_from_slice(&TEST_GUID);
        buf.extend_from_slice(data);
        let h = OpenOptions::new()
            .read(true)
            .write(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT | FILE_FLAG_BACKUP_SEMANTICS)
            .open(&f)
            .unwrap();
        let mut returned = 0u32;
        // SAFETY: valid handle; `buf` is a REPARSE_GUID_DATA_BUFFER of its length.
        let ok = unsafe {
            DeviceIoControl(
                raw(&h),
                FSCTL_SET_REPARSE_POINT,
                buf.as_ptr().cast(),
                buf.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        assert!(
            ok != 0,
            "FSCTL_SET_REPARSE_POINT: {}",
            io::Error::last_os_error()
        );
        drop(h);
        assert_eq!(entry_tag(&f), Some(TEST_TAG));
        assert!(!is_link_tag(TEST_TAG));

        let err = open_nofollow(&f).expect_err("no driver serves this tag");
        assert_ne!(err.kind(), io::ErrorKind::InvalidInput, "not a link: {err}");
        let msg = err.to_string();
        assert!(msg.contains(&f.display().to_string()), "{msg}");
        assert!(msg.contains("reparse point"), "{msg}");
        assert!(msg.contains("0x00007e57"), "{msg}");
        // Nor does a walk beneath a folder take it for a link.
        let beneath = crate::beneath::Dir::open(dir.path()).unwrap();
        let kind = beneath.kind("tagged.bin").unwrap();
        assert_eq!(kind, crate::beneath::Kind::File { exec: false });
        let said = beneath.file("tagged.bin").unwrap_err().to_string();
        assert!(said.contains("0x00007e57"), "{said}");
    }

    #[test]
    fn link_tags() {
        assert!(is_link_tag(IO_REPARSE_TAG_SYMLINK));
        assert!(is_link_tag(IO_REPARSE_TAG_MOUNT_POINT));
        // Any tag with the name-surrogate bit is a link.
        assert!(is_link_tag(0xA000_001D)); // IO_REPARSE_TAG_LX_SYMLINK
        assert!(is_link_tag(0x0000_1234 | REPARSE_TAG_NAME_SURROGATE));
        // IO_REPARSE_TAG_AF_UNIX (a socket file) is not a name surrogate.
        assert!(!is_link_tag(0x8000_0023));
        // Not links: WOF, dedup, OneDrive/cloud, AppExecLink.
        assert!(!is_link_tag(0x8000_0017)); // IO_REPARSE_TAG_WOF
        assert!(!is_link_tag(0x8000_0013)); // IO_REPARSE_TAG_DEDUP
        assert!(!is_link_tag(0x9000_001A)); // IO_REPARSE_TAG_CLOUD
        assert!(!is_link_tag(0x9000_601A)); // IO_REPARSE_TAG_CLOUD_6
        assert!(!is_link_tag(0x8000_001B)); // IO_REPARSE_TAG_APPEXECLINK
    }

    #[test]
    fn verbatim_forms() {
        assert_eq!(
            text(&verbatim(Path::new(r"C:\a b\é")).unwrap()),
            r"\\?\C:\a b\é"
        );
        assert_eq!(
            text(&verbatim(Path::new(r"C:/a/./b/../c")).unwrap()),
            r"\\?\C:\a\c"
        );
        assert_eq!(
            text(&verbatim(Path::new(r"\\server\share\x")).unwrap()),
            r"\\?\UNC\server\share\x"
        );
        assert_eq!(
            text(&verbatim(Path::new(r"\\?\C:\x")).unwrap()),
            r"\\?\C:\x"
        );
        let rel = text(&verbatim(Path::new("rel.txt")).unwrap());
        assert!(
            rel.starts_with(r"\\?\") && rel.ends_with(r"\rel.txt"),
            "{rel}"
        );
    }
}
