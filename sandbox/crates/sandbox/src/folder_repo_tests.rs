use std::process::Command;

use super::*;

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@t"])
        .args(["-c", "protocol.file.allow=always"])
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .current_dir(dir)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

struct Folder {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    app: PathBuf,
}

const ORIGIN: &str = "https://github.com/acme/app.git";

/// A repository with one commit on `main`.
fn folder() -> Folder {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().canonicalize().unwrap();
    let app = root.join("app");
    std::fs::create_dir(&app).unwrap();
    git(&app, &["init", "-q", "-b", "main"]);
    std::fs::write(app.join("a"), "one\n").unwrap();
    git(&app, &["add", "."]);
    git(&app, &["commit", "-qm", "first"]);
    git(&app, &["remote", "add", "origin", ORIGIN]);
    Folder {
        _tmp: tmp,
        root,
        app,
    }
}

impl Folder {
    fn take(&self, start: &Start, name: &str, commit: bool) -> Result<UserRepo, String> {
        let into = self.root.join("own.git");
        let own = UserRepo::of_the_app(&into, ORIGIN, &[], None)?;
        let on = CloneGit::look_at(&start.place)?
            .branch()
            .map(str::to_string);
        Take {
            place: start.place.clone(),
            base: start.base.clone(),
            into,
            name: name.to_string(),
            on,
            clone: None,
            agreed: None,
            commit: commit.then(|| ("work".into(), "Dev".into(), "dev@example.com".into())),
        }
        .done()?;
        Ok(own)
    }
}

#[test]
fn the_start_is_where_the_branch_left_the_default_one() {
    let f = folder();
    let first = git(&f.app, &["rev-parse", "HEAD"]);
    let start = Start::of(&f.app, &f.app).unwrap();
    assert_eq!(start.place, Place::from(f.app.as_path()));
    assert_eq!(start.origin.as_deref(), Some(ORIGIN));
    assert_eq!(
        (
            &*start.default_branch,
            start.branch.as_deref(),
            &*start.base
        ),
        ("main", Some("main"), &*first)
    );
    git(&f.app, &["checkout", "-qb", "feature"]);
    git(&f.app, &["commit", "-qm", "second", "--allow-empty"]);
    let start = Start::of(&f.app, &f.app).unwrap();
    assert_eq!(start.branch.as_deref(), Some("feature"));
    assert_eq!((&*start.default_branch, &*start.base), ("main", &*first));
    // What the remote calls its default branch counts first.
    git(&f.app, &["update-ref", "refs/remotes/origin/dev", "HEAD"]);
    let name = "refs/remotes/origin/HEAD";
    git(&f.app, &["symbolic-ref", name, "refs/remotes/origin/dev"]);
    let start = Start::of(&f.app, &f.app).unwrap();
    let head = git(&f.app, &["rev-parse", "HEAD"]);
    assert_eq!((&*start.default_branch, &*start.base), ("dev", &*head));
}

#[test]
fn what_the_host_cannot_work_with_says_why() {
    let f = folder();
    git(&f.app, &["config", "core.sparseCheckout", "true"]);
    let why = Start::of(&f.app, &f.app).unwrap_err();
    assert!(why.contains("sparse checkout"), "{why}");
    let empty = f.root.join("empty");
    std::fs::create_dir(&empty).unwrap();
    git(&empty, &["init", "-q"]);
    let why = Start::of(&empty, &empty).unwrap_err();
    assert!(why.contains("no commit yet"), "{why}");
}

/// The folder gets the commit too: its branch, its index, nothing else.
#[test]
fn uncommitted_work_is_committed_in_the_folder_and_taken_over() {
    let f = folder();
    let start = Start::of(&f.app, &f.app).unwrap();
    std::fs::write(f.app.join("a"), "two\n").unwrap();
    std::fs::write(f.app.join("b"), "new\n").unwrap();
    let own = f.take(&start, "refs/heads/work", true).unwrap();
    let head = git(&f.app, &["rev-parse", "main"]);
    assert_eq!(git(own.path(), &["rev-parse", "work"]), head);
    assert_eq!(git(&f.app, &["log", "-1", "--format=%s %an"]), "work Dev");
    assert_eq!(git(&f.app, &["status", "--porcelain"]), "");
    git(&f.app, &["fsck", "--strict"]);
}

/// Of a worktree the `.git` file is not read again, and a commit goes to its
/// own HEAD and index, not to those of the repository.
#[test]
fn a_worktree_is_read_where_it_was_at_the_start() {
    let f = folder();
    let tree = f.root.join("tree");
    let at = tree.to_str().unwrap();
    git(&f.app, &["worktree", "add", "-q", "-b", "feature", at]);
    let start = Start::of(&tree, &tree).unwrap();
    assert!(start.worktree);
    let git_file = std::fs::read(tree.join(".git")).unwrap();
    std::fs::write(tree.join(".git"), "gitdir: /nowhere\n").unwrap();
    std::fs::write(tree.join("b"), "new\n").unwrap();
    let staged = std::fs::read(f.app.join(".git/index")).unwrap();
    let main = git(&f.app, &["rev-parse", "main"]);
    let own = f.take(&start, "refs/heads/feature", true).unwrap();
    std::fs::write(tree.join(".git"), git_file).unwrap();
    let head = git(&tree, &["rev-parse", "HEAD"]);
    assert_eq!(git(own.path(), &["rev-parse", "feature"]), head);
    assert_ne!(head, main);
    assert_eq!(git(&tree, &["status", "--porcelain"]), "");
    assert_eq!(std::fs::read(f.app.join(".git/index")).unwrap(), staged);
    assert_eq!(git(&f.app, &["rev-parse", "HEAD"]), main);
    assert_eq!(git(&f.app, &["status", "--porcelain"]), "");
}

/// Only a git directory that names the folder itself is taken for its own.
#[test]
fn a_git_file_that_names_another_repository_is_refused() {
    let f = folder();
    let tree = f.root.join("tree");
    let at = tree.to_str().unwrap();
    git(&f.app, &["worktree", "add", "-q", "-b", "feature", at]);
    let other = f.root.join("other");
    std::fs::create_dir(&other).unwrap();
    for to in ["app/.git", "app/.git/worktrees/tree"] {
        let to = f.root.join(to);
        std::fs::write(other.join(".git"), format!("gitdir: {}\n", to.display())).unwrap();
        let why = Start::of(&other, &other).unwrap_err();
        assert!(why.contains("another folder"), "{why}");
    }
    // A submodule's names its folder.
    let from = f.app.display().to_string();
    let top = f.root.join("top");
    std::fs::create_dir(&top).unwrap();
    git(&top, &["init", "-q"]);
    git(&top, &["submodule", "add", "-q", &from, "sub"]);
    let sub = top.join("sub");
    let start = Start::of(&sub, &sub).unwrap();
    assert!(!start.worktree);
    CloneGit::look_at(&start.place).unwrap();
}

/// A git directory that is in the sandbox's folder is reached step by step
/// from there, never through a link.
#[test]
fn a_worktree_beside_its_repository_never_leads_out_of_the_folder() {
    let f = folder();
    let tree = f.root.join("tree");
    let at = tree.to_str().unwrap();
    git(&f.app, &["worktree", "add", "-q", "-b", "feature", at]);
    let start = Start::of(&f.root, &tree).unwrap();
    let git_at = start.place.git.clone().unwrap();
    assert_eq!(git_at.under, f.root);
    assert_eq!(git_at.common, Path::new("app/.git"));
    CloneGit::open_at_to_save(&start.place, &UserRepo::of(&f.app, None).unwrap()).unwrap();
    let moved = f.root.join("moved");
    std::fs::rename(&f.app, &moved).unwrap();
    std::os::unix::fs::symlink(&moved, &f.app).unwrap();
    let why = CloneGit::look_at(&start.place).unwrap_err();
    assert!(why.contains("could not be opened"), "{why}");
}

/// It can be looked at; nothing half is taken from it.
#[test]
fn a_shallow_folder_says_what_to_do_first() {
    let f = folder();
    git(&f.app, &["commit", "-qm", "second", "--allow-empty"]);
    let shallow = f.root.join("shallow");
    let from = format!("file://{}", f.app.display());
    let to = shallow.to_str().unwrap();
    git(&f.root, &["clone", "-q", "--depth=1", &from, to]);
    let start = Start::of(&shallow, &shallow).unwrap();
    let why = f.take(&start, "refs/heads/work", false).unwrap_err();
    assert!(why.contains("git fetch --unshallow"), "{why}");
    git(&shallow, &["fetch", "-q", "--unshallow"]);
    let own = f.take(&start, "refs/heads/work", false).unwrap();
    let subjects = git(own.path(), &["log", "--format=%s", "work"]);
    assert_eq!(subjects, "second\nfirst");
}

/// Nothing is committed over what the user is doing there.
#[test]
fn the_users_own_work_in_the_folder_is_not_cut_short() {
    let f = folder();
    let start = Start::of(&f.app, &f.app).unwrap();
    std::fs::write(f.app.join("b"), "new\n").unwrap();
    let main = git(&f.app, &["rev-parse", "main"]);
    let merge = f.app.join(".git/MERGE_HEAD");
    std::fs::write(&merge, format!("{main}\n")).unwrap();
    let why = f.take(&start, "refs/heads/work", true).unwrap_err();
    assert!(why.contains("in the middle of a merge"), "{why}");
    std::fs::remove_file(merge).unwrap();
    // git is at work there.
    let lock = f.app.join(".git/index.lock");
    std::fs::write(&lock, "").unwrap();
    let why = f.take(&start, "refs/heads/work", true).unwrap_err();
    assert!(why.contains("index.lock is there"), "{why}");
    assert!(lock.exists());
    std::fs::remove_file(lock).unwrap();
    assert_eq!(git(&f.app, &["rev-parse", "main"]), main);
    // Another branch than the one that was shown.
    let into = f.root.join("own.git");
    let why = Take {
        place: start.place.clone(),
        base: start.base.clone(),
        into,
        name: "refs/heads/work".into(),
        on: Some("other".into()),
        clone: None,
        agreed: None,
        commit: None,
    }
    .done()
    .unwrap_err();
    assert!(why.contains("is on main now"), "{why}");
}

/// What is staged while the commit is made stays staged; git's own notes of
/// when it looked at a file are no change.
#[test]
fn a_change_of_the_index_meanwhile_is_kept() {
    let f = folder();
    let start = Start::of(&f.app, &f.app).unwrap();
    std::fs::write(f.app.join("b"), "new\n").unwrap();
    let own = UserRepo::of_the_app(&f.root.join("own.git"), ORIGIN, &[], None).unwrap();
    let open = || CloneGit::open_at_to_save(&start.place, &own).unwrap();
    let commit = |g: &CloneGit| g.commit_all("m", "n", "e").unwrap().unwrap();
    let main = git(&f.app, &["rev-parse", "main"]);
    let view = open();
    commit(&view);
    std::fs::write(f.app.join("c"), "staged\n").unwrap();
    git(&f.app, &["add", "c"]);
    let why = view.write_back(false).unwrap_err();
    assert!(why.contains("changed it meanwhile"), "{why}");
    assert_eq!(git(&f.app, &["rev-parse", "main"]), main);
    assert_eq!(git(&f.app, &["diff", "--cached", "--name-only"]), "c");
    assert!(!f.app.join(".git/index.lock").exists());

    let view = open();
    let id = commit(&view);
    let index = std::fs::read(f.app.join(".git/index")).unwrap();
    let old = std::time::SystemTime::now() - std::time::Duration::from_secs(100);
    let a = std::fs::File::options()
        .write(true)
        .open(f.app.join("a"))
        .unwrap();
    a.set_modified(old).unwrap();
    git(&f.app, &["update-index", "--refresh"]);
    assert_ne!(std::fs::read(f.app.join(".git/index")).unwrap(), index);
    view.write_back(false).unwrap();
    assert_eq!(git(&f.app, &["rev-parse", "main"]), id.to_string());
    assert_eq!(git(&f.app, &["status", "--porcelain"]), "");
}

#[test]
fn a_file_git_stores_in_another_form_is_not_committed_as_it_is() {
    let f = folder();
    std::fs::write(f.app.join(".gitattributes"), "*.key filter=crypt\n").unwrap();
    git(&f.app, &["add", "."]);
    git(&f.app, &["commit", "-qm", "attributes"]);
    let start = Start::of(&f.app, &f.app).unwrap();
    std::fs::write(f.app.join("x.key"), "plain\n").unwrap();
    let why = f.take(&start, "refs/heads/work", true).unwrap_err();
    assert!(why.contains("x.key is stored through the git filter crypt"));
}

/// A relative `origin` is one of the user's folders, never one the sandbox has.
#[test]
fn a_relative_origin_is_noted_where_it_is() {
    let f = folder();
    let set = |url: &str| git(&f.app, &["remote", "set-url", "origin", url]);
    for at in [f.root.join("remote.git"), f.app.join("in.git")] {
        std::fs::create_dir(&at).unwrap();
        git(&at, &["init", "-q", "--bare"]);
    }
    let noted = |folder: &Path| Start::of(folder, &f.app).unwrap().origin_at;
    set("../remote.git");
    assert_eq!(noted(&f.app), Some(f.root.join("remote.git")));
    assert_eq!(noted(&f.root), None, "the sandbox has the folder around it");
    set("in.git");
    assert_eq!(noted(&f.app), None);
    // What is no such path stays as it is written.
    for url in [ORIGIN, "git@host:../remote.git", "gh/acme/app", "../none"] {
        set(url);
        assert_eq!(noted(&f.app), None, "{url}");
    }
    set(f.root.join("remote.git").to_str().unwrap());
    assert_eq!(noted(&f.app), None);
    assert!(is_relative_path(r"..\remote.git"));
    assert!(!is_relative_path(r"C:\repos\remote.git") && !is_relative_path("C:/x"));
}
