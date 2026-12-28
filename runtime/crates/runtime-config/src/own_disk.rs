//! What the host notes of a sandbox's own writable disk (`rw.ext4`), beside it.
//!
//! The file's length does not say how large the disk is: a guest that discards what is at its
//! end shortens the file. Nor does the note alone, as the file may have come from elsewhere (a
//! disk that was kept, a snapshot). A disk shorter than its file system can't be mounted and
//! looks damaged, so the file system counts too, up to [`MOST`]: a guest wrote what it says.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// The disk's file name in the sandbox's folder.
pub const DISK: &str = "rw.ext4";
const NOTE: &str = "rw.json";

/// How large a file system may say that it is, unless its file, its note or the sandbox's
/// `disk` says as much. (The file is sparse, so what it says costs nothing by itself.)
pub const MOST: u64 = 1 << 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OwnDisk {
    /// How large the disk is.
    pub bytes: u64,
    /// It was made for one start only (`fresh_rootfs`), and the next one makes another.
    #[serde(default)]
    pub fresh: bool,
}

impl OwnDisk {
    /// `None`: nothing was noted, as by 0.4.0-rc1 to rc5.
    pub fn read(dir: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(dir.join(NOTE)).ok()?).ok()
    }

    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        if Self::read(dir).as_ref() == Some(self) {
            return Ok(());
        }
        let tmp = dir.join(format!("{NOTE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(&tmp, dir.join(NOTE))
    }

    /// The disk is no longer there.
    pub fn forget(dir: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(dir.join(NOTE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// How large the disk in `dir` is, if there is one, for a sandbox with a `disk` of `given`
    /// MiB (0: none). An error of the kind `InvalidData` says that its file system claims more
    /// than is believed, and what to do.
    pub fn size(dir: &Path, given: u64) -> io::Result<Option<u64>> {
        let disk = dir.join(DISK);
        let len = match std::fs::metadata(&disk) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            disk => disk?.len(),
        };
        let known = Self::read(dir).map_or(len, |own| own.bytes.max(len));
        let says = file_system(&disk)?.unwrap_or(0);
        if says > known.max(MOST).max(given.saturating_mul(1 << 20)) {
            let mb = says.div_ceil(1 << 20);
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "the file system on the sandbox's disk {} says that it has {mb} MB, which is \
                     more than is believed without your word. Nothing was changed. If it has that \
                     size, give the sandbox a `disk` of {mb}; else something in the sandbox wrote \
                     that, and `e2fsck -fn` on a copy of the file says more",
                    disk.display()
                ),
            ));
        }
        Ok(Some(known.max(says)))
    }
}

/// How large the ext4 at the start of the file `disk` says that it is. A guest wrote it, so
/// these few fields are all that is read, and no link is followed. `None`: there is none, or it
/// makes no sense.
fn file_system(disk: &Path) -> io::Result<Option<u64>> {
    let Some(mut file) = open_no_link(disk)? else {
        return Ok(None);
    };
    let mut sb = [0u8; 0x154];
    file.seek(SeekFrom::Start(1024))?;
    match file.read_exact(&mut sb) {
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => return Ok(None),
        read => read?,
    }
    let u32_at = |at: usize| u32::from_le_bytes([sb[at], sb[at + 1], sb[at + 2], sb[at + 3]]);
    let block = u32_at(24);
    // The magic, and blocks of 1 to 64 KiB.
    if sb[56..58] != [0x53, 0xef] || block > 6 {
        return Ok(None);
    }
    let high = match u32_at(0x60) & 0x80 {
        0 => 0,
        _ => u64::from(u32_at(0x150)),
    };
    let blocks = high << 32 | u64::from(u32_at(4));
    // (More than there can be is still too much.)
    Ok(Some(blocks.saturating_mul(1024 << block)))
}

/// The regular file at `path`. `None`: a link, which only the user can have put there, or
/// something else. (`nanosb_platform` has the like, but the guest agent has this crate.)
fn open_no_link(path: &Path) -> io::Result<Option<std::fs::File>> {
    let there = std::fs::symlink_metadata(path)?;
    if !there.is_file() {
        return Ok(None);
    }
    let mut open = std::fs::File::options();
    open.read(true);
    #[cfg(windows)]
    {
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut open, FILE_FLAG_OPEN_REPARSE_POINT);
    }
    let file = open.open(path)?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let its = file.metadata()?;
        if (its.dev(), its.ino()) != (there.dev(), there.ino()) {
            return Ok(None);
        }
    }
    Ok(Some(file))
}

#[cfg(test)]
mod tests {
    use super::*;

    const GB: u64 = 1 << 30;

    /// A disk of `len` bytes whose file system says that it has `blocks` of 4 KiB.
    fn disk(dir: &Path, len: u64, blocks: u64) {
        let mut sb = [0u8; 0x154];
        sb[4..8].copy_from_slice(&(blocks as u32).to_le_bytes());
        sb[24] = 2;
        sb[56..58].copy_from_slice(&[0x53, 0xef]);
        sb[0x60] = 0x80;
        sb[0x150..0x154].copy_from_slice(&((blocks >> 32) as u32).to_le_bytes());
        let mut file = vec![0; 1024];
        file.extend(sb);
        std::fs::write(dir.join(DISK), file).unwrap();
        let file = std::fs::File::options().write(true).open(dir.join(DISK));
        file.unwrap().set_len(len).unwrap();
    }

    /// The largest of what the file, the note and the file system say, whichever is wrong.
    #[test]
    fn a_disk_is_never_smaller_than_its_file_system() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        assert_eq!(OwnDisk::size(d, 0).unwrap(), None);
        disk(d, 4096, 64 * GB / 4096);
        assert_eq!(OwnDisk::size(d, 0).unwrap(), Some(64 * GB), "no note");
        let note = |bytes| {
            let fresh = false;
            OwnDisk { bytes, fresh }.write(d).unwrap();
        };
        note(GB);
        assert_eq!(OwnDisk::size(d, 1).unwrap(), Some(64 * GB), "of another");
        note(65 * GB);
        assert_eq!(OwnDisk::size(d, 0).unwrap(), Some(65 * GB));
        // No file system there, or none that makes sense.
        for file in [vec![], vec![0xff; 8192], vec![0; 8192]] {
            std::fs::write(d.join(DISK), file).unwrap();
            assert_eq!(OwnDisk::size(d, 0).unwrap(), Some(65 * GB));
        }
    }

    /// A guest can write any number there: more than [`MOST`] needs the user's word. The disk
    /// is not called damaged, and nothing that would delete it is named.
    #[test]
    fn what_a_file_system_says_has_a_limit() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        for blocks in [MOST / 4096 + 1, 1 << 30, u64::MAX] {
            disk(d, 4096, blocks);
            let e = OwnDisk::size(d, 0).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            let e = e.to_string();
            assert!(e.contains("Nothing was changed"), "{e}");
            assert!(!e.contains("damaged") && !e.contains("new-disk"), "{e}");
        }
        disk(d, 4096, MOST / 4096);
        assert_eq!(OwnDisk::size(d, 0).unwrap(), Some(MOST));
        disk(d, 4096, 4 * MOST / 4096);
        let given = (4 * MOST) >> 20;
        assert_eq!(OwnDisk::size(d, given).unwrap(), Some(4 * MOST));
        assert!(OwnDisk::size(d, given - 1).is_err());
    }
}
