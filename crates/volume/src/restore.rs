//! Restore a disk from a checkpoint.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use nanosb_platform::sparse::mark_sparse;
use tempfile::TempPath;
use uuid::Uuid;

use crate::block::{self, BlockId, BLOCK_BYTES};
use crate::error::{Error, Result};
use crate::files::sync_parent;
use crate::keys::SetKeys;
use crate::list::{Checkpoint, Metadata};
use crate::store::BlockStore;

/// Write the disk of `checkpoint` to the new file `dst` (sparse, readable by
/// the owner only) and return what the checkpoint says about itself.
///
/// The largest disk is `max_disk_bytes`: a larger one is refused before a file
/// is made, whatever the list says.
///
/// `have` is an earlier disk of the volume, if there is one: a block that lies there
/// at the same place is not read from the store. It is known by its content, so the
/// disk may be of any age, or damaged.
///
/// The disk is written to `<dst>.partial`, and gets its name only when every
/// block was checked and all is on the disk. On an error there is no `dst`
/// and the partial file is deleted. Only a killed process leaves it; the next
/// restore then fails with [`Error::PartialExists`] until the caller, who
/// knows that no other restore is running, deletes it.
pub fn restore(
    store: &dyn BlockStore,
    keys: &SetKeys,
    checkpoint: Uuid,
    max_disk_bytes: u64,
    have: Option<&Path>,
    dst: &Path,
) -> Result<Metadata> {
    // Also a link that leads nowhere.
    if dst.symlink_metadata().is_ok() {
        return Err(Error::DestinationExists(dst.to_path_buf()));
    }
    let Checkpoint { metadata, blocks } = Checkpoint::load(store, keys, checkpoint)?;
    if metadata.disk_bytes > max_disk_bytes {
        return Err(Error::DiskTooLarge {
            bytes: metadata.disk_bytes,
            limit: max_disk_bytes,
        });
    }

    let partial = partial_path(dst);
    let mut file = create_new(&partial).map_err(|e| match e.kind() {
        io::ErrorKind::AlreadyExists => Error::PartialExists(partial.clone()),
        _ => Error::io(&partial)(e),
    })?;
    // From here on every way out deletes the partial file.
    let guard = TempPath::try_from_path(&partial).map_err(Error::io(&partial))?;
    let mut have = open(have)?;
    let mut write = || -> Result<()> {
        mark_sparse(&file);
        file.set_len(metadata.disk_bytes)
            .map_err(Error::io(&partial))?;
        for (position, id) in &blocks {
            let start = u64::from(*position) * BLOCK_BYTES as u64;
            let content = match known(keys, &mut have, *position, *id)? {
                Some(content) => content,
                None => block::open(keys, *id, &store.get(id)?)?,
            };
            file.seek(SeekFrom::Start(start))
                .and_then(|_| file.write_all(&content))
                .map_err(Error::io(&partial))?;
        }
        file.sync_all().map_err(Error::io(&partial))
    };
    let written = write();
    // Windows neither renames nor deletes an open file.
    drop(file);
    written?;
    guard
        .persist_noclobber(dst)
        .map_err(|e| match e.error.kind() {
            io::ErrorKind::AlreadyExists => Error::DestinationExists(dst.to_path_buf()),
            _ => Error::io(dst)(e.error),
        })?;
    sync_parent(dst).map_err(|e| {
        // The name may not outlive a power cut, so the restore has failed.
        let _ = fs::remove_file(dst);
        Error::io(dst)(e)
    })?;
    Ok(metadata)
}

/// The blocks of `checkpoint` that the earlier disk `have` does not hold at their
/// places, each once: what [`restore`] will read from the store.
pub fn missing(
    keys: &SetKeys,
    checkpoint: &Checkpoint,
    have: Option<&Path>,
) -> Result<Vec<BlockId>> {
    let mut have = open(have)?;
    let (mut seen, mut out) = (HashSet::new(), Vec::new());
    for (position, id) in checkpoint.blocks() {
        if known(keys, &mut have, position, id)?.is_none() && seen.insert(id) {
            out.push(id);
        }
    }
    Ok(out)
}

/// An earlier disk with its path.
type Earlier<'a> = Option<(&'a Path, File)>;

fn open(have: Option<&Path>) -> Result<Earlier<'_>> {
    have.map(|path| Ok((path, File::open(path).map_err(Error::io(path))?)))
        .transpose()
}

/// The content of the block `id`, when `have` holds it at `position`.
fn known(
    keys: &SetKeys,
    have: &mut Earlier<'_>,
    position: u32,
    id: BlockId,
) -> Result<Option<Vec<u8>>> {
    let Some((path, disk)) = have else {
        return Ok(None);
    };
    let start = u64::from(position) * BLOCK_BYTES as u64;
    let content = read_block(disk, start).map_err(Error::io(path))?;
    Ok(content.filter(|content| BlockId::of(keys, content) == id))
}

/// The block at `start` of `disk`, or `None` past its end.
fn read_block(disk: &mut File, start: u64) -> io::Result<Option<Vec<u8>>> {
    let mut content = vec![0; BLOCK_BYTES];
    disk.seek(SeekFrom::Start(start))?;
    match disk.read_exact(&mut content) {
        Ok(()) => Ok(Some(content)),
        Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(None),
        Err(e) => Err(e),
    }
}

fn partial_path(dst: &Path) -> PathBuf {
    let mut name = OsString::from(dst);
    name.push(".partial");
    name.into()
}

/// A new file that only its owner can read: the disk holds a user's files.
fn create_new(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}
