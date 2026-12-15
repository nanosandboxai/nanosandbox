use super::*;
use crate::error::ApiErrorCode;
use crate::keys::MemoryStore;

fn settings_in(dir: &std::path::Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn item(key: &str, value: Option<&str>, secret: bool) -> McpItemInput {
    McpItemInput {
        key: key.into(),
        value: value.map(str::to_string),
        secret,
        ..Default::default()
    }
}

fn required(mut i: McpItemInput) -> McpItemInput {
    i.required = true;
    i
}

fn local(name: &str, env: Vec<McpItemInput>) -> McpInput {
    McpInput {
        id: None,
        name: name.into(),
        description: format!("{name} server"),
        transport: McpTransportInput::Stdio {
            command: "npx".into(),
            args: vec!["-y".into(), format!("@x/{name}")],
            env,
        },
        default: false,
    }
}

fn remote(name: &str, headers: Vec<McpItemInput>) -> McpInput {
    McpInput {
        id: None,
        name: name.into(),
        description: String::new(),
        transport: McpTransportInput::Http {
            url: "https://mcp.example.com/mcp".into(),
            headers,
        },
        default: false,
    }
}

#[test]
fn rejects_bad_fields() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let cases = [
        (
            local("my server", vec![]),
            "Name: Letters, digits, - and _ only",
        ),
        (local("", vec![]), "Name: Fill in this field."),
        (
            local("gh", vec![item("BAD KEY", Some("x"), false)]),
            "Variable: Letters, digits and _ only",
        ),
        (
            local(
                "gh",
                vec![item("A", Some("1"), false), item("A", Some("2"), false)],
            ),
            "A is listed twice",
        ),
        (
            McpInput {
                transport: McpTransportInput::Http {
                    url: "mcp.example.com".into(),
                    headers: vec![],
                },
                ..local("gh", vec![])
            },
            "URL: Enter a full URL (https://…)",
        ),
        (
            remote("gh", vec![item("X Key", Some("1"), false)]),
            "Header: Letters, digits and - only",
        ),
        (
            McpInput {
                transport: McpTransportInput::Stdio {
                    command: " ".into(),
                    args: vec![],
                    env: vec![],
                },
                ..local("gh", vec![])
            },
            "Command: Fill in this field.",
        ),
        (
            local("gh", vec![required(item("TOKEN", None, true))]),
            "Type a value for TOKEN",
        ),
    ];
    for (input, want) in cases {
        let e = save(&settings, &store, input, None).unwrap_err();
        assert_eq!(e.code, ApiErrorCode::Conflict);
        assert_eq!(e.message, want);
    }
    assert!(list(&settings).is_empty());
}

#[test]
fn rejects_duplicate_name() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    save(&settings, &store, local("gh", vec![]), None).unwrap();
    let e = save(&settings, &store, remote("gh", vec![]), None).unwrap_err();
    assert_eq!(e.message, "Name: gh exists");
}

#[test]
fn secret_values_live_in_the_vault_only() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(
        &settings,
        &store,
        local(
            "gh",
            vec![
                item("GITHUB_TOKEN", Some("ghp_secret"), true),
                item("LOG", Some("debug"), false),
            ],
        ),
        None,
    )
    .unwrap();
    let items = e.transport.items();
    assert_eq!(items[0].value, None);
    let sid = items[0].secret_id.clone().unwrap();
    assert!(valid_id(&sid));
    assert_eq!(
        store.get(&secret_account(&sid)).unwrap().as_deref(),
        Some("ghp_secret")
    );
    assert_eq!(items[1].value.as_deref(), Some("debug"));
    let file = std::fs::read_to_string(crate::settings_store::settings_file(dir.path())).unwrap();
    assert!(!file.contains("ghp_secret"));
    assert!(file.contains("\"mcp\""));
    // Resolved for a sandbox: the value comes back from the vault.
    let cfg = resolve(&e, &store).unwrap();
    assert_eq!(cfg.env["GITHUB_TOKEN"], "ghp_secret");
    assert_eq!(cfg.env["LOG"], "debug");
    assert_eq!(cfg.args, vec!["-y", "@x/gh"]);
    assert!(has_secret(&e));
}

#[test]
fn edit_keeps_a_secret_not_retyped_and_drops_a_removed_one() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let first = save(
        &settings,
        &store,
        remote(
            "linear",
            vec![
                item("Authorization", Some("Bearer a"), true),
                item("X-Old", Some("o"), true),
            ],
        ),
        None,
    )
    .unwrap();
    let auth = first.transport.items()[0].secret_id.clone().unwrap();
    let old = first.transport.items()[1].secret_id.clone().unwrap();
    // Edit: Authorization kept (no value), X-Old gone, a description change.
    let edited = save(
        &settings,
        &store,
        McpInput {
            id: Some(first.id.clone()),
            description: "Linear".into(),
            ..remote("linear", vec![item("Authorization", None, true)])
        },
        None,
    )
    .unwrap();
    assert_eq!(
        edited.transport.items()[0].secret_id.as_deref(),
        Some(auth.as_str())
    );
    assert_eq!(
        store.get(&secret_account(&auth)).unwrap().as_deref(),
        Some("Bearer a")
    );
    assert_eq!(store.get(&secret_account(&old)).unwrap(), None);
    // The transport changed (a header left): changed_ms moved.
    assert!(edited.changed_ms > first.changed_ms);
    // A retyped secret moves changed_ms too; the same value does not.
    let same = save(
        &settings,
        &store,
        McpInput {
            id: Some(first.id.clone()),
            ..remote(
                "linear",
                vec![item("Authorization", Some("Bearer a"), true)],
            )
        },
        None,
    )
    .unwrap();
    assert_eq!(same.changed_ms, edited.changed_ms);
    let new = save(
        &settings,
        &store,
        McpInput {
            id: Some(first.id.clone()),
            ..remote(
                "linear",
                vec![item("Authorization", Some("Bearer b"), true)],
            )
        },
        None,
    )
    .unwrap();
    assert!(new.changed_ms > same.changed_ms);
    assert_ne!(config_hash(&new), config_hash(&same));
}

#[test]
fn edit_of_catalog_server_becomes_custom() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(
        &settings,
        &store,
        remote("weather", vec![]),
        Some(McpSource::Catalog {
            catalog: OFFICIAL_CATALOG.into(),
            server: "io.github.x/weather".into(),
            version: Some("1.0.0".into()),
        }),
    )
    .unwrap();
    let edited = save(
        &settings,
        &store,
        McpInput {
            id: Some(e.id),
            ..remote("weather", vec![])
        },
        None,
    )
    .unwrap();
    assert_eq!(
        edited.source,
        McpSource::Custom {
            from: Some("io.github.x/weather".into())
        }
    );
}

#[test]
fn delete_removes_secrets() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(
        &settings,
        &store,
        local("gh", vec![item("T", Some("v"), true)]),
        None,
    )
    .unwrap();
    let sid = e.transport.items()[0].secret_id.clone().unwrap();
    let e2 = save(&settings, &store, local("fs", vec![]), None).unwrap();
    let gone = delete(&settings, &store, &[e.id.clone(), e2.id.clone()]).unwrap();
    assert_eq!(gone.len(), 2);
    assert!(list(&settings).is_empty());
    assert_eq!(store.get(&secret_account(&sid)).unwrap(), None);
    // Unknown id: nothing changes.
    let e3 = save(&settings, &store, local("x", vec![]), None).unwrap();
    let err = delete(
        &settings,
        &store,
        &[e3.id.clone(), "0123456789abcdef".into()],
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
    assert_eq!(list(&settings).len(), 1);
}

#[test]
fn effective_defaults_minus_excluded_plus_picked() {
    let mk = |id: &str, default: bool| McpEntry {
        id: id.into(),
        name: id.into(),
        default,
        ..Default::default()
    };
    let entries = vec![mk("a", true), mk("b", true), mk("c", false), mk("d", false)];
    let picks = EntryPicks {
        picked: vec!["c".into()],
        excluded: vec!["b".into()],
    };
    let got: Vec<&str> = effective(&entries, &picks)
        .iter()
        .map(|e| e.id.as_str())
        .collect();
    assert_eq!(got, vec!["a", "c"]);
}

#[test]
fn set_default_moves_changed_ms() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(&settings, &store, local("gh", vec![]), None).unwrap();
    let on = set_default(&settings, &e.id, true).unwrap();
    assert!(on.default);
    assert!(on.changed_ms > e.changed_ms);
    assert_eq!(
        set_default(&settings, "0123456789abcdef", true)
            .unwrap_err()
            .code,
        ApiErrorCode::NotFound
    );
}

#[test]
fn resolve_names_a_missing_secret() {
    let entry = McpEntry {
        id: "0123456789abcdef".into(),
        name: "gh".into(),
        transport: McpTransportSetting::Sse {
            url: "https://x.example/sse".into(),
            headers: vec![McpItem {
                key: "Authorization".into(),
                secret_id: Some("fedcba9876543210".into()),
                ..Default::default()
            }],
        },
        ..Default::default()
    };
    let err = resolve(&entry, &MemoryStore::default()).unwrap_err();
    assert!(err.contains("Authorization"), "{err}");
    let store = MemoryStore::default();
    store
        .set(&secret_account("fedcba9876543210"), "Bearer z")
        .unwrap();
    let cfg = resolve(&entry, &store).unwrap();
    assert_eq!(cfg.transport, McpTransport::Sse);
    assert_eq!(cfg.url.as_deref(), Some("https://x.example/sse"));
    assert_eq!(cfg.headers["Authorization"], "Bearer z");
}

#[test]
fn generic_patch_refuses_mcp() {
    let current = Settings::default();
    let patch = serde_json::json!({"mcp": {"entries": [{"id": "0123456789abcdef", "name": "x"}]}});
    let e = crate::settings_store::generic_patch(&current, &patch).unwrap_err();
    assert!(e.message.contains("MCP servers page"), "{}", e.message);
    let patch = serde_json::json!({"mcp": {"catalogs": [{"id": "official", "builtin": true, "enabled": false}]}});
    assert!(crate::settings_store::generic_patch(&current, &patch).is_err());
}

#[test]
fn sanitize_drops_bad_entries() {
    let mut entries = vec![
        McpEntry {
            id: "0123456789abcdef".into(),
            name: "ok".into(),
            ..Default::default()
        },
        McpEntry {
            id: "bad".into(),
            name: "noid".into(),
            ..Default::default()
        },
        McpEntry {
            id: "1123456789abcdef".into(),
            name: "ok".into(),
            ..Default::default()
        },
        McpEntry {
            id: "2123456789abcdef".into(),
            name: "has space".into(),
            ..Default::default()
        },
    ];
    let notes = sanitize(&mut entries);
    assert_eq!(entries.len(), 1);
    assert_eq!(notes.len(), 3);
}

#[test]
fn catalogs_builtin_and_custom() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    assert_eq!(
        catalog_enabled(&catalog_settings(&settings), OFFICIAL_CATALOG),
        Some(true)
    );
    let e = put_catalog(
        &settings,
        None,
        "Official MCP registry",
        "https://x.example",
    )
    .unwrap_err();
    assert!(e.message.contains("exists"));
    let c = put_catalog(&settings, None, "Team", "https://reg.example").unwrap();
    set_catalog_enabled(&settings, &c.id, false).unwrap();
    assert_eq!(
        catalog_enabled(&catalog_settings(&settings), &c.id),
        Some(false)
    );
    delete_catalog(&settings, OFFICIAL_CATALOG).unwrap();
    assert!(catalog_removed(
        &catalog_settings(&settings),
        OFFICIAL_CATALOG
    ));
    // Its name is free once removed.
    put_catalog(
        &settings,
        None,
        "Official MCP registry",
        "https://y.example",
    )
    .unwrap();
    delete_catalog(&settings, &c.id).unwrap();
    assert!(check_catalog(&settings, Some(OFFICIAL_CATALOG), "x", "https://z").is_err());
    assert_eq!(
        check_catalog(&settings, None, "Mine", "http://example.com")
            .unwrap_err()
            .message,
        "URL: Use an https:// address (http:// only for localhost)"
    );
}

#[test]
fn optional_items_with_no_value_are_left_out() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    // An optional API key (context7's Authorization) and an optional plain
    // header, neither given: the server is added without them.
    let e = save(
        &settings,
        &store,
        remote(
            "context7",
            vec![
                item("Authorization", None, true),
                item("X-Team", Some(""), false),
            ],
        ),
        None,
    )
    .unwrap();
    assert!(e.transport.items().is_empty());
    // Required and empty: refused, secret or not.
    for i in [
        required(item("K", None, true)),
        required(item("K", Some(""), false)),
    ] {
        let err = save(&settings, &store, local("x", vec![i]), None).unwrap_err();
        assert_eq!(err.message, "Type a value for K");
    }
}

#[test]
fn a_format_wraps_the_value_when_sent() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let mut auth = required(item("Authorization", Some("sk-1"), true));
    auth.format = Some("Bearer {}".into());
    let e = save(&settings, &store, remote("smithery", vec![auth]), None).unwrap();
    let stored = &e.transport.items()[0];
    assert_eq!(stored.format.as_deref(), Some("Bearer {}"));
    assert!(stored.required);
    assert_eq!(
        resolve(&e, &store).unwrap().headers["Authorization"],
        "Bearer sk-1"
    );
    // A format without exactly one {} is refused.
    let mut bad = item("Authorization", Some("x"), false);
    bad.format = Some("Bearer".into());
    let err = save(&settings, &store, remote("y", vec![bad]), None).unwrap_err();
    assert!(err.message.contains("{}"), "{}", err.message);
}
