mod support;

use nanosb_mcp_broker::{canonical_resource, discover, http_client, BrokerError};
use support::{FakeServer, Reply};
use url::Url;

#[tokio::test]
async fn follows_resource_metadata_from_www_authenticate() {
    // The header must carry the server's own URL, so use a dynamic handler.
    let server = FakeServer::start_with(std::sync::Arc::new(|h: &support::Hit| {
        let host = h.headers.get("host").cloned().unwrap_or_default();
        let base = format!("http://{host}");
        match (h.method.as_str(), h.path.as_str()) {
            ("POST", "/mcp") => Some(Reply::status(401).header(
                "www-authenticate",
                &format!(
                    r#"Bearer resource_metadata="{base}/.well-known/oauth-protected-resource/mcp", scope="read write""#
                ),
            )),
            ("GET", "/.well-known/oauth-protected-resource/mcp") => Some(Reply::json(&format!(
                r#"{{"resource":"{base}/mcp","authorization_servers":["{base}"]}}"#
            ))),
            ("GET", "/.well-known/oauth-authorization-server") => Some(Reply::json(&format!(
                r#"{{"issuer":"{base}","authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","registration_endpoint":"{base}/register","code_challenge_methods_supported":["S256"]}}"#
            ))),
            _ => None,
        }
    }))
    .await;
    let plan = discover(&http_client(), &server.join("/mcp"))
        .await
        .unwrap();
    let base = server.url.as_str().trim_end_matches('/').to_string();
    assert_eq!(plan.issuer.as_str().trim_end_matches('/'), base);
    assert_eq!(plan.token_endpoint.as_str(), format!("{base}/token"));
    assert_eq!(plan.scopes, ["read", "write"]);
    assert!(plan.registration_endpoint.is_some());
    assert!(plan.code_challenge_s256);
}

#[tokio::test]
async fn falls_back_to_well_known_path_then_root() {
    let server = FakeServer::start_with(std::sync::Arc::new(|h: &support::Hit| {
        let host = h.headers.get("host").cloned().unwrap_or_default();
        let base = format!("http://{host}");
        match (h.method.as_str(), h.path.as_str()) {
            ("POST", "/mcp") => Some(Reply::status(401)),
            ("GET", "/.well-known/oauth-protected-resource") => Some(Reply::json(&format!(
                r#"{{"authorization_servers":["{base}"],"scopes_supported":["a"]}}"#
            ))),
            ("GET", "/.well-known/oauth-authorization-server") => Some(Reply::json(&format!(
                r#"{{"issuer":"{base}","authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","code_challenge_methods_supported":["S256"]}}"#
            ))),
            _ => None,
        }
    }))
    .await;
    let plan = discover(&http_client(), &server.join("/mcp"))
        .await
        .unwrap();
    assert_eq!(plan.scopes, ["a"]);
    assert!(plan.registration_endpoint.is_none());
    let paths: Vec<_> = server.hits().iter().map(|h| h.path.clone()).collect();
    let path_first = paths
        .iter()
        .position(|p| p == "/.well-known/oauth-protected-resource/mcp")
        .expect("path-suffixed form is tried first");
    let root = paths
        .iter()
        .position(|p| p == "/.well-known/oauth-protected-resource")
        .unwrap();
    assert!(path_first < root);
}

#[tokio::test]
async fn authorization_server_metadata_falls_back_to_openid_configuration() {
    let server = FakeServer::start_with(std::sync::Arc::new(|h: &support::Hit| {
        let host = h.headers.get("host").cloned().unwrap_or_default();
        let base = format!("http://{host}");
        match (h.method.as_str(), h.path.as_str()) {
            ("POST", "/mcp") => Some(Reply::status(401)),
            ("GET", "/.well-known/oauth-protected-resource/mcp") => Some(Reply::json(&format!(
                r#"{{"authorization_servers":["{base}"]}}"#
            ))),
            ("GET", "/.well-known/openid-configuration") => Some(Reply::json(&format!(
                r#"{{"issuer":"{base}","authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","code_challenge_methods_supported":["S256"]}}"#
            ))),
            _ => None,
        }
    }))
    .await;
    let plan = discover(&http_client(), &server.join("/mcp"))
        .await
        .unwrap();
    assert!(plan.token_endpoint.path().ends_with("/token"));
}

#[tokio::test]
async fn refuses_when_s256_not_supported() {
    let server = FakeServer::start_with(std::sync::Arc::new(|h: &support::Hit| {
        let host = h.headers.get("host").cloned().unwrap_or_default();
        let base = format!("http://{host}");
        match (h.method.as_str(), h.path.as_str()) {
            ("POST", "/mcp") => Some(Reply::status(401)),
            ("GET", "/.well-known/oauth-protected-resource/mcp") => Some(Reply::json(&format!(
                r#"{{"authorization_servers":["{base}"]}}"#
            ))),
            ("GET", "/.well-known/oauth-authorization-server") => Some(Reply::json(&format!(
                r#"{{"issuer":"{base}","authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","code_challenge_methods_supported":["plain"]}}"#
            ))),
            _ => None,
        }
    }))
    .await;
    let err = discover(&http_client(), &server.join("/mcp"))
        .await
        .unwrap_err();
    assert!(matches!(err, BrokerError::Discovery(_)), "{err:?}");
    assert!(err
        .to_string()
        .starts_with("The server's sign-in details can't be read"));
}

#[test]
fn canonical_resource_drops_fragment_and_trailing_slash() {
    let c = |s: &str| canonical_resource(&Url::parse(s).unwrap()).to_string();
    assert_eq!(
        c("HTTPS://Example.COM/mcp/#frag"),
        "https://example.com/mcp"
    );
    assert_eq!(c("https://example.com/"), "https://example.com/");
    assert_eq!(c("https://example.com/a/b"), "https://example.com/a/b");
}

fn handler_with(
    resource_json: &'static str,
    openid_path: &'static str,
    as_path: &'static str,
) -> support::Handler {
    std::sync::Arc::new(move |h: &support::Hit| {
        let host = h.headers.get("host").cloned().unwrap_or_default();
        let base = format!("http://{host}");
        let meta = format!(
            r#"{{"issuer":"{base}/t","authorization_endpoint":"{base}/authorize","token_endpoint":"{base}/token","code_challenge_methods_supported":["S256"]}}"#
        );
        match (h.method.as_str(), h.path.as_str()) {
            ("POST", "/mcp") => Some(Reply::status(401)),
            ("GET", "/.well-known/oauth-protected-resource/mcp") => {
                Some(Reply::json(&resource_json.replace("BASE", &base)))
            }
            ("GET", p) if p == openid_path || p == as_path => Some(Reply::json(&meta)),
            _ => None,
        }
    })
}

#[tokio::test]
async fn refuses_metadata_for_another_resource() {
    let server = FakeServer::start_with(handler_with(
        r#"{"resource":"https://other.example/mcp","authorization_servers":["BASE/t"]}"#,
        "/t/.well-known/openid-configuration",
        "/.well-known/oauth-authorization-server/t",
    ))
    .await;
    let err = discover(&http_client(), &server.join("/mcp"))
        .await
        .unwrap_err();
    assert!(matches!(err, BrokerError::Discovery(_)), "{err:?}");
}

#[tokio::test]
async fn openid_configuration_is_appended_after_issuer_path() {
    let server = FakeServer::start_with(handler_with(
        r#"{"authorization_servers":["BASE/t"]}"#,
        "/t/.well-known/openid-configuration",
        "/nonexistent",
    ))
    .await;
    let plan = discover(&http_client(), &server.join("/mcp"))
        .await
        .unwrap();
    assert!(plan.token_endpoint.path().ends_with("/token"));
    let paths: Vec<_> = server.hits().iter().map(|h| h.path.clone()).collect();
    assert!(!paths.contains(&"/.well-known/openid-configuration/t".to_string()));
}

/// Codes and tokens never go over plain http to another host: the metadata
/// may name only https endpoints, or http ones on this machine's loopback.
#[tokio::test]
async fn refuses_plain_http_token_endpoint_on_a_remote_host() {
    for (field, bad) in [
        ("token", "http://auth.example.com/token"),
        ("authorization", "http://auth.example.com/authorize"),
        ("registration", "http://auth.example.com/register"),
    ] {
        let server = FakeServer::start_with(std::sync::Arc::new(move |h: &support::Hit| {
            let host = h.headers.get("host").cloned().unwrap_or_default();
            let base = format!("http://{host}");
            let pick = |name: &str, own: String| if name == field { bad.to_string() } else { own };
            match (h.method.as_str(), h.path.as_str()) {
                ("POST", "/mcp") => Some(Reply::status(401)),
                ("GET", "/.well-known/oauth-protected-resource/mcp") => Some(Reply::json(
                    &format!(r#"{{"authorization_servers":["{base}"]}}"#),
                )),
                ("GET", "/.well-known/oauth-authorization-server") => Some(Reply::json(&format!(
                    r#"{{"issuer":"{base}","authorization_endpoint":"{}","token_endpoint":"{}","registration_endpoint":"{}","code_challenge_methods_supported":["S256"]}}"#,
                    pick("authorization", format!("{base}/authorize")),
                    pick("token", format!("{base}/token")),
                    pick("registration", format!("{base}/register")),
                ))),
                _ => None,
            }
        }))
        .await;
        let err = discover(&http_client(), &server.join("/mcp"))
            .await
            .unwrap_err();
        assert!(matches!(err, BrokerError::Discovery(_)), "{field}: {err:?}");
        assert!(err.to_string().contains("https"), "{field}: {err}");
    }
}
