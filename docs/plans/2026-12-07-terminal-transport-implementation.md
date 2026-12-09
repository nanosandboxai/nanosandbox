# Terminal Transport (Epic #288) Implementation Plan

> **Implementation status (2026-12-07):** implemented in the working tree; see
> [`../reports/2026-12-terminal-transport-verification.md`](../reports/2026-12-terminal-transport-verification.md).
> Where the implementation deliberately differs from this plan:
> - **TUI session file.** There is no TUI session file to persist the exec
>   session id in. Instead, a fresh attach adopts the newest live, detached
>   guest session (`session_list`), which covers "TUI killed and restarted".
> - **Host filesystem calls and uploads stay on v1 framing.** `FS_REQ`/`FS_RESP`
>   exist in v2, and `FS_DATA`/`FS_END` are reserved. Uploads keep the exec +
>   base64 path, with a 60 s I/O timeout.
> - **`ExecError::Busy` is retryable**, inside the existing 10 s start window.
>   `assume_started_on_timeout` was not needed: readiness is now a handshake.
> - **`runtime-config` `ssh_pubkey` is not deprecated.** The legacy runtime
>   mode still sets it. Only the `sandbox::Sandbox` `ssh_*` accessors are
>   deprecated.
> - **Shared codec.** The v2 codec and `Utf8Carry` live in `crates/protocol`
>   (`exec_v2.rs`, `utf8_carry.rs`), shared by the host and the guest.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the TUI ↔ microVM terminal instant, robust across disconnects and hardened, per epic #288 (TTY-1 … TTY-12, issues #289–#300).

**Architecture:** Remove timer/polling latency in the TUI (`src/tui/run.rs`, `src/tui/terminal.rs`), make the host exec reader restartable and bounded (`runtime/crates/runtime/src/exec.rs`), make the guest agent concurrent, peer-checked and session-aware (`guest/crates/exec-agent`), then add a negotiated binary exec protocol v2 with persistent sessions. Public NDJSON protocol and SDKs stay unchanged.

**Tech Stack:** Rust 1.94 (edition 2021), tokio, ratatui 0.29 `TestBackend`, libc (`poll`, `getpeereid`, `AF_VSOCK`), serde_json.

**Spec:** `docs/plans/2026-12-07-terminal-transport-epic-plan.md` (+ issues #288–#300).

## Global Constraints

- Every TUI change adds/updates tests in `src/tui/tests.rs` or `src/tui/vm_test.rs`.
- Gates per task: `cargo fmt --all`, `cargo clippy --workspace -- -D warnings`, `cargo test -p nanosb-cli`, `cargo test -p runtime --lib`, `cargo test -p sandbox -p gateway` when touched.
- Guest crate (`guest/crates/exec-agent`, outside the workspace, Linux-only) is checked with `RUSTFLAGS="-C linker=rust-lld" cargo build --release --target aarch64-unknown-linux-musl` (same as `.github/workflows/e2e.yml:150`); its unit tests run as a static musl binary in a local `alpine` container.
- Host must accept old guests (v1 JSON framing) and old hosts must keep working against new guests.
- Max exec frame: `MAX_FRAME_LEN = 64 * 1024 * 1024` bytes on both sides (guest already: `main.rs:822`).
- Host CID as seen by the guest: `2` (`VMADDR_CID_HOST`; libkrun fork `unix.rs:307` sets `src_cid = VSOCK_HOST_CID`).
- gvproxy SSH forward disabled with `-ssh-port -1` (pinned `aca08de`).
- No commits without the user's explicit OK; one commit per task, conventional subject, issue number in the body.
- Runtime/supervisor/guest tasks: state local + node-agent (`nanosb supervise --spec -`) + shim impact in the commit/PR.

## Review Focus

1. **Guest sends length prefix and body in two writes with a delay** → host must decode correctly (TTY-3; test `next_event_survives_split_frame_with_delay` in Task 3).
2. **A read timeout fires mid-frame** → no bytes lost, next call continues the same frame (`next_event_timeout_mid_body_resumes`, Task 3).
3. **Hostile length `0xFFFF_FFFF`** → protocol error without allocation; TUI panel shows error, app survives (`next_event_rejects_oversized_frame`, Task 3; `fs_call_rejects_oversized_frame`, Task 3).
4. **Burst of output then silence** → the last chunk is drawn without any further event (`last_chunk_of_burst_is_rendered`, Task 5).
5. **Panel closed while reader is blocked** → writer and reader threads both exit, no leaked blocking task (`exec_pty_threads_exit_when_handle_dropped`, Task 4).

---

## File map

| File | Responsibility | Tasks |
|---|---|---|
| `guest/crates/exec-agent/src/vsock.rs` | `accept` returns peer CID; reject non-host | 1 |
| `guest/crates/exec-agent/src/peer.rs` (new) | `fn is_host_peer(cid: u32) -> bool` (platform-neutral, unit-tested) | 1 |
| `runtime/crates/runtime/src/exec/frame.rs` (new; `exec.rs` becomes `exec/mod.rs` only if needed — prefer a sibling `exec_frame.rs` module) | `FrameReader` restartable decoder + `MAX_FRAME_LEN` | 3 |
| `runtime/crates/runtime/src/exec.rs` | `ExecHandle` uses `FrameReader` + `poll`; `fs_call_on` capped; `ExecWriter::write_stdin_bytes` | 3, 10, 11 |
| `src/tui/terminal.rs` | `connect_exec_pty` split reader/writer | 4 |
| `src/tui/frame_pacer.rs` (new) | `FramePacer` | 5 |
| `src/tui/run.rs` | `drive()` loop, dirty on `TerminalData`, per-frame URL scan, back-off | 5, 9 |
| `src/tui/latency_test.rs` (new) + `src/tui/test_support.rs` (new) | harness + fake exec agent | 2 |
| `src/supervisor/mod.rs` | poll-based accept + wake pipe, macOS peer check, bounded lines, exec.sock 0600, readiness | 6, 8, 9 |
| `runtime/crates/runtime/src/runtime/gvproxy.rs` | `-ssh-port -1` | 6 |
| `guest/crates/exec-agent/src/main.rs` | thread-per-connection, cap, Utf8Carry, v2, sessions | 7, 10, 11, 12 |
| `docs/protocol/exec-channel.md` (new) | exec channel v1/v2 + sessions | 11, 12 |
| `docs/architecture/terminal-transport-security.md` (new) | threat model | 6 |
| `docs/reports/*` (new) | baseline, spike, verification | 2, 15, 16 |

---

## Wave 1 — immediate wins (TTY-9 item 4, TTY-1, TTY-3, TTY-2)

### Task 1: Guest rejects non-host vsock peers (TTY-9 #297, item 4)

**Files:**
- Create: `guest/crates/exec-agent/src/peer.rs`
- Modify: `guest/crates/exec-agent/src/vsock.rs` (`accept`), `guest/crates/exec-agent/src/main.rs` (`run`, `mod peer;`)

**Interfaces:**
- Produces: `pub fn is_host_peer(cid: u32) -> bool` (`peer.rs`); `VsockListener::accept(&self) -> Result<(VsockStream, u32 /*peer cid*/), String>`.

- [ ] **Step 1: Failing tests in `peer.rs`**
```rust
#[test] fn host_cid_is_accepted() { assert!(is_host_peer(2)); }
#[test] fn local_and_guest_cids_are_rejected() {
    for cid in [0, 1, 3, 4, u32::MAX] { assert!(!is_host_peer(cid), "cid {cid}"); }
}
```
- [ ] **Step 2:** Build the test binary for musl and run in alpine → FAIL (fn missing).
Run: `scripts/guest-test.sh` (Step 3b) — expected: compile error `is_host_peer` not found.
- [ ] **Step 3a: Implement** `is_host_peer` (`cid == 2`); `accept` passes a `sockaddr_vm` + len to `libc::accept` and returns `addr.svm_cid`; `run()` closes the stream and logs `diag("exec-agent: rejected vsock peer cid {cid}")` when `!is_host_peer(cid)`.
- [ ] **Step 3b: Add `scripts/guest-test.sh`**: mirrors `guest/crates/exec-agent` + `crates/protocol` into `$TMPDIR` with a stub workspace root (works from git worktrees nested in a checkout), runs `cargo test --no-run --target aarch64-unknown-linux-musl` with `RUSTFLAGS="-C linker=rust-lld"`, then executes the produced test binary in `docker run --rm -v …:/t alpine:latest /t/<bin>`. Exit code = test result.
- [ ] **Step 4:** `scripts/guest-test.sh` → PASS; `cargo build --release --target aarch64-unknown-linux-musl` (in the mirror) → OK.
- [ ] **Step 5:** VM check (when a codesigned binary exists): `nanosb exec <sb> -- sh -c 'python3 - <<EOF …connect((1, 1024))…EOF'` → connection closed without reply. Record in PR.
- [ ] **Step 6: Commit** `fix(exec-agent): accept vsock connections only from the host CID` (refs #297).

### Task 2: Baseline harness, VM-free part + VM ignored part (TTY-1 #289)

**Files:**
- Create: `src/tui/test_support.rs` (`#[cfg(test)]`), `src/tui/latency_test.rs` (`#[cfg(test)]`), `docs/reports/README.md`, `docs/reports/2026-12-terminal-latency-baseline.md`
- Modify: `src/tui/mod.rs` (declare both modules)

**Interfaces:**
- Produces (`test_support.rs`):
  - `pub struct FakeExecAgent { pub path: PathBuf, pub received: Arc<Mutex<Vec<(Instant, serde_json::Value)>>>, … }`
  - `pub fn spawn_fake_exec_agent(script: FakeScript) -> FakeExecAgent`
  - `pub enum FakeScript { EchoStdin, Silent, Burst { total: usize, chunk: usize }, SplitFrame { delay: Duration }, OversizedLen }`
  - `pub struct Histogram(Vec<Duration>)` with `push`, `p50()`, `p95()`, `max()`, `to_markdown_row(name) -> String`.
- Socket path rule (macOS 104-byte limit): `std::env::temp_dir().join(format!("nsb-t{}-{}.sock", pid, seq))`.

- [ ] **Step 1: Tests** in `latency_test.rs`:
  - `baseline_keystroke_to_fake_agent` — 200 iterations, `write_tx.send(b"a")` → fake agent receipt; prints histogram; asserts only that all 200 arrived.
  - `baseline_throughput_10mib_fake` — fake `Burst{ total: 10<<20, chunk: 4096 }`; measures until all `TerminalData` bytes counted; asserts byte count == 10 MiB.
  - `#[ignore] vm_baseline_all_metrics` — requires `NANOSB_BINARY_PATH`; boots one interactive sandbox like `vm_test.rs`, measures the five metrics, prints Markdown.
- [ ] **Step 2:** `cargo test -p nanosb-cli tui::latency_test -- --nocapture` → PASS (numbers printed). No product code changed.
- [ ] **Step 3:** Record macOS numbers in the report (hardware, OS, `cat VERSION`, `LIBKRUN_SHA`); Linux row left "pending" until run on the KVM host.
- [ ] **Step 4: Commit** `test(tui): terminal latency baseline harness` (refs #289).

### Task 3: Restartable, bounded exec frame reader (TTY-3 #291 runtime part + TTY-9 #297 item 1)

**Files:**
- Create: `runtime/crates/runtime/src/exec_frame.rs` (declared in `runtime/crates/runtime/src/lib.rs` as `pub(crate) mod exec_frame;`)
- Modify: `runtime/crates/runtime/src/exec.rs:173-180` (struct), `:394-423` (`try_start`), `:443-480` (`next_event`), `:536-560` (`read_len`, `fs_call_on`)

**Interfaces:**
- Produces:
  - `pub const MAX_FRAME_LEN: usize = 64 * 1024 * 1024;` (re-exported as `runtime::exec::MAX_FRAME_LEN`)
  - `pub(crate) struct FrameReader { buf: Vec<u8> }` with `fn push(&mut self, bytes: &[u8])`, `fn next_frame(&mut self) -> Result<Option<Vec<u8>>, FrameError>`, `fn is_empty(&self) -> bool`
  - `pub(crate) enum FrameError { TooLarge(usize) }`
  - `ExecHandle::next_event(timeout)` semantics unchanged for callers: `None` or `Some(ZERO)` = block; `Some(t)` = wait ≤ t then `Err(ExecError::Io(kind TimedOut))`; **no bytes are ever lost on timeout**. `SO_RCVTIMEO` is never set; waiting uses `libc::poll` on the fd.

- [ ] **Step 1: Failing tests** (in `exec.rs` test module, using existing `fake_agent`):
  - `next_event_survives_split_frame_with_delay` — fake writes 4-byte len, sleeps 200 ms, writes body; host calls `next_event(Some(50ms))` in a loop tolerating `TimedOut`; asserts decoded `Output("hello")`.
  - `next_event_timeout_mid_body_resumes` — fake writes len + half body, sleeps 150 ms, writes rest; first call with 50 ms returns `TimedOut`, later call returns the full chunk.
  - `next_event_rejects_oversized_frame` — fake writes `0xFFFF_FFFFu32` LE; asserts `ExecError::Protocol(m)` with `m.contains("too large")`, and that it returns in < 1 s.
  - `fs_call_rejects_oversized_frame` — same via `fs_stat`.
  - `next_event_blocks_without_timeout_after_probe` — fake replies `started` immediately, waits 700 ms, sends `exit`; `start()` then `next_event(None)` must return `Exit` (proves the 500 ms probe timeout no longer sticks on macOS).
  - `FrameReader` unit tests: two frames in one push; one frame across three pushes; `TooLarge` on header alone.
- [ ] **Step 2:** `cargo test -p runtime --lib exec` → the five new tests FAIL.
- [ ] **Step 3: Implement** `FrameReader`; in `ExecHandle` replace `applied_timeout` with `reader: FrameReader`; `next_event` = loop { `reader.next_frame()?` → decode; else `wait_readable(fd, deadline)` via `libc::poll(POLLIN)` (EINTR → retry); `read` up to 64 KiB into a scratch buffer; `0` bytes → `Ok(None)` if `reader.is_empty()` else `Err(Protocol("connection closed mid-frame"))` }. `fs_call_on` checks `len > MAX_FRAME_LEN` before `vec![0u8; len]`.
- [ ] **Step 4:** `cargo test -p runtime --lib` → all PASS (existing exec tests unchanged). `cargo test -p nanosb-cli` → PASS (supervisor/TUI callers unchanged).
- [ ] **Step 5: Commit** `fix(runtime): restartable exec frame reader with a 64 MiB frame cap` (refs #291, #297).

### Task 4: Split TUI exec PTY reader and writer (TTY-3 #291 TUI part)

**Files:** Modify `src/tui/terminal.rs:304-397` (`connect_exec_pty`); tests in `src/tui/tests.rs`.

**Interfaces:**
- Consumes: `ExecHandle::next_event(None)` (Task 3), `ExecHandle::try_clone_writer() -> io::Result<ExecWriter>`, `ExecWriter::{write_stdin, resize}`.
- Produces: `connect_exec_pty` signature and returned `SshTerminalHandle { write_tx, resize_tx }` unchanged.

- [ ] **Step 1: Failing tests** (`tests.rs`, using `test_support::spawn_fake_exec_agent`):
  - `exec_pty_keystroke_reaches_silent_agent_fast` — `FakeScript::Silent` (replies `started`, then nothing); `write_tx.send(b"x")`; assert stdin frame received within 5 ms (median of 50).
  - `exec_pty_resize_while_streaming_and_idle` — resize during `Burst` and after it; both `resize` frames received.
  - `exec_pty_paste_1mib_in_order` — 1 MiB payload in 4 KiB sends; concatenated stdin data equals input.
  - `exec_pty_threads_exit_when_handle_dropped` — drop the handle; fake agent observes EOF within 1 s.
  - `exec_pty_split_frame_does_not_desync` — `FakeScript::SplitFrame{delay: 200ms}` then a second frame; both `TerminalData` arrive in order, no `SshDisconnected`.
- [ ] **Step 2:** `cargo test -p nanosb-cli exec_pty_` → FAIL (latency/desync).
- [ ] **Step 3: Implement**: reader `spawn_blocking` loops `next_event(None)` and maps events exactly as today; writer `spawn_blocking` owns `ExecWriter`, merges `write_rx`/`resize_rx` by forwarding both into one `tokio::sync::mpsc::UnboundedReceiver<Input>` (`enum Input { Bytes(Vec<u8>), Resize(u16, u16) }`) read with `blocking_recv`; after each wake drains `try_recv`, concatenates all `Bytes` into one `write_stdin` call, applies only the last `Resize`. Reader exit → `shutdown(Shutdown::Both)` on a `try_clone` of the stream; writer channel closed → same. No `sleep`.
- [ ] **Step 4:** `cargo test -p nanosb-cli` → PASS; run `tui::vm_test` (ignored) with a codesigned binary if available.
- [ ] **Step 5: Commit** `fix(tui): split exec PTY reader and writer` (closes #291).

### Task 5: Redraw on terminal output with frame pacing (TTY-2 #290)

**Files:** Create `src/tui/frame_pacer.rs`; modify `src/tui/run.rs` (`:411-471` loop → `drive`, `:612-617` dirty rule, `:798-900` URL scan), `src/tui/app.rs` (`AgentPanel.url_scan_dirty: bool`), `src/tui/mod.rs`; tests in `src/tui/tests.rs`.

**Interfaces:**
- Produces:
  - `pub struct FramePacer { last_draw: Option<Instant>, min_interval: Duration }`, `pub const MIN_FRAME_INTERVAL: Duration = Duration::from_millis(16)`, `pub enum Draw { Now, At(Instant), Idle }`, `pub fn decide(&self, now: Instant, dirty: bool) -> Draw`, `pub fn drew(&mut self, at: Instant)`.
  - `pub async fn drive<B: ratatui::backend::Backend>(terminal: &mut Terminal<B>, app: &mut App, rx: &mut UnboundedReceiver<AppEvent>, tx: &UnboundedSender<AppEvent>, pacer: &mut FramePacer) -> io::Result<DriveExit>`; `pub enum DriveExit { Quit, RunTuiTool { binary: String, path: PathBuf }, ChannelClosed }`. `run_tui` calls `drive` in a loop, handling `RunTuiTool` suspend/resume as today, then re-enters.
  - `pub fn App::scan_dirty_panel_urls(&mut self, now: Instant)` — moved body of the two URL blocks; called by `drive` right before each draw.
  - Burst drain bound: `const MAX_EVENTS_PER_FRAME: usize = 512`.
- [ ] **Step 1: Failing tests:**
  - `frame_pacer_*` unit tests: idle when clean; `Now` when dirty and ≥16 ms since last; `At(last+16ms)` when dirty inside the interval.
  - `terminal_data_triggers_draw_without_tick` — `#[tokio::test(start_paused = true)]`, `CountingBackend` (wraps `TestBackend`, counts `flush`), one panel with a terminal, send one `TerminalData`; drop `tx` after 50 ms of paused time; assert draws ≥ 1 and screen contains the data.
  - `burst_of_1000_chunks_bounded_draws` — queue 1000 `TerminalData` before driving; assert draws ≤ 3.
  - `last_chunk_of_burst_is_rendered` — final screen contains `"END-MARKER"` sent as the last chunk.
  - `url_split_across_chunks_detected_once` — OAuth URL in three chunks; `pending_urls.len() == 1`.
- [ ] **Step 2:** `cargo test -p nanosb-cli frame_pacer terminal_data_triggers burst_of last_chunk url_split` → FAIL.
- [ ] **Step 3: Implement** per Interfaces; `handle_event` sets `needs_render = true` for every event (remove the `TerminalData` exclusion) and sets `panel.url_scan_dirty = true` instead of scanning.
- [ ] **Step 4:** `cargo test -p nanosb-cli` → PASS (existing URL tests keep passing); `cargo clippy --workspace -- -D warnings`.
- [ ] **Step 5:** Re-run Task 2 harness; add "after TTY-2/3" row to the report.
- [ ] **Step 6: Commit** `feat(tui): redraw on terminal output with 60 fps frame pacing` (closes #290).

---

## Wave 2 — hardening and concurrency (TTY-9 rest, TTY-5)

### Task 6: Remaining transport hardening (TTY-9 #297 items 2, 3, 5, 6 + docs)

**Files:** `src/supervisor/mod.rs:1165-1200` (peer), `:1221`, `:1336` (lines), `:687-701` (`wait_for_guest_exec` → chmod), `src/main.rs:1477` & `src/tui/run.rs:1573` (direct exec.sock paths), `runtime/crates/runtime/src/runtime/gvproxy.rs:405-424`, new `docs/architecture/terminal-transport-security.md`.

**Interfaces:**
- Produces: `pub(crate) fn peer_uid(stream: &UnixStream) -> io::Result<u32>` (Linux `SO_PEERCRED`, macOS `libc::getpeereid`); `pub(crate) fn read_line_bounded<R: BufRead>(r: &mut R, buf: &mut String, max: usize) -> io::Result<usize>` (`ErrorKind::InvalidData` on overflow); `const MAX_CONTROL_LINE: usize = 1024 * 1024`; `pub fn secure_exec_socket(path: &Path) -> io::Result<()>` (chmod 0600 + verify) in `runtime::exec`.
- [ ] **Step 1: Failing tests:** `peer_uid_matches_current_euid` (UnixStream::pair); `read_line_bounded_rejects_overlong_line` (2 MiB without `\n` → `InvalidData`); `read_line_bounded_reads_normal_line`; `secure_exec_socket_sets_0600` (bind a temp UnixListener, mode 0o777 first); `gvproxy_command_disables_ssh_forward` (extract arg building into `fn gvproxy_args(...) -> Vec<String>`; assert contains `["-ssh-port","-1"]` and no reserved port).
- [ ] **Step 2:** run → FAIL. **Step 3:** implement. **Step 4:** `cargo test -p nanosb-cli -p runtime --lib` PASS.
- [ ] **Step 5:** Write the threat-model doc (socket × who can connect × grants); link from `docs/protocol/README.md` and `runtime/docs/zero-image-customization-security.md`.
- [ ] **Step 6: Commit** `fix(security): harden exec/control sockets and drop gvproxy SSH forward` (closes #297 with Task 1).

### Task 7: Concurrent guest exec-agent + host timeouts (TTY-5 #293)

**Files:** `guest/crates/exec-agent/src/main.rs:223-236` (`run`), `vsock.rs:49` (backlog 128), new `guest/crates/exec-agent/src/conn_limit.rs`; host `runtime/crates/runtime/src/exec.rs` (fs deadline), `src/tui/upload.rs:161-200`, comment `src/supervisor/proto.rs:1107`; `guest/crates/exec-agent/Cargo.toml` version bump.

**Interfaces:**
- Produces (guest): `pub struct ConnLimit { max: usize, active: AtomicUsize }`, `fn try_acquire(&'static self) -> Option<ConnGuard>`; `const MAX_CONNECTIONS: usize = 64`; busy reply `ExecEvent::Error { message: "exec agent busy: too many connections".into() }`.
- Produces (host): `ExecClient::with_io_timeout(self, d: Duration) -> Self` (default `None` = today); fs calls and `exec_upload` use `Duration::from_secs(60)`; timeout surfaces as `ExecError::Io(TimedOut)`.
- [ ] **Step 0:** Repro with VM (interactive panel + upload) — record result in PR.
- [ ] **Step 1: Failing tests:** guest `conn_limit_caps_and_releases` (65th acquire = None; drop one → acquire works); host `fs_call_times_out_on_silent_guest` (fake agent never replies; `with_io_timeout(100ms)` → `TimedOut` < 1 s); VM `#[ignore] vm_upload_during_interactive_session`, `vm_two_pty_sessions_independent` in `src/tui/vm_test.rs`.
- [ ] **Step 2–4:** run → FAIL, implement (`run()` spawns `std::thread::Builder::new().name(format!("conn-{n}"))` per accepted host peer after `try_acquire`), run → PASS (`scripts/guest-test.sh`, `cargo test -p runtime --lib`, `cargo test -p nanosb-cli`).
- [ ] **Step 5:** 1,000 connect/disconnect cycles in VM; fd count stable. Re-run epic #178 shim scenarios on Linux.
- [ ] **Step 6: Commit** `fix(exec-agent): serve concurrent host connections` (closes #293, refs #93).

---

## Wave 3 — readiness and byte safety (TTY-4, TTY-6)

### Task 8: Poll-based supervisor accept with wake pipe (TTY-4 #292 part 1)

**Files:** `src/supervisor/mod.rs:1060-1145`.
**Interfaces:** `pub(crate) struct WakePipe { rd: OwnedFd, wr: OwnedFd }` with `new() -> io::Result<Self>`, `wake(&self)`, `fd(&self)`; `fn wait_accept(listener_fd, wake_fd) -> io::Result<AcceptWake>`; `enum AcceptWake { Ready, Woken }`.
- [ ] Tests: `blocked_accept_is_woken_by_wake_pipe` (< 50 ms); `control_ping_roundtrip_under_2ms` (supervisor test harness, p95 of 200).
- [ ] Implement: remove `set_nonblocking(true)` and both 50 ms sleeps; every path that clears `running` calls `wake()`.
- [ ] Commit `perf(supervisor): event-driven control socket accept` (refs #292).

### Task 9: Readiness signal, explicit start outcomes, exponential back-off (TTY-4 #292 part 2)

**Files:** `src/supervisor/mod.rs:687-701`, state file writer, `runtime/crates/runtime/src/exec.rs:165-170, 394-423`, `src/tui/run.rs:40, 712-740, 1090-1105`, `docs/protocol/protocol.md` (state field), `docs/runtime-capability-contract.md`.
**Interfaces:** `pub fn backoff(attempt: u32) -> Duration` in `src/tui/run.rs` = `min(10ms * 2^(attempt-1), 500ms)`; state JSON gains `"exec_ready": bool` (default false, additive); `ExecError::Busy(String)` (non-transient) returned by `try_start` when no `Started` within 500 ms **and** the guest is v2-capable or reports busy — old guests keep the current "timeout ⇒ Ok" path (gate on `ExecClient::assume_started_on_timeout(bool)`, default `true` until Task 11).
- [ ] Tests: `backoff_sequence` (10, 20, 40, …, 500, 500); `state_records_exec_ready`; `attach_attempts_immediately_on_supervisor_ready` (no 300 ms sleep: first `connect_exec_pty` call happens with zero paused-time elapsed).
- [ ] Commit `perf(tui): attach on readiness with exponential back-off` (closes #292).

### Task 10: Byte-safe streams (TTY-6 #294)

**Files:** new `crates/protocol/src/utf8_carry.rs`, used by host and guest alike (the guest already depends on `nanosb-protocol`, so there's no duplication); guest `main.rs:603-680`; supervisor `mod.rs:907, 995, 1310, 1366, 1379`; TUI `terminal.rs:234, 345`; guest `proto.rs` `ExecControl::Stdin { data: String, #[serde(default)] data_b64: Option<String> }`; host `ExecWriter::write_stdin_bytes(&mut self, data: &[u8]) -> ExecResultT<()>`.
**Interfaces:** `pub struct Utf8Carry` with `new()`, `decode(&mut self, chunk: &[u8]) -> String`, `finish(self) -> String`.
**Decision recorded:** host sends `data_b64` only for non-UTF-8 input; guest prefers `data_b64` when present; old guest ignores unknown field and gets lossy `data` (documented limitation, fixed natively by v2).
- [ ] Tests: `utf8_carry_emoji_split_every_offset`, `utf8_carry_cjk_split_every_offset`, `utf8_carry_invalid_bytes_keep_neighbors`; guest `stdin_b64_written_verbatim`; TUI `exec_pty_non_utf8_input_reaches_agent_as_b64`.
- [ ] Docs: `docs/protocol/protocol.md` attach `input` frame note; `docs/protocol/exec-channel.md` stub (v1 section).
- [ ] Commit `fix: carry partial UTF-8 across chunks and send stdin bytes losslessly` (closes #294).

---

## Wave 4 — protocol v2 and persistent sessions (TTY-7, TTY-8)

### Task 11: Exec channel v2 handshake + binary framing (TTY-7 #295)

**Files:** guest new `proto_v2.rs`; guest `main.rs` (`serve` detects first-frame `hello`); host `runtime/crates/runtime/src/exec_frame.rs` (`FrameReader` gains `Mode::{V1, V2}`), `exec.rs` (`ExecClient` negotiation cache), `src/tui/upload.rs` (use `fs_write_stream` on v2); `docs/protocol/exec-channel.md`.
**Interfaces:**
- Hello (v1-framed JSON): host → `{"type":"hello","versions":[2,1]}`; guest v2 → `{"type":"hello_ack","version":2}`; guest v1 → error/close ⇒ host reconnects in v1 and caches per socket path (`static NEGOTIATED: Mutex<HashMap<PathBuf, u8>>`).
- v2 header: `[kind: u8][flags: u8][len: u32 LE]`; kinds `0x01 REQ, 0x02 STDIN, 0x03 STDOUT, 0x04 STDERR, 0x05 RESIZE, 0x06 SIGNAL, 0x07 EXIT, 0x08 ERROR, 0x09 STARTED, 0x10 FS_REQ, 0x11 FS_RESP, 0x12 FS_DATA, 0x13 FS_END, 0x20–0x2F reserved for sessions`. Limits: data ≤ 4 MiB, control ≤ 64 KiB.
- Guest writes header+payload with one `write_all` of a pre-assembled `Vec` (≤ 64 KiB) or `libc::writev` (larger); PTY reads 64 KiB.
- [ ] Tests: `handshake_v2_with_v2_guest`, `handshake_falls_back_to_v1_guest`, `v1_host_talks_to_v2_guest` (guest unit test feeding v1 frames), `v2_random_bytes_roundtrip` (seeded xorshift, 1,000 payloads 0–70 000 bytes), `fs_read_stream_flat_memory_100mib` (`#[ignore]`, VM).
- [ ] Gates: `crates/conformance` + 8 SDK conformance suites unchanged (`cargo build -p nanosb-conformance` and SDK CI); harness throughput ≥ 3× baseline.
- [ ] Commit `feat(exec): negotiated binary exec channel v2` (closes #295).

### Task 12: Guest persistent sessions (TTY-8 #296 guest part)

**Files:** guest new `session.rs`; `main.rs` session ops in v2 `serve`.
**Interfaces:** `pub struct SessionRegistry` (`fn open(req, policy) -> SessionId`, `attach(id, writer, replay: bool)`, `detach(id)`, `list()`, `close(id)`, `reap(now)`); `pub enum DetachPolicy { KeepRunning { idle_limit: Duration }, KillAfter { grace: Duration } }`; `RING_BYTES = 1 << 20`; v2 kinds `0x20 SESSION_OPEN, 0x21 SESSION_ATTACH, 0x22 SESSION_DETACH, 0x23 SESSION_LIST, 0x24 SESSION_CLOSE, 0x25 SESSION_INFO` (JSON payloads).
- [ ] Tests: `ring_buffer_keeps_last_1mib`, `detach_does_not_kill_keep_running`, `kill_after_grace_kills`, `reap_idle_sessions`, `attach_replays_then_streams`.
- [ ] Commit `feat(exec-agent): persistent PTY sessions with replay` (refs #296).

### Task 13: Host + TUI reattach (TTY-8 #296 host part)

**Files:** `runtime/crates/runtime/src/exec.rs` (`session_open/attach/list/close`), `src/tui/app.rs` (`AgentPanel.exec_session_id: Option<String>`, persisted in TUI session file), `src/tui/terminal.rs` (`attach_or_open_exec_pty`), `src/tui/run.rs` (`spawn_panel_reconnect`, `/reconnect`), docs (`README.md` TUI section, `docs/protocol/exec-channel.md`, web `content/docs/cli/tui-mode.md`).
- [ ] Tests (`tests.rs`): `reconnect_keeps_terminal_and_attaches_by_id`, `reconnect_falls_back_when_session_gone`, `resume_session_restores_exec_session_id`; (`vm_test.rs`, ignored): `vm_kill_tui_and_reattach_same_pid`, `vm_no_leaked_ptys_after_stop`.
- [ ] Commit `feat(tui): reconnect re-attaches to the running agent session` (closes #296).

---

## Wave 5 — cleanup, spike, close-out (TTY-10, TTY-11, TTY-12)

### Task 14: Retire SSH naming (TTY-10 #298)
Mechanical rename (`SshTerminal`→`PanelTerminal`, `SshTerminalHandle`→`TerminalHandle`, `SshConnected/SshDisconnected`→`TerminalConnected/TerminalDisconnected`); strings at `renderer.rs:462` → `"Terminal"`, `commands.rs:72,264` → `"Reconnect the panel's terminal"`; `#[deprecated]` on `sandbox.rs:24-26` SSH fields and `runtime-config` `ssh_pubkey`. Test: update renderer/help assertions; `rg -i ssh src/tui` only intentional hits. Commit `refactor(tui): retire SSH naming` (closes #298).

### Task 15: Egress benchmark spike (TTY-11 #299)
`scripts/bench/net/{run.sh,iperf.sh,https.sh,dns.sh}` + `docs/reports/2026-12-guest-egress-benchmark.md`. No product code. Commit `docs(reports): guest egress benchmark` (closes #299).

### Task 16: Verification matrix + docs (TTY-12 #300)
`docs/reports/2026-12-terminal-transport-verification.md`; doc sweep (README, runtime/README, protocol.md, exec-channel.md, capability contract, AGENTS.md sources-of-truth row for `docs/protocol/exec-channel.md` and the `tui::latency_test` command); web-docs PR; version decision (`0.4.0`, MINOR). Commit `docs: terminal transport verification and docs` (closes #300, #288).
