//! The sandbox's own disk, made larger by the host since its last start: the kernel grows its
//! file system while it is mounted (as `resize2fs` asks it to; the image needs no such program).

use exec_agent::docker_plan::{ext4_fs_bytes, needs_resize};

/// `EXT4_IOC_RESIZE_FS`: to how many blocks.
const RESIZE_FS: u64 = 0x4008_6610;
const BLOCK: u64 = 4096;

/// Grow the file system of the disk `dev`, mounted at `at`, to all of the disk, or to the
/// `limit` that the host gave. Where that does not work it stays as it is, with every file, and
/// the user is told.
pub fn own_disk(dev: &str, at: &str, limit: Option<u64>) {
    let has = crate::docker::read_disk_head(dev).ok();
    let has = has.and_then(|head| ext4_fs_bytes(&head));
    let (Some(has), Some(disk)) = (has, crate::docker::device_bytes(dev)) else {
        return;
    };
    let disk = disk.min(limit.unwrap_or(u64::MAX));
    if !needs_resize(disk, has) {
        return;
    }
    if let Err(e) = grow(at, disk / BLOCK) {
        crate::notice(&format!(
            "its disk could not be made larger ({e}): it keeps its {} MB, with every file",
            has >> 20
        ));
    }
}

fn grow(at: &str, blocks: u64) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let mounted = std::fs::File::open(at)?;
    // SAFETY: the kernel reads one u64 there.
    let done = unsafe { libc::ioctl(mounted.as_raw_fd(), RESIZE_FS as _, &raw const blocks) };
    match done {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}
