//! What a sandbox writes in its clone's `.git` has no say on the host. The
//! private folder is a stand-in in the test's own temp folder.
use std::os::unix::fs::{symlink, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::*;
use crate::project::{BranchStrategy, ProjectMount};

thread_local! {
    /// How many folders were listed for what git can't see in them.
    pub(super) static LISTED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

struct Case {
    _tmp: tempfile::TempDir,
    source: PathBuf,
    clone: PathBuf,
    private: PathBuf,
    mount: ProjectMount,
    main: String,
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

const SAVED: &str = "refs/nanosb/safe0001";

impl Case {
    /// A project and a clone of it with a file of the agent's; a private
    /// folder that is a repository too.
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().canonicalize().unwrap();
        let make = |name: &str, file: &str| {
            let dir = root.join(name);
            std::fs::create_dir(&dir).unwrap();
            git(&dir, &["init", "-q", "-b", "main"]);
            std::fs::write(dir.join(file), "stand-in").unwrap();
            git(&dir, &["add", "."]);
            git(&dir, &["commit", "-qm", "init"]);
            dir
        };
        let source = make("app", "file");
        let private = make("private", "secret");
        let mut mount = ProjectMount::detect(&source).unwrap();
        let clone = mount
            .setup_in(&root.join("clones"), "safe0001", &BranchStrategy::Auto)
            .unwrap();
        std::fs::write(clone.join("work"), "mine").unwrap();
        let main = git(&source, &["rev-parse", "main"]);
        Self {
            _tmp: tmp,
            source,
            clone,
            private,
            mount,
            main,
        }
    }

    fn own(&self) -> UserRepo {
        UserRepo::of(&self.source, Some(&self.clone)).unwrap()
    }

    fn dot(&self, name: &str) -> PathBuf {
        self.clone.join(".git").join(name)
    }

    /// Nothing private is in the project, whose own branch did not move.
    fn untouched(&self) {
        assert_eq!(git(&self.source, &["rev-parse", "main"]), self.main);
        let all = git(&self.source, &["log", "--all", "--name-only", "--format="]);
        assert!(!all.contains("secret"), "{all}");
        assert_eq!(git(&self.private, &["status", "--porcelain"]), "");
        assert_eq!(git(&self.private, &["log", "--all", "--format=%s"]), "init");
    }

    /// The agent's work is saved, and only that.
    fn saved(mut self) {
        self.mount.teardown_with_notes().unwrap();
        let files = git(&self.source, &["ls-tree", "-r", "--name-only", SAVED]);
        assert_eq!(files, "file\nwork");
        assert!(!self.clone.exists());
        self.untouched();
    }

    /// It can be looked at, but not saved.
    fn refused_to_save(mut self, why: &str) {
        assert!(CloneGit::open(&self.clone).is_ok());
        let said = self.mount.teardown_with_notes().unwrap_err();
        assert!(said.contains(why), "{said}");
        assert!(self.clone.join("work").exists());
        self.untouched();
    }

    /// Nothing is saved, the clone is kept and the message says why.
    fn refused(mut self, why: &str) {
        assert!(CloneGit::open(&self.clone).is_err());
        let said = self.mount.teardown_with_notes().unwrap_err();
        assert!(said.contains(why), "{said}");
        let kept = format!("the clone was kept at {}", self.clone.display());
        assert!(said.contains(&kept), "{said}");
        assert!(self.clone.join("work").exists());
        let refs = git(&self.source, &["for-each-ref", "refs/nanosb"]);
        assert_eq!(refs, "");
        self.untouched();
    }
}

#[test]
fn its_settings_are_not_read() {
    let c = Case::new();
    let private = c.private.to_str().unwrap().to_string();
    git(&c.clone, &["config", "core.worktree", &private]);
    c.saved();
    for key in ["include.path", "includeIf.gitdir:/**.path"] {
        let c = Case::new();
        let text = format!("[core]\n\tworktree = {private}\n");
        std::fs::write(c.dot("more"), text).unwrap();
        let more = c.dot("more").display().to_string();
        git(&c.clone, &["config", key, &more]);
        c.saved();
    }
    let c = Case::new();
    git(&c.clone, &["config", "extensions.worktreeConfig", "true"]);
    let text = format!("[core]\n\tworktree = {}\n", c.private.display());
    std::fs::write(c.dot("config.worktree"), text).unwrap();
    c.saved();
    let c = Case::new();
    std::fs::write(c.dot("config"), "[[[").unwrap();
    c.saved();
}

#[test]
fn another_repository_is_refused() {
    let c = Case::new();
    let theirs = c.source.join(".git").display().to_string();
    std::fs::write(c.dot("commondir"), theirs).unwrap();
    std::fs::write(c.dot("HEAD"), "ref: refs/heads/main\n").unwrap();
    c.refused("points to another repository");

    let c = Case::new();
    let theirs = c.private.join(".git/objects").display().to_string();
    std::fs::write(c.dot("objects/info/alternates"), theirs).unwrap();
    c.refused("keeps objects in another place");

    let c = Case::new();
    std::fs::rename(c.dot(""), c.clone.join("git")).unwrap();
    symlink(c.private.join(".git"), c.clone.join(".git")).unwrap();
    c.refused("not a real directory");

    let c = Case::new();
    std::fs::rename(c.dot(""), c.clone.join("git")).unwrap();
    let to = format!("gitdir: {}\n", c.private.join(".git").display());
    std::fs::write(c.clone.join(".git"), to).unwrap();
    c.refused("not a real directory");
}

#[test]
fn links_in_its_git_directory_are_refused() {
    let places = [
        "HEAD",
        "index",
        "packed-refs",
        "refs",
        "refs/heads",
        "objects",
        "objects/pack",
        "objects/aa",
        "refs/heads/x",
        "info",
        "shallow",
    ];
    for place in places {
        let c = Case::new();
        let at = c.dot(place);
        if at.exists() {
            std::fs::rename(&at, c.clone.join("aside")).unwrap();
        }
        let to = c.private.join(".git").join(match place {
            "objects/aa" => "objects",
            "refs/heads/x" => "refs/heads/main",
            "packed-refs" | "shallow" => "HEAD",
            other => other,
        });
        symlink(to, &at).unwrap();
        c.refused("is a link");
    }
}

#[test]
fn a_repository_in_the_clone_is_only_a_link_or_refused() {
    let c = Case::new();
    let own = c.clone.join("own");
    std::fs::create_dir(&own).unwrap();
    git(&own, &["init", "-q"]);
    std::fs::write(own.join("f"), "f").unwrap();
    git(&own, &["add", "."]);
    git(&own, &["commit", "-qm", "f"]);
    let mut c = c;
    let said = c.mount.teardown_with_notes().unwrap_err();
    assert!(
        said.contains("own inside it has work that is nowhere else"),
        "{said}"
    );
    assert!(own.join("f").exists());
    std::fs::remove_dir_all(&own).unwrap();
    let from = c.private.display().to_string();
    git(&c.clone, &["clone", "-q", &from, "lib"]);
    c.mount.teardown_with_notes().unwrap();
    let entry = git(&c.source, &["ls-tree", SAVED, "lib"]);
    assert!(entry.starts_with("160000 commit"), "{entry}");
    c.untouched();

    for link in [true, false] {
        let mut c = Case::new();
        let lib = c.clone.join("lib");
        std::fs::create_dir(&lib).unwrap();
        let theirs = c.private.join(".git");
        std::fs::write(lib.join("f"), "f").unwrap();
        if link {
            symlink(&theirs, lib.join(".git")).unwrap();
        } else {
            std::fs::write(lib.join(".git"), format!("gitdir: {}\n", theirs.display())).unwrap();
        }
        assert!(c.mount.teardown_with_notes().is_err());
        assert!(lib.exists());
        c.untouched();
    }
}

#[test]
fn a_submodule_is_saved_at_its_commit() {
    let mut c = Case::new();
    let from = c.private.display().to_string();
    git(&c.clone, &["submodule", "add", "-q", &from, "sub"]);
    git(&c.clone, &["commit", "-qm", "sub"]);
    let sub = c.clone.join("sub");
    let marker = c.clone.join("ran");
    let run = format!("touch '{}'; cat", marker.display());
    git(&sub, &["config", "filter.x.clean", &run]);
    std::fs::write(c.dot("modules/sub/info/attributes"), "* filter=x\n").unwrap();
    std::fs::write(c.clone.join("late"), "x").unwrap();
    c.mount.teardown_with_notes().unwrap();
    assert!(git(&c.source, &["ls-tree", SAVED, "sub"]).starts_with("160000"));
    assert!(git(&c.source, &["ls-tree", SAVED, "ran"]).is_empty());
}

/// A submodule of a submodule: work in it is not passed over.
#[test]
fn a_submodule_in_a_submodule_counts() {
    let mut c = Case::new();
    let from = c.private.display().to_string();
    let (app, main) = (c.source.display().to_string(), c.main.clone());
    git(&c.private, &["submodule", "add", "-q", &app, "inner"]);
    git(&c.private, &["commit", "-qm", "inner"]);
    git(&c.clone, &["submodule", "add", "-q", &from, "sub"]);
    let sub = c.clone.join("sub");
    git(&sub, &["submodule", "update", "-q", "--init"]);
    let inner = sub.join("inner");
    assert_eq!(git(&inner, &["rev-parse", "HEAD"]), main);
    git(&inner, &["commit", "-q", "--allow-empty", "-m", "mine"]);
    let said = c.mount.teardown_with_notes().unwrap_err();
    assert!(said.contains("sub/inner inside it has work"), "{said}");
    git(&inner, &["reset", "-q", "--hard", &main]);
    c.mount.teardown_with_notes().unwrap();
    assert!(git(&c.source, &["ls-tree", SAVED, "sub"]).starts_with("160000"));
}

#[test]
fn a_sub_clone_that_became_a_link_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let project = root.join("all");
    for name in ["all/a", "all/b", "private"] {
        let dir = root.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        git(&dir, &["init", "-q", "-b", "main"]);
        git(&dir, &["commit", "-q", "--allow-empty", "-m", "init"]);
    }
    let private = root.join("private");
    std::fs::write(private.join("secret"), "s").unwrap();
    let mut mount = ProjectMount::detect(&project).unwrap();
    let base = mount
        .setup_in(&root.join("clones"), "many0001", &BranchStrategy::Auto)
        .unwrap();
    std::fs::rename(base.join("a"), base.join("aside")).unwrap();
    symlink(&private, base.join("a")).unwrap();
    let said = mount.teardown_with_notes().unwrap_err();
    assert!(said.contains("a: the clone was kept"), "{said}");
    assert_eq!(git(&private, &["log", "--format=%s"]), "init");
    let refs = git(&project.join("a"), &["for-each-ref", "refs/nanosb"]);
    assert_eq!(refs, "");
}

#[test]
fn the_exclude_list_is_not_written_through_a_link() {
    let c = Case::new();
    let theirs = c.private.join("secret");
    for link_dir in [false, true] {
        let _ = std::fs::remove_dir_all(c.dot("info"));
        if link_dir {
            std::fs::write(c.private.join("exclude"), "theirs").unwrap();
            symlink(&c.private, c.dot("info")).unwrap();
        } else {
            std::fs::create_dir(c.dot("info")).unwrap();
            symlink(&theirs, c.dot("info/exclude")).unwrap();
        }
        let done = edit_exclude(&c.clone, Path::new(""), |t| Some(t + "x"));
        assert!(done.is_err());
        assert_eq!(std::fs::read_to_string(&theirs).unwrap(), "stand-in");
    }
    let text = std::fs::read_to_string(c.private.join("exclude")).unwrap();
    assert_eq!(text, "theirs");
}

/// What would leave the user's repository with holes in it, or with what git
/// can't check out, does not get there: nothing is written, the clone is kept.
#[test]
fn a_history_that_is_not_whole_is_refused() {
    odd_histories();
}

/// The same where git is not installed: its own look is one more, no part of it.
#[test]
fn a_history_that_is_not_whole_is_refused_without_git() {
    crate::bring::WITHOUT_GIT.set(true);
    odd_histories();
    crate::bring::WITHOUT_GIT.set(false);
}

fn odd_histories() {
    let commit = |c: &Case, tree: &str, parents: &[&str]| {
        let mut args = vec!["commit-tree", "-m", "x", tree];
        parents.iter().for_each(|p| args.extend(["-p", p]));
        git(&c.clone, &args)
    };
    let point = |c: &Case, id: &str| {
        std::fs::write(c.dot("refs/heads/nanosb/safe0001"), format!("{id}\n")).unwrap();
        git(&c.clone, &["read-tree", id]);
        let _ = std::fs::remove_file(c.clone.join("work"));
        git(&c.clone, &["checkout-index", "-a", "-f"]);
    };
    let drop_object = |c: &Case, id: &str| {
        std::fs::remove_file(c.dot("objects").join(&id[..2]).join(&id[2..])).unwrap();
    };
    let refused = |mut c: Case, why: &[&str]| {
        let said = c.mount.teardown_with_notes().unwrap_err();
        assert!(why.iter().any(|w| said.contains(w)), "{said}");
        assert!(c.clone.exists());
        assert_eq!(
            git(
                &c.source,
                &["for-each-ref", "refs/nanosb", "refs/nanosb-incoming"]
            ),
            ""
        );
        c.untouched();
        // What came is held by nothing, and git's own clean-up removes it.
        git(&c.source, &["gc", "-q", "--prune=now"]);
        assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
    };
    let c = Case::new();
    for n in ["1", "2"] {
        git(&c.clone, &["commit", "-q", "--allow-empty", "-m", n]);
    }
    let head = git(&c.clone, &["rev-parse", "HEAD"]);
    let before = git(&c.clone, &["rev-parse", "HEAD~"]);
    std::fs::write(c.dot("shallow"), format!("{head}\n")).unwrap();
    drop_object(&c, &before);
    refused(c, &["not complete"]);
    for gone in ["HEAD~:late", "HEAD~:dir", "HEAD~"] {
        let c = Case::new();
        std::fs::create_dir(c.clone.join("dir")).unwrap();
        std::fs::write(c.clone.join("dir/f"), "f").unwrap();
        std::fs::write(c.clone.join("late"), "late").unwrap();
        git(&c.clone, &["add", "-A"]);
        git(&c.clone, &["commit", "-qm", "1"]);
        git(&c.clone, &["rm", "-rq", "dir", "late"]);
        git(&c.clone, &["commit", "-qm", "2"]);
        let id = git(&c.clone, &["rev-parse", gone]);
        drop_object(&c, &id);
        refused(c, &["not complete", "object not found", "could not be"]);
    }
    // An entry that is not what its mode says, or has a mode git does not write.
    for (mode, of) in [
        ("+100644", "HEAD:file"),
        ("100644", "HEAD^{tree}"),
        ("100644", "HEAD"),
        ("120000", "HEAD^{tree}"),
        ("40000", "HEAD:file"),
        ("100600", "HEAD:file"),
        ("140000", "HEAD:file"),
    ] {
        let c = Case::new();
        let of = git(&c.clone, &["rev-parse", of]);
        let id = git2::Oid::from_str(&of).unwrap();
        let mut tree = format!("{mode} entry\0").into_bytes();
        tree.extend(id.as_bytes());
        let repo = git2::Repository::open(&c.clone).unwrap();
        let odb = repo.odb().unwrap();
        let tree = odb
            .write(git2::ObjectType::Tree, &tree)
            .unwrap()
            .to_string();
        let good = git(&c.clone, &["rev-parse", "HEAD^{tree}"]);
        let first = commit(&c, &tree, &["HEAD"]);
        let then = commit(&c, &good, &[&first]);
        point(&c, &then);
        refused(
            c,
            &[
                "an entry git does not make",
                "folder git did not make",
                // libgit2 finds some itself (`bring` has a test of its own).
                "type does not match",
            ],
        );
    }
    for name in [".git", ".GIT", "git~1", ".g\u{200c}it", "..", "a/b"] {
        let c = Case::new();
        let blob = git(&c.clone, &["rev-parse", "HEAD:file"]);
        let id = git2::Oid::from_str(&blob).unwrap();
        let mut tree = format!("100644 {name}\0").into_bytes();
        tree.extend(id.as_bytes());
        let repo = git2::Repository::open(&c.clone).unwrap();
        let odb = repo.odb().unwrap();
        let tree = odb
            .write(git2::ObjectType::Tree, &tree)
            .unwrap()
            .to_string();
        let good = git(&c.clone, &["rev-parse", "HEAD^{tree}"]);
        let first = commit(&c, &tree, &["HEAD"]);
        let then = commit(&c, &good, &[&first]);
        point(&c, &then);
        refused(c, &["an entry git does not make"]);
    }
}

/// The agent swaps a folder for a link to the private one, over and over,
/// while the host commits: what is in there never gets into a commit.
#[test]
fn a_folder_swapped_meanwhile_leads_nowhere() {
    let c = Case::new();
    let (dir, aside, link) = (c.clone.join("d"), c.clone.join("d2"), c.clone.join("link"));
    std::fs::create_dir(&dir).unwrap();
    // Of the same name as the private file, and never the same twice.
    std::fs::write(dir.join("secret"), "agent's").unwrap();
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "d"]);
    symlink(&c.private, &link).unwrap();
    let done = std::sync::atomic::AtomicBool::new(false);
    let relaxed = std::sync::atomic::Ordering::Relaxed;
    std::thread::scope(|s| {
        s.spawn(|| {
            let mut n = 0u32;
            while !done.load(relaxed) {
                n += 1;
                let _ = std::fs::write(dir.join("secret"), format!("agent's {n}"));
                std::fs::rename(&dir, &aside).unwrap();
                std::fs::rename(&link, &dir).unwrap();
                std::fs::rename(&dir, &link).unwrap();
                std::fs::rename(&aside, &dir).unwrap();
            }
        });
        for _ in 0..150 {
            let Ok(git) = CloneGit::open_to_save(&c.clone, &c.own()) else {
                continue;
            };
            let _ = git.commit_all("save", "t", "t@t");
            let repo = git.repo().unwrap();
            let odb = repo.odb().unwrap();
            let theirs = git2::Oid::hash_object(git2::ObjectType::Blob, b"stand-in").unwrap();
            // The project has a file of that content; the commit must not.
            let tree = repo.head().unwrap().peel_to_tree().unwrap();
            for path in ["d/secret", "link/secret", "d2/secret"] {
                if let Ok(e) = tree.get_path(Path::new(path)) {
                    assert_ne!(e.id(), theirs, "{path}");
                }
            }
            drop(odb);
        }
        done.store(true, relaxed);
    });
    c.untouched_private();
}

impl Case {
    fn untouched_private(&self) {
        assert_eq!(git(&self.private, &["status", "--porcelain"]), "");
    }
}

/// What it commits is what `git add -A` commits, with the user's settings.
#[test]
fn it_commits_what_git_would() {
    for settings in [
        &[][..],
        &[("core.autocrlf", "true")],
        &[("core.autocrlf", "input"), ("core.fileMode", "false")],
        &[("core.eol", "crlf")],
    ] {
        commits_as_git(settings);
    }
}

fn commits_as_git(settings: &[(&str, &str)]) {
    let c = Case::new();
    let w = |name: &str, text: &[u8]| std::fs::write(c.clone.join(name), text).unwrap();
    // The user's: in their repository, and for the comparison in the clone.
    for (key, value) in settings {
        git(&c.source, &["config", key, value]);
        git(&c.clone, &["config", key, value]);
    }
    w(
        ".gitattributes",
        b"*.txt text\n*.auto text=auto\n*.bat eol=crlf\n*.raw -text\n*.id ident\n",
    );
    w("kept.auto", b"a\r\nb\r\n");
    w("gone", b"x");
    w("becomes-dir", b"x");
    w("lf.c", b"a\nb\n");
    std::fs::create_dir(c.clone.join("becomes-file")).unwrap();
    w("becomes-file/x", b"x");
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "before"]);
    w("a.txt", b"1\r\n2\r\n3\r");
    w("b.auto", b"1\r\n2\n");
    w("bin.auto", b"1\r\n\0");
    w("mac.auto", b"1\r\n2\r3");
    w("run.bat", b"1\r\n");
    w("r.raw", b"1\r\n");
    w("plain.c", b"1\r\n2\r\n");
    w("lf.c", b"a\r\nb\r\nc\r\n");
    w("x.id", b"$Id: 0123 $ $Id$ $Id: a\nb$ $Id: c$\n");
    w("run.sh", b"#!/bin/sh\n");
    w("na me \u{e9}", b"n");
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(c.clone.join("run.sh"), mode).unwrap();
    symlink("run.sh", c.clone.join("link")).unwrap();
    symlink("/nowhere/at all", c.clone.join("broken")).unwrap();
    std::fs::remove_file(c.clone.join("gone")).unwrap();
    std::fs::remove_file(c.clone.join("becomes-dir")).unwrap();
    std::fs::create_dir(c.clone.join("becomes-dir")).unwrap();
    w("becomes-dir/y", b"y");
    std::fs::remove_dir_all(c.clone.join("becomes-file")).unwrap();
    w("becomes-file", b"y");
    w(".gitignore", b"ignored\n");
    w("ignored", b"i");

    let mine = CloneGit::open_to_save(&c.clone, &c.own()).unwrap();
    let id = mine.commit_all("m", "t", "t@t").unwrap().expect("a commit");
    let repo = mine.repo().unwrap();
    let tree = repo.find_commit(id).unwrap().tree_id().to_string();
    assert_eq!(mine.commit_all("m", "t", "t@t").unwrap(), None);
    git(&c.clone, &["add", "-A"]);
    let theirs = git(&c.clone, &["write-tree"]);
    let odb = c.clone.join(".git/objects").display().to_string();
    let list = |dir: &Path, tree: &str| {
        let out = Command::new("git")
            .args(["ls-tree", "-r", tree])
            .env("GIT_DIR", dir)
            .env("GIT_ALTERNATE_OBJECT_DIRECTORIES", &odb)
            .output();
        String::from_utf8(out.unwrap().stdout).unwrap()
    };
    let (own, gits) = (list(mine.git_dir(), &tree), list(&c.dot(""), &theirs));
    assert_eq!(own, gits, "{settings:?}");
    git(&c.clone, &["reset", "-q"]);

    // And the clone, when it lives on, has the commit.
    let before = git(&c.clone, &["rev-parse", "HEAD"]);
    mine.write_back(now_down()).unwrap();
    assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), id.to_string());
    assert_eq!(git(&c.clone, &["rev-parse", "HEAD~"]), before);
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "");
    git(&c.clone, &["fsck", "--strict"]);
    // Not over what the agent committed since.
    let old = CloneGit::open(&c.clone).unwrap();
    std::fs::write(c.clone.join("more"), "m").unwrap();
    old.commit_all("late", "t", "t@t").unwrap().unwrap();
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "agent's"]);
    assert!(old.write_back(Vm::Runs).is_err());
    assert_eq!(git(&c.clone, &["log", "-1", "--format=%s"]), "agent's");
    assert!(!c.dot("refs/heads/nanosb/safe0001.lock").exists());
}

/// Looking at a clone has an end, whatever is in it.
#[test]
fn looking_costs_no_more_than_its_budget() {
    let c = Case::new();
    let worktrees = c.dot("worktrees");
    for n in 0..150 {
        let dir = worktrees.join(n.to_string());
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("gitdir"), "/a".repeat(500_000)).unwrap();
    }
    let t = std::time::Instant::now();
    assert!(CloneGit::open(&c.clone).unwrap().worktrees().is_empty());
    assert!(t.elapsed().as_secs() < 5);
    c.refused_to_save("its git worktrees: more than 100");

    let c = Case::new();
    let budget = Budget::new(std::time::Duration::from_secs(60), 20);
    for n in 0..30 {
        std::fs::create_dir(c.dot("refs").join(n.to_string())).unwrap();
    }
    let (_, dot) = CloneGit::real_git(&c.clone).unwrap();
    let why = read_refs(&dot, &budget).unwrap_err();
    assert!(why.contains("more than"), "{why}");
    let late = Budget::new(std::time::Duration::ZERO, 1000);
    let why = read_refs(&dot, &late).unwrap_err();
    assert!(why.contains("took too long"), "{why}");
}

/// Looks that come by themselves leave a clone with too much in it alone, and
/// a sync says that reason, not that the agent is on another branch.
#[test]
fn a_look_that_hits_a_limit_is_not_repeated_at_once() {
    let mut c = Case::new();
    drop(CloneGit::look(&c.clone).unwrap());
    let line = format!("{} refs/tags/t", c.main);
    let many: String = (0..300_001).map(|n| format!("{line}{n}\n")).collect();
    std::fs::write(c.dot("packed-refs"), many).unwrap();
    let why = CloneGit::look(&c.clone).unwrap_err();
    assert_eq!(why, "its .git has too much in it (over a limit)");
    let t = std::time::Instant::now();
    let why = CloneGit::look(&c.clone).unwrap_err();
    assert!(
        why.ends_with("too much in it (over a limit); it is looked at again in 1 min"),
        "{why}"
    );
    assert!(t.elapsed().as_millis() < 50);
    crate::looks::no_wait(&c.clone);
    let why = CloneGit::look(&c.clone).unwrap_err();
    assert_eq!(why, "its .git has too much in it (over a limit)");
    // What the user asks for is done all the same.
    let own = c.own();
    assert!(CloneGit::open_to_save(&c.clone, &own).is_ok());
    c.mount.created_branches.clear();
    c.mount.deferred_branch = Some((c.source.clone(), "nanosb/safe0001".into()));
    let said = c.mount.create_source_branch_and_fetch().unwrap_err();
    assert_eq!(
        said,
        "not synced: its .git has too much in it (over a limit)"
    );
}

/// More folders of refs than a program may have files open.
#[test]
fn many_folders_of_refs_are_read() {
    let c = Case::new();
    for n in 0..5000 {
        let dir = c.dot("refs/heads").join(n.to_string());
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("x"), format!("{}\n", c.main)).unwrap();
    }
    let git = CloneGit::open(&c.clone).unwrap();
    assert!(git.branch_tip("4999/x").is_some());
}

/// The project's path is read only in the folder that is named after it, and
/// not if that is no small file.
#[test]
fn the_projects_path_is_the_hosts_word() {
    let c = Case::new();
    let hash = crate::project::clones_dir(&c.source);
    let dir = c._tmp.path().join(hash.file_name().unwrap());
    let base = dir.join("one");
    let clone = base.join("sub");
    std::fs::create_dir_all(&clone).unwrap();
    let source = c.source.to_str().unwrap();
    let of = |c: &Path| crate::project::project_of(c);
    std::fs::write(base.join(".source"), source).unwrap();
    assert_eq!(of(&clone), None);
    let pipe = base.join(".source");
    std::fs::remove_file(&pipe).unwrap();
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());
    assert_eq!(of(&clone), None);
    std::fs::write(dir.join(".source"), source).unwrap();
    assert_eq!(of(&clone).as_deref(), Some(&*c.source));
    std::fs::write(dir.join(".source"), "x".repeat(20 << 10)).unwrap();
    assert_eq!(of(&clone), None);
}

/// Every file of the project's `.git`, with its size.
fn all_files(source: &Path) -> std::collections::BTreeMap<PathBuf, u64> {
    let mut out = std::collections::BTreeMap::new();
    let mut todo = vec![source.join(".git")];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(dir).unwrap().flatten() {
            let meta = e.metadata().unwrap();
            match meta.is_dir() {
                true => todo.push(e.path()),
                false => {
                    out.insert(e.path(), meta.len());
                }
            }
        }
    }
    out
}

/// What is refused never was in the project, not even as an object that no ref
/// holds; what is saved leaves nothing else there.
#[test]
fn nothing_refused_reaches_the_project() {
    let mut c = Case::new();
    let before = all_files(&c.source);
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "1"]);
    let work = git(&c.clone, &["rev-parse", "HEAD:work"]);
    let object = c.dot("objects").join(&work[..2]).join(&work[2..]);
    std::fs::rename(&object, c._tmp.path().join("aside")).unwrap();
    git(&c.clone, &["rm", "-q", "--cached", "work"]);
    git(&c.clone, &["commit", "-qm", "2"]);
    std::fs::remove_file(c.clone.join("work")).unwrap();
    c.mount.teardown_with_notes().unwrap_err();
    assert_eq!(all_files(&c.source), before);

    // Whole again, and another branch's work with it, which a sync leaves out.
    std::fs::rename(c._tmp.path().join("aside"), &object).unwrap();
    let tree = git(&c.clone, &["rev-parse", "HEAD^{tree}"]);
    let other = git(&c.clone, &["commit-tree", "-m", "other", &tree]);
    git(&c.clone, &["branch", "other", &other]);
    // Left by one that was killed, and by one that runs.
    let objects = c.source.join(".git/objects");
    let (dead, mine) = (i32::MAX - 7, std::process::id());
    let left = |pid: String| objects.join(format!("tmp_objdir-nanosb-{pid}-x"));
    let (dead, mine) = (left(dead.to_string()), left(mine.to_string()));
    std::fs::create_dir_all(dead.join("objects/pack")).unwrap();
    std::fs::create_dir(&mine).unwrap();
    crate::project::sync_clone(&c.source, &c.clone, "nanosb/safe0001").unwrap();
    assert!(!dead.exists() && mine.exists());
    std::fs::remove_dir(&mine).unwrap();
    let repo = git2::Repository::open(&c.source).unwrap();
    assert!(repo
        .find_commit(git2::Oid::from_str(&other).unwrap())
        .is_err());
    assert_eq!(git(&c.source, &["show", &format!("{SAVED}~:work")]), "mine");
    let names = std::fs::read_dir(&objects).unwrap().flatten();
    let mut names = names.map(|e| e.file_name().to_string_lossy().into_owned());
    assert!(names.all(|n| !n.starts_with("tmp_")));
    assert_eq!(
        git(&c.source, &["for-each-ref", "refs/nanosb-incoming"]),
        ""
    );
    assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
}

/// An object the project has, but that none of its refs holds, may go at its
/// next clean-up: the saved work brings its own.
#[test]
fn nothing_relies_on_what_the_project_may_drop() {
    let mut c = Case::new();
    let theirs = std::fs::write(c.source.join("loose"), "mine");
    theirs.unwrap();
    let blob = git(&c.source, &["hash-object", "-w", "loose"]);
    std::fs::remove_file(c.source.join("loose")).unwrap();
    assert_eq!(git(&c.clone, &["hash-object", "work"]), blob);
    c.mount.teardown_with_notes().unwrap();
    git(&c.source, &["prune", "--expire=now"]);
    let loose = c
        .source
        .join(".git/objects")
        .join(&blob[..2])
        .join(&blob[2..]);
    // Its own copy is in the pack.
    git(&c.source, &["prune-packed"]);
    assert!(!loose.exists());
    assert_eq!(git(&c.source, &["show", &format!("{SAVED}:work")]), "mine");
    assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
}

/// A branch of the user's that leads nowhere is no reason not to save.
#[test]
fn a_broken_ref_of_the_users_is_passed_over() {
    let mut c = Case::new();
    let at = c.source.join(".git/refs/heads/old");
    std::fs::write(&at, format!("{}\n", "1".repeat(40))).unwrap();
    c.mount.teardown_with_notes().unwrap();
    std::fs::remove_file(at).unwrap();
    assert_eq!(git(&c.source, &["show", &format!("{SAVED}:work")]), "mine");
}

/// Files that are copied piece by piece: not committed yet (loose), and as git
/// puts them away itself (in a pack).
#[test]
fn large_files_are_saved() {
    let mut c = Case::new();
    let numbers = (0..9_000_000u32).map(|i| i.wrapping_mul(2_654_435_761));
    let mut bytes: Vec<u8> = numbers.flat_map(u32::to_le_bytes).collect();
    std::fs::write(c.clone.join("packed"), &bytes).unwrap();
    git(
        &c.clone,
        &["-c", "core.bigFileThreshold=1m", "add", "packed"],
    );
    git(&c.clone, &["commit", "-qm", "packed"]);
    let packs = std::fs::read_dir(c.dot("objects/pack")).unwrap().count();
    assert!(packs > 0, "git packs it");
    bytes.reverse();
    std::fs::write(c.clone.join("loose"), &bytes).unwrap();
    let ids = git(&c.clone, &["hash-object", "packed", "loose"]);
    c.mount.teardown_with_notes().unwrap();
    let names = [format!("{SAVED}:packed"), format!("{SAVED}:loose")];
    let saved = git(&c.source, &["rev-parse", &names[0], &names[1]]);
    assert_eq!(saved, ids);
    assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
}

/// The files of an LFS store, with their contents.
fn contents(lfs: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut todo = vec![lfs.join("objects")];
    while let Some(dir) = todo.pop() {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            match e.path().is_dir() {
                true => todo.push(e.path()),
                false => out.push((
                    e.file_name().to_string_lossy().into_owned(),
                    std::fs::read(e.path()).unwrap(),
                )),
            }
        }
    }
    out.sort();
    out
}

/// Commit a file as `git-lfs` does in the clone; its content's name.
fn commit_lfs(c: &Case, name: &str, content: &[u8]) -> PathBuf {
    let p = Pointer::of(&mut &content[..], &mut std::io::sink()).unwrap();
    let at = c.dot("lfs").join(p.folder());
    std::fs::create_dir_all(&at).unwrap();
    std::fs::write(at.join(&p.oid), content).unwrap();
    std::fs::write(c.clone.join(".gitattributes"), "*.bin filter=lfs -text\n").unwrap();
    std::fs::write(c.clone.join(name), p.text()).unwrap();
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", name]);
    at.join(&p.oid)
}

/// Git holds only a pointer to a file in Git LFS: its content comes too, also
/// that of an earlier commit and of another branch, to where the user's
/// settings put it.
#[test]
fn contents_in_git_lfs_are_saved() {
    for storage in [None, Some("elsewhere"), Some("/")] {
        let mut c = Case::new();
        let store = match storage {
            None => c.source.join(".git/lfs"),
            Some("/") => {
                let dir = c._tmp.path().join("store");
                git(&c.source, &["config", "lfs.storage", dir.to_str().unwrap()]);
                dir
            }
            Some(dir) => {
                git(&c.source, &["config", "lfs.storage", dir]);
                c.source.join(".git").join(dir)
            }
        };
        commit_lfs(&c, "a.bin", b"first\r\n");
        commit_lfs(&c, "a.bin", b"second");
        git(&c.clone, &["checkout", "-q", "-b", "other"]);
        commit_lfs(&c, "b.bin", b"other");
        git(&c.clone, &["checkout", "-q", "nanosb/safe0001"]);
        // The agent's settings have no say.
        git(&c.clone, &["config", "lfs.storage", "/nowhere"]);
        c.mount.teardown_with_notes().unwrap();
        let mut got: Vec<_> = contents(&store).into_iter().map(|f| f.1).collect();
        got.sort();
        assert_eq!(got, [&b"first\r\n"[..], b"other", b"second"], "{storage:?}");
        assert!(!c.clone.exists());
        c.untouched();
    }
}

/// What is not committed yet goes the same way: a pointer and its content. The
/// clone that lives on has both too.
#[test]
fn an_uncommitted_file_goes_to_git_lfs() {
    let mut c = Case::new();
    commit_lfs(&c, "a.bin", b"old");
    let kept = std::fs::read(c.clone.join("a.bin")).unwrap();
    std::fs::write(c.clone.join("new.bin"), "new \r\n content").unwrap();
    std::fs::write(c.clone.join("empty.bin"), "").unwrap();
    std::fs::write(c.clone.join("plain"), "plain").unwrap();
    // As `git lfs pull` leaves one: the content, which is no change.
    std::fs::write(c.clone.join("a.bin"), "old").unwrap();
    // (Git looks into a file that is as new as its list.)
    let before = std::time::SystemTime::now() - std::time::Duration::from_secs(5);
    for name in ["a.bin", "new.bin"] {
        let file = std::fs::File::open(c.clone.join(name)).unwrap();
        file.set_modified(before).unwrap();
    }
    c.mount.suspend().unwrap();
    let show = |of: &Path, name: &str| {
        let out = Command::new("git")
            .args(["show", &format!("{SAVED}:{name}")])
            .current_dir(of)
            .output();
        out.unwrap().stdout
    };
    let of_new = Pointer::of(&mut &b"new \r\n content"[..], &mut std::io::sink()).unwrap();
    assert_eq!(show(&c.source, "new.bin"), of_new.text().as_bytes());
    assert_eq!(show(&c.source, "a.bin"), kept);
    assert_eq!(show(&c.source, "empty.bin"), b"");
    assert_eq!(show(&c.source, "plain"), b"plain");
    let both = contents(&c.source.join(".git/lfs"));
    assert_eq!(both.len(), 2);
    assert_eq!(contents(&c.dot("lfs")), both);
    // And they are no change for its git, which has no `git-lfs`.
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "");
    git(&c.clone, &["add", "-A"]);
    assert_eq!(git(&c.clone, &["diff", "--cached", "--name-only"]), "");
    let head = git(&c.clone, &["rev-parse", "HEAD:new.bin"]);
    assert_eq!(
        head,
        git(&c.source, &["rev-parse", &format!("{SAVED}:new.bin")])
    );
}

/// A content that the clone has, but wrong, keeps the clone and leaves the
/// project as it was; once the project has it, the clone is saved.
#[test]
fn a_content_that_is_wrong_keeps_the_clone() {
    enum Is {
        Short,
        Other,
        Link,
    }
    for (is, why) in [
        (Is::Short, "of b.bin is not what its pointer says"),
        (Is::Other, "of b.bin is not what its pointer says"),
        (Is::Link, "lfs in its .git is a link"),
    ] {
        let mut c = Case::new();
        let good = commit_lfs(&c, "a.bin", b"good");
        let bad = commit_lfs(&c, "b.bin", b"content");
        std::fs::remove_file(&bad).unwrap();
        let secret = c.private.join("secret");
        std::fs::write(&secret, "content").unwrap();
        match is {
            Is::Short => std::fs::write(&bad, "conten").unwrap(),
            Is::Other => std::fs::write(&bad, "CONTENT").unwrap(),
            Is::Link => symlink(&secret, &bad).unwrap(),
        }
        let before = all_files(&c.source);
        let said = c.mount.teardown_with_notes().unwrap_err();
        assert!(said.contains(why), "{said}");
        assert_eq!(all_files(&c.source), before);
        assert!(good.exists() && c.clone.exists());
        // `git lfs fetch` in the project, say.
        let there = bad.strip_prefix(c.dot("")).unwrap();
        let there = c.source.join(".git").join(there);
        std::fs::create_dir_all(there.parent().unwrap()).unwrap();
        std::fs::write(&there, "content").unwrap();
        c.mount.teardown_with_notes().unwrap();
        assert_eq!(contents(&c.source.join(".git/lfs")).len(), 2);
    }
}

/// A file whose content nobody has, moved by the agent: keeping the clone would
/// not bring it back. The message names it by its whole path.
#[test]
fn a_content_that_nobody_has_does_not_keep_the_clone() {
    let mut c = Case::new();
    let at = commit_lfs(&c, "b.bin", b"content");
    std::fs::remove_file(at).unwrap();
    commit_lfs(&c, "a.bin", b"there");
    std::fs::create_dir_all(c.clone.join("deep/down")).unwrap();
    git(&c.clone, &["mv", "b.bin", "deep/down/c.bin"]);
    git(&c.clone, &["commit", "-qm", "mv"]);
    let said = c.mount.teardown_with_notes().unwrap().join("; ");
    assert!(!c.clone.exists());
    assert!(
        said.contains("only the pointer (Git LFS) was saved"),
        "{said}"
    );
    assert!(
        said.contains("deep/down/c.bin") || said.contains("b.bin"),
        "{said}"
    );
    assert!(
        said.contains(&format!("git branch <name> {SAVED}")),
        "{said}"
    );
    assert_eq!(contents(&c.source.join(".git/lfs")).len(), 1);
}

/// A save that went wrong after its ref was written leaves no ref that says the
/// work is there; what an older version left without contents, or lost since,
/// is brought before the clone goes.
#[test]
fn a_ref_is_no_proof_that_the_work_is_there() {
    // The check after the refs fails: they are as before.
    for earlier in [false, true] {
        let mut c = Case::new();
        if earlier {
            git(
                &c.clone,
                &["commit", "-q", "--allow-empty", "-m", "earlier"],
            );
            c.mount.create_source_branch_and_fetch().unwrap();
        }
        let was = git(
            &c.source,
            &["for-each-ref", "--format=%(objectname)", SAVED],
        );
        commit_lfs(&c, "a.bin", b"content");
        let own = c.own();
        let source = own.open().unwrap();
        {
            let clone = CloneGit::open_to_save(&c.clone, &own).unwrap();
            let tip = clone.head_id().unwrap();
            let held = crate::bring::bring(&source, &clone, &[("HEAD".into(), tip)]).unwrap();
            source.reference(SAVED, tip, true, "").unwrap();
            for e in std::fs::read_dir(c.source.join(".git/objects/pack")).unwrap() {
                let path = e.unwrap().path();
                if !earlier
                    || path.metadata().unwrap().modified().unwrap()
                        > std::time::SystemTime::now() - std::time::Duration::from_secs(1)
                {
                    std::fs::remove_file(path).unwrap();
                }
            }
            let written = crate::bring::Written {
                name: SAVED.to_string(),
                id: tip,
                was: git2::Oid::from_str(&was).ok(),
            };
            held.settled(&[written]).unwrap_err();
        }
        let now = git(
            &c.source,
            &["for-each-ref", "--format=%(objectname)", SAVED],
        );
        assert_eq!(now, was);
        if earlier {
            continue;
        }
        c.mount.teardown_with_notes().unwrap();
        assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
        assert_eq!(contents(&c.source.join(".git/lfs")).len(), 1);
    }

    // As an older version left it: the commits, without the contents. The last
    // save finds them all there, or adds a commit, or another branch.
    for more in ["", "commit", "branch"] {
        let mut c = Case::new();
        std::fs::remove_file(c.clone.join("work")).unwrap();
        commit_lfs(&c, "a.bin", b"content");
        let from = c.clone.display().to_string();
        let refs = format!("refs/heads/nanosb/safe0001:{SAVED}");
        git(&c.source, &["fetch", "-q", "--no-tags", &from, &refs]);
        match more {
            "commit" => {
                git(&c.clone, &["commit", "-q", "--allow-empty", "-m", "more"]);
            }
            "branch" => {
                git(&c.clone, &["branch", "other"]);
                git(&c.clone, &["reset", "-q", "--hard", &c.main]);
            }
            _ => {}
        }
        assert!(contents(&c.source.join(".git/lfs")).is_empty());
        c.mount.teardown_with_notes().unwrap();
        assert_eq!(contents(&c.source.join(".git/lfs")).len(), 1, "{more:?}");
        assert!(!c.clone.exists());
    }

    // The ref is there, an object is not.
    let mut c = Case::new();
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "1"]);
    c.mount.create_source_branch_and_fetch().unwrap();
    for e in std::fs::read_dir(c.source.join(".git/objects/pack")).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
    c.mount.teardown_with_notes().unwrap();
    assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
    assert_eq!(git(&c.source, &["show", &format!("{SAVED}:work")]), "mine");
}

/// Into an empty repository of the app's: all of the history, and the contents
/// of what is new after the known commit only.
#[test]
fn a_branch_goes_to_an_empty_repository() {
    let c = Case::new();
    commit_lfs(&c, "old.bin", b"old");
    let known = git(&c.clone, &["rev-parse", "HEAD"]);
    commit_lfs(&c, "new.bin", b"new");
    let to = c._tmp.path().join("own.git");
    git(&c.source, &["init", "-q", "--bare", to.to_str().unwrap()]);
    let to = UserRepo::of(&to, None).unwrap();
    let branch = "nanosb/safe0001";
    for _ in 0..2 {
        crate::project::publish_branch_after(&to, &c.clone, branch, None, &known, None).unwrap();
        let there = contents(&to.path().join("lfs"));
        assert_eq!(there.iter().map(|f| &*f.1).collect::<Vec<_>>(), [b"new"]);
    }
    assert_eq!(git(to.path(), &["fsck", "--strict"]), "");
    assert_eq!(git(to.path(), &["rev-list", "--count", branch]), "3");
}

/// A clean-up that began before the save knows nothing of its refs and removes
/// what is old: nothing the save brought is, whatever its files were in the
/// clone, or in the project already.
#[test]
fn a_clean_up_that_runs_meanwhile_finds_nothing_old() {
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(90 * 86400);
    let age = |at: &Path| {
        let file = std::fs::File::open(at).unwrap();
        file.set_modified(old).unwrap();
    };
    let mut c = Case::new();
    let large = |n: u8| vec![n; 40 << 20];
    let place = |id: &str| Path::new("objects").join(&id[..2]).join(&id[2..]);
    // One of the clone's, one that the project has too but no ref holds, and
    // one that was cut short there.
    let mut ids = Vec::new();
    for (n, name) in ["one", "two", "three"].iter().enumerate() {
        std::fs::write(c.clone.join(name), large(n as u8)).unwrap();
        ids.push(git(&c.clone, &["hash-object", "-w", name]));
        age(&c.dot("").join(place(&ids[n])));
    }
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "large"]);
    let theirs = |id: &str| c.source.join(".git").join(place(id));
    for id in &ids[1..] {
        std::fs::create_dir_all(theirs(id).parent().unwrap()).unwrap();
        std::fs::copy(c.dot("").join(place(id)), theirs(id)).unwrap();
        age(&theirs(id));
    }
    let mode = std::fs::Permissions::from_mode(0o644);
    std::fs::set_permissions(theirs(&ids[2]), mode).unwrap();
    let cut = std::fs::OpenOptions::new()
        .write(true)
        .open(theirs(&ids[2]));
    cut.unwrap().set_len(20_000).unwrap();
    age(&theirs(&ids[2]));
    let theirs: Vec<PathBuf> = ids.iter().map(|id| theirs(id)).collect();
    c.mount.teardown_with_notes().unwrap();
    // As a clean-up that does not know the new refs.
    let refs = c.source.join(".git/refs/nanosb");
    std::fs::rename(&refs, c._tmp.path().join("refs")).unwrap();
    git(&c.source, &["prune", "--expire=2.weeks.ago"]);
    std::fs::rename(c._tmp.path().join("refs"), &refs).unwrap();
    for file in &theirs {
        let mode = file.metadata().unwrap().permissions().mode();
        assert_eq!(mode & 0o222, 0, "read only");
        assert_eq!(mode & 0o400, 0o400);
    }
    assert_eq!(git(&c.source, &["fsck", "--strict"]), "");
    assert_eq!(
        git(&c.source, &["rev-parse", &format!("{SAVED}:one")]),
        ids[0]
    );
}

/// What came is looked for once more before the clone may go.
#[test]
fn what_is_gone_again_keeps_the_clone() {
    let c = Case::new();
    let own = c.own();
    let source = own.open().unwrap();
    let clone = CloneGit::open_to_save(&c.clone, &own).unwrap();
    clone.commit_all("m", "t", "t@t").unwrap();
    let tip = clone.repo().unwrap().head().unwrap().target().unwrap();
    let bring = || crate::bring::bring(&source, &clone, &[("HEAD".into(), tip)]).unwrap();
    bring().settled(&[]).unwrap();
    let held = bring();
    for e in std::fs::read_dir(c.source.join(".git/objects/pack")).unwrap() {
        std::fs::remove_file(e.unwrap().path()).unwrap();
    }
    let why = held.settled(&[]).unwrap_err();
    assert!(why.contains("is gone from the project again"), "{why}");
}

/// A history that was cut short in the sandbox is saved if the project has the
/// rest: what decides is whether anything is missing in the end.
#[test]
fn a_shallow_history_is_saved_when_the_project_has_the_rest() {
    // The project goes on; the agent takes only its last commit over.
    let shallow = |rest: bool| {
        let c = Case::new();
        for n in ["1", "2", "3"] {
            git(&c.source, &["commit", "-q", "--allow-empty", "-m", n]);
        }
        let main = c.source.display().to_string();
        let main = format!("file://{main}");
        git(&c.clone, &["fetch", "-q", "--depth=1", &main, "main"]);
        git(&c.clone, &["reset", "-q", "--hard", "FETCH_HEAD"]);
        assert_eq!(git(&c.clone, &["rev-list", "--count", "HEAD"]), "1");
        std::fs::write(c.clone.join("work"), "mine").unwrap();
        if !rest {
            // Not in the project after all: say, it was only on a remote.
            git(&c.source, &["reset", "-q", "--hard", &c.main]);
            git(&c.source, &["reflog", "expire", "--expire=now", "--all"]);
            git(&c.source, &["gc", "-q", "--prune=now"]);
        }
        c
    };
    let mut c = shallow(true);
    c.mount.teardown_with_notes().unwrap();
    assert!(!c.clone.exists());
    assert_eq!(git(&c.source, &["rev-list", "--count", SAVED]), "5");
    assert!(!c.source.join(".git/shallow").exists());
    assert_eq!(git(&c.source, &["fsck", "--strict"]), "");

    let mut c = shallow(false);
    let before = all_files(&c.source);
    let said = c.mount.teardown_with_notes().unwrap_err();
    assert!(said.contains("history is not complete"), "{said}");
    assert!(
        said.contains("`git fetch` in the project gets it"),
        "{said}"
    );
    assert_eq!(all_files(&c.source), before);
}

/// Which files in Git LFS a branch adds, in a repository of the user's or of the
/// app's; none that the base has, wherever the branch has them.
#[test]
fn the_lfs_files_of_a_branch_are_known() {
    let c = Case::new();
    let files = |branch: &str, base: &str| {
        crate::project::lfs_files(&c.own(), branch, base).map_err(|e| e.to_string())
    };
    let write = |name: &str, text: &str| {
        let at = c.source.join(name);
        std::fs::create_dir_all(at.parent().unwrap()).unwrap();
        std::fs::write(at, text).unwrap();
        git(&c.source, &["add", "-A"]);
        git(&c.source, &["commit", "-qm", name]);
    };
    let pointer = |text: &str| {
        let p = Pointer::of(&mut text.as_bytes(), &mut std::io::sink());
        p.unwrap().text()
    };
    write("old.bin", &pointer("old"));
    git(&c.source, &["checkout", "-q", "-b", "work"]);
    write("plain", "plain");
    assert_eq!(files("refs/heads/work", "refs/heads/main"), Ok(Vec::new()));
    write("a/b/new.bin", &pointer("new"));
    write("gone.bin", &pointer("gone"));
    git(&c.source, &["rm", "-q", "gone.bin"]);
    git(&c.source, &["commit", "-qm", "rm"]);
    let both = vec!["a/b/new.bin".to_string(), "gone.bin".to_string()];
    assert_eq!(
        files("refs/heads/work", "refs/heads/main"),
        Ok(both.clone())
    );
    assert_eq!(files("work", &c.main).unwrap().len(), 3);
    assert_eq!(files("refs/heads/main", "refs/heads/work"), Ok(Vec::new()));
    let why = files("refs/heads/none", "refs/heads/main").unwrap_err();
    assert!(why.contains("refs/heads/none could not be read"), "{why}");
    // One of the app's own, without a working folder.
    let bare = c._tmp.path().join("own.git");
    let from = c.source.display().to_string();
    git(
        &c.source,
        &["clone", "-q", "--bare", &from, bare.to_str().unwrap()],
    );
    let own = UserRepo::of(&bare, None).unwrap();
    let got = crate::project::lfs_files(&own, "refs/heads/work", "refs/heads/main");
    assert_eq!(got, Ok(both));
}

/// A project that was cloned with `--depth 1`: its `shallow` file is what tells
/// git where its history ends. Nothing we do to the project may touch it, and a
/// sandbox's clone needs one too.
#[test]
fn a_shallow_project_stays_whole() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let far = root.join("far");
    std::fs::create_dir(&far).unwrap();
    git(&far, &["init", "-q", "-b", "main"]);
    for n in ["1", "2", "3"] {
        std::fs::write(far.join("f"), n).unwrap();
        git(&far, &["add", "."]);
        git(&far, &["commit", "-qm", n]);
    }
    let url = format!("file://{}", far.display());
    git(&root, &["clone", "-q", "--depth=1", &url, "app"]);
    let source = root.join("app");
    let shallow = std::fs::read(source.join(".git/shallow")).unwrap();
    let good = |what: &str| {
        let now = std::fs::read(source.join(".git/shallow"));
        assert_eq!(now.ok().as_ref(), Some(&shallow), "{what}");
        git(&source, &["log", "--all"]);
        assert_eq!(git(&source, &["fsck", "--strict"]), "", "{what}");
    };
    for resume in [false, true] {
        let mut mount = ProjectMount::detect(&source).unwrap();
        let clones = root.join(format!("clones{resume}"));
        let clone = match resume {
            false => mount.setup_in(&clones, "safe0001", &BranchStrategy::Auto),
            true => {
                let branch = BranchStrategy::Resume("nanosb/safe0001".into());
                mount.setup_in(&clones, "safe0002", &branch)
            }
        }
        .unwrap();
        good("making the clone");
        assert_eq!(
            git(&clone, &["log", "--format=%s"]).lines().last(),
            Some("3")
        );
        assert_eq!(git(&clone, &["fsck", "--strict"]), "");
        std::fs::write(clone.join(format!("work{resume}")), "w").unwrap();
        git(&clone, &["add", "-A"]);
        git(&clone, &["commit", "-qm", "work"]);
        mount.create_source_branch_and_fetch().unwrap();
        good("sync");
        let own = UserRepo::of(&source, Some(&clone)).unwrap();
        crate::project::publish_branch(&own, &clone, "nanosb/safe0001", None, None).unwrap();
        good("publish");
        git(&source, &["branch", "-qD", "nanosb/safe0001"]);
        std::fs::write(clone.join("late"), "l").unwrap();
        mount.teardown_with_notes().unwrap();
        good("save");
        assert!(!clone.exists());
    }
    assert_eq!(git(&source, &["rev-list", "--count", SAVED]), "4");
}

/// The next sandbox can read what the last one left in Git LFS, without
/// `git-lfs`, and its git sees no change.
#[test]
fn a_new_clone_has_the_contents_in_git_lfs() {
    let mut c = Case::new();
    commit_lfs(&c, "a.bin", b"committed");
    std::fs::create_dir(c.clone.join("dir")).unwrap();
    std::fs::write(c.clone.join("dir/late.bin"), "not committed").unwrap();
    let nobodys = Pointer::of(&mut &b"nobody has it"[..], &mut std::io::sink());
    let nobodys = nobodys.unwrap().text();
    std::fs::write(c.clone.join("gone.bin"), &nobodys).unwrap();
    let run = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(c.clone.join("dir/late.bin"), run).unwrap();
    c.mount.teardown_with_notes().unwrap();

    let mut next = ProjectMount::detect(&c.source).unwrap();
    let resume = BranchStrategy::Resume("nanosb/safe0001".into());
    let clone = next
        .setup_in(&c._tmp.path().join("clones"), "safe0002", &resume)
        .unwrap();
    let read = |name: &str| std::fs::read_to_string(clone.join(name)).unwrap();
    assert_eq!(read("a.bin"), "committed");
    assert_eq!(read("dir/late.bin"), "not committed");
    assert_eq!(read("gone.bin"), nobodys);
    let mode = clone.join("dir/late.bin").metadata().unwrap().permissions();
    assert_eq!(mode.mode() & 0o111, 0o111);
    assert_eq!(
        contents(&clone.join(".git/lfs")),
        contents(&c.source.join(".git/lfs"))
    );
    assert!(next.skipped_loose_items().is_empty());
    assert_eq!(git(&clone, &["status", "--porcelain"]), "");
    git(&clone, &["add", "-A"]);
    assert_eq!(git(&clone, &["diff", "--cached", "--name-only"]), "");
    // They are its own: the project's stay as they are.
    std::fs::write(clone.join("a.bin"), "changed by the agent").unwrap();
    assert_eq!(contents(&c.source.join(".git/lfs")).len(), 2);
    let saved = |name: &str| {
        let text = git(&c.source, &["show", &format!("{SAVED}:{name}")]);
        Pointer::parse(format!("{text}\n").as_bytes()).unwrap()
    };
    next.teardown_with_notes().unwrap();
    let changed = Pointer::of(&mut &b"changed by the agent"[..], &mut std::io::sink());
    assert_eq!(saved("a.bin"), changed.unwrap());
    assert_eq!(contents(&c.source.join(".git/lfs")).len(), 3);
}

/// Histories in which a folder or a file comes again are saved with all that is
/// in them, by our own look alone.
#[test]
fn a_history_with_repeats_is_saved_whole_without_git() {
    crate::bring::WITHOUT_GIT.set(true);
    for how in ["revert", "again", "moved", "merged"] {
        let mut c = Case::new();
        let write = |name: &str, text: &str| {
            let at = c.clone.join(name);
            std::fs::create_dir_all(at.parent().unwrap()).unwrap();
            std::fs::write(at, text).unwrap();
            git(&c.clone, &["add", "-A"]);
            git(&c.clone, &["commit", "-qm", name]);
        };
        write("dir/first", "first");
        write("dir/second", "second");
        match how {
            "revert" => {
                git(&c.clone, &["revert", "--no-edit", "HEAD"]);
            }
            "again" => {
                git(&c.clone, &["rm", "-rq", "dir"]);
                git(&c.clone, &["commit", "-qm", "rm"]);
                git(&c.clone, &["revert", "--no-edit", "HEAD"]);
            }
            "moved" => {
                git(&c.clone, &["mv", "dir", "other"]);
                git(&c.clone, &["commit", "-qm", "mv"]);
                git(&c.clone, &["mv", "other", "dir"]);
                git(&c.clone, &["commit", "-qm", "back"]);
            }
            _ => {
                git(&c.clone, &["checkout", "-q", "-b", "side", "HEAD~2"]);
                write("dir/first", "first");
                write("side", "side");
                git(&c.clone, &["checkout", "-q", "nanosb/safe0001"]);
                git(&c.clone, &["merge", "-q", "-m", "m", "side"]);
            }
        }
        let all = git(&c.clone, &["rev-list", "--objects", "HEAD"]);
        c.mount.teardown_with_notes().unwrap();
        assert_eq!(
            git(&c.source, &["rev-list", "--objects", SAVED]),
            all,
            "{how}"
        );
        assert_eq!(git(&c.source, &["fsck", "--strict"]), "", "{how}");
    }
    crate::bring::WITHOUT_GIT.set(false);
}

/// A save that could not save everything leaves the clone, and the commit it
/// made there: trying again adds no second copy of that work, and later work
/// builds on it. So does a git worktree in the clone.
#[test]
fn trying_again_leaves_no_copies() {
    for later in [false, true] {
        let mut c = Case::new();
        git(&c.clone, &["worktree", "add", "-q", "--detach", "tree"]);
        std::fs::write(c.clone.join("tree/extra"), "extra").unwrap();
        // Another branch lacks a file.
        git(&c.clone, &["checkout", "-q", "-b", "other"]);
        std::fs::write(c.clone.join("lost"), "lost").unwrap();
        git(&c.clone, &["add", "lost"]);
        git(&c.clone, &["commit", "-qm", "lost"]);
        let id = git(&c.clone, &["rev-parse", "HEAD:lost"]);
        git(&c.clone, &["checkout", "-q", "nanosb/safe0001"]);
        let object = c.dot("objects").join(&id[..2]).join(&id[2..]);
        let aside = c._tmp.path().join("aside");
        std::fs::rename(&object, &aside).unwrap();
        let said = c.mount.teardown_with_notes().unwrap_err();
        assert!(said.contains("saving its other branches failed"), "{said}");
        let refs = || {
            git(
                &c.source,
                &[
                    "for-each-ref",
                    "--format=%(refname) %(objectname)",
                    "refs/nanosb",
                ],
            )
        };
        let first = refs();
        assert_eq!(first.lines().count(), 2, "it and the worktree: {first}");
        assert!(c.mount.teardown_with_notes().is_err());
        assert_eq!(refs(), first);
        assert_eq!(git(&c.clone, &["status", "--porcelain", "work"]), "");
        if later {
            std::fs::write(c.clone.join("work"), "more").unwrap();
        }
        std::fs::rename(&aside, &object).unwrap();
        c.mount.teardown_with_notes().unwrap();
        // One more: the other branch.
        let last = refs();
        assert_eq!(last.lines().count(), 3, "{last}");
        let commits = git(&c.source, &["rev-list", "--count", SAVED]);
        assert_eq!(commits, if later { "3" } else { "2" });
    }
}

/// While the agent's git is at work, or after it changed what is staged, Create
/// PR takes nothing from it and leaves nothing behind.
#[test]
fn the_index_of_the_agents_git_is_its_own() {
    let c = Case::new();
    let own = c.own();
    let lock = c.dot("index.lock");
    for busy in [true, false] {
        let mine = CloneGit::open_to_save(&c.clone, &own).unwrap();
        mine.commit_all("m", "t", "t@t").unwrap().unwrap();
        let head = git(&c.clone, &["rev-parse", "HEAD"]);
        if busy {
            std::fs::write(&lock, "its own").unwrap();
        } else {
            std::fs::write(c.clone.join("staged"), "s").unwrap();
            git(&c.clone, &["add", "staged"]);
        }
        let before = std::fs::read(c.dot("index")).unwrap();
        assert!(mine.write_back(Vm::Runs).is_err());
        assert_eq!(std::fs::read(c.dot("index")).unwrap(), before);
        assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), head);
        assert!(!c.dot("refs/heads/nanosb/safe0001.lock").exists());
        assert_eq!(lock.exists(), busy);
        let _ = std::fs::remove_file(&lock);
    }
}

/// A VM that is down as of now.
fn now_down() -> Vm {
    Vm::Down(Some(std::time::SystemTime::now()))
}

/// Once the sandbox is down, the locks its git left go. A lock that is newer than its end
/// is the user's own git's: it stays, however old it is, and so does the clone as it is.
#[test]
fn only_a_lock_from_before_the_end_of_the_vm_goes() {
    use std::time::{Duration, SystemTime};
    let ago = |secs| SystemTime::now() - Duration::from_secs(secs);
    let branch = "refs/heads/nanosb/safe0001.lock";
    for (name, detached) in [("index.lock", false), (branch, false), ("HEAD.lock", true)] {
        let c = Case::new();
        if detached {
            git(&c.clone, &["checkout", "-q", "--detach"]);
        }
        let own = c.own();
        let lock = c.dot(name);
        let made = |secs| {
            std::fs::write(&lock, "").unwrap();
            let file = std::fs::File::options().write(true).open(&lock).unwrap();
            file.set_modified(ago(secs)).unwrap();
        };
        let head = git(&c.clone, &["rev-parse", "HEAD"]);
        // An editor is open for a commit, for ten minutes; and nobody knows the end.
        for end in [Some(ago(3600)), None] {
            made(600);
            let mine = CloneGit::open_to_save(&c.clone, &own).unwrap();
            mine.commit_all("m", "t", "t@t").unwrap().unwrap();
            let why = mine.write_back(Vm::Down(end)).unwrap_err();
            assert!(why.contains("git is at work there"), "{why}");
            assert!(why.contains(&lock.display().to_string()), "{why}");
            assert_eq!(mine.is_free(Vm::Down(end)), Err(why));
            assert!(lock.exists(), "{name}");
            assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), head);
        }
        // The guest's.
        made(7200);
        let mine = CloneGit::open_to_save(&c.clone, &own).unwrap();
        mine.commit_all("m", "t", "t@t").unwrap().unwrap();
        mine.write_back(Vm::Down(Some(ago(3600)))).unwrap();
        assert!(!lock.exists(), "{name}");
        assert_ne!(git(&c.clone, &["rev-parse", "HEAD"]), head);
    }
}

/// Git on Windows can't see the links a guest makes: here it is told as little.
/// The host still sees each as what it is, a save commits them as links, also
/// one that took a file's place, and the clone's own git finds its index right.
#[test]
fn links_that_git_cannot_see_are_saved_as_links() {
    let mut c = Case::new();
    let link = |to: &str, name: &str| symlink(to, c.clone.join(name)).unwrap();
    link("file", "same");
    link("file", "moved");
    git(&c.clone, &["add", "same", "moved"]);
    git(&c.clone, &["commit", "-qm", "links"]);
    BLIND.set(true);
    let look = || {
        let git = CloneGit::open(&c.clone).unwrap();
        let dir = git.git_dir().display().to_string();
        let run = |args: &[&str]| {
            let mut all = vec!["--git-dir", dir.as_str()];
            all.extend(args);
            super::tests::git(&c.clone, &all)
        };
        (run(&["status", "--porcelain"]), run(&["diff", "HEAD"]))
    };
    assert_eq!(look().0, "?? work");
    std::fs::remove_file(c.clone.join("moved")).unwrap();
    std::fs::remove_file(c.clone.join("file")).unwrap();
    link("../else where", "moved");
    link("/usr/bin/env", "file");
    link("nowhere", "new");
    let (status, diff) = look();
    // Its first column is not in the trimmed output.
    assert_eq!(status, "T  file\nM  moved\n?? new\n?? work");
    assert!(
        diff.contains("-file") && diff.contains("+../else where"),
        "{diff}"
    );
    {
        let own = c.own();
        let mine = CloneGit::open_to_save(&c.clone, &own).unwrap();
        let listed = mine.uncommitted().unwrap();
        let listed: Vec<_> = listed.iter().map(|p| String::from_utf8_lossy(p)).collect();
        assert_eq!(listed, ["file", "moved", "new", "work"]);
        // Only some of them: the others are as the agent left them.
        mine.commit_only(&[b"new".to_vec()], "m", "t", "t@t")
            .unwrap()
            .unwrap();
        mine.write_back(Vm::Runs).unwrap();
    }
    assert_eq!(
        git(&c.clone, &["status", "--porcelain"]),
        "T file\n M moved\n?? work"
    );
    assert_eq!(
        git(&c.clone, &["ls-files", "-v"]),
        "H file\nH moved\nH new\nH same"
    );
    c.mount.teardown_with_notes().unwrap();
    BLIND.set(false);
    for (name, to) in [
        ("same", "file"),
        ("moved", "../else where"),
        ("file", "/usr/bin/env"),
        ("new", "nowhere"),
    ] {
        let entry = git(&c.source, &["ls-tree", SAVED, name]);
        assert!(entry.starts_with("120000"), "{entry}");
        assert_eq!(git(&c.source, &["show", &format!("{SAVED}:{name}")]), to);
    }
}

/// A new clone on Windows: libgit2 writes its links as files with their target
/// in them. They become links the guest follows, and the clone's settings say
/// so; then a file that takes a link's place is saved as a file. Where links
/// can't be made, they stay files, and are saved as links all the same.
#[test]
fn links_libgit2_wrote_as_files_are_links_to_the_guest() {
    let as_files = |c: &Case| {
        for name in ["one", "two"] {
            symlink("file", c.clone.join(name)).unwrap();
        }
        git(&c.clone, &["add", "one", "two"]);
        git(&c.clone, &["commit", "-qm", "links"]);
        for name in ["one", "two"] {
            std::fs::remove_file(c.clone.join(name)).unwrap();
            std::fs::write(c.clone.join(name), "file").unwrap();
        }
        git(&c.clone, &["config", "core.symlinks", "false"]);
    };
    let mut c = Case::new();
    // As Git for Windows sets it for the user.
    git(&c.source, &["config", "core.symlinks", "false"]);
    as_files(&c);
    let clone = git2::Repository::open(&c.clone).unwrap();
    BLIND.set(true);
    fit_for_guest(&clone).unwrap();
    let to = std::fs::read_link(c.clone.join("one")).unwrap();
    assert_eq!(to, Path::new("file"));
    assert_eq!(git(&c.clone, &["config", "core.symlinks"]), "true");
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "?? work");
    std::fs::remove_file(c.clone.join("two")).unwrap();
    std::fs::write(c.clone.join("two"), "a file now").unwrap();
    c.mount.teardown_with_notes().unwrap();
    let mode = |c: &Case, name: &str| git(&c.source, &["ls-tree", SAVED, name])[..6].to_string();
    assert_eq!(mode(&c, "one"), "120000");
    assert_eq!(mode(&c, "two"), "100644");

    // As they were made by an earlier version, or on a FAT drive. The user's own
    // settings say nothing of links.
    let mut c = Case::new();
    as_files(&c);
    std::fs::write(c.clone.join("two"), "work").unwrap();
    c.mount.teardown_with_notes().unwrap();
    BLIND.set(false);
    assert_eq!(mode(&c, "one"), "120000");
    assert_eq!(mode(&c, "two"), "120000");
    assert_eq!(git(&c.source, &["show", &format!("{SAVED}:two")]), "work");
}

/// Git on Windows can't see which files the guest may run: here it is told as
/// little. A new script is saved as one, and so is a change of the mode alone,
/// which the host shows too; a file nobody said anything about stays as it was.
#[test]
fn modes_that_git_cannot_see_are_saved() {
    let mut c = Case::new();
    let write = |name: &str, mode: u32| {
        std::fs::write(c.clone.join(name), "#!/bin/sh\n").unwrap();
        set(&c, name, mode);
    };
    fn set(c: &Case, name: &str, mode: u32) {
        let mode = std::fs::Permissions::from_mode(mode);
        std::fs::set_permissions(c.clone.join(name), mode).unwrap();
    }
    write("on", 0o644);
    write("off", 0o755);
    write("same", 0o755);
    git(&c.clone, &["add", "on", "off", "same"]);
    git(&c.clone, &["commit", "-qm", "scripts"]);
    write("new.sh", 0o755);
    set(&c, "on", 0o755);
    set(&c, "off", 0o644);
    BLIND.set(true);
    {
        let host = CloneGit::open(&c.clone).unwrap();
        let dir = host.git_dir().display().to_string();
        let run = |args: &[&str]| {
            let mut all = vec!["--git-dir", dir.as_str()];
            all.extend(args);
            git(&c.clone, &all)
        };
        assert_eq!(
            run(&["status", "--porcelain"]),
            "M  off\nM  on\n?? new.sh\n?? work"
        );
        assert!(run(&["diff", "HEAD"]).contains("new mode 100755"));
        // A reset writes them as they are in git.
        host.unsettle().unwrap();
        run(&["reset", "-q", "--hard", "HEAD"]);
        host.fit_work_tree().unwrap();
        let runs = |name: &str| {
            let m = std::fs::metadata(c.clone.join(name)).unwrap();
            m.permissions().mode() & 0o100 != 0
        };
        assert!(!runs("on") && runs("off") && runs("same"));
    }
    set(&c, "on", 0o755);
    set(&c, "off", 0o644);
    c.mount.teardown_with_notes().unwrap();
    BLIND.set(false);
    let mode = |name: &str| git(&c.source, &["ls-tree", SAVED, name])[..6].to_string();
    for (name, is) in [
        ("on", "100755"),
        ("off", "100644"),
        ("same", "100755"),
        ("new.sh", "100755"),
        ("work", "100644"),
    ] {
        assert_eq!(mode(name), is, "{name}");
    }
}

/// The guest chooses how files and folders follow each other in the index: each
/// folder is listed once, and the time a look has ends it.
#[test]
fn a_folder_is_listed_once_and_a_look_has_its_time() {
    let c = Case::new();
    for n in 0..20 {
        std::fs::write(c.clone.join(format!("n{n}-a")), "f").unwrap();
        std::fs::create_dir(c.clone.join(format!("n{n}-b"))).unwrap();
        std::fs::write(c.clone.join(format!("n{n}-b/f")), "f").unwrap();
    }
    git(&c.clone, &["add", "-A"]);
    let tree = Dir::open(&c.clone).unwrap();
    let repo = git2::Repository::open(&c.clone).unwrap();
    let index = repo.index().unwrap();
    LISTED.set(0);
    let mut files = 0;
    each_file(&index, &tree, &|| Ok(()), |_, _, _, _| {
        files += 1;
        Ok(())
    })
    .unwrap();
    assert_eq!((files, LISTED.get()), (42, 21));
    let budget = Budget::new(Duration::ZERO, 1);
    std::thread::sleep(Duration::from_millis(1));
    let why = each_file(&index, &tree, &|| budget.in_time(), |_, _, _, _| Ok(()));
    assert!(why.unwrap_err().contains("took too long") && budget.hit.get());
}

/// Discard by the host: git on Windows writes a link anew as a file, which
/// becomes the link again.
#[test]
fn what_the_host_resets_is_a_link_again() {
    let c = Case::new();
    symlink("file", c.clone.join("link")).unwrap();
    git(&c.clone, &["add", "link"]);
    git(&c.clone, &["commit", "-qm", "link"]);
    std::fs::remove_file(c.clone.join("link")).unwrap();
    symlink("elsewhere", c.clone.join("link")).unwrap();
    BLIND.set(true);
    git2::Config::open(&c.source.join(".git/config"))
        .and_then(|mut config| config.set_bool("core.symlinks", false))
        .unwrap();
    let own = c.own();
    let host = CloneGit::open_to_save(&c.clone, &own).unwrap();
    let dir = host.git_dir().display().to_string();
    host.unsettle().unwrap();
    git(
        &c.clone,
        &["--git-dir", &dir, "reset", "-q", "--hard", "HEAD"],
    );
    assert!(std::fs::read_link(c.clone.join("link")).is_err());
    host.fit_work_tree().unwrap();
    BLIND.set(false);
    let to = std::fs::read_link(c.clone.join("link")).unwrap();
    assert_eq!(to, Path::new("file"));
    host.write_back(now_down()).unwrap();
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "?? work");
}

/// Where the user has links as files, a link stays one. (Not on Windows, where
/// the clone's own setting says so: the user's is off as a rule.)
#[test]
fn links_as_files_stay_links() {
    let mut c = Case::new();
    symlink("file", c.clone.join("link")).unwrap();
    git(&c.clone, &["add", "link"]);
    git(&c.clone, &["commit", "-qm", "link"]);
    git(&c.source, &["config", "core.symlinks", "false"]);
    std::fs::remove_file(c.clone.join("link")).unwrap();
    std::fs::write(c.clone.join("link"), "elsewhere").unwrap();
    c.mount.teardown_with_notes().unwrap();
    let entry = git(&c.source, &["ls-tree", SAVED, "link"]);
    assert!(entry.starts_with("120000"), "{entry}");
    assert_eq!(
        git(&c.source, &["show", &format!("{SAVED}:link")]),
        "elsewhere"
    );
}

/// The sandbox's own commits may hold links where the contents of a new clone
/// are put, or be one: nothing is written where they point.
#[test]
fn a_new_clone_writes_through_no_link() {
    let mut c = Case::new();
    commit_lfs(&c, "a.bin", b"content");
    let outside = c._tmp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("there"), "theirs").unwrap();
    let pointer = std::fs::read_to_string(c.clone.join("a.bin")).unwrap();
    // A link whose target reads as a pointer, and links where files are made.
    symlink(&pointer, c.clone.join("link.bin")).unwrap();
    symlink(outside.join("new"), c.clone.join(".nanosb-lfs-content")).unwrap();
    symlink(outside.join("there"), c.clone.join("there")).unwrap();
    git(&c.clone, &["add", "-A"]);
    git(&c.clone, &["commit", "-qm", "links"]);
    c.mount.teardown_with_notes().unwrap();
    let mut next = ProjectMount::detect(&c.source).unwrap();
    let resume = BranchStrategy::Resume("nanosb/safe0001".into());
    let clones = c._tmp.path().join("clones2");
    let clone = next.setup_in(&clones, "safe0002", &resume).unwrap();
    assert_eq!(
        std::fs::read_to_string(clone.join("a.bin")).unwrap(),
        "content"
    );
    assert!(next.skipped_loose_items().is_empty());
    let link = std::fs::read_link(clone.join("link.bin")).unwrap();
    assert_eq!(link.to_string_lossy(), pointer);
    let names: Vec<_> = std::fs::read_dir(&outside)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .collect();
    assert_eq!(names, ["there"]);
    assert_eq!(
        std::fs::read_to_string(outside.join("there")).unwrap(),
        "theirs"
    );
}

/// A content that the clone's store no longer has but its working file does is
/// taken from there, checked; one whose git keeps contents elsewhere keeps the
/// clone. The note names the ref that holds them.
#[test]
fn contents_come_from_where_the_clone_has_them() {
    let mut c = Case::new();
    let stored = commit_lfs(&c, "a.bin", b"content");
    std::fs::remove_file(&stored).unwrap();
    std::fs::write(c.clone.join("a.bin"), "content").unwrap();
    let said = c.mount.teardown_with_notes().unwrap().join("; ");
    assert_eq!(contents(&c.source.join(".git/lfs")).len(), 1);
    assert!(
        said.contains(&format!("git branch <name> {SAVED}")),
        "{said}"
    );

    let mut c = Case::new();
    let stored = commit_lfs(&c, "a.bin", b"content");
    std::fs::remove_file(&stored).unwrap();
    git(&c.clone, &["config", "lfs.storage", "/somewhere"]);
    let said = c.mount.teardown_with_notes().unwrap_err();
    assert!(said.contains("lfs.storage names another place"), "{said}");
    assert!(c.clone.exists());
}

/// A ref of an earlier save whose content nobody has: the note says so, and the
/// clone goes, which would not bring it back.
#[test]
fn a_content_missing_behind_an_earlier_ref_is_named() {
    let mut c = Case::new();
    std::fs::remove_file(c.clone.join("work")).unwrap();
    let stored = commit_lfs(&c, "a.bin", b"content");
    std::fs::remove_file(&stored).unwrap();
    let from = c.clone.display().to_string();
    let refs = format!("refs/heads/nanosb/safe0001:{SAVED}");
    git(&c.source, &["fetch", "-q", "--no-tags", &from, &refs]);
    let said = c.mount.teardown_with_notes().unwrap().join("; ");
    assert!(
        said.contains("a.bin: only the pointer (Git LFS) was saved"),
        "{said}"
    );
    assert!(!c.clone.exists());
}

/// Git in the clone compares files by size and time only where Git LFS is used.
#[test]
fn files_are_compared_by_content_where_there_is_no_lfs() {
    let c = Case::new();
    let config = || {
        let git = CloneGit::open(&c.clone).unwrap();
        std::fs::read_to_string(git.git_dir().join("config")).unwrap()
    };
    assert!(!config().contains("checkStat"));
    commit_lfs(&c, "a.bin", b"content");
    assert!(config().contains("checkStat = minimal"));
}

/// So also where the agent added a `.gitattributes` for Git LFS in a folder.
#[test]
fn a_nested_gitattributes_for_lfs_is_seen() {
    let c = Case::new();
    std::fs::create_dir(c.clone.join("assets")).unwrap();
    std::fs::write(
        c.clone.join("assets/.gitattributes"),
        "*.psd filter=lfs -text\n",
    )
    .unwrap();
    git(&c.clone, &["add", "-A"]);
    let git = CloneGit::open(&c.clone).unwrap();
    let config = std::fs::read_to_string(git.git_dir().join("config")).unwrap();
    assert!(config.contains("checkStat = minimal"), "{config}");
}

/// `paths` committed as the editor's Commit does ([`crate::project::commit_here`]).
fn commit_ticked(c: &Case, paths: &[&str]) -> Result<Option<String>, String> {
    assert_eq!(
        git(&c.clone, &["branch", "--show-current"]),
        "nanosb/safe0001"
    );
    let paths: Vec<Vec<u8>> = paths.iter().map(|p| p.as_bytes().to_vec()).collect();
    crate::project::commit_here(
        &c.own(),
        &c.clone,
        "nanosb/safe0001",
        &paths,
        ("m", "t", "t@t"),
    )
}

fn head_tree(c: &Case) -> String {
    git(&c.clone, &["ls-tree", "-r", "HEAD"])
}

#[test]
fn commit_only_commits_an_exec_bit() {
    let c = Case::new();
    let mode = std::fs::Permissions::from_mode(0o755);
    std::fs::set_permissions(c.clone.join("file"), mode).unwrap();
    commit_ticked(&c, &["file"]).unwrap().expect("a commit");
    let tree = head_tree(&c);
    assert!(tree.starts_with("100755 blob "), "{tree}");
    // Only what was ticked: the agent's other file is not in it.
    assert!(!tree.contains("work"), "{tree}");
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "?? work");
}

#[test]
fn commit_only_commits_a_link_as_a_link() {
    let c = Case::new();
    symlink("file", c.clone.join("link")).unwrap();
    commit_ticked(&c, &["link"]).unwrap().expect("a commit");
    let tree = head_tree(&c);
    assert!(tree.contains("120000 blob "), "{tree}");
    assert_eq!(git(&c.clone, &["cat-file", "-p", "HEAD:link"]), "file");
}

#[test]
fn commit_only_never_reads_through_a_linked_folder() {
    let c = Case::new();
    std::fs::create_dir(c.clone.join("dir")).unwrap();
    std::fs::write(c.clone.join("dir/x"), "inside").unwrap();
    git(&c.clone, &["add", "dir"]);
    git(&c.clone, &["commit", "-qm", "dir"]);
    let outside = c._tmp.path().join("outside");
    std::fs::create_dir(&outside).unwrap();
    std::fs::write(outside.join("x"), "secret-outside").unwrap();
    std::fs::remove_dir_all(c.clone.join("dir")).unwrap();
    symlink(&outside, c.clone.join("dir")).unwrap();
    // `dir/x` is behind a link now: it is gone, never read.
    commit_ticked(&c, &["dir/x"]).unwrap().expect("a commit");
    let tree = head_tree(&c);
    assert!(!tree.contains("dir"), "{tree}");
    let all = git(&c.clone, &["log", "-p", "--all", "--format="]);
    assert!(!all.contains("secret-outside"), "{all}");
}

#[test]
fn commit_only_commits_a_pointer_for_git_lfs() {
    let c = Case::new();
    commit_lfs(&c, "a.bin", b"old");
    std::fs::write(c.clone.join("a.bin"), "new content").unwrap();
    commit_ticked(&c, &["a.bin"]).unwrap().expect("a commit");
    let pointer = Pointer::of(&mut &b"new content"[..], &mut std::io::sink()).unwrap();
    let out = Command::new("git")
        .args(["cat-file", "-p", "HEAD:a.bin"])
        .current_dir(&c.clone)
        .output()
        .unwrap();
    assert_eq!(out.stdout, pointer.text().as_bytes());
    // Its content is where git-lfs looks for it.
    let have: Vec<_> = contents(&c.dot("lfs")).into_iter().map(|f| f.1).collect();
    assert!(have.contains(&b"new content".to_vec()), "{have:?}");
}

#[test]
fn commit_only_commits_a_file_that_became_a_folder_and_back() {
    let c = Case::new();
    std::fs::remove_file(c.clone.join("file")).unwrap();
    std::fs::create_dir(c.clone.join("file")).unwrap();
    std::fs::write(c.clone.join("file/y"), "y").unwrap();
    commit_ticked(&c, &["file", "file/y"])
        .unwrap()
        .expect("a commit");
    let tree = git(&c.clone, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree, "file/y");
    // And back: a folder that became a file.
    std::fs::remove_dir_all(c.clone.join("file")).unwrap();
    std::fs::write(c.clone.join("file"), "a file again").unwrap();
    commit_ticked(&c, &["file"]).unwrap().expect("a commit");
    let tree = git(&c.clone, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree, "file");
    assert_eq!(git(&c.clone, &["show", "HEAD:file"]), "a file again");
}

#[test]
fn commit_only_of_a_folder_ticked_by_its_file_alone() {
    let c = Case::new();
    std::fs::remove_file(c.clone.join("file")).unwrap();
    std::fs::create_dir(c.clone.join("file")).unwrap();
    std::fs::write(c.clone.join("file/y"), "y").unwrap();
    // Only the new file is ticked: the old one can't stay beside it.
    commit_ticked(&c, &["file/y"]).unwrap().expect("a commit");
    let tree = git(&c.clone, &["ls-tree", "-r", "--name-only", "HEAD"]);
    assert_eq!(tree, "file/y");
}

#[test]
fn commit_only_over_a_head_that_moved_changes_nothing() {
    let c = Case::new();
    let store = crate::lfs::Store::of(&c.own().open().unwrap());
    let mine = CloneGit::open_to_save(&c.clone, &c.own()).unwrap();
    // The agent commits meanwhile.
    git(&c.clone, &["add", "work"]);
    git(&c.clone, &["commit", "-qm", "agent's"]);
    std::fs::write(c.clone.join("file"), "changed").unwrap();
    let bytes = |name: &str| std::fs::read(c.dot(name)).unwrap();
    let (r, i, h) = (
        bytes("refs/heads/nanosb/safe0001"),
        bytes("index"),
        bytes("HEAD"),
    );
    mine.commit_only(&[b"file".to_vec()], "m", "t", "t@t")
        .unwrap()
        .expect("a commit in its own git directory");
    assert!(mine.write_back_with(Vm::Runs, Some(&store)).is_err());
    assert_eq!(bytes("refs/heads/nanosb/safe0001"), r);
    assert_eq!(bytes("index"), i);
    assert_eq!(bytes("HEAD"), h);
    assert_eq!(git(&c.clone, &["log", "-1", "--format=%s"]), "agent's");
    // A new try reads the agent's commit and goes on from it.
    commit_ticked(&c, &["file"]).unwrap().expect("a commit");
    assert_eq!(git(&c.clone, &["log", "-2", "--format=%s"]), "m\nagent's");
}

/// Two new files in Git LFS, `a.bin` and `b.bin`, in the working tree.
fn two_lfs_files(c: &Case) {
    commit_lfs(c, "old.bin", b"old");
    std::fs::write(c.clone.join("a.bin"), "aaaa").unwrap();
    std::fs::write(c.clone.join("b.bin"), "bbbb").unwrap();
}

#[test]
fn commit_only_keeps_the_limit_on_contents_in_git_lfs() {
    let c = Case::new();
    two_lfs_files(&c);
    let head = git(&c.clone, &["rev-parse", "HEAD"]);
    crate::bring::LFS_TOTAL_MAX.set(Some(5));
    let said = commit_ticked(&c, &["a.bin", "b.bin"]);
    crate::bring::LFS_TOTAL_MAX.set(None);
    let said = said.unwrap_err();
    assert!(said.contains("its new files in Git LFS are"), "{said}");
    assert!(said.contains("over a limit"), "{said}");
    // Nothing in the project's store, the clone not told.
    assert_eq!(contents(&c.source.join(".git/lfs")), vec![]);
    assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), head);
}

#[test]
fn commit_only_takes_all_contents_or_none() {
    let c = Case::new();
    two_lfs_files(&c);
    let head = git(&c.clone, &["rev-parse", "HEAD"]);
    let store = crate::lfs::Store::of(&c.own().open().unwrap());
    let mine = CloneGit::open_to_save(&c.clone, &c.own()).unwrap();
    mine.commit_only(&[b"a.bin".to_vec(), b"b.bin".to_vec()], "m", "t", "t@t")
        .unwrap()
        .expect("a commit in its own git directory");
    // The second changes after it was read: same size, another content.
    std::fs::write(c.clone.join("b.bin"), "BBBB").unwrap();
    let said = crate::project::give_committed_lfs(&mine, &store).unwrap_err();
    assert_eq!(
        said,
        "b.bin changed while it was committed (Git LFS). Commit it again"
    );
    // The first, taken already, is dropped again.
    assert_eq!(contents(&c.source.join(".git/lfs")), vec![]);
    assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), head);
}

#[test]
fn commit_only_never_takes_a_content_through_a_link() {
    let c = Case::new();
    commit_lfs(&c, "old.bin", b"old");
    let outside = c._tmp.path().join("outside.bin");
    std::fs::write(&outside, "secret-outside").unwrap();
    // A link where a file in Git LFS would be: git commits a link as a link
    // (its target's name), never what it points to.
    symlink(&outside, c.clone.join("a.bin")).unwrap();
    commit_ticked(&c, &["a.bin"]).unwrap().expect("a commit");
    assert!(head_tree(&c).contains("120000 blob "), "{}", head_tree(&c));
    // The same file read for the commit, then made a link to the same content.
    std::fs::remove_file(c.clone.join("a.bin")).unwrap();
    std::fs::write(c.clone.join("b.bin"), "secret-outside").unwrap();
    let head = git(&c.clone, &["rev-parse", "HEAD"]);
    let store = crate::lfs::Store::of(&c.own().open().unwrap());
    let mine = CloneGit::open_to_save(&c.clone, &c.own()).unwrap();
    mine.commit_only(&[b"a.bin".to_vec(), b"b.bin".to_vec()], "m", "t", "t@t")
        .unwrap()
        .expect("a commit in its own git directory");
    std::fs::remove_file(c.clone.join("b.bin")).unwrap();
    symlink(&outside, c.clone.join("b.bin")).unwrap();
    let said = crate::project::give_committed_lfs(&mine, &store).unwrap_err();
    assert_eq!(
        said,
        "b.bin changed while it was committed (Git LFS). Commit it again"
    );
    assert_eq!(contents(&c.source.join(".git/lfs")), vec![]);
    assert_eq!(contents(&c.dot("lfs")).len(), 1, "only old.bin's");
    assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), head);
    let all = git(&c.clone, &["log", "-p", "--all", "--format="]);
    assert!(
        !all.contains("secret-outside\n") && !all.contains("+secret-outside"),
        "{all}"
    );
}
