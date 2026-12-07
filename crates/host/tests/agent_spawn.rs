//! Supervisor spawning through an explicit executable, and the `create_agent`
//! orchestration, driven by a stub "supervisor" shell script (no VM).

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanosb_host::agent::{
    create_agent, spawn_supervisor_foreground, spawn_supervisor_with_pid, supervisor_exe_default,
    CreateAgent, CreateStep,
};
use nanosb_host::deploy::SupervisorSpawn;

/// These tests mutate process-global env vars (`NANOSB_HOME`, ...).
static ENV_LOCK: Mutex<()> = Mutex::new(());

fn tmp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("nanosb-agent-spawn-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn write_script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn wait_for_file(path: &Path) -> String {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if let Ok(s) = std::fs::read_to_string(path) {
            if s.ends_with("__END__\n") {
                return s;
            }
        }
        assert!(
            Instant::now() < deadline,
            "{} never written",
            path.display()
        );
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn sample_spawn(tmp: &Path, name: &str) -> SupervisorSpawn {
    SupervisorSpawn {
        name: name.to_string(),
        sandbox_dir: tmp.join("sandbox"),
        config_json: "{}".to_string(),
        extra_mounts_json: "[]".to_string(),
        boot_env_json: "{}".to_string(),
        origin_json: "{}".to_string(),
        timeout_secs: 7,
    }
}

#[test]
fn spawn_uses_explicit_exe() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("explicit");
    std::env::set_var("NANOSB_HOME", tmp.join("home"));
    std::env::set_var("NANOSB_ADMISSION", "off");
    // A NANOSB_BINARY_PATH pointing elsewhere must NOT win over the explicit exe.
    std::env::set_var("NANOSB_BINARY_PATH", "/nonexistent/nanosb");

    let argv_file = tmp.join("argv.txt");
    let stub = tmp.join("stub-supervisor.sh");
    write_script(
        &stub,
        &format!(
            "for a in \"$@\"; do printf '%s\\n' \"$a\"; done > {0}.tmp\n\
             echo __END__ >> {0}.tmp\nmv {0}.tmp {0}\n",
            argv_file.display()
        ),
    );

    let sp = sample_spawn(&tmp, "explicit-exe-test");
    let pid = spawn_supervisor_with_pid(&stub, &sp).unwrap();
    assert!(pid > 0);

    let argv = wait_for_file(&argv_file);
    let argv: Vec<&str> = argv.lines().collect();
    assert_eq!(
        &argv[..4],
        &[
            "__supervise",
            "explicit-exe-test",
            "{}",
            "--extra-mounts-json"
        ]
    );
    assert_eq!(
        &argv[4..7],
        &["[]", "--timeout-secs", "7"],
        "full argv: {argv:?}"
    );
    assert!(!argv.contains(&"--foreground"));
    // Spawn wiring files are written into the sandbox dir.
    for f in [
        "config.json",
        "deploy.json",
        "origin.json",
        "logs/supervisor.log",
    ] {
        assert!(sp.sandbox_dir.join(f).exists(), "{f} missing");
    }

    std::env::remove_var("NANOSB_BINARY_PATH");
    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn foreground_spawn_with_explicit_exe_is_reapable() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("foreground");
    std::env::set_var("NANOSB_HOME", tmp.join("home"));
    std::env::set_var("NANOSB_ADMISSION", "off");

    let stub = tmp.join("fake-supervisor.sh");
    write_script(
        &stub,
        "for a in \"$@\"; do [ \"$a\" = --foreground ] && exit 7; done\nexit 1\n",
    );
    let sp = sample_spawn(&tmp, "fg-explicit-test");
    let mut child = spawn_supervisor_foreground(&stub, &sp).unwrap();
    let status = child.wait().unwrap();
    assert_eq!(status.code(), Some(7), "--foreground must be passed");

    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn supervisor_exe_default_honors_binary_path_env() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    std::env::set_var("NANOSB_BINARY_PATH", "/opt/nanosb/bin/nanosb");
    assert_eq!(
        supervisor_exe_default().unwrap(),
        PathBuf::from("/opt/nanosb/bin/nanosb")
    );
    std::env::set_var("NANOSB_BINARY_PATH", "");
    assert_eq!(
        supervisor_exe_default().unwrap(),
        std::env::current_exe().unwrap()
    );
    std::env::remove_var("NANOSB_BINARY_PATH");
    assert_eq!(
        supervisor_exe_default().unwrap(),
        std::env::current_exe().unwrap()
    );
}

#[test]
fn create_agent_plans_spawns_and_waits_for_exec_channel() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("create");
    let home = tmp.join("home");
    let guest_bin = tmp.join("guest-bin");
    std::fs::create_dir_all(&guest_bin).unwrap();
    std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
    std::env::set_var("NANOSB_HOME", &home);
    std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
    std::env::set_var("NANOSB_ADMISSION", "off");

    // Stub supervisor: record argv, report Running, bring up the exec channel.
    let argv_file = tmp.join("argv.txt");
    let stub = tmp.join("stub-supervisor.sh");
    write_script(
        &stub,
        &format!(
            "dir=\"{home}/sandboxes/$2\"\n\
             for a in \"$@\"; do printf '%s\\n' \"$a\"; done > {argv}.tmp\n\
             echo __END__ >> {argv}.tmp\nmv {argv}.tmp {argv}\n\
             printf '%s' '{{\"sandbox_name\":\"'\"$2\"'\",\"state\":\"running\",\"pid\":1,\
             \"exit_code\":null,\"started_at\":\"now\",\"config_hash\":\"x\"}}' > \"$dir/state.json\"\n\
             : > \"$dir/exec.sock\"\n",
            home = home.display(),
            argv = argv_file.display()
        ),
    );

    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.name = "ignored-config-name".to_string();
    config.sandbox.image = "claude".to_string();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.interactive = true;

    let steps: Arc<Mutex<Vec<CreateStep>>> = Arc::default();
    let seen = steps.clone();
    let created = create_agent(CreateAgent {
        config,
        name: "create-agent-test".to_string(),
        exe: stub.clone(),
        on_progress: Some(Box::new(move |s| seen.lock().unwrap().push(s))),
    })
    .unwrap();

    assert_eq!(created.name, "create-agent-test");
    assert!(created.pid > 0);
    assert!(created.project.is_none());
    assert_eq!(
        *steps.lock().unwrap(),
        vec![
            CreateStep::Planning,
            CreateStep::Booting,
            CreateStep::WaitingExec
        ]
    );

    let sandbox_dir = home.join("sandboxes/create-agent-test");
    let (sock, program, _args) = created.exec_pty.expect("interactive agent has an exec PTY");
    assert_eq!(sock, sandbox_dir.join("exec.sock"));
    assert_eq!(program, "claude");

    let argv = wait_for_file(&argv_file);
    let argv: Vec<&str> = argv.lines().collect();
    assert_eq!(&argv[..2], &["__supervise", "create-agent-test"]);
    assert_eq!(argv[3], "--extra-mounts-json");
    // Interactive: the exec agent is PID 1 and its mount comes first.
    let cfg: runtime_config::SandboxConfig = serde_json::from_str(argv[2]).unwrap();
    assert_eq!(cfg.name, "create-agent-test");
    assert_eq!(cfg.command.as_deref(), Some("/agent/exec-agent"));
    assert!(cfg.env.is_empty(), "env must travel via NANOSB_BOOT_ENV");
    let mounts: Vec<runtime_config::ExtraMount> = serde_json::from_str(argv[4]).unwrap();
    assert_eq!(mounts[0].tag, "agent");
    assert!(sandbox_dir.join("agent/exec-agent").exists());

    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn create_agent_ignores_stale_stopped_state() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("stale");
    let home = tmp.join("home");
    let guest_bin = tmp.join("guest-bin");
    std::fs::create_dir_all(&guest_bin).unwrap();
    std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
    std::env::set_var("NANOSB_HOME", &home);
    std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
    std::env::set_var("NANOSB_ADMISSION", "off");

    // A previous sandbox with this name left a terminal state behind.
    let sandbox_dir = home.join("sandboxes/stale-state-test");
    std::fs::create_dir_all(&sandbox_dir).unwrap();
    std::fs::write(
        sandbox_dir.join("state.json"),
        r#"{"sandbox_name":"stale-state-test","state":"stopped","pid":null,"exit_code":0,"started_at":"old","config_hash":"x","exited_at_ms":1}"#,
    )
    .unwrap();

    // Stub supervisor: report Running only after a delay, so the stale
    // `stopped` state is what a racing reader would see first.
    let stub = tmp.join("stub-supervisor.sh");
    write_script(
        &stub,
        &format!(
            "dir=\"{home}/sandboxes/$2\"\nsleep 1\n\
             printf '%s' '{{\"sandbox_name\":\"'\"$2\"'\",\"state\":\"running\",\"pid\":1,\
             \"exit_code\":null,\"started_at\":\"now\",\"config_hash\":\"x\"}}' > \"$dir/state.json\"\n\
             : > \"$dir/exec.sock\"\n",
            home = home.display(),
        ),
    );

    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.image = "claude".to_string();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.interactive = true;

    let created = create_agent(CreateAgent {
        config,
        name: "stale-state-test".to_string(),
        exe: stub,
        on_progress: None,
    });
    let created = created.expect("stale stopped state must not fail create_agent");
    assert_eq!(created.name, "stale-state-test");

    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}
