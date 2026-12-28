//! What the host notes of a sandbox's own writable disk (`rw.ext4`), beside it.
//!
//! How large the disk is, is the host's to say: that is noted here, and the end of the disk is
//! the sandbox's limit. The file can be shorter for a while: a guest that discards what is at
//! its end shortens it, and it gets its length back. What the file system says of its size was
//! written by a guest. The guest only ever grows it to the end of the disk, so of a disk that
//! is noted it can't say more than the note, unless somebody in the sandbox changed it.

use serde::{Deserialize, Serialize};
use std::io::{self, Read, Seek, SeekFrom};
use std::path::Path;

/// The disk's file name in the sandbox's folder.
pub const DISK: &str = "rw.ext4";
const NOTE: &str = "rw.json";

/// How large a disk that nobody noted may say that it is, unless its file or the sandbox's
/// `disk` says as much.
pub const MOST: u64 = 1 << 40;

/// What a sandbox without a `disk` gets.
const DEFAULT: u64 = 16 << 30;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OwnDisk {
    /// How large the disk is. Only a larger `disk` raises it.
    pub bytes: u64,
    /// It was made for one start only (`fresh_rootfs`), and the next one makes another.
    #[serde(default)]
    pub fresh: bool,
    /// Which file this is of ([`IdOf`]). `None`: the one that is there (a copy, as in a
    /// snapshot).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub file: Option<FileMark>,
    /// `bytes` is what its file system said when nothing else did, and the user was not told yet.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub taken: bool,
}

/// What names a file for as long as it exists (`nanosb_platform::fs::lasting_id`).
pub type FileMark = ([u8; 16], Option<u64>);
pub type IdOf = fn(&Path) -> Option<FileMark>;

/// How large a disk that is there is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Size {
    /// [`OwnDisk::bytes`].
    pub bytes: u64,
    /// [`OwnDisk::taken`].
    pub taken: bool,
}

/// What a start says that is refused as the size in the disk is not believed.
pub const NOT_BELIEVED: &str = "the size that the sandbox's disk says it has is not believed";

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
        let disk = dir.join(DISK);
        let its = |file| id(&disk).is_none_or(|there| there == file);
        Self::read(dir).filter(|own| disk.exists() && own.file.is_none_or(its))
    }

    /// How large the disk in `dir` is, if there is one, for a sandbox with a `disk` of `given`
    /// MiB (0: none). An error of the kind `InvalidData` ([`NOT_BELIEVED`]) says that its file
    /// system claims more than that, and what to do.
    ///
    /// Of a disk that nothing was noted of (0.4.0-rc1 to rc5, or one that the user put there)
    /// it is what the file and the file system say, this once: note what this returns.
    pub fn size(dir: &Path, given: u64, id: IdOf) -> io::Result<Option<Size>> {
        let disk = dir.join(DISK);
        // (No guest makes it longer.)
        let len = match std::fs::metadata(&disk) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            disk => disk?.len(),
        };
        let says = file_system(&disk)?.unwrap_or(0);
        let given = given.saturating_mul(1 << 20);
        let refused = |why: String| {
            let mb = says.div_ceil(1 << 20);
            Err(io::Error::new(
                io::ErrorKind::InvalidData,
                format!(
                    "{NOT_BELIEVED}: {why}. The disk {} was left as it is. With a `disk` of {mb} \
                     or more the sandbox starts with it; or give it a new disk with `nanosb \
                     restart --new-disk <sandbox>`, which keeps this one in the sandbox's folder",
                    disk.display()
                ),
            ))
        };
        let there = len.max(says);
        // (One that was copied by hand with its note is another file.)
        let covers = |own: &Self| own.bytes >= there;
        if let Some(own) = Self::of_disk(dir, id).or(Self::read(dir).filter(covers)) {
            let bytes = own.bytes.max(len).max(given);
            if says > bytes {
                return refused(format!(
                    "it was made with {} MB, and the file system on it says {} MB, so that was \
                     changed inside the sandbox",
                    bytes >> 20,
                    says.div_ceil(1 << 20)
                ));
            }
            let taken = own.taken;
            return Ok(Some(Size { bytes, taken }));
        }
        if says > MOST.max(given).max(len) {
            return refused(format!(
                "the file system on it says {} MB, and nothing else does",
                says.div_ceil(1 << 20)
            ));
        }
        let known = match given {
            0 => DEFAULT,
            given => given,
        };
        Ok(Some(Size {
            bytes: there.max(given),
            taken: there > known.max(len),
        }))
    }

    /// Whether the start of the sandbox in `dir` is refused for what its disk says.
    pub fn is_refused(dir: &Path, given: u64, id: IdOf) -> bool {
        Self::size(dir, given, id).is_err_and(|e| e.kind() == io::ErrorKind::InvalidData)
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
    fn id(path: &Path) -> Option<FileMark> {
        let id = std::fs::read(path.with_extension("id")).ok()?;
        Some(([id[0]; 16], Some(id[1].into())))
    }

    fn size(d: &Path, given: u64) -> (u64, bool) {
        let size = OwnDisk::size(d, given, id).unwrap().unwrap();
        (size.bytes / GB, size.taken)
    }

    /// The size is the note's, whatever is left of the file. A file system that says more was
    /// changed: no start believes it, until the user gives it as much.
    #[test]
    fn a_noted_disk_has_the_size_of_its_note() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        assert_eq!(OwnDisk::size(d, 0, id).unwrap(), None);
        let own = OwnDisk {
            bytes: 2 * GB,
            ..Default::default()
        };
        own.write(d).unwrap();
        assert_eq!(OwnDisk::of_disk(d, id), None, "there is no disk");
        for blocks in [GB / 4096, 2 * GB / 4096] {
            disk(d, 4096, blocks);
            for (given, has) in [(0, 2), (1024, 2), (3 * 1024, 3)] {
                assert_eq!(size(d, given), (has, false));
            }
        }
        for blocks in [2 * GB / 4096 + 1, 64 * GB / 4096] {
            disk(d, 4096, blocks);
            for given in [0, 1024, 2048] {
                assert!(OwnDisk::is_refused(d, given, id));
                let e = OwnDisk::size(d, given, id).unwrap_err().to_string();
                assert!(e.starts_with(NOT_BELIEVED), "{e}");
                assert!(e.contains("made with 2048 MB"), "{e}");
                assert!(e.contains("changed inside the sandbox"), "{e}");
                assert!(e.contains("--new-disk") && !e.contains("damaged"), "{e}");
            }
            assert_eq!(size(d, 65 * 1024), (65, false));
        }
        // No file system there, or none that makes sense: the guest finds that out.
        for file in [vec![], vec![0xff; 8192], vec![0; 8192]] {
            std::fs::write(d.join(DISK), file).unwrap();
            assert_eq!(size(d, 0), (2, false));
        }
    }

    /// Without a note the disk says it, once; it is told when nothing else says as much.
    #[test]
    fn a_disk_that_nobody_noted_has_the_size_of_its_file_system() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        disk(d, 4096, 64 * GB / 4096);
        assert_eq!(size(d, 0), (64, true));
        assert_eq!(size(d, 20 * 1024), (64, true));
        assert_eq!(size(d, 64 * 1024), (64, false));
        // The host made the file so long.
        disk(d, 64 * GB, 64 * GB / 4096);
        assert_eq!(size(d, 0), (64, false));
        disk(d, 4096, 16 * GB / 4096);
        assert_eq!(size(d, 0), (16, false));

        // What is noted is of another disk, which was replaced by this one. A new file may
        // have the number of one that is gone.
        std::fs::write(d.join("rw.id"), [1, 1]).unwrap();
        let note = |bytes, (file, made)| {
            let own = OwnDisk {
                bytes,
                file: Some(([file; 16], Some(made))),
                ..Default::default()
            };
            own.write(d).unwrap();
        };
        disk(d, 4096, 64 * GB / 4096);
        note(2 * GB, (1, 1));
        assert!(OwnDisk::is_refused(d, 0, id));
        for other in [(2, 1), (1, 2)] {
            note(2 * GB, other);
            assert_eq!(size(d, 0), (64, true), "{other:?}");
            note(65 * GB, other);
            assert_eq!(size(d, 0), (65, false), "copied with its note");
        }
    }

    /// A guest can write any number there: more than [`MOST`] needs the user's word.
    #[test]
    fn what_a_file_system_says_has_a_limit() {
        let d = tempfile::tempdir().unwrap();
        let d = d.path();
        for blocks in [MOST / 4096 + 1, 1 << 30, u64::MAX] {
            disk(d, 4096, blocks);
            let e = OwnDisk::size(d, 0, id).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidData);
            let e = e.to_string();
            assert!(e.starts_with(NOT_BELIEVED) && !e.contains("damaged"), "{e}");
        }
        disk(d, 4096, MOST / 4096);
        assert_eq!(size(d, 0).0, MOST / GB);
        disk(d, 4096, 4 * MOST / 4096);
        let given = (4 * MOST) >> 20;
        assert_eq!(size(d, given).0, 4 * MOST / GB);
        assert!(OwnDisk::size(d, given - 1, id).is_err());
    }
}
