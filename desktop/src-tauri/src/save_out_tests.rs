use std::cell::Cell;
use std::collections::HashMap;

use super::*;

/// Guest files in memory; `grows` changes a file between its two stats.
#[derive(Default)]
struct Fake {
    files: HashMap<String, (Vec<u8>, bool)>,
    links: Vec<String>,
    grows: Option<String>,
    stats: Cell<u32>,
}

impl Fake {
    fn with(files: &[(&str, &str)]) -> Self {
        Fake {
            files: files
                .iter()
                .map(|(p, t)| (format!("/home/dev/{p}"), (t.as_bytes().to_vec(), false)))
                .collect(),
            ..Fake::default()
        }
    }
}

impl Source for Fake {
    fn stat(&self, path: &str) -> Result<Stat, String> {
        self.stats.set(self.stats.get() + 1);
        if self.links.iter().any(|l| l == path) {
            return Ok(Stat {
                file: false,
                size: 1,
                modified_ms: Some(1),
                exec: false,
            });
        }
        let (b, exec) = self.files.get(path).ok_or("missing")?;
        let grown = self.grows.as_deref() == Some(path) && self.stats.get().is_multiple_of(2);
        Ok(Stat {
            file: true,
            size: b.len() as u64 + u64::from(grown),
            modified_ms: Some(1_000),
            exec: *exec,
        })
    }
    fn read(&self, path: &str) -> Result<Vec<u8>, String> {
        Ok(self.files.get(path).ok_or("missing")?.0.clone())
    }
}

fn found(paths: &[&str]) -> Vec<Found> {
    paths
        .iter()
        .map(|p| Found {
            path: p.to_string(),
            size: Some(1),
            mtime: Some(1),
            lines: Some(1),
        })
        .collect()
}

fn run(
    fake: &Fake,
    files: &[Found],
    group: &str,
    parent: &Path,
    mode: Mode,
) -> Result<SaveResult, ApiError> {
    let refs: Vec<&Found> = files.iter().collect();
    let cancel = AtomicBool::new(false);
    save(
        fake,
        "/home/dev",
        "sb",
        group,
        &refs,
        parent,
        mode,
        &cancel,
        &|_, _| {},
    )
    .map(|(r, _)| r)
}

#[test]
fn a_group_is_saved_as_a_new_folder_with_its_executable_bit() {
    let t = tempfile::tempdir().unwrap();
    let mut fake = Fake::with(&[("app/a.txt", "one\n"), ("app/src/run.sh", "echo\n")]);
    fake.files.get_mut("/home/dev/app/src/run.sh").unwrap().1 = true;
    let r = run(
        &fake,
        &found(&["app/a.txt", "app/src/run.sh"]),
        "app",
        t.path(),
        Mode::Ask,
    )
    .unwrap();
    assert_eq!((r.saved, r.same, r.skipped.len()), (2, 0, 0));
    assert_eq!(
        std::fs::read_to_string(t.path().join("app/a.txt")).unwrap(),
        "one\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(t.path().join("app/src/run.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o111, 0o111);
    }
    // Nothing is left beside it.
    let names: Vec<_> = std::fs::read_dir(t.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["app"]);
}

#[test]
fn files_directly_in_the_home_go_to_a_folder_named_for_the_sandbox() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::with(&[("notes.txt", "n")]);
    let r = run(
        &fake,
        &found(&["notes.txt"]),
        OTHER_FILES,
        t.path(),
        Mode::Ask,
    )
    .unwrap();
    assert!(r.dest.ends_with("sb files"), "{}", r.dest);
    assert!(t.path().join("sb files/notes.txt").is_file());
}

#[test]
fn a_folder_that_is_there_gets_new_files_and_asks_before_replacing() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("app")).unwrap();
    std::fs::write(t.path().join("app/same.txt"), "s").unwrap();
    std::fs::write(t.path().join("app/mine.txt"), "edited by me").unwrap();
    std::fs::write(t.path().join("app/only-mine.txt"), "x").unwrap();
    let fake = Fake::with(&[
        ("app/same.txt", "s"),
        ("app/mine.txt", "agent"),
        ("app/new.txt", "n"),
    ]);
    let files = found(&["app/same.txt", "app/mine.txt", "app/new.txt"]);
    let r = run(&fake, &files, "app", t.path(), Mode::Ask).unwrap();
    assert_eq!(r.differs, ["mine.txt"]);
    assert_eq!(r.saved, 0);
    // Nothing was written.
    assert!(!t.path().join("app/new.txt").exists());
    assert_eq!(
        std::fs::read_to_string(t.path().join("app/mine.txt")).unwrap(),
        "edited by me"
    );
    let r = run(&fake, &files, "app", t.path(), Mode::Replace).unwrap();
    assert_eq!((r.saved, r.same), (2, 1));
    assert_eq!(
        std::fs::read_to_string(t.path().join("app/mine.txt")).unwrap(),
        "agent"
    );
    // Nothing there is deleted.
    assert!(t.path().join("app/only-mine.txt").exists());
    let names: Vec<_> = std::fs::read_dir(t.path())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["app"]);
}

#[cfg(unix)]
#[test]
fn a_link_at_the_destination_is_never_followed() {
    let t = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), t.path().join("app")).unwrap();
    let fake = Fake::with(&[("app/a.txt", "a")]);
    let files = found(&["app/a.txt"]);
    assert!(run(&fake, &files, "app", t.path(), Mode::Replace).is_err());
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    // A link inside a folder that is there is replaced, not written through.
    std::fs::remove_file(t.path().join("app")).unwrap();
    std::fs::create_dir(t.path().join("app")).unwrap();
    let target = elsewhere.path().join("target.txt");
    std::fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, t.path().join("app/a.txt")).unwrap();
    let r = run(&fake, &files, "app", t.path(), Mode::Replace).unwrap();
    assert_eq!(r.saved, 1);
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    assert!(!std::fs::symlink_metadata(t.path().join("app/a.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
}

#[test]
fn a_file_that_changes_while_it_is_read_or_became_a_link_is_left_out() {
    let t = tempfile::tempdir().unwrap();
    let mut fake = Fake::with(&[("app/a.txt", "a"), ("app/b.txt", "b")]);
    fake.grows = Some("/home/dev/app/a.txt".into());
    fake.links.push("/home/dev/app/c".into());
    let r = run(
        &fake,
        &found(&["app/a.txt", "app/b.txt", "app/c"]),
        "app",
        t.path(),
        Mode::Ask,
    )
    .unwrap();
    let why: Vec<_> = r.skipped.iter().map(|s| (&*s.path, &*s.why)).collect();
    assert_eq!(
        why,
        [
            ("app/a.txt", "changed while it was copied: save again"),
            ("app/c", "a link or a folder now: not copied")
        ]
    );
    assert_eq!(r.saved, 1);
}

#[test]
fn cancel_leaves_nothing() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::with(&[("app/a.txt", "a")]);
    let files = found(&["app/a.txt"]);
    let refs: Vec<&Found> = files.iter().collect();
    let cancel = AtomicBool::new(true);
    let e = save(
        &fake,
        "/home/dev",
        "sb",
        "app",
        &refs,
        t.path(),
        Mode::Ask,
        &cancel,
        &|_, _| {},
    )
    .unwrap_err();
    assert!(e.message.contains("Cancelled"));
    assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 0);
}

#[test]
fn too_much_is_refused_before_anything_is_written() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::default();
    let mut files = found(&["app/a"]);
    files[0].size = Some(MAX_BYTES + 1);
    assert!(run(&fake, &files, "app", t.path(), Mode::Ask)
        .unwrap_err()
        .message
        .contains("2 GB"));
    assert_eq!(std::fs::read_dir(t.path()).unwrap().count(), 0);
}

#[test]
fn two_names_that_are_one_here_keep_the_first() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::with(&[("app/A.txt", "1"), ("app/a.txt", "2")]);
    let r = run(
        &fake,
        &found(&["app/A.txt", "app/a.txt"]),
        "app",
        t.path(),
        Mode::Ask,
    )
    .unwrap();
    // Case-insensitive file systems (macOS, Windows) hold one of them.
    let insensitive = t.path().join("app/a.TXT").exists();
    assert_eq!(r.skipped.len(), usize::from(insensitive));
    assert_eq!(
        std::fs::read_to_string(t.path().join("app/A.txt")).unwrap(),
        "1"
    );
}

#[test]
fn names_this_computer_cannot_hold_are_named() {
    if cfg!(windows) {
        assert!(unfit("CON").is_some() && unfit("com1.txt").is_some());
        assert!(unfit("a:b").is_some() && unfit("end.").is_some());
    }
    assert_eq!(unfit("plain.txt"), None);
}

#[test]
fn what_was_saved_tells_what_changed_since() {
    let t = tempfile::tempdir().unwrap();
    let listing = Listing {
        home: "/home/dev".into(),
        files: found(&["app/a", "app/b", "notes.txt"]),
        partial: false,
        refused: 0,
    };
    assert_eq!(unsaved(t.path(), "sb", &listing), [".", "app"]);
    let mut saved = Saved {
        dest: "/x/app".into(),
        saved_ms: 1,
        files: BTreeMap::new(),
    };
    saved.files.insert("app/a".into(), (1, 1));
    saved.files.insert("app/b".into(), (1, 1));
    remember(t.path(), "sb", "app", saved).unwrap();
    assert_eq!(unsaved(t.path(), "sb", &listing), ["."]);
    assert_eq!(last(t.path(), "sb", "app").unwrap().dest, "/x/app");
    // Changed after saving: asked again.
    let mut later = listing.clone();
    later.files[1].mtime = Some(2);
    assert_eq!(unsaved(t.path(), "sb", &later), [".", "app"]);
    forget(t.path(), "sb");
    assert!(last(t.path(), "sb", "app").is_none());
}

#[test]
fn a_remove_names_what_it_would_lose_or_that_it_could_not_ask() {
    let t = tempfile::tempdir().unwrap();
    let unknown = unsaved_of(t.path(), "sb", None).unwrap();
    assert!(unknown.unknown && unknown.groups.is_empty());
    let listing = Listing {
        home: "/home/dev".into(),
        files: found(&["app/a", "app/b", "notes.txt"]),
        partial: false,
        refused: 0,
    };
    let lost = unsaved_of(t.path(), "sb", Some(&listing)).unwrap();
    let names: Vec<_> = lost.groups.iter().map(|g| (&*g.name, g.files)).collect();
    assert_eq!(names, [("Other files", 1), ("app", 2)]);
    // All saved and unchanged: nothing to ask.
    for (g, paths) in [("app", vec!["app/a", "app/b"]), (".", vec!["notes.txt"])] {
        let files = paths.iter().map(|p| (p.to_string(), (1, 1))).collect();
        remember(
            t.path(),
            "sb",
            g,
            Saved {
                dest: "/x".into(),
                saved_ms: 1,
                files,
            },
        )
        .unwrap();
    }
    assert_eq!(unsaved_of(t.path(), "sb", Some(&listing)), None);
}
