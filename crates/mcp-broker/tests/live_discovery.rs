//! Live, read-only discovery against real public OAuth MCP servers
//! (`#[ignore]`: needs the network; never run in CI). It runs `discover`
//! only: no client is registered and no sign-in starts. Results are
//! recorded in `docs/reports/2026-12-16-mcp-sign-in-live-check.md`.
//!
//! ```bash
//! cargo test -p nanosb-mcp-broker --test live_discovery -- --ignored --nocapture
//! ```

use nanosb_mcp_broker::{discover, http_client};
use url::Url;

async fn check(server: &str) {
    let url = Url::parse(server).unwrap();
    let plan = discover(&http_client(), &url)
        .await
        .unwrap_or_else(|e| panic!("{server}: discovery failed: {e}"));
    println!(
        "{server}\n  resource: {}\n  issuer: {}\n  authorize: {}\n  token: {}\n  registration (DCR): {}\n  S256: {}\n  scopes: {:?}",
        plan.resource,
        plan.issuer,
        plan.authorization_endpoint,
        plan.token_endpoint,
        plan.registration_endpoint
            .as_ref()
            .map_or("none".to_string(), |u| u.to_string()),
        plan.code_challenge_s256,
        plan.scopes,
    );
    assert!(plan.code_challenge_s256, "{server}: S256 is required");
    assert!(
        plan.registration_endpoint.is_some(),
        "{server}: no dynamic client registration"
    );
    assert_eq!(plan.token_endpoint.scheme(), "https", "{server}");
    assert_eq!(plan.authorization_endpoint.scheme(), "https", "{server}");
}

#[tokio::test]
#[ignore = "live: needs the network"]
async fn linear_discovers_with_dcr() {
    check("https://mcp.linear.app/mcp").await;
}

#[tokio::test]
#[ignore = "live: needs the network"]
async fn sentry_discovers_with_dcr() {
    check("https://mcp.sentry.dev/mcp").await;
}

#[tokio::test]
#[ignore = "live: needs the network"]
async fn notion_discovers_with_dcr() {
    check("https://mcp.notion.com/mcp").await;
}
