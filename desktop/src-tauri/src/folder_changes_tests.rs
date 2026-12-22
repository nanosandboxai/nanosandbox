use super::*;
use crate::error::ApiErrorCode;

fn write(dir: &Path, rel: &str, text: &str) {
    let p = dir.join(rel);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// Move a file's modification time so a same-size rewrite still reads as changed.
fn touch_later(path: &Path) {
    let f = std::fs::OpenOptions::new().write(true).open(path).unwrap();
    f.set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(5))
        .unwrap();
}

#[test]
fn scan_records_files_and_leaves_out_generated_folders() {
    let d = tempfile::tempdir().unwrap();
    write(d.path(), "sandbox.yml", "a: 1\n");
    write(d.path(), "todo-app/src/main.rs", "fn main() {}\n");
    write(d.path(), "todo-app/node_modules/x/index.js", "x");
    write(d.path(), ".git/HEAD", "ref: x");
    write(d.path(), "todo-app/target/debug/app", "bin");
    let s = scan(d.path(), &[]);
    assert_eq!(
        s.files.keys().cloned().collect::<Vec<_>>(),
        vec!["sandbox.yml", "todo-app/src/main.rs"]
    );
    assert_eq!(s.files["sandbox.yml"].0, 5);
    assert!(!s.truncated);
}

#[cfg(unix)]
#[test]
fn scan_never_follows_a_symlink() {
    let d = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.txt", "x");
    std::os::unix::fs::symlink(outside.path(), d.path().join("link")).unwrap();
    let s = scan(d.path(), &[]);
    assert_eq!(s.files.keys().cloned().collect::<Vec<_>>(), vec!["link"]);
}

#[test]
fn compare_lists_new_changed_and_deleted_files() {
    let mk = |pairs: &[(&str, Stamp)], truncated| Scan {
        files: pairs.iter().map(|(p, s)| (p.to_string(), *s)).collect(),
        truncated,
    };
    let base = mk(
        &[("a.rs", (1, 1)), ("b.rs", (2, 2)), ("gone.rs", (3, 3))],
        false,
    );
    let now = mk(
        &[("a.rs", (1, 1)), ("b.rs", (2, 9)), ("new.rs", (4, 4))],
        false,
    );
    assert_eq!(
        compare(&base, &now),
        vec![
            ("M", "b.rs".to_string()),
            ("D", "gone.rs".to_string()),
            ("A", "new.rs".to_string())
        ]
    );
    // A truncated baseline can't tell new from unrecorded: only changes and deletions.
    let partial = Scan {
        truncated: true,
        ..base.clone()
    };
    assert_eq!(
        compare(&partial, &now),
        vec![("M", "b.rs".to_string()), ("D", "gone.rs".to_string())]
    );
}

#[test]
fn the_baseline_lasts_the_sandboxs_life_and_is_saved_privately() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    write(d.path(), "a.txt", "one\n");
    let first = baseline(desk.path(), "sb", d.path(), "run-1", &[]);
    let file = desk.path().join(BASELINE_DIR).join("sb.json");
    assert!(file.is_file());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // The same run: the saved baseline, though the folder changed since.
    write(d.path(), "b.txt", "two\n");
    assert_eq!(baseline(desk.path(), "sb", d.path(), "run-1", &[]), first);
    // A new run (restart, Start): still the first baseline, so b.txt stays
    // in the list as new.
    assert_eq!(baseline(desk.path(), "sb", d.path(), "run-2", &[]), first);
    assert_eq!(changed_files(&first, &[]).len(), 1);
    // Removed: forgotten; the next sandbox of that name starts afresh.
    forget(desk.path(), "sb");
    assert!(!file.exists());
    let fresh = baseline(desk.path(), "sb", d.path(), "run-3", &[]);
    assert!(fresh.scan.files.contains_key("b.txt"));
}

#[test]
fn the_list_and_previews_say_what_changed_since_the_start() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    write(d.path(), "keep.txt", "same\n");
    write(d.path(), "edit.txt", "v1\n");
    write(d.path(), "drop.txt", "bye\n");
    let base = baseline(desk.path(), "sb", d.path(), "r", &[]);
    write(d.path(), "edit.txt", "v2\n");
    touch_later(&d.path().join("edit.txt"));
    std::fs::remove_file(d.path().join("drop.txt")).unwrap();
    write(d.path(), "src/new.rs", "fn a() {}\nfn b() {}\n");
    let files = changed_files(&base, &[]);
    let rows: Vec<_> = files
        .iter()
        .map(|f| (f.status.as_str(), f.path.as_str(), f.added, f.removed))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("D", "drop.txt", None, None),
            ("M", "edit.txt", None, None),
            ("A", "src/new.rs", Some(2), Some(0))
        ]
    );
    let lines = |v: &crate::file_view::FileView| match &v.content {
        crate::file_view::FileContent::Text { lines, .. } => lines
            .iter()
            .map(|l| format!("{}{}", l.kind, l.text))
            .collect::<Vec<_>>(),
        other => panic!("{other:?}"),
    };
    let new = file_view(&base, "src/new.rs", &[]).unwrap();
    assert_eq!(lines(&new), ["+fn a() {}", "+fn b() {}"]);
    assert_eq!(new.note, None);
    // A changed file: as it is now, saying no earlier copy was kept.
    let edit = file_view(&base, "edit.txt", &[]).unwrap();
    assert_eq!(lines(&edit), [" v2"]);
    assert_eq!(edit.note.as_deref(), Some(NO_EARLIER_COPY));
    assert_eq!(
        file_view(&base, "drop.txt", &[]).unwrap().content,
        crate::file_view::FileContent::Nothing {
            why: DELETED_NOTE.into()
        }
    );
    // Only a listed path is read.
    assert_eq!(
        file_view(&base, "keep.txt", &[]).unwrap_err().code,
        ApiErrorCode::NotFound
    );
    assert_eq!(
        file_view(&base, "../etc/passwd", &[]).unwrap_err().code,
        ApiErrorCode::NotFound
    );
}
