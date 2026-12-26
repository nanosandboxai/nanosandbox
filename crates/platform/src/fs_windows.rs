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
    FileAttributeTagInfo, FileIdInfo, GetFileAttributesW, GetFileInformationByHandleEx,
    MoveFileExW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_READONLY, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_ATTRIBUTE_TAG_INFO, FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT,
    FILE_ID_INFO, INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH,
};

/// `IO_REPARSE_TAG_MOUNT_POINT` (junctions, volume mount points) and
/// `IO_REPARSE_TAG_SYMLINK` from `winnt.h`; defined here so the crate does
/// not pull in the whole `Win32_System_SystemServices` feature.
const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;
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

/// The extended attribute WSL and the runtime's share keep a file's mode in.
const LX_MODE: &[u8] = b"$LXMOD";

/// `name` = `value` as the one entry of a `FILE_FULL_EA_INFORMATION` list:
/// next entry (none), flags, the lengths of the name and the value, the name
/// with a NUL, the value. In words: the kernel wants it aligned to four bytes.
fn ea_entry(name: &[u8], value: &[u8]) -> (Vec<u32>, usize) {
    let mut bytes = vec![0u8; 5];
    bytes.push(name.len() as u8);
    bytes.extend((value.len() as u16).to_le_bytes());
    bytes.extend(name);
    bytes.push(0);
    bytes.extend(value);
    let len = bytes.len();
    bytes.resize(len.next_multiple_of(4), 0);
    let words = bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|w| u32::from_ne_bytes(*w))
        .collect();
    (words, len)
}

/// See [`crate::fs::set_guest_mode`].
pub fn set_guest_mode(path: &Path, mode: u32) -> io::Result<()> {
    use windows_sys::Wdk::Storage::FileSystem::NtSetEaFile;
    use windows_sys::Win32::Foundation::RtlNtStatusToDosError;
    use windows_sys::Win32::Storage::FileSystem::FILE_WRITE_EA;
    use windows_sys::Win32::System::IO::IO_STATUS_BLOCK;
    let f = OpenOptions::new()
        .access_mode(FILE_WRITE_EA)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
        .open(path)?;
    let (entry, len) = ea_entry(LX_MODE, &mode.to_le_bytes());
    // SAFETY: plain data; all-zero is valid.
    let mut done: IO_STATUS_BLOCK = unsafe { std::mem::zeroed() };
    // SAFETY: valid handle; `entry` holds `len` bytes, aligned to four.
    let status = unsafe { NtSetEaFile(raw(&f), &mut done, entry.as_ptr().cast(), len as u32) };
    if status < 0 {
        // SAFETY: takes any status.
        let code = unsafe { RtlNtStatusToDosError(status) };
        return Err(io::Error::from_raw_os_error(code as i32));
    }
    Ok(())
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

    #[test]
    fn a_guest_mode_is_one_ea_entry_and_is_taken_by_the_volume() {
        let (words, len) = ea_entry(LX_MODE, &0o100_755u32.to_le_bytes());
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
        assert_eq!(&bytes[..len], b"\0\0\0\0\0\x06\x04\0$LXMOD\0\xed\x81\0\0");
        let tmp = tempfile::tempdir().unwrap();
        let file = tmp.path().join("run.sh");
        std::fs::write(&file, "x").unwrap();
        set_guest_mode(&file, 0o100_755).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"x");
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
