use super::*;
use crate::branch_changes::tests::{git, write};
use crate::repos::tests::{repository, Case};

fn refused(e: ApiError, code: ApiErrorCode) -> String {
    assert_eq!(e.code, code, "{}", e.message);
    e.message
}

fn paths(all: &[&str]) -> Vec<String> {
    all.iter().map(|p| p.to_string()).collect()
}

#[test]
fn commits_only_the_ticked_files() {
    let c = Case::new(|all| {
        repository(all);
        git(all, &["config", "user.name", "Ada"]);
        git(all, &["config", "user.email", "ada@example.com"]);
    });
    write(&c.clone, "a.txt", "new\nsame\n");
    write(&c.clone, "b.txt", "agent's\n");
    let t = c.target("").unwrap();
    let done = commit_in(&t, &paths(&["a.txt"]), "Change a").unwrap();
    assert_eq!(git(&c.clone, &["rev-parse", "HEAD"]), done.commit);
    assert_eq!(git(&c.clone, &["show", "HEAD:a.txt"]), "new\nsame");
    assert_eq!(
        git(&c.clone, &["log", "-1", "--format=%s|%an|%ae"]),
        "Change a|Ada|ada@example.com"
    );
    let status = git(&c.clone, &["status", "--porcelain"]);
    assert_eq!(status, "?? b.txt", "b stays uncommitted");
    // Its branch is still the clone's.
    assert_eq!(git(&c.clone, &["branch", "--show-current"]), "nanosb/x");
}

#[test]
fn an_empty_message_or_no_file_is_refused() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\n");
    let t = c.target("").unwrap();
    let e = commit_in(&t, &paths(&["a.txt"]), "  \n").unwrap_err();
    assert_eq!(refused(e, ApiErrorCode::InvalidInput), NO_MESSAGE);
    let e = commit_in(&t, &[], "m").unwrap_err();
    assert_eq!(refused(e, ApiErrorCode::InvalidInput), NO_FILES);
    assert_eq!(git(&c.clone, &["rev-list", "--count", "HEAD"]), "1");
}

#[test]
fn an_unchanged_file_is_nothing_to_commit() {
    let c = Case::new(repository);
    let t = c.target("").unwrap();
    let e = commit_in(&t, &paths(&["a.txt"]), "m").unwrap_err();
    assert_eq!(refused(e, ApiErrorCode::InvalidInput), NOTHING);
}

#[test]
fn a_clone_in_the_middle_of_a_merge_is_refused() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\n");
    let head = git(&c.clone, &["rev-parse", "HEAD"]);
    std::fs::write(c.clone.join(".git/MERGE_HEAD"), format!("{head}\n")).unwrap();
    let t = c.target("").unwrap();
    let e = commit_in(&t, &paths(&["a.txt"]), "m").unwrap_err();
    let why = refused(e, ApiErrorCode::Conflict);
    assert!(why.contains("in the middle of a merge"), "{why}");
    assert_eq!(git(&c.clone, &["rev-list", "--count", "HEAD"]), "1");
    // The panel says so before Commit is pressed.
    let row = &c.changes()[0];
    let bar = row
        .commit
        .as_ref()
        .expect("a clone's repository can commit");
    assert!(bar
        .off
        .as_deref()
        .unwrap_or("")
        .contains("in the middle of a merge"));
}

#[test]
fn the_users_own_repository_is_refused() {
    let c = crate::folder_git::tests::Case::app();
    write(&c.folder, "a.txt", "new\n");
    let t = c.target("");
    let e = commit_in(&t, &paths(&["a.txt"]), "m").unwrap_err();
    assert_eq!(refused(e, ApiErrorCode::InvalidInput), OWN_REPO);
    assert_eq!(git(&c.folder, &["rev-list", "--count", "HEAD"]), "1");
}

#[test]
fn a_path_outside_the_repository_is_refused() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\n");
    let t = c.target("").unwrap();
    for bad in ["../x", "/etc/hosts", ".git/config", "a/../../x", ""] {
        let e = commit_in(&t, &paths(&["a.txt", bad]), "m").unwrap_err();
        refused(e, ApiErrorCode::InvalidInput);
    }
    assert_eq!(git(&c.clone, &["rev-list", "--count", "HEAD"]), "1");
}

#[test]
fn the_row_lists_what_is_not_committed() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\nsame\n");
    write(&c.clone, "b.txt", "b\n");
    std::fs::remove_file(c.clone.join("gone.txt")).unwrap();
    let row = &c.changes()[0];
    let bar = row
        .commit
        .as_ref()
        .expect("a clone's repository can commit");
    assert_eq!(bar.paths, paths(&["a.txt", "b.txt", "gone.txt"]));
    assert_eq!(bar.off, None);
    // Once committed, a file leaves the list (it stays a change of the branch).
    commit_in(&c.target("").unwrap(), &paths(&["a.txt", "gone.txt"]), "m").unwrap();
    let row = &c.changes()[0];
    assert_eq!(row.commit.as_ref().unwrap().paths, paths(&["b.txt"]));
    assert!(row.files.iter().any(|f| f.path == "a.txt"));
}

#[test]
fn a_folder_repository_offers_no_commit() {
    let c = crate::folder_git::tests::Case::app();
    write(&c.folder, "a.txt", "new\n");
    let rows = c.changes();
    assert!(!rows.is_empty());
    assert!(rows.iter().all(|r| r.commit.is_none()));
}

#[test]
fn a_file_the_agent_staged_but_not_ticked_is_not_committed() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\nsame\n");
    write(&c.clone, "b.txt", "staged\n");
    git(&c.clone, &["add", "b.txt"]);
    let t = c.target("").unwrap();
    commit_in(&t, &paths(&["a.txt"]), "m").unwrap();
    let files = git(&c.clone, &["show", "--name-only", "--format=", "HEAD"]);
    assert_eq!(files, "a.txt");
    // The agent's index still has b staged.
    assert_eq!(git(&c.clone, &["status", "--porcelain"]), "A  b.txt");
}

#[test]
fn with_no_git_name_the_commit_is_the_apps() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\n");
    let t = c.target("").unwrap();
    let crate::repos::Of::Clone { source, .. } = &t.of else {
        panic!("a clone");
    };
    // The project names nobody: a global name if the HOME has one (CI's
    // fresh HOME has none), else the app's.
    let (name, email) = crate::pull_request::identity_or(source, STAND_IN);
    if std::env::var_os("HOME").is_some_and(|h| !h.as_os_str().is_empty()) {
        let global = std::path::Path::new(&std::env::var_os("HOME").unwrap()).join(".gitconfig");
        if !global.exists() {
            assert_eq!((&*name, &*email), STAND_IN);
        }
    }
    commit_in(&t, &paths(&["a.txt"]), "m").unwrap();
    assert_eq!(
        git(&c.clone, &["log", "-1", "--format=%an|%ae"]),
        format!("{name}|{email}")
    );
}
