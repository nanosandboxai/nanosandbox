//! Paths in the sandbox's root that root prepares while booting: mount
//! targets, the home, the working directory and patched files.
//!
//! The workload user can write to some of the folders on the way (its home
//! above all), and what it left there on an earlier boot must not steer root:
//! a symlink at `~/.local` would put a mount, a file or an owner change
//! anywhere. So a path is walked one entry at a time, and a symlink is
//! followed only where that user could not have made it: in a folder that only
//! root can write, or when the image ships the same link. Any other link is
//! removed, and a file in the way is moved aside, so it never keeps the
//! sandbox from starting.

use std::collections::VecDeque;
use std::ffi::{CString, OsStr, OsString};
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Component, Path, PathBuf};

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
    /// Remove a link, move anything else aside.
    Replace,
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

/// The sandbox's root, with the image it was made from.
pub struct Tree {
    root: OwnedFd,
    image: Option<OwnedFd>,
    /// Follow every link, as a process without root's rights may as well.
    follow_all: bool,
    log: fn(&str),
}

impl Tree {
    /// The tree at `root`. `image` is the image's own read-only tree, when the
    /// root is a disk stacked over one. `log` gets a line for every entry that
    /// was replaced.
    pub fn open(root: &Path, image: Option<OwnedFd>, log: fn(&str)) -> io::Result<Tree> {
        Ok(Tree {
            root: open_dir(root)?,
            image,
            follow_all: unsafe { libc::geteuid() } != 0,
            log,
        })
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
                    if in_the_way == InTheWay::Refuse {
                        return Err(bad(&format!("{} is in the way", real.display())));
                    }
                    self.clear(here, &name, &real, mode)?;
                    found = Err(io::Error::from_raw_os_error(libc::ENOENT));
                }
            }
            let fd = match found {
                Ok(fd) => fd,
                Err(e) if create && e.raw_os_error() == Some(libc::ENOENT) => {
                    let n = cstr(&name)?;
                    if !last || want == Want::Dir {
                        check(unsafe { libc::mkdirat(here.as_raw_fd(), n.as_ptr(), 0o755) })?;
                    } else {
                        drop(create_file(here, &name, 0o644)?);
                    }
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
        if self.follow_all {
            return Ok(true);
        }
        let d = stat(dir)?;
        if d.st_uid == 0 && d.st_mode & 0o022 == 0 {
            return Ok(true);
        }
        Ok(self
            .in_image(real)
            .is_some_and(|(dir, name)| read_link(&dir, &name).is_ok_and(|shipped| shipped == to)))
    }

    /// Make room for an entry.
    fn clear(&self, dir: &OwnedFd, name: &OsStr, real: &Path, mode: u32) -> io::Result<()> {
        let n = cstr(name)?;
        if mode == libc::S_IFLNK {
            check(unsafe { libc::unlinkat(dir.as_raw_fd(), n.as_ptr(), 0) })?;
            (self.log)(&format!("removed the link {} in the way", real.display()));
            return Ok(());
        }
        for i in 0..100 {
            let mut aside = name.to_os_string();
            aside.push(format!(".nanosb-moved-{i}"));
            if open_at(dir, &aside, 0).is_ok() {
                continue;
            }
            let a = cstr(&aside)?;
            check(unsafe {
                libc::renameat(dir.as_raw_fd(), n.as_ptr(), dir.as_raw_fd(), a.as_ptr())
            })?;
            (self.log)(&format!(
                "moved {} aside to {}",
                real.display(),
                aside.to_string_lossy()
            ));
            return Ok(());
        }
        Err(io::Error::from_raw_os_error(libc::EEXIST))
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
            let tree = Tree::open(&dir.join("root"), Some(image), |_| {}).unwrap();
            Some(Fixture { dir, tree })
        }

        fn at(&self, p: &str) -> PathBuf {
            self.dir.join("root").join(p)
        }

        fn make(&self, p: &str, want: Want) -> io::Result<Found> {
            let visit = &mut |_: &OwnedFd, _: &OsStr, _: &Path, _| Ok(());
            self.tree.make(Path::new(p), want, InTheWay::Replace, visit)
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
    fn a_link_the_user_made_is_replaced_at_every_level() {
        let Some(f) = Fixture::new("levels") else {
            return;
        };
        let target = "/home/dev/.local/share/app";
        for (link, rest) in [
            ("home/dev/.local", "share/app"),
            ("home/dev/.local/share", "app"),
            ("home/dev/.local/share/app", ""),
        ] {
            // Absolute, relative and dangling ones.
            for to in ["/etc", "../../../../etc", "/gone"] {
                let _ = std::fs::remove_dir_all(f.at("home/dev/.local"));
                let parent = f.at(link).parent().unwrap().to_path_buf();
                std::fs::create_dir_all(&parent).unwrap();
                for d in [f.at("home/dev/.local"), f.at("home/dev/.local/share")] {
                    if d.exists() {
                        std::os::unix::fs::chown(d, Some(UID), Some(UID)).unwrap();
                    }
                }
                symlink(to, f.at(link)).unwrap();
                let found = f.make(target, Want::Dir).unwrap();
                assert_eq!(found.path, Path::new(target));
                assert!(
                    is_dir(&f.at(link)) && is_dir(&f.at(&target[1..])),
                    "{link} -> {to}"
                );
                assert_eq!(std::fs::read_dir(f.at("etc")).unwrap().count(), 0, "{rest}");
                // Asked not to replace: refused, and the link stays.
                std::fs::remove_dir_all(f.at(link)).unwrap();
                symlink(to, f.at(link)).unwrap();
                let visit = &mut |_: &OwnedFd, _: &OsStr, _: &Path, _| Ok(());
                let e = f
                    .tree
                    .make(Path::new(target), Want::Dir, InTheWay::Refuse, visit);
                assert!(e.is_err());
                assert!(f.at(link).is_symlink());
                std::fs::remove_file(f.at(link)).unwrap();
            }
        }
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
        let bare = Tree::open(&f.at(""), None, |_| {}).unwrap();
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
                InTheWay::Replace,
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
