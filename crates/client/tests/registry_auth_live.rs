//! Live-VM test: the in-VM Docker daemon pulls from a private registry with
//! the credentials in `SandboxSpec.registry`, and those credentials never land
//! on a host or guest disk, the kernel command line, or the workload env.
//!
//! A helper sandbox runs `registry:2` (htpasswd user `nsbtest` with a unique password) in its
//! own in-VM Docker, published on host port 5051. The test sandbox reaches that
//! host port through the gvproxy host alias `192.168.127.254` (gvproxy NATs it
//! to the host's loopback; verified live on macOS arm64).
//!
//! Opt-in; run one test at a time:
//!
//!   NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
//!   NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
//!   NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev \
//!   cargo test -p nanosb-client --test registry_auth_live -- --ignored --nocapture --test-threads=1

mod live_common;

use std::collections::HashMap;
use std::time::{Duration, Instant};

use live_common::*;
use nanosb_client::{Sandbox, SandboxClient};
use nanosb_protocol::{DockerState, PortPublish, RegistrySpec, SandboxSpec};

const HOST_PORT: u16 = 5051;
/// The host as seen from a guest (gvproxy's NAT alias for the host loopback).
const REGISTRY: &str = "192.168.127.254:5051";
const USER: &str = "nsbtest";
/// Unique, so an embedded leak (`KEY=<pw>`, `user:<pw>@host`) is found by a
/// plain substring search with no false hits on words like `secret_env`.
const PASSWORD: &str = "nsb-regauth-live-pw-7c41";
/// `htpasswd -nbB nsbtest nsb-regauth-live-pw-7c41` (bcrypt; `registry:2` accepts only bcrypt).
const HTPASSWD: &str = "nsbtest:$2y$05$msUzrkUAhTC.YhtVTtrNW.Lq6o9K9d0yx/qfkGAjSwbKaXVoAvrve";
/// `base64("nsbtest:<PASSWORD>")`, the form a Docker `auths` entry would take.
const AUTH_B64: &str = "bnNidGVzdDpuc2ItcmVnYXV0aC1saXZlLXB3LTdjNDE=";

/// The helper's own loopback name for the registry. Listed as insecure
/// explicitly: this dockerd does not treat `127.0.0.1` as insecure for
/// `docker login`, and `localhost` does not resolve for dockerd (guest DNS).
const LOCAL_REGISTRY: &str = "127.0.0.1:5051";

fn spec(name: &str) -> SandboxSpec {
    let mut spec = docker_spec(&docker_image(), name, 4 * GIB);
    spec.memory_mb = Some(2048);
    // The agent workload user (created by the runtime, as for `sandbox.yml`).
    spec.user = Some("developer".into());
    spec.home = Some("/home/developer".into());
    spec.docker.as_mut().unwrap().daemon_json = HashMap::from([(
        "insecure-registries".to_string(),
        serde_json::json!([REGISTRY, LOCAL_REGISTRY]),
    )]);
    spec
}

/// HTTP status of `GET http://<addr>/v2/` from inside `sandbox` (0 = no answer).
fn v2_status(sandbox: &Sandbox, addr: &str) -> String {
    let out = sandbox
        .shell(&format!(
            "curl -s -m 5 -o /dev/null -w '%{{http_code}}' http://{addr}/v2/ || true"
        ))
        .expect("curl");
    out.stdout.trim().to_string()
}

/// Whether `needle` occurs in a file's bytes (missing file = no).
fn host_file_has(path: &std::path::Path, needle: &str) -> bool {
    file_contains(path, needle)
}

/// Every place a leaked password could show up, as (where, found).
fn leak_report(name: &str, sandbox: &Sandbox) -> Vec<(String, bool)> {
    let dir = nanosb_client::sandbox_dir(name);
    let mut report = Vec::new();
    for file in ["config.json", "deploy.json"] {
        let path = dir.join(file);
        assert!(path.exists(), "{} missing", path.display());
        let hit = host_file_has(&path, PASSWORD) || host_file_has(&path, AUTH_B64);
        report.push((path.display().to_string(), hit));
    }
    let cmdline = sh_ok(sandbox, "cat /proc/cmdline");
    report.push((
        "guest /proc/cmdline".into(),
        cmdline.contains(PASSWORD) || cmdline.contains(AUTH_B64),
    ));
    let agent_env = sandbox
        .shell("test -e /agent/env && echo present || echo absent")
        .expect("agent env");
    report.push((
        "guest /agent/env exists".into(),
        agent_env.stdout.trim() != "absent",
    ));
    let root_env = sh_ok(sandbox, "env");
    report.push((
        "workload env (root exec)".into(),
        root_env.contains(PASSWORD) || root_env.contains(AUTH_B64),
    ));
    let dev_env = sh_ok(sandbox, "su -s /bin/sh developer -c env");
    report.push((
        "workload env (developer)".into(),
        dev_env.contains(PASSWORD) || dev_env.contains(AUTH_B64),
    ));
    report
}

#[test]
#[ignore = "requires nanosb-runtime + libkrun + a cached Docker-enabled image + Docker Hub"]
fn authenticated_pull_from_private_registry() {
    assert!(
        std::net::TcpListener::bind(("127.0.0.1", HOST_PORT)).is_ok(),
        "host port {HOST_PORT} is busy"
    );
    let daemon = start_daemon("regauth");
    let client = SandboxClient::connect(&daemon.socket).expect("connect");
    let pid = std::process::id();
    let helper_name = format!("ra-registry-{pid}");
    let authed_name = format!("ra-authed-{pid}");
    let anon_name = format!("ra-anon-{pid}");
    let _helper_guard = SandboxGuard {
        client: client.clone(),
        name: helper_name.clone(),
    };
    let _authed_guard = SandboxGuard {
        client: client.clone(),
        name: authed_name.clone(),
    };
    let _anon_guard = SandboxGuard {
        client: client.clone(),
        name: anon_name.clone(),
    };

    // ── Helper: a private registry published on the host ────────────────
    let mut helper_spec = spec(&helper_name);
    helper_spec
        .network
        .publish
        .push(PortPublish::tcp(HOST_PORT, HOST_PORT));
    let helper = create_sandbox(&client, helper_spec);
    wait_for_docker_state(&helper, DockerState::Ready, Duration::from_secs(90));
    docker_pull(&helper, "registry:2");
    docker_pull(&helper, "hello-world");
    sh_ok(
        &helper,
        &format!("mkdir -p /tmp/auth && printf '%s\\n' '{HTPASSWD}' > /tmp/auth/htpasswd"),
    );
    sh_ok(
        &helper,
        &format!(
            "docker run -d --name nsb-registry --network host \
             -e REGISTRY_HTTP_ADDR=:{HOST_PORT} \
             -e REGISTRY_AUTH=htpasswd \
             -e REGISTRY_AUTH_HTPASSWD_REALM=nsb \
             -e REGISTRY_AUTH_HTPASSWD_PATH=/auth/htpasswd \
             -v /tmp/auth:/auth registry:2"
        ),
    );
    let deadline = Instant::now() + Duration::from_secs(30);
    while v2_status(&helper, LOCAL_REGISTRY) != "401" {
        assert!(Instant::now() < deadline, "registry never answered 401");
        std::thread::sleep(Duration::from_millis(500));
    }
    let (code, out) = sh_stream(
        &helper,
        120,
        &format!(
            "docker tag hello-world {LOCAL_REGISTRY}/nsb/hello && \
             echo {PASSWORD} | docker login {LOCAL_REGISTRY} -u {USER} --password-stdin && \
             docker push {LOCAL_REGISTRY}/nsb/hello && \
             docker logout {LOCAL_REGISTRY}"
        ),
    );
    assert_eq!(code, 0, "push to the private registry failed:\n{out}");

    // The published port answers on the host loopback.
    let mut probe = std::net::TcpStream::connect(("127.0.0.1", HOST_PORT))
        .expect("published registry port on the host");
    use std::io::{Read, Write};
    probe
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    probe
        .write_all(b"GET /v2/ HTTP/1.0\r\nHost: localhost\r\n\r\n")
        .unwrap();
    let mut head = [0u8; 12];
    probe.read_exact(&mut head).expect("registry response");
    assert_eq!(&head[9..12], b"401", "unexpected host-side status");

    // ── Authenticated sandbox ───────────────────────────────────────────
    let mut authed_spec = spec(&authed_name);
    authed_spec.registry = vec![RegistrySpec {
        host: REGISTRY.to_string(),
        insecure: false,
        skip_tls_verify: false,
        username: Some(USER.to_string()),
        password: Some(PASSWORD.to_string()),
    }];
    let authed = create_sandbox(&client, authed_spec);
    wait_for_docker_state(&authed, DockerState::Ready, Duration::from_secs(90));
    assert_eq!(
        v2_status(&authed, REGISTRY),
        "401",
        "{REGISTRY} does not reach the host-published registry from the guest"
    );
    // Informational: which other guest addresses reach the host port.
    for addr in ["192.168.127.1:5051", "host.containers.internal:5051"] {
        eprintln!("guest -> {addr}: HTTP {:?}", v2_status(&authed, addr));
    }
    let (code, out) = sh_stream(&authed, 120, &format!("docker pull {REGISTRY}/nsb/hello"));
    assert_eq!(code, 0, "authenticated pull failed:\n{out}");
    // The agent user pulls with the same credentials.
    let (code, out) = sh_stream(
        &authed,
        120,
        &format!("docker rmi {REGISTRY}/nsb/hello >/dev/null && su -s /bin/sh developer -c 'docker pull {REGISTRY}/nsb/hello'"),
    );
    assert_eq!(code, 0, "authenticated pull as developer failed:\n{out}");

    let leaks: Vec<_> = leak_report(&authed_name, &authed)
        .into_iter()
        .inspect(|(place, hit)| {
            eprintln!(
                "secret check: {place}: {}",
                if *hit { "FOUND" } else { "clean" }
            )
        })
        .filter(|(_, hit)| *hit)
        .collect();
    assert!(leaks.is_empty(), "registry password leaked: {leaks:?}");
    authed.stop(true).expect("stop authed sandbox");
    wait_supervisor_gone(&authed_name, Duration::from_secs(60));

    // ── Sandbox without credentials ─────────────────────────────────────
    let anon = create_sandbox(&client, spec(&anon_name));
    wait_for_docker_state(&anon, DockerState::Ready, Duration::from_secs(90));
    let (code, out) = sh_stream(&anon, 120, &format!("docker pull {REGISTRY}/nsb/hello"));
    assert_ne!(code, 0, "pull without credentials succeeded:\n{out}");
    eprintln!("pull without credentials: {}", out.trim());
    // The registry answers 401; dockerd reports a credential-less 401 as
    // `no basic auth credentials` (the word `unauthorized` appears only when
    // wrong credentials are sent).
    assert!(
        out.contains("no basic auth credentials"),
        "unexpected failure without credentials:\n{out}"
    );
}
