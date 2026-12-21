use super::*;
use crate::branch_changes::tests::{git, own, project, write};

pub(super) fn target(source: &Path, clone: &Path, base: &str) -> BranchTarget {
    BranchTarget {
        sandbox: "sb".into(),
        repo: String::new(),
        name: "app".into(),
        place: clone.into(),
        of: Of::Clone {
            base: base.into(),
            source: own(source),
            branch: "nanosb/x".into(),
            review_ref: None,
        },
    }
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
    let (_t, source, clone, base) = project();
    git(&source, &["branch", "release"]);
    git(&source, &["branch", "nanosb/other"]);
    write(&clone, "a.txt", "new\n");
    git(&clone, &["commit", "-qam", "Retry the connect"]);
    write(&clone, "a.txt", "newer\n");
    git(&clone, &["commit", "-qam", "Add retry tests"]);
    let i = info(&target(&source, &clone, &base), 0, &[], None, |_| None).unwrap();
    assert_eq!(i.title, "Retry the connect");
    assert_eq!(i.body, "- Retry the connect\n- Add retry tests");
    assert_eq!(i.bases, vec!["main", "release"]);
    assert_eq!(i.base_name, "main");
    assert!(!i.gh);
    assert_eq!(
        i.problem.as_deref(),
        Some("The project's repo has no origin remote to push to.")
    );
    git(
        &source,
        &["remote", "add", "origin", "https://gitlab.com/acme/app.git"],
    );
    let i = info(&target(&source, &clone, &base), 0, &[], None, |_| None).unwrap();
    assert_eq!(
        i.problem.as_deref(),
        Some("The project's origin remote is not on GitHub.")
    );
}

#[test]
fn without_gh_create_commits_moves_and_pushes_the_branch_and_answers_the_compare_page() {
    let (t, source, clone, _base) = project();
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
    let req = PrRequest {
        title: "Say hello".into(),
        body: String::new(),
        base: "main".into(),
        draft: false,
        commit_first: true,
        branch: "nanosb/x".into(),
        new_branch: None,
    };
    let r = create(
        &target(&source, &clone, ""),
        1,
        &req,
        &Tools::default(),
        None,
        &|_| {},
    )
    .unwrap();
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
    let (_t, source, clone, _base) = project();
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
    let req = PrRequest {
        title: "T".into(),
        body: String::new(),
        base: "main".into(),
        draft: false,
        commit_first: true,
        branch: "nanosb/x".into(),
        new_branch: None,
    };
    let go = || {
        create(
            &target(&source, &clone, ""),
            1,
            &req,
            &Tools::default(),
            None,
            &|_| {},
        )
    };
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
    let (_t, source, clone, _base) = project();
    let mut req = PrRequest {
        title: " ".into(),
        body: String::new(),
        base: "main".into(),
        draft: false,
        commit_first: false,
        branch: "nanosb/x".into(),
        new_branch: None,
    };
    assert!(create(
        &target(&source, &clone, ""),
        0,
        &req,
        &Tools::default(),
        None,
        &|_| {}
    )
    .unwrap_err()
    .message
    .contains("Title"));
    req.title = "x".into();
    req.base = "-bad".into();
    assert!(create(
        &target(&source, &clone, ""),
        0,
        &req,
        &Tools::default(),
        None,
        &|_| {}
    )
    .is_err());
}
