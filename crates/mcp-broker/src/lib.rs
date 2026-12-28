//! Host-side OAuth sign-in and MCP proxy for the desktop (no TUI, no FFI).

mod discovery;
mod error;
mod keeper;
mod pkce;
mod proxy;
mod register;
mod routes;
mod signin;
mod sse;
mod tokens;

pub use discovery::{canonical_resource, discover, http_client, AuthPlan};
pub use error::BrokerError;
pub use keeper::{AuthState, Grant, GrantStore, Invalidated, Keeper, FORCED_REFRESH_INTERVAL};
pub use proxy::{upstream_client, Proxy, ProxyLimits, MAX_BODY};
pub use register::register;
pub use routes::{new_route_token, token_eq, Route, RouteMap, RouteTable, ROUTE_TOKEN_LEN};
pub use signin::sign_in;
pub use sse::rewrite_endpoint;
pub use tokens::{refresh, ClientCreds, TokenSet};
