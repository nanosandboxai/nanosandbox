use super::*;
use crate::branch_changes::tests::{git, write};
use crate::repos::tests::{repository, Case};

fn refused(e: ApiError, code: ApiErrorCode) -> String {
    assert_eq!(e.code, code, "{}", e.message);
    e.message
}

fn listed(bar: &CommitBar) -> Vec<&str> {
    bar.files.iter().map(|f| &*f.path).collect()
}

fn paths(all: &[&str]) -> Vec<String> {
    all.iter().map(|p| p.to_string()).collect()
}

/// `git status --porcelain` in the clone, with the line endings its files
/// were checked out with. libgit2 made the clone and follows the machine's
/// system git config (Git for Windows sets `core.autocrlf = true`, so the
/// files are CRLF there), which the `git` of these tests otherwise ignores:
/// without it, every file the clone checked out would read as changed.
fn status(clone: &std::path::Path) -> String {
    let machine = std::process::Command::new("git")
        .args(["config", "--get", "core.autocrlf"])
        .current_dir(clone)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    let autocrlf = String::from_utf8_lossy(&machine.stdout).trim().to_string();
    let autocrlf = if autocrlf.is_empty() {
        "false".into()
    } else {
        autocrlf
    };
    let setting = format!("core.autocrlf={autocrlf}");
    git(clone, &["-c", &setting, "status", "--porcelain"])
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
    let status = status(&c.clone);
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
    assert_eq!(listed(bar), ["a.txt", "b.txt", "gone.txt"]);
    assert_eq!(bar.off, None);
    // Once committed, a file leaves the list (it stays a change of the branch).
    commit_in(&c.target("").unwrap(), &paths(&["a.txt", "gone.txt"]), "m").unwrap();
    let row = &c.changes()[0];
    assert_eq!(listed(row.commit.as_ref().unwrap()), ["b.txt"]);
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
    assert_eq!(status(&c.clone), "A  b.txt");
}

/// An empty global git config, and no system one: the machine's own names
/// have no say.
fn no_config(c: &Case) -> std::path::PathBuf {
    let empty = c.clone.parent().unwrap().join("empty.gitconfig");
    std::fs::write(&empty, "").unwrap();
    empty
}

#[test]
fn with_no_git_name_the_commit_is_the_apps() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\n");
    let t = c.target("").unwrap();
    let crate::repos::Of::Clone { source, .. } = &t.of else {
        panic!("a clone");
    };
    let global = no_config(&c);
    let who = crate::pull_request::identity_or(source, STAND_IN, Some(&global));
    assert_eq!((&*who.0, &*who.1), STAND_IN);
    commit_as(&t, &paths(&["a.txt"]), "m", &who).unwrap();
    assert_eq!(
        git(&c.clone, &["log", "-1", "--format=%an|%ae"]),
        "nanosandbox|nanosb@local"
    );
}

#[test]
fn a_git_name_of_the_user_is_the_commits() {
    let c = Case::new(repository);
    write(&c.clone, "a.txt", "new\n");
    let t = c.target("").unwrap();
    let crate::repos::Of::Clone { source, .. } = &t.of else {
        panic!("a clone");
    };
    // A global one, then the project's own over it.
    let global = no_config(&c);
    std::fs::write(
        &global,
        "[user]\n\tname = Glob\n\temail = glob@example.com\n",
    )
    .unwrap();
    let who = crate::pull_request::identity_or(source, STAND_IN, Some(&global));
    assert_eq!(who, ("Glob".to_string(), "glob@example.com".to_string()));
    git(source.path(), &["config", "user.name", "Ada"]);
    let who = crate::pull_request::identity_or(source, STAND_IN, Some(&global));
    assert_eq!(who, ("Ada".to_string(), "glob@example.com".to_string()));
    commit_as(&t, &paths(&["a.txt"]), "m", &who).unwrap();
    assert_eq!(
        git(&c.clone, &["log", "-1", "--format=%an|%ae"]),
        "Ada|glob@example.com"
    );
}

#[test]
fn a_staged_rename_is_committed_as_one() {
    let c = Case::new(repository);
    git(&c.clone, &["mv", "a.txt", "moved.txt"]);
    write(&c.clone, "other.txt", "staged\n");
    git(&c.clone, &["add", "other.txt"]);
    write(&c.clone, "gone.txt", "changed, not staged\n");
    let index_before = git(&c.clone, &["ls-files", "--stage"]);
    // The bar shows it as one row, from where it was.
    let row = &c.changes()[0];
    let bar = row.commit.as_ref().unwrap();
    let moved = bar.files.iter().find(|f| f.path == "moved.txt").unwrap();
    assert_eq!(moved.from.as_deref(), Some("a.txt"));
    assert!(!bar.files.iter().any(|f| f.path == "a.txt"));
    // Ticking where it went commits the rename.
    commit_in(&c.target("").unwrap(), &paths(&["moved.txt"]), "m").unwrap();
    let files = git(
        &c.clone,
        &["show", "--no-renames", "--name-status", "--format=", "HEAD"],
    );
    assert_eq!(files, "D\ta.txt\nA\tmoved.txt");
    assert_eq!(
        git(&c.clone, &["ls-tree", "--name-only", "HEAD"]),
        "gone.txt\nmoved.txt"
    );
    // The agent's index is as it was: other.txt still staged, gone.txt not.
    assert_eq!(git(&c.clone, &["ls-files", "--stage"]), index_before);
    assert_eq!(
        status(&c.clone),
        // (Trimmed: " M gone.txt".)
        "M gone.txt\nA  other.txt"
    );
}

#[test]
fn a_staged_copy_keeps_its_source() {
    let porcelain = "C  b.txt\0a.txt\0R  c.txt\0d.txt\0";
    let got = crate::commands::workspace::parse_porcelain_moves(porcelain);
    let got: Vec<_> = got
        .iter()
        .map(|(f, from)| (&*f.path, from.as_deref()))
        .collect();
    assert_eq!(got, [("b.txt", None), ("c.txt", Some("d.txt"))]);
}
