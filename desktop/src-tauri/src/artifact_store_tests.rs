use super::*;

fn settings_in(dir: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn put(s: &SettingsStore, home: &Path, name: &str, text: &str, given: Given) -> ArtifactEntry {
    add(s, home, name, &mut text.as_bytes(), given, false).unwrap()
}

fn stored(home: &Path, id: &str) -> String {
    std::fs::read_to_string(content_file(home, id)).unwrap()
}

#[test]
fn a_file_is_added_replaced_edited_and_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let s = settings_in(home);
    let a = put(&s, home, "brand.pdf", "v1", Given::All);
    assert_eq!((a.size, stored(home, &a.id).as_str()), (2, "v1"));
    assert_eq!(a.content_hash, crate::skill_store::sha256_hex(b"v1"));

    // The name is taken: refused, and nothing is left behind.
    let err = add(&s, home, "brand.pdf", &mut &b"v2"[..], Given::Picked, false).unwrap_err();
    assert_eq!(err.message, "brand.pdf is in Artifacts already");
    assert_eq!(stored(home, &a.id), "v1");

    // Replaced on purpose: same id, new content.
    let b = add(&s, home, "brand.pdf", &mut &b"v2!"[..], Given::Picked, true).unwrap();
    assert_eq!((&b.id, b.size, &b.given), (&a.id, 3, &Given::Picked));
    assert!(b.changed_ms > a.changed_ms && b.content_hash != a.content_hash);
    assert_eq!(stored(home, &a.id), "v2!");

    // A rename keeps the content and its time; another file's name is refused.
    put(&s, home, "notes.md", "n", Given::Picked);
    let c = edit(&s, home, &a.id, "book.pdf", Given::All, None).unwrap();
    assert_eq!((c.changed_ms, c.size), (b.changed_ms, 3));
    assert!(edit(&s, home, &a.id, "notes.md", Given::All, None).is_err());
    let d = edit(
        &s,
        home,
        &a.id,
        "book.pdf",
        Given::All,
        Some(&mut &b"v3"[..]),
    )
    .unwrap();
    assert!(d.changed_ms > c.changed_ms);
    assert_eq!(stored(home, &a.id), "v3");

    // It is read back from settings.json; the content is not in there.
    assert_eq!(list(&settings_in(home)).len(), 2);
    delete(&s, home, &a.id).unwrap();
    assert!(!dir_of(home, &a.id).exists());
    assert_eq!(list(&s).len(), 1);
    assert_eq!(
        delete(&s, home, &a.id).unwrap_err().code,
        ApiErrorCode::NotFound
    );
    assert!(delete(&s, home, "../..").is_err());
    // No temp file stays.
    assert_eq!(std::fs::read_dir(super::dir(home)).unwrap().count(), 1);
}

fn dir_of(home: &Path, id: &str) -> PathBuf {
    super::dir(home).join(id)
}

#[test]
fn who_starts_with_a_file() {
    let dir = tempfile::tempdir().unwrap();
    let s = settings_in(dir.path());
    // Only absolute paths are kept, and Windows wants a drive for that.
    let (app_dir, other_dir) = match cfg!(windows) {
        true => ("C:/p/app", "C:/p/other"),
        false => ("/p/app", "/p/other"),
    };
    let app_slash = format!("{app_dir}/");
    let some = |paths: &[&str]| Given::Projects {
        paths: paths.iter().map(|p| p.to_string()).collect(),
    };
    let all = put(&s, dir.path(), "all", "a", Given::All);
    let app = put(&s, dir.path(), "app", "b", some(&[&app_slash, app_dir]));
    let pick = put(&s, dir.path(), "pick", "c", Given::Picked);
    assert_eq!(app.given, some(&[app_dir]));
    assert!(add(&s, dir.path(), "none", &mut &b""[..], some(&["rel"]), false).is_err());

    let lib = list(&s);
    let names = |picks: &ArtifactPicks, project| -> Vec<String> {
        effective(&lib, picks, project)
            .iter()
            .map(|e| e.name.clone())
            .collect()
    };
    let none = ArtifactPicks::default();
    assert_eq!(names(&none, None), ["all"]);
    assert_eq!(names(&none, Some(app_dir)), ["all", "app"]);
    assert_eq!(names(&none, Some(other_dir)), ["all"]);
    let picks = ArtifactPicks {
        picked: vec![pick.id.clone(), "gone".into()],
        excluded: vec![all.id.clone()],
        files: vec![],
    };
    assert_eq!(names(&picks, Some(&app_slash)), ["app", "pick"]);
}

#[test]
fn only_a_plain_file_is_taken() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("a.txt");
    std::fs::write(&file, "hi").unwrap();
    let (_, name, size) = open(&file).unwrap();
    assert_eq!((name.as_str(), size), ("a.txt", 2));
    let why = |p: &Path| open(p).unwrap_err().message;
    assert!(why(dir.path()).contains("is a folder"));
    assert!(why(&dir.path().join("gone")).contains("can't be read"));
    #[cfg(unix)]
    {
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&file, &link).unwrap();
        assert!(why(&link).contains("is a link"));
    }
    let big = dir.path().join("big");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(ARTIFACT_MAX + 1)
        .unwrap();
    assert!(why(&big).starts_with("File too large"));
}

#[test]
fn a_second_file_of_a_name_gets_a_number() {
    let taken = |n: &str| ["a.pdf", "a-2.pdf", ".env", "Makefile"].contains(&n);
    assert_eq!(free_name("b.pdf", &taken), "b.pdf");
    assert_eq!(free_name("a.pdf", &taken), "a-3.pdf");
    assert_eq!(free_name(".env", &taken), ".env-2");
    assert_eq!(free_name("Makefile", &taken), "Makefile-2");
}

#[test]
fn export_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let out = tempfile::tempdir().unwrap();
    let s = settings_in(dir.path());
    let e = put(&s, dir.path(), "a.txt", "mine", Given::Picked);
    std::fs::write(out.path().join("a.txt"), "theirs").unwrap();
    let to = export(&s, dir.path(), &e.id, out.path()).unwrap();
    assert_eq!(to, out.path().join("a-2.txt"));
    assert_eq!(std::fs::read_to_string(to).unwrap(), "mine");
    assert_eq!(
        std::fs::read_to_string(out.path().join("a.txt")).unwrap(),
        "theirs"
    );
}

#[test]
fn damaged_entries_are_ignored_with_a_notice() {
    let ok = "\"id\": \"0123456789abcdef\", \"name\": \"a\"";
    let value: Value = serde_json::from_str(&format!(
        r#"{{ "artifacts": {{ "entries": [
            {{ {ok}, "given": {{ "to": "all" }}, "later": 1 }},
            {{ {ok} }},
            {{ "id": "x", "name": "b" }},
            {{ "id": "0123456789abcde0", "name": "../c" }},
            7
        ] }} }}"#
    ))
    .unwrap();
    let (s, notices) = crate::settings_store::from_value(&value);
    assert_eq!(s.artifacts.entries.len(), 1);
    assert_eq!(s.artifacts.entries[0].given, Given::All);
    assert_eq!(s.artifacts.entries[0].extra["later"], 1);
    assert_eq!(notices.len(), 4, "{notices:?}");
    let patch = serde_json::json!({ "artifacts": { "entries": [] } });
    let err = crate::settings_store::generic_patch(&s, &patch).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
}
