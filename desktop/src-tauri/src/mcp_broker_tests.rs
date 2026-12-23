use super::*;
use crate::mcp_store::{McpAuth, McpItem, McpTransportSetting};
use crate::settings_store::{settings_file, SettingsStore};
use nanosb_mcp_broker::{ClientCreds, Grant, GrantStore, RouteTable, TokenSet};
use serde_json::json;
#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

const ID_LIN: &str = "00000000000000a1";
const ID_SEN: &str = "00000000000000a2";
const ID_HDR: &str = "00000000000000a3";

fn oauth(id: &str, name: &str, url: &str) -> McpEntry {
    McpEntry {
        id: id.into(),
        name: name.into(),
        transport: McpTransportSetting::Http {
            url: url.into(),
            headers: vec![
                McpItem {
                    key: "X-Team".into(),
                    value: Some("core".into()),
                    ..Default::default()
                },
                McpItem {
                    key: "X-Secret".into(),
                    secret_id: Some("00000000000000ff".into()),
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

struct Fixture {
    _dir: tempfile::TempDir,
    home: std::path::PathBuf,
    settings: Arc<SettingsStore>,
    vault: Arc<VaultStore>,
}

impl Fixture {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().to_path_buf();
        let settings = Arc::new(SettingsStore::open(settings_file(&home)));
        let mut header_only = oauth(ID_HDR, "plain", "https://plain.example.com/mcp");
        header_only.auth = McpAuth::None;
        settings
            .update(&json!({ "mcp": { "entries": [
                oauth(ID_LIN, "linear", "https://mcp.linear.app/mcp?team=1"),
                oauth(ID_SEN, "sentry", "https://mcp.sentry.dev/sse"),
                header_only,
            ] } }))
            .unwrap();
        let vault = Arc::new(VaultStore::for_home(&home));
        Self {
            _dir: dir,
            home,
            settings,
            vault,
        }
    }

    fn lookup(&self) -> EntryLookup {
        let s = self.settings.clone();
        Arc::new(move |id: &str| s.get().mcp.entries.into_iter().find(|e| e.id == id))
    }

    fn entry(&self, id: &str) -> McpEntry {
        (self.lookup())(id).unwrap()
    }

    async fn start(&self) -> (Broker, StartNote) {
        Broker::start(
            &self.home,
            self.vault.clone(),
            &self.settings,
            self.lookup(),
        )
        .await
        .unwrap()
    }

    fn routes(&self) -> RouteFile {
        RouteFile::open(&self.home, self.lookup())
    }
}

fn block_on<F: std::future::Future>(f: F) -> F::Output {
    tauri::async_runtime::block_on(f)
}

#[test]
fn guest_url_keeps_upstream_path_and_query() {
    let tok = "ab".repeat(32);
    assert_eq!(
        guest_url(
            4100,
            &tok,
            &url::Url::parse("https://mcp.example.com/mcp").unwrap()
        ),
        format!("http://192.168.127.254:4100/r/{tok}/mcp")
    );
    assert_eq!(
        guest_url(
            4100,
            &tok,
            &url::Url::parse("https://mcp.example.com/v1/sse?team=a&x=1").unwrap()
        ),
        format!("http://192.168.127.254:4100/r/{tok}/v1/sse?team=a&x=1")
    );
    assert_eq!(
        guest_url(
            1,
            &tok,
            &url::Url::parse("https://mcp.example.com").unwrap()
        ),
        format!("http://192.168.127.254:1/r/{tok}/")
    );
    assert_eq!(GUEST_HOST, "192.168.127.254");
}

#[test]
fn broker_restarts_on_saved_port_with_saved_routes() {
    let fx = Fixture::new();
    block_on(async {
        let (b, note) = fx.start().await;
        assert_eq!(note, StartNote::Same);
        assert_ne!(b.port, 0);
        assert_eq!(fx.settings.get().mcp.broker.port, Some(b.port));
        let port = b.port;
        let token = b.routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
        b.shutdown().await;
        // The port is free once every copy of the old listener is closed
        // (see `closed`), as it is when the app starts again.
        closed(port).await;

        let (b, note) = fx.start().await;
        assert_eq!(note, StartNote::Same);
        assert_eq!(b.port, port);
        let route = b.routes.get(&token).expect("the saved route resolves");
        assert_eq!(route.sandbox, "web");
        assert_eq!(route.entry_id, ID_LIN);
        assert_eq!(route.upstream.as_str(), "https://mcp.linear.app/mcp?team=1");
        // Only the entry's non-secret headers.
        assert_eq!(route.headers, vec![("X-Team".into(), "core".into())]);
        b.shutdown().await;
    });
}

#[test]
fn taken_port_moves_and_reapplies() {
    let fx = Fixture::new();
    block_on(async {
        let (b, _) = fx.start().await;
        let from = b.port;
        b.routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
        b.routes.route_for("web", &fx.entry(ID_SEN)).unwrap();
        b.routes.route_for("api", &fx.entry(ID_LIN)).unwrap();
        b.shutdown().await;

        // Hold the old port. A parallel test may have been given it in the
        // meantime: then it is taken anyway (retried a few times in case
        // that test lets it go again).
        let mut _taken = None;
        for _ in 0..20 {
            match std::net::TcpListener::bind(("127.0.0.1", from)) {
                Ok(l) => {
                    _taken = Some(l);
                    break;
                }
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        }
        let (b, note) = fx.start().await;
        let StartNote::Moved { from: f, to } = note else {
            panic!("expected Moved, got {note:?}");
        };
        assert_eq!(f, from);
        assert_eq!(to, b.port);
        assert_ne!(to, from);
        assert_eq!(fx.settings.get().mcp.broker.port, Some(to));
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(routes_path(&fx.home)).unwrap()).unwrap();
        assert_eq!(saved["port"], json!(to));

        // The start-up handler re-applies MCP once per sandbox with routes.
        let mut applied = Vec::new();
        reapply_moved(&b.routes.sandboxes(), |s| applied.push(s.to_string()));
        assert_eq!(applied, vec!["api".to_string(), "web".to_string()]);
        // And the WebView gets one event to notify about.
        assert_eq!(BROKER_EVENT, "app://mcp-broker");
        assert_eq!(
            serde_json::to_value(note).unwrap(),
            json!({ "kind": "moved", "from": from, "to": to })
        );
        b.shutdown().await;
    });
}

#[test]
fn routes_file_is_0600_in_0700_dir() {
    let fx = Fixture::new();
    let routes = fx.routes();
    routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
    let file = routes_path(&fx.home);
    #[cfg(unix)]
    {
        let mode = |p: &std::path::Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&file), 0o600);
        assert_eq!(mode(file.parent().unwrap()), 0o700);
    }
    assert_eq!(
        file,
        fx.home
            .join("desktop")
            .join("mcp-broker")
            .join("routes.json")
    );
    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    assert_eq!(saved["version"], json!(1));
    let routes_obj = saved["routes"].as_object().unwrap();
    assert_eq!(routes_obj.len(), 1);
    let (_, rec) = routes_obj.iter().next().unwrap();
    assert_eq!(rec, &json!({ "sandbox": "web", "entry_id": ID_LIN }));
    // No temp files left behind.
    let names: Vec<_> = std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, vec![std::ffi::OsString::from("routes.json")]);
}

#[test]
fn route_for_is_stable_per_sandbox_and_entry() {
    let fx = Fixture::new();
    let routes = fx.routes();
    let a = routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
    assert_eq!(a.len(), 64);
    assert!(a.chars().all(|c| matches!(c, '0'..='9' | 'a'..='f')));
    assert_eq!(routes.route_for("web", &fx.entry(ID_LIN)).unwrap(), a);
    let b = routes.route_for("api", &fx.entry(ID_LIN)).unwrap();
    let c = routes.route_for("web", &fx.entry(ID_SEN)).unwrap();
    assert_ne!(a, b);
    assert_ne!(a, c);
    // A second open reads the same routes back.
    assert_eq!(fx.routes().route_for("web", &fx.entry(ID_LIN)).unwrap(), a);
}

#[test]
fn route_for_refuses_a_server_that_does_not_sign_in() {
    let fx = Fixture::new();
    let err = fx.routes().route_for("web", &fx.entry(ID_HDR)).unwrap_err();
    assert_eq!(err.code, crate::error::ApiErrorCode::Conflict);
    assert!(err.message.contains("plain"), "{}", err.message);
}

#[test]
fn revoke_sandbox_drops_only_its_routes() {
    let fx = Fixture::new();
    let routes = fx.routes();
    let web = routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
    let web2 = routes.route_for("web", &fx.entry(ID_SEN)).unwrap();
    let api = routes.route_for("api", &fx.entry(ID_LIN)).unwrap();
    routes.revoke_sandbox("web").unwrap();
    assert!(routes.get(&web).is_none());
    assert!(routes.get(&web2).is_none());
    assert!(routes.get(&api).is_some());
    assert_eq!(routes.sandboxes(), vec!["api".to_string()]);
    // Persisted too.
    let again = fx.routes();
    assert!(again.get(&web).is_none());
    assert!(again.get(&api).is_some());
}

#[test]
fn revoke_entry_drops_its_routes_in_every_sandbox() {
    let fx = Fixture::new();
    let routes = fx.routes();
    let web = routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
    let api = routes.route_for("api", &fx.entry(ID_LIN)).unwrap();
    let sen = routes.route_for("web", &fx.entry(ID_SEN)).unwrap();
    routes.revoke_entry(ID_LIN).unwrap();
    assert!(routes.get(&web).is_none());
    assert!(routes.get(&api).is_none());
    assert!(routes.get(&sen).is_some());
    assert!(fx.routes().get(&api).is_none());
}

#[test]
fn a_route_to_a_deleted_or_changed_server_resolves_to_nothing() {
    let fx = Fixture::new();
    let routes = fx.routes();
    let lin = routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
    let sen = routes.route_for("web", &fx.entry(ID_SEN)).unwrap();
    assert!(routes.get(&lin).is_some());
    // linear no longer signs in; sentry is gone.
    let mut lin_entry = fx.entry(ID_LIN);
    lin_entry.auth = McpAuth::None;
    fx.settings
        .update(&json!({ "mcp": { "entries": [lin_entry] } }))
        .unwrap();
    assert!(routes.get(&lin).is_none());
    assert!(routes.get(&sen).is_none());
    assert!(routes.get(&"0".repeat(64)).is_none());
}

#[test]
fn vault_grants_keep_the_sign_in_under_its_own_account() {
    let fx = Fixture::new();
    let grants = VaultGrants(fx.vault.clone());
    assert_eq!(grants.load(ID_LIN).unwrap(), None);
    let g = Grant {
        issuer: url::Url::parse("https://auth.linear.app/").unwrap(),
        token_endpoint: url::Url::parse("https://auth.linear.app/token").unwrap(),
        resource: url::Url::parse("https://mcp.linear.app/mcp").unwrap(),
        client: ClientCreds {
            client_id: "cid".into(),
            client_secret: Some("csec".into()),
        },
        tokens: TokenSet {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            expires_ms: 42,
            scope: "read".into(),
        },
    };
    grants.save(ID_LIN, &g).unwrap();
    assert_eq!(grants.load(ID_LIN).unwrap(), Some(g));
    // The design's flat form, under `mcp-oauth:<id>`.
    use crate::keys::SecretStore;
    let raw = fx
        .vault
        .get(&format!("mcp-oauth:{ID_LIN}"))
        .unwrap()
        .unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["client_id"], json!("cid"));
    assert_eq!(v["refresh_token"], json!("rt"));
    assert_eq!(v["access_token"], json!("at"));
    assert_eq!(v["expires_ms"], json!(42));
    assert_eq!(v["resource"], json!("https://mcp.linear.app/mcp"));
    grants.delete(ID_LIN).unwrap();
    assert_eq!(grants.load(ID_LIN).unwrap(), None);
}

#[test]
fn auth_status_maps_every_state() {
    use nanosb_mcp_broker::AuthState;
    let s = auth_status("x", &AuthState::SignedIn { expires_ms: 7 });
    assert_eq!(
        serde_json::to_value(&s).unwrap(),
        json!({ "id": "x", "state": "signed_in", "expires_ms": 7, "error": null })
    );
    assert_eq!(
        auth_status("x", &AuthState::SignedOut).state,
        McpAuthState::SignedOut
    );
    assert_eq!(
        auth_status("x", &AuthState::Expired).state,
        McpAuthState::Expired
    );
    let e = auth_status("x", &AuthState::Error("nope".into()));
    assert_eq!(e.state, McpAuthState::Error);
    assert_eq!(e.error.as_deref(), Some("nope"));
    // A refresh that failed keeps the sign-in: Try again, not Connect.
    let r = auth_status("x", &AuthState::RefreshFailed("offline".into()));
    assert_eq!(r.state, McpAuthState::RefreshFailed);
    assert_eq!(r.error.as_deref(), Some("offline"));
    assert_eq!(
        serde_json::to_value(&r).unwrap()["state"],
        json!("refresh_failed")
    );
    assert_eq!(
        serde_json::to_value(McpAuthStatus::signing_in("x")).unwrap()["state"],
        json!("signing_in")
    );
    assert_eq!(AUTH_EVENT, "app://mcp-auth");
}

// ── Fix round 1 ───────────────────────────────────────────────────────────

use crate::commands::mcp_auth::McpBroker;
use crate::mcp_store::{McpAuthInput, McpInput, McpTransportInput};

fn grant_for(resource: &str) -> Grant {
    Grant {
        issuer: url::Url::parse("https://auth.example/").unwrap(),
        token_endpoint: url::Url::parse("https://auth.example/token").unwrap(),
        resource: url::Url::parse(resource).unwrap(),
        client: ClientCreds {
            client_id: "cid".into(),
            client_secret: None,
        },
        tokens: TokenSet {
            access_token: "at".into(),
            refresh_token: Some("rt".into()),
            // Far from expiry: no refresh.
            expires_ms: u64::MAX / 2,
            scope: String::new(),
        },
    }
}

fn edit_lin(url: &str, auth: Option<McpAuthInput>) -> McpInput {
    McpInput {
        id: Some(ID_LIN.into()),
        name: "linear".into(),
        transport: McpTransportInput::Http {
            url: url.into(),
            headers: vec![],
        },
        auth,
        ..Default::default()
    }
}

/// A started broker inside the app's managed state, linear signed in and
/// routed for `web`; returns the route token.
async fn signed_in(fx: &Fixture) -> (McpBroker, String) {
    let (b, _) = fx.start().await;
    b.keeper
        .signed_in(ID_LIN, grant_for("https://mcp.linear.app/mcp"))
        .unwrap();
    let token = b.routes.route_for("web", &fx.entry(ID_LIN)).unwrap();
    (McpBroker::started(b), token)
}

fn grant_of(fx: &Fixture, id: &str) -> Option<Grant> {
    VaultGrants(fx.vault.clone()).load(id).unwrap()
}

#[test]
fn url_origin_change_forgets_grant() {
    let fx = Fixture::new();
    block_on(async {
        let (signins, token) = signed_in(&fx).await;
        // Another path on the same server keeps the sign-in.
        crate::commands::mcp::save_entry(
            &fx.settings,
            &fx.vault,
            &signins,
            edit_lin("https://mcp.linear.app/v2/mcp", None),
        )
        .unwrap();
        assert!(grant_of(&fx, ID_LIN).is_some());
        assert!(signins.get().unwrap().routes.get(&token).is_some());
        // Another origin: signed out, routes gone.
        let saved = crate::commands::mcp::save_entry(
            &fx.settings,
            &fx.vault,
            &signins,
            edit_lin("https://other.example/mcp", None),
        )
        .unwrap();
        assert!(saved.auth.is_oauth(), "the edit kept OAuth");
        assert_eq!(grant_of(&fx, ID_LIN), None);
        let b = signins.get().unwrap();
        assert_eq!(
            b.keeper.state(ID_LIN),
            nanosb_mcp_broker::AuthState::SignedOut
        );
        assert!(b.routes.get(&token).is_none());
        assert!(b.routes.sandboxes().is_empty());
    });
}

#[test]
fn route_to_other_origin_than_grant_is_refused() {
    let fx = Fixture::new();
    block_on(async {
        let (signins, token) = signed_in(&fx).await;
        let b = signins.get().unwrap();
        let route = b.routes.get(&token).unwrap();
        assert_eq!(
            b.keeper.bearer_for(ID_LIN, &route.upstream).await.unwrap(),
            "at"
        );
        // settings.json changed behind the store's back (no forget hook).
        let mut e = fx.entry(ID_LIN);
        e.transport = McpTransportSetting::Http {
            url: "https://other.example/mcp".into(),
            headers: vec![],
        };
        fx.settings
            .update(&json!({ "mcp": { "entries": [e] } }))
            .unwrap();
        let route = b.routes.get(&token).unwrap();
        assert_eq!(route.upstream.as_str(), "https://other.example/mcp");
        assert_eq!(
            b.keeper.bearer_for(ID_LIN, &route.upstream).await,
            Err(nanosb_mcp_broker::AuthState::SignedOut)
        );
        // The grant itself is untouched.
        assert!(grant_of(&fx, ID_LIN).is_some());
    });
}

#[test]
fn switching_to_no_sign_in_or_deleting_forgets_grant_and_routes() {
    let fx = Fixture::new();
    block_on(async {
        let (signins, token) = signed_in(&fx).await;
        crate::commands::mcp::save_entry(
            &fx.settings,
            &fx.vault,
            &signins,
            edit_lin("https://mcp.linear.app/mcp", Some(McpAuthInput::None)),
        )
        .unwrap();
        assert_eq!(grant_of(&fx, ID_LIN), None);
        assert!(signins.get().unwrap().routes.get(&token).is_none());

        // Delete: sentry signed in and routed, then deleted.
        let b = signins.get().unwrap();
        b.keeper
            .signed_in(ID_SEN, grant_for("https://mcp.sentry.dev/sse"))
            .unwrap();
        let sen = b.routes.route_for("api", &fx.entry(ID_SEN)).unwrap();
        crate::commands::mcp::delete(
            &fx.settings,
            &fx.vault,
            &fx.home,
            &[ID_SEN.to_string()],
            &signins,
        )
        .unwrap();
        assert_eq!(grant_of(&fx, ID_SEN), None);
        assert!(b.routes.get(&sen).is_none());
        assert!(b.routes.sandboxes().is_empty());
    });
}

#[test]
fn sign_out_without_proxy_deletes_grant() {
    let fx = Fixture::new();
    VaultGrants(fx.vault.clone())
        .save(ID_LIN, &grant_for("https://mcp.linear.app/mcp"))
        .unwrap();
    let signins = McpBroker::default();
    signins.forget(&fx.vault, ID_LIN).unwrap();
    assert_eq!(grant_of(&fx, ID_LIN), None);
}

#[test]
fn sign_out_during_sign_in_wins() {
    let fx = Fixture::new();
    block_on(async {
        let (b, _) = fx.start().await;
        let signins = McpBroker::started(b);
        let ticket = signins.sign_in_ticket(ID_LIN);
        signins.forget(&fx.vault, ID_LIN).unwrap();
        let saved = signins
            .save_sign_in(ID_LIN, ticket, grant_for("https://mcp.linear.app/mcp"))
            .unwrap();
        assert!(!saved);
        assert_eq!(grant_of(&fx, ID_LIN), None);
        // Without a sign-out in between, it is kept.
        let ticket = signins.sign_in_ticket(ID_LIN);
        assert!(signins
            .save_sign_in(ID_LIN, ticket, grant_for("https://mcp.linear.app/mcp"))
            .unwrap());
        assert!(grant_of(&fx, ID_LIN).is_some());
    });
}

fn set_aside_files(fx: &Fixture) -> Vec<std::path::PathBuf> {
    let dir = routes_path(&fx.home).parent().unwrap().to_path_buf();
    let mut out: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| {
            p.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("routes.json.bad-")
        })
        .collect();
    out.sort();
    out
}

#[test]
fn corrupt_routes_file_is_kept_aside_not_replaced() {
    for bad in [
        b"{not json".to_vec(),
        br#"{"version": 2, "port": 1, "routes": {}}"#.to_vec(),
    ] {
        let fx = Fixture::new();
        let file = routes_path(&fx.home);
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        std::fs::write(&file, &bad).unwrap();
        block_on(async {
            let (b, note) = fx.start().await;
            let aside = set_aside_files(&fx);
            assert_eq!(aside.len(), 1, "{aside:?}");
            assert_eq!(std::fs::read(&aside[0]).unwrap(), bad);
            // A fresh table, saved with the new port.
            let saved: serde_json::Value =
                serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
            assert_eq!(saved["version"], json!(1));
            assert_eq!(saved["port"], json!(b.port));
            let notes = b.notes(note);
            assert_eq!(
                notes.routes_set_aside.as_deref(),
                Some(aside[0].to_string_lossy().as_ref())
            );
            assert_eq!(notes.routes_error, None);
            assert!(!notes.is_empty());
            b.shutdown().await;
        });
    }
}

#[cfg(unix)]
#[test]
fn unreadable_routes_file_is_never_overwritten() {
    let fx = Fixture::new();
    let file = routes_path(&fx.home);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    let body = br#"{"version":1,"port":4100,"routes":{}}"#;
    std::fs::write(&file, body).unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o000)).unwrap();
    if std::fs::read(&file).is_ok() {
        // Running as root: the mode does not stop reads.
        std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
        return;
    }
    let routes = fx.routes();
    let err = routes.route_for("web", &fx.entry(ID_LIN)).unwrap_err();
    assert!(err.message.contains("routes.json"), "{}", err.message);
    let notes = routes.notes(StartNote::Same);
    assert!(notes.routes_error.is_some());
    assert_eq!(notes.routes_set_aside, None);
    assert!(set_aside_files(&fx).is_empty());
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert_eq!(std::fs::read(&file).unwrap(), body);
}

#[test]
fn broker_notes_are_empty_on_a_plain_start() {
    let fx = Fixture::new();
    block_on(async {
        let (b, note) = fx.start().await;
        let notes = b.notes(note);
        assert!(notes.is_empty());
        assert_eq!(
            serde_json::to_value(&notes).unwrap(),
            json!({ "moved": null, "routes_set_aside": null, "routes_error": null })
        );
        b.shutdown().await;
    });
}

/// The ticket is taken before the entry is read: a sign-out (or an edit
/// that drops the sign-in) while it is read voids the sign-in.
#[test]
fn sign_in_takes_its_ticket_before_reading_the_entry() {
    let fx = Fixture::new();
    block_on(async {
        let (b, _) = fx.start().await;
        let signins = McpBroker::started(b);
        let (e, ticket, _) = signins
            .begin_sign_in(ID_LIN, || {
                // Signed out while the entry is being read.
                signins.forget(&fx.vault, ID_LIN).unwrap();
                Ok(fx.entry(ID_LIN))
            })
            .unwrap()
            .expect("a sign-in starts");
        assert_eq!(e.id, ID_LIN);
        let saved = signins
            .save_sign_in(ID_LIN, ticket, grant_for("https://mcp.linear.app/mcp"))
            .unwrap();
        assert!(!saved, "a sign-in older than the sign-out is not kept");
        assert_eq!(grant_of(&fx, ID_LIN), None);
    });
}

#[test]
fn begin_sign_in_refuses_and_releases_on_a_bad_entry() {
    let fx = Fixture::new();
    block_on(async {
        let (b, _) = fx.start().await;
        let signins = McpBroker::started(b);
        // Not an OAuth server: refused, and not left signing in.
        let err = signins
            .begin_sign_in(ID_HDR, || Ok(fx.entry(ID_HDR)))
            .unwrap_err();
        assert!(
            err.message.contains("doesn't sign in with OAuth"),
            "{}",
            err.message
        );
        assert!(signins
            .begin_sign_in(ID_HDR, || Ok(fx.entry(ID_LIN)))
            .unwrap()
            .is_some());
        // One already under way: none started.
        assert!(signins
            .begin_sign_in(ID_HDR, || Ok(fx.entry(ID_LIN)))
            .unwrap()
            .is_none());
    });
    // No proxy yet (still starting): refused before the entry is read.
    let signins = McpBroker::default();
    let err = signins
        .begin_sign_in(ID_LIN, || panic!("not read"))
        .unwrap_err();
    assert!(err.message.contains("is starting"), "{}", err.message);
    // A proxy that failed to start: refused with why.
    signins.start_failed("The app's MCP sign-in proxy isn't running: no port".into());
    let err = signins
        .begin_sign_in(ID_LIN, || panic!("not read"))
        .unwrap_err();
    assert!(err.message.contains("isn't running"), "{}", err.message);
}

// ── Cancelling a sign-in (`mcp_sign_in_cancel`) ──────────────────────────

/// A plan whose browser never comes back (nothing listens on its pages).
fn waiting_plan() -> nanosb_mcp_broker::AuthPlan {
    nanosb_mcp_broker::AuthPlan {
        resource: url::Url::parse("https://mcp.linear.app/mcp").unwrap(),
        issuer: url::Url::parse("http://127.0.0.1:9/").unwrap(),
        authorization_endpoint: url::Url::parse("http://127.0.0.1:9/authorize").unwrap(),
        token_endpoint: url::Url::parse("http://127.0.0.1:9/token").unwrap(),
        registration_endpoint: None,
        scopes: vec![],
        code_challenge_s256: true,
    }
}

/// Run a loopback sign-in of `id` under `run` (as `mcp_sign_in` does);
/// returns the task and the port its listener waits on.
async fn waiting_sign_in(
    run: crate::commands::mcp_auth::SignInRun,
) -> (
    tauri::async_runtime::JoinHandle<
        Option<Result<(ClientCreds, TokenSet), nanosb_mcp_broker::BrokerError>>,
    >,
    u16,
) {
    let (port_tx, port_rx) = tokio::sync::oneshot::channel::<u16>();
    let task = tauri::async_runtime::spawn(async move {
        let http = nanosb_mcp_broker::http_client();
        let plan = waiting_plan();
        run.or_cancelled(nanosb_mcp_broker::sign_in(
            &http,
            &plan,
            Some(ClientCreds {
                client_id: "cid".into(),
                client_secret: None,
            }),
            move |u: &url::Url| {
                let redirect = u
                    .query_pairs()
                    .find(|(k, _)| k == "redirect_uri")
                    .map(|(_, v)| url::Url::parse(&v).unwrap())
                    .unwrap();
                let _ = port_tx.send(redirect.port().unwrap());
                Ok(())
            },
            std::time::Duration::from_secs(60),
        ))
        .await
    });
    (task, port_rx.await.unwrap())
}

async fn listening(port: u16) -> bool {
    tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_ok()
}

/// Wait until nothing listens on `port` any more. Closing a listener in
/// this process closes it at once, but on macOS a process spawned by
/// another test at the moment the listener's socket was made (before it
/// was marked close-on-exec: there is no `SOCK_CLOEXEC`) holds a copy of
/// it until that process exits. A listener this process never closes
/// keeps the port open, and the wait fails after a minute.
async fn closed(port: u16) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while listening(port).await {
        assert!(
            std::time::Instant::now() < deadline,
            "port {port} is still listening"
        );
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
}

#[test]
fn cancel_stops_an_in_flight_sign_in_and_frees_its_listener() {
    let fx = Fixture::new();
    block_on(async {
        let (b, _) = fx.start().await;
        let signins = McpBroker::started(b);
        let (_, _, run) = signins
            .begin_sign_in(ID_LIN, || Ok(fx.entry(ID_LIN)))
            .unwrap()
            .expect("a sign-in starts");
        let (task, port) = waiting_sign_in(run.clone()).await;
        assert!(listening(port).await, "the browser's listener is up");
        assert_eq!(signins.status(ID_LIN).state, McpAuthState::SigningIn);

        assert!(signins.cancel_sign_in(ID_LIN), "a sign-in was cancelled");
        // At once the real state, not "signing in".
        assert_eq!(signins.status(ID_LIN).state, McpAuthState::SignedOut);
        let out = tokio::time::timeout(std::time::Duration::from_secs(5), task)
            .await
            .expect("the sign-in ends at once")
            .unwrap();
        assert!(out.is_none(), "the flow was cancelled, not finished");
        closed(port).await; // its listener is gone

        // A new sign-in can start; the old run's end leaves it alone.
        let (_, _, run2) = signins
            .begin_sign_in(ID_LIN, || Ok(fx.entry(ID_LIN)))
            .unwrap()
            .expect("a new sign-in starts");
        signins.end_sign_in(ID_LIN, &run);
        assert_eq!(signins.status(ID_LIN).state, McpAuthState::SigningIn);
        signins.end_sign_in(ID_LIN, &run2);
        assert_eq!(signins.status(ID_LIN).state, McpAuthState::SignedOut);
    });
}

#[test]
fn callback_after_cancel_saves_nothing() {
    let fx = Fixture::new();
    block_on(async {
        let (b, _) = fx.start().await;
        let signins = McpBroker::started(b);
        let (_, ticket, run) = signins
            .begin_sign_in(ID_LIN, || Ok(fx.entry(ID_LIN)))
            .unwrap()
            .expect("a sign-in starts");
        let (task, port) = waiting_sign_in(run).await;
        assert!(signins.cancel_sign_in(ID_LIN));
        let _ = task.await;
        // The browser comes back late: nobody listens any more.
        closed(port).await;
        // A flow already saving when the cancel came keeps nothing.
        assert!(!signins
            .save_sign_in(ID_LIN, ticket, grant_for("https://mcp.linear.app/mcp"))
            .unwrap());
        assert_eq!(grant_of(&fx, ID_LIN), None);
        assert_eq!(signins.status(ID_LIN).state, McpAuthState::SignedOut);
        // A sign-in started after the cancel is kept.
        let (_, ticket, _) = signins
            .begin_sign_in(ID_LIN, || Ok(fx.entry(ID_LIN)))
            .unwrap()
            .expect("a new sign-in starts");
        assert!(signins
            .save_sign_in(ID_LIN, ticket, grant_for("https://mcp.linear.app/mcp"))
            .unwrap());
        assert!(grant_of(&fx, ID_LIN).is_some());
    });
}

#[test]
fn cancel_with_nothing_in_flight_is_a_no_op() {
    let fx = Fixture::new();
    block_on(async {
        let (signins, _) = signed_in(&fx).await;
        let ticket = signins.sign_in_ticket(ID_LIN);
        assert!(!signins.cancel_sign_in(ID_LIN), "nothing to cancel");
        assert_eq!(
            signins.sign_in_ticket(ID_LIN),
            ticket,
            "no sign-out counted"
        );
        assert!(grant_of(&fx, ID_LIN).is_some(), "the grant is kept");
        assert_eq!(signins.status(ID_LIN).state, McpAuthState::SignedIn);
        // Another server, never signed in: still signed out.
        assert!(!signins.cancel_sign_in(ID_SEN));
        assert_eq!(signins.status(ID_SEN).state, McpAuthState::SignedOut);
    });
}

/// Reconnect (a sign-in of a server that already has a grant), then
/// Cancel: the grant is kept, and the status is the one it had before
/// (signed in, or expired), never "signed out".
#[test]
fn cancel_of_a_reconnect_keeps_the_grant_and_its_state() {
    let fx = Fixture::new();
    block_on(async {
        let (signins, _) = signed_in(&fx).await;
        // sentry: a sign-in that expired (no refresh token left).
        let mut expired = grant_for("https://mcp.sentry.dev/mcp");
        expired.tokens.expires_ms = 0;
        expired.tokens.refresh_token = None;
        VaultGrants(fx.vault.clone())
            .save(ID_SEN, &expired)
            .unwrap();
        assert_eq!(signins.status(ID_SEN).state, McpAuthState::Expired);

        for (id, before) in [
            (ID_LIN, McpAuthState::SignedIn),
            (ID_SEN, McpAuthState::Expired),
        ] {
            let (_, _, run) = signins
                .begin_sign_in(id, || Ok(fx.entry(id)))
                .unwrap()
                .expect("a reconnect starts");
            let (task, port) = waiting_sign_in(run).await;
            assert_eq!(signins.status(id).state, McpAuthState::SigningIn);

            assert!(signins.cancel_sign_in(id), "the reconnect was cancelled");
            assert_eq!(signins.status(id).state, before, "{id}: its state before");
            let out = tokio::time::timeout(std::time::Duration::from_secs(5), task)
                .await
                .expect("the reconnect ends at once")
                .unwrap();
            assert!(out.is_none(), "cancelled, not finished");
            closed(port).await; // its listener is gone
            assert!(grant_of(&fx, id).is_some(), "{id}: the grant is kept");
        }
        // The proxy still uses the kept sign-in.
        let b = signins.get().unwrap();
        assert_eq!(b.keeper.bearer(ID_LIN).await.unwrap(), "at");
    });
}

/// A cancelled sign-in still sends the server's real state: a cancel that
/// came before the first "signing in" event must not leave it the last.
#[test]
fn finished_sign_in_always_sends_its_state() {
    use crate::commands::mcp_auth::finish_sign_in;
    let status = || auth_status(ID_LIN, &AuthState::SignedOut);
    for (result, ok) in [
        (None, true),
        (Some(Ok(())), true),
        (
            Some(Err(ApiError::new(
                crate::error::ApiErrorCode::Conflict,
                "no",
            ))),
            false,
        ),
    ] {
        let mut sent = Vec::new();
        let out = finish_sign_in(result, status(), |s| sent.push(s.state));
        assert_eq!(out.is_ok(), ok);
        assert_eq!(
            sent,
            vec![McpAuthState::SignedOut],
            "one event, the real state"
        );
    }
}

// ── Final review fixes ────────────────────────────────────────────────────

/// A sandbox's saved MCP record that applied `ids` (store entry ids).
fn record_applying(fx: &Fixture, sandbox: &str, ids: &[&str]) {
    let record = crate::sandbox_mcp::SandboxMcp {
        applied_hashes: ids
            .iter()
            .map(|i| (i.to_string(), "h".to_string()))
            .collect(),
        ..Default::default()
    };
    crate::sandbox_mcp::save(&fx.home, sandbox, &record).unwrap();
}

/// `routes.json` set aside: its routes went with it, and the config hashes
/// don't carry the route token, so no sandbox would show changes to apply.
/// The start re-applies (like a port move) every sandbox whose record has a
/// signed-in server, and only those.
#[test]
fn set_aside_routes_reapply_sandboxes_with_oauth_servers() {
    let fx = Fixture::new();
    record_applying(&fx, "web", &[ID_LIN]);
    record_applying(&fx, "api", &[ID_SEN, ID_HDR]);
    record_applying(&fx, "plain", &[ID_HDR]);
    record_applying(&fx, "none", &[]);
    let file = routes_path(&fx.home);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, b"{not json").unwrap();
    block_on(async {
        let (b, note) = fx.start().await;
        let notes = b.notes(note);
        assert!(notes.routes_set_aside.is_some());
        assert!(b.routes.sandboxes().is_empty(), "no route survived");
        let entries = fx.settings.get().mcp.entries;
        let mut applied = Vec::new();
        reapply_moved(
            &reapply_after_start(&notes, b.routes.sandboxes(), &fx.home, &entries),
            |s| applied.push(s.to_string()),
        );
        assert_eq!(applied, vec!["api".to_string(), "web".to_string()]);
        b.shutdown().await;
    });
    // A plain start re-applies nothing, records or not.
    let notes = BrokerNotes::default();
    assert!(reapply_after_start(
        &notes,
        vec!["web".into()],
        &fx.home,
        &fx.settings.get().mcp.entries
    )
    .is_empty());
    // A move and a set-aside file together: each sandbox once.
    let both = BrokerNotes {
        moved: Some(StartNote::Moved { from: 1, to: 2 }),
        routes_set_aside: Some("x".into()),
        routes_error: None,
    };
    assert_eq!(
        reapply_after_start(
            &both,
            vec!["web".into(), "old".into()],
            &fx.home,
            &fx.settings.get().mcp.entries
        ),
        vec!["api".to_string(), "old".to_string(), "web".to_string()]
    );
}

/// Until the proxy is in place every OAuth server reads as starting (not
/// "isn't running"); once it is, its real state; after a failed start, why.
#[test]
fn status_is_starting_until_the_proxy_is_in_place() {
    let fx = Fixture::new();
    let slot = McpBroker::default();
    assert!(slot.starting());
    let st = slot.status(ID_LIN);
    assert_eq!(st.state, McpAuthState::Starting);
    assert_eq!(st.error, None);
    assert_eq!(
        serde_json::to_value(&st).unwrap()["state"],
        json!("starting")
    );
    block_on(async {
        let (b, _) = fx.start().await;
        assert!(slot.install(b));
    });
    assert!(!slot.starting());
    assert_eq!(slot.status(ID_LIN).state, McpAuthState::SignedOut);

    let failed = McpBroker::default();
    failed.start_failed("The app's MCP sign-in proxy isn't running: no port".into());
    assert!(!failed.starting());
    let st = failed.status(ID_LIN);
    assert_eq!(st.state, McpAuthState::Error);
    assert!(st.error.unwrap().contains("isn't running"));
    // The start's end goes out on this event, notes or not (the WebView
    // reads every sign-in again on it).
    assert_eq!(BROKER_EVENT, "app://mcp-broker");
}

/// A sandbox removed at launch, before the proxy started, still loses its
/// routes: the revoke waits for the proxy and runs before it is in place.
#[test]
fn revokes_before_the_proxy_started_apply_once_it_has() {
    let fx = Fixture::new();
    // Routes saved by an earlier run.
    let routes = fx.routes();
    let gone = routes.route_for("gone", &fx.entry(ID_LIN)).unwrap();
    let kept = routes.route_for("kept", &fx.entry(ID_LIN)).unwrap();
    let to_sen = routes.route_for("kept", &fx.entry(ID_SEN)).unwrap();
    drop(routes);

    let slot = McpBroker::default();
    slot.revoke_sandbox("gone").unwrap();
    slot.drop_entry(&fx.vault, ID_SEN).unwrap();
    block_on(async {
        let (b, _) = fx.start().await;
        // Started, not in place yet: the routes are still there.
        assert!(b.routes.get(&gone).is_some());
        assert!(slot.install(b));
        let b = slot.get().unwrap();
        assert!(b.routes.get(&gone).is_none(), "the removed sandbox's route");
        assert!(
            b.routes.get(&to_sen).is_none(),
            "the dropped server's route"
        );
        assert!(b.routes.get(&kept).is_some());
    });
    // And in the file, for the next launch.
    let reopened = fx.routes();
    assert_eq!(reopened.sandboxes(), vec!["kept".to_string()]);
    assert_eq!(reopened.entries_of("kept"), vec![ID_LIN.to_string()]);
    // Once in place, a revoke is immediate.
    slot.revoke_sandbox("kept").unwrap();
    assert!(slot.get().unwrap().routes.sandboxes().is_empty());
}
