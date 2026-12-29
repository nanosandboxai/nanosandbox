use crate::fsio::Served;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Mutex;

use nanosb_host::apply::{config_hash, ApplyFailure, ApplyPlan};
use nanosb_host::supervisor::{SandboxState, SupervisorState};

use super::*;
use crate::commands::workspace::Workspace;
use crate::store::PaneMode;

/// The repo's sample manifest (relative `env_file` and mounts).
fn examples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples/sandboxes")
}

/// A manifest in a temp dir: an env file with distinctive values, a
/// relative project, and one invalid entry.
fn fixture(dir: &Path) -> PathBuf {
    std::fs::create_dir_all(dir.join("proj")).unwrap();
    std::fs::write(
        dir.join("agent.env"),
        "IMPORT_TEST_TOKEN=tok-VALUE-1f2e\nIMPORT_TEST_OTHER=other-VALUE-9a8b\n",
    )
    .unwrap();
    let file = dir.join("sandbox.yml");
    std::fs::write(
        &file,
        r#"
defaults:
  image: claude
  env_file: agent.env
sandboxes:
  web:
    type: claude
    interactive: true
    model: claude-opus-4
    project:
      path: ./proj
    env:
      PLAIN: "plain-VALUE-77c1"
    mcp:
      memory:
        command: npx
        args: ["-y", "@modelcontextprotocol/server-memory"]
  db:
    image: postgres
    cpus: 1
    memory: 512
  broken:
    type: codex
    auto_mode: true
"#,
    )
    .unwrap();
    file
}

fn write_state(root: &Path, name: &str, hash: &str) {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    // Next to a live control socket ([`listen`]) the state is active.
    let live = dir.join("control.sock").exists();
    let s = SupervisorState {
        sandbox_name: name.into(),
        state: if live {
            SandboxState::Running
        } else {
            SandboxState::Stopped
        },
        pid: None,
        exit_code: (!live).then_some(0),
        started_at: "t".into(),
        config_hash: hash.into(),
        exited_at_ms: None,
        supervisor_pid: None,
        supervisor_created: None,
        boot: None,
        failure: None,
        workload_ended: false,
        notices: Vec::new(),
        exec_ready: false,
        ending: false,
        ended_unseen: false,
        stop_asked: false,
    };
    std::fs::write(dir.join("state.json"), serde_json::to_string(&s).unwrap()).unwrap();
}

/// A live control socket makes the sandbox count as running. A live
/// supervisor records an active state: a socket next to a terminal state
/// with no owner reads as a supervisor that finished
/// (`SupervisorClient::is_running`), so the recorded state is made `running`.
fn listen(root: &Path, name: &str) -> Served {
    let dir = root.join(name);
    std::fs::create_dir_all(&dir).unwrap();
    let state = dir.join("state.json");
    if let Ok(raw) = std::fs::read_to_string(&state) {
        let mut s: SupervisorState = serde_json::from_str(&raw).unwrap();
        s.state = SandboxState::Running;
        s.exit_code = None;
        std::fs::write(&state, serde_json::to_string(&s).unwrap()).unwrap();
    }
    Served::at(&dir.join("control.sock"))
}

fn entry<'a>(p: &'a ImportPreview, name: &str) -> &'a ImportEntry {
    p.entries.iter().find(|e| e.name == name).unwrap()
}

#[test]
fn import_preview_lists_entries_and_conflicts() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    let root = tmp.path().join("sandboxes");
    write_state(&root, "db", "an-older-config");
    let _sock = listen(&root, "db");

    let p = preview(&file, false, None, &root).unwrap();
    assert_eq!(p.file, file.display().to_string());
    assert_eq!(p.dir, tmp.path().display().to_string());
    assert_eq!(p.error, None);
    let names: Vec<&str> = p.entries.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names, ["broken", "db", "web"], "sorted, every entry listed");

    let web = entry(&p, "web");
    assert_eq!(web.error, None);
    assert_eq!(web.agent.as_deref(), Some("claude"));
    assert_eq!(web.model.as_deref(), Some("claude-opus-4"));
    assert!(web.interactive && !web.auto_mode);
    assert_eq!(web.mcp, 1);
    assert_eq!(web.action, Some(ImportAction::Create));
    assert_eq!(web.existing, None);

    let db = entry(&p, "db");
    assert_eq!((db.cpus, db.memory_mb), (Some(1), Some(512)));
    assert_eq!(db.existing, Some(ExistingState::Running));
    assert_eq!(db.action, Some(ImportAction::Recreate), "config changed");

    let broken = entry(&p, "broken");
    assert!(
        broken.error.as_deref().unwrap().contains("prompt"),
        "{:?}",
        broken.error
    );
    assert_eq!(broken.action, None);
    assert!(
        !p.can_apply,
        "an invalid entry blocks apply, as nanosb apply"
    );

    // An unchanged running sandbox is skipped unless forced.
    let configs = load_for_apply(&fixture(tmp.path()), None);
    assert!(configs.is_err(), "the CLI loader refuses the whole file");
    std::fs::write(
        &file,
        "sandboxes:\n  db:\n    image: postgres\n    cpus: 1\n    memory: 512\n",
    )
    .unwrap();
    let configs = load_for_apply(&file, None).unwrap();
    let planned = nanosb_host::apply::plan_apply(&configs[0], &root.join("db"), false).unwrap();
    write_state(&root, "db", &planned.desired_hash);
    let p = preview(&file, false, None, &root).unwrap();
    assert_eq!(entry(&p, "db").action, Some(ImportAction::Unchanged));
    assert!(p.can_apply);
    let forced = preview(&file, true, None, &root).unwrap();
    assert_eq!(entry(&forced, "db").action, Some(ImportAction::Recreate));
}

#[test]
fn desktop_labels_do_not_change_hash() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("sandbox.yml");
    std::fs::create_dir_all(tmp.path().join("proj")).unwrap();
    std::fs::write(
        &file,
        "sandboxes:\n  web:\n    image: claude\n    type: claude\n    model: claude-opus-4\n    project:\n      path: ./proj\n",
    )
    .unwrap();
    let dir = tmp.path().join("sb/web");
    let cli = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .unwrap()
        .0;
    let desktop = load_for_apply(&file, None).unwrap();
    assert!(desktop[0].sandbox.labels.contains_key("nanosb.agent"));
    let a = nanosb_host::apply::plan_apply(&cli[0].1, &dir, false).unwrap();
    let b = nanosb_host::apply::plan_apply(&desktop[0], &dir, false).unwrap();
    assert_ne!(a.config_json, b.config_json, "the labels reach config.json");
    assert_eq!(a.desired_hash, b.desired_hash, "but not the hash");
}

#[test]
fn cli_then_desktop_apply_same_file_is_unchanged() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    std::fs::write(
        &file,
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("  broken:\n    type: codex\n    auto_mode: true\n", ""),
    )
    .unwrap();
    let root = tmp.path().join("sandboxes");
    // `nanosb apply` ran: each supervisor recorded the hash of the
    // config_json the CLI handed it (no desktop labels; env in the boot env).
    let cli = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .unwrap()
        .0;
    let mut socks = Vec::new();
    for (_, c) in &cli {
        let name = &c.sandbox.name;
        let p = nanosb_host::apply::plan_apply(c, &root.join(name), false).unwrap();
        write_state(&root, name, &config_hash(&p.config_json));
        std::fs::write(root.join(name).join("config.json"), &p.config_json).unwrap();
        socks.push(listen(&root, name));
    }
    let p = preview(&file, false, None, &root).unwrap();
    for e in &p.entries {
        assert_eq!(e.action, Some(ImportAction::Unchanged), "{}", e.name);
        assert_eq!(e.existing, Some(ExistingState::Running));
    }
}

#[test]
fn import_preview_reports_a_file_level_error() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("sandbox.yml");
    std::fs::write(&file, "sandboxes:\n  a:\n    imagee: x\n").unwrap();
    let p = preview(&file, false, None, &tmp.path().join("sb")).unwrap();
    assert!(p.error.as_deref().unwrap().contains("imagee"));
    assert!(p.entries.is_empty() && !p.can_apply);

    let missing = manifest_path(&tmp.path().join("nope")).unwrap_err();
    assert_eq!(missing.code, ApiErrorCode::NotFound);
    assert_eq!(
        manifest_path(tmp.path()).unwrap(),
        file,
        "a directory → its sandbox.yml"
    );
}

#[test]
fn import_resolves_relative_paths_like_cli() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    std::fs::write(
        &file,
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("  broken:\n    type: codex\n    auto_mode: true\n", ""),
    )
    .unwrap();
    let root = tmp.path().join("sandboxes");
    let cli = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .unwrap()
        .0;
    let cli_web = &cli.iter().find(|(k, _)| k == "web").unwrap().1;
    let p = preview(&file, false, None, &root).unwrap();
    let web = entry(&p, "web");
    let project = cli_web.sandbox.project.as_ref().unwrap().path.clone();
    assert_eq!(project, tmp.path().join("./proj"));
    assert_eq!(
        web.project.as_deref(),
        Some(project.display().to_string().as_str())
    );
    assert!(
        web.env_keys.contains(&"IMPORT_TEST_TOKEN".to_string()),
        "env_file relative to the file"
    );

    // The sample manifest: `env_file: sample.env` and `mounts: ./data`.
    let file = manifest_path(&examples()).unwrap();
    let cli = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .unwrap()
        .0;
    let p = preview(&file, false, None, &root).unwrap();
    assert_eq!(p.entries.len(), cli.len());
    for (_, c) in &cli {
        let e = entry(&p, &c.sandbox.name);
        let mounts: Vec<String> = c
            .sandbox
            .mounts
            .iter()
            .map(|m| {
                mount_label(
                    &m.host_path.display().to_string(),
                    &m.container_path,
                    m.readonly,
                )
            })
            .collect();
        assert_eq!(e.mounts, mounts, "{}", c.sandbox.name);
        let mut keys: Vec<&String> = c.sandbox.env.keys().collect();
        keys.sort();
        assert_eq!(e.env_keys.iter().collect::<Vec<_>>(), keys);
    }
    let net = entry(&p, "claude-net-mounts");
    // (`examples()` has a `..` in it; what is shown and saved has none.)
    let whole = sandbox::whole_config_file(&file).unwrap();
    let data = whole.parent().unwrap().join("./data");
    assert!(
        net.mounts[0].starts_with(&data.display().to_string()),
        "{:?}",
        net.mounts
    );
}

#[test]
fn import_preview_never_exposes_env_values() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    let p = preview(&file, false, None, &tmp.path().join("sb")).unwrap();
    let json = serde_json::to_string(&p).unwrap();
    for secret in ["tok-VALUE-1f2e", "other-VALUE-9a8b", "plain-VALUE-77c1"] {
        assert!(!json.contains(secret), "{secret} leaked: {json}");
    }
    assert!(json.contains("IMPORT_TEST_TOKEN"), "names are shown");
    assert!(
        std::env::var_os("IMPORT_TEST_TOKEN").is_none(),
        "env-file values never reach the app's environment"
    );

    let file = manifest_path(&examples()).unwrap();
    let values: Vec<String> = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .unwrap()
        .0
        .into_iter()
        .flat_map(|(_, c)| c.sandbox.env.into_values())
        .filter(|v| v.len() > 3)
        .collect();
    assert!(!values.is_empty());
    let json = serde_json::to_string(&preview(&file, false, None, &tmp.path().join("sb")).unwrap())
        .unwrap();
    for v in values {
        assert!(!json.contains(&v), "a sample.env value leaked");
    }
}

struct Harness {
    ws: Workspace,
    root: tempfile::TempDir,
    notified: AtomicUsize,
}

impl Harness {
    fn run(
        &self,
        file: &Path,
        selected: &[&str],
        apply: &ApplyFn<'_>,
    ) -> (Result<Vec<ImportResult>, ApiError>, Vec<ImportEvent>) {
        let notify = || {
            self.notified.fetch_add(1, Ordering::SeqCst);
        };
        let map = |_: &[String]| crate::commands::skills::SkillNames::default();
        let env = ImportEnv {
            ws: &self.ws,
            sandboxes_root: self.root.path().join("sandboxes"),
            recent_file: self.root.path().join("desktop/recent.json"),
            notify: &notify,
            now_ms: 7,
            home: self.root.path().to_path_buf(),
            map_skills: &map,
            broker: None,
        };
        let events = Mutex::new(Vec::new());
        let selected: Vec<String> = selected.iter().map(|s| s.to_string()).collect();
        let res = load_for_apply(file, None).and_then(|configs| {
            run_import(&env, file, configs, false, &selected, apply, &|e| {
                events.lock().unwrap().push(e)
            })
        });
        (res, events.into_inner().unwrap())
    }
}

#[test]
fn import_apply_reports_per_entry() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    std::fs::write(
        &file,
        std::fs::read_to_string(&file).unwrap().replace(
            "  broken:\n    type: codex\n    auto_mode: true\n",
            "  cache:\n    image: redis\n",
        ),
    )
    .unwrap();
    let h = Harness {
        ws: Workspace::default(),
        root: tempfile::tempdir().unwrap(),
        notified: AtomicUsize::new(0),
    };
    let applied = Mutex::new(Vec::new());
    let apply = |p: &ApplyPlan| -> Result<Option<u32>, ApplyFailure> {
        applied
            .lock()
            .unwrap()
            .push((p.name.clone(), p.rc.labels.clone()));
        if p.name == "db" {
            Err(ApplyFailure {
                error: anyhow::anyhow!(
                    "timed out waiting for sandbox to start (the supervisor was stopped)"
                ),
                spawned: None,
            })
        } else {
            // The supervisor wrote its state (the creation fingerprint).
            write_state(&h.root.path().join("sandboxes"), &p.name, "h");
            Ok(Some(9))
        }
    };

    // Only the selected entries are applied, in name order.
    let (res, events) = h.run(&file, &["web", "db"], &apply);
    let results = res.unwrap();
    let rows: Vec<(&str, ImportOutcome)> = results
        .iter()
        .map(|r| (r.name.as_str(), r.outcome))
        .collect();
    assert_eq!(
        rows,
        [
            ("db", ImportOutcome::Failed),
            ("web", ImportOutcome::Created)
        ]
    );
    assert!(
        results[0].detail.contains("timed out"),
        "the reason is shown"
    );
    assert_eq!(results[0].pane_id, None, "no pane for a failure");

    let applied = applied.into_inner().unwrap();
    assert_eq!(applied.len(), 2);
    let web_labels = &applied.iter().find(|(n, _)| n == "web").unwrap().1;
    assert_eq!(
        web_labels.get("nanosb.agent").map(String::as_str),
        Some("claude")
    );
    assert_eq!(
        web_labels.get("nanosb.model").map(String::as_str),
        Some("claude-opus-4")
    );

    let panes = h.ws.snapshot().panes;
    assert_eq!(panes.len(), 1);
    let pane = &panes[0];
    assert_eq!(results[1].pane_id, Some(pane.id));
    assert_eq!(pane.sandbox, "web");
    assert_eq!(pane.mode, PaneMode::Headless);
    assert_eq!(
        pane.project,
        Some(tmp.path().join("./proj").display().to_string())
    );
    assert!(h.ws.is_created(pane.id), "marked only after success");
    assert!(h.ws.created_sandboxes().contains_key("web"));
    assert!(h.notified.load(Ordering::SeqCst) > 0);

    let recent = crate::recent::read(&h.root.path().join("desktop/recent.json"));
    assert_eq!(recent.len(), 1);
    assert_eq!(
        recent[0].path,
        tmp.path().join("./proj").display().to_string()
    );

    let kinds: Vec<String> = events
        .iter()
        .map(|e| match e {
            ImportEvent::Applying { name } => format!("applying {name}"),
            ImportEvent::Done { result } => format!("done {}", result.name),
        })
        .collect();
    assert_eq!(
        kinds,
        ["applying db", "done db", "applying web", "done web"]
    );
}

#[test]
fn import_apply_refuses_before_touching_anything() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    let h = Harness {
        ws: Workspace::default(),
        root: tempfile::tempdir().unwrap(),
        notified: AtomicUsize::new(0),
    };
    let calls = AtomicUsize::new(0);
    let apply = |_: &ApplyPlan| -> Result<Option<u32>, ApplyFailure> {
        calls.fetch_add(1, Ordering::SeqCst);
        Ok(Some(1))
    };
    // `broken` is invalid: the whole file is refused, like `nanosb apply`.
    let (res, _) = h.run(&file, &["web"], &apply);
    assert_eq!(res.unwrap_err().code, ApiErrorCode::Conflict);

    let file = tmp.path().join("ok.yml");
    std::fs::write(&file, "sandboxes:\n  db:\n    image: postgres\n").unwrap();
    let (res, _) = h.run(&file, &["nope"], &apply);
    assert!(res.unwrap_err().message.contains("nope"));
    let (res, _) = h.run(&file, &[], &apply);
    assert_eq!(res.unwrap_err().code, ApiErrorCode::Conflict);
    assert_eq!(calls.load(Ordering::SeqCst), 0);
    assert!(h.ws.snapshot().panes.is_empty());
}

#[test]
fn desktop_import_never_sets_process_env() {
    use std::sync::atomic::AtomicBool;
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("sandbox.yml");
    std::fs::write(tmp.path().join("only.env"), "NSB_IMPORT_ONLY_7Q3Z=v\n").unwrap();
    std::fs::write(
        &file,
        "defaults:\n  image: alpine\n  env_file: only.env\nsandboxes:\n  a:\n    env:\n      X: \"${NSB_IMPORT_ONLY_7Q3Z}\"\n",
    )
    .unwrap();
    let done = AtomicBool::new(false);
    let seen = AtomicBool::new(false);
    std::thread::scope(|s| {
        s.spawn(|| {
            while !done.load(Ordering::SeqCst) {
                if std::env::var_os("NSB_IMPORT_ONLY_7Q3Z").is_some() {
                    seen.store(true, Ordering::SeqCst);
                }
            }
        });
        for _ in 0..50 {
            let p = preview(&file, false, None, &tmp.path().join("sb")).unwrap();
            assert_eq!(p.entries[0].error, None);
            let configs = load_for_apply(&file, None).unwrap();
            assert_eq!(
                configs[0].sandbox.env.get("X").map(String::as_str),
                Some("v")
            );
        }
        done.store(true, Ordering::SeqCst);
    });
    assert!(!seen.load(Ordering::SeqCst), "seen during a load");
    assert!(
        std::env::var_os("NSB_IMPORT_ONLY_7Q3Z").is_none(),
        "set after"
    );
}

#[test]
fn recreated_entry_switches_its_existing_pane_to_headless() {
    let tmp = tempfile::tempdir().unwrap();
    let file = tmp.path().join("sandbox.yml");
    std::fs::write(&file, "sandboxes:\n  web:\n    image: alpine\n").unwrap();
    let h = Harness {
        ws: Workspace::default(),
        root: tempfile::tempdir().unwrap(),
        notified: AtomicUsize::new(0),
    };
    // An interactive pane already shows "web" (e.g. attached from the table).
    let id = h.ws.add(
        crate::store::NewPane {
            sandbox: "web".into(),
            mode: PaneMode::Interactive,
            ..Default::default()
        },
        None,
    );
    h.ws.set_status(id, crate::store::PaneStatus::Connected);
    let apply = |_: &ApplyPlan| -> Result<Option<u32>, ApplyFailure> { Ok(Some(5)) };
    let (res, _) = h.run(&file, &["web"], &apply);
    let results = res.unwrap();
    assert_eq!(results[0].pane_id, Some(id), "the existing pane is reused");
    let panes = h.ws.snapshot().panes;
    assert_eq!(panes.len(), 1);
    assert_eq!(panes[0].mode, PaneMode::Headless, "no exec PTY after apply");
    assert_eq!(
        panes[0].status,
        crate::store::PaneStatus::Loading {
            step: crate::store::ATTACH_STEP.into()
        },
        "the log view (re)attaches"
    );
}

/// An import that only *started* an existing stopped sandbox (made by the
/// CLI) did not create it: its pane is not the app's (`/destroy` keeps it)
/// and the desktop's `/gc` never collects it.
#[test]
fn import_started_is_not_created() {
    let tmp = tempfile::tempdir().unwrap();
    let file = fixture(tmp.path());
    std::fs::write(
        &file,
        std::fs::read_to_string(&file)
            .unwrap()
            .replace("  broken:\n    type: codex\n    auto_mode: true\n", ""),
    )
    .unwrap();
    let h = Harness {
        ws: Workspace::default(),
        root: tempfile::tempdir().unwrap(),
        notified: AtomicUsize::new(0),
    };
    let root = h.root.path().join("sandboxes");
    // `nanosb apply` made `web` earlier; it is stopped with this config.
    let cli = sandbox::load_sandbox_files_isolated(std::slice::from_ref(&file))
        .unwrap()
        .0;
    let (_, web) = cli.iter().find(|(_, c)| c.sandbox.name == "web").unwrap();
    let p = nanosb_host::apply::plan_apply(web, &root.join("web"), false).unwrap();
    write_state(&root, "web", &config_hash(&p.config_json));
    std::fs::write(root.join("web/config.json"), &p.config_json).unwrap();
    // ... and `db` does not exist yet: the import creates it.
    let apply = |p: &ApplyPlan| -> Result<Option<u32>, ApplyFailure> {
        write_state(&root, &p.name, "h");
        Ok(Some(9))
    };
    let (res, _) = h.run(&file, &["web", "db"], &apply);
    let results = res.unwrap();
    let outcome = |n: &str| results.iter().find(|r| r.name == n).unwrap().clone();
    assert_eq!(outcome("web").outcome, ImportOutcome::Started);
    assert_eq!(outcome("db").outcome, ImportOutcome::Created);
    let web_pane = outcome("web")
        .pane_id
        .expect("a started sandbox gets a pane");
    let db_pane = outcome("db").pane_id.unwrap();
    assert!(!h.ws.is_created(web_pane), "started, not created");
    assert!(h.ws.is_created(db_pane));
    let created = h.ws.created_sandboxes();
    assert!(!created.contains_key("web"), "{created:?}");
    assert!(created.contains_key("db"));
    let c = crate::commands::gc::candidates(h.root.path(), &created, std::time::SystemTime::now());
    assert!(
        !c.mine.contains(&root.join("web")),
        "the desktop's /gc never lists it"
    );
}

// ── sandbox.yml skills → the store ───────────────────────────────────────

/// A manifest with one Claude sandbox listing `skills`.
fn skills_manifest(dir: &Path, skills: &[&str]) -> PathBuf {
    agent_manifest(dir, "claude", "    interactive: true\n", skills)
}

/// A manifest with one `agent` sandbox (`extra`: more of its YAML lines)
/// listing `skills`.
fn agent_manifest(dir: &Path, agent: &str, extra: &str, skills: &[&str]) -> PathBuf {
    let file = dir.join("sandbox.yml");
    std::fs::write(
        &file,
        format!(
            "sandboxes:\n  web:\n    image: {agent}\n    type: {agent}\n{extra}    skills: [{}]\n",
            skills.join(", ")
        ),
    )
    .unwrap();
    file
}

/// Import `file`'s `web` with the store in `home` and the catalog `client`;
/// apply materializes the plan (as the real apply) and records a state.
fn import_web(
    home: &Path,
    file: &Path,
    client: &sandbox::AgentsRegistryClient,
    settings: &crate::settings_store::SettingsStore,
) -> ImportResult {
    import_web_with(home, file, client, settings, false, &|_| {})
}

/// [`import_web`]; `fail`: the start fails after the plan was materialized;
/// `edit` changes the loaded config first (a registry agent's resolution).
fn import_web_with(
    home: &Path,
    file: &Path,
    client: &sandbox::AgentsRegistryClient,
    settings: &crate::settings_store::SettingsStore,
    fail: bool,
    edit: &dyn Fn(&mut sandbox::AgentSandboxConfig),
) -> ImportResult {
    use crate::commands::skills::tests::NOW;
    let ws = Workspace::default();
    let notify = || {};
    let map =
        |names: &[String]| crate::commands::skills::map_names(settings, home, client, names, NOW);
    let env = ImportEnv {
        ws: &ws,
        sandboxes_root: home.join("sandboxes"),
        recent_file: home.join("desktop/recent.json"),
        notify: &notify,
        now_ms: 7,
        home: home.to_path_buf(),
        map_skills: &map,
        broker: None,
    };
    let root = home.join("sandboxes");
    let apply = |p: &ApplyPlan| -> Result<Option<u32>, ApplyFailure> {
        nanosb_host::agent::materialize_plan(
            &nanosb_host::starting::claim(&p.sandbox_dir).unwrap(),
            &p.plan,
        )
        .unwrap();
        if fail {
            return Err(ApplyFailure {
                error: anyhow::anyhow!("sandbox failed to start"),
                spawned: None,
            });
        }
        write_state(&root, &p.name, "h");
        Ok(Some(9))
    };
    // The registry resolves agents only: skills that it doesn't know never
    // refuse the file.
    let mut configs = load_for_apply(file, Some(client)).unwrap();
    configs.iter_mut().for_each(edit);
    let mut results = run_import(
        &env,
        file,
        configs,
        false,
        &["web".to_string()],
        &apply,
        &|_| {},
    )
    .unwrap();
    assert_eq!(results.len(), 1);
    results.remove(0)
}

#[test]
fn import_maps_known_and_fetches_missing() {
    use crate::commands::skills::tests::{client, routes, serve, set, settings_in, NOW};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    // In the store already (a custom skill of that name).
    let known = crate::skill_store::save(
        &settings,
        home,
        crate::skill_store::SkillInput {
            name: "known".into(),
            description: "mine".into(),
            body: "my own".into(),
            ..Default::default()
        },
    )
    .unwrap();
    // A store default the file does not name: the sandbox does not get it.
    let dflt = crate::skill_store::save(
        &settings,
        home,
        crate::skill_store::SkillInput {
            name: "dflt".into(),
            body: "everywhere".into(),
            default: true,
            ..Default::default()
        },
    )
    .unwrap();
    // The cached catalog does not list `fetched` yet: one refresh finds it.
    let r = routes(&["alpha"], &[]);
    let c = client(&serve(r.clone()));
    crate::commands::skills::catalog(&settings, home, &c, false, NOW);
    set(
        &r,
        "/public.json",
        Some(
            r#"[{"name":"alpha","description":"a","path":"skills/alpha.md"},
                {"name":"fetched","description":"f","path":"skills/fetched.md"}]"#
                .into(),
        ),
    );
    set(
        &r,
        "/skills/fetched.md",
        Some("---\nname: fetched\ndescription: f\n---\n\n# fetched v1\n".into()),
    );

    let file = skills_manifest(home, &["known", "fetched"]);
    let p = preview(&file, false, Some(&c), &home.join("sandboxes")).unwrap();
    assert_eq!(entry(&p, "web").error, None, "{:?}", entry(&p, "web").error);
    assert_eq!(entry(&p, "web").skills, 2);

    let result = import_web(home, &file, &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Created, "{result:?}");
    assert!(result.skill_problems.is_empty(), "{result:?}");

    let entries = crate::skill_store::list(&settings);
    let fetched = entries.iter().find(|e| e.name == "fetched").expect("added");
    assert_eq!(
        fetched.source,
        crate::skill_store::SkillSource::Catalog {
            catalog: "public".into(),
            url: None
        }
    );
    assert_eq!(entries.len(), 3, "known was not fetched again: {entries:?}");

    // The sandbox is the app's: its picks and the files the import wrote.
    let rec = crate::sandbox_skills::load(home, "web")
        .unwrap()
        .expect("a sandbox-skills file");
    let mut picked = rec.picks.picked.clone();
    picked.sort();
    let mut want = vec![known.id.clone(), fetched.id.clone()];
    want.sort();
    assert_eq!(picked, want);
    assert_eq!(
        rec.picks.excluded,
        vec![dflt.id.clone()],
        "only the file's skills"
    );
    assert!(!home
        .join("sandboxes/web/state/.claude/skills/dflt")
        .exists());
    assert_eq!(
        rec.written,
        [
            ".claude/skills/fetched/SKILL.md",
            ".claude/skills/known/SKILL.md"
        ]
    );
    let state = home.join("sandboxes/web/state");
    for rel in &rec.written {
        assert!(state.join(rel).is_file(), "{rel} written");
    }
    let body = std::fs::read_to_string(state.join(".claude/skills/known/SKILL.md")).unwrap();
    assert!(body.contains("my own"), "store content, not the registry's");
    assert_eq!(rec.applied_hashes.get(&known.id), Some(&known.content_hash));
    assert_eq!(
        rec.applied_hashes.get(&fetched.id),
        Some(&fetched.content_hash)
    );
    assert_eq!(rec.applied_ms, 7);
}

#[test]
fn import_reports_unknown_skill() {
    use crate::commands::skills::tests::{client, routes, serve, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    // `broken` is listed but its file can't be fetched.
    let c = client(&serve(routes(&["alpha", "broken"], &["broken"])));
    let file = skills_manifest(home, &["alpha", "nope", "broken"]);

    // Neither the preview nor the import refuses the file.
    let p = preview(&file, false, Some(&c), &home.join("sandboxes")).unwrap();
    assert_eq!(entry(&p, "web").error, None, "{:?}", entry(&p, "web").error);
    assert!(p.can_apply);

    let result = import_web(home, &file, &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Created, "{result:?}");
    assert_eq!(result.skill_problems.len(), 2, "{result:?}");
    assert_eq!(result.skill_problems[0], "Unknown skill: nope");
    assert!(
        result.skill_problems[1].starts_with("broken: "),
        "{:?}",
        result.skill_problems
    );

    let names: Vec<String> = crate::skill_store::list(&settings)
        .into_iter()
        .map(|e| e.name)
        .collect();
    assert_eq!(names, ["alpha"]);
    let rec = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
    assert_eq!(rec.picks.picked.len(), 1);
    assert_eq!(rec.written, [".claude/skills/alpha/SKILL.md"]);
}

/// A store skill `name` (body `body`).
fn store_skill(
    settings: &crate::settings_store::SettingsStore,
    home: &Path,
    name: &str,
    body: &str,
) -> crate::skill_store::SkillEntry {
    crate::skill_store::save(
        settings,
        home,
        crate::skill_store::SkillInput {
            name: name.into(),
            description: format!("{name} skill"),
            body: body.into(),
            ..Default::default()
        },
    )
    .unwrap()
}

/// A registry skill (an agent definition's own).
fn registry_skill(name: &str) -> sandbox::SkillDef {
    sandbox::SkillDef {
        name: name.into(),
        description: "from the registry".into(),
        content: format!("# {name}"),
        version: String::new(),
        tags: Vec::new(),
        when_to_use: String::new(),
        allowed_tools: Vec::new(),
        user_invocable: None,
        paths: Vec::new(),
    }
}

/// The resolved registry agent `reviewer` with its own skill `review`.
fn registry_agent(c: &mut sandbox::AgentSandboxConfig) {
    let mut agent = nanosb_host::agent::resolved_or_default(c);
    agent.agent_name = "reviewer".into();
    agent.skills = vec![registry_skill("review")];
    c.agent = Some("reviewer".into());
    c.resolved_agent = Some(agent);
}

#[test]
fn imported_goose_apply_rebuilds_the_same_whole_file() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    let known = store_skill(&settings, home, "known", "my own");
    let c = client(&dead_url());
    let file = agent_manifest(
        home,
        "goose",
        "    auto_mode: true\n    prompt: \"Fix the build\"\n",
        &["known"],
    );
    let result = import_web(home, &file, &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Created, "{result:?}");
    assert!(result.skill_problems.is_empty(), "{result:?}");
    let rec = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
    assert_eq!(rec.written, [".config_goose/.goosehints"]);
    assert_eq!(rec.prompt.as_deref(), Some("Fix the build"));
    assert_eq!(rec.agent_name.as_deref(), Some("default"));
    let hints = home.join("sandboxes/web/state/.config_goose/.goosehints");
    let imported = std::fs::read(&hints).unwrap();
    assert!(String::from_utf8_lossy(&imported).contains("Fix the build"));

    // Apply with the same picks (the panel has no saved request: an empty
    // prompt) writes the very same file.
    crate::sandbox_skills::apply(
        home,
        &home.join("sandboxes/web"),
        "web",
        &crate::skill_store::list(&settings),
        &rec.picks,
        crate::sandbox_skills::Target::of(None, Some("goose")).as_ref(),
        false,
        8,
    )
    .unwrap();
    assert_eq!(std::fs::read(&hints).unwrap(), imported, "byte for byte");
    let after = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
    assert_eq!(after.prompt.as_deref(), Some("Fix the build"), "kept");
    assert_eq!(
        after.applied_hashes.get(&known.id),
        Some(&known.content_hash)
    );
}

#[test]
fn imported_registry_agent_skills_stay_out_of_the_apps_hands() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    store_skill(&settings, home, "known", "my own");
    let c = client(&dead_url());

    // Per-file agent (Claude): the registry skill's file is written but
    // not listed, so an Apply never deletes it.
    let file = skills_manifest(home, &["known"]);
    let result = import_web_with(home, &file, &c, &settings, false, &registry_agent);
    assert!(result.skill_problems.is_empty(), "{result:?}");
    let rec = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
    assert_eq!(rec.written, [".claude/skills/known/SKILL.md"]);
    assert_eq!(rec.agent_name.as_deref(), Some("reviewer"));
    let state = home.join("sandboxes/web/state");
    assert!(state.join(".claude/skills/review/SKILL.md").is_file());

    // Whole-file agent (Goose) with skills of its own: written, but the
    // app does not manage its skills (no record: read-only in the panel).
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    store_skill(&settings, home, "known", "my own");
    let file = agent_manifest(
        home,
        "goose",
        "    auto_mode: true\n    prompt: \"Review\"\n",
        &["known"],
    );
    let result = import_web_with(home, &file, &c, &settings, false, &registry_agent);
    assert_eq!(result.outcome, ImportOutcome::Created, "{result:?}");
    assert!(result.skill_problems.is_empty(), "{result:?}");
    assert_eq!(crate::sandbox_skills::load(home, "web").unwrap(), None);
    let hints = std::fs::read_to_string(home.join("sandboxes/web/state/.config_goose/.goosehints"))
        .unwrap();
    assert!(
        hints.contains("review") && hints.contains("known"),
        "{hints}"
    );
}

#[test]
fn failed_import_lists_the_files_it_wrote() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    let known = store_skill(&settings, home, "known", "my own");
    let c = client(&dead_url());
    let file = skills_manifest(home, &["known"]);

    // The plan was materialized, then the start failed.
    let result = import_web_with(home, &file, &c, &settings, true, &|_| {});
    assert_eq!(result.outcome, ImportOutcome::Failed, "{result:?}");
    let rec = crate::sandbox_skills::load(home, "web")
        .unwrap()
        .expect("what it wrote is listed");
    assert_eq!(rec.written, [".claude/skills/known/SKILL.md"]);
    assert!(home
        .join("sandboxes/web/state/.claude/skills/known/SKILL.md")
        .is_file());
    assert_eq!(rec.picks.picked, vec![known.id.clone()]);
    assert!(
        rec.applied_hashes.is_empty(),
        "not confirmed: shown as pending"
    );

    // A previous record's files stay listed; a skill whose hash is the same
    // in both stays applied.
    let other = store_skill(&settings, home, "other", "second");
    crate::sandbox_skills::save(
        home,
        "web",
        &crate::sandbox_skills::SandboxSkills {
            written: vec![".claude/skills/gone/SKILL.md".into()],
            applied_hashes: [(known.id.clone(), known.content_hash.clone())].into(),
            ..Default::default()
        },
    )
    .unwrap();
    std::fs::remove_dir_all(home.join("sandboxes")).unwrap();
    let file = skills_manifest(home, &["known", "other"]);
    let result = import_web_with(home, &file, &c, &settings, true, &|_| {});
    assert_eq!(result.outcome, ImportOutcome::Failed, "{result:?}");
    let rec = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
    assert_eq!(
        rec.written,
        [
            ".claude/skills/gone/SKILL.md",
            ".claude/skills/known/SKILL.md",
            ".claude/skills/other/SKILL.md"
        ]
    );
    assert_eq!(
        rec.applied_hashes,
        [(known.id.clone(), known.content_hash.clone())].into(),
        "{} is not confirmed",
        other.id
    );
}

#[test]
fn recreated_imported_goose_keeps_its_whole_file() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    store_skill(&settings, home, "known", "my own");
    let c = client(&dead_url());
    let file = agent_manifest(
        home,
        "goose",
        "    auto_mode: true\n    prompt: \"Fix the build\"\n",
        &["known"],
    );
    import_web(home, &file, &c, &settings);
    let dir = home.join("sandboxes/web");
    let hints = dir.join("state/.config_goose/.goosehints");
    let imported = std::fs::read(&hints).unwrap();
    let saved = crate::sandbox_skills::load(home, "web").unwrap().unwrap();

    // The app's recreate (`commands::env::recreate`): a config built again
    // without the file's prompt, then the record's agent and prompt.
    let mut config = load_for_apply(&file, Some(&c)).unwrap().remove(0);
    config.prompt = None;
    let entries = crate::skill_store::list(&settings);
    let record =
        crate::sandbox_skills::prepare_recreate(home, &entries, &saved, &mut config).unwrap();
    assert_eq!(record.prompt.as_deref(), Some("Fix the build"));
    assert_eq!(record.agent_name.as_deref(), Some("default"));
    let plan = nanosb_host::apply::plan_apply(&config, &dir, true).unwrap();
    nanosb_host::agent::materialize_plan(&nanosb_host::starting::claim(&dir).unwrap(), &plan.plan)
        .unwrap();
    crate::sandbox_skills::finish_recreate(home, &dir, "web", &saved.written, record, 9).unwrap();
    assert_eq!(
        std::fs::read(&hints).unwrap(),
        imported,
        "the recreate's own file"
    );

    // Then Apply with the same picks: still byte for byte.
    let after = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
    assert_eq!(
        after.prompt.as_deref(),
        Some("Fix the build"),
        "carried over"
    );
    crate::sandbox_skills::apply(
        home,
        &dir,
        "web",
        &entries,
        &after.picks,
        crate::sandbox_skills::Target::of(None, Some("goose")).as_ref(),
        false,
        10,
    )
    .unwrap();
    assert_eq!(std::fs::read(&hints).unwrap(), imported, "byte for byte");
}

#[test]
fn a_failed_read_only_import_drops_the_old_record() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    store_skill(&settings, home, "known", "my own");
    let c = client(&dead_url());
    // An earlier, managed import listed the whole file.
    crate::sandbox_skills::save(
        home,
        "web",
        &crate::sandbox_skills::SandboxSkills {
            written: vec![".config_goose/.goosehints".into()],
            ..Default::default()
        },
    )
    .unwrap();
    let file = agent_manifest(
        home,
        "goose",
        "    auto_mode: true\n    prompt: \"Review\"\n",
        &["known"],
    );
    let result = import_web_with(home, &file, &c, &settings, true, &registry_agent);
    assert_eq!(result.outcome, ImportOutcome::Failed, "{result:?}");
    assert_eq!(
        crate::sandbox_skills::load(home, "web").unwrap(),
        None,
        "a later Apply must not rebuild the registry agent's file"
    );
}

#[cfg(unix)]
#[test]
fn a_recreated_import_refuses_a_link_in_state() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    store_skill(&settings, home, "known", "my own");
    store_skill(&settings, home, "other", "second");
    let c = client(&dead_url());
    let result = import_web(home, &skills_manifest(home, &["known"]), &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Created, "{result:?}");
    // The guest swapped a skill folder for a link out of state/.
    let outside = tempfile::tempdir().unwrap();
    let skills = home.join("sandboxes/web/state/.claude/skills");
    std::os::unix::fs::symlink(outside.path(), skills.join("other")).unwrap();
    let file = skills_manifest(home, &["known", "other"]);
    let result = import_web(home, &file, &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Failed, "{result:?}");
    assert!(result.detail.contains("is a link"), "{result:?}");
    assert!(
        !outside.path().join("SKILL.md").exists(),
        "nothing written through the link"
    );
}

/// Windows: a skill folder swapped for a junction out of `state\` is
/// refused on a recreated import; nothing is written through it.
#[cfg(windows)]
#[test]
fn a_recreated_import_refuses_a_link_in_state_on_windows() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let tmp = tempfile::tempdir().unwrap();
    let home = tmp.path();
    let settings = settings_in(home);
    store_skill(&settings, home, "known", "my own");
    store_skill(&settings, home, "other", "second");
    let c = client(&dead_url());
    let result = import_web(home, &skills_manifest(home, &["known"]), &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Created, "{result:?}");
    let outside = tempfile::tempdir().unwrap();
    let skills = home.join("sandboxes/web/state/.claude/skills");
    crate::test_links::junction(outside.path(), &skills.join("other"));
    let file = skills_manifest(home, &["known", "other"]);
    let result = import_web(home, &file, &c, &settings);
    assert_eq!(result.outcome, ImportOutcome::Failed, "{result:?}");
    assert!(result.detail.contains("is a link"), "{result:?}");
    assert!(
        !outside.path().join("SKILL.md").exists(),
        "nothing written through the link"
    );
}

#[test]
fn imported_agents_apply_to_their_own_files_without_a_pane() {
    use crate::commands::skills::tests::{client, dead_url, settings_in};
    let c = client(&dead_url());
    for (agent, agent_type) in [
        ("codex", sandbox::AgentType::Codex),
        ("cursor", sandbox::AgentType::Cursor),
        ("goose", sandbox::AgentType::Goose),
    ] {
        let tmp = tempfile::tempdir().unwrap();
        let home = tmp.path();
        let settings = settings_in(home);
        store_skill(&settings, home, "known", "my own");
        let other = store_skill(&settings, home, "other", "second");
        let file = agent_manifest(home, agent, "    interactive: true\n", &["known"]);
        let result = import_web(home, &file, &c, &settings);
        assert_eq!(
            result.outcome,
            ImportOutcome::Created,
            "{agent}: {result:?}"
        );
        let rec = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
        assert_eq!(rec.agent_type, Some(agent_type), "{agent}");
        let state = home.join("sandboxes/web/state");
        assert!(
            rec.written.iter().all(|p| state.join(p).is_file()),
            "{agent}: {rec:?}"
        );

        // The Sandboxes drawer: no pane, no saved request.
        let mut picks = rec.picks.clone();
        picks.picked.push(other.id.clone());
        crate::sandbox_skills::apply(
            home,
            &home.join("sandboxes/web"),
            "web",
            &crate::skill_store::list(&settings),
            &picks,
            None,
            false,
            8,
        )
        .unwrap();
        let after = crate::sandbox_skills::load(home, "web").unwrap().unwrap();
        assert!(
            rec.written.iter().all(|p| after.written.contains(p)),
            "{agent}: its own files stay listed: {after:?}"
        );
        assert!(
            after.written.iter().all(|p| state.join(p).is_file()),
            "{agent}: {after:?}"
        );
        assert!(
            after.written.iter().all(|p| !p.starts_with(".claude/")),
            "{agent}: {after:?}"
        );
        assert!(!state.join(".claude/skills").exists(), "{agent}");
    }
}

/// Every project is worked on in its own folder. On Windows an entry that asks
/// for the sandbox's own disk says before Apply when that can't be.
#[test]
fn the_preview_says_where_a_plain_folder_is_worked_on() {
    let tmp = tempfile::tempdir().unwrap();
    std::fs::create_dir(tmp.path().join("folder")).unwrap();
    let file = tmp.path().join("sandbox.yml");
    let yml = "sandboxes:\n  one:\n    image: alpine\n    project:\n      path: ./folder\n    workspace:\n      mode: isolated\n  two:\n    image: alpine\n    project:\n      path: ./folder\n";
    std::fs::write(&file, yml).unwrap();
    let p = preview(&file, false, None, &tmp.path().join("sandboxes")).unwrap();
    let notice = entry(&p, "one").notice.clone();
    assert_eq!(notice.is_some(), cfg!(windows), "{notice:?}");
    assert_eq!(entry(&p, "two").notice, None);
}
