//! Whether something in a folder changed between two looks at it.

use std::hash::{DefaultHasher, Hash, Hasher};
use std::path::Path;

/// How long a path of the host may be. (One of Windows has no such limit here.)
const PATH_MAX: usize = if cfg!(target_os = "macos") {
    1024
} else {
    4096
};

/// What `dir` with all that is in it looks like now: another number once a file
/// in it was written, made, removed or renamed. By names, sizes and times: no
/// content is read, no link is followed, and what `dir` itself is called does not
/// count.
///
/// Windows may tell the time of a write only once the file is closed: what a program
/// that still has a file open overwrote there, without a new size, can be missed. (A
/// folder with an open file in it can't be moved there, so such a clone is not
/// removed.)
///
/// What can't be looked at counts as that. Folders so deep that `longer` more
/// characters in the path of `dir` could hide them are left out.
pub fn stamp(dir: &Path, longer: usize) -> u64 {
    let room = PATH_MAX.saturating_sub(dir.as_os_str().len() + longer);
    let mut sum = 0u64;
    let mut todo = vec![dir.to_path_buf()];
    while let Some(at) = todo.pop() {
        let rel = at.strip_prefix(dir).unwrap_or(&at).to_path_buf();
        let mut count = |name: &Path, more: &dyn Fn(&mut DefaultHasher)| {
            let mut hash = DefaultHasher::new();
            rel.join(name).hash(&mut hash);
            more(&mut hash);
            // (In whatever order they are listed.)
            sum = sum.wrapping_add(hash.finish());
        };
        let entries = match std::fs::read_dir(&at) {
            Ok(entries) => entries,
            Err(e) => {
                count(Path::new(""), &|h| e.kind().hash(h));
                continue;
            }
        };
        for entry in entries {
            let entry = match entry {
                Ok(entry) => entry,
                Err(e) => {
                    count(Path::new(""), &|h| e.kind().hash(h));
                    break;
                }
            };
            let name = entry.file_name();
            // Of the entry itself, not of what it leads to. On Windows the file is
            // asked: a listing has the size and times of when it was last closed.
            let meta = match cfg!(windows) {
                true => std::fs::symlink_metadata(entry.path()),
                false => entry.metadata(),
            };
            match meta {
                Err(e) => count(Path::new(&name), &|h| e.kind().hash(h)),
                Ok(meta) => {
                    count(Path::new(&name), &|h| {
                        meta.modified().ok().hash(h);
                        meta.permissions().readonly().hash(h);
                        #[cfg(unix)]
                        {
                            use std::os::unix::fs::MetadataExt;
                            (meta.ino(), meta.mode()).hash(h);
                        }
                        #[cfg(windows)]
                        meta.created().ok().hash(h);
                        // (That of a folder says nothing.)
                        if !meta.is_dir() {
                            meta.len().hash(h);
                        }
                    });
                    let fits = cfg!(windows) || rel.join(&name).as_os_str().len() + 256 < room;
                    if meta.is_dir() && fits {
                        todo.push(entry.path());
                    }
                }
            }
        }
    }
    sum
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stamp_changes_with_what_is_in_a_folder() {
        let tmp = tempfile::tempdir().unwrap();
        let mut dir = tmp.path().join("a");
        std::fs::create_dir_all(dir.join("in/deep")).unwrap();
        let file = dir.join("in/deep/file");
        std::fs::write(&file, "one").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink("/none", dir.join("in/link")).unwrap();
        let mut last = stamp(&dir, 32);
        assert_eq!(stamp(&dir, 32), last);
        // Read, or under another name: the same.
        std::fs::read(&file).unwrap();
        std::fs::rename(&dir, tmp.path().join(".aside-a")).unwrap();
        assert_eq!(stamp(&tmp.path().join(".aside-a"), 0), last);
        std::fs::rename(tmp.path().join(".aside-a"), &dir).unwrap();

        type Change<'a> = (&'a str, &'a dyn Fn(&Path));
        let changes: [Change; 5] = [
            ("written", &|d| {
                std::fs::write(d.join("in/deep/file"), "two").unwrap()
            }),
            ("made", &|d| std::fs::write(d.join("in/new"), "").unwrap()),
            ("removed", &|d| {
                std::fs::remove_file(d.join("in/new")).unwrap()
            }),
            ("a folder", &|d| {
                std::fs::create_dir(d.join("empty")).unwrap()
            }),
            ("renamed", &|d| {
                std::fs::rename(d.join("empty"), d.join("other")).unwrap()
            }),
        ];
        for (what, change) in changes {
            // (Some file systems tell the time in steps.)
            std::thread::sleep(std::time::Duration::from_millis(20));
            change(&dir);
            let now = stamp(&dir, 32);
            assert_ne!(now, last, "{what}");
            last = now;
        }
        // Written by a program that had it open before, as a log or a database. (On
        // Windows its time is only certain once it is closed.)
        let mut open = std::fs::File::options().write(true).open(&file).unwrap();
        last = stamp(&dir, 32);
        std::thread::sleep(std::time::Duration::from_millis(20));
        std::io::Write::write_all(&mut open, b"2 a").unwrap();
        if cfg!(windows) {
            drop(open);
        }
        assert_ne!(stamp(&dir, 32), last, "written by one that had it open");
        dir.push("none");
        assert_eq!(stamp(&dir, 32), stamp(&dir, 32));
    }

    /// A folder whose path is as long as one can be looks the same when the name
    /// above it gets longer.
    #[cfg(unix)]
    #[test]
    fn a_deep_folder_looks_the_same_under_a_longer_name() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let dir = root.join("a");
        let mut deep = dir.clone();
        while deep.as_os_str().len() + 60 < PATH_MAX {
            deep.push("d".repeat(50));
        }
        std::fs::create_dir_all(&deep).unwrap();
        let before = stamp(&dir, 64);
        let longer = root.join("b".repeat(60));
        std::fs::rename(&dir, &longer).unwrap();
        assert_eq!(stamp(&longer, 64 - 59), before);
        std::fs::rename(&longer, &dir).unwrap();
    }
}
