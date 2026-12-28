//! What the host notes of a sandbox's own writable disk (`rw.ext4`), beside it.
//!
//! Two sizes. How much the sandbox may use is the host's to say: [`OwnDisk::bytes`]. How long
//! the file is (it is sparse) has to follow the guest, as a disk shorter than its file system
//! can't be mounted and looks damaged: a guest that discards what is at its end shortens the
//! file, and only the file system, which a guest wrote, says how long it was ([`Size`]).

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// The disk's file name in the sandbox's folder.
pub const DISK: &str = "rw.ext4";
const NOTE: &str = "rw.json";

/// How large a file system may say that it is, unless its file, its note or the sandbox's
/// `disk` says as much.
pub const MOST: u64 = 1 << 40;

/// What a sandbox without a `disk` gets.
const DEFAULT: u64 = 16 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OwnDisk {
    /// How large the disk is for the host: the sandbox may use as much. Only a larger `disk`
    /// raises it.
    pub bytes: u64,
    /// It was made for one start only (`fresh_rootfs`), and the next one makes another.
    #[serde(default)]
    pub fresh: bool,
    /// Which file this is of ([`IdOf`]). `None`: the one that is there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<[u8; 16]>,
    /// `bytes` is what its file system said when nothing else did, and the user was not told yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
}

/// What names a file for as long as it exists (`nanosb_platform::fs::lasting_id`).
pub type IdOf = fn(&Path) -> Option<[u8; 16]>;

/// How large a disk that is there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    /// [`OwnDisk::bytes`].
    pub limit: u64,
    /// How long its file has to be: more than `limit` when its file system says so.
    pub length: u64,
    /// [`OwnDisk::taken`].
    pub taken: bool,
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

    /// The note of the disk that is in `dir`, and not of another one that was there.
    pub fn of_disk(dir: &Path, id: IdOf) -> Option<Self> {
        let its = |file| id(&dir.join(DISK)).is_none_or(|there| there == file);
        Self::read(dir).filter(|own| own.file.is_none_or(its))
    }

    /// How large the disk in `dir` is, if there is one, for a sandbox with a `disk` of `given`
    /// MiB (0: none). An error of the kind `InvalidData` says that its file system claims more
    /// than is believed, and what to do.
    ///
    /// Its limit is noted. Where it is not (0.4.0-rc1 to rc5, or a disk that the user put
    /// there), it is what the file and the file system say, this once: [`Self::write`] what
    /// this returns.
    pub fn size(dir: &Path, given: u64, id: IdOf) -> io::Result<Option<Size>> {
        let disk = dir.join(DISK);
        let len = match std::fs::metadata(&disk) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            disk => disk?.len(),
        };
        let says = file_system(&disk)?.unwrap_or(0);
        let given = given.saturating_mul(1 << 20);
        let noted = Self::read(dir).map_or(0, |own| own.bytes);
        if says > MOST.max(given).max(noted).max(len) {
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
        let there = len.max(says);
        let own = Self::of_disk(dir, id);
        // (One that was copied by hand with its note is another file, and has no more than that.)
        let (limit, taken) = match own.or(Self::read(dir).filter(|own| own.bytes >= there)) {
            Some(own) => (own.bytes, own.taken),
            None => {
                let known = match given {
                    0 => DEFAULT,
                    given => given,
                };
                // The host made the file of one that nothing was noted of, and no guest makes
                // one longer. Another one may have been made longer for its file system.
                let made = if noted == 0 { len } else { 0 };
                (there, there > known.max(made))
            }
        };
        let limit = limit.max(given);
        Ok(Some(Size {
            limit,
            length: limit.max(there),
            taken,
        }))
    }

    /// What the sandbox may use of the disk in `dir`, when its file is longer than that.
    pub fn limit_below_length(dir: &Path) -> Option<u64> {
        let len = std::fs::metadata(dir.join(DISK)).ok()?.len();
        Self::read(dir)
            .map(|own| own.bytes)
            .filter(|bytes| *bytes < len)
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

    /// Of a file, by what a test wrote beside it.
    fn id(path: &Path) -> Option<[u8; 16]> {
        let id = std::fs::read(path.with_extension("id")).ok()?;
        Some([id[0]; 16])
    }

    fn sizes(d: &Path, given: u64) -> (u64, u64, bool) {
        let size = OwnDisk::size(d, given, id).unwrap().unwrap();
        (size.limit / GB, size.length / GB, size.taken)
    }

    /// The limit is the note's, whatever a guest writes, and the file is long enough for it.
    #[test]
    fn a_file_system_raises_no_limit_that_is_noted() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        assert_eq!(OwnDisk::size(d, 0, id).unwrap(), None);
        OwnDisk {
            bytes: 2 * GB,
            ..Default::default()
        }
        .write(d)
        .unwrap();
        for len in [4096, 2 * GB, 64 * GB] {
            disk(d, len, 64 * GB / 4096);
            assert_eq!(sizes(d, 0), (2, 64, false));
            assert_eq!(sizes(d, 1024), (2, 64, false));
            // Only the user does.
            assert_eq!(sizes(d, 3 * 1024), (3, 64, false));
            assert_eq!(sizes(d, 65 * 1024), (65, 65, false));
        }
        assert_eq!(OwnDisk::limit_below_length(d), Some(2 * GB));
        // No file system there, or none that makes sense.
        for file in [vec![], vec![0xff; 8192], vec![0; 8192]] {
            std::fs::write(d.join(DISK), file).unwrap();
            assert_eq!(sizes(d, 0), (2, 2, false));
        }
        assert_eq!(OwnDisk::limit_below_length(d), None);
    }

    /// Without a note the disk says it, once; it is said when nothing else does.
    #[test]
    fn a_disk_that_nobody_noted_has_the_size_of_its_file_system() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        disk(d, 4096, 64 * GB / 4096);
        assert_eq!(sizes(d, 0), (64, 64, true));
        assert_eq!(sizes(d, 20 * 1024), (64, 64, true));
        assert_eq!(sizes(d, 64 * 1024), (64, 64, false));
        // The host made the file so long.
        disk(d, 64 * GB, 64 * GB / 4096);
        assert_eq!(sizes(d, 0), (64, 64, false));
        disk(d, 4096, 16 * GB / 4096);
        assert_eq!(sizes(d, 0), (16, 16, false));

        // What is noted is of another disk, which was replaced by this one.
        std::fs::write(d.join("rw.id"), [1]).unwrap();
        let note = |bytes, file| {
            let (fresh, taken) = (false, false);
            let file = Some([file; 16]);
            let own = OwnDisk {
                bytes,
                fresh,
                file,
                taken,
            };
            own.write(d).unwrap();
        };
        disk(d, 64 * GB, 64 * GB / 4096);
        note(2 * GB, 1);
        assert_eq!(sizes(d, 0), (2, 64, false));
        note(2 * GB, 2);
        assert_eq!(sizes(d, 0), (64, 64, true));
        note(65 * GB, 2);
        assert_eq!(sizes(d, 0), (65, 65, false), "copied with its note");
    }

    /// A guest can write any number there: more than [`MOST`] needs the user's word. The disk
    /// is not called damaged, and nothing that would delete it is named.
    #[test]
    fn what_a_file_system_says_has_a_limit() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        for blocks in [MOST / 4096 + 1, 1 << 30, u64::MAX] {
            disk(d, 4096, blocks);
            let e = OwnDisk::size(d, 0, id).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            let e = e.to_string();
            assert!(e.contains("Nothing was changed"), "{e}");
            assert!(!e.contains("damaged") && !e.contains("new-disk"), "{e}");
        }
        disk(d, 4096, MOST / 4096);
        assert_eq!(sizes(d, 0).0, MOST / GB);
        disk(d, 4096, 4 * MOST / 4096);
        let given = (4 * MOST) >> 20;
        assert_eq!(sizes(d, given).0, 4 * MOST / GB);
        assert!(OwnDisk::size(d, given - 1, id).is_err());
    }
}
