//! Write everything to the disks before the host stops the VM, and hold them.
//!
//! By system calls: the image need not have a `sync` program.

use nanosb_protocol::exec_v2::Flushed;

/// A mounted file system that can hold data of the guest.
#[derive(Debug, PartialEq, Eq)]
struct Mount {
    /// `major:minor`, the same for every place it is mounted at.
    dev: String,
    path: String,
    /// A disk, which can be held; else a share or an overlay.
    disk: bool,
}

/// The writable ones of `/proc/self/mountinfo`, disks first: a share waits for the host.
fn mounts(info: &str) -> Vec<Mount> {
    let mut out: Vec<Mount> = Vec::new();
    for line in info.lines() {
        let Some((left, right)) = line.split_once(" - ") else {
            continue;
        };
        let left: Vec<&str> = left.split(' ').collect();
        let mut right = right.split(' ');
        let (Some(fstype), Some(source), Some(options)) =
            (right.next(), right.next(), right.next())
        else {
            continue;
        };
        let disk = source.starts_with("/dev/");
        let holds_data = disk || matches!(fstype, "overlay" | "virtiofs");
        // Of the file system: a place can be read-only and another one not.
        if left.len() < 5 || !holds_data || options.split(',').any(|o| o == "ro") {
            continue;
        }
        if out.iter().all(|m| m.dev != left[2]) {
            out.push(Mount {
                dev: left[2].into(),
                path: unescape(left[4]),
                disk,
            });
        }
    }
    out.sort_by_key(|m| !m.disk);
    out
}

/// `\040` is a space, and so on.
fn unescape(path: &str) -> String {
    let mut out = Vec::new();
    let mut rest = path.as_bytes();
    while let Some((&b, tail)) = rest.split_first() {
        let code = tail
            .get(..3)
            .and_then(|c| std::str::from_utf8(c).ok())
            .and_then(|c| u8::from_str_radix(c, 8).ok());
        match code {
            Some(c) if b == b'\\' => {
                out.push(c);
                rest = &tail[3..];
            }
            _ => {
                out.push(b);
                rest = tail;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(target_os = "linux")]
mod imp {
    use super::*;
    use std::fs::File;
    use std::io;
    use std::os::fd::{AsRawFd, OwnedFd};
    use std::os::unix::fs::OpenOptionsExt;
    use std::sync::OnceLock;

    /// The sandbox's writable disk. Only the overlay on it can be reached by a path.
    static DISK: OnceLock<OwnedFd> = OnceLock::new();

    pub fn keep_disk(fd: OwnedFd) {
        let _ = DISK.set(fd);
    }

    /// `_IOWR('X', 119, int)`
    const FIFREEZE: u32 = 0xC004_5877;

    fn syncfs(fd: i32) -> io::Result<()> {
        // SAFETY: the descriptor is open.
        match unsafe { libc::syncfs(fd) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    /// Writers wait from here on, for as long as the VM lives.
    fn freeze(fd: i32) -> io::Result<()> {
        let level: libc::c_int = 0;
        // SAFETY: the descriptor is open, and the call only reads `level`, if at all.
        match unsafe { libc::ioctl(fd, FIFREEZE as _, &level) } {
            0 => Ok(()),
            _ => Err(io::Error::last_os_error()),
        }
    }

    pub fn run(hold: bool) -> Flushed {
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mut errors = Vec::new();
        let mut disks: Vec<(String, File)> = Vec::new();
        let own = "the sandbox's disk".to_string();
        if let Some(fd) = DISK.get() {
            if let Err(e) = syncfs(fd.as_raw_fd()) {
                errors.push(format!("{own}: {e}"));
            }
        }
        for m in mounts(&info) {
            let mut open = File::options();
            open.read(true).custom_flags(libc::O_NONBLOCK);
            // What cannot be opened is left to the `sync` below.
            let Ok(file) = open.open(&m.path) else {
                continue;
            };
            if let Err(e) = syncfs(file.as_raw_fd()) {
                errors.push(format!("{}: {e}", m.path));
            }
            if m.disk {
                disks.push((m.path, file));
            }
        }
        // And what is mounted for others only, as in a container. It says no errors.
        // SAFETY: no arguments.
        unsafe { libc::sync() };
        let mut held = hold;
        if hold {
            let own = DISK.get().map(|fd| (own, fd.as_raw_fd()));
            let others = disks.iter().map(|(p, f)| (p.clone(), f.as_raw_fd()));
            for (path, fd) in own.into_iter().chain(others) {
                match freeze(fd) {
                    Ok(()) => {}
                    // Held already.
                    Err(e) if e.raw_os_error() == Some(libc::EBUSY) => {}
                    Err(e) => {
                        crate::diag(&format!("exec-agent: {path} is not held: {e}"));
                        held = false;
                    }
                }
            }
        }
        Flushed { errors, held }
    }
}

#[cfg(not(target_os = "linux"))]
mod imp {
    pub fn run(_hold: bool) -> super::Flushed {
        let _ = super::mounts("");
        super::Flushed::default()
    }
}

#[cfg(target_os = "linux")]
pub use imp::keep_disk;
pub use imp::run;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_can_hold_data_is_found_once_and_disks_first() {
        let info = "\
22 1 0:20 / / rw,relatime - overlay overlay rw,lowerdir=/a,upperdir=/b
23 22 0:5 / /dev rw - devtmpfs devtmpfs rw,size=1
24 22 0:21 / /proc rw - proc proc rw
25 22 0:30 / /p rw,relatime - virtiofs share0 rw
26 22 0:31 / /ro ro,relatime - virtiofs share1 ro
27 22 253:16 / /vol\\040one rw,relatime master:3 - ext4 /dev/vdc rw,errors=remount-ro
28 22 253:16 /sub /again ro,relatime - ext4 /dev/vdc rw
29 22 253:32 / /base ro - ext4 /dev/vdb ro,noload
30 22 0:40 / /tmp rw - tmpfs tmpfs rw
broken";
        let got = mounts(info);
        let found: Vec<_> = got.iter().map(|m| (m.path.as_str(), m.disk)).collect();
        assert_eq!(found, [("/vol one", true), ("/", false), ("/p", false)]);
    }

    #[test]
    fn a_flush_without_a_hold_leaves_the_guest_writing() {
        let done = run(false);
        assert!(done.errors.is_empty() && !done.held, "{done:?}");
        let f = std::env::temp_dir().join(format!("nsb-flush-{}", std::process::id()));
        std::fs::write(&f, "x").unwrap();
        std::fs::remove_file(&f).unwrap();
    }
}
