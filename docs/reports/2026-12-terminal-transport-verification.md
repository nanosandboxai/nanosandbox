# Terminal transport verification (epic #288, TTY-12 #300)

Host: Apple M3 Pro, macOS 26.6.2, Rust 1.94.0, `nanosb` 0.3.0 + epic #288 changes
(uncommitted worktree on `main` @ `cb8cca0`). `libkrun.a` is **not built** on
this host, so nothing below ran in a real microVM. VM and Linux/KVM rows are
listed as pending, with the exact command to run.

## Automated suites (run 2026-12-07)

| Suite | Command | Result |
|---|---|---|
| TUI + CLI lib (headless, TestBackend) | `cargo test -p nanosb-cli --lib` | 495 passed, 3 ignored (VM) |
| Runtime lib (exec client, framing, gvproxy args) | `cargo test -p runtime --lib` | 92 passed |
| Protocol (incl. `exec_v2`, `utf8_carry`) | `cargo test -p nanosb-protocol` | 54 passed |
| Sandbox SDK + gateway | `cargo test -p sandbox -p gateway` | 307 + 7 passed |
| Host layer (state, client) | `cargo test -p nanosb-host` | 19 passed |
| Guest exec agent (aarch64 musl in `alpine`) | `scripts/guest-test.sh` | 17 passed (3 runs) |
| Protocol conformance harness builds | `cargo build -p nanosb-conformance` | OK |
| Format | `cargo fmt --all -- --check` | clean |
| Clippy | `cargo clippy --workspace -- -D warnings` | fails on **pre-existing** lints in files this epic does not touch (`crates/protocol/src/verbs.rs:387`, `types.rs:706-728`, `runtime-config/src/lib.rs:968`); no new warnings in changed code (`--cap-lints warn`, filtered to changed files) |

## Per-issue acceptance

| Issue | Verified by | Status |
|---|---|---|
| TTY-1 #289 harness | `tui::latency_test` (4 metrics) → [baseline report](2026-12-terminal-latency-baseline.md) | ✅ VM-free; VM rows pending |
| TTY-2 #290 redraw | `frame_pacing::*` (draw without Tick, bounded draws per burst, last chunk drawn, URL split once) | ✅ |
| TTY-3 #291 split reader/writer | `exec_pty_split::*`, `next_event_*` restartable-reader tests | ✅ keystroke → guest p95 68.9 → 0.31 ms |
| TTY-4 #292 readiness | `transport::{blocked_accept_is_woken_by_wake_pipe, connect_wakes_accept_immediately}`, `retry_backoff_sequence`, `probe_reports_negotiated_version`, `attach_attempts_immediately_on_supervisor_ready` | ✅ |
| TTY-5 #293 concurrency | guest `concurrent_connections_are_independent`, `conn_limit_caps_and_releases`; host `fs_call_times_out_on_silent_guest`, `busy_agent_maps_to_busy_error` | ✅ |
| TTY-6 #294 byte safety | `utf8_carry_*` (every split offset), guest `v1_output_keeps_utf8_split_across_reads`, `stdin_b64_written_verbatim`; host `v1_non_utf8_stdin_is_sent_as_b64`, `handshake_v2_with_v2_guest` (split emoji); TUI `exec_pty_non_utf8_input_reaches_*` | ✅ |
| TTY-7 #295 v2 framing | `v2_random_bytes_roundtrip` (1,000 payloads 0–70,000 B), `v2_kind_codes_are_pinned`, `handshake_v2_*`, `handshake_falls_back_to_v1_guest`, `forced_v1_sends_no_hello`, all legacy exec tests run through the v1 fallback, guest `handshake_v2_raw_bytes_both_ways`, `v2_rejects_oversized_control_frame` | ✅ 10 MiB in 8–13 ms vs 260 ms (fake agents) |
| TTY-8 #296 sessions | guest `attach_replays_then_streams`, `detach_does_not_kill_keep_running`, `kill_after_grace_kills`, `reap_idle_sessions`, `session_list_and_close`, `ring_buffer_keeps_last_1mib`; host `session_open_then_attach_since_offset`; TUI `exec_sessions::*` (reattach by id, replay only missed output, fallback when gone, adopt detached session, old guest) | ✅ |
| TTY-9 #297 hardening | `peer::*` (CID 2 only), `peer_uid_matches_current_euid`, `read_line_bounded_*`, `secure_exec_socket_sets_0600`, `gvproxy_command_disables_ssh_forward`, oversized-frame tests on both sides; [threat model](../architecture/terminal-transport-security.md) | ✅ |
| TTY-10 #298 naming | `terminal_status_bar_and_help_do_not_mention_ssh`; `grep -i ssh src/tui` leaves only legacy-gateway comments | ✅ |
| TTY-11 #299 egress spike | `scripts/bench/net/` + [report](2026-12-guest-egress-benchmark.md) | ⏳ harness ready, numbers need a VM |

## Pending: needs a codesigned binary and `libkrun.a`

```bash
runtime/scripts/build-libkrun.sh && cargo build --release -p nanosb-cli
# Ship the new guest agent (cross-compiled, as in CI):
(cd guest/crates/exec-agent && RUSTFLAGS="-C linker=rust-lld" \
  cargo build --release --target aarch64-unknown-linux-musl)
NANOSB_BINARY_PATH="$PWD/target/release/nanosb" \
  cargo test -p nanosb-cli tui::vm_test -- --ignored --nocapture
```

| Scenario | Expected |
|---|---|
| In-guest `python3 -c "import socket; s=socket.socket(40,1); s.connect((1,1024))"` | connection closed; agent logs `rejected vsock peer cid 1` |
| Interactive panel + `/upload` at the same time | upload completes while the panel stays live |
| Kill the TUI (`kill -9`), start it, attach to the same sandbox | same agent pid, screen restored from the replay ring |
| Panel survives a forced exec-socket reconnect | `/reconnect` re-attaches to the same agent and replays its screen |
| `ls -l <sandbox_dir>/exec.sock` | `srw-------` |
| `lsof -iTCP -sTCP:LISTEN -P \| grep gvproxy` | no SSH forward listener |
| `state.json` after boot | `"exec_ready": true` |
| Local / node agent / shim | `nanosb run`, `nanosb supervise --spec -` with a cloud `SandboxSpec`, and the shim all negotiate through the same `ExecClient`; re-run the epic #178 shim scenarios on Linux/KVM |
| 1,000 connect/disconnect cycles | guest fd count stable (`ls /proc/$(pidof exec-agent)/fd \| wc -l`) |

## Version

These changes add user-visible behaviour (persistent sessions, new env vars
`NANOSB_SESSION_IDLE_SECS` and `NANOSB_EXEC_PROTOCOL`), an additive state field
and a new exec channel version. They don't break any stable contract, so the
next release is a **MINOR** bump: `0.4.0`. Cut it with
`scripts/set-version.sh 0.4.0` and `scripts/set-sdk-version.sh 0.4.0` when
releasing. The bump is not applied in this change.
