use super::*;
use crate::entry_store::EntryPicks;
use crate::keys::MemoryStore;
use crate::mcp_store::{McpItemInput, McpSource, McpTransportInput};

fn settings_in(dir: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

fn remote(name: &str) -> McpInput {
    McpInput {
        id: None,
        name: name.into(),
        description: String::new(),
        transport: McpTransportInput::Http {
            url: "https://x.example/mcp".into(),
            headers: vec![McpItemInput {
                key: "Authorization".into(),
                value: Some("Bearer t".into()),
                secret: true,
                ..Default::default()
            }],
        },
        default: false,
    }
}

fn from_catalog() -> McpSource {
    McpSource::Catalog {
        catalog: "official".into(),
        server: "io.github.x/a".into(),
        version: Some("1".into()),
    }
}

#[test]
fn add_many_partial_failure() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let out = add(
        &settings,
        &store,
        vec![
            McpAddItem {
                input: remote("a"),
                source: from_catalog(),
            },
            McpAddItem {
                input: remote("bad name"),
                source: from_catalog(),
            },
            McpAddItem {
                input: remote("a"),
                source: McpSource::Imported {
                    from: "/x/.mcp.json".into(),
                },
            },
        ],
    );
    assert!(out[0].ok.is_some());
    assert!(out[1]
        .error
        .as_deref()
        .unwrap()
        .starts_with("bad name: Name:"));
    assert_eq!(out[2].error.as_deref(), Some("a: Name: a exists"));
    let list = mcp_store::list(&settings);
    assert_eq!(list.len(), 1);
    assert_eq!(list[0].source, from_catalog());
}

#[test]
fn delete_drops_picks_of_every_sandbox() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let e = mcp_store::save(&settings, &store, remote("a"), None).unwrap();
    crate::sandbox_mcp::save(
        dir.path(),
        "sb",
        &crate::sandbox_mcp::SandboxMcp {
            picks: EntryPicks {
                picked: vec![e.id.clone()],
                excluded: vec![],
            },
            ..Default::default()
        },
    )
    .unwrap();
    let r = delete(&settings, &store, dir.path(), std::slice::from_ref(&e.id)).unwrap();
    assert_eq!(r.sandboxes_updated, vec!["sb"]);
    assert!(mcp_store::list(&settings).is_empty());
}

#[test]
fn catalog_save_checks_the_url_and_restores_the_builtin() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let dead = crate::commands::skills::tests::dead_url();
    let e = catalog_save(
        &settings,
        dir.path(),
        McpCatalogInput {
            id: None,
            name: "Team".into(),
            url: dead,
        },
        1,
    )
    .unwrap_err();
    assert!(e.message.starts_with("URL: can't reach"), "{}", e.message);
    assert!(mcp_store::catalog_settings(&settings).is_empty());

    // A registry that answers is saved with its count.
    let routes = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
    let base = crate::commands::skills::tests::serve(routes.clone());
    let page = serde_json::json!({"servers": [{"server": {"name": "x/a", "description": "A",
        "remotes": [{"type": "streamable-http", "url": "https://a.example/mcp"}]}}]})
    .to_string();
    routes
        .lock()
        .unwrap()
        .push(("/v0.1/servers?version=latest&limit=1".into(), page.clone()));
    routes
        .lock()
        .unwrap()
        .push(("/v0.1/servers?version=latest&limit=100".into(), page));
    let saved = catalog_save(
        &settings,
        dir.path(),
        McpCatalogInput {
            id: None,
            name: "Team".into(),
            url: base,
        },
        5,
    )
    .unwrap();
    assert!(!saved.builtin);
    assert_eq!(saved.count, Some(1));

    // The removed built-in comes back when its URL is added.
    mcp_store::delete_catalog(&settings, mcp_store::OFFICIAL_CATALOG).unwrap();
    let back = catalog_save(
        &settings,
        dir.path(),
        McpCatalogInput {
            id: None,
            name: "Anything".into(),
            url: "https://registry.modelcontextprotocol.io/".into(),
        },
        6,
    );
    if std::env::var("NANOSB_MCP_REGISTRY_URL").is_err() {
        let back = back.unwrap();
        assert!(back.builtin);
        assert!(!mcp_store::catalog_removed(
            &mcp_store::catalog_settings(&settings),
            mcp_store::OFFICIAL_CATALOG
        ));
    }
}
