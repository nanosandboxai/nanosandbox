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

/// A sandbox that was told to stop is no running one: it is started again, not
/// left as it is (its config is the same).
#[test]
fn plan_apply_starts_a_sandbox_that_is_ending() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let hash = plan_apply(&config("web"), &dir, false)
        .unwrap()
        .desired_hash;
    for (ending, action) in [
        (false, ApplyAction::Unchanged),
        (true, ApplyAction::Started),
    ] {
        write_state(&dir, &hash, SandboxState::Running);
        let mut state = SupervisorClient::at(dir.clone()).read_state().unwrap();
        // This process stands for its supervisor.
        state.supervisor_pid = Some(std::process::id() as i32);
        state.ending = ending;
        std::fs::write(
            dir.join("state.json"),
            serde_json::to_string(&state).unwrap(),
        )
        .unwrap();
        let p = plan_apply(&config("web"), &dir, false).unwrap();
        assert_eq!((p.action, p.running), (action, !ending));
    }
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
    // What the supervisor records for the config_json and env apply hands it
    // (no salt yet: the config hash alone).
    write_state(&dir, &config_hash(&p.config_json), SandboxState::Running);
    let _sock = nanosb_platform::local::LocalListener::bind(&dir.join("control.sock")).unwrap();
    let again = plan_apply(&c, &dir, false).unwrap();
    assert!(again.running);
    assert_eq!(again.action, ApplyAction::Unchanged);
    // A real config change still recreates.
    c.sandbox.cpus += 1;
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Recreated
    );
}

/// The supervisor's recorded hash for `c` in `dir` (with its salt).
fn record(c: &sandbox::AgentSandboxConfig, dir: &Path, state: SandboxState) {
    let p = plan_apply(c, dir, false).unwrap();
    let salt = read_env_salt(dir);
    let h = recorded_hash(&p.config_json, &p.rc.env, salt.as_ref());
    assert_eq!(h, p.desired_hash);
    write_state(dir, &h, state);
}

#[test]
fn env_change_recreates() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.env.insert("API_KEY".into(), "sekret".into());
    ensure_env_salt(&dir).unwrap();
    record(&c, &dir, SandboxState::Running);
    let _sock = nanosb_platform::local::LocalListener::bind(&dir.join("control.sock")).unwrap();
    c.sandbox.env.insert("API_KEY".into(), "rotated".into());
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Recreated,
        "env changes are detected again"
    );
    // An added variable too.
    c.sandbox.env.insert("API_KEY".into(), "sekret".into());
    c.sandbox.env.insert("OTHER".into(), "x".into());
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Recreated
    );
}

#[test]
fn same_env_is_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.env.insert("B".into(), "2".into());
    c.sandbox.env.insert("A".into(), "1".into());
    ensure_env_salt(&dir).unwrap();
    record(&c, &dir, SandboxState::Running);
    let _sock = nanosb_platform::local::LocalListener::bind(&dir.join("control.sock")).unwrap();
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Unchanged
    );
    // Stopped with the same env: started, not recreated.
    record(&c, &dir, SandboxState::Stopped);
    drop(_sock);
    let _ = std::fs::remove_file(dir.join("control.sock"));
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Started
    );
}

#[test]
fn missing_salt_is_unchanged() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.env.insert("API_KEY".into(), "sekret".into());
    // Recorded by a supervisor with a salt, then the salt went missing
    // (or: recorded before env digests, then a salt appeared).
    ensure_env_salt(&dir).unwrap();
    record(&c, &dir, SandboxState::Running);
    std::fs::remove_file(dir.join(ENV_SALT_FILE)).unwrap();
    // Planned three times: each plan connects, as to a live supervisor.
    let _sock = crate::test_endpoint::serve(&dir.join("control.sock"));
    c.sandbox.env.insert("API_KEY".into(), "rotated".into());
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Unchanged,
        "unknown env: no spurious recreate"
    );
    // A pre-digest hash (config only) with a salt present: also unknown.
    write_state(
        &dir,
        &config_hash(&plan_apply(&c, &dir, false).unwrap().config_json),
        SandboxState::Running,
    );
    ensure_env_salt(&dir).unwrap();
    assert_eq!(
        plan_apply(&c, &dir, false).unwrap().action,
        ApplyAction::Unchanged
    );
}

#[test]
fn state_json_contains_no_env_values() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox
        .env
        .insert("API_KEY".into(), "sekret-value-123".into());
    ensure_env_salt(&dir).unwrap();
    record(&c, &dir, SandboxState::Running);
    let state = std::fs::read_to_string(dir.join("state.json")).unwrap();
    assert!(state.contains("+env:"), "{state}");
    assert!(!state.contains("sekret-value-123"), "{state}");
    assert!(!state.contains("API_KEY"), "{state}");
}

#[test]
fn env_salt_is_private_and_stable() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    assert_eq!(read_env_salt(&dir), None);
    ensure_env_salt(&dir).unwrap();
    let salt = read_env_salt(&dir).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(dir.join(ENV_SALT_FILE))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    ensure_env_salt(&dir).unwrap();
    assert_eq!(read_env_salt(&dir), Some(salt), "never replaced");
    // A damaged salt is replaced.
    std::fs::write(dir.join(ENV_SALT_FILE), "short").unwrap();
    ensure_env_salt(&dir).unwrap();
    assert!(read_env_salt(&dir).is_some());
    // Different salts give different digests of the same env.
    let other = root.path().join("other");
    ensure_env_salt(&other).unwrap();
    let env: std::collections::HashMap<String, String> =
        [("K".to_string(), "v".to_string())].into();
    assert_ne!(
        env_digest(&read_env_salt(&dir).unwrap(), &env),
        env_digest(&read_env_salt(&other).unwrap(), &env)
    );
}

#[test]
fn hmac_matches_rfc_4231() {
    // RFC 4231 test case 2.
    let mac: String = hmac_sha256(b"Jefe", b"what do ya want for nothing?")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(
        mac,
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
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
    let _sock = nanosb_platform::local::LocalListener::bind(&dir.join("control.sock")).unwrap();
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

/// v0.3.0 goes on saying that a sandbox runs whose VM could not start: an apply of the
/// same file makes it run.
#[cfg(unix)]
#[test]
fn a_running_sandbox_without_its_vm_is_made_again() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.disk_quota_mb = 100;
    let hash = config_hash(&plan_apply(&c, &dir, false).unwrap().config_json);
    let _sock = crate::test_endpoint::serve(&dir_of_state(&dir, &hash).join("control.sock"));
    // Larger than its `disk`: told by what is done in the end.
    let disk = std::fs::File::create(dir.join("rw.ext4")).unwrap();
    disk.set_len(512 << 20).unwrap();
    let action = |pid: u32, created: Option<u64>| {
        let file = dir.join("state.json");
        let mut state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        state["pid"] = pid.into();
        state["supervisor_created"] = created.into();
        std::fs::write(&file, state.to_string()).unwrap();
        let plan = plan_apply(&c, &dir, false).unwrap();
        let told = plan.notice.unwrap_or_default().contains("keeps its 512 MB");
        assert_eq!(told, plan.action == ApplyAction::Recreated);
        plan.action
    };
    let mut ended = std::process::Command::new("true").spawn().unwrap();
    ended.wait().unwrap();
    assert_eq!(action(std::process::id(), None), ApplyAction::Unchanged);
    assert_eq!(action(ended.id(), None), ApplyAction::Recreated);
    // A later version says itself what became of its VM.
    assert_eq!(action(ended.id(), Some(1)), ApplyAction::Unchanged);
}

/// `nanosb apply` of v0.3.0 gave a sandbox no `mounts:`. What it runs is left alone, and
/// the user is told that they are not there, and how it gets them.
#[cfg(unix)]
#[test]
fn an_apply_says_what_a_run_of_v0_3_0_goes_without() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    let data = sandbox::Mount::virtiofs(root.path(), "/data");
    c.sandbox.mounts.push(data);
    let plan = plan_apply(&c, &dir, false).unwrap();
    let hash = config_hash(&plan.config_json);
    let dir = dir_of_state(&dir, &hash);
    std::fs::write(dir.join("config.json"), &plan.config_json).unwrap();
    let said = |running: bool| {
        let _sock = running.then(|| crate::test_endpoint::serve(&dir.join("control.sock")));
        let plan = plan_apply(&c, dir, false).unwrap();
        let want = match running {
            true => ApplyAction::Unchanged,
            false => ApplyAction::Started,
        };
        assert_eq!(plan.action, want);
        plan.notice
    };
    let notice = said(true).unwrap();
    for part in ["`mounts:` are not in it", "`nanosb stop web`"] {
        assert!(notice.contains(part), "{part}: {notice}");
    }
    let _ = std::fs::remove_file(dir.join("control.sock"));
    assert_eq!(said(false), None, "its next start mounts them");
}

/// The process of a VM stays when one of its devices could not be started, and nothing
/// goes on in it. The log goes on through restarts in place: only a failure of the VM
/// that runs now counts, and only while nothing else speaks for it. The sandbox's root
/// goes with a recreate.
#[cfg(unix)]
#[test]
fn only_a_vm_that_hangs_since_its_start_is_made_again() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let c = config("web");
    let hash = config_hash(&plan_apply(&c, &dir, false).unwrap().config_json);
    let _sock = crate::test_endpoint::serve(&dir_of_state(&dir, &hash).join("control.sock"));
    let me = std::process::id();
    let logs = dir.join("logs");
    std::fs::create_dir_all(&logs).unwrap();
    let state = |created: Option<u64>| {
        let file = dir.join("state.json");
        let mut state: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
        state["pid"] = me.into();
        state["supervisor_created"] = created.into();
        std::fs::write(&file, state.to_string()).unwrap();
    };
    state(None);
    // As v0.3.0 writes it (its log has colors), a second after the console's files.
    let at = chrono::Utc::now() + chrono::Duration::seconds(1);
    let line = |text: &str| {
        let at = at.to_rfc3339_opts(chrono::SecondsFormat::Micros, true);
        format!("\u{1b}[2m{at}\u{1b}[0m \u{1b}[32m INFO\u{1b}[0m \u{1b}[2mruntime::runtime::libkrun\u{1b}[0m\u{1b}[2m:\u{1b}[0m {text}\n")
    };
    let started = |pid: u32| {
        line(&format!(
            "VM (next mode) started for sandbox '91e5b331-aa' (pid: {pid})"
        ))
    };
    let failed = [
        "[vm-91e5b331] thread 'fc_vcpu 0' (81918090) panicked at src/devices/src/virtio/mmio.rs:320:14:",
        "[vm-91e5b331] Failed to activate device: BadActivate",
        "[vm-91e5b331] note: run with `RUST_BACKTRACE=1` environment variable to display a backtrace",
    ]
    .map(line)
    .concat();
    let planned = |log: &[&str]| {
        for file in ["stdout.log", "stderr.log", "console.log"] {
            std::fs::write(logs.join(file), "").unwrap();
        }
        std::fs::write(logs.join("supervisor.log"), log.concat()).unwrap();
        plan_apply(&c, &dir, false).unwrap()
    };
    let hangs = |log: &[&str]| planned(log).action == ApplyAction::Recreated;
    let (now, before) = (started(me), started(1));
    assert!(hangs(&[&now, &failed]));
    assert!(
        hangs(&[&before, &failed, &now, &failed]),
        "none of its starts worked"
    );

    // An old failure, and the VM that runs now works.
    let plan = planned(&[&before, &failed, &now]);
    assert_eq!((plan.action, plan.notice), (ApplyAction::Unchanged, None));
    // An earlier start worked: its files are in the root. And what no one can tell.
    let left_alone = |log: &[&str]| {
        let plan = planned(log);
        let said = plan.notice.unwrap_or_default();
        assert_eq!(plan.action, ApplyAction::Unchanged, "{said}");
        for part in ["left as it is", "--force --sandbox web", "/root"] {
            assert!(said.contains(part), "{part}: {said}");
        }
    };
    left_alone(&[&before, &now, &failed]);
    left_alone(&[&before, &failed]);
    left_alone(&[&failed]);
    left_alone(&[&now, "Failed to activate device: BadActivate\n"]);
    // Its console spoke since.
    planned(&[&now, &failed]);
    let console = std::fs::File::options()
        .append(true)
        .open(logs.join("console.log"));
    let later = std::time::SystemTime::now() + std::time::Duration::from_secs(5);
    console.unwrap().set_modified(later).unwrap();
    let plan = plan_apply(&c, &dir, false).unwrap();
    assert_eq!(plan.action, ApplyAction::Unchanged);
    assert!(plan.notice.unwrap().contains("left as it is"));
    // An exec channel, which could be asked.
    let config = std::fs::read(dir.join("config.json")).ok();
    std::fs::write(dir.join("config.json"), r#"{"vsock_socket": "/x"}"#).unwrap();
    left_alone(&[&now, &failed]);
    match config {
        Some(was) => std::fs::write(dir.join("config.json"), was).unwrap(),
        None => std::fs::remove_file(dir.join("config.json")).unwrap(),
    }
    // A later version says itself what became of its VM.
    state(Some(1));
    let plan = planned(&[&now, &failed]);
    assert_eq!((plan.action, plan.notice), (ApplyAction::Unchanged, None));
}

#[cfg(unix)]
fn dir_of_state<'a>(dir: &'a Path, hash: &str) -> &'a Path {
    write_state(dir, hash, SandboxState::Running);
    dir
}

/// Records the backend calls.
#[derive(Default)]
struct Fake {
    calls: RefCell<Vec<String>>,
    spawned: RefCell<Option<SupervisorSpawn>>,
    /// Whether the start was claimed as one after a stop.
    stopped: std::cell::Cell<Option<bool>>,
    fail_wait: bool,
}

impl ApplyBackend for Fake {
    fn make_home(
        &self,
        home: &crate::home_volume::Home,
        dir: &Path,
    ) -> anyhow::Result<crate::home_volume::Claim> {
        self.calls
            .borrow_mut()
            .push(format!("home {}", home.volume));
        let volumes = crate::volumes::VolumeRegistry::with_root(dir.join("volumes"));
        home.make(&volumes, &|_| None)
    }
    fn stop(&self, name: &str, _dir: &Path) -> anyhow::Result<()> {
        self.calls.borrow_mut().push(format!("stop {name}"));
        Ok(())
    }
    fn claim(&self, dir: &Path, stopped: bool) -> anyhow::Result<StartClaim> {
        self.stopped.set(Some(stopped));
        crate::starting::claim(dir)
    }
    fn materialize(
        &self,
        _: &StartClaim,
        _plan: &sandbox::deploy::DeployPlan,
    ) -> anyhow::Result<()> {
        self.calls.borrow_mut().push("materialize".into());
        Ok(())
    }
    fn spawn(&self, sp: &SupervisorSpawn, _: &StartClaim) -> anyhow::Result<Spawned> {
        self.calls.borrow_mut().push(format!("spawn {}", sp.name));
        *self.spawned.borrow_mut() = Some(sp.clone());
        Ok(Spawned::new(42, None))
    }
    fn wait_running(&self, name: &str, _dir: &Path, _: &Spawned) -> anyhow::Result<()> {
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
    assert_eq!(fake.stopped.get(), Some(true));
    let sp = fake.spawned.borrow().clone().unwrap();
    let origin: Origin = serde_json::from_str(&sp.origin_json).unwrap();
    assert_eq!(origin.source, "manifest");
    // (Whole, as this system says it: with the drive on Windows.)
    let whole = std::path::absolute("/p/sandbox.yml").unwrap();
    assert_eq!(origin.manifest_path.as_deref(), whole.to_str());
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
    assert_eq!(fake.stopped.get(), Some(false));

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

fn docker_config() -> sandbox::AgentSandboxConfig {
    let mut c = config("d");
    c.sandbox.docker = Some(runtime_config::DockerConfig {
        enabled: true,
        data_size_bytes: runtime_config::DOCKER_MIN_DATA_SIZE_BYTES,
        ..Default::default()
    });
    c
}

/// `nanosb apply` on a running, unchanged Docker sandbox must not touch its
/// live `exec.sock` (the libkrun listener) or the staged exec-agent the
/// guest is executing: planning is pure, and the plan carries the Docker
/// wiring so the hash covers it.
#[test]
fn plan_of_an_unchanged_docker_sandbox_has_no_side_effects() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("d");
    std::fs::create_dir_all(dir.join("agent")).unwrap();
    std::fs::write(dir.join("exec.sock"), b"live listener").unwrap();
    std::fs::write(dir.join("agent/exec-agent"), b"running agent").unwrap();
    let c = docker_config();
    let first = plan_apply(&c, &dir, false).unwrap();
    assert!(first
        .rc
        .mounts
        .iter()
        .any(|m| m.container_path == "/var/lib/docker" && m.disk_image.is_some()));
    // Unix: Docker plans the resident exec agent. Windows: the exec
    // channel is always wired and the agent boots the disk image.
    let agent = cfg!(unix).then_some("/agent/exec-agent");
    assert_eq!(first.rc.exec_agent.as_deref(), agent);
    assert_eq!(first.docker.agent_mount.is_some(), cfg!(unix));
    if cfg!(unix) {
        assert!(first.extra_mounts_json.starts_with(r#"[{"tag":"agent""#));
    }
    write_state(&dir, &first.desired_hash, SandboxState::Running);
    let again = plan_apply(&c, &dir, false).unwrap();
    assert_eq!(again.desired_hash, first.desired_hash);
    assert_eq!(
        std::fs::read(dir.join("exec.sock")).unwrap(),
        b"live listener"
    );
    assert_eq!(
        std::fs::read(dir.join("agent/exec-agent")).unwrap(),
        b"running agent"
    );
    assert!(!dir.join("docker-data.img").exists());
}

/// A real apply creates the Docker files only right before the spawn, and
/// creating them does not change the plan: a later dry run plans the same
/// hash.
#[test]
fn apply_materializes_docker_before_the_spawn_and_keeps_the_hash() {
    let _env = crate::GUEST_BIN_ENV_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let root = tempfile::tempdir().unwrap();
    let guest_bin = root.path().join("guest-bin");
    std::fs::create_dir_all(&guest_bin).unwrap();
    std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
    std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
    let dir = root.path().join("d");
    let c = docker_config();
    let first = plan_apply(&c, &dir, false).unwrap();
    assert_eq!(first.action, ApplyAction::Created);
    let fake = Fake::default();
    let res = apply_planned(&first, "/p/sandbox.yml", &fake, false);
    let dry = plan_apply(&c, &dir, false);
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    assert_eq!(res.unwrap(), Some(42));
    assert!(dir.join("docker-data.img").exists());
    assert_eq!(dir.join("agent/exec-agent").exists(), cfg!(unix));
    assert_eq!(dry.unwrap().desired_hash, first.desired_hash);
}

/// Without a home volume, which has tests of its own.
fn project_config(path: &Path) -> sandbox::AgentSandboxConfig {
    let mut c = config("web");
    c.home_volume = sandbox::HomeVolume::Off;
    c.sandbox.project = Some(runtime_config::ProjectConfig {
        path: path.to_path_buf(),
        branch: None,
        mount_point: "/work".into(),
        auto_sync: false,
    });
    c
}

/// A sandbox from before projects had a folder of their own keeps its project at
/// the guest home, and is not made again. A new one gets the folder.
#[test]
fn an_older_sandbox_keeps_its_project_at_the_home() {
    let root = tempfile::tempdir().unwrap();
    let (dir, project) = (root.path().join("web"), root.path().join("my-app"));
    std::fs::create_dir(&project).unwrap();
    let mut c = project_config(&project);
    c.sandbox.place_project();
    let at = |p: &ApplyPlan| {
        let project = p.rc.project.as_ref().unwrap().mount_point.clone();
        (project, p.rc.workdir.clone())
    };
    let own = "/home/developer/my-app".to_string();
    #[cfg(unix)]
    let home_of_agent = "/home/developer".to_string();
    assert_eq!(
        at(&plan_apply(&c, &dir, false).unwrap()),
        (own.clone(), own)
    );

    // As the older version made it from the same file.
    let home = "/home/developer".to_string();
    let mut old = c.clone();
    old.sandbox.project.as_mut().unwrap().mount_point = home.clone();
    old.sandbox.workdir = home.clone();
    let made = plan_apply(&old, &dir, false).unwrap();
    write_state(&dir, &made.desired_hash, SandboxState::Stopped);
    std::fs::write(dir.join("config.json"), &made.config_json).unwrap();
    let p = plan_apply(&c, &dir, false).unwrap();
    assert_eq!(at(&p), (home.clone(), home));
    assert_eq!(p.action, ApplyAction::Started, "it is not made again");
    assert!(p.notice.unwrap().contains("it stays there"));
    assert_eq!(p.desired_hash, made.desired_hash);

    // One of this version, whose project the file names by a link to it.
    #[cfg(unix)]
    {
        let link = root.path().join("the-link");
        std::os::unix::fs::symlink(&project, &link).unwrap();
        let new = plan_apply(&c, &root.path().join("new"), false).unwrap();
        let dir = root.path().join("new");
        write_state(&dir, &new.desired_hash, SandboxState::Stopped);
        std::fs::write(dir.join("config.json"), &new.config_json).unwrap();
        let mut linked = c.clone();
        linked.sandbox.project.as_mut().unwrap().path = link;
        linked.sandbox.workdir = home_of_agent.clone();
        linked.sandbox.place_project();
        let p = plan_apply(&linked, &dir, false).unwrap();
        let own = "/home/developer/my-app".to_string();
        assert_eq!((at(&p), p.notice), ((own.clone(), own), None));
    }

    // The file names the place: no notice. Another place moves it, as before.
    assert_eq!(plan_apply(&old, &dir, false).unwrap().notice, None);
    old.sandbox.project.as_mut().unwrap().mount_point = "/work".into();
    let moved = plan_apply(&old, &dir, false).unwrap();
    assert_eq!(moved.action, ApplyAction::Recreated);
}

/// A stopped sandbox of [`project_config`], as an earlier version made it on
/// Windows: with a copy of its project on its own disk.
fn write_copy(dir: &Path, project: &Path, hash: &str) {
    write_state(dir, hash, SandboxState::Stopped);
    let c = serde_json::json!({"project": {"path": project, "mount_point": "/work"}});
    std::fs::write(dir.join("config.json"), c.to_string()).unwrap();
    std::fs::write(dir.join("deploy.json"), r#"{"extra_mounts_json":"[]"}"#).unwrap();
}

/// What a new sandbox of `c` works on, planned for Windows or not: the host
/// folder mounted read-write at the project's place, unless `c`'s config has the
/// runtime clone it to the sandbox's disk.
fn works_in(c: &sandbox::AgentSandboxConfig, dir: &Path, windows: bool) -> (PathBuf, ApplyPlan) {
    let p = plan_apply_on(c, dir, false, windows).unwrap();
    let mounts: Vec<runtime_config::ExtraMount> =
        serde_json::from_str(&p.extra_mounts_json).unwrap();
    let at = mounts.iter().find(|m| m.target == "/work").unwrap();
    assert!(!at.readonly);
    (PathBuf::from(&at.host_path), p)
}

/// One rule on every system: `nanosb apply` works in the project folder itself,
/// whatever is in it and whatever the file says of a branch or a mode. The one
/// exception is Windows with `mode: isolated` written for a git repository.
#[test]
fn apply_works_in_the_project_folder_on_every_system() {
    use runtime_config::WorkspaceMode::{Isolated, Shared};
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sandboxes/web");
    let (repo, several, plain) = (
        root.path().join("repo"),
        root.path().join("several"),
        root.path().join("plain"),
    );
    for d in [repo.join(".git"), several.join("a/.git"), plain.clone()] {
        std::fs::create_dir_all(d).unwrap();
    }
    for folder in [&repo, &several, &plain] {
        let unsaid = project_config(folder);
        let mut branch = unsaid.clone();
        branch.sandbox.project.as_mut().unwrap().branch = Some("sb/x".into());
        let mut shared = unsaid.clone();
        shared.sandbox.workspace_mode = Shared;
        for c in [&unsaid, &branch, &shared] {
            for windows in [false, true] {
                let (at, p) = works_in(c, &dir, windows);
                assert_eq!((&at, &p.notice), (folder, &None), "windows: {windows}");
                // The Windows runtime mounts what is planned only when told so.
                assert!(!windows || p.config_json.contains(r#""workspace_mode":"shared""#));
            }
        }
        let mut isolated = unsaid.clone();
        isolated.own_disk = true;
        let (at, p) = works_in(&isolated, &dir, false);
        assert_eq!((&at, p.notice), (folder, None));
        let (_, p) = works_in(&isolated, &dir, true);
        if *folder == repo {
            assert_eq!((p.rc.workspace_mode, p.notice), (Isolated, None));
        } else {
            assert_eq!(p.rc.workspace_mode, Shared);
            let notice = p.notice.unwrap();
            assert!(notice.contains("works in the folder itself"), "{notice}");
        }
    }
    // Elsewhere nothing changed: an update makes no sandbox again.
    let (_, p) = works_in(&project_config(&repo), &dir, false);
    assert!(p.config_json.contains(r#""workspace_mode":"isolated""#));
}

/// A sandbox made while its own disk was the default keeps it: the same file
/// starts it unchanged, and `apply` says how to change over.
#[test]
fn apply_on_windows_keeps_the_disk_a_sandbox_has() {
    use runtime_config::WorkspaceMode::Isolated;
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sandboxes/web");
    let repo = root.path().join("repo");
    let head = crate::deploy::tests::saved_project(&repo);
    let c = project_config(&repo);
    let before = plan_apply_on(&c, &dir, false, false).unwrap();
    write_copy(&dir, &repo, &before.desired_hash);
    for (saved, says) in [(false, "each stop saves"), (true, "refs/nanosb/a1")] {
        if saved {
            let saved = (head.clone(), "refs/nanosb/a1".to_string());
            crate::deploy::record_work(&dir, "t", Ok(saved)).unwrap();
        }
        let p = plan_apply_on(&c, &dir, false, true).unwrap();
        assert_eq!(
            (p.action, p.rc.workspace_mode),
            (ApplyAction::Started, Isolated)
        );
        let notice = p.notice.clone().unwrap();
        for part in [
            says,
            "keeps it",
            "rm --discard-unsaved web",
            "`mode: isolated`",
        ] {
            assert!(notice.contains(part), "{part}: {notice}");
        }
        apply_planned_on(&p, "f", &Fake::default(), false, true).unwrap();
    }
    // Written in the file: as it says, and nothing to tell.
    let mut said = c.clone();
    said.own_disk = true;
    let p = plan_apply_on(&said, &dir, false, true).unwrap();
    assert_eq!((p.action, p.notice), (ApplyAction::Started, None));
}

/// A sandbox an earlier version made with a copy of such a folder keeps working
/// on it: the same file starts it, and never hides the copy behind a share.
#[test]
fn apply_on_windows_keeps_an_earlier_copy() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sandboxes/web");
    let (folder, other) = (root.path().join("folder"), root.path().join("other"));
    std::fs::create_dir_all(&folder).unwrap();
    std::fs::create_dir_all(&other).unwrap();
    let c = project_config(&folder);
    // As the earlier version planned it: isolated.
    let earlier = plan_apply_on(&c, &dir, false, false).unwrap();
    write_copy(&dir, &folder, &earlier.desired_hash);
    let p = plan_apply_on(&c, &dir, false, true).unwrap();
    assert_eq!(p.action, ApplyAction::Started);
    let notice = p.notice.clone().unwrap();
    assert!(notice.contains("Copy out what you need"), "{notice}");
    apply_planned_on(&p, "f", &Fake::default(), false, true).unwrap();

    // Another project, or the file's own `mode: shared`: the copy would be
    // hidden, and a remove would ask no more.
    let mut shared = c.clone();
    shared.sandbox.workspace_mode = runtime_config::WorkspaceMode::Shared;
    for changed in [project_config(&other), shared, config("web")] {
        let p = plan_apply_on(&changed, &dir, false, true).unwrap();
        assert_eq!(p.action, ApplyAction::Recreated);
        let fake = Fake::default();
        let err = apply_planned_on(&p, "f", &fake, false, true).unwrap_err();
        let why = err.error.to_string();
        assert!(why.contains("copy out what you need"), "{why}");
        assert!(fake.calls.borrow().is_empty(), "nothing is written");
        // Elsewhere nothing is on the sandbox's disk alone.
        apply_planned_on(&p, "f", &Fake::default(), false, false).unwrap();
    }
}

/// A repository's isolated workspace never gives way to another one unasked:
/// nobody would ask about its disk any more.
#[test]
fn apply_on_windows_leaves_no_unsaved_work_behind() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("sandboxes/web");
    let repo = root.path().join("repo");
    let head = crate::deploy::tests::saved_project(&repo);
    write_copy(&dir, &repo, "h");
    let mut shared = project_config(&repo);
    // The same workspace goes on with what is on the disk.
    let p = plan_apply_on(&shared, &dir, false, true).unwrap();
    apply_planned_on(&p, "f", &Fake::default(), false, true).unwrap();
    shared.sandbox.workspace_mode = runtime_config::WorkspaceMode::Shared;
    let p = plan_apply_on(&shared, &dir, false, true).unwrap();
    let err = apply_planned_on(&p, "f", &Fake::default(), false, true).unwrap_err();
    let why = err.error.to_string();
    assert!(
        why.contains("not all in the project") && why.contains("nanosb stop web"),
        "{why}"
    );
    let saved = (head.clone(), "refs/nanosb/a1".to_string());
    crate::deploy::record_work(&dir, "t", Ok(saved)).unwrap();
    // Saved: still not everything (what git ignores), so the user decides.
    let err = apply_planned_on(&p, "f", &Fake::default(), false, true).unwrap_err();
    let why = err.error.to_string();
    assert!(
        why.contains("refs/nanosb/a1") && why.contains("rm --discard-unsaved web"),
        "{why}"
    );
    // Another disk size leaves it. A new disk at every start would not have it.
    std::fs::write(dir.join("rw.ext4"), "disk of another size").unwrap();
    let mut other = project_config(&repo);
    assert!(!plan_apply_on(&other, &dir, false, true).unwrap().refused);
    other.sandbox.fresh_rootfs = true;
    let p = plan_apply_on(&other, &dir, false, true).unwrap();
    let fake = Fake::default();
    let err = apply_planned_on(&p, "f", &fake, false, true).unwrap_err();
    let why = err.error.to_string();
    assert!(why.contains("would start it on another disk"), "{why}");
    // The dry run and the preview say so too.
    assert_eq!((p.refused, p.notice.as_deref()), (true, Some(why.as_str())));
    assert!(fake.calls.borrow().is_empty());
    std::fs::remove_file(dir.join("rw.ext4")).unwrap();
    let same = plan_apply_on(&project_config(&repo), &dir, false, true).unwrap();
    assert!(!same.refused);
    apply_planned_on(&same, "f", &Fake::default(), false, true).unwrap();
}

/// An earlier version saved a relative project path as the file was named. A
/// sandbox with that project on its own disk goes on with it, and what looks for
/// its work finds the folder by its whole path from then on.
#[test]
fn apply_on_windows_knows_a_disk_by_the_old_name_of_its_project() {
    use runtime_config::WorkspaceMode::Isolated;
    let root = tempfile::tempdir().unwrap();
    let work = std::path::absolute(root.path()).unwrap().join("work");
    let dir = root.path().join("sandboxes/web");
    std::fs::create_dir_all(work.join("app/.git")).unwrap();
    std::fs::create_dir_all(work.join("other/app/.git")).unwrap();
    let from_file = |project: &str| {
        let mut c = project_config(&work.join(project));
        c.config_dir = Some(work.clone());
        c
    };
    let mut old = plan_apply_on(&from_file("app"), &dir, false, false)
        .unwrap()
        .rc;
    old.project.as_mut().unwrap().path = Path::new("work").join("app");
    let old = serde_json::to_string(&old).unwrap();
    let record = || {
        write_state(&dir, &config_hash(&old), SandboxState::Stopped);
        std::fs::write(dir.join("config.json"), &old).unwrap();
        let origin = Origin::manifest(Some("work/sandbox.yml".into()), Vec::new());
        std::fs::write(dir.join("origin.json"), origin.to_json()).unwrap();
    };
    record();
    let p = plan_apply_on(&from_file("app"), &dir, false, true).unwrap();
    assert_eq!((p.action, p.refused), (ApplyAction::Started, false));
    assert_eq!(p.rc.workspace_mode, Isolated);
    apply_planned_on(&p, "f", &Fake::default(), false, true).unwrap();
    crate::deploy::refuse_disk_loss_on(&dir, &p.rc, true).unwrap();

    // Another folder with the same end is another project.
    record();
    let p = plan_apply_on(&from_file("other/app"), &dir, false, true).unwrap();
    assert!(p.refused, "{:?}", p.action);
}

/// The same project copied to another folder, with a manifest that an earlier version
/// saved as `sandbox.yml`: the sandbox works in the folder it was applied in, which its
/// supervisor is still in on Linux. Where that is not known it is said.
#[cfg(unix)]
#[test]
fn a_copy_of_the_project_is_another_folder() {
    let root = tempfile::tempdir().unwrap();
    let root = root.path().canonicalize().unwrap();
    let (first, copy) = (root.join("first"), root.join("copy"));
    for folder in [&first, &copy] {
        std::fs::create_dir_all(folder.join("app/.git")).unwrap();
        std::fs::write(folder.join("sandbox.yml"), "").unwrap();
    }
    let dir = root.join("sandboxes/web");
    let from = |folder: &Path| {
        let mut c = project_config(&folder.join("app"));
        c.config_dir = Some(folder.to_path_buf());
        c
    };
    let mut old = plan_apply(&from(&first), &dir, false).unwrap().rc;
    old.project.as_mut().unwrap().path = PathBuf::from("app");
    let old = serde_json::to_string(&old).unwrap();
    write_state(&dir, &config_hash(&old), SandboxState::Running);
    std::fs::write(dir.join("config.json"), &old).unwrap();
    std::fs::write(dir.join("rw.ext4"), "").unwrap();
    let origin = Origin::manifest(Some("sandbox.yml".into()), Vec::new());
    std::fs::write(dir.join("origin.json"), origin.to_json()).unwrap();
    let state: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("state.json")).unwrap()).unwrap();
    let mut state = state;
    state["supervisor_pid"] = std::process::id().into();
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let _sock = crate::test_endpoint::serve(&dir.join("control.sock"));
    let proc = root.join("proc");
    let plan = |folder: &Path| plan_apply_in(&from(folder), &dir, false, false, &proc).unwrap();

    // Nobody knows: it is left alone, and the user is told.
    for folder in [&first, &copy] {
        let p = plan(folder);
        assert_eq!(p.action, ApplyAction::Unchanged);
        let said = p.notice.unwrap();
        for part in [
            "`app`",
            "--force --sandbox web",
            &folder.display().to_string(),
        ] {
            assert!(said.contains(part), "{part}: {said}");
        }
    }
    let its = proc.join(std::process::id().to_string());
    std::fs::create_dir_all(&its).unwrap();
    std::os::unix::fs::symlink(&first, its.join("cwd")).unwrap();
    let p = plan(&first);
    assert_eq!((p.action, p.notice), (ApplyAction::Unchanged, None));
    let p = plan(&copy);
    assert_eq!(p.action, ApplyAction::Recreated);
    // (It has a disk of its own: nothing ends with its run.)
    assert_eq!(p.left_alone(), None);
    let said = p.notice.unwrap();
    assert!(said.contains(&first.display().to_string()), "{said}");

    // v0.3.0 has its files only while it runs: for another folder alone they are not
    // deleted unless somebody says so.
    std::fs::remove_file(dir.join("rw.ext4")).unwrap();
    let said = plan(&copy).left_alone().unwrap();
    for part in [
        &first.display().to_string(),
        "left as it is",
        "--yes --sandbox web",
        "/root",
    ] {
        assert!(said.contains(part), "{part}: {said}");
    }
    assert_eq!(plan(&first).left_alone(), None, "it is unchanged");
    let forced = plan_apply_in(&from(&copy), &dir, true, false, &proc).unwrap();
    assert_eq!(forced.left_alone(), None);
    // What the user changed in the file is applied.
    let mut changed = from(&copy);
    changed.sandbox.cpus += 1;
    let changed = plan_apply_in(&changed, &dir, false, false, &proc).unwrap();
    assert!(changed.ends.is_some() && changed.left_alone().is_none());
}

/// Another `disk` makes the sandbox again, over the disk that it has: no file goes. A
/// smaller one can't be had that way, which is said before.
#[test]
fn another_disk_size_takes_no_file() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("web");
    let mut c = config("web");
    c.sandbox.disk_quota_mb = 512;
    let hash = config_hash(&plan_apply(&c, &dir, false).unwrap().config_json);
    write_state(&dir, &hash, SandboxState::Stopped);
    let disk = std::fs::File::create(dir.join("rw.ext4")).unwrap();
    disk.set_len(512 << 20).unwrap();
    for (mb, action, told) in [
        (512, ApplyAction::Started, false),
        (1024, ApplyAction::Recreated, false),
        (0, ApplyAction::Recreated, false),
        (100, ApplyAction::Recreated, true),
    ] {
        c.sandbox.disk_quota_mb = mb;
        let plan = plan_apply(&c, &dir, false).unwrap();
        assert_eq!((plan.action, plan.refused), (action, false), "{mb}");
        let said = plan.notice.unwrap_or_default();
        assert_eq!(said.contains("keeps its 512 MB"), told, "{mb}: {said}");
    }
}
