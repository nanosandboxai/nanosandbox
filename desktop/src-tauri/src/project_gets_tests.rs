use super::*;

const SHOP: &str = "p-shop";

fn store(dir: &Path) -> SettingsStore {
    let settings = SettingsStore::open(dir.join("settings.json"));
    let entry = |id: &str, name: &str, default: bool| json!({ "id": id, "name": name, "description": "d", "default": default });
    let var = |id: &str, name: &str, variable: &str, value: Option<&str>, default: bool| json!({ "id": id, "name": name, "variable": variable, "value": value, "default": default });
    let patch = json!({
        "skills": { "entries": [entry("000000000000000a", "review", true), entry("000000000000000b", "deploy", false)] },
        "env": { "entries": [
            var("000000000000000c", "url", "URL", Some("a"), true),
            var("000000000000000d", "shop-url", "URL", Some("b"), false),
            var("000000000000000e", "test-url", "URL", Some("c"), false),
        ] },
        "secrets": { "entries": [var("000000000000000f", "key", "KEY", None, false)] },
        "artifacts": { "entries": [{ "id": "0000000000000010", "name": "logo.png", "size": 1, "content_hash": "", "given": { "to": "picked" }, "changed_ms": 1 }] },
    });
    settings.update(&patch).unwrap();
    settings
}

fn id(end: &str) -> String {
    format!("{end:0>16}")
}

fn picks(all: &[(&str, bool)]) -> Picks {
    all.iter().map(|(end, on)| (id(end), *on)).collect()
}

/// The ids that `project` gets.
fn on(settings: &SettingsStore, project: Option<&str>) -> Vec<String> {
    let all = sheet(&settings.get(), project);
    let all = all.into_iter().flat_map(|g| g.entries);
    all.filter(|e| e.on).map(|e| e.id).collect()
}

fn ids(ends: &[&str]) -> Vec<String> {
    ends.iter().map(|e| id(e)).collect()
}

#[test]
fn a_project_gets_entries_of_every_kind_and_loses_them_again() {
    let dir = tempfile::tempdir().unwrap();
    let settings = store(dir.path());
    let give = |all: &[(&str, bool)]| give(&settings, dir.path(), SHOP, &picks(all));
    assert_eq!(on(&settings, None), ids(&["a", "c"]));
    let all = [("b", true), ("d", true), ("f", true), ("10", true)];
    give(&all).unwrap();
    give(&all).unwrap();
    let its = ids(&["a", "b", "f", "c", "d", "10"]);
    assert_eq!(on(&settings, Some(SHOP)), its);
    assert_eq!(on(&settings, Some("p-other")), ids(&["a", "c"]));
    // It is there after a restart too.
    let again = SettingsStore::open(dir.path().join("settings.json"));
    assert_eq!(on(&again, Some(SHOP)), its);

    // Another one with the same variable only in its place, and all or nothing.
    let both = give(&[("e", true), ("b", false)]).unwrap_err();
    assert!(both.message.contains("shop-url already sets URL"));
    assert_eq!(on(&settings, Some(SHOP)), its);
    give(&[("e", true), ("d", false)]).unwrap();
    for wrong in [("a", false), ("c", false), ("99", true)] {
        assert!(give(&[wrong]).is_err(), "{wrong:?}");
    }
    give(&[("99", false)]).unwrap();

    forget(&settings, SHOP).unwrap();
    assert_eq!(on(&settings, Some(SHOP)), ids(&["a", "c"]));
    assert_eq!(settings.get().artifacts.entries[0].given, Given::Picked);
}

#[test]
fn a_launch_starts_with_what_is_given_to_the_project() {
    let dir = tempfile::tempdir().unwrap();
    let settings = store(dir.path());
    let last = || project_setup::get(dir.path(), Path::new(SHOP));
    let begin = || start(&settings.get(), SHOP, last());
    assert_eq!(begin(), None);
    let give = |all: &[(&str, bool)]| give(&settings, dir.path(), SHOP, &picks(all)).unwrap();
    give(&[("b", true), ("d", true)]);
    let first = begin().unwrap();
    assert_eq!(first.skills.picked, ids(&["b"]));
    // The variable of the project stands before the one for all.
    assert_eq!(first.picks.picked, ids(&["d"]));
    assert_eq!(first.picks.excluded, ids(&["c"]));

    // The last sandbox went without the skill, and with another variable.
    let own = EntryPicks {
        picked: ids(&["e"]),
        excluded: Vec::new(),
    };
    let part = project_setup::Part::Picks;
    project_setup::update(dir.path(), Path::new(SHOP), "s", part, &own, 1).unwrap();
    let next = begin().unwrap();
    assert_eq!(
        (next.skills.picked, next.picks.picked),
        (ids(&["b"]), ids(&["d"]))
    );

    // What is taken away doesn't come back with what the last sandbox had.
    let part = project_setup::Part::Skills;
    let had = EntryPicks {
        picked: ids(&["b"]),
        excluded: Vec::new(),
    };
    project_setup::update(dir.path(), Path::new(SHOP), "s", part, &had, 2).unwrap();
    give(&[("b", false), ("d", false)]);
    let after = begin().unwrap();
    assert_eq!(after.skills.picked, ids(&[]));
    assert_eq!(after.picks.picked, ids(&["e"]));
}
