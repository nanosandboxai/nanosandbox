//! Opt-in live checks and terminal bench against an already running sandbox
//! (see `docs/desktop.md` and `desktop/bench/pty.md`).
//!
//! The WebView cannot be driven on macOS (no WKWebView WebDriver), so these
//! run the Rust functions behind the app's views, and the pane terminal path
//! up to the WebView (`exec_pty` → `PtyReader` → `Bridge`), against a real
//! sandbox through the app's helper at `$NANOSB_HOME/desktop/helper.sock`.
//!
//! ```text
//! # any running sandbox started with the exec channel, e.g.
//! nanosb run --name bench-1 --exec --cpus 1 --memory 512 alpine:latest sleep 3600
//! NANOSB_LIVE_SANDBOX=bench-1 \
//!   cargo test -p nanosb-desktop --release --test live_vm -- --ignored --nocapture --test-threads=1
//! ```
//!
//! `NANOSB_BENCH_RUNS` sets the number of 200 MiB throughput runs (default 3).
//!
//! Without `NANOSB_LIVE_SANDBOX`, each test starts the helper and creates its
//! own shell sandbox through the desktop core (as `e2e_vm` does; needs
//! `NANOSB_BINARY_PATH`) and removes it at the end. This is how the tests run
//! on Windows, where there is no `nanosb run`:
//!
//! ```text
//! set NANOSB_BINARY_PATH=%NANOSB_HOME%\desktop\runtime\<version>\bin\nanosb-runtime.exe
//! cargo test -p nanosb-desktop --release --test live_vm -- --ignored --nocapture --test-threads=1
//! ```
//!
//! Nothing here deletes: the upload goes to a fresh `/tmp/nanosb-live-*`
//! guest directory, and the image pull is `alpine:latest`.

mod vm_common;

use std::sync::mpsc;
use std::time::{Duration, Instant};

use nanosb_client::SandboxClient;
use nanosb_desktop::commands::pty::{pane_command, pane_request, pty_item};
use nanosb_desktop::commands::{fs, images, inspect, logs, snapshots, volumes};
use nanosb_desktop::pty_bridge::{Bridge, PtyItem, PtySink};

/// `NANOSB_LIVE_SANDBOX`, else a shell sandbox created for this test (removed
/// when the returned guard drops).
fn sandbox() -> (String, Option<(vm_common::KillOnDrop, vm_common::Helper)>) {
    if let Some(name) = std::env::var("NANOSB_LIVE_SANDBOX")
        .ok()
        .filter(|n| !n.is_empty())
    {
        return (name, None);
    }
    let status = vm_common::helper();
    let state = tempfile::tempdir().unwrap();
    let ws = nanosb_desktop::commands::workspace::Workspace::default();
    let (name, _) =
        vm_common::create_shell(&status, &ws, state.path(), &std::sync::Mutex::default());
    let guard = vm_common::KillOnDrop {
        name: name.clone(),
        socket: status.helper_socket.clone(),
    };
    // (Dropped in this order.)
    (name, Some((guard, status)))
}

fn live_helper() -> (SandboxClient, Vec<String>) {
    // The app's helper (`$NANOSB_HOME/desktop/helper.sock`), not the CLI's.
    let socket = nanosb_desktop::runtime_mgr::RuntimeCfg::from_env(None).helper_socket;
    let client = SandboxClient::connect(&socket).expect("helper");
    let caps = client
        .capabilities()
        .iter()
        .map(|c| c.as_str().to_string())
        .collect();
    (client, caps)
}

#[test]
#[ignore = "needs NANOSB_LIVE_SANDBOX (a running sandbox) and its helper, or NANOSB_BINARY_PATH"]
fn live_views() {
    let (name, _guard) = sandbox();
    let (client, caps) = live_helper();
    let home = nanosb_host::supervisor::nanosb_home();

    let rows = client.list(true).expect("list");
    assert!(rows.iter().any(|r| r.name == name), "{name} not listed");
    println!("sandboxes: {}", rows.len());

    let lines = logs::recent(&client, &caps, &name, 20).expect("logs");
    println!("logs: {} recent lines", lines.len());

    let root = fs::list(&client, &caps, &name, "/").expect("fs list /");
    assert!(root.iter().any(|e| e.name == "etc"), "{root:?}");
    let host = tempfile::tempdir().unwrap();
    let file = host.path().join("hello.txt");
    std::fs::write(&file, b"hello from dsk16\n").unwrap();
    let dest = format!("/tmp/nanosb-live-{}", std::process::id());
    let plan = fs::plan_upload(std::slice::from_ref(&file), &dest).expect("plan");
    let sb = client.sandbox(name.clone());
    sb.fs_mkdir(&dest, true).expect("mkdir");
    let sent = fs::run_upload(&sb, &plan, &mut |_, _| {}).expect("upload");
    let preview =
        fs::read(&client, &caps, &name, &format!("{dest}/hello.txt"), 1024).expect("read");
    assert_eq!(
        preview.text, "hello from dsk16\n",
        "uploaded {sent} B; the guest file has {} B",
        preview.size
    );
    println!("files: uploaded {sent} B to {dest}, read back");

    let snaps = snapshots::list(&client, &caps, &name).expect("snapshots");
    println!("snapshots: {}", snaps.len());
    let vols = volumes::list(&client, &caps, &home.join("sandboxes")).expect("volumes");
    println!("volumes: {}", vols.len());
    let imgs = images::list(&client, &caps).expect("images");
    println!("images: {}", imgs.len());

    struct Pulled(mpsc::Sender<images::ImagePullEvent>);
    impl images::PullSink for Pulled {
        fn send(&mut self, ev: images::ImagePullEvent) -> Result<(), String> {
            self.0.send(ev).map_err(|e| e.to_string())
        }
    }
    let (tx, rx) = mpsc::channel();
    let pull = images::start_pull(&client, &caps, "alpine:latest", Pulled(tx)).expect("pull");
    let mut events = 0;
    let end = loop {
        let ev = rx
            .recv_timeout(Duration::from_secs(300))
            .expect("pull event");
        events += 1;
        if !matches!(ev, images::ImagePullEvent::Progress { .. }) {
            break ev;
        }
    };
    drop(pull);
    println!("image pull alpine:latest: {events} events, end {end:?}");

    println!("/disk: {:?}", inspect::disk_table(&home));
    println!(
        "/gc --dry-run: {:?}",
        // Read-only; an empty created set lists nothing but counts the rest.
        nanosb_desktop::commands::gc::dry_run(
            &home,
            &std::collections::BTreeMap::new(),
            std::time::SystemTime::now()
        )
    );
}

/// Acks every batch at once and hands it (with its arrival time) to the test.
struct Timed(Bridge, mpsc::Sender<(Instant, Vec<u8>)>);

impl PtySink for Timed {
    fn send(&mut self, bytes: Vec<u8>) -> Result<(), String> {
        self.0.ack(bytes.len() as u64);
        self.1
            .send((Instant::now(), bytes))
            .map_err(|e| e.to_string())
    }
}

struct Term {
    writer: nanosb_client::PtyWriter,
    rx: mpsc::Receiver<(Instant, Vec<u8>)>,
}

impl Term {
    fn open(name: &str) -> Self {
        let cmd = pane_command(&nanosb_client::sandbox_dir(name), None).expect("pane command");
        let client = SandboxClient::for_sandbox(name).expect("control.sock");
        let session = client
            .sandbox(name.to_string())
            .exec_pty(pane_request(
                cmd,
                120,
                40,
                nanosb_desktop::resume::workdir(&nanosb_client::sandbox_dir(name)),
            ))
            .expect("exec_pty");
        let (mut reader, writer) = session.split().expect("split");
        let bridge = Bridge::new();
        let (tx, rx) = mpsc::channel();
        let sink = Timed(bridge.clone(), tx);
        std::thread::spawn(move || {
            let next = || loop {
                match reader.next() {
                    Ok(Some(ev)) => {
                        if let Some(item) = pty_item(ev) {
                            return item;
                        }
                    }
                    Ok(None) => {
                        return PtyItem::End {
                            code: None,
                            error: None,
                        }
                    }
                    Err(e) => {
                        return PtyItem::End {
                            code: None,
                            error: Some(e.to_string()),
                        }
                    }
                }
            };
            bridge.run(next, sink).ok();
        });
        Self { writer, rx }
    }

    /// Read until `needle` appears in the output collected so far.
    fn until(&self, seen: &mut Vec<u8>, needle: &[u8], within: Duration) -> Instant {
        let deadline = Instant::now() + within;
        loop {
            if find(seen, needle).is_some() {
                return Instant::now();
            }
            let left = deadline.saturating_duration_since(Instant::now());
            let (_, chunk) = self
                .rx
                .recv_timeout(left)
                .unwrap_or_else(|_| panic!("no {:?} in output", String::from_utf8_lossy(needle)));
            seen.extend_from_slice(&chunk);
        }
    }

    fn drain(&self) {
        while self.rx.recv_timeout(Duration::from_millis(300)).is_ok() {}
    }
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

fn pct(sorted: &[f64], p: f64) -> f64 {
    sorted[((sorted.len() as f64 - 1.0) * p).round() as usize]
}

#[test]
#[ignore = "needs NANOSB_LIVE_SANDBOX (a running sandbox started with --exec), or NANOSB_BINARY_PATH"]
fn live_pty_bench() {
    let (name, _guard) = sandbox();
    let mut term = Term::open(&name);
    let mut seen = Vec::new();
    term.writer.input(b"echo READY-$((40+2))\n").unwrap();
    term.until(&mut seen, b"READY-42", Duration::from_secs(30));
    term.drain();

    // Keystroke echo: one key, wait for its echo, 200 times.
    let mut lat = Vec::new();
    for _ in 0..200 {
        let t = Instant::now();
        term.writer.input(b"x").unwrap();
        let (at, _) = term.rx.recv_timeout(Duration::from_secs(5)).expect("echo");
        lat.push(at.duration_since(t).as_secs_f64() * 1000.0);
        std::thread::sleep(Duration::from_millis(10));
    }
    term.writer.input(b"\x15").unwrap(); // Ctrl-U: drop the typed line
    term.drain();
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    println!(
        "echo ms (n=200): p50 {:.2} p95 {:.2} p99 {:.2} max {:.2}",
        pct(&lat, 0.5),
        pct(&lat, 0.95),
        pct(&lat, 0.99),
        lat[lat.len() - 1]
    );

    // Throughput: 200 MiB of `yes` through the PTY, measured on the host.
    let runs: u32 = std::env::var("NANOSB_BENCH_RUNS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(3);
    for run in 1..=runs {
        let mut seen = Vec::new();
        term.writer
            .input(&b"yes | head -c 209715200; echo; echo DONE-$((1+run))\n".replace_run(run))
            .unwrap();
        let start = Instant::now();
        let mut bytes = 0usize;
        let marker = format!("DONE-{}", 1 + run).into_bytes();
        loop {
            let (_, chunk) = term
                .rx
                .recv_timeout(Duration::from_secs(120))
                .expect("yes output");
            bytes += chunk.len();
            seen.extend_from_slice(&chunk);
            if seen.len() > 64 {
                seen.drain(..seen.len() - 64);
            }
            if find(&seen, &marker).is_some() {
                break;
            }
        }
        let secs = start.elapsed().as_secs_f64();
        println!(
            "throughput run {run}: {bytes} B received in {secs:.2} s = {:.1} MB/s ({:.1} MiB/s; payload 200 MiB = {:.1} MB/s)",
            bytes as f64 / secs / 1e6,
            bytes as f64 / secs / 1048576.0,
            209715200.0 / secs / 1e6
        );
        term.drain();
    }

    // UTF-8 integrity: 40000 box-drawing characters.
    let mut seen = Vec::new();
    term.writer
        .input(b"printf '\\342\\224\\200%.0s' $(seq 1 40000); echo; echo UTF-$((4+4))\n")
        .unwrap();
    term.until(&mut seen, b"UTF-8\r", Duration::from_secs(60));
    let text = String::from_utf8_lossy(&seen);
    let boxes = text.matches('\u{2500}').count();
    let bad = text.matches('\u{FFFD}').count();
    println!("utf8: {boxes} of 40000 U+2500, {bad} U+FFFD");
    term.writer.shutdown().ok();
}

trait ReplaceRun {
    fn replace_run(&self, run: u32) -> Vec<u8>;
}

impl ReplaceRun for [u8] {
    /// `$((1+run))` with the run number filled in.
    fn replace_run(&self, run: u32) -> Vec<u8> {
        String::from_utf8_lossy(self)
            .replace("$((1+run))", &format!("$((1+{run}))"))
            .into_bytes()
    }
}
