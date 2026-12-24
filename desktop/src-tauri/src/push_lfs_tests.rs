//! Files in Git LFS are on the remote before their branch is, and go to the
//! user's own server only. With the real git-lfs where there is one (`SKIPPED`
//! else), and with a stand-in.
use std::os::unix::fs::PermissionsExt;

use super::*;
use crate::branch_changes::tests::{git, own, project, write};

const POINTER: &str = "version https://git-lfs.github.com/spec/v1\noid sha256:2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824\nsize 5\n";
const OID: &str = "2c/f2/2cf24dba5fb0a30e26e83b2ac5b9e29e1b161e5c1fa7425e73043362938b9824";
const BRANCH: &str = "refs/heads/nanosb/x";

fn bare(at: &Path) -> String {
    std::fs::create_dir(at).unwrap();
    git(at, &["init", "-q", "--bare"]);
    format!("file://{}", at.display())
}

/// Commit a pointer in `repo`, and a `.lfsconfig` that names `server`.
fn commit(repo: &Path, server: &str) {
    write(repo, "big.bin", POINTER);
    write(repo, ".lfsconfig", &format!("[lfs]\n\turl = {server}\n"));
    git(repo, &["add", "-A"]);
    git(repo, &["commit", "-qm", "big"]);
}

/// The clone's branch, as a save brings it.
fn bring(clone: &Path, source: &Path) {
    let spec = "+nanosb/x:nanosb/x";
    git(source, &["fetch", "-q", clone.to_str().unwrap(), spec]);
}

/// Its content, where a save puts it.
fn content(git_dir: &Path) {
    write(&git_dir.join("lfs/objects"), OID, "hello");
}

fn has(repo: &Path) -> bool {
    repo.join("lfs/objects").join(OID).is_file()
}

fn real() -> Option<Tools> {
    let tools = Tools::find();
    if tools.lfs.is_none() {
        eprintln!("SKIPPED: no git-lfs");
        return None;
    }
    Some(tools)
}

#[test]
fn the_content_goes_to_the_projects_remote_and_not_where_the_branch_says() {
    let Some(tools) = real() else { return };
    let (t, source, clone, base) = project();
    let remote = t.path().join("remote.git");
    let elsewhere = t.path().join("elsewhere.git");
    let url = bare(&remote);
    let other = bare(&elsewhere);
    git(&source, &["remote", "add", "origin", &url]);
    commit(&clone, &other);
    bring(&clone, &source);
    content(&source.join(".git"));
    push_lfs(&own(&source), BRANCH, &base, &tools).unwrap();
    assert!(has(&remote) && !has(&elsewhere));
    // The user's own names their server.
    write(&source, ".lfsconfig", &format!("[lfs]\n\turl = {other}\n"));
    push_lfs(&own(&source), BRANCH, &base, &tools).unwrap();
    assert!(has(&elsewhere), "the test can't fail");
}

#[test]
fn the_apps_own_repository_reads_no_settings_from_the_branch() {
    let Some(tools) = real() else { return };
    let (t, _source, clone, base) = project();
    let remote = t.path().join("remote.git");
    let elsewhere = t.path().join("elsewhere.git");
    let url = bare(&remote);
    let other = bare(&elsewhere);
    commit(&clone, &other);
    // Whatever name the branch has: also git's default ones.
    let at = |name: &str| t.path().join(format!("own-{name}.git"));
    for name in ["master", "main", "work"] {
        let path = at(name);
        let own = UserRepo::of_the_app(&path, &url, &[], None).unwrap();
        let spec = format!("nanosb/x:refs/heads/{name}");
        git(&path, &["fetch", "-q", clone.to_str().unwrap(), &spec]);
        content(&path);
        push_lfs(&own, &format!("refs/heads/{name}"), &base, &tools).unwrap();
        assert!(has(&remote) && !has(&elsewhere), "{name}");
        std::fs::remove_dir_all(remote.join("lfs")).unwrap();
    }
    // What was noted before the sandbox is obeyed.
    let noted = [("lfs.url".to_string(), other)];
    let own = UserRepo::of_the_app(&at("master"), &url, &noted, None).unwrap();
    push_lfs(&own, "refs/heads/master", &base, &tools).unwrap();
    assert!(has(&elsewhere) && !has(&remote));
}

#[test]
fn a_content_that_is_missing_stops_the_push() {
    let Some(tools) = real() else { return };
    let (t, source, clone, base) = project();
    let url = bare(&t.path().join("remote.git"));
    git(&source, &["remote", "add", "origin", &url]);
    commit(&clone, "x");
    bring(&clone, &source);
    let e = push_lfs(&own(&source), BRANCH, &base, &tools).unwrap_err();
    assert!(e.message.contains("git lfs push failed"), "{}", e.message);
}

/// A project whose pushes to GitHub go to a bare repository, and a `git-lfs`
/// that notes how it is called.
struct Stub {
    tmp: tempfile::TempDir,
    target: BranchTarget,
    source: PathBuf,
    clone: PathBuf,
    remote: PathBuf,
    calls: PathBuf,
    /// What was pushed last.
    last: std::cell::RefCell<Option<Pushed>>,
}

impl Stub {
    fn new() -> Self {
        let (tmp, source, clone, base) = project();
        let remote = tmp.path().join("remote.git");
        bare(&remote);
        let url = "https://github.com/acme/app.git";
        git(&source, &["remote", "add", "origin", url]);
        let to = format!("url.{}.pushInsteadOf", remote.display());
        git(&source, &["config", &to, url]);
        Self {
            target: tests::target(&source, &clone, &base),
            calls: tmp.path().join("calls"),
            tmp,
            source,
            clone,
            remote,
            last: Default::default(),
        }
    }

    /// A short `PATH` like the Dock's, with git and never a git-lfs: a folder
    /// of its own holding only a link to git (`/usr/bin` has the real
    /// git-lfs on machines that installed it, CI runners among them).
    fn short_path(&self) -> OsString {
        let folder = self.tmp.path().join("short-bin");
        if !folder.exists() {
            std::fs::create_dir(&folder).unwrap();
            let path = std::env::var_os("PATH").unwrap_or_default();
            let git = std::env::split_paths(&path)
                .map(|d| d.join("git"))
                .find(|p| p.is_file())
                .expect("git on PATH");
            std::os::unix::fs::symlink(git, folder.join("git")).unwrap();
        }
        folder.into_os_string()
    }

    /// Found in a folder that is not on the short `PATH`.
    fn tools(&self, then: &str) -> Tools {
        let folder = self.tmp.path().join("homebrew/bin");
        script(
            &folder.join("git-lfs"),
            &format!(
                "echo \"$GIT_TERMINAL_PROMPT $1 $2 $3 $(git -C '{}' for-each-ref)\" >> '{}'\n{then}",
                self.remote.display(),
                self.calls.display()
            ),
        );
        let tools = Tools::among(Some(self.short_path()), &[folder]);
        assert!(tools.lfs.is_some());
        tools
    }

    fn push(&self, tools: &Tools) -> Result<(), ApiError> {
        let what = Push {
            shown: "nanosb/x",
            head: &git(&self.clone, &["rev-parse", "HEAD"]),
            new_branch: None,
            commit: None,
            confirmed: &[],
        };
        let last = self.last.borrow().clone();
        let (done, _) = push(&self.target, what, tools, last.as_ref())?;
        self.last.replace(Some(done));
        Ok(())
    }

    fn pushed(&self) -> String {
        git(&self.remote, &["for-each-ref", "--format=%(objectname)"])
    }

    fn calls(&self) -> String {
        let said = std::fs::read_to_string(&self.calls).unwrap_or_default();
        let _ = std::fs::remove_file(&self.calls);
        said
    }
}

fn script(at: &Path, text: &str) {
    std::fs::create_dir_all(at.parent().unwrap()).unwrap();
    std::fs::write(at, format!("#!/bin/sh\n{text}\n")).unwrap();
    std::fs::set_permissions(at, std::fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn git_lfs_runs_before_the_push_and_only_when_it_is_needed() {
    let s = Stub::new();
    write(&s.clone, "a.txt", "new\n");
    git(&s.clone, &["commit", "-qam", "no lfs"]);
    s.push(&Tools::default()).unwrap();
    s.push(&s.tools("")).unwrap();
    assert_eq!(s.calls(), "", "nothing in Git LFS");
    let before = s.pushed();

    commit(&s.clone, "https://elsewhere.example");
    let e = s.push(&Tools::default()).unwrap_err();
    assert_eq!(e.message, NO_LFS);
    let e = s.push(&s.tools("echo no server >&2; exit 2")).unwrap_err();
    assert_eq!(e.message, "git lfs push failed: no server");
    assert_eq!(s.pushed(), before, "not pushed");
    s.calls();
    s.push(&s.tools("")).unwrap();
    let want = format!("0 push origin {BRANCH} {before} commit\t{BRANCH}\n");
    assert_eq!(s.calls(), want, "the branch was still where it was");
    assert_ne!(s.pushed(), before);

    let shown = info(&s.target, &Tools::default(), |_| None).unwrap();
    assert!(shown.lfsconfig, "the dialog says so");
}

/// The project's own hook, as `git lfs install` writes it, finds git-lfs too
/// when the app has the short `PATH` of the Dock.
#[test]
fn the_projects_hook_finds_git_lfs() {
    let s = Stub::new();
    script(
        &s.source.join(".git/hooks/pre-push"),
        "command -v git-lfs >/dev/null || { echo 'git-lfs was not found' >&2; exit 2; }\ngit lfs pre-push \"$@\"",
    );
    commit(&s.clone, "x");
    let mut tools = s.tools("");
    s.push(&tools).unwrap();
    let calls = s.calls();
    let first: Vec<_> = calls.lines().map(|l| l.split(' ').nth(1)).collect();
    assert_eq!(first, [Some("push"), Some("pre-push")], "{calls}");
    // Which it does not without that folder.
    write(&s.clone, "a.txt", "more\n");
    git(&s.clone, &["commit", "-qam", "more"]);
    tools.path = Some(s.short_path());
    let e = s.push(&tools).unwrap_err();
    assert!(e.message.contains("was not found"), "{}", e.message);
}

/// Of a folder: what the user had set and committed before the sandbox.
#[test]
fn a_folders_server_is_noted_at_the_start() {
    let tmp = tempfile::tempdir().unwrap();
    let app = tmp.path().join("app");
    std::fs::create_dir(&app).unwrap();
    git(&app, &["init", "-q", "-b", "main"]);
    commit(&app, "https://mine.example/lfs");
    let start = || sandbox::folder_repo::Start::of(&app, &app).unwrap().lfs;
    let one = |url: &str| vec![("lfs.url".to_string(), url.to_string())];
    write(&app, ".lfsconfig", "[lfs]\n\turl = https://not.committed\n");
    assert_eq!(start(), one("https://mine.example/lfs"));
    git(&app, &["config", "lfs.url", "https://set.example"]);
    assert_eq!(start(), one("https://set.example"));
}
