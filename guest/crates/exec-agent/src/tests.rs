//! Connection-level tests: drive `serve::serve` over a unix socketpair, exactly
//! as the host would over vsock. Run with `scripts/guest-test.sh`.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use nanosb_protocol::exec_v2::{self, kind, DetachPolicy, SessionInfo};
use serde_json::{json, Value};

use crate::serve::serve;
use crate::session::{SessionRegistry, EXITED_RETENTION, MAX_SESSIONS};

fn leaked_registry() -> &'static SessionRegistry {
    Box::leak(Box::new(SessionRegistry::new()))
}

/// Host side of one connection.
struct Host {
    s: UnixStream,
    /// Output read past while waiting for something else (a session's first
    /// output can arrive before its `SESSION_INFO`); `v2_until_output` sees
    /// it first.
    early: Vec<u8>,
}

impl Host {
    fn connect(reg: &'static SessionRegistry) -> Host {
        let (host, guest) = UnixStream::pair().unwrap();
        std::thread::spawn(move || {
            let _ = serve(guest, reg);
        });
        host.set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        Host {
            s: host,
            early: Vec::new(),
        }
    }

    fn v1_send(&mut self, v: &Value) {
        let body = serde_json::to_vec(v).unwrap();
        self.s
            .write_all(&(body.len() as u32).to_le_bytes())
            .unwrap();
        self.s.write_all(&body).unwrap();
    }

    fn v1_recv(&mut self) -> Option<Value> {
        let mut len = [0u8; 4];
        self.s.read_exact(&mut len).ok()?;
        let mut buf = vec![0u8; u32::from_le_bytes(len) as usize];
        self.s.read_exact(&mut buf).ok()?;
        Some(serde_json::from_slice(&buf).unwrap())
    }

    /// Read v1 events until `exit`; returns (stdout text, exit code).
    fn v1_collect(&mut self) -> (String, i32) {
        let mut out = String::new();
        loop {
            let ev = self.v1_recv().expect("event");
            match ev["type"].as_str().unwrap() {
                "stdout" | "stderr" => out.push_str(ev["data"].as_str().unwrap()),
                "exit" => return (out, ev["code"].as_i64().unwrap() as i32),
                "started" => {}
                other => panic!("unexpected {other}: {ev}"),
            }
        }
    }

    fn upgrade(&mut self) {
        let hello = exec_v2::hello_frame();
        self.s
            .write_all(&(hello.len() as u32).to_le_bytes())
            .unwrap();
        self.s.write_all(&hello).unwrap();
        let ack = self.v1_recv().expect("hello_ack");
        assert_eq!(ack, json!({"type": "hello_ack", "version": 2}));
    }

    fn v2_send(&mut self, k: u8, payload: &[u8]) {
        self.s.write_all(&exec_v2::encode(k, payload)).unwrap();
    }

    fn v2_json(&mut self, k: u8, v: &Value) {
        self.v2_send(k, &serde_json::to_vec(v).unwrap());
    }

    fn v2_recv(&mut self) -> Option<exec_v2::Frame> {
        crate::wire::read_v2(&mut self.s).ok().flatten()
    }

    /// Read v2 frames until one of `kind` arrives; returns it and the stdout
    /// bytes seen on the way.
    fn v2_until(&mut self, want: u8) -> (exec_v2::Frame, Vec<u8>) {
        let mut out = Vec::new();
        loop {
            let f = self.v2_recv().expect("frame");
            if f.kind == want {
                return (f, out);
            }
            match f.kind {
                kind::STDOUT | kind::STDERR => out.extend_from_slice(&f.payload),
                kind::STARTED => {}
                kind::ERROR => panic!("error: {}", String::from_utf8_lossy(&f.payload)),
                other => panic!("unexpected kind {other:#04x}"),
            }
        }
    }

    /// Read stdout until `needle` shows up (in output already read past, or
    /// in new frames).
    fn v2_until_output(&mut self, needle: &[u8]) -> Vec<u8> {
        let mut out = std::mem::take(&mut self.early);
        while !out.windows(needle.len()).any(|w| w == needle) {
            let f = self.v2_recv().expect("frame");
            if matches!(f.kind, kind::STDOUT | kind::STDERR) {
                out.extend_from_slice(&f.payload);
            }
        }
        out
    }
}

fn sh(cmd: &str) -> Value {
    json!({"command": cmd, "shell": true})
}

fn alive(pid: u32) -> bool {
    // A zombie still answers kill(0); check /proc state too.
    let state = std::fs::read_to_string(format!("/proc/{pid}/stat")).unwrap_or_default();
    let exists = unsafe { libc::kill(pid as i32, 0) == 0 };
    exists && !state.contains(") Z ")
}

fn wait_until(limit: Duration, mut f: impl FnMut() -> bool) -> bool {
    let end = Instant::now() + limit;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

#[test]
fn v1_exec_roundtrip_unchanged() {
    let mut h = Host::connect(leaked_registry());
    h.v1_send(&sh("echo hi; exit 3"));
    assert_eq!(h.v1_collect(), ("hi\n".to_string(), 3));
}

/// A command that finishes early reports `exit` right away, not at its
/// `timeout_secs` deadline.
#[test]
fn exec_with_timeout_returns_when_child_exits() {
    let mut h = Host::connect(leaked_registry());
    let start = Instant::now();
    h.v1_send(&json!({"command": "true", "timeout_secs": 20}));
    assert_eq!(h.v1_collect(), (String::new(), 0));
    assert!(
        start.elapsed() < Duration::from_secs(2),
        "{:?}",
        start.elapsed()
    );
}

/// The timeout still kills a command that outlives it.
#[test]
fn exec_timeout_kills_a_long_running_child() {
    let mut h = Host::connect(leaked_registry());
    let start = Instant::now();
    h.v1_send(&json!({"command": "sleep", "args": ["30"], "timeout_secs": 1}));
    let (_, code) = h.v1_collect();
    assert_ne!(code, 0);
    assert!(
        start.elapsed() < Duration::from_secs(5),
        "{:?}",
        start.elapsed()
    );
}

#[test]
fn v1_output_keeps_utf8_split_across_reads() {
    let mut h = Host::connect(leaked_registry());
    // The emoji's 4 bytes arrive in two separate writes.
    h.v1_send(&sh(r"printf '\360\237'; sleep 0.2; printf '\230\200\n'"));
    let (out, code) = h.v1_collect();
    assert_eq!(code, 0);
    assert_eq!(out, "😀\n");
}

#[test]
fn stdin_b64_written_verbatim() {
    let mut h = Host::connect(leaked_registry());
    h.v1_send(&sh("od -An -tx1 | tr -d ' \\n'"));
    let raw = [0xffu8, 0xfe, b'A'];
    h.v1_send(&json!({
        "type": "stdin",
        "data": String::from_utf8_lossy(&raw),
        "data_b64": nanosb_protocol::base64_encode(&raw),
    }));
    h.v1_send(&json!({"type": "stdin_close"}));
    let (out, _) = h.v1_collect();
    assert_eq!(out, "fffe41");
}

#[test]
fn handshake_v2_raw_bytes_both_ways() {
    let mut h = Host::connect(leaked_registry());
    h.upgrade();
    h.v2_json(
        kind::REQ,
        &sh("od -An -tx1 | tr -d ' \\n'; printf '\\377\\376'"),
    );
    h.v2_send(kind::STDIN, &[0x00, 0xff, 0x80]);
    h.v2_send(kind::STDIN_CLOSE, &[]);
    let (exit, out) = h.v2_until(kind::EXIT);
    let mut want = b"00ff80".to_vec();
    want.extend_from_slice(&[0xff, 0xfe]);
    assert_eq!(out, want);
    let code: Value = serde_json::from_slice(&exit.payload).unwrap();
    assert_eq!(code["code"], 0);
}

#[test]
fn v2_rejects_oversized_control_frame() {
    let mut h = Host::connect(leaked_registry());
    h.upgrade();
    // Header announcing 1 GiB of RESIZE payload: the guest must drop the
    // connection without trying to read (or allocate) it.
    h.s.write_all(&[kind::RESIZE, 0, 0, 0, 0, 0x40]).unwrap();
    let mut buf = [0u8; 16];
    assert_eq!(h.s.read(&mut buf).unwrap_or(0), 0, "connection closed");
}

#[test]
fn v2_unknown_kind_reports_error_and_keeps_serving() {
    let mut h = Host::connect(leaked_registry());
    h.upgrade();
    h.v2_send(0x7f, b"");
    let f = h.v2_recv().unwrap();
    assert_eq!(f.kind, kind::ERROR);
    h.v2_json(kind::REQ, &sh("echo ok"));
    let (_, out) = h.v2_until(kind::EXIT);
    assert_eq!(out, b"ok\n");
}

#[test]
fn concurrent_connections_are_independent() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    a.v1_send(&json!({"command": "sh", "tty": true, "cols": 80, "rows": 24}));
    assert_eq!(a.v1_recv().unwrap()["type"], "started");
    // While A's interactive shell is open, B is served immediately.
    let t0 = Instant::now();
    let mut b = Host::connect(reg);
    b.v1_send(&json!({"type": "fs_exists", "path": "/"}));
    let resp = b.v1_recv().unwrap();
    assert_eq!(resp["exists"], true, "{resp}");
    assert!(t0.elapsed() < Duration::from_secs(2));
    // A is still alive and responsive.
    a.v1_send(&json!({"type": "stdin", "data": "echo still-here\n"}));
    let mut seen = String::new();
    while !seen.contains("still-here\r\n") {
        let ev = a.v1_recv().unwrap();
        seen.push_str(ev["data"].as_str().unwrap_or(""));
    }
}

fn open_session(h: &mut Host, cmd: &str, policy: DetachPolicy) -> SessionInfo {
    h.upgrade();
    h.v2_json(
        kind::SESSION_OPEN,
        &json!({"request": {"command": cmd, "shell": true, "tty": true, "cols": 80, "rows": 24}, "policy": policy}),
    );
    // The reader thread forwards output as soon as the child writes it, which
    // can be before the agent sends `SESSION_INFO` (the host queues such
    // output too): keep it for the next `v2_until_output`.
    let (f, early) = h.v2_until(kind::SESSION_INFO);
    h.early.extend_from_slice(&early);
    serde_json::from_slice(&f.payload).unwrap()
}

#[test]
fn attach_replays_then_streams() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    let info = open_session(
        &mut a,
        "echo one; sleep 0.3; echo two; read x; echo got-$x; sleep 30",
        DetachPolicy::default(),
    );
    a.v2_until_output(b"one");
    drop(a); // connection lost while the session keeps producing output
    std::thread::sleep(Duration::from_millis(600));

    let mut b = Host::connect(reg);
    b.upgrade();
    b.v2_json(kind::SESSION_ATTACH, &json!({"id": info.id, "since": 0}));
    let (f, _) = b.v2_until(kind::SESSION_INFO);
    let now: SessionInfo = serde_json::from_slice(&f.payload).unwrap();
    assert_eq!(now.pid, info.pid);
    let replay = b.v2_until_output(b"two");
    assert!(String::from_utf8_lossy(&replay).contains("one"));
    // Live input/output continues on the new connection.
    b.v2_send(kind::STDIN, b"abc\n");
    b.v2_until_output(b"got-abc");

    // Attaching with `since` = current offset replays nothing old.
    let offset = reg.info(&info.id).unwrap().offset;
    drop(b);
    let mut c = Host::connect(reg);
    c.upgrade();
    c.v2_json(
        kind::SESSION_ATTACH,
        &json!({"id": info.id, "since": offset}),
    );
    c.v2_until(kind::SESSION_INFO);
    c.v2_send(kind::STDIN, b"\x03"); // nothing replayed; ^C ends `sleep`
    reg.close(&info.id).unwrap();
}

#[test]
fn detach_does_not_kill_keep_running() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    let info = open_session(&mut a, "sleep 30", DetachPolicy::default());
    a.v2_send(kind::SESSION_DETACH, &[]);
    drop(a);
    std::thread::sleep(Duration::from_millis(300));
    reg.reap(Instant::now() + Duration::from_secs(60));
    assert!(alive(info.pid), "keep-running session must survive detach");
    assert!(!reg.info(&info.id).unwrap().attached);
    reg.close(&info.id).unwrap();
    assert!(wait_until(Duration::from_secs(3), || !alive(info.pid)));
}

#[test]
fn kill_after_grace_kills() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    let info = open_session(
        &mut a,
        "sleep 30",
        DetachPolicy::KillAfter { grace_secs: 1 },
    );
    drop(a);
    assert!(wait_until(Duration::from_secs(2), || !reg
        .info(&info.id)
        .unwrap()
        .attached));
    reg.reap(Instant::now()); // within grace
    assert!(alive(info.pid));
    reg.reap(Instant::now() + Duration::from_secs(2));
    assert!(wait_until(Duration::from_secs(3), || reg
        .info(&info.id)
        .is_some_and(|i| i.exited.is_some())));
}

#[test]
fn reap_idle_sessions() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    let info = open_session(
        &mut a,
        "sleep 30",
        DetachPolicy::KeepRunning {
            idle_limit_secs: 10,
        },
    );
    drop(a);
    assert!(wait_until(Duration::from_secs(2), || !reg
        .info(&info.id)
        .unwrap()
        .attached));
    reg.reap(Instant::now() + Duration::from_secs(11));
    assert!(wait_until(Duration::from_secs(3), || reg
        .info(&info.id)
        .is_some_and(|i| i.exited.is_some())));
    // Exited and detached: forgotten after the retention window.
    reg.reap(Instant::now() + EXITED_RETENTION + Duration::from_secs(60));
    assert!(reg.info(&info.id).is_none());
}

/// Attach `h` to the session `id` from its current offset on.
fn attach_now(h: &mut Host, reg: &SessionRegistry, id: &str) {
    h.upgrade();
    let since = reg.info(id).unwrap().offset;
    h.v2_json(kind::SESSION_ATTACH, &json!({"id": id, "since": since}));
    let (_, early) = h.v2_until(kind::SESSION_INFO);
    h.early.extend_from_slice(&early);
}

/// Every frame that `h` has sent has been handled (they are, one by one).
fn settle(h: &mut Host) {
    h.v2_send(kind::SESSION_LIST, &[]);
    while h.v2_recv().expect("frame").kind != kind::SESSION_LIST_RESP {}
}

#[test]
fn a_session_takes_input_only_from_its_attached_client() {
    for tty in [true, false] {
        let reg = leaked_registry();
        let mut a = Host::connect(reg);
        a.upgrade();
        // (A new size interrupts `read`.)
        let script = "echo ready; while read x || [ -t 0 ]; do echo got-$x; [ \"$x\" = size ] && stty size; done; echo ended; sleep 30";
        let mut request = sh(script);
        request["tty"] = tty.into();
        (request["cols"], request["rows"]) = (80.into(), 24.into());
        a.v2_json(kind::SESSION_OPEN, &json!({ "request": request }));
        let (f, early) = a.v2_until(kind::SESSION_INFO);
        a.early.extend_from_slice(&early);
        let info: SessionInfo = serde_json::from_slice(&f.payload).unwrap();
        a.v2_until_output(b"ready");
        a.v2_send(kind::STDIN, b"one\n");
        a.v2_until_output(b"got-one");

        let mut b = Host::connect(reg);
        attach_now(&mut b, reg, &info.id);
        // The older client is still connected; nothing it sends gets through.
        a.v2_send(kind::STDIN, b"stale\n");
        a.v2_json(kind::RESIZE, &json!({"cols": 11, "rows": 7}));
        a.v2_json(kind::SIGNAL, &json!({"signal": libc::SIGKILL}));
        a.v2_send(kind::STDIN_CLOSE, &[]);
        a.v2_send(kind::KILL, &[]);
        settle(&mut a);
        assert!(alive(info.pid), "tty: {tty}");
        // Nor does its end take the session from the newer one.
        a.v2_send(kind::SESSION_DETACH, &[]);
        settle(&mut a);
        assert!(reg.info(&info.id).unwrap().attached);

        b.v2_send(kind::STDIN, b"two\n");
        let mut seen = b.v2_until_output(b"got-two");
        if tty {
            b.v2_send(kind::STDIN, b"size\n");
            seen.extend(b.v2_until_output(b"24 80"));
            b.v2_json(kind::RESIZE, &json!({"cols": 90, "rows": 30}));
            b.v2_send(kind::STDIN, b"size\n");
            b.v2_until_output(b"30 90");
        } else {
            b.v2_send(kind::STDIN_CLOSE, &[]);
            b.v2_until_output(b"ended");
        }
        let seen = String::from_utf8(seen).unwrap();
        assert!(!seen.contains("stale"), "tty: {tty}: {seen}");
        b.v2_send(kind::KILL, &[]);
        assert!(wait_until(Duration::from_secs(3), || !alive(info.pid)));
    }
}

/// Input that the program has not taken yet waits only as long as its client is
/// the attached one.
#[test]
fn input_that_waits_ends_with_its_attachment() {
    for tty in [true, false] {
        let reg = leaked_registry();
        let mut a = Host::connect(reg);
        a.upgrade();
        let mut request = sh("stty raw -echo 2>/dev/null; echo ready; exec sleep 300");
        request["tty"] = tty.into();
        a.v2_json(kind::SESSION_OPEN, &json!({ "request": request }));
        let (f, early) = a.v2_until(kind::SESSION_INFO);
        a.early.extend_from_slice(&early);
        let info: SessionInfo = serde_json::from_slice(&f.payload).unwrap();
        a.v2_until_output(b"ready");
        // More than the terminal or the pipe holds.
        a.v2_send(kind::STDIN, &vec![b'x'; 1 << 20]);
        a.v2_send(kind::KILL, &[]);
        std::thread::sleep(Duration::from_millis(300));
        assert!(alive(info.pid), "tty: {tty}: the input waits");

        let mut b = Host::connect(reg);
        attach_now(&mut b, reg, &info.id);
        settle(&mut a);
        assert!(alive(info.pid), "tty: {tty}: the KILL came too late");
        b.v2_send(kind::KILL, &[]);
        assert!(wait_until(Duration::from_secs(3), || !alive(info.pid)));
    }
}

/// Clients that attach at the same moment: exactly one can type.
#[test]
fn of_many_that_attach_at_once_one_can_type() {
    const CLIENTS: usize = 50;
    let reg = leaked_registry();
    let mut opener = Host::connect(reg);
    let info = open_session(
        &mut opener,
        "stty -echo; echo ready; while read x; do echo got-$x; done",
        DetachPolicy::default(),
    );
    opener.v2_until_output(b"ready");
    let start = std::sync::Barrier::new(CLIENTS);
    let all_attached = std::sync::Barrier::new(CLIENTS);
    std::thread::scope(|scope| {
        for n in 0..CLIENTS {
            let (start, all_attached, id) = (&start, &all_attached, &info.id);
            scope.spawn(move || {
                let mut h = Host::connect(reg);
                h.upgrade();
                start.wait();
                h.v2_json(kind::SESSION_ATTACH, &json!({"id": id, "since": 0}));
                h.v2_until(kind::SESSION_INFO);
                settle(&mut h);
                all_attached.wait();
                h.v2_send(kind::STDIN, format!("client{n}\n").as_bytes());
                settle(&mut h);
            });
        }
    });
    let mut last = Host::connect(reg);
    last.upgrade();
    last.v2_json(kind::SESSION_ATTACH, &json!({"id": info.id, "since": 0}));
    last.v2_until(kind::SESSION_INFO);
    last.v2_send(kind::STDIN, b"end\n");
    let seen = String::from_utf8(last.v2_until_output(b"got-end")).unwrap();
    assert_eq!(seen.matches("got-client").count(), 1, "{seen}");
    reg.close(&info.id).unwrap();
}

/// A time that comes long after the handshake waited while the guest was paused. (The
/// time of this computer is told: nothing is set.)
#[test]
fn a_time_that_comes_late_is_said_to_be_late() {
    let reg = leaked_registry();
    for (waits, late) in [(0, false), (1200, true)] {
        let mut a = Host::connect(reg);
        a.upgrade();
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
        let told = json!({ "unix_ms": now.unwrap().as_millis() as u64 });
        std::thread::sleep(Duration::from_millis(waits));
        a.v2_json(kind::CLOCK, &told);
        let (f, _) = a.v2_until(kind::CLOCK_CHECKED);
        let done: exec_v2::ClockChecked = serde_json::from_slice(&f.payload).unwrap();
        assert_eq!((done.late, done.set), (late, false), "{done:?}");
    }
}

/// Try to open a session: its info, or the error and the exit code.
fn try_open(h: &mut Host, cmd: &str) -> Result<SessionInfo, (String, i64)> {
    h.upgrade();
    h.v2_json(kind::SESSION_OPEN, &json!({ "request": sh(cmd) }));
    let mut error = None;
    loop {
        let f = h.v2_recv().expect("frame");
        let said = |f: &exec_v2::Frame| serde_json::from_slice::<Value>(&f.payload).unwrap();
        match f.kind {
            kind::SESSION_INFO => return Ok(serde_json::from_slice(&f.payload).unwrap()),
            kind::ERROR => error = Some(said(&f)["message"].as_str().unwrap().to_string()),
            // (Of a session that ends at once, before its info.)
            kind::EXIT if error.is_none() => {}
            kind::EXIT => return Err((error.unwrap(), said(&f)["code"].as_i64().unwrap())),
            _ => {}
        }
    }
}

#[test]
fn only_so_many_sessions_are_open_at_once() {
    let reg = leaked_registry();
    // More than there may be, all at the same moment.
    let start = &std::sync::Barrier::new(MAX_SESSIONS + 5);
    let opened: Vec<_> = std::thread::scope(|scope| {
        let all: Vec<_> = (0..MAX_SESSIONS + 5)
            .map(|_| {
                scope.spawn(move || {
                    let mut h = Host::connect(reg);
                    start.wait();
                    let opened = try_open(&mut h, "exec sleep 300");
                    (h, opened)
                })
            })
            .collect();
        all.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let refused: Vec<_> = opened.iter().filter_map(|(_, o)| o.clone().err()).collect();
    assert_eq!((refused.len(), reg.list().len()), (5, MAX_SESSIONS));
    for (error, code) in refused {
        assert!(error.contains("too many sessions: 16"), "{error}");
        assert_eq!(code, 127);
    }
    // Plain commands are not sessions.
    let mut plain = Host::connect(reg);
    plain.v1_send(&sh("echo hi"));
    assert_eq!(plain.v1_collect(), ("hi\n".to_string(), 0));
    // A closed one makes room.
    let ids: Vec<_> = reg.list().into_iter().map(|s| s.id).collect();
    reg.close(&ids[0]).unwrap();
    let mut h = Host::connect(reg);
    try_open(&mut h, "exec sleep 300").unwrap();
    // A start that fails keeps none.
    reg.close(&ids[1]).unwrap();
    let mut h = Host::connect(reg);
    h.upgrade();
    let request = json!({"command": "/none/such"});
    h.v2_json(kind::SESSION_OPEN, &json!({ "request": request }));
    while h.v2_recv().expect("frame").kind != kind::EXIT {}
    let mut h = Host::connect(reg);
    try_open(&mut h, "exec sleep 300").unwrap();
    for s in reg.list() {
        reg.close(&s.id).unwrap();
    }
}

#[test]
fn exited_sessions_make_room_the_oldest_first() {
    let reg = leaked_registry();
    let mut hosts = Vec::new();
    let mut open = |cmd: &str| {
        let mut h = Host::connect(reg);
        let info = try_open(&mut h, cmd).unwrap();
        hosts.push(h);
        info.id
    };
    let ended = |id: &str| {
        let exited = || reg.info(id).unwrap().exited.is_some();
        assert!(wait_until(Duration::from_secs(3), exited));
    };
    // The one that was opened first exits last.
    let late = open("read x");
    let early = open("exit 3");
    ended(&early);
    let running: Vec<_> = (2..MAX_SESSIONS).map(|_| open("exec sleep 300")).collect();
    let mut h = Host::connect(reg);
    h.upgrade();
    h.v2_json(kind::SESSION_ATTACH, &json!({"id": late, "since": 0}));
    h.v2_until(kind::SESSION_INFO);
    h.v2_send(kind::STDIN_CLOSE, &[]);
    ended(&late);

    open("exec sleep 300");
    assert!(reg.info(&early).is_none() && reg.info(&late).is_some());
    open("exec sleep 300");
    assert!(reg.info(&late).is_none());
    assert!(running.iter().all(|id| reg.info(id).is_some()));
    for s in reg.list() {
        reg.close(&s.id).unwrap();
    }
}

#[test]
fn session_list_and_close() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    let info = open_session(&mut a, "sleep 30", DetachPolicy::default());
    a.v2_send(kind::SESSION_LIST, &[]);
    let (f, _) = a.v2_until(kind::SESSION_LIST_RESP);
    let list: Value = serde_json::from_slice(&f.payload).unwrap();
    assert_eq!(list["sessions"][0]["id"], info.id.as_str());
    a.v2_json(kind::SESSION_CLOSE, &json!({"id": info.id}));
    // Closing kills the process; its `exit` (sent by the session's waiter
    // thread) can overtake the `SESSION_INFO` reply on this connection.
    let f = loop {
        let f = a.v2_recv().expect("frame");
        if !matches!(f.kind, kind::EXIT | kind::STDOUT) {
            break f;
        }
    };
    assert_eq!(f.kind, kind::SESSION_INFO);
    assert!(reg.info(&info.id).is_none());
    assert!(wait_until(Duration::from_secs(3), || !alive(info.pid)));
    a.v2_json(kind::SESSION_ATTACH, &json!({"id": info.id}));
    // The closed session's `exit` may still be in flight on this connection.
    let f = loop {
        let f = a.v2_recv().unwrap();
        if !matches!(f.kind, kind::EXIT | kind::STDOUT) {
            break f;
        }
    };
    assert_eq!(f.kind, kind::ERROR);
}

#[test]
fn plain_exec_dies_with_its_connection() {
    let reg = leaked_registry();
    let mut a = Host::connect(reg);
    a.v1_send(&sh("echo $$; sleep 30"));
    assert_eq!(a.v1_recv().unwrap()["type"], "started");
    let pid: u32 = a.v1_recv().unwrap()["data"]
        .as_str()
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    drop(a);
    assert!(wait_until(Duration::from_secs(3), || !alive(pid)));
}

/// Also when the agent finds out as it tells what went wrong: here that the command
/// closed its input.
#[test]
fn plain_exec_dies_with_its_connection_on_an_error() {
    for v2 in [false, true] {
        let mut h = Host::connect(leaked_registry());
        let req = sh("exec <&-; echo pid=$$; exec sleep 300");
        let mut said = Vec::new();
        if v2 {
            h.upgrade();
            h.v2_json(kind::REQ, &req);
            said = h.v2_until_output(b"\n");
        } else {
            h.v1_send(&req);
            while !said.contains(&b'\n') {
                let ev = h.v1_recv().expect("event");
                said.extend_from_slice(ev["data"].as_str().unwrap_or("").as_bytes());
            }
        }
        let said = String::from_utf8(said).unwrap();
        let pid = said.trim().strip_prefix("pid=").unwrap().parse().unwrap();
        for _ in 0..100 {
            match v2 {
                true => h.v2_send(kind::STDIN, b"x"),
                false => h.v1_send(&json!({"type": "stdin", "data": "x"})),
            }
        }
        drop(h);
        let ended = wait_until(Duration::from_secs(5), || !alive(pid));
        assert!(ended, "v2: {v2}: the command goes on");
    }
}

/// A command that takes no input keeps its connection from reading on, a `KILL` too,
/// and the host's end may not even reach the guest then: another connection ends
/// it by its id.
#[test]
fn a_command_that_reads_nothing_is_killed_by_its_id() {
    for v2 in [false, true] {
        for tty in [false, true] {
            let reg = leaked_registry();
            let mut h = Host::connect(reg);
            let cmd = "stty raw 2>/dev/null; echo pid=$$; exec sleep 300";
            let mut req = sh(cmd);
            req["tty"] = tty.into();
            req["id"] = "mine".into();
            let mut said = Vec::new();
            if v2 {
                h.upgrade();
                h.v2_json(kind::REQ, &req);
                said = h.v2_until_output(b"\n");
            } else {
                h.v1_send(&req);
                while !said.contains(&b'\n') {
                    let ev = h.v1_recv().expect("event");
                    said.extend_from_slice(ev["data"].as_str().unwrap_or("").as_bytes());
                }
            }
            let said = String::from_utf8(said).unwrap();
            let pid = said.trim().strip_prefix("pid=").unwrap().parse().unwrap();
            let limit = Some(Duration::from_millis(500));
            h.s.set_write_timeout(limit).unwrap();
            let input = vec![b'x'; 16 << 10];
            let frame = match v2 {
                true => exec_v2::encode(kind::STDIN, &input),
                false => {
                    let data = String::from_utf8(input).unwrap();
                    let body = json!({"type": "stdin", "data": data}).to_string();
                    let mut frame = (body.len() as u32).to_le_bytes().to_vec();
                    frame.extend_from_slice(body.as_bytes());
                    frame
                }
            };
            while h.s.write_all(&frame).is_ok() {}
            assert!(alive(pid), "v2: {v2}, tty: {tty}");
            let mut other = Host::connect(reg);
            other.upgrade();
            for id in ["another", "mine"] {
                other.v2_json(kind::KILL, &json!({ "id": id }));
                other.v2_send(kind::SESSION_LIST, &[]);
                other.v2_until(kind::SESSION_LIST_RESP);
                let ended = wait_until(Duration::from_secs(5), || !alive(pid) || id != "mine");
                assert!(ended, "v2: {v2}, tty: {tty}: the command goes on");
                assert_eq!(alive(pid), id != "mine");
            }
            drop(h);
        }
    }
}

/// A word this agent does not know is not a start on the default port.
#[test]
fn an_unknown_command_is_no_port() {
    assert_eq!(crate::port_arg(None), Some(1024));
    assert_eq!(crate::port_arg(Some("7")), Some(7));
    for arg in ["", "give", "newer-verb", "-1", "10 24"] {
        assert_eq!(crate::port_arg(Some(arg)), None, "{arg:?}");
    }
}
