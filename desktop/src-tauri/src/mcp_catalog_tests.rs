use std::io::{BufRead, BufReader, Read, Write};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, Mutex};

use super::*;
use crate::keys::{MemoryStore, SecretStore};
use crate::mcp_store::{McpCheckResult, McpItem};

/// A request as the test server read it.
#[derive(Debug, Clone)]
pub(crate) struct Req {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: String,
}

impl Req {
    pub(crate) fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(name))
            .map(|(_, v)| v.as_str())
    }
}

/// What the handler answers: a whole response, or (SSE) an open stream fed
/// from a channel.
pub(crate) enum Resp {
    Full(u16, Vec<(String, String)>, String),
    Stream(Receiver<String>),
}

pub(crate) type Handler = Arc<dyn Fn(&Req) -> Resp + Send + Sync>;

fn read_req(stream: &mut std::net::TcpStream) -> Option<Req> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut line = String::new();
    reader.read_line(&mut line).ok()?;
    let mut parts = line.split_whitespace();
    let method = parts.next()?.to_string();
    let path = parts.next()?.to_string();
    let mut headers = Vec::new();
    loop {
        let mut h = String::new();
        reader.read_line(&mut h).ok()?;
        let h = h.trim_end();
        if h.is_empty() {
            break;
        }
        if let Some((k, v)) = h.split_once(':') {
            headers.push((k.trim().to_string(), v.trim().to_string()));
        }
    }
    let len: usize = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0u8; len];
    reader.read_exact(&mut body).ok()?;
    Some(Req {
        method,
        path,
        headers,
        body: String::from_utf8_lossy(&body).into_owned(),
    })
}

/// Serve `handler` on localhost; returns the base URL.
pub(crate) fn serve(handler: Handler) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let handler = handler.clone();
            std::thread::spawn(move || {
                let Some(req) = read_req(&mut stream) else {
                    return;
                };
                match handler(&req) {
                    Resp::Full(status, headers, body) => {
                        let mut head = format!(
                            "HTTP/1.1 {status} X\r\nContent-Length: {}\r\nConnection: close\r\n",
                            body.len()
                        );
                        for (k, v) in headers {
                            head.push_str(&format!("{k}: {v}\r\n"));
                        }
                        let _ = write!(stream, "{head}\r\n{body}");
                    }
                    Resp::Stream(rx) => {
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n"
                        );
                        let _ = stream.flush();
                        for chunk in rx {
                            if stream.write_all(chunk.as_bytes()).is_err() {
                                return;
                            }
                            let _ = stream.flush();
                        }
                    }
                }
            });
        }
    });
    base
}

pub(crate) fn json_resp(body: Value) -> Resp {
    Resp::Full(
        200,
        vec![("Content-Type".into(), "application/json".into())],
        body.to_string(),
    )
}

fn registry_page() -> Value {
    json!({
        "servers": [
            {"server": {
                "name": "io.github.acme/weather",
                "description": "Weather tools",
                "title": "Weather",
                "version": "1.2.0",
                "remotes": [{"type": "streamable-http", "url": "https://w.example/mcp",
                    "headers": [{"name": "Authorization", "isSecret": true, "isRequired": true,
                                 "description": "Bearer token"}]}],
                "packages": [{"registryType": "npm", "identifier": "@acme/weather",
                    "version": "1.2.0", "transport": {"type": "stdio"},
                    "environmentVariables": [{"name": "WEATHER_KEY", "isSecret": true, "isRequired": true},
                                             {"name": "UNITS", "default": "metric"}]}]
            }, "_meta": {"io.modelcontextprotocol.registry/official": {"isLatest": true}}},
            {"server": {
                "name": "io.github.acme/py.tool",
                "description": "A Python tool",
                "version": "0.3",
                "packages": [{"registryType": "pypi", "identifier": "acme-tool", "version": "0.3",
                    "transport": {"type": "stdio"},
                    "packageArguments": [{"type": "named", "name": "--root", "value": "/work"}]},
                    {"registryType": "oci", "identifier": "ghcr.io/acme/tool", "version": "0.3",
                    "transport": {"type": "stdio"}},
                    {"registryType": "mcpb", "identifier": "https://x/y.mcpb",
                    "transport": {"type": "stdio"}}]
            }},
            {"server": {"name": "io.github.acme/legacy", "description": "SSE only",
                "remotes": [{"type": "sse", "url": "https://l.example/sse"}]}}
        ],
        "metadata": {"nextCursor": null, "count": 3}
    })
}

fn registry(seen: Arc<Mutex<Vec<String>>>) -> String {
    serve(Arc::new(move |r: &Req| {
        seen.lock().unwrap().push(r.path.clone());
        if !r.path.starts_with("/v0.1/servers?") {
            return Resp::Full(404, vec![], String::new());
        }
        if r.path.contains("search=") {
            return json_resp(json!({"servers": [registry_page()["servers"][2]], "metadata": {}}));
        }
        json_resp(registry_page())
    }))
}

#[test]
fn registry_page_becomes_catalog_options() {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = registry(seen.clone());
    let (items, next) = fetch_page(&base, "official", "Official", None, 100).unwrap();
    assert_eq!(next, None);
    assert_eq!(items.len(), 3);
    assert!(seen.lock().unwrap()[0].contains("version=latest&limit=100"));

    let w = &items[0];
    assert_eq!(w.server, "io.github.acme/weather");
    assert_eq!(w.title, "Weather");
    assert_eq!(w.options.len(), 2);
    let remote = &w.options[0];
    assert_eq!(remote.label, "Remote");
    assert!(remote.needs_input);
    assert_eq!(remote.input.name, "weather");
    assert_eq!(remote.notes["Authorization"], "Bearer token");
    match &remote.input.transport {
        McpTransportInput::Http { url, headers } => {
            assert_eq!(url, "https://w.example/mcp");
            assert!(headers[0].secret);
            assert_eq!(headers[0].value, None);
        }
        other => panic!("{other:?}"),
    }
    match &w.options[1].input.transport {
        McpTransportInput::Stdio { command, args, env } => {
            assert_eq!(command, "npx");
            assert_eq!(
                args,
                &vec!["-y".to_string(), "@acme/weather@1.2.0".to_string()]
            );
            assert!(env[0].secret);
            assert_eq!(env[1].value.as_deref(), Some("metric"));
        }
        other => panic!("{other:?}"),
    }

    let py = &items[1];
    assert_eq!(py.options[0].input.name, "py-tool");
    assert_eq!(
        py.options.len(),
        2,
        "mcpb without a runtime hint is skipped"
    );
    match &py.options[0].input.transport {
        McpTransportInput::Stdio { command, args, .. } => {
            assert_eq!(command, "uvx");
            assert_eq!(args, &vec!["acme-tool==0.3", "--root", "/work"]);
        }
        other => panic!("{other:?}"),
    }
    match &py.options[1].input.transport {
        McpTransportInput::Stdio { command, args, .. } => {
            assert_eq!(command, "docker");
            assert_eq!(args.last().unwrap(), "ghcr.io/acme/tool:0.3");
        }
        other => panic!("{other:?}"),
    }
    assert!(!py.options[0].needs_input);
    assert_eq!(items[2].options[0].label, "Remote (SSE)");
}

#[test]
fn catalog_caches_the_first_page_and_searches_live() {
    let home = tempfile::tempdir().unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let base = registry(seen.clone());
    let rows = vec![SourceRow {
        id: "official".into(),
        name: "Official".into(),
        url: base.clone(),
        enabled: true,
        builtin: true,
    }];
    let installed = vec![McpEntry {
        id: "0123456789abcdef".into(),
        name: "weather".into(),
        source: McpSource::Catalog {
            catalog: "official".into(),
            server: "io.github.acme/weather".into(),
            version: None,
        },
        ..Default::default()
    }];
    let list = catalog(home.path(), &rows, &installed, "", false, 1_000);
    assert_eq!(list.items.len(), 3);
    assert!(!list.offline);
    assert_eq!(list.fetched_ms, 1_000);
    assert_eq!(
        list.items[0].installed_id.as_deref(),
        Some("0123456789abcdef")
    );
    // Fresh: no fetch.
    catalog(home.path(), &rows, &installed, "", false, 2_000);
    assert_eq!(seen.lock().unwrap().len(), 1);
    // A search asks the registry.
    let found = catalog(home.path(), &rows, &installed, "legacy", false, 2_000);
    assert_eq!(found.items.len(), 1);
    assert!(seen.lock().unwrap()[1].contains("search=legacy"));
    assert_eq!(
        catalog_entries(home.path(), &rows)[0].count,
        Some(3),
        "the Catalogs sheet counts the cached page"
    );
}

#[test]
fn unreachable_catalog_uses_the_cache_and_says_offline() {
    let home = tempfile::tempdir().unwrap();
    let base = registry(Arc::new(Mutex::new(Vec::new())));
    let mut rows = vec![SourceRow {
        id: "official".into(),
        name: "Official".into(),
        url: base,
        enabled: true,
        builtin: true,
    }];
    catalog(home.path(), &rows, &[], "", false, 1_000);
    rows[0].url = crate::commands::skills::tests::dead_url();
    let list = catalog(home.path(), &rows, &[], "", true, 2_000);
    assert!(list.offline);
    assert_eq!(list.items.len(), 3);
    assert_eq!(list.errors.len(), 1);
    // A search while offline filters the cached page.
    let list = catalog(home.path(), &rows, &[], "python", false, 2_000);
    assert_eq!(list.items.len(), 1);
    assert_eq!(list.items[0].server, "io.github.acme/py.tool");
    let entry = &catalog_entries(home.path(), &rows)[0];
    assert!(entry.last_error.is_some());
    // A switched-off catalog lists nothing.
    rows[0].enabled = false;
    assert!(catalog(home.path(), &rows, &[], "", false, 3_000)
        .items
        .is_empty());
}

#[test]
fn not_a_registry_is_an_error() {
    let base = serve(Arc::new(|_r: &Req| json_resp(json!(["not", "a", "page"]))));
    let e = fetch_page(&base, "x", "X", None, 1).unwrap_err();
    assert!(e.contains("MCP registry list"), "{e}");
    let base = serve(Arc::new(|_r: &Req| Resp::Full(500, vec![], String::new())));
    assert!(fetch_page(&base, "x", "X", None, 1)
        .unwrap_err()
        .contains("HTTP 500"));
    assert_eq!(
        servers_url("https://r.example/"),
        "https://r.example/v0.1/servers"
    );
    assert_eq!(
        servers_url("https://r.example/v0/servers"),
        "https://r.example/v0/servers"
    );
}

#[test]
fn store_names_from_registry_names() {
    assert_eq!(store_name("io.github.x/weather"), "weather");
    assert_eq!(store_name("io.github.x/my.server"), "my-server");
    assert_eq!(store_name("x/_hidden"), "hidden");
    assert_eq!(store_name("x/..."), "server");
}

#[test]
fn import_reads_each_tool_format() {
    let dir = tempfile::tempdir().unwrap();
    let claude = dir.path().join("claude_desktop_config.json");
    std::fs::write(
        &claude,
        r#"{"mcpServers": {
            "github": {"command": "npx", "args": ["-y", "@x/gh"], "env": {"GITHUB_TOKEN": "ghp_1", "LOG": "1"}},
            "linear": {"type": "http", "url": "https://mcp.linear.app/mcp", "headers": {"Authorization": "Bearer z"}},
            "old": {"type": "sse", "url": "https://o.example/sse"},
            "bad name": {"command": "x"},
            "empty": {}
        }}"#,
    )
    .unwrap();
    let store = vec![McpEntry {
        id: "0123456789abcdef".into(),
        name: "old".into(),
        ..Default::default()
    }];
    let found = import_scan(&claude, &store).unwrap();
    let by = |n: &str| found.iter().find(|c| c.input.name == n).unwrap();
    assert_eq!(found.len(), 5);
    let gh = by("github");
    assert_eq!(gh.error, None);
    match &gh.input.transport {
        McpTransportInput::Stdio { env, .. } => {
            assert!(env.iter().find(|i| i.key == "GITHUB_TOKEN").unwrap().secret);
            assert!(!env.iter().find(|i| i.key == "LOG").unwrap().secret);
        }
        other => panic!("{other:?}"),
    }
    match &by("linear").input.transport {
        McpTransportInput::Http { headers, .. } => assert!(headers[0].secret),
        other => panic!("{other:?}"),
    }
    assert_eq!(by("old").error.as_deref(), Some("Already installed: old"));
    assert!(by("bad name")
        .error
        .as_deref()
        .unwrap()
        .starts_with("Name:"));
    assert!(by("empty").error.as_deref().unwrap().contains("no command"));

    let codex = dir.path().join("config.toml");
    std::fs::write(
        &codex,
        "model = \"x\"\n[mcp_servers.fs]\ncommand = \"mcp-fs\"\nargs = [\"/w\"]\n[mcp_servers.remote]\nurl = \"https://r.example/mcp\"\nhttp_headers = { \"X-Key\" = \"k\" }\n",
    )
    .unwrap();
    let found = import_scan(&codex, &[]).unwrap();
    assert_eq!(found.len(), 2);
    assert!(found.iter().all(|c| c.error.is_none()), "{found:?}");

    let none = dir.path().join("none.json");
    std::fs::write(&none, "{}").unwrap();
    assert!(import_scan(&none, &[]).is_err());
    assert!(import_scan(&dir.path().join("missing.json"), &[]).is_err());
}

#[test]
fn import_locations_lists_files_that_exist() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir_all(home.path().join(".cursor")).unwrap();
    std::fs::write(home.path().join(".cursor/mcp.json"), "{}").unwrap();
    let project = tempfile::tempdir().unwrap();
    std::fs::write(project.path().join(".mcp.json"), "{}").unwrap();
    let got = import_locations(home.path(), None, Some(project.path()));
    let labels: Vec<&str> = got.iter().map(|l| l.label.as_str()).collect();
    assert_eq!(labels, vec!["Project .mcp.json", "Cursor"]);
    // The path is shown with one separator style (`\` only on Windows).
    let cursor = home.path().join(".cursor").join("mcp.json");
    assert_eq!(got[1].path, cursor.display().to_string());
    std::fs::create_dir_all(home.path().join(".codex")).unwrap();
    let codex = home.path().join(".codex").join("config.toml");
    std::fs::write(&codex, "").unwrap();
    let got = import_locations(home.path(), None, None);
    assert_eq!(got[1].path, codex.display().to_string());
    if cfg!(windows) {
        assert!(got.iter().all(|l| !l.path.contains('/')), "{got:?}");
    }
}

/// Windows: Claude Desktop's config under `%APPDATA%\Claude` (a folder with
/// spaces and non-ASCII characters here).
#[test]
fn import_locations_find_claude_desktop_under_app_data() {
    let home = tempfile::tempdir().unwrap();
    let app_data = home.path().join("AppData").join("Roaming é");
    std::fs::create_dir_all(app_data.join("Claude")).unwrap();
    let config = app_data.join("Claude").join("claude_desktop_config.json");
    std::fs::write(&config, "{}").unwrap();
    let got = import_locations(home.path(), Some(&app_data), None);
    assert_eq!(got.len(), 1);
    assert_eq!(got[0].label, "Claude Desktop");
    assert_eq!(got[0].path, config.display().to_string());
}

/// A Streamable HTTP MCP server: initialize (as an event stream), then
/// tools/list (as JSON), with a session id; 401 without the header.
fn http_server() -> (String, Arc<Mutex<Vec<Req>>>) {
    let seen: Arc<Mutex<Vec<Req>>> = Arc::new(Mutex::new(Vec::new()));
    let log = seen.clone();
    let base = serve(Arc::new(move |r: &Req| {
        log.lock().unwrap().push(r.clone());
        if r.header("Authorization") != Some("Bearer ok") {
            return Resp::Full(401, vec![], String::new());
        }
        let msg: Value = serde_json::from_str(&r.body).unwrap_or_default();
        match msg["method"].as_str() {
            Some("initialize") => Resp::Full(
                200,
                vec![
                    ("Content-Type".into(), "text/event-stream".into()),
                    ("Mcp-Session-Id".into(), "s1".into()),
                ],
                format!(
                    "event: message\ndata: {}\n\n",
                    json!({"jsonrpc": "2.0", "id": 1, "result": {
                        "protocolVersion": PROTOCOL_VERSION,
                        "serverInfo": {"name": "demo", "version": "2.0"}}})
                ),
            ),
            Some("tools/list") => json_resp(json!({"jsonrpc": "2.0", "id": 2,
                "result": {"tools": [{"name": "a"}, {"name": "b"}, {"name": "c"}]}})),
            _ => Resp::Full(202, vec![], String::new()),
        }
    }));
    (format!("{base}/mcp"), seen)
}

#[test]
fn test_connection_streamable_http() {
    let (url, seen) = http_server();
    let ok = test_remote(
        &url,
        false,
        &HashMap::from([("Authorization".to_string(), "Bearer ok".to_string())]),
    );
    assert!(ok.ok, "{ok:?}");
    assert_eq!(ok.server_name.as_deref(), Some("demo"));
    assert_eq!(ok.server_version.as_deref(), Some("2.0"));
    assert_eq!(ok.tools, Some(3));
    let reqs = seen.lock().unwrap();
    let list = reqs.iter().find(|r| r.body.contains("tools/list")).unwrap();
    assert_eq!(list.header("Mcp-Session-Id"), Some("s1"));
    drop(reqs);

    let denied = test_remote(&url, false, &HashMap::new());
    assert!(!denied.ok);
    assert!(denied.error.unwrap().contains("HTTP 401"));

    let dead = test_remote(
        &format!("{}/mcp", crate::commands::skills::tests::dead_url()),
        false,
        &HashMap::new(),
    );
    assert!(dead.error.unwrap().starts_with("Can't reach"));

    let not_mcp = serve(Arc::new(|_r: &Req| json_resp(json!({"hello": "world"}))));
    let r = test_remote(&not_mcp, false, &HashMap::new());
    assert!(r.error.unwrap().contains("not as an MCP server"));
}

#[test]
fn test_connection_sse() {
    let tx_slot: Arc<Mutex<Option<Sender<String>>>> = Arc::new(Mutex::new(None));
    let slot = tx_slot.clone();
    let base = serve(Arc::new(move |r: &Req| {
        if r.method == "GET" && r.path == "/sse" {
            let (tx, rx) = channel();
            tx.send("event: endpoint\ndata: /messages?session=1\n\n".into())
                .unwrap();
            *slot.lock().unwrap() = Some(tx);
            return Resp::Stream(rx);
        }
        let msg: Value = serde_json::from_str(&r.body).unwrap_or_default();
        let reply = match msg["method"].as_str() {
            Some("initialize") => Some(json!({"jsonrpc": "2.0", "id": 1,
                "result": {"serverInfo": {"name": "legacy", "version": "1"}}})),
            Some("tools/list") => Some(json!({"jsonrpc": "2.0", "id": 2,
                "result": {"tools": [{"name": "x"}]}})),
            _ => None,
        };
        if let (Some(reply), Some(tx)) = (reply, slot.lock().unwrap().as_ref()) {
            let _ = tx.send(format!("event: message\ndata: {reply}\n\n"));
        }
        Resp::Full(202, vec![], String::new())
    }));
    let r = test_remote(&format!("{base}/sse"), true, &HashMap::new());
    assert!(r.ok, "{r:?}");
    assert_eq!(r.server_name.as_deref(), Some("legacy"));
    assert_eq!(r.tools, Some(1));
    // Close the stream.
    tx_slot.lock().unwrap().take();
}

#[test]
fn test_target_uses_stored_secrets_and_refuses_local() {
    let store = MemoryStore::default();
    store
        .set(&mcp_store::secret_account("00000000000000aa"), "Bearer ok")
        .unwrap();
    let stored = McpEntry {
        id: "0000000000000001".into(),
        name: "r".into(),
        transport: McpTransportSetting::Http {
            url: "https://x.example".into(),
            headers: vec![McpItem {
                key: "Authorization".into(),
                secret_id: Some("00000000000000aa".into()),
                ..Default::default()
            }],
        },
        ..Default::default()
    };
    let input = McpInput {
        id: Some(stored.id.clone()),
        name: "r".into(),
        transport: McpTransportInput::Http {
            url: "https://x.example/mcp".into(),
            headers: vec![McpItemInput {
                key: "Authorization".into(),
                value: None,
                secret: true,
                ..Default::default()
            }],
        },
        ..Default::default()
    };
    let (url, sse, headers) = test_target(&input, Some(&stored), &store).unwrap();
    assert_eq!(url, "https://x.example/mcp");
    assert!(!sse);
    assert_eq!(headers["Authorization"], "Bearer ok");
    assert!(test_target(&input, None, &store)
        .unwrap_err()
        .contains("Type a value"));
    let local = McpInput {
        name: "l".into(),
        ..Default::default()
    };
    assert!(test_target(&local, None, &store)
        .unwrap_err()
        .contains("remote servers only"));
}

#[test]
fn optional_secrets_templates_and_url_variables() {
    let page = json!({"servers": [
        // context7: an optional secret header, an optional secret env var.
        {"server": {"name": "io.github.upstash/context7", "description": "Docs",
            "remotes": [{"type": "streamable-http", "url": "https://mcp.context7.com/mcp",
                "headers": [{"name": "Authorization", "isSecret": true,
                             "description": "API key for authentication."}]}],
            "packages": [{"registryType": "npm", "identifier": "@upstash/context7-mcp", "version": "4.9.9",
                "transport": {"type": "stdio"},
                "environmentVariables": [{"name": "CONTEXT7_API_KEY", "isSecret": true}]}]}},
        // A value template with a variable: Bearer {smithery_api_key}.
        {"server": {"name": "ai.smithery/x", "description": "X",
            "remotes": [{"type": "streamable-http", "url": "https://{host}/mcp",
                "variables": {"host": {"default": "server.smithery.ai"}},
                "headers": [{"name": "Authorization", "value": "Bearer {smithery_api_key}",
                    "description": "Bearer token"}]}]}},
        // A URL variable with no default: filled in by the user.
        {"server": {"name": "x/tenant", "description": "T",
            "remotes": [{"type": "streamable-http", "url": "https://{tenant}.example.com/mcp",
                "variables": {"tenant": {"description": "Your tenant", "isRequired": true}}}]}}
    ], "metadata": {}});
    let body = page.to_string();
    let base = serve(Arc::new(move |_r: &Req| {
        json_resp(serde_json::from_str(&body).unwrap())
    }));
    let (items, _) = fetch_page(&base, "official", "Official", None, 10).unwrap();

    let c7 = &items[0];
    assert!(!c7.options[0].needs_input, "an optional key needs no input");
    match &c7.options[0].input.transport {
        McpTransportInput::Http { headers, .. } => {
            assert!(headers[0].secret && !headers[0].required && headers[0].value.is_none());
        }
        other => panic!("{other:?}"),
    }
    assert!(!c7.options[1].needs_input);

    let sm = &items[1];
    let opt = &sm.options[0];
    assert!(opt.needs_input);
    match &opt.input.transport {
        McpTransportInput::Http { url, headers } => {
            assert_eq!(url, "https://server.smithery.ai/mcp");
            let h = &headers[0];
            assert!(h.secret, "a *_api_key placeholder is a secret");
            assert!(h.required);
            assert_eq!(h.value, None);
            assert_eq!(h.format.as_deref(), Some("Bearer {}"));
        }
        other => panic!("{other:?}"),
    }

    let t = &items[2].options[0];
    assert!(t.needs_input);
    assert_eq!(t.notes["{tenant}"], "Your tenant");

    // Added as the catalog gives them (the sheet's bulk add): context7
    // without its optional key; the smithery one is refused until typed.
    let dir = tempfile::tempdir().unwrap();
    let settings = crate::settings_store::SettingsStore::open(
        crate::settings_store::settings_file(dir.path()),
    );
    let store = MemoryStore::default();
    let saved = mcp_store::save(&settings, &store, c7.options[0].input.clone(), None).unwrap();
    assert!(saved.transport.items().is_empty());
    let mut local = c7.options[1].input.clone();
    local.name = "context7-local".into();
    let saved = mcp_store::save(&settings, &store, local, None).unwrap();
    assert!(saved.transport.items().is_empty());
    let err = mcp_store::save(&settings, &store, opt.input.clone(), None).unwrap_err();
    assert_eq!(err.message, "Type a value for Authorization");
}

#[test]
fn test_connection_tells_an_oauth_server() {
    // 401 with WWW-Authenticate: Bearer (MCP authorization).
    let bearer = serve(Arc::new(|_r: &Req| {
        Resp::Full(
            401,
            vec![(
                "WWW-Authenticate".into(),
                "Bearer resource_metadata=\"https://x/.well-known/oauth-protected-resource\""
                    .into(),
            )],
            String::new(),
        )
    }));
    let r = test_remote(&format!("{bearer}/mcp"), false, &HashMap::new());
    assert!(r.ok && r.oauth, "{r:?}");
    assert_eq!(r.error, None);
    // With an Authorization header sent, a 401 is refused credentials.
    let r = test_remote(
        &format!("{bearer}/mcp"),
        false,
        &HashMap::from([("Authorization".to_string(), "Bearer bad".to_string())]),
    );
    assert!(!r.ok && !r.oauth);
    assert!(r.error.unwrap().contains("HTTP 401"));
    // A bare 401 with protected-resource metadata at the origin.
    let meta = serve(Arc::new(|r: &Req| {
        if r.path.starts_with("/.well-known/oauth-protected-resource") {
            json_resp(json!({"resource": "x", "authorization_servers": ["https://auth.example"]}))
        } else {
            Resp::Full(401, vec![], String::new())
        }
    }));
    let r = test_remote(&format!("{meta}/mcp"), false, &HashMap::new());
    assert!(r.oauth, "{r:?}");
    // A bare 401 with no metadata: refused.
    let plain = serve(Arc::new(|_r: &Req| Resp::Full(401, vec![], String::new())));
    let r = test_remote(&format!("{plain}/mcp"), false, &HashMap::new());
    assert!(!r.oauth && !r.ok);
}

#[test]
fn test_connection_says_when_a_key_is_needed() {
    // 401/403 with no OAuth signs: the server wants a key or token.
    for status in [401u16, 403] {
        let plain = serve(Arc::new(move |_r: &Req| {
            Resp::Full(status, vec![], String::new())
        }));
        let r = test_remote(&format!("{plain}/mcp"), false, &HashMap::new());
        assert!(r.needs_key && !r.ok && !r.oauth, "{r:?}");
    }
    // An OAuth server does not need a key.
    let bearer = serve(Arc::new(|_r: &Req| {
        Resp::Full(
            401,
            vec![(
                "WWW-Authenticate".into(),
                "Bearer resource_metadata=\"https://x/m\"".into(),
            )],
            String::new(),
        )
    }));
    let r = test_remote(&format!("{bearer}/mcp"), false, &HashMap::new());
    assert!(r.oauth && !r.needs_key, "{r:?}");
    // Unreachable or 5xx: not a key.
    let broken = serve(Arc::new(|_r: &Req| Resp::Full(500, vec![], String::new())));
    let r = test_remote(&format!("{broken}/mcp"), false, &HashMap::new());
    assert!(!r.needs_key && !r.ok, "{r:?}");
}

#[test]
fn check_probe_sees_oauth_behind_a_refused_token() {
    // A check counts OAuth signs even when a token was sent (the token
    // was refused and the server signs in with OAuth).
    let bearer = serve(Arc::new(|_r: &Req| {
        Resp::Full(
            401,
            vec![(
                "WWW-Authenticate".into(),
                "Bearer resource_metadata=\"https://x/m\"".into(),
            )],
            String::new(),
        )
    }));
    let sent = HashMap::from([("Authorization".to_string(), "Bearer bad".to_string())]);
    let r = probe(&format!("{bearer}/mcp"), false, &sent, TEST_TIMEOUT, true);
    assert!(r.oauth, "{r:?}");
    assert_eq!(classify(&r), (McpCheckResult::Oauth, None));
    // A bare Bearer challenge with no metadata is a refused key.
    let bare = serve(Arc::new(|_r: &Req| {
        Resp::Full(
            401,
            vec![("WWW-Authenticate".into(), "Bearer".into())],
            String::new(),
        )
    }));
    let r = probe(&format!("{bare}/mcp"), false, &sent, TEST_TIMEOUT, true);
    assert_eq!(classify(&r).0, McpCheckResult::Key, "{r:?}");
}

#[test]
fn oauth_note_says_connect_once_in_the_app() {
    assert_eq!(
        OAUTH_NOTE,
        "Signs in with OAuth: connect it once in the app."
    );
}

#[test]
fn bare_bearer_without_a_sent_token_is_oauth() {
    // 2025-03-26 MCP auth: a bare Bearer challenge, no token sent.
    let bare = serve(Arc::new(|_r: &Req| {
        Resp::Full(
            401,
            vec![("WWW-Authenticate".into(), "Bearer".into())],
            String::new(),
        )
    }));
    let r = probe(
        &format!("{bare}/mcp"),
        false,
        &HashMap::new(),
        TEST_TIMEOUT,
        true,
    );
    assert_eq!(classify(&r).0, McpCheckResult::Oauth, "{r:?}");
    // A bare 401 whose origin publishes authorization-server metadata.
    let meta = serve(Arc::new(|r: &Req| {
        if r.path == "/.well-known/oauth-authorization-server" {
            json_resp(
                json!({"issuer": "https://a", "authorization_endpoint": "https://a/authorize",
                "token_endpoint": "https://a/token"}),
            )
        } else {
            Resp::Full(401, vec![], String::new())
        }
    }));
    let r = probe(
        &format!("{meta}/mcp"),
        false,
        &HashMap::new(),
        TEST_TIMEOUT,
        true,
    );
    assert_eq!(classify(&r).0, McpCheckResult::Oauth, "{r:?}");
    assert!(test_remote(&format!("{meta}/mcp"), false, &HashMap::new()).oauth);
}
