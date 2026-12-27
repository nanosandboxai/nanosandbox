//! Requests through a real helper to a real sandbox, frame by frame: what the
//! client library, which opens a connection for each call, does not show.
//!
//!   NANOSB_RUNTIME_BIN=<signed helper> NANOSB_TEST_IMAGE=<alpine> \
//!     cargo test -p nanosb-client --test helper_requests_live -- --ignored --nocapture

mod live_common;

use std::time::Duration;

use live_common::{start_daemon, Daemon, SandboxGuard};
use nanosb_client::connection::Connection;
use nanosb_client::{SandboxBuilder, SandboxClient};
use nanosb_protocol::{ExecRequest, GuestEvent, Request, Response};

fn sandbox(d: &Daemon, name: &str) -> SandboxGuard {
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    let name = format!("{name}{}", std::process::id());
    let spec = SandboxBuilder::new(image).name(&name).memory_mb(512);
    client.create_with(spec).expect("create");
    SandboxGuard { client, name }
}

fn command(sb: &SandboxGuard, script: &str) -> ExecRequest {
    let mut req = ExecRequest::new("sh");
    req.args = vec!["-c".into(), script.into()];
    req.name = Some(sb.name.clone());
    req
}

/// One connection serves streams and plain requests in turn, also when the next
/// request is sent before the last frame of the stream was read.
#[test]
#[ignore = "boots a microVM"]
fn one_connection_serves_request_after_request() {
    let d = start_daemon("reuse");
    let sb = sandbox(&d, "reuse");
    let mut conn = Connection::dial_with_timeout(&d.socket, Duration::from_secs(20)).unwrap();
    for round in 0..30 {
        let tty = round % 3 == 0;
        let mut req = command(&sb, "read x; echo got $x; exit 4");
        (req.tty, req.cols, req.rows) = (tty, 80, 24);
        conn.send(&Request::ExecStream(Box::new(req))).unwrap();
        let input = Request::ExecInput {
            data: format!("{round}\n"),
        };
        conn.send(&input).unwrap();
        let exec = Request::Exec(Box::new(command(&sb, "echo next")));
        let at_once = round % 2 == 0;
        if at_once {
            conn.send(&exec).unwrap();
        }
        let mut said = String::new();
        loop {
            match conn.next_response().expect("no answer in time").unwrap() {
                Response::Guest(GuestEvent::Stdout { data }) => said += &data,
                Response::Guest(GuestEvent::Exit { code }) => break assert_eq!(code, 4),
                Response::Ok { .. } => {}
                other => panic!("round {round}: {other:?}"),
            }
        }
        assert!(said.contains(&format!("got {round}")), "{said:?}");
        if !at_once {
            // Too late for the command.
            conn.send(&input).unwrap();
            conn.send(&exec).unwrap();
        }
        match conn.next_response().expect("no answer in time").unwrap() {
            Response::ExecResult(r) => assert_eq!(r.stdout, "next\n"),
            other => panic!("round {round}: {other:?}"),
        }
    }
}

/// `exec` with `stdin` gives the command its input and its end: all of it to one
/// that reads, and no more than it wants to one that does not.
#[test]
#[ignore = "boots a microVM"]
fn exec_gives_a_command_its_input() {
    let d = start_daemon("stdin");
    let sb = sandbox(&d, "stdin");
    let run = |script: &str, input: &str| {
        let mut req = command(&sb, script);
        req.stdin = Some(input.into());
        sb.client.sandbox(sb.name.clone()).exec_with(req)
    };
    let large = "0123456789\u{e9}\u{20ac}\n".repeat(40_000);
    for (script, input, code, out) in [
        ("cat; exit 3", "abc", 3, "abc"),
        ("cat; echo end", "", 0, "end\n"),
        ("cat", &large, 0, &large),
        ("wc -c", &large, 0, &format!("{}\n", large.len())),
        // One that reads a part, one that reads nothing and ends at once, and one
        // that takes its time.
        ("head -c 3", &large, 0, "012"),
        ("true", &large, 0, ""),
        ("sleep 2; echo done", &large, 0, "done\n"),
        ("exec <&-; sleep 1; echo closed", &large, 0, "closed\n"),
    ] {
        for _ in 0..2 {
            let since = std::time::Instant::now();
            let r = run(script, input).unwrap_or_else(|e| panic!("{script}: {e}"));
            eprintln!("{script}, {} bytes: {:?}", input.len(), since.elapsed());
            assert_eq!(r.exit_code, code, "{script}: {}", r.stderr);
            assert!(r.stdout == out, "{script}: {} bytes", r.stdout.len());
        }
    }
}

/// A file of 12 MB goes in one `fs_write`; one that is too large for that is
/// refused with the reason, and the connection goes on.
#[test]
#[ignore = "boots a microVM"]
fn a_large_file_is_written_or_refused_with_the_reason() {
    use nanosb_client::Error;
    use nanosb_protocol::{base64_encode, ErrorCode, FsWriteSpec};
    let d = start_daemon("large");
    let sb = sandbox(&d, "large");
    // What protocol.md says goes in one request.
    let data: Vec<u8> = (0..12_000_000u32).map(|n| (n * 7 % 251) as u8).collect();
    let on = sb.client.clone().with_timeout(Duration::from_secs(120));
    let on = on.sandbox(sb.name.clone());
    on.fs_write("/tmp/large", &data).expect("12 MB");
    assert!(on.fs_read("/tmp/large").unwrap() == data);

    let mut conn = Connection::dial_with_timeout(&d.socket, Duration::from_secs(30)).unwrap();
    let write = Request::FsWrite(FsWriteSpec {
        name: Some(sb.name.clone()),
        path: "/tmp/too-large".into(),
        data_base64: base64_encode(&vec![0; 13_000_000]),
        append: false,
        mode: None,
    });
    match conn.call(&write) {
        Err(Error::Protocol(e)) if e.code == ErrorCode::BadRequest => {
            assert!(e.message.contains("fs_write_stream"), "{e}")
        }
        other => panic!("{other:?}"),
    }
    let next = Request::Exec(Box::new(command(&sb, "ls /tmp/too-large; echo next")));
    match conn.call(&next).unwrap() {
        Response::ExecResult(r) => assert_eq!(r.stdout, "next\n"),
        other => panic!("{other:?}"),
    }
}

/// Input that is too long for a frame ends the command with the reason, and the
/// connection goes on; the client's own calls cut their input, so a large paste
/// arrives whole.
#[test]
#[ignore = "boots a microVM"]
fn input_that_is_too_long_ends_its_command() {
    let d = start_daemon("input");
    let sb = sandbox(&d, "input");
    let mut conn = Connection::dial_with_timeout(&d.socket, Duration::from_secs(30)).unwrap();
    let mut req = command(&sb, "exec sleep 4321");
    req.tty = false;
    conn.send(&Request::ExecStream(Box::new(req))).unwrap();
    let data = "x".repeat(17 << 20);
    conn.send(&Request::ExecInput { data }).unwrap();
    assert!(matches!(
        conn.next_response(),
        Ok(Some(Response::Ok { .. }))
    ));
    match conn.next_response().expect("no answer in time").unwrap() {
        Response::Error(e) => {
            assert_eq!(e.code, nanosb_protocol::ErrorCode::BadRequest, "{e}")
        }
        other => panic!("{other:?}"),
    }
    let next = "sleep 2; ps | grep -c '[s]leep 4321'; true";
    match conn.call(&Request::Exec(Box::new(command(&sb, next)))) {
        Ok(Response::ExecResult(r)) => assert_eq!(r.stdout, "0\n", "the command runs on"),
        other => panic!("{other:?}"),
    }

    // (A terminal is the sandbox's own socket's to give.)
    let direct = SandboxClient::for_sandbox(&sb.name).unwrap();
    let mut session = direct
        .sandbox(sb.name.clone())
        .exec_pty(command(
            &sb,
            "stty raw -echo; echo ready; head -c 3000000 | wc -c",
        ))
        .unwrap();
    let mut said = String::new();
    let mut paste = Some("0123456789".repeat(300_000));
    while let Some(event) = session.read_events().unwrap() {
        if let GuestEvent::Stdout { data } = event {
            said += &data;
        }
        if said.contains("ready") {
            if let Some(paste) = paste.take() {
                session.send_input(paste.as_bytes()).unwrap();
            }
        }
    }
    assert!(said.contains("3000000"), "{said:?}");
}

/// A client that leaves a command which says nothing takes the command with it.
#[test]
#[ignore = "boots a microVM"]
fn a_command_ends_with_its_client() {
    let d = start_daemon("leave");
    let sb = sandbox(&d, "leave");
    let on = sb.client.sandbox(sb.name.clone());
    let running = || {
        let count = "ps | grep -c '[s]leep 5432'; true";
        let out = on.shell(count).unwrap().stdout;
        out.trim().parse::<u32>().unwrap()
    };
    let mut conn = Connection::dial_with_timeout(&d.socket, Duration::from_secs(20)).unwrap();
    let req = command(&sb, "exec sleep 5432");
    conn.call_stream(&Request::ExecStream(Box::new(req)))
        .unwrap();
    let until = std::time::Instant::now() + Duration::from_secs(10);
    while running() == 0 {
        assert!(std::time::Instant::now() < until, "it did not start");
    }
    drop(conn);
    while running() > 0 {
        assert!(std::time::Instant::now() < until, "the command goes on");
        std::thread::sleep(Duration::from_millis(100));
    }
}
