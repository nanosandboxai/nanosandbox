use nanosb_client::testserver::FakeHelper;

use super::*;
use crate::artifact_store::Given;

const OK: &str = r#"{"type":"ok","version":"1"}"#;

fn entry(id: &str, name: &str, hash: &str) -> ArtifactEntry {
    ArtifactEntry {
        id: id.into(),
        name: name.into(),
        size: 2,
        content_hash: hash.into(),
        given: Given::Picked,
        ..Default::default()
    }
}

fn put_of(name: &str, id: Option<&str>, hash: Option<&str>) -> Put {
    Put {
        name: name.into(),
        id: id.map(Into::into),
        hash: hash.map(Into::into),
        size: 2,
        modified_ms: Some(10),
    }
}

fn there_of(name: &str, size: u64, at: Option<u64>) -> There {
    There {
        name: name.into(),
        size,
        modified_ms: at,
    }
}

fn row<'a>(rows: &'a [SandboxArtifact], name: &str) -> &'a SandboxArtifact {
    rows.iter().find(|r| r.name == name).unwrap()
}

#[test]
fn the_panel_tells_what_is_newer_changed_and_missing() {
    let record = Record {
        version: 1,
        files: vec![
            put_of("same", Some("a"), Some("1")),
            put_of("newer", Some("b"), Some("1")),
            put_of("edited", None, None),
            put_of("gone", Some("a"), Some("1")),
            put_of("gone-own", None, None),
            put_of("unlisted", Some("x"), Some("1")),
        ],
    };
    let lib = [entry("a", "same", "1"), entry("b", "newer", "2")];
    let now = [
        there_of("same", 2, Some(10)),
        there_of("newer", 2, None),
        there_of("edited", 2, Some(11)),
        there_of("unlisted", 2, Some(10)),
        there_of("from-tui", 5, None),
    ];
    let rows = view(&record, Some(&now), &lib);
    let flags = |n: &str| {
        let r = row(&rows, n);
        (r.library.is_some(), r.newer, r.changed, r.missing)
    };
    assert_eq!(flags("same"), (true, false, false, false));
    assert_eq!(flags("newer"), (true, true, false, false));
    assert_eq!(flags("edited"), (false, false, true, false));
    // The library can bring it back; a file only the sandbox had is no more.
    assert_eq!(flags("gone"), (true, false, false, true));
    assert!(!rows.iter().any(|r| r.name == "gone-own"));
    // Deleted from the library: a file of the sandbox alone.
    assert_eq!(flags("unlisted"), (false, false, false, false));
    let tui = row(&rows, "from-tui");
    assert_eq!(
        (tui.size, tui.path.as_str()),
        (5, "/home/developer/.uploads/from-tui")
    );

    // Not running: the record alone, nothing is missing.
    let rows = view(&record, None, &lib);
    assert_eq!(rows.len(), 6);
    assert!(rows.iter().all(|r| !r.missing && !r.changed));
}

#[test]
fn names_that_are_taken_get_a_number() {
    let give = |name: &str| Give {
        host: PathBuf::from("/x"),
        name: name.into(),
        size: 1,
        from: None,
    };
    let mut gives = [give("a.pdf"), give("b"), give("b")];
    number(&mut gives, &[there_of("a.pdf", 1, None)]);
    let names: Vec<&str> = gives.iter().map(|g| g.name.as_str()).collect();
    assert_eq!(names, ["a-2.pdf", "b", "b-2"]);
}

#[test]
fn a_recreate_puts_only_what_is_gone() {
    let record = Record {
        version: 1,
        files: vec![
            put_of("lib-2", Some("a"), Some("1")),
            put_of("own", None, None),
        ],
    };
    let give = |name: &str, id: Option<&str>| Give {
        host: PathBuf::from("/x"),
        name: name.into(),
        size: 1,
        from: id.map(|i| (i.to_string(), "1".to_string())),
    };
    let there = [there_of("lib-2", 2, None), there_of("own", 2, None)];
    assert!(has(&record, &there, &give("lib", Some("a"))));
    assert!(has(&record, &there, &give("own", None)));
    assert!(!has(&record, &there, &give("lib", Some("b"))));
    assert!(!has(&record, &[], &give("own", None)));
}

#[test]
fn put_writes_as_the_user_and_records_each_file() {
    let home = tempfile::tempdir().unwrap();
    let host = home.path().join("a.txt");
    std::fs::write(&host, "hi").unwrap();
    let h = FakeHelper::start();
    // mkdir, write (open + end), stat.
    for _ in 0..3 {
        h.push_script(OK);
    }
    h.push_script(r#"{"type":"fs_stat","path":"/x","is_dir":false,"size":2,"modified_ms":77}"#);
    let client = SandboxClient::connect(h.path()).unwrap();
    let give = Give {
        host,
        name: "a.txt".into(),
        size: 2,
        from: Some(("a".into(), "1".into())),
    };
    put(home.path(), &client.sandbox("box"), &[give], &mut |_, _| {}).unwrap();
    let reqs = h.requests();
    assert!(reqs[0].contains(r#""type":"fs_mkdir""#), "{reqs:?}");
    assert!(
        reqs[1].contains("/home/developer/.uploads/a.txt"),
        "{reqs:?}"
    );
    assert!(
        reqs[..2]
            .iter()
            .all(|r| r.contains(r#""workload_user":true"#)),
        "{reqs:?}"
    );
    let record = load(home.path(), "box").unwrap();
    assert_eq!(record.files.len(), 1);
    assert_eq!(record.files[0].id.as_deref(), Some("a"));
    assert_eq!(record.files[0].modified_ms, Some(77));

    assert_eq!(users(home.path(), "a"), ["box"]);
    assert!(users(home.path(), "b").is_empty());

    // Kept in the library later: the same file under its new entry.
    adopt(
        home.path(),
        "box",
        &guest_path("a.txt"),
        &entry("b", "a.txt", "2"),
    )
    .unwrap();
    adopt(
        home.path(),
        "box",
        "/home/developer/report.pdf",
        &entry("c", "report.pdf", "2"),
    )
    .unwrap();
    assert_eq!(load(home.path(), "box").unwrap().files.len(), 1);
    assert_eq!(users(home.path(), "b"), ["box"]);

    forget(home.path(), "box").unwrap();
    forget(home.path(), "box").unwrap();
    assert!(users(home.path(), "b").is_empty());
}

#[test]
fn an_update_asks_before_it_replaces_the_agents_changes() {
    let home = tempfile::tempdir().unwrap();
    let lib = [entry("a", "a.txt", "2")];
    update(home.path(), "box", |r| {
        r.files.push(put_of("a.txt", Some("a"), Some("1")))
    })
    .unwrap();
    let content = artifact_store::content_file(home.path(), "a");
    std::fs::create_dir_all(content.parent().unwrap()).unwrap();
    std::fs::write(content, "v2").unwrap();

    let h = FakeHelper::start();
    let listing = r#"{"type":"fs_entries","entries":[{"name":"a.txt","path":"/home/developer/.uploads/a.txt","is_dir":false,"size":2}]}"#;
    let stat = r#"{"type":"fs_stat","path":"/x","is_dir":false,"size":2,"modified_ms":99}"#;
    for s in [listing, stat] {
        h.push_script(s);
    }
    let client = SandboxClient::connect(h.path()).unwrap();
    let sb = client.sandbox("box");
    let asked = refresh(home.path(), &sb, &lib, "a.txt", false).unwrap();
    assert_eq!(asked, ArtifactUpdate::Changed);
    assert_eq!(h.requests().len(), 2, "nothing was written");

    for s in [listing, stat, OK, OK, OK, stat] {
        h.push_script(s);
    }
    let done = refresh(home.path(), &sb, &lib, "a.txt", true).unwrap();
    assert_eq!(done, ArtifactUpdate::Done);
    let record = load(home.path(), "box").unwrap();
    assert_eq!(record.files[0].hash.as_deref(), Some("2"));

    assert!(refresh(home.path(), &sb, &[], "a.txt", true)
        .unwrap_err()
        .message
        .contains("no longer in Artifacts"));
    assert!(remove(home.path(), &client, "box", "../x").is_err());
}

#[test]
fn the_folder_is_the_one_of_the_tui() {
    let tui = include_str!("../../../src/tui/upload.rs");
    assert!(
        tui.contains(&format!("pub const UPLOAD_DIR: &str = \"{DIR}\";")),
        "src/tui/upload.rs UPLOAD_DIR differs from the desktop's {DIR}"
    );
}
