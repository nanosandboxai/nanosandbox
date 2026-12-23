mod support;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use nanosb_mcp_broker::{
    http_client, refresh, sign_in, AuthPlan, BrokerError, ClientCreds, Grant, GrantStore, Keeper,
    TokenSet,
};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;
use support::{FakeServer, Hit, Reply};
use url::Url;

fn form(s: &str) -> HashMap<String, String> {
    url::form_urlencoded::parse(s.as_bytes())
        .into_owned()
        .collect()
}

/// A fake authorization server; `/authorize` answers 302 to the redirect_uri
/// with `callback_params` (plus the caller's `state`).
async fn fake_as(callback_params: &'static str) -> FakeServer {
    FakeServer::start_with(Arc::new(move |h: &Hit| {
        match (h.method.as_str(), h.path.as_str()) {
            ("GET", "/authorize") => {
                let q = form(&h.query);
                let loc = format!(
                    "{}?{}&state={}",
                    q["redirect_uri"], callback_params, q["state"]
                );
                Some(Reply::status(302).header("location", &loc))
            }
            ("POST", "/register") => Some(Reply {
                status: 201,
                ..Reply::json(r#"{"client_id":"cid1"}"#)
            }),
            ("POST", "/token") => {
                if form(&h.body).get("grant_type").map(String::as_str) == Some("refresh_token") {
                    Some(Reply::json(r#"{"access_token":"a2","expires_in":60}"#))
                } else {
                    Some(Reply::json(
                        r#"{"access_token":"a1","refresh_token":"r1","expires_in":120,"scope":"read write"}"#,
                    ))
                }
            }
            _ => None,
        }
    }))
    .await
}

fn plan(server: &FakeServer) -> AuthPlan {
    AuthPlan {
        resource: Url::parse("http://mcp.example/mcp").unwrap(),
        issuer: server.url.clone(),
        authorization_endpoint: server.join("/authorize"),
        token_endpoint: server.join("/token"),
        registration_endpoint: Some(server.join("/register")),
        scopes: vec!["read".into(), "write".into()],
        code_challenge_s256: true,
    }
}

/// The "browser": follows the authorize URL, then the redirect it answers with.
fn browser(url: &Url) -> Result<(), String> {
    let url = url.clone();
    tokio::spawn(async move {
        let http = http_client();
        let r = http.get(url).send().await.unwrap();
        let loc = r.headers()["location"].to_str().unwrap().to_string();
        http.get(loc).send().await.unwrap();
    });
    Ok(())
}

#[tokio::test]
async fn full_sign_in_registers_then_exchanges_code() {
    let server = fake_as("code=c1").await;
    let (client, tokens) = sign_in(
        &http_client(),
        &plan(&server),
        None,
        browser,
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert_eq!(client.client_id, "cid1");
    assert_eq!(tokens.access_token, "a1");
    assert_eq!(tokens.refresh_token.as_deref(), Some("r1"));
    assert_eq!(tokens.scope, "read write");

    let hits = server.hits();
    let reg = hits.iter().find(|h| h.path == "/register").unwrap();
    let reg: serde_json::Value = serde_json::from_str(&reg.body).unwrap();
    assert_eq!(reg["client_name"], "Nanosandbox");
    assert_eq!(reg["token_endpoint_auth_method"], "none");
    assert_eq!(
        reg["grant_types"],
        serde_json::json!(["authorization_code", "refresh_token"])
    );

    let auth = form(&hits.iter().find(|h| h.path == "/authorize").unwrap().query);
    assert_eq!(auth["response_type"], "code");
    assert_eq!(auth["client_id"], "cid1");
    assert_eq!(auth["code_challenge_method"], "S256");
    assert_eq!(auth["resource"], "http://mcp.example/mcp");
    assert_eq!(auth["scope"], "read write");
    assert_eq!(reg["redirect_uris"][0], auth["redirect_uri"]);

    let tok = form(&hits.iter().find(|h| h.path == "/token").unwrap().body);
    assert_eq!(tok["grant_type"], "authorization_code");
    assert_eq!(tok["code"], "c1");
    assert_eq!(tok["resource"], "http://mcp.example/mcp");
    assert_eq!(tok["redirect_uri"], auth["redirect_uri"]);
    assert_eq!(tok["client_id"], "cid1");
    let digest = Sha256::digest(tok["code_verifier"].as_bytes());
    assert_eq!(URL_SAFE_NO_PAD.encode(digest), auth["code_challenge"]);
}

#[tokio::test]
async fn uses_given_client_without_registering() {
    let server = fake_as("code=c1").await;
    let given = ClientCreds {
        client_id: "mine".into(),
        client_secret: Some("shh".into()),
    };
    let (client, _) = sign_in(
        &http_client(),
        &plan(&server),
        Some(given.clone()),
        browser,
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert_eq!(client, given);
    let hits = server.hits();
    assert!(hits.iter().all(|h| h.path != "/register"));
    let tok = hits.iter().find(|h| h.path == "/token").unwrap();
    assert!(tok.headers["authorization"].starts_with("Basic "));
    assert!(!form(&tok.body).contains_key("client_id"));
}

#[tokio::test]
async fn wrong_state_is_refused_and_listener_keeps_waiting() {
    let server = fake_as("code=c1").await;
    let (_, tokens) = sign_in(
        &http_client(),
        &plan(&server),
        None,
        |url| {
            let url = url.clone();
            tokio::spawn(async move {
                let http = http_client();
                let q = form(url.query().unwrap());
                let bad = format!("{}?code=wrong&state=nope", q["redirect_uri"]);
                let r = http.get(bad).send().await.unwrap();
                assert_eq!(r.status().as_u16(), 400);
                let r = http.get(url).send().await.unwrap();
                let loc = r.headers()["location"].to_str().unwrap().to_string();
                let r = http.get(loc).send().await.unwrap();
                assert_eq!(r.status().as_u16(), 200);
                assert!(r
                    .text()
                    .await
                    .unwrap()
                    .contains("Signed in. You can close this tab."));
            });
            Ok(())
        },
        Duration::from_secs(10),
    )
    .await
    .unwrap();
    assert_eq!(tokens.access_token, "a1");
    let tok = form(
        &server
            .hits()
            .iter()
            .find(|h| h.path == "/token")
            .unwrap()
            .body,
    );
    assert_eq!(tok["code"], "c1");
}

#[tokio::test]
async fn provider_error_ends_the_sign_in() {
    let server = fake_as("error=access_denied&error_description=You%20said%20no").await;
    let err = sign_in(
        &http_client(),
        &plan(&server),
        None,
        browser,
        Duration::from_secs(10),
    )
    .await
    .unwrap_err();
    match err {
        BrokerError::SignIn(m) => assert!(m.contains("You said no"), "{m}"),
        e => panic!("{e:?}"),
    }
}

#[tokio::test]
async fn times_out_after_timeout() {
    let server = fake_as("code=c1").await;
    let err = sign_in(
        &http_client(),
        &plan(&server),
        None,
        |_| Ok(()),
        Duration::from_millis(200),
    )
    .await
    .unwrap_err();
    match err {
        BrokerError::SignIn(m) => assert!(m.starts_with("timed out"), "{m}"),
        e => panic!("{e:?}"),
    }
}

#[tokio::test]
async fn refresh_keeps_old_refresh_token_when_none_returned() {
    let server = fake_as("code=c1").await;
    let client = ClientCreds {
        client_id: "cid1".into(),
        client_secret: None,
    };
    let resource = Url::parse("http://mcp.example/mcp").unwrap();
    let t = refresh(
        &http_client(),
        &server.join("/token"),
        &client,
        "r-old",
        &resource,
    )
    .await
    .unwrap();
    assert_eq!(t.access_token, "a2");
    assert_eq!(t.refresh_token.as_deref(), Some("r-old"));
    let body = form(&server.hits().last().unwrap().body);
    assert_eq!(body["grant_type"], "refresh_token");
    assert_eq!(body["refresh_token"], "r-old");
    assert_eq!(body["resource"], "http://mcp.example/mcp");
    assert_eq!(body["client_id"], "cid1");
}

#[test]
fn token_set_debug_hides_tokens() {
    let t = TokenSet {
        access_token: "secret-access".into(),
        refresh_token: Some("secret-refresh".into()),
        expires_ms: 1,
        scope: "read".into(),
    };
    let c = ClientCreds {
        client_id: "cid".into(),
        client_secret: Some("secret-client".into()),
    };
    let s = format!("{t:?} {c:?}");
    for hidden in ["secret-access", "secret-refresh", "secret-client"] {
        assert!(!s.contains(hidden), "{s}");
    }
    assert!(s.contains("cid"));
}

#[tokio::test]
async fn huge_expires_in_does_not_overflow() {
    let server = FakeServer::start(vec![(
        "POST",
        "/token",
        Reply::json(r#"{"access_token":"a","expires_in":18446744073709551615}"#),
    )])
    .await;
    let t = refresh(
        &http_client(),
        &server.join("/token"),
        &ClientCreds {
            client_id: "c".into(),
            client_secret: None,
        },
        "r",
        &Url::parse("http://mcp.example/mcp").unwrap(),
    )
    .await
    .unwrap();
    assert_eq!(t.expires_ms, u64::MAX);
}

#[tokio::test]
async fn invalid_grant_is_told_apart_from_other_token_errors() {
    let server = FakeServer::start(vec![(
        "POST",
        "/token",
        Reply {
            status: 400,
            ..Reply::json(r#"{"error":"invalid_grant","error_description":"gone"}"#)
        },
    )])
    .await;
    let err = refresh(
        &http_client(),
        &server.join("/token"),
        &ClientCreds {
            client_id: "c".into(),
            client_secret: None,
        },
        "r",
        &Url::parse("http://mcp.example/mcp").unwrap(),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, BrokerError::Revoked(_)), "{err:?}");
}

#[tokio::test]
async fn bad_code_is_a_sign_in_error_not_a_lost_sign_in() {
    let server = FakeServer::start_with(Arc::new(|h: &Hit| {
        match (h.method.as_str(), h.path.as_str()) {
            ("GET", "/authorize") => {
                let q = form(&h.query);
                let loc = format!("{}?code=c1&state={}", q["redirect_uri"], q["state"]);
                Some(Reply::status(302).header("location", &loc))
            }
            ("POST", "/register") => Some(Reply {
                status: 201,
                ..Reply::json(r#"{"client_id":"cid1"}"#)
            }),
            ("POST", "/token") => Some(Reply {
                status: 400,
                ..Reply::json(r#"{"error":"invalid_grant"}"#)
            }),
            _ => None,
        }
    }))
    .await;
    let err = sign_in(
        &http_client(),
        &plan(&server),
        None,
        browser,
        Duration::from_secs(10),
    )
    .await
    .unwrap_err();
    assert!(matches!(err, BrokerError::SignIn(_)), "{err:?}");
}

/// The app cancels a sign-in by dropping its future: the loopback listener
/// goes with it, so a late browser finds nobody and the port is free.
#[tokio::test]
async fn dropping_a_sign_in_frees_its_listener() {
    let server = fake_as("code=c1").await;
    let (tx, rx) = tokio::sync::oneshot::channel::<u16>();
    let http = http_client();
    let p = plan(&server);
    let flow = sign_in(
        &http,
        &p,
        Some(ClientCreds {
            client_id: "cid".into(),
            client_secret: None,
        }),
        move |u: &Url| {
            let q = form(u.query().unwrap_or(""));
            let r = Url::parse(&q["redirect_uri"]).unwrap();
            let _ = tx.send(r.port().unwrap());
            Ok(())
        },
        Duration::from_secs(60),
    );
    let (cancel_tx, cancel_rx) = tokio::sync::oneshot::channel::<()>();
    let run = async {
        tokio::select! {
            _ = cancel_rx => None,
            out = flow => Some(out),
        }
    };
    let check = async {
        let port = rx.await.unwrap();
        assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .is_ok());
        cancel_tx.send(()).unwrap();
        port
    };
    let (out, port) = tokio::join!(run, check);
    assert!(out.is_none());
    assert!(tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .is_err());
}

/// One stored sign-in, in memory.
#[derive(Default)]
struct OneGrant(std::sync::Mutex<HashMap<String, Grant>>);

impl GrantStore for OneGrant {
    fn load(&self, id: &str) -> Result<Option<Grant>, String> {
        Ok(self.0.lock().unwrap().get(id).cloned())
    }
    fn save(&self, id: &str, g: &Grant) -> Result<(), String> {
        self.0.lock().unwrap().insert(id.into(), g.clone());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.0.lock().unwrap().remove(id);
        Ok(())
    }
}

/// A Reconnect with a stored sign-in registers a new client: every
/// sign-in listens on a new loopback port, so it sends its own redirect
/// URI to the registration endpoint (providers that match redirect URIs
/// exactly refuse a client registered for another port).
#[tokio::test]
async fn reconnect_registers_a_new_client() {
    let server = fake_as("code=c1").await;
    let p = plan(&server);
    let keeper = Keeper::new(Arc::new(OneGrant::default()), http_client());
    let (client, tokens) = sign_in(&http_client(), &p, None, browser, Duration::from_secs(10))
        .await
        .unwrap();
    keeper
        .signed_in(
            "e1",
            Grant {
                issuer: p.issuer.clone(),
                token_endpoint: p.token_endpoint.clone(),
                resource: p.resource.clone(),
                client,
                tokens,
            },
        )
        .unwrap();
    let regs = |server: &FakeServer| -> Vec<String> {
        server
            .hits()
            .iter()
            .filter(|h| h.path == "/register")
            .map(|h| {
                let v: serde_json::Value = serde_json::from_str(&h.body).unwrap();
                v["redirect_uris"][0].as_str().unwrap().to_string()
            })
            .collect()
    };
    assert_eq!(regs(&server).len(), 1);

    // The Reconnect: a stored sign-in exists, the app still passes no client.
    sign_in(&http_client(), &p, None, browser, Duration::from_secs(10))
        .await
        .unwrap();
    let uris = regs(&server);
    assert_eq!(uris.len(), 2, "registered again");
    assert_ne!(uris[0], uris[1], "the redirect URI carries the new port");
    let auth: Vec<_> = server
        .hits()
        .into_iter()
        .filter(|h| h.path == "/authorize")
        .collect();
    assert_eq!(form(&auth[1].query)["redirect_uri"], uris[1]);
}
