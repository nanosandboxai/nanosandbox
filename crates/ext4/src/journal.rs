//! The journal of an image the guest writes to.
//!
//! Without one, ext4 writes a new file's directory entry, inode, extents and
//! bitmaps back whenever the page cache gets to them, in any order. A VM that
//! is killed (or a host that crashes) between two of those writes leaves a
//! directory entry that points at an inode never written: "EXT4-fs error:
//! deleted inode referenced". With a journal the kernel writes them as one
//! transaction and replays it on the next mount.

use std::io::{Read, Seek, SeekFrom};
use std::path::Path;

use crate::layout::{
    get_u16, get_u32, BLOCK_SIZE, BLOCK_SIZE_USIZE, COMPAT_HAS_JOURNAL, SUPER_MAGIC,
};

/// The reserved inode of the journal.
pub const JOURNAL_INO: u32 = 8;

const JBD2_MAGIC: u32 = 0xC03B_3998;
const JBD2_SUPERBLOCK_V2: u32 = 4;

/// The journal's size in blocks for an image of `blocks`: what `mke2fs`
/// picks (its `ext2fs_default_journal_size`), at most 64 MiB; 0 (no journal)
/// for an image of fewer than 2048 blocks, which the smallest journal (1024
/// blocks) would all but fill. Only its first block is written up front; the
/// rest costs host space once used.
pub fn default_blocks(blocks: u64) -> u32 {
    if blocks < 2048 {
        return 0;
    }
    match (blocks * BLOCK_SIZE) >> 20 {
        0..128 => 1024,
        128..1024 => 4096,
        1024..2048 => 8192,
        _ => 16384,
    }
}

/// Whether the image at `path` was made with a journal: one flag of its
/// superblock, nothing else is read. For images the host wrote.
pub fn has_journal(path: impl AsRef<Path>) -> std::io::Result<bool> {
    let mut sb = [0u8; 96];
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(1024))?;
    f.read_exact(&mut sb)?;
    Ok(get_u16(&sb, 56) == SUPER_MAGIC && get_u32(&sb, 92) & COMPAT_HAS_JOURNAL != 0)
}

/// The UUID of the file system in the raw image at `path`; nothing else is read. `None`: no
/// ext2, ext3 or ext4 begins there (any more).
pub fn uuid(path: impl AsRef<Path>) -> std::io::Result<Option<[u8; 16]>> {
    let mut sb = [0u8; 120];
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(1024))?;
    f.read_exact(&mut sb)?;
    let mut uuid = [0; 16];
    uuid.copy_from_slice(&sb[104..120]);
    Ok((get_u16(&sb, 56) == SUPER_MAGIC).then_some(uuid))
}

/// The size of the file system in the raw image at `path`, by its superblock. `None`: there is
/// none.
pub fn fs_bytes(path: impl AsRef<Path>) -> std::io::Result<Option<u64>> {
    let mut sb = [0u8; 120];
    let mut f = std::fs::File::open(path)?;
    f.seek(SeekFrom::Start(1024))?;
    f.read_exact(&mut sb)?;
    let block = 1024u64.checked_shl(get_u32(&sb, 24)).unwrap_or(0);
    let bytes = u64::from(get_u32(&sb, 4)).checked_mul(block);
    Ok(bytes.filter(|_| get_u16(&sb, 56) == SUPER_MAGIC))
}

/// An empty journal's superblock (big-endian, unlike the file system's).
pub fn superblock(blocks: u32, uuid: &[u8; 16]) -> Vec<u8> {
    let mut b = vec![0u8; BLOCK_SIZE_USIZE];
    let mut put = |off: usize, v: u32| b[off..off + 4].copy_from_slice(&v.to_be_bytes());
    put(0, JBD2_MAGIC);
    put(4, JBD2_SUPERBLOCK_V2);
    put(12, BLOCK_SIZE as u32);
    put(16, blocks);
    put(20, 1); // first block of log information
    put(24, 1); // first commit id expected
    put(28, 0); // start of the log: empty
    put(64, 1); // file systems sharing it
    b[48..64].copy_from_slice(uuid);
    b
}
