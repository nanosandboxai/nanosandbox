use super::*;
use crate::branch_changes::tests::{at, git, project, write};

fn kinds(c: &FileContent) -> Vec<(&str, &str)> {
    match c {
        FileContent::Text { lines, .. } => lines.iter().map(|l| (&*l.kind, &*l.text)).collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_file_has_the_commits_that_touched_it_newest_first() {
    let (_t, _source, clone, base) = project();
    write(&clone, "b.txt", "other\n");
    git(&clone, &["add", "-A"]);
    git(&clone, &["commit", "-q", "-m", "Another file"]);
    write(&clone, "a.txt", "new\nsame\n");
    git(&clone, &["commit", "-qam", "Change a\n\nWith a body"]);
    let repo = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let h = list(At::Clone(&repo), "HEAD", "a.txt").unwrap();
    let titles: Vec<_> = h.commits.iter().map(|c| c.title.as_str()).collect();
    assert_eq!(titles, ["Change a", "start"]);
    assert_eq!((h.commits[0].author.as_str(), h.more), ("T", false));
    assert!(h.commits[0].at_ms > 1_000_000_000_000);
    assert_eq!(h.commits[1].id, base);

    let last = change(At::Clone(&repo), "HEAD", &h.commits[0].id, "a.txt").unwrap();
    assert_eq!(kinds(&last), [("-", "old"), ("+", "new"), (" ", "same")]);
    // The first commit has no parent: all of the file is new.
    let first = change(At::Clone(&repo), "HEAD", &base, "a.txt").unwrap();
    assert_eq!(kinds(&first), [("+", "old"), ("+", "same")]);
    // A commit that left the file alone.
    let other = git(&clone, &["rev-parse", "HEAD~1"]);
    let none = change(At::Clone(&repo), "HEAD", &other, "a.txt").unwrap();
    assert!(kinds(&none).is_empty());
}

#[test]
fn a_file_with_no_commit_has_no_history() {
    let (_t, _source, clone, _) = project();
    write(&clone, "new.txt", "x\n");
    let repo = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let h = list(At::Clone(&repo), "HEAD", "new.txt").unwrap();
    assert!(h.commits.is_empty() && !h.more);
    // The path is a name, not a pattern.
    let pattern = list(At::Clone(&repo), "HEAD", "*.txt").unwrap();
    assert!(pattern.commits.is_empty());
}

#[test]
fn only_the_newest_are_listed() {
    let (_t, _source, clone, _) = project();
    for n in 0..MAX_COMMITS {
        write(&clone, "a.txt", &format!("{n}\n"));
        git(&clone, &["commit", "-qam", &format!("n{n}")]);
    }
    let repo = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let h = list(At::Clone(&repo), "HEAD", "a.txt").unwrap();
    assert_eq!((h.commits.len(), h.more), (MAX_COMMITS, true));
    assert_eq!(h.commits[0].title, format!("n{}", MAX_COMMITS - 1));
}

#[test]
fn a_commit_outside_the_history_is_refused() {
    let (_t, _source, clone, base) = project();
    git(&clone, &["checkout", "-q", "-b", "side"]);
    write(&clone, "a.txt", "side\n");
    git(&clone, &["commit", "-qam", "side"]);
    let side = git(&clone, &["rev-parse", "HEAD"]);
    git(&clone, &["checkout", "-q", "nanosb/x"]);
    let repo = crate::commands::workspace::open_clone(&at(&clone)).unwrap();
    let zeros = "0".repeat(40);
    for id in [&*side, "HEAD", "--output=x", &base[..12], &*zeros] {
        let e = change(At::Clone(&repo), "HEAD", id, "a.txt").unwrap_err();
        assert_eq!(e.code, ApiErrorCode::NotFound, "{id}");
    }
}
