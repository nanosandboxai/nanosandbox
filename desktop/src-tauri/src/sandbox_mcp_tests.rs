use super::*;
use crate::keys::MemoryStore;
use crate::mcp_store::{McpItem, McpSource, McpTransportSetting};

/// The file is the owner's alone: mode 0600 on Unix; on Windows (no modes,
/// the profile's ACL) it exists.
fn assert_private(path: &std::path::Path, what: &str) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600, "{what}");
    }
    #[cfg(windows)]
    assert!(path.is_file(), "{what}");
}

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
        None,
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
    assert_private(&e.dir.join("state/.claude/.claude.json"), "0600");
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

    #[cfg(unix)]
    {
        let e = env();
        std::fs::create_dir_all(e.dir.join("state/.claude")).unwrap();
        std::os::unix::fs::symlink("/etc/hosts", e.dir.join("state/.claude/.claude.json")).unwrap();
        let err = apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap_err();
        assert!(
            err.message.contains("not a regular file"),
            "{}",
            err.message
        );
    }
    // Windows: a junction (a folder link) or a file symlink there.
    #[cfg(windows)]
    {
        let e = env();
        let file = e.dir.join("state/.claude/.claude.json");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let outside = e.home.join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        crate::test_links::junction(&outside, &file);
        let err = apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap_err();
        assert!(
            err.message.contains("not a regular file"),
            "{}",
            err.message
        );
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        std::fs::remove_dir(&file).unwrap();
        let secret = e.home.join("secret.json");
        std::fs::write(&secret, "{}").unwrap();
        if crate::test_links::file_link(&secret, &file) {
            let err = apply_as(&e, AgentType::Claude, &picks(&[]), false).unwrap_err();
            assert!(
                err.message.contains("not a regular file"),
                "{}",
                err.message
            );
            assert_eq!(std::fs::read_to_string(&secret).unwrap(), "{}");
        }
    }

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
        None,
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
    let rec = prepare_create(
        &entries(),
        &picks(&[ID_GH, ID_SSE]),
        &store(),
        "sb",
        None,
        &mut config,
    )
    .unwrap();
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
    let err =
        prepare_create(&entries(), &picks(&[]), &store(), "sb", None, &mut config).unwrap_err();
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
    let rec = prepare_create(&entries(), &none, &store(), "sb", None, &mut config).unwrap();
    assert!(config.resolved_agent.is_none());
    assert!(rec.written.is_empty());
}

#[test]
fn record_created_makes_the_file_private() {
    let e = env();
    put(&e, ".claude/.claude.json", "{}");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(
            e.dir.join("state/.claude/.claude.json"),
            std::fs::Permissions::from_mode(0o644),
        )
        .unwrap();
    }
    let mut config = sandbox::AgentSandboxConfig::default();
    let rec = prepare_create(
        &entries(),
        &picks(&[ID_GH]),
        &store(),
        "sb",
        None,
        &mut config,
    )
    .unwrap();
    record_created(&e.home, &e.dir, "sb", rec, 5).unwrap();
    assert_private(&e.dir.join("state/.claude/.claude.json"), "0600");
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
fn a_sandbox_the_app_did_not_create_is_adopted_with_defaults_excluded() {
    let e = env();
    let mut list = entries();
    list[0].default = true;
    let yml = vec![YmlServer {
        name: "fs".into(),
        ..Default::default()
    }];
    let v = view(
        &e.home,
        &e.dir,
        "cli",
        &list,
        false,
        Some(AgentType::Claude),
        yml.clone(),
        false,
    )
    .unwrap();
    assert!(v.managed, "its servers can be managed");
    assert!(
        v.effective.is_empty(),
        "the default is excluded, nothing staged"
    );
    assert_eq!(v.pending_changes, 0);
    assert_eq!(v.yml, yml);
    assert!(
        load(&e.home, "cli").unwrap().is_none(),
        "nothing written by a view"
    );
    let rec = adopt(&list, AgentType::Claude, &yml).unwrap();
    let defaults: Vec<String> = list
        .iter()
        .filter(|e| e.default)
        .map(|e| e.id.clone())
        .collect();
    assert_eq!(rec.picks.excluded, defaults);
    assert_eq!(rec.agent_type, Some(AgentType::Claude));
    // An agent with no MCP servers stays as it is.
    assert!(adopt(&list, AgentType::Aider, &yml).is_none());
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
    forget(&e.home, "a", None).unwrap();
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
        let rec = prepare_create(
            &entries(),
            &picks(&[ID_GH, ID_SSE]),
            &store(),
            "sb",
            None,
            &mut config,
        )
        .unwrap();
        let (plan, _) = nanosb_host::agent::deploy_plan_for(&config, &e.dir).unwrap();
        nanosb_host::agent::materialize_plan(&nanosb_host::starting::claim(&e.dir).unwrap(), &plan)
            .unwrap();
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
        assert_private(
            &e.dir.join("state").join(rel),
            &format!("{agent:?}: owner-only"),
        );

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
        let rec = prepare_create(
            &entries(),
            &picks(&[ID_GH]),
            &store(),
            "sb",
            None,
            &mut config,
        )
        .unwrap();
        assert!(rec.written.is_empty() && rec.file.is_none(), "{agent:?}");
        let err = apply_as(&e, agent, &picks(&[ID_GH]), false).unwrap_err();
        assert!(err.message.contains("can't use MCP servers"), "{agent:?}");
    }
}

// ── Signed-in servers through the app's proxy ─────────────────────────────

const ID_OAUTH: &str = "00000000000000b1";

/// A remote server that signs in through the app, with a header the proxy
/// adds (never the guest).
fn oauth_entry() -> McpEntry {
    McpEntry {
        id: ID_OAUTH.into(),
        name: "notion".into(),
        transport: McpTransportSetting::Http {
            url: "https://mcp.notion.com/v1/mcp?ws=1".into(),
            headers: vec![McpItem {
                key: "X-Team".into(),
                value: Some("core".into()),
                ..Default::default()
            }],
        },
        auth: crate::mcp_store::McpAuth::OAuth {
            client_id: None,
            client_secret_id: None,
            scopes: Vec::new(),
        },
        changed_ms: 1,
        ..Default::default()
    }
}

fn with_oauth() -> Vec<McpEntry> {
    let mut list = entries();
    list.push(oauth_entry());
    list
}

/// A running broker whose routes read `list`.
fn broker(e: &Env, list: Vec<McpEntry>) -> crate::mcp_broker::Broker {
    let settings =
        crate::settings_store::SettingsStore::open(crate::settings_store::settings_file(&e.home));
    let vault = std::sync::Arc::new(crate::vault::VaultStore::for_home(&e.home));
    let lookup: crate::mcp_broker::EntryLookup =
        std::sync::Arc::new(move |id: &str| list.iter().find(|x| x.id == id).cloned());
    tauri::async_runtime::block_on(crate::mcp_broker::Broker::start(
        &e.home, vault, &settings, lookup,
    ))
    .unwrap()
    .0
}

fn guest_prefix(b: &crate::mcp_broker::Broker) -> String {
    format!("http://192.168.127.254:{}/r/", b.port)
}

#[test]
fn oauth_entry_resolves_to_guest_url_without_headers() {
    let e = env();
    let b = broker(&e, with_oauth());
    let list = with_oauth();
    let p = picks(&[ID_OAUTH]);
    let out = resolve(&list, &p, &[], &store(), "sb", Some(&b)).unwrap();
    let (_, cfg) = out.iter().find(|(x, _)| x.id == ID_OAUTH).unwrap();
    let url = cfg.url.clone().unwrap();
    assert!(url.starts_with("http://192.168.127.254:"), "{url}");
    assert!(url.starts_with(&guest_prefix(&b)), "{url}");
    // The upstream path and query follow the token.
    assert!(url.ends_with("/v1/mcp?ws=1"), "{url}");
    assert!(cfg.headers.is_empty(), "{:?}", cfg.headers);
    assert_eq!(cfg.transport, McpTransport::Http);
    // The route is stable for the sandbox, and its own for another one.
    let again = resolve(&list, &p, &[], &store(), "sb", Some(&b)).unwrap();
    let (_, cfg2) = again.iter().find(|(x, _)| x.id == ID_OAUTH).unwrap();
    assert_eq!(cfg2.url.as_deref(), Some(url.as_str()));
    let other = resolve(&list, &p, &[], &store(), "other", Some(&b)).unwrap();
    let (_, cfg3) = other.iter().find(|(x, _)| x.id == ID_OAUTH).unwrap();
    assert_ne!(cfg3.url.as_deref(), Some(url.as_str()));
    assert_eq!(b.routes.sandboxes(), vec!["other", "sb"]);
    // Plain servers are unchanged next to it.
    let (_, lin) = out.iter().find(|(x, _)| x.id == ID_LIN).unwrap();
    assert_eq!(lin.url.as_deref(), Some("https://mcp.linear.app/mcp"));
}

#[test]
fn oauth_entry_without_broker_is_refused_with_plain_message() {
    let list = with_oauth();
    let err = resolve(&list, &picks(&[ID_OAUTH]), &[], &store(), "sb", None).unwrap_err();
    assert_eq!(
        err.message,
        "MCP server notion signs in through the app, but the app's MCP sign-in proxy isn't running. Restart the app."
    );
    // The New sandbox sheet says the same before Create.
    assert_eq!(
        check_picks(&list, &picks(&[ID_OAUTH]), &store(), None).as_deref(),
        Some(err.message.as_str())
    );
    // Without it, nothing needs the proxy.
    assert!(resolve(&list, &picks(&[ID_GH]), &[], &store(), "sb", None).is_ok());
}

#[test]
fn header_entry_is_unchanged() {
    let e = env();
    let b = broker(&e, with_oauth());
    let list = entries();
    let p = picks(&[ID_GH, ID_SSE]);
    let with = resolve(&list, &p, &[], &store(), "sb", Some(&b)).unwrap();
    let without = resolve(&list, &p, &[], &store(), "sb", None).unwrap();
    let json = |v: &[(&McpEntry, McpServerConfig)]| {
        v.iter()
            .map(|(x, c)| (x.id.clone(), serde_json::to_value(c).unwrap()))
            .collect::<Vec<_>>()
    };
    assert_eq!(json(&with), json(&without));
    assert!(
        b.routes.sandboxes().is_empty(),
        "no route for a plain server"
    );
}

#[test]
fn check_picks_creates_no_route() {
    let e = env();
    let b = broker(&e, with_oauth());
    assert_eq!(
        check_picks(&with_oauth(), &picks(&[ID_OAUTH]), &store(), Some(&b)),
        None
    );
    assert!(b.routes.sandboxes().is_empty());
}

#[test]
fn forget_revokes_routes() {
    let e = env();
    let b = broker(&e, with_oauth());
    let list = with_oauth();
    let p = picks(&[ID_OAUTH]);
    resolve(&list, &p, &[], &store(), "a", Some(&b)).unwrap();
    resolve(&list, &p, &[], &store(), "b", Some(&b)).unwrap();
    save(&e.home, "a", &SandboxMcp::default()).unwrap();
    forget(&e.home, "a", Some(&b)).unwrap();
    assert_eq!(b.routes.sandboxes(), vec!["b"]);
    assert!(load(&e.home, "a").unwrap().is_none());
    // Without the proxy the file still goes (its routes lead nowhere once
    // the sandbox is gone).
    save(&e.home, "b", &SandboxMcp::default()).unwrap();
    forget(&e.home, "b", None).unwrap();
    assert!(load(&e.home, "b").unwrap().is_none());
}

#[test]
fn unpicking_on_apply_revokes_route() {
    let e = env();
    let list = with_oauth();
    let b = broker(&e, list.clone());
    let run = |p: &EntryPicks, sandbox: &str| {
        apply(
            &e.home,
            &e.dir,
            sandbox,
            &list,
            p,
            &store(),
            Some(&b),
            Some(AgentType::Claude),
            false,
            1,
        )
        .unwrap()
    };
    run(&picks(&[ID_OAUTH]), "sb");
    // Another sandbox's route to the same server is not touched.
    resolve(&list, &picks(&[ID_OAUTH]), &[], &store(), "other", Some(&b)).unwrap();
    let doc: serde_json::Value = serde_json::from_str(&read(&e, ".claude/.claude.json")).unwrap();
    let url = doc["mcpServers"]["notion"]["url"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(url.starts_with(&guest_prefix(&b)), "{url}");
    assert!(doc["mcpServers"]["notion"]
        .get("headers")
        .is_none_or(|h| h.as_object().is_none_or(|m| m.is_empty())));
    let token = url
        .trim_start_matches(&guest_prefix(&b))
        .split('/')
        .next()
        .unwrap()
        .to_string();
    use nanosb_mcp_broker::RouteTable;
    assert!(b.routes.get(&token).is_some());
    // Applying the same set again keeps the route (and the URL).
    run(&picks(&[ID_OAUTH]), "sb");
    assert!(b.routes.get(&token).is_some());
    // Unticked: its route goes, the other sandbox's stays.
    run(&picks(&[ID_GH]), "sb");
    assert!(b.routes.get(&token).is_none());
    assert_eq!(b.routes.sandboxes(), vec!["other"]);
    let doc: serde_json::Value = serde_json::from_str(&read(&e, ".claude/.claude.json")).unwrap();
    assert!(doc["mcpServers"].get("notion").is_none());
}

#[test]
fn switching_a_server_to_oauth_shows_as_a_change_to_apply() {
    let e = env();
    let mut list = entries();
    let mut plain = oauth_entry();
    plain.auth = crate::mcp_store::McpAuth::None;
    list.push(plain);
    apply(
        &e.home,
        &e.dir,
        "sb",
        &list,
        &picks(&[ID_OAUTH]),
        &store(),
        None,
        Some(AgentType::Claude),
        false,
        1,
    )
    .unwrap();
    let v = view(&e.home, &e.dir, "sb", &list, true, None, vec![], true).unwrap();
    assert_eq!(v.pending_changes, 0);
    // Same changed_ms: only the sign-in differs.
    let v = view(
        &e.home,
        &e.dir,
        "sb",
        &with_oauth(),
        true,
        None,
        vec![],
        true,
    )
    .unwrap();
    assert_eq!(v.pending_ids, vec![ID_OAUTH]);
}

/// Every agent that reads MCP servers, created with a signed-in server:
/// its generated file points at the proxy (no header, no upstream URL);
/// Codex's entry has no `http_headers`. SSE is skipped by Codex, Goose and
/// OpenCode as for any SSE server.
#[test]
fn every_agent_config_points_at_the_proxy() {
    use sandbox::AgentType::*;
    let mut sse = oauth_entry();
    sse.id = "00000000000000b2".into();
    sse.name = "sentry".into();
    sse.transport = McpTransportSetting::Sse {
        url: "https://mcp.sentry.dev/sse".into(),
        headers: vec![],
    };
    let mut list = entries();
    list.push(oauth_entry());
    list.push(sse.clone());
    for (agent, sse_ok) in [
        (Claude, true),
        (Cursor, true),
        (Gemini, true),
        (Crush, true),
        (Codex, false),
        (Goose, false),
        (Opencode, false),
    ] {
        let e = env();
        let b = broker(&e, list.clone());
        let mut config = sandbox::AgentSandboxConfig {
            agent_type: Some(agent),
            ..Default::default()
        };
        config.sandbox.name = "sb".into();
        let rec = prepare_create(
            &list,
            &picks(&[ID_OAUTH, &sse.id]),
            &store(),
            "sb",
            Some(&b),
            &mut config,
        )
        .unwrap();
        let (plan, _) = nanosb_host::agent::deploy_plan_for(&config, &e.dir).unwrap();
        nanosb_host::agent::materialize_plan(&nanosb_host::starting::claim(&e.dir).unwrap(), &plan)
            .unwrap();
        let rel = rec.file.clone().unwrap();
        let text = read(&e, &rel);
        let prefix = guest_prefix(&b);
        assert!(
            text.contains(&prefix) && text.contains("/v1/mcp?ws=1"),
            "{agent:?}: the guest URL:\n{text}"
        );
        assert!(
            !text.contains("mcp.notion.com"),
            "{agent:?}: never the upstream:\n{text}"
        );
        assert!(!text.contains("X-Team"), "{agent:?}: no header:\n{text}");
        assert_eq!(
            text.contains("/sse"),
            sse_ok,
            "{agent:?}: the SSE server:\n{text}"
        );
        assert!(!text.contains("mcp.sentry.dev"), "{agent:?}:\n{text}");
        if agent == Codex {
            let doc: toml_edit::DocumentMut = text.parse().unwrap();
            let notion = &doc["mcp_servers"]["notion"];
            assert!(
                notion["url"].as_str().unwrap().starts_with(&prefix),
                "{text}"
            );
            assert!(notion.get("http_headers").is_none(), "{text}");
        }
    }
}

fn oauth_sse() -> McpEntry {
    let mut sse = oauth_entry();
    sse.id = "00000000000000b2".into();
    sse.name = "sentry".into();
    sse.transport = McpTransportSetting::Sse {
        url: "https://mcp.sentry.dev/sse".into(),
        headers: vec![],
    };
    sse
}

/// A recreate whose set loses a signed-in server (a store default switched
/// off, the saved picks unchanged): the commands keep the routes the new
/// record names ([`routed`] + [`prune_routes`], as `record_mcp` does).
#[test]
fn recreate_that_drops_an_oauth_server_revokes_its_route() {
    let e = env();
    let mut list = with_oauth();
    list.iter_mut().find(|x| x.id == ID_OAUTH).unwrap().default = true;
    let b = broker(&e, list.clone());
    let mut config = sandbox::AgentSandboxConfig {
        agent_type: Some(AgentType::Claude),
        ..Default::default()
    };
    let rec = prepare_create(&list, &picks(&[]), &store(), "sb", Some(&b), &mut config).unwrap();
    prune_routes(Some(&b), "sb", &routed(&list, &rec));
    record_created(&e.home, &e.dir, "sb", rec, 1).unwrap();
    assert_eq!(b.routes.entries_of("sb"), vec![ID_OAUTH]);
    // The default is switched off; the recreate keeps the saved picks.
    list.iter_mut().find(|x| x.id == ID_OAUTH).unwrap().default = false;
    let saved = load(&e.home, "sb").unwrap().unwrap();
    let mut config = sandbox::AgentSandboxConfig {
        agent_type: Some(AgentType::Claude),
        ..Default::default()
    };
    let rec = prepare_recreate(&list, &saved, &store(), "sb", Some(&b), &mut config).unwrap();
    assert!(!rec.applied_hashes.contains_key(ID_OAUTH));
    prune_routes(Some(&b), "sb", &routed(&list, &rec));
    assert!(b.routes.entries_of("sb").is_empty());
}

#[test]
fn a_refused_create_or_apply_takes_back_its_new_routes() {
    let e = env();
    let list = with_oauth();
    let b = broker(&e, list.clone());
    // A create refused after its routes were made (no record yet).
    let mut config = sandbox::AgentSandboxConfig {
        agent_type: Some(AgentType::Claude),
        ..Default::default()
    };
    prepare_create(
        &list,
        &picks(&[ID_OAUTH]),
        &store(),
        "sb",
        Some(&b),
        &mut config,
    )
    .unwrap();
    assert_eq!(b.routes.entries_of("sb"), vec![ID_OAUTH]);
    prune_to_saved(&e.home, Some(&b), "sb", &list);
    assert!(b.routes.entries_of("sb").is_empty());

    // An Apply refused on a later server (its secret is missing): the
    // signed-in server's new route goes.
    let mut later = entries()[0].clone();
    later.id = "00000000000000c1".into();
    later.name = "gh2".into();
    let mut with_later = list.clone();
    with_later.push(later);
    let err = apply(
        &e.home,
        &e.dir,
        "sb",
        &with_later,
        &picks(&[ID_OAUTH, "00000000000000c1"]),
        &MemoryStore::default(),
        Some(&b),
        Some(AgentType::Claude),
        false,
        1,
    )
    .unwrap_err();
    assert!(err.message.contains("GITHUB_TOKEN"), "{}", err.message);
    assert!(b.routes.entries_of("sb").is_empty());

    // Applied, then an Apply refused at the merge: the applied route stays.
    let only = EntryPicks {
        picked: vec![ID_OAUTH.into()],
        excluded: vec![ID_LIN.into()],
    };
    apply(
        &e.home,
        &e.dir,
        "sb",
        &list,
        &only,
        &store(),
        Some(&b),
        Some(AgentType::Claude),
        false,
        1,
    )
    .unwrap();
    let mut doc: serde_json::Value =
        serde_json::from_str(&read(&e, ".claude/.claude.json")).unwrap();
    doc["mcpServers"]["linear"] = serde_json::json!({"command": "not-the-app"});
    put(&e, ".claude/.claude.json", &doc.to_string());
    let err = apply(
        &e.home,
        &e.dir,
        "sb",
        &list,
        &picks(&[ID_OAUTH]),
        &store(),
        Some(&b),
        Some(AgentType::Claude),
        false,
        2,
    )
    .unwrap_err();
    assert!(err.message.contains("did not add"), "{}", err.message);
    assert_eq!(b.routes.entries_of("sb"), vec![ID_OAUTH]);
}

#[test]
fn a_skipped_sse_server_keeps_no_route() {
    let mut list = with_oauth();
    list.push(oauth_sse());
    let only = EntryPicks {
        picked: vec![ID_OAUTH.into(), oauth_sse().id],
        excluded: vec![ID_LIN.into()],
    };
    for (agent, want) in [
        (AgentType::Codex, vec![ID_OAUTH.to_string()]),
        (AgentType::Goose, vec![ID_OAUTH.to_string()]),
        (AgentType::Opencode, vec![ID_OAUTH.to_string()]),
        (
            AgentType::Claude,
            vec![ID_OAUTH.to_string(), oauth_sse().id],
        ),
    ] {
        let e = env();
        let b = broker(&e, list.clone());
        let r = apply(
            &e.home,
            &e.dir,
            "sb",
            &list,
            &only,
            &store(),
            Some(&b),
            Some(agent),
            false,
            1,
        )
        .unwrap();
        assert_eq!(
            b.routes.entries_of("sb"),
            want,
            "{agent:?} ({:?})",
            r.skipped
        );
    }
}
