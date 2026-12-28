//! Streaming ext4 image writer (WIN-26).
//!
//! The image is a sparse raw file: only metadata and non-zero data blocks are
//! written (all-zero file blocks become holes). Data blocks are allocated
//! sequentially, so the used blocks of every block group form a prefix; the
//! metadata (inodes, directories, bitmaps, descriptors, superblocks) is kept in
//! memory and written by [`ImageBuilder::finish`]. File contents are streamed
//! straight into the image and never buffered whole.

use std::collections::BTreeMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::error::{DisplayPath, Error, Result};
use crate::journal::{self, JOURNAL_INO};
use crate::layout::*;
use crate::xattr::{self, DiskXattr};

/// Seconds + nanoseconds since the Unix epoch.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Timestamp {
    pub sec: i64,
    pub nsec: u32,
}

impl Timestamp {
    pub const fn new(sec: i64, nsec: u32) -> Self {
        Timestamp { sec, nsec }
    }
}

/// Ownership, permissions, timestamps and extended attributes of an entry.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Metadata {
    /// Permission bits including set-uid/set-gid/sticky (`0o7777`); file-type bits are ignored.
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub atime: Timestamp,
    pub mtime: Timestamp,
    pub ctime: Timestamp,
    /// Extended attributes as (full name, value), e.g. `security.capability`.
    pub xattrs: Vec<(Vec<u8>, Vec<u8>)>,
}

impl Metadata {
    /// Metadata with the given permission bits, owned by root, all times zero.
    pub fn with_mode(mode: u32) -> Self {
        Metadata {
            mode,
            ..Default::default()
        }
    }
}

/// Kinds of special file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Special {
    Char { major: u32, minor: u32 },
    Block { major: u32, minor: u32 },
    Fifo,
    Socket,
}

/// Options for [`ImageBuilder`].
#[derive(Debug, Clone)]
pub struct ImageOptions {
    /// Image size in bytes; rounded down to a multiple of 4096.
    pub size: u64,
    /// Number of inodes (rounded up to fill whole inode-table blocks);
    /// default one per 16 KiB.
    pub inodes: Option<u32>,
    /// File-system UUID.
    pub uuid: [u8; 16],
    /// Volume label (at most 16 bytes).
    pub label: Vec<u8>,
    /// Superblock creation/write time.
    pub timestamp: u32,
    /// Give the image a journal, so it survives its VM being killed while
    /// the guest writes. Any image mounted read-write needs one. An image of
    /// fewer than 2048 blocks (8 MiB) gets none, as with `mke2fs`: the
    /// smallest journal would fill it.
    pub journal: bool,
}

impl ImageOptions {
    pub fn new(size: u64) -> Self {
        ImageOptions {
            size,
            inodes: None,
            uuid: *b"nanosb-ext4-root",
            label: Vec::new(),
            timestamp: 0,
            journal: false,
        }
    }

    /// For an empty disk that a guest writes to.
    pub fn writable(size: u64) -> Self {
        ImageOptions {
            label: b"nanosb-rw".to_vec(),
            journal: true,
            ..ImageOptions::new(size)
        }
    }
}

/// Counters returned by [`ImageBuilder::finish`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageStats {
    pub blocks_count: u64,
    pub free_blocks: u64,
    pub inodes_count: u32,
    pub free_inodes: u32,
}

#[derive(Debug, Clone, Copy)]
struct Extent {
    logical: u32,
    len: u32,
    physical: u64,
}

#[derive(Debug)]
enum Data {
    None,
    /// Fast symlink target or device numbers, stored in `i_block`.
    Inline([u8; 60]),
    Extents(Vec<Extent>),
    Dir(Box<Dir>),
}

#[derive(Debug, Default)]
struct Dir {
    parent: u32,
    entries: BTreeMap<Vec<u8>, u32>,
    subdirs: u32,
}

#[derive(Debug)]
struct Inode {
    mode: u16,
    uid: u32,
    gid: u32,
    atime: Timestamp,
    mtime: Timestamp,
    ctime: Timestamp,
    links: u32,
    size: u64,
    data: Data,
    xattrs: Vec<DiskXattr>,
    /// Blocks allocated for this inode (data, tree, xattr), in 4 KiB units.
    blocks: u64,
    flags: u32,
    i_block: [u8; 60],
    file_acl: u64,
    inline_xattrs: Option<Vec<u8>>,
}

impl Inode {
    fn new(mode: u16, meta: &Metadata, xattrs: Vec<DiskXattr>) -> Self {
        Inode {
            mode,
            uid: meta.uid,
            gid: meta.gid,
            atime: meta.atime,
            mtime: meta.mtime,
            ctime: meta.ctime,
            links: 1,
            size: 0,
            data: Data::None,
            xattrs,
            blocks: 0,
            flags: 0,
            i_block: [0; 60],
            file_acl: 0,
            inline_xattrs: None,
        }
    }

    fn is_dir(&self) -> bool {
        self.mode & S_IFMT == S_IFDIR
    }
}

/// Sequential block allocator over the data areas of the block groups.
#[derive(Debug)]
struct Allocator {
    group: u32,
    next: u64,
    /// Used blocks (metadata + data) at the start of each group.
    used: Vec<u64>,
}

impl Allocator {
    fn new(geo: &Geometry) -> Self {
        Allocator {
            group: 0,
            next: geo.data_start(0),
            used: (0..geo.groups).map(|g| geo.overhead(g)).collect(),
        }
    }

    /// Allocate up to `max` contiguous blocks; returns (first block, count).
    fn alloc(&mut self, geo: &Geometry, max: u64) -> Result<(u64, u64)> {
        loop {
            let end = geo.group_first_block(self.group) + geo.group_blocks(self.group);
            if self.next < end {
                let n = max.min(end - self.next);
                let start = self.next;
                self.next += n;
                self.used[self.group as usize] += n;
                return Ok((start, n));
            }
            if self.group + 1 >= geo.groups {
                return Err(Error::NoSpace {
                    blocks: geo.blocks_count,
                });
            }
            self.group += 1;
            self.next = geo.data_start(self.group);
        }
    }
}

/// Builds an ext4 image file entry by entry; call [`ImageBuilder::finish`] at the end.
///
/// Paths are Linux byte paths relative to the image root (`usr/bin/env`,
/// leading `/` and `.` components ignored). Missing parent directories are
/// created with mode 0755, owner 0:0; a later [`ImageBuilder::add_dir`] for
/// an existing directory updates its metadata.
pub struct ImageBuilder {
    file: File,
    geo: Geometry,
    alloc: Allocator,
    inodes: Vec<Inode>,
    opts: ImageOptions,
    buf: Vec<u8>,
}

const STREAM_BLOCKS: usize = 256;

impl ImageBuilder {
    /// Create (or truncate) the image file at `path`.
    pub fn create(path: impl AsRef<Path>, opts: ImageOptions) -> Result<Self> {
        let geo = Geometry::new(opts.size, opts.inodes)?;
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(true)
            .open(path)?;
        Self::with_geometry(file, geo, opts)
    }

    /// Build into an already open, writable file; it is truncated to the image size.
    pub fn new(file: File, opts: ImageOptions) -> Result<Self> {
        let geo = Geometry::new(opts.size, opts.inodes)?;
        file.set_len(0)?;
        Self::with_geometry(file, geo, opts)
    }

    fn with_geometry(file: File, geo: Geometry, opts: ImageOptions) -> Result<Self> {
        if opts.label.len() > 16 {
            return Err(Error::InvalidOptions(
                "volume label longer than 16 bytes".into(),
            ));
        }
        crate::sparse::mark_sparse(&file);
        file.set_len(geo.blocks_count * BLOCK_SIZE)?;
        let alloc = Allocator::new(&geo);
        let mut b = ImageBuilder {
            file,
            geo,
            alloc,
            inodes: Vec::new(),
            opts,
            buf: vec![0u8; STREAM_BLOCKS * BLOCK_SIZE_USIZE],
        };
        // Reserved inodes 1..=10 (all zero on disk).
        for _ in 1..FIRST_INO {
            b.inodes
                .push(Inode::new(0, &Metadata::default(), Vec::new()));
        }
        let root = &mut b.inodes[(ROOT_INO - 1) as usize];
        root.mode = S_IFDIR | 0o755;
        root.links = 2;
        root.data = Data::Dir(Box::new(Dir {
            parent: ROOT_INO,
            ..Default::default()
        }));
        let lf = b.new_inode(
            S_IFDIR | 0o700,
            &Metadata::with_mode(0o700),
            Vec::new(),
            b"lost+found",
        )?;
        debug_assert_eq!(lf, FIRST_INO);
        b.inodes[(lf - 1) as usize].data = Data::Dir(Box::new(Dir {
            parent: ROOT_INO,
            ..Default::default()
        }));
        b.link(ROOT_INO, b"lost+found".to_vec(), lf);
        // As `mke2fs`: an image too small for a journal gets none.
        if b.opts.journal && journal::default_blocks(b.geo.blocks_count) == 0 {
            b.opts.journal = false;
        }
        if b.opts.journal {
            b.add_journal()?;
        }
        Ok(b)
    }

    /// An empty journal in its reserved inode, at the start of the image:
    /// the first allocation, so its extents are few enough for the inode
    /// (and for the superblock's backup of it).
    fn add_journal(&mut self) -> Result<()> {
        let blocks = journal::default_blocks(self.geo.blocks_count);
        let mut extents = Vec::new();
        let mut at = 0;
        while at < blocks {
            let (start, n) = self.alloc.alloc(&self.geo, (blocks - at) as u64)?;
            push_extent(&mut extents, at, n as u32, start);
            at += n as u32;
        }
        let first = extents[0].physical;
        let uuid = self.opts.uuid;
        self.write_block(first, &journal::superblock(blocks, &uuid))?;
        let inode = self.inode_mut(JOURNAL_INO);
        inode.mode = S_IFREG | 0o600;
        inode.size = blocks as u64 * BLOCK_SIZE;
        inode.blocks = blocks as u64;
        inode.data = Data::Extents(extents);
        Ok(())
    }

    /// Inodes still available.
    pub fn free_inodes(&self) -> u32 {
        self.geo.inodes_count() - self.inodes.len() as u32
    }

    fn new_inode(
        &mut self,
        mode: u16,
        meta: &Metadata,
        xattrs: Vec<DiskXattr>,
        _path: &[u8],
    ) -> Result<u32> {
        if self.inodes.len() as u32 >= self.geo.inodes_count() {
            return Err(Error::NoInodes {
                inodes: self.geo.inodes_count(),
            });
        }
        self.inodes.push(Inode::new(mode, meta, xattrs));
        Ok(self.inodes.len() as u32)
    }

    fn inode(&self, ino: u32) -> &Inode {
        &self.inodes[(ino - 1) as usize]
    }

    fn inode_mut(&mut self, ino: u32) -> &mut Inode {
        &mut self.inodes[(ino - 1) as usize]
    }

    fn dir_mut(&mut self, ino: u32) -> &mut Dir {
        match &mut self.inode_mut(ino).data {
            Data::Dir(d) => d,
            _ => unreachable!("inode {ino} is not a directory"),
        }
    }

    fn lookup(&self, dir: u32, name: &[u8]) -> Option<u32> {
        match &self.inode(dir).data {
            Data::Dir(d) => d.entries.get(name).copied(),
            _ => None,
        }
    }

    fn link(&mut self, dir: u32, name: Vec<u8>, ino: u32) {
        let is_dir = self.inode(ino).is_dir();
        let d = self.dir_mut(dir);
        d.entries.insert(name, ino);
        if is_dir {
            d.subdirs += 1;
        }
    }

    /// Split and validate a path into components.
    fn components(path: &[u8]) -> Result<Vec<&[u8]>> {
        let mut out = Vec::new();
        for c in path.split(|&b| b == b'/') {
            if c.is_empty() || c == b"." {
                continue;
            }
            let bad = |reason| {
                Err(Error::InvalidPath {
                    path: path.into(),
                    reason,
                })
            };
            if c == b".." {
                return bad("contains `..`");
            }
            if c.contains(&0) {
                return bad("contains a NUL byte");
            }
            if c.len() > 255 {
                return bad("component longer than 255 bytes");
            }
            out.push(c);
        }
        Ok(out)
    }

    /// Resolve the parent directory of `path` (creating missing directories)
    /// and return (parent inode, final name). `None` name means the root.
    fn parent_of<'p>(&mut self, path: &'p [u8]) -> Result<(u32, Option<&'p [u8]>)> {
        let comps = Self::components(path)?;
        let Some((last, dirs)) = comps.split_last() else {
            return Ok((ROOT_INO, None));
        };
        let mut cur = ROOT_INO;
        for c in dirs {
            cur = match self.lookup(cur, c) {
                Some(ino) if self.inode(ino).is_dir() => ino,
                Some(_) => return Err(Error::NotADirectory(path.into())),
                None => {
                    let meta = Metadata::with_mode(0o755);
                    let ino = self.new_inode(S_IFDIR | 0o755, &meta, Vec::new(), path)?;
                    self.inode_mut(ino).links = 2;
                    self.inode_mut(ino).data = Data::Dir(Box::new(Dir {
                        parent: cur,
                        ..Default::default()
                    }));
                    self.link(cur, c.to_vec(), ino);
                    ino
                }
            };
        }
        Ok((cur, Some(last)))
    }

    fn convert_xattrs(path: &[u8], meta: &Metadata) -> Result<Vec<DiskXattr>> {
        let mut out = Vec::with_capacity(meta.xattrs.len());
        for (name, value) in &meta.xattrs {
            let x = xattr::to_disk(name, value).ok_or_else(|| Error::UnsupportedXattr {
                path: path.into(),
                name: String::from_utf8_lossy(name).into_owned(),
            })?;
            out.retain(|o: &DiskXattr| !(o.index == x.index && o.name == x.name));
            out.push(x);
        }
        xattr::sort(&mut out);
        if !out.is_empty() && xattr::encode_block(&out).is_none() {
            return Err(Error::XattrTooLarge(path.into()));
        }
        Ok(out)
    }

    /// Create a new non-directory inode at `path`.
    fn add_leaf(&mut self, path: &[u8], mode: u16, meta: &Metadata) -> Result<u32> {
        let xattrs = Self::convert_xattrs(path, meta)?;
        let (parent, name) = self.parent_of(path)?;
        let Some(name) = name else {
            return Err(Error::AlreadyExists(path.into()));
        };
        if self.lookup(parent, name).is_some() {
            return Err(Error::AlreadyExists(path.into()));
        }
        let ino = self.new_inode(mode, meta, xattrs, path)?;
        self.link(parent, name.to_vec(), ino);
        Ok(ino)
    }

    /// Add a directory, or update the metadata of an existing one (also the root: `/`).
    pub fn add_dir(&mut self, path: impl AsRef<[u8]>, meta: &Metadata) -> Result<()> {
        let path = path.as_ref();
        let xattrs = Self::convert_xattrs(path, meta)?;
        let (parent, name) = self.parent_of(path)?;
        let mode = S_IFDIR | (meta.mode & 0o7777) as u16;
        let existing = match name {
            None => Some(ROOT_INO),
            Some(n) => self.lookup(parent, n),
        };
        match existing {
            Some(ino) if self.inode(ino).is_dir() => {
                let links = self.inode(ino).links;
                let data = std::mem::replace(&mut self.inode_mut(ino).data, Data::None);
                let mut inode = Inode::new(mode, meta, xattrs);
                inode.links = links;
                inode.data = data;
                *self.inode_mut(ino) = inode;
            }
            Some(_) => return Err(Error::AlreadyExists(path.into())),
            None => {
                let ino = self.new_inode(mode, meta, xattrs, path)?;
                self.inode_mut(ino).links = 2;
                self.inode_mut(ino).data = Data::Dir(Box::new(Dir {
                    parent,
                    ..Default::default()
                }));
                self.link(parent, name.unwrap_or_default().to_vec(), ino);
            }
        }
        Ok(())
    }

    /// Add a regular file whose content is read from `content` until EOF.
    /// Returns the file size.
    pub fn add_file(
        &mut self,
        path: impl AsRef<[u8]>,
        meta: &Metadata,
        content: &mut dyn Read,
    ) -> Result<u64> {
        let path = path.as_ref();
        let ino = self.add_leaf(path, S_IFREG | (meta.mode & 0o7777) as u16, meta)?;
        let (extents, size, blocks) = self.stream_content(path, content)?;
        let inode = self.inode_mut(ino);
        inode.size = size;
        inode.blocks = blocks;
        inode.data = Data::Extents(extents);
        Ok(size)
    }

    /// Stream `content` into newly allocated blocks; all-zero blocks become holes.
    fn stream_content(
        &mut self,
        path: &[u8],
        content: &mut dyn Read,
    ) -> Result<(Vec<Extent>, u64, u64)> {
        let mut extents: Vec<Extent> = Vec::new();
        let mut size: u64 = 0;
        let mut allocated: u64 = 0;
        let mut buf = std::mem::take(&mut self.buf);
        let result = (|| -> Result<()> {
            loop {
                let mut filled = 0;
                while filled < buf.len() {
                    match content.read(&mut buf[filled..]) {
                        Ok(0) => break,
                        Ok(n) => filled += n,
                        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                        Err(e) => return Err(e.into()),
                    }
                }
                if filled == 0 {
                    return Ok(());
                }
                let first_lblk = size / BLOCK_SIZE;
                size += filled as u64;
                if size.div_ceil(BLOCK_SIZE) > (1u64 << 32) {
                    return Err(Error::FileTooLarge(path.into()));
                }
                let nblocks = filled.div_ceil(BLOCK_SIZE_USIZE);
                buf[filled..nblocks * BLOCK_SIZE_USIZE].fill(0);
                let is_zero = |i: usize| {
                    buf[i * BLOCK_SIZE_USIZE..(i + 1) * BLOCK_SIZE_USIZE]
                        .iter()
                        .all(|&b| b == 0)
                };
                let mut i = 0;
                while i < nblocks {
                    if is_zero(i) {
                        i += 1;
                        continue;
                    }
                    let mut j = i + 1;
                    while j < nblocks && !is_zero(j) {
                        j += 1;
                    }
                    // Non-zero run [i, j).
                    let mut k = i;
                    while k < j {
                        let (start, n) = self.alloc.alloc(&self.geo, (j - k) as u64)?;
                        let n = n as usize;
                        self.file.seek(SeekFrom::Start(start * BLOCK_SIZE))?;
                        self.file
                            .write_all(&buf[k * BLOCK_SIZE_USIZE..(k + n) * BLOCK_SIZE_USIZE])?;
                        push_extent(&mut extents, first_lblk as u32 + k as u32, n as u32, start);
                        allocated += n as u64;
                        k += n;
                    }
                    i = j;
                }
                if filled < buf.len() {
                    return Ok(());
                }
            }
        })();
        self.buf = buf;
        result?;
        Ok((extents, size, allocated))
    }

    /// Add a symbolic link.
    pub fn add_symlink(
        &mut self,
        path: impl AsRef<[u8]>,
        target: impl AsRef<[u8]>,
        meta: &Metadata,
    ) -> Result<()> {
        let path = path.as_ref();
        let target = target.as_ref();
        if target.len() > 4095 {
            return Err(Error::SymlinkTooLong(path.into()));
        }
        if target.is_empty() || target.contains(&0) {
            return Err(Error::InvalidPath {
                path: path.into(),
                reason: "symlink target is empty or contains a NUL byte",
            });
        }
        let ino = self.add_leaf(path, S_IFLNK | (meta.mode & 0o7777) as u16, meta)?;
        if target.len() < 60 {
            let mut ib = [0u8; 60];
            ib[..target.len()].copy_from_slice(target);
            let inode = self.inode_mut(ino);
            inode.size = target.len() as u64;
            inode.data = Data::Inline(ib);
        } else {
            let (extents, size, blocks) = self.stream_content(path, &mut &target[..])?;
            let inode = self.inode_mut(ino);
            inode.size = size;
            inode.blocks = blocks;
            inode.data = Data::Extents(extents);
        }
        Ok(())
    }

    /// Add a device node, FIFO or socket.
    pub fn add_special(
        &mut self,
        path: impl AsRef<[u8]>,
        kind: Special,
        meta: &Metadata,
    ) -> Result<()> {
        let path = path.as_ref();
        let perm = (meta.mode & 0o7777) as u16;
        let (mode, dev) = match kind {
            Special::Char { major, minor } => (S_IFCHR | perm, Some((major, minor))),
            Special::Block { major, minor } => (S_IFBLK | perm, Some((major, minor))),
            Special::Fifo => (S_IFIFO | perm, None),
            Special::Socket => (S_IFSOCK | perm, None),
        };
        let ino = self.add_leaf(path, mode, meta)?;
        let mut ib = [0u8; 60];
        if let Some((major, minor)) = dev {
            if major < 256 && minor < 256 {
                put_u32(&mut ib, 0, (major << 8) | minor);
            } else {
                put_u32(
                    &mut ib,
                    4,
                    (minor & 0xff) | ((major & 0xfff) << 8) | ((minor & !0xff) << 12),
                );
            }
        }
        self.inode_mut(ino).data = Data::Inline(ib);
        Ok(())
    }

    /// Add a hard link at `path` to the existing non-directory `target`.
    pub fn add_hardlink(&mut self, path: impl AsRef<[u8]>, target: impl AsRef<[u8]>) -> Result<()> {
        let path = path.as_ref();
        let target = target.as_ref();
        let (tparent, tname) = self.parent_of_existing(target)?;
        let tino = match tname {
            None => return Err(Error::HardLinkToDirectory(target.into())),
            Some(n) => self
                .lookup(tparent, n)
                .ok_or_else(|| Error::NotFound(target.into()))?,
        };
        if self.inode(tino).is_dir() {
            return Err(Error::HardLinkToDirectory(target.into()));
        }
        if self.inode(tino).links >= 65000 {
            return Err(Error::TooManyLinks(target.into()));
        }
        let (parent, name) = self.parent_of(path)?;
        let Some(name) = name else {
            return Err(Error::AlreadyExists(path.into()));
        };
        if self.lookup(parent, name).is_some() {
            return Err(Error::AlreadyExists(path.into()));
        }
        self.inode_mut(tino).links += 1;
        self.link(parent, name.to_vec(), tino);
        Ok(())
    }

    /// Resolve the parent of an existing path without creating anything.
    fn parent_of_existing<'p>(&self, path: &'p [u8]) -> Result<(u32, Option<&'p [u8]>)> {
        let comps = Self::components(path)?;
        let Some((last, dirs)) = comps.split_last() else {
            return Ok((ROOT_INO, None));
        };
        let mut cur = ROOT_INO;
        for c in dirs {
            cur = match self.lookup(cur, c) {
                Some(ino) if self.inode(ino).is_dir() => ino,
                Some(_) => return Err(Error::NotADirectory(path.into())),
                None => return Err(Error::NotFound(path.into())),
            };
        }
        Ok((cur, Some(last)))
    }

    fn alloc_one(&mut self) -> Result<u64> {
        Ok(self.alloc.alloc(&self.geo, 1)?.0)
    }

    fn write_block(&mut self, block: u64, data: &[u8]) -> Result<()> {
        self.file.seek(SeekFrom::Start(block * BLOCK_SIZE))?;
        self.file.write_all(data)?;
        Ok(())
    }

    /// Serialise directory entries into blocks.
    fn dir_blocks(&self, ino: u32, dir: &Dir) -> Vec<u8> {
        let mut out: Vec<u8> = Vec::new();
        let mut block = vec![0u8; BLOCK_SIZE_USIZE];
        let mut pos = 0usize;
        let mut last: Option<usize> = None;
        let mut emit = |name: &[u8], child: u32, ftype: u8, out: &mut Vec<u8>| {
            let rec = (8 + name.len() + 3) & !3;
            if pos + rec > BLOCK_SIZE_USIZE {
                if let Some(l) = last {
                    put_u16(&mut block, l + 4, (BLOCK_SIZE_USIZE - l) as u16);
                }
                out.extend_from_slice(&block);
                block.fill(0);
                pos = 0;
            }
            put_u32(&mut block, pos, child);
            put_u16(&mut block, pos + 4, rec as u16);
            block[pos + 6] = name.len() as u8;
            block[pos + 7] = ftype;
            block[pos + 8..pos + 8 + name.len()].copy_from_slice(name);
            last = Some(pos);
            pos += rec;
        };
        emit(b".", ino, 2, &mut out);
        emit(b"..", dir.parent, 2, &mut out);
        for (name, &child) in &dir.entries {
            emit(name, child, dirent_type(self.inode(child).mode), &mut out);
        }
        if let Some(l) = last {
            put_u16(&mut block, l + 4, (BLOCK_SIZE_USIZE - l) as u16);
        }
        out.extend_from_slice(&block);
        out
    }

    /// Write all directories, extent trees, xattrs, inode tables, bitmaps,
    /// group descriptors and superblocks. Consumes the builder.
    pub fn finish(mut self) -> Result<ImageStats> {
        // Directories.
        for idx in 0..self.inodes.len() {
            let ino = idx as u32 + 1;
            let dir = match std::mem::replace(&mut self.inodes[idx].data, Data::None) {
                Data::Dir(d) => d,
                other => {
                    self.inodes[idx].data = other;
                    continue;
                }
            };
            let bytes = self.dir_blocks(ino, &dir);
            let mut extents = Vec::new();
            let nblocks = bytes.len() / BLOCK_SIZE_USIZE;
            let mut k = 0;
            while k < nblocks {
                let (start, n) = self.alloc.alloc(&self.geo, (nblocks - k) as u64)?;
                let n = n as usize;
                self.write_block(
                    start,
                    &bytes[k * BLOCK_SIZE_USIZE..(k + n) * BLOCK_SIZE_USIZE],
                )?;
                push_extent(&mut extents, k as u32, n as u32, start);
                k += n;
            }
            let links = if dir.subdirs + 2 >= 65000 {
                1
            } else {
                dir.subdirs + 2
            };
            let inode = &mut self.inodes[idx];
            inode.size = bytes.len() as u64;
            inode.blocks = nblocks as u64;
            inode.links = links;
            inode.data = Data::Extents(extents);
        }

        // Extent trees, inline data and xattrs.
        for idx in (ROOT_INO - 1) as usize..self.inodes.len() {
            let data = std::mem::replace(&mut self.inodes[idx].data, Data::None);
            match data {
                Data::None => {}
                Data::Inline(ib) => self.inodes[idx].i_block = ib,
                Data::Extents(extents) => {
                    let (ib, tree_blocks) = self.build_extent_tree(&extents)?;
                    let inode = &mut self.inodes[idx];
                    inode.i_block = ib;
                    inode.flags |= INODE_FLAG_EXTENTS;
                    inode.blocks += tree_blocks;
                }
                Data::Dir(_) => unreachable!(),
            }
            if !self.inodes[idx].xattrs.is_empty() {
                let xs = std::mem::take(&mut self.inodes[idx].xattrs);
                let area = INODE_SIZE as usize - GOOD_OLD_INODE_SIZE - EXTRA_ISIZE as usize;
                if let Some(enc) = xattr::encode_in_inode(&xs, area) {
                    self.inodes[idx].inline_xattrs = Some(enc);
                } else {
                    let block = xattr::encode_block(&xs).ok_or_else(|| {
                        Error::XattrTooLarge(DisplayPath(format!("inode {}", idx + 1).into_bytes()))
                    })?;
                    let b = self.alloc_one()?;
                    self.write_block(b, &block)?;
                    let inode = &mut self.inodes[idx];
                    inode.file_acl = b;
                    inode.blocks += 1;
                }
            }
        }

        let stats = self.write_metadata()?;
        self.file.flush()?;
        self.file.sync_all()?;
        Ok(stats)
    }

    /// Build the extent tree; returns the 60-byte root and the number of tree blocks.
    fn build_extent_tree(&mut self, extents: &[Extent]) -> Result<([u8; 60], u64)> {
        const PER_BLOCK: usize = (BLOCK_SIZE_USIZE - 12) / 12;
        // Each level: entries of (first logical block, encoded 12 bytes).
        let mut entries: Vec<(u32, [u8; 12])> = extents
            .iter()
            .map(|e| {
                let mut r = [0u8; 12];
                put_u32(&mut r, 0, e.logical);
                put_u16(&mut r, 4, e.len as u16);
                put_u16(&mut r, 6, (e.physical >> 32) as u16);
                put_u32(&mut r, 8, e.physical as u32);
                (e.logical, r)
            })
            .collect();
        let mut depth: u16 = 0;
        let mut tree_blocks = 0u64;
        while entries.len() > 4 {
            let mut next = Vec::with_capacity(entries.len().div_ceil(PER_BLOCK));
            for chunk in entries.chunks(PER_BLOCK) {
                let mut blk = vec![0u8; BLOCK_SIZE_USIZE];
                put_u16(&mut blk, 0, EXTENT_MAGIC);
                put_u16(&mut blk, 2, chunk.len() as u16);
                put_u16(&mut blk, 4, PER_BLOCK as u16);
                put_u16(&mut blk, 6, depth);
                for (i, (_, r)) in chunk.iter().enumerate() {
                    blk[12 + i * 12..24 + i * 12].copy_from_slice(r);
                }
                let b = self.alloc_one()?;
                self.write_block(b, &blk)?;
                tree_blocks += 1;
                let mut r = [0u8; 12];
                put_u32(&mut r, 0, chunk[0].0);
                put_u32(&mut r, 4, b as u32);
                put_u16(&mut r, 8, (b >> 32) as u16);
                next.push((chunk[0].0, r));
            }
            entries = next;
            depth += 1;
        }
        let mut ib = [0u8; 60];
        put_u16(&mut ib, 0, EXTENT_MAGIC);
        put_u16(&mut ib, 2, entries.len() as u16);
        put_u16(&mut ib, 4, 4);
        put_u16(&mut ib, 6, depth);
        for (i, (_, r)) in entries.iter().enumerate() {
            ib[12 + i * 12..24 + i * 12].copy_from_slice(r);
        }
        Ok((ib, tree_blocks))
    }

    fn encode_inode(inode: &Inode) -> [u8; INODE_SIZE as usize] {
        let mut b = [0u8; INODE_SIZE as usize];
        put_u16(&mut b, 0, inode.mode);
        put_u16(&mut b, 2, inode.uid as u16);
        put_u32(&mut b, 4, inode.size as u32);
        let (at, atx) = encode_time(inode.atime.sec, inode.atime.nsec);
        let (ct, ctx) = encode_time(inode.ctime.sec, inode.ctime.nsec);
        let (mt, mtx) = encode_time(inode.mtime.sec, inode.mtime.nsec);
        put_u32(&mut b, 8, at);
        put_u32(&mut b, 12, ct);
        put_u32(&mut b, 16, mt);
        put_u16(&mut b, 24, inode.gid as u16);
        put_u16(&mut b, 26, inode.links as u16);
        let sectors = inode.blocks * (BLOCK_SIZE / 512);
        let mut flags = inode.flags;
        let sectors = if sectors >= 1u64 << 48 {
            flags |= INODE_FLAG_HUGE_FILE;
            inode.blocks
        } else {
            sectors
        };
        put_u32(&mut b, 28, sectors as u32);
        put_u32(&mut b, 32, flags);
        b[40..100].copy_from_slice(&inode.i_block);
        put_u32(&mut b, 104, inode.file_acl as u32);
        put_u32(&mut b, 108, (inode.size >> 32) as u32);
        put_u16(&mut b, 116, (sectors >> 32) as u16);
        put_u16(&mut b, 118, (inode.file_acl >> 32) as u16);
        put_u16(&mut b, 120, (inode.uid >> 16) as u16);
        put_u16(&mut b, 122, (inode.gid >> 16) as u16);
        put_u16(&mut b, 128, EXTRA_ISIZE);
        put_u32(&mut b, 132, ctx);
        put_u32(&mut b, 136, mtx);
        put_u32(&mut b, 140, atx);
        put_u32(&mut b, 144, ct); // crtime = ctime
        put_u32(&mut b, 148, ctx);
        if let Some(x) = &inode.inline_xattrs {
            let off = GOOD_OLD_INODE_SIZE + EXTRA_ISIZE as usize;
            b[off..off + x.len()].copy_from_slice(x);
        }
        b
    }

    fn write_metadata(&mut self) -> Result<ImageStats> {
        let geo = self.geo.clone();
        let ipg = geo.inodes_per_group as usize;
        let used_inodes = self.inodes.len();
        let mut desc = vec![0u8; geo.gdt_blocks as usize * BLOCK_SIZE_USIZE];
        let mut free_blocks_total = 0u64;
        let mut free_inodes_total = 0u64;
        for g in 0..geo.groups {
            let gi = g as usize;
            // Inode table (only the used prefix is written).
            let first = gi * ipg;
            let used_i = used_inodes.saturating_sub(first).min(ipg);
            let mut dirs = 0u32;
            if used_i > 0 {
                let mut table =
                    vec![0u8; (used_i * INODE_SIZE as usize).next_multiple_of(BLOCK_SIZE_USIZE)];
                for k in 0..used_i {
                    let inode = &self.inodes[first + k];
                    if inode.mode & S_IFMT == S_IFDIR {
                        dirs += 1;
                    }
                    if inode.mode != 0 {
                        let off = k * INODE_SIZE as usize;
                        table[off..off + INODE_SIZE as usize]
                            .copy_from_slice(&Self::encode_inode(inode));
                    }
                }
                self.write_block(geo.inode_table(g), &table)?;
            }
            // Inode bitmap.
            let mut ibm = vec![0u8; BLOCK_SIZE_USIZE];
            set_bits(&mut ibm, 0, used_i);
            set_bits(&mut ibm, ipg, BLOCK_SIZE_USIZE * 8);
            self.write_block(geo.inode_bitmap(g), &ibm)?;
            // Block bitmap.
            let used_b = self.alloc.used[gi] as usize;
            let gblocks = geo.group_blocks(g) as usize;
            let mut bbm = vec![0u8; BLOCK_SIZE_USIZE];
            set_bits(&mut bbm, 0, used_b);
            set_bits(&mut bbm, gblocks, BLOCK_SIZE_USIZE * 8);
            self.write_block(geo.block_bitmap(g), &bbm)?;

            let free_b = (gblocks - used_b) as u32;
            let free_i = (ipg - used_i) as u32;
            free_blocks_total += free_b as u64;
            free_inodes_total += free_i as u64;
            let d = &mut desc[gi * DESC_SIZE as usize..(gi + 1) * DESC_SIZE as usize];
            put_u32(d, 0, geo.block_bitmap(g) as u32);
            put_u32(d, 4, geo.inode_bitmap(g) as u32);
            put_u32(d, 8, geo.inode_table(g) as u32);
            put_u16(d, 12, free_b as u16);
            put_u16(d, 14, free_i as u16);
            put_u16(d, 16, dirs as u16);
        }
        for g in 0..geo.groups {
            if !has_super(g) {
                continue;
            }
            let sb = self.superblock(g, free_blocks_total, free_inodes_total as u32);
            let first = geo.group_first_block(g);
            let mut blk = vec![0u8; BLOCK_SIZE_USIZE];
            let off = if g == 0 { 1024 } else { 0 };
            blk[off..off + 1024].copy_from_slice(&sb);
            self.write_block(first, &blk)?;
            self.write_block(first + 1, &desc)?;
        }
        Ok(ImageStats {
            blocks_count: geo.blocks_count,
            free_blocks: free_blocks_total,
            inodes_count: geo.inodes_count(),
            free_inodes: free_inodes_total as u32,
        })
    }

    fn superblock(&self, group: u32, free_blocks: u64, free_inodes: u32) -> Vec<u8> {
        let geo = &self.geo;
        let mut s = vec![0u8; 1024];
        put_u32(&mut s, 0, geo.inodes_count());
        put_u32(&mut s, 4, geo.blocks_count as u32);
        put_u32(&mut s, 8, 0); // reserved blocks
        put_u32(&mut s, 12, free_blocks as u32);
        put_u32(&mut s, 16, free_inodes);
        put_u32(&mut s, 20, 0); // first data block
        put_u32(&mut s, 24, LOG_BLOCK_SIZE);
        put_u32(&mut s, 28, LOG_BLOCK_SIZE);
        put_u32(&mut s, 32, BLOCKS_PER_GROUP as u32);
        put_u32(&mut s, 36, BLOCKS_PER_GROUP as u32);
        put_u32(&mut s, 40, geo.inodes_per_group);
        put_u32(&mut s, 48, self.opts.timestamp); // wtime
        put_u16(&mut s, 54, 0xFFFF); // max mount count: -1
        put_u16(&mut s, 56, SUPER_MAGIC);
        put_u16(&mut s, 58, 1); // clean
        put_u16(&mut s, 60, 1); // errors: continue
        put_u32(&mut s, 64, self.opts.timestamp); // lastcheck
        put_u32(&mut s, 76, 1); // dynamic revision
        put_u32(&mut s, 84, FIRST_INO);
        put_u16(&mut s, 88, INODE_SIZE as u16);
        put_u16(&mut s, 90, group as u16);
        put_u32(&mut s, 92, COMPAT_EXT_ATTR);
        if self.opts.journal {
            let j = self.inode(JOURNAL_INO);
            put_u32(&mut s, 92, COMPAT_EXT_ATTR | COMPAT_HAS_JOURNAL);
            put_u32(&mut s, 224, JOURNAL_INO);
            // Backup of the journal inode's block map and size, for e2fsck.
            s[253] = 1;
            s[268..328].copy_from_slice(&j.i_block);
            put_u32(&mut s, 328, (j.size >> 32) as u32);
            put_u32(&mut s, 332, j.size as u32);
        }
        put_u32(&mut s, 96, INCOMPAT_FILETYPE | INCOMPAT_EXTENTS);
        put_u32(
            &mut s,
            100,
            RO_COMPAT_SPARSE_SUPER
                | RO_COMPAT_LARGE_FILE
                | RO_COMPAT_HUGE_FILE
                | RO_COMPAT_DIR_NLINK
                | RO_COMPAT_EXTRA_ISIZE,
        );
        s[104..120].copy_from_slice(&self.opts.uuid);
        s[120..120 + self.opts.label.len()].copy_from_slice(&self.opts.label);
        s[236..252].copy_from_slice(&self.opts.uuid); // hash seed
        s[252] = 1; // def_hash_version: half_md4
        put_u32(&mut s, 264, self.opts.timestamp); // mkfs time
        put_u16(&mut s, 348, EXTRA_ISIZE);
        put_u16(&mut s, 350, EXTRA_ISIZE);
        put_u32(&mut s, 352, 1); // signed directory hash
        s
    }
}

fn push_extent(extents: &mut Vec<Extent>, logical: u32, len: u32, physical: u64) {
    if let Some(last) = extents.last_mut() {
        if last.logical as u64 + last.len as u64 == logical as u64
            && last.physical + last.len as u64 == physical
            && last.len + len <= MAX_EXTENT_LEN
        {
            last.len += len;
            return;
        }
    }
    let mut logical = logical;
    let mut physical = physical;
    let mut len = len;
    while len > 0 {
        let n = len.min(MAX_EXTENT_LEN);
        extents.push(Extent {
            logical,
            len: n,
            physical,
        });
        logical += n;
        physical += n as u64;
        len -= n;
    }
}

fn set_bits(bm: &mut [u8], from: usize, to: usize) {
    for bit in from..to.min(bm.len() * 8) {
        bm[bit / 8] |= 1 << (bit % 8);
    }
}
