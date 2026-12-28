//! RFC 7591 dynamic client registration.

use crate::{AuthPlan, BrokerError, ClientCreds};
use serde::Deserialize;
use url::Url;

#[derive(Deserialize)]
struct Registered {
    client_id: String,
    client_secret: Option<String>,
}

/// Register the app as a public client at the plan's registration endpoint.
pub async fn register(
    http: &reqwest::Client,
    plan: &AuthPlan,
    redirect_uri: &Url,
) -> Result<ClientCreds, BrokerError> {
    let endpoint = plan
        .registration_endpoint
        .as_ref()
        .ok_or_else(|| BrokerError::Registration("the server doesn't accept new apps".into()))?;
    let resp = http
        .post(endpoint.clone())
        .json(&serde_json::json!({
            "client_name": "Nanosandbox",
            "token_endpoint_auth_method": "none",
            "grant_types": ["authorization_code", "refresh_token"],
            "response_types": ["code"],
            "redirect_uris": [redirect_uri.as_str()],
        }))
        .send()
        .await
        .map_err(|e| BrokerError::Http(e.to_string()))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(BrokerError::Registration(format!(
            "the server answered {status}"
        )));
    }
    let reg: Registered = resp
        .json()
        .await
        // Never the parser's message: it can quote the answer (a secret).
        .map_err(|_| BrokerError::Registration("the server's answer can't be read".into()))?;
    Ok(ClientCreds {
        client_id: reg.client_id,
        client_secret: reg.client_secret.filter(|s| !s.is_empty()),
    })
}
