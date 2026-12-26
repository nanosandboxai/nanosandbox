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
