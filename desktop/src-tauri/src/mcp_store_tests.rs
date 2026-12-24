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
        ..Default::default()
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
        ..Default::default()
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

fn oauth_input(client_id: Option<&str>, client_secret: Option<&str>) -> Option<McpAuthInput> {
    Some(McpAuthInput::OAuth {
        client_id: client_id.map(str::to_string),
        client_secret: client_secret.map(str::to_string),
        scopes: vec![],
    })
}

#[test]
fn edit_without_auth_keeps_oauth() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let gh = save(
        &settings,
        &store,
        McpInput {
            auth: oauth_input(Some("Iv1.abc"), Some("shh")),
            ..remote("github", vec![])
        },
        None,
    )
    .unwrap();
    // Today's dialog sends no `auth`: an edit keeps the stored sign-in and
    // its client secret.
    let edited = save(
        &settings,
        &store,
        McpInput {
            id: Some(gh.id.clone()),
            description: "GitHub".into(),
            ..remote("github", vec![])
        },
        None,
    )
    .unwrap();
    assert_eq!(edited.auth, gh.auth);
    let McpAuth::OAuth {
        client_secret_id: Some(sid),
        ..
    } = &edited.auth
    else {
        panic!("{:?}", edited.auth);
    };
    assert_eq!(
        store.get(&secret_account(sid)).unwrap().as_deref(),
        Some("shh")
    );
    // A kept OAuth still needs a remote server.
    let err = save(
        &settings,
        &store,
        McpInput {
            id: Some(gh.id.clone()),
            ..local("github", vec![])
        },
        None,
    )
    .unwrap_err();
    assert_eq!(
        err.message,
        "Sign-in: OAuth needs a remote server (HTTP or SSE)"
    );
    // A new server with no `auth` has none.
    let plain = save(&settings, &store, remote("plain", vec![]), None).unwrap();
    assert_eq!(plain.auth, McpAuth::None);
}

#[test]
fn entry_with_oauth_and_stdio_is_refused() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let err = save(
        &settings,
        &store,
        McpInput {
            auth: oauth_input(None, None),
            ..local("gh", vec![])
        },
        None,
    )
    .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "Sign-in: OAuth needs a remote server (HTTP or SSE)"
    );
    assert!(list(&settings).is_empty());
    // A client secret needs a client ID.
    let err = save(
        &settings,
        &store,
        McpInput {
            auth: oauth_input(None, Some("s")),
            ..remote("linear", vec![])
        },
        None,
    )
    .unwrap_err();
    assert_eq!(err.message, "Client secret: Fill in the Client ID first");
    // A stored entry that reads as OAuth over stdio is dropped on load.
    let mut entries = vec![McpEntry {
        id: "00000000000000b1".into(),
        name: "gh".into(),
        auth: McpAuth::OAuth {
            client_id: None,
            client_secret_id: None,
            scopes: vec![],
        },
        ..Default::default()
    }];
    let notes = sanitize(&mut entries);
    assert!(entries.is_empty());
    assert_eq!(
        notes,
        vec!["mcp.entries: gh: OAuth needs a remote server; the entry is ignored".to_string()]
    );
}

#[test]
fn oauth_entry_keeps_its_client_secret_in_the_vault() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    // DCR: no client of its own.
    let plain = save(
        &settings,
        &store,
        McpInput {
            auth: oauth_input(None, None),
            ..remote("linear", vec![item("X-Team", Some("core"), false)])
        },
        None,
    )
    .unwrap();
    assert_eq!(
        plain.auth,
        McpAuth::OAuth {
            client_id: None,
            client_secret_id: None,
            scopes: vec![],
        }
    );
    // The user's own OAuth app.
    let gh = save(
        &settings,
        &store,
        McpInput {
            auth: oauth_input(Some("Iv1.abc"), Some("shh")),
            ..remote("github", vec![])
        },
        None,
    )
    .unwrap();
    let McpAuth::OAuth {
        client_id,
        client_secret_id: Some(sid),
        ..
    } = gh.auth.clone()
    else {
        panic!("{:?}", gh.auth);
    };
    assert_eq!(client_id.as_deref(), Some("Iv1.abc"));
    assert_eq!(
        store.get(&secret_account(&sid)).unwrap().as_deref(),
        Some("shh")
    );
    let raw = std::fs::read_to_string(crate::settings_store::settings_file(dir.path())).unwrap();
    assert!(!raw.contains("shh"));
    // An edit that does not retype the secret keeps it.
    let kept = save(
        &settings,
        &store,
        McpInput {
            id: Some(gh.id.clone()),
            auth: oauth_input(Some("Iv1.abc"), None),
            ..remote("github", vec![])
        },
        None,
    )
    .unwrap();
    assert_eq!(kept.auth, gh.auth);
    assert_eq!(kept.changed_ms, gh.changed_ms);
    // Switching back to headers drops the client secret.
    let none = save(
        &settings,
        &store,
        McpInput {
            id: Some(gh.id.clone()),
            auth: Some(McpAuthInput::None),
            ..remote("github", vec![])
        },
        None,
    )
    .unwrap();
    assert_eq!(none.auth, McpAuth::None);
    assert!(none.changed_ms > gh.changed_ms);
    assert_eq!(store.get(&secret_account(&sid)).unwrap(), None);
    // Deleting an entry removes its client secret.
    let gh2 = save(
        &settings,
        &store,
        McpInput {
            id: Some(gh.id.clone()),
            auth: oauth_input(Some("Iv1.abc"), Some("again")),
            ..remote("github", vec![])
        },
        None,
    )
    .unwrap();
    let McpAuth::OAuth {
        client_secret_id: Some(sid2),
        ..
    } = gh2.auth
    else {
        panic!()
    };
    delete(&settings, &store, std::slice::from_ref(&gh.id)).unwrap();
    assert_eq!(store.get(&secret_account(&sid2)).unwrap(), None);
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
    let cfg = resolve(&e, &store, None).unwrap();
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
    let err = resolve(&entry, &MemoryStore::default(), None).unwrap_err();
    assert!(err.contains("Authorization"), "{err}");
    let store = MemoryStore::default();
    store
        .set(&secret_account("fedcba9876543210"), "Bearer z")
        .unwrap();
    let cfg = resolve(&entry, &store, None).unwrap();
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
        resolve(&e, &store, None).unwrap().headers["Authorization"],
        "Bearer sk-1"
    );
    // A format without exactly one {} is refused.
    let mut bad = item("Authorization", Some("x"), false);
    bad.format = Some("Bearer".into());
    let err = save(&settings, &store, remote("y", vec![bad]), None).unwrap_err();
    assert!(err.message.contains("{}"), "{}", err.message);
}

fn oauth_entry() -> McpEntry {
    McpEntry {
        id: "0123456789abcdef".into(),
        name: "linear".into(),
        transport: McpTransportSetting::Http {
            url: "https://mcp.linear.app/mcp?team=1".into(),
            headers: vec![
                McpItem {
                    key: "X-Team".into(),
                    value: Some("core".into()),
                    ..Default::default()
                },
                McpItem {
                    key: "Authorization".into(),
                    secret_id: Some("fedcba9876543210".into()),
                    ..Default::default()
                },
            ],
        },
        auth: McpAuth::OAuth {
            client_id: None,
            client_secret_id: None,
            scopes: Vec::new(),
        },
        changed_ms: 1,
        ..Default::default()
    }
}

#[test]
fn oauth_entry_resolves_to_guest_url_without_headers() {
    let via = BrokerRoute {
        url: format!(
            "http://192.168.127.254:4100/r/{}/mcp?team=1",
            "ab".repeat(32)
        ),
    };
    // No secret in the store: the proxy adds the headers, so none is read.
    let cfg = resolve(&oauth_entry(), &MemoryStore::default(), Some(&via)).unwrap();
    assert_eq!(cfg.transport, McpTransport::Http);
    assert_eq!(cfg.url.as_deref(), Some(via.url.as_str()));
    assert!(cfg.url.unwrap().starts_with("http://192.168.127.254:"));
    assert!(cfg.headers.is_empty(), "{:?}", cfg.headers);
    // SSE keeps its transport.
    let mut sse = oauth_entry();
    sse.transport = McpTransportSetting::Sse {
        url: "https://mcp.sentry.dev/sse".into(),
        headers: vec![],
    };
    let cfg = resolve(&sse, &MemoryStore::default(), Some(&via)).unwrap();
    assert_eq!(cfg.transport, McpTransport::Sse);
    assert!(cfg.headers.is_empty());
}

#[test]
fn oauth_entry_without_broker_is_refused_with_plain_message() {
    let err = resolve(&oauth_entry(), &MemoryStore::default(), None).unwrap_err();
    assert_eq!(
        err,
        "MCP server linear signs in through the app, but the app's MCP sign-in proxy isn't running. Restart the app."
    );
}

#[test]
fn header_entry_is_unchanged() {
    let mut e = oauth_entry();
    e.auth = McpAuth::None;
    let store = MemoryStore::default();
    store
        .set(&secret_account("fedcba9876543210"), "Bearer z")
        .unwrap();
    let via = BrokerRoute {
        url: "http://192.168.127.254:1/r/x/mcp".into(),
    };
    for via in [None, Some(&via)] {
        let cfg = resolve(&e, &store, via).unwrap();
        assert_eq!(cfg.transport, McpTransport::Http);
        assert_eq!(
            cfg.url.as_deref(),
            Some("https://mcp.linear.app/mcp?team=1")
        );
        assert_eq!(cfg.headers.len(), 2);
        assert_eq!(cfg.headers["Authorization"], "Bearer z");
        assert_eq!(cfg.headers["X-Team"], "core");
    }
}

#[test]
fn config_hash_counts_oauth_so_switching_shows_as_a_change() {
    let oauth = oauth_entry();
    let mut plain = oauth.clone();
    plain.auth = McpAuth::None;
    assert_ne!(config_hash(&oauth), config_hash(&plain));
    // An entry with no sign-in hashes as before (sandboxes applied with an
    // earlier app show no change).
    let old = crate::skill_store::sha256_hex(
        serde_json::json!({
            "name": plain.name,
            "transport": plain.transport,
            "changed_ms": plain.changed_ms,
        })
        .to_string()
        .as_bytes(),
    );
    assert_eq!(config_hash(&plain), old);
}

fn checked(result: McpCheckResult) -> McpCheck {
    McpCheck {
        result,
        checked_ms: 42,
        detail: None,
    }
}

/// `e` with a saved check and the sign-in ignored.
fn with_check(settings: &SettingsStore, e: &McpEntry) -> McpEntry {
    record_check(settings, &e.id, e, checked(McpCheckResult::Key)).unwrap();
    set_ignored(settings, &e.id, true).unwrap()
}

fn edit_of(e: &McpEntry, headers: Vec<McpItemInput>) -> McpInput {
    McpInput {
        id: Some(e.id.clone()),
        ..remote(&e.name, headers)
    }
}

#[test]
fn edit_changing_url_clears_check_and_ignored() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(&settings, &store, remote("x", vec![]), None).unwrap();
    let e = with_check(&settings, &e);
    assert_eq!(e.check, Some(checked(McpCheckResult::Key)));
    assert!(e.sign_in_ignored);

    // Name, description and default keep them.
    let kept = save(
        &settings,
        &store,
        McpInput {
            name: "y".into(),
            description: "d".into(),
            default: true,
            ..edit_of(&e, vec![])
        },
        None,
    )
    .unwrap();
    assert_eq!(kept.check, e.check);
    assert!(kept.sign_in_ignored);
    let kept = set_default(&settings, &e.id, false).unwrap();
    assert!(kept.check.is_some() && kept.sign_in_ignored);

    // A new URL clears both.
    let mut moved = edit_of(&kept, vec![]);
    moved.transport = McpTransportInput::Http {
        url: "https://other.example.com/mcp".into(),
        headers: vec![],
    };
    let moved = save(&settings, &store, moved, None).unwrap();
    assert_eq!(moved.check, None);
    assert!(!moved.sign_in_ignored);

    // So do new headers, a new secret value and a new sign-in.
    let e = with_check(&settings, &moved);
    let mut with_header = edit_of(&e, vec![item("Authorization", Some("Bearer a"), true)]);
    with_header.transport = McpTransportInput::Http {
        url: "https://other.example.com/mcp".into(),
        headers: vec![item("Authorization", Some("Bearer a"), true)],
    };
    let e2 = save(&settings, &store, with_header.clone(), None).unwrap();
    assert_eq!(e2.check, None);
    let e2 = with_check(&settings, &e2);
    if let McpTransportInput::Http { headers, .. } = &mut with_header.transport {
        headers[0].value = Some("Bearer b".into());
    }
    let e3 = save(&settings, &store, with_header.clone(), None).unwrap();
    assert_eq!(e3.check, None, "a retyped token clears the check");
    let _ = with_check(&settings, &e2);
    let e4 = save(
        &settings,
        &store,
        McpInput {
            auth: Some(McpAuthInput::OAuth {
                client_id: None,
                client_secret: None,
                scopes: vec![],
            }),
            ..with_header
        },
        None,
    )
    .unwrap();
    assert_eq!(e4.check, None);
    assert!(!e4.sign_in_ignored);
}

#[test]
fn ignore_is_saved_and_cleared_by_edit() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(&settings, &store, remote("x", vec![]), None).unwrap();
    let before = config_hash(&e);
    let on = set_ignored(&settings, &e.id, true).unwrap();
    assert!(on.sign_in_ignored);
    assert!(list(&settings)[0].sign_in_ignored, "saved");
    // Ignoring is not a change a sandbox has to apply.
    assert_eq!(on.changed_ms, e.changed_ms);
    assert_eq!(config_hash(&on), before);
    let off = set_ignored(&settings, &e.id, false).unwrap();
    assert!(!off.sign_in_ignored);
    set_ignored(&settings, &e.id, true).unwrap();
    // An edit of the URL clears it.
    let mut moved = edit_of(&e, vec![]);
    moved.transport = McpTransportInput::Http {
        url: "https://other.example.com/mcp".into(),
        headers: vec![],
    };
    assert!(
        !save(&settings, &store, moved, None)
            .unwrap()
            .sign_in_ignored
    );
    let err = set_ignored(&settings, "00000000000000ff", true).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
}

#[test]
fn a_check_never_changes_what_a_sandbox_applies_unless_it_switches_auth() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = save(&settings, &store, remote("x", vec![]), None).unwrap();
    let before = config_hash(&e);
    let none = record_check(&settings, &e.id, &e, checked(McpCheckResult::None)).unwrap();
    assert_eq!(config_hash(&none), before);
    assert_eq!(none.auth, McpAuth::None);
    // A check of a target that changed meanwhile is not saved.
    let mut stale = e.clone();
    stale.transport = McpTransportSetting::Http {
        url: "https://old.example.com/mcp".into(),
        headers: vec![],
    };
    let got = record_check(&settings, &e.id, &stale, checked(McpCheckResult::Oauth)).unwrap();
    assert_eq!(got.check, none.check);
    assert_eq!(got.auth, McpAuth::None);
    // An OAuth result switches it.
    let oauth = record_check(&settings, &e.id, &e, checked(McpCheckResult::Oauth)).unwrap();
    assert!(oauth.auth.is_oauth());
    assert_ne!(config_hash(&oauth), before);
    // Serialized: `check` and `sign_in_ignored` are in settings.json.
    let v = serde_json::to_value(&oauth).unwrap();
    assert_eq!(v["check"]["result"], "oauth");
    assert_eq!(v["check"]["checked_ms"], 42);
}

#[test]
fn retyped_secret_during_a_check_is_not_overwritten() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let input = remote("x", vec![item("Authorization", Some("Bearer old"), true)]);
    let e = save(&settings, &store, input.clone(), None).unwrap();
    // A check starts with the old token…
    let probed = e.clone();
    // …the user retypes it meanwhile (same secret_id, new value)…
    let mut retyped = McpInput {
        id: Some(e.id.clone()),
        ..input
    };
    if let McpTransportInput::Http { headers, .. } = &mut retyped.transport {
        headers[0].value = Some("Bearer new".into());
    }
    let edited = save(&settings, &store, retyped, None).unwrap();
    assert_eq!(edited.transport, probed.transport, "same secret_id");
    // …so the old check's `key` is not saved over it.
    let got = record_check(&settings, &e.id, &probed, checked(McpCheckResult::Key)).unwrap();
    assert_eq!(got.check, None);
    assert_eq!(list(&settings)[0].check, None);
}

#[test]
fn an_authorization_header_keeps_a_server_off_oauth() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    // Not marked secret, still a token.
    let e = save(
        &settings,
        &store,
        remote("x", vec![item("Authorization", Some("Bearer t"), false)]),
        None,
    )
    .unwrap();
    let got = record_check(&settings, &e.id, &e, checked(McpCheckResult::Oauth)).unwrap();
    assert_eq!(got.check.unwrap().result, McpCheckResult::Oauth);
    assert_eq!(got.auth, McpAuth::None);
    assert_eq!(got.changed_ms, e.changed_ms);
}

/// The missing-secret error is read by the UI (`mcp-check.ts`
/// `missingSecretKey`) to offer Add token on that header: both sides test
/// against `desktop/tests/mcp-missing-secret.json`.
#[test]
fn resolve_missing_secret_matches_the_shared_wording() {
    let case: serde_json::Value =
        serde_json::from_str(include_str!("../../tests/mcp-missing-secret.json")).unwrap();
    let field = |k: &str| case[k].as_str().unwrap().to_string();
    let entry = McpEntry {
        id: "0123456789abcdef".into(),
        name: field("server"),
        transport: McpTransportSetting::Http {
            url: "https://x.example/mcp".into(),
            headers: vec![McpItem {
                key: field("key"),
                secret_id: Some("fedcba9876543210".into()),
                ..Default::default()
            }],
        },
        ..Default::default()
    };
    let err = resolve(&entry, &MemoryStore::default(), None).unwrap_err();
    assert_eq!(err, field("message"));
}
