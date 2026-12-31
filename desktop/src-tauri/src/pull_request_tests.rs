use super::*;
use crate::branch_changes::tests::{git, own, project, write};

/// The dialog's answers when nothing in it is changed.
pub(crate) fn answers(info: &PrInfo) -> PrRequest {
    PrRequest {
        title: info.title.clone(),
        body: info.body.clone(),
        base: info.base_name.clone(),
        draft: false,
        commit_first: info.commit_first,
        branch: info.branch.clone(),
        head: info.review.head.clone(),
        uncommitted_state: info.review.uncommitted_state.clone(),
        new_branch: info.new_branch.clone(),
        confirmed: info.confirm.clone(),
    }
}

/// `url`, for a push of `source`, is a new bare repository at `bare`.
fn pushes_to(source: &Path, bare: &Path, url: &str) {
    std::fs::create_dir(bare).unwrap();
    git(bare, &["init", "-q", "--bare"]);
    let to = format!("url.{}.pushInsteadOf", bare.display());
    git(source, &["config", &to, url]);
}

fn ask(t: &BranchTarget) -> PrInfo {
    info(t, &Tools::default(), |_| None).unwrap()
}

pub(crate) fn target(source: &Path, clone: &Path, base: &str) -> BranchTarget {
    BranchTarget {
        sandbox: "sb".into(),
        repo: String::new(),
        name: "app".into(),
        place: clone.into(),
        of: Of::Clone {
            started: String::new(),
            base: base.into(),
            source: own(source),
            branch: "nanosb/x".into(),
            review_ref: None,
            copy: clone.with_file_name("copy.git"),
            desktop: clone.with_file_name("desktop"),
        },
    }
}

#[test]
fn an_address_is_what_the_settings_have_stand_for_it() {
    let set = "a.b\nx\0url./long/.insteadof\nhttps://h/a/\0url./short/.insteadof\nhttps://h/\0url./push/.pushinsteadof\nhttps://h/\0";
    assert_eq!(instead_of(set, "https://h/a/b"), ["/long/b", "/push/a/b"]);
    assert!(instead_of(set, "https://g/a").is_empty());
}

#[test]
fn the_gh_account_is_read_from_its_status() {
    let new = "github.com\n  ✓ Logged in to github.com account octo-cat (keyring)\n";
    let old = "github.com\n  ✓ Logged in to github.com as octocat (oauth_token)\n";
    assert_eq!(gh_account_in(new).as_deref(), Some("octo-cat"));
    assert_eq!(gh_account_in(old).as_deref(), Some("octocat"));
    assert_eq!(
        gh_account_in("You are not logged into any GitHub hosts."),
        None
    );
}

#[test]
fn github_remotes_are_read_in_every_form() {
    for url in [
        "https://github.com/acme/app.git",
        "https://github.com/acme/app",
        "git@github.com:acme/app.git",
        "ssh://git@github.com/acme/app.git",
    ] {
        assert_eq!(
            github_slug(url),
            Some(("acme".into(), "app".into())),
            "{url}"
        );
    }
    assert_eq!(github_slug("https://gitlab.com/acme/app.git"), None);
    assert_eq!(github_slug("https://github.com/acme"), None);
    assert_eq!(github_slug("https://github.com/acme/app/extra"), None);
    assert_eq!(
        compare_url("acme/app", "main", "nanosb/x"),
        "https://github.com/acme/app/compare/main...nanosb/x?expand=1"
    );
}

#[test]
fn the_dialog_takes_its_title_body_and_bases_from_the_repo() {
    let (t, source, clone, base) = project();
    git(&source, &["branch", "release"]);
    git(&source, &["branch", "nanosb/other"]);
    write(&clone, "a.txt", "new\n");
    git(&clone, &["commit", "-qam", "Retry the connect"]);
    write(&clone, "a.txt", "newer\n");
    git(&clone, &["commit", "-qam", "Add retry tests"]);
    let url = "https://github.com/acme/app.git";
    git(&source, &["remote", "add", "origin", url]);
    pushes_to(&source, &t.path().join("bare.git"), url);
    let i = ask(&target(&source, &clone, &base));
    assert_eq!(i.problem, None);
    assert_eq!(i.title, "Retry the connect");
    assert_eq!(i.body, "- Retry the connect\n- Add retry tests");
    assert_eq!(i.bases, vec!["main", "release"]);
    assert_eq!(i.base_name, "main");
    assert!(!i.gh && i.commit_first);
    git(&source, &["remote", "remove", "origin"]);
    let i = ask(&target(&source, &clone, &base));
    assert_eq!(i.problem.as_deref(), Some(NO_ORIGIN));
    git(
        &source,
        &["remote", "add", "origin", "https://gitlab.com/acme/app.git"],
    );
    let i = ask(&target(&source, &clone, &base));
    assert_eq!(i.problem.as_deref(), Some(NOT_GITHUB));
}

#[test]
fn a_branch_is_pushed_to_any_remote_and_only_a_pull_request_needs_github() {
    let (t, source, clone, base) = project();
    let url = "https://gitlab.com/acme/app.git";
    git(&source, &["remote", "add", "origin", url]);
    let bare = t.path().join("bare.git");
    pushes_to(&source, &bare, url);
    write(&clone, "a.txt", "new\n");
    git(&clone, &["commit", "-qam", "edit"]);
    let t = target(&source, &clone, &base);
    let shown = ask(&t);
    let what = Push {
        shown: "nanosb/x",
        head: &shown.review.head,
        new_branch: None,
        commit: None,
        confirmed: &shown.confirm,
    };
    let (done, _) = push(&t, what, &Tools::default(), None).unwrap();
    assert_eq!((&*done.branch, &*done.slug), ("nanosb/x", ""));
    assert_eq!(
        git(&bare, &["rev-parse", "refs/heads/nanosb/x"]),
        shown.review.head
    );
    let e = create(&t, &answers(&shown), &Tools::default(), None, &|_| {}).unwrap_err();
    assert_eq!(e.message, NOT_GITHUB);
}

#[test]
fn without_gh_create_commits_moves_and_pushes_the_branch_and_answers_the_compare_page() {
    let (t, source, clone, base) = project();
    let bare = t.path().join("origin.git");
    git(t.path(), &["init", "-q", "--bare", bare.to_str().unwrap()]);
    // origin reads as GitHub; pushes go to the local bare repo.
    git(
        &source,
        &["remote", "add", "origin", "https://github.com/acme/app.git"],
    );
    git(
        &source,
        &[
            "config",
            &format!("url.{}.pushInsteadOf", bare.display()),
            "https://github.com/acme/app.git",
        ],
    );
    git(&source, &["config", "user.name", "Dev"]);
    git(&source, &["config", "user.email", "dev@example.com"]);
    write(&clone, "new.txt", "hello\n");
    let t = target(&source, &clone, &base);
    let shown = ask(&t);
    assert_eq!(shown.commit_as, "Dev <dev@example.com>");
    let req = PrRequest {
        title: "Say hello".into(),
        ..answers(&shown)
    };
    let r = create(&t, &req, &Tools::default(), None, &|_| {}).unwrap();
    assert!(!r.created);
    assert_eq!(
        r.url,
        "https://github.com/acme/app/compare/main...nanosb/x?expand=1"
    );
    assert_eq!(
        git(&clone, &["status", "--porcelain"]),
        "",
        "committed first"
    );
    assert_eq!(
        git(&clone, &["log", "-1", "--format=%s|%an"]),
        "Say hello|Dev"
    );
    let head = git(&clone, &["rev-parse", "HEAD"]);
    assert_eq!(git(&source, &["rev-parse", "refs/heads/nanosb/x"]), head);
    assert_eq!(git(&bare, &["rev-parse", "refs/heads/nanosb/x"]), head);
}

/// A branch of the user's of that name is only moved forward, and never the
/// one that is checked out.
#[test]
fn the_users_own_branch_is_only_moved_forward() {
    let (_t, source, clone, base) = project();
    let remote = source.with_file_name("remote.git");
    std::fs::create_dir(&remote).unwrap();
    git(&remote, &["init", "-q", "--bare"]);
    let url = "https://github.com/acme/app.git";
    git(&source, &["remote", "add", "origin", url]);
    git(
        &source,
        &[
            "config",
            &format!("url.{}.pushInsteadOf", remote.display()),
            url,
        ],
    );
    git(&source, &["branch", "-f", "nanosb/x", "main"]);
    git(&source, &["checkout", "-q", "nanosb/x"]);
    write(&clone, "new.txt", "n\n");
    let t = target(&source, &clone, &base);
    let req = answers(&ask(&t));
    let go = || create(&t, &req, &Tools::default(), None, &|_| {});
    let e = go().unwrap_err();
    assert!(
        e.message.contains("is checked out in the project"),
        "{}",
        e.message
    );
    write(&source, "users.txt", "u\n");
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "user's"]);
    git(&source, &["checkout", "-q", "main"]);
    let theirs = git(&source, &["rev-parse", "nanosb/x"]);
    let e = go().unwrap_err();
    assert!(
        e.message.contains("work this sandbox does not have"),
        "{}",
        e.message
    );
    assert_eq!(git(&source, &["rev-parse", "nanosb/x"]), theirs);
    git(&source, &["branch", "-f", "nanosb/x", "main"]);
    go().unwrap();
    git(&source, &["cat-file", "-e", "nanosb/x:new.txt"]);
}

#[test]
fn a_blank_title_or_bad_base_is_refused_before_anything_runs() {
    let (_t, source, clone, base) = project();
    let t = target(&source, &clone, &base);
    let mut req = PrRequest {
        title: " ".into(),
        ..answers(&ask(&t))
    };
    let go = |req: &PrRequest| create(&t, req, &Tools::default(), None, &|_| {}).unwrap_err();
    assert!(go(&req).message.contains("Title"));
    req.title = "x".into();
    req.base = "-bad".into();
    assert!(go(&req).message.contains("Not a valid branch name"));
}

/// A clone whose branch has the name of the remote's default one, or of one that
/// is there.
#[test]
fn a_clones_branch_is_not_the_remotes_own() {
    let (t, source, clone, base) = project();
    let bare = t.path().join("bare.git");
    let url = "https://github.com/acme/app.git";
    git(&source, &["remote", "add", "origin", url]);
    pushes_to(&source, &bare, url);
    let from = source.display().to_string();
    git(&bare, &["fetch", "-q", &from, "main:refs/heads/nanosb/x"]);
    write(&clone, "a.txt", "work\n");
    git(&clone, &["commit", "-qam", "work"]);
    let t = target(&source, &clone, &base);
    let mut req = answers(&ask(&t));
    let kinds: Vec<_> = req.confirmed.iter().map(|d| d.kind).collect();
    assert_eq!(kinds, [DoubtKind::BranchExists]);
    let go = |req: &PrRequest| create(&t, req, &Tools::default(), None, &|_| {});
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/nanosb/x"]);
    let e = go(&req).unwrap_err();
    assert!(e.message.contains("is the default branch"), "{}", e.message);
    git(&bare, &["symbolic-ref", "HEAD", "refs/heads/main"]);
    let yes = std::mem::take(&mut req.confirmed);
    assert!(go(&req).unwrap_err().message.contains("confirmed first"));
    req.confirmed = yes;
    go(&req).unwrap();
}

/// A clone of a repository in a folder that a sandbox worked in directly: its
/// settings and hooks may be that agent's.
#[cfg(unix)]
#[test]
fn a_clone_of_a_folder_that_had_a_sandbox_is_asked_about() {
    let (t, source, clone, base) = project();
    let url = "https://github.com/acme/app.git";
    git(&source, &["remote", "add", "origin", url]);
    // Not in that folder: a push to it would be refused.
    let far = tempfile::tempdir().unwrap();
    pushes_to(&source, &far.path().join("bare.git"), url);
    let target = target(&source, &clone, &base);
    assert_eq!(ask(&target).confirm, []);
    let Of::Clone { desktop, .. } = &target.of else {
        panic!("a clone")
    };
    let sandboxes = t.path().join("sandboxes");
    crate::folder_git::note(desktop, &sandboxes, "folder", t.path(), false);
    let info = ask(&target);
    let kinds: Vec<_> = info.confirm.iter().map(|d| d.kind).collect();
    assert_eq!(kinds, [DoubtKind::FolderHadSandbox]);
    let go = |req: &PrRequest| create(&target, req, &Tools::default(), None, &|_| {});
    let mut req = answers(&info);
    let yes = std::mem::take(&mut req.confirmed);
    assert!(go(&req).unwrap_err().message.contains("confirmed first"));
    req.confirmed = yes;
    go(&req).unwrap();
}
