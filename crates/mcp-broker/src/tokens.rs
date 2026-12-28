//! Token endpoint calls: authorization-code exchange and refresh.

use crate::BrokerError;
use serde::{Deserialize, Serialize};
use std::fmt;
use std::time::{SystemTime, UNIX_EPOCH};
use url::Url;

/// The app's identity at one authorization server.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientCreds {
    pub client_id: String,
    pub client_secret: Option<String>,
}

impl fmt::Debug for ClientCreds {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ClientCreds")
            .field("client_id", &self.client_id)
            .field(
                "client_secret",
                &self.client_secret.as_ref().map(|_| "<redacted>"),
            )
            .finish()
    }
}

/// What a sign-in produced. `expires_ms` is a Unix time in milliseconds.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenSet {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_ms: u64,
    pub scope: String,
}

impl fmt::Debug for TokenSet {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSet")
            .field("access_token", &"<redacted>")
            .field(
                "refresh_token",
                &self.refresh_token.as_ref().map(|_| "<redacted>"),
            )
            .field("expires_ms", &self.expires_ms)
            .field("scope", &self.scope)
            .finish()
    }
}

#[derive(Deserialize)]
struct TokenReply {
    access_token: Option<String>,
    refresh_token: Option<String>,
    expires_in: Option<u64>,
    scope: Option<String>,
    error: Option<String>,
    error_description: Option<String>,
}

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

/// POST a form to the token endpoint, authenticating the client, and read the reply.
/// `fallback_scope` and `old_refresh` fill in what the server leaves out.
pub(crate) async fn token_request(
    http: &reqwest::Client,
    token_endpoint: &Url,
    client: &ClientCreds,
    mut form: Vec<(&str, String)>,
    fallback_scope: &str,
    old_refresh: Option<&str>,
) -> Result<TokenSet, BrokerError> {
    let mut req = http.post(token_endpoint.clone());
    match &client.client_secret {
        Some(secret) => req = req.basic_auth(&client.client_id, Some(secret)),
        None => form.push(("client_id", client.client_id.clone())),
    }
    let body = url::form_urlencoded::Serializer::new(String::new())
        .extend_pairs(form.iter().map(|(k, v)| (*k, v.as_str())))
        .finish();
    let resp = req
        .header("content-type", "application/x-www-form-urlencoded")
        .header("accept", "application/json")
        .body(body)
        .send()
        .await
        .map_err(|e| BrokerError::Http(e.to_string()))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| BrokerError::Http(e.to_string()))?;
    let reply: TokenReply = serde_json::from_str(&text)
        .map_err(|_| BrokerError::Token(format!("the server answered {status} with no token")))?;
    if !status.is_success() || reply.error.is_some() {
        let revoked = reply.error.as_deref() == Some("invalid_grant");
        let mut sent: Vec<&str> = form
            .iter()
            .filter(|(k, _)| matches!(*k, "code" | "refresh_token" | "code_verifier"))
            .map(|(_, v)| v.as_str())
            .collect();
        sent.extend(client.client_secret.as_deref());
        let why = reply
            .error_description
            .or(reply.error)
            .map(|t| crate::error::server_text(&t, &sent))
            .unwrap_or_else(|| format!("the server answered {status}"));
        return Err(if revoked {
            BrokerError::Revoked(why)
        } else {
            BrokerError::Token(why)
        });
    }
    let access_token = reply
        .access_token
        .filter(|t| !t.is_empty())
        .ok_or_else(|| BrokerError::Token("the server's answer has no access token".into()))?;
    Ok(TokenSet {
        access_token,
        refresh_token: reply
            .refresh_token
            .filter(|t| !t.is_empty())
            .or_else(|| old_refresh.map(str::to_string)),
        expires_ms: now_ms().saturating_add(reply.expires_in.unwrap_or(3600).saturating_mul(1000)),
        scope: reply.scope.unwrap_or_else(|| fallback_scope.to_string()),
    })
}

/// Trade a refresh token for a new access token. A new refresh token replaces
/// the old one; without one, the old one is kept.
pub async fn refresh(
    http: &reqwest::Client,
    token_endpoint: &Url,
    client: &ClientCreds,
    refresh_token: &str,
    resource: &Url,
) -> Result<TokenSet, BrokerError> {
    token_request(
        http,
        token_endpoint,
        client,
        vec![
            ("grant_type", "refresh_token".into()),
            ("refresh_token", refresh_token.into()),
            ("resource", resource.to_string()),
        ],
        "",
        Some(refresh_token),
    )
    .await
}
