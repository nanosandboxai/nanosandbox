//! Rootfs patches on a disk root (`NANOSB_PATCHES`).
//!
//! They are applied as root on every boot, also into folders the workload user
//! can write to, so every path goes through [`Tree`] and a file is always
//! written anew and renamed into place: writing into the existing one would
//! write through a link, or into another file the user hard-linked there.

use std::ffi::{OsStr, OsString};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::{fchown, PermissionsExt};
use std::path::{Path, PathBuf};

use runtime_config::RootfsPatchConfig as Patch;

use crate::tree::{
    chown_at, create_file, free_name, open_at, proc_path, stat, stat_at, InTheWay, Tree, Want,
};

/// Apply `patches` in order. `from` paths are read below `sources` (the boot
/// root, which the new root hides). Returns the real paths of what they
/// created or wrote; the caller decides whose those are.
pub fn apply(tree: &Tree, patches: &[Patch], sources: &OwnedFd) -> Result<Vec<PathBuf>, String> {
    let mut a = Applier {
        tree,
        made: Vec::new(),
    };
    let source = |from: &str| proc_path(sources).join(from.trim_start_matches('/'));
    for p in patches {
        match p {
            Patch::Mkdir { path, mode } => a.dir(Path::new(path), *mode),
            Patch::Text {
                path,
                content,
                mode,
            } => a.file(Path::new(path), &mut content.as_bytes(), *mode, None),
            Patch::CopyFile { from, to, mode } => a.copy(&source(from), Path::new(to), *mode),
            Patch::CopyDir { from, to } => a.copy_dir(&source(from), Path::new(to)),
            Patch::Remove { path, recursive } => a.remove(Path::new(path), *recursive),
        }
        .map_err(|e| format!("{}: {e}", describe(p)))?;
    }
    Ok(a.made)
}

fn describe(p: &Patch) -> String {
    match p {
        Patch::Mkdir { path, .. } => format!("mkdir {path}"),
        Patch::Text { path, .. } => format!("write {path}"),
        // (`from` is the host's copy of it here, which tells the user nothing.)
        Patch::CopyFile { to, .. } => format!("copy a file to {to}"),
        Patch::CopyDir { to, .. } => format!("copy a folder to {to}"),
        Patch::Remove { path, .. } => format!("remove {path}"),
    }
}

struct Applier<'a> {
    tree: &'a Tree,
    made: Vec<PathBuf>,
}

impl Applier<'_> {
    fn make(&mut self, path: &Path, want: Want) -> io::Result<crate::tree::Found> {
        let made = &mut self.made;
        let found = self.tree.make(
            path,
            want,
            InTheWay::MoveAside,
            &mut |_, _, real, created| {
                if created {
                    made.push(real.to_path_buf());
                }
                Ok(())
            },
        )?;
        if !found.created {
            self.made.push(found.path.clone());
        }
        Ok(found)
    }

    fn dir(&mut self, path: &Path, mode: Option<u32>) -> io::Result<()> {
        let found = self.make(path, Want::Dir)?;
        match mode {
            Some(m) => {
                std::fs::set_permissions(found.proc_path(), std::fs::Permissions::from_mode(m))
            }
            None => Ok(()),
        }
    }

    /// Write `content` as the file at `path`. An existing file keeps its owner
    /// and, unless `mode` or `default_mode` says otherwise, its mode.
    fn file(
        &mut self,
        path: &Path,
        content: &mut dyn io::Read,
        mode: Option<u32>,
        default_mode: Option<u32>,
    ) -> io::Result<()> {
        let found = self.make(path, Want::File)?;
        let Some((dir, name)) = &found.at else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let old = stat(&found.fd)?;
        let mode = mode.or(default_mode).unwrap_or(old.st_mode & 0o777);
        let mut body = Vec::new();
        content.read_to_end(&mut body)?;
        // Nothing to do on a later boot, also when the disk is full by then.
        if old.st_mode == libc::S_IFREG | mode
            && old.st_nlink == 1
            && old.st_size as usize == body.len()
            && std::fs::read(found.proc_path())? == body
        {
            return Ok(());
        }
        let temp = free_name(dir, OsStr::new(".nanosb-patch"), "-")?;
        let written = create_file(dir, &temp, 0o600).and_then(|mut f| {
            io::Write::write_all(&mut f, &body)?;
            fchown(&f, Some(old.st_uid), Some(old.st_gid))?;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
            std::fs::rename(proc_path(dir).join(&temp), proc_path(dir).join(name))
        });
        if written.is_err() {
            let _ = remove_at(dir, &temp);
        }
        written
    }

    fn copy(&mut self, from: &Path, to: &Path, mode: Option<u32>) -> io::Result<()> {
        let mut src = std::fs::File::open(from)?;
        let src_mode = src.metadata()?.permissions().mode() & 0o7777;
        self.file(to, &mut src, mode, Some(src_mode))
    }

    /// Copy a folder's tree, links as links.
    fn copy_dir(&mut self, from: &Path, to: &Path) -> io::Result<()> {
        let into = self.make(to, Want::Dir)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let ty = entry.file_type()?;
            let to = into.path.join(entry.file_name());
            if ty.is_symlink() {
                let target = std::fs::read_link(entry.path())?;
                let name = entry.file_name();
                match open_at(&into.fd, &name, 0).and_then(|fd| stat(&fd)) {
                    Ok(st) if st.st_mode & libc::S_IFMT == libc::S_IFDIR => {
                        self.tree
                            .make_room(&into.fd, &name, &to, InTheWay::MoveAside)?
                    }
                    Ok(_) => remove_at(&into.fd, &name)?,
                    Err(_) => {}
                }
                std::os::unix::fs::symlink(target, into.proc_path().join(&name))?;
                self.made.push(to);
            } else if ty.is_dir() {
                self.copy_dir(&entry.path(), &to)?;
            } else {
                self.copy(&entry.path(), &to, None)?;
            }
        }
        Ok(())
    }

    /// Remove `path`. Already gone is fine: patches run on every boot over the
    /// kept disk. So is a path the user leads somewhere else by now.
    fn remove(&mut self, path: &Path, recursive: bool) -> io::Result<()> {
        let (Some(parent), Some(name)) = (path.parent(), path.file_name()) else {
            return Err(io::ErrorKind::InvalidInput.into());
        };
        let dir = match self.tree.find_dir(parent) {
            Ok(d) => d,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(()),
            Err(e) if e.kind() == io::ErrorKind::InvalidInput && !has_dotdot(path) => return Ok(()),
            Err(e) => return Err(e),
        };
        let r = if recursive {
            std::fs::remove_dir_all(dir.proc_path().join(name))
        } else {
            remove_at(&dir.fd, name)
        };
        match r {
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            // A folder the user has put where a file is to be removed.
            Err(e)
                if e.raw_os_error() == Some(libc::EISDIR)
                    && self.tree.is_ours(&dir.path.join(name)) =>
            {
                Ok(())
            }
            r => r,
        }
    }
}

fn has_dotdot(p: &Path) -> bool {
    p.components().any(|c| c == std::path::Component::ParentDir)
}

fn remove_at(dir: &OwnedFd, name: &OsStr) -> io::Result<()> {
    std::fs::remove_file(proc_path(dir).join(name))
}

/// Give what patches made below `home` to the workload user: entries still
/// owned by root that the image does not ship.
pub fn give(tree: &Tree, made: &[PathBuf], home: &Path, uid: u32, gid: u32) -> io::Result<()> {
    for p in made.iter().filter(|p| p.starts_with(home)) {
        let (Some(parent), Some(name)) = (p.parent(), p.file_name().map(OsString::from)) else {
            continue;
        };
        if !tree.is_ours(p) {
            continue;
        }
        // Removed again by a later patch.
        let Ok(dir) = tree.find_dir(parent) else {
            continue;
        };
        if tree.on_disk(&dir.fd)? && stat_at(&dir.fd, &name).is_ok_and(|st| st.st_uid == 0) {
            chown_at(&dir.fd, &name, uid, gid)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tree::open_dir;
    use std::os::unix::fs::{symlink, MetadataExt};

    const UID: u32 = 4242;

    fn text(path: &str, content: &str) -> Patch {
        Patch::Text {
            path: path.into(),
            content: content.into(),
            mode: None,
        }
    }

    #[test]
    fn patches_in_the_home_are_the_users_and_never_written_through_it() {
        if !crate::root_test("patches_in_the_home_are_the_users_and_never_written_through_it") {
            return;
        }
        let t = std::env::temp_dir().join(format!("nsb-patches-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&t);
        for d in [
            "root/home/dev",
            "root/etc",
            "image/home/dev/shipped",
            "src/stage/1/sub",
        ] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        let at = |p: &str| t.join("root").join(p);
        std::os::unix::fs::chown(at("home/dev"), Some(UID), Some(UID)).unwrap();
        std::fs::create_dir(at("home/dev/shipped")).unwrap();
        std::fs::write(at("etc/shadow"), "secret").unwrap();
        std::fs::write(t.join("src/stage/1/sub/f"), "copied").unwrap();
        std::fs::write(t.join("src/stage/0"), "one").unwrap();
        symlink("f", t.join("src/stage/1/sub/l")).unwrap();
        // What the user left on an earlier boot.
        symlink("/etc", at("home/dev/.config")).unwrap();
        symlink("/etc/shadow", at("home/dev/note")).unwrap();
        std::fs::hard_link(at("etc/shadow"), at("home/dev/hard")).unwrap();
        // Names the patches may use, and a folder where they place a link.
        std::fs::create_dir(at("home/dev/.nanosb-patch.tmp")).unwrap();
        for i in 0..20 {
            std::fs::create_dir(at(&format!("home/dev/.nanosb-patch-{i}"))).unwrap();
        }
        std::fs::create_dir_all(at("home/dev/tree/sub/l/full")).unwrap();
        for d in ["home/dev/tree", "home/dev/tree/sub"] {
            std::os::unix::fs::chown(at(d), Some(UID), Some(UID)).unwrap();
        }
        // A dotfiles folder: the patch goes into it.
        std::fs::create_dir(at("home/dev/dotfiles")).unwrap();
        symlink("dotfiles", at("home/dev/.dots")).unwrap();

        let image = open_dir(&t.join("image")).unwrap();
        let user = crate::tree::User {
            uid: UID,
            gid: UID,
            home: Some("/home/dev".into()),
        };
        let tree = Tree::open(&t.join("root"), Some(image), Some(user), |_| {}).unwrap();
        let sources = open_dir(&t.join("src")).unwrap();
        let patches = [
            Patch::Mkdir {
                path: "/home/dev/made/deep".into(),
                mode: Some(0o750),
            },
            Patch::Mkdir {
                path: "/home/dev/shipped".into(),
                mode: None,
            },
            text("/home/dev/shipped/new", "n"),
            text("/home/dev/.config/app", "c"),
            text("/home/dev/note", "note"),
            text("/home/dev/.dots/rc", "rc"),
            text("/home/dev/hard", "mine now"),
            text("/opt/outside", "o"),
            Patch::CopyFile {
                from: "/stage/0".into(),
                to: "/home/dev/one".into(),
                mode: Some(0o600),
            },
            Patch::CopyDir {
                from: "/stage/1".into(),
                to: "/home/dev/tree".into(),
            },
            Patch::Remove {
                path: "/home/dev/gone/x".into(),
                recursive: false,
            },
        ];
        let home = Path::new("/home/dev");
        // Every boot applies them again over the kept disk.
        for boot in 1..=2 {
            let made = apply(&tree, &patches, &sources).unwrap();
            give(&tree, &made, home, UID, UID).unwrap();
            assert_eq!(std::fs::read_to_string(at("etc/shadow")).unwrap(), "secret");
            assert_eq!(std::fs::metadata(at("etc/shadow")).unwrap().uid(), 0);
            assert!(!at("etc/app").exists());
            assert!(at("home/dev/.dots").is_symlink());
            assert!(at("home/dev/tree/sub/l").is_symlink());
            assert!(at("home/dev/tree/sub/l.nanosb-moved-0/full").is_dir());
            for (p, uid, body) in [
                ("home/dev/made", UID, None),
                ("home/dev/made/deep", UID, None),
                ("home/dev/shipped", 0, None),
                ("home/dev/shipped/new", UID, Some("n")),
                ("home/dev/.config/app", UID, Some("c")),
                ("home/dev/note", UID, Some("note")),
                ("home/dev/dotfiles/rc", UID, Some("rc")),
                ("home/dev/hard", UID, Some("mine now")),
                ("home/dev/one", UID, Some("one")),
                ("home/dev/tree/sub/f", UID, Some("copied")),
                ("home/dev/tree/sub/l", UID, None),
                ("opt/outside", 0, Some("o")),
            ] {
                let m = std::fs::symlink_metadata(at(p)).unwrap_or_else(|e| panic!("{p}: {e}"));
                assert_eq!(m.uid(), uid, "boot {boot}: {p}");
                if let Some(b) = body {
                    assert_eq!(std::fs::read_to_string(at(p)).unwrap(), b, "{p}");
                }
            }
            assert_eq!(
                std::fs::metadata(at("home/dev/one")).unwrap().mode() & 0o777,
                0o600
            );
            assert_eq!(
                std::fs::metadata(at("opt/outside")).unwrap().mode() & 0o777,
                0o644
            );
        }

        // Removing: gone already, or a path the user redirected, is fine; what
        // is there goes, and nothing behind a link does.
        symlink("/etc", at("home/dev/away")).unwrap();
        let rm = |path: &str, recursive| Patch::Remove {
            path: path.into(),
            recursive,
        };
        let ops = [
            rm("/home/dev/away/shadow", false),
            rm("/home/dev/tree", true),
            rm("/opt/outside", false),
        ];
        apply(&tree, &ops, &sources).unwrap();
        assert!(at("etc/shadow").exists() && !at("home/dev/tree").exists());
        assert!(!at("opt/outside").exists());
        assert!(apply(&tree, &[text("/../x", "")], &sources).is_err());
        let _ = std::fs::remove_dir_all(&t);
    }
}
