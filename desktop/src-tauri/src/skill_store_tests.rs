use super::*;
use crate::entry_store::EntryPicks;
use crate::error::ApiErrorCode;

fn settings_in(dir: &std::path::Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn input(name: &str, body: &str) -> SkillInput {
    SkillInput {
        id: None,
        name: name.into(),
        description: format!("{name} skill"),
        when_to_use: String::new(),
        allowed_tools: Vec::new(),
        paths: Vec::new(),
        body: body.into(),
        default: false,
    }
}

fn def(name: &str) -> SkillDef {
    SkillDef {
        name: name.into(),
        description: "From the catalog".into(),
        content: "# Steps\n\nDo it.".into(),
        version: "1.0".into(),
        tags: vec!["testing".into()],
        when_to_use: String::new(),
        allowed_tools: Vec::new(),
        user_invocable: None,
        paths: Vec::new(),
    }
}

fn entry(id: &str, default: bool) -> SkillEntry {
    SkillEntry {
        id: id.into(),
        name: id.into(),
        default,
        ..Default::default()
    }
}

#[test]
fn rejects_bad_name() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    for (name, want) in [
        ("Bad Name", "Name: Lowercase letters, digits and - only"),
        ("", "Name: Fill in this field."),
        (&"a".repeat(65), "Name: Use at most 64 characters"),
        ("-tdd", "Name: Start with a letter or digit"),
    ] {
        let err = save(&settings, dir.path(), input(name, "x")).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict, "{name}");
        assert_eq!(err.message, want);
    }
    assert!(list(&settings).is_empty());
    assert!(!skills_dir(dir.path()).exists());
}

#[test]
fn rejects_duplicate_name() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    save(&settings, dir.path(), input("tdd", "a")).unwrap();
    let err = save(&settings, dir.path(), input("tdd", "b")).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(err.message, "tdd exists");
    let err = add_def(&settings, dir.path(), def("tdd"), SkillSource::default()).unwrap_err();
    assert_eq!(err.message, "tdd exists");
    assert_eq!(list(&settings).len(), 1);
}

#[test]
fn rejects_skill_md_over_252k() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    // The file around an empty body: frontmatter plus the closing newline.
    let empty = SkillDef {
        name: "big".into(),
        description: "big skill".into(),
        content: String::new(),
        version: String::new(),
        tags: Vec::new(),
        when_to_use: String::new(),
        allowed_tools: Vec::new(),
        user_invocable: None,
        paths: Vec::new(),
    };
    // The frontmatter (ending in a blank line); `render` adds a final
    // newline to a body without one.
    let overhead = render(&empty).unwrap().len();
    let fits = SKILL_FILE_MAX - overhead - 1;
    let err = save(&settings, dir.path(), input("big", &"x".repeat(fits + 1))).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(err.message, "Skill is too large: at most 252 KiB");
    let mut over = def("big");
    over.content = "x".repeat(SKILL_FILE_MAX);
    let err = add_def(&settings, dir.path(), over, SkillSource::default()).unwrap_err();
    assert_eq!(err.message, "Skill is too large: at most 252 KiB");
    assert!(list(&settings).is_empty());
    let e = save(&settings, dir.path(), input("big", &"x".repeat(fits))).unwrap();
    let len = std::fs::metadata(skill_file(dir.path(), &e.id))
        .unwrap()
        .len();
    assert_eq!(len as usize, SKILL_FILE_MAX);
}

#[test]
fn save_writes_content_and_hash() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let e = save(&settings, dir.path(), input("tdd", "# TDD\n\nRed, green.")).unwrap();
    assert!(crate::entry_store::valid_id(&e.id));
    assert_eq!(e.source, SkillSource::Custom { from: None });
    assert_eq!(e.description, "tdd skill");
    let file = skill_file(dir.path(), &e.id);
    let bytes = std::fs::read(&file).unwrap();
    assert_eq!(e.content_hash, sha256_hex(&bytes));
    assert_eq!(e.content_hash.len(), 64);
    assert!(e.changed_ms > 0);
    // No temp file left next to it.
    let names: Vec<_> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|d| d.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("SKILL.md")]);
    assert_eq!(list(&settings), vec![e.clone()]);
    // The settings file keeps the entry, not the body.
    let text = std::fs::read_to_string(crate::settings_store::settings_file(dir.path())).unwrap();
    assert!(text.contains(&e.id));
    assert!(!text.contains("Red, green."));
    // Reloaded from disk: the same entry.
    assert_eq!(list(&settings_in(dir.path())), vec![e]);
}

#[test]
fn input_round_trips_through_the_parser() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let mut i = input("review", "# Review\n\n---\n\nLook: \"quotes\" and: colons.");
    i.description = "Review: a \"careful\" one\n# not a comment".into();
    i.when_to_use = "When the user asks for a review".into();
    i.allowed_tools = vec!["Read".into(), "Bash(git diff:*)".into()];
    i.paths = vec!["src/**/*.rs".into()];
    let e = save(&settings, dir.path(), i.clone()).unwrap();
    let got = content(dir.path(), &e.id).unwrap();
    assert_eq!(got.name, i.name);
    assert_eq!(got.description, i.description);
    assert_eq!(got.when_to_use, i.when_to_use);
    assert_eq!(got.allowed_tools, i.allowed_tools);
    assert_eq!(got.paths, i.paths);
    assert_eq!(got.content, i.body);
    // Empty lists and when_to_use are left out of the frontmatter.
    let plain = save(&settings, dir.path(), input("plain", "Body.")).unwrap();
    let text = std::fs::read_to_string(skill_file(dir.path(), &plain.id)).unwrap();
    assert!(!text.contains("when_to_use"));
    assert!(!text.contains("allowed_tools"));
    assert!(!text.contains("paths"));
}

#[test]
fn add_def_keeps_catalog_fields() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let source = SkillSource::Catalog {
        catalog: "public".into(),
        url: Some("https://example.test/tdd/SKILL.md".into()),
    };
    let e = add_def(&settings, dir.path(), def("tdd"), source.clone()).unwrap();
    assert_eq!(e.source, source);
    assert_eq!(e.description, "From the catalog");
    let got = content(dir.path(), &e.id).unwrap();
    assert_eq!(got.version, "1.0");
    assert_eq!(got.tags, vec!["testing".to_string()]);
    assert_eq!(got.content, "# Steps\n\nDo it.");
    let err = add_def(
        &settings,
        dir.path(),
        def("Not Valid"),
        SkillSource::default(),
    )
    .unwrap_err();
    assert_eq!(err.message, "Name: Lowercase letters, digits and - only");
}

#[test]
fn edit_of_catalog_skill_becomes_custom() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let url = "https://example.test/skills/tdd/SKILL.md".to_string();
    let source = SkillSource::Catalog {
        catalog: "nanosandbox".into(),
        url: Some(url.clone()),
    };
    let added = add_def(&settings, dir.path(), def("tdd"), source).unwrap();
    let mut edit = input("tdd", "# Mine now");
    edit.id = Some(added.id.clone());
    let e = save(&settings, dir.path(), edit).unwrap();
    assert_eq!(e.id, added.id);
    assert_eq!(e.source, SkillSource::Custom { from: Some(url) });
    assert_ne!(e.content_hash, added.content_hash);
    assert!(e.changed_ms > added.changed_ms);
    let got = content(dir.path(), &e.id).unwrap();
    assert_eq!(got.content, "# Mine now");
    // Fields the editor does not show are kept.
    assert_eq!(got.version, "1.0");
    assert_eq!(got.tags, vec!["testing".to_string()]);
    assert_eq!(list(&settings), vec![e]);

    // An imported skill stays imported.
    let imp = add_def(
        &settings,
        dir.path(),
        def("imp"),
        SkillSource::Imported {
            from: "/tmp/x/SKILL.md".into(),
        },
    )
    .unwrap();
    let mut edit = input("imp", "changed");
    edit.id = Some(imp.id.clone());
    assert_eq!(
        save(&settings, dir.path(), edit).unwrap().source,
        imp.source
    );
}

#[test]
fn edit_of_unknown_id_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let mut edit = input("tdd", "x");
    edit.id = Some("0123456789abcdef".into());
    let err = save(&settings, dir.path(), edit).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
    assert!(!skills_dir(dir.path()).exists());
}

#[test]
fn set_default_switches_and_raises_changed_ms() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let e = save(&settings, dir.path(), input("tdd", "x")).unwrap();
    let on = set_default(&settings, &e.id, true).unwrap();
    assert!(on.default);
    assert!(on.changed_ms > e.changed_ms);
    assert_eq!(list(&settings), vec![on.clone()]);
    let same = set_default(&settings, &e.id, true).unwrap();
    assert_eq!(same, on);
    let err = set_default(&settings, "0123456789abcdef", true).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
}

#[test]
fn delete_removes_folder() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let keep = save(&settings, dir.path(), input("keep", "k")).unwrap();
    let gone = save(&settings, dir.path(), input("gone", "g")).unwrap();
    let folder = skill_file(dir.path(), &gone.id)
        .parent()
        .unwrap()
        .to_path_buf();
    assert!(folder.is_dir());
    delete(&settings, dir.path(), &gone.id).unwrap();
    assert!(!folder.exists());
    assert_eq!(list(&settings), vec![keep.clone()]);
    assert!(skill_file(dir.path(), &keep.id).is_file());
    let err = delete(&settings, dir.path(), &gone.id).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
    let err = content(dir.path(), &gone.id).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
}

#[test]
fn ids_that_are_not_ids_never_reach_the_disk() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    for id in ["../settings", "", "ABCDEF0123456789"] {
        assert_eq!(
            content(dir.path(), id).unwrap_err().code,
            ApiErrorCode::NotFound
        );
        assert_eq!(
            delete(&settings, dir.path(), id).unwrap_err().code,
            ApiErrorCode::NotFound
        );
    }
}

#[test]
fn effective_defaults_minus_excluded_plus_picked() {
    let entries = vec![
        entry("a", true),
        entry("b", true),
        entry("c", false),
        entry("d", false),
    ];
    let picks = EntryPicks {
        picked: vec!["d".into(), "gone".into(), "a".into()],
        excluded: vec!["b".into()],
    };
    let got: Vec<&str> = effective(&entries, &picks)
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(got, vec!["a", "d"]);
    let all: Vec<&str> = effective(&entries, &EntryPicks::default())
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(all, vec!["a", "b"]);
}

#[test]
fn settings_drop_bad_skill_entries_and_refuse_generic_patches() {
    let dir = tempfile::tempdir().unwrap();
    let file = crate::settings_store::settings_file(dir.path());
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let good = serde_json::json!({
        "id": "0123456789abcdef", "name": "tdd", "description": "", "source": {"kind": "custom"},
        "default": false, "content_hash": "", "changed_ms": 1
    });
    let text = serde_json::json!({
        "version": 1,
        "skills": { "entries": [
            good,
            {"id": "0123456789abcdee", "name": "Bad Name", "source": {"kind": "custom"}},
            {"id": "0123456789abcdef", "name": "again", "source": {"kind": "custom"}},
            {"id": "0123456789abcded", "name": "tdd", "source": {"kind": "custom"}},
            {"id": "0123456789abcdec", "name": "odd", "source": {"kind": "nope"}},
            "not an entry"
        ]}
    });
    std::fs::write(&file, text.to_string()).unwrap();
    let view = crate::settings_store::load(&file);
    let ids: Vec<&str> = view
        .settings
        .skills
        .entries
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(ids, vec!["0123456789abcdef"]);
    assert_eq!(view.notices.len(), 5, "{:?}", view.notices);

    let settings = SettingsStore::open(file);
    let patch = serde_json::json!({ "skills": { "entries": [] } });
    let err = crate::settings_store::generic_patch(&settings.get(), &patch).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
}

#[test]
fn older_custom_source_without_from_loads() {
    let e: SkillEntry = serde_json::from_value(serde_json::json!({
        "id": "0123456789abcdef", "name": "tdd", "source": {"kind": "custom"}
    }))
    .unwrap();
    assert_eq!(e.source, SkillSource::Custom { from: None });
    let v = serde_json::to_value(SkillSource::Custom {
        from: Some("https://x.test/a".into()),
    })
    .unwrap();
    assert_eq!(
        v,
        serde_json::json!({"kind": "custom", "from": "https://x.test/a"})
    );
}

#[test]
fn edit_refuses_when_the_stored_file_is_unreadable() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let e = save(&settings, dir.path(), input("tdd", "x")).unwrap();
    let file = skill_file(dir.path(), &e.id);
    std::fs::write(&file, "---\nname: [unclosed\n---\nbody").unwrap();
    let mut edit = input("tdd", "y");
    edit.id = Some(e.id.clone());
    let err = save(&settings, dir.path(), edit).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(list(&settings), vec![e]);
}
