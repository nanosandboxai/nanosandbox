# Terminal latency baseline (epic #288, TTY-1 #289)

Status: **VM-free metrics measured on macOS (baseline and after every epic #288 change); VM metrics and Linux pending** (`libkrun.a` is not built on the measuring host).

## How to reproduce

```bash
# VM-free (fake exec agent on a unix socket; runs in CI, asserts correctness only)
cargo test -p nanosb-cli tui::latency_test -- --nocapture
```

The harness lives in `src/tui/latency_test.rs`; the fake agent in
`src/tui/test_support.rs`. It drives the real `connect_exec_pty` path
(TUI → `runtime::exec` → unix socket) and replaces only the guest side.

## Environment

| | macOS |
|---|---|
| Hardware | Apple M3 Pro, 11 cores, 18 GiB |
| OS | macOS 26.6.2 |
| `nanosb` | 0.3.0 (`main` @ `cb8cca0`) |
| `LIBKRUN_SHA` | `a35080e9ab488a6659f6e6244cbbf2d4ce43c178` |
| Build | debug (`cargo test` profile) |

## Results

| Metric | p50 | p95 | max | n | Notes |
|---|---|---|---|---|---|
| Keystroke → guest (fake agent, idle) | 55.57 ms | 68.88 ms | 73.41 ms | 100 | 50 ms read timeout + 20 ms sleep in `connect_exec_pty` (`src/tui/terminal.rs:354`, `:386`) |
| 10 MiB output (fake agent) | — | — | 257.7 ms total | 1 | 38.8 MiB/s; 4 KiB JSON frames |
| Keystroke → echo rendered | pending | | | | Needs the extracted draw loop (TTY-2); code analysis: + 0–250 ms tick wait (`src/tui/run.rs:615`, `:332`) |
| Attach time (cold / reconnect) | pending (VM) | | | | Code analysis: ≥ 300 ms fixed sleep (`src/tui/run.rs:719`) |
| Control `ping` round-trip | pending (VM) | | | | Code analysis: 0–50 ms accept polling (`src/supervisor/mod.rs:1132`) |

### Observations

- The keystroke median (55 ms) is close to the top of the 0–70 ms range from
  code reading: while the agent is silent, the loop is nearly always inside the
  50 ms blocking read when a key arrives, and every timeout adds a 20 ms sleep.
- Found while measuring: the exec PTY blocking task never exits after its
  handle is dropped (it keeps looping on read timeouts), so a closed panel
  leaks a blocking thread and the test runtime cannot shut down. TTY-3 fixes
  this (`exec_pty_threads_exit_when_handle_dropped`).

## After-change rows

Rows are appended here by each TTY issue as it lands.

| Change | Keystroke → guest p50 / p95 / max | Keystroke → echo rendered p50 / p95 / max | 10 MiB output |
|---|---|---|---|
| Baseline (`cb8cca0`) | 55.57 / 68.88 / 73.41 ms | not measurable VM-free (code analysis: + 0–250 ms Tick wait) | 257.7 ms (38.8 MiB/s) |
| TTY-3 #291 + TTY-2 #290 (restartable reader, split reader/writer, paced redraw) | 0.07 / 0.17 / 1.45 ms | 3.54 / 9.01 / 11.92 ms (n = 40) | 244.8 ms (40.9 MiB/s); 3 repeat runs 261–272 ms |
| All of epic #288 (adds v2 handshake, sessions, byte-exact stdin); v1 fake agent | 0.18 / 0.31 / 0.70 ms | 5.36 / 11.36 / 13.21 ms (n = 40) | 259.5 ms (38.5 MiB/s), v1 framing |
| Exec channel v2 (TTY-7 #295), v2 fake agent | — | — | 8.4–12.8 ms over 3 runs (0.78–1.2 GiB/s) |

The echo metric (`baseline_keystroke_to_echo_rendered_fake`) runs the real
`drive()` main loop on a `TestBackend` against an echoing fake agent; it
was added with TTY-2 because the pre-change loop could not be driven
headlessly. Throughput is unchanged by the v1 changes; TTY-7's binary framing is
the throughput change (`throughput_10mib_v2_fake`). Caveat: the v1 fake sends
4 KiB JSON frames and the v2 fake 64 KiB raw frames, so the roughly 20x gap
includes the larger chunks. The real guest now reads 64 KiB in both modes.
Within the host path, every keystroke still takes the same route; the extra
handshake happens once per connection.
