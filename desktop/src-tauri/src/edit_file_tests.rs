use super::*;
use crate::error::ApiErrorCode;

fn sha(text: &str) -> String {
    crate::skill_store::sha256_hex(text.as_bytes())
}

/// [`write_guarded`], for files whose mode can be read.
fn write(root: &Path, rel: &str, bytes: &[u8], expect: Option<&str>) -> Result<String, ApiError> {
    write_guarded(root, rel, bytes, expect, &|| panic!("git is not asked"))
}

fn leftovers(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.starts_with(SAVE_PREFIX))
        .collect()
}

/// A script the agent made executable stays one when the user edits it. On macOS
/// and Windows that is not in the file's own mode, but where the share keeps it.
#[test]
fn a_save_keeps_what_the_guest_may_run() {
    use nanosb_platform::beneath::Dir;
    let t = tempfile::tempdir().unwrap();
    std::fs::write(t.path().join("run.sh"), "one\n").unwrap();
    let dir = Dir::open(t.path()).unwrap();
    dir.set_executable("run.sh", true).unwrap();
    // As the guest's chmod on macOS leaves it: the file's own mode is as before.
    #[cfg(target_os = "macos")]
    {
        use std::os::unix::fs::PermissionsExt;
        let at = t.path().join("run.sh");
        std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o600)).unwrap();
        let given = std::process::Command::new("xattr")
            .args(["-w", "user.containers.override_stat", "1000:20:0100700"])
            .arg(&at)
            .status();
        assert!(given.unwrap().success());
    }
    write(t.path(), "run.sh", b"two\n", None).unwrap();
    assert_eq!(dir.read("run.sh", 9).unwrap(), b"two\n");
    assert_eq!(dir.executable("run.sh").unwrap(), Some(true));
    // Nobody else may read it for that.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = |at: &str| t.path().join(at).metadata().unwrap().permissions().mode();
        #[cfg(target_os = "macos")]
        assert_eq!(mode("run.sh") & 0o777, 0o700);
        std::fs::write(t.path().join("plain"), "one\n").unwrap();
        let own = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(t.path().join("plain"), own).unwrap();
        write(t.path(), "plain", b"two\n", None).unwrap();
        assert_eq!(mode("plain") & 0o777, 0o600);
    }
}

/// A mode that can't be read is no reason not to save: the file is as git has it,
/// and one that git does not know is left alone.
#[test]
fn an_unreadable_mode_is_the_one_git_has() {
    let unread = || Err(std::io::Error::other("no mode here"));
    assert_eq!(runs(Ok(Some(false)), &|| Some(true)), Some(false));
    assert_eq!(runs(unread(), &|| Some(true)), Some(true));
    assert_eq!(runs(unread(), &|| None), None);

    let c = crate::repos::tests::Case::new(crate::repos::tests::repository);
    for (file, mode) in [("run [a].sh", "--chmod=+x"), ("plain.sh", "--chmod=-x")] {
        std::fs::write(c.clone.join(file), "#!/bin/sh\n").unwrap();
        crate::branch_changes::tests::git(&c.clone, &["add", mode, "--", file]);
    }
    crate::branch_changes::tests::git(&c.clone, &["commit", "-q", "-m", "scripts"]);
    let group = Group::Repo(Box::new(c.target("").unwrap()));
    assert_eq!(git_runs(&group, "run [a].sh"), Some(true));
    assert_eq!(git_runs(&group, "plain.sh"), Some(false));
    assert_eq!(git_runs(&group, "none.sh"), None);
}

#[test]
fn a_saved_file_has_the_new_text_and_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("a.txt"), "one").unwrap();
    let new = write(root, "a.txt", b"two", Some(&sha("one"))).unwrap();
    assert_eq!(new, sha("two"));
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "two");
    assert!(leftovers(root).is_empty());
}

#[test]
fn a_file_in_a_folder_is_saved_there() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::create_dir_all(root.join("src/deep")).unwrap();
    std::fs::write(root.join("src/deep/b.rs"), "fn a() {}\n").unwrap();
    let new = write(
        root,
        "src/deep/b.rs",
        b"fn b() {}\n",
        Some(&sha("fn a() {}\n")),
    );
    assert_eq!(new.unwrap(), sha("fn b() {}\n"));
    let now = std::fs::read_to_string(root.join("src/deep/b.rs")).unwrap();
    assert_eq!(now, "fn b() {}\n");
    assert!(leftovers(&root.join("src/deep")).is_empty());
}

#[cfg(unix)]
#[test]
fn a_saved_file_keeps_its_mode() {
    use std::os::unix::fs::PermissionsExt;
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let at = root.join("run.sh");
    std::fs::write(&at, "#!/bin/sh\n").unwrap();
    std::fs::set_permissions(&at, std::fs::Permissions::from_mode(0o755)).unwrap();
    write(
        root,
        "run.sh",
        b"#!/bin/sh\necho\n",
        Some(&sha("#!/bin/sh\n")),
    )
    .unwrap();
    let mode = std::fs::metadata(&at).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755);
}

#[test]
fn a_file_changed_since_open_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("a.txt"), "new").unwrap();
    let e = write(root, "a.txt", b"mine", Some(&sha("old"))).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    assert_eq!(e.message, "changed since you opened it");
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "new");
    assert!(leftovers(root).is_empty());
}

#[test]
fn a_file_made_since_open_is_refused_and_a_missing_one_is_made() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    // Opened while it was not there (an empty hash), then made by the agent.
    std::fs::write(root.join("made.txt"), "agent").unwrap();
    let e = write(root, "made.txt", b"mine", Some("")).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::Conflict);
    assert_eq!(
        std::fs::read_to_string(root.join("made.txt")).unwrap(),
        "agent"
    );
    // Still not there: it is made.
    write(root, "new.txt", b"mine", Some("")).unwrap();
    assert_eq!(
        std::fs::read_to_string(root.join("new.txt")).unwrap(),
        "mine"
    );
}

#[test]
fn force_overwrites() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("a.txt"), "theirs").unwrap();
    let new = write(root, "a.txt", b"mine", None).unwrap();
    assert_eq!(new, sha("mine"));
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "mine");
    assert!(leftovers(root).is_empty());
}

#[cfg(unix)]
#[test]
fn a_link_is_never_followed() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let outside = tmp.path().join("outside");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    std::fs::write(outside.join("secret.txt"), "keep").unwrap();
    std::os::unix::fs::symlink(outside.join("secret.txt"), root.join("a.txt")).unwrap();
    assert!(write(&root, "a.txt", b"x", None).is_err());
    assert!(write(&root, "a.txt", b"x", Some(&sha("keep"))).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "keep"
    );
    assert!(std::fs::symlink_metadata(root.join("a.txt"))
        .unwrap()
        .file_type()
        .is_symlink());
    // A folder on the way that is a link.
    std::os::unix::fs::symlink(&outside, root.join("sub")).unwrap();
    assert!(write(&root, "sub/secret.txt", b"x", None).is_err());
    assert!(write(&root, "sub/new.txt", b"x", None).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("secret.txt")).unwrap(),
        "keep"
    );
    assert!(!outside.join("new.txt").exists());
    assert!(leftovers(&outside).is_empty() && leftovers(&root).is_empty());
}

#[test]
fn a_path_that_leaves_the_folder_or_names_git_is_refused() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    std::fs::create_dir_all(root.join(".git/hooks")).unwrap();
    for rel in [
        "",
        "../x.txt",
        "a/../../x.txt",
        "/etc/passwd",
        ".git/hooks/pre-commit",
        "sub/.GIT/config",
        "./a.txt",
    ] {
        let e = write(&root, rel, b"x", None).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::NotFound, "{rel}");
    }
    assert!(!tmp.path().join("x.txt").exists());
    assert!(!root.join(".git/hooks/pre-commit").exists());
}

#[test]
fn names_windows_reads_as_another_are_known() {
    for name in [
        "a.txt:x",
        "a.txt::$DATA",
        ".git.",
        ".git ",
        "notes.",
        "GIT~1",
        "PROGRA~2.TXT",
        "CON",
        "con",
        "nul.txt",
        "Aux.md",
        "COM1",
        "lpt9.log",
        "COM¹",
        "CONOUT$",
        "a<b",
        "a|b",
        "a?b",
        "a*b",
        "a\"b",
        "tab\tname",
    ] {
        assert!(windows_name_refused(name), "{name}");
    }
    for name in [
        "report.md",
        ".gitignore",
        "console.log",
        "com10",
        "computer.txt",
        "nullable.rs",
        "~backup",
        "a~b",
        "file.tar.gz",
        "auxiliary.md",
    ] {
        assert!(!windows_name_refused(name), "{name}");
    }
}

#[cfg(windows)]
#[test]
fn a_name_windows_reads_as_another_is_refused_there() {
    for rel in [
        "docs/a.md:x",
        "sub/.git./config",
        "GIT~1/config",
        "out/nul.txt",
        "report.md ",
    ] {
        assert_eq!(
            checked(rel).unwrap_err().code,
            ApiErrorCode::NotFound,
            "{rel}"
        );
    }
    assert!(checked("docs/report.md").is_ok());
}

#[test]
fn opened_states() {
    // Text that can be edited.
    let o = opened(
        "a.ts",
        Some(b"let a = 1;\n"),
        11,
        Some("let a = 0;\n".into()),
        None,
    );
    assert!(o.editable && o.why.is_none());
    assert_eq!(o.text.as_deref(), Some("let a = 1;\n"));
    assert_eq!(o.sha256, crate::skill_store::sha256_hex(b"let a = 1;\n"));
    assert_eq!(o.base.as_deref(), Some("let a = 0;\n"));
    assert_eq!(o.language, "ts");

    // Binary.
    let bin = b"\x00\x01\x02\x03";
    let o = opened("x.bin", Some(bin), 4, None, None);
    assert!(!o.editable && o.text.is_none());
    assert!(o.why.as_deref().unwrap().contains("binary"), "{:?}", o.why);
    let o = opened("x.txt", Some(b"\xff\xfe bad"), 6, None, None);
    assert!(!o.editable && o.why.as_deref().unwrap().contains("binary"));

    // Larger than can be edited, still shown.
    let big = "a".repeat(MAX_EDIT as usize + 1);
    let o = opened(
        "big.txt",
        Some(big.as_bytes()),
        MAX_EDIT + 1,
        Some("a".into()),
        None,
    );
    assert!(!o.editable && o.text.is_some() && o.base.is_none());
    assert!(o.why.as_deref().unwrap().contains("too large to edit"));
    let lines = "x\n".repeat(MAX_EDIT_LINES + 1);
    let o = opened(
        "l.txt",
        Some(lines.as_bytes()),
        lines.len() as u64,
        None,
        None,
    );
    assert!(!o.editable && o.text.is_some());
    assert!(o.why.as_deref().unwrap().contains("too large to edit"));
    let lines = "x\n".repeat(MAX_EDIT_LINES);
    let o = opened(
        "l.txt",
        Some(lines.as_bytes()),
        lines.len() as u64,
        None,
        None,
    );
    assert!(o.editable, "{:?}", o.why);

    // Larger than is shown: nothing read.
    let o = opened("huge.txt", None, 6 << 20, None, None);
    assert!(!o.editable && o.text.is_none());
    assert!(o.why.as_deref().unwrap().contains("too large"));

    // A Git LFS pointer.
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 9\n";
    let o = opened(
        "p.bin",
        Some(pointer.as_bytes()),
        pointer.len() as u64,
        None,
        None,
    );
    assert!(!o.editable && o.text.is_some());
    assert!(o.why.as_deref().unwrap().contains("Git LFS"));
    let o = opened("p.bin", Some(pointer.as_bytes()), 9, Some("b".into()), None);
    assert!(o.base.is_none(), "a read-only file has no base");

    // Read-only for a reason of the caller's.
    let o = opened(
        "a.rs",
        Some(b"x"),
        1,
        Some("y".into()),
        Some(EARLIER_BRANCH.into()),
    );
    assert!(!o.editable && o.text.is_some() && o.base.is_none());
    assert_eq!(o.why.as_deref(), Some(EARLIER_BRANCH));
}

#[test]
fn language_from_extension() {
    for (path, lang) in [
        ("x.ts", "ts"),
        ("src/a.RS", "rs"),
        ("README.md", "md"),
        ("Makefile", ""),
        (".env", ""),
        ("dir.d/file", ""),
        ("a.tar.gz", "gz"),
    ] {
        assert_eq!(language(path), lang, "{path}");
    }
}

#[test]
fn text_past_the_edit_limits_is_refused() {
    let many = "x\n".repeat(MAX_EDIT_LINES + 1);
    let big = "a".repeat(MAX_EDIT as usize + 1);
    for text in [&many, &big] {
        let e = check_text(text).unwrap_err();
        assert_eq!(
            (e.code, &*e.message),
            (ApiErrorCode::InvalidInput, TOO_LARGE_TO_EDIT)
        );
    }
    assert!(check_text(&"x\n".repeat(MAX_EDIT_LINES)).is_ok());
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(root.join("a.txt"), "one").unwrap();
    for text in [&many, &big] {
        let e = write(root, "a.txt", text.as_bytes(), None).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::InvalidInput);
    }
    let e = write(root, "a.txt", b"\xff\xfe", None).unwrap_err();
    assert_eq!(e.code, ApiErrorCode::InvalidInput);
    assert_eq!(std::fs::read_to_string(root.join("a.txt")).unwrap(), "one");
    assert!(leftovers(root).is_empty());
}

/// What is there now must be editable, also for a save that is forced.
#[test]
fn a_file_that_cannot_be_edited_is_never_replaced() {
    let pointer = "version https://git-lfs.github.com/spec/v1\noid sha256:abc\nsize 9\n";
    let big = "a".repeat(MAX_EDIT as usize + 1);
    let lines = "x\n".repeat(MAX_EDIT_LINES + 1);
    let huge = vec![b'a'; (crate::file_view::MAX_BYTES + 1) as usize];
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let cases: [(&str, &[u8]); 5] = [
        ("bin.dat", b"\x00\x01"),
        ("p.bin", pointer.as_bytes()),
        ("big.txt", big.as_bytes()),
        ("lines.txt", lines.as_bytes()),
        ("huge.txt", &huge),
    ];
    for (name, bytes) in cases {
        std::fs::write(root.join(name), bytes).unwrap();
        let sha = crate::skill_store::sha256_hex(bytes);
        for expect in [None, Some(sha.as_str())] {
            let e = write(root, name, b"text", expect).unwrap_err();
            assert_eq!(
                (e.code, &*e.message),
                (ApiErrorCode::InvalidInput, CANT_EDIT),
                "{name}"
            );
        }
        assert_eq!(std::fs::read(root.join(name)).unwrap(), bytes, "{name}");
    }
    assert!(leftovers(root).is_empty());
    assert!(check_current(None, 6 << 20).is_err());
    assert!(check_current(Some(b"fine\n"), 5).is_ok());
}

/// One kind of line break is kept by the editor (LF, or CRLF throughout);
/// a file that mixes them, or has a lone CR, would be saved with other
/// line breaks than it had: it opens read-only, and is never replaced.
#[test]
fn a_file_that_mixes_line_endings_is_read_only() {
    for ok in ["a\nb\n", "a\r\nb\r\n", "no break", ""] {
        let o = opened("a.txt", Some(ok.as_bytes()), ok.len() as u64, None, None);
        assert!(o.editable, "{ok:?}: {:?}", o.why);
    }
    for mixed in ["a\r\nb\n", "a\nb\r\n", "a\rb\r", "a\r", "a\r\nb\rc\r\n"] {
        let o = opened(
            "a.txt",
            Some(mixed.as_bytes()),
            mixed.len() as u64,
            Some("a\n".into()),
            None,
        );
        assert!(!o.editable && o.base.is_none(), "{mixed:?}");
        assert_eq!(o.text.as_deref(), Some(mixed));
        assert_eq!(o.why.as_deref(), Some(MIXED_LINE_ENDINGS), "{mixed:?}");
    }
    // Saving over one is refused, forced or not, and it stays as it was.
    let tmp = tempfile::tempdir().unwrap();
    let mixed = b"one\r\ntwo\nthree\r\n";
    std::fs::write(tmp.path().join("m.txt"), mixed).unwrap();
    let sha = crate::skill_store::sha256_hex(mixed);
    for expect in [None, Some(sha.as_str())] {
        let e = write(tmp.path(), "m.txt", b"one\ntwo\nthree\n", expect).unwrap_err();
        assert_eq!(
            (e.code, &*e.message),
            (ApiErrorCode::InvalidInput, CANT_EDIT)
        );
    }
    assert_eq!(std::fs::read(tmp.path().join("m.txt")).unwrap(), mixed);
}

/// A sandbox the app is removing: nothing is saved or committed, and a file
/// opens read-only, saying why.
#[test]
fn a_sandbox_being_removed_is_read_only() {
    assert!(refuse_removing(false).is_ok());
    let e = refuse_removing(true).unwrap_err();
    assert_eq!(
        (e.code, &*e.message),
        (ApiErrorCode::Conflict, BEING_REMOVED)
    );
    assert_eq!(BEING_REMOVED, "This sandbox is being removed.");
    let o = opened("a.ts", Some(b"x\n"), 2, Some("y\n".into()), None);
    assert_eq!(while_removing(o.clone(), false), o);
    let ro = while_removing(o, true);
    assert!(!ro.editable && ro.base.is_none());
    assert_eq!(ro.text.as_deref(), Some("x\n"));
    assert_eq!(ro.why.as_deref(), Some(BEING_REMOVED));
    // A file read-only already keeps its own reason.
    let bin = opened("b.bin", Some(b"\x00"), 1, None, None);
    assert_eq!(while_removing(bin.clone(), true).why, bin.why);
}

/// A sandbox with no project: a paused one is resumed to edit its files, one
/// that does not run is started.
#[test]
fn a_paused_sandbox_says_resume() {
    assert_eq!(guest_edit_off(true, false), None);
    assert_eq!(guest_edit_off(true, true), Some(RESUME_TO_EDIT));
    assert_eq!(guest_edit_off(false, true), Some(RESUME_TO_EDIT));
    assert_eq!(guest_edit_off(false, false), Some(START_TO_EDIT));
    assert_eq!(RESUME_TO_EDIT, "Resume the sandbox to edit its files.");
}
