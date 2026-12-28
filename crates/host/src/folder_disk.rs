//! A new disk with the files of a host folder: how a folder volume becomes a shared
//! one (`docs/decisions/shared-volumes.md`, "Copying an old volume"). The host only
//! writes the new file system; it reads none. Nothing outside the folder is
//! read: a link is copied as a link, and never followed.

use std::collections::HashMap;
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use nanosb_ext4::{ImageBuilder, ImageOptions, Metadata, Timestamp};
use nanosb_platform::beneath::{Dir, Entry, Kind};

/// Make `disk` of `bytes` with what `folder` holds: owners, modes, links, times and
/// extended attributes as a sandbox sees them. `Err`: why not, and `disk` is no
/// disk.
pub fn create(folder: &Path, disk: &Path, bytes: u64) -> Result<(), String> {
    let failed = |e: &dyn std::fmt::Display| format!("{}: {e}", folder.display());
    let root = Dir::open(folder).map_err(|e| failed(&e))?;
    let itself = root.itself().map_err(|e| failed(&e))?;
    let image = ImageBuilder::create(disk, ImageOptions::writable(bytes))
        .map_err(|e| format!("make the disk: {e}"))?;
    let mut copy = Copy {
        image,
        device: itself.id.0,
        linked: HashMap::new(),
    };
    let done = copy
        .folder(&root, Path::new(""), &itself)
        .map_err(|(path, e)| match path.as_os_str().is_empty() {
            true => failed(&e),
            false => format!("{}: {e}", path.display()),
        });
    done?;
    let made = copy.image.finish();
    made.map(drop).map_err(|e| format!("make the disk: {e}"))
}

struct Copy {
    image: ImageBuilder,
    /// The device of the folder: something else mounted in it is not part of it.
    device: u64,
    /// Files with several names, by inode: the first name of each.
    linked: HashMap<(u64, u64), PathBuf>,
}

type Failed = (PathBuf, String);

impl Copy {
    /// Add the folder `path`, which is `dir`, and all it holds.
    fn folder(&mut self, dir: &Dir, path: &Path, about: &Entry) -> Result<(), Failed> {
        let here = |e: &dyn std::fmt::Display| (path.to_path_buf(), e.to_string());
        self.image
            .add_dir(path.as_os_str().as_bytes(), &metadata(about))
            .map_err(|e| here(&e))?;
        for name in dir.names().map_err(|e| here(&e))? {
            let at = path.join(&name);
            let there = |e: &dyn std::fmt::Display| (at.clone(), e.to_string());
            let entry = dir.entry(&name).map_err(|e| there(&e))?;
            if entry.id.0 != self.device {
                return Err(there(&"something else is mounted there"));
            }
            match entry.kind {
                Kind::Dir => {
                    let below = dir.dir(&name).map_err(|e| there(&e))?;
                    self.folder(&below, &at, &entry)?;
                }
                Kind::Link => {
                    let to = dir.read_link(&name).map_err(|e| there(&e))?;
                    self.image
                        .add_symlink(at.as_os_str().as_bytes(), to, &metadata(&entry))
                        .map_err(|e| there(&e))?;
                }
                Kind::File { .. } => self.file(&at, entry).map_err(|e| there(&e))?,
                Kind::Other => {
                    return Err(there(
                        &"it is a device, a pipe or a socket, which cannot be copied",
                    ))
                }
            }
        }
        Ok(())
    }

    fn file(&mut self, at: &Path, mut entry: Entry) -> Result<(), String> {
        let path = at.as_os_str().as_bytes();
        if entry.names > 1 {
            if let Some(first) = self.linked.get(&entry.id) {
                let first = first.as_os_str().as_bytes();
                return self
                    .image
                    .add_hardlink(path, first)
                    .map_err(|e| e.to_string());
            }
            self.linked.insert(entry.id, at.to_path_buf());
        }
        let mut file = entry.file.take().ok_or("it is no regular file any more")?;
        let long = file.metadata().map_err(|e| e.to_string())?.len();
        // One that grows meanwhile would never end.
        let mut content = (&mut file).take(long);
        let read = self
            .image
            .add_file(path, &metadata(&entry), &mut content)
            .map_err(|e| e.to_string())?;
        match read == long {
            true => Ok(()),
            false => Err("it changed while it was copied".into()),
        }
    }
}

fn metadata(entry: &Entry) -> Metadata {
    let time = Timestamp {
        sec: entry.modified.0,
        nsec: u32::try_from(entry.modified.1).unwrap_or(0),
    };
    Metadata {
        uid: entry.uid,
        gid: entry.gid,
        mode: entry.mode,
        atime: time,
        mtime: time,
        ctime: time,
        xattrs: entry.xattrs.clone(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanosb_ext4::reader::{Ext4Image, InodeInfo};
    use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};

    const MIB: u64 = 1 << 20;

    /// The files of a disk this test made, by path, with their content.
    fn read(disk: &Path) -> HashMap<String, (InodeInfo, Vec<u8>)> {
        let mut image = Ext4Image::open(disk).unwrap();
        let mut out = HashMap::new();
        image
            .walk(&mut |image, path, inode| {
                let mut content = Vec::new();
                if inode.file_type() == 0o100000 {
                    image.read_content(inode, &mut content)?;
                }
                let path = String::from_utf8_lossy(path);
                let path = path.trim_start_matches('/').to_string();
                out.insert(path, (inode.clone(), content));
                Ok(())
            })
            .unwrap();
        out
    }

    #[test]
    fn a_folder_becomes_a_disk() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("from");
        std::fs::create_dir_all(from.join("a/empty")).unwrap();
        std::fs::write(from.join("a/one"), "one").unwrap();
        std::fs::hard_link(from.join("a/one"), from.join("two")).unwrap();
        symlink("../../outside", from.join("a/link")).unwrap();
        std::fs::write(t.path().join("outside"), "secret").unwrap();
        std::fs::set_permissions(from.join("a/one"), PermissionsExt::from_mode(0o750)).unwrap();
        let time = filetime::FileTime::from_unix_time(1_000_000_000, 123);
        filetime::set_file_mtime(from.join("a/one"), time).unwrap();
        filetime::set_file_mtime(from.join("a"), time).unwrap();

        let disk = t.path().join("disk");
        create(&from, &disk, 64 * MIB).unwrap();
        assert!(nanosb_ext4::has_journal(&disk).unwrap());
        assert_eq!(std::fs::metadata(&disk).unwrap().len(), 64 * MIB);
        let all = read(&disk);
        let (one, content) = &all["a/one"];
        let host = std::fs::metadata(from.join("a/one")).unwrap();
        assert_eq!(content, b"one");
        assert_eq!(one.mode & 0o7777, 0o750);
        assert_eq!((one.uid, one.gid), (host.uid(), host.gid()));
        assert_eq!((one.mtime.sec, one.mtime.nsec), (1_000_000_000, 123));
        assert_eq!(all["two"].0.links, 2);
        assert_eq!(all["a"].0.mtime.sec, 1_000_000_000);
        assert!(all["a/empty"].0.is_dir());
        assert!(!std::fs::read(&disk)
            .unwrap()
            .windows(6)
            .any(|w| w == b"secret"));
    }

    #[test]
    fn what_cannot_be_copied_is_named() {
        // (Short: a socket's path has a limit.)
        let t = tempfile::tempdir_in("/tmp").unwrap();
        let disk = t.path().join("disk");
        let from = t.path().join("from");
        std::fs::create_dir_all(from.join("a")).unwrap();
        let _socket = std::os::unix::net::UnixListener::bind(from.join("a/s")).unwrap();
        let e = create(&from, &disk, 64 * MIB).unwrap_err();
        assert!(e.starts_with("a/s: it is a device"), "{e}");
        std::fs::remove_file(from.join("a/s")).unwrap();
        std::fs::write(from.join("big"), vec![1; 65 << 20]).unwrap();
        let e = create(&from, &disk, 64 * MIB).unwrap_err();
        assert!(e.starts_with("big: "), "{e}");
        let link = t.path().join("link");
        symlink(&from, &link).unwrap();
        assert!(create(&link, &disk, 64 * MIB).is_err());
    }

    /// On macOS a sandbox's owner and mode are kept beside the file, and its
    /// devices are plain files there.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_sandboxs_own_owner_and_mode_count() {
        let t = tempfile::tempdir().unwrap();
        let from = t.path().join("from");
        std::fs::create_dir(&from).unwrap();
        std::fs::write(from.join("f"), "x").unwrap();
        let given = |value: &str| {
            let done = std::process::Command::new("xattr")
                .args(["-w", "user.containers.override_stat", value])
                .arg(from.join("f"))
                .status();
            assert!(done.unwrap().success());
        };
        given("1000:1001:0100640");
        let disk = t.path().join("disk");
        create(&from, &disk, 64 * MIB).unwrap();
        let all = read(&disk);
        let (f, _) = &all["f"];
        assert_eq!((f.uid, f.gid, f.mode & 0o7777), (1000, 1001, 0o640));
        given("0:0:020666");
        let e = create(&from, &disk, 64 * MIB).unwrap_err();
        assert!(e.starts_with("f: it is a device"), "{e}");
    }
}
