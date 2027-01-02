use super::*;
use crate::keys::MemoryStore;
use crate::new_agent::{agent_env, recreate_request, EnvLayers};

const SECRET: &str = "sk-env-VALUE-never-shown-0123456789";

fn settings_in(dir: &Path) -> SettingsStore {
    SettingsStore::open(crate::settings_store::settings_file(dir))
}

/// Every file under `dir`, read as text.
fn files_text(dir: &Path) -> String {
    let mut out = String::new();
    for entry in walk(dir) {
        out.push_str(&std::fs::read_to_string(entry).unwrap_or_default());
    }
    out
}

fn walk(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                out.extend(walk(&p));
            } else {
                out.push(p);
            }
        }
    }
    out
}

// ── Names and values ──────────────────────────────────────────────────────

#[test]
fn names_follow_the_rule_and_reserved_names_are_refused() {
    for ok in ["A", "_", "my_var", "GITHUB_TOKEN", "a1", &"X".repeat(128)] {
        assert!(check_name(ok).is_ok(), "{ok}");
    }
    for bad in ["", "1A", "A-B", "A B", "Ä", "A=B", &"X".repeat(129)] {
        assert!(check_name(bad).is_err(), "{bad}");
    }
    for reserved in [
        "PATH",
        "HOME",
        "USER",
        "SHELL",
        "TERM",
        "LANG",
        "PWD",
        "TMPDIR",
        "LD_PRELOAD",
        "DYLD_INSERT_LIBRARIES",
        "NANOSB_HOME",
        "KRUN_INIT",
    ] {
        let err = check_name(reserved).unwrap_err();
        assert!(err.contains("reserved"), "{reserved}: {err}");
    }
}

#[test]
fn values_are_bounded_and_have_no_nul() {
    assert!(check_value("A", "").is_ok());
    assert!(check_value("A", &"v".repeat(VALUE_MAX)).is_ok());
    let long = check_value("A", &"v".repeat(VALUE_MAX + 1)).unwrap_err();
    assert!(long.contains("32 KiB"), "{long}");
    let nul = check_value("A", &format!("{SECRET}\0")).unwrap_err();
    assert!(!nul.contains(SECRET), "a message never shows the value");
}

// ── Parser ────────────────────────────────────────────────────────────────

#[test]
fn dotenv_parses_every_form() {
    let text = concat!(
        "# a comment\n",
        "\n",
        "PLAIN=value\n",
        "export EXPORTED=yes\n",
        "SPACED = around \n",
        "EMPTY=\n",
        "INLINE=abc # a comment\n",
        "HASH=a#b\n",
        "DOUBLE=\"two\\nlines \\\"q\\\" \\\\ \\t\" # trailing\n",
        "SINGLE='no \\n escapes $HOME'\n",
        "NOINTERP=$HOME/${USER_X}\n",
        "CRLF=windows\r\n",
        "  INDENTED=ok\n",
    );
    let p = parse_dotenv(text);
    assert!(p.skipped.is_empty(), "{:?}", p.skipped);
    let got: Vec<(&str, &str)> = p
        .vars
        .iter()
        .map(|(_, n, v)| (n.as_str(), v.as_str()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("PLAIN", "value"),
            ("EXPORTED", "yes"),
            ("SPACED", "around"),
            ("EMPTY", ""),
            ("INLINE", "abc"),
            ("HASH", "a#b"),
            ("DOUBLE", "two\nlines \"q\" \\ \t"),
            ("SINGLE", "no \\n escapes $HOME"),
            ("NOINTERP", "$HOME/${USER_X}"),
            ("CRLF", "windows"),
            ("INDENTED", "ok"),
        ]
    );
    assert_eq!(p.vars[0].0, 3, "1-based line numbers");
}

#[test]
fn dotenv_reports_skipped_lines_with_reasons() {
    let text = concat!(
        "no equals sign\n",
        "1BAD=x\n",
        "PATH=/usr/bin\n",
        "OPEN=\"never closed\n",
        "OPEN2='never closed\n",
        "AFTER=\"x\" junk\n",
        "TWICE=first\n",
        "TWICE=second\n",
        "exportNOSPACE=1\n",
    );
    let p = parse_dotenv(text);
    let reasons: Vec<(u32, &str)> = p
        .skipped
        .iter()
        .map(|s| (s.line, s.reason.as_str()))
        .collect();
    assert_eq!(reasons[0], (1, "no = sign"));
    assert!(
        reasons[1].1.contains("not a valid variable name"),
        "{reasons:?}"
    );
    assert!(reasons[2].1.contains("reserved"), "{reasons:?}");
    assert!(
        reasons[3].1.contains("double quote is not closed"),
        "{reasons:?}"
    );
    assert!(
        reasons[4].1.contains("single quote is not closed"),
        "{reasons:?}"
    );
    assert!(
        reasons[5].1.contains("after the closing quote"),
        "{reasons:?}"
    );
    assert_eq!(reasons[6], (7, "TWICE is set again on line 8"));
    assert_eq!(p.get("TWICE"), Some("second"));
    // `exportNOSPACE` is a name, not `export`.
    assert_eq!(p.get("exportNOSPACE"), Some("1"));
    assert_eq!(p.vars.len(), 2);
}

#[test]
fn dotenv_files_over_256_kib_are_refused() {
    let dir = tempfile::tempdir().unwrap();
    let small = dir.path().join("ok.env");
    std::fs::write(&small, format!("A={}\n", "v".repeat(1000))).unwrap();
    assert_eq!(read_dotenv(&small).unwrap().vars.len(), 1);
    let big = dir.path().join("big.env");
    std::fs::write(&big, "A=b\n".repeat(70_000)).unwrap();
    let err = read_dotenv(&big).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(err.message.contains("256 KiB"), "{}", err.message);
    let bin = dir.path().join("bin.env");
    std::fs::write(&bin, [0xff, 0xfe, b'=']).unwrap();
    assert!(read_dotenv(&bin).unwrap_err().message.contains("UTF-8"));
    assert_eq!(
        read_dotenv(&dir.path().join("gone.env")).unwrap_err().code,
        ApiErrorCode::NotFound
    );
    assert!(read_dotenv(dir.path()).is_err(), "a directory");
}

#[test]
fn preview_withholds_values_of_secret_looking_rows() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    add_entry(
        &settings,
        &store,
        StoreKind::Env,
        "REGION",
        "REGION",
        "us",
        false,
    );
    add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "GH_TOKEN",
        "GH_TOKEN",
        "t",
        false,
    );
    let p = parse_dotenv(&format!("API_KEY={SECRET}\nREGION=eu\nGH_TOKEN=t\n"));
    let s = settings.get();
    let pv = preview(Path::new("/x/.env"), &p, &s.env.entries, &s.secrets.entries);
    let json = serde_json::to_string(&pv).unwrap();
    assert!(
        !json.contains(SECRET),
        "a secret-looking value stays in Rust"
    );
    assert_eq!(pv.rows[0].value, None);
    assert_eq!(pv.rows[0].kind, StoreKind::Secret);
    assert!(pv.rows[0].exists.is_empty());
    assert_eq!(pv.rows[1].value.as_deref(), Some("eu"));
    assert_eq!(pv.rows[1].kind, StoreKind::Env);
    assert_eq!(pv.rows[1].exists, vec![StoreKind::Env]);
    assert_eq!(pv.rows[2].kind, StoreKind::Secret);
    assert_eq!(pv.rows[2].exists, vec![StoreKind::Secret]);
}

#[test]
fn import_routes_secret_names_and_respects_keep() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let host = add_entry(
        &settings,
        &store,
        StoreKind::Env,
        "HOST",
        "HOST",
        "old",
        false,
    );
    let elsewhere = tempfile::tempdir().unwrap();
    let file = elsewhere.path().join("a.env");
    std::fs::write(&file, format!("API_KEY={SECRET}\nHOST=h\n")).unwrap();
    let parsed = read_dotenv(&file).unwrap();
    let s = settings.get();
    let pv = preview(&file, &parsed, &s.env.entries, &s.secrets.entries);
    // HOST exists: *Keep* leaves it out of the picks.
    assert_eq!(pv.rows[1].exists, vec![StoreKind::Env]);
    let picks: Vec<EnvImportPick> = pv
        .rows
        .iter()
        .filter(|r| r.exists.is_empty())
        .map(|r| EnvImportPick {
            name: r.name.clone(),
            kind: r.kind,
        })
        .collect();
    assert_eq!(
        sb.import_entries(&settings, &store, &parsed, &picks)
            .unwrap(),
        1
    );
    let secrets = crate::entry_store::list(&settings, StoreKind::Secret);
    assert_eq!(secrets.len(), 1);
    assert_eq!(secrets[0].name, "API_KEY");
    assert_eq!(secrets[0].variable, "API_KEY");
    assert!(!secrets[0].default);
    assert_eq!(
        store
            .get(&secret_account(&secrets[0].id))
            .unwrap()
            .as_deref(),
        Some(SECRET)
    );
    assert_eq!(
        crate::entry_store::list(&settings, StoreKind::Env),
        vec![host.clone()],
        "HOST is kept as it was"
    );
    assert!(!files_text(dir.path()).contains(SECRET));

    // *Replace*: the entry keeps its id, Variable and Default.
    let replace = [EnvImportPick {
        name: "HOST".into(),
        kind: StoreKind::Env,
    }];
    sb.import_entries(&settings, &store, &parsed, &replace)
        .unwrap();
    let env = crate::entry_store::list(&settings, StoreKind::Env);
    assert_eq!(env.len(), 1);
    assert_eq!(env[0].id, host.id);
    assert_eq!(env[0].value.as_deref(), Some("h"));

    let gone = [EnvImportPick {
        name: "NOT_THERE".into(),
        kind: StoreKind::Env,
    }];
    let err = sb
        .import_entries(&settings, &store, &parsed, &gone)
        .unwrap_err();
    assert!(
        err.message.contains("no longer in the file"),
        "{}",
        err.message
    );
}

#[test]
fn settings_never_keep_a_secret_value_and_settings_set_cannot_change_vars() {
    use crate::settings_store::{from_value, generic_patch};
    let (s, notices) = from_value(&serde_json::json!({
        "env": { "vars": [
            { "name": "S", "value": SECRET, "secret": true },
            { "name": "PATH", "value": "x", "secret": false },
            "not an object",
            { "name": "OK", "value": "v", "secret": false },
        ]}
    }));
    assert_eq!(s.env.vars.len(), 2);
    assert_eq!(s.env.vars[0].value, None, "a secret's value is dropped");
    assert_eq!(notices.len(), 3, "{notices:?}");
    assert!(notices.iter().all(|n| !n.contains(SECRET)));
    let patch = serde_json::json!({ "env": { "vars": [] } });
    assert!(generic_patch(&s, &patch).is_err());
}

// ── Per sandbox ───────────────────────────────────────────────────────────

#[test]
fn sandbox_file_is_written_atomically_and_holds_ids_only() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let picks = EntryPicks {
        picked: vec!["0123456789abcdef".into()],
        excluded: vec!["fedcba9876543210".into()],
    };
    sb.set_picks("claude-1", picks.clone()).unwrap();
    let path = dir.path().join("sandbox-env/claude-1.json");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    assert!(path.is_file());
    assert_eq!(walk(dir.path()).len(), 1, "no temp file left behind");
    let file = sb.load("claude-1").unwrap();
    assert!(file.pending);
    assert_eq!(file.version, SANDBOX_ENV_VERSION);
    assert_eq!(file.picks, picks);
    for bad in ["", "..", "a/b", "a:b"] {
        assert!(sb.path(bad).is_err(), "{bad}");
    }
    // A file from a newer app is refused, not overwritten.
    std::fs::write(&path, br#"{"version": 3}"#).unwrap();
    assert_eq!(
        sb.set_picks("claude-1", EntryPicks::default())
            .unwrap_err()
            .code,
        ApiErrorCode::Conflict
    );
}

#[test]
fn created_sandbox_records_its_picks_and_is_forgotten_with_it() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().to_path_buf());
    let store = MemoryStore::default();
    // A file left by an earlier sandbox of the same name.
    sb.set_picks("box", picking(&["0000000000000001"])).unwrap();
    let req = NewAgentReq {
        agent: "claude".into(),
        model: Some("claude-opus-4".into()),
        env_file: Some("/tmp/x.env".into()),
        picks: picking(&["0000000000000002"]),
        ..NewAgentReq::default()
    };
    // Saved before this create started: an earlier sandbox's.
    sb.record_created(&store, "box", &req, &[], u64::MAX)
        .unwrap();
    let file = sb.load("box").unwrap();
    assert!(!file.pending);
    assert_eq!(file.picks, picking(&["0000000000000002"]));
    assert_eq!(file.applied_ms, u64::MAX);
    assert_eq!(file.env_file, Some(PathBuf::from("/tmp/x.env")));
    let stored = file.request.expect("request kept");
    assert_eq!(stored.picks, EntryPicks::default(), "picks live in `picks`");
    assert_eq!(stored.model.as_deref(), Some("claude-opus-4"));

    sb.set_picks("box", EntryPicks::default()).unwrap();
    assert!(sb.load("box").unwrap().pending);
    sb.mark_applied("box", u64::MAX).unwrap();
    assert!(!sb.load("box").unwrap().pending);

    sb.forget(&store, "box").unwrap();
    assert!(walk(dir.path()).is_empty(), "file deleted");
    sb.forget(&store, "box").unwrap();
    sb.mark_applied("box", 0).unwrap();
    assert!(walk(dir.path()).is_empty(), "nothing recreated");
}

#[test]
fn sandbox_view_shows_its_env_file() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let env_file = dir.path().join("own.env");
    std::fs::write(&env_file, format!("FROM_FILE={SECRET}\n")).unwrap();
    sb.set_env_file("box", Some(env_file.clone())).unwrap();
    let v = sb.view(&settings, &store, "box").unwrap();
    let json = serde_json::to_string(&v).unwrap();
    assert!(!json.contains(SECRET), "{json}");
    assert!(v.pending);
    assert_eq!(v.env_file, Some(env_file.display().to_string()));
    assert_eq!(v.env_file_error, None);
    std::fs::remove_file(&env_file).unwrap();
    let v = sb.view(&settings, &store, "box").unwrap();
    assert!(v.env_file_error.is_some());
    assert!(sb
        .set_env_file("box", Some(dir.path().join("missing.env")))
        .is_err());
}

// ── Precedence ────────────────────────────────────────────────────────────

#[test]
fn precedence_is_app_then_keys_then_env_file_then_sandbox_then_use_env() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("agent.env");
    std::fs::write(
        &file,
        "FROM_FILE=file\nSHARED=file\nANTHROPIC_API_KEY=file-key\n",
    )
    .unwrap();
    let host = |k: &str| match k {
        "ANTHROPIC_API_KEY" => Some("keychain-key".to_string()),
        "OPENAI_API_KEY" => Some("keychain-openai".to_string()),
        "PICKED" => Some("picked".to_string()),
        _ => None,
    };
    let req = NewAgentReq {
        agent: "claude".into(),
        env_file: Some(file),
        use_env: vec!["PICKED".into()],
        ..NewAgentReq::default()
    };
    let layers = EnvLayers {
        app: vec![
            ("ONLY_APP".into(), "app".into()),
            ("SHARED".into(), "app".into()),
            ("ANTHROPIC_API_KEY".into(), "app-key".into()),
            ("PICKED".into(), "app".into()),
        ],
        sandbox: vec![
            ("SHARED".into(), "sandbox".into()),
            ("PICKED".into(), "sandbox".into()),
        ],
        own: vec![],
    };
    let env = agent_env(&req, &host, &[], &layers).unwrap();
    let get = |k: &str| env.get(k).map(String::as_str);
    assert_eq!(get("ONLY_APP"), Some("app"), "app-wide reaches the sandbox");
    assert_eq!(get("FROM_FILE"), Some("file"));
    assert_eq!(
        get("ANTHROPIC_API_KEY"),
        Some("file-key"),
        "env file beats provider keys, which beat app-wide"
    );
    assert_eq!(
        get("SHARED"),
        Some("sandbox"),
        "own beats env file and app-wide"
    );
    assert_eq!(get("PICKED"), Some("picked"), "--use-env wins");

    let no_file = NewAgentReq {
        agent: "claude".into(),
        ..NewAgentReq::default()
    };
    let env = agent_env(&no_file, &host, &[], &layers).unwrap();
    assert_eq!(
        env.get("ANTHROPIC_API_KEY").map(String::as_str),
        Some("keychain-key"),
        "provider keys beat app-wide"
    );
}

#[test]
fn prepare_puts_every_layer_into_the_config() {
    let req = NewAgentReq {
        agent: "claude".into(),
        ..NewAgentReq::default()
    };
    let layers = EnvLayers {
        app: vec![("APP".into(), "a".into())],
        sandbox: vec![("OWN".into(), "o".into())],
        own: vec![("OWN".into(), "only here".into())],
    };
    let p = crate::new_agent::prepare(&req, &|_| None, &[], false, &layers).unwrap();
    let env = &p.config.sandbox.env;
    assert_eq!(env.get("APP").map(String::as_str), Some("a"));
    assert_eq!(env.get("OWN").map(String::as_str), Some("only here"));
}

// ── Recreate ──────────────────────────────────────────────────────────────

fn pane(mode: crate::store::PaneMode) -> crate::store::Pane {
    crate::store::Pane {
        project_id: None,
        folders: Vec::new(),
        id: 3,
        sandbox: "claude-1".into(),
        agent: Some("claude".into()),
        display_name: None,
        model: Some("claude-opus-4".into()),
        project: Some("/src/app".into()),
        branch: Some("nanosb/abc12345".into()),
        folder: false,
        mode,
        status: crate::store::PaneStatus::Connected,
        startup: None,
        stopping: None,
        stopping_before: None,
        resumable: false,
    }
}

#[test]
fn recreate_keeps_the_request_name_and_branch() {
    use crate::store::PaneMode;
    let stored = NewAgentReq {
        agent: "codex".into(),
        cpus: Some(4),
        memory_mb: Some(4096),
        headless_prompt: Some("do it".into()),
        picks: picking(&["0123456789abcdef"]),
        ..NewAgentReq::default()
    };
    let p = pane(PaneMode::Headless);
    let req = recreate_request(
        "claude-1",
        Some(stored),
        Some(&p),
        Some("/tmp/e.env".into()),
    )
    .unwrap();
    assert_eq!(req.agent, "codex");
    assert_eq!((req.cpus, req.memory_mb), (Some(4), Some(4096)));
    assert_eq!(req.name.as_deref(), Some("claude-1"), "same sandbox name");
    assert_eq!(
        req.branch.as_deref(),
        Some("nanosb/abc12345"),
        "same branch"
    );
    assert_eq!(
        req.picks,
        EntryPicks::default(),
        "picks come from the saved file"
    );
    assert_eq!(req.env_file, Some(PathBuf::from("/tmp/e.env")));

    // No saved request (a sandbox made before it was saved): refused,
    // rather than recreated with default image, resources and permissions.
    for p in [Some(pane(PaneMode::Interactive)), Some(p.clone()), None] {
        let err = recreate_request("claude-1", None, p.as_ref(), None).unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(err.message, crate::new_agent::RECREATE_NO_RECORD);
    }
}

struct Killer(Result<(), ApiErrorCode>);

impl crate::agents::SandboxKiller for Killer {
    fn wait_down(&self, _: &str, _: std::time::Duration) -> bool {
        true
    }
    fn kill(&self, _: &str) -> Result<(), ApiError> {
        self.0.map_err(|c| ApiError::new(c, "kill failed"))
    }
}

#[test]
fn stop_for_recreate_keeps_the_pane() {
    use crate::commands::{workflow::Discards, workspace::Workspace};
    use crate::store::NewPane;
    let ws = Workspace::default();
    let id = ws.add(
        NewPane {
            sandbox: "claude-1".into(),
            ..NewPane::default()
        },
        None,
    );
    assert!(ws
        .stop_for_recreate(
            &Discards::default(),
            id,
            &Killer(Err(ApiErrorCode::Conflict))
        )
        .is_err());
    assert!(ws.has_pane(id));
    assert_eq!(
        ws.stop_for_recreate(&Discards::default(), id, &Killer(Ok(())))
            .unwrap(),
        ("claude-1".to_string(), Vec::new())
    );
    assert!(ws.has_pane(id), "the pane stays for the new sandbox");
    assert_eq!(ws.pane_of("claude-1").map(|p| p.id), Some(id));
    assert!(ws
        .stop_for_recreate(
            &Discards::default(),
            id,
            &Killer(Err(ApiErrorCode::NotFound))
        )
        .is_ok());
}

#[test]
fn creation_reads_the_env_file_with_the_same_parser() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("agent.env");
    std::fs::write(
        &file,
        "export QUOTED=\"a b\\nc\" # note\nPLAIN=old\nPLAIN=v\n",
    )
    .unwrap();
    let req = NewAgentReq {
        agent: "claude".into(),
        env_file: Some(file),
        ..NewAgentReq::default()
    };
    let env = agent_env(&req, &|_| None, &[], &EnvLayers::default()).unwrap();
    assert_eq!(env.get("QUOTED").map(String::as_str), Some("a b\nc"));
    assert_eq!(env.get("PLAIN").map(String::as_str), Some("v"));
    let missing = NewAgentReq {
        agent: "claude".into(),
        env_file: Some(dir.path().join("gone.env")),
        ..NewAgentReq::default()
    };
    let err = agent_env(&missing, &|_| None, &[], &EnvLayers::default()).unwrap_err();
    assert!(err.message.starts_with("could not read"), "{}", err.message);
}

#[test]
fn creation_refuses_unreadable_env_file_lines_by_number() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("agent.env");
    std::fs::write(
        &file,
        format!("GOOD=1\nno equals here\nTOKEN=\"{SECRET}\n1BAD=x\n"),
    )
    .unwrap();
    let req = NewAgentReq {
        agent: "claude".into(),
        env_file: Some(file),
        ..NewAgentReq::default()
    };
    let err = agent_env(&req, &|_| None, &[], &EnvLayers::default()).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(
        err.message.contains("line 2 (no = sign)"),
        "{}",
        err.message
    );
    assert!(
        err.message
            .contains("line 3 (the double quote is not closed"),
        "{}",
        err.message
    );
    assert!(err.message.contains("line 4 ("), "{}", err.message);
    assert!(!err.message.contains(SECRET), "never a value");
}

#[test]
fn a_sandbox_env_file_keeps_the_tui_guards() {
    let dir = tempfile::tempdir().unwrap();
    #[cfg(unix)]
    {
        let real = dir.path().join("real.env");
        std::fs::write(&real, "A=1\n").unwrap();
        let link = dir.path().join("link.env");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let err = read_env_file(&link).unwrap_err();
        assert!(err.message.contains("is a symlink"), "{}", err.message);
        assert!(read_dotenv(&link).is_ok(), "the import follows a symlink");
    }
    // 300 KiB: fine for a sandbox's env file (1 MiB), too big for an import.
    let big = dir.path().join("big.env");
    std::fs::write(&big, "A=b\n".repeat(75_000)).unwrap();
    assert!(read_env_file(&big).is_ok());
    assert!(read_dotenv(&big).is_err());
    let huge = dir.path().join("huge.env");
    std::fs::write(&huge, "A=b\n".repeat(270_000)).unwrap();
    assert!(read_env_file(&huge)
        .unwrap_err()
        .message
        .contains("1024 KiB"));
    let sb = SandboxEnvStore::new(dir.path().join("sb"));
    #[cfg(unix)]
    assert!(sb
        .set_env_file("box", Some(dir.path().join("link.env")))
        .is_err());
    let bad = dir.path().join("bad.env");
    std::fs::write(&bad, "oops\n").unwrap();
    assert!(sb
        .set_env_file("box", Some(bad))
        .unwrap_err()
        .message
        .contains("line 1 (no = sign)"));
}

fn stored(project: Option<&str>) -> Option<NewAgentReq> {
    Some(NewAgentReq {
        agent: "claude".into(),
        project: project.map(PathBuf::from),
        ..NewAgentReq::default()
    })
}

#[test]
fn recreate_refuses_a_project_without_a_recorded_branch() {
    use crate::store::PaneMode;
    let mut p = pane(PaneMode::Interactive);
    p.branch = None;
    let err = recreate_request("claude-1", stored(Some("/src/app")), Some(&p), None).unwrap_err();
    assert_eq!(
        err.message,
        "This sandbox has no recorded project branch, so its work can't be carried over"
    );
    // No project: nothing to carry over, so it may be recreated.
    p.project = None;
    assert!(recreate_request("claude-1", stored(None), Some(&p), None).is_ok());
}

#[test]
fn recreate_refuses_a_project_whose_clone_no_pane_holds() {
    use crate::new_agent::{check_recreate, PaneClone, RECREATE_NO_PANE};
    use crate::store::PaneMode;
    let mut req = stored(Some("/src/app")).unwrap();
    req.branch = Some("nanosb/abc12345".into());
    // No pane, or a pane without the clone: killing would leave the clone
    // (and its unsaved work) behind, so nothing is stopped.
    for (pane, clone) in [
        (None, PaneClone::Missing),
        (None, PaneClone::Git),
        (Some(pane(PaneMode::Interactive)), PaneClone::Missing),
    ] {
        let err = check_recreate(
            "claude-1",
            Some(req.clone()),
            pane.as_ref(),
            None,
            clone,
            None,
        )
        .unwrap_err();
        assert_eq!(err.code, ApiErrorCode::Conflict);
        assert_eq!(err.message, RECREATE_NO_PANE);
    }
    // No project: no clone, so no pane is needed.
    assert!(check_recreate(
        "claude-1",
        stored(None),
        None,
        None,
        PaneClone::Missing,
        None
    )
    .is_ok());
}

#[test]
fn recreate_refuses_a_project_that_is_not_a_git_repository() {
    use crate::new_agent::{check_recreate, PaneClone, RECREATE_NOT_GIT};
    use crate::store::PaneMode;
    // A plain folder is copied into its clone, and the teardown deletes the
    // clone: recreating would discard the work, so nothing is stopped.
    let dir = tempfile::tempdir().unwrap();
    let project = dir.path().join("plain");
    std::fs::create_dir(&project).unwrap();
    std::fs::write(project.join("notes.txt"), "work").unwrap();
    let err = crate::new_agent::check_resume_branch(&project, "nanosb/abc12345", None).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "This sandbox's project folder isn't a git repository, so its work can't be carried over. Recreating would discard it."
    );
    // The pane's clone of it is a copy (its repo is the clone itself).
    let mut mount = sandbox::ProjectMount::detect(&project).unwrap();
    mount
        .setup_in(
            &dir.path().join("clones"),
            "abc12345",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    assert_eq!(PaneClone::of(Some(&mount)), PaneClone::Copied);
    assert_eq!(PaneClone::of(None), PaneClone::Missing);
    let path = project.display().to_string();
    let mut p = pane(PaneMode::Interactive);
    p.project = Some(path.clone());
    let err = check_recreate(
        "claude-1",
        stored(Some(&path)),
        Some(&p),
        None,
        PaneClone::Copied,
        None,
    )
    .unwrap_err();
    assert_eq!(err.message, RECREATE_NOT_GIT);
    // Even when the clone is reported as git, the folder itself is checked.
    let err = check_recreate(
        "claude-1",
        stored(Some(&path)),
        Some(&p),
        None,
        PaneClone::Git,
        None,
    )
    .unwrap_err();
    assert_eq!(err.message, RECREATE_NOT_GIT);
    assert!(
        project.join("notes.txt").exists(),
        "the source is untouched"
    );
}

#[test]
fn record_created_keeps_picks_saved_while_the_sandbox_started() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().to_path_buf());
    let store = MemoryStore::default();
    let req = created_req(picking(&["0000000000000001"]));
    // The create starts; the user changes the picks in the Loading pane's panel.
    let started = 1;
    sb.set_picks("box", picking(&["0000000000000002"])).unwrap();
    sb.record_created(&store, "box", &req, &[], started)
        .unwrap();
    let file = sb.load("box").unwrap();
    assert_eq!(
        file.picks,
        picking(&["0000000000000002"]),
        "the later save wins"
    );
    assert!(file.pending, "the sandbox did not get them yet");
    assert!(file.request.is_some());

    // A recreate that started before a later save leaves it pending.
    sb.mark_applied("box", u64::MAX).unwrap();
    assert!(!sb.load("box").unwrap().pending);
    sb.set_picks("box", EntryPicks::default()).unwrap();
    sb.mark_applied("box", 1).unwrap();
    assert!(sb.load("box").unwrap().pending);
}

#[test]
fn recreate_is_not_offered_for_a_multi_repo_project() {
    use crate::new_agent::{check_recreate, PaneClone, RECREATE_MULTI_REPO};
    use crate::store::PaneMode;
    let dir = tempfile::tempdir().unwrap();
    for repo in ["api", "web"] {
        let path = dir.path().join(repo);
        std::fs::create_dir(&path).unwrap();
        let git = |args: &[&str]| {
            let ok = std::process::Command::new("git")
                .args(args)
                .current_dir(&path)
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@t")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@t")
                .status()
                .unwrap()
                .success();
            assert!(ok, "git {args:?}");
        };
        git(&["init", "-q", "-b", "main"]);
        std::fs::write(path.join("f"), "x").unwrap();
        git(&["add", "f"]);
        git(&["commit", "-qm", "init"]);
    }
    assert!(matches!(
        sandbox::ProjectMount::detect(dir.path()).unwrap().layout,
        sandbox::ProjectLayout::MultiRepo { .. }
    ));
    let err =
        crate::new_agent::check_resume_branch(dir.path(), "nanosb/abc12345", None).unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "This project holds several git repositories; recreating it could overwrite saved work in one of them, so it isn't offered yet."
    );
    // Refused up front, even with a pane holding its clone.
    let path = dir.path().display().to_string();
    let mut p = pane(PaneMode::Interactive);
    p.project = Some(path.clone());
    let err = check_recreate(
        "claude-1",
        stored(Some(&path)),
        Some(&p),
        None,
        PaneClone::Git,
        None,
    )
    .unwrap_err();
    assert_eq!(err.message, RECREATE_MULTI_REPO);
}

#[test]
fn recreate_refuses_the_projects_checked_out_branch() {
    let dir = tempfile::tempdir().unwrap();
    let git = |args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@t")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@t")
            .status()
            .unwrap()
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&["init", "-q", "-b", "main"]);
    std::fs::write(dir.path().join("f"), "x").unwrap();
    git(&["add", "f"]);
    git(&["commit", "-qm", "init"]);
    let err = crate::new_agent::check_resume_branch(dir.path(), "main", None).unwrap_err();
    assert!(
        err.message.contains("checked-out branch"),
        "{}",
        err.message
    );
    assert!(crate::new_agent::check_resume_branch(dir.path(), "nanosb/abc12345", None).is_ok());
    // A git project whose clone its pane holds can be recreated.
    let path = dir.path().display().to_string();
    let mut p = pane(crate::store::PaneMode::Interactive);
    p.project = Some(path.clone());
    let req = crate::new_agent::check_recreate(
        "claude-1",
        stored(Some(&path)),
        Some(&p),
        None,
        crate::new_agent::PaneClone::Git,
        None,
    )
    .unwrap();
    assert_eq!(req.branch.as_deref(), Some("nanosb/abc12345"));
}

/// `git` in `dir` with a fixed identity.
fn git_in(dir: &std::path::Path, args: &[&str]) {
    let ok = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .status()
        .unwrap()
        .success();
    assert!(ok, "git {args:?}");
}

/// The output of `git rev-parse <rev>` in `dir`, if it resolves.
fn rev_of(dir: &std::path::Path, rev: &str) -> Option<String> {
    let out = std::process::Command::new("git")
        .args(["rev-parse", "--verify", "-q", rev])
        .current_dir(dir)
        .output()
        .unwrap();
    out.status
        .success()
        .then(|| String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// A project holding `api` and `web`; `web` already has a local
/// `feature/x` (so a sandbox on `feature/x` gets `feature/x-2` there) and
/// another sandbox's saved work at `refs/nanosb/feature/x`. Returns the
/// project dir and that other sandbox's commit.
fn suffixed_multi_repo() -> (tempfile::TempDir, String) {
    let dir = tempfile::tempdir().unwrap();
    for repo in ["api", "web"] {
        let path = dir.path().join(repo);
        std::fs::create_dir(&path).unwrap();
        git_in(&path, &["init", "-q", "-b", "main"]);
        std::fs::write(path.join("f"), "x").unwrap();
        git_in(&path, &["add", "f"]);
        git_in(&path, &["commit", "-qm", "init"]);
    }
    let web = dir.path().join("web");
    git_in(&web, &["branch", "feature/x"]);
    git_in(&web, &["checkout", "-q", "-b", "other"]);
    std::fs::write(web.join("other.txt"), "another sandbox's work").unwrap();
    git_in(&web, &["add", "other.txt"]);
    git_in(&web, &["commit", "-qm", "other"]);
    git_in(&web, &["update-ref", "refs/nanosb/feature/x", "HEAD"]);
    git_in(&web, &["checkout", "-q", "main"]);
    let other = rev_of(&web, "refs/nanosb/feature/x").unwrap();
    (dir, other)
}

/// The recorded branch per sub-repo is read from the clone: the per-repo
/// names it was created with (a `-2` suffix included), or the one deferred
/// name; nothing for another layout or an incomplete record.
#[test]
fn a_multi_repo_clone_records_each_sub_repos_branch() {
    use crate::new_agent::recorded_repo_branches;
    let (dir, _other) = suffixed_multi_repo();
    let clones = tempfile::tempdir().unwrap();
    let mut pm = sandbox::ProjectMount::detect(dir.path()).unwrap();
    pm.setup_in(
        clones.path(),
        "rec00001",
        &sandbox::BranchStrategy::Named("feature/x".into()),
    )
    .unwrap();
    let recorded = recorded_repo_branches(&pm).unwrap();
    let canon = dir.path().canonicalize().unwrap();
    assert_eq!(
        recorded,
        vec![
            (canon.join("api"), "feature/x".to_string()),
            (canon.join("web"), "feature/x-2".to_string()),
        ]
    );
    // An incomplete record (a sub-repo missing) is not used.
    let mut partial = sandbox::ProjectMount::detect(dir.path()).unwrap();
    partial.created_branches = vec![recorded[0].clone()];
    partial.worktree_base = pm.worktree_base.clone();
    assert_eq!(recorded_repo_branches(&partial), None);
    // Deferred: every sub-repo on the one name (sub-clones on that branch).
    let def_base = tempfile::tempdir().unwrap();
    for repo in ["api", "web"] {
        git_in(
            def_base.path(),
            // Plain path: git reads `\\?\C:\…` as a network host.
            &[
                "clone",
                "-q",
                &nanosb_platform::path::simplify(&canon.join(repo))
                    .display()
                    .to_string(),
                repo,
            ],
        );
        git_in(
            &def_base.path().join(repo),
            &["checkout", "-q", "-b", "nanosb/def00001"],
        );
    }
    let mut deferred = sandbox::ProjectMount::detect(dir.path()).unwrap();
    deferred.deferred_branch = Some((canon.join("api"), "nanosb/def00001".into()));
    deferred.worktree_base = Some(def_base.path().to_path_buf());
    assert_eq!(
        recorded_repo_branches(&deferred).unwrap(),
        vec![
            (canon.join("api"), "nanosb/def00001".to_string()),
            (canon.join("web"), "nanosb/def00001".to_string()),
        ]
    );
    // No clone base: nothing to check the record against.
    deferred.worktree_base = None;
    assert_eq!(recorded_repo_branches(&deferred), None);
    // Not multi-repo: nothing.
    let single = sandbox::ProjectMount::detect(&canon.join("api")).unwrap();
    assert_eq!(recorded_repo_branches(&single), None);
    pm.teardown().unwrap();
}

/// A multi-repo sandbox whose clone recorded every sub-repo's branch can be
/// recreated; without a full record, on a sub-repo's checked-out branch, or
/// after the project's repositories changed, it is refused before anything
/// stops.
#[test]
fn recreate_checks_each_recorded_sub_repo_branch() {
    use crate::new_agent::{
        check_recreate, check_resume_branch, PaneClone, RECREATE_LAYOUT_CHANGED,
        RECREATE_MULTI_REPO,
    };
    let (dir, _other) = suffixed_multi_repo();
    let canon = dir.path().canonicalize().unwrap();
    let recorded = vec![
        (canon.join("api"), "feature/x".to_string()),
        (canon.join("web"), "feature/x-2".to_string()),
    ];
    assert!(check_resume_branch(dir.path(), "feature/x", Some(&recorded)).is_ok());
    let path = dir.path().display().to_string();
    let mut p = pane(crate::store::PaneMode::Interactive);
    p.project = Some(path.clone());
    p.branch = Some("feature/x".into());
    let req = check_recreate(
        "claude-1",
        stored(Some(&path)),
        Some(&p),
        None,
        PaneClone::Git,
        Some(&recorded),
    )
    .unwrap();
    assert_eq!(req.branch.as_deref(), Some("feature/x"));

    // A sub-repo with no recorded branch (added since): refused.
    let err = check_resume_branch(dir.path(), "feature/x", Some(&recorded[..1])).unwrap_err();
    assert_eq!(err.message, RECREATE_MULTI_REPO);
    // A recorded branch that is that sub-repo's checked-out branch: refused.
    let on_main = vec![recorded[0].clone(), (canon.join("web"), "main".to_string())];
    let err = check_resume_branch(dir.path(), "feature/x", Some(&on_main)).unwrap_err();
    assert!(
        err.message.contains("checked-out branch"),
        "{}",
        err.message
    );
    // Per-repo branches for what is now a single repository: refused.
    let err = check_resume_branch(&canon.join("api"), "feature/x", Some(&recorded)).unwrap_err();
    assert_eq!(err.message, RECREATE_LAYOUT_CHANGED);
}

/// The whole recreate path on a real multi-repo project with a `-2`
/// sub-repo: the record is read before the teardown, the new clone resumes
/// each sub-repo from its own saved ref, and another sandbox's ref is never
/// read or overwritten.
#[test]
fn a_multi_repo_recreate_resumes_each_sub_repo_and_keeps_other_refs() {
    let (dir, other) = suffixed_multi_repo();
    let web = dir.path().join("web");
    let clones = tempfile::tempdir().unwrap();
    let mut first = sandbox::ProjectMount::detect(dir.path()).unwrap();
    let base = first
        .setup_in(
            clones.path(),
            "multi001",
            &sandbox::BranchStrategy::Named("feature/x".into()),
        )
        .unwrap();
    std::fs::write(base.join("web/w.txt"), "work").unwrap();
    let recorded = crate::new_agent::recorded_repo_branches(&first).unwrap();
    first.teardown().unwrap();
    let saved_web = rev_of(&web, "refs/nanosb/feature/x-2").unwrap();
    assert_eq!(rev_of(&web, "refs/nanosb/feature/x").unwrap(), other);

    let mut second = sandbox::ProjectMount::detect(dir.path()).unwrap();
    let base = second
        .setup_in(
            clones.path(),
            "multi002",
            &sandbox::BranchStrategy::ResumeEach(recorded),
        )
        .unwrap();
    assert_eq!(rev_of(&base.join("web"), "HEAD").unwrap(), saved_web);
    assert!(base.join("web/w.txt").exists());
    assert!(!base.join("web/other.txt").exists());
    std::fs::write(base.join("web/w2.txt"), "more").unwrap();
    second.teardown().unwrap();
    assert_eq!(
        rev_of(&web, "refs/nanosb/feature/x").unwrap(),
        other,
        "another sandbox's saved work is kept"
    );
    assert_ne!(rev_of(&web, "refs/nanosb/feature/x-2").unwrap(), saved_web);
}

/// A record that is not the clone's own (a deferred `/sync` used to record a
/// `-2` name the sub-clone never had) is not used: the recreate is refused
/// before anything stops, so another sandbox's `refs/nanosb/<name>-2` is
/// never resumed or overwritten.
#[test]
fn a_record_that_is_not_the_clones_own_branch_refuses_the_recreate() {
    use crate::new_agent::{
        check_recreate, recorded_repo_branches, PaneClone, RECREATE_MULTI_REPO,
    };
    let (dir, _other) = suffixed_multi_repo();
    let web = dir.path().join("web");
    // Another sandbox's saved work under the `-2` name.
    git_in(&web, &["update-ref", "refs/nanosb/feature/x-2", "main"]);
    let kept = rev_of(&web, "refs/nanosb/feature/x-2").unwrap();
    let clones = tempfile::tempdir().unwrap();
    // Both sub-clones are on feature/x (as a deferred setup makes them) ...
    let mut pm = sandbox::ProjectMount::detect(dir.path()).unwrap();
    let base = pm
        .setup_in(
            clones.path(),
            "clash001",
            &sandbox::BranchStrategy::Resume("feature/x".into()),
        )
        .unwrap();
    assert_eq!(
        sandbox::project::clone_branch(&base.join("web")).as_deref(),
        Some("feature/x")
    );
    // ... but the record says web is on feature/x-2.
    let canon = dir.path().canonicalize().unwrap();
    pm.created_branches = vec![
        (canon.join("api"), "feature/x".to_string()),
        (canon.join("web"), "feature/x-2".to_string()),
    ];
    assert_eq!(recorded_repo_branches(&pm), None);
    let path = dir.path().display().to_string();
    let mut p = pane(crate::store::PaneMode::Interactive);
    p.project = Some(path.clone());
    p.branch = Some("feature/x".into());
    let err = check_recreate(
        "claude-1",
        stored(Some(&path)),
        Some(&p),
        None,
        PaneClone::Git,
        recorded_repo_branches(&pm).as_deref(),
    )
    .unwrap_err();
    assert_eq!(err.message, RECREATE_MULTI_REPO);
    assert_eq!(rev_of(&web, "refs/nanosb/feature/x-2").unwrap(), kept);
    // Left as it was (no teardown here: the recreate stopped nothing).
    std::fs::remove_dir_all(&base).unwrap();
}

/// After the old sandbox stopped, the project is checked again before
/// anything is created: a sub-repo added meanwhile stops the recreate.
#[test]
fn a_project_changed_while_stopping_is_caught_before_the_create() {
    use crate::commands::env::recheck_after_stop;
    use crate::new_agent::{Prepared, RECREATE_MULTI_REPO};
    let (dir, _other) = suffixed_multi_repo();
    let canon = dir.path().canonicalize().unwrap();
    let path = dir.path().display().to_string();
    let req = NewAgentReq {
        branch: Some("feature/x".into()),
        ..stored(Some(&path)).unwrap()
    };
    let prepared = Prepared {
        config: sandbox::AgentSandboxConfig::builder()
            .image("claude")
            .name("claude-1")
            .project(dir.path(), Some("feature/x"))
            .build(),
        name: "claude-1".into(),
        pane: crate::store::NewPane::default(),
        resume_branch: true,
        starting: None,
        artifacts: Default::default(),
        resume_repo_branches: vec![
            (canon.join("api"), "feature/x".to_string()),
            (canon.join("web"), "feature/x-2".to_string()),
        ],
        start_from: Vec::new(),
    };
    assert!(recheck_after_stop(&req, &prepared).is_ok());
    // A third repository appeared while the old sandbox stopped.
    let late = dir.path().join("late");
    std::fs::create_dir(&late).unwrap();
    git_in(&late, &["init", "-q", "-b", "main"]);
    std::fs::write(late.join("f"), "x").unwrap();
    git_in(&late, &["add", "f"]);
    git_in(&late, &["commit", "-qm", "init"]);
    let err = recheck_after_stop(&req, &prepared).unwrap_err();
    assert_eq!(err.message, RECREATE_MULTI_REPO);
}

#[test]
fn stop_for_recreate_returns_moved_work_notes_for_the_notice() {
    use crate::commands::{workflow::Discards, workspace::Workspace};
    use crate::store::NewPane;
    let tmp = tempfile::tempdir().unwrap();
    let src = tmp.path().join("app");
    std::fs::create_dir(&src).unwrap();
    let git = |dir: &std::path::Path, args: &[&str]| {
        let ok = std::process::Command::new("git")
            .args(["-c", "user.email=t@t", "-c", "user.name=t"])
            .args(args)
            .current_dir(dir)
            .output()
            .unwrap()
            .status
            .success();
        assert!(ok, "git {args:?}");
    };
    git(&src, &["init", "-q", "-b", "main"]);
    std::fs::write(src.join("README"), "hi").unwrap();
    git(&src, &["add", "."]);
    git(&src, &["commit", "-qm", "init"]);
    let mut pm = sandbox::ProjectMount::detect(&src).unwrap();
    let clone = pm
        .setup_in(
            &tmp.path().join("clones"),
            "rcr00001",
            &sandbox::BranchStrategy::Auto,
        )
        .unwrap();
    git(&clone, &["checkout", "-q", "-b", "side"]);
    std::fs::write(clone.join("w.txt"), "w").unwrap();
    let ws = Workspace::default();
    let id = ws.add(
        NewPane {
            sandbox: "claude-1".into(),
            ..NewPane::default()
        },
        Some(pm),
    );
    let (sandbox, notes) = ws
        .stop_for_recreate(&Discards::default(), id, &Killer(Ok(())))
        .unwrap();
    assert_eq!(sandbox, "claude-1");
    let note = "app: the clone was on side, not nanosb/rcr00001; its work was saved as refs/nanosb/rcr00001-moved-1";
    assert_eq!(notes, vec![note.to_string()]);
    git(
        &src,
        &["cat-file", "-e", "refs/nanosb/rcr00001-moved-1:w.txt"],
    );
    assert_eq!(
        crate::commands::env::recreate_saved_notice("claude-1", &notes).unwrap(),
        format!("Recreating claude-1: {note}. The newest work is in refs/nanosb/rcr00001-moved-1: the new sandbox opens without it, from its own branch (`git merge refs/nanosb/rcr00001-moved-1` there brings it in).")
    );
    assert!(crate::commands::env::recreate_saved_notice("claude-1", &[]).is_none());
    // A ref in a command is always a plain name.
    let odd = [
        "app: the clone was on side, not b; its work was saved as refs/nanosb/x;curl${IFS}y|sh"
            .to_string(),
    ];
    let said = crate::commands::env::recreate_saved_notice("claude-1", &odd).unwrap();
    assert!(!said.contains("git merge"), "{said}");
}

// ── Picks (store entries a sandbox uses) ──────────────────────────────────

use crate::entry_store::{secret_account, Entry, EntryInput, EntryPicks, StoreKind};

fn add_entry(
    settings: &SettingsStore,
    store: &MemoryStore,
    kind: StoreKind,
    name: &str,
    variable: &str,
    value: &str,
    default: bool,
) -> Entry {
    crate::entry_store::save(
        settings,
        store,
        kind,
        EntryInput {
            id: None,
            name: name.into(),
            variable: variable.into(),
            value: Some(value.into()),
            default,
        },
        &|_| Vec::new(),
    )
    .unwrap()
}

fn picking(ids: &[&str]) -> EntryPicks {
    EntryPicks {
        picked: ids.iter().map(|s| s.to_string()).collect(),
        excluded: Vec::new(),
    }
}

fn created_req(picks: EntryPicks) -> NewAgentReq {
    NewAgentReq {
        agent: "codex".into(),
        picks,
        ..NewAgentReq::default()
    }
}

#[test]
fn create_uses_defaults_then_provider_keys_then_picks() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    add_entry(&settings, &store, StoreKind::Env, "foo", "FOO", "1", true);
    let work = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "work-openai",
        "OPENAI_API_KEY",
        "work",
        false,
    );
    let req = created_req(picking(&[&work.id]));
    let layers = crate::entry_store::layers(&settings, &store, &req.picks).unwrap();
    let host = |k: &str| (k == "OPENAI_API_KEY").then(|| "host".to_string());
    let env = agent_env(&req, &host, &[], &layers).unwrap();
    assert_eq!(env.get("FOO").map(String::as_str), Some("1"));
    assert_eq!(
        env.get("OPENAI_API_KEY").map(String::as_str),
        Some("work"),
        "a picked entry beats the provider key"
    );
}

#[test]
fn default_loses_to_provider_key() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "d",
        "OPENAI_API_KEY",
        "d",
        true,
    );
    let req = created_req(EntryPicks::default());
    let layers = crate::entry_store::layers(&settings, &store, &req.picks).unwrap();
    let host = |k: &str| (k == "OPENAI_API_KEY").then(|| "h".to_string());
    let env = agent_env(&req, &host, &[], &layers).unwrap();
    assert_eq!(env.get("OPENAI_API_KEY").map(String::as_str), Some("h"));
}

#[test]
fn create_refuses_a_secret_entry_without_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let work = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "work-openai",
        "OPENAI_API_KEY",
        "work",
        false,
    );
    store.remove(&secret_account(&work.id)).unwrap();
    // `EnvLayers` has no `Debug` (it holds values), so no `unwrap_err`.
    let Err(err) = crate::entry_store::layers(&settings, &store, &picking(&[&work.id])) else {
        panic!("a secret without a value is refused");
    };
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert_eq!(
        err.message,
        "work-openai has no value in the secret store — set it again on the Secrets page"
    );
}

#[test]
fn recreate_reads_saved_picks() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let a = add_entry(&settings, &store, StoreKind::Env, "a", "A", "1", false);
    let b = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "b",
        "B",
        SECRET,
        false,
    );
    sb.record_created(&store, "box", &created_req(picking(&[&a.id])), &[], 1)
        .unwrap();
    let file = sb.load("box").unwrap();
    assert_eq!(file.picks, picking(&[&a.id]));
    assert_eq!(file.version, 2);
    let stored = file.request.clone().expect("request kept");
    assert_eq!(
        stored.picks,
        EntryPicks::default(),
        "picks live in the file"
    );

    // A change in the panel is saved and applies at the recreate.
    sb.set_picks("box", picking(&[&a.id, &b.id])).unwrap();
    let saved = sb.load("box").unwrap();
    assert!(saved.pending);
    let req = recreate_request("box", saved.request.clone(), None, None).unwrap();
    assert_eq!(req.picks, EntryPicks::default());
    let layers = crate::entry_store::layers(&settings, &store, &saved.picks).unwrap();
    assert_eq!(
        layers.sandbox,
        vec![("A".into(), "1".into()), ("B".into(), SECRET.into())]
    );
    assert!(!files_text(dir.path()).contains(SECRET));
}

#[test]
fn variable_change_refused_when_a_sandbox_would_get_it_twice() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let a = add_entry(&settings, &store, StoreKind::Env, "a", "X", "1", false);
    let b = add_entry(&settings, &store, StoreKind::Env, "b", "Y", "2", false);
    sb.set_picks("box", picking(&[&a.id, &b.id])).unwrap();
    assert_eq!(sb.pickers_of(&b.id), vec!["box".to_string()]);
    let err = sb
        .save_entry(
            &settings,
            &store,
            StoreKind::Env,
            EntryInput {
                id: Some(b.id.clone()),
                name: "b".into(),
                variable: "X".into(),
                value: None,
                default: false,
            },
        )
        .unwrap_err();
    assert_eq!(err.code, ApiErrorCode::Conflict);
    assert!(err.message.contains("box"), "{}", err.message);
}

#[test]
fn delete_marks_users_pending() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let a = add_entry(&settings, &store, StoreKind::Secret, "a", "A", "1", false);
    sb.record_created(&store, "one", &created_req(picking(&[&a.id])), &[], 1)
        .unwrap();
    sb.record_created(&store, "two", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();
    let two_before = std::fs::read(sb.path("two").unwrap()).unwrap();
    assert_eq!(sb.users_of(&settings, &a.id), vec!["one".to_string()]);
    sb.delete_entries(
        &settings,
        &store,
        StoreKind::Secret,
        std::slice::from_ref(&a.id),
    )
    .unwrap();
    assert!(sb.load("one").unwrap().pending);
    assert_eq!(
        std::fs::read(sb.path("two").unwrap()).unwrap(),
        two_before,
        "a sandbox that did not use it is unchanged"
    );
    assert!(crate::entry_store::list(&settings, StoreKind::Secret).is_empty());
    assert_eq!(store.get(&secret_account(&a.id)).unwrap(), None);
}

#[test]
fn edit_marks_users_changed_since_start() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let a = add_entry(&settings, &store, StoreKind::Env, "a", "A", "1", false);
    let d = add_entry(&settings, &store, StoreKind::Env, "d", "D", "1", true);
    let started = a.changed_ms.max(d.changed_ms);
    sb.record_created(&store, "box", &created_req(picking(&[&a.id])), &[], started)
        .unwrap();
    assert!(
        !sb.view(&settings, &store, "box")
            .unwrap()
            .changed_since_start
    );
    assert_eq!(sb.users_of(&settings, &d.id), vec!["box".to_string()]);
    // An edit in the millisecond of the start is not one after it.
    std::thread::sleep(std::time::Duration::from_millis(2));
    sb.save_entry(
        &settings,
        &store,
        StoreKind::Env,
        EntryInput {
            id: Some(a.id.clone()),
            name: "a".into(),
            variable: "A".into(),
            value: Some("2".into()),
            default: false,
        },
    )
    .unwrap();
    let v = sb.view(&settings, &store, "box").unwrap();
    assert!(v.changed_since_start);
    assert!(!v.pending, "nothing about the sandbox's own choice changed");
}

#[test]
fn v1_file_loads_with_empty_picks() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let store = MemoryStore::default();
    store.set("sandbox:box:TOKEN", SECRET).unwrap();
    let v1 = serde_json::json!({
        "version": 1,
        "vars": [
            { "name": "TOKEN", "value": null, "secret": true },
            { "name": "REGION", "value": "eu", "secret": false }
        ],
        "env_file": "/tmp/x.env",
        "pending": true,
        "changed_ms": 5,
        "request": { "agent": "claude", "model": "m", "project": null, "branch": null,
                     "name": null, "headless_prompt": null, "cpus": null, "memory_mb": null,
                     "timeout_secs": null, "permissions": null, "use_env": [],
                     "env_file": null, "image": null, "tag": null, "run_as_root": false,
                     "env": [] }
    });
    let path = sb.path("box").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec_pretty(&v1).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let file = sb.load("box").unwrap();
    assert_eq!(file.picks, EntryPicks::default());
    assert_eq!(file.env_file, Some(PathBuf::from("/tmp/x.env")));
    assert!(file.pending);
    assert_eq!(file.changed_ms, 5);
    assert_eq!(file.request.unwrap().model.as_deref(), Some("m"));
    assert_eq!(
        std::fs::read(&path).unwrap(),
        bytes,
        "loading never rewrites"
    );
    // Before the one-time move: refused, the file untouched.
    let settings = settings_in(dir.path());
    let d = add_entry(&settings, &store, StoreKind::Env, "d", "D", "1", true);
    let refused = sb
        .mark_users_pending(&settings, std::slice::from_ref(&d.id))
        .unwrap_err();
    assert_eq!(refused.message, NOT_MOVED_YET);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    // A file the move skipped (the marker exists): marking it pending (an
    // entry it used was deleted) keeps its `vars`.
    std::fs::write(dir.path().join(crate::entry_migrate::MARKER_FILE), b"{}").unwrap();
    sb.mark_users_pending(&settings, std::slice::from_ref(&d.id))
        .unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(raw["vars"].as_array().map(Vec::len), Some(2));
    assert_eq!(raw["version"], 1);
    assert_eq!(raw["pending"], true);
    assert!(raw["changed_ms"].as_u64().unwrap() > 5);
    // A sandbox that is gone takes its old secret values along.
    sb.forget(&store, "box").unwrap();
    assert_eq!(store.get("sandbox:box:TOKEN").unwrap(), None);
    // So does a leftover replaced by a new sandbox of the same name.
    std::fs::write(&path, &bytes).unwrap();
    store.set("sandbox:box:TOKEN", SECRET).unwrap();
    sb.record_created(&store, "box", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();
    assert_eq!(store.get("sandbox:box:TOKEN").unwrap(), None);
    assert_eq!(sb.load("box").unwrap().version, 2);
}

#[test]
fn writes_before_the_move_keep_a_v1_files_own_variables() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    store.set("sandbox:a:DB_PASS", SECRET).unwrap();
    let path = sb.path("a").unwrap();
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let bytes = serde_json::to_vec_pretty(&serde_json::json!({
        "version": 1,
        "vars": [
            { "name": "DB_URL", "value": "postgres://db", "secret": false },
            { "name": "DB_PASS", "value": null, "secret": true }
        ]
    }))
    .unwrap();
    std::fs::write(&path, &bytes).unwrap();
    let e = add_entry(&settings, &store, StoreKind::Env, "e", "E", "1", false);
    let env_file = dir.path().join("x.env");
    std::fs::write(&env_file, "A=1\n").unwrap();
    let refusals = [
        sb.set_picks("a", picking(&[&e.id])).unwrap_err(),
        sb.mark_applied("a", 1).unwrap_err(),
        sb.record_created(&store, "a", &created_req(EntryPicks::default()), &[], 1)
            .unwrap_err(),
        sb.set_env_file("a", Some(env_file)).unwrap_err(),
        sb.set_own_secret(&settings, &store, "a", "TOKEN", "t")
            .unwrap_err(),
        sb.refuse_unmoved("a").unwrap_err(),
    ];
    for r in refusals {
        assert_eq!(r.code, ApiErrorCode::Conflict);
        assert_eq!(r.message, NOT_MOVED_YET);
    }
    assert_eq!(std::fs::read(&path).unwrap(), bytes, "vars kept");
    assert_eq!(
        store.get("sandbox:a:DB_PASS").unwrap().as_deref(),
        Some(SECRET),
        "its secret's account kept"
    );
    assert!(
        crate::entry_store::list(&settings, StoreKind::Secret).is_empty(),
        "/env added no entry"
    );
    // A version 1 file without vars, and a version 2 file, are not refused.
    std::fs::write(&path, br#"{"version":1,"vars":[]}"#).unwrap();
    sb.refuse_unmoved("a").unwrap();
    // After the move (its marker), a leftover is not refused either.
    std::fs::write(&path, &bytes).unwrap();
    std::fs::write(dir.path().join(crate::entry_migrate::MARKER_FILE), b"{}").unwrap();
    sb.set_picks("a", picking(&[&e.id])).unwrap();
}

#[test]
fn sandbox_view_returns_the_saved_picks_even_of_a_later_default() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let work = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "work-openai",
        "OPENAI_API_KEY",
        "w",
        false,
    );
    let other = add_entry(
        &settings,
        &store,
        StoreKind::Env,
        "region",
        "REGION",
        "eu",
        true,
    );
    let picks = EntryPicks {
        picked: vec![work.id.clone()],
        excluded: vec![other.id.clone()],
    };
    sb.set_picks("a", picks.clone()).unwrap();
    // work-openai becomes a default later: it is still a pick of `a`.
    crate::entry_store::save(
        &settings,
        &store,
        StoreKind::Secret,
        EntryInput {
            id: Some(work.id.clone()),
            name: work.name.clone(),
            variable: work.variable.clone(),
            value: None,
            default: true,
        },
        &|_| Vec::new(),
    )
    .unwrap();
    let v = sb.view(&settings, &store, "a").unwrap();
    assert_eq!(v.picks, picks);
    let unmanaged = sb
        .view_managed(&settings, &store, "elsewhere", false)
        .unwrap();
    assert_eq!(unmanaged.picks, EntryPicks::default());
}

#[test]
fn sandbox_view_lists_every_entry_with_what_the_sandbox_uses() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let d = add_entry(&settings, &store, StoreKind::Env, "d", "D", "dv", true);
    let s = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "s",
        "S",
        SECRET,
        false,
    );
    let gone = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "gone",
        "G",
        "x",
        false,
    );
    store.remove(&secret_account(&gone.id)).unwrap();
    sb.set_picks("box", picking(&[&s.id])).unwrap();
    let v = sb.view(&settings, &store, "box").unwrap();
    let json = serde_json::to_string(&v).unwrap();
    assert!(!json.contains(SECRET), "{json}");
    let rows: Vec<(&str, StoreKind, bool, bool, bool)> = v
        .entries
        .iter()
        .map(|r| (r.name.as_str(), r.kind, r.default, r.ticked, r.missing))
        .collect();
    assert_eq!(
        rows,
        vec![
            ("s", StoreKind::Secret, false, true, false),
            ("gone", StoreKind::Secret, false, false, true),
            ("d", StoreKind::Env, true, true, false),
        ]
    );
    assert_eq!(v.entries[0].value, None);
    assert_eq!(v.entries[2].value.as_deref(), Some("dv"));
    assert_eq!(v.entries[2].id, d.id);
    assert!(v.pending);
    assert!(!v.changed_since_start, "never started from the desktop");
}

#[test]
fn record_created_keeps_request_picks_when_only_the_env_file_changed() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let store = MemoryStore::default();
    let env_file = dir.path().join("own.env");
    std::fs::write(&env_file, "A=1\n").unwrap();
    let req = created_req(picking(&["0000000000000001"]));
    // The create starts; the user sets an env file in the Loading pane's panel.
    sb.set_env_file("box", Some(env_file.clone())).unwrap();
    sb.record_created(&store, "box", &req, &[], 1).unwrap();
    let file = sb.load("box").unwrap();
    assert_eq!(
        file.picks,
        picking(&["0000000000000001"]),
        "the picks the sandbox started with"
    );
    assert_eq!(file.env_file, Some(env_file), "the later env file is kept");
    assert!(file.pending, "the sandbox did not get the env file yet");
}

// ── /env KEY=VALUE ────────────────────────────────────────────────────────

fn secret_named<'a>(list: &'a [Entry], name: &str) -> &'a Entry {
    list.iter()
        .find(|e| e.name == name)
        .unwrap_or_else(|| panic!("no secret named {name}: {list:?}"))
}

#[test]
fn env_set_creates_a_sandbox_entry_and_picks_it() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let default = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "KEY",
        "KEY",
        "d",
        true,
    );
    sb.record_created(&store, "a", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();
    sb.record_created(&store, "b", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();

    let made = sb
        .set_own_secret(&settings, &store, "a", "KEY", "v")
        .unwrap();
    assert_eq!(made.name, "KEY (a)", "the name KEY is taken");
    assert_eq!(made.variable, "KEY");
    assert!(!made.default);
    assert_eq!(
        store.get(&secret_account(&made.id)).unwrap().as_deref(),
        Some("v")
    );
    let file = sb.load("a").unwrap();
    assert_eq!(file.picks.picked, vec![made.id.clone()]);
    assert_eq!(
        file.picks.excluded,
        vec![default.id.clone()],
        "the default is unticked for a"
    );
    assert!(file.pending);
    assert_eq!(sb.load("b").unwrap().picks, EntryPicks::default());
    let layers = crate::entry_store::layers(&settings, &store, &file.picks).unwrap();
    assert_eq!(layers.app, Vec::<(String, String)>::new());
    assert_eq!(layers.sandbox, vec![("KEY".into(), "v".into())]);

    // Again: the sandbox's own entry is updated, nothing new is added.
    let again = sb
        .set_own_secret(&settings, &store, "a", "KEY", "w")
        .unwrap();
    assert_eq!(again.id, made.id);
    let secrets = crate::entry_store::list(&settings, StoreKind::Secret);
    assert_eq!(secrets.len(), 2);
    assert_eq!(
        store.get(&secret_account(&made.id)).unwrap().as_deref(),
        Some("w")
    );
    assert_eq!(
        store.get(&secret_account(&default.id)).unwrap().as_deref(),
        Some("d")
    );
    assert_eq!(sb.load("a").unwrap().picks, file.picks);

    // A bad name or an empty value is refused before anything is saved.
    assert!(sb
        .set_own_secret(&settings, &store, "a", "A=B", "x")
        .is_err());
    assert!(sb
        .set_own_secret(&settings, &store, "a", "PATH", "x")
        .is_err());
    let err = sb
        .set_own_secret(&settings, &store, "a", "NEW", "")
        .unwrap_err();
    assert_eq!(err.message, "type a value for NEW");
    assert_eq!(
        crate::entry_store::list(&settings, StoreKind::Secret).len(),
        2
    );
}

#[test]
fn env_set_names_a_free_key_after_its_variable() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let made = sb
        .set_own_secret(&settings, &store, "a", "TOKEN", "t")
        .unwrap();
    assert_eq!(made.name, "TOKEN");
    // Its own `TOKEN` entry, used by a alone: updated in place.
    let again = sb
        .set_own_secret(&settings, &store, "a", "TOKEN", "u")
        .unwrap();
    assert_eq!(again.id, made.id);
    assert_eq!(again.name, "TOKEN");
}

#[test]
fn env_set_never_edits_a_shared_entry() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "KEY",
        "KEY",
        "d",
        true,
    );
    let shared = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "KEY (a)",
        "KEY",
        "s",
        false,
    );
    sb.record_created(&store, "a", &created_req(picking(&[&shared.id])), &[], 1)
        .unwrap();
    sb.record_created(&store, "b", &created_req(picking(&[&shared.id])), &[], 1)
        .unwrap();
    let b_before = std::fs::read(sb.path("b").unwrap()).unwrap();

    let made = sb
        .set_own_secret(&settings, &store, "a", "KEY", "w")
        .unwrap();
    assert_eq!(made.name, "KEY (a, 2)");
    assert_ne!(made.id, shared.id);
    let secrets = crate::entry_store::list(&settings, StoreKind::Secret);
    assert_eq!(secrets.len(), 3);
    assert_eq!(
        store.get(&secret_account(&shared.id)).unwrap().as_deref(),
        Some("s"),
        "the shared entry keeps its value"
    );
    assert_eq!(
        secret_named(&secrets, "KEY (a)").changed_ms,
        shared.changed_ms
    );
    assert_eq!(sb.load("a").unwrap().picks.picked, vec![made.id.clone()]);
    assert_eq!(
        std::fs::read(sb.path("b").unwrap()).unwrap(),
        b_before,
        "b is unchanged"
    );
    // Now KEY (a, 2) is a's own: the next /env updates it.
    let again = sb
        .set_own_secret(&settings, &store, "a", "KEY", "x")
        .unwrap();
    assert_eq!(again.id, made.id);
}

#[test]
fn saving_an_entry_marks_sandboxes_that_start_or_stop_using_it() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let d = add_entry(&settings, &store, StoreKind::Env, "d", "D", "1", true);
    let other = add_entry(&settings, &store, StoreKind::Env, "o", "O", "1", false);
    sb.record_created(&store, "uses", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();
    sb.record_created(
        &store,
        "skips",
        &created_req(EntryPicks {
            picked: Vec::new(),
            excluded: vec![d.id.clone()],
        }),
        &[],
        1,
    )
    .unwrap();
    let skips_before = std::fs::read(sb.path("skips").unwrap()).unwrap();
    let edit = |id: &str, name: &str, variable: &str, value: Option<&str>, default: bool| {
        sb.save_entry(
            &settings,
            &store,
            StoreKind::Env,
            EntryInput {
                id: Some(id.into()),
                name: name.into(),
                variable: variable.into(),
                value: value.map(str::to_string),
                default,
            },
        )
        .unwrap()
    };

    // Default off: "uses" no longer gets D at its next recreate.
    edit(&d.id, "d", "D", None, false);
    assert!(
        sb.load("uses").unwrap().pending,
        "turning Default off shows"
    );
    assert_eq!(
        std::fs::read(sb.path("skips").unwrap()).unwrap(),
        skips_before
    );

    // A rename alone changes nothing a sandbox gets.
    let uses = sb.path("uses").unwrap();
    std::fs::write(
        &uses,
        serde_json::to_vec(&SandboxEnvFile {
            applied_ms: 1,
            ..SandboxEnvFile::default()
        })
        .unwrap(),
    )
    .unwrap();
    edit(&other.id, "renamed", "O", None, false);
    assert!(!sb.load("uses").unwrap().pending);

    // Default on: every sandbox that doesn't exclude it gets it.
    edit(&other.id, "renamed", "O", None, true);
    assert!(sb.load("uses").unwrap().pending);
    assert!(sb.load("skips").unwrap().pending, "it did not exclude O");
}

#[test]
fn app_names_are_the_variables_of_default_entries() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    add_entry(&settings, &store, StoreKind::Env, "p", "P", "p", true);
    let s = add_entry(&settings, &store, StoreKind::Secret, "s", "S", SECRET, true);
    add_entry(&settings, &store, StoreKind::Secret, "n", "N", "n", false);
    let names: Vec<String> = app_names(&settings, &store).into_iter().collect();
    assert_eq!(names, ["P", "S"]);
    store.remove(&secret_account(&s.id)).unwrap();
    let names: Vec<String> = app_names(&settings, &store).into_iter().collect();
    assert_eq!(names, ["P"], "a secret without a value is not found");
}

#[test]
fn no_secret_value_in_any_dto() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    let sk = "sk-1";
    let secret = add_entry(
        &settings,
        &store,
        StoreKind::Secret,
        "work",
        "OPENAI_API_KEY",
        sk,
        true,
    );
    add_entry(
        &settings,
        &store,
        StoreKind::Env,
        "region",
        "REGION",
        "eu",
        false,
    );
    sb.record_created(&store, "a", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();
    sb.set_own_secret(&settings, &store, "a", "TOKEN", sk)
        .unwrap();
    let elsewhere = tempfile::tempdir().unwrap();
    let file = elsewhere.path().join("a.env");
    std::fs::write(&file, format!("API_KEY={sk}\nREGION=eu\n")).unwrap();
    let parsed = read_dotenv(&file).unwrap();
    let s = settings.get();
    let preview = preview(&file, &parsed, &s.env.entries, &s.secrets.entries);
    let label = "encrypted secret store";
    let list = sb.store_list(&settings, &store, StoreKind::Secret, label);
    assert_eq!(list.entries.len(), 2);
    assert_eq!(list.entries[0].id, secret.id);
    assert_eq!(list.entries[0].used_by, vec!["a".to_string()]);
    let result = EnvImportResult {
        env: sb.store_list(&settings, &store, StoreKind::Env, label),
        secrets: list.clone(),
    };
    let view = sb.view(&settings, &store, "a").unwrap();
    for json in [
        serde_json::to_string(&list).unwrap(),
        serde_json::to_string(&result).unwrap(),
        serde_json::to_string(&preview).unwrap(),
        serde_json::to_string(&view).unwrap(),
        serde_json::to_string(&settings.get()).unwrap(),
    ] {
        assert!(!json.contains(sk), "{json}");
    }
    assert!(!files_text(dir.path()).contains(sk));
}

#[test]
fn view_does_not_call_secrets_missing_when_the_store_cannot_be_read() {
    struct Broken;
    impl crate::keys::SecretStore for Broken {
        fn get(&self, _: &str) -> Result<Option<String>, String> {
            Err("locked".into())
        }
        fn set(&self, _: &str, _: &str) -> Result<(), String> {
            Err("locked".into())
        }
        fn remove(&self, _: &str) -> Result<bool, String> {
            Err("locked".into())
        }
        fn label(&self) -> &'static str {
            "broken store"
        }
        fn present(&self, _: &[String]) -> Result<std::collections::HashSet<String>, String> {
            Err("locked".into())
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    add_entry(
        &settings,
        &MemoryStore::default(),
        StoreKind::Secret,
        "s",
        "S",
        "v",
        true,
    );
    let v = sb.view(&settings, &Broken, "box").unwrap();
    assert_eq!(v.entries.len(), 1);
    assert!(!v.entries[0].missing);
}

#[test]
fn settings_json_no_longer_writes_an_empty_env_vars() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    add_entry(&settings, &store, StoreKind::Env, "a", "A", "1", false);
    let text = std::fs::read_to_string(crate::settings_store::settings_file(dir.path())).unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert!(json["env"].get("vars").is_none(), "{text}");
    assert_eq!(json["env"]["entries"].as_array().map(Vec::len), Some(1));
}

#[test]
fn a_sandbox_without_a_file_is_not_managed() {
    let dir = tempfile::tempdir().unwrap();
    let settings = settings_in(dir.path());
    let store = MemoryStore::default();
    let sb = SandboxEnvStore::new(dir.path().join("sandbox-env"));
    add_entry(&settings, &store, StoreKind::Env, "d", "D", "1", true);
    let v = sb
        .view_managed(&settings, &store, "tui-box", false)
        .unwrap();
    assert!(!v.managed);
    assert!(v.entries.is_empty(), "it doesn't get the defaults");
    assert!(!sb.has_file("tui-box"), "nothing is written");
    // Being created in the app, or with a file: the stores' view.
    let v = sb.view_managed(&settings, &store, "tui-box", true).unwrap();
    assert!(v.managed);
    assert_eq!(v.entries.len(), 1);
    sb.record_created(&store, "box", &created_req(EntryPicks::default()), &[], 1)
        .unwrap();
    let v = sb.view_managed(&settings, &store, "box", false).unwrap();
    assert!(v.managed);
    assert!(v.entries[0].ticked);
    assert!(sb.view_managed(&settings, &store, "../x", false).is_err());
}

/// The values of a sandbox's own variables are in the secret store alone, come back for its
/// recreate, and go with the sandbox.
#[test]
fn own_variables_are_kept_until_the_sandbox_is_deleted() {
    let dir = tempfile::tempdir().unwrap();
    let sb = SandboxEnvStore::new(dir.path().to_path_buf());
    let store = MemoryStore::default();
    let own = |name: &str, value: &str| OwnVar {
        name: name.into(),
        value: value.into(),
    };
    let req = |names: &[&str]| NewAgentReq {
        own_env: names.iter().map(|n| n.to_string()).collect(),
        ..created_req(EntryPicks::default())
    };
    let vars = [own("DB_PASS", SECRET), own("LEVEL", "debug")];
    sb.record_created(&store, "box", &req(&["DB_PASS", "LEVEL"]), &vars, 1)
        .unwrap();
    let text = std::fs::read_to_string(sb.path("box").unwrap()).unwrap();
    assert!(text.contains("DB_PASS") && !text.contains(SECRET), "{text}");
    let names = sb.load("box").unwrap().request.unwrap().own_env;
    assert_eq!(own_vars(&store, "box", &names).unwrap(), vars);
    assert!(!format!("{vars:?}").contains(SECRET));

    // Another sandbox of the name has only its own.
    sb.record_created(&store, "box", &req(&["LEVEL"]), &vars[1..], 2)
        .unwrap();
    assert_eq!(store.get("sandbox:box:DB_PASS").unwrap(), None);
    let e = own_vars(&store, "box", &names).unwrap_err();
    assert!(e.message.contains("DB_PASS of box has no value"), "{e:?}");

    sb.forget(&store, "box").unwrap();
    assert_eq!(store.get("sandbox:box:LEVEL").unwrap(), None);
}

#[test]
fn own_variables_that_cannot_be_used_are_refused() {
    let own = |name: &str, value: &str| OwnVar {
        name: name.into(),
        value: value.into(),
    };
    assert!(check_own(&[own("A", "1"), own("B", "2")]).is_ok());
    for bad in [
        vec![own("1A", "x")],
        vec![own("A", "")],
        vec![own("A", "x"), own("A", "y")],
        vec![own("A", "x\0")],
    ] {
        assert!(check_own(&bad).is_err(), "{bad:?}");
    }
}

#[test]
fn a_form_gets_each_variable_of_a_file_or_a_reason_without_a_value() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join(".env");
    std::fs::write(&path, "# mine\nexport A=1\nB=\"two words\"\nA=3\n").unwrap();
    let found = file_vars(&path).unwrap();
    let pair = |n: &str, v: &str| (n.to_string(), v.to_string());
    assert_eq!(found, [pair("B", "two words"), pair("A", "3")]);
    std::fs::write(&path, "A=1\nhush-hush\n").unwrap();
    let why = file_vars(&path).unwrap_err().message;
    assert!(why.contains("line 2") && !why.contains("hush"), "{why}");
}
