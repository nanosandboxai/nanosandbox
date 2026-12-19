//! ext4 on-disk constants and block-group geometry.

use crate::error::{Error, Result};

pub const BLOCK_SIZE: u64 = 4096;
pub const BLOCK_SIZE_USIZE: usize = 4096;
pub const LOG_BLOCK_SIZE: u32 = 2; // 1024 << 2
pub const BLOCKS_PER_GROUP: u64 = 8 * BLOCK_SIZE; // one bitmap block
pub const INODE_SIZE: u64 = 256;
pub const INODES_PER_BLOCK: u32 = (BLOCK_SIZE / INODE_SIZE) as u32;
pub const EXTRA_ISIZE: u16 = 32;
pub const GOOD_OLD_INODE_SIZE: usize = 128;
pub const DESC_SIZE: u64 = 32;
pub const FIRST_INO: u32 = 11;
pub const ROOT_INO: u32 = 2;
pub const MAX_EXTENT_LEN: u32 = 32768;
pub const DEFAULT_INODE_RATIO: u64 = 16384;

pub const SUPER_MAGIC: u16 = 0xEF53;
pub const EXTENT_MAGIC: u16 = 0xF30A;
pub const XATTR_MAGIC: u32 = 0xEA02_0000;

pub const COMPAT_HAS_JOURNAL: u32 = 0x0004;
pub const COMPAT_EXT_ATTR: u32 = 0x0008;
pub const INCOMPAT_RECOVER: u32 = 0x0004;
pub const INCOMPAT_FILETYPE: u32 = 0x0002;
pub const INCOMPAT_EXTENTS: u32 = 0x0040;
pub const RO_COMPAT_SPARSE_SUPER: u32 = 0x0001;
pub const RO_COMPAT_LARGE_FILE: u32 = 0x0002;
pub const RO_COMPAT_HUGE_FILE: u32 = 0x0008;
pub const RO_COMPAT_DIR_NLINK: u32 = 0x0020;
pub const RO_COMPAT_EXTRA_ISIZE: u32 = 0x0040;

pub const INODE_FLAG_HUGE_FILE: u32 = 0x0004_0000;
pub const INODE_FLAG_EXTENTS: u32 = 0x0008_0000;

pub const S_IFMT: u16 = 0o170000;
pub const S_IFSOCK: u16 = 0o140000;
pub const S_IFLNK: u16 = 0o120000;
pub const S_IFREG: u16 = 0o100000;
pub const S_IFBLK: u16 = 0o060000;
pub const S_IFDIR: u16 = 0o040000;
pub const S_IFCHR: u16 = 0o020000;
pub const S_IFIFO: u16 = 0o010000;

/// Directory-entry file type for an inode mode.
pub fn dirent_type(mode: u16) -> u8 {
    match mode & S_IFMT {
        S_IFREG => 1,
        S_IFDIR => 2,
        S_IFCHR => 3,
        S_IFBLK => 4,
        S_IFIFO => 5,
        S_IFSOCK => 6,
        S_IFLNK => 7,
        _ => 0,
    }
}

/// True if group `g` carries a superblock + GDT backup (`sparse_super`).
pub fn has_super(g: u32) -> bool {
    if g <= 1 {
        return true;
    }
    for base in [3u32, 5, 7] {
        let mut n = base;
        while n < g {
            match n.checked_mul(base) {
                Some(m) => n = m,
                None => break,
            }
        }
        if n == g {
            return true;
        }
    }
    false
}

/// Fixed geometry of an image: block groups, inode tables, metadata placement.
#[derive(Debug, Clone)]
pub struct Geometry {
    pub blocks_count: u64,
    pub groups: u32,
    pub inodes_per_group: u32,
    pub itable_blocks: u32,
    pub gdt_blocks: u32,
}

impl Geometry {
    /// Compute the geometry for an image of `size` bytes with roughly `inodes` inodes
    /// (`None`: one inode per 16 KiB).
    pub fn new(size: u64, inodes: Option<u32>) -> Result<Geometry> {
        let maximum = (u32::MAX as u64) * BLOCK_SIZE;
        if size > maximum {
            return Err(Error::ImageTooLarge { size, maximum });
        }
        let minimum = Self::minimum_size();
        let mut blocks = size / BLOCK_SIZE;
        if blocks < minimum / BLOCK_SIZE {
            return Err(Error::ImageTooSmall { size, minimum });
        }
        loop {
            let groups = blocks.div_ceil(BLOCKS_PER_GROUP) as u32;
            let target = match inodes {
                Some(n) => n as u64,
                None => blocks * BLOCK_SIZE / DEFAULT_INODE_RATIO,
            }
            .max(FIRST_INO as u64 + 5);
            let per_group = target.div_ceil(groups as u64);
            let ipg = per_group.div_ceil(INODES_PER_BLOCK as u64) * INODES_PER_BLOCK as u64;
            if ipg > BLOCKS_PER_GROUP {
                return Err(Error::InvalidOptions(format!(
                    "{target} inodes need {ipg} inodes per group; at most {BLOCKS_PER_GROUP} are possible"
                )));
            }
            let ipg = ipg as u32;
            let itable_blocks = ipg / INODES_PER_BLOCK;
            let gdt_blocks = ((groups as u64) * DESC_SIZE).div_ceil(BLOCK_SIZE) as u32;
            let geo = Geometry {
                blocks_count: blocks,
                groups,
                inodes_per_group: ipg,
                itable_blocks,
                gdt_blocks,
            };
            let last = groups - 1;
            let last_blocks = geo.group_blocks(last);
            let overhead = geo.overhead(last);
            if last > 0 && last_blocks < overhead + 64 {
                // Too small to be useful (as mke2fs): drop the partial last group.
                blocks -= last_blocks;
                continue;
            }
            // Group 0 must hold its metadata plus root and lost+found blocks.
            if geo.group_blocks(0) < geo.overhead(0) + 2 {
                return Err(Error::ImageTooSmall { size, minimum });
            }
            if (ipg as u64) * (groups as u64) > u32::MAX as u64 {
                return Err(Error::InvalidOptions("too many inodes".into()));
            }
            return Ok(geo);
        }
    }

    /// Smallest image size [`Geometry::new`] accepts.
    pub fn minimum_size() -> u64 {
        // superblock + GDT + 2 bitmaps + 1 inode-table block + root + lost+found
        7 * BLOCK_SIZE
    }

    pub fn inodes_count(&self) -> u32 {
        self.inodes_per_group * self.groups
    }

    pub fn group_first_block(&self, g: u32) -> u64 {
        g as u64 * BLOCKS_PER_GROUP
    }

    pub fn group_blocks(&self, g: u32) -> u64 {
        (self.blocks_count - self.group_first_block(g)).min(BLOCKS_PER_GROUP)
    }

    /// Metadata blocks at the start of group `g`.
    pub fn overhead(&self, g: u32) -> u64 {
        let sb = if has_super(g) {
            1 + self.gdt_blocks as u64
        } else {
            0
        };
        sb + 2 + self.itable_blocks as u64
    }

    pub fn block_bitmap(&self, g: u32) -> u64 {
        let sb = if has_super(g) {
            1 + self.gdt_blocks as u64
        } else {
            0
        };
        self.group_first_block(g) + sb
    }

    pub fn inode_bitmap(&self, g: u32) -> u64 {
        self.block_bitmap(g) + 1
    }

    pub fn inode_table(&self, g: u32) -> u64 {
        self.block_bitmap(g) + 2
    }

    pub fn data_start(&self, g: u32) -> u64 {
        self.group_first_block(g) + self.overhead(g)
    }
}

/// Encode a timestamp as (low 32 bits, extra field with epoch bits and nanoseconds).
pub fn encode_time(sec: i64, nsec: u32) -> (u32, u32) {
    // Representable range with the extra epoch bits: [-2^31, 2^34 - 2^31).
    let sec = sec.clamp(-(1i64 << 31), (1i64 << 34) - (1i64 << 31) - 1);
    let low = sec as i32;
    let epoch = ((sec - low as i64) >> 32) as u32 & 3;
    let nsec = nsec.min(999_999_999);
    (low as u32, epoch | (nsec << 2))
}

/// Decode a timestamp encoded by [`encode_time`].
pub fn decode_time(low: u32, extra: u32) -> (i64, u32) {
    let sec = low as i32 as i64 + (((extra & 3) as i64) << 32);
    (sec, extra >> 2)
}

pub fn put_u16(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_le_bytes());
}

pub fn put_u32(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn get_u16(buf: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([buf[off], buf[off + 1]])
}

pub fn get_u32(buf: &[u8], off: usize) -> u32 {
    u32::from_le_bytes([buf[off], buf[off + 1], buf[off + 2], buf[off + 3]])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sparse_super_groups() {
        let backups: Vec<u32> = (0..100).filter(|&g| has_super(g)).collect();
        assert_eq!(backups, vec![0, 1, 3, 5, 7, 9, 25, 27, 49, 81]);
    }

    #[test]
    fn time_roundtrip() {
        for (s, n) in [
            (0i64, 0u32),
            (1_700_000_000, 123_456_789),
            (-1, 5),
            (-(1i64 << 31), 0),
            (1i64 << 33, 999_999_999),
        ] {
            let (lo, ex) = encode_time(s, n);
            assert_eq!(decode_time(lo, ex), (s, n));
        }
    }

    #[test]
    fn too_small() {
        assert!(matches!(
            Geometry::new(1, None),
            Err(Error::ImageTooSmall { size: 1, .. })
        ));
        assert!(Geometry::new(Geometry::minimum_size(), None).is_ok());
    }

    #[test]
    fn drops_tiny_last_group() {
        let g = Geometry::new((BLOCKS_PER_GROUP + 10) * BLOCK_SIZE, None).unwrap();
        assert_eq!(g.groups, 1);
        assert_eq!(g.blocks_count, BLOCKS_PER_GROUP);
    }
}
