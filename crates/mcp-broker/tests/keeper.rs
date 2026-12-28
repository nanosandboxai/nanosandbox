mod support;

use nanosb_mcp_broker::{
    http_client, AuthState, ClientCreds, Grant, GrantStore, Invalidated, Keeper, TokenSet,
};
use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex};
use support::{FakeServer, Gate, Hit, Reply};
use url::Url;

#[derive(Default)]
struct MemStore {
    map: Mutex<HashMap<String, Grant>>,
    /// How many times `load` was called.
    loads: std::sync::atomic::AtomicUsize,
    fail_load: Mutex<bool>,
    fail_save: Mutex<bool>,
    fail_delete: Mutex<bool>,
}

impl GrantStore for MemStore {
    fn load(&self, id: &str) -> Result<Option<Grant>, String> {
        self.loads.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        if *self.fail_load.lock().unwrap() {
            return Err("vault locked".into());
        }
        Ok(self.map.lock().unwrap().get(id).cloned())
    }
    fn save(&self, id: &str, g: &Grant) -> Result<(), String> {
        if *self.fail_save.lock().unwrap() {
            return Err("disk full".into());
        }
        self.map.lock().unwrap().insert(id.into(), g.clone());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        if *self.fail_delete.lock().unwrap() {
            return Err("cannot delete".into());
        }
        self.map.lock().unwrap().remove(id);
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn grant(server: &FakeServer, expires_in_ms: i64) -> Grant {
    Grant {
        issuer: server.url.clone(),
        token_endpoint: server.join("/token"),
        resource: Url::parse("http://mcp.example/mcp").unwrap(),
        client: ClientCreds {
            client_id: "cid".into(),
            client_secret: None,
        },
        tokens: TokenSet {
            access_token: "old".into(),
            refresh_token: Some("r1".into()),
            expires_ms: (now_ms() as i64 + expires_in_ms) as u64,
            scope: "read write".into(),
        },
    }
}

fn token_server(reply: &'static str) -> impl std::future::Future<Output = FakeServer> {
    FakeServer::start_with(Arc::new(move |h: &Hit| {
        (h.path == "/token").then(|| {
            std::thread::sleep(std::time::Duration::from_millis(50));
            Reply::json(reply)
        })
    }))
}

fn setup(server: &FakeServer, expires_in_ms: i64) -> (Arc<MemStore>, Keeper) {
    let store = Arc::new(MemStore::default());
    store.save("e1", &grant(server, expires_in_ms)).unwrap();
    let keeper = Keeper::new(store.clone(), http_client());
    (store, keeper)
}

#[tokio::test]
async fn fresh_token_is_returned_without_refresh() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (_s, k) = setup(&server, 600_000);
    assert_eq!(k.bearer("e1").await.unwrap(), "old");
    assert!(server.hits().is_empty());
    assert!(matches!(k.state("e1"), AuthState::SignedIn { .. }));
}

#[tokio::test]
async fn near_expiry_refreshes_and_saves() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (store, k) = setup(&server, 30_000);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    let saved = store.load("e1").unwrap().unwrap();
    assert_eq!(saved.tokens.access_token, "new");
    assert_eq!(saved.tokens.refresh_token.as_deref(), Some("r1"));
}

#[tokio::test]
async fn concurrent_requests_refresh_once() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (_s, k) = setup(&server, 1_000);
    let k = Arc::new(k);
    let tasks: Vec<_> = (0..10)
        .map(|_| {
            let k = k.clone();
            tokio::spawn(async move { k.bearer("e1").await })
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap(), "new");
    }
    assert_eq!(server.hits().len(), 1);
}

#[tokio::test]
async fn revoked_refresh_answers_400_and_marks_expired() {
    let server = FakeServer::start(vec![(
        "POST",
        "/token",
        Reply {
            status: 400,
            ..Reply::json(r#"{"error":"invalid_grant"}"#)
        },
    )])
    .await;
    let (store, k) = setup(&server, 1_000);
    let mut rx = k.subscribe();
    assert_eq!(k.bearer("e1").await, Err(AuthState::Expired));
    assert_eq!(k.state("e1"), AuthState::Expired);
    assert_eq!(
        rx.try_recv().unwrap(),
        ("e1".to_string(), AuthState::Expired)
    );
    assert!(store.load("e1").unwrap().is_some());
}

#[tokio::test]
async fn transient_failure_is_refresh_failed_and_retried() {
    let server = FakeServer::start(vec![("POST", "/token", Reply::status(503))]).await;
    let (store, k) = setup(&server, 1_000);
    // The sign-in is kept: only the refresh failed (try again may work).
    assert!(matches!(
        k.bearer("e1").await,
        Err(AuthState::RefreshFailed(_))
    ));
    assert!(matches!(k.state("e1"), AuthState::RefreshFailed(_)));
    assert!(k.bearer("e1").await.is_err());
    assert_eq!(server.hits().len(), 2);
    assert_eq!(
        store.load("e1").unwrap().unwrap().tokens.access_token,
        "old"
    );
}

#[tokio::test]
async fn no_grant_is_signed_out() {
    let store = Arc::new(MemStore::default());
    let k = Keeper::new(store, http_client());
    assert_eq!(k.bearer("nope").await, Err(AuthState::SignedOut));
    assert_eq!(k.state("nope"), AuthState::SignedOut);
}

#[tokio::test]
async fn store_errors_become_error_state() {
    let store = Arc::new(MemStore::default());
    *store.fail_load.lock().unwrap() = true;
    let k = Keeper::new(store, http_client());
    assert_eq!(
        k.bearer("e1").await,
        Err(AuthState::Error("vault locked".into()))
    );
}

#[tokio::test]
async fn invalidate_forces_refresh() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (_s, k) = setup(&server, 600_000);
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::Refresh);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(server.hits().len(), 1);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(server.hits().len(), 1);
}

#[tokio::test]
async fn invalidate_only_refuses_the_current_token() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (_s, k) = setup(&server, 600_000);
    // Not the current token: nothing is forced.
    assert_eq!(k.invalidate("e1", "stale").await, Invalidated::Changed);
    assert_eq!(k.bearer("e1").await.unwrap(), "old");
    assert!(server.hits().is_empty());
    // Two 401s for the same token share one refresh.
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::Refresh);
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::Refresh);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(server.hits().len(), 1);
    // A late 401 for the old token doesn't throw the new one away.
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::Changed);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(server.hits().len(), 1);
}

#[tokio::test]
async fn invalidate_forces_at_most_one_refresh_per_interval() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (_s, k) = setup(&server, 600_000);
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::Refresh);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    // The fresh token is refused too, within the interval: no new refresh.
    assert_eq!(k.invalidate("e1", "new").await, Invalidated::TooSoon);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(server.hits().len(), 1);
}

#[tokio::test]
async fn invalidate_without_grant_does_nothing() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let k = Keeper::new(Arc::new(MemStore::default()), http_client());
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::NoGrant);
    assert!(server.hits().is_empty());
}

#[tokio::test]
async fn refresh_without_scope_keeps_previous_scope() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (store, k) = setup(&server, 1_000);
    k.bearer("e1").await.unwrap();
    assert_eq!(
        store.load("e1").unwrap().unwrap().tokens.scope,
        "read write"
    );
}

#[tokio::test]
async fn broadcasts_only_on_change() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    let (_s, k) = setup(&server, 600_000);
    let mut rx = k.subscribe();
    k.bearer("e1").await.unwrap();
    k.bearer("e1").await.unwrap();
    let (id, st) = rx.try_recv().unwrap();
    assert_eq!(id, "e1");
    assert!(matches!(st, AuthState::SignedIn { .. }));
    assert!(rx.try_recv().is_err());
}

#[test]
fn auth_state_serializes_tagged() {
    let v = serde_json::to_value(AuthState::SignedIn { expires_ms: 5 }).unwrap();
    assert_eq!(v, serde_json::json!({"state":"signed_in","expires_ms":5}));
    let v = serde_json::to_value(AuthState::Error("x".into())).unwrap();
    assert_eq!(v, serde_json::json!({"state":"error","message":"x"}));
    let v = serde_json::to_value(AuthState::RefreshFailed("y".into())).unwrap();
    assert_eq!(
        v,
        serde_json::json!({"state":"refresh_failed","message":"y"})
    );
    let v = serde_json::to_value(AuthState::SignedOut).unwrap();
    assert_eq!(v, serde_json::json!({"state":"signed_out"}));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn dropped_caller_still_saves_rotated_token() {
    let gate = Gate::new();
    let g2 = gate.clone();
    let server = FakeServer::start_with(Arc::new(move |h: &Hit| {
        if h.path != "/token" {
            return None;
        }
        if h.body.contains("refresh_token=r1") {
            g2.pass();
            Some(Reply::json(
                r#"{"access_token":"n2","refresh_token":"r2","expires_in":3600}"#,
            ))
        } else {
            Some(Reply {
                status: 400,
                ..Reply::json(r#"{"error":"invalid_grant"}"#)
            })
        }
    }))
    .await;
    let (store, k) = setup(&server, 1_000);
    let k = Arc::new(k);
    let k2 = k.clone();
    let t = tokio::spawn(async move { k2.bearer("e1").await });
    // The refresh (r1) is at the server; drop the caller before it answers.
    gate.arrived().await;
    t.abort();
    assert!(t.await.unwrap_err().is_cancelled());
    gate.release();
    assert_eq!(k.bearer("e1").await.unwrap(), "n2");
    assert_eq!(server.hits().len(), 1);
    assert_eq!(
        store
            .load("e1")
            .unwrap()
            .unwrap()
            .tokens
            .refresh_token
            .as_deref(),
        Some("r2")
    );
}

#[tokio::test]
async fn failed_save_keeps_fresh_grant_in_memory() {
    let server =
        token_server(r#"{"access_token":"new","refresh_token":"r2","expires_in":3600}"#).await;
    let (store, k) = setup(&server, 1_000);
    *store.fail_save.lock().unwrap() = true;
    assert_eq!(
        k.bearer("e1").await,
        Err(AuthState::Error("disk full".into()))
    );
    // Still failing: the valid token is handed out and the save keeps retrying.
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    *store.fail_save.lock().unwrap() = false;
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(server.hits().len(), 1);
    assert_eq!(
        store
            .load("e1")
            .unwrap()
            .unwrap()
            .tokens
            .refresh_token
            .as_deref(),
        Some("r2")
    );
}

/// A token endpoint that holds each refresh at `gate` until the test releases it.
async fn gated_refresh_server(gate: Arc<Gate>) -> FakeServer {
    FakeServer::start_with(Arc::new(move |h: &Hit| {
        (h.path == "/token").then(|| {
            gate.pass();
            Reply::json(r#"{"access_token":"refreshed","refresh_token":"r2","expires_in":3600}"#)
        })
    }))
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn forget_during_refresh_sticks() {
    let gate = Gate::new();
    let server = gated_refresh_server(gate.clone()).await;
    let (store, k) = setup(&server, 1_000);
    let k = Arc::new(k);
    let mut rx = k.subscribe();
    let k2 = k.clone();
    let t = tokio::spawn(async move { k2.bearer("e1").await });
    gate.arrived().await;
    k.forget("e1").unwrap();
    gate.release();
    assert_eq!(t.await.unwrap(), Err(AuthState::SignedOut));
    assert_eq!(server.hits().len(), 1);
    assert!(store.load("e1").unwrap().is_none());
    assert_eq!(k.state("e1"), AuthState::SignedOut);
    let mut last = None;
    while let Ok(ev) = rx.try_recv() {
        last = Some(ev);
    }
    assert_eq!(last.unwrap(), ("e1".to_string(), AuthState::SignedOut));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn sign_in_during_refresh_is_not_overwritten() {
    let gate = Gate::new();
    let server = gated_refresh_server(gate.clone()).await;
    let (store, k) = setup(&server, 1_000);
    let k = Arc::new(k);
    let k2 = k.clone();
    let t = tokio::spawn(async move { k2.bearer("e1").await });
    // The refresh of the old grant is in flight when the new sign-in lands.
    gate.arrived().await;
    let mut g = grant(&server, 600_000);
    g.tokens.access_token = "brand-new".into();
    k.signed_in("e1", g).unwrap();
    gate.release();
    assert_eq!(t.await.unwrap().unwrap(), "brand-new");
    assert_eq!(
        store.load("e1").unwrap().unwrap().tokens.access_token,
        "brand-new"
    );
    assert_eq!(server.hits().len(), 1);
}

#[tokio::test]
async fn state_reads_the_store_before_first_use() {
    let server = token_server("{}").await;
    let (store, k) = setup(&server, 600_000);
    assert!(matches!(k.state("e1"), AuthState::SignedIn { .. }));
    // Expired access token with a refresh token still counts as signed in.
    store.save("e2", &grant(&server, -1_000)).unwrap();
    assert!(matches!(k.state("e2"), AuthState::SignedIn { .. }));
    let mut g = grant(&server, -1_000);
    g.tokens.refresh_token = None;
    store.save("e3", &g).unwrap();
    assert_eq!(k.state("e3"), AuthState::Expired);
    assert_eq!(k.state("none"), AuthState::SignedOut);
}

#[tokio::test]
async fn signed_in_saves_and_broadcasts() {
    let server = token_server("{}").await;
    let store = Arc::new(MemStore::default());
    let k = Keeper::new(store.clone(), http_client());
    let mut rx = k.subscribe();
    let g = grant(&server, 600_000);
    k.signed_in("e1", g.clone()).unwrap();
    assert_eq!(store.load("e1").unwrap().unwrap(), g);
    let expected = AuthState::SignedIn {
        expires_ms: g.tokens.expires_ms,
    };
    assert_eq!(k.state("e1"), expected);
    assert_eq!(rx.try_recv().unwrap(), ("e1".to_string(), expected));
}

#[tokio::test]
async fn forget_deletes_and_broadcasts_signed_out() {
    let server = token_server("{}").await;
    let (store, k) = setup(&server, 600_000);
    k.bearer("e1").await.unwrap();
    let mut rx = k.subscribe();
    k.forget("e1").unwrap();
    assert!(store.load("e1").unwrap().is_none());
    assert_eq!(k.state("e1"), AuthState::SignedOut);
    assert_eq!(
        rx.try_recv().unwrap(),
        ("e1".to_string(), AuthState::SignedOut)
    );
    assert_eq!(k.bearer("e1").await, Err(AuthState::SignedOut));
}

#[tokio::test]
async fn stale_pending_is_dropped_after_forget() {
    let server =
        token_server(r#"{"access_token":"new","refresh_token":"r2","expires_in":3600}"#).await;
    let (store, k) = setup(&server, 1_000);
    // A refresh whose save fails leaves a pending grant.
    *store.fail_save.lock().unwrap() = true;
    assert!(k.bearer("e1").await.is_err());
    *store.fail_save.lock().unwrap() = false;
    // On this single-threaded runtime a bearer polled once takes the entry lock,
    // and its detached run has not started when we resume: forget cannot clear
    // pending (try_lock fails), so only the generation tag can drop it.
    let fut = k.bearer("e1");
    tokio::pin!(fut);
    // One poll: the lock is taken and the run task spawned, not yet started.
    std::future::poll_fn(|cx| {
        assert!(fut.as_mut().poll(cx).is_pending());
        std::task::Poll::Ready(())
    })
    .await;
    k.forget("e1").unwrap();
    assert_eq!(fut.await, Err(AuthState::SignedOut));
    assert!(store.load("e1").unwrap().is_none());
    assert_eq!(k.state("e1"), AuthState::SignedOut);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn failed_forget_does_not_discard_rotated_grant() {
    let gate = Gate::new();
    let server = gated_refresh_server(gate.clone()).await;
    let (store, k) = setup(&server, 1_000);
    let k = Arc::new(k);
    *store.fail_delete.lock().unwrap() = true;
    let k2 = k.clone();
    let t = tokio::spawn(async move { k2.bearer("e1").await });
    // The refresh is at the server (r1 already spent) when forget fails.
    gate.arrived().await;
    assert!(k.forget("e1").is_err());
    gate.release();
    assert_eq!(t.await.unwrap().unwrap(), "refreshed");
    assert_eq!(server.hits().len(), 1);
    assert_eq!(
        store
            .load("e1")
            .unwrap()
            .unwrap()
            .tokens
            .refresh_token
            .as_deref(),
        Some("r2")
    );
}

#[tokio::test]
async fn bearer_for_other_origin_than_grant_is_refused() {
    let server = token_server(r#"{"access_token":"new","expires_in":3600}"#).await;
    // Near expiry: a refresh would happen if the origin were accepted.
    let (store, k) = setup(&server, 30_000);
    let other = Url::parse("https://other.example/mcp").unwrap();
    assert_eq!(k.bearer_for("e1", &other).await, Err(AuthState::SignedOut));
    // Nothing refreshed, nothing changed.
    assert!(server.hits().is_empty());
    assert_eq!(
        store.load("e1").unwrap().unwrap().tokens.access_token,
        "old"
    );
    // Same origin, another path: fine.
    let same = Url::parse("http://mcp.example/other").unwrap();
    assert_eq!(k.bearer_for("e1", &same).await.unwrap(), "new");
}

fn loads(store: &MemStore) -> usize {
    store.loads.load(std::sync::atomic::Ordering::SeqCst)
}

/// The store (the app's encrypted vault: a lock and a decrypt per read) is
/// read once per sign-in, not once per proxied request; a refresh, a new
/// sign-in and a sign-out keep what is cached right.
#[tokio::test]
async fn bearer_uses_cached_grant_without_reloading_the_store() {
    let server =
        token_server(r#"{"access_token":"new","refresh_token":"r2","expires_in":3600}"#).await;
    let (store, k) = setup(&server, 600_000);
    let before = loads(&store);
    for _ in 0..5 {
        assert_eq!(k.bearer("e1").await.unwrap(), "old");
    }
    assert_eq!(k.invalidate("e1", "stale").await, Invalidated::Changed);
    assert_eq!(loads(&store) - before, 1, "one read for six uses");

    // A forced refresh saves the new grant and keeps it cached.
    assert_eq!(k.invalidate("e1", "old").await, Invalidated::Refresh);
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(k.bearer("e1").await.unwrap(), "new");
    assert_eq!(loads(&store) - before, 1);
    assert_eq!(server.hits().len(), 1);

    // A new sign-in is what the next request gets.
    let mut g = grant(&server, 600_000);
    g.tokens.access_token = "signed-in-again".into();
    k.signed_in("e1", g).unwrap();
    assert_eq!(k.bearer("e1").await.unwrap(), "signed-in-again");
    // A sign-out too: nothing is handed out from the cache.
    k.forget("e1").unwrap();
    assert_eq!(k.bearer("e1").await, Err(AuthState::SignedOut));
    assert_eq!(
        k.invalidate("e1", "signed-in-again").await,
        Invalidated::NoGrant
    );
    assert_eq!(loads(&store) - before, 1);
}

/// A failed read is not cached: the next request reads the store again.
#[tokio::test]
async fn failed_store_read_is_retried() {
    let server = token_server("{}").await;
    let (store, k) = setup(&server, 600_000);
    *store.fail_load.lock().unwrap() = true;
    assert_eq!(
        k.bearer("e1").await,
        Err(AuthState::Error("vault locked".into()))
    );
    *store.fail_load.lock().unwrap() = false;
    assert_eq!(k.bearer("e1").await.unwrap(), "old");
}
