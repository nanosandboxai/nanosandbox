//! Minimal read-only ext4 parser, used by the manifest dumper and the tests.
//!
//! Supports what [`crate::ImageBuilder`] writes (and the same feature set from
//! other tools): 4 KiB blocks, 32-byte group descriptors, extent-mapped files,
//! linear directories, in-inode and block xattrs.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::{Error, Result};
use crate::layout::*;
use crate::writer::{Special, Timestamp};
use crate::xattr::{self, DiskXattr};

/// A parsed inode.
#[derive(Debug, Clone)]
pub struct InodeInfo {
    pub ino: u32,
    pub mode: u16,
    pub uid: u32,
    pub gid: u32,
    pub size: u64,
    pub links: u16,
    pub atime: Timestamp,
    pub mtime: Timestamp,
    pub ctime: Timestamp,
    pub flags: u32,
    /// Allocated 512-byte sectors.
    pub sectors: u64,
    pub file_acl: u64,
    i_block: [u8; 60],
    inline_xattrs: Vec<DiskXattr>,
}

impl InodeInfo {
    pub fn file_type(&self) -> u16 {
        self.mode & S_IFMT
    }

    pub fn is_dir(&self) -> bool {
        self.file_type() == S_IFDIR
    }

    /// Device numbers for character/block devices.
    pub fn device(&self) -> Option<Special> {
        let old = get_u32(&self.i_block, 0);
        let (major, minor) = if old != 0 {
            ((old >> 8) & 0xff, old & 0xff)
        } else {
            let new = get_u32(&self.i_block, 4);
            ((new & 0xfff00) >> 8, (new & 0xff) | ((new >> 12) & 0xfff00))
        };
        match self.file_type() {
            S_IFCHR => Some(Special::Char { major, minor }),
            S_IFBLK => Some(Special::Block { major, minor }),
            _ => None,
        }
    }
}

/// A file's content ([`Ext4Image::content`]).
pub struct Content<'a> {
    image: &'a mut Ext4Image,
    extents: Vec<(u32, u64, u32)>,
    /// The extent at or after `pos`.
    next: usize,
    pos: u64,
    size: u64,
}

impl Content<'_> {
    /// The image it reads from.
    pub fn image(&mut self) -> &mut Ext4Image {
        self.image
    }
}

impl Read for Content<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        while let Some((lblk, _, len)) = self.extents.get(self.next) {
            if (*lblk as u64 + *len as u64) * BLOCK_SIZE > self.pos {
                break;
            }
            self.next += 1;
        }
        let left = self.size - self.pos;
        let n = match self.extents.get(self.next) {
            // In this extent.
            Some((lblk, pblk, len)) if *lblk as u64 * BLOCK_SIZE <= self.pos => {
                let start = *lblk as u64 * BLOCK_SIZE;
                let n = left
                    .min(start + *len as u64 * BLOCK_SIZE - self.pos)
                    .min(buf.len() as u64) as usize;
                let at = pblk * BLOCK_SIZE + self.pos - start;
                self.image.file.seek(SeekFrom::Start(at))?;
                self.image.file.read_exact(&mut buf[..n])?;
                n
            }
            // In a hole, up to the next extent or the end.
            next => {
                let to = next.map_or(left, |e| left.min(e.0 as u64 * BLOCK_SIZE - self.pos));
                let n = to.min(buf.len() as u64) as usize;
                buf[..n].fill(0);
                n
            }
        };
        self.pos += n as u64;
        Ok(n)
    }
}

/// Callback for [`Ext4Image::walk`]: (image, absolute path, inode).
pub type WalkFn<'a> = dyn FnMut(&mut Ext4Image, &[u8], &InodeInfo) -> Result<()> + 'a;

/// An open ext4 image.
pub struct Ext4Image {
    file: File,
    pub blocks_count: u64,
    pub inodes_count: u32,
    pub inodes_per_group: u32,
    pub free_blocks: u64,
    pub free_inodes: u32,
    pub has_journal: bool,
    inode_size: u64,
    inode_tables: Vec<u64>,
}

fn corrupt(msg: impl Into<String>) -> Error {
    Error::Corrupt(msg.into())
}

impl Ext4Image {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let mut file = File::open(path)?;
        let mut sb = vec![0u8; 1024];
        file.seek(SeekFrom::Start(1024))?;
        file.read_exact(&mut sb)?;
        if get_u16(&sb, 56) != SUPER_MAGIC {
            return Err(corrupt("bad superblock magic"));
        }
        if get_u32(&sb, 24) != LOG_BLOCK_SIZE {
            return Err(corrupt("only 4 KiB blocks are supported"));
        }
        // A journal to replay changes nothing for a reader of the tree that
        // is in place; a mount or e2fsck replays it.
        let incompat = get_u32(&sb, 96) & !INCOMPAT_RECOVER;
        if incompat & !(INCOMPAT_FILETYPE | INCOMPAT_EXTENTS) != 0 {
            return Err(corrupt(format!(
                "unsupported incompat features {incompat:#x}"
            )));
        }
        let blocks_count = get_u32(&sb, 4) as u64;
        let inodes_count = get_u32(&sb, 0);
        let ipg = get_u32(&sb, 40);
        let bpg = get_u32(&sb, 32) as u64;
        let inode_size = get_u16(&sb, 88) as u64;
        let groups = blocks_count.div_ceil(bpg);
        let mut gdt = vec![0u8; (groups * DESC_SIZE) as usize];
        file.seek(SeekFrom::Start(BLOCK_SIZE))?;
        file.read_exact(&mut gdt)?;
        let inode_tables = (0..groups as usize)
            .map(|g| get_u32(&gdt, g * DESC_SIZE as usize + 8) as u64)
            .collect();
        Ok(Ext4Image {
            file,
            blocks_count,
            inodes_count,
            inodes_per_group: ipg,
            free_blocks: get_u32(&sb, 12) as u64,
            free_inodes: get_u32(&sb, 16),
            has_journal: get_u32(&sb, 92) & COMPAT_HAS_JOURNAL != 0,
            inode_size,
            inode_tables,
        })
    }

    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> Result<()> {
        self.file.seek(SeekFrom::Start(off))?;
        self.file.read_exact(buf)?;
        Ok(())
    }

    fn read_block(&mut self, block: u64) -> Result<Vec<u8>> {
        if block >= self.blocks_count {
            return Err(corrupt(format!("block {block} out of range")));
        }
        let mut buf = vec![0u8; BLOCK_SIZE_USIZE];
        self.read_at(block * BLOCK_SIZE, &mut buf)?;
        Ok(buf)
    }

    /// Read and parse inode `ino`.
    pub fn inode(&mut self, ino: u32) -> Result<InodeInfo> {
        if ino == 0 || ino > self.inodes_count {
            return Err(corrupt(format!("inode {ino} out of range")));
        }
        let g = ((ino - 1) / self.inodes_per_group) as usize;
        let idx = ((ino - 1) % self.inodes_per_group) as u64;
        let mut b = vec![0u8; self.inode_size as usize];
        let off = self.inode_tables[g] * BLOCK_SIZE + idx * self.inode_size;
        self.read_at(off, &mut b)?;
        let extra = if self.inode_size > 128 {
            get_u16(&b, 128) as usize
        } else {
            0
        };
        let t = |lo: usize, ex: usize| {
            let extra_v = if extra >= ex + 4 - 128 && ex != 0 {
                get_u32(&b, ex)
            } else {
                0
            };
            let (sec, nsec) = decode_time(get_u32(&b, lo), extra_v);
            Timestamp { sec, nsec }
        };
        let mut i_block = [0u8; 60];
        i_block.copy_from_slice(&b[40..100]);
        let xoff = 128 + extra;
        let inline_xattrs = if xoff + 4 <= b.len() && get_u32(&b, xoff) == XATTR_MAGIC {
            xattr::parse_entries(&b[xoff..], 4, 4)
                .ok_or_else(|| corrupt(format!("bad in-inode xattrs in inode {ino}")))?
        } else {
            Vec::new()
        };
        Ok(InodeInfo {
            ino,
            mode: get_u16(&b, 0),
            uid: get_u16(&b, 2) as u32 | (get_u16(&b, 120) as u32) << 16,
            gid: get_u16(&b, 24) as u32 | (get_u16(&b, 122) as u32) << 16,
            size: get_u32(&b, 4) as u64 | (get_u32(&b, 108) as u64) << 32,
            links: get_u16(&b, 26),
            atime: t(8, 140),
            mtime: t(16, 136),
            ctime: t(12, 132),
            flags: get_u32(&b, 32),
            sectors: get_u32(&b, 28) as u64 | (get_u16(&b, 116) as u64) << 32,
            file_acl: get_u32(&b, 104) as u64 | (get_u16(&b, 118) as u64) << 32,
            i_block,
            inline_xattrs,
        })
    }

    /// All extended attributes as (full name, value), in-inode first.
    pub fn xattrs(&mut self, inode: &InodeInfo) -> Result<Vec<(Vec<u8>, Vec<u8>)>> {
        let mut xs = inode.inline_xattrs.clone();
        if inode.file_acl != 0 {
            let blk = self.read_block(inode.file_acl)?;
            if get_u32(&blk, 0) != XATTR_MAGIC {
                return Err(corrupt(format!("bad xattr block of inode {}", inode.ino)));
            }
            xs.extend(
                xattr::parse_entries(&blk, 32, 0)
                    .ok_or_else(|| corrupt(format!("bad xattr block of inode {}", inode.ino)))?,
            );
        }
        Ok(xs.iter().map(xattr::from_disk).collect())
    }

    /// Mapped extents (logical, physical, len) of an inode, in logical
    /// order. Unwritten (preallocated) ones are left out: they read as zeros.
    pub fn extents(&mut self, inode: &InodeInfo) -> Result<Vec<(u32, u64, u32)>> {
        if inode.flags & INODE_FLAG_EXTENTS == 0 {
            return Err(corrupt(format!("inode {} does not use extents", inode.ino)));
        }
        let mut out = Vec::new();
        self.walk_extent_node(&inode.i_block, &mut out, 0)?;
        Ok(out)
    }

    fn walk_extent_node(
        &mut self,
        node: &[u8],
        out: &mut Vec<(u32, u64, u32)>,
        level: u32,
    ) -> Result<()> {
        let entries = get_u16(node, 2) as usize;
        let depth = get_u16(node, 6);
        if level > 5
            || get_u16(node, 0) != EXTENT_MAGIC
            || 12 + entries * 12 > node.len()
            || depth as u32 + level > 5
        {
            return Err(corrupt("bad extent node"));
        }
        for i in 0..entries {
            let e = &node[12 + i * 12..24 + i * 12];
            if depth == 0 {
                let len = get_u16(e, 4) as u32;
                if len > MAX_EXTENT_LEN {
                    continue; // unwritten extent: reads as zeros
                }
                let phys = get_u32(e, 8) as u64 | (get_u16(e, 6) as u64) << 32;
                out.push((get_u32(e, 0), phys, len));
            } else {
                let leaf = get_u32(e, 4) as u64 | (get_u16(e, 8) as u64) << 32;
                let blk = self.read_block(leaf)?;
                self.walk_extent_node(&blk, out, level + 1)?;
            }
        }
        Ok(())
    }

    /// Stream the content of a regular file or slow symlink into `out`;
    /// holes read as zeros. Returns bytes written.
    pub fn read_content(&mut self, inode: &InodeInfo, out: &mut dyn Write) -> Result<u64> {
        let size = inode.size;
        if inode.file_type() == S_IFLNK && size < 60 {
            out.write_all(&inode.i_block[..size as usize])?;
            return Ok(size);
        }
        let mut content = self.content(inode)?;
        Ok(std::io::copy(&mut content, out)?)
    }

    /// The content of a regular file or slow symlink as a reader; holes read
    /// as zeros. Fails here, not while reading, when its blocks are damaged.
    pub fn content(&mut self, inode: &InodeInfo) -> Result<Content<'_>> {
        let extents = self.extents(inode)?;
        let mut end = 0u64;
        for (lblk, pblk, len) in &extents {
            if (*lblk as u64) < end || pblk + *len as u64 > self.blocks_count || *pblk == 0 {
                return Err(corrupt(format!("bad extents in inode {}", inode.ino)));
            }
            end = *lblk as u64 + *len as u64;
        }
        Ok(Content {
            image: self,
            extents,
            next: 0,
            pos: 0,
            size: inode.size,
        })
    }

    /// Directory entries (name, inode, file type), excluding `.` and `..`.
    pub fn read_dir(&mut self, inode: &InodeInfo) -> Result<Vec<(Vec<u8>, u32, u8)>> {
        // Directories are never sparse: a size its blocks don't cover is damage.
        let blocks: u64 = self.extents(inode)?.iter().map(|e| e.2 as u64).sum();
        if inode.size == 0 || inode.size > blocks * BLOCK_SIZE {
            return Err(corrupt(format!(
                "bad directory size in inode {}",
                inode.ino
            )));
        }
        let mut data = Vec::new();
        self.read_content(inode, &mut data)?;
        let mut out = Vec::new();
        for (bi, blk) in data.chunks(BLOCK_SIZE_USIZE).enumerate() {
            let mut pos = 0;
            while pos + 8 <= blk.len() {
                let ino = get_u32(blk, pos);
                let rec = get_u16(blk, pos + 4) as usize;
                let nlen = blk[pos + 6] as usize;
                if rec < 8 || pos + rec > blk.len() || 8 + nlen > rec {
                    return Err(corrupt(format!(
                        "bad directory entry in inode {} block {bi}",
                        inode.ino
                    )));
                }
                let name = &blk[pos + 8..pos + 8 + nlen];
                if ino != 0 && name != b"." && name != b".." {
                    out.push((name.to_vec(), ino, blk[pos + 7]));
                }
                pos += rec;
            }
        }
        Ok(out)
    }

    /// Visit every path depth-first in name order, starting with the root (`/`).
    pub fn walk(&mut self, f: &mut WalkFn<'_>) -> Result<()> {
        let root = self.inode(ROOT_INO)?;
        f(self, b"/", &root)?;
        self.walk_dir(b"", &root, f, 0)
    }

    fn walk_dir(
        &mut self,
        prefix: &[u8],
        dir: &InodeInfo,
        f: &mut WalkFn<'_>,
        depth: u32,
    ) -> Result<()> {
        if depth > 4096 {
            return Err(corrupt("directory tree too deep (loop?)"));
        }
        let mut entries = self.read_dir(dir)?;
        entries.sort();
        for (name, ino, _) in entries {
            let mut path = prefix.to_vec();
            path.push(b'/');
            path.extend_from_slice(&name);
            let inode = self.inode(ino)?;
            f(self, &path, &inode)?;
            if inode.is_dir() {
                self.walk_dir(&path, &inode, f, depth + 1)?;
            }
        }
        Ok(())
    }
}
