//! What a shared volume needs once it is mounted: its first contents, and the
//! check that it belongs to the user who works in it.

use std::collections::HashMap;
use std::ffi::{CStr, CString};
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};

use exec_agent::tree::proc_path;

/// On the volume's root while its first contents are copied. Found at a boot,
/// that copy was cut short and starts again, from an empty volume. It is an
/// attribute that only root can see and set: the user owns the folder, and a
/// file could be put there to have the volume emptied.
const MARKER: &CStr = c"trusted.nanosb.first-copy";
/// ext4's own folder; a volume with nothing else is empty.
const LOST_FOUND: &str = "lost+found";

/// Fill the empty volume `mounted` with what the sandbox has in `below`, the
/// folder it is mounted over: files, owners, modes, links and extended
/// attributes. A volume that holds anything is left as it is. `owner` is given
/// to the volume's root instead of the owner of `below`. What is in a folder of
/// `keep_out` is not copied. Whether it was filled.
pub fn fill(
    mounted: &OwnedFd,
    below: &OwnedFd,
    owner: Option<(u32, u32)>,
    keep_out: &[String],
) -> io::Result<bool> {
    let to = proc_path(mounted).join(".");
    let root = c_path(&to)?;
    // SAFETY: the strings end with NUL; no buffer is given.
    let cut_short =
        unsafe { libc::getxattr(root.as_ptr(), MARKER.as_ptr(), std::ptr::null_mut(), 0) } >= 0;
    let mut others = Vec::new();
    for entry in std::fs::read_dir(&to)? {
        let entry = entry?;
        if entry.file_name() != LOST_FOUND {
            others.push(entry.path());
        }
    }
    if !cut_short && !others.is_empty() {
        return Ok(false);
    }
    // SAFETY: the strings end with NUL, and the value is one byte.
    if unsafe { libc::setxattr(root.as_ptr(), MARKER.as_ptr(), c"1".as_ptr().cast(), 1, 0) } != 0 {
        return Err(io::Error::last_os_error());
    }
    sync(mounted)?;
    for path in others {
        if path.symlink_metadata()?.is_dir() {
            std::fs::remove_dir_all(&path)?;
        } else {
            std::fs::remove_file(&path)?;
        }
    }
    let from = proc_path(below).join(".");
    let meta = from.symlink_metadata()?;
    let mut copy = Copy {
        dev: meta.dev(),
        linked: HashMap::new(),
        whole: false,
        leave: keep_out.iter().map(|folder| from.join(folder)).collect(),
    };
    copy.entries(&from, &to)?;
    keep(&from, &to, &meta)?;
    if let Some((uid, gid)) = owner {
        std::os::unix::fs::chown(&to, Some(uid), Some(gid))?;
    }
    // The contents are on the disk before the sign that they are not all there
    // goes.
    sync(mounted)?;
    // SAFETY: the strings end with NUL.
    if unsafe { libc::removexattr(root.as_ptr(), MARKER.as_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    sync(mounted)?;
    Ok(true)
}

/// A volume used as the home of `user` must be that user's: with another id
/// the user could not even read it.
pub fn check_owner(mounted: &OwnedFd, user: u32) -> Result<(), String> {
    let owner = exec_agent::tree::stat(mounted)
        .map_err(|e| e.to_string())?
        .st_uid;
    if owner == user {
        return Ok(());
    }
    Err(format!(
        "it belongs to the user id {owner}, but the user of this image has the id {user}: \
         use it with an image whose user has the id {owner}"
    ))
}

/// Copy all that the folder `from` holds into `to`, the root of an empty volume,
/// and give that the owner, mode and times of `from`. What cannot be copied, as a
/// device, a socket or something mounted in `from`, is an error that names it.
pub fn copy_all(from: &Path, to: &Path) -> io::Result<()> {
    let meta = from.symlink_metadata()?;
    let mut copy = Copy {
        dev: meta.dev(),
        linked: HashMap::new(),
        whole: true,
        leave: Vec::new(),
    };
    copy.entries(from, to)?;
    keep(from, to, &meta)
}

fn sync(volume: &OwnedFd) -> io::Result<()> {
    // The descriptor is of the path alone, which cannot be synced.
    let dir = std::fs::File::open(proc_path(volume).join("."))?;
    // SAFETY: the descriptor is open for the call.
    match unsafe { libc::syncfs(dir.as_raw_fd()) } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

struct Copy {
    /// The device of `below`: what is mounted in it is not copied.
    dev: u64,
    /// Files with several names, by inode: where the first one was copied to.
    linked: HashMap<(u64, u64), PathBuf>,
    /// What cannot be copied is an error, instead of left out.
    whole: bool,
    /// Folders that are not copied.
    leave: Vec<PathBuf>,
}

impl Copy {
    /// Copy what the folder `from` holds into the folder `to`.
    fn entries(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let (from, to) = (entry.path(), to.join(entry.file_name()));
            if self.leave.contains(&from) {
                continue;
            }
            let meta = from.symlink_metadata()?;
            if !meta.is_dir() {
                self.leaf(&from, &to, &meta).map_err(|e| at(&from, e))?;
                continue;
            }
            if meta.dev() != self.dev {
                match self.whole {
                    true => return Err(at(&from, io::Error::other("something is mounted there"))),
                    false => continue,
                }
            }
            match std::fs::create_dir(&to) {
                // The new volume has its own already.
                Err(e)
                    if e.kind() == io::ErrorKind::AlreadyExists
                        && entry.file_name() == LOST_FOUND => {}
                made => made.map_err(|e| at(&from, e))?,
            }
            self.entries(&from, &to)?;
            keep(&from, &to, &meta).map_err(|e| at(&from, e))?;
        }
        Ok(())
    }

    /// Copy what is no folder.
    fn leaf(&mut self, from: &Path, to: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
        let kind = meta.file_type();
        if kind.is_symlink() {
            symlink(std::fs::read_link(from)?, to)?;
        } else if kind.is_file() {
            if meta.nlink() > 1 {
                let id = (meta.dev(), meta.ino());
                if let Some(first) = self.linked.get(&id) {
                    return std::fs::hard_link(first, to);
                }
                self.linked.insert(id, to.to_path_buf());
            }
            std::fs::copy(from, to)?;
        } else if self.whole {
            return Err(io::Error::other(
                "it is a device, a pipe or a socket, which cannot be copied",
            ));
        } else {
            // A socket or a pipe means nothing without its program.
            return Ok(());
        }
        keep(from, to, meta)
    }
}

/// `e`, with the path it is about.
fn at(path: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", path.display()))
}

/// Give `to` the extended attributes, owner, mode and time of `from`.
fn keep(from: &Path, to: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    // The owner first: changing it takes the set-id bits and capabilities away.
    std::os::unix::fs::lchown(to, Some(meta.uid()), Some(meta.gid()))?;
    let link = meta.file_type().is_symlink();
    if !link {
        std::fs::set_permissions(to, std::fs::Permissions::from_mode(meta.mode() & 0o7777))?;
    }
    copy_xattrs(from, to)?;
    let time = libc::timespec {
        tv_sec: meta.mtime() as _,
        tv_nsec: meta.mtime_nsec() as _,
    };
    let path = c_path(to)?;
    // SAFETY: the path ends with NUL, and there are two times.
    match unsafe {
        libc::utimensat(
            libc::AT_FDCWD,
            path.as_ptr(),
            [time, time].as_ptr(),
            // The root is reached through a link of /proc.
            if link { libc::AT_SYMLINK_NOFOLLOW } else { 0 },
        )
    } {
        0 => Ok(()),
        _ => Err(io::Error::last_os_error()),
    }
}

fn copy_xattrs(from: &Path, to: &Path) -> io::Result<()> {
    let (from, to) = (c_path(from)?, c_path(to)?);
    let none = |e: &io::Error| e.raw_os_error() == Some(libc::ENOTSUP);
    let names = match grown(|buf, len| unsafe { libc::llistxattr(from.as_ptr(), buf.cast(), len) })
    {
        Err(e) if none(&e) => return Ok(()),
        names => names?,
    };
    for name in names.split_inclusive(|b| *b == 0) {
        let name = CStr::from_bytes_with_nul(name).map_err(io::Error::other)?;
        // The kernel's and the runtime's own notes, not the image's.
        if name.to_bytes().starts_with(b"trusted.") {
            continue;
        }
        let value = grown(|buf, len| unsafe {
            libc::lgetxattr(from.as_ptr(), name.as_ptr(), buf.cast(), len)
        })?;
        // SAFETY: the strings end with NUL, and the value has this length.
        let rc = unsafe {
            libc::lsetxattr(
                to.as_ptr(),
                name.as_ptr(),
                value.as_ptr().cast(),
                value.len(),
                0,
            )
        };
        if rc != 0 {
            let e = io::Error::last_os_error();
            if !none(&e) {
                return Err(e);
            }
        }
    }
    Ok(())
}

/// The bytes of a call that says with no buffer how many there are.
fn grown(call: impl Fn(*mut u8, usize) -> isize) -> io::Result<Vec<u8>> {
    let checked = |n: isize| usize::try_from(n).map_err(|_| io::Error::last_os_error());
    let len = checked(call(std::ptr::null_mut(), 0))?;
    let mut buf = vec![0; len];
    if len > 0 {
        let read = checked(call(buf.as_mut_ptr(), len))?;
        buf.truncate(read);
    }
    Ok(buf)
}

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(io::Error::other)
}
