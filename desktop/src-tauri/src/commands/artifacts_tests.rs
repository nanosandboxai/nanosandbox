use super::*;

fn settings_in(dir: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

#[test]
fn each_file_is_checked_and_added_on_its_own() {
    let home = tempfile::tempdir().unwrap();
    let from = tempfile::tempdir().unwrap();
    let s = settings_in(home.path());
    std::fs::write(from.path().join("a.txt"), "a").unwrap();
    std::fs::create_dir(from.path().join("docs")).unwrap();
    let path = |n: &str| from.path().join(n).display().to_string();

    let checked = check(vec![path("a.txt"), path("docs")]);
    assert_eq!((checked[0].size, &checked[0].problem), (1, &None));
    assert_eq!(checked[1].name, "docs");
    assert!(checked[1].problem.as_ref().unwrap().contains("folder"));

    let item = |n: &str| NewArtifact {
        path: path(n),
        name: n.into(),
        replace: false,
    };
    let out = add(
        &s,
        home.path(),
        vec![item("docs"), item("a.txt"), item("a.txt")],
        &Given::All,
    );
    let errors: Vec<bool> = out.iter().map(|r| r.error.is_some()).collect();
    assert_eq!(errors, [true, false, true]);
}

#[test]
fn a_new_sandbox_gets_library_files_then_its_own() {
    let home = tempfile::tempdir().unwrap();
    let from = tempfile::tempdir().unwrap();
    let s = settings_in(home.path());
    let own = from.path().join("own.txt");
    std::fs::write(&own, "own").unwrap();
    artifact_store::add(
        &s,
        home.path(),
        "lib.txt",
        &mut &b"lib"[..],
        Given::All,
        false,
    )
    .unwrap();
    let picks = ArtifactPicks {
        files: vec![
            own.display().to_string(),
            from.path().join("gone").display().to_string(),
        ],
        ..Default::default()
    };
    let (gives, problems) = gives(&artifact_store::list(&s), home.path(), &picks, None);
    let got: Vec<(&str, bool)> = gives
        .iter()
        .map(|g| (g.name.as_str(), g.from.is_some()))
        .collect();
    assert_eq!(got, [("lib.txt", true), ("own.txt", false)]);
    assert_eq!(problems.len(), 1);
}
