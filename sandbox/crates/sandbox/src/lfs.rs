//! Git LFS without `git-lfs`: what git holds of such a file is a pointer, its
//! content is beside git's objects. A clone's goes with the clone, so it is
//! taken over with the commits that point to it.

use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

/// Pointers are smaller than this, as `git-lfs` has it too.
pub(crate) const POINTER_MAX: usize = 1024;

const VERSION: &str = "version https://git-lfs.github.com/spec/v1";
/// What it was before.
const OLD: [&str; 2] = [
    "version https://hawser.github.com/spec/v1",
    "version http://git-media.io/v/2",
];

/// What the names of our files that are not whole yet begin with.
const TMP: &str = "nanosb-";

/// What git holds in place of a file's content.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct Pointer {
    /// SHA-256, in hex.
    pub oid: String,
    pub size: u64,
}

impl Pointer {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        if bytes.len() >= POINTER_MAX {
            return None;
        }
        let mut lines = std::str::from_utf8(bytes).ok()?.lines();
        let first = lines.next()?.trim_end();
        if first != VERSION && !OLD.contains(&first) {
            return None;
        }
        let (mut oid, mut size) = (None, None);
        for line in lines {
            match line.trim_end().split_once(' ') {
                Some(("oid", v)) => oid = v.strip_prefix("sha256:").map(str::to_string),
                Some(("size", v)) => size = v.parse().ok(),
                _ => {}
            }
        }
        let oid = oid?;
        // It becomes a path.
        let good = |b: u8| b.is_ascii_digit() || (b'a'..=b'f').contains(&b);
        (oid.len() == 64 && oid.bytes().all(good)).then_some(Self { oid, size: size? })
    }

    pub fn text(&self) -> String {
        format!("{VERSION}\noid sha256:{}\nsize {}\n", self.oid, self.size)
    }

    /// The folder of its content in an `lfs` one; the file is named `oid`.
    pub fn folder(&self) -> PathBuf {
        let dir = Path::new("objects").join(&self.oid[..2]);
        dir.join(&self.oid[2..4])
    }

    /// That of what `from` holds, copied to `to` on the way.
    pub fn of(from: &mut impl Read, to: &mut impl Write) -> std::io::Result<Self> {
        let mut hash = Sha256::new();
        let mut size = 0;
        let mut buf = vec![0; 256 << 10];
        loop {
            let n = from.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hash.update(&buf[..n]);
            to.write_all(&buf[..n])?;
            size += n as u64;
        }
        let oid = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        Ok(Self { oid, size })
    }
}

/// Why a content was not taken.
#[derive(Debug)]
pub(crate) enum Refused {
    /// It is not what its pointer says.
    Other,
    Io(std::io::Error),
}

impl From<std::io::Error> for Refused {
    fn from(e: std::io::Error) -> Self {
        Refused::Io(e)
    }
}

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Refused::Other => f.write_str("is not what its pointer says"),
            Refused::Io(e) => write!(f, "could not be copied: {e}"),
        }
    }
}

/// The LFS store of the user's repository.
#[derive(Debug)]
pub(crate) struct Store(PathBuf);

impl Store {
    /// Where the user's settings say, as `git-lfs` finds it.
    pub fn of(repo: &git2::Repository) -> Self {
        let own = repo.commondir();
        let set = repo.config().and_then(|c| c.get_path("lfs.storage"));
        // (An absolute one replaces the folder.)
        Self(match set {
            Ok(dir) if !dir.as_os_str().is_empty() => own.join(dir),
            _ => own.join("lfs"),
        })
    }

    /// Where the content of `what` is, or would be.
    pub fn place(&self, what: &Pointer) -> PathBuf {
        self.0.join(what.folder()).join(&what.oid)
    }

    pub fn has(&self, what: &Pointer) -> bool {
        std::fs::metadata(self.place(what)).is_ok_and(|m| m.is_file() && m.len() == what.size)
    }

    /// Whether it is there and is what `what` says.
    pub fn has_good(&self, what: &Pointer) -> bool {
        let same = || -> std::io::Result<bool> {
            let mut file = File::open(self.place(what))?;
            Ok(Pointer::of(&mut file, &mut std::io::sink())? == *what)
        };
        self.has(what) && same().unwrap_or(false)
    }

    /// Its folder for files that are not whole yet, which `git-lfs` has too.
    fn tmp(&self) -> PathBuf {
        self.0.join("tmp")
    }

    /// Put the content of `from` there if it is what `what` says; else nothing
    /// stays of it.
    pub fn take(&self, from: File, what: &Pointer) -> Result<(), Refused> {
        let to = self.place(what);
        let dir = to.parent().unwrap_or(&self.0);
        std::fs::create_dir_all(dir)?;
        std::fs::create_dir_all(self.tmp())?;
        // On the same disk, so that it is there whole or not at all.
        let mut new = tempfile::Builder::new();
        let name = format!("{TMP}{}-", std::process::id());
        new.prefix(&name);
        // For whom the user's umask lets; by default it is only its owner's.
        #[cfg(unix)]
        new.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
        let mut tmp = new.tempfile_in(self.tmp())?;
        // One that is longer than it says is not read to its end.
        let mut from = from.take(what.size.saturating_add(1));
        if Pointer::of(&mut from, tmp.as_file_mut())? != *what {
            return Err(Refused::Other);
        }
        tmp.as_file().sync_all()?;
        tmp.persist(&to).map_err(|e| e.error)?;
        Ok(())
    }

    /// Have the names of `new` contents on the disk.
    pub fn sync(&self, new: &[Pointer]) {
        let mut folders = std::collections::HashSet::new();
        for what in new {
            let place = self.place(what);
            // Up to the store itself: each of them may be new.
            let up = place.ancestors().skip(1).take(4);
            folders.extend(up.map(Path::to_path_buf));
        }
        folders.iter().for_each(|f| crate::bring::sync_folder(f));
    }

    /// Remove what a process that ended left half done; `runs` tells by a name
    /// that begins with its id.
    pub fn sweep(&self, runs: &dyn Fn(&str) -> bool) {
        for entry in std::fs::read_dir(self.tmp())
            .into_iter()
            .flatten()
            .flatten()
        {
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.strip_prefix(TMP).is_some_and(|p| !runs(p)) {
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Take away again what [`Store::take`] put there.
    pub fn drop_again(&self, what: &Pointer) {
        let _ = std::fs::remove_file(self.place(what));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pointer_is_what_git_lfs_writes() {
        let p = Pointer::of(&mut &b"hello"[..], &mut std::io::sink()).unwrap();
        let text = "version https://git-lfs.github.com/spec/v1\noid sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824\nsize 5\n";
        assert_eq!(p.text(), text);
        assert_eq!(Pointer::parse(text.as_bytes()), Some(p.clone()));
        // With an extension, and of an old version.
        let more = text.replace("\noid", "\next-0-x sha256:00\noid");
        assert_eq!(Pointer::parse(more.as_bytes()), Some(p.clone()));
        let old = text.replace("git-lfs", "hawser");
        assert_eq!(Pointer::parse(old.as_bytes()), Some(p));
        for no in [
            text.replace("2cf2", "../."),
            text.replace("2cf2", "2CF2"),
            text.replace("size 5", "size -5"),
            text.replace("version", "Version"),
            text.replace("size 5\n", ""),
            format!("{text}{}", " ".repeat(1024)),
            String::new(),
        ] {
            assert_eq!(Pointer::parse(no.as_bytes()), None, "{no}");
        }
    }
}
