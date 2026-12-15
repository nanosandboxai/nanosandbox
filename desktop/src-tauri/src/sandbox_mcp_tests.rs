use super::*;
use crate::keys::MemoryStore;
use crate::mcp_store::{McpItem, McpSource, McpTransportSetting};
use std::os::unix::fs::PermissionsExt;

const ID_GH: &str = "0000000000000001";
const ID_LIN: &str = "0000000000000002";
const ID_SSE: &str = "0000000000000003";
const SECRET: &str = "00000000000000aa";

fn entries() -> Vec<McpEntry> {
    vec![
        McpEntry {
            id: ID_GH.into(),
            name: "gh".into(),
            transport: McpTransportSetting::Stdio {
                command: "npx".into(),
                args: vec!["-y".into(), "@x/gh".into()],
                env: vec![McpItem {
                    key: "GITHUB_TOKEN".into(),
                    secret_id: Some(SECRET.into()),
                    ..Default::default()
                }],
            },
            changed_ms: 1,
            ..Default::default()
        },
        McpEntry {
            id: ID_LIN.into(),
            name: "linear".into(),
            source: McpSource::Custom { from: None },
            transport: McpTransportSetting::Http {
                url: "https://mcp.linear.app/mcp".into(),
                headers: vec![],
            },
            default: true,
            changed_ms: 1,
            ..Default::default()
        },
        McpEntry {
            id: ID_SSE.into(),
            name: "old".into(),
            transport: McpTransportSetting::Sse {
                url: "https://x.example/sse".into(),
                headers: vec![],
            },
            changed_ms: 1,
            ..Default::default()
        },
    ]
}

fn store() -> MemoryStore {
    let s = MemoryStore::default();
    s.set(&mcp_store::secret_account(SECRET), "ghp_vault")
        .unwrap();
    s
}

fn picks(picked: &[&str]) -> EntryPicks {
    EntryPicks {
        picked: picked.iter().map(|s| s.to_string()).collect(),
        excluded: Vec::new(),
    }
}

struct Env {
    _tmp: tempfile::TempDir,
    home: PathBuf,
    dir: PathBuf,
}

fn env() -> Env {
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path().join("home");
    let dir = tmp.path().join("sb");
    std::fs::create_dir_all(dir.join("state")).unwrap();
    Env {
        _tmp: tmp,
        home,
        dir,
    }
}

fn put(e: &Env, rel: &str, text: &str) {
    let f = e.dir.join("state").join(rel);
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    std::fs::write(f, text).unwrap();
}

fn read(e: &Env, rel: &str) -> String {
    std::fs::read_to_string(e.dir.join("state").join(rel)).unwrap()
}

fn apply_as(
    e: &Env,
    agent: AgentType,
    p: &EntryPicks,
    running: bool,
) -> Result<McpApplyResult, ApiError> {
    apply(
        &e.home,
        &e.dir,
        "sb",
        &entries(),
        p,
        &store(),
        Some(agent),
        running,
        100,
    )
}

#[test]
fn claude_apply_merges_only_mcp_servers_and_keeps_agent_state() {
    let e = env();
    put(
        &e,
        ".claude/.claude.json",
        r#"{"numStartups": 7, "projects": {"/home/developer": {"hasTrustDialogAccepted": true}},
            "mcpServers": {"mine": {"command": "my-tool"}}}"#,
    );
    let r = apply_as(&e, AgentType::Claude, &picks(&[ID_GH]), true).unwrap();
    // gh picked, linear a default: both written.
    assert_eq!(r.servers, 2);
    assert!(r.running);
    let doc: serde_json::Value = serde_json::from_str(&read(&e, ".claude/.claude.json")).unwrap();
    assert_eq!(doc["numStartups"], 7);
    assert_eq!(doc["mcpServers"]["mine"]["command"], "my-tool");
    assert_eq!(doc["mcpServers"]["gh"]["env"]["GITHUB_TOKEN"], "ghp_vault");
    assert_eq!(
        doc["mcpServers"]["linear"]["url"],
        "https://mcp.linear.app/mcp"
    );
    let mode = std::fs::metadata(e.dir.join("state/.claude/.claude.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let rec = load(&e.home, "sb").unwrap().unwrap();
    assert_eq!(rec.written, vec!["gh", "linear"]);
    assert!(rec.restart_pending);
    assert_eq!(rec.file.as_deref(), Some(".claude/.claude.json"));

    // Untick everything: the app's servers go, the agent's own stays.
    let none = EntryPicks {
        picked: vec![],
        excluded: vec![ID_LIN.into()],
    };
    apply_as(&e, AgentType::Claude, &none, false).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&read(&e, ".claude/.claude.json")).unwrap();
    let servers = doc["mcpServers"].as_object().unwrap();
    assert_eq!(servers.keys().collect::<Vec<_>>(), vec!["mine"]);
    assert_eq!(doc["numStartups"], 7);
    assert!(!load(&e.home, "sb").unwrap().unwrap().restart_pending);
}

#[test]
fn json_agents_use_their_own_key() {
    for (agent, rel, key) in [
        (AgentType::Cursor, ".cursor/mcp.json", "mcpServers"),
        (AgentType::Gemini, ".gemini/settings.json", "mcpServers"),
        (AgentType::Opencode, ".config_opencode/opencode.json", "mcp"),
        (AgentType::Crush, ".config_crush/crush.json", "mcp"),
    ] {
        let e = env();
        put(&e, rel, r#"{"theme": "dark"}"#);
        apply_as(&e, agent, &picks(&[ID_GH]), false).unwrap();
        let doc: serde_json::Value = serde_json::from_str(&read(&e, rel)).unwrap();
        assert_eq!(doc["theme"], "dark", "{agent:?}");
        assert!(doc[key]["gh"].is_object(), "{agent:?}: {doc}");
        assert!(doc[key]["linear"].is_object(), "{agent:?}: {doc}");
    }
}

#[test]
fn codex_keeps_its_toml_and_skips_sse() {
    let e = env();
    put(
        &e,
        ".codex/config.toml",
        "# my notes\nmodel = \"gpt-5\"\n\n[projects.\"/home/developer\"]\ntrust_level = \"trusted\"\n\n[mcp_servers.mine]\ncommand = \"my-tool\"\n",
    );
    let r = apply_as(&e, AgentType::Codex, &picks(&[ID_GH, ID_SSE]), false).unwrap();
    assert_eq!(r.skipped, vec!["old"]);
    let text = read(&e, ".codex/config.toml");
    assert!(text.contains("# my notes"), "{text}");
    assert!(text.contains("model = \"gpt-5\""), "{text}");
    assert!(text.contains("[mcp_servers.mine]"), "{text}");
    assert!(text.contains("[mcp_servers.gh]"), "{text}");
    assert!(text.contains("[mcp_servers.linear]"), "{text}");
    assert!(!text.contains("[mcp_servers.old]"), "{text}");
    let doc: toml_edit::DocumentMut = text.parse().unwrap();
    assert_eq!(
        doc["mcp_servers"]["gh"]["env"]["GITHUB_TOKEN"].as_str(),
        Some("ghp_vault")
    );
    // Removing them again leaves the user's server.
    let none = EntryPicks {
        picked: vec![],
        excluded: vec![ID_LIN.into()],
    };
    apply_as(&e, AgentType::Codex, &none, false).unwrap();
    let text = read(&e, ".codex/config.toml");
    assert!(text.contains("[mcp_servers.mine]"), "{text}");
    assert!(!text.contains("[mcp_servers.gh]"), "{text}");
}

#[test]
fn goose_extensions_merge() {
    let e = env();
    put(
        &e,
        ".config_goose/config.yaml",
        "GOOSE_MODEL: x\nextensions:\n  developer:\n    name: developer\n    type: builtin\n    enabled: true\n",
    );
    apply_as(&e, AgentType::Goose, &picks(&[ID_GH]), false).unwrap();
    let doc: serde_yaml::Value =
        serde_yaml::from_str(&read(&e, ".config_goose/config.yaml")).unwrap();
    assert_eq!(doc["GOOSE_MODEL"].as_str(), Some("x"));
    assert_eq!(
        doc["extensions"]["developer"]["type"].as_str(),
        Some("builtin")
    );
    assert_eq!(doc["extensions"]["gh"]["cmd"].as_str(), Some("npx"));
    assert_eq!(
        doc["extensions"]["linear"]["type"].as_str(),
        Some("streamable_http")
    );
}

#[test]
fn missing_file_gets_the_generated_one() {
    let e = env();
    apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&read(&e, ".claude/.claude.json")).unwrap();
    assert!(doc["mcpServers"]["linear"].is_object());
    assert!(doc["projects"].is_object());
}

#[test]
fn refuses_a_server_the_app_did_not_write() {
    let e = env();
    put(
        &e,
        ".claude/.claude.json",
        r#"{"mcpServers": {"linear": {"command": "something-else"}}}"#,
    );
    let err = apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap_err();
    assert!(err.message.contains("did not add"), "{}", err.message);
    // Nothing changed.
    assert!(read(&e, ".claude/.claude.json").contains("something-else"));
    assert!(load(&e.home, "sb").unwrap().is_none());
}

#[test]
fn refuses_unreadable_file_link_and_unsupported_agent() {
    let e = env();
    put(&e, ".claude/.claude.json", "{ not json");
    let err = apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap_err();
    assert!(
        err.message.contains("can't be read as JSON"),
        "{}",
        err.message
    );

    let e = env();
    std::fs::create_dir_all(e.dir.join("state/.claude")).unwrap();
    std::os::unix::fs::symlink("/etc/hosts", e.dir.join("state/.claude/.claude.json")).unwrap();
    let err = apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap_err();
    assert!(
        err.message.contains("not a regular file"),
        "{}",
        err.message
    );

    let e = env();
    let err = apply_as(&e, AgentType::Aider, &picks(&[]), false).unwrap_err();
    assert!(
        err.message.contains("can't use MCP servers"),
        "{}",
        err.message
    );

    let e = env();
    let err = apply(
        &e.home,
        &e.dir,
        "sb",
        &entries(),
        &picks(&[]),
        &store(),
        None,
        false,
        1,
    )
    .unwrap_err();
    assert!(
        err.message.contains("can't tell which agent"),
        "{}",
        err.message
    );
}

#[test]
fn a_missing_secret_is_refused_before_anything_changes() {
    let e = env();
    let err = apply(
        &e.home,
        &e.dir,
        "sb",
        &entries(),
        &picks(&[ID_GH]),
        &MemoryStore::default(),
        Some(AgentType::Claude),
        false,
        1,
    )
    .unwrap_err();
    assert!(err.message.contains("GITHUB_TOKEN"), "{}", err.message);
    assert!(!e.dir.join("state/.claude/.claude.json").exists());
}

#[test]
fn prepare_create_adds_store_servers_and_refuses_a_yml_name() {
    let mut config = sandbox::AgentSandboxConfig {
        agent_type: Some(AgentType::Codex),
        ..Default::default()
    };
    config.mcp_servers.insert(
        "fs".into(),
        McpServerConfig {
            command: "mcp-fs".into(),
            ..Default::default()
        },
    );
    let rec = prepare_create(&entries(), &picks(&[ID_GH, ID_SSE]), &store(), &mut config).unwrap();
    let agent = config.resolved_agent.as_ref().unwrap();
    assert!(agent.mcp_servers.contains_key("fs"));
    assert_eq!(agent.mcp_servers["gh"].env["GITHUB_TOKEN"], "ghp_vault");
    // Codex skips sse: not listed as written.
    assert_eq!(rec.written, vec!["gh", "linear"]);
    assert_eq!(rec.file.as_deref(), Some(".codex/config.toml"));
    assert_eq!(rec.yml.len(), 1);
    assert_eq!(rec.yml[0].name, "fs");
    assert!(rec.applied_hashes.contains_key(ID_SSE));

    let mut config = sandbox::AgentSandboxConfig::default();
    config
        .mcp_servers
        .insert("linear".into(), McpServerConfig::default());
    let err = prepare_create(&entries(), &picks(&[]), &store(), &mut config).unwrap_err();
    assert!(
        err.message.contains("set by the sandbox's sandbox.yml"),
        "{}",
        err.message
    );

    // No store servers: the config is left as it was.
    let mut config = sandbox::AgentSandboxConfig::default();
    let none = EntryPicks {
        picked: vec![],
        excluded: vec![ID_LIN.into()],
    };
    let rec = prepare_create(&entries(), &none, &store(), &mut config).unwrap();
    assert!(config.resolved_agent.is_none());
    assert!(rec.written.is_empty());
}

#[test]
fn record_created_makes_the_file_private() {
    let e = env();
    put(&e, ".claude/.claude.json", "{}");
    std::fs::set_permissions(
        e.dir.join("state/.claude/.claude.json"),
        std::fs::Permissions::from_mode(0o644),
    )
    .unwrap();
    let mut config = sandbox::AgentSandboxConfig::default();
    let rec = prepare_create(&entries(), &picks(&[ID_GH]), &store(), &mut config).unwrap();
    record_created(&e.home, &e.dir, "sb", rec, 5).unwrap();
    let mode = std::fs::metadata(e.dir.join("state/.claude/.claude.json"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    let saved = load(&e.home, "sb").unwrap().unwrap();
    assert_eq!(saved.applied_ms, 5);
    assert_eq!(saved.picks, picks(&[ID_GH]));
}

#[test]
fn import_excludes_store_defaults_and_keeps_yml_rows() {
    let mut config = sandbox::AgentSandboxConfig {
        agent_type: Some(AgentType::Goose),
        ..Default::default()
    };
    config.mcp_servers.insert(
        "remote".into(),
        McpServerConfig {
            transport: McpTransport::Http,
            url: Some("https://r.example/mcp".into()),
            ..Default::default()
        },
    );
    let rec = prepare_import(&entries(), &config);
    assert_eq!(rec.picks.excluded, vec![ID_LIN.to_string()]);
    assert_eq!(rec.yml[0].name, "remote");
    assert!(rec.yml[0].remote);
    assert_eq!(rec.yml[0].summary, "https://r.example/mcp (http)");
    assert_eq!(rec.agent_type, Some(AgentType::Goose));
}

#[test]
fn view_counts_pending_and_marks_skipped_and_conflicts() {
    let e = env();
    let mut rec = SandboxMcp {
        agent_type: Some(AgentType::Opencode),
        yml: vec![YmlServer {
            name: "gh".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    rec.picks = picks(&[]);
    save(&e.home, "sb", &rec).unwrap();
    let v = view(&e.home, &e.dir, "sb", &entries(), true, None, vec![], true).unwrap();
    assert!(v.supported);
    assert_eq!(v.agent.as_deref(), Some("opencode"));
    assert_eq!(v.effective.len(), 1); // linear, a default
    assert_eq!(v.pending_ids, vec![ID_LIN]);
    assert_eq!(v.skipped_ids, vec![ID_SSE]);
    assert_eq!(v.conflict_ids, vec![ID_GH]);
    assert_eq!(v.yml.len(), 1);

    // Aider: not supported; unmanaged: no effective servers.
    let v = view(
        &e.home,
        &e.dir,
        "other",
        &entries(),
        false,
        Some(AgentType::Aider),
        vec![],
        false,
    )
    .unwrap();
    assert!(!v.supported);
    assert!(v.effective.is_empty());
}

#[test]
fn applied_then_changed_in_store_shows_pending() {
    let e = env();
    apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap();
    let v = view(&e.home, &e.dir, "sb", &entries(), true, None, vec![], true).unwrap();
    assert_eq!(v.pending_changes, 0);
    let mut changed = entries();
    changed[1].changed_ms = 2;
    let v = view(&e.home, &e.dir, "sb", &changed, true, None, vec![], true).unwrap();
    assert_eq!(v.pending_ids, vec![ID_LIN]);
}

#[test]
fn drop_usage_mark_started_forget() {
    let e = env();
    save(
        &e.home,
        "a",
        &SandboxMcp {
            picks: picks(&[ID_GH]),
            restart_pending: true,
            applied_ms: 50,
            ..Default::default()
        },
    )
    .unwrap();
    save(&e.home, "b", &SandboxMcp::default()).unwrap();
    assert_eq!(usage(&e.home, &entries(), ID_GH), vec!["a"]);
    // linear is a default: both use it.
    assert_eq!(usage(&e.home, &entries(), ID_LIN), vec!["a", "b"]);
    let d = drop_server(&e.home, ID_GH);
    assert_eq!(d.updated, vec!["a"]);
    assert!(usage(&e.home, &entries(), ID_GH).is_empty());
    assert!(!mark_started(&e.home, "a", 10).unwrap());
    assert!(mark_started(&e.home, "a", 60).unwrap());
    forget(&e.home, "a").unwrap();
    assert_eq!(sandboxes(&e.home), vec!["b"]);
    assert!(path(&e.home, "../x").is_err());
}

/// Final check across every agent: create (the real deploy plan writes the
/// agent's own file), then Apply twice on top (add a server, then remove
/// the store's), with a server the agent added itself in between. Each
/// agent's file must parse, carry the right section and key shape, keep
/// the agent's own server, and skip what the agent can't use.
#[test]
fn every_agent_create_then_apply_round_trip() {
    use sandbox::AgentType::*;
    // (agent, file under state/, how to read the server names, a foreign server to plant)
    type Names = fn(&str) -> Vec<String>;
    fn json_names(key: &'static str) -> impl Fn(&str) -> Vec<String> {
        move |t: &str| {
            let v: serde_json::Value = serde_json::from_str(t).expect("JSON parses");
            let mut n: Vec<String> = v
                .get(key)
                .and_then(|m| m.as_object())
                .map(|m| m.keys().cloned().collect())
                .unwrap_or_default();
            n.sort();
            n
        }
    }
    let toml_names: Names = |t| {
        let d: toml_edit::DocumentMut = t.parse().expect("TOML parses");
        let mut n: Vec<String> = d
            .get("mcp_servers")
            .and_then(|i| i.as_table())
            .map(|t| t.iter().map(|(k, _)| k.to_string()).collect())
            .unwrap_or_default();
        n.sort();
        n
    };
    let yaml_names: Names = |t| {
        let v: serde_yaml::Value = serde_yaml::from_str(t).expect("YAML parses");
        let mut n: Vec<String> = v
            .get("extensions")
            .and_then(|m| m.as_mapping())
            .map(|m| {
                m.keys()
                    .filter_map(|k| k.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();
        n.sort();
        n
    };
    type Case = (
        AgentType,
        &'static str,
        Box<dyn Fn(&str) -> Vec<String>>,
        bool,
    );
    let cases: Vec<Case> = vec![
        (
            Claude,
            ".claude/.claude.json",
            Box::new(json_names("mcpServers")),
            true,
        ),
        (
            Cursor,
            ".cursor/mcp.json",
            Box::new(json_names("mcpServers")),
            true,
        ),
        (
            Gemini,
            ".gemini/settings.json",
            Box::new(json_names("mcpServers")),
            true,
        ),
        (
            Opencode,
            ".config_opencode/opencode.json",
            Box::new(json_names("mcp")),
            false,
        ),
        (
            Crush,
            ".config_crush/crush.json",
            Box::new(json_names("mcp")),
            true,
        ),
        (Codex, ".codex/config.toml", Box::new(toml_names), false),
        (
            Goose,
            ".config_goose/config.yaml",
            Box::new(yaml_names),
            false,
        ),
    ];
    for (agent, rel, names, sse_ok) in cases {
        let e = env();
        // Create: gh picked, linear a default, the SSE server picked too.
        let mut config = sandbox::AgentSandboxConfig {
            agent_type: Some(agent),
            ..Default::default()
        };
        config.sandbox.name = "sb".into();
        let rec =
            prepare_create(&entries(), &picks(&[ID_GH, ID_SSE]), &store(), &mut config).unwrap();
        let (plan, _) = nanosb_host::agent::deploy_plan_for(&config, &e.dir).unwrap();
        nanosb_host::agent::materialize_plan(&e.dir, &plan).unwrap();
        record_created(&e.home, &e.dir, "sb", rec.clone(), 1).unwrap();
        assert_eq!(rec.file.as_deref(), Some(rel), "{agent:?}");
        let text = read(&e, rel);
        let mut want = vec!["gh", "linear"];
        if sse_ok {
            want.push("old");
        }
        want.sort();
        assert_eq!(names(&text), want, "{agent:?} after create:\n{text}");
        assert!(
            text.contains("ghp_vault"),
            "{agent:?}: the vault value is written"
        );
        let mode = std::fs::metadata(e.dir.join("state").join(rel))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600, "{agent:?}: owner-only");

        // The agent adds a server of its own (a JSON/TOML/YAML edit as it would).
        let path = e.dir.join("state").join(rel);
        let own = match agent {
            Codex => format!("{text}\n[mcp_servers.mine]\ncommand = \"mine\"\n"),
            Goose => text.replacen(
                "extensions:\n",
                "extensions:\n  mine:\n    name: mine\n    type: builtin\n",
                1,
            ),
            _ => {
                let key = if matches!(agent, Opencode | Crush) {
                    "mcp"
                } else {
                    "mcpServers"
                };
                let mut v: serde_json::Value = serde_json::from_str(&text).unwrap();
                v[key]["mine"] = serde_json::json!({"command": "mine"});
                serde_json::to_string_pretty(&v).unwrap()
            }
        };
        std::fs::write(&path, own).unwrap();

        // Apply: drop gh and the default, keep only the SSE server.
        let only_sse = EntryPicks {
            picked: vec![ID_SSE.into()],
            excluded: vec![ID_LIN.into()],
        };
        let r = apply(
            &e.home,
            &e.dir,
            "sb",
            &entries(),
            &only_sse,
            &store(),
            None,
            true,
            2,
        )
        .unwrap();
        let text = read(&e, rel);
        let mut want = vec!["mine"];
        if sse_ok {
            want.push("old");
        } else {
            assert_eq!(r.skipped, vec!["old"], "{agent:?} skips SSE");
        }
        want.sort();
        assert_eq!(names(&text), want, "{agent:?} after Apply:\n{text}");
        let rec = load(&e.home, "sb").unwrap().unwrap();
        assert!(rec.restart_pending, "{agent:?}");
        // Goose keeps its telemetry line; Codex its trust table.
        if agent == Goose {
            assert!(text.contains("GOOSE_TELEMETRY_ENABLED"), "{text}");
        }
        if agent == Codex {
            assert!(text.contains("trust_level"), "{text}");
        }
    }
    // Agents with no MCP: create writes nothing for them, Apply refuses.
    for agent in [Aider, OhMyOpenAgent, OhMyCodex, OhMyClaude] {
        let e = env();
        let mut config = sandbox::AgentSandboxConfig {
            agent_type: Some(agent),
            ..Default::default()
        };
        let rec = prepare_create(&entries(), &picks(&[ID_GH]), &store(), &mut config).unwrap();
        assert!(rec.written.is_empty() && rec.file.is_none(), "{agent:?}");
        let err = apply_as(&e, agent, &picks(&[ID_GH]), false).unwrap_err();
        assert!(err.message.contains("can't use MCP servers"), "{agent:?}");
    }
}
