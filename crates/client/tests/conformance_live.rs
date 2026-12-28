//! The 40 protocol conformance scenarios (`sdk/conformance/scenarios`)
//! against the real `nanosb-runtime` helper and real microVMs (WIN-47).
//!
//! The scripted corpus pins the wire shapes against a fake server; here
//! every scenario's verbs run against the real helper, with sandboxes set
//! up so that the scenario's assertions hold for real (`fs_read_to_string`
//! reads `/etc/hostname` of a sandbox whose hostname is `box`, `logs_*`
//! read what a workload printed, `wait_terminal` waits for a killed one).
//! Every scenario file must have a handler, so the corpus and this harness
//! cannot drift apart.
//!
//!   cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb --bin nanosb-runtime
//!   cargo test -p nanosb-client --test conformance_live -- --ignored --nocapture
//!
//! Needs libkrun (Windows: the WHP support files, `NANOSB_DEPS_DIR`), the exec
//! agent and internet access (image pull). Runs on Linux, macOS and Windows;
//! where they differ, each scenario expects the system's documented behaviour.

#[path = "live_common/images.rs"]
mod images;

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant};

use nanosb_client::{Error, Sandbox, SandboxBuilder, SandboxClient, VolumeBuilder};
use nanosb_protocol::{
    Capability, ErrorCode, ExecRequest, GuestEvent, LogSource, ModifySpec, MountSpec, NetworkSpec,
    PortPublish, SandboxState, SecurityContext,
};

type R = std::result::Result<(), String>;

/// Longest a scenario may take before it counts as hung.
const SCENARIO_TIMEOUT: Duration = Duration::from_secs(240);

struct Daemon {
    child: Child,
    socket: PathBuf,
    dir: PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn runtime_bin() -> PathBuf {
    if let Some(p) = std::env::var_os("NANOSB_RUNTIME_BIN") {
        return PathBuf::from(p);
    }
    let exe = std::env::current_exe().unwrap();
    let name = if cfg!(windows) {
        "nanosb-runtime.exe"
    } else {
        "nanosb-runtime"
    };
    exe.ancestors()
        .skip(1)
        .map(|dir| dir.join(name))
        .find(|p| p.exists())
        .unwrap_or_else(|| panic!("helper not found above {}", exe.display()))
}

fn start_daemon(tag: &str, env: &[(&str, &str)]) -> Daemon {
    let dir = std::env::temp_dir().join(format!("nsb-conf-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let socket = dir.join("helper.sock");
    let mut cmd = Command::new(runtime_bin());
    for (k, v) in env {
        cmd.env(k, v);
    }
    let child = cmd
        .arg("serve")
        .arg("--socket")
        .arg(&socket)
        .spawn()
        .expect("spawn nanosb-runtime");
    let deadline = Instant::now() + Duration::from_secs(15);
    while SandboxClient::connect(&socket).is_err() {
        assert!(Instant::now() < deadline, "helper never answered");
        std::thread::sleep(Duration::from_millis(100));
    }
    Daemon { child, socket, dir }
}

fn image() -> String {
    std::env::var("NANOSB_TEST_IMAGE").unwrap_or_else(|_| "library/alpine:latest".into())
}

fn e(err: impl std::fmt::Display) -> String {
    err.to_string()
}

fn check(ok: bool, what: impl std::fmt::Display) -> R {
    if ok {
        Ok(())
    } else {
        Err(what.to_string())
    }
}

fn expect_code<T: std::fmt::Debug>(r: Result<T, Error>, code: ErrorCode) -> R {
    match r {
        Err(err) if err.code() == Some(code) => Ok(()),
        other => Err(format!("expected {code:?}, got {other:?}")),
    }
}

/// Exec, retried while the guest's exec channel comes up.
fn exec_req(sb: &Sandbox, mut req: ExecRequest) -> Result<nanosb_protocol::ExecResult, String> {
    req.name = Some(sb.name().to_string());
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        match sb.exec_with(req.clone()) {
            Ok(r) => return Ok(r),
            Err(err) if Instant::now() < deadline && err.code() != Some(ErrorCode::Unsupported) => {
                std::thread::sleep(Duration::from_millis(500))
            }
            Err(err) => return Err(e(err)),
        }
    }
}

fn sh(sb: &Sandbox, script: &str) -> Result<nanosb_protocol::ExecResult, String> {
    let mut req = ExecRequest::new("sh");
    req.args = vec!["-c".into(), script.into()];
    exec_req(sb, req)
}

struct Ctx {
    client: SandboxClient,
    /// A running sandbox with hostname `box`.
    boxed: Sandbox,
    pid: u32,
    tmp: PathBuf,
}

impl Ctx {
    fn name(&self, tag: &str) -> String {
        format!("conf-{tag}-{}", self.pid)
    }

    fn create(&self, b: SandboxBuilder) -> Result<Sandbox, String> {
        self.client.create_with(b).map_err(e)
    }

    fn sandbox(&self, tag: &str) -> Result<Sandbox, String> {
        self.create(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(self.name(tag)),
        )
    }

    /// A sandbox whose workload is `sh -c script`.
    fn workload(&self, tag: &str, script: &str) -> Result<Sandbox, String> {
        self.create(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(self.name(tag))
                .command("sh", &["-c", script]),
        )
    }
}

fn cleanup(sb: &Sandbox) {
    let _ = sb.stop(true);
    let _ = sb.remove(true);
}

// ---- lifecycle -------------------------------------------------------------

fn lifecycle_create_get(c: &Ctx) -> R {
    let info = c.boxed.info().map_err(e)?;
    check(info.name == c.boxed.name(), format!("name {}", info.name))?;
    check(
        info.state == SandboxState::Running,
        format!("{:?}", info.state),
    )?;
    check(
        info.image.contains("alpine"),
        format!("image {}", info.image),
    )
}

fn lifecycle_create_rich_spec(c: &Ctx) -> R {
    let port = 20000 + (c.pid % 5000) as u16;
    let sb = c.create(
        SandboxBuilder::new(image())
            .memory_mb(512)
            .name(c.name("rich"))
            .network(NetworkSpec {
                enabled: true,
                ..Default::default()
            })
            .publish(PortPublish {
                host_port: port,
                container_port: 80,
                protocol: "tcp".into(),
                bind_address: None,
            })
            .label("team", "sdk")
            .label("tier", "test")
            .ephemeral(true)
            .hostname("rich-box"),
    )?;
    let r = (|| {
        let info = sb.info().map_err(e)?;
        check(
            info.labels.get("team").map(String::as_str) == Some("sdk"),
            format!("labels {:?}", info.labels),
        )?;
        let out = sh(&sb, "hostname")?;
        check(
            out.stdout == "rich-box\n",
            format!("hostname {:?}", out.stdout),
        )?;
        // The published port forwards to the guest.
        sh(
            &sb,
            // busybox nc as a one-line server on guest port 80.
            "(while true; do echo rich | nc -l -p 80; done) >/dev/null 2>&1 </dev/null &",
        )?;
        let body = (0..40)
            .find_map(|_| {
                std::thread::sleep(Duration::from_millis(250));
                http_get(port).filter(|b| b.contains("rich"))
            })
            .ok_or("published port never answered")?;
        check(body.contains("rich"), body)
    })();
    cleanup(&sb);
    r
}

fn http_get(port: u16) -> Option<String> {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).ok()?;
    s.set_read_timeout(Some(Duration::from_secs(3))).ok()?;
    s.write_all(b"GET / HTTP/1.0\r\n\r\n").ok()?;
    let mut out = String::new();
    s.read_to_string(&mut out).ok()?;
    Some(out)
}

fn lifecycle_drain_touch(c: &Ctx) -> R {
    c.boxed.touch().map_err(e)?;
    let sb = c.sandbox("drain")?;
    let r = sb.drain().map_err(e);
    cleanup(&sb);
    r
}

fn lifecycle_full_flow(c: &Ctx) -> R {
    let sb = c.sandbox("flow")?;
    let r = (|| {
        sb.stop(false).map_err(e)?;
        sb.wait_until_stopped(Duration::from_secs(30)).map_err(e)?;
        sb.start().map_err(e)?;
        let out = sh(&sb, "echo hi")?;
        check(
            out.exit_code == 0 && out.stdout == "hi\n",
            format!("{out:?}"),
        )?;
        sb.stop(false).map_err(e)?;
        sb.wait_until_stopped(Duration::from_secs(30)).map_err(e)?;
        sb.remove(false).map_err(e)
    })();
    if r.is_err() {
        cleanup(&sb);
    }
    r
}

fn lifecycle_kill_remove(c: &Ctx) -> R {
    let sb = c.sandbox("killrm")?;
    sb.kill().map_err(e)?;
    sb.remove(true).map_err(e)?;
    expect_code(c.client.get(sb.name()), ErrorCode::NotFound)
}

fn kill_signal(c: &Ctx) -> R {
    let sb = c.workload("kill", "trap 'exit 42' TERM; while true; do sleep 1; done")?;
    let r = (|| {
        sh(&sb, "true")?;
        sb.kill_with(15).map_err(e)?;
        let (code, _, state) = sb.wait(Some(Duration::from_secs(60))).map_err(e)?;
        check(
            state == SandboxState::Stopped,
            format!("state {state:?} code {code}"),
        )
    })();
    cleanup(&sb);
    r
}

fn lifecycle_list(c: &Ctx) -> R {
    let idle = c.sandbox("idle")?;
    let r = (|| {
        idle.stop(false).map_err(e)?;
        idle.wait_until_stopped(Duration::from_secs(30))
            .map_err(e)?;
        let list = c.client.list(true).map_err(e)?;
        let state = |n: &str| list.iter().find(|s| s.name == n).map(|s| s.state);
        check(
            state(c.boxed.name()) == Some(SandboxState::Running),
            format!("box {:?}", state(c.boxed.name())),
        )?;
        check(
            state(idle.name()) == Some(SandboxState::Stopped),
            format!("idle {:?}", state(idle.name())),
        )
    })();
    cleanup(&idle);
    r
}

fn lifecycle_modify(c: &Ctx) -> R {
    c.boxed
        .modify(ModifySpec {
            idle_timeout_secs: Some(300),
            labels: HashMap::from([("team".into(), "sdk".into())]),
            ..Default::default()
        })
        .map_err(e)
}

fn lifecycle_pause_resume(c: &Ctx) -> R {
    let sb = c.sandbox("pause")?;
    let r = (|| {
        sh(&sb, "true")?;
        sb.pause().map_err(e)?;
        sb.resume().map_err(e)?;
        let out = sh(&sb, "echo back")?;
        check(out.stdout == "back\n", format!("{out:?}"))
    })();
    cleanup(&sb);
    r
}

fn lifecycle_restart(c: &Ctx) -> R {
    let sb = c.sandbox("restart")?;
    let r = (|| {
        sh(&sb, "echo kept > /kept")?;
        sb.restart().map_err(e)?;
        let out = sh(&sb, "cat /kept")?;
        check(out.stdout == "kept\n", format!("{out:?}"))
    })();
    cleanup(&sb);
    r
}

fn lifecycle_start_stop(c: &Ctx) -> R {
    let sb = c.sandbox("startstop")?;
    let r = (|| {
        sb.stop(false).map_err(e)?;
        sb.wait_until_stopped(Duration::from_secs(30)).map_err(e)?;
        sb.start().map_err(e)?;
        check(
            sb.state().map_err(e)? == SandboxState::Running,
            "not running after start",
        )
    })();
    cleanup(&sb);
    r
}

fn wait_terminal(c: &Ctx) -> R {
    // The workload ends on its own with 137, so `wait` must return exactly
    // that terminal code (a requested stop or kill records 0 on every OS).
    let sb = c.workload("wait", "sleep 3; exit 137")?;
    let r = (|| {
        let (code, _, state) = sb.wait(Some(Duration::from_secs(60))).map_err(e)?;
        check(
            code == 137 && state == SandboxState::Stopped,
            format!("wait -> {code} {state:?}"),
        )
    })();
    cleanup(&sb);
    r
}

fn security_context_rejected(c: &Ctx) -> R {
    let mut spec = SandboxBuilder::new(image())
        .memory_mb(512)
        .name(c.name("seccomp"))
        .build();
    spec.security = Some(SecurityContext {
        seccomp_profile: Some("default".into()),
        ..Default::default()
    });
    expect_code(c.client.create(spec), ErrorCode::Unsupported)
}

// ---- errors, gating, timeouts ------------------------------------------------

fn errors_not_found(c: &Ctx) -> R {
    match c.client.get(&c.name("nope")) {
        Err(err) if err.code() == Some(ErrorCode::NotFound) => check(
            err.to_string().contains("does not exist"),
            format!("message {err}"),
        )?,
        other => return Err(format!("get: {other:?}")),
    }
    // An operation the sandbox's state does not allow: exec in a stopped one.
    let sb = c.sandbox("stopped")?;
    let r = (|| {
        sb.stop(false).map_err(e)?;
        sb.wait_until_stopped(Duration::from_secs(30)).map_err(e)?;
        expect_code(sb.exec("true", &[]), ErrorCode::InvalidState)
    })();
    cleanup(&sb);
    r
}

fn errors_bad_request(c: &Ctx) -> R {
    // A relative guest path is malformed.
    expect_code(c.boxed.fs_read("bad"), ErrorCode::BadRequest)?;
    // A verb this engine cannot serve: a seccomp profile (see
    // security_context_rejected) is the unsupported request here, since
    // snapshots are supported.
    let mut spec = SandboxBuilder::new(image())
        .memory_mb(512)
        .name(c.name("unsup"))
        .build();
    spec.security = Some(SecurityContext {
        apparmor_profile: Some("x".into()),
        ..Default::default()
    });
    expect_code(c.client.create(spec), ErrorCode::Unsupported)
}

fn capability_gating(c: &Ctx) -> R {
    // A helper advertises only what it can do (docs/protocol/protocol.md). On
    // Windows without the VM support files that leaves no `exec`; Linux and
    // macOS always advertise it, and withhold `docker_bridge` when the firmware
    // has no Docker netfilter marker, as in an empty runtime folder.
    let empty = c.tmp.join("no-deps");
    std::fs::create_dir_all(&empty).map_err(e)?;
    let var = if cfg!(windows) {
        "NANOSB_DEPS_DIR"
    } else {
        "NANOSB_RUNTIME_DIR"
    };
    let d = start_daemon("gating", &[(var, empty.to_str().unwrap_or_default())]);
    let client = SandboxClient::connect(&d.socket).map_err(e)?;
    if cfg!(windows) {
        check(!client.supports(Capability::Exec), "exec advertised")?;
        return expect_code(
            client.sandbox("box").exec("true", &[]),
            ErrorCode::Unsupported,
        );
    }
    // `docker` shows that the hello can carry the Docker capabilities at all.
    check(client.supports(Capability::Docker), "docker not advertised")?;
    check(
        !client.supports(Capability::DockerBridge),
        "docker_bridge advertised",
    )?;
    expect_code(
        client.require(Capability::DockerBridge),
        ErrorCode::Unsupported,
    )
}

fn timeout_step(c: &Ctx) -> R {
    c.client.ping().map_err(e)?;
    // A request the helper cannot complete in time answers `timeout`.
    expect_code(
        c.boxed.wait(Some(Duration::from_secs(1))),
        ErrorCode::Timeout,
    )
}

// ---- exec --------------------------------------------------------------------

fn exec_basic(c: &Ctx) -> R {
    let out = sh(&c.boxed, "echo out; echo err >&2; exit 3")?;
    check(
        out.exit_code == 3 && out.stdout == "out\n" && out.stderr == "err\n",
        format!("{out:?}"),
    )
}

fn exec_env_cwd(c: &Ctx) -> R {
    sh(&c.boxed, "mkdir -p /work && chmod 777 /work")?;
    let mut req = ExecRequest::new("sh");
    req.args = vec!["-c".into(), "pwd; echo $FOO; id -un".into()];
    req.cwd = Some("/work".into());
    req.env = HashMap::from([("FOO".into(), "bar".into())]);
    req.user = Some("nobody".into());
    let out = exec_req(&c.boxed, req)?;
    // `user` is honoured on Windows hosts only (docs/protocol/protocol.md);
    // elsewhere this sandbox, with no spec `user`, runs it as root.
    let who = if cfg!(windows) { "nobody" } else { "root" };
    check(
        out.exit_code == 0 && out.stdout == format!("/work\nbar\n{who}\n"),
        format!("{out:?}"),
    )
}

fn stream(c: &Ctx, mut req: ExecRequest) -> Result<(i32, String, String), String> {
    req.name = Some(c.boxed.name().to_string());
    let (mut o, mut er) = (String::new(), String::new());
    let code = c
        .boxed
        .exec_stream(req, |ev| match ev {
            GuestEvent::Stdout { data } => o.push_str(&data),
            GuestEvent::Stderr { data } => er.push_str(&data),
            _ => {}
        })
        .map_err(e)?;
    Ok((code, o, er))
}

fn exec_stream_basic(c: &Ctx) -> R {
    let mut req = ExecRequest::new("echo");
    req.args = vec!["hello world".into()];
    let (code, o, _) = stream(c, req)?;
    check(
        code == 0 && o.contains("hello world"),
        format!("{code} {o:?}"),
    )
}

fn exec_stream_error(c: &Ctx) -> R {
    let mut req = ExecRequest::new("sh");
    req.args = vec!["-c".into(), "echo boom >&2; exit 1".into()];
    let (code, _, er) = stream(c, req)?;
    check(code == 1 && er.contains("boom"), format!("{code} {er:?}"))
}

fn exec_tty_stdin(c: &Ctx) -> R {
    let mut req = ExecRequest::new("echo");
    req.args = vec!["hi".into()];
    req.tty = true;
    let (code, o, _) = stream(c, req)?;
    check(code == 0 && o.contains("hi"), format!("{code} {o:?}"))
}

fn shell_basic(c: &Ctx) -> R {
    let out = c.boxed.shell("echo one; echo two").map_err(e)?;
    check(
        out.exit_code == 0 && out.stdout.contains("one") && out.stdout.contains("two"),
        format!("{out:?}"),
    )
}

fn attach_interactive(c: &Ctx) -> R {
    let sb = c.workload("attach", "read line; echo \"got $line\"; sleep 3; exit 0")?;
    let r = (|| {
        sh(&sb, "true")?;
        let mut session = sb.attach_session().map_err(e)?;
        session.send_input(b"ls\n").map_err(e)?;
        session
            .resize(120, 40)
            .map_err(|err| format!("resize: {err}"))?;
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            while let Ok(Some(ev)) = session.read_events() {
                if tx.send(ev).is_err() {
                    break;
                }
            }
        });
        let (mut out, mut exit) = (String::new(), None);
        let deadline = Instant::now() + Duration::from_secs(30);
        while exit.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(GuestEvent::Stdout { data }) => out.push_str(&data),
                Ok(GuestEvent::Exit { code }) => exit = Some(code),
                Ok(_) => {}
                Err(_) => break,
            }
        }
        check(
            out.contains("got ls") && exit == Some(0),
            format!("stdout {out:?} exit {exit:?}"),
        )
    })();
    cleanup(&sb);
    r
}

// ---- fs ----------------------------------------------------------------------

fn fs_copy_rename(c: &Ctx) -> R {
    let b = &c.boxed;
    b.fs_write("/tmp/cr-a", b"x").map_err(e)?;
    b.fs_copy("/tmp/cr-a", "/tmp/cr-b").map_err(e)?;
    b.fs_rename("/tmp/cr-b", "/tmp/cr-c").map_err(e)?;
    check(
        b.fs_read("/tmp/cr-c").map_err(e)? == b"x" && !b.fs_exists("/tmp/cr-b").map_err(e)?,
        "copy/rename result",
    )
}

fn fs_host_transfer(c: &Ctx) -> R {
    let b = &c.boxed;
    let host_in = c.tmp.join("in.txt");
    let host_out = c.tmp.join("out.txt");
    std::fs::write(&host_in, "from host\n").map_err(e)?;
    b.fs_copy_from_host(&host_in.to_string_lossy(), "/tmp/in.txt")
        .map_err(e)?;
    check(
        b.fs_read_to_string("/tmp/in.txt").map_err(e)? == "from host\n",
        "copy from host",
    )?;
    b.fs_write("/tmp/out.txt", b"from guest\n").map_err(e)?;
    b.fs_copy_to_host("/tmp/out.txt", &host_out.to_string_lossy())
        .map_err(e)?;
    check(
        std::fs::read_to_string(&host_out).map_err(e)? == "from guest\n",
        "copy to host",
    )
}

fn fs_list_stat_exists(c: &Ctx) -> R {
    let b = &c.boxed;
    let names: Vec<String> = b
        .fs_list("/etc")
        .map_err(e)?
        .into_iter()
        .map(|f| f.name)
        .collect();
    check(
        names.iter().any(|n| n == "hostname") && names.iter().any(|n| n == "passwd"),
        format!("{names:?}"),
    )?;
    check(b.fs_stat("/etc").map_err(e)?.is_dir, "/etc not a dir")?;
    check(b.fs_exists("/etc/passwd").map_err(e)?, "passwd missing")
}

fn fs_mkdir_remove_dir(c: &Ctx) -> R {
    let b = &c.boxed;
    b.fs_mkdir("/tmp/md/a/b", true).map_err(e)?;
    check(b.fs_stat("/tmp/md/a/b").map_err(e)?.is_dir, "mkdir")?;
    b.fs_remove_dir("/tmp/md", true).map_err(e)?;
    check(!b.fs_exists("/tmp/md").map_err(e)?, "remove_dir")
}

fn fs_read_to_string(c: &Ctx) -> R {
    let s = c.boxed.fs_read_to_string("/etc/hostname").map_err(e)?;
    check(s == "box\n", format!("{s:?}"))
}

fn fs_write_read(c: &Ctx) -> R {
    c.boxed.fs_write("/tmp/wr", b"hello world").map_err(e)?;
    let data = c.boxed.fs_read("/tmp/wr").map_err(e)?;
    check(data == b"hello world", format!("{data:?}"))
}

fn fs_write_stream(c: &Ctx) -> R {
    let data: Vec<u8> = (0..200u32).map(|i| (i % 251) as u8).collect();
    c.boxed.fs_write_stream("/tmp/ws", &data, 100).map_err(e)?;
    check(
        c.boxed.fs_read("/tmp/ws").map_err(e)? == data,
        "streamed write differs",
    )
}

// ---- logs, metrics -------------------------------------------------------------

fn logs_tail_cursor(c: &Ctx) -> R {
    let sb = c.workload(
        "logs",
        "echo 'line one'; echo 'line two'; sleep 3; echo 'line three'; sleep 1000",
    )?;
    let r = (|| {
        let first = retry_lines(&sb, Some(10), None, None, &["line one", "line two"])?;
        let next = first.iter().map(|l| l.cursor).max().unwrap_or(0) + 1;
        check(next >= 2, format!("next cursor {next}"))?;
        retry_lines(&sb, None, Some(next), None, &["line three"])?;
        Ok(())
    })();
    cleanup(&sb);
    r
}

fn retry_lines(
    sb: &Sandbox,
    tail: Option<usize>,
    cursor: Option<u64>,
    source: Option<LogSource>,
    want: &[&str],
) -> Result<Vec<nanosb_protocol::LogLine>, String> {
    let deadline = Instant::now() + Duration::from_secs(60);
    loop {
        let lines = sb.logs_with(tail, cursor, source).map_err(e)?;
        if want
            .iter()
            .all(|w| lines.iter().any(|l| l.data.contains(w)))
        {
            return Ok(lines);
        }
        if Instant::now() > deadline {
            // The raw files, to tell a capture loss from a paging bug.
            let dir = std::env::var_os("NANOSB_HOME")
                .map(PathBuf::from)
                .unwrap_or_default()
                .join("sandboxes")
                .join(sb.name())
                .join("logs");
            let raw = |f: &str| std::fs::read_to_string(dir.join(f)).unwrap_or_default();
            return Err(format!(
                "{want:?} not in {lines:?}; console.jsonl={:?} stdout.log={:?}",
                raw("console.jsonl"),
                raw("stdout.log")
            ));
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn logs_source(c: &Ctx) -> R {
    let sb = c.workload("logsrc", "echo fine; echo 'warn: disk low' >&2; sleep 1000")?;
    let r = (|| {
        let lines = retry_lines(
            &sb,
            None,
            None,
            Some(LogSource::Stderr),
            &["warn: disk low"],
        )?;
        check(
            lines.iter().all(|l| l.source == LogSource::Stderr),
            format!("{lines:?}"),
        )
    })();
    cleanup(&sb);
    r
}

fn logs_follow(c: &Ctx) -> R {
    let sb = c.workload("follow", "echo boot; sleep 2; echo ready; sleep 1000")?;
    let r = (|| {
        let mut seen = Vec::new();
        let name = sb.name().to_string();
        let client = c.client.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let sb = client.sandbox(name);
            let _ = sb.logs_follow_with(None, None, None, |l| {
                let _ = tx.send(l.data);
            });
        });
        let deadline = Instant::now() + Duration::from_secs(60);
        while !(seen.iter().any(|l: &String| l.contains("boot"))
            && seen.iter().any(|l| l.contains("ready")))
        {
            let left = deadline.saturating_duration_since(Instant::now());
            match rx.recv_timeout(left) {
                Ok(l) => seen.push(l),
                Err(_) => return Err(format!("follow saw {seen:?}")),
            }
        }
        Ok(())
    })();
    cleanup(&sb);
    r
}

fn metrics_snapshot(c: &Ctx) -> R {
    let m = c.boxed.metrics().map_err(e)?;
    check(
        m.memory_total_bytes > 0 && m.cpu_percent >= 0.0 && m.timestamp_ms > 0,
        format!("{m:?}"),
    )
}

fn metrics_stream(c: &Ctx) -> R {
    let sb = c.sandbox("mstream")?;
    let r = (|| {
        sh(&sb, "true")?;
        let (tx, rx) = std::sync::mpsc::channel();
        let name = sb.name().to_string();
        let client = c.client.clone();
        std::thread::spawn(move || {
            let sb = client.sandbox(name);
            let _ = sb.metrics_stream(Some(500), |m| {
                let _ = tx.send(m);
            });
        });
        for i in 0..2 {
            rx.recv_timeout(Duration::from_secs(30))
                .map_err(|_| format!("sample {i} never came"))?;
        }
        Ok(())
    })();
    cleanup(&sb);
    r
}

// ---- secrets, volumes, snapshots ---------------------------------------------

fn secrets_crud(c: &Ctx) -> R {
    let b = &c.boxed;
    b.secret_set("API_KEY", "s3cr3t").map_err(e)?;
    let list = b.secret_list().map_err(e)?;
    check(list.iter().any(|s| s.key == "API_KEY"), format!("{list:?}"))?;
    check(
        list.iter().all(|s| s.value.as_deref() != Some("s3cr3t")),
        "secret value not redacted",
    )?;
    b.secret_remove("API_KEY").map_err(e)
}

fn volumes_crud(c: &Ctx) -> R {
    let b = &c.boxed;
    let name = c.name("data");
    let v = b
        .volume_create(VolumeBuilder::new(&name).build())
        .map_err(e)?;
    check(v.name == name, format!("{v:?}"))?;
    let list = b.volume_list().map_err(e)?;
    check(list.iter().any(|v| v.name == name), format!("{list:?}"))?;
    check(b.volume_get(&name).map_err(e)?.name == name, "volume_get")?;
    b.volume_remove(&name).map_err(e)
}

fn shared_volumes(c: &Ctx) -> R {
    let (name, copied) = (c.name("home"), c.name("home-2"));
    let client = &c.client;
    let made = client
        .volume_create(VolumeBuilder::shared(&name, 64 << 20).build())
        .map_err(e)?;
    check(made.managed, format!("{made:?}"))?;
    let new = |tag: &str, script: &str| {
        client.create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(c.name(tag))
                .mount_spec(MountSpec::volume(&name, "/home/box", false))
                .command("sh", &["-c", script]),
        )
    };
    let first = new("vol-1", "echo kept > /home/box/file; sleep 600").map_err(e)?;
    expect_code(new("vol-2", "true").map(|_| ()), ErrorCode::InvalidState)?;
    first.stop(false).map_err(e)?;
    first
        .wait_until_stopped(Duration::from_secs(60))
        .map_err(e)?;
    first.remove(true).map_err(e)?;
    let versions = client.volume_checkpoints(&name).map_err(e)?;
    check(versions.len() == 1, format!("{versions:?}"))?;
    client.volume_restore(&name, &versions[0].id).map_err(e)?;
    client.volume_copy(&name, &copied).map_err(e)?;
    let next = new("vol-3", "sleep 600").map_err(e)?;
    let out = sh(&next, "cat /home/box/file")?;
    check(out.stdout == "kept\n", format!("{out:?}"))?;
    next.stop(true).map_err(e)?;
    next.wait_until_stopped(Duration::from_secs(60))
        .map_err(e)?;
    next.remove(true).map_err(e)?;
    for v in [&name, &copied] {
        client.volume_remove(v).map_err(e)?;
    }
    Ok(())
}

fn volumes_mount_add(c: &Ctx) -> R {
    let host = c.tmp.join("data");
    std::fs::create_dir_all(&host).map_err(e)?;
    std::fs::write(host.join("from-host.txt"), "live\n").map_err(e)?;
    let data = MountSpec::bind(host.to_string_lossy(), "/mnt/data");
    // Only Windows has live mounts (docs/protocol/protocol.md).
    if !cfg!(windows) {
        return expect_code(c.boxed.mount_add(data), ErrorCode::Unsupported);
    }
    c.boxed.mount_add(data).map_err(e)?;
    let out = sh(&c.boxed, "cat /mnt/data/from-host.txt")?;
    check(out.stdout == "live\n", format!("{out:?}"))?;
    let mut readonly = MountSpec::bind(host.to_string_lossy(), "/mnt/ro");
    readonly.readonly = true;
    expect_code(c.boxed.mount_add(readonly), ErrorCode::Unsupported)
}

fn snapshots_crud(c: &Ctx) -> R {
    let b = &c.boxed;
    let snap = c.name("snap-1");
    sh(b, "echo snapped > /snap.txt && sync")?;
    let info = b.snapshot_create(Some(&snap)).map_err(e)?;
    check(info.id == snap, format!("{info:?}"))?;
    let list = c.client.snapshots().map_err(e)?;
    check(list.iter().any(|s| s.id == snap), format!("{list:?}"))?;
    for (verb, tag) in [("restore", "restored"), ("fork", "forked")] {
        let new = c.name(tag);
        if verb == "restore" {
            b.snapshot_restore(&snap, &new).map_err(e)?;
        } else {
            b.snapshot_fork(&snap, &new).map_err(e)?;
        }
        let copy = c.client.sandbox(&new);
        copy.start()
            .map_err(|err| format!("start {verb}d: {err}"))?;
        let out = sh(&copy, "cat /snap.txt")?;
        cleanup(&copy);
        check(out.stdout == "snapped\n", format!("{verb}: {out:?}"))?;
    }
    b.snapshot_remove(&snap).map_err(e)
}

type Handler = fn(&Ctx) -> R;

fn handlers() -> BTreeMap<&'static str, Handler> {
    BTreeMap::from([
        ("attach_interactive", attach_interactive as Handler),
        ("capability_gating", capability_gating),
        ("errors_bad_request", errors_bad_request),
        ("errors_not_found", errors_not_found),
        ("exec_basic", exec_basic),
        ("exec_env_cwd", exec_env_cwd),
        ("exec_stream_basic", exec_stream_basic),
        ("exec_stream_error", exec_stream_error),
        ("exec_tty_stdin", exec_tty_stdin),
        ("fs_copy_rename", fs_copy_rename),
        ("fs_host_transfer", fs_host_transfer),
        ("fs_list_stat_exists", fs_list_stat_exists),
        ("fs_mkdir_remove_dir", fs_mkdir_remove_dir),
        ("fs_read_to_string", fs_read_to_string),
        ("fs_write_read", fs_write_read),
        ("fs_write_stream", fs_write_stream),
        ("kill_signal", kill_signal),
        ("lifecycle_create_get", lifecycle_create_get),
        ("lifecycle_create_rich_spec", lifecycle_create_rich_spec),
        ("lifecycle_drain_touch", lifecycle_drain_touch),
        ("lifecycle_full_flow", lifecycle_full_flow),
        ("lifecycle_kill_remove", lifecycle_kill_remove),
        ("lifecycle_list", lifecycle_list),
        ("lifecycle_modify", lifecycle_modify),
        ("lifecycle_pause_resume", lifecycle_pause_resume),
        ("lifecycle_restart", lifecycle_restart),
        ("lifecycle_start_stop", lifecycle_start_stop),
        ("logs_follow", logs_follow),
        ("logs_source", logs_source),
        ("logs_tail_cursor", logs_tail_cursor),
        ("metrics_snapshot", metrics_snapshot),
        ("metrics_stream", metrics_stream),
        ("secrets_crud", secrets_crud),
        ("security_context_rejected", security_context_rejected),
        ("shared_volumes", shared_volumes),
        ("shell_basic", shell_basic),
        ("snapshots_crud", snapshots_crud),
        ("timeout_step", timeout_step),
        ("volumes_crud", volumes_crud),
        ("volumes_mount_add", volumes_mount_add),
        ("wait_terminal", wait_terminal),
    ])
}

fn scenario_ids() -> Vec<String> {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../sdk/conformance/scenarios");
    let mut ids: Vec<String> = std::fs::read_dir(&dir)
        .expect("scenario corpus")
        .flatten()
        .filter_map(|f| {
            let p = f.path();
            (p.extension()? == "json")
                .then(|| p.file_stem().map(|s| s.to_string_lossy().into_owned()))?
        })
        .collect();
    ids.sort();
    ids
}

#[test]
fn every_scenario_has_a_live_handler() {
    let ids = scenario_ids();
    let h = handlers();
    let mine: Vec<String> = h.keys().map(|k| k.to_string()).collect();
    assert_eq!(ids, mine, "the corpus and the live harness differ");
}

#[test]
#[ignore = "boots WHP microVMs"]
fn all_protocol_scenarios_against_the_real_helper() {
    let only = std::env::var("NANOSB_SCENARIO").ok();
    let d = start_daemon("main", &[]);
    let client = SandboxClient::connect(&d.socket).unwrap();
    images::pull_once(&image(), |i| client.image_pull(i, |_| ()));
    let pid = std::process::id();
    let tmp = d.dir.join("work");
    std::fs::create_dir_all(&tmp).unwrap();
    let boxed = client
        .create_with(
            SandboxBuilder::new(image())
                .memory_mb(512)
                .name(format!("conf-box-{pid}"))
                .hostname("box"),
        )
        .expect("create box");
    let ctx = std::sync::Arc::new(Ctx {
        client: client.clone(),
        boxed,
        pid,
        tmp,
    });
    sh(&ctx.boxed, "true").expect("box never served exec");
    let mut failed = Vec::new();
    let ids = scenario_ids();
    for (id, run) in handlers() {
        if only.as_deref().is_some_and(|o| o != id) {
            continue;
        }
        let t = Instant::now();
        // A watchdog per scenario: a hung verb fails its scenario (and is
        // reported as hung) instead of stalling the whole run.
        let (tx, rx) = std::sync::mpsc::channel();
        let shared = ctx.clone();
        std::thread::spawn(move || {
            let _ = tx.send(run(&shared));
        });
        let r = rx
            .recv_timeout(SCENARIO_TIMEOUT)
            .unwrap_or_else(|_| Err(format!("hung: no result after {SCENARIO_TIMEOUT:?}")));
        let secs = t.elapsed().as_secs_f32();
        match &r {
            Ok(()) => println!("SCENARIO {id:<28} PASS ({secs:.1}s)"),
            Err(msg) => {
                println!("SCENARIO {id:<28} FAIL ({secs:.1}s): {msg}");
                failed.push(id);
            }
        }
    }
    cleanup(&ctx.boxed);
    println!(
        "SCENARIOS {} passed, {} failed of {}",
        ids.len() - failed.len(),
        failed.len(),
        ids.len()
    );
    assert!(failed.is_empty(), "failed: {failed:?}");
}
