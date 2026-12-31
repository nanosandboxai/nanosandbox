//! Paths in the sandbox's root that root prepares while booting: mount
//! targets, the home, the working directory and patched files.
//!
//! The workload user can write to some of the folders on the way (its home
//! above all), and what it left there on an earlier boot must not steer root:
//! a symlink at `~/.local` would put a mount, a file or an owner change
//! anywhere. So a path is walked one entry at a time, and a symlink is
//! followed only
//!
//! - where that user could not have made it: in a folder that only root can
//!   write, or when the image ships the same link;
//! - or when it leads to an existing place the user owns anyway: in its home
//!   on the sandbox's own disk, or in the same share.
//!
//! Anything else in the way is renamed (`<name>.nanosb-moved-<n>`), so it
//! never keeps the sandbox from starting, but only on the sandbox's own disk
//! and where the user can write. A share holds the user's files on the host:
//! nothing there is ever removed, renamed or given another owner; only missing
//! folders are created, as the user. With no workload user there is nobody to
//! guard against: every link is followed and nothing is moved. The same holds on a
//! root that is a folder of the host ([`Tree::folder`]).

use std::collections::VecDeque;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

use crate::fs_ids::FsIds;

/// Links followed for one path before giving up, as the kernel does.
const MAX_LINKS: usize = 40;

/// What a path must lead to; a missing last entry is created as such.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Want {
    Dir,
    File,
}

/// What to do with an entry the workload user may have put in the way.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InTheWay {
    /// Rename it, on the sandbox's own disk and where the user can write.
    MoveAside,
    /// Fail, changing nothing.
    Refuse,
}

/// A path, resolved.
#[derive(Debug)]
pub struct Found {
    /// The entry itself (`O_PATH`).
    pub fd: OwnedFd,
    /// The folder that holds it, and its name there. `None` for the root.
    pub at: Option<(OwnedFd, OsString)>,
    /// Where it really is: no link on the way.
    pub path: PathBuf,
    /// Whether this call created the entry.
    pub created: bool,
}

impl Found {
    /// A path that leads to this very entry, for calls that take no fd.
    pub fn proc_path(&self) -> PathBuf {
        proc_path(&self.fd)
    }
}

/// `/proc/self/fd/<fd>`.
pub fn proc_path(fd: &OwnedFd) -> PathBuf {
    PathBuf::from(format!("/proc/self/fd/{}", fd.as_raw_fd()))
}

/// Called for each entry on the way (and the last one): its folder, its name,
/// its real path and whether it was just created.
pub type Visit<'a> = &'a mut dyn FnMut(&OwnedFd, &OsStr, &Path, bool) -> io::Result<()>;

/// The workload user.
#[derive(Debug, Clone)]
pub struct User {
    pub uid: u32,
    pub gid: u32,
    /// The home's real path.
    pub home: Option<PathBuf>,
}

/// The sandbox's root, with the image it was made from.
pub struct Tree {
    root: OwnedFd,
    /// The device of the sandbox's own disk.
    disk: libc::dev_t,
    /// The devices of the shared volumes, which are the user's like the disk.
    volumes: std::cell::RefCell<Vec<libc::dev_t>>,
    image: Option<OwnedFd>,
    /// Whom to guard against; `None` without a workload user.
    pub user: Option<User>,
    /// The root is the host's folder, which may be the user's own: on it every
    /// link is followed and nothing is moved. The volumes are guarded as ever.
    pub folder: bool,
    report: fn(&str),
}

impl Tree {
    /// The tree at `root`. `image` is the image's own read-only tree, when the
    /// root is a disk stacked over one. `report` gets a line for every entry
    /// that was moved.
    pub fn open(
        root: &Path,
        image: Option<OwnedFd>,
        user: Option<User>,
        report: fn(&str),
    ) -> io::Result<Tree> {
        let root = open_dir(root)?;
        Ok(Tree {
            disk: stat(&root)?.st_dev,
            volumes: Default::default(),
            root,
            image,
            user,
            folder: false,
            report,
        })
    }

    /// Treat the mounted shared volume `root` like the sandbox's own disk.
    pub fn add_volume(&self, root: &OwnedFd) -> io::Result<()> {
        let dev = stat(root)?.st_dev;
        self.volumes.borrow_mut().push(dev);
        Ok(())
    }

    /// The text of `/etc/passwd`. No link is followed.
    pub fn passwd(&self) -> io::Result<String> {
        let etc = open_at(&self.root, OsStr::new("etc"), 0)?;
        let file = open_at(&etc, OsStr::new("passwd"), 0)?;
        std::fs::read_to_string(proc_path(&file))
    }

    /// Whether the folder `dir` is on the sandbox's own disk or a shared
    /// volume, not in a share.
    /// (A file can show the device of an overlay's layer; a folder does not.)
    pub fn on_disk(&self, dir: &OwnedFd) -> io::Result<bool> {
        let dev = stat(dir)?.st_dev;
        Ok(dev == self.disk || self.volumes.borrow().contains(&dev))
    }

    /// Whether the folder `dir` is on a root that is the host's ([`Self::folder`]).
    fn in_folder(&self, dir: &OwnedFd) -> io::Result<bool> {
        Ok(self.folder && stat(dir)?.st_dev == self.disk)
    }

    /// Walk to `path`, creating what is missing.
    pub fn make(
        &self,
        path: &Path,
        want: Want,
        in_the_way: InTheWay,
        visit: Visit,
    ) -> io::Result<Found> {
        self.walk(path, want, in_the_way, true, visit)
    }

    /// Walk to an existing folder, changing nothing.
    pub fn find_dir(&self, path: &Path) -> io::Result<Found> {
        self.walk(
            path,
            Want::Dir,
            InTheWay::Refuse,
            false,
            &mut |_, _, _, _| Ok(()),
        )
    }

    fn walk(
        &self,
        path: &Path,
        want: Want,
        in_the_way: InTheWay,
        create: bool,
        visit: Visit,
    ) -> io::Result<Found> {
        let bad = |why: &str| io::Error::new(io::ErrorKind::InvalidInput, why.to_string());
        if path.components().any(|c| c == Component::ParentDir) {
            return Err(bad("the path has a '..'"));
        }
        let mut todo: VecDeque<OsString> = names(path);
        // The folders walked into, from the root; the last one is current.
        let mut dirs: Vec<(OwnedFd, OsString)> = Vec::new();
        let mut links = 0;
        while let Some(name) = todo.pop_front() {
            if name == ".." {
                // Only from a link that is followed.
                dirs.pop();
                continue;
            }
            let last = todo.is_empty();
            let here = dirs.last().map_or(&self.root, |(fd, _)| fd);
            let real = real_path(&dirs).join(&name);
            let mut created = false;
            let mut found = open_at(here, &name, 0);
            if let Ok(fd) = &found {
                let mode = stat(fd)?.st_mode & libc::S_IFMT;
                let fits = match mode {
                    libc::S_IFLNK => false,
                    libc::S_IFDIR => !last || want == Want::Dir,
                    _ => last && want == Want::File,
                };
                if !fits {
                    if mode == libc::S_IFLNK {
                        let to = read_link(here, &name)?;
                        if let Some(real) = self.safe_place(here, &real, &to, &dirs)? {
                            // Walked again by its real path, without links.
                            links += 1;
                            if links > MAX_LINKS {
                                return Err(io::Error::from_raw_os_error(libc::ELOOP));
                            }
                            dirs.clear();
                            for n in names(&real).into_iter().rev() {
                                todo.push_front(n);
                            }
                            if todo.is_empty() {
                                break;
                            }
                            continue;
                        }
                        if self.may_follow(here, &real, &to)? {
                            links += 1;
                            if links > MAX_LINKS {
                                return Err(io::Error::from_raw_os_error(libc::ELOOP));
                            }
                            if to.is_absolute() {
                                dirs.clear();
                            }
                            for n in names(&to).into_iter().rev() {
                                todo.push_front(n);
                            }
                            if todo.is_empty() {
                                // The link leads to the root itself.
                                break;
                            }
                            continue;
                        }
                    }
                    self.make_room(here, &name, &real, in_the_way)?;
                    found = Err(io::Error::from_raw_os_error(libc::ENOENT));
                }
            }
            let fd = match found {
                Ok(fd) => fd,
                Err(e) if create && e.raw_os_error() == Some(libc::ENOENT) => {
                    self.create(here, &name, !last || want == Want::Dir)?;
                    created = true;
                    open_at(here, &name, 0)?
                }
                Err(e) => return Err(e),
            };
            visit(here, &name, &real, created)?;
            if last {
                return Ok(Found {
                    fd,
                    at: Some((here.try_clone()?, name)),
                    path: real,
                    created,
                });
            }
            dirs.push((fd, name));
        }
        // No name left: the root, or a folder a link led back to.
        if want == Want::File {
            return Err(io::Error::from_raw_os_error(libc::EISDIR));
        }
        let path = real_path(&dirs);
        Ok(match dirs.pop() {
            None => Found {
                fd: self.root.try_clone()?,
                at: None,
                path,
                created: false,
            },
            Some((fd, name)) => Found {
                fd,
                at: Some((
                    dirs.last().map_or(&self.root, |(fd, _)| fd).try_clone()?,
                    name,
                )),
                path,
                created: false,
            },
        })
    }

    /// Whether the link at `real` (in the folder `dir`, leading to `to`)
    /// cannot be the workload user's.
    fn may_follow(&self, dir: &OwnedFd, real: &Path, to: &Path) -> io::Result<bool> {
        if self.user.is_none() || self.in_folder(dir)? {
            return Ok(true);
        }
        if !self.on_disk(dir)? {
            return Ok(false);
        }
        Ok(!user_can_write(dir)?
            || self.in_image(real).is_some_and(|(dir, name)| {
                read_link(&dir, &name).is_ok_and(|shipped| shipped == to)
            }))
    }

    /// Where a link the user may have made leads, when that is an existing
    /// place of the user's own: in its home on the sandbox's disk, or in the
    /// same share as the link. `dirs` are the folders that lead to the link.
    fn safe_place(
        &self,
        dir: &OwnedFd,
        real: &Path,
        to: &Path,
        dirs: &[(OwnedFd, OsString)],
    ) -> io::Result<Option<PathBuf>> {
        let Some(user) = &self.user else {
            return Ok(None);
        };
        if self.may_follow(dir, real, to)? {
            return Ok(None);
        }
        let from = stat(dir)?.st_dev;
        let Some((place, holder)) = self.follow_all(dirs, to)? else {
            return Ok(None);
        };
        let safe = if from == self.disk {
            let home = user.home.as_deref();
            holder == self.disk && home.is_some_and(|h| place.starts_with(h))
        } else {
            holder == from
        };
        Ok(safe.then_some(place))
    }

    /// The real path a link leads to with every link followed, and the device
    /// of the folder there (for a file: of the folder that holds it). `None`
    /// when it leads nowhere.
    fn follow_all(
        &self,
        dirs: &[(OwnedFd, OsString)],
        to: &Path,
    ) -> io::Result<Option<(PathBuf, libc::dev_t)>> {
        let mut at: Vec<(OwnedFd, OsString)> = Vec::new();
        if !to.is_absolute() {
            for (fd, n) in dirs {
                at.push((fd.try_clone()?, n.clone()));
            }
        }
        let mut todo = names(to);
        let mut links = 0;
        while let Some(name) = todo.pop_front() {
            if name == ".." {
                at.pop();
                continue;
            }
            let here = at.last().map_or(&self.root, |(fd, _)| fd);
            let Ok(fd) = open_at(here, &name, 0) else {
                return Ok(None);
            };
            match stat(&fd)?.st_mode & libc::S_IFMT {
                libc::S_IFLNK => {
                    links += 1;
                    if links > MAX_LINKS {
                        return Ok(None);
                    }
                    let to = read_link(here, &name)?;
                    if to.is_absolute() {
                        at.clear();
                    }
                    for n in names(&to).into_iter().rev() {
                        todo.push_front(n);
                    }
                }
                libc::S_IFDIR => at.push((fd, name)),
                _ if todo.is_empty() => {
                    let place = real_path(&at).join(&name);
                    return Ok(Some((place, stat(here)?.st_dev)));
                }
                _ => return Ok(None),
            }
        }
        let here = at.last().map_or(&self.root, |(fd, _)| fd);
        Ok(Some((real_path(&at), stat(here)?.st_dev)))
    }

    /// Rename what is in the way of an entry, where that is allowed.
    pub fn make_room(
        &self,
        dir: &OwnedFd,
        name: &OsStr,
        real: &Path,
        in_the_way: InTheWay,
    ) -> io::Result<()> {
        let real = real.display();
        let left = |why: &str| {
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{real} is in the way; {why}, so it was left as it is"),
            ))
        };
        if in_the_way == InTheWay::Refuse {
            return left("it is not to be moved");
        }
        if !self.on_disk(dir)? {
            return left("it is in a folder shared from the host");
        }
        if self.in_folder(dir)? {
            return left("the sandbox's root is a folder of the host");
        }
        if self.user.is_none() || !user_can_write(dir)? {
            return left("it is the image's or root's");
        }
        let aside = free_name(dir, name, ".nanosb-moved-")?;
        let (n, a) = (cstr(name)?, cstr(&aside)?);
        check(unsafe { libc::renameat(dir.as_raw_fd(), n.as_ptr(), dir.as_raw_fd(), a.as_ptr()) })?;
        (self.report)(&format!(
            "{real} was in the way and is now {}",
            aside.to_string_lossy()
        ));
        Ok(())
    }

    /// Create a folder, or an empty file. In a share it is the user's from the
    /// start: nothing there is given an owner later.
    fn create(&self, dir: &OwnedFd, name: &OsStr, folder: bool) -> io::Result<()> {
        let make = || -> io::Result<()> {
            if folder {
                let n = cstr(name)?;
                check(unsafe { libc::mkdirat(dir.as_raw_fd(), n.as_ptr(), 0o755) }).map(drop)
            } else {
                create_file(dir, name, 0o644).map(drop)
            }
        };
        if let (Some(u), false) = (&self.user, self.on_disk(dir)?) {
            let as_user = FsIds::enter(Some((u.uid, u.gid)))
                .map_err(io::Error::other)
                .and_then(|_ids| make());
            // Refused where the share's folders are root's in the guest (a
            // Windows host's, before they are given to the user).
            if as_user.is_ok() {
                return Ok(());
            }
        }
        make()
    }

    /// The image's own entry at `real` (a path without links): its owner and
    /// mode. `None` when the image does not ship it.
    pub fn shipped(&self, real: &Path) -> Option<libc::stat> {
        let (dir, name) = self.in_image(real)?;
        stat(&open_at(&dir, &name, 0).ok()?).ok()
    }

    /// Whether the image is known not to ship `real`.
    pub fn is_ours(&self, real: &Path) -> bool {
        self.image.is_some() && self.shipped(real).is_none()
    }

    fn in_image(&self, real: &Path) -> Option<(OwnedFd, OsString)> {
        let mut dir = self.image.as_ref()?.try_clone().ok()?;
        let mut parts = names(real);
        let last = parts.pop_back()?;
        for n in parts {
            dir = open_at(&dir, &n, libc::O_DIRECTORY).ok()?;
        }
        Some((dir, last))
    }
}

/// Whether someone other than root can write to the folder `dir`.
fn user_can_write(dir: &OwnedFd) -> io::Result<bool> {
    let d = stat(dir)?;
    Ok(d.st_uid != 0 || d.st_mode & 0o022 != 0)
}

/// A name in `dir` that nothing has: `name`, `tag` and a number. The first few
/// numbers are tried in order; then a random one, which nobody can have taken
/// beforehand.
pub fn free_name(dir: &OwnedFd, name: &OsStr, tag: &str) -> io::Result<OsString> {
    let free = |n: u64| {
        let mut free = name.to_os_string();
        free.push(format!("{tag}{n}"));
        matches!(open_at(dir, &free, 0), Err(e) if e.raw_os_error() == Some(libc::ENOENT))
            .then_some(free)
    };
    if let Some(n) = (0..10).find_map(free) {
        return Ok(n);
    }
    use std::io::Read;
    let mut random = [0u8; 8];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    free(u64::from_ne_bytes(random)).ok_or_else(|| io::Error::from_raw_os_error(libc::EEXIST))
}

/// Create the new file `name` in `dir`; an existing entry is an error.
pub fn create_file(dir: &OwnedFd, name: &OsStr, mode: u32) -> io::Result<std::fs::File> {
    let n = cstr(name)?;
    let flags = libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC;
    let fd = check(unsafe { libc::openat(dir.as_raw_fd(), n.as_ptr(), flags, mode) })?;
    Ok(unsafe { std::fs::File::from_raw_fd(fd) })
}

/// Give the entry `name` in `dir` a new owner, not following a link.
pub fn chown_at(dir: &OwnedFd, name: &OsStr, uid: u32, gid: u32) -> io::Result<()> {
    let n = cstr(name)?;
    let flags = libc::AT_SYMLINK_NOFOLLOW;
    check(unsafe { libc::fchownat(dir.as_raw_fd(), n.as_ptr(), uid, gid, flags) }).map(drop)
}

/// Give an open file that is still root's a new owner.
pub fn give_file(file: &OwnedFd, uid: u32, gid: u32) -> io::Result<()> {
    let st = stat(file)?;
    if st.st_uid != 0 || st.st_gid != 0 {
        return Ok(());
    }
    set_owner(file, Some(uid), Some(gid))
}

/// Make an open entry `uid`'s and `gid`'s; what is `None` stays. Nothing is
/// written when it has that owner.
pub fn set_owner(entry: &OwnedFd, uid: Option<u32>, gid: Option<u32>) -> io::Result<()> {
    let st = stat(entry)?;
    let (uid, gid) = (uid.unwrap_or(st.st_uid), gid.unwrap_or(st.st_gid));
    if (uid, gid) == (st.st_uid, st.st_gid) {
        return Ok(());
    }
    let flags = libc::AT_EMPTY_PATH;
    check(unsafe { libc::fchownat(entry.as_raw_fd(), c"".as_ptr(), uid, gid, flags) }).map(drop)
}

/// Give what is still root's below the folder `dir` a new owner. Each entry is
/// opened in the folder it was listed in and never through a link, so nobody
/// who changes the tree meanwhile leads this elsewhere. Links are left alone,
/// and the walk stays on the file system. An entry that fails does not keep the
/// rest; the first failure is returned at the end.
pub fn give_below(dir: &OwnedFd, uid: u32, gid: u32) -> io::Result<()> {
    let dev = stat(dir)?.st_dev;
    let mut failed = None;
    for entry in std::fs::read_dir(proc_path(dir))? {
        let give = || -> io::Result<()> {
            let fd = open_at(dir, &entry?.file_name(), 0)?;
            let st = stat(&fd)?;
            let kind = st.st_mode & libc::S_IFMT;
            if st.st_dev != dev || kind == libc::S_IFLNK {
                return Ok(());
            }
            let given = give_file(&fd, uid, gid);
            if kind == libc::S_IFDIR {
                give_below(&fd, uid, gid)?;
            }
            given
        };
        match give() {
            Err(e) if e.kind() != io::ErrorKind::NotFound => {
                failed.get_or_insert(e);
            }
            _ => {}
        }
    }
    failed.map_or(Ok(()), Err)
}

/// The folder at `path` in the folder `dir`, each missing part made for the user `owner`.
/// The last one is for the user alone: it can be for keys. No link is followed, whoever
/// made it: a volume can come from another sandbox, where somebody was root.
pub fn make_dir_in(dir: &OwnedFd, path: &Path, owner: (u32, u32)) -> io::Result<OwnedFd> {
    let mut at = dir.try_clone()?;
    let mut parts = path.components().peekable();
    while let Some(part) = parts.next() {
        let Component::Normal(name) = part else {
            return Err(io::Error::from_raw_os_error(libc::EINVAL));
        };
        let mode = if parts.peek().is_none() { 0o700 } else { 0o755 };
        let next = match open_at(&at, name, 0) {
            Err(e) if e.raw_os_error() == Some(libc::ENOENT) => {
                let n = cstr(name)?;
                check(unsafe { libc::mkdirat(at.as_raw_fd(), n.as_ptr(), mode) })?;
                chown_at(&at, name, owner.0, owner.1)?;
                open_at(&at, name, 0)?
            }
            found => found?,
        };
        if stat(&next)?.st_mode & libc::S_IFMT != libc::S_IFDIR {
            return Err(io::Error::other(format!(
                "{} is no folder, but a link or a file",
                name.to_string_lossy()
            )));
        }
        at = next;
    }
    Ok(at)
}

/// The entry `name` in `dir`, not following a link.
pub fn stat_at(dir: &OwnedFd, name: &OsStr) -> io::Result<libc::stat> {
    stat(&open_at(dir, name, 0)?)
}

/// Owner, mode and device of an open entry.
pub fn stat(fd: &OwnedFd) -> io::Result<libc::stat> {
    let mut st: libc::stat = unsafe { std::mem::zeroed() };
    check(unsafe { libc::fstat(fd.as_raw_fd(), &mut st) })?;
    Ok(st)
}

/// Open the folder at `path` (`O_PATH`), links followed.
pub fn open_dir(path: &Path) -> io::Result<OwnedFd> {
    let p = cstr(path.as_os_str())?;
    let flags = libc::O_PATH | libc::O_DIRECTORY | libc::O_CLOEXEC;
    let fd = check(unsafe { libc::open(p.as_ptr(), flags) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

/// Open the entry `name` in `dir` (`O_PATH`), a link as itself. An entry that
/// something is mounted on opens as what is mounted.
pub fn open_at(dir: &OwnedFd, name: &OsStr, extra: libc::c_int) -> io::Result<OwnedFd> {
    let n = cstr(name)?;
    let flags = libc::O_PATH | libc::O_NOFOLLOW | libc::O_CLOEXEC | extra;
    let fd = check(unsafe { libc::openat(dir.as_raw_fd(), n.as_ptr(), flags) })?;
    Ok(unsafe { OwnedFd::from_raw_fd(fd) })
}

fn read_link(dir: &OwnedFd, name: &OsStr) -> io::Result<PathBuf> {
    let n = cstr(name)?;
    let mut buf = vec![0u8; libc::PATH_MAX as usize];
    let len = unsafe {
        libc::readlinkat(
            dir.as_raw_fd(),
            n.as_ptr(),
            buf.as_mut_ptr().cast(),
            buf.len(),
        )
    };
    if len < 0 {
        return Err(io::Error::last_os_error());
    }
    buf.truncate(len as usize);
    Ok(PathBuf::from(OsString::from_vec(buf)))
}

/// The names of a path, `..` included, the root and `.` not.
fn names(p: &Path) -> VecDeque<OsString> {
    p.components()
        .filter_map(|c| match c {
            Component::Normal(n) => Some(n.to_os_string()),
            Component::ParentDir => Some("..".into()),
            _ => None,
        })
        .collect()
}

fn real_path(dirs: &[(OwnedFd, OsString)]) -> PathBuf {
    std::iter::once(OsStr::new("/"))
        .chain(dirs.iter().map(|(_, n)| n.as_os_str()))
        .collect()
}

fn cstr(s: &OsStr) -> io::Result<CString> {
    CString::new(s.as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

fn check(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(rc)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    const UID: u32 = 4242;

    /// A root-owned tree with the user's home at `/home/dev`, and the image it
    /// came from. `None` (said on stderr) when not root: CI and
    /// `scripts/guest-test.sh` run these as root.
    struct Fixture {
        dir: PathBuf,
        tree: Tree,
    }

    impl Fixture {
        fn new(name: &str) -> Option<Fixture> {
            if !crate::root_test(name) {
                return None;
            }
            let dir = std::env::temp_dir().join(format!("nsb-tree-{name}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            for d in [
                "root/home/dev",
                "root/etc",
                "root/data",
                "image/home/dev",
                "image/etc",
            ] {
                std::fs::create_dir_all(dir.join(d)).unwrap();
            }
            std::os::unix::fs::chown(dir.join("root/home/dev"), Some(UID), Some(UID)).unwrap();
            let image = open_dir(&dir.join("image")).unwrap();
            let user = User {
                uid: UID,
                gid: UID,
                home: Some("/home/dev".into()),
            };
            let tree = Tree::open(&dir.join("root"), Some(image), Some(user), |_| {}).unwrap();
            Some(Fixture { dir, tree })
        }

        fn at(&self, p: &str) -> PathBuf {
            self.dir.join("root").join(p)
        }

        fn make(&self, p: &str, want: Want) -> io::Result<Found> {
            let visit = &mut |_: &OwnedFd, _: &OsStr, _: &Path, _| Ok(());
            self.tree
                .make(Path::new(p), want, InTheWay::MoveAside, visit)
        }
    }

    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }

    fn is_dir(p: &Path) -> bool {
        std::fs::symlink_metadata(p).unwrap().is_dir()
    }

    #[test]
    fn a_link_out_of_the_home_is_moved_aside_at_every_level() {
        let Some(f) = Fixture::new("levels") else {
            return;
        };
        let target = "/home/dev/.local/share/app";
        for link in [
            "home/dev/.local",
            "home/dev/.local/share",
            "home/dev/.local/share/app",
        ] {
            // Absolute, relative and dangling ones.
            for to in ["/etc", "../../../../etc", "/gone", "/home/dev/../../etc"] {
                let _ = std::fs::remove_dir_all(f.at("home/dev/.local"));
                let parent = f.at(link).parent().unwrap().to_path_buf();
                std::fs::create_dir_all(&parent).unwrap();
                for d in [f.at("home/dev/.local"), f.at("home/dev/.local/share")] {
                    if d.exists() {
                        std::os::unix::fs::chown(d, Some(UID), Some(UID)).unwrap();
                    }
                }
                symlink(to, f.at(link)).unwrap();
                // Asked not to move anything: refused, and the link stays.
                let visit = &mut |_: &OwnedFd, _: &OsStr, _: &Path, _| Ok(());
                let e = f
                    .tree
                    .make(Path::new(target), Want::Dir, InTheWay::Refuse, visit);
                assert!(e.is_err());
                assert!(f.at(link).is_symlink());

                let found = f.make(target, Want::Dir).unwrap();
                assert_eq!(found.path, Path::new(target));
                assert!(is_dir(&f.at(link)), "{link} -> {to}");
                assert!(is_dir(&f.at(&target[1..])), "{link} -> {to}");
                assert_eq!(std::fs::read_dir(f.at("etc")).unwrap().count(), 0);
                // Kept beside it.
                let kept = f.at(&format!("{link}.nanosb-moved-0"));
                assert_eq!(std::fs::read_link(&kept).unwrap(), Path::new(to));
                std::fs::remove_file(kept).unwrap();
            }
        }
    }

    #[test]
    fn a_link_to_a_place_in_the_home_is_followed() {
        let Some(f) = Fixture::new("dotfiles") else {
            return;
        };
        std::fs::create_dir_all(f.at("home/dev/dotfiles/config")).unwrap();
        for (n, to) in [
            "dotfiles/config",
            "/home/dev/dotfiles/config",
            "./dotfiles/../via",
        ]
        .iter()
        .enumerate()
        {
            if n == 2 {
                symlink("dotfiles/config", f.at("home/dev/via")).unwrap();
            }
            let link = f.at("home/dev/.config");
            symlink(to, &link).unwrap();
            let found = f
                .make(&format!("/home/dev/.config/app{n}"), Want::Dir)
                .unwrap();
            let real = format!("/home/dev/dotfiles/config/app{n}");
            assert_eq!(found.path, Path::new(&real));
            assert_eq!(std::fs::read_link(&link).unwrap(), Path::new(to));
            std::fs::remove_file(link).unwrap();
        }
    }

    #[test]
    fn without_a_user_every_link_is_followed_and_nothing_is_moved() {
        let Some(mut f) = Fixture::new("nouser") else {
            return;
        };
        f.tree.user = None;
        symlink("/data", f.at("home/dev/l")).unwrap();
        let found = f.make("/home/dev/l/x", Want::Dir).unwrap();
        assert_eq!(found.path, Path::new("/data/x"));
        std::fs::write(f.at("home/dev/f"), "").unwrap();
        assert!(f.make("/home/dev/f/x", Want::Dir).is_err());
        assert!(f.at("home/dev/f").is_file());
    }

    #[test]
    fn links_only_root_could_make_are_followed() {
        let Some(f) = Fixture::new("trusted") else {
            return;
        };
        // In a folder only root can write.
        symlink("../data", f.at("etc/link")).unwrap();
        let found = f.make("/etc/link/x", Want::Dir).unwrap();
        assert_eq!(found.path, Path::new("/data/x"));
        assert!(found.created && is_dir(&f.at("data/x")));
        // In the home, but the image ships the same one.
        for r in ["root", "image"] {
            symlink("/data", f.dir.join(r).join("home/dev/data")).unwrap();
        }
        let found = f.make("/home/dev/data/y", Want::Dir).unwrap();
        assert_eq!(found.path, Path::new("/data/y"));
        // The user pointed it elsewhere since.
        std::fs::remove_file(f.at("home/dev/data")).unwrap();
        symlink("/etc", f.at("home/dev/data")).unwrap();
        let found = f.make("/home/dev/data/z", Want::Dir).unwrap();
        assert_eq!(found.path, Path::new("/home/dev/data/z"));
        assert!(!f.at("etc/z").exists());
        // A link to a link to itself ends.
        symlink("loop", f.at("etc/loop")).unwrap();
        assert!(f.make("/etc/loop/x", Want::Dir).is_err());
        // Links to the root and to a folder's parent.
        symlink("/", f.at("etc/top")).unwrap();
        symlink("..", f.at("etc/up")).unwrap();
        for l in ["/etc/top", "/etc/up"] {
            assert_eq!(f.make(l, Want::Dir).unwrap().path, Path::new("/"));
            assert!(f.make(l, Want::File).is_err());
        }
    }

    #[test]
    fn a_folder_others_can_write_is_not_trusted() {
        let Some(f) = Fixture::new("sticky") else {
            return;
        };
        let mode = std::fs::Permissions::from_mode(0o1777);
        std::fs::set_permissions(f.at("data"), mode).unwrap();
        symlink("/etc", f.at("data/l")).unwrap();
        assert_eq!(
            f.make("/data/l", Want::Dir).unwrap().path,
            Path::new("/data/l")
        );
    }

    #[test]
    fn something_else_in_the_way_is_moved_aside() {
        let Some(f) = Fixture::new("aside") else {
            return;
        };
        std::fs::write(f.at("home/dev/.local"), "mine").unwrap();
        f.make("/home/dev/.local/share", Want::Dir).unwrap();
        let kept = f.at("home/dev/.local.nanosb-moved-0");
        assert_eq!(std::fs::read_to_string(kept).unwrap(), "mine");
        // Every simple name is taken already.
        for i in 0..200 {
            std::fs::write(f.at(&format!("home/dev/many.nanosb-moved-{i}")), "").unwrap();
        }
        std::fs::write(f.at("home/dev/many"), "").unwrap();
        f.make("/home/dev/many/x", Want::Dir).unwrap();
        // Not where the user cannot write.
        std::fs::write(f.at("etc/file"), "root's").unwrap();
        let e = f.make("/etc/file/x", Want::Dir).unwrap_err().to_string();
        assert!(e.contains("left as it is"), "{e}");
        assert!(f.at("etc/file").is_file());
        std::fs::create_dir(f.at("home/dev/conf")).unwrap();
        assert!(f.make("/home/dev/conf", Want::File).unwrap().created);
        assert!(f.at("home/dev/conf").is_file());
        assert!(is_dir(&f.at("home/dev/conf.nanosb-moved-0")));
    }

    #[test]
    fn what_the_image_ships() {
        let Some(f) = Fixture::new("ships") else {
            return;
        };
        std::fs::create_dir(f.dir.join("image/home/dev/.config")).unwrap();
        symlink("/etc", f.dir.join("image/home/dev/l")).unwrap();
        for (p, ours) in [
            ("/home/dev", false),
            ("/home/dev/.config", false),
            ("/home/dev/.local", true),
            ("/home/dev/.local/share", true),
            ("/home/dev/l", false),
        ] {
            assert_eq!(f.tree.is_ours(Path::new(p)), ours, "{p}");
        }
        assert_eq!(f.tree.shipped(Path::new("/etc")).unwrap().st_uid, 0);
        // Unknown without an image: nothing counts as ours.
        let bare = Tree::open(&f.at(""), None, None, |_| {}).unwrap();
        assert!(!bare.is_ours(Path::new("/home/dev/.local")));
    }

    #[test]
    fn bad_paths_and_visits() {
        let Some(f) = Fixture::new("bad") else { return };
        assert!(f.make("/home/../etc", Want::Dir).is_err());
        assert!(f.tree.find_dir(Path::new("/home/dev/none")).is_err());
        let mut seen = Vec::new();
        let visit = &mut |_: &OwnedFd, _: &OsStr, p: &Path, created| {
            seen.push((p.to_path_buf(), created));
            Ok(())
        };
        f.tree
            .make(
                Path::new("/home/dev/a/b"),
                Want::File,
                InTheWay::MoveAside,
                visit,
            )
            .unwrap();
        let want = [
            ("/home", false),
            ("/home/dev", false),
            ("/home/dev/a", true),
            ("/home/dev/a/b", true),
        ];
        assert_eq!(seen, want.map(|(p, c)| (PathBuf::from(p), c)));
        assert_eq!(std::fs::metadata(f.at("home/dev/a/b")).unwrap().uid(), 0);
    }
}
