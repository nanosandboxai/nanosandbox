use super::*;
use std::process::Command;

/// Plain git for setting repos up (never the user's config).
pub(crate) fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args([
            "-c",
            "user.name=T",
            "-c",
            "user.email=t@e",
            "-c",
            "commit.gpgsign=false",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub(crate) fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// A project repo on `main` and a `git clone --local` of it on `nanosb/x`:
pub(crate) fn own(source: &Path) -> UserRepo {
    UserRepo::of(source, None).unwrap()
}

/// `(tmp, source, clone, base)`.
pub(crate) fn project() -> (tempfile::TempDir, PathBuf, PathBuf, String) {
    let tmp = tempfile::tempdir().unwrap();
    let source = tmp.path().join("app");
    std::fs::create_dir_all(&source).unwrap();
    git(&source, &["init", "-q", "-b", "main"]);
    write(&source, "a.txt", "old\nsame\n");
    write(&source, "gone.txt", "bye\n");
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "start"]);
    git(&source, &["branch", "nanosb/x"]);
    let clone = tmp.path().join("clone");
    git(
        tmp.path(),
        &[
            "clone",
            "-q",
            "--local",
            "-b",
            "nanosb/x",
            source.to_str().unwrap(),
            "clone",
        ],
    );
    let base = git(&clone, &["rev-parse", "HEAD"]);
    (tmp, source, clone, base)
}

#[test]
fn the_branch_lists_commits_uncommitted_and_new_files_against_its_start() {
    let (_t, source, clone, base) = project();
    write(&clone, "a.txt", "new\nsame\n");
    std::fs::remove_file(clone.join("gone.txt")).unwrap();
    git(&clone, &["add", "-A"]);
    git(&clone, &["commit", "-q", "-m", "Retry the connect"]);
    write(&clone, "b.txt", "one\ntwo\n");
    let files = branch_files(&clone, &base).unwrap();
    let got: Vec<(&str, &str, Option<u32>, Option<u32>)> = files
        .iter()
        .map(|f| (f.status.as_str(), f.path.as_str(), f.added, f.removed))
        .collect();
    assert_eq!(
        got,
        vec![
            ("M", "a.txt", Some(1), Some(1)),
            ("A", "b.txt", Some(2), Some(0)),
            ("D", "gone.txt", Some(0), Some(1)),
        ]
    );
    let s = summary(&clone, &own(&source), &base, "nanosb/x", &files).unwrap();
    // What git can't read is not "nothing uncommitted".
    let index = clone.join(".git/index");
    let good = std::fs::read(&index).unwrap();
    std::fs::write(&index, "no index").unwrap();
    let e = summary(&clone, &own(&source), &base, "nanosb/x", &files).unwrap_err();
    assert!(e.message.contains("could not be read"), "{}", e.message);
    assert!(branch_files(&clone, &base).is_err());
    std::fs::write(&index, good).unwrap();

    assert_eq!(
        (s.commits, s.uncommitted, s.files, s.added, s.removed),
        (1, 1, 3, 3, 2)
    );
    assert_eq!(
        (s.project.as_str(), s.base_name.as_str(), s.large),
        ("app", "main", false)
    );
}

#[test]
fn a_files_diff_is_against_the_start_and_only_for_a_listed_path() {
    let (_t, _source, clone, base) = project();
    write(&clone, "a.txt", "new\nsame\n");
    git(&clone, &["commit", "-qam", "edit"]);
    write(&clone, "b.txt", "one\n");
    let files = branch_files(&clone, &base).unwrap();
    let d = file_diff(DiffOf::Clone(&clone), &base, &files, "a.txt").unwrap();
    assert!(d.lines[0].starts_with("@@"), "{:?}", d.lines);
    assert!(d.lines.contains(&"-old".to_string()) && d.lines.contains(&"+new".to_string()));
    let d = file_diff(DiffOf::Clone(&clone), &base, &files, "b.txt").unwrap();
    assert_eq!(d.lines, vec!["+one"]);
    let e = file_diff(DiffOf::Clone(&clone), &base, &files, "gone.txt").unwrap_err();
    assert_eq!(e.code, ApiErrorCode::NotFound);
}

#[test]
fn earlier_work_lists_the_projects_kept_branches_but_the_panes_own() {
    let (_t, source, _clone, _base) = project();
    // A killed sandbox's work, fetched to refs/nanosb/old.
    git(&source, &["checkout", "-q", "-b", "tmp"]);
    write(&source, "c.txt", "x\ny\n");
    git(&source, &["add", "-A"]);
    git(&source, &["commit", "-q", "-m", "old work"]);
    git(&source, &["update-ref", "refs/nanosb/old", "HEAD"]);
    git(&source, &["update-ref", "refs/nanosb/mine", "HEAD"]);
    git(&source, &["checkout", "-q", "main"]);
    let list = earlier(&own(&source), "main", Some("refs/nanosb/mine"));
    assert_eq!(list.len(), 1);
    let e = &list[0];
    assert_eq!(
        (e.name.as_str(), e.files, e.added, e.removed),
        ("nanosb/old", 1, 2, 0)
    );
    assert!(e.committed_ms > 0);
    let (fork, files) = earlier_files(&own(&source), "refs/nanosb/old", "main").unwrap();
    assert_eq!(files[0].path, "c.txt");
    let d = file_diff(
        DiffOf::Earlier(&own(&source)),
        &format!("{fork}..refs/nanosb/old"),
        &files,
        "c.txt",
    )
    .unwrap();
    assert_eq!(d.lines[1..], ["+x".to_string(), "+y".to_string()]);
    assert!(earlier_files(&own(&source), "refs/heads/main", "main").is_err());
    assert!(earlier_files(&own(&source), "refs/nanosb/none", "main").is_err()); // A Windows sandbox's work beside its branch is listed too.
    git(
        &source,
        &[
            "update-ref",
            "refs/nanosb-more/old/stash-0",
            "refs/nanosb/old",
        ],
    );
    let list = earlier(&own(&source), "main", Some("refs/nanosb/mine"));
    let names: Vec<&str> = list.iter().map(|e| e.name.as_str()).collect();
    assert!(names.contains(&"nanosb-more/old/stash-0"), "{names:?}");
    assert!(earlier_files(&own(&source), "refs/nanosb-more/old/stash-0", "main").is_ok());
}

#[test]
fn a_planted_git_file_and_paths_leaving_the_clone_are_refused() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::write(tmp.path().join(".git"), "gitdir: /etc").unwrap();
    assert!(branch_files(tmp.path(), "HEAD").is_err());
    assert!(path_in(tmp.path(), "../x").is_err());
    assert!(path_in(tmp.path(), "/etc/passwd").is_err());
    assert_eq!(
        path_in(tmp.path(), "src/a.rs").unwrap(),
        tmp.path().join("src/a.rs")
    );
}

#[test]
fn many_files_or_lines_make_a_large_diff_and_the_list_is_capped() {
    assert!(!is_large(LARGE_FILES, 10, 10));
    assert!(is_large(LARGE_FILES + 1, 0, 0));
    assert!(is_large(1, LARGE_LINES, 1));
    let many: Vec<ChangedFile> = (0..MAX_LIST + 3)
        .map(|i| ChangedFile {
            status: "A".into(),
            path: format!("f{i}"),
            added: None,
            removed: None,
        })
        .collect();
    let (list, truncated) = capped(many);
    assert_eq!((list.len(), truncated), (MAX_LIST, true));
}
