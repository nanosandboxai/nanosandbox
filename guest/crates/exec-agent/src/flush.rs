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
/// Disks in the reverse order of their mounting: one whose image lies on another (a loop
/// device) is held before the one it lies on, which would else block its writes.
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
    out.reverse();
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
    use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::OnceLock;
    use std::time::Duration;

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

    /// Longer than the host waits (15 s): an answer after that reaches no one.
    const ANSWER_WITHIN: Duration = Duration::from_secs(20);

    /// A flush that is still running, as a `sync` that waits for a network server
    /// that is gone. The next one says so instead of waiting for it as well.
    static RUNNING: AtomicBool = AtomicBool::new(false);

    /// [`flush`] in a thread of its own: the connection is let go after
    /// [`ANSWER_WITHIN`] whatever the file systems do.
    pub fn run(hold: bool) -> Flushed {
        if RUNNING.swap(true, Ordering::SeqCst) {
            return Flushed {
                errors: vec!["an earlier flush is still running".into()],
                held: false,
            };
        }
        let (tx, rx) = std::sync::mpsc::channel();
        let spawned = std::thread::Builder::new()
            .name("flush".into())
            .spawn(move || {
                let done = flush(hold);
                RUNNING.store(false, Ordering::SeqCst);
                let _ = tx.send(done);
            });
        if let Err(e) = spawned {
            RUNNING.store(false, Ordering::SeqCst);
            return Flushed {
                errors: vec![format!("flush: {e}")],
                held: false,
            };
        }
        rx.recv_timeout(ANSWER_WITHIN).unwrap_or_else(|_| Flushed {
            errors: vec!["the file systems are still being written".into()],
            held: false,
        })
    }

    fn flush(hold: bool) -> Flushed {
        let info = std::fs::read_to_string("/proc/self/mountinfo").unwrap_or_default();
        let mut errors = Vec::new();
        let mut disks: Vec<(String, File)> = Vec::new();
        // A disk that could not be reached, and so is not held.
        let mut covered = false;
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
                covered |= m.disk;
                continue;
            };
            // Another mount over its place: that one is reached, not this disk.
            if file.metadata().ok().map(|md| dev_id(md.dev())) != Some(m.dev.clone()) {
                crate::diag(&format!(
                    "exec-agent: {} is covered by another mount",
                    m.path
                ));
                covered |= m.disk;
                continue;
            }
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
        let mut held = hold && !covered;
        if hold {
            // The sandbox's own disk last: the images of others can lie on it.
            let own = DISK.get().map(|fd| (own, fd.as_raw_fd()));
            let others = disks.iter().map(|(p, f)| (p.clone(), f.as_raw_fd()));
            for (path, fd) in others.chain(own) {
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

/// `major:minor` as mountinfo writes it, from `st_dev`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
fn dev_id(dev: u64) -> String {
    let major = ((dev >> 32) & 0xffff_f000) | ((dev >> 8) & 0xfff);
    let minor = ((dev >> 12) & 0xffff_ff00) | (dev & 0xff);
    format!("{major}:{minor}")
}

#[cfg(not(target_os = "linux"))]
mod imp {
    pub fn run(_hold: bool) -> super::Flushed {
        let _ = (super::mounts(""), super::dev_id(0));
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
        assert_eq!(found, [("/vol one", true), ("/p", false), ("/", false)]);
    }

    /// A disk image on another disk, mounted after it, is held first.
    #[test]
    fn a_disk_on_a_disk_comes_before_it() {
        let info = "\
27 22 253:16 / /data rw - ext4 /dev/vdc rw
40 27 7:0 / /data/img rw - ext4 /dev/loop0 rw";
        let found: Vec<_> = mounts(info).into_iter().map(|m| m.path).collect();
        assert_eq!(found, ["/data/img", "/data"]);
    }

    #[test]
    fn device_numbers_read_as_mountinfo_writes_them() {
        assert_eq!(dev_id((253 << 8) | 16), "253:16");
        assert_eq!(dev_id(libc_makedev(259, 300)), "259:300");
        assert_eq!(dev_id(libc_makedev(0, 20)), "0:20");
    }

    /// glibc's `makedev`.
    fn libc_makedev(major: u64, minor: u64) -> u64 {
        ((major & 0xffff_f000) << 32)
            | ((major & 0xfff) << 8)
            | ((minor & 0xffff_ff00) << 12)
            | (minor & 0xff)
    }

    #[test]
    fn a_flush_without_a_hold_leaves_the_guest_writing() {
        // Errors depend on the host's mounts (a CI runner, Docker Desktop).
        let done = run(false);
        assert!(!done.held, "{done:?}");
        let f = std::env::temp_dir().join(format!("nsb-flush-{}", std::process::id()));
        std::fs::write(&f, "x").unwrap();
        std::fs::remove_file(&f).unwrap();
    }
}
