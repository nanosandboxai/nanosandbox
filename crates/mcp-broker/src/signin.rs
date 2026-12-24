//! The browser sign-in: authorization code + PKCE with a loopback redirect.

use crate::pkce::{challenge, random_token};
use crate::tokens::token_request;
use crate::{register, AuthPlan, BrokerError, ClientCreds, TokenSet};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use url::Url;

const SIGNED_IN_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Nanosandbox</title></head><body><p>Signed in. You can close this tab.</p></body></html>";
const FAILED_PAGE: &str = "<!doctype html><html><head><meta charset=\"utf-8\"><title>Nanosandbox</title></head><body><p>Sign-in didn't finish. You can close this tab and try again in Nanosandbox.</p></body></html>";

fn sign_in_err(msg: impl Into<String>) -> BrokerError {
    BrokerError::SignIn(msg.into())
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let msg = format!(
        "HTTP/1.1 {status}\r\ncontent-type: text/html; charset=utf-8\r\ncontent-length: {}\r\ncache-control: no-store\r\nconnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(msg.as_bytes()).await;
    let _ = stream.shutdown().await;
}

/// The request target of the first line, once the headers are in.
async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
        if buf.len() > 8192 {
            return None;
        }
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            return None;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let line = String::from_utf8_lossy(&buf);
    let mut parts = line.lines().next()?.split(' ');
    (parts.next()? == "GET").then(|| parts.next().map(str::to_string))?
}

/// Serve one connection; send the outcome when it carries the right `state`.
async fn handle(
    mut stream: TcpStream,
    state: String,
    done: mpsc::Sender<Result<String, BrokerError>>,
) {
    let read = tokio::time::timeout(Duration::from_secs(5), read_target(&mut stream)).await;
    let Ok(Some(target)) = read else {
        return respond(&mut stream, "400 Bad Request", FAILED_PAGE).await;
    };
    let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
        return respond(&mut stream, "400 Bad Request", FAILED_PAGE).await;
    };
    if url.path() != "/callback" {
        return respond(&mut stream, "404 Not Found", FAILED_PAGE).await;
    }
    let q = |name: &str| {
        url.query_pairs()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.into_owned())
    };
    if q("state").as_deref() != Some(state.as_str()) {
        return respond(&mut stream, "400 Bad Request", FAILED_PAGE).await;
    }
    let outcome = if let Some(err) = q("error") {
        Err(sign_in_err(crate::error::server_text(
            &q("error_description").unwrap_or(err),
            &[],
        )))
    } else if let Some(code) = q("code").filter(|c| !c.is_empty()) {
        Ok(code)
    } else {
        Err(sign_in_err("the server sent no sign-in code"))
    };
    let (status, page) = match &outcome {
        Ok(_) => ("200 OK", SIGNED_IN_PAGE),
        Err(_) => ("400 Bad Request", FAILED_PAGE),
    };
    respond(&mut stream, status, page).await;
    let _ = done.send(outcome).await;
}

async fn wait_for_callback(listener: TcpListener, state: String) -> Result<String, BrokerError> {
    let (tx, mut rx) = mpsc::channel(1);
    loop {
        tokio::select! {
            accepted = listener.accept() => {
                let (stream, _) = accepted.map_err(|e| sign_in_err(e.to_string()))?;
                tokio::spawn(handle(stream, state.clone(), tx.clone()));
            }
            Some(outcome) = rx.recv() => return outcome,
        }
    }
}

/// Sign in through the browser. `open` is handed the authorize URL; the
/// callback is awaited on a loopback listener for at most `timeout`.
pub async fn sign_in(
    http: &reqwest::Client,
    plan: &AuthPlan,
    client: Option<ClientCreds>,
    open: impl FnOnce(&Url) -> Result<(), String>,
    timeout: Duration,
) -> Result<(ClientCreds, TokenSet), BrokerError> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| sign_in_err(format!("can't listen for the browser: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| sign_in_err(e.to_string()))?
        .port();
    let redirect_uri = Url::parse(&format!("http://127.0.0.1:{port}/callback"))
        .map_err(|e| sign_in_err(e.to_string()))?;

    let client = match client {
        Some(c) => c,
        None => register(http, plan, &redirect_uri).await?,
    };

    let verifier = random_token();
    let state = random_token();
    let scope = plan.scopes.join(" ");
    let mut authorize = plan.authorization_endpoint.clone();
    {
        let mut q = authorize.query_pairs_mut();
        q.append_pair("response_type", "code")
            .append_pair("client_id", &client.client_id)
            .append_pair("redirect_uri", redirect_uri.as_str())
            .append_pair("code_challenge", &challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .append_pair("state", &state)
            .append_pair("resource", plan.resource.as_str());
        if !scope.is_empty() {
            q.append_pair("scope", &scope);
        }
    }
    open(&authorize).map_err(|e| sign_in_err(format!("the browser couldn't be opened: {e}")))?;

    let code = tokio::time::timeout(timeout, wait_for_callback(listener, state))
        .await
        .map_err(|_| sign_in_err("timed out waiting for the browser sign-in"))??;

    let tokens = token_request(
        http,
        &plan.token_endpoint,
        &client,
        vec![
            ("grant_type", "authorization_code".into()),
            ("code", code),
            ("redirect_uri", redirect_uri.to_string()),
            ("code_verifier", verifier),
            ("resource", plan.resource.to_string()),
        ],
        &scope,
        None,
    )
    .await
    // invalid_grant here means a bad or expired code, not a lost sign-in.
    .map_err(|e| match e {
        BrokerError::Revoked(m) => BrokerError::SignIn(m),
        e => e,
    })?;
    Ok((client, tokens))
}
