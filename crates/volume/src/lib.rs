//! Volume checkpoints: save a disk image as encrypted blocks and restore it
//! exactly. No VM, no network, no knowledge of the file system on the disk.
//!
//! The format, version 1, is described in `docs/decisions/volume-checkpoints.md`.

mod block;
mod envelope;
mod error;
mod files;
#[cfg(test)]
mod golden;
mod keys;
mod list;
mod restore;
mod save;
mod store;

pub use block::{BlockId, BLOCK_BYTES};
pub use error::{Error, Object, Result};
pub use keys::{SetKeys, VolumeKey};
pub use list::{Arch, Checkpoint, Metadata, Reason};
pub use restore::{missing, restore};
pub use save::{save, Saved, Scope};
pub use store::{BlockStore, DirStore};
