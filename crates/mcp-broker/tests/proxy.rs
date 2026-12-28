mod support;

use nanosb_mcp_broker::{
    http_client, new_route_token, rewrite_endpoint, upstream_client, ClientCreds, Grant,
    GrantStore, Keeper, Proxy, ProxyLimits, Route, RouteMap, RouteTable, TokenSet,
};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use support::{FakeServer, Gate, Hit, Reply};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use url::Url;

/// Longest wait for anything in these tests, so a broken proxy fails instead
/// of hanging.
const LIMIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct MemStore {
    map: Mutex<HashMap<String, Grant>>,
}

impl GrantStore for MemStore {
    fn load(&self, id: &str) -> Result<Option<Grant>, String> {
        Ok(self.map.lock().unwrap().get(id).cloned())
    }
    fn save(&self, id: &str, g: &Grant) -> Result<(), String> {
        self.map.lock().unwrap().insert(id.into(), g.clone());
        Ok(())
    }
    fn delete(&self, id: &str) -> Result<(), String> {
        self.map.lock().unwrap().remove(id);
        Ok(())
    }
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

fn grant(server: &FakeServer) -> Grant {
    Grant {
        issuer: server.url.clone(),
        token_endpoint: server.join("/token"),
        resource: server.join("/mcp"),
        client: ClientCreds {
            client_id: "cid".into(),
            client_secret: None,
        },
        tokens: TokenSet {
            access_token: "tok1".into(),
            refresh_token: Some("r1".into()),
            expires_ms: now_ms() + 3_600_000,
            scope: "read".into(),
        },
    }
}

struct Setup {
    proxy: Proxy,
    token: String,
    agent: reqwest::Client,
    routes: Arc<RouteMap>,
}

impl Setup {
    /// Another route of `sandbox` to the same server and sign-in (the
    /// first route's sandbox is `sb1`); returns its URL for `path`.
    fn other_route(&self, server: &FakeServer, sandbox: &str, path: &str) -> String {
        let token = new_route_token();
        self.routes.insert(
            token.clone(),
            Route {
                sandbox: sandbox.into(),
                entry_id: "e1".into(),
                upstream: server.join("/mcp"),
                headers: vec![],
            },
        );
        format!("http://{}/r/{token}{path}", self.proxy.local_addr())
    }

    /// `http://<proxy>/r/<token><path>`
    fn url(&self, path: &str) -> String {
        format!(
            "http://{}/r/{}{}",
            self.proxy.local_addr(),
            self.token,
            path
        )
    }
}

/// A proxy with one route to `server` (entry `e1`), signed in when `signed_in`.
async fn setup(server: &FakeServer, signed_in: bool, headers: Vec<(&str, &str)>) -> Setup {
    setup_with(server, signed_in, headers, ProxyLimits::default()).await
}

async fn setup_with(
    server: &FakeServer,
    signed_in: bool,
    headers: Vec<(&str, &str)>,
    limits: ProxyLimits,
) -> Setup {
    let store = Arc::new(MemStore::default());
    if signed_in {
        store.save("e1", &grant(server)).unwrap();
    }
    let keeper = Arc::new(Keeper::new(store, http_client()));
    let routes = Arc::new(RouteMap::default());
    let token = new_route_token();
    routes.insert(
        token.clone(),
        Route {
            sandbox: "sb1".into(),
            entry_id: "e1".into(),
            upstream: server.join("/mcp"),
            headers: headers
                .into_iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect(),
        },
    );
    let proxy = Proxy::bind_with_limits(
        "127.0.0.1:0".parse().unwrap(),
        routes.clone(),
        keeper,
        upstream_client(),
        limits,
    )
    .await
    .unwrap();
    let agent = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    Setup {
        proxy,
        token,
        agent,
        routes,
    }
}

fn hits_on(server: &FakeServer, path: &str) -> Vec<Hit> {
    server
        .hits()
        .into_iter()
        .filter(|h| h.path == path)
        .collect()
}

#[tokio::test]
async fn adds_bearer_and_strips_agent_auth_cookie() {
    let server = FakeServer::start(vec![(
        "POST",
        "/mcp/tools",
        Reply::json("{}")
            .header("set-cookie", "s=1")
            .header("www-authenticate", "Bearer realm=\"x\""),
    )])
    .await;
    let s = setup(&server, true, vec![("X-Api-Version", "2")]).await;
    let resp = s
        .agent
        .post(s.url("/mcp/tools?a=1&b=2"))
        .header("authorization", "Bearer other")
        .header("cookie", "x")
        .header("x-forwarded-for", "10.0.0.1")
        .header("forwarded", "for=10.0.0.1")
        .header("proxy-authorization", "Basic abc")
        .header("connection", "x-private")
        .header("x-private", "secret")
        .header("x-kept", "yes")
        .body("{\"jsonrpc\":\"2.0\"}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert!(resp.headers().get("set-cookie").is_none());
    assert!(resp.headers().get("www-authenticate").is_none());
    assert_eq!(resp.text().await.unwrap(), "{}");

    let hits = server.hits();
    assert_eq!(hits.len(), 1);
    let h = &hits[0];
    assert_eq!(h.path, "/mcp/tools");
    assert_eq!(h.query, "a=1&b=2");
    assert_eq!(h.body, "{\"jsonrpc\":\"2.0\"}");
    assert_eq!(h.headers["authorization"], "Bearer tok1");
    assert_eq!(h.headers["host"], server.url.authority());
    assert_eq!(h.headers["x-api-version"], "2");
    assert_eq!(h.headers["x-kept"], "yes");
    for gone in [
        "cookie",
        "x-forwarded-for",
        "forwarded",
        "proxy-authorization",
        "x-private",
    ] {
        assert!(!h.headers.contains_key(gone), "{gone} reached the server");
    }
}

#[tokio::test]
async fn passes_mcp_session_id_both_ways() {
    let server = FakeServer::start(vec![(
        "POST",
        "/mcp",
        Reply::json("{}").header("mcp-session-id", "sess-up"),
    )])
    .await;
    let s = setup(&server, true, vec![]).await;
    let resp = s
        .agent
        .post(s.url("/mcp"))
        .header("mcp-session-id", "sess-agent")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["mcp-session-id"], "sess-up");
    assert_eq!(server.hits()[0].headers["mcp-session-id"], "sess-agent");
}

#[tokio::test]
async fn unknown_token_is_404_and_well_known_is_404() {
    let server = FakeServer::start(vec![
        ("GET", "/mcp", Reply::json("{}")),
        (
            "GET",
            "/.well-known/oauth-protected-resource",
            Reply::json("{}"),
        ),
        (
            "GET",
            "/.well-known/oauth-protected-resource/mcp",
            Reply::json("{}"),
        ),
    ])
    .await;
    let s = setup(&server, true, vec![]).await;
    let addr = s.proxy.local_addr();
    let other = new_route_token();
    let bad = [
        format!("http://{addr}/r/{other}/mcp"),
        format!("http://{addr}/r/{}/mcp", s.token.to_uppercase()),
        format!("http://{addr}/r/{}/mcp", &s.token[..63]),
        format!("http://{addr}/r/{}x/mcp", s.token),
        format!("http://{addr}/r/"),
        format!("http://{addr}/mcp"),
        format!("http://{addr}/"),
        s.url("/.well-known/oauth-protected-resource"),
        s.url("/.well-known/oauth-protected-resource/mcp"),
        s.url("/mcp/.well-known/x"),
        s.url("/%2Ewell-known/oauth-protected-resource"),
        format!("http://{addr}/.well-known/oauth-protected-resource"),
    ];
    for url in &bad {
        let resp = s.agent.get(url).send().await.unwrap();
        assert_eq!(resp.status(), 404, "{url}");
    }
    assert!(server.hits().is_empty());
    // The real token still works.
    let resp = s.agent.get(s.url("/mcp")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn no_grant_is_401_without_www_authenticate() {
    let server = FakeServer::start(vec![("POST", "/mcp", Reply::json("{}"))]).await;
    let s = setup(&server, false, vec![]).await;
    let resp = s.agent.post(s.url("/mcp")).body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401);
    assert!(resp.headers().get("www-authenticate").is_none());
    assert_eq!(resp.text().await.unwrap(), "Not signed in");
    assert!(server.hits().is_empty());
}

/// Upstream that refuses `tok1` (as if revoked) and accepts `tok2`, with a
/// token endpoint that hands out `tok2`.
async fn refusing_server() -> FakeServer {
    FakeServer::start_with(Arc::new(|h: &Hit| {
        if h.path == "/token" {
            return Some(Reply::json(
                r#"{"access_token":"tok2","refresh_token":"r2","expires_in":3600}"#,
            ));
        }
        let auth = h.headers.get("authorization").map(String::as_str);
        match auth {
            Some("Bearer tok2") => Some(Reply::json("{\"ok\":true}")),
            _ => Some(
                Reply::status(401).header("www-authenticate", "Bearer error=\"invalid_token\""),
            ),
        }
    }))
    .await
}

#[tokio::test]
async fn upstream_401_invalidates_and_retries_once() {
    let server = refusing_server().await;
    let s = setup(&server, true, vec![]).await;
    let resp = s
        .agent
        .post(s.url("/mcp"))
        .body("{\"id\":1}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), "{\"ok\":true}");
    assert_eq!(hits_on(&server, "/token").len(), 1);
    let up = hits_on(&server, "/mcp");
    assert_eq!(up.len(), 2);
    assert_eq!(up[0].headers["authorization"], "Bearer tok1");
    assert_eq!(up[1].headers["authorization"], "Bearer tok2");
    assert_eq!(up[1].body, "{\"id\":1}");
}

#[tokio::test]
async fn upstream_401_on_get_is_passed_on_without_www_authenticate() {
    let server = refusing_server().await;
    let s = setup(&server, true, vec![]).await;
    let resp = s.agent.get(s.url("/mcp")).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    assert!(resp.headers().get("www-authenticate").is_none());
    assert_eq!(hits_on(&server, "/mcp").len(), 1);
    assert!(hits_on(&server, "/token").is_empty());
    // The 401 invalidated the token: the next request refreshes first.
    let resp = s.agent.get(s.url("/mcp")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(hits_on(&server, "/token").len(), 1);
}

#[tokio::test]
async fn upstream_401_twice_is_passed_on_after_one_retry() {
    let server = FakeServer::start_with(Arc::new(|h: &Hit| {
        if h.path == "/token" {
            return Some(Reply::json(r#"{"access_token":"tok2","expires_in":3600}"#));
        }
        Some(Reply::status(401).header("www-authenticate", "Bearer"))
    }))
    .await;
    let s = setup(&server, true, vec![]).await;
    let resp = s.agent.post(s.url("/mcp")).body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 401);
    assert!(resp.headers().get("www-authenticate").is_none());
    assert_eq!(hits_on(&server, "/mcp").len(), 2);
    assert_eq!(hits_on(&server, "/token").len(), 1);
}

#[tokio::test]
async fn redirect_is_not_followed() {
    let server = FakeServer::start(vec![(
        "POST",
        "/mcp",
        Reply::status(302).header("location", "http://other.example/steal"),
    )])
    .await;
    let s = setup(&server, true, vec![]).await;
    let resp = s.agent.post(s.url("/mcp")).body("{}").send().await.unwrap();
    assert_eq!(resp.status(), 502);
    assert!(resp.headers().get("location").is_none());
    assert_eq!(
        resp.text().await.unwrap(),
        "The server redirected to another address"
    );
    assert_eq!(server.hits().len(), 1);
}

/// Reads the next body chunk, failing after [`LIMIT`].
async fn next_chunk(resp: &mut reqwest::Response) -> Option<String> {
    tokio::time::timeout(LIMIT, resp.chunk())
        .await
        .expect("no chunk arrived")
        .unwrap()
        .map(|b| String::from_utf8(b.to_vec()).unwrap())
}

#[tokio::test]
async fn sse_chunks_arrive_before_upstream_finishes() {
    let (reply, tx) = Reply {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        body: "event: message\ndata: {\"n\":1}\n\n".into(),
        chunks: None,
    }
    .streaming();
    let server = FakeServer::start(vec![("GET", "/mcp", reply)]).await;
    let s = setup(&server, true, vec![]).await;
    let mut resp = s
        .agent
        .get(s.url("/mcp"))
        .header("accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    // The upstream response is still open (`tx` is alive, and stays so
    // until this event is in), so the event can only arrive if the proxy
    // streams; a proxy that buffers never sends it. The bound only turns
    // such a hang into a failure: no wall-clock margin is tested.
    let mut got = String::new();
    tokio::time::timeout(Duration::from_secs(20), async {
        while !got.ends_with("\n\n") {
            got.push_str(&next_chunk(&mut resp).await.expect("stream ended"));
        }
    })
    .await
    .expect("the first event arrives while the upstream is still open");
    assert_eq!(got, "event: message\ndata: {\"n\":1}\n\n");
    // A second event, then the end.
    tx.send("data: two\n\n".into()).unwrap();
    let mut rest = String::new();
    while !rest.ends_with("\n\n") {
        rest.push_str(&next_chunk(&mut resp).await.expect("stream ended"));
    }
    assert_eq!(rest, "data: two\n\n");
    drop(tx);
    assert_eq!(next_chunk(&mut resp).await, None);
}

#[tokio::test]
async fn sse_endpoint_event_is_rewritten_to_route_path() {
    let (reply, tx) = Reply {
        status: 200,
        headers: vec![(
            "content-type".into(),
            "text/event-stream; charset=utf-8".into(),
        )],
        body: String::new(),
        chunks: None,
    }
    .streaming();
    let server = FakeServer::start(vec![("GET", "/sse", reply)]).await;
    let s = setup(&server, true, vec![]).await;
    let mut resp = s.agent.get(s.url("/sse")).send().await.unwrap();
    assert_eq!(resp.status(), 200);
    // The endpoint event split across chunks, absolute on the upstream origin.
    tx.send("event: endp".into()).unwrap();
    tx.send(format!("oint\r\ndata: {}mess", server.url))
        .unwrap();
    tx.send("ages?session_id=abc\r\n\r\n".into()).unwrap();
    let mut got = String::new();
    let want = format!(
        "event: endpoint\r\ndata: /r/{}/messages?session_id=abc\r\n\r\n",
        s.token
    );
    while got.len() < want.len() {
        got.push_str(&next_chunk(&mut resp).await.expect("stream ended"));
    }
    assert_eq!(got, want);
    // A relative endpoint and an ordinary event.
    tx.send("event: endpoint\ndata: /messages?session_id=x\n\nevent: message\ndata: {}\n\n".into())
        .unwrap();
    drop(tx);
    let rest = tokio::time::timeout(LIMIT, resp.text())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rest,
        format!(
            "event: endpoint\ndata: /r/{}/messages?session_id=x\n\nevent: message\ndata: {{}}\n\n",
            s.token
        )
    );
}

#[tokio::test]
async fn sse_endpoint_on_other_origin_ends_stream() {
    let (reply, tx) = Reply {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        body: "event: message\ndata: first\n\n".into(),
        chunks: None,
    }
    .streaming();
    let server = FakeServer::start(vec![("GET", "/sse", reply)]).await;
    let s = setup(&server, true, vec![]).await;
    let mut resp = s.agent.get(s.url("/sse")).send().await.unwrap();
    let mut got = String::new();
    while !got.ends_with("\n\n") {
        got.push_str(&next_chunk(&mut resp).await.expect("stream ended"));
    }
    assert_eq!(got, "event: message\ndata: first\n\n");
    // An ordinary event and the refused endpoint in one upstream write: the
    // ordinary one still arrives, then the body is aborted (an error, not a
    // clean end) and nothing after it is sent. `tx` stays alive, so the proxy
    // itself must end it.
    tx.send(
        "event: message\ndata: pre\n\nevent: endpoint\ndata: https://other.example/messages\n\nevent: message\ndata: after\n\n"
            .into(),
    )
    .unwrap();
    let mut got = String::new();
    while !got.ends_with("data: pre\n\n") {
        got.push_str(&next_chunk(&mut resp).await.expect("stream ended"));
    }
    assert_eq!(got, "event: message\ndata: pre\n\n");
    let end = tokio::time::timeout(LIMIT, resp.chunk())
        .await
        .expect("the stream was not ended");
    assert!(end.is_err(), "expected an aborted body, got {end:?}");
    drop(tx);
}

#[tokio::test]
async fn sse_endpoint_on_other_origin_in_its_own_write_aborts_after_earlier_events() {
    let (reply, tx) = Reply {
        status: 200,
        headers: vec![("content-type".into(), "text/event-stream".into())],
        body: String::new(),
        chunks: None,
    }
    .streaming();
    let server = FakeServer::start(vec![("GET", "/sse", reply)]).await;
    let s = setup(&server, true, vec![]).await;
    let mut resp = s.agent.get(s.url("/sse")).send().await.unwrap();
    // Two separate upstream writes, sent before the agent reads anything.
    tx.send("event: message\ndata: pre\n\n".into()).unwrap();
    tx.send("event: endpoint\ndata: https://other.example/messages\n\n".into())
        .unwrap();
    let mut got = String::new();
    while !got.ends_with("data: pre\n\n") {
        got.push_str(&next_chunk(&mut resp).await.expect("stream ended"));
    }
    assert_eq!(got, "event: message\ndata: pre\n\n");
    let end = tokio::time::timeout(LIMIT, resp.chunk())
        .await
        .expect("the stream was not ended");
    assert!(end.is_err(), "expected an aborted body, got {end:?}");
    drop(tx);
}

#[tokio::test]
async fn request_body_over_16_mib_is_413() {
    let server = FakeServer::start(vec![("POST", "/mcp", Reply::json("{}"))]).await;
    let s = setup(&server, true, vec![]).await;
    let resp = s
        .agent
        .post(s.url("/mcp"))
        .body(vec![b'a'; 16 * 1024 * 1024 + 1])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 413);
    assert!(server.hits().is_empty());
    // Exactly 16 MiB is fine.
    let resp = s
        .agent
        .post(s.url("/mcp"))
        .body(vec![b'a'; 16 * 1024 * 1024])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test]
async fn shutdown_stops_accepting() {
    let server = FakeServer::start(vec![("GET", "/mcp", Reply::json("{}"))]).await;
    let s = setup(&server, true, vec![]).await;
    let url = s.url("/mcp");
    assert_eq!(s.agent.get(&url).send().await.unwrap().status(), 200);
    let agent = s.agent.clone();
    tokio::time::timeout(LIMIT, s.proxy.shutdown())
        .await
        .expect("shutdown hung");
    let fresh = reqwest::Client::builder().no_proxy().build().unwrap();
    assert!(fresh.get(&url).send().await.is_err());
    drop(agent);
}

#[test]
fn rewrite_endpoint_cases() {
    let up = Url::parse("https://mcp.example:8443/v1/sse").unwrap();
    let p = "/r/abc";
    let ok = |d: &str| rewrite_endpoint(d, &up, p);
    assert_eq!(ok("/messages?s=1").unwrap(), "/r/abc/messages?s=1");
    assert_eq!(ok("messages").unwrap(), "/r/abc/v1/messages");
    assert_eq!(
        ok("https://mcp.example:8443/m?x=y#frag").unwrap(),
        "/r/abc/m?x=y"
    );
    assert_eq!(ok("https://MCP.example:8443/m").unwrap(), "/r/abc/m");
    assert!(ok("https://mcp.example/m").is_err(), "other port");
    assert!(ok("http://mcp.example:8443/m").is_err(), "other scheme");
    assert!(ok("https://other.example:8443/m").is_err(), "other host");
    assert!(ok("//other.example/m").is_err(), "scheme-relative");
    assert!(ok("javascript:alert(1)").is_err());
}

#[test]
fn route_map_finds_only_exact_tokens() {
    let routes = RouteMap::default();
    let t = new_route_token();
    assert_eq!(t.len(), 64);
    assert!(t
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
    assert_ne!(t, new_route_token());
    let route = Route {
        sandbox: "sb".into(),
        entry_id: "e".into(),
        upstream: Url::parse("https://mcp.example/mcp").unwrap(),
        headers: vec![],
    };
    routes.insert(t.clone(), route.clone());
    assert_eq!(routes.get(&t), Some(route));
    assert_eq!(routes.get(&t[..63]), None);
    assert_eq!(routes.get(&format!("{t}0")), None);
    assert_eq!(routes.get(&new_route_token()), None);
    routes.remove(&t);
    assert_eq!(routes.get(&t), None);
}

/// Reads from `conn` until it closes; the bytes read.
async fn read_to_close(conn: &mut TcpStream) -> Vec<u8> {
    let mut all = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let n = tokio::time::timeout(LIMIT, conn.read(&mut buf))
            .await
            .expect("the connection was not closed");
        match n {
            Ok(0) | Err(_) => return all,
            Ok(n) => all.extend_from_slice(&buf[..n]),
        }
    }
}

fn get_request(s: &Setup, path: &str) -> String {
    format!("GET /r/{}{path} HTTP/1.1\r\nhost: proxy\r\n\r\n", s.token)
}

#[tokio::test]
async fn idle_connection_is_closed() {
    let server = FakeServer::start(vec![("GET", "/mcp", Reply::json("{}"))]).await;
    let limits = ProxyLimits {
        // Short, so the test is quick; long enough that a request head
        // written right after connecting is always in before it.
        header_read_timeout: Duration::from_millis(500),
        ..ProxyLimits::default()
    };
    let s = setup_with(&server, true, vec![], limits).await;
    // Nothing sent at all.
    let mut idle = TcpStream::connect(s.proxy.local_addr()).await.unwrap();
    read_to_close(&mut idle).await;
    // Idle after one keep-alive request.
    let mut conn = TcpStream::connect(s.proxy.local_addr()).await.unwrap();
    conn.write_all(get_request(&s, "/mcp").as_bytes())
        .await
        .unwrap();
    let got = String::from_utf8(read_to_close(&mut conn).await).unwrap();
    assert!(got.starts_with("HTTP/1.1 200"), "{got}");
    assert!(got.ends_with("{}"), "{got}");
    // A half-sent request head.
    let mut slow = TcpStream::connect(s.proxy.local_addr()).await.unwrap();
    slow.write_all(b"GET /r/").await.unwrap();
    read_to_close(&mut slow).await;
}

#[tokio::test]
async fn connection_cap_is_enforced() {
    let server = FakeServer::start(vec![("GET", "/mcp", Reply::json("{}"))]).await;
    let limits = ProxyLimits {
        max_connections: 2,
        ..ProxyLimits::default()
    };
    let s = setup_with(&server, true, vec![], limits).await;
    let addr = s.proxy.local_addr();
    let mut c1 = TcpStream::connect(addr).await.unwrap();
    let _c2 = TcpStream::connect(addr).await.unwrap();
    // Over the cap: accepted and closed at once, nothing answered.
    let mut c3 = TcpStream::connect(addr).await.unwrap();
    let _ = c3.write_all(get_request(&s, "/mcp").as_bytes()).await;
    assert!(read_to_close(&mut c3).await.is_empty());
    assert!(server.hits().is_empty());
    // The connections within the cap still work.
    c1.write_all(get_request(&s, "/mcp").as_bytes())
        .await
        .unwrap();
    let mut buf = Vec::new();
    while !buf.ends_with(b"{}") {
        let mut b = [0u8; 1024];
        let n = tokio::time::timeout(LIMIT, c1.read(&mut b))
            .await
            .unwrap()
            .unwrap();
        assert!(n > 0, "closed");
        buf.extend_from_slice(&b[..n]);
    }
    assert!(buf.starts_with(b"HTTP/1.1 200"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn held_bodies_over_the_budget_are_503() {
    let gate = Gate::new();
    let g = gate.clone();
    let server = FakeServer::start_with(Arc::new(move |h: &Hit| {
        if h.path == "/mcp/slow" {
            g.pass();
        }
        Some(Reply::json("{}"))
    }))
    .await;
    let limits = ProxyLimits {
        max_held_bytes: 1000,
        ..ProxyLimits::default()
    };
    let s = setup_with(&server, true, vec![], limits).await;
    let (agent, url) = (s.agent.clone(), s.url("/mcp/slow"));
    let first = tokio::spawn(async move { agent.post(url).body(vec![b'a'; 600]).send().await });
    gate.arrived().await;
    // The first body is still held while its request is in flight.
    let resp = s
        .agent
        .post(s.url("/mcp"))
        .body(vec![b'b'; 600])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 503);
    gate.release();
    assert_eq!(first.await.unwrap().unwrap().status(), 200);
    // Released once that request finished.
    let resp = s
        .agent
        .post(s.url("/mcp"))
        .body(vec![b'b'; 600])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn concurrent_401s_refresh_once() {
    let server = refusing_server().await;
    let s = setup(&server, true, vec![]).await;
    let tasks: Vec<_> = (0..8)
        .map(|i| {
            let (agent, url) = (s.agent.clone(), s.url("/mcp"));
            tokio::spawn(
                async move { agent.post(url).body(format!("{{\"id\":{i}}}")).send().await },
            )
        })
        .collect();
    for t in tasks {
        assert_eq!(t.await.unwrap().unwrap().status(), 200);
    }
    assert_eq!(hits_on(&server, "/token").len(), 1);
}

#[tokio::test]
async fn repeated_401s_do_not_refresh_more_than_once_per_window() {
    // Refuses every token.
    let server = FakeServer::start_with(Arc::new(|h: &Hit| {
        if h.path == "/token" {
            return Some(Reply::json(r#"{"access_token":"tok2","expires_in":3600}"#));
        }
        Some(Reply::status(401))
    }))
    .await;
    let s = setup(&server, true, vec![]).await;
    for _ in 0..5 {
        let resp = s.agent.post(s.url("/mcp")).body("{}").send().await.unwrap();
        assert_eq!(resp.status(), 401);
        let resp = s.agent.get(s.url("/mcp")).send().await.unwrap();
        assert_eq!(resp.status(), 401);
    }
    assert_eq!(hits_on(&server, "/token").len(), 1);
    // The first POST was retried once; nothing else was.
    assert_eq!(hits_on(&server, "/mcp").len(), 11);
}

#[tokio::test]
async fn keeper_error_text_is_not_sent_to_the_agent() {
    // The refresh fails with a server error: the keeper's state is `Error`.
    let server = FakeServer::start_with(Arc::new(|h: &Hit| {
        if h.path == "/token" {
            return Some(Reply::status(500).header("x-detail", "internal"));
        }
        Some(Reply::status(401))
    }))
    .await;
    let s = setup(&server, true, vec![]).await;
    // A GET 401 forces a refresh; the next request's refresh fails.
    let resp = s.agent.get(s.url("/mcp")).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    let resp = s.agent.get(s.url("/mcp")).send().await.unwrap();
    assert_eq!(resp.status(), 401);
    assert!(resp.headers().get("www-authenticate").is_none());
    assert_eq!(
        resp.text().await.unwrap(),
        "The sign-in can't be used right now"
    );
}

/// A POST whose head promises `len` bytes but only `sent` arrive, then the
/// sender goes quiet; returns everything the proxy answered before closing.
async fn stalled_post(s: &Setup, len: usize, sent: usize) -> String {
    let mut conn = TcpStream::connect(s.proxy.local_addr()).await.unwrap();
    let head = format!(
        "POST /r/{}/mcp HTTP/1.1\r\nhost: proxy\r\ncontent-length: {len}\r\n\r\n",
        s.token
    );
    conn.write_all(head.as_bytes()).await.unwrap();
    conn.write_all(&vec![b'a'; sent]).await.unwrap();
    String::from_utf8(read_to_close(&mut conn).await).unwrap()
}

#[tokio::test]
async fn stalled_body_is_cut_off_and_bytes_released() {
    let server = FakeServer::start(vec![("POST", "/mcp", Reply::json("{}"))]).await;
    for (idle, total) in [
        // The idle timeout fires (no frame for 500 ms).
        (Duration::from_millis(500), Duration::from_secs(60)),
        // The total deadline fires (the follow-up 600-byte POST has the
        // same 1 s to arrive in, ample on a loaded CI runner).
        (Duration::from_secs(60), Duration::from_secs(1)),
    ] {
        let limits = ProxyLimits {
            max_held_bytes: 1000,
            body_idle_timeout: idle,
            body_read_timeout: total,
            ..ProxyLimits::default()
        };
        let s = setup_with(&server, true, vec![], limits).await;
        let answer = stalled_post(&s, 1000, 600).await;
        assert!(answer.starts_with("HTTP/1.1 408"), "{answer}");
        // The stalled body's 600 bytes were released: another sandbox can
        // send 600 within the 1000-byte budget.
        let resp = s
            .agent
            .post(s.other_route(&server, "sb2", "/mcp"))
            .body(vec![b'b'; 600])
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
    assert!(server.hits().iter().all(|h| h.body.starts_with('b')));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_sandbox_cannot_take_the_whole_body_budget() {
    let gate = Gate::new();
    let g = gate.clone();
    let server = FakeServer::start_with(Arc::new(move |h: &Hit| {
        if h.path == "/mcp/slow" {
            g.pass();
        }
        Some(Reply::json("{}"))
    }))
    .await;
    let limits = ProxyLimits {
        max_held_bytes: 10_000,
        per_sandbox_held_bytes: 1000,
        ..ProxyLimits::default()
    };
    let s = setup_with(&server, true, vec![], limits).await;
    // A second route of the same sandbox (`sb1`), e.g. another server.
    let same_sandbox = s.other_route(&server, "sb1", "/mcp");
    let (agent, url) = (s.agent.clone(), s.url("/mcp/slow"));
    let first = tokio::spawn(async move { agent.post(url).body(vec![b'a'; 600]).send().await });
    gate.arrived().await;
    // Over sb1's 1000-byte share, on either of its routes: refused.
    for url in [s.url("/mcp"), same_sandbox.clone()] {
        let resp = s
            .agent
            .post(url)
            .body(vec![b'a'; 600])
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 503);
    }
    // Another sandbox still has its own share.
    let resp = s
        .agent
        .post(s.other_route(&server, "sb2", "/mcp"))
        .body(vec![b'b'; 600])
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    gate.release();
    assert_eq!(first.await.unwrap().unwrap().status(), 200);
    // The share is back once that request finished, on both routes.
    for url in [s.url("/mcp"), same_sandbox] {
        let resp = s
            .agent
            .post(url)
            .body(vec![b'a'; 600])
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);
    }
}
