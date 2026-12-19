//! Copy a (possibly damaged) image into a new one, file by file.
//!
//! For a writable disk made without a journal: the new image has one, and is
//! consistent whatever state the old one is in. Only the directory tree is
//! trusted, not bitmaps or counts. What cannot be read (an entry pointing at
//! an inode that was never written, a broken extent tree) is left out and
//! reported; the old image is never written to.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use crate::error::{Error, Result};
use crate::layout::*;
use crate::reader::{Ext4Image, InodeInfo};
use crate::writer::{ImageBuilder, ImageOptions, Metadata, Special};
use crate::xattr;

/// Larger than any file a sandbox disk holds: a size above it is damage.
const MAX_FILE_BYTES: u64 = 1 << 40;

/// What [`rebuild_image`] did.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RebuildReport {
    /// Entries copied (directories, files, links, devices).
    pub copied: u64,
    /// Paths left out because the old image could not say what they were.
    pub lost: Vec<Vec<u8>>,
}

/// Whether the image at `path` has a journal.
pub fn has_journal(path: impl AsRef<Path>) -> Result<bool> {
    Ok(Ext4Image::open(path)?.has_journal)
}

/// Build `dst` with `opts` from the tree of `src`. Fails when the root
/// directory itself cannot be read, or `dst` has no room.
pub fn rebuild_image(
    src: impl AsRef<Path>,
    dst: impl AsRef<Path>,
    opts: ImageOptions,
) -> Result<RebuildReport> {
    let mut old = Ext4Image::open(src)?;
    let root = old.inode(ROOT_INO)?;
    if !root.is_dir() {
        return Err(Error::Corrupt("the root inode is not a directory".into()));
    }
    let mut copy = Copy {
        new: ImageBuilder::create(dst, opts)?,
        links: HashMap::new(),
        dirs: HashSet::from([ROOT_INO]),
        report: RebuildReport::default(),
    };
    let meta = copy.metadata(&mut old, &root, b"/");
    copy.new.add_dir(b"/", &meta)?;
    let entries = old.read_dir(&root)?;
    copy.entries(&mut old, b"", entries, 0)?;
    copy.new.finish()?;
    Ok(copy.report)
}

struct Copy {
    new: ImageBuilder,
    /// Where an inode with several links was copied first.
    links: HashMap<u32, Vec<u8>>,
    dirs: HashSet<u32>,
    report: RebuildReport,
}

impl Copy {
    /// The inode's owner, mode, times and attributes; attributes that cannot
    /// be read are left out and reported.
    fn metadata(&mut self, old: &mut Ext4Image, i: &InodeInfo, path: &[u8]) -> Metadata {
        let xattrs = old.xattrs(i).ok().filter(|xs| xattr::fit(xs));
        let xattrs = xattrs.unwrap_or_else(|| {
            self.report.lost.push([path, b" (attributes)"].concat());
            Vec::new()
        });
        Metadata {
            mode: (i.mode & 0o7777) as u32,
            uid: i.uid,
            gid: i.gid,
            atime: i.atime,
            mtime: i.mtime,
            ctime: i.ctime,
            xattrs,
        }
    }

    fn entries(
        &mut self,
        old: &mut Ext4Image,
        dir: &[u8],
        mut entries: Vec<(Vec<u8>, u32, u8)>,
        depth: u32,
    ) -> Result<()> {
        entries.sort();
        for (name, ino, kind) in entries {
            let path = [dir, b"/", &name].concat();
            // The new image has its own.
            if path == b"/lost+found" {
                continue;
            }
            match self.entry(old, &path, ino, kind, depth) {
                Ok(()) => self.report.copied += 1,
                // Damage (and an entry no Linux system can hold) costs that entry only.
                Err(Error::Corrupt(_) | Error::AlreadyExists(_) | Error::InvalidPath { .. }) => {
                    self.report.lost.push(path)
                }
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }

    fn entry(
        &mut self,
        old: &mut Ext4Image,
        path: &[u8],
        ino: u32,
        kind: u8,
        depth: u32,
    ) -> Result<()> {
        let corrupt = |what: &str| Err(Error::Corrupt(what.into()));
        let i = old.inode(ino)?;
        // Never written, freed, or used again for something else.
        if i.links == 0 || dirent_type(i.mode) == 0 || dirent_type(i.mode) != kind {
            return corrupt("not the inode its entry names");
        }
        if let Some(first) = self.links.get(&ino) {
            return self.new.add_hardlink(path, first);
        }
        match i.file_type() {
            S_IFDIR => {
                if depth > 2048 || !self.dirs.insert(ino) {
                    return corrupt("directory loop");
                }
                // Read before it is added: an unreadable one is left out.
                let entries = old.read_dir(&i)?;
                let meta = self.metadata(old, &i, path);
                self.new.add_dir(path, &meta)?;
                self.entries(old, path, entries, depth + 1)?;
            }
            S_IFREG => {
                if i.size > MAX_FILE_BYTES {
                    return corrupt("impossible size");
                }
                // The extents are checked here, before the file is added.
                let mut content = old.content(&i)?;
                let meta = self.metadata(content.image(), &i, path);
                self.new.add_file(path, &meta, &mut content)?;
            }
            S_IFLNK => {
                if i.size == 0 || i.size > 4095 {
                    return corrupt("impossible link target");
                }
                let mut target = Vec::new();
                old.read_content(&i, &mut target)?;
                let meta = self.metadata(old, &i, path);
                self.new.add_symlink(path, &target, &meta)?;
            }
            _ => {
                let special = match (i.file_type(), i.device()) {
                    (S_IFIFO, _) => Special::Fifo,
                    (S_IFSOCK, _) => Special::Socket,
                    (_, Some(d)) => d,
                    _ => return corrupt("unknown type"),
                };
                let meta = self.metadata(old, &i, path);
                self.new.add_special(path, special, &meta)?;
            }
        }
        if i.links > 1 && !i.is_dir() {
            self.links.insert(ino, path.to_vec());
        }
        Ok(())
    }
}
