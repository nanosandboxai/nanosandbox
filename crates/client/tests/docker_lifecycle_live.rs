//! Live-VM tests for the Docker sandbox lifecycle: pause + stop drain,
//! in-place restart, VMM crash exit codes, offline start from the image cache,
//! `docker build` networking, and repeated boots with a user share.
//!
//! Opt-in (needs the helper, libkrun/gvproxy, a codesigned `nanosb` and a
//! cached Docker-enabled image). Run them one VM at a time:
//!
//!   NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
//!   NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
//!   NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev \
//!   cargo test -p nanosb-client --test docker_lifecycle_live -- --ignored --nocapture --test-threads=1

mod live_common;

use std::net::TcpListener;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use live_common::*;
use nanosb_client::SandboxClient;
use nanosb_protocol::{DockerState, PullPolicy, SandboxState};

const READY: Duration = Duration::from_secs(90);

/// How long a start trusts a cached tag without asking the registry, as
/// `runtime::image::cached_tag_max_age` has it: this crate does not link the
/// runtime, which needs libkrun.
fn cached_tag_max_age() -> Duration {
    let secs = std::env::var("NANOSB_IMAGE_MAX_AGE_SECS")
        .ok()
        .and_then(|v| v.trim().parse().ok())
        .unwrap_or(3600);
    Duration::from_secs(secs)
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn paused_stop_drains_live() {
    let daemon = start_daemon("pause");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("dl-pause-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };
    let image = docker_image();

    let sandbox = create_sandbox(&client, docker_spec(&image, &name, 4 * GIB));
    wait_for_docker_state(&sandbox, DockerState::Ready, READY);

    sandbox.pause().expect("pause");
    assert!(sandbox.info().expect("info").paused, "not reported paused");
    // And the VM process is really stopped.
    let pid = read_state(&name).expect("state.json")["pid"]
        .as_i64()
        .expect("state.pid") as i32;
    assert!(
        pid_suspended(pid),
        "VM process {pid} is not stopped after pause"
    );

    // A graceful stop of a paused sandbox must still drain dockerd and finish
    // promptly (it resumes the VM first instead of waiting out the drain).
    let start = Instant::now();
    sandbox
        .stop(false)
        .expect("graceful stop of a paused sandbox");
    wait_supervisor_gone(&name, Duration::from_secs(60));
    let took = start.elapsed();
    eprintln!("paused graceful stop took {took:?}");
    assert!(
        took <= Duration::from_secs(10),
        "graceful stop of a paused sandbox took {took:?} (> 10 s)"
    );

    // The next boot must mount the data disk cleanly: no ext4 journal replay.
    reset_state(&name);
    let sandbox = create_sandbox(&client, docker_spec(&image, &name, 4 * GIB));
    wait_for_docker_state(&sandbox, DockerState::Ready, READY);
    let source = sh_ok(&sandbox, "findmnt -no SOURCE /var/lib/docker");
    eprintln!("docker data disk: {}", source.trim());
    let dmesg = sh_ok(&sandbox, "dmesg");
    assert!(
        !dmesg.contains("EXT4-fs (vda): recovery complete"),
        "data disk needed journal recovery after a paused stop:\n{dmesg}"
    );
    let dev = source.trim().trim_start_matches("/dev/");
    assert!(
        !dmesg.contains(&format!("EXT4-fs ({dev}): recovery complete")),
        "data disk {dev} needed journal recovery after a paused stop:\n{dmesg}"
    );
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn in_place_restart_keeps_images_live() {
    let daemon = start_daemon("restart");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("dl-restart-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };

    let sandbox = create_sandbox(&client, docker_spec(&docker_image(), &name, 4 * GIB));
    wait_for_docker_state(&sandbox, DockerState::Ready, READY);
    docker_pull(&sandbox, "hello-world");

    let before = read_state(&name).expect("state.json");
    let supervisor_before = before["supervisor_pid"].as_i64();
    let old_vmm = before["pid"].as_i64().expect("state.pid before restart") as i32;

    sandbox.restart().expect("in-place restart");
    wait_for_docker_state(&sandbox, DockerState::Ready, READY);

    let images = sh_ok(&sandbox, "docker image ls --format '{{.Repository}}'");
    assert!(
        images.lines().any(|l| l.trim() == "hello-world"),
        "hello-world did not survive the in-place restart; images:\n{images}"
    );

    let after = read_state(&name).expect("state.json after restart");
    let supervisor = after["supervisor_pid"]
        .as_i64()
        .expect("supervisor_pid after restart") as i32;
    assert_eq!(
        Some(supervisor as i64),
        supervisor_before,
        "an in-place restart keeps the same supervisor"
    );
    // The pre-restart VMM must be gone, not merely detached: `vm_children`
    // only sees the supervisor's children, so an old VMM reparented to
    // launchd would be invisible to it. `kill -0` also sees zombies.
    let deadline = Instant::now() + Duration::from_secs(30);
    while pid_alive(old_vmm) {
        assert!(
            Instant::now() < deadline,
            "pre-restart VM process {old_vmm} still exists 30 s after the restart"
        );
        std::thread::sleep(Duration::from_millis(250));
    }
    let new_vmm = after["pid"].as_i64().expect("state.pid after restart") as i32;
    assert_ne!(new_vmm, old_vmm, "restart did not boot a new VM process");
    assert!(pid_alive(new_vmm), "state.pid {new_vmm} is not alive");
    assert_eq!(
        vm_children(supervisor),
        vec![new_vmm],
        "expected exactly one VM process (state.pid) under the supervisor"
    );
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn vmm_crash_reports_exit_code_live() {
    let daemon = start_daemon("crash");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("dl-crash-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };

    let sandbox = create_sandbox(&client, docker_spec(&docker_image(), &name, 4 * GIB));
    wait_for_docker_state(&sandbox, DockerState::Ready, READY);

    let state = read_state(&name).expect("state.json");
    let pid = state["pid"].as_i64().expect("state.pid") as i32;
    let supervisor = state["supervisor_pid"].as_i64().expect("supervisor_pid") as i32;
    assert_eq!(
        vm_children(supervisor),
        vec![pid],
        "state.pid must be the sandbox's internal-boot-vm process"
    );

    // The VMM dies on its own, as a crash does. Unix: SIGABRT, recorded as
    // 128 + 6. Windows has no signal deaths: the process ends with the code
    // it was terminated with (`taskkill /F`: 1), which the supervisor
    // records as is.
    #[cfg(unix)]
    let (killer, args, expected) = ("kill", vec!["-ABRT".to_string(), pid.to_string()], 134);
    #[cfg(windows)]
    let (killer, args, expected) = (
        "taskkill",
        vec!["/F".to_string(), "/PID".to_string(), pid.to_string()],
        1,
    );
    let status = std::process::Command::new(killer)
        .args(&args)
        .status()
        .expect("kill");
    assert!(status.success(), "{killer} {args:?} failed");

    let deadline = Instant::now() + Duration::from_secs(60);
    let final_state = loop {
        if let Some(st) = read_state(&name) {
            if st["state"] == "stopped" {
                break st;
            }
        }
        assert!(
            Instant::now() < deadline,
            "sandbox not stopped within 60 s of SIGABRT; state: {:?}",
            read_state(&name)
        );
        std::thread::sleep(Duration::from_millis(250));
    };
    assert_eq!(
        final_state["exit_code"].as_i64(),
        Some(expected),
        "expected exit_code {expected} (the crashed VMM's status): {final_state}"
    );
    assert!(!pid_alive(pid), "VM process {pid} still exists");
    assert!(
        vm_children(supervisor).is_empty(),
        "an internal-boot-vm process for the sandbox remains"
    );
    let log = supervisor_log(&name);
    #[cfg(unix)]
    assert!(
        log.contains("died from signal 6"),
        "supervisor log lacks `died from signal 6`:\n{log}"
    );
    #[cfg(windows)]
    assert!(
        log.contains(&format!("VM exited for sandbox '{name}'")),
        "supervisor log does not record the VM's own exit:\n{log}"
    );
}

/// The image's registry is unreachable but its manifest record and layers are
/// cached: the sandbox starts from the cache, without asking the registry while
/// the record is fresh, and after it failed to answer once the record is old.
///
/// The user's own registry is never touched. Instead the cached record of
/// `NANOSB_TEST_DOCKER_IMAGE` is cloned under the address of a listener of the
/// test's own — the same path `ImageManager::pull` takes when the real registry
/// is down. The cloned record is removed afterwards.
#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn offline_cached_image_live() {
    let image = docker_image();
    let (registry, rest) = image.split_once('/').expect("image has a registry host");
    let (repo, tag) = rest.rsplit_once(':').unwrap_or((rest, "latest"));
    let manifests = nanosb_client::home().join("manifests");
    // The image cache's path components (`ImageManager::manifest_dir`): '/'
    // becomes '_', and on Windows ':' too (a registry port).
    let component = |c: &str| {
        let c = c.replace('/', "_");
        if cfg!(windows) {
            c.replace(':', "_")
        } else {
            c
        }
    };
    let record = manifests
        .join(component(registry))
        .join(component(repo))
        .join(tag);
    let raw = std::fs::read_to_string(&record)
        .unwrap_or_else(|e| panic!("{image} is not cached ({}): {e}", record.display()));

    // The registry of the cloned record: it counts who asks and hangs up, so
    // every manifest fetch fails.
    let listener = TcpListener::bind("127.0.0.1:0").expect("listen");
    let offline_registry = listener.local_addr().unwrap().to_string();
    let asked = Arc::new(AtomicUsize::new(0));
    let count = asked.clone();
    std::thread::spawn(move || {
        for connection in listener.incoming() {
            if connection.is_ok() {
                count.fetch_add(1, Ordering::SeqCst);
            }
        }
    });
    let mut info: serde_json::Value = serde_json::from_str(&raw).expect("manifest record");
    info["reference"]["registry"] = offline_registry.clone().into();
    let offline_dir = manifests.join(component(&offline_registry));
    struct RemoveDir(PathBuf);
    impl Drop for RemoveDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _record_guard = RemoveDir(offline_dir.clone());
    let offline_record = offline_dir.join(component(repo)).join(tag);
    std::fs::create_dir_all(offline_record.parent().unwrap()).unwrap();
    std::fs::write(&offline_record, serde_json::to_vec_pretty(&info).unwrap()).unwrap();
    let offline_image = format!("{offline_registry}/{repo}:{tag}");

    let daemon = start_daemon("offline");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    // One start from the cloned record; returns its supervisor's log.
    let start = |name: String, policy: PullPolicy| {
        let _guard = SandboxGuard {
            client: client.clone(),
            name: name.clone(),
        };
        let mut spec = docker_spec(&offline_image, &name, 4 * GIB);
        spec.pull_policy = policy;
        let sandbox = create_sandbox(&client, spec);
        assert_eq!(sandbox.state().unwrap(), SandboxState::Running);
        let echo = sh_ok(&sandbox, "echo offline-ok");
        assert_eq!(echo.trim(), "offline-ok");
        supervisor_log(&name)
    };

    let max_age = cached_tag_max_age();
    assert!(
        !max_age.is_zero(),
        "NANOSB_IMAGE_MAX_AGE_SECS=0: no record counts as fresh"
    );
    // Just written: the start does not ask the registry.
    start(
        format!("dl-fresh-{}", std::process::id()),
        PullPolicy::Always,
    );
    assert_eq!(
        asked.load(Ordering::SeqCst),
        0,
        "a start with a fresh record asked the registry"
    );

    // Old: `missing` and `never` do not ask, `always` does, and falls back to the cache.
    let old = SystemTime::now() - max_age - Duration::from_secs(60);
    filetime::set_file_mtime(&offline_record, filetime::FileTime::from_system_time(old))
        .expect("age the record");
    for (name, policy) in [
        ("missing", PullPolicy::Missing),
        ("never", PullPolicy::Never),
    ] {
        start(format!("dl-{name}-{}", std::process::id()), policy);
        assert_eq!(asked.load(Ordering::SeqCst), 0, "{name} asked the registry");
    }
    let log = start(
        format!("dl-stale-{}", std::process::id()),
        PullPolicy::Always,
    );
    assert!(
        asked.load(Ordering::SeqCst) >= 1,
        "a start with an old record did not ask the registry"
    );
    assert!(
        log.contains("Registry unavailable") && log.contains("using the cached image"),
        "supervisor log lacks the cached-image fallback:\n{log}"
    );
}

/// Pins the Tier 1 doc: the in-VM daemon runs with `--bridge=none`, so
/// `docker build` needs `--network host`.
#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn docker_build_needs_host_network_live() {
    let daemon = start_daemon("build");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("dl-build-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };

    let sandbox = create_sandbox(&client, docker_spec(&docker_image(), &name, 4 * GIB));
    wait_for_docker_state(&sandbox, DockerState::Ready, READY);
    // `RUN true` needs a shell in the base image, so `alpine`, not hello-world.
    docker_pull(&sandbox, "alpine");
    sh_ok(
        &sandbox,
        "mkdir -p /tmp/ctx && printf 'FROM alpine\\nRUN true\\n' > /tmp/ctx/Dockerfile",
    );

    let (code, out) = sh_stream(
        &sandbox,
        300,
        "docker build --network host -t nsb/build-host /tmp/ctx",
    );
    assert_eq!(code, 0, "docker build --network host failed:\n{out}");

    let (code, out) = sh_stream(
        &sandbox,
        300,
        "docker build --no-cache -t nsb/build-bridge /tmp/ctx",
    );
    assert_ne!(
        code, 0,
        "docker build without --network host succeeded:\n{out}"
    );
    eprintln!(
        "build without --network host: {}",
        out.lines()
            .rfind(|l| l.contains("network bridge not found"))
            .unwrap_or("")
    );
    assert!(
        out.contains("network bridge not found"),
        "unexpected failure without --network host:\n{out}"
    );
}

/// A host directory shared read-write at `/work` stays usable across repeated
/// boots, and libkrun never reports a virtio `BadActivate`.
#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image"]
fn user_share_is_confined_and_usable_live() {
    let daemon = start_daemon("share");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let name = format!("dl-share-{}", std::process::id());
    let _guard = SandboxGuard {
        client: client.clone(),
        name: name.clone(),
    };
    let share = unique_tempdir("share");
    struct RemoveDir(PathBuf);
    impl Drop for RemoveDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let _share_guard = RemoveDir(share.clone());
    let outside = share.parent().unwrap().to_path_buf();

    for boot in 1..=5 {
        let mut spec = docker_spec(&docker_image(), &name, 4 * GIB);
        spec.mounts.push(nanosb_protocol::MountSpec::virtiofs(
            share.to_string_lossy(),
            "/work",
        ));
        let sandbox = create_sandbox(&client, spec);
        wait_for_docker_state(&sandbox, DockerState::Ready, READY);

        let file = format!("boot-{boot}.txt");
        sh_ok(
            &sandbox,
            &format!("echo boot-{boot} > /work/{file} && sync"),
        );
        // `..` from the share resolves inside the guest, never to the host
        // directory above the share.
        sh_ok(&sandbox, "echo escape > /work/../escape-probe.txt");
        let host = std::fs::read_to_string(share.join(&file))
            .unwrap_or_else(|e| panic!("boot {boot}: host cannot read {file}: {e}"));
        assert_eq!(host.trim(), format!("boot-{boot}"));
        // Every earlier boot's file is still there.
        for prev in 1..boot {
            assert!(share.join(format!("boot-{prev}.txt")).exists());
        }

        sandbox.stop(false).expect("graceful stop");
        let took = wait_supervisor_gone(&name, Duration::from_secs(90));
        eprintln!("boot {boot}: shared file read back; graceful stop {took:?}");
        let logs = read_logs(&name);
        assert!(
            !logs.contains("BadActivate"),
            "boot {boot}: BadActivate in the sandbox logs:\n{logs}"
        );
        reset_state(&name);
    }

    let outside_after: Vec<_> = std::fs::read_dir(&outside)
        .unwrap()
        .flatten()
        .map(|e| e.file_name())
        .filter(|n| n.to_string_lossy().contains("escape-probe"))
        .collect();
    assert!(
        outside_after.is_empty(),
        "a guest write through /work/.. reached the host: {outside_after:?}"
    );
    let entries: Vec<_> = std::fs::read_dir(&share)
        .unwrap()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().to_string())
        .collect();
    assert!(
        !entries.iter().any(|e| e.contains("escape")),
        "escape probe landed in the share: {entries:?}"
    );
}
