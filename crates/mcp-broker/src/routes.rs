//! Which proxy path goes where. A route token in the path is the only thing
//! that lets a sandbox use a sign-in, so tokens are random, 32 bytes, and
//! compared in constant time.

use std::sync::Mutex;
use url::Url;

/// Length of a route token: 32 random bytes as lowercase hex.
pub const ROUTE_TOKEN_LEN: usize = 64;

/// One sandbox's way to one signed-in MCP server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Route {
    pub sandbox: String,
    pub entry_id: String,
    /// The MCP server's URL; the proxy keeps its origin and takes the path
    /// from the request.
    pub upstream: Url,
    /// Extra headers sent to the server (from the MCP entry).
    pub headers: Vec<(String, String)>,
}

pub trait RouteTable: Send + Sync {
    /// The route for `token`, compared in constant time.
    fn get(&self, token: &str) -> Option<Route>;
}

/// A fresh route token: 32 random bytes as 64 lowercase hex characters.
pub fn new_route_token() -> String {
    let mut bytes = [0u8; ROUTE_TOKEN_LEN / 2];
    getrandom::fill(&mut bytes).expect("the system random source is available");
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// True when `a` and `b` are equal; the time taken depends only on the
/// lengths, never on where they differ.
pub fn token_eq(a: &str, b: &str) -> bool {
    let (a, b) = (a.as_bytes(), b.as_bytes());
    if a.len() != b.len() {
        return false;
    }
    let diff = a.iter().zip(b).fold(0u8, |acc, (x, y)| acc | (x ^ y));
    std::hint::black_box(diff) == 0
}

/// An in-memory [`RouteTable`].
#[derive(Default)]
pub struct RouteMap {
    routes: Mutex<Vec<(String, Route)>>,
}

impl RouteMap {
    /// Add or replace the route for `token`.
    pub fn insert(&self, token: String, route: Route) {
        let mut routes = self.routes.lock().unwrap();
        routes.retain(|(t, _)| !token_eq(t, &token));
        routes.push((token, route));
    }

    pub fn remove(&self, token: &str) {
        self.routes
            .lock()
            .unwrap()
            .retain(|(t, _)| !token_eq(t, token));
    }

    /// Drop every route of `sandbox`.
    pub fn remove_sandbox(&self, sandbox: &str) {
        self.routes
            .lock()
            .unwrap()
            .retain(|(_, r)| r.sandbox != sandbox);
    }
}

impl RouteTable for RouteMap {
    fn get(&self, token: &str) -> Option<Route> {
        // Compare against every entry so the time does not say which one
        // (or whether any) matched.
        let routes = self.routes.lock().unwrap();
        let mut found = None;
        for (t, r) in routes.iter() {
            if token_eq(t, token) {
                found = Some(r.clone());
            }
        }
        found
    }
}
