//! RFC 9728 (protected resource metadata) and RFC 8414 (authorization server
//! metadata) discovery for an MCP server.

use crate::BrokerError;
use serde::Deserialize;
use std::time::Duration;
use url::Url;

/// What the app needs to sign in to one MCP server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthPlan {
    pub resource: Url,
    pub issuer: Url,
    pub authorization_endpoint: Url,
    pub token_endpoint: Url,
    pub registration_endpoint: Option<Url>,
    pub scopes: Vec<String>,
    pub code_challenge_s256: bool,
}

#[derive(Deserialize)]
struct ResourceMeta {
    resource: Option<String>,
    #[serde(default)]
    authorization_servers: Vec<String>,
    #[serde(default)]
    scopes_supported: Vec<String>,
}

#[derive(Deserialize)]
struct ServerMeta {
    issuer: Option<String>,
    authorization_endpoint: String,
    token_endpoint: String,
    registration_endpoint: Option<String>,
    #[serde(default)]
    code_challenge_methods_supported: Vec<String>,
}

/// Lowercase scheme and host, no fragment, no trailing slash unless the path is `/`.
pub fn canonical_resource(server_url: &Url) -> Url {
    // `Url` already lowercases scheme and host when parsing.
    let mut u = server_url.clone();
    u.set_fragment(None);
    let path = u.path().to_string();
    if path.len() > 1 && path.ends_with('/') {
        u.set_path(path.trim_end_matches('/'));
    }
    u
}

/// https, or http to the loopback (`127.0.0.1`, `localhost`, `[::1]`).
fn secure_endpoint(u: &Url) -> bool {
    match u.scheme() {
        "https" => true,
        "http" => match u.host() {
            Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
            Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
            Some(url::Host::Domain(d)) => d.eq_ignore_ascii_case("localhost"),
            None => false,
        },
        _ => false,
    }
}

fn disc(msg: impl Into<String>) -> BrokerError {
    BrokerError::Discovery(msg.into())
}

fn http_err(e: reqwest::Error) -> BrokerError {
    BrokerError::Http(e.to_string())
}

/// The value of `name="..."` in a `WWW-Authenticate` header.
fn auth_param(header: &str, name: &str) -> Option<String> {
    let needle = format!("{name}=\"");
    let start = header.find(&needle)? + needle.len();
    let end = header[start..].find('"')?;
    Some(header[start..start + end].to_string())
}

/// `<origin>/.well-known/<kind><path>` (RFC 8615 path-suffixed form).
fn well_known(base: &Url, kind: &str) -> Option<Url> {
    let path = base.path().trim_end_matches('/');
    let mut u = base.clone();
    u.set_query(None);
    u.set_fragment(None);
    u.set_path(&format!("/.well-known/{kind}{path}"));
    Some(u)
}

async fn get_json<T: for<'de> Deserialize<'de>>(
    http: &reqwest::Client,
    url: &Url,
) -> Result<Option<T>, BrokerError> {
    let resp = http.get(url.clone()).send().await.map_err(http_err)?;
    if !resp.status().is_success() {
        return Ok(None);
    }
    resp.json::<T>()
        .await
        .map(Some)
        .map_err(|e| disc(format!("{url} isn't valid sign-in metadata ({e})")))
}

/// The HTTP client to pass to [`discover`]: no redirects, 10 s timeout.
pub fn http_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(10))
        .connect_timeout(Duration::from_secs(5))
        .user_agent("Nanosandbox")
        .build()
        .expect("static client configuration is valid")
}

/// Finds how to sign in to `server_url`.
pub async fn discover(http: &reqwest::Client, server_url: &Url) -> Result<AuthPlan, BrokerError> {
    let resource = canonical_resource(server_url);

    // 1. An unauthenticated initialize tells us where the metadata is.
    let probe = http
        .post(server_url.clone())
        .header("content-type", "application/json")
        .header("accept", "application/json, text/event-stream")
        .body(
            r#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"nanosandbox","version":"0"}}}"#,
        )
        .send()
        .await
        .map_err(http_err)?;
    let www = probe
        .headers()
        .get(reqwest::header::WWW_AUTHENTICATE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let header_meta = auth_param(&www, "resource_metadata").and_then(|u| Url::parse(&u).ok());
    let header_scopes: Vec<String> = auth_param(&www, "scope")
        .map(|s| s.split_whitespace().map(str::to_string).collect())
        .unwrap_or_default();

    // 2. Protected resource metadata (RFC 9728).
    let mut candidates = Vec::new();
    candidates.extend(header_meta);
    candidates.extend(well_known(&resource, "oauth-protected-resource"));
    let mut root = resource.clone();
    root.set_path("/.well-known/oauth-protected-resource");
    candidates.push(root);
    let mut rmeta = None;
    for url in &candidates {
        if let Some(m) = get_json::<ResourceMeta>(http, url).await? {
            rmeta = Some(m);
            break;
        }
    }
    let rmeta = rmeta.ok_or_else(|| disc("the server doesn't say how to sign in"))?;
    if let Some(r) = &rmeta.resource {
        let same = Url::parse(r)
            .map(|u| canonical_resource(&u) == resource)
            .unwrap_or(false);
        if !same {
            return Err(disc(format!(
                "the sign-in details are for a different server ({r})"
            )));
        }
    }
    let issuer = rmeta
        .authorization_servers
        .first()
        .ok_or_else(|| disc("the server doesn't name a sign-in service"))?;
    let issuer =
        Url::parse(issuer).map_err(|e| disc(format!("bad sign-in service address ({e})")))?;

    // 3. Authorization server metadata (RFC 8414, then OpenID).
    let mut candidates = Vec::new();
    candidates.extend(well_known(&issuer, "oauth-authorization-server"));
    // OIDC Discovery appends to the issuer path (unlike RFC 8414's insertion).
    let mut oidc = issuer.clone();
    oidc.set_query(None);
    oidc.set_fragment(None);
    let p = format!(
        "{}/.well-known/openid-configuration",
        issuer.path().trim_end_matches('/')
    );
    oidc.set_path(&p);
    candidates.push(oidc);
    let mut smeta = None;
    for url in &candidates {
        if let Some(m) = get_json::<ServerMeta>(http, url).await? {
            smeta = Some(m);
            break;
        }
    }
    let smeta = smeta.ok_or_else(|| disc("the sign-in service doesn't publish its details"))?;

    if !smeta
        .code_challenge_methods_supported
        .iter()
        .any(|m| m == "S256")
    {
        return Err(disc(
            "the sign-in service doesn't support the secure S256 method",
        ));
    }
    let parse =
        |what: &str, s: &str| Url::parse(s).map_err(|e| disc(format!("bad {what} address ({e})")));
    // Codes, tokens and client secrets go to these: https only, or plain
    // http to this machine's loopback.
    let endpoint = |what: &str, s: &str| {
        let u = parse(what, s)?;
        if secure_endpoint(&u) {
            Ok(u)
        } else {
            Err(disc(format!(
                "the {what} address must use https ({u} doesn't)"
            )))
        }
    };
    let scopes = if header_scopes.is_empty() {
        rmeta.scopes_supported
    } else {
        header_scopes
    };
    Ok(AuthPlan {
        resource,
        issuer: match smeta.issuer {
            Some(i) => parse("issuer", &i)?,
            None => issuer,
        },
        authorization_endpoint: endpoint("authorization", &smeta.authorization_endpoint)?,
        token_endpoint: endpoint("token", &smeta.token_endpoint)?,
        registration_endpoint: smeta
            .registration_endpoint
            .as_deref()
            .map(|s| endpoint("registration", s))
            .transpose()?,
        scopes,
        code_challenge_s256: true,
    })
}

#[cfg(test)]
mod tests {
    use super::secure_endpoint;
    use url::Url;

    #[test]
    fn endpoints_are_https_or_loopback_http() {
        let ok = |s: &str| secure_endpoint(&Url::parse(s).unwrap());
        assert!(ok("https://auth.example.com/token"));
        assert!(ok("http://127.0.0.1:4100/token"));
        assert!(ok("http://localhost:4100/token"));
        assert!(ok("http://[::1]:4100/token"));
        assert!(!ok("http://auth.example.com/token"));
        assert!(!ok("http://10.0.0.1/token"));
        assert!(!ok("http://localhost.example.com/token"));
        assert!(!ok("ftp://auth.example.com/token"));
    }
}
