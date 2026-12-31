//! Supervisor spawning through an explicit executable, and the `create_agent`
//! orchestration, driven by a stub "supervisor" shell script (no VM).
//!
//! Unix only: the stub supervisor is a `#!/bin/sh` script. On Windows the
//! create path is covered by the desktop's live tests against a real helper.
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use nanosb_host::agent::{
    create_agent, spawn_supervisor_foreground, spawn_supervisor_with_pid, supervisor_exe_default,
    CreateAgent, CreateProgress, CreateStep,
};
use nanosb_host::deploy::{wait_for_running_at, SupervisorSpawn};
use nanosb_host::starting::claim;
use nanosb_host::supervisor::client::SupervisorClient;
use nanosb_host::supervisor::SandboxState;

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
    let spawned = spawn_supervisor_with_pid(&stub, &sp, &claim(&sp.sandbox_dir).unwrap()).unwrap();
    assert!(spawned.pid > 0);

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

/// The clone of a sandbox goes between the first look for it and the start: the
/// start looks again once it can be seen, and starts nothing.
#[test]
fn a_start_whose_clone_has_just_gone_is_refused() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("no-clone");
    std::env::set_var("NANOSB_HOME", tmp.join("home"));
    std::env::set_var("NANOSB_ADMISSION", "off");
    let started = tmp.join("started");
    let stub = tmp.join("stub-supervisor.sh");
    write_script(&stub, &format!("echo __END__ > '{}'\n", started.display()));
    let clone = tmp.join("home/clones/0123456789abcdef/1a2b3c4d");
    let mut sp = sample_spawn(&tmp, "no-clone-test");
    sp.extra_mounts_json = serde_json::json!([{
        "tag": "t", "host_path": clone, "target": "/app", "readonly": false
    }])
    .to_string();
    let start = || spawn_supervisor_with_pid(&stub, &sp, &claim(&sp.sandbox_dir).unwrap());

    let why = start().unwrap_err().to_string();
    assert_eq!(why, nanosb_host::agent::CLONE_REMOVED);
    assert!(!started.exists());
    std::fs::create_dir_all(&clone).unwrap();
    start().unwrap();
    wait_for_file(&started);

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
    let (mut child, _) =
        spawn_supervisor_foreground(&stub, &sp, &claim(&sp.sandbox_dir).unwrap()).unwrap();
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

    // Stub supervisor: record argv, record a boot phase while Starting, report
    // Running, bring up the exec channel.
    let argv_file = tmp.join("argv.txt");
    let stub = tmp.join("stub-supervisor.sh");
    write_script(
        &stub,
        &format!(
            "dir=\"{home}/sandboxes/$2\"\n\
             for a in \"$@\"; do printf '%s\\n' \"$a\"; done > {argv}.tmp\n\
             echo __END__ >> {argv}.tmp\nmv {argv}.tmp {argv}\n\
             printf '%s' '{{\"sandbox_name\":\"'\"$2\"'\",\"state\":\"starting\",\"pid\":null,\
             \"exit_code\":null,\"started_at\":\"now\",\"config_hash\":\"x\",\
             \"boot\":{{\"phase\":\"image\",\"detail\":\"cached\",\"phase_started_at\":\"now\"}}}}' > \"$dir/state.tmp\"\n\
             mv \"$dir/state.tmp\" \"$dir/state.json\"\nsleep 0.4\n\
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

    let steps: Arc<Mutex<Vec<CreateProgress>>> = Arc::default();
    let seen = steps.clone();
    let created = create_agent(CreateAgent {
        config,
        name: "create-agent-test".to_string(),
        exe: stub.clone(),
        on_progress: Some(Box::new(move |p| seen.lock().unwrap().push(p.clone()))),
        branch_label: None,
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: Vec::new(),
        before_spawn: None,
        starting: None,
        flush: None,
    })
    .unwrap();

    assert_eq!(created.name, "create-agent-test");
    assert!(created.pid > 0);
    assert!(created.project.is_none());
    assert_eq!(
        *steps.lock().unwrap(),
        vec![
            CreateProgress::step(CreateStep::Planning),
            CreateProgress::booting("admission", None, None),
            CreateProgress::booting("image", Some("cached".into()), None),
            CreateProgress::step(CreateStep::WaitingExec)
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
        branch_label: None,
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: Vec::new(),
        before_spawn: None,
        starting: None,
        flush: None,
    });
    let created = created.expect("stale stopped state must not fail create_agent");
    assert_eq!(created.name, "stale-state-test");

    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

fn git(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@t")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@t")
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?}: {out:?}");
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A failure after the spawn (here: the sandbox reports `error`) stops the
/// supervisor and tears down the project clone, and the clone's branch was
/// written as a label into `config.json` before the spawn.
#[test]
fn create_agent_cleans_up_when_the_sandbox_fails_after_spawn() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("fail-after-spawn");
    let home = tmp.join("home");
    let guest_bin = tmp.join("guest-bin");
    std::fs::create_dir_all(&guest_bin).unwrap();
    std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
    // Clones live under $HOME/.nanosandbox/clones: keep them in the tmp dir.
    let real_home = std::env::var_os("HOME");
    std::env::set_var("HOME", tmp.join("user"));
    std::env::set_var("NANOSB_HOME", &home);
    std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
    std::env::set_var("NANOSB_ADMISSION", "off");

    let project = tmp.join("project");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("README"), "hi").unwrap();
    git(&project, &["add", "README"]);
    git(&project, &["commit", "-q", "-m", "init"]);

    // Stub supervisor: the sandbox fails to start.
    let stub = tmp.join("stub-supervisor.sh");
    write_script(
        &stub,
        &format!(
            "dir=\"{home}/sandboxes/$2\"\n\
             printf '%s' '{{\"sandbox_name\":\"'\"$2\"'\",\"state\":\"error\",\"pid\":null,\
             \"exit_code\":1,\"started_at\":\"now\",\"config_hash\":\"x\"}}' > \"$dir/state.json\"\n",
            home = home.display(),
        ),
    );

    let mut config = sandbox::AgentSandboxConfig::default();
    config.sandbox.image = "claude".to_string();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.interactive = true;
    config
        .sandbox
        .labels
        .insert("nanosb.agent".to_string(), "claude".to_string());
    config.sandbox.project = Some(runtime_config::ProjectConfig {
        path: project.clone(),
        branch: None,
        mount_point: "/home/developer".to_string(),
        auto_sync: true,
    });

    let err = match create_agent(CreateAgent {
        config,
        name: "fail-after-spawn-test".to_string(),
        exe: stub,
        on_progress: None,
        branch_label: Some("nanosb.branch".to_string()),
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: Vec::new(),
        before_spawn: None,
        starting: None,
        flush: None,
    }) {
        Ok(_) => panic!("a sandbox in `error` must fail the create"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("Supervisor did not start"), "{err}");
    assert!(
        err.contains("the supervisor was stopped and the project clone removed"),
        "{err}"
    );

    // The labels reached config.json (what the helper reports), branch included.
    let cfg: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(home.join("sandboxes/fail-after-spawn-test/config.json")).unwrap(),
    )
    .unwrap();
    assert_eq!(cfg["labels"]["nanosb.agent"], "claude");
    let branch = cfg["labels"]["nanosb.branch"].as_str().unwrap().to_string();
    assert!(branch.starts_with("nanosb/"), "{branch}");

    // No clone is left behind.
    let clones = tmp.join("user/.nanosandbox/clones");
    let leftover: Vec<_> = std::fs::read_dir(&clones)
        .map(|d| {
            d.flatten()
                .flat_map(|hash| {
                    std::fs::read_dir(hash.path())
                        .into_iter()
                        .flatten()
                        .flatten()
                })
                .map(|e| e.path())
                .collect()
        })
        .unwrap_or_default();
    assert!(leftover.is_empty(), "leftover clones: {leftover:?}");

    match real_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The folder of an ephemeral sandbox goes with a start that was stopped: its
/// supervisor can't remove it, as the create holds the start until that one has
/// ended. The record of a start that failed stays, as elsewhere.
#[test]
fn a_create_that_was_stopped_leaves_no_ephemeral_folder() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("ephemeral");
    std::env::set_var("NANOSB_HOME", tmp.join("home"));
    std::env::set_var("NANOSB_ADMISSION", "off");
    let writes = |name: &str, state: &str| {
        let state = serde_json::json!({
            "sandbox_name": name, "state": state, "pid": null, "exit_code": 0,
            "started_at": "now", "config_hash": "x",
        });
        let file = tmp.join("home/sandboxes").join(name).join("state.json");
        format!("printf '%s' '{state}' > '{}'\n", file.display())
    };
    let stays = |name: &str, body: &str, ephemeral: bool| {
        let dir = tmp.join("home/sandboxes").join(name);
        let stub = tmp.join(format!("{name}.sh"));
        write_script(&stub, body);
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.image = "claude".to_string();
        config.sandbox.ephemeral = ephemeral;
        let created = create_agent(CreateAgent {
            config,
            name: name.to_string(),
            exe: stub,
            on_progress: None,
            branch_label: None,
            resume_branch: false,
            resume_repo_branches: Vec::new(),
            start_from: Vec::new(),
            before_spawn: None,
            starting: None,
            flush: None,
        });
        let why = created.err().unwrap().to_string();
        // Where nothing else says why, the log its message points to does.
        let log = dir.join("logs/supervisor.log").exists();
        assert_eq!(log, dir.exists(), "{name}: {why}");
        log
    };
    let stay = [
        stays(
            "stopped-ephemeral",
            &writes("stopped-ephemeral", "stopped"),
            true,
        ),
        stays(
            "failed-ephemeral",
            &writes("failed-ephemeral", "error"),
            true,
        ),
        stays("stopped-kept", &writes("stopped-kept", "stopped"), false),
        // It ended before its first state, or crashed after it.
        stays("dead-ephemeral", "echo 'no library'; exit 1\n", true),
        stays(
            "crashed-ephemeral",
            &writes("crashed-ephemeral", "starting"),
            true,
        ),
    ];
    // Given up while it was starting, and killed: it is `error` then, with nobody
    // having seen how it ended, which is no failure that its state explains.
    let dir = tmp.join("home/sandboxes/killed-ephemeral");
    let claim = nanosb_host::starting::claim(&dir).unwrap();
    std::fs::write(dir.join("config.json"), r#"{"ephemeral":true}"#).unwrap();
    let mut supervisor = std::process::Command::new("sleep")
        .arg("600")
        .spawn()
        .unwrap();
    let state = serde_json::json!({
        "sandbox_name": "killed-ephemeral", "state": "starting", "pid": null,
        "exit_code": null, "started_at": "now", "config_hash": "x",
        "supervisor_pid": supervisor.id(),
    });
    std::fs::write(dir.join("state.json"), state.to_string()).unwrap();
    let done =
        nanosb_host::agent::abort_failed_create("killed-ephemeral", supervisor.id(), None, &claim);
    drop(claim);
    let _ = supervisor.wait();
    let killed_stays = dir.join("state.json").exists();
    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
    assert_eq!(stay, [false, true, true, true, true]);
    assert!(!killed_stays, "{done}");
}

/// An isolated project's sandbox works in its clone: the workspace mount
/// handed to the supervisor is the clone, so a file the agent writes at
/// `/home/developer` lands in the clone, never in the source folder.
#[test]
fn create_agent_mounts_the_project_clone_not_the_source() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("clone-mount");
    let home = tmp.join("home");
    let guest_bin = tmp.join("guest-bin");
    std::fs::create_dir_all(&guest_bin).unwrap();
    std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
    let real_home = std::env::var_os("HOME");
    std::env::set_var("HOME", tmp.join("user"));
    std::env::set_var("NANOSB_HOME", &home);
    std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
    std::env::set_var("NANOSB_ADMISSION", "off");

    let project = tmp.join("project");
    std::fs::create_dir_all(&project).unwrap();
    git(&project, &["init", "-q", "-b", "main"]);
    std::fs::write(project.join("README"), "hi").unwrap();
    git(&project, &["add", "README"]);
    git(&project, &["commit", "-q", "-m", "init"]);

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
    config.sandbox.image = "claude".to_string();
    config.agent_type = Some(sandbox::AgentType::Claude);
    config.interactive = true;
    config.sandbox.project = Some(runtime_config::ProjectConfig {
        path: project.clone(),
        branch: None,
        mount_point: "/home/developer".to_string(),
        auto_sync: true,
    });

    let named = Arc::new(Mutex::new(String::new()));
    let hears = named.clone();
    let mut created = create_agent(CreateAgent {
        config,
        name: "clone-mount-test".to_string(),
        exe: stub,
        on_progress: None,
        branch_label: None,
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: Vec::new(),
        before_spawn: Some(Box::new(move |dir, _| {
            // While it was being made too: the claim says so before the copy.
            let named = nanosb_host::starting::clone_named(dir).unwrap_or_default();
            *hears.lock().unwrap() = named;
            Ok(())
        })),
        starting: None,
        flush: None,
    })
    .unwrap();
    let clone = created
        .project
        .as_ref()
        .and_then(|p| p.worktree_base.clone())
        .expect("an isolated project has a clone");
    let named: serde_json::Value = serde_json::from_str(&named.lock().unwrap()).unwrap();
    assert_eq!(named["clone"], serde_json::json!(clone));
    let sandbox = home.join("sandboxes/clone-mount-test");
    assert!(!sandbox.join(nanosb_host::starting::CLONE_FILE).exists());

    let argv = wait_for_file(&argv_file);
    let argv: Vec<&str> = argv.lines().collect();
    let mounts: Vec<runtime_config::ExtraMount> = serde_json::from_str(argv[4]).unwrap();
    let ws = mounts
        .iter()
        .find(|m| m.target == "/home/developer")
        .expect("a workspace mount");
    assert_eq!(PathBuf::from(&ws.host_path), clone);
    assert!(!ws.readonly);

    // What the agent writes at its home goes through that mount.
    std::fs::write(Path::new(&ws.host_path).join("agent.txt"), "work").unwrap();
    assert!(clone.join("agent.txt").exists());
    assert!(
        !project.join("agent.txt").exists(),
        "the source is untouched"
    );

    if let Some(pm) = created.project.as_mut() {
        pm.teardown().unwrap();
    }
    match real_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// The `before_spawn` hook runs with the interactive agent's command before
/// the supervisor is spawned (the desktop writes its pane command there, so
/// a create cut off later still leaves it), and a failing hook fails the
/// create without spawning anything.
#[test]
fn create_agent_runs_before_spawn_ahead_of_the_supervisor() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("before-spawn");
    let home = tmp.join("home");
    let guest_bin = tmp.join("guest-bin");
    std::fs::create_dir_all(&guest_bin).unwrap();
    std::fs::write(guest_bin.join("exec-agent"), b"#!/bin/sh\n").unwrap();
    let real_home = std::env::var_os("HOME");
    std::env::set_var("HOME", tmp.join("user"));
    std::env::set_var("NANOSB_HOME", &home);
    std::env::set_var("NANOSB_GUEST_BIN_DIR", &guest_bin);
    std::env::set_var("NANOSB_ADMISSION", "off");

    // Stub supervisor: records whether the hook's file was already there,
    // then reports the sandbox failed (ends the create quickly).
    let stub = tmp.join("stub-supervisor.sh");
    write_script(
        &stub,
        &format!(
            "dir=\"{home}/sandboxes/$2\"\n\
             [ -f \"$dir/pane.json\" ] && touch \"$dir/seen-by-supervisor\"\n\
             printf '%s' '{{\"sandbox_name\":\"'\"$2\"'\",\"state\":\"error\",\"pid\":null,\
             \"exit_code\":1,\"started_at\":\"now\",\"config_hash\":\"x\"}}' > \"$dir/state.json\"\n",
            home = home.display(),
        ),
    );
    let config = || {
        let mut config = sandbox::AgentSandboxConfig::default();
        config.sandbox.image = "claude".to_string();
        config.agent_type = Some(sandbox::AgentType::Claude);
        config.interactive = true;
        config
    };
    let seen: Arc<Mutex<Vec<String>>> = Arc::default();
    let record = Arc::clone(&seen);
    let err = match create_agent(CreateAgent {
        config: config(),
        name: "before-spawn-test".to_string(),
        exe: stub.clone(),
        on_progress: None,
        branch_label: None,
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: Vec::new(),
        starting: None,
        flush: None,
        before_spawn: Some(Box::new(move |dir, (_sock, program, _args)| {
            record.lock().unwrap().push(program.clone());
            std::fs::write(dir.join("pane.json"), program)?;
            Ok(())
        })),
    }) {
        Ok(_) => panic!("the stub reports `error`"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("Supervisor did not start"), "{err}");
    assert_eq!(*seen.lock().unwrap(), ["claude"]);
    let dir = home.join("sandboxes/before-spawn-test");
    assert!(
        dir.join("seen-by-supervisor").is_file(),
        "the hook ran before the supervisor"
    );

    // A failing hook: nothing is spawned.
    let err = match create_agent(CreateAgent {
        config: config(),
        name: "before-spawn-fails".to_string(),
        exe: stub,
        on_progress: None,
        branch_label: None,
        resume_branch: false,
        resume_repo_branches: Vec::new(),
        start_from: Vec::new(),
        before_spawn: Some(Box::new(|_, _| anyhow::bail!("disk full"))),
        starting: None,
        flush: None,
    }) {
        Ok(_) => panic!("a failing hook fails the create"),
        Err(e) => e.to_string(),
    };
    assert!(err.contains("disk full"), "{err}");
    assert!(!home
        .join("sandboxes/before-spawn-fails/state.json")
        .exists());

    match real_home {
        Some(h) => std::env::set_var("HOME", h),
        None => std::env::remove_var("HOME"),
    }
    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_GUEST_BIN_DIR");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}

/// A name that ran before: until its new supervisor has written a state, the
/// one of the last run says nothing about this start, however it ended.
#[test]
fn a_restart_does_not_read_the_last_runs_state() {
    let _g = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tmp_dir("last-run");
    std::env::set_var("NANOSB_HOME", tmp.join("home"));
    std::env::set_var("NANOSB_ADMISSION", "off");
    let sp = sample_spawn(&tmp, "last-run-test");
    std::fs::create_dir_all(&sp.sandbox_dir).unwrap();
    let state = sp.sandbox_dir.join("state.json");
    let client = SupervisorClient::at(sp.sandbox_dir.clone());

    // Starts late, as on a busy computer, and says `starting` for a while.
    let stub = tmp.join("stub-supervisor.sh");
    let write = |s: &str, more: &str| {
        format!(
            "printf '%s' '{{\"sandbox_name\":\"b\",\"state\":\"{s}\",\"pid\":1,\"exit_code\":null,\
             \"started_at\":\"new\",\"config_hash\":\"x\"}}' > {0}.tmp\nmv {0}.tmp {0}\n{more}\n",
            state.display()
        )
    };
    let body = format!(
        "sleep 0.3\n{}{}",
        write("starting", "sleep 0.3"),
        write("running", "")
    );
    write_script(&stub, &body);

    for (how, last) in [
        ("stopped", r#""state":"stopped","exit_code":0"#),
        (
            "error",
            r#""state":"error","exit_code":1,"failure":{"phase":"guest","reason":"the last run's"}"#,
        ),
        (
            "ended",
            r#""state":"stopped","exit_code":3,"workload_ended":true"#,
        ),
        // Its supervisor was killed.
        ("running", r#""state":"running","exit_code":null"#),
    ] {
        let last = format!(
            r#"{{"sandbox_name":"b","pid":null,"started_at":"old","config_hash":"x",{last}}}"#
        );
        std::fs::write(&state, last).unwrap();
        let spawned =
            spawn_supervisor_with_pid(&stub, &sp, &claim(&sp.sandbox_dir).unwrap()).unwrap();
        wait_for_running_at(&client, &spawned, Duration::from_secs(10), &mut |_| {})
            .unwrap_or_else(|e| panic!("after {how}: {e}"));
        let now = client.read_state().unwrap();
        assert_eq!(now.started_at, "new", "after {how}");
        assert_eq!(now.state, SandboxState::Running, "after {how}");
    }

    // One that is refused or can't be spawned leaves the last run's state.
    let last = std::fs::read(&state).unwrap();
    spawn_supervisor_with_pid(
        &tmp.join("no-such-program"),
        &sp,
        &claim(&sp.sandbox_dir).unwrap(),
    )
    .unwrap_err();
    std::env::remove_var("NANOSB_ADMISSION");
    std::env::set_var("NANOSB_MAX_VMS", "0");
    let refused =
        spawn_supervisor_with_pid(&stub, &sp, &claim(&sp.sandbox_dir).unwrap()).unwrap_err();
    std::env::remove_var("NANOSB_MAX_VMS");
    assert!(refused.to_string().contains("cap reached"), "{refused}");
    assert_eq!(std::fs::read(&state).unwrap(), last);

    std::env::remove_var("NANOSB_ADMISSION");
    std::env::remove_var("NANOSB_HOME");
    let _ = std::fs::remove_dir_all(&tmp);
}
