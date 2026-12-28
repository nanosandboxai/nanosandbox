use super::*;
use serde_json::json;

fn write(dir: &Path, text: &str) -> PathBuf {
    let file = dir.join(SETTINGS_FILE);
    std::fs::write(&file, text).unwrap();
    file
}

#[test]
fn missing_file_is_the_builtin_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let view = load(&dir.path().join(SETTINGS_FILE));
    assert_eq!(view.settings, Settings::default());
    assert!(view.notices.is_empty());
    let s = view.settings;
    assert_eq!(s.version, SETTINGS_VERSION);
    assert_eq!(s.terminal.font_size, 12);
    assert_eq!(s.terminal.scrollback, 5_000);
    assert_eq!(s.appearance.theme, ThemePref::Dark);
    assert_eq!(s.appearance.default_layout, Layout::Tabs);
    assert!(
        !s.keys.import_login_shell,
        "login-shell import is off by default"
    );
    assert_eq!(s.defaults.project, ProjectDefault::LastUsed);
}

#[test]
fn round_trips_through_an_atomic_write() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("desktop").join(SETTINGS_FILE);
    let mut s = Settings::default();
    s.defaults.agent = Some("codex".into());
    s.defaults
        .models
        .insert("claude".into(), "claude-opus-4".into());
    s.defaults.cpus = Some(4);
    s.defaults.memory_mb = Some(4096);
    s.defaults.timeout_secs = Some(3600);
    s.defaults.permissions = Some("accept-edits".into());
    s.defaults.project = ProjectDefault::Ask;
    s.terminal.font_size = 15;
    s.appearance.theme = ThemePref::System;
    write_atomic(&file, &s).unwrap();
    let view = load(&file);
    assert_eq!(view.settings, s);
    assert!(view.notices.is_empty(), "{:?}", view.notices);
    let leftovers: Vec<_> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(leftovers, vec![SETTINGS_FILE.to_string()], "no tmp file");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
}

#[test]
fn corrupt_file_moves_to_bak_and_uses_defaults() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), "{ not json");
    let view = load(&file);
    assert_eq!(view.settings, Settings::default());
    assert_eq!(view.notices.len(), 1);
    assert!(
        view.notices[0].contains("is not valid JSON"),
        "{:?}",
        view.notices
    );
    assert!(!file.exists());
    let bak = dir.path().join("settings.json.bak");
    assert_eq!(std::fs::read_to_string(bak).unwrap(), "{ not json");

    let file = write(dir.path(), "[1, 2]");
    let view = load(&file);
    assert!(view.notices[0].contains("not a JSON object"));
    assert!(!file.exists());
}

#[test]
fn newer_version_is_read_only_and_not_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let text =
        r#"{"version": 99, "terminal": {"font_size": 14, "ligatures": true}, "sync": {"x": 1}}"#;
    let file = write(dir.path(), text);
    let view = load(&file);
    assert!(view.read_only);
    assert_eq!(
        view.settings.terminal.font_size, 14,
        "known values are used"
    );
    assert!(
        view.notices[0].contains("saved by a newer Nanosandbox"),
        "{:?}",
        view.notices
    );
    assert!(
        !dir.path().join("settings.json.bak").exists(),
        "not set aside"
    );

    let store = SettingsStore::open(file.clone());
    let err = store
        .update(&json!({"terminal": {"font_size": 16}}))
        .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(err.message.contains("newer Nanosandbox"), "{}", err.message);
    assert_eq!(
        std::fs::read_to_string(&file).unwrap(),
        text,
        "never rewritten"
    );
    assert!(store.view().read_only);
}

#[test]
fn unknown_fields_are_tolerated() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(
        dir.path(),
        r#"{"version": 1, "future": {"x": 1}, "terminal": {"font_size": 14, "ligatures": true}}"#,
    );
    let view = load(&file);
    assert!(view.notices.is_empty(), "{:?}", view.notices);
    assert_eq!(view.settings.terminal.font_size, 14);
    assert!(file.exists(), "a tolerable file stays where it is");
}

#[test]
fn unknown_fields_survive_save() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(
        dir.path(),
        r#"{"version": 1, "sync": {"enabled": true}, "terminal": {"font_size": 14, "ligatures": true}, "defaults": {"gpu": "auto"}}"#,
    );
    let store = SettingsStore::open(file.clone());
    assert!(!store.view().read_only);
    store
        .update(&json!({"terminal": {"font_size": 16}}))
        .unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(saved["sync"], json!({"enabled": true}));
    assert_eq!(saved["terminal"]["ligatures"], json!(true));
    assert_eq!(saved["terminal"]["font_size"], json!(16));
    assert_eq!(saved["defaults"]["gpu"], json!("auto"));
    // A patch may still reset an unknown field explicitly.
    store.update(&json!({"sync": null})).unwrap();
    let saved: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert!(saved.get("sync").is_none());
    assert_eq!(saved["terminal"]["ligatures"], json!(true));
}

#[test]
fn invalid_values_fall_back_to_builtins_with_a_notice() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(
        dir.path(),
        &json!({
            "version": 1,
            "defaults": {
                "agent": "not-an-agent",
                "models": {"claude": "claude-opus-4", "codex": "has space", "nope": "m"},
                "cpus": 0,
                "memory_mb": "lots",
                "timeout_secs": 600,
                "permissions": "workspace-write",
                "project": "sometimes"
            },
            "terminal": {"font_size": 99, "scrollback": 10, "cursor_style": "bar"},
            "appearance": {"theme": "purple", "default_layout": "grid"},
            "keys": "yes"
        })
        .to_string(),
    );
    let view = load(&file);
    let s = &view.settings;
    let d = &s.defaults;
    assert_eq!(d.agent, None);
    assert_eq!(
        d.models,
        BTreeMap::from([("claude".to_string(), "claude-opus-4".to_string())])
    );
    assert_eq!(d.cpus, None);
    assert_eq!(d.memory_mb, None);
    assert_eq!(d.timeout_secs, Some(600), "valid values are kept");
    assert_eq!(d.permissions, None);
    assert_eq!(d.project, ProjectDefault::LastUsed);
    assert_eq!(s.terminal.font_size, 12);
    assert_eq!(s.terminal.scrollback, 5_000);
    assert_eq!(s.terminal.cursor_style, CursorStyle::Bar);
    assert_eq!(s.appearance.theme, ThemePref::Dark);
    assert_eq!(s.appearance.default_layout, Layout::Grid);
    assert!(!s.keys.import_login_shell);
    let all = view.notices.join("\n");
    for needle in [
        "defaults.agent 'not-an-agent'",
        "'codex' → 'has space'",
        "'nope' → 'm'",
        "defaults.cpus 0",
        "defaults.memory_mb",
        "defaults.permissions 'workspace-write'",
        "defaults.project",
        "terminal.font_size 99",
        "terminal.scrollback 10",
        "appearance.theme",
        "keys is not an object",
    ] {
        assert!(all.contains(needle), "missing {needle:?} in:\n{all}");
    }
    assert!(view
        .notices
        .iter()
        .all(|n| n.starts_with("settings.json: ")));
    assert!(file.exists(), "partly valid files are not set aside");
}

#[test]
fn patch_merges_and_validates_strictly() {
    let cur = Settings::default();
    let next = patched(
        &cur,
        &json!({"terminal": {"font_size": 16}, "defaults": {"models": {"codex": "gpt-5"}}}),
    )
    .unwrap();
    assert_eq!(next.terminal.font_size, 16);
    assert_eq!(next.terminal.scrollback, 5_000, "untouched fields stay");
    assert_eq!(next.defaults.models["codex"], "gpt-5");

    // null resets to the default (`None` for optional values).
    let with_cpus = patched(&next, &json!({"defaults": {"cpus": 4}})).unwrap();
    assert_eq!(with_cpus.defaults.cpus, Some(4));
    let reset = patched(&with_cpus, &json!({"defaults": {"cpus": null}})).unwrap();
    assert_eq!(reset.defaults.cpus, None);
    let dropped = patched(&next, &json!({"defaults": {"models": {"codex": null}}})).unwrap();
    assert!(dropped.defaults.models.is_empty());

    for bad in [
        json!({"terminal": {"font_size": 9}}),
        json!({"terminal": {"scrollback": 100_001}}),
        json!({"terminal": {"font_size": "big"}}),
        json!({"defaults": {"permissions": "root"}}),
        json!({"defaults": {"agent": "nope"}}),
        json!({"appearance": {"theme": "sepia"}}),
        json!([1]),
    ] {
        let err = patched(&cur, &bad).expect_err(&bad.to_string());
        assert_eq!(err.code, ApiErrorCode::Conflict, "{bad}");
    }
    // The version is the app's, whatever the patch says.
    assert_eq!(
        patched(&cur, &json!({"version": 7})).unwrap().version,
        SETTINGS_VERSION
    );
}

#[test]
fn store_update_writes_the_file_and_clears_notices() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(dir.path(), r#"{"terminal": {"font_size": 99}}"#);
    let store = SettingsStore::open(file.clone());
    assert_eq!(store.view().notices.len(), 1);
    let s = store
        .update(&json!({"appearance": {"theme": "light"}}))
        .unwrap();
    assert_eq!(s.appearance.theme, ThemePref::Light);
    assert!(store.view().notices.is_empty());
    let on_disk = load(&file);
    assert_eq!(on_disk.settings, s);
    assert!(on_disk.notices.is_empty(), "the fallback was saved");

    let err = store
        .update(&json!({"terminal": {"font_size": 1}}))
        .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(store.get(), s, "a rejected patch changes nothing");
}

#[test]
fn empty_workspace_takes_the_default_layout() {
    let mut ws = PersistedWorkspace::default();
    apply_default_layout(&mut ws, Layout::Grid);
    assert_eq!(ws.layout, Layout::Grid);
    let mut busy = PersistedWorkspace {
        layout: Layout::Tabs,
        ..Default::default()
    };
    busy.panes.push(
        serde_json::from_value(json!({
            "id": 1, "sandbox": "s", "mode": "Interactive"
        }))
        .unwrap(),
    );
    apply_default_layout(&mut busy, Layout::Grid);
    assert_eq!(
        busy.layout,
        Layout::Tabs,
        "a saved workspace keeps its layout"
    );
}

#[test]
fn settings_never_carry_a_secret_field() {
    let json = serde_json::to_value(Settings::default()).unwrap();
    // The Secrets store's section is named `secrets`; its entries are names
    // only (store_entries_load_leniently: a value there is dropped).
    let text = json.to_string().to_lowercase().replace("\"secrets\":", "");
    for word in ["secret", "token", "password", "api_key", "value"] {
        assert!(!text.contains(word), "{word} in {text}");
    }
}

#[test]
fn added_keys_round_trip_and_are_read_tolerantly() {
    let dir = tempfile::tempdir().unwrap();
    let file = write(
        dir.path(),
        r#"{"version":1,"keys":{"import_login_shell":false,"custom":[
            {"name":"MY_PROXY_TOKEN","agents":["claude","nope"],"future":1},
            "not an object",
            {"name":"BAD_AGENTS","agents":"claude"},
            {"name":"PATH","agents":[]},
            {"name":"MY_PROXY_TOKEN","agents":[]},
            {"name":"OTHER_KEY"}
        ],"later":true}}"#,
    );
    let view = load(&file);
    let custom = &view.settings.keys.custom;
    assert_eq!(
        custom.iter().map(|k| k.name.as_str()).collect::<Vec<_>>(),
        ["MY_PROXY_TOKEN", "OTHER_KEY"]
    );
    assert_eq!(custom[0].agents, vec!["claude".to_string()]);
    assert!(custom[1].agents.is_empty());
    assert_eq!(custom[0].extra.get("future"), Some(&json!(1)));
    assert_eq!(view.settings.keys.extra.get("later"), Some(&json!(true)));
    let notices = view.notices.join("\n");
    assert!(notices.contains("'nope'"), "{notices}");
    assert!(notices.contains("PATH is reserved"), "{notices}");
    assert!(notices.contains("listed twice"), "{notices}");
    assert_eq!(
        notices.matches("not a key name and agents").count(),
        2,
        "{notices}"
    );

    write_atomic(&file, &view.settings).unwrap();
    let again = load(&file);
    assert_eq!(again.settings, view.settings);
    assert!(again.notices.is_empty());
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("\"future\": 1"));
}

#[test]
fn a_generic_patch_cannot_change_added_keys() {
    let mut cur = Settings::default();
    cur.keys.custom.push(CustomKey {
        name: "MY_PROXY_TOKEN".into(),
        ..Default::default()
    });
    for patch in [
        json!({ "keys": { "custom": [] } }),
        json!({ "keys": null }),
        json!({ "keys": { "custom": [{ "name": "OTHER_KEY" }] } }),
    ] {
        let err = generic_patch(&cur, &patch).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict, "{patch}");
        assert!(err.message.contains("key_add"));
    }
    let ok = json!({ "keys": { "import_login_shell": true } });
    assert_eq!(generic_patch(&cur, &ok).unwrap(), ok);
}

#[test]
fn shortcut_bindings_are_checked_for_syntax() {
    for ok in [
        "Meta+KeyN",
        "Ctrl+Shift+KeyK",
        "Meta+Shift+BracketRight",
        "Ctrl+Tab",
        "Meta+Ctrl+Alt+Shift+Digit9",
        "F5",
        "Alt+F12",
        "Ctrl+Shift+PageDown",
        "Meta+Enter",
    ] {
        assert!(valid_binding(ok), "{ok}");
    }
    for bad in [
        "",
        "Meta+",
        "Shift+Meta+KeyK",
        "Meta+Meta+KeyK",
        "Cmd+KeyK",
        "Meta+k",
        "Meta+KeyKK",
        "Meta+Digit",
        "F13",
        "F0",
        "F05",
        "Meta+Slash+KeyK",
        "Ctrl+Shift+K",
    ] {
        assert!(!valid_binding(bad), "{bad}");
    }
}

#[test]
fn shortcuts_round_trip_absent_present_and_unknown() {
    let dir = tempfile::tempdir().unwrap();
    // Absent: the built-in (empty) map, no notice.
    let file = write(dir.path(), r#"{"version": 1}"#);
    let view = load(&file);
    assert!(view.settings.shortcuts.is_empty());
    assert!(view.notices.is_empty(), "{:?}", view.notices);

    // Present, with an unbound action and an id this app does not know.
    let file = write(
        dir.path(),
        r#"{"version": 1, "shortcuts": {"new-sandbox": "Meta+Shift+KeyN", "kill": null, "teleport": "Meta+KeyT"}}"#,
    );
    let view = load(&file);
    assert!(view.notices.is_empty(), "{:?}", view.notices);
    let s = &view.settings.shortcuts;
    assert_eq!(s["new-sandbox"].as_deref(), Some("Meta+Shift+KeyN"));
    assert_eq!(s["kill"], None, "null = unbound, kept");
    assert_eq!(
        s["teleport"].as_deref(),
        Some("Meta+KeyT"),
        "unknown ids are kept"
    );
    write_atomic(&file, &view.settings).unwrap();
    let again: Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        again["shortcuts"],
        json!({"kill": null, "new-sandbox": "Meta+Shift+KeyN", "teleport": "Meta+KeyT"})
    );

    // Bad entries fall back to the default, one notice each.
    let file = write(
        dir.path(),
        r#"{"version": 1, "shortcuts": {"zoom": "Meta+Return", "hide": 3, "palette": "Meta+KeyP"}}"#,
    );
    let view = load(&file);
    assert_eq!(view.settings.shortcuts.len(), 1);
    assert_eq!(
        view.settings.shortcuts["palette"].as_deref(),
        Some("Meta+KeyP")
    );
    assert_eq!(view.notices.len(), 2, "{:?}", view.notices);
    assert!(view.notices.iter().any(|n| n.contains("shortcuts.hide")));
    assert!(view
        .notices
        .iter()
        .any(|n| n.contains("shortcuts.zoom 'Meta+Return'")));
    let file = write(dir.path(), r#"{"version": 1, "shortcuts": ["Meta+KeyN"]}"#);
    let view = load(&file);
    assert!(view.settings.shortcuts.is_empty());
    assert_eq!(view.notices.len(), 1, "{:?}", view.notices);
}

#[test]
fn a_shortcuts_patch_replaces_the_map_and_refuses_bad_syntax() {
    let cur = Settings::default();
    let next = patched(
        &cur,
        &json!({"shortcuts": {"new-sandbox": "Meta+Shift+KeyN", "kill": null}}),
    )
    .unwrap();
    assert_eq!(next.shortcuts.len(), 2);
    assert_eq!(
        next.shortcuts["kill"], None,
        "null inside the map = unbound"
    );
    // The whole map is replaced: new-sandbox goes back to its default.
    let replaced = patched(&next, &json!({"shortcuts": {"kill": "Meta+KeyX"}})).unwrap();
    assert_eq!(
        replaced.shortcuts,
        BTreeMap::from([("kill".to_string(), Some("Meta+KeyX".to_string()))])
    );
    // Other sections still merge alongside.
    let both = patched(
        &replaced,
        &json!({"terminal": {"font_size": 14}, "shortcuts": {}}),
    )
    .unwrap();
    assert!(both.shortcuts.is_empty());
    assert_eq!(both.terminal.font_size, 14);
    // `shortcuts: null` resets them all; an unrelated patch keeps them.
    assert!(patched(&next, &json!({"shortcuts": null}))
        .unwrap()
        .shortcuts
        .is_empty());
    assert_eq!(
        patched(&next, &json!({"terminal": {"font_size": 14}}))
            .unwrap()
            .shortcuts,
        next.shortcuts
    );
    for bad in [
        json!({"shortcuts": {"zoom": "Meta+Return"}}),
        json!({"shortcuts": {"zoom": 3}}),
        json!({"shortcuts": "Meta+KeyN"}),
    ] {
        let err = patched(&cur, &bad).expect_err(&bad.to_string());
        assert_eq!(err.code, ApiErrorCode::Conflict, "{bad}");
    }
    // settings_set's generic patch takes shortcuts.
    assert!(generic_patch(&cur, &json!({"shortcuts": {"zoom": "Meta+KeyZ"}})).is_ok());
}

#[test]
fn every_save_gets_a_higher_revision_and_a_failed_one_none() {
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    assert_eq!(store.view().revision, 0);
    assert_eq!(store.saved().revision, 0);
    store
        .update(&json!({"terminal": {"font_size": 14}}))
        .unwrap();
    store
        .update(&json!({"terminal": {"font_size": 16}}))
        .unwrap();
    let saved = store.saved();
    assert_eq!(saved.revision, 2);
    assert_eq!(saved.settings.terminal.font_size, 16);
    assert_eq!(store.view().revision, 2);
    // A refused value changes nothing, the revision included.
    store
        .update(&json!({"terminal": {"font_size": 1}}))
        .unwrap_err();
    assert_eq!(store.saved().revision, 2);
    // Sent as `{revision, settings}` (the broadcast and `settings_set`).
    let json = serde_json::to_value(&saved).unwrap();
    assert_eq!(json["revision"], json!(2));
    assert_eq!(json["settings"]["terminal"]["font_size"], json!(16));
}

#[test]
fn a_generic_patch_cannot_change_store_entries() {
    let mut cur = Settings::default();
    let entry = crate::entry_store::Entry {
        id: "0123456789abcdef".into(),
        name: "region".into(),
        variable: "AWS_REGION".into(),
        value: Some("eu-west-1".into()),
        ..Default::default()
    };
    cur.env.entries.push(entry.clone());
    let other = crate::entry_store::Entry {
        id: "fedcba9876543210".into(),
        value: None,
        ..entry
    };
    for patch in [
        json!({ "env": { "entries": [] } }),
        json!({ "secrets": { "entries": [other] } }),
        json!({ "secrets": null, "env": null }),
    ] {
        let err = generic_patch(&cur, &patch).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict, "{patch}");
        assert!(
            err.message.contains("Secrets and Environment"),
            "{}",
            err.message
        );
    }
}

#[test]
fn store_entries_load_leniently() {
    let dir = tempfile::tempdir().unwrap();
    let id = |n: u8| format!("{n:016x}");
    let text = json!({
        "version": 1,
        "env": { "entries": [
            { "id": id(1), "name": "region", "variable": "AWS_REGION", "value": "eu-west-1", "default": true, "changed_ms": 5 },
            "not an entry",
            { "id": id(2), "name": "bad", "variable": "PATH", "value": "x" },
            { "id": id(1), "name": "again", "variable": "AGAIN" },
        ] },
        "secrets": { "entries": [
            { "id": id(3), "name": "work", "variable": "AWS_REGION", "value": "leaked", "default": true },
            { "id": "short", "name": "no-id", "variable": "X_KEY" },
            { "id": id(4), "name": "work", "variable": "Y_KEY" },
        ] },
    });
    let file = write(dir.path(), &text.to_string());
    let view = load(&file);
    let s = &view.settings;
    assert_eq!(s.env.entries.len(), 1);
    assert_eq!(s.env.entries[0].value.as_deref(), Some("eu-west-1"));
    assert_eq!(s.env.entries[0].changed_ms, 5);
    assert_eq!(s.secrets.entries.len(), 1);
    let work = &s.secrets.entries[0];
    assert_eq!(work.value, None, "a secret's value is never kept");
    assert!(
        !work.default,
        "a second default for AWS_REGION is switched off"
    );
    // Not an entry, PATH, a repeated id, a bad id, a repeated name, the
    // secret's value and the second default: one notice each.
    assert_eq!(view.notices.len(), 7, "{:#?}", view.notices);
    assert!(!serde_json::to_string(s).unwrap().contains("leaked"));
}

#[test]
fn settings_set_refuses_broker_port() {
    let mut cur = Settings::default();
    cur.mcp.broker.port = Some(41000);
    for patch in [
        json!({ "mcp": { "broker": { "port": 41001 } } }),
        json!({ "mcp": { "broker": null } }),
    ] {
        let err = generic_patch(&cur, &patch).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict, "{patch}");
    }
    // The broker's own save goes through the store.
    let dir = tempfile::tempdir().unwrap();
    let store = SettingsStore::open(dir.path().join("settings.json"));
    assert_eq!(store.get().mcp.broker.port, None);
    store
        .update(&json!({ "mcp": { "broker": { "port": 41002 } } }))
        .unwrap();
    let again = SettingsStore::open(dir.path().join("settings.json"));
    assert_eq!(again.get().mcp.broker.port, Some(41002));
}

#[test]
fn updates_default_to_automatic_checks_and_no_install_on_quit() {
    let s = Settings::default();
    assert!(s.updates.auto_check);
    assert!(!s.updates.install_on_quit);
    let (s, notices) = from_value(&json!({
        "updates": { "auto_check": false, "install_on_quit": true, "channel": "beta" }
    }));
    assert!(notices.is_empty(), "{notices:?}");
    assert!(!s.updates.auto_check);
    assert!(s.updates.install_on_quit);
    // A field a newer app wrote is kept.
    assert_eq!(s.updates.extra.get("channel"), Some(&json!("beta")));
    // A wrong type keeps the default, with a notice.
    let (s, notices) = from_value(&json!({ "updates": { "auto_check": "yes" } }));
    assert!(s.updates.auto_check);
    assert_eq!(notices.len(), 1, "{notices:?}");
    assert!(notices[0].starts_with("updates.auto_check"));
}
