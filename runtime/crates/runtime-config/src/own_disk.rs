//! What the host notes of a sandbox's own writable disk (`rw.ext4`), beside it.
//!
//! The file's length does not say how large the disk is: a guest that discards what is at its
//! end shortens the file. Nor may the file system say it alone, as a guest wrote that.

use serde::{Deserialize, Serialize};
use std::path::Path;

/// The disk's file name in the sandbox's folder.
pub const DISK: &str = "rw.ext4";
const NOTE: &str = "rw.json";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct OwnDisk {
    /// How large the disk is.
    pub bytes: u64,
    /// It was made for one start only (`fresh_rootfs`), and the next one makes another.
    #[serde(default)]
    pub fresh: bool,
}

impl OwnDisk {
    /// `None`: nothing was noted, as by 0.4.0-rc1 to rc5.
    pub fn read(dir: &Path) -> Option<Self> {
        serde_json::from_slice(&std::fs::read(dir.join(NOTE)).ok()?).ok()
    }

    pub fn write(&self, dir: &Path) -> std::io::Result<()> {
        if Self::read(dir).as_ref() == Some(self) {
            return Ok(());
        }
        let tmp = dir.join(format!("{NOTE}.tmp"));
        std::fs::write(&tmp, serde_json::to_vec(self)?)?;
        std::fs::rename(&tmp, dir.join(NOTE))
    }

    /// The disk is no longer there.
    pub fn forget(dir: &Path) -> std::io::Result<()> {
        match std::fs::remove_file(dir.join(NOTE)) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    /// How large the disk in `dir` is, if there is one.
    pub fn size(dir: &Path) -> Option<u64> {
        let len = std::fs::metadata(dir.join(DISK)).ok()?.len();
        Some(Self::read(dir).map_or(len, |own| own.bytes.max(len)))
    }
}
