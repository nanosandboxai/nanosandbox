//! Typed errors for image building, layer merging and image reading.

use std::fmt;

/// A path as raw bytes, shown lossily for error messages.
#[derive(Clone, PartialEq, Eq)]
pub struct DisplayPath(pub Vec<u8>);

impl fmt::Display for DisplayPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&crate::manifest::escape_path(&self.0))
    }
}

impl fmt::Debug for DisplayPath {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "\"{self}\"")
    }
}

impl From<&[u8]> for DisplayPath {
    fn from(p: &[u8]) -> Self {
        DisplayPath(p.to_vec())
    }
}

/// Every error this crate returns.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// The requested image size cannot hold an empty ext4 file system.
    #[error("image size {size} bytes is too small: at least {minimum} bytes are needed")]
    ImageTooSmall { size: u64, minimum: u64 },
    /// The requested image size exceeds what this writer supports (32-bit block numbers).
    #[error("image size {size} bytes is too large: at most {maximum} bytes are supported")]
    ImageTooLarge { size: u64, maximum: u64 },
    /// All data blocks are in use.
    #[error("image is full: no free block left (image has {blocks} blocks of 4096 bytes)")]
    NoSpace { blocks: u64 },
    /// All inodes are in use.
    #[error("image is out of inodes ({inodes} inodes)")]
    NoInodes { inodes: u32 },
    /// Invalid build options.
    #[error("invalid options: {0}")]
    InvalidOptions(String),
    /// A path is malformed (empty component, `..`, NUL byte, name longer than 255 bytes).
    #[error("invalid path {path}: {reason}")]
    InvalidPath {
        path: DisplayPath,
        reason: &'static str,
    },
    /// A path component that must be a directory is not one.
    #[error("not a directory: {0}")]
    NotADirectory(DisplayPath),
    /// The path already exists and cannot be replaced.
    #[error("path already exists: {0}")]
    AlreadyExists(DisplayPath),
    /// The path (for example a hard-link target) does not exist.
    #[error("no such file or directory: {0}")]
    NotFound(DisplayPath),
    /// Hard links to directories are not allowed.
    #[error("hard link target is a directory: {0}")]
    HardLinkToDirectory(DisplayPath),
    /// Too many hard links to one inode.
    #[error("too many links to {0}")]
    TooManyLinks(DisplayPath),
    /// Symlink target longer than 4095 bytes.
    #[error("symlink target of {0} is longer than 4095 bytes")]
    SymlinkTooLong(DisplayPath),
    /// A file is larger than ext4 with 4 KiB blocks supports (16 TiB).
    #[error("file {0} is larger than 16 TiB")]
    FileTooLarge(DisplayPath),
    /// Extended attribute name has an unknown namespace or is malformed.
    #[error("unsupported extended attribute {name:?} on {path}")]
    UnsupportedXattr { path: DisplayPath, name: String },
    /// Extended attributes of one inode do not fit in one 4 KiB block.
    #[error("extended attributes of {0} do not fit in one 4096-byte block")]
    XattrTooLarge(DisplayPath),
    /// A layer tarball is malformed or uses an unsupported feature.
    #[error("layer {layer}: {message}")]
    Layer { layer: String, message: String },
    /// An ext4 image being read is malformed or uses unsupported features.
    #[error("corrupt or unsupported ext4 image: {0}")]
    Corrupt(String),
    /// I/O error.
    #[error(transparent)]
    Io(#[from] std::io::Error),
}

/// Result alias.
pub type Result<T> = std::result::Result<T, Error>;
