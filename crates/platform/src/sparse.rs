//! Sparse files: disk images whose unwritten blocks take no host space.
//!
//! A file extended with `set_len` is sparse on Unix file systems and on
//! APFS. NTFS leaves unwritten ranges unallocated only if the file carries
//! the sparse attribute, so [`mark_sparse`] sets it on Windows (best effort:
//! without sparse support the file is still correct, just fully allocated).
//!
//! [`data_ranges`] lists the ranges that hold data (`SEEK_DATA`/`SEEK_HOLE`
//! on Unix, `FSCTL_QUERY_ALLOCATED_RANGES` on Windows) and [`copy_sparse`]
//! copies only those, so copying a 16 GiB image with 200 MiB of data moves
//! 200 MiB and the copy stays sparse. Where the file system can clone a file
//! (APFS, Btrfs, XFS with reflinks) the copy is a clone.

use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::Path;

/// Mark `file` sparse where the file system needs it (NTFS); a no-op
/// elsewhere.
#[cfg(windows)]
pub fn mark_sparse(file: &File) {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::System::Ioctl::FSCTL_SET_SPARSE;
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let mut returned: u32 = 0;
    // SAFETY: the handle is a valid open file handle owned by `file` for the
    // duration of the call; no input/output buffers are passed (a null input
    // buffer means "set sparse").
    unsafe {
        DeviceIoControl(
            file.as_raw_handle() as _,
            FSCTL_SET_SPARSE,
            std::ptr::null(),
            0,
            std::ptr::null_mut(),
            0,
            &mut returned,
            std::ptr::null_mut(),
        );
    }
}

/// Mark `file` sparse where the file system needs it (NTFS); a no-op
/// elsewhere.
#[cfg(not(windows))]
pub fn mark_sparse(_file: &File) {}

/// The bytes a file takes on the disk; `meta` is its own. Less than its size
/// when it has holes.
#[cfg(unix)]
pub fn allocated(_path: &Path, meta: &std::fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.blocks().saturating_mul(512)
}

/// The bytes a file takes on the disk; `meta` is its own. Less than its size
/// when it has holes.
#[cfg(not(unix))]
pub fn allocated(path: &Path, meta: &std::fs::Metadata) -> u64 {
    /// Only disk images have holes here: no other file is opened for it.
    const SMALL: u64 = 64 << 20;
    match meta.len() {
        len if len < SMALL => len,
        len => data_bytes(path).unwrap_or(len),
    }
}

#[cfg(windows)]
fn allocated_ranges(file: &File, len: u64) -> io::Result<Vec<(u64, u64)>> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::ERROR_MORE_DATA;
    use windows_sys::Win32::System::Ioctl::{
        FILE_ALLOCATED_RANGE_BUFFER, FSCTL_QUERY_ALLOCATED_RANGES,
    };
    use windows_sys::Win32::System::IO::DeviceIoControl;

    let mut out = Vec::new();
    let mut start = 0u64;
    let empty = FILE_ALLOCATED_RANGE_BUFFER {
        FileOffset: 0,
        Length: 0,
    };
    let mut buf = vec![empty; 512];
    while start < len {
        let query = FILE_ALLOCATED_RANGE_BUFFER {
            FileOffset: start as i64,
            Length: (len - start) as i64,
        };
        let mut returned = 0u32;
        // SAFETY: valid handle; `query` and `buf` outlive the call and the
        // sizes passed match them.
        let ok = unsafe {
            DeviceIoControl(
                file.as_raw_handle() as _,
                FSCTL_QUERY_ALLOCATED_RANGES,
                (&query as *const FILE_ALLOCATED_RANGE_BUFFER).cast(),
                std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>() as u32,
                buf.as_mut_ptr().cast(),
                (buf.len() * std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>()) as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
        };
        let more = if ok != 0 {
            false
        } else {
            let e = io::Error::last_os_error();
            if e.raw_os_error() != Some(ERROR_MORE_DATA as i32) {
                return Err(e);
            }
            true
        };
        let n = returned as usize / std::mem::size_of::<FILE_ALLOCATED_RANGE_BUFFER>();
        for r in &buf[..n] {
            out.push((r.FileOffset as u64, r.Length as u64));
        }
        match (more, out.last()) {
            (true, Some(&(o, l))) => start = o + l,
            _ => break,
        }
    }
    Ok(out)
}

#[cfg(unix)]
fn allocated_ranges(file: &File, len: u64) -> io::Result<Vec<(u64, u64)>> {
    use std::os::unix::io::AsRawFd;

    let fd = file.as_raw_fd();
    let seek = |offset: u64, whence: libc::c_int| -> io::Result<Option<u64>> {
        // SAFETY: `fd` is a valid open descriptor owned by `file` for the
        // duration of the call; lseek has no memory arguments.
        let r = unsafe { libc::lseek(fd, offset as libc::off_t, whence) };
        if r >= 0 {
            return Ok(Some(r as u64));
        }
        let e = io::Error::last_os_error();
        // ENXIO: no data (or hole) at or after `offset`.
        if e.raw_os_error() == Some(libc::ENXIO) {
            Ok(None)
        } else {
            Err(e)
        }
    };
    let mut out = Vec::new();
    let mut pos = 0u64;
    while pos < len {
        let start = match seek(pos, libc::SEEK_DATA) {
            Ok(Some(s)) => s,
            Ok(None) => break,
            // The file system cannot report holes: all of it is data.
            Err(e) if e.raw_os_error() == Some(libc::EINVAL) && out.is_empty() => {
                return Ok(vec![(0, len)]);
            }
            Err(e) => return Err(e),
        };
        if start >= len {
            break;
        }
        let end = seek(start, libc::SEEK_HOLE)?.unwrap_or(len).min(len);
        out.push((start, end - start));
        pos = end;
    }
    Ok(out)
}

/// The byte ranges `(offset, length)` of the file at `path` that hold data,
/// in order. Everything outside them reads as zeros.
pub fn data_ranges(path: &Path) -> io::Result<Vec<(u64, u64)>> {
    let f = File::open(path)?;
    let len = f.metadata()?.len();
    allocated_ranges(&f, len)
}

/// Total bytes in the data ranges of the file at `path`: the host space a
/// sparse image really uses.
pub fn data_bytes(path: &Path) -> io::Result<u64> {
    Ok(data_ranges(path)?.iter().map(|r| r.1).sum())
}

/// Clone `src` to the new file `dst` (APFS); `false` when the file system
/// cannot clone, so the caller copies instead.
#[cfg(target_os = "macos")]
fn try_clone(src: &Path, dst: &Path) -> io::Result<bool> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let s = CString::new(src.as_os_str().as_bytes())?;
    let d = CString::new(dst.as_os_str().as_bytes())?;
    // SAFETY: both pointers are valid NUL-terminated strings for the call.
    if unsafe { libc::clonefile(s.as_ptr(), d.as_ptr(), 0) } == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(libc::ENOTSUP) | Some(libc::EXDEV) => Ok(false),
        _ => Err(e),
    }
}

/// Clone `src` to the new file `dst` (Btrfs, XFS with reflinks); `false` when
/// the file system cannot clone, so the caller copies instead.
#[cfg(target_os = "linux")]
fn try_clone(src: &Path, dst: &Path) -> io::Result<bool> {
    use std::os::fd::AsRawFd;

    let from = File::open(src)?;
    let to = File::options().write(true).create_new(true).open(dst)?;
    // SAFETY: both descriptors are open for the call, which has no other
    // arguments.
    if unsafe { libc::ioctl(to.as_raw_fd(), libc::FICLONE as _, from.as_raw_fd()) } == 0 {
        // As the other ways to copy do.
        to.set_permissions(from.metadata()?.permissions())?;
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    drop(to);
    std::fs::remove_file(dst)?;
    match e.raw_os_error() {
        Some(libc::EOPNOTSUPP | libc::ENOTTY | libc::EXDEV | libc::EINVAL | libc::ENOSYS) => {
            Ok(false)
        }
        _ => Err(e),
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn try_clone(_src: &Path, _dst: &Path) -> io::Result<bool> {
    Ok(false)
}

/// Whether [`copy_sparse`] to `dst` (a file that does not exist yet) clones
/// `src` in one step: tried, and the copy removed. If not, a copy takes time,
/// and a file written meanwhile comes out mixed.
pub fn clones(src: &Path, dst: &Path) -> bool {
    let cloned = try_clone(src, dst).unwrap_or(false);
    if cloned {
        let _ = std::fs::remove_file(dst);
    }
    cloned
}

/// Copy the disk image `src` to `dst` (replaced if it exists), keeping it
/// sparse: only the data ranges of `src` are read and written, or none where
/// the file system clones. Returns the data bytes the copy holds.
pub fn copy_sparse(src: &Path, dst: &Path) -> io::Result<u64> {
    let mut from = File::open(src)?;
    let len = from.metadata()?.len();
    let ranges = allocated_ranges(&from, len)?;
    let data: u64 = ranges.iter().map(|r| r.1).sum();
    match std::fs::remove_file(dst) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    if try_clone(src, dst)? {
        return Ok(data);
    }
    let mut to = File::create(dst)?;
    mark_sparse(&to);
    to.set_len(len)?;
    let mut chunk = vec![0u8; 1 << 20];
    for (offset, length) in ranges {
        from.seek(SeekFrom::Start(offset))?;
        to.seek(SeekFrom::Start(offset))?;
        let mut left = length.min(len.saturating_sub(offset));
        while left > 0 {
            let n = left.min(chunk.len() as u64) as usize;
            from.read_exact(&mut chunk[..n])?;
            to.write_all(&chunk[..n])?;
            left -= n as u64;
        }
    }
    to.sync_all()?;
    Ok(data)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sparse_file(path: &Path) {
        let mut f = File::create(path).unwrap();
        mark_sparse(&f);
        f.set_len(64 << 20).unwrap();
        f.write_all(b"head").unwrap();
        f.seek(SeekFrom::Start(40 << 20)).unwrap();
        f.write_all(b"middle").unwrap();
        f.sync_all().unwrap();
    }

    #[test]
    fn copy_keeps_content_size_and_holes() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.img");
        sparse_file(&src);
        let dst = dir.path().join("b.img");
        std::fs::write(&dst, b"old content").unwrap();
        let copied = copy_sparse(&src, &dst).unwrap();
        let a = std::fs::read(&src).unwrap();
        let b = std::fs::read(&dst).unwrap();
        assert_eq!(a.len(), 64 << 20);
        assert!(a == b, "copy differs");
        assert!(copied < 8 << 20, "copied {copied} bytes of a sparse file");
        let used = data_bytes(&dst).unwrap();
        assert!(used < 8 << 20, "copy holds {used} data bytes");
    }

    #[test]
    fn ranges_cover_the_data() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.img");
        sparse_file(&src);
        let ranges = data_ranges(&src).unwrap();
        let covers = |off: u64| ranges.iter().any(|&(o, l)| off >= o && off < o + l);
        assert!(covers(0), "{ranges:?}");
        assert!(covers(40 << 20), "{ranges:?}");
        assert!(ranges.windows(2).all(|w| w[0].0 + w[0].1 <= w[1].0));
    }

    #[test]
    fn empty_file_has_no_ranges() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("e.img");
        File::create(&p).unwrap();
        assert!(data_ranges(&p).unwrap().is_empty());
        let q = dir.path().join("f.img");
        assert_eq!(copy_sparse(&p, &q).unwrap(), 0);
        assert_eq!(std::fs::metadata(&q).unwrap().len(), 0);
    }

    /// A clone or a copy has the content of that moment, and the holes.
    /// `NANOSB_TEST_CLONES` says whether the temporary folder can clone.
    #[test]
    fn a_copy_does_not_follow_its_source() {
        let dir = tempfile::tempdir().unwrap();
        let (src, dst) = (dir.path().join("a"), dir.path().join("b"));
        sparse_file(&src);
        let before = std::fs::read(&src).unwrap();
        if let Ok(want) = std::env::var("NANOSB_TEST_CLONES") {
            assert_eq!(clones(&src, &dst), want == "yes");
        }
        assert!(!dst.exists());
        std::fs::write(&dst, "old").unwrap();
        copy_sparse(&src, &dst).unwrap();
        let mut f = File::options().write(true).open(&src).unwrap();
        f.write_all(b"later").unwrap();
        assert!(std::fs::read(&dst).unwrap() == before);
        assert!(data_bytes(&dst).unwrap() < 32 << 20);
    }
}
