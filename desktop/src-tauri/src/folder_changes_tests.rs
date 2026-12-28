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
    let new = file_view(&base, "src/new.rs", &[], true).unwrap();
    assert_eq!(lines(&new), ["+fn a() {}", "+fn b() {}"]);
    assert_eq!(new.note, None);
    // A changed file: as it is now, saying no earlier copy was kept.
    let edit = file_view(&base, "edit.txt", &[], true).unwrap();
    assert_eq!(lines(&edit), [" v2"]);
    assert_eq!(edit.note.as_deref(), Some(NO_EARLIER_COPY));
    assert_eq!(
        file_view(&base, "drop.txt", &[], true).unwrap().content,
        crate::file_view::FileContent::Nothing {
            why: DELETED_NOTE.into()
        }
    );
    // Only a listed path is read.
    assert_eq!(
        file_view(&base, "keep.txt", &[], true).unwrap_err().code,
        ApiErrorCode::NotFound
    );
    assert_eq!(
        file_view(&base, "../etc/passwd", &[], true)
            .unwrap_err()
            .code,
        ApiErrorCode::NotFound
    );
}

fn lines(v: &FileView) -> Vec<String> {
    match &v.content {
        FileContent::Text { lines, .. } => lines
            .iter()
            .map(|l| format!("{}{}", l.kind, l.text))
            .collect(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_baseline_before_the_start_keeps_copies_for_a_real_diff() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    write(d.path(), "edit.txt", "one\ntwo\nthree\n");
    write(d.path(), "drop.txt", "gone 1\ngone 2\n");
    write(d.path(), "bin.dat", "a\0b");
    write(d.path(), "big.txt", &"x\n".repeat(KEEP_FILE as usize));
    let copying = record_before_start(desk.path(), "sb", d.path(), &[]).unwrap();
    assert_eq!(copying.join().unwrap(), 2);
    // Taken once: a second call keeps it.
    assert!(record_before_start(desk.path(), "sb", d.path(), &[]).is_none());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let copies = desk.path().join(BASELINE_DIR).join("sb.files");
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&copies), 0o700);
        assert_eq!(mode(&copies.join("edit.txt")), 0o600);
    }
    write(d.path(), "edit.txt", "one\n2\nthree\nfour\n");
    touch_later(&d.path().join("edit.txt"));
    std::fs::remove_file(d.path().join("drop.txt")).unwrap();
    write(d.path(), "big.txt", &"y\n".repeat(KEEP_FILE as usize));
    touch_later(&d.path().join("big.txt"));
    let base = baseline(desk.path(), "sb", d.path(), "", &[]);
    let files = changed_files(&base, &[]);
    let rows: Vec<_> = files
        .iter()
        .map(|f| (&*f.status, &*f.path, f.added, f.removed))
        .collect();
    assert_eq!(
        rows,
        [
            ("M", "big.txt", None, None),
            ("D", "drop.txt", Some(0), Some(2)),
            ("M", "edit.txt", Some(2), Some(1)),
        ]
    );
    let edit = file_view(&base, "edit.txt", &[], true).unwrap();
    assert_eq!(lines(&edit), [" one", "-two", "+2", " three", "+four"]);
    assert_eq!(edit.note, None);
    assert_eq!(
        lines(&file_view(&base, "drop.txt", &[], true).unwrap()),
        ["-gone 1", "-gone 2"]
    );
    // A file with no copy says so.
    assert_eq!(
        file_view(&base, "big.txt", &[], true)
            .unwrap()
            .note
            .as_deref(),
        Some(NO_EARLIER_COPY)
    );
    forget(desk.path(), "sb");
    assert!(!desk.path().join(BASELINE_DIR).join("sb.files").exists());
}

#[cfg(unix)]
#[test]
fn copies_are_read_by_handle_and_never_through_a_link() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    write(outside.path(), "secret.txt", "s");
    std::os::unix::fs::symlink(outside.path().join("secret.txt"), d.path().join("link.txt"))
        .unwrap();
    write(d.path(), "plain.txt", "p");
    record_before_start(desk.path(), "sb", d.path(), &[])
        .unwrap()
        .join()
        .unwrap();
    let base = baseline(desk.path(), "sb", d.path(), "", &[]);
    assert_eq!(
        base.kept.iter().map(String::as_str).collect::<Vec<_>>(),
        ["plain.txt"]
    );
}

#[test]
fn a_baseline_from_before_keeps_todays_behaviour() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    write(d.path(), "edit.txt", "a\n");
    let base = baseline(desk.path(), "sb", d.path(), "", &[]);
    assert!(base.kept.is_empty());
    write(d.path(), "edit.txt", "b\n");
    touch_later(&d.path().join("edit.txt"));
    let base = baseline(desk.path(), "sb", d.path(), "", &[]);
    assert_eq!(
        file_view(&base, "edit.txt", &[], true)
            .unwrap()
            .note
            .as_deref(),
        Some(NO_EARLIER_COPY)
    );
}

/// The time 20,000 small files take before a start (`--ignored --nocapture`).
#[test]
#[ignore]
fn twenty_thousand_files_before_the_start() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    for n in 0..20_000 {
        write(
            d.path(),
            &format!("d{}/f{n}.txt", n % 100),
            "some text\nof a file\n",
        );
    }
    let t = std::time::Instant::now();
    let copying = record_before_start(desk.path(), "sb", d.path(), &[]).unwrap();
    let held = t.elapsed();
    let kept = copying.join().unwrap();
    eprintln!(
        "20,000 files: the start waits {held:?}; {kept} copies in {:?} beside it",
        t.elapsed()
    );
    assert_eq!(kept, 20_000);
}

#[test]
fn files_of_a_repository_in_the_folder_get_no_copy() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    write(d.path(), "api/src/lib.rs", "x\n");
    write(d.path(), "notes.txt", "n\n");
    let n = record_before_start(desk.path(), "sb", d.path(), &["api".to_string()])
        .unwrap()
        .join()
        .unwrap();
    assert_eq!(n, 1);
    let base = baseline(desk.path(), "sb", d.path(), "", &[]);
    // The whole folder is recorded, as the panel's list reads it.
    assert!(base.scan.files.contains_key("api/src/lib.rs"));
}

#[test]
fn a_listing_works_out_counts_for_so_many_files_only() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    for n in 0..DIFF_FILES + 5 {
        write(d.path(), &format!("f{n:04}.txt"), "a\n");
    }
    record_before_start(desk.path(), "sb", d.path(), &[])
        .unwrap()
        .join()
        .unwrap();
    for n in 0..DIFF_FILES + 5 {
        let p = d.path().join(format!("f{n:04}.txt"));
        std::fs::write(&p, "b\n").unwrap();
        touch_later(&p);
    }
    let base = baseline(desk.path(), "sb", d.path(), "", &[]);
    let files = changed_files(&base, &[]);
    assert_eq!(
        files.iter().filter(|f| f.added.is_some()).count(),
        DIFF_FILES
    );
}

#[test]
fn a_changed_file_says_when_it_changed() {
    let d = tempfile::tempdir().unwrap();
    let desk = tempfile::tempdir().unwrap();
    let base = baseline(desk.path(), "sb", d.path(), "r", &[]);
    write(d.path(), "new.txt", "x\n");
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_millis(),
    )
    .unwrap();
    let files = changed_files(&base, &[]);
    let at = files[0].changed_ms.expect("a new file has a time");
    assert!(now.abs_diff(at) < 5_000, "{at} vs {now}");
}

#[test]
fn a_temp_file_of_a_save_is_never_recorded() {
    let tmp = tempfile::tempdir().unwrap();
    let f = tmp.path();
    std::fs::create_dir(f.join("sub")).unwrap();
    std::fs::write(f.join("a.txt"), "a").unwrap();
    std::fs::write(f.join(".nsb-save-0123456789abcdef"), "x").unwrap();
    std::fs::write(f.join("sub/.nsb-save-0123456789abcdef"), "x").unwrap();
    let keys: Vec<_> = scan(f, &[]).files.into_keys().collect();
    assert_eq!(keys, ["a.txt"]);
}
