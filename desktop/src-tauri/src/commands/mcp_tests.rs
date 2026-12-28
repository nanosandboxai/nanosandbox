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
        auth: Default::default(),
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
    let r = delete(
        &settings,
        &store,
        dir.path(),
        std::slice::from_ref(&e.id),
        &crate::commands::mcp_auth::McpBroker::default(),
    )
    .unwrap();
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

/// A store whose sign-ins (`mcp-oauth:*`) can't be removed.
#[derive(Default)]
struct StuckSignIns(MemoryStore);

impl crate::keys::SecretStore for StuckSignIns {
    fn get(&self, key: &str) -> Result<Option<String>, String> {
        self.0.get(key)
    }
    fn set(&self, key: &str, value: &str) -> Result<(), String> {
        self.0.set(key, value)
    }
    fn remove(&self, key: &str) -> Result<bool, String> {
        if key.starts_with("mcp-oauth:") {
            return Err("locked".into());
        }
        self.0.remove(key)
    }
    fn label(&self) -> &'static str {
        "stuck store"
    }
}

#[test]
fn delete_drops_picks_even_when_a_sign_in_cleanup_fails() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = StuckSignIns::default();
    let mut input = remote("linear");
    input.auth = Some(crate::mcp_store::McpAuthInput::OAuth {
        client_id: None,
        client_secret: None,
        scopes: vec![],
    });
    let e = mcp_store::save(&settings, &store, input, None).unwrap();
    assert!(e.auth.is_oauth());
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
    let err = delete(
        &settings,
        &store,
        dir.path(),
        std::slice::from_ref(&e.id),
        &crate::commands::mcp_auth::McpBroker::default(),
    )
    .unwrap_err();
    assert!(
        err.message.contains("sign-ins were not removed") && err.message.contains("linear"),
        "{}",
        err.message
    );
    // The store and every sandbox's picks dropped it all the same.
    assert!(mcp_store::list(&settings).is_empty());
    let rec = crate::sandbox_mcp::load(dir.path(), "sb").unwrap().unwrap();
    assert!(rec.picks.picked.is_empty(), "{:?}", rec.picks);
}

// ── Check ─────────────────────────────────────────────────────────────────

use crate::mcp_catalog::tests::{json_resp, serve, Req, Resp};
use crate::mcp_store::{McpCheckResult, McpEntry as Entry};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const T: Duration = crate::mcp_catalog::TEST_TIMEOUT;

/// An MCP server that answers `initialize`.
fn ok_server() -> String {
    serve(Arc::new(|r: &Req| {
        if r.body.contains("initialize") && !r.body.contains("notifications") {
            json_resp(serde_json::json!({"jsonrpc": "2.0", "id": 1, "result": {
                "serverInfo": {"name": "demo", "version": "1"}}}))
        } else {
            Resp::Full(202, vec![], String::new())
        }
    }))
}

/// A server that signs in with OAuth (MCP authorization).
fn oauth_server() -> String {
    serve(Arc::new(|_r: &Req| {
        Resp::Full(
            401,
            vec![(
                "WWW-Authenticate".into(),
                "Bearer resource_metadata=\"https://x/.well-known/oauth-protected-resource\""
                    .into(),
            )],
            String::new(),
        )
    }))
}

fn at(base: &str, name: &str, secret: bool) -> McpInput {
    let headers = if secret {
        vec![McpItemInput {
            key: "Authorization".into(),
            value: Some("Bearer t".into()),
            secret: true,
            ..Default::default()
        }]
    } else {
        vec![]
    };
    McpInput {
        transport: McpTransportInput::Http {
            url: format!("{base}/mcp"),
            headers,
        },
        ..remote(name)
    }
}

struct Fixture {
    _dir: tempfile::TempDir,
    settings: SettingsStore,
    store: MemoryStore,
    checks: McpChecks,
}

fn fixture() -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    Fixture {
        _dir: dir,
        settings,
        store: MemoryStore::default(),
        checks: McpChecks::default(),
    }
}

impl Fixture {
    fn add(&self, input: McpInput) -> Entry {
        mcp_store::save(&self.settings, &self.store, input, None).unwrap()
    }
    fn check(&self, id: &str) -> Result<Entry, ApiError> {
        check(&self.settings, &self.store, &self.checks, id, T)
    }
}

#[test]
fn check_ok_server_is_none() {
    let f = fixture();
    let e = f.add(at(&ok_server(), "a", false));
    let got = f.check(&e.id).unwrap();
    let c = got.check.clone().expect("check saved");
    assert_eq!(c.result, McpCheckResult::None);
    assert_eq!(c.detail, None);
    assert!(c.checked_ms > 0);
    assert_eq!(got.auth, crate::mcp_store::McpAuth::None);
    assert_eq!(mcp_store::list(&f.settings)[0].check, got.check, "saved");
    assert_eq!(got.changed_ms, e.changed_ms);
}

#[test]
fn check_oauth_server_switches_auth_when_no_secret_headers() {
    let f = fixture();
    let e = f.add(at(&oauth_server(), "a", false));
    let got = f.check(&e.id).unwrap();
    assert_eq!(got.check.unwrap().result, McpCheckResult::Oauth);
    assert_eq!(
        got.auth,
        crate::mcp_store::McpAuth::OAuth {
            client_id: None,
            client_secret_id: None,
            scopes: vec![],
        }
    );
    assert!(mcp_store::list(&f.settings)[0].auth.is_oauth());
    // Checked again (now OAuth, probed without a bearer): still oauth.
    let again = f.check(&e.id).unwrap();
    assert_eq!(again.check.unwrap().result, McpCheckResult::Oauth);
    assert!(again.auth.is_oauth());
}

#[test]
fn check_oauth_server_keeps_auth_when_secret_headers_present() {
    let f = fixture();
    let e = f.add(at(&oauth_server(), "a", true));
    let got = f.check(&e.id).unwrap();
    assert_eq!(got.check.unwrap().result, McpCheckResult::Oauth);
    assert_eq!(got.auth, crate::mcp_store::McpAuth::None);
    assert_eq!(got.changed_ms, e.changed_ms);
}

#[test]
fn check_401_without_oauth_is_key() {
    let f = fixture();
    let base = serve(Arc::new(|_r: &Req| Resp::Full(401, vec![], String::new())));
    let e = f.add(at(&base, "a", true));
    let got = f.check(&e.id).unwrap();
    assert_eq!(got.check.unwrap().result, McpCheckResult::Key);
    assert_eq!(got.auth, crate::mcp_store::McpAuth::None);
}

#[test]
fn check_timeout_is_unknown_with_detail() {
    let f = fixture();
    // Accepts the connection, never answers.
    let silent = serve(Arc::new(|_r: &Req| {
        std::thread::sleep(Duration::from_secs(5));
        Resp::Full(200, vec![], String::new())
    }));
    let e = f.add(at(&silent, "a", false));
    let started = std::time::Instant::now();
    let got = check(
        &f.settings,
        &f.store,
        &f.checks,
        &e.id,
        Duration::from_millis(300),
    )
    .unwrap();
    assert!(started.elapsed() < Duration::from_secs(3));
    let c = got.check.unwrap();
    assert_eq!(c.result, McpCheckResult::Unknown);
    assert_eq!(
        c.detail.as_deref(),
        Some("The server did not answer in time.")
    );
    // A 5xx is unknown too, with its reason.
    let broken = serve(Arc::new(|_r: &Req| Resp::Full(502, vec![], String::new())));
    let e = f.add(at(&broken, "b", false));
    let c = f.check(&e.id).unwrap().check.unwrap();
    assert_eq!(c.result, McpCheckResult::Unknown);
    assert_eq!(c.detail.as_deref(), Some("The server answered HTTP 502."));
}

#[test]
fn check_stdio_is_refused() {
    let f = fixture();
    let e = f.add(McpInput {
        transport: McpTransportInput::Stdio {
            command: "npx".into(),
            args: vec![],
            env: vec![],
        },
        ..remote("local")
    });
    let err = f.check(&e.id).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "local runs inside the sandbox, so there is nothing to check."
    );
    assert_eq!(mcp_store::list(&f.settings)[0].check, None);
    let err = f.check("00000000000000ff").unwrap_err();
    assert_eq!(err.code, ApiErrorCode::NotFound);
}

#[test]
fn ignore_saves_and_returns_the_entry() {
    let f = fixture();
    let e = f.add(at(&ok_server(), "a", false));
    let on = ignore(&f.settings, &e.id, true).unwrap();
    assert!(on.sign_in_ignored);
    assert!(mcp_store::list(&f.settings)[0].sign_in_ignored);
}

#[test]
fn concurrent_checks_for_one_entry_save_once_and_agree() {
    let f = Arc::new(fixture());
    let hits = Arc::new(Mutex::new(0u32));
    let (open, gate) = std::sync::mpsc::channel::<()>();
    let gate = Arc::new(Mutex::new(gate));
    let h = hits.clone();
    let base = serve(Arc::new(move |r: &Req| {
        if r.body.contains("\"initialize\"") {
            *h.lock().unwrap() += 1;
            let _ = gate.lock().unwrap().recv();
            return Resp::Full(401, vec![], String::new());
        }
        Resp::Full(202, vec![], String::new())
    }));
    let e = f.add(at(&base, "a", false));
    let run = |f: Arc<Fixture>, id: String| std::thread::spawn(move || f.check(&id));
    let first = run(f.clone(), e.id.clone());
    while *hits.lock().unwrap() == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    let second = run(f.clone(), e.id.clone());
    while f.checks.waiting(&e.id) == 0 {
        std::thread::sleep(Duration::from_millis(5));
    }
    open.send(()).unwrap();
    let a = first.join().unwrap().unwrap();
    let b = second.join().unwrap().unwrap();
    assert_eq!(*hits.lock().unwrap(), 1, "one probe");
    assert_eq!(a, b);
    assert_eq!(a.check.as_ref().unwrap().result, McpCheckResult::Key);
    assert_eq!(mcp_store::list(&f.settings)[0], a, "one save");
    assert_eq!(f.checks.waiting(&e.id), 0);
    // Once done, the next check probes again.
    drop(open);
    f.check(&e.id).unwrap();
    assert_eq!(*hits.lock().unwrap(), 2);
}

#[test]
fn check_switch_to_oauth_marks_applied_sandboxes_pending() {
    let dir = tempfile::tempdir().unwrap();
    let f = fixture();
    let e = f.add(at(&oauth_server(), "a", false));
    let ok = f.add(at(&ok_server(), "b", false));
    let applied = |e: &Entry| (e.id.clone(), mcp_store::config_hash(e));
    crate::sandbox_mcp::save(
        dir.path(),
        "sb",
        &crate::sandbox_mcp::SandboxMcp {
            picks: EntryPicks {
                picked: vec![e.id.clone(), ok.id.clone()],
                excluded: vec![],
            },
            applied_hashes: [applied(&e), applied(&ok)].into_iter().collect(),
            ..Default::default()
        },
    )
    .unwrap();
    let switched = f.check(&e.id).unwrap();
    let plain = f.check(&ok.id).unwrap();
    let rec = crate::sandbox_mcp::load(dir.path(), "sb").unwrap().unwrap();
    // The switch changed what the sandbox gets: pending.
    assert_ne!(rec.applied_hashes[&e.id], mcp_store::config_hash(&switched));
    // A check alone did not.
    assert_eq!(rec.applied_hashes[&ok.id], mcp_store::config_hash(&plain));
}
