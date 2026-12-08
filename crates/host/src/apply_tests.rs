use std::cell::RefCell;

use super::*;
use crate::supervisor::SupervisorState;

#[test]
fn sha256_hex_is_the_lowercase_digest() {
    assert_eq!(
        sha256_hex("abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
}

#[test]
fn decide_action_mirrors_nanosb_apply() {
    use ApplyAction::*;
    assert_eq!(decide_action(None, "h", false, false), Created);
    assert_eq!(decide_action(None, "h", true, true), Created);
    assert_eq!(decide_action(Some("h"), "h", true, true), Recreated);
    assert_eq!(decide_action(Some("old"), "h", true, false), Recreated);
    assert_eq!(decide_action(Some("old"), "h", false, false), Recreated);
    assert_eq!(decide_action(Some("h"), "h", true, false), Unchanged);
    assert_eq!(decide_action(Some("h"), "h", false, false), Started);
    assert_eq!(Recreated.as_str(), "recreated");
}

fn config(name: &str) -> sandbox::AgentSandboxConfig {
    let mut c = sandbox::AgentSandboxConfig::default();
    c.sandbox.name = name.to_string();
    c.sandbox.image = "alpine".to_string();
    c
}

fn write_state(dir: &Path, hash: &str, state: SandboxState) {
    std::fs::create_dir_all(dir).unwrap();
    let s = SupervisorState {
        sandbox_name: "x".into(),
        state,
        pid: None,
        exit_code: Some(0),
        started_at: "t".into(),
        config_hash: hash.into(),
        exited_at_ms: None,
        supervisor_pid: None,
    };
    std::fs::write(dir.join("state.json"), serde_json::to_string(&s).unwrap()).unwrap();
}

#[test]
fn plan_apply_reads_the_saved_state() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let p = plan_apply(&config("web"), &dir, false).unwrap();
    assert_eq!(p.action, ApplyAction::Created);
    assert!(!p.running);
    assert!(!dir.exists(), "planning has no side effects");

    // Same config, stopped → started; `force` → recreated.
    write_state(&dir, &p.desired_hash, SandboxState::Stopped);
    assert_eq!(
        plan_apply(&config("web"), &dir, false).unwrap().action,
        ApplyAction::Started
    );
    assert_eq!(
        plan_apply(&config("web"), &dir, true).unwrap().action,
        ApplyAction::Recreated
    );
    // A changed config → recreated.
    write_state(&dir, "other", SandboxState::Stopped);
    assert_eq!(
        plan_apply(&config("web"), &dir, false).unwrap().action,
        ApplyAction::Recreated
    );
}

#[test]
fn config_hash_ignores_env_and_front_end_labels() {
    let base = r#"{"name":"web","image":"alpine","env":{},"labels":{}}"#;
    let h = config_hash(base);
    assert_eq!(
        h,
        config_hash(r#"{"name":"web","image":"alpine","env":{"K":"v"}}"#)
    );
    assert_eq!(
        h,
        config_hash(r#"{"name":"web","image":"alpine","labels":{"nanosb.agent":"claude"}}"#)
    );
    assert_ne!(
        h,
        config_hash(r#"{"name":"web","image":"alpine","labels":{"team":"a"}}"#),
        "user labels are configuration"
    );
    assert_ne!(h, config_hash(r#"{"name":"web","image":"debian"}"#));
    assert_eq!(config_hash("not json"), sha256_hex("not json"));
}

#[test]
fn unchanged_running_entry_with_env_plans_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.env.insert("API_KEY".into(), "sekret".into());
    let p = plan_apply(&c, &dir, false).unwrap();
    // What the supervisor records for the config_json apply hands it.
    write_state(&dir, &config_hash(&p.config_json), SandboxState::Running);
    let _sock = std::os::unix::net::UnixListener::bind(dir.join("control.sock")).unwrap();
    let again = plan_apply(&c, &dir, false).unwrap();
    assert!(again.running);
    assert_eq!(
        again.action,
        ApplyAction::Unchanged,
        "env no longer forces a recreate"
    );
    // Env lives in the boot env, not the config: an env-only change needs
    // `--force`. A real config change still recreates.
    c.sandbox.env.insert("API_KEY".into(), "rotated".into());
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Unchanged
    );
    c.sandbox.cpus += 1;
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Recreated
    );
}

#[test]
fn legacy_hash_of_running_sandbox_plans_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.env.insert("API_KEY".into(), "sekret".into());
    let p = plan_apply(&c, &dir, false).unwrap();
    // What a pre-upgrade supervisor recorded for the config_json apply handed it.
    assert_eq!(
        legacy_config_hash(&p.config_json),
        sha256_hex(&p.config_json)
    );
    assert_ne!(legacy_config_hash(&p.config_json), p.desired_hash);
    write_state(&dir, &sha256_hex(&p.config_json), SandboxState::Running);
    let _sock = std::os::unix::net::UnixListener::bind(dir.join("control.sock")).unwrap();
    let again = plan_apply(&c, &dir, false).unwrap();
    assert!(again.running);
    assert_eq!(
        again.action,
        ApplyAction::Unchanged,
        "the upgrade recreates nothing"
    );
    assert_eq!(
        plan_apply(&c, &dir, true).unwrap().action,
        ApplyAction::Recreated,
        "--force still recreates"
    );
    // A changed config is still a recreate.
    c.sandbox.cpus += 1;
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Recreated
    );
}

/// Records the backend calls.
#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    spawned: RefCell<Option<SupervisorSpawn>>,
    fail_wait: bool,
}

impl ApplyBackend for Fake {
    fn stop(&self, name: &str, _dir: &Path) -> anyhow::Result<()> {
        self.calls.borrow_mut().push(format!("stop {name}"));
        Ok(())
    }
    fn materialize(&self, _dir: &Path, _plan: &sandbox::deploy::DeployPlan) -> anyhow::Result<()> {
        self.calls.borrow_mut().push("materialize".into());
        Ok(())
    }
    fn spawn(&self, sp: &SupervisorSpawn) -> anyhow::Result<u32> {
        self.calls.borrow_mut().push(format!("spawn {}", sp.name));
        *self.spawned.borrow_mut() = Some(sp.clone());
        Ok(42)
    }
    fn wait_running(&self, name: &str, _dir: &Path) -> anyhow::Result<()> {
        self.calls.borrow_mut().push(format!("wait {name}"));
        if self.fail_wait {
            anyhow::bail!("timed out waiting for sandbox to start")
        }
        Ok(())
    }
    fn abort(&self, name: &str, pid: u32) -> String {
        self.calls.borrow_mut().push(format!("abort {name} {pid}"));
        "the supervisor was stopped".into()
    }
}

fn planned(action: ApplyAction, running: bool) -> ApplyPlan {
    let root = tempfile::tempdir().unwrap();
    let mut c = config("web");
    c.sandbox.env.insert("API_KEY".into(), "sekret".into());
    let mut p = plan_apply(&c, &root.path().join("web"), false).unwrap();
    p.action = action;
    p.running = running;
    p
}

#[test]
fn apply_planned_runs_the_cli_sequence() {
    let fake = Fake::default();
    let pid = apply_planned(
        &planned(ApplyAction::Recreated, true),
        "/p/sandbox.yml",
        &fake,
        false,
    )
    .unwrap();
    assert_eq!(pid, Some(42));
    assert_eq!(
        *fake.calls.borrow(),
        ["stop web", "materialize", "spawn web", "wait web"]
    );
    let sp = fake.spawned.borrow().clone().unwrap();
    let origin: Origin = serde_json::from_str(&sp.origin_json).unwrap();
    assert_eq!(origin.source, "manifest");
    assert_eq!(origin.manifest_path.as_deref(), Some("/p/sandbox.yml"));
    assert_eq!(origin.env_keys, ["API_KEY"]);
    assert!(
        !sp.config_json.contains("sekret") && !sp.origin_json.contains("sekret"),
        "env values go to the boot env only"
    );
    assert!(sp.boot_env_json.contains("sekret"));
}

#[test]
fn started_and_unchanged_skip_steps() {
    let fake = Fake::default();
    apply_planned(&planned(ApplyAction::Started, false), "f", &fake, false).unwrap();
    assert_eq!(*fake.calls.borrow(), ["spawn web", "wait web"]);

    let fake = Fake::default();
    let pid = apply_planned(&planned(ApplyAction::Unchanged, true), "f", &fake, false).unwrap();
    assert_eq!(pid, None);
    assert!(fake.calls.borrow().is_empty());
}

#[test]
fn a_failed_start_is_aborted_only_when_asked() {
    let fake = Fake {
        fail_wait: true,
        ..Fake::default()
    };
    let err = apply_planned(&planned(ApplyAction::Created, false), "f", &fake, false).unwrap_err();
    assert_eq!(err.spawned, Some(42), "nanosb apply leaves it running");
    assert!(!fake.calls.borrow().iter().any(|c| c.starts_with("abort")));

    let fake = Fake {
        fail_wait: true,
        ..Fake::default()
    };
    let err = apply_planned(&planned(ApplyAction::Created, false), "f", &fake, true).unwrap_err();
    assert_eq!(err.spawned, None);
    assert_eq!(fake.calls.borrow().last().unwrap(), "abort web 42");
    let msg = err.error.to_string();
    assert!(
        msg.contains("timed out") && msg.contains("supervisor was stopped"),
        "{msg}"
    );
}

#[test]
fn resolve_agent_configs_errors_on_unknown_skill_with_registry() {
    let dir = tempfile::tempdir().unwrap();
    let base = dir.path();
    std::fs::write(
        base.join("index.json"),
        r#"{ "version": "1.0", "agents": [], "skills": [
            { "name": "tdd", "description": "TDD", "tags": [], "path": "skills/tdd.md" } ] }"#,
    )
    .unwrap();
    std::fs::create_dir_all(base.join("skills")).unwrap();
    std::fs::write(
        base.join("skills/tdd.md"),
        "---\nname: tdd\ndescription: TDD\nversion: \"1.0\"\ntags: []\n---\n\n# TDD\n",
    )
    .unwrap();
    let registry = sandbox::AgentsRegistryClient::from_path(base).unwrap();
    let mut c = config("s");
    c.skills = vec!["definitely-not-a-skill".to_string()];
    let err = resolve_agent_configs(Some(&registry), vec![("s".into(), c.clone())]).unwrap_err();
    assert!(err.to_string().contains("definitely-not-a-skill"));

    c.skills = vec!["tdd".to_string()];
    let ok = resolve_agent_configs(Some(&registry), vec![("s".into(), c)]).unwrap();
    assert!(ok[0].1.resolved_agent.is_some());
}
