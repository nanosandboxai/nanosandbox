//! Terminal latency/throughput harness (epic #288, TTY-1 #289).
//!
//! VM-free metrics run in CI against a fake exec agent and print a Markdown
//! table (`--nocapture`). They assert only correctness (every byte arrives),
//! never timing, so they cannot flake; the numbers go into
//! `docs/reports/`.
//!
//! ```bash
//! cargo test -p nanosb-cli tui::latency_test -- --nocapture
//! ```

use std::time::{Duration, Instant};

use tokio::sync::mpsc;

use super::event::AppEvent;
use super::terminal::connect_exec_pty;
use super::test_support::{spawn_fake_exec_agent, FakeScript, Histogram};

const KEYSTROKE_SAMPLES: usize = 100;

/// Keystroke → guest: time from `write_tx.send` to the fake agent decoding the
/// `stdin` frame, while the agent is otherwise silent (the idle case users
/// feel when typing into an agent that is waiting for input).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baseline_keystroke_to_fake_agent() {
    let agent = spawn_fake_exec_agent(FakeScript::Silent);
    let (tx, _rx) = mpsc::unbounded_channel::<AppEvent>();
    let handle = connect_exec_pty(agent.path.clone(), "sh".into(), vec![], 80, 24, 1, tx)
        .await
        .expect("connect");

    let mut hist = Histogram::default();
    for i in 0..KEYSTROKE_SAMPLES {
        let before = agent.received_len();
        let t0 = Instant::now();
        handle.write_tx.send(b"a".to_vec()).unwrap();
        assert!(
            agent.wait_for_frames(before + 1, Duration::from_secs(2)),
            "keystroke {} never reached the agent",
            i
        );
        let arrived = agent.received.lock().unwrap()[before].0;
        hist.push(arrived.saturating_duration_since(t0));
        // Spread samples so they land at different points of any poll cycle.
        tokio::time::sleep(Duration::from_millis(3 + (i as u64 * 7) % 31)).await;
    }
    assert_eq!(agent.stdin_data().len(), KEYSTROKE_SAMPLES);
    println!("{}", hist.to_markdown_row("keystroke → guest (fake agent)"));
}

/// Output throughput: 10 MiB streamed by the agent until every byte arrives as
/// `TerminalData`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baseline_throughput_10mib_fake() {
    const TOTAL: usize = 10 << 20;
    let agent = spawn_fake_exec_agent(FakeScript::Burst {
        total: TOTAL,
        chunk: 4096,
    });
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let t0 = Instant::now();
    let _handle = connect_exec_pty(agent.path.clone(), "sh".into(), vec![], 80, 24, 1, tx)
        .await
        .expect("connect");

    let mut got = 0usize;
    let mut saw_marker = false;
    while !saw_marker {
        let ev = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("throughput stalled")
            .expect("channel closed");
        if let AppEvent::TerminalData { data, .. } = ev {
            if data == b"END-MARKER" {
                saw_marker = true;
            } else {
                got += data.len();
            }
        }
    }
    let elapsed = t0.elapsed();
    assert_eq!(got, TOTAL);
    println!(
        "| 10 MiB output (fake agent) | {:.1} ms | {:.1} MiB/s |",
        elapsed.as_secs_f64() * 1e3,
        (TOTAL as f64 / (1 << 20) as f64) / elapsed.as_secs_f64()
    );
}

/// Keystroke → echo rendered: time from `write_tx.send` until a frame drawn by
/// the real main loop (`drive`) contains the echoed text. The fake agent
/// echoes stdin back as stdout, like a PTY in cooked mode.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn baseline_keystroke_to_echo_rendered_fake() {
    use super::app::{AgentPanel, App, PanelMode};
    use super::frame_pacer::FramePacer;
    use super::run::drive;
    use super::terminal::PanelTerminal;
    use ratatui::backend::TestBackend;
    use ratatui::Terminal;

    let agent = spawn_fake_exec_agent(FakeScript::EchoStdin);
    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let mut app = App::new();
    let mut panel = AgentPanel::new("claude");
    panel.mode = PanelMode::Terminal;
    panel.terminal = Some(PanelTerminal::new(100, 20));
    let panel_id = panel.panel_id;
    let handle = connect_exec_pty(
        agent.path.clone(),
        "sh".into(),
        vec![],
        100,
        20,
        panel_id,
        tx.clone(),
    )
    .await
    .expect("connect");
    let write_tx = handle.write_tx.clone();
    panel.terminal_handle = Some(handle);
    app.panels.push(panel);
    app.focused_panel = 0;
    app.show_welcome = false;
    let mut terminal = Terminal::new(TestBackend::new(120, 30)).unwrap();
    let mut pacer = FramePacer::default();

    let screen_has = |t: &Terminal<TestBackend>, needle: &str| {
        let buf = t.backend().buffer();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf.cell((x, y)).unwrap().symbol());
            }
        }
        s.contains(needle)
    };

    let mut hist = Histogram::default();
    for i in 0..40 {
        let marker = format!("k{:02}", i);
        // Clear the line so earlier markers don't linger on screen.
        write_tx.send(b"\r\x1b[2K".to_vec()).unwrap();
        let t0 = Instant::now();
        write_tx.send(marker.clone().into_bytes()).unwrap();
        let deadline = t0 + Duration::from_secs(2);
        loop {
            let _ = tokio::time::timeout(
                Duration::from_micros(500),
                drive(&mut terminal, &mut app, &mut rx, &tx, &mut pacer),
            )
            .await;
            if screen_has(&terminal, &marker) {
                hist.push(t0.elapsed());
                break;
            }
            assert!(Instant::now() < deadline, "echo {marker} never rendered");
        }
        tokio::time::sleep(Duration::from_millis(5 + (i as u64 * 11) % 23)).await;
    }
    println!(
        "{}",
        hist.to_markdown_row("keystroke → echo rendered (fake agent)")
    );
}

/// Output throughput over exec channel v2 (TTY-7 #295): the same 10 MiB, sent
/// as raw 64 KiB `STDOUT` frames by a fake v2 guest, through the real
/// `connect_exec_pty` session path to `TerminalData`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn throughput_10mib_v2_fake() {
    use nanosb_platform::local::LocalListener;
    use nanosb_protocol::exec_v2::{self, kind};
    use std::io::{Read, Write};

    const TOTAL: usize = 10 << 20;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("exec.sock");
    let listener = LocalListener::bind(&path).unwrap();
    std::thread::spawn(move || {
        for s in listener.incoming() {
            let Ok(mut s) = s else { return };
            std::thread::spawn(move || {
                let mut len = [0u8; 4];
                s.read_exact(&mut len).unwrap();
                let mut hello = vec![0u8; u32::from_le_bytes(len) as usize];
                s.read_exact(&mut hello).unwrap();
                let ack = br#"{"type":"hello_ack","version":2}"#;
                s.write_all(&(ack.len() as u32).to_le_bytes()).unwrap();
                s.write_all(ack).unwrap();
                let mut h = [0u8; exec_v2::HEADER_LEN];
                if s.read_exact(&mut h).is_err() {
                    return;
                }
                let (k, _, n) = exec_v2::parse_header(&h).unwrap();
                let mut p = vec![0u8; n];
                s.read_exact(&mut p).unwrap();
                match k {
                    kind::SESSION_LIST => {
                        let _ = s.write_all(&exec_v2::encode_json(
                            kind::SESSION_LIST_RESP,
                            &serde_json::json!({"sessions": []}),
                        ));
                    }
                    kind::SESSION_OPEN => {
                        let _ = s.write_all(&exec_v2::encode_json(
                            kind::STARTED,
                            &serde_json::json!({"pid": 0}),
                        ));
                        let _ = s.write_all(&exec_v2::encode_json(
                            kind::SESSION_INFO,
                            &serde_json::json!({"id": "s1", "pid": 1, "offset": 0, "ring_start": 0}),
                        ));
                        let chunk = vec![b'a'; 64 * 1024];
                        let mut sent = 0;
                        while sent < TOTAL {
                            let n = chunk.len().min(TOTAL - sent);
                            if s.write_all(&exec_v2::encode(kind::STDOUT, &chunk[..n]))
                                .is_err()
                            {
                                return;
                            }
                            sent += n;
                        }
                        let _ = s.write_all(&exec_v2::encode(kind::STDOUT, b"END-MARKER"));
                        std::thread::sleep(Duration::from_secs(5));
                    }
                    _ => {}
                }
            });
        }
    });

    let (tx, mut rx) = mpsc::unbounded_channel::<AppEvent>();
    let t0 = Instant::now();
    let _handle = connect_exec_pty(path.clone(), "sh".into(), vec![], 80, 24, 1, tx)
        .await
        .expect("connect");
    let mut got = 0usize;
    loop {
        let ev = tokio::time::timeout(Duration::from_secs(30), rx.recv())
            .await
            .expect("throughput stalled")
            .expect("channel closed");
        if let AppEvent::TerminalData { data, .. } = ev {
            if data.ends_with(b"END-MARKER") {
                got += data.len() - b"END-MARKER".len();
                break;
            }
            got += data.len();
        }
    }
    let elapsed = t0.elapsed();
    assert_eq!(got, TOTAL);
    println!(
        "| 10 MiB output, exec channel v2 (fake agent) | {:.1} ms | {:.1} MiB/s |",
        elapsed.as_secs_f64() * 1e3,
        (TOTAL as f64 / (1 << 20) as f64) / elapsed.as_secs_f64()
    );
}
