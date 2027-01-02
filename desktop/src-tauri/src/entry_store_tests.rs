use super::*;
use crate::keys::MemoryStore;

fn settings_in(dir: &std::path::Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn no_users(_: &str) -> Vec<String> {
    Vec::new()
}

fn input(name: &str, variable: &str, value: Option<&str>, default: bool) -> EntryInput {
    EntryInput {
        id: None,
        name: name.into(),
        variable: variable.into(),
        value: value.map(str::to_string),
        default,
    }
}

fn entry(id: &str, variable: &str, default: bool) -> Entry {
    Entry {
        id: id.into(),
        name: id.into(),
        variable: variable.into(),
        default,
        ..Default::default()
    }
}

fn ids(list: &[&Entry]) -> Vec<String> {
    list.iter().map(|e| e.id.clone()).collect()
}

fn strings(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn save_new_secret_puts_value_in_store_not_settings() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap();
    assert_eq!(e.id.len(), 16);
    assert!(e.id.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    assert_eq!(e.value, None);
    let text = std::fs::read_to_string(crate::settings_store::settings_file(dir.path())).unwrap();
    assert!(!text.contains("sk-1"), "{text}");
    assert!(text.contains("work-openai"));
    assert_eq!(
        store.get(&secret_account(&e.id)).unwrap().as_deref(),
        Some("sk-1")
    );
    assert_eq!(secret_account(&e.id), format!("secret:{}", e.id));
    assert_eq!(list(&settings, StoreKind::Secret), vec![e]);
    assert!(list(&settings, StoreKind::Env).is_empty());
}

#[test]
fn save_new_env_keeps_its_value_in_settings() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(
        &settings,
        &store,
        StoreKind::Env,
        input("region", "AWS_REGION", Some("eu-west-1"), true),
        &no_users,
    )
    .unwrap();
    assert_eq!(e.value.as_deref(), Some("eu-west-1"));
    assert!(e.default);
    assert!(e.changed_ms > 0);
    assert_eq!(store.get(&secret_account(&e.id)).unwrap(), None);
    // Survives a reload.
    assert_eq!(list(&settings_in(dir.path()), StoreKind::Env), vec![e]);
}

#[test]
fn name_unique_per_store() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let i = || input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false);
    save(&settings, &store, StoreKind::Secret, i(), &no_users).unwrap();
    let err = save(&settings, &store, StoreKind::Secret, i(), &no_users).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(err.message, "work-openai exists");
    save(&settings, &store, StoreKind::Env, i(), &no_users).unwrap();
}

#[test]
fn name_checked_with_the_fields_messages() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    for (name, want) in [
        ("", "Name: Fill in this field."),
        ("   ", "Name: Type a name"),
        (" work", "Name: No spaces at the start or end"),
        ("a\tb", "Name: No control characters"),
    ] {
        let err = save(
            &settings,
            &store,
            StoreKind::Env,
            input(name, "FOO", Some("x"), false),
            &no_users,
        )
        .unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(err.message, want);
    }
    assert!(list(&settings, StoreKind::Env).is_empty());
}

#[test]
fn variable_checked() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    for kind in [StoreKind::Env, StoreKind::Secret] {
        let err = save(
            &settings,
            &store,
            kind,
            input("p", "PATH", Some("x"), false),
            &no_users,
        )
        .unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(
            err.message,
            "Variable: PATH is reserved for the sandbox or the runtime"
        );
    }
    assert!(list(&settings, StoreKind::Env).is_empty());
}

#[test]
fn second_default_for_a_variable_refused() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), true),
        &no_users,
    )
    .unwrap();
    for kind in [StoreKind::Secret, StoreKind::Env] {
        let err = save(
            &settings,
            &store,
            kind,
            input("home-openai", "OPENAI_API_KEY", Some("sk-2"), true),
            &no_users,
        )
        .unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert!(err.message.contains("work-openai"), "{}", err.message);
    }
    // Stored only (not a default) is fine.
    save(
        &settings,
        &store,
        StoreKind::Secret,
        input("home-openai", "OPENAI_API_KEY", Some("sk-2"), false),
        &no_users,
    )
    .unwrap();
}

#[test]
fn edit_secret_blank_keeps_value() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let first = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap();
    let edit = |name: &str, variable: &str, value: Option<&str>, default: bool| EntryInput {
        id: Some(first.id.clone()),
        ..input(name, variable, value, default)
    };

    // Blank value, new name only: value kept, changed_ms unchanged.
    let renamed = save(
        &settings,
        &store,
        StoreKind::Secret,
        edit("work", "OPENAI_API_KEY", None, false),
        &no_users,
    )
    .unwrap();
    assert_eq!(renamed.name, "work");
    assert_eq!(renamed.changed_ms, first.changed_ms);
    assert_eq!(
        store.get(&secret_account(&first.id)).unwrap().as_deref(),
        Some("sk-1")
    );
    // The same value again is no change either.
    let same = save(
        &settings,
        &store,
        StoreKind::Secret,
        edit("work", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap();
    assert_eq!(same.changed_ms, first.changed_ms);

    // A new value, a new variable, a new default: each raises changed_ms.
    let mut last = same.changed_ms;
    for (variable, value, default) in [
        ("OPENAI_API_KEY", Some("sk-2"), false),
        ("OPENAI_KEY", None, false),
        ("OPENAI_KEY", None, true),
    ] {
        let next = save(
            &settings,
            &store,
            StoreKind::Secret,
            edit("work", variable, value, default),
            &no_users,
        )
        .unwrap();
        assert!(next.changed_ms > last, "{variable} {default}");
        last = next.changed_ms;
    }
    assert_eq!(
        store.get(&secret_account(&first.id)).unwrap().as_deref(),
        Some("sk-2")
    );
}

#[test]
fn edit_env_value_raises_changed_ms() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let first = save(
        &settings,
        &store,
        StoreKind::Env,
        input("region", "AWS_REGION", Some("eu-west-1"), false),
        &no_users,
    )
    .unwrap();
    let edit = |value: Option<&str>| EntryInput {
        id: Some(first.id.clone()),
        ..input("region", "AWS_REGION", value, false)
    };
    let kept = save(&settings, &store, StoreKind::Env, edit(None), &no_users).unwrap();
    assert_eq!(kept.value.as_deref(), Some("eu-west-1"));
    assert_eq!(kept.changed_ms, first.changed_ms);
    let next = save(
        &settings,
        &store,
        StoreKind::Env,
        edit(Some("us-east-1")),
        &no_users,
    )
    .unwrap();
    assert_eq!(next.value.as_deref(), Some("us-east-1"));
    assert!(next.changed_ms > first.changed_ms);
}

#[test]
fn rename_keeps_ids() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let first = save(
        &settings,
        &store,
        StoreKind::Env,
        input("region", "AWS_REGION", Some("eu-west-1"), false),
        &no_users,
    )
    .unwrap();
    let next = save(
        &settings,
        &store,
        StoreKind::Env,
        EntryInput {
            id: Some(first.id.clone()),
            ..input("zone", "AWS_DEFAULT_REGION", None, false)
        },
        &no_users,
    )
    .unwrap();
    assert_eq!(next.id, first.id);
    assert_eq!(next.name, "zone");
    assert_eq!(next.variable, "AWS_DEFAULT_REGION");
    assert_eq!(list(&settings, StoreKind::Env), vec![next]);
}

#[test]
fn edit_of_an_unknown_id_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let err = save(
        &settings,
        &store,
        StoreKind::Secret,
        EntryInput {
            id: Some("0123456789abcdef".into()),
            ..input("x", "X_TOKEN", Some("v"), false)
        },
        &no_users,
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
    assert_eq!(
        store.get(&secret_account("0123456789abcdef")).unwrap(),
        None
    );
}

#[test]
fn new_secret_needs_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    for value in [None, Some("")] {
        let err = save(
            &settings,
            &store,
            StoreKind::Secret,
            input("work-openai", "OPENAI_API_KEY", value, false),
            &no_users,
        )
        .unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
    }
}

#[test]
fn variable_change_refused_when_a_sandbox_would_pick_it_twice() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let a = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("a", "X_KEY", Some("1"), false),
        &no_users,
    )
    .unwrap();
    let b = save(
        &settings,
        &store,
        StoreKind::Env,
        input("b", "Y_KEY", Some("2"), false),
        &no_users,
    )
    .unwrap();
    // sb-1 picks both a (X_KEY) and b (Y_KEY).
    let pickers = |id: &str| -> Vec<String> {
        if id == a.id || id == b.id {
            vec!["sb-1".into()]
        } else {
            Vec::new()
        }
    };
    let err = save(
        &settings,
        &store,
        StoreKind::Env,
        EntryInput {
            id: Some(b.id.clone()),
            ..input("b", "X_KEY", None, false)
        },
        &pickers,
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(err.message.contains("sb-1"), "{}", err.message);
    assert!(err.message.contains('a'), "{}", err.message);
    // With no shared user it is allowed.
    save(
        &settings,
        &store,
        StoreKind::Env,
        EntryInput {
            id: Some(b.id.clone()),
            ..input("b", "X_KEY", None, false)
        },
        &no_users,
    )
    .unwrap();
}

#[test]
fn delete_removes_entries_and_secret_values() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let a = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("a", "A_KEY", Some("1"), false),
        &no_users,
    )
    .unwrap();
    let b = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("b", "B_KEY", Some("2"), false),
        &no_users,
    )
    .unwrap();
    let err = delete(
        &settings,
        &store,
        StoreKind::Secret,
        &[a.id.clone(), "nope".into()],
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
    assert_eq!(list(&settings, StoreKind::Secret).len(), 2);

    delete(
        &settings,
        &store,
        StoreKind::Secret,
        std::slice::from_ref(&a.id),
    )
    .unwrap();
    assert_eq!(list(&settings, StoreKind::Secret), vec![b]);
    assert_eq!(store.get(&secret_account(&a.id)).unwrap(), None);
}

#[test]
fn effective_defaults_minus_excluded_plus_picked() {
    let env = vec![entry("A", "A_VAR", true)];
    let secrets = vec![entry("B", "B_VAR", true), entry("C", "C_VAR", false)];
    let picks = EntryPicks {
        picked: strings(&["C"]),
        excluded: strings(&["A"]),
    };
    let eff = effective(&env, &secrets, &picks);
    assert_eq!(ids(&eff.defaults), strings(&["B"]));
    assert_eq!(ids(&eff.picked), strings(&["C"]));

    let none = effective(&env, &secrets, &EntryPicks::default());
    assert_eq!(ids(&none.defaults), strings(&["A", "B"]));
    assert!(none.picked.is_empty());
}

#[test]
fn pick_beats_default_for_same_variable() {
    let env = vec![];
    let secrets = vec![
        entry("D", "OPENAI_API_KEY", true),
        entry("P", "OPENAI_API_KEY", false),
    ];
    let picks = EntryPicks {
        picked: strings(&["P"]),
        excluded: vec![],
    };
    let eff = effective(&env, &secrets, &picks);
    assert!(eff.defaults.is_empty());
    assert_eq!(ids(&eff.picked), strings(&["P"]));
}

#[test]
fn tick_unticks_other_entries_for_the_variable() {
    let env = vec![entry("D", "OPENAI_API_KEY", true)];
    let secrets = vec![
        entry("P", "OPENAI_API_KEY", false),
        entry("Q", "OTHER_KEY", false),
    ];
    let mut picks = EntryPicks {
        picked: strings(&["Q"]),
        excluded: vec![],
    };
    tick(&env, &secrets, &mut picks, "P", true);
    assert!(picks.excluded.contains(&"D".to_string()));
    assert!(picks.picked.contains(&"P".to_string()));
    assert!(picks.picked.contains(&"Q".to_string()));

    tick(&env, &secrets, &mut picks, "D", true);
    assert!(!picks.picked.contains(&"P".to_string()));
    assert!(!picks.excluded.contains(&"D".to_string()));
    assert_eq!(picks.picked, strings(&["Q"]));

    // Unticking: a default goes into excluded, a pick is removed.
    tick(&env, &secrets, &mut picks, "D", false);
    tick(&env, &secrets, &mut picks, "Q", false);
    assert_eq!(picks.excluded, strings(&["D"]));
    assert!(picks.picked.is_empty());
    let eff = effective(&env, &secrets, &picks);
    assert!(eff.defaults.is_empty() && eff.picked.is_empty());
}

#[test]
fn unknown_ids_in_picks_are_ignored() {
    let env = vec![entry("A", "A_VAR", true)];
    let secrets = vec![entry("C", "C_VAR", false)];
    let mut picks = EntryPicks {
        picked: strings(&["gone", "C"]),
        excluded: strings(&["also-gone"]),
    };
    let eff = effective(&env, &secrets, &picks);
    assert_eq!(ids(&eff.defaults), strings(&["A"]));
    assert_eq!(ids(&eff.picked), strings(&["C"]));
    let before = (picks.picked.clone(), picks.excluded.clone());
    tick(&env, &secrets, &mut picks, "gone", true);
    assert_eq!((picks.picked.clone(), picks.excluded.clone()), before);
}

#[test]
fn layers_reads_values_defaults_to_app_picks_to_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    save(
        &settings,
        &store,
        StoreKind::Env,
        input("region", "AWS_REGION", Some("eu-west-1"), true),
        &no_users,
    )
    .unwrap();
    let work = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap();
    let picks = EntryPicks {
        picked: vec![work.id.clone()],
        excluded: vec![],
    };
    let l = layers(&settings, &store, &picks).unwrap();
    assert_eq!(
        l.app,
        vec![("AWS_REGION".to_string(), "eu-west-1".to_string())]
    );
    assert_eq!(
        l.sandbox,
        vec![("OPENAI_API_KEY".to_string(), "sk-1".to_string())]
    );

    store.remove(&secret_account(&work.id)).unwrap();
    // `EnvLayers` has no `Debug` (it holds values), so no `unwrap_err`.
    let Err(err) = layers(&settings, &store, &picks) else {
        panic!("a secret without a value must be refused");
    };
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "work-openai has no value in the secret store — set it again on the Secrets page"
    );
}

#[test]
fn rows_report_missing_values_and_users() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let work = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap();
    let users = |_: &str| vec!["sb-1".to_string()];
    let r = rows(&settings, &store, StoreKind::Secret, &users);
    assert_eq!(r.len(), 1);
    assert!(!r[0].missing);
    assert_eq!(r[0].used_by, strings(&["sb-1"]));
    assert_eq!(r[0].value, None);
    store.remove(&secret_account(&work.id)).unwrap();
    assert!(rows(&settings, &store, StoreKind::Secret, &users)[0].missing);
}

#[test]
fn entry_input_never_shows_its_value() {
    let i = input("work-openai", "OPENAI_API_KEY", Some("sk-SECRET-1"), false);
    assert!(!format!("{i:?}").contains("sk-SECRET-1"));
    assert!(!serde_json::to_string(&i).unwrap().contains("sk-SECRET-1"));
}

#[cfg(unix)]
#[test]
fn failed_settings_write_undoes_the_secret_value() {
    let dir = tempfile::tempdir().unwrap();
    use std::os::unix::fs::PermissionsExt;
    let file = crate::settings_store::settings_file(dir.path());
    let desktop = file.parent().unwrap().to_path_buf();
    std::fs::create_dir_all(&desktop).unwrap();
    let settings = settings_in(dir.path());
    // A directory settings.json can't be written in: the save fails after
    // the value went into the secret store.
    std::fs::set_permissions(&desktop, std::fs::Permissions::from_mode(0o500)).unwrap();
    let store = Recording::default();
    let err = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap_err();
    std::fs::set_permissions(&desktop, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!(err.code, ApiErrorCode::Internal, "{}", err.message);
    assert!(list(&settings, StoreKind::Secret).is_empty());
    let written = store.written.lock().unwrap().clone();
    assert_eq!(written.len(), 1, "the value goes in before settings.json");
    assert_eq!(store.get(&written[0]).unwrap(), None);
}

/// Windows: no folder modes, so `settings.json` is a folder (the replace
/// fails the same way): the save fails after the value went into the
/// secret store, which then drops it again.
#[cfg(windows)]
#[test]
fn failed_settings_write_undoes_the_secret_value_on_windows() {
    let dir = tempfile::tempdir().unwrap();
    let file = crate::settings_store::settings_file(dir.path());
    let settings = settings_in(dir.path());
    std::fs::create_dir_all(&file).unwrap();
    let store = Recording::default();
    let err = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work-openai", "OPENAI_API_KEY", Some("sk-1"), false),
        &no_users,
    )
    .unwrap_err();
    std::fs::remove_dir(&file).unwrap();
    assert_eq!(err.code, ApiErrorCode::Internal, "{}", err.message);
    let written = store.written.lock().unwrap().clone();
    assert_eq!(written.len(), 1, "the value goes in before settings.json");
    assert_eq!(store.get(&written[0]).unwrap(), None);
}

/// A [`MemoryStore`] that records the accounts it was asked to set.
#[derive(Default)]
struct Recording {
    inner: MemoryStore,
    written: std::sync::Mutex<Vec<String>>,
}

impl SecretStore for Recording {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.inner.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.written.lock().unwrap().push(key.to_string());
        self.inner.set(key, value)
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        self.inner.remove(key)
    }
    fn label(&self) -> &'static str {
        "recording store"
    }
}

#[test]
fn users_may_read_the_settings_while_saving() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let a = save(
        &settings,
        &store,
        StoreKind::Env,
        input("a", "A_VAR", Some("1"), false),
        &no_users,
    )
    .unwrap();
    // Like the sandbox files' `users_of`, which reads the entries: it must
    // not be called under the settings lock (that would deadlock).
    let users = |_: &str| -> Vec<String> {
        let _ = settings.get();
        Vec::new()
    };
    save(
        &settings,
        &store,
        StoreKind::Env,
        EntryInput {
            id: Some(a.id.clone()),
            ..input("a", "B_VAR", None, false)
        },
        &users,
    )
    .unwrap();
}

#[test]
fn editing_a_picked_entry_onto_a_defaults_variable_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    // D is a default for X_KEY (every sandbox uses it); sb-1 picks P (Y_KEY).
    let d = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("d", "X_KEY", Some("1"), true),
        &no_users,
    )
    .unwrap();
    let p = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("p", "Y_KEY", Some("2"), false),
        &no_users,
    )
    .unwrap();
    let pickers = |id: &str| -> Vec<String> {
        if id == p.id {
            vec!["sb-1".into()]
        } else {
            Vec::new()
        }
    };
    let next = save(
        &settings,
        &store,
        StoreKind::Secret,
        EntryInput {
            id: Some(p.id.clone()),
            ..input("p", "X_KEY", None, false)
        },
        &pickers,
    )
    .unwrap();
    assert_eq!(next.variable, "X_KEY");
    // For sb-1 the pick now wins over the default.
    let s = settings.get();
    let picks = EntryPicks {
        picked: vec![p.id.clone()],
        excluded: vec![],
    };
    let eff = effective(&s.env.entries, &s.secrets.entries, &picks);
    assert!(eff.defaults.is_empty());
    assert_eq!(ids(&eff.picked), vec![p.id.clone()]);
    assert!(d.default);
}

#[test]
fn turning_an_entry_into_a_default_while_another_is_picked_is_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let picked = save(
        &settings,
        &store,
        StoreKind::Secret,
        input("work", "OPENAI_API_KEY", Some("w"), false),
        &no_users,
    )
    .unwrap();
    let other = save(
        &settings,
        &store,
        StoreKind::Env,
        input("home", "OPENAI_API_KEY", Some("h"), false),
        &no_users,
    )
    .unwrap();
    let pickers = |id: &str| -> Vec<String> {
        if id == picked.id {
            vec!["sb-1".into()]
        } else {
            Vec::new()
        }
    };
    let next = save(
        &settings,
        &store,
        StoreKind::Env,
        EntryInput {
            id: Some(other.id.clone()),
            ..input("home", "OPENAI_API_KEY", None, true)
        },
        &pickers,
    )
    .unwrap();
    assert!(next.default);
    // sb-1 keeps its pick; the new default is dropped there.
    let s = settings.get();
    let picks = EntryPicks {
        picked: vec![picked.id.clone()],
        excluded: vec![],
    };
    let eff = effective(&s.env.entries, &s.secrets.entries, &picks);
    assert!(eff.defaults.is_empty());
    assert_eq!(ids(&eff.picked), vec![picked.id.clone()]);
}

#[test]
fn delete_removes_every_value_and_names_each_failure() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = FailingRemove::default();
    let mut made = Vec::new();
    for name in ["a", "b", "c"] {
        made.push(
            save(
                &settings,
                &store,
                StoreKind::Secret,
                input(
                    name,
                    &format!("{}_KEY", name.to_uppercase()),
                    Some("v"),
                    false,
                ),
                &no_users,
            )
            .unwrap(),
        );
    }
    // The first and the last value can't be removed.
    *store.refuse.lock().unwrap() = vec![secret_account(&made[0].id), secret_account(&made[2].id)];
    let ids: Vec<String> = made.iter().map(|e| e.id.clone()).collect();
    let err = delete(&settings, &store, StoreKind::Secret, &ids).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(
        err.message.contains("a (") && err.message.contains("c ("),
        "{}",
        err.message
    );
    assert!(!err.message.contains("b ("), "{}", err.message);
    assert!(list(&settings, StoreKind::Secret).is_empty());
    // The one in between was still removed.
    assert_eq!(store.get(&secret_account(&made[1].id)).unwrap(), None);
}

/// A [`MemoryStore`] whose `remove` fails for the listed accounts.
#[derive(Default)]
struct FailingRemove {
    inner: MemoryStore,
    refuse: std::sync::Mutex<Vec<String>>,
}

impl SecretStore for FailingRemove {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.inner.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.inner.set(key, value)
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        if self.refuse.lock().unwrap().iter().any(|k| k == key) {
            return Err("locked".into());
        }
        self.inner.remove(key)
    }
    fn label(&self) -> &'static str {
        "failing store"
    }
}

#[test]
fn picks_naming_an_unknown_entry_or_one_variable_twice_are_refused() {
    let env = vec![entry("aaaaaaaaaaaaaaaa", "API_URL", false)];
    let secrets = vec![
        entry("bbbbbbbbbbbbbbbb", "OPENAI_API_KEY", false),
        entry("cccccccccccccccc", "OPENAI_API_KEY", false),
    ];
    let picks = |picked: &[&str], excluded: &[&str]| EntryPicks {
        picked: strings(picked),
        excluded: strings(excluded),
    };
    assert!(check_picks(
        &env,
        &secrets,
        &picks(&["aaaaaaaaaaaaaaaa", "bbbbbbbbbbbbbbbb"], &[])
    )
    .is_ok());
    // An exclusion of a deleted entry changes nothing.
    assert!(check_picks(&env, &secrets, &picks(&[], &["dddddddddddddddd"])).is_ok());
    assert_eq!(
        check_picks(&env, &secrets, &picks(&["dddddddddddddddd"], &[])).unwrap_err(),
        "Secrets & variables: a picked entry no longer exists (id dddddddddddddddd) — open the picker and pick again"
    );
    assert_eq!(
        check_picks(&env, &secrets, &picks(&["bbbbbbbbbbbbbbbb", "cccccccccccccccc"], &[])).unwrap_err(),
        "Secrets & variables: bbbbbbbbbbbbbbbb and cccccccccccccccc both set OPENAI_API_KEY — pick one"
    );
}

#[test]
fn a_retrys_pick_problem_says_to_create_again() {
    let gone = PickProblem::Gone("dddddddddddddddd".into());
    assert_eq!(
        gone.message(true),
        "Secrets & variables: a secret or variable this sandbox picked no longer exists (id dddddddddddddddd) — close this pane and create the sandbox again from Launch agent"
    );
    let twice = PickProblem::Twice {
        first: "a".into(),
        second: "b".into(),
        variable: "V".into(),
    };
    assert_eq!(
        twice.message(true),
        "Secrets & variables: a and b both set V — close this pane and create the sandbox again from Launch agent"
    );
    assert_eq!(
        twice.message(false),
        "Secrets & variables: a and b both set V — pick one"
    );
}
