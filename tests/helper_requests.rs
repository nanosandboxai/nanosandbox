//! `nanosb-runtime serve` with the real program and no VM: what a client is told
//! about a sandbox that does not exist, that has ended, or that ends while it is
//! asked. This process stands for the supervisors: it serves `control.sock` and
//! writes `state.json`.

use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nanosb_platform::local::{LocalListener, LocalStream};
use nanosb_protocol::{
    read_message, write_message, Capability, ErrorCode, GuestEvent, HelloRequest, HelloResponse,
    LogLine, LogSource, Request, Response, SandboxState, StreamEvent, PROTOCOL_VERSION,
};
use serde_json::json;

/// No answer takes longer than this; a read that does fails its test.
const LIMIT: Duration = Duration::from_secs(10);

struct Helper {
    home: tempfile::TempDir,
    child: Child,
}

impl Drop for Helper {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn wait_until(what: &str, done: impl Fn() -> bool) {
    let until = Instant::now() + LIMIT;
    while !done() {
        assert!(Instant::now() < until, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

impl Helper {
    fn start() -> Self {
        Self::start_with(&[])
    }

    fn start_with(env: &[(&str, &Path)]) -> Self {
        let home = tempfile::Builder::new().prefix("nsb").tempdir().unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_nanosb-runtime"))
            .arg("serve")
            .env("NANOSB_HOME", home.path())
            .envs(env.iter().copied())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let helper = Self { home, child };
        let socket = helper.home.path().join("helper.sock");
        wait_until("the helper does not listen", || {
            LocalStream::connect(&socket).is_ok()
        });
        helper
    }

    fn client(&self) -> Client {
        Client::to(&self.home.path().join("helper.sock"))
    }

    /// A sandbox whose supervisor is the process `pid`.
    fn sandbox(&self, name: &str, state: &str, pid: Option<u32>) -> Sandbox {
        let dir = self.home.path().join("sandboxes").join(name);
        std::fs::create_dir_all(dir.join("logs")).unwrap();
        let sandbox = Sandbox { dir };
        sandbox.state(state, None, pid);
        sandbox
    }
}

struct Sandbox {
    dir: PathBuf,
}

impl Sandbox {
    fn state(&self, state: &str, exit_code: Option<i32>, pid: Option<u32>) {
        self.state_of(state, exit_code, pid, json!({}));
    }

    /// [`Sandbox::state`] with `more` fields.
    fn state_of(
        &self,
        state: &str,
        exit_code: Option<i32>,
        pid: Option<u32>,
        more: serde_json::Value,
    ) {
        let mut state = json!({
            "sandbox_name": "sb", "state": state, "pid": null, "exit_code": exit_code,
            "started_at": chrono::Utc::now().to_rfc3339(), "config_hash": "h",
            "exited_at_ms": exit_code.map(|_| 1234), "supervisor_pid": pid,
        });
        for (key, value) in more.as_object().unwrap() {
            state[key] = value.clone();
        }
        let tmp = self.dir.join("state.tmp");
        std::fs::write(&tmp, state.to_string()).unwrap();
        std::fs::rename(&tmp, self.dir.join("state.json")).unwrap();
    }

    fn listen(&self) -> LocalListener {
        LocalListener::bind(&self.dir.join("control.sock")).unwrap()
    }
}

struct Client {
    reader: BufReader<LocalStream>,
    writer: LocalStream,
}

impl Client {
    fn to(socket: &Path) -> Self {
        let mut client = Self::of(LocalStream::connect(socket).unwrap());
        let hello = Request::Hello(HelloRequest::current("test"));
        assert!(matches!(client.ask(&hello), Response::HelloOk(_)));
        client
    }

    fn of(stream: LocalStream) -> Self {
        // macOS refuses that for one that was closed already, which reads its end.
        if let Err(e) = stream.set_read_timeout(Some(LIMIT)) {
            assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{e}");
        }
        Self {
            writer: stream.try_clone().unwrap(),
            reader: BufReader::new(stream),
        }
    }

    fn send(&mut self, req: &Request) {
        write_message(&mut self.writer, req).unwrap();
    }

    fn next(&mut self) -> Response {
        read_message(&mut self.reader, &mut String::new())
            .expect("no answer in time")
            .expect("the helper hung up")
    }

    fn ask(&mut self, req: &Request) -> Response {
        self.send(req);
        self.next()
    }

    fn refusal(&mut self, req: &Request) -> (ErrorCode, String) {
        match self.ask(req) {
            Response::Error(e) => (e.code, e.message),
            other => panic!("{req:?}: {other:?}"),
        }
    }

    /// The next connection is served as well as the first.
    fn still_works(&mut self) {
        let answer = self.ask(&Request::Ping);
        assert!(matches!(answer, Response::Pong { .. }), "{answer:?}");
    }
}

/// The next connection that asks for something, up to its request (one look at
/// whether the supervisor runs connects and leaves).
fn accept(listener: &LocalListener) -> (Client, Request) {
    loop {
        let mut client = Client::of(listener.accept().unwrap());
        let mut read = || read_message::<_, Request>(&mut client.reader, &mut String::new());
        if !matches!(read(), Ok(Some(Request::Hello(_)))) {
            continue;
        }
        let hello = Response::HelloOk(HelloResponse {
            protocol: PROTOCOL_VERSION.into(),
            helper_version: "test".into(),
            capabilities: vec![Capability::Lifecycle],
        });
        write_message(&mut client.writer, &hello).unwrap();
        let req = read_message::<_, Request>(&mut client.reader, &mut String::new());
        return (client, req.unwrap().unwrap());
    }
}

impl Client {
    fn answer(&mut self, resp: &Response) {
        write_message(&mut self.writer, resp).unwrap();
    }
}

fn ok() -> Response {
    Response::Ok {
        version: "test".into(),
    }
}

fn wait() -> Request {
    Request::Wait {
        name: Some("sb".into()),
        timeout_secs: None,
    }
}

fn status() -> Request {
    Request::Status {
        name: Some("sb".into()),
    }
}

fn request(value: serde_json::Value) -> Request {
    serde_json::from_value(value).unwrap()
}

/// Every verb about one sandbox, of the one called `name`.
fn sandbox_verbs(name: Option<&str>) -> Vec<Request> {
    let path = json!({"path": "/f"});
    let two = json!({"from": "/f", "to": "/g"});
    let transfer = json!({"host_path": "/f", "guest_path": "/f"});
    let volume = json!({"volume": "v"});
    let mount = json!({"mount": {"host_path": "/f", "guest_path": "/f"}});
    [
        ("status", json!({})),
        ("start", json!({})),
        ("restart", json!({})),
        ("stop", json!({})),
        ("kill", json!({})),
        ("wait", json!({"timeout_secs": 1})),
        ("remove", json!({})),
        ("remove", json!({"force": true})),
        ("modify", json!({"spec": {}})),
        ("drain", json!({})),
        ("touch", json!({})),
        ("pause", json!({})),
        ("resume", json!({})),
        ("exec", json!({"command": "true"})),
        ("exec_stream", json!({"command": "true"})),
        ("exec_default", json!({})),
        ("shell", json!({"script": "true"})),
        ("attach", json!({})),
        ("attach_default", json!({})),
        ("logs", json!({"follow": false})),
        ("logs", json!({"follow": true})),
        ("metrics", json!({})),
        ("metrics_stream", json!({})),
        ("fs_read", path.clone()),
        ("fs_read_to_string", path.clone()),
        (
            "fs_write",
            json!({"path": "/f", "data_base64": "", "append": false}),
        ),
        ("fs_write_stream", json!({"path": "/f", "append": false})),
        ("fs_list", path.clone()),
        ("fs_stat", path.clone()),
        ("fs_exists", path.clone()),
        ("fs_mkdir", json!({"path": "/f", "recursive": true})),
        ("fs_remove", path),
        ("fs_remove_dir", json!({"path": "/f", "recursive": true})),
        ("fs_copy", two.clone()),
        ("fs_rename", two),
        ("fs_copy_from_host", transfer.clone()),
        ("fs_copy_to_host", transfer),
        ("mount_add", mount),
        ("secret_set", json!({"key": "K", "value": "v"})),
        ("secret_list", json!({})),
        ("secret_remove", json!({"key": "K"})),
        ("snapshot_create", json!({"include_memory": false})),
        ("volume_get", volume),
    ]
    .into_iter()
    // Without a name a volume is the host's.
    .filter(|(verb, _)| name.is_some() || *verb != "volume_get")
    .map(|(verb, mut req)| {
        req["type"] = verb.into();
        if let Some(name) = name {
            req["name"] = name.into();
        }
        request(req)
    })
    .collect()
}

/// A Windows host without the hypervisor's files says that first, for the verbs
/// that need a VM.
fn no_driver(code: ErrorCode) -> bool {
    cfg!(windows) && code == ErrorCode::Unsupported
}

#[test]
fn a_sandbox_that_does_not_exist_is_not_found() {
    let helper = Helper::start();
    let mut client = helper.client();
    for req in sandbox_verbs(Some("none")) {
        let (code, message) = client.refusal(&req);
        if !no_driver(code) {
            assert_eq!(code, ErrorCode::NotFound, "{req:?}: {message}");
            assert!(message.contains("'none' does not exist"), "{message}");
        }
    }
    let left = std::fs::read_dir(helper.home.path().join("sandboxes"));
    assert!(left.map_or(0, |d| d.count()) == 0, "a folder was made");
}

#[test]
fn a_request_that_names_no_sandbox_is_a_bad_request() {
    let helper = Helper::start();
    let mut client = helper.client();
    for name in [None, Some("../x")] {
        for req in sandbox_verbs(name) {
            let (code, message) = client.refusal(&req);
            if !no_driver(code) {
                assert_eq!(code, ErrorCode::BadRequest, "{req:?}: {message}");
                let missing = message.contains("sandbox name is required");
                assert_eq!(missing, name.is_none(), "{message}");
            }
        }
    }
}

/// One that exists and does not run is in the wrong state for most.
#[test]
fn a_stopped_sandbox_says_how_it_ended() {
    let helper = Helper::start();
    helper
        .sandbox("sb", "stopped", None)
        .state("stopped", Some(7), None);
    let mut client = helper.client();
    let ended = Response::Wait {
        exit_code: 7,
        exited_at_ms: 1234,
        state: SandboxState::Stopped,
    };
    assert_eq!(client.ask(&wait()), ended);
    let (code, message) = client.refusal(&request(json!({"type": "stop", "name": "sb"})));
    assert_eq!(code, ErrorCode::InvalidState);
    assert!(message.contains("is not running"), "{message}");
}

/// The supervisor goes without a word to one who waits, and the state it writes
/// a moment later is the answer.
#[test]
fn a_wait_ends_with_the_state_when_the_supervisor_hangs_up() {
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    client.send(&wait());
    let (asked, _) = accept(&listener);
    drop(asked);
    drop(listener);
    std::thread::sleep(Duration::from_millis(300));
    sandbox.state("stopped", Some(3), None);
    match client.next() {
        Response::Wait {
            exit_code, state, ..
        } => assert_eq!((exit_code, state), (3, SandboxState::Stopped)),
        other => panic!("{other:?}"),
    }
    client.still_works();
}

/// A process that stands for a supervisor and can be killed.
struct Supervisor(Child);

impl Supervisor {
    fn start() -> Self {
        let mut cmd = Command::new(if cfg!(windows) { "ping" } else { "sleep" });
        cmd.args(match cfg!(windows) {
            true => &["-n", "60", "127.0.0.1"][..],
            false => &["60"],
        });
        Self(cmd.stdout(Stdio::null()).spawn().unwrap())
    }

    fn kill(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }
}

impl Drop for Supervisor {
    fn drop(&mut self) {
        self.kill();
    }
}

/// A killed supervisor writes no last state: how the sandbox ended is not known,
/// but that it did is said.
#[test]
fn a_killed_supervisor_is_the_end_of_its_sandbox() {
    let helper = Helper::start();
    let mut supervisor = Supervisor::start();
    let sandbox = helper.sandbox("sb", "running", Some(supervisor.0.id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    client.send(&wait());
    let (asked, _) = accept(&listener);
    supervisor.kill();
    drop(asked);
    drop(listener);
    let ended = |resp: Response| match resp {
        Response::Wait {
            exit_code, state, ..
        } => assert_eq!((exit_code, state), (255, SandboxState::Stopped)),
        other => panic!("{other:?}"),
    };
    ended(client.next());
    // Also to one who asks later, and to one who asks for the state.
    ended(client.ask(&wait()));
    let get = request(json!({"type": "get", "name": "sb"}));
    let list = request(json!({"type": "list", "all": true}));
    for ask in [get, list] {
        let info = match client.ask(&ask) {
            Response::Sandbox(info) => info,
            Response::List(mut list) => list.sandboxes.remove(0),
            other => panic!("{other:?}"),
        };
        let got = (info.state, info.exit_code, info.pid);
        assert_eq!(got, (SandboxState::Stopped, Some(255), None));
    }
    // However long it would have waited.
    ended(client.ask(&Request::Wait {
        name: Some("sb".into()),
        timeout_secs: Some(u64::MAX),
    }));
    match client.ask(&status()) {
        Response::Status {
            state, exit_code, ..
        } => assert_eq!((state, exit_code), (SandboxState::Stopped, Some(255))),
        other => panic!("{other:?}"),
    }
}

/// One who waits for a run is not left waiting for the next one, nor for a
/// sandbox that was removed.
#[test]
fn a_wait_ends_when_the_sandbox_is_removed_or_started_again() {
    for removed in [true, false] {
        let helper = Helper::start();
        let mut supervisor = Supervisor::start();
        let sandbox = helper.sandbox("sb", "running", Some(supervisor.0.id()));
        let listener = sandbox.listen();
        let mut client = helper.client();
        client.send(&wait());
        let (asked, _) = accept(&listener);
        supervisor.kill();
        if removed {
            std::fs::remove_dir_all(&sandbox.dir).unwrap();
        } else {
            sandbox.state("running", None, Some(std::process::id()));
        }
        drop(asked);
        let answer = client.next();
        assert!(
            matches!(&answer, Response::Wait { state, .. } if *state == SandboxState::Stopped),
            "removed: {removed}: {answer:?}"
        );
    }
}

/// The end of a sandbox is told also when its folder was removed, or used for
/// another one, right after that end was written down.
#[test]
fn a_wait_knows_the_end_of_a_removed_sandbox() {
    let helper = Helper::start();
    for _ in 0..10 {
        let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
        let mut client = helper.client();
        client.send(&wait());
        std::thread::sleep(Duration::from_millis(60));
        sandbox.state("stopped", Some(5), None);
        let remove = request(json!({"type": "remove", "name": "sb"}));
        let removed = helper.client().ask(&remove);
        assert!(matches!(removed, Response::Ok { .. }), "{removed:?}");
        match client.next() {
            Response::Wait {
                exit_code, state, ..
            } => assert_eq!((exit_code, state), (5, SandboxState::Stopped)),
            other => panic!("{other:?}"),
        }
    }
}

/// The end of a later run is not told to who waits for the one before: that one's
/// is, when the helper itself has started the sandbox again, else that it is not
/// known.
#[test]
fn a_wait_does_not_tell_the_end_of_another_run() {
    let helper = Helper::start();
    let exit_code = |answer: Response| match answer {
        Response::Wait { exit_code, .. } => exit_code,
        other => panic!("{other:?}"),
    };
    let me = nanosb_platform::process::ProcessHandle::open(std::process::id() as i32).unwrap();
    let mine = json!({"supervisor_created": me.creation_stamp().unwrap()});
    for through_helper in [false, has_driver(&helper)] {
        let sandbox = helper.sandbox("sb", "running", None);
        let pid = Some(std::process::id());
        sandbox.state_of("running", None, pid, mine.clone());
        let mut client = helper.client();
        client.send(&wait());
        std::thread::sleep(Duration::from_millis(100));
        if through_helper {
            // Its end is replaced by a start that fails at once.
            std::fs::write(sandbox.dir.join("origin.json"), r#"{"source":"cli"}"#).unwrap();
            let config = runtime::config::SandboxConfig::builder().name("sb").build();
            let mut config = serde_json::to_value(config).unwrap();
            config["rootfs"] = json!({"source": "local_dir", "path": sandbox.dir.join("none")});
            let deploy = json!({"config_json": config.to_string()});
            std::fs::write(sandbox.dir.join("deploy.json"), deploy.to_string()).unwrap();
            sandbox.state_of("stopped", Some(5), None, mine.clone());
            assert_eq!(helper.client().refusal(&start()).0, ErrorCode::Internal);
            assert_eq!(exit_code(client.next()), 5);
        } else {
            sandbox.state_of("stopped", Some(9), None, json!({"supervisor_created": 7}));
            assert_eq!(exit_code(client.next()), 255);
        }
    }
}

fn start() -> Request {
    request(json!({"type": "start", "name": "sb"}))
}

/// Every look at a sandbox whose supervisor died says the same, also when.
#[test]
fn every_look_at_a_dead_sandbox_says_the_same() {
    let helper = Helper::start();
    let mut client = helper.client();
    // Of an early version, whose state names no supervisor, and of a later one.
    let mut dead = Supervisor::start();
    let pid = dead.0.id();
    dead.kill();
    for pid in [None, Some(pid)] {
        helper.sandbox("sb", "running", pid);
        let Response::Status {
            state, exit_code, ..
        } = client.ask(&status())
        else {
            panic!("no status");
        };
        assert_eq!((state, exit_code), (SandboxState::Stopped, Some(255)));
        for ask in ["get", "list"] {
            let info = match client.ask(&request(json!({"type": ask, "name": "sb", "all": true}))) {
                Response::Sandbox(info) => info,
                Response::List(mut list) => list.sandboxes.remove(0),
                other => panic!("{other:?}"),
            };
            assert_eq!((info.state, info.exit_code), (state, exit_code), "{ask}");
        }
        let first = client.ask(&wait());
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(client.ask(&wait()), first, "another end");
        // `nanosb ps` and `describe` look at the files themselves.
        let dir = helper.home.path().join("sandboxes/sb");
        std::fs::write(dir.join("config.json"), "{}").unwrap();
        let nanosb = |args: &[&str]| {
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_nanosb"));
            let cmd = cmd.args(args).env("NANOSB_HOME", helper.home.path());
            String::from_utf8(cmd.output().unwrap().stdout).unwrap()
        };
        let ended = nanosb(&["describe", "sb"]);
        assert!(
            ended.contains("Ended:     It ended without a word"),
            "{ended}"
        );
        let ps = nanosb(&["--format", "json", "ps", "-a"]);
        let ps: serde_json::Value = serde_json::from_str(&ps).expect(&ps);
        let said = ps.to_string();
        assert!(
            said.contains("\"Stopped\"") && said.contains("255"),
            "{said}"
        );
    }
}

/// `wait` has a limit of its own while the sandbox ends, too.
#[test]
fn a_wait_ends_at_its_limit_while_the_sandbox_is_ending() {
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    // Every one who asks is hung up on, and the state stays as it is.
    std::thread::spawn(move || loop {
        drop(accept(&listener));
    });
    let mut client = helper.client();
    let req = Request::Wait {
        name: Some("sb".into()),
        timeout_secs: Some(1),
    };
    assert_eq!(client.refusal(&req).0, ErrorCode::Timeout);
}

/// The status is told also when the supervisor goes before it answers.
#[test]
fn a_status_is_told_when_the_supervisor_hangs_up() {
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    client.send(&status());
    let (asked, _) = accept(&listener);
    sandbox.state("stopped", Some(3), None);
    drop(asked);
    match client.next() {
        Response::Status {
            state, exit_code, ..
        } => assert_eq!((state, exit_code), (SandboxState::Stopped, Some(3))),
        other => panic!("{other:?}"),
    }
}

/// A stop that the supervisor took and did not answer before it was gone is done.
#[test]
fn a_stop_is_done_when_the_supervisor_is_gone() {
    for verb in ["stop", "kill", "drain"] {
        let helper = Helper::start();
        let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
        let listener = sandbox.listen();
        let mut client = helper.client();
        client.send(&request(json!({"type": verb, "name": "sb"})));
        let (asked, _) = accept(&listener);
        drop(asked);
        drop(listener);
        sandbox.state("stopped", Some(0), None);
        let answer = client.next();
        assert!(matches!(answer, Response::Ok { .. }), "{verb}: {answer:?}");
    }
}

fn line(cursor: u64, data: &str) -> LogLine {
    LogLine {
        cursor,
        timestamp_ms: 0,
        source: LogSource::Stdout,
        data: data.into(),
    }
}

fn log_event(cursor: u64, data: &str) -> Response {
    Response::Event(StreamEvent::Log(line(cursor, data)))
}

/// One who follows the log gets all of it and its end, though the supervisor was
/// gone before it had told the rest. The connection serves the next request.
#[test]
fn a_follow_ends_with_the_rest_of_the_log() {
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    client.send(&request(
        json!({"type": "logs", "name": "sb", "follow": true}),
    ));
    let (mut asked, _) = accept(&listener);
    asked.answer(&ok());
    asked.answer(&log_event(0, "one"));
    let lines: String = ["one", "two", "three"]
        .iter()
        .enumerate()
        .map(|(n, data)| json!({"cursor": n, "source": "stdout", "data": data}).to_string() + "\n")
        .collect();
    std::fs::write(sandbox.dir.join("logs/console.jsonl"), lines).unwrap();
    sandbox.state("stopped", Some(0), None);
    drop(asked);
    drop(listener);
    assert_eq!(client.next(), ok());
    for (n, data) in ["one", "two", "three"].iter().enumerate() {
        assert_eq!(client.next(), log_event(n as u64, data));
    }
    assert_eq!(client.next(), Response::Event(StreamEvent::Done));
    client.still_works();
}

/// The rest of a log that is gone, as the sandbox was started again or its folder
/// removed, is not passed off as its end.
#[test]
fn a_follow_says_when_the_rest_of_the_log_is_gone() {
    let helper = Helper::start();
    for removed in [false, true] {
        let sandbox = helper.sandbox("sb", "running", None);
        let pid = Some(std::process::id());
        let me = nanosb_platform::process::ProcessHandle::open(std::process::id() as i32).unwrap();
        let mine = json!({"supervisor_created": me.creation_stamp().unwrap()});
        sandbox.state_of("running", None, pid, mine);
        let listener = sandbox.listen();
        let mut client = helper.client();
        client.send(&request(
            json!({"type": "logs", "name": "sb", "follow": true}),
        ));
        let (mut asked, _) = accept(&listener);
        asked.answer(&ok());
        asked.answer(&log_event(0, "one"));
        assert_eq!(client.next(), ok());
        assert_eq!(client.next(), log_event(0, "one"));
        match removed {
            true => std::fs::remove_dir_all(&sandbox.dir).unwrap(),
            false => sandbox.state_of("stopped", Some(0), None, json!({"supervisor_created": 7})),
        }
        drop(asked);
        drop(listener);
        let last = client.next();
        assert!(
            matches!(&last, Response::Error(e) if e.code == ErrorCode::Transport),
            "removed: {removed}: {last:?}"
        );
        client.still_works();
    }
}

/// An upload whose sandbox ends says so, and does not leave its client waiting
/// for the next ack.
#[test]
fn an_upload_ends_when_the_supervisor_is_gone() {
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    let open = json!({"type": "fs_write_stream", "name": "sb", "path": "/f", "append": false});
    client.send(&request(open));
    let (mut asked, _) = accept(&listener);
    asked.answer(&ok());
    assert_eq!(client.next(), ok());
    drop(asked);
    drop(listener);
    let data = Request::FsData {
        data_base64: String::new(),
        eof: false,
    };
    assert_eq!(client.refusal(&data).0, ErrorCode::Transport);
    client.still_works();
}

/// Say that a part of this test was not run. On GitHub as a warning of the run,
/// which is there for a green one, too: not through `println!`, whose output the
/// test harness keeps for a failure.
fn skipped(why: &str) {
    let current = std::thread::current();
    let test = current.name().unwrap_or("a test");
    let line = match std::env::var_os("GITHUB_ACTIONS") {
        Some(_) => format!("\n::warning title=Not run::helper_requests, {test}: {why}\n"),
        None => format!("\nSKIPPED {test}: {why}\n"),
    };
    let _ = std::io::Write::write_all(&mut std::io::stdout(), line.as_bytes());
}

/// The verbs below need a VM driver.
fn has_driver(helper: &Helper) -> bool {
    let mut client =
        Client::of(LocalStream::connect(&helper.home.path().join("helper.sock")).unwrap());
    match client.ask(&Request::Hello(HelloRequest::current("test"))) {
        Response::HelloOk(h) if h.supports(Capability::Exec) => true,
        _ => {
            skipped("this helper has no VM driver (Windows without the hypervisor's files)");
            false
        }
    }
}

/// A command, a console and the metrics end with the sandbox.
#[test]
fn every_stream_ends_when_the_supervisor_is_gone() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    for (verb, more) in [
        ("exec_stream", json!({"command": "cat"})),
        ("attach", json!({})),
        ("attach_default", json!({})),
        ("metrics_stream", json!({})),
    ] {
        let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
        let listener = sandbox.listen();
        let mut client = helper.client();
        let mut req = more;
        req["type"] = verb.into();
        req["name"] = "sb".into();
        client.send(&request(req));
        let (mut asked, _) = accept(&listener);
        asked.answer(&ok());
        assert_eq!(client.next(), ok(), "{verb}");
        sandbox.state("stopped", Some(3), None);
        drop(asked);
        drop(listener);
        let last = client.next();
        let right = match verb {
            "exec_stream" => matches!(&last, Response::Error(e) if e.code == ErrorCode::Transport),
            "metrics_stream" => last == Response::Event(StreamEvent::Done),
            _ => last == Response::Guest(GuestEvent::Exit { code: 3 }),
        };
        assert!(right, "{verb}: {last:?}");
        client.still_works();
    }
}

/// A client that leaves a command or a console that says nothing is noticed: the
/// sandbox's side ends, and with it the command. Also one that had sent its next
/// request already.
#[test]
fn a_stream_ends_when_its_client_leaves() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    for verb in ["exec_stream", "attach", "attach_default"] {
        for sent_more in [false, true] {
            let mut open = json!({"type": verb, "name": "sb"});
            if verb == "exec_stream" {
                open["command"] = "cat".into();
            }
            let mut client = helper.client();
            client.send(&request(open));
            let (mut asked, _) = accept(&listener);
            asked.answer(&ok());
            assert_eq!(client.next(), ok());
            if sent_more {
                client.send(&Request::Ping);
                std::thread::sleep(Duration::from_millis(100));
            }
            let since = Instant::now();
            drop(client);
            let end = read_message::<_, Request>(&mut asked.reader, &mut String::new());
            let gone = !matches!(&end, Ok(Some(_))) && since.elapsed() < LIMIT / 2;
            assert!(gone, "{verb}, {sent_more}: {end:?}");
        }
    }
}

/// A request that is too long is refused by the helper itself, before it holds all
/// of it, and the connection goes on. As a stream's input it ends the stream.
#[test]
fn a_line_that_is_too_long_is_refused() {
    const MIB: usize = 1 << 20;
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let mut client = helper.client();
    let mut write = |len: usize| {
        let head = br#"{"type":"secret_set","name":"sb","key":"K","value":""#;
        std::io::Write::write_all(&mut client.writer, head).unwrap();
        for _ in 0..len / MIB {
            std::io::Write::write_all(&mut client.writer, &[b'x'; MIB]).unwrap();
        }
        std::io::Write::write_all(&mut client.writer, b"\"}\n").unwrap();
        match client.next() {
            Response::Error(e) => (e.code, e.message),
            other => panic!("{other:?}"),
        }
    };
    // (Nobody serves this sandbox: what gets through is in the wrong state.)
    assert_eq!(write(12 * MIB).0, ErrorCode::InvalidState);
    let (code, message) = write(200 * MIB);
    assert_eq!(code, ErrorCode::BadRequest, "{message}");
    assert!(message.contains("longer than"), "{message}");
    client.still_works();
    #[cfg(unix)]
    {
        let ps = Command::new("ps")
            .args(["-o", "rss=", "-p", &helper.child.id().to_string()])
            .output()
            .unwrap();
        let rss: usize = String::from_utf8_lossy(&ps.stdout).trim().parse().unwrap();
        assert!(rss < 180 << 10, "the helper holds {rss} KiB");
    }

    if !has_driver(&helper) {
        return;
    }
    let listener = sandbox.listen();
    client.send(&request(
        json!({"type": "exec_stream", "name": "sb", "command": "cat"}),
    ));
    let (mut asked, _) = accept(&listener);
    asked.answer(&ok());
    assert_eq!(client.next(), ok());
    client.send(&Request::ExecInput {
        data: "x".repeat(17 * MIB),
    });
    match client.next() {
        Response::Error(e) => assert_eq!(e.code, ErrorCode::BadRequest, "{e}"),
        other => panic!("{other:?}"),
    }
    client.still_works();
    let end = read_message::<_, Request>(&mut asked.reader, &mut String::new());
    assert!(!matches!(end, Ok(Some(_))), "the command goes on: {end:?}");
}

/// Input that is too long and still under way when its command exits is dropped
/// like any other late input: the client has its one last frame, and the next
/// request its own answer. What is too long and no input is still refused.
#[test]
fn input_that_is_too_long_and_too_late_is_not_answered() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let long = "x".repeat(17 << 20);
    let (kind, data) = (r#""type": "exec_input""#, format!(r#""data": "{long}""#));
    let inputs = [
        format!("{{{kind}, {data}}}\n"),
        format!("{{{data}, {kind}}}\n"),
    ];
    // How much of the line the helper has when the command exits: a part, nothing.
    for (before, input) in [1 << 20, 0]
        .iter()
        .flat_map(|before| inputs.iter().map(move |input| (*before, input)))
    {
        let mut client = helper.client();
        client.send(&request(
            json!({"type": "exec_stream", "name": "sb", "command": "cat"}),
        ));
        let (mut asked, _) = accept(&listener);
        asked.answer(&ok());
        assert_eq!(client.next(), ok());
        let (first, rest) = input.as_bytes().split_at(before);
        std::io::Write::write_all(&mut client.writer, first).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let exit = Response::Guest(GuestEvent::Exit { code: 3 });
        asked.answer(&exit);
        assert_eq!(client.next(), exit);
        std::io::Write::write_all(&mut client.writer, rest).unwrap();
        client.still_works();
        let mut secret = json!({"type": "secret_set", "name": "sb", "key": "K", "value": ""});
        secret["value"] = long.as_str().into();
        assert_eq!(client.refusal(&request(secret)).0, ErrorCode::BadRequest);
        client.still_works();
    }
}

/// The same for one whose input nobody takes: the helper is still handing it on.
#[test]
fn a_stream_ends_when_a_client_leaves_its_input_behind() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    client.send(&request(
        json!({"type": "exec_stream", "name": "sb", "command": "cat"}),
    ));
    let (mut asked, _) = accept(&listener);
    asked.answer(&ok());
    assert_eq!(client.next(), ok());
    client.send(&Request::ExecInput {
        data: "x".repeat(8 << 20),
    });
    std::thread::sleep(Duration::from_millis(300));
    drop(client);
    std::thread::sleep(Duration::from_secs(2));
    let since = Instant::now();
    let mut got = Vec::new();
    let _ = std::io::Read::read_to_end(&mut asked.reader, &mut got);
    assert!(since.elapsed() < LIMIT / 2, "the helper goes on");
    assert!(got.len() < 8 << 20, "all of it was handed on");
}

/// The same for many frames, of which the last ones are not even read when the
/// client leaves: its end is behind them.
#[test]
fn a_stream_ends_when_a_client_leaves_behind_unread_input() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    for verb in ["exec_stream", "attach", "attach_default"] {
        let data = "x".repeat(1000);
        let (input, mut open) = match verb {
            "exec_stream" => (Request::ExecInput { data }, json!({"command": "cat"})),
            _ => (Request::AttachInput { data }, json!({})),
        };
        open["type"] = verb.into();
        open["name"] = "sb".into();
        let mut client = helper.client();
        client.send(&request(open));
        let (mut asked, _) = accept(&listener);
        asked.answer(&ok());
        assert_eq!(client.next(), ok());
        // Until nobody takes any more of it.
        let limit = Some(Duration::from_millis(500));
        client.writer.set_write_timeout(limit).unwrap();
        let mut sent = 0;
        while write_message(&mut client.writer, &input).is_ok() {
            sent += 1;
        }
        drop(client);
        std::thread::sleep(Duration::from_secs(2));
        // The sandbox's side has ended: only what was handed on before is there.
        let since = Instant::now();
        let mut got = Vec::new();
        let _ = std::io::Read::read_to_end(&mut asked.reader, &mut got);
        assert!(since.elapsed() < LIMIT / 2, "{verb}: the helper goes on");
        let whole = got.iter().filter(|b| **b == b'\n').count();
        assert!((1..sent).contains(&whole), "{verb}: {whole} of {sent}");
    }
}

/// After a stream has ended the connection serves the next request, however
/// soon it comes; input that was under way when the command ended is dropped.
#[test]
fn a_connection_serves_the_next_request_after_a_stream() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    let sandbox = helper.sandbox("sb", "running", Some(std::process::id()));
    let listener = sandbox.listen();
    let mut client = helper.client();
    let streams = ["exec_stream", "attach", "attach_default"];
    // At once: the input and the next request are in the helper's buffer when the
    // stream begins.
    for (verb, at_once) in streams.iter().flat_map(|s| [(*s, false), (*s, true)]) {
        let input = |data: &str| match verb {
            "exec_stream" => Request::ExecInput { data: data.into() },
            _ => Request::AttachInput { data: data.into() },
        };
        let mut open = json!({"type": verb, "name": "sb"});
        if verb == "exec_stream" {
            open["command"] = "cat".into();
        }
        client.send(&request(open));
        if at_once {
            client.send(&input("one"));
            client.send(&Request::Ping);
        }
        let (mut asked, _) = accept(&listener);
        asked.answer(&ok());
        if !at_once {
            std::thread::sleep(Duration::from_millis(100));
            client.send(&input("one"));
        }
        let got: Request = read_message(&mut asked.reader, &mut String::new())
            .unwrap()
            .unwrap();
        assert_eq!(got, input("one"));
        asked.answer(&ok());
        let exit = Response::Guest(GuestEvent::Exit { code: 0 });
        asked.answer(&exit);
        for want in [ok(), ok(), exit] {
            assert_eq!(client.next(), want);
        }
        if at_once {
            assert!(matches!(client.next(), Response::Pong { .. }));
        } else {
            client.send(&input("late"));
            client.still_works();
        }
        client.still_works();
    }
}

/// A client that has sent all its requests and ended its writing, as a script that
/// pipes them in does, still reads the answers: it has not left.
#[cfg(unix)]
#[test]
fn a_client_that_only_ended_its_writing_gets_its_answers() {
    let helper = Helper::start();
    if !has_driver(&helper) {
        return;
    }
    let sandbox = helper.sandbox("sb", "running", None);
    let ending = json!({"ending": true});
    sandbox.state_of("running", None, Some(std::process::id()), ending);
    let listener = sandbox.listen();
    let mut client = helper.client();
    client.send(&start());
    client.send(&Request::Ping);
    client.writer.shutdown(std::net::Shutdown::Write).unwrap();
    std::thread::sleep(Duration::from_millis(500));
    sandbox.state("stopped", Some(0), None);
    drop(listener);
    match client.next() {
        Response::Error(e) => assert!(!e.message.contains("given up"), "{e}"),
        other => panic!("{other:?}"),
    }
    let answer = client.next();
    assert!(matches!(answer, Response::Pong { .. }), "{answer:?}");
}

/// A start that was tried and failed is `internal`, as protocol.md says; what
/// can't be started at all is in the wrong state.
#[test]
fn a_start_that_fails_is_told_from_one_that_cannot_be() {
    let helper = Helper::start();
    let sandbox = helper.sandbox("sb", "stopped", None);
    std::fs::write(sandbox.dir.join("origin.json"), r#"{"source":"cli"}"#).unwrap();
    let mut client = helper.client();
    for verb in ["start", "restart"] {
        let start = request(json!({"type": verb, "name": "sb"}));
        let _ = std::fs::remove_file(sandbox.dir.join("deploy.json"));
        let (code, message) = client.refusal(&start);
        if no_driver(code) {
            return;
        }
        assert_eq!(code, ErrorCode::InvalidState, "{message}");
        assert!(message.contains("no persisted spec"), "{message}");

        // Its root folder is gone.
        let config = runtime::config::SandboxConfig::builder().name("sb").build();
        let mut config = serde_json::to_value(config).unwrap();
        config["rootfs"] = json!({"source": "local_dir", "path": sandbox.dir.join("none")});
        let deploy = json!({"config_json": config.to_string()});
        std::fs::write(sandbox.dir.join("deploy.json"), deploy.to_string()).unwrap();
        let (code, message) = client.refusal(&start);
        assert_eq!(code, ErrorCode::Internal, "{message}");
        assert!(message.contains("sandbox failed to start"), "{message}");
    }
}

/// The helper's log goes to the file it is told, for the user alone, behind what
/// an earlier helper wrote there: the SDKs throw its output away.
#[test]
fn the_log_goes_to_a_file() {
    let tmp = tempfile::tempdir().unwrap();
    let log = tmp.path().join("helper.log");
    for helpers in 1..=2 {
        drop(Helper::start_with(&[("NANOSB_HELPER_LOG", &log)]));
        let text = std::fs::read_to_string(&log).unwrap();
        assert_eq!(
            text.matches("nanosb-runtime: listening on").count(),
            helpers
        );
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&log).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // One that can't be written keeps no helper from its work.
    let nowhere = tmp.path().join("none").join("helper.log");
    Helper::start_with(&[("NANOSB_HELPER_LOG", &nowhere)])
        .client()
        .still_works();
}
