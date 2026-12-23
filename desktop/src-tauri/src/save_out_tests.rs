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
    /// Answers short reads, as an older guest agent did.
    old: bool,
    short: bool,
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
    fn read(&self, path: &str, size: u64) -> Result<Vec<u8>, String> {
        let mut b = self.files.get(path).ok_or("missing")?.0.clone();
        // An older agent: nothing for a range past the end.
        if self.old && size > b.len() as u64 {
            b.clear();
        }
        // One that sends less than asked.
        if self.short {
            b.truncate(b.len() / 2);
        }
        Ok(b)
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
    agreed: &[&str],
) -> Result<SaveResult, ApiError> {
    run_after(fake, files, group, parent, None, agreed).map(|(r, _)| r)
}

/// A save after `previous`, the record of the last one.
fn run_after(
    fake: &Fake,
    files: &[Found],
    group: &str,
    parent: &Path,
    previous: Option<&Saved>,
    agreed: &[&str],
) -> Result<(SaveResult, Saved), ApiError> {
    let refs: Vec<&Found> = files.iter().collect();
    let cancel = AtomicBool::new(false);
    let agreed: Vec<String> = agreed.iter().map(|s| s.to_string()).collect();
    save(
        fake,
        "/home/dev",
        "sb",
        group,
        &refs,
        parent,
        previous,
        &agreed,
        MAX_BYTES,
        &cancel,
        &|_, _| {},
    )
}

const ASK: &[&str] = &[];

#[test]
fn a_group_is_saved_as_a_new_folder_and_nothing_in_it_runs() {
    let t = tempfile::tempdir().unwrap();
    let mut fake = Fake::with(&[("app/a.txt", "one\n"), ("app/src/run.sh", "echo\n")]);
    fake.files.get_mut("/home/dev/app/src/run.sh").unwrap().1 = true;
    let r = run(
        &fake,
        &found(&["app/a.txt", "app/src/run.sh"]),
        "app",
        t.path(),
        ASK,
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
        assert_eq!(mode & 0o111, 0, "the guest's executable bit is not kept");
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
    let r = run(&fake, &found(&["notes.txt"]), OTHER_FILES, t.path(), ASK).unwrap();
    assert!(r.dest.ends_with("sb files"), "{}", r.dest);
    assert!(t.path().join("sb files/notes.txt").is_file());
}

#[test]
fn a_folder_of_the_users_is_never_written_into() {
    let t = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(t.path().join("app")).unwrap();
    std::fs::write(t.path().join("app/mine.txt"), "edited by me").unwrap();
    let fake = Fake::with(&[("app/mine.txt", "agent"), ("app/new.txt", "n")]);
    let files = found(&["app/mine.txt", "app/new.txt"]);
    let r = run(&fake, &files, "app", t.path(), ASK).unwrap();
    assert!(r.dest.ends_with("app 2"), "{}", r.dest);
    assert_eq!(
        r.note.as_deref(),
        Some("A folder named app was there already: saved as app 2.")
    );
    assert_eq!(
        std::fs::read_to_string(t.path().join("app/mine.txt")).unwrap(),
        "edited by me"
    );
    assert!(!t.path().join("app/new.txt").exists());
    assert!(t.path().join("app 2/new.txt").exists());
}

#[test]
fn the_apps_own_folder_gets_new_files_and_replaces_only_what_was_agreed() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::with(&[("app/mine.txt", "agent"), ("app/same.txt", "s")]);
    let files = found(&["app/mine.txt", "app/same.txt"]);
    let (_, first) = run_after(&fake, &files, "app", t.path(), None, ASK).unwrap();
    assert!(first.made.is_some());
    // The user edits the copy; the agent adds a file.
    std::fs::write(t.path().join("app/mine.txt"), "edited by me").unwrap();
    std::fs::write(t.path().join("app/only-mine.txt"), "x").unwrap();
    let fake = Fake::with(&[
        ("app/mine.txt", "agent"),
        ("app/same.txt", "s"),
        ("app/new.txt", "n"),
    ]);
    let files = found(&["app/mine.txt", "app/same.txt", "app/new.txt"]);
    let (r, _) = run_after(&fake, &files, "app", t.path(), Some(&first), ASK).unwrap();
    assert_eq!(
        (r.differs.clone(), r.saved),
        (vec!["mine.txt".to_string()], 0)
    );
    assert!(!t.path().join("app/new.txt").exists(), "nothing written");
    // Agreeing to another file replaces nothing.
    let (r, _) = run_after(&fake, &files, "app", t.path(), Some(&first), &["same.txt"]).unwrap();
    assert_eq!(r.saved, 0);
    let (r, again) =
        run_after(&fake, &files, "app", t.path(), Some(&first), &["mine.txt"]).unwrap();
    assert_eq!((r.saved, r.same), (2, 1));
    assert_eq!(
        std::fs::read_to_string(t.path().join("app/mine.txt")).unwrap(),
        "agent"
    );
    assert!(
        t.path().join("app/only-mine.txt").exists(),
        "nothing deleted"
    );
    assert_eq!(again.made, first.made);
    // A folder that was swapped for another of the same name is not ours.
    std::fs::rename(t.path().join("app"), t.path().join("old")).unwrap();
    std::fs::create_dir(t.path().join("app")).unwrap();
    let (r, _) = run_after(&fake, &files, "app", t.path(), Some(&first), ASK).unwrap();
    assert!(r.dest.ends_with("app 2"), "{}", r.dest);
}

#[test]
fn hidden_paths_and_odd_groups_are_never_saved() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::with(&[("app/.git/hooks/pre-commit", "x"), ("app/a.txt", "a")]);
    let files = found(&["app/.git/hooks/pre-commit", "app/a.txt"]);
    let r = run(&fake, &files, "app", t.path(), ASK).unwrap();
    assert_eq!(r.saved, 1);
    assert_eq!(r.skipped[0].why, "hidden: not copied");
    assert!(!t.path().join("app/.git").exists());
    for g in [".git", "a/b", "..", ""] {
        assert!(run(&fake, &files, g, t.path(), ASK).is_err(), "{g}");
    }
    assert!(valid_group(OTHER_FILES) && valid_group("todo-app"));
}

#[cfg(unix)]
#[test]
fn a_link_at_the_destination_is_never_followed() {
    let t = tempfile::tempdir().unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), t.path().join("app")).unwrap();
    let fake = Fake::with(&[("app/a.txt", "a")]);
    let files = found(&["app/a.txt"]);
    let r = run(&fake, &files, "app", t.path(), ASK).unwrap();
    assert!(r.dest.ends_with("app 2"), "{}", r.dest);
    assert_eq!(std::fs::read_dir(elsewhere.path()).unwrap().count(), 0);
    // A link planted in the app's own folder is replaced, not written through.
    let t = tempfile::tempdir().unwrap();
    let (_, first) = run_after(&fake, &files, "app", t.path(), None, ASK).unwrap();
    std::fs::remove_file(t.path().join("app/a.txt")).unwrap();
    let target = elsewhere.path().join("target.txt");
    std::fs::write(&target, "keep").unwrap();
    std::os::unix::fs::symlink(&target, t.path().join("app/a.txt")).unwrap();
    let (r, _) = run_after(&fake, &files, "app", t.path(), Some(&first), &["a.txt"]).unwrap();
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
        ASK,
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
        None,
        &[],
        MAX_BYTES,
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
    assert!(run(&fake, &files, "app", t.path(), ASK)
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
        ASK,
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
        made: None,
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
                made: None,
            },
        )
        .unwrap();
    }
    assert_eq!(unsaved_of(t.path(), "sb", Some(&listing)), None);
}

/// The guest's listing says the files are small; their own sizes decide.
#[test]
fn the_files_own_sizes_count_against_the_limit() {
    let t = tempfile::tempdir().unwrap();
    let fake = Fake::with(&[("app/a", "123456"), ("app/b", "123456")]);
    let files = found(&["app/a", "app/b"]);
    let refs: Vec<&Found> = files.iter().collect();
    let cancel = AtomicBool::new(false);
    let e = save(
        &fake,
        "/home/dev",
        "sb",
        "app",
        &refs,
        t.path(),
        None,
        &[],
        10,
        &cancel,
        &|_, _| {},
    )
    .unwrap_err();
    assert!(e.message.contains("More than 2 GB"), "{}", e.message);
    assert_eq!(
        std::fs::read_dir(t.path()).unwrap().count(),
        0,
        "nothing left"
    );
    // Sizes the guest makes up can't add up past the limit by wrapping.
    let mut huge = found(&["app/a", "app/b"]);
    huge[0].size = Some(u64::MAX);
    huge[1].size = Some(2);
    let refs: Vec<&Found> = huge.iter().collect();
    assert!(save(
        &fake,
        "/home/dev",
        "sb",
        "app",
        &refs,
        t.path(),
        None,
        &[],
        MAX_BYTES,
        &cancel,
        &|_, _| {}
    )
    .is_err());
}

/// A guest whose files are `size` bytes each, whatever its listing said
/// (for the full-disk check, which needs `hdiutil`).
#[cfg(target_os = "macos")]
struct Big {
    size: u64,
}

#[cfg(target_os = "macos")]
impl Source for Big {
    fn stat(&self, _: &str) -> Result<Stat, String> {
        Ok(Stat {
            file: true,
            size: self.size,
            modified_ms: Some(1),
            exec: false,
        })
    }
    fn read(&self, _: &str, _: u64) -> Result<Vec<u8>, String> {
        Ok(vec![b'x'; self.size as usize])
    }
}

/// A small disk image (200 MB, APFS) as the destination: a save larger than
/// its free space stops before it writes, and one whose files grow past it
/// leaves nothing half written. macOS only (`hdiutil`); run with
/// `--ignored`.
#[cfg(target_os = "macos")]
#[test]
#[ignore = "makes and mounts a disk image with hdiutil"]
fn a_full_disk_stops_a_save_and_leaves_nothing() {
    use std::process::Command;
    let t = tempfile::tempdir().unwrap();
    let image = t.path().join("small.dmg");
    let mount = t.path().join("mnt");
    std::fs::create_dir(&mount).unwrap();
    let ok = |c: &mut Command| assert!(c.status().unwrap().success(), "{c:?}");
    ok(Command::new("hdiutil")
        .args([
            "create", "-quiet", "-size", "200m", "-fs", "APFS", "-volname", "nsbsmall",
        ])
        .arg(&image));
    ok(Command::new("hdiutil")
        .args(["attach", "-quiet", "-nobrowse", "-mountpoint"])
        .arg(&mount)
        .arg(&image));
    // Detached and removed whatever happens below.
    struct Detach(std::path::PathBuf);
    impl Drop for Detach {
        fn drop(&mut self) {
            let _ = Command::new("hdiutil")
                .args(["detach", "-quiet", "-force"])
                .arg(&self.0)
                .status();
        }
    }
    let _detach = Detach(mount.clone());
    let free = nanosb_platform::sys::disk_free_bytes(&mount).unwrap();
    eprintln!("free on the image: {} MB", free >> 20);
    let cancel = AtomicBool::new(false);
    let paths = ["app/a", "app/b", "app/c"];
    let entries = |size: u64| -> Vec<Found> {
        paths
            .iter()
            .map(|p| Found {
                path: p.to_string(),
                size: Some(size),
                mtime: Some(1),
                lines: None,
            })
            .collect()
    };
    let save_with = |from: &dyn Source, files: &[Found]| {
        let refs: Vec<&Found> = files.iter().collect();
        save(
            from,
            "/home/dev",
            "sb",
            "app",
            &refs,
            &mount,
            None,
            &[],
            MAX_BYTES,
            &cancel,
            &|_, _| {},
        )
    };
    let left = || -> Vec<String> {
        std::fs::read_dir(&mount)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|n| {
                !n.starts_with(".fseventsd")
                    && !n.starts_with(".Trashes")
                    && !n.starts_with(".Spotlight")
            })
            .collect()
    };
    // Larger than the free space by the listing: refused before anything is written.
    let size = free / 2;
    let e = save_with(&Big { size }, &entries(size)).unwrap_err();
    assert!(e.message.contains("Not enough free disk"), "{}", e.message);
    assert!(left().is_empty(), "{:?}", left());
    // The listing says small, the files are large: it stops on the way and
    // leaves nothing, not a half-written folder.
    let e = save_with(&Big { size }, &entries(1)).unwrap_err();
    assert!(e.message.contains("Not enough free disk"), "{}", e.message);
    assert!(left().is_empty(), "{:?}", left());
    let after = nanosb_platform::sys::disk_free_bytes(&mount).unwrap();
    assert!(
        after + (8 << 20) >= free,
        "its space is back: {after} of {free}"
    );
}

/// Each file is asked for by its exact size (an older guest agent answers
/// nothing past the end), and one that doesn't come whole is not saved and
/// says to restart the sandbox.
#[test]
fn a_file_that_does_not_come_whole_is_named_and_not_saved() {
    let t = tempfile::tempdir().unwrap();
    let mut fake = Fake::with(&[("app/a.txt", "one\n"), ("app/b.txt", "two\n")]);
    fake.old = true;
    let r = run(
        &fake,
        &found(&["app/a.txt", "app/b.txt"]),
        "app",
        t.path(),
        ASK,
    )
    .unwrap();
    assert_eq!((r.saved, r.skipped.len()), (2, 0), "{r:?}");
    let t = tempfile::tempdir().unwrap();
    fake.short = true;
    let r = run(
        &fake,
        &found(&["app/a.txt", "app/b.txt"]),
        "app",
        t.path(),
        ASK,
    )
    .unwrap();
    assert_eq!(r.saved, 0);
    assert!(r.skipped.iter().all(|s| s.why == OLD_AGENT), "{r:?}");
}
