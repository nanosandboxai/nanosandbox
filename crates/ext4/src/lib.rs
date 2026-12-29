//! Build an ext4 disk image in user space from OCI layer tarballs (no mount,
//! no root, no Linux needed), on every host OS.
//!
//! The runtime uses it for disk mode: a sandbox's read-only base image and
//! its fixed-size writable disk, whose size is the disk quota.
//!
//! * [`ImageBuilder`] (WIN-26) writes a sparse raw ext4 image of a given size
//!   from entries (directories, regular files streamed from any reader,
//!   symlinks, hard links, device nodes, FIFOs, sockets) with uid/gid/mode,
//!   nanosecond timestamps and extended attributes. Features: 4 KiB blocks,
//!   256-byte inodes, extents (with extent trees), `filetype`, `ext_attr`,
//!   `sparse_super`, `large_file`, `huge_file`, `dir_nlink`, `extra_isize`;
//!   linear directories; a journal ([`ImageOptions::journal`]) for an image
//!   the guest writes to.
//! * [`MergedTree`] / [`build_image`] (WIN-27) apply ordered OCI layers
//!   (plain, gzip or zstd tar) with whiteouts, opaque directories and hard
//!   links, and write the result with [`ImageBuilder`].
//! * [`manifest`] lists every path of an image or merged layer set with type,
//!   mode, owner, link target, size and SHA-256 for file-for-file comparison.

mod error;
mod journal;
mod layout;
pub mod manifest;
mod oci;
pub mod reader;
mod sparse;
pub use sparse::{copy_sparse, data_ranges};
mod writer;
mod xattr;

pub use error::{DisplayPath, Error, Result};
pub use journal::{has_journal, uuid};
pub use layout::BLOCK_SIZE;
pub use oci::{build_image, decompress, Compression, MergedTree};
pub use writer::{ImageBuilder, ImageOptions, ImageStats, Metadata, Special, Timestamp};

/// An empty ext4 file system of `bytes` (sparse, with a journal, whatever kills the VM
/// that writes to it) at `path`. The file has its name only when it is complete.
pub fn create_writable_disk(path: &std::path::Path, bytes: u64) -> Result<()> {
    create_disk(path, ImageOptions::writable(bytes))
}

/// [`create_writable_disk`] with options of its own.
pub fn create_disk(path: &std::path::Path, options: ImageOptions) -> Result<()> {
    let tmp = path.with_extension("tmp");
    ImageBuilder::create(&tmp, options)?.finish()?;
    std::fs::rename(&tmp, path)?;
    Ok(())
}

/// Smallest image size (bytes) [`ImageBuilder`] accepts.
pub fn minimum_image_size() -> u64 {
    layout::Geometry::minimum_size()
}
