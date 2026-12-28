use std::path::{Path, PathBuf};

use super::*;
use crate::branch_changes::tests::{git, project, write};
use crate::pull_request::tests::{answers, target};
use crate::pull_request::{create, info, PrInfo, PrRequest, Tools};
use crate::repos::BranchTarget;

const URL: &str = "https://github.com/acme/app.git";

/// Where the agent works: a clone, or a folder of the user's.
struct Work {
    _keep: Box<dyn std::any::Any>,
    at: PathBuf,
    target: BranchTarget,
    bare: PathBuf,
}

fn both() -> Vec<Work> {
    let (t, source, clone, base) = project();
    let bare = t.path().join("bare.git");
    std::fs::create_dir(&bare).unwrap();
    git(&bare, &["init", "-q", "--bare"]);
    git(&source, &["remote", "add", "origin", URL]);
    let to = format!("url.{}.pushInsteadOf", bare.display());
    git(&source, &["config", &to, URL]);
    #[allow(unused_mut)]
    let mut all = vec![Work {
        target: target(&source, &clone, &base),
        at: clone,
        bare,
        _keep: Box::new(t),
    }];
    #[cfg(unix)]
    {
        let c = crate::folder_git::tests::Case::app();
        git(&c.folder, &["checkout", "-qb", "feature"]);
        all.push(Work {
            target: c.target(""),
            at: c.folder.clone(),
            bare: c.remote(""),
            _keep: Box::new(c),
        });
    }
    all
}

impl Work {
    fn info(&self) -> PrInfo {
        let info = info(&self.target, &Tools::default(), |_| None).unwrap();
        assert_eq!(info.problem, None);
        info
    }

    fn create(&self, req: &PrRequest) -> Result<(), ApiError> {
        create(&self.target, req, &Tools::default(), None, &|_| {}).map(drop)
    }

    fn pushed(&self) -> String {
        git(&self.bare, &["for-each-ref"])
    }

    fn commit(&self, message: &str) {
        git(&self.at, &["commit", "-qam", message]);
    }

    fn panel(&self) -> Vec<ChangedFile> {
        self.target.read().unwrap().1
    }
}

fn paths(files: &[ChangedFile]) -> Vec<&str> {
    files.iter().map(|f| f.path.as_str()).collect()
}

fn exclude(at: &Path, line: &str) {
    let file = at.join(".git/info/exclude");
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(file, format!("{line}\n")).unwrap();
}

#[test]
fn a_file_that_is_ignored_now_is_listed_when_a_commit_has_it() {
    for w in both() {
        write(&w.at, "secret.txt", "s\n");
        git(&w.at, &["add", "."]);
        w.commit("add");
        git(&w.at, &["rm", "-q", "--cached", "secret.txt"]);
        exclude(&w.at, "secret.txt");
        let review = w.info().review;
        assert_eq!(paths(&review.files), ["secret.txt"]);
        // Push alone shows no list: it is refused where the panel's lacks one.
        let panel = w.panel();
        if !paths(&panel).contains(&"secret.txt") {
            let e = review.is_shown_by(&panel).unwrap_err();
            assert!(e.message.contains("secret.txt"), "{}", e.message);
        }
    }
}

#[test]
fn a_file_that_a_later_commit_removes_is_named() {
    for w in both() {
        write(&w.at, "key.txt", "k\n");
        git(&w.at, &["add", "."]);
        w.commit("add");
        git(&w.at, &["rm", "-q", "key.txt"]);
        write(&w.at, "a.txt", "new\n");
        w.commit("remove");
        let review = w.info().review;
        assert_eq!(paths(&review.files), ["a.txt"]);
        assert_eq!(review.only_in_history, ["key.txt"]);
        let subjects: Vec<_> = review.commits.iter().map(|c| &*c.subject).collect();
        assert_eq!(subjects, ["add", "remove"]);
        assert_eq!(review.commit_count, 2);
        let e = review.is_shown_by(&w.panel()).unwrap_err();
        assert!(e.message.contains("key.txt"), "{}", e.message);
        review.is_shown_by(&review.files).unwrap_err();
    }
}

/// Git's own shortcut to the history is not believed.
#[test]
fn a_commit_graph_that_leaves_a_commit_out_hides_nothing() {
    for w in both() {
        for n in ["one", "two", "three", "four"] {
            write(&w.at, &format!("{n}.txt"), "x\n");
            git(&w.at, &["add", "."]);
            w.commit(n);
        }
        git(&w.at, &["commit-graph", "write", "--reachable"]);
        let id = |rev: &str| git(&w.at, &["rev-parse", rev]);
        let file = w.at.join(".git/objects/info/commit-graph");
        let mut g = std::fs::read(&file).unwrap();
        let chunk = |g: &[u8], name: &[u8]| {
            let at = 8
                + (0..g[6] as usize)
                    .find(|n| &g[8 + n * 12..][..4] == name)
                    .unwrap()
                    * 12;
            u64::from_be_bytes(g[at + 4..at + 12].try_into().unwrap()) as usize
        };
        let (ids, data) = (chunk(&g, b"OIDL"), chunk(&g, b"CDAT"));
        let count = (data - ids) / 20;
        let place = |id: &str| {
            let hex = |n: usize| -> String {
                g[ids + n * 20..][..20]
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect()
            };
            (0..count).find(|n| hex(*n) == id).unwrap()
        };
        // The third's parent: not the second, the first. (Git reads the commit it
        // starts from itself.)
        let (third, first) = (place(&id("HEAD~1")), place(&id("HEAD~3")));
        let parent = data + third * 36 + 20;
        g[parent..parent + 4].copy_from_slice(&(first as u32).to_be_bytes());
        let mut perm = std::fs::metadata(&file).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        perm.set_readonly(false);
        std::fs::set_permissions(&file, perm).unwrap();
        std::fs::write(&file, g).unwrap();
        let believed = git(&w.at, &["log", "--format=%s"]);
        assert!(!believed.contains("two"), "the test can't fail: {believed}");

        let (summary, ..) = w.target.read().unwrap();
        assert_eq!(summary.commits, 4, "the panel");
        assert_eq!(w.info().review.commit_count, 4);
    }
}

#[test]
fn commits_made_after_the_dialog_are_not_pushed() {
    for w in both() {
        write(&w.at, "a.txt", "one\n");
        w.commit("one");
        let req = answers(&w.info());
        write(&w.at, "a.txt", "two\n");
        w.commit("two");
        let e = w.create(&req).unwrap_err();
        assert!(
            e.message
                .contains("The branch has new commits. Look again."),
            "{}",
            e.message
        );
        assert_eq!(w.pushed(), "");
        w.create(&answers(&w.info())).unwrap();
        assert!(w.pushed().contains(&git(&w.at, &["rev-parse", "HEAD"])));
    }
}

#[test]
fn only_the_uncommitted_files_that_were_listed_are_committed() {
    for w in both() {
        write(&w.at, "b.txt", "b\n");
        let info = w.info();
        assert_eq!(info.review.uncommitted, ["b.txt"]);
        let is_clone = matches!(w.target.of, crate::repos::Of::Clone { .. });
        assert_eq!(info.commit_first, is_clone, "off in the user's folder");
        let mut req = answers(&info);
        req.commit_first = true;
        write(&w.at, "c.txt", "c\n");
        let before = git(&w.at, &["rev-parse", "HEAD"]);
        let e = w.create(&req).unwrap_err();
        assert!(e.message.contains("not the same any more"), "{}", e.message);
        assert_eq!(git(&w.at, &["rev-parse", "HEAD"]), before);
        assert_eq!(w.pushed(), "");
        std::fs::remove_file(w.at.join("c.txt")).unwrap();
        w.create(&req).unwrap();
        assert_eq!(git(&w.at, &["show", "--format=", "--name-only"]), "b.txt");
    }
}

/// Without *Commit … first* the files stay out, and are not waited for.
#[test]
fn uncommitted_files_that_are_left_out_may_change() {
    for w in both() {
        write(&w.at, "a.txt", "one\n");
        w.commit("one");
        write(&w.at, "b.txt", "b\n");
        let mut req = answers(&w.info());
        req.commit_first = false;
        write(&w.at, "c.txt", "c\n");
        w.create(&req).unwrap();
        assert_eq!(git(&w.at, &["status", "--porcelain"]), "?? b.txt\n?? c.txt");
    }
}

/// The user's own commits that are not on the default branch are in it too.
#[cfg(unix)]
#[test]
fn commits_from_before_the_sandbox_are_counted() {
    let c = crate::folder_git::tests::Case::new("app", |at| {
        let app = at.join("app");
        crate::repos::tests::repository(&app);
        git(&app, &["remote", "add", "origin", URL]);
        git(&app, &["checkout", "-qb", "feature"]);
        write(&app, "a.txt", "mine\n");
        git(&app, &["commit", "-qam", "mine"]);
    });
    c.remote("");
    write(&c.folder, "a.txt", "agent\n");
    git(&c.folder, &["commit", "-qam", "agent"]);
    let review = c.info("", None).review;
    assert_eq!((review.commit_count, review.earlier_commits), (2, 1));
}

/// The start of a folder's branch is what was noted, not what is in its place in
/// the folder now.
#[cfg(unix)]
#[test]
fn a_start_that_was_replaced_is_not_believed() {
    let c = crate::folder_git::tests::Case::app();
    c.remote("");
    let start = git(&c.folder, &["rev-parse", "HEAD"]);
    git(&c.folder, &["checkout", "-qb", "feature"]);
    write(&c.folder, "a.txt", "work\n");
    git(&c.folder, &["commit", "-qam", "work"]);
    // A commit on top of the branch, under the name of the start.
    let tree = git(&c.folder, &["rev-parse", "HEAD^{tree}"]);
    let made = git(&c.folder, &["commit-tree", &tree, "-p", "HEAD", "-m", "x"]);
    let file = |id: &str| c.folder.join(".git/objects").join(&id[..2]).join(&id[2..]);
    std::fs::remove_file(file(&start)).unwrap();
    std::fs::copy(file(&made), file(&start)).unwrap();
    let info = c.info("", None);
    assert!(info.problem.is_some(), "{:?}", info.review);
}

/// Push alone sends what was committed: a file that is otherwise on disk is
/// shown by the panel as it is there.
#[test]
fn push_alone_refuses_a_file_that_is_otherwise_on_disk() {
    for w in both() {
        write(&w.at, "a.txt", "committed\n");
        w.commit("one");
        write(&w.at, "a.txt", "on disk\n");
        let review = w.info().review;
        let e = review.is_shown_by(&w.panel()).unwrap_err();
        assert!(e.message.contains("as it was committed"), "{}", e.message);
    }
}

/// What is ticked to be committed is what was shown, content too.
#[test]
fn an_uncommitted_file_that_changed_is_not_committed() {
    for w in both() {
        write(&w.at, "b.txt", "shown\n");
        let mut req = answers(&w.info());
        req.commit_first = true;
        write(&w.at, "b.txt", "other\n");
        let e = w.create(&req).unwrap_err();
        assert!(e.message.contains("not the same any more"), "{}", e.message);
        assert_eq!(w.pushed(), "");
    }
}
