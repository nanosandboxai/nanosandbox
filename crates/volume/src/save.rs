//! Save a disk as a checkpoint.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::ops::Range;
use std::path::Path;

use nanosb_platform::sparse::data_ranges;

use crate::block::{self, BlockId, BLOCK_BYTES};
use crate::error::{Error, Result};
use crate::keys::SetKeys;
use crate::list::{block_count, Checkpoint, Metadata};
use crate::store::BlockStore;

/// Which part of the disk [`save`] reads.
#[derive(Clone, Copy, Debug)]
pub enum Scope<'a> {
    /// All data on the disk.
    Full,
    /// Only these byte ranges. Everything else is as in the checkpoint
    /// `metadata.previous`, which must be in the same store with all its
    /// blocks; they are not looked up again. The caller answers for the
    /// ranges: a change outside them is lost.
    Changed(&'a [Range<u64>]),
}

/// What a save did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Saved {
    /// Blocks in the checkpoint.
    pub blocks: usize,
    /// Blocks that the store did not have yet.
    pub new_blocks: usize,
    /// The size of those blocks as stored.
    pub new_bytes: u64,
}

/// Save the disk image at `disk` as the checkpoint `metadata.checkpoint`.
///
/// **Nothing may write to `disk` meanwhile.** Pass a clone or the disk of a
/// stopped sandbox; otherwise the checkpoint mixes several states of it.
///
/// The list is stored last, so a save that fails or is cut short leaves no
/// checkpoint, only blocks that a later save can use.
pub fn save(
    store: &dyn BlockStore,
    keys: &SetKeys,
    disk: &Path,
    metadata: Metadata,
    scope: Scope<'_>,
) -> Result<Saved> {
    let disk_blocks = block_count(metadata.disk_bytes)?;
    let mut file = File::open(disk).map_err(Error::io(disk))?;
    let found = file.metadata().map_err(Error::io(disk))?.len();
    if found != metadata.disk_bytes {
        return Err(Error::DiskSizeDiffers {
            expected: metadata.disk_bytes,
            found,
        });
    }

    let (mut blocks, positions) = match scope {
        Scope::Full => {
            // A file system may report data that it has not written out yet
            // as a hole, and a hole is not saved.
            #[cfg(unix)]
            file.sync_all().map_err(Error::io(disk))?;
            let ranges = data_ranges(disk).map_err(Error::io(disk))?;
            let ranges = ranges.iter().map(|(start, len)| *start..start + len);
            (BTreeMap::new(), positions(ranges, found)?)
        }
        Scope::Changed(ranges) => {
            let previous = metadata.previous.ok_or(Error::NoPrevious)?;
            let previous = Checkpoint::load(store, keys, previous)?;
            let mut blocks = previous.blocks;
            // Of a smaller disk; and what a larger one has more was not in
            // the previous checkpoint, so it counts as changed.
            blocks.split_off(&disk_blocks);
            let grown = previous.metadata.disk_bytes.min(found)..found;
            let ranges = ranges.iter().cloned().chain([grown]);
            (blocks, positions(ranges, found)?)
        }
    };

    let (mut new_blocks, mut new_bytes) = (0, 0);
    let mut content = vec![0u8; BLOCK_BYTES];
    for position in positions {
        file.seek(SeekFrom::Start(u64::from(position) * BLOCK_BYTES as u64))
            .and_then(|_| file.read_exact(&mut content))
            .map_err(Error::io(disk))?;
        if content.iter().all(|b| *b == 0) {
            blocks.remove(&position);
            continue;
        }
        let id = BlockId::of(keys, &content);
        if !store.has(&id)? {
            let object = block::seal(keys, id, &content)?;
            store.put(&id, &object)?;
            new_blocks += 1;
            new_bytes += object.len() as u64;
        }
        blocks.insert(position, id);
    }

    let checkpoint = Checkpoint { metadata, blocks };
    store.put_list(checkpoint.metadata.checkpoint, &checkpoint.seal(keys)?)?;
    Ok(Saved {
        blocks: checkpoint.blocks.len(),
        new_blocks,
        new_bytes,
    })
}

/// The positions of all blocks that `ranges` touch, on a disk of `disk_bytes`.
fn positions(ranges: impl Iterator<Item = Range<u64>>, disk_bytes: u64) -> Result<BTreeSet<u32>> {
    let block = BLOCK_BYTES as u64;
    let mut out = BTreeSet::new();
    for Range { start, end } in ranges {
        if start > end || end > disk_bytes {
            return Err(Error::ChangedRange { start, end });
        }
        if start < end {
            // Fits: `block_count` has checked the size of the disk.
            out.extend((start / block) as u32..end.div_ceil(block) as u32);
        }
    }
    Ok(out)
}
