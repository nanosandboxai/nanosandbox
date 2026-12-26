//! `nanosb-runtime serve` with the real program and no VM: what a client is told
//! about a sandbox that does not exist.

use std::io::BufReader;
use std::path::Path;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use nanosb_platform::local::LocalStream;
use nanosb_protocol::{read_message, write_message, ErrorCode, HelloRequest, Request, Response};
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
        let home = tempfile::Builder::new().prefix("nsb").tempdir().unwrap();
        let child = Command::new(env!("CARGO_BIN_EXE_nanosb-runtime"))
            .arg("serve")
            .env("NANOSB_HOME", home.path())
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
