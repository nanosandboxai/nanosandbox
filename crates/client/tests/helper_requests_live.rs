//! Requests through a real helper to a real sandbox, frame by frame: what the
//! client library, which opens a connection for each call, does not show.
//!
//!   NANOSB_RUNTIME_BIN=<signed helper> NANOSB_TEST_IMAGE=<alpine> \
//!     cargo test -p nanosb-client --test helper_requests_live -- --ignored --nocapture

mod live_common;

use std::time::Duration;

use live_common::{images, start_daemon, Daemon, SandboxGuard};
use nanosb_client::connection::Connection;
use nanosb_client::{SandboxBuilder, SandboxClient};
use nanosb_platform::local::LocalStream;
use nanosb_protocol::{
    read_message, write_message, ExecRequest, GuestEvent, HelloRequest, Request, Response,
};

fn sandbox(d: &Daemon, name: &str) -> SandboxGuard {
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    images::pull_once(&image, |i| client.image_pull(i, |_| ()));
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

/// The same for one that reads no input, while more of it is under way than anybody
/// has read: through the helper, and on the sandbox's own socket.
#[test]
#[ignore = "boots a microVM"]
fn a_command_that_reads_nothing_ends_with_its_client() {
    let d = start_daemon("unread");
    let sb = sandbox(&d, "unread");
    let on = sb.client.sandbox(sb.name.clone());
    let running = |what: &str| {
        let count = format!("ps | grep -c '[s]leep {what}'; true");
        let out = on.shell(&count).unwrap().stdout;
        out.trim().parse::<u32>().unwrap()
    };
    let own = nanosb_client::sandbox_control_socket(&sb.name);
    for (socket, tty, secs) in [
        (&d.socket, false, "6001"),
        (&own, false, "6002"),
        (&own, true, "6003"),
    ] {
        let mut stream = LocalStream::connect(socket).unwrap();
        let mut req = command(&sb, &format!("exec sleep {secs}"));
        req.tty = tty;
        if !tty && socket == &own {
            req.name = None;
        }
        let hello = Request::Hello(HelloRequest::current("test"));
        for ask in [hello, Request::ExecStream(Box::new(req))] {
            write_message(&mut stream, &ask).unwrap();
        }
        let until = std::time::Instant::now() + Duration::from_secs(20);
        while running(secs) == 0 {
            assert!(std::time::Instant::now() < until, "{secs}: did not start");
        }
        let limit = Some(Duration::from_secs(2));
        stream.set_write_timeout(limit).unwrap();
        let data = "x".repeat(32 << 10);
        let input = Request::ExecInput { data };
        let mut frames = 0;
        while frames < 2000 && write_message(&mut stream, &input).is_ok() {
            frames += 1;
        }
        eprintln!("{secs}: {frames} frames were taken");
        drop(stream);
        let until = std::time::Instant::now() + Duration::from_secs(10);
        while running(secs) > 0 {
            assert!(std::time::Instant::now() < until, "{secs}: goes on");
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// A command that closes its input and writes on without end, while more input is
/// under way: the guest's error ends the stream and the command with it, and the
/// sandbox answers others.
#[test]
#[ignore = "boots a microVM"]
fn a_command_that_closes_its_input_and_writes_on_ends_with_its_stream() {
    let d = start_daemon("closed");
    let sb = sandbox(&d, "closed");
    let on = sb.client.sandbox(sb.name.clone());
    let own = nanosb_client::sandbox_control_socket(&sb.name);
    for round in 0..6 {
        let socket = [&d.socket, &own][round % 2];
        let mut writer = LocalStream::connect(socket).unwrap();
        let limit = Some(Duration::from_secs(20));
        writer.set_read_timeout(limit).unwrap();
        writer.set_write_timeout(limit).unwrap();
        let mut reader = std::io::BufReader::new(writer.try_clone().unwrap());
        let mut next = || {
            read_message::<_, Response>(&mut reader, &mut String::new())
                .expect("no answer in time")
                .expect("hung up")
        };
        let mut req = command(&sb, "head -c 3; exec <&-; exec yes");
        if socket == &own {
            req.name = None;
        }
        let hello = Request::Hello(HelloRequest::current("test"));
        for ask in [hello, Request::ExecStream(Box::new(req))] {
            write_message(&mut writer, &ask).unwrap();
        }
        let input = std::thread::spawn(move || {
            let data = "x".repeat(32 << 10);
            for _ in 0..64 {
                let data = data.clone();
                if write_message(&mut writer, &Request::ExecInput { data }).is_err() {
                    break;
                }
            }
            writer
        });
        loop {
            match next() {
                Response::Guest(GuestEvent::Error { .. }) => break,
                Response::Guest(GuestEvent::Exit { code }) => panic!("{round}: exit {code}"),
                Response::Error(e) => panic!("{round}: {e}"),
                _ => {}
            }
        }
        let mut writer = input.join().unwrap();
        write_message(&mut writer, &Request::Ping).unwrap();
        assert!(matches!(next(), Response::Pong { .. }), "{round}");
        let count = "sleep 1; ps | grep -c '[y]es$'; true";
        assert_eq!(on.shell(count).unwrap().stdout.trim(), "0", "{round}");
    }
}

/// The guest's agent, spoken to directly as the cloud's node does, with exec channel v2
/// (docs/protocol/exec-channel.md): `bytes` go into `cat` and come back at the same time.
#[cfg(unix)]
fn through_cat(socket: &std::path::Path, seed: usize, bytes: usize) {
    use nanosb_protocol::exec_v2::{encode, encode_json, kind, HEADER_LEN};
    use std::io::{Read, Write};

    let part = move |at: usize, len: usize| -> Vec<u8> {
        (at..at + len)
            .map(|n| (n / 4093 + n * 7 + seed) as u8)
            .collect()
    };
    let mut s = std::os::unix::net::UnixStream::connect(socket).unwrap();
    // Nothing for this long is a hang.
    let still = Some(Duration::from_secs(30));
    s.set_read_timeout(still).unwrap();
    s.set_write_timeout(still).unwrap();
    let hello = br#"{"type":"hello","versions":[2]}"#;
    s.write_all(&(hello.len() as u32).to_le_bytes()).unwrap();
    s.write_all(hello).unwrap();
    let mut len = [0; 4];
    s.read_exact(&mut len).unwrap();
    let mut ack = vec![0; u32::from_le_bytes(len) as usize];
    s.read_exact(&mut ack).unwrap();
    assert!(String::from_utf8_lossy(&ack).contains("hello_ack"));
    let request = serde_json::json!({ "command": "cat", "args": [] });
    s.write_all(&encode_json(kind::REQ, &request)).unwrap();

    let mut to = s.try_clone().unwrap();
    let writer = std::thread::spawn(move || {
        const CHUNK: usize = 64 * 1024;
        for at in (0..bytes).step_by(CHUNK) {
            let data = part(at, CHUNK.min(bytes - at));
            to.write_all(&encode(kind::STDIN, &data))
                .unwrap_or_else(|e| panic!("input stuck at {at} of {bytes}: {e}"));
        }
        to.write_all(&encode(kind::STDIN_CLOSE, &[])).unwrap();
    });
    let mut got = 0;
    loop {
        let mut header = [0; HEADER_LEN];
        s.read_exact(&mut header)
            .unwrap_or_else(|e| panic!("output stuck at {got} of {bytes}: {e}"));
        let mut data = vec![0; u32::from_le_bytes(header[2..6].try_into().unwrap()) as usize];
        s.read_exact(&mut data).unwrap();
        match header[0] {
            kind::STDOUT => {
                assert!(data == part(got, data.len()), "other bytes after {got}");
                got += data.len();
            }
            kind::STARTED => {}
            kind::EXIT => break,
            k => panic!("frame {k:#x}: {}", String::from_utf8_lossy(&data)),
        }
    }
    writer.join().unwrap();
    assert_eq!(got, bytes);
}

/// A command with much input and output at once goes through, alone and beside others. In
/// libkrun a request for credit could be overtaken by a newer credit update: the guest took
/// back what it had been told, and both sides waited for ever.
#[cfg(unix)]
#[test]
#[ignore = "boots a microVM"]
fn much_input_and_output_at_once_does_not_hang() {
    let d = start_daemon("cat");
    let client = SandboxClient::connect(&d.socket).unwrap();
    let image = std::env::var("NANOSB_TEST_IMAGE").unwrap_or("library/alpine:latest".into());
    images::pull_once(&image, |i| client.image_pull(i, |_| ()));
    // As small as the cloud's: one that has much to do for a little CPU hung most often.
    let sb = SandboxGuard {
        client,
        name: format!("cat{}", std::process::id()),
    };
    let spec = SandboxBuilder::new(image).name(&sb.name);
    sb.client
        .create_with(spec.cpus(1).memory_mb(256))
        .expect("create");
    let socket = nanosb_client::sandbox_dir(&sb.name).join("exec.sock");
    let rounds = std::env::var("NANOSB_ROUNDS").map_or(5, |v| v.parse().unwrap());
    let t = std::time::Instant::now();
    for round in 0..rounds {
        through_cat(&socket, round, 100_000_000);
        println!("round {round} after {:?}", t.elapsed());
    }
    std::thread::scope(|scope| {
        for seed in 0..4 {
            let socket = &socket;
            scope.spawn(move || through_cat(socket, seed, 50_000_000));
        }
    });
    println!("{rounds} rounds, and 4 at once, in {:?}", t.elapsed());
}
