//! The MCP proxy sandboxes reach at `/r/<token><path>`: it checks the route
//! token, adds the sign-in's bearer token and forwards to the real server,
//! streaming the reply (Streamable HTTP and legacy SSE).
//!
//! Nothing here logs: tokens, bearers and bodies never leave this module
//! except towards the route's own server.

use crate::routes::{RouteTable, ROUTE_TOKEN_LEN};
use crate::sse::SseRewriter;
use crate::{AuthState, Invalidated, Keeper};
use bytes::Bytes;
use futures_util::StreamExt;
use http_body_util::combinators::UnsyncBoxBody;
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::body::{Frame, Incoming};
use hyper::header::{self, HeaderMap, HeaderName, HeaderValue};
use hyper::{Method, Request, Response, StatusCode};
use hyper_util::rt::{TokioIo, TokioTimer};
use std::collections::HashMap;
use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use tokio::sync::{oneshot, OwnedSemaphorePermit, Semaphore};
use tokio::task::{JoinHandle, JoinSet};
use url::Url;

/// Largest request body the proxy forwards (it is held so a refused token
/// can be retried).
pub const MAX_BODY: usize = 16 * 1024 * 1024;
/// Over [`MAX_BODY`], the rest of a body is read and dropped up to this many
/// bytes so the agent gets the 413 instead of a reset connection.
const DRAIN_LIMIT: u64 = 64 * 1024 * 1024;

type BoxError = Box<dyn std::error::Error + Send + Sync>;
type Body = UnsyncBoxBody<Bytes, BoxError>;

/// The client for upstream requests: never follows redirects, gives up on a
/// connection after 10 s, and has no total timeout (streams stay open).
pub fn upstream_client() -> reqwest::Client {
    reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .connect_timeout(Duration::from_secs(10))
        .user_agent("Nanosandbox")
        .build()
        .expect("static client configuration is valid")
}

struct Ctx {
    routes: Arc<dyn RouteTable>,
    keeper: Arc<Keeper>,
    http: reqwest::Client,
    budget: Arc<Budget>,
    body_read_timeout: Duration,
    body_idle_timeout: Duration,
}

/// The request-body bytes held at once: overall, and per sandbox (all of
/// its routes together, so signing in to more servers gives it no more).
struct Budget {
    /// One permit per byte held over all requests.
    global: Arc<Semaphore>,
    /// Bytes held per sandbox (`Route::sandbox`; entries removed at zero).
    per_sandbox: std::sync::Mutex<HashMap<String, usize>>,
    per_sandbox_max: usize,
}

/// Bytes one request holds; given back on drop.
struct Held {
    budget: Arc<Budget>,
    sandbox: String,
    bytes: usize,
    permit: Option<OwnedSemaphorePermit>,
}

impl Held {
    fn new(budget: &Arc<Budget>, sandbox: &str) -> Held {
        Held {
            budget: budget.clone(),
            sandbox: sandbox.to_string(),
            bytes: 0,
            permit: None,
        }
    }

    /// Hold `n` more bytes, if both the sandbox's share and the overall
    /// budget allow it.
    fn add(&mut self, n: usize) -> bool {
        let mut shares = self.budget.per_sandbox.lock().unwrap();
        let used = shares.get(&self.sandbox).copied().unwrap_or(0);
        if used + n > self.budget.per_sandbox_max {
            return false;
        }
        let Ok(n32) = u32::try_from(n) else {
            return false;
        };
        let Ok(p) = self.budget.global.clone().try_acquire_many_owned(n32) else {
            return false;
        };
        match self.permit.as_mut() {
            Some(held) => held.merge(p),
            None => self.permit = Some(p),
        }
        shares.insert(self.sandbox.clone(), used + n);
        self.bytes += n;
        true
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        if self.bytes == 0 {
            return;
        }
        let mut shares = self.budget.per_sandbox.lock().unwrap();
        if let Some(used) = shares.get_mut(&self.sandbox) {
            *used = used.saturating_sub(self.bytes);
            if *used == 0 {
                shares.remove(&self.sandbox);
            }
        }
        // `permit` drops after this, giving the global bytes back.
    }
}

pub struct Proxy {
    addr: SocketAddr,
    stop: Option<oneshot::Sender<()>>,
    task: Option<JoinHandle<()>>,
}

/// What one proxy lets the sandboxes use, so no sandbox can stop it serving
/// the others.
#[derive(Clone, Debug)]
pub struct ProxyLimits {
    /// Open connections at most; one more is accepted and closed at once.
    pub max_connections: usize,
    /// A connection that doesn't send a whole request head within this time
    /// is closed. It runs from when a request is awaited, so it also bounds
    /// idle keep-alive connections; it never cuts a stream short.
    pub header_read_timeout: Duration,
    /// Request-body bytes held at once over all requests; a body that would
    /// go over gets 503.
    pub max_held_bytes: usize,
    /// Request-body bytes one sandbox may hold at once over all its routes
    /// and requests, so no sandbox can take the whole budget; over it, 503.
    pub per_sandbox_held_bytes: usize,
    /// A request body must arrive in full within this time (408 otherwise).
    pub body_read_timeout: Duration,
    /// ... and no more than this may pass without a part of it arriving.
    pub body_idle_timeout: Duration,
}

impl Default for ProxyLimits {
    fn default() -> Self {
        ProxyLimits {
            max_connections: 256,
            header_read_timeout: Duration::from_secs(15),
            max_held_bytes: 64 * 1024 * 1024,
            per_sandbox_held_bytes: MAX_BODY,
            body_read_timeout: Duration::from_secs(30),
            body_idle_timeout: Duration::from_secs(10),
        }
    }
}

impl Proxy {
    /// Listen on `addr` with the default [`ProxyLimits`] and serve until
    /// [`Proxy::shutdown`] (or drop).
    pub async fn bind(
        addr: SocketAddr,
        routes: Arc<dyn RouteTable>,
        keeper: Arc<Keeper>,
        http: reqwest::Client,
    ) -> std::io::Result<Self> {
        Self::bind_with_limits(addr, routes, keeper, http, ProxyLimits::default()).await
    }

    pub async fn bind_with_limits(
        addr: SocketAddr,
        routes: Arc<dyn RouteTable>,
        keeper: Arc<Keeper>,
        http: reqwest::Client,
        limits: ProxyLimits,
    ) -> std::io::Result<Self> {
        let listener = TcpListener::bind(addr).await?;
        let addr = listener.local_addr()?;
        let budget = Arc::new(Budget {
            global: Arc::new(Semaphore::new(
                limits.max_held_bytes.min(Semaphore::MAX_PERMITS),
            )),
            per_sandbox: std::sync::Mutex::new(HashMap::new()),
            per_sandbox_max: limits.per_sandbox_held_bytes,
        });
        let ctx = Arc::new(Ctx {
            routes,
            keeper,
            http,
            budget,
            body_read_timeout: limits.body_read_timeout,
            body_idle_timeout: limits.body_idle_timeout,
        });
        let open = Arc::new(Semaphore::new(limits.max_connections));
        let header_timeout = limits.header_read_timeout;
        let (stop, mut stopped) = oneshot::channel();
        let task = tokio::spawn(async move {
            let mut conns = JoinSet::new();
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    Some(_) = conns.join_next(), if !conns.is_empty() => {}
                    accepted = listener.accept() => {
                        let Ok((stream, _)) = accepted else {
                            // Out of file descriptors and the like: back off.
                            tokio::time::sleep(Duration::from_millis(50)).await;
                            continue;
                        };
                        // Over the cap: close it at once (accepting keeps the
                        // backlog from filling up behind it).
                        let Ok(permit) = open.clone().try_acquire_owned() else {
                            drop(stream);
                            continue;
                        };
                        let ctx = ctx.clone();
                        conns.spawn(async move {
                            let _permit = permit;
                            let svc = hyper::service::service_fn(move |req| {
                                let ctx = ctx.clone();
                                async move { Ok::<_, Infallible>(handle(&ctx, req).await) }
                            });
                            let _ = hyper::server::conn::http1::Builder::new()
                                .timer(TokioTimer::new())
                                .header_read_timeout(header_timeout)
                                .serve_connection(TokioIo::new(stream), svc)
                                .await;
                        });
                    }
                }
            }
            // Dropping the listener and `conns` closes the port and aborts
            // every open connection, streams included.
        });
        Ok(Proxy {
            addr,
            stop: Some(stop),
            task: Some(task),
        })
    }

    pub fn local_addr(&self) -> SocketAddr {
        self.addr
    }

    /// Stop accepting connections and drop the open ones: requests and
    /// streams in flight are cut off (an agent reconnects to a new proxy).
    pub async fn shutdown(mut self) {
        if let Some(stop) = self.stop.take() {
            let _ = stop.send(());
        }
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        if let Some(task) = &self.task {
            task.abort();
        }
    }
}

fn text(status: StatusCode, msg: &str) -> Response<Body> {
    let mut resp = Response::new(
        Full::new(Bytes::from(msg.to_string()))
            .map_err(|e: Infallible| match e {})
            .boxed_unsync(),
    );
    *resp.status_mut() = status;
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    resp
}

fn not_found() -> Response<Body> {
    text(StatusCode::NOT_FOUND, "Not found")
}

fn unauthorized(state: AuthState) -> Response<Body> {
    let msg = match state {
        AuthState::Expired => "Sign-in expired".to_string(),
        // The details may name the store or the sign-in service: they are
        // for the app, not the sandbox.
        AuthState::Error(_) | AuthState::RefreshFailed(_) => {
            "The sign-in can't be used right now".to_string()
        }
        AuthState::SignedOut | AuthState::SignedIn { .. } => "Not signed in".to_string(),
    };
    text(StatusCode::UNAUTHORIZED, &msg)
}

/// `(token, rest)` of `/r/<64 lowercase hex><rest>`, where `rest` is empty
/// or starts with `/`.
fn split_route(path: &str) -> Option<(&str, &str)> {
    let rest = path.strip_prefix("/r/")?;
    let tok = rest.as_bytes().get(..ROUTE_TOKEN_LEN)?;
    if !tok
        .iter()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b))
    {
        return None;
    }
    // All ASCII, so 64 is a character boundary.
    let (token, after) = rest.split_at(ROUTE_TOKEN_LEN);
    (after.is_empty() || after.starts_with('/')).then_some((token, after))
}

fn percent_decode(s: &str) -> Vec<u8> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        let hex = |c: u8| (c as char).to_digit(16);
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(h), Some(l)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push((h * 16 + l) as u8);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// Any `.well-known` in the path, also percent-encoded (D8: sign-in
/// metadata is never served to a sandbox).
fn is_well_known(path: &str) -> bool {
    let has = |b: &[u8]| {
        b.to_ascii_lowercase()
            .windows(b".well-known".len())
            .any(|w| w == b".well-known")
    };
    has(path.as_bytes()) || has(&percent_decode(path))
}

/// The fixed hop-by-hop headers (RFC 9110 7.6.1).
fn hop_names() -> Vec<HeaderName> {
    vec![
        header::CONNECTION,
        HeaderName::from_static("keep-alive"),
        header::TE,
        header::TRAILER,
        header::TRANSFER_ENCODING,
        header::UPGRADE,
    ]
}

/// Hop-by-hop headers plus the ones named by `Connection`.
fn hop_by_hop(headers: &HeaderMap) -> Vec<HeaderName> {
    let mut names = hop_names();
    for v in headers.get_all(header::CONNECTION) {
        let Ok(v) = v.to_str() else { continue };
        names.extend(
            v.split(',')
                .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok()),
        );
    }
    names
}

/// The agent's headers minus credentials, proxy and hop-by-hop headers,
/// plus the route's own headers.
fn request_headers(incoming: &HeaderMap, extra: &[(String, String)]) -> Result<HeaderMap, ()> {
    let hop = hop_by_hop(incoming);
    let mut out = HeaderMap::new();
    for (name, value) in incoming {
        let n = name.as_str();
        let dropped = hop.contains(name)
            || n.starts_with("proxy-")
            || n.starts_with("x-forwarded-")
            || matches!(
                n,
                "authorization"
                    | "cookie"
                    | "host"
                    | "forwarded"
                    | "content-length"
                    | "expect"
                    | "accept-encoding"
            );
        if !dropped {
            out.append(name.clone(), value.clone());
        }
    }
    // Compressed streams can't be read for `endpoint` events.
    out.insert(
        header::ACCEPT_ENCODING,
        HeaderValue::from_static("identity"),
    );
    let fixed_hop = hop_names();
    for (k, v) in extra {
        let name = HeaderName::from_bytes(k.as_bytes()).map_err(|_| ())?;
        let value = HeaderValue::from_str(v).map_err(|_| ())?;
        let fixed = matches!(
            name.as_str(),
            "authorization" | "host" | "content-length" | "accept-encoding"
        ) || fixed_hop.contains(&name);
        if !fixed {
            out.append(name, value);
        }
    }
    Ok(out)
}

enum BodyError {
    TooLarge,
    /// The bytes held over all requests, or by this sandbox, would go over
    /// the budget.
    Busy,
    /// The body didn't arrive in time.
    Timeout,
    Bad,
}

/// The whole request body, at most [`MAX_BODY`], with the bytes it holds
/// in the budget (given back when the returned [`Held`] drops). It must
/// arrive within `ctx.body_read_timeout`, with no gap longer than
/// `ctx.body_idle_timeout`.
async fn read_body(
    ctx: &Ctx,
    sandbox: &str,
    headers: &HeaderMap,
    mut body: Incoming,
) -> Result<(Bytes, Held), BodyError> {
    let declared = headers
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.parse::<u64>().ok());
    if declared.is_some_and(|n| n > DRAIN_LIMIT) {
        return Err(BodyError::TooLarge);
    }
    let deadline = tokio::time::Instant::now() + ctx.body_read_timeout;
    let mut failed = declared
        .is_some_and(|n| n > MAX_BODY as u64)
        .then_some(BodyError::TooLarge);
    let mut buf = Vec::new();
    let mut held = Held::new(&ctx.budget, sandbox);
    let mut total: u64 = 0;
    loop {
        let until = deadline.min(tokio::time::Instant::now() + ctx.body_idle_timeout);
        let Ok(frame) = tokio::time::timeout_at(until, body.frame()).await else {
            // Dropping `held` gives its bytes back right away.
            return Err(BodyError::Timeout);
        };
        let Some(frame) = frame else { break };
        let frame = frame.map_err(|_| BodyError::Bad)?;
        let Ok(data) = frame.into_data() else {
            continue;
        };
        total += data.len() as u64;
        if total > DRAIN_LIMIT {
            return Err(failed.unwrap_or(BodyError::TooLarge));
        }
        if failed.is_some() || data.is_empty() {
            // Read and drop the rest so the agent gets the answer, not a
            // reset connection.
            continue;
        }
        if buf.len() + data.len() > MAX_BODY {
            failed = Some(BodyError::TooLarge);
        } else if held.add(data.len()) {
            buf.extend_from_slice(&data);
            continue;
        } else {
            failed = Some(BodyError::Busy);
        }
        buf = Vec::new();
        held = Held::new(&ctx.budget, sandbox);
    }
    match failed {
        Some(e) => Err(e),
        None => Ok((Bytes::from(buf), held)),
    }
}

/// The route's origin with the request's path and query.
fn upstream_url(upstream: &Url, path: &str, query: Option<&str>) -> Url {
    let mut url = upstream.clone();
    let _ = url.set_username("");
    let _ = url.set_password(None);
    url.set_fragment(None);
    url.set_path(if path.is_empty() { "/" } else { path });
    url.set_query(query);
    url
}

async fn handle(ctx: &Ctx, req: Request<Incoming>) -> Response<Body> {
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(str::to_string);
    let Some((token, rest)) = split_route(&path) else {
        return not_found();
    };
    if is_well_known(rest) {
        return not_found();
    }
    let Some(route) = ctx.routes.get(token) else {
        return not_found();
    };
    let prefix = format!("/r/{token}");
    let (parts, body) = req.into_parts();
    // `_held` keeps the body's bytes counted until this request is done.
    let (body, _held) = match read_body(ctx, &route.sandbox, &parts.headers, body).await {
        Ok(b) => b,
        Err(BodyError::Timeout) => {
            // Close the connection: the rest of the body is never read.
            let mut resp = text(
                StatusCode::REQUEST_TIMEOUT,
                "The request body took too long",
            );
            resp.headers_mut()
                .insert(header::CONNECTION, HeaderValue::from_static("close"));
            return resp;
        }
        Err(BodyError::TooLarge) => {
            return text(StatusCode::PAYLOAD_TOO_LARGE, "The request is too large")
        }
        Err(BodyError::Busy) => {
            return text(
                StatusCode::SERVICE_UNAVAILABLE,
                "The proxy is busy; try again",
            )
        }
        Err(BodyError::Bad) => return text(StatusCode::BAD_REQUEST, "The request is incomplete"),
    };
    let url = upstream_url(&route.upstream, rest, query.as_deref());
    let Ok(headers) = request_headers(&parts.headers, &route.headers) else {
        return text(
            StatusCode::BAD_GATEWAY,
            "The server's extra headers are not valid",
        );
    };
    let method = parts.method;
    let send_body =
        !body.is_empty() || matches!(method, Method::POST | Method::PUT | Method::PATCH);
    // Only a held POST body can be sent again after a refused token; a GET
    // stream gets the 401 passed on.
    let can_retry = method == Method::POST;

    let mut retried = false;
    loop {
        let bearer = match ctx
            .keeper
            .bearer_for(&route.entry_id, &route.upstream)
            .await
        {
            Ok(b) => b,
            Err(state) => return unauthorized(state),
        };
        let Ok(mut auth) = HeaderValue::from_str(&format!("Bearer {bearer}")) else {
            return text(StatusCode::BAD_GATEWAY, "The sign-in token can't be sent");
        };
        auth.set_sensitive(true);
        let mut h = headers.clone();
        h.insert(header::AUTHORIZATION, auth);
        let mut rb = ctx.http.request(method.clone(), url.clone()).headers(h);
        if send_body {
            rb = rb.body(body.clone());
        }
        let resp = match rb.send().await {
            Ok(r) => r,
            Err(_) => return text(StatusCode::BAD_GATEWAY, "The server can't be reached"),
        };
        if resp.status() == StatusCode::UNAUTHORIZED {
            // Forces a refresh only while this bearer is still the current
            // one, at most once per FORCED_REFRESH_INTERVAL per entry.
            let outcome = ctx.keeper.invalidate(&route.entry_id, &bearer).await;
            let fresh = matches!(outcome, Invalidated::Refresh | Invalidated::Changed);
            if can_retry && !retried && fresh {
                retried = true;
                continue;
            }
        }
        return respond(resp, url, prefix);
    }
}

fn respond(resp: reqwest::Response, url: Url, prefix: String) -> Response<Body> {
    let status = resp.status();
    if status.is_redirection() && status != StatusCode::NOT_MODIFIED {
        return text(
            StatusCode::BAD_GATEWAY,
            "The server redirected to another address",
        );
    }
    let sse = resp
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.trim_start()
                .to_ascii_lowercase()
                .starts_with("text/event-stream")
        });
    let hop = hop_by_hop(resp.headers());
    let mut out = Response::builder().status(status);
    for (name, value) in resp.headers() {
        let dropped = hop.contains(name)
            || *name == header::WWW_AUTHENTICATE
            || *name == header::SET_COOKIE
            || (sse && *name == header::CONTENT_LENGTH);
        if !dropped {
            out = out.header(name, value);
        }
    }
    let body = if sse {
        sse_body(resp, url, prefix)
    } else {
        StreamBody::new(
            resp.bytes_stream()
                .map(|r| r.map(Frame::data).map_err(BoxError::from)),
        )
        .boxed_unsync()
    };
    out.body(body)
        .unwrap_or_else(|_| text(StatusCode::BAD_GATEWAY, "The server's answer can't be read"))
}

fn sse_body(resp: reqwest::Response, url: Url, prefix: String) -> Body {
    let upstream = Box::pin(resp.bytes_stream());
    let rewriter = SseRewriter::new(url, prefix);
    // State: the upstream and parser while running; `abort` once an
    // endpoint on another origin was seen (the next item is the error).
    let stream = futures_util::stream::unfold(
        (Some((upstream, rewriter)), false),
        |(state, abort)| async move {
            let refused = || BoxError::from("the server sent an endpoint on another address");
            if abort {
                // Be pending once first: hyper flushes what it buffered (the
                // events before the refused one) when the body is pending,
                // but not before it aborts the connection on an error.
                tokio::task::yield_now().await;
                return Some((Err(refused()), (None, false)));
            }
            let (mut upstream, mut rewriter) = state?;
            loop {
                match upstream.next().await? {
                    Err(e) => {
                        // Every error is preceded by a pending poll (see the
                        // abort state above).
                        tokio::task::yield_now().await;
                        return Some((Err(BoxError::from(e)), (None, false)));
                    }
                    Ok(chunk) => {
                        let fed = rewriter.feed(&chunk);
                        if fed.stop {
                            // Send what came before it, then abort the body
                            // (an error, not a clean end).
                            if fed.out.is_empty() {
                                // Same as the abort state: be pending once so
                                // hyper flushes earlier events first.
                                tokio::task::yield_now().await;
                                return Some((Err(refused()), (None, false)));
                            }
                            return Some((Ok(Frame::data(fed.out)), (None, true)));
                        }
                        if !fed.out.is_empty() {
                            let next = (Some((upstream, rewriter)), false);
                            return Some((Ok(Frame::data(fed.out)), next));
                        }
                    }
                }
            }
        },
    );
    StreamBody::new(stream).boxed_unsync()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn route_paths() {
        let t = "a".repeat(64);
        assert_eq!(split_route(&format!("/r/{t}")), Some((t.as_str(), "")));
        assert_eq!(
            split_route(&format!("/r/{t}/mcp")),
            Some((t.as_str(), "/mcp"))
        );
        assert_eq!(split_route(&format!("/r/{t}x")), None);
        assert_eq!(split_route(&format!("/r/{}", "A".repeat(64))), None);
        assert_eq!(split_route(&format!("/r/{}", "a".repeat(63))), None);
        assert_eq!(split_route(&format!("/x/{t}")), None);
        assert_eq!(split_route("/r/ééééééééééééééééééééééééééééééééé"), None);
    }

    #[test]
    fn upstream_url_keeps_host_and_port() {
        let up = Url::parse("https://user:pw@mcp.example:8443/v1/mcp#f").unwrap();
        for path in [
            "//other.com/x",
            "/..%2f..",
            "/../../x",
            "\\\\other.com",
            "/\\other.com",
            "/@other.com",
            "/x@other.com:1/y",
            "",
        ] {
            let url = upstream_url(&up, path, Some("a=1"));
            // Also after a round trip through text, as the HTTP client
            // would see it.
            let again = Url::parse(url.as_str()).unwrap();
            for u in [&url, &again] {
                assert_eq!(u.host_str(), Some("mcp.example"), "{path} -> {u}");
                assert_eq!(u.port_or_known_default(), Some(8443), "{path} -> {u}");
                assert_eq!(u.scheme(), "https");
                assert_eq!(u.username(), "");
                assert_eq!(u.password(), None);
                assert_eq!(u.fragment(), None);
            }
        }
        // An absolute-form request target: only its path and query count.
        let t = "a".repeat(64);
        let uri: hyper::Uri = format!("http://other.com:9/r/{t}/mcp?q=1").parse().unwrap();
        let (_, rest) = split_route(uri.path()).unwrap();
        let url = upstream_url(&up, rest, uri.query());
        assert_eq!(url.as_str(), "https://mcp.example:8443/mcp?q=1");
    }

    #[test]
    fn well_known_in_any_form() {
        assert!(is_well_known("/.well-known/x"));
        assert!(is_well_known("/a/.WELL-KNOWN"));
        assert!(is_well_known("/%2ewell-known"));
        assert!(is_well_known("/%2Ewell%2Dknown"));
        assert!(!is_well_known("/mcp"));
        assert!(!is_well_known("/mcp%"));
        assert!(!is_well_known("/mcp%2"));
    }
}
