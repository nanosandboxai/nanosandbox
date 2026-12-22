use std::sync::mpsc;

use super::*;
use crate::branch_changes::tests::{own, project};

fn what(branch: &str) -> Pushed {
    Pushed {
        repo: "web".into(),
        on: "nanosb/x".into(),
        branch: branch.into(),
        slug: "acme/app".into(),
        tip: String::new(),
    }
}

/// A `gh` that notes how it was called, and answers `says`.
fn gh(dir: &Path, says: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let file = dir.join("gh");
    let calls = dir.join("calls");
    let text = format!(
        "#!/bin/sh\necho \"$@\" >> '{}'\ncat <<'X'\n{says}\nX\n",
        calls.display()
    );
    std::fs::write(&file, text).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    file
}

#[test]
fn what_was_pushed_is_kept_until_the_sandbox_is_removed() {
    let tmp = tempfile::tempdir().unwrap();
    let desktop = tmp.path();
    assert_eq!(from(desktop, "sb", "web", "nanosb/x"), None);
    note(desktop, "sb", &what("kept-1"), None);
    note(desktop, "sb", &what("kept-2"), None);
    let found = from(desktop, "sb", "web", "nanosb/x");
    assert_eq!(found, Some(what("kept-2")));
    assert_eq!(from(desktop, "sb", "api", "nanosb/x"), None);
    assert_eq!(from(desktop, "other", "web", "nanosb/x"), None);
    use std::os::unix::fs::PermissionsExt;
    let mode = path(desktop, "sb").metadata().unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    forget(desktop, "sb");
    assert_eq!(from(desktop, "sb", "web", "nanosb/x"), None);
}

/// The first look does not wait; it is told when there is an answer, and
/// nobody asks again within a minute.
#[test]
fn the_pull_request_is_asked_for_in_the_background_and_not_again_at_once() {
    let (t, source, _clone, _base) = project();
    let url = "https://github.com/acme/app/pull/42";
    let gh = gh(t.path(), &format!(r#"[{{"number":42,"url":"{url}"}}]"#));
    let what = what("asked");
    let (tx, rx) = mpsc::channel();
    let look = || {
        let tx = tx.clone();
        let tell = move || tx.send(()).unwrap();
        open_pr(&what, &own(&source), Some(gh.clone()), tell)
    };
    assert_eq!(look(), None);
    rx.recv_timeout(Duration::from_secs(20)).unwrap();
    let pr = OpenPr::at(url).unwrap();
    assert_eq!(pr.number, 42);
    assert_eq!(look(), Some(pr));
    assert!(!known()[&what].asking, "nobody asks now");
    let calls = std::fs::read_to_string(t.path().join("calls")).unwrap();
    assert_eq!(calls.lines().count(), 1, "{calls}");
    assert!(calls.contains("--repo acme/app --head asked"), "{calls}");
    assert_eq!(open_pr(&what, &own(&source), None, || {}), None, "no gh");
}

#[test]
fn an_answer_that_is_none_changes_nothing() {
    let (t, source, _clone, _base) = project();
    for says in ["", "no json", r#"{"number":1}"#] {
        let gh = gh(t.path(), says);
        assert_eq!(ask(&gh, &own(&source), &what("x")), None, "{says}");
    }
    let gh = gh(t.path(), "[]");
    assert_eq!(ask(&gh, &own(&source), &what("x")), Some(None));
}
