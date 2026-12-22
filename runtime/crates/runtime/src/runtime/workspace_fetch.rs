//! Taking a sandbox's branch from the bundle its guest made (the isolated
//! workspace) into the user's repository.
//!
//! The bundle is the guest's. It is read by handle into a file of the host's,
//! fetched without tags within limits, checked whole by git, and only
//! `refs/nanosb/*` is written: the user's branches change when they merge it, as
//! on macOS and Linux.

use std::path::Path;
use std::process::Command;
use std::time::Duration;

use nanosb_platform::beneath::Dir;
use nanosb_platform::limited::{self, Limits};

/// The largest bundle taken.
const BUNDLE_MAX: u64 = 16 << 30;

/// Flags of every fetch from a guest.
const FETCH: &[&str] = &[
    "-c",
    "protocol.ext.allow=never",
    "-c",
    "fetch.fsckObjects=true",
    // Found in old repositories, and harmless.
    "-c",
    "fetch.fsck.zeroPaddedFilemode=ignore",
    "-c",
    "fetch.fsck.missingSpaceBeforeDate=ignore",
    "-c",
    "fetch.fsck.badTimezone=ignore",
    "-c",
    "gc.auto=0",
    "-c",
    "maintenance.auto=false",
    "fetch",
    "-q",
    "--no-tags",
    "--no-recurse-submodules",
    "--no-write-fetch-head",
];

/// The ref a sandbox's `branch` is saved to (`nanosb/<id>` to
/// `refs/nanosb/<id>`).
pub(super) fn review_ref(branch: &str) -> String {
    format!("refs/nanosb/{}", branch.trim_start_matches("nanosb/"))
}

/// What git may use for a guest's bundle, as for a clone elsewhere.
const LIMITS: Limits = Limits {
    time: Duration::from_secs(15 * 60),
    idle: Duration::from_secs(3 * 60),
    memory: 4 << 30,
    output: 1 << 20,
    cut_output: false,
};

fn run(c: Command, what: &str) -> Result<String, String> {
    let out = limited::run(c, Vec::new(), LIMITS).map_err(|e| format!("{what}: git: {e}"))?;
    if !out.status.success() {
        let why = String::from_utf8_lossy(&out.stderr);
        return Err(format!("{what}: {}", why.trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Fetch `branch` from the bundle `name` in the shared folder `shared` into the
/// repository `git` runs in, by way of `private`, a folder of the host's.
/// Other work that was there (an earlier sandbox with that branch name, or a
/// rewritten branch) is kept as `<ref>-moved-<n>`.
pub(super) fn fetch_bundle(
    git: &dyn Fn() -> Command,
    shared: &Path,
    name: &str,
    private: &Path,
    branch: &str,
) -> Result<Fetched, String> {
    std::fs::create_dir_all(private).map_err(|e| format!("{}: {e}", private.display()))?;
    let bundle = private.join("in.bundle");
    let _ = std::fs::remove_file(&bundle);
    Dir::open(shared)
        .and_then(|d| d.copy_out(name, &bundle, BUNDLE_MAX))
        .map_err(|e| format!("the sandbox's bundle: {e}"))?;
    let done = fetch_file(git, &bundle, branch);
    let _ = std::fs::remove_file(&bundle);
    done
}

fn fetch_file(git: &dyn Fn() -> Command, bundle: &Path, branch: &str) -> Result<Fetched, String> {
    let g = |args: &[&str]| {
        let mut c = git();
        c.args(args);
        c
    };
    let dest = review_ref(branch);
    let incoming = format!("refs/nanosb-incoming/{}", std::process::id());
    let mut fetch = g(FETCH);
    fetch
        .arg(bundle)
        .arg(format!("+refs/heads/{branch}:{incoming}"));
    run(fetch, "fetch the sandbox branch")?;
    let moved = (|| {
        let tip = run(g(&["rev-parse", "--verify", &incoming]), "its commit")?;
        let old = run(g(&["rev-parse", "-q", "--verify", &dest]), "").ok();
        if let Some(old) = old.as_deref().filter(|o| *o != tip) {
            let forward = run(g(&["merge-base", "--is-ancestor", old, &tip]), "").is_ok();
            if !forward {
                let free = (1..100_000)
                    .map(|n| format!("{dest}-moved-{n}"))
                    .find(|r| run(g(&["rev-parse", "-q", "--verify", r]), "").is_err())
                    .ok_or("no free ref for the earlier work")?;
                run(g(&["update-ref", &free, old, ""]), "keep the earlier work")?;
            }
        }
        let was = old.unwrap_or_default();
        run(g(&["update-ref", &dest, &tip, &was]), "write its ref")
    })();
    let _ = run(g(&["update-ref", "-d", &incoming]), "");
    moved?;
    let pointers = pointers(&g, &dest);
    Ok(Fetched { dest, pointers })
}

/// What came of a fetch.
#[derive(Debug, PartialEq, Eq)]
pub(super) struct Fetched {
    /// The ref written.
    pub dest: String,
    /// The files in Git LFS that the branch changed: a bundle has only their
    /// pointers.
    pub pointers: Vec<String>,
}

impl Fetched {
    /// What the user has to know of [`Fetched::pointers`].
    pub fn note(&self) -> Option<String> {
        let all = &self.pointers;
        let more = match all.len() {
            0 => return None,
            n if n > 3 => format!(" and {} more", n - 3),
            _ => String::new(),
        };
        Some(format!(
            "{}{more}: only the pointer (Git LFS) came to {}, without the content, which the sandbox does not have either.",
            all[..all.len().min(3)].join(", "),
            self.dest
        ))
    }
}

/// A file in Git LFS: its path, and the content's SHA-256 and size.
pub(super) type LfsFile = (String, String, u64);

/// What the pointers at `paths` of `dest` say.
pub(super) fn lfs_files(git: &dyn Fn() -> Command, dest: &str, paths: &[String]) -> Vec<LfsFile> {
    let mut out = Vec::new();
    for path in paths {
        let mut c = git();
        c.args(["show", &format!("{dest}:{path}")]);
        let Ok(text) = run(c, "") else { continue };
        let field = |name: &str| {
            text.lines()
                .find_map(|l| l.strip_prefix(name))
                .map(str::to_string)
        };
        let oid = field("oid sha256:").filter(|o| {
            o.len() == 64
                && o.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
        });
        if let (Some(oid), Some(Ok(size))) = (oid, field("size ").map(|s| s.parse())) {
            out.push((path.clone(), oid, size));
        }
    }
    out
}

/// Put the contents of `files` that the guest left in `from` (named by their
/// SHA-256) into the LFS store of the repository `git` runs in, each checked.
/// Returns the paths of those that are not there now.
pub(super) fn take_lfs(
    git: &dyn Fn() -> Command,
    from: &Path,
    private: &Path,
    files: &[LfsFile],
) -> Vec<String> {
    use sha2::{Digest, Sha256};
    let ask = |args: &[&str]| {
        let mut c = git();
        c.args(args);
        run(c, "").ok().filter(|s| !s.is_empty())
    };
    let Some(common) = ask(&["rev-parse", "--path-format=absolute", "--git-common-dir"]) else {
        return files.iter().map(|f| f.0.clone()).collect();
    };
    let common = Path::new(&common).to_path_buf();
    let store = match ask(&["config", "--type=path", "--get", "lfs.storage"]) {
        Some(set) => common.join(set),
        None => common.join("lfs"),
    };
    let dir = Dir::open(from).ok();
    let mut missing = Vec::new();
    for (path, oid, size) in files {
        let to = store
            .join("objects")
            .join(&oid[..2])
            .join(&oid[2..4])
            .join(oid);
        if std::fs::metadata(&to).is_ok_and(|m| m.len() == *size) {
            continue;
        }
        let tmp = private.join(format!("lfs-{oid}"));
        let _ = std::fs::remove_file(&tmp);
        let copied = dir
            .as_ref()
            .is_some_and(|d| d.copy_out(oid, &tmp, *size).is_ok());
        let good = copied
            && std::fs::read(&tmp).is_ok_and(|b| {
                let sum: String = Sha256::digest(&b)
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect();
                b.len() as u64 == *size && sum == *oid
            });
        let placed = good
            && to
                .parent()
                .is_some_and(|d| std::fs::create_dir_all(d).is_ok())
            && std::fs::rename(&tmp, &to).is_ok();
        let _ = std::fs::remove_file(&tmp);
        if !placed {
            missing.push(path.clone());
        }
    }
    missing
}

/// See [`Fetched::pointers`].
fn pointers(g: &dyn Fn(&[&str]) -> Command, dest: &str) -> Vec<String> {
    let list = |args: &[&str]| run(g(args), "").unwrap_or_default();
    let changed = list(&[
        "diff",
        "--name-only",
        "-z",
        "--no-renames",
        &format!("HEAD...{dest}"),
    ]);
    let changed: std::collections::HashSet<&str> = changed.split('\0').collect();
    let version = "version https://git-lfs.github.com/spec/v1";
    let found = list(&["grep", "-l", "-z", "-I", "-F", version, dest, "--"]);
    let paths = found
        .split('\0')
        .filter_map(|p| p.strip_prefix(dest)?.strip_prefix(':'));
    paths
        .filter(|p| changed.contains(p))
        .map(str::to_string)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn git_in(dir: &Path, args: &[&str]) -> String {
        let mut c = Command::new("git");
        c.args(["-c", "user.name=t", "-c", "user.email=t@t"])
            .args(args)
            .current_dir(dir);
        run(c, &args.join(" ")).unwrap()
    }

    /// A project, a guest's clone of it on `nanosb/x`, and the shared folder.
    fn case() -> (tempfile::TempDir, PathBuf, PathBuf, PathBuf) {
        let tmp = tempfile::tempdir().unwrap();
        let (src, guest) = (tmp.path().join("src"), tmp.path().join("guest"));
        let shared = tmp.path().join("ws");
        std::fs::create_dir(&src).unwrap();
        std::fs::create_dir(&shared).unwrap();
        git_in(&src, &["init", "-q", "-b", "main"]);
        git_in(&src, &["commit", "-q", "--allow-empty", "-m", "init"]);
        let from = src.display().to_string();
        git_in(tmp.path(), &["clone", "-q", &from, "guest"]);
        git_in(&guest, &["checkout", "-q", "-b", "nanosb/x"]);
        (tmp, src, guest, shared)
    }

    fn bundle(guest: &Path, shared: &Path, message: &str) -> String {
        std::fs::write(guest.join("f"), message).unwrap();
        git_in(guest, &["add", "f"]);
        git_in(guest, &["commit", "-qm", message]);
        git_in(guest, &["tag", "-f", "guests"]);
        let out = shared.join("out.bundle").display().to_string();
        let r = "refs/heads/nanosb/x";
        git_in(guest, &["bundle", "create", "-q", &out, r]);
        git_in(guest, &["rev-parse", "HEAD"])
    }

    fn fetch(src: &Path, shared: &Path) -> Result<String, String> {
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(&git, shared, "out.bundle", &private, "nanosb/x")?;
        assert_eq!((done.pointers.len(), done.note()), (0, None));
        Ok(done.dest)
    }

    /// The content of a file in Git LFS is not in the bundle: the user is told
    /// of each one that the sandbox changed.
    #[test]
    fn files_in_git_lfs_are_named() {
        let (_t, src, guest, shared) = case();
        let oid = "a".repeat(64);
        let text =
            format!("version https://git-lfs.github.com/spec/v1\noid sha256:{oid}\nsize 1\n");
        let text = text.as_str();
        std::fs::write(src.join("theirs.bin"), text).unwrap();
        git_in(&src, &["add", "."]);
        git_in(&src, &["commit", "-qm", "theirs"]);
        git_in(&guest, &["pull", "-q", "origin", "main"]);
        std::fs::create_dir(guest.join("a b")).unwrap();
        std::fs::write(guest.join("a b/new.bin"), text).unwrap();
        git_in(&guest, &["add", "."]);
        bundle(&guest, &shared, "one");
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = shared.with_file_name("private");
        let done = fetch_bundle(&git, &shared, "out.bundle", &private, "nanosb/x").unwrap();
        assert_eq!(done.pointers, ["a b/new.bin"]);
        let note = done.note().unwrap();
        assert!(note.starts_with("a b/new.bin: only the pointer"), "{note}");
        let files = lfs_files(&git, &done.dest, &done.pointers);
        assert_eq!(files, [("a b/new.bin".to_string(), oid, 1)]);
    }

    #[test]
    fn only_the_review_ref_is_written() {
        let (_t, src, guest, shared) = case();
        git_in(&src, &["branch", "nanosb/x"]);
        let users = git_in(&src, &["rev-parse", "refs/heads/nanosb/x"]);
        let one = bundle(&guest, &shared, "one");
        assert_eq!(fetch(&src, &shared).unwrap(), "refs/nanosb/x");
        assert_eq!(git_in(&src, &["rev-parse", "refs/nanosb/x"]), one);
        assert_eq!(git_in(&src, &["rev-parse", "refs/heads/nanosb/x"]), users);
        // Forward, then rewritten.
        let two = bundle(&guest, &shared, "two");
        fetch(&src, &shared).unwrap();
        git_in(&guest, &["reset", "-q", "--hard", &one]);
        let other = bundle(&guest, &shared, "other");
        fetch(&src, &shared).unwrap();
        assert_eq!(git_in(&src, &["rev-parse", "refs/nanosb/x"]), other);
        assert_eq!(git_in(&src, &["rev-parse", "refs/nanosb/x-moved-1"]), two);
        let refs = git_in(&src, &["for-each-ref", "--format=%(refname)"]);
        assert_eq!(
            refs.lines().collect::<Vec<_>>(),
            [
                "refs/heads/main",
                "refs/heads/nanosb/x",
                "refs/nanosb/x",
                "refs/nanosb/x-moved-1"
            ]
        );
        assert!(!src.join(".git/FETCH_HEAD").exists());
    }

    /// A project whose history is cut off (`git clone --depth`) stays as it is.
    #[test]
    fn a_shallow_project_stays_whole() {
        let (tmp, full, _, shared) = case();
        for n in ["1", "2"] {
            git_in(&full, &["commit", "-q", "--allow-empty", "-m", n]);
        }
        let url = |of: &Path| format!("file://{}", of.display());
        git_in(
            tmp.path(),
            &["clone", "-q", "--depth=1", &url(&full), "cut"],
        );
        let src = tmp.path().join("cut");
        git_in(
            tmp.path(),
            &["clone", "-q", "--depth=1", &url(&src), "guest2"],
        );
        let guest = tmp.path().join("guest2");
        git_in(&guest, &["checkout", "-q", "-b", "nanosb/x"]);
        bundle(&guest, &shared, "one");
        let out = shared.join("out.bundle").display().to_string();
        let r = "refs/heads/nanosb/x";
        git_in(
            &guest,
            &["bundle", "create", "-q", &out, r, "^refs/heads/main"],
        );
        let shallow = std::fs::read(src.join(".git/shallow")).unwrap();
        fetch(&src, &shared).unwrap();
        assert_eq!(std::fs::read(src.join(".git/shallow")).unwrap(), shallow);
        assert_eq!(git_in(&src, &["rev-list", "--count", "refs/nanosb/x"]), "2");
        git_in(&src, &["fsck", "--strict"]);
    }

    /// What the guest left of contents in Git LFS goes to the project's store,
    /// checked; what is missing or wrong is named.
    #[test]
    fn contents_in_git_lfs_come_along() {
        use sha2::{Digest, Sha256};
        let (tmp, src, _, _) = case();
        let from = tmp.path().join("lfs");
        std::fs::create_dir(&from).unwrap();
        let sum = |b: &[u8]| -> String {
            Sha256::digest(b)
                .iter()
                .map(|b| format!("{b:02x}"))
                .collect()
        };
        let file = |path: &str, content: &[u8], there: Option<&[u8]>| {
            let oid = sum(content);
            if let Some(there) = there {
                std::fs::write(from.join(&oid), there).unwrap();
            }
            (path.to_string(), oid, content.len() as u64)
        };
        let files = [
            file("good.bin", b"good", Some(b"good")),
            file("gone.bin", b"gone", None),
            file("wrong.bin", b"right", Some(b"wrong")),
        ];
        let git = || {
            let mut c = Command::new("git");
            c.arg("-C").arg(&src);
            c
        };
        let private = tmp.path().join("private");
        std::fs::create_dir(&private).unwrap();
        let missing = take_lfs(&git, &from, &private, &files);
        assert_eq!(missing, ["gone.bin", "wrong.bin"]);
        let oid = &files[0].1;
        let at = src
            .join(".git/lfs/objects")
            .join(&oid[..2])
            .join(&oid[2..4])
            .join(oid);
        assert_eq!(std::fs::read(at).unwrap(), b"good");
        // Where the user's settings say.
        git_in(&src, &["config", "lfs.storage", "elsewhere"]);
        assert_eq!(
            take_lfs(&git, &from, &private, &files[..1]),
            Vec::<String>::new()
        );
        assert!(src.join(".git/elsewhere/objects").exists());
    }

    /// Only a bundle that is one, and whole.
    #[test]
    fn what_is_no_whole_bundle_is_refused() {
        let (_t, src, guest, shared) = case();
        bundle(&guest, &shared, "one");
        let file = shared.join("out.bundle");
        std::fs::remove_file(&file).unwrap();
        let from = guest.display().to_string();
        git_in(&shared, &["clone", "-q", &from, "out.bundle"]);
        assert!(fetch(&src, &shared).is_err());
        std::fs::remove_dir_all(&file).unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&guest, &file).unwrap();
            assert!(fetch(&src, &shared).is_err());
            std::fs::remove_file(&file).unwrap();
        }
        // A bundle that says it needs nothing, and lacks a commit.
        bundle(&guest, &shared, "two");
        let r = "refs/heads/nanosb/x";
        let out = file.display().to_string();
        git_in(&guest, &["bundle", "create", "-q", &out, r, "^HEAD~"]);
        let bytes = std::fs::read(&file).unwrap();
        let text = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).into_owned();
        let needs = text.lines().find(|l| l.starts_with('-')).unwrap();
        let at = text.find(needs).unwrap();
        let mut lying = bytes[..at].to_vec();
        lying.extend(&bytes[at + needs.len() + 1..]);
        std::fs::write(&file, lying).unwrap();
        assert!(fetch(&src, &shared).is_err());
        assert_eq!(git_in(&src, &["for-each-ref", "refs/nanosb*"]), "");
    }
}
