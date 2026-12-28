//! Typed errors for saving and restoring checkpoints.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use uuid::Uuid;

use crate::block::BlockId;

/// What an error is about: one stored object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Object {
    /// A block of a disk.
    Block(BlockId),
    /// The list of the checkpoint with this id.
    List(Uuid),
}

impl fmt::Display for Object {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Object::Block(id) => write!(f, "block {id}"),
            Object::List(checkpoint) => write!(f, "checkpoint {checkpoint}"),
        }
    }
}

/// Every error this crate returns. None of them holds key bytes.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The disk cannot be cut into whole blocks, is empty or is too large.
    #[error("disk size {bytes} bytes is not a multiple of 1 MiB between 1 MiB and 1 TiB")]
    DiskSize { bytes: u64 },
    /// The disk is not as large as the metadata of the new checkpoint says.
    #[error("the disk has {found} bytes, but the checkpoint is for {expected} bytes")]
    DiskSizeDiffers { expected: u64, found: u64 },
    /// The checkpoint is of a larger disk than the caller allows.
    #[error("the disk of the checkpoint has {bytes} bytes, more than the limit of {limit}")]
    DiskTooLarge { bytes: u64, limit: u64 },
    /// A changed range ends before it starts or after the disk.
    #[error("changed range {start}..{end} does not lie in the disk")]
    ChangedRange { start: u64, end: u64 },
    /// Saving only changes needs the checkpoint they are relative to.
    #[error("changed ranges were given without a previous checkpoint")]
    NoPrevious,
    /// The object was written by a newer build, or its version is damaged.
    #[error("{object} has the unknown format version {version}")]
    UnknownVersion { object: Object, version: u16 },
    /// The object is not what was once stored under its name. A wrong key and
    /// a changed byte look the same.
    #[error("{object} is damaged or was made with another key: {reason}")]
    Damaged {
        object: Object,
        reason: &'static str,
    },
    /// The store does not have the object.
    #[error("{0} is missing")]
    Missing(Object),
    /// A checkpoint never changes, so its id cannot be used again.
    #[error("checkpoint {0} already exists")]
    CheckpointExists(Uuid),
    /// Restoring never replaces a file.
    #[error("{} already exists", .0.display())]
    DestinationExists(PathBuf),
    /// Another restore to the same place is running, or one was killed.
    #[error("{} exists: another restore is running or was cut short", .0.display())]
    PartialExists(PathBuf),
    /// The system gave no random bytes for a nonce.
    #[error("no random bytes: {0}")]
    Random(#[from] getrandom::Error),
    /// I/O error.
    #[error("{}: {source}", .path.display())]
    Io { path: PathBuf, source: io::Error },
}

impl Error {
    /// For `map_err`: an I/O error with the path it happened at.
    pub(crate) fn io(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
        move |source| Error::Io {
            path: path.to_path_buf(),
            source,
        }
    }
}

/// Result alias.
pub type Result<T> = std::result::Result<T, Error>;
