# Terminal transport epic (TTY-1 … TTY-12) — implementation plan

Status: **implemented (pending VM verification)** · Date: 2026-12-07 · Base: `main` @ `cb8cca0`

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
Epic: [#288](https://github.com/nanosandboxai/nanosandbox/issues/288) "Low-latency, robust and hardened terminal transport between the TUI and microVMs"
Sub-issues: TTY-1 #289 · TTY-2 #290 · TTY-3 #291 · TTY-4 #292 · TTY-5 #293 · TTY-6 #294 ·
TTY-7 #295 · TTY-8 #296 · TTY-9 #297 · TTY-10 #298 · TTY-11 #299 · TTY-12 #300

This plan turns the epic and its twelve sub-issues into concrete, reviewable
changes. Every file/line reference below was re-checked against `main` @
`cb8cca0`. Latency figures are still code-derived until TTY-1 lands.

---

## 0. Pre-flight findings (verified against `main`)

| # | Finding | Consequence for the plan |
|---|---|---|
| P1 | Line drift in `src/tui/run.rs`: the redraw guard is at `:615`, the tick interval at `:332`, the main loop at `:411`, the attach sleep at `:719`, `RECONNECT_BACKOFF_MS` at `:40`, `spawn_panel_reconnect` at `:1773`, URL scans at `:826`/`:867`. | Issue bodies corrected before filing. |
| P2 | ~~Re-applying `SO_RCVTIMEO` on macOS keeps the 500 ms probe timeout.~~ **Not reproduced** (macOS 26.6.2, unix sockets): `next_event_blocks_without_timeout_after_probe` passes on the old code. Kept as a regression test. | No change needed for correctness; TTY-3 still moves to `poll(2)` so the read timeout is never touched. |
| P3 | `read_len` + `read_exact` (`exec.rs:463`, `:537`) are not restartable: a timeout inside either drops already-read bytes. This is the root of the frame-desync bug, not only the 50 ms timeout. | TTY-3 introduces a buffered frame reader in `ExecHandle`; it also benefits SDK/supervisor users. |
| P4 | The guest announces `Started` **before** spawning the child (`guest/.../main.rs:580`). So the 500 ms "no `Started`" path in `try_start` is reached almost only when the agent is busy with another connection (listen backlog 16, `vsock.rs:49`). | Strongly supports the TTY-5 hypothesis; TTY-5's repro should show an upload hanging behind an interactive panel. |
| P5 | Guest child reaping is per-PID (`child.wait()` in a per-session thread, `main.rs:685-713`), no `waitpid(-1)`. | Thread-per-connection in TTY-5 is safe with respect to reaping. |
| P6 | gvproxy pinned at `aca08de` supports `-ssh-port -1` to disable the SSH forward (`cmd/gvproxy/main.go:101`). Omitting the flag would fall back to gvproxy's default port. | TTY-9 item 5: pass `-ssh-port -1`, drop the reserved `TcpListener` (`gvproxy.rs:405-424`). |
| P7 | `LIBKRUN_SHA` (`a35080e9`) is the head of `nanosandboxai/libkrun@nanosandbox`; no vsock/peer-filtering work exists on the fork. | TTY-9 item 4 is solved in the guest agent (`getpeername` → reject CID ≠ 2), no fork change needed. |
| P7b | The pinned libkrunfw (`463f717`) builds the guest kernel with `CONFIG_VSOCKETS_LOOPBACK=y` on both `aarch64` and `x86_64`. Any process inside the VM, including an unprivileged agent user, can therefore `connect(VMADDR_CID_LOCAL, <exec port>)` to the exec-agent and ask it to run commands (possibly with a chosen uid). | TTY-9 item 4 is **confirmed reachable**, not hypothetical. This is the highest-severity item in the epic: in-guest privilege escalation. Fix first within TTY-9. |
| P8 | `docs/reports/` does not exist; reports live at `docs/live-verification*.md`. | TTY-1/TTY-11/TTY-12 create `docs/reports/` and link it from `docs/live-verification.md`. |
| P9 | Related open issue **#93** "uploads over the exec channel — end-to-end VM test". | TTY-5's VM test closes or supersedes #93; link both ways. |
| P10 | `ExecHandle`/`ExecWriter` `write_stdin(&str)` (`exec.rs:193`, `:483`) and guest `ExecControl::Stdin { data: String }` (`proto.rs`) can't carry arbitrary bytes. | TTY-6 adds an optional `data_b64` field (v1-compatible); TTY-7 makes it native. |

---

## 1. Delivery waves and dependency graph

```
Wave 1 (TUI only, fast wins)      TTY-1 ──► TTY-2
                                        └─► TTY-3   (runtime exec.rs reader fix + TUI split)
Wave 2 (P1 hardening/concurrency) TTY-9   TTY-5     (independent; can run in parallel)
Wave 3                            TTY-4   TTY-6
Wave 4 (protocol)                 TTY-5 + TTY-6 ──► TTY-7 ──► TTY-8
Wave 5 (cleanup + close-out)      TTY-10 (after TTY-2/3)   TTY-11 (any time)   TTY-12 (last)
```

Parallelism: TTY-11 is a pure spike and can start immediately. TTY-9 and TTY-5
touch disjoint code except the guest `run()` loop — land TTY-5 first or have
TTY-9 rebase onto it (TTY-9's peer check slots into the per-connection
accept path TTY-5 introduces).

PR boundaries: one PR per sub-issue. TTY-7 and TTY-8 each need a paired PR to
`nanosandboxai/nanosandboxai.github.io` only where user-visible behavior
changes (TTY-8, TTY-10, TTY-12).

### Version impact

- TTY-1…TTY-6, TTY-9, TTY-11: PATCH-class (fixes, internal).
- TTY-7 (new internal exec protocol version, additive), TTY-8 (new user-visible
  reconnect behavior, new exec ops): MINOR-class.
- TTY-10: MINOR if SSH fields are deprecated; would be breaking (still MINOR
  pre-1.0, but must be listed) if public `sandbox`/`runtime-config` symbols are
  removed. **Recommendation:** deprecate in this epic, remove in a later release.
- Release for the epic: **MINOR** (`0.3.x` → `0.4.0`), decided finally in TTY-12.

---

## 2. Per-issue plans

### TTY-1 — Baseline measurement harness (P1)

**Files**
- New `src/tui/latency_test.rs` (declared `#[cfg(test)] mod latency_test;` in
  `src/tui/mod.rs`), VM tests `#[ignore]` like `vm_test.rs`.
- New `src/tui/test_support/fake_exec_agent.rs` (shared by TTY-1/2/3/9): a
  unix-socket server speaking the length-prefixed JSON exec protocol, with
  knobs: echo-on-stdin, delayed body after length prefix, scripted output
  bursts, oversized length. Reuse patterns from `src/tui/upload.rs` tests and
  `src/supervisor/proto.rs:1924`.
- New `docs/reports/2026-12-terminal-latency-baseline.md` + `docs/reports/README.md`.

**Instrumentation (test-only, zero product behavior change)**
- Add a `#[cfg(any(test, feature = "latency-probe"))]` hook: an optional
  `Arc<dyn Fn(ProbeEvent)>` on `App` called at (a) key event received in
  `handle_event`, (b) `write_tx.send`, (c) after `terminal.draw` returns. No-op
  in release builds.
- Keystroke→guest: fake agent timestamps arrival; for the VM variant run
  `stty raw -echo; cat > /tmp/ts` is not timestamped — instead run a tiny
  guest command that echoes back a monotonic-ns marker; compute one-way with
  host-side RTT/2 and record both.
- Keystroke→echo: from (a) to the first draw whose buffer contains the echoed
  marker (check via `TestBackend` buffer in VM-free mode; via the probe +
  vt100 screen in VM mode).
- Attach time: `SupervisorReady` → `SshConnected` timestamps in `handle_event`.
- Throughput: `head -c 10M /dev/urandom | base64` with a terminating marker.
- Control ping: loop `SupervisorClient::ping` 1,000×.

**Output:** p50/p95/max via a small `Histogram` helper (sorted Vec, no new
dep). Print a Markdown table so it pastes into the report.

**Command (documented in the report and in `runtime/docs/TESTING.md`):**
```bash
NANOSB_BINARY_PATH="$PWD/target/release/nanosb" \
  cargo test -p nanosb-cli tui::latency_test -- --ignored --nocapture
```

**Exit:** baseline numbers for macOS (HVF) + Linux (KVM); if they contradict
the epic's code-derived figures, update the epic before TTY-2/3.

---

### TTY-2 — Redraw on terminal output with frame coalescing (P1)

**Design**
1. Extract the main loop body (`src/tui/run.rs:411-471`) into
   `async fn drive<B: Backend>(terminal: &mut Terminal<B>, app: &mut App, rx, tx, pacer: &mut FramePacer)`
   so tests can run the *real* loop with `TestBackend`.
2. `FramePacer { last_draw: Instant, min_interval: Duration /*16 ms*/ }` with
   `fn decide(&self, now, dirty) -> Draw::{Now, At(Instant), Idle}`. Pure and
   unit-testable with `tokio::time::pause()`.
3. Loop shape:
   ```rust
   loop {
       let ev = match pacer.decide(now, app.needs_render) {
           Draw::At(t) => tokio::select! { ev = rx.recv() => ev, _ = sleep_until(t) => { draw(); continue } },
           _ => rx.recv().await,
       };
       handle_event(app, ev?, tx).await;
       // drain what is already queued, bounded so keys stay responsive
       let mut n = 0;
       while n < 512 { match rx.try_recv() { Ok(ev) => { handle_event(..).await; n += 1 } Err(_) => break } }
       if let Draw::Now = pacer.decide(Instant::now(), app.needs_render) { draw(); }
   }
   ```
   `RunTuiTool` / `should_quit` handling stays exactly as today.
4. Remove the `TerminalData` exclusion at `run.rs:615`: set `needs_render`
   for `TerminalData` too (optionally only if the panel is on screen).
5. URL scanning: replace the two `extract_urls_from_screen` blocks
   (`run.rs:826`, `:867`) with `panel.url_scan_dirty = true`; add
   `App::scan_dirty_panel_urls(now)` called once per frame right before
   `draw` (and directly from tests). Logic for `pending_urls` dedup/2 s buffer
   is moved, not changed.
6. Tick stays 250 ms (animations, pending-URL flush).

**Tests (`src/tui/tests.rs`)**
- `terminal_data_triggers_draw_without_tick`: counting backend wrapper
  (`struct CountingBackend(TestBackend, Arc<AtomicUsize>)` counting `flush`),
  paused tokio clock, send one `TerminalData`, advance ≤16 ms → 1 draw.
- `burst_of_1000_chunks_bounded_draws`: 1,000 queued chunks → draws ≤ ⌈elapsed/16 ms⌉+1.
- `last_chunk_of_burst_is_rendered`: final buffer contains the trailing marker.
- `url_detection_still_opens_once`: existing URL tests + one that feeds a URL
  split across 3 chunks inside one frame.
- `FramePacer` unit tests: Now/At/Idle transitions.

**Risk:** draw cost per frame on huge screens; mitigated by the 16 ms floor.
Measure idle CPU in TTY-1 harness before/after.

---

### TTY-3 — Split exec PTY reader/writer (P1)

**Runtime part (`runtime/crates/runtime/src/exec.rs`) — no wire change**
1. Give `ExecHandle` a restartable frame reader:
   `rx: Vec<u8>` + `fn try_decode(&mut self) -> Option<Result<ExecEvent>>`;
   `next_event` reads into `rx` (64 KiB scratch), decodes complete frames,
   and on `WouldBlock`/`TimedOut` returns `Err(Timeout)` **without losing
   bytes**. `read_len`/`read_exact` are no longer used on the event path.
2. Enforce `MAX_FRAME = 64 MiB` here at the same time (shared constant with
   TTY-9; TTY-9 adds the tests/hardening for fs paths).
3. Make "block forever" reliable on macOS: in `try_start`, apply the 500 ms
   probe timeout on a `try_clone()` of the stream used only for the probe
   read, or use `poll(2)` with a timeout instead of `SO_RCVTIMEO`. Preferred:
   **`poll` on the fd** in `next_event(Some(t))`, leaving `SO_RCVTIMEO` unset
   forever — removes the macOS `EINVAL` constraint entirely.
4. Add `ExecWriter::write_stdin_bytes(&[u8])` (encodes per TTY-6 decision;
   until TTY-6, lossy as today) and keep `write_stdin(&str)` for API stability.

**TUI part (`src/tui/terminal.rs:304-397`)**
- Reader: `spawn_blocking` loop on `handle.next_event(None)`; maps events as
  today; on exit drops a `shutdown` token.
- Writer: `let mut w = handle.try_clone_writer()?;` moved into a
  `spawn_blocking` thread that blocks on a `std::sync::mpsc` (or
  `tokio::sync::mpsc::blocking_recv`) fed by `write_tx`/`resize_tx` merged
  into one `enum Input { Bytes(Vec<u8>), Resize(u16,u16) }` channel. On wake,
  drain all queued `Bytes` into one buffer → one stdin frame (paste coalescing),
  apply the latest `Resize` only.
- Shutdown: reader exit → `shutdown(Write)` on the socket via the writer clone
  and drop; writer exit (channel closed = panel dropped) → `shutdown(Both)`
  so the reader unblocks with EOF. No `sleep` anywhere.
- `SshTerminalHandle` public shape (`write_tx`, `resize_tx`) unchanged, so
  `run.rs`, `upload.rs`, and tests need no changes.

**Tests**
- Runtime: frame split across two writes 200 ms apart decodes; timeout in the
  middle of a body then resumes; 0xFFFFFFFF length rejected (shared with TTY-9).
- TUI (`tests.rs` + fake agent): byte on `write_tx` reaches agent < 5 ms while
  agent silent; resize during streaming and idle; 1 MiB bracketed paste
  arrives in order; reader EOF ends writer and vice versa (no leaked threads —
  assert via a drop counter).
- `tui::vm_test` on macOS + Linux.

---

### TTY-4 — Event-driven attach and readiness (P2)

**Supervisor (`src/supervisor/mod.rs`)**
- `:1073` accept loop: drop `set_nonblocking(true)`; `poll()` on
  `[listener_fd, wake_pipe_rd]` with no timeout. `stop`/`kill` paths that flip
  `running` also write one byte to the wake pipe (helper `ShutdownSignal`
  struct holding `running` + pipe). Delete both 50 ms sleeps (`:1132`, `:1138`).
- `:687` `wait_for_guest_exec`: replace connect-polling with a real readiness
  probe (connect + `ExecClient` no-op exec of `true`, or a new tiny `ping`
  control that the agent answers without spawning). Back-off 5 ms → 100 ms,
  same 30 s budget. On success write `exec_ready: true` + `exec_ready_at` to
  the state file (additive field; document in `docs/protocol/protocol.md`
  state section and `docs/runtime-capability-contract.md`).
- Emit `{"type":"exec_ready"}` to attach subscribers / control clients that
  asked for events (additive NDJSON event, optional for clients).

**Runtime (`exec.rs:167-170`, `:394-423`)**
- `try_start`: replace "timeout ⇒ success" with explicit outcomes:
  `Started` ⇒ Ok; EOF/reset ⇒ transient `NotAvailable` (retry); timeout ⇒
  `ExecError::Busy` (non-transient for interactive callers, retried with a
  bounded budget only by callers that opt in). With TTY-5 merged, `Busy`
  should become practically unreachable; keep it for old guests.
- Retry interval: exponential 5 ms → 200 ms instead of fixed 50 ms.

**TUI (`src/tui/run.rs:719`, `:40`)**
- First attach attempt immediately on `SupervisorReady` (+ `exec_ready`
  when the state file reports it); back-off `10 ms × 2ⁿ` capped at 500 ms, still
  within today's ~90 s total budget; only on transient errors.
- `RECONNECT_BACKOFF_MS` → same back-off helper (`fn backoff(attempt) -> Duration`, unit-tested).

**Compatibility:** `nanosb supervise --spec -` uses the same supervisor code
path; new state field and event are additive. Note in PR: node agent and shim
ignore unknown state fields (verify by grepping the shim's state parser).

**Tests:** blocked accept woken by stop (supervisor unit test with a temp
socket); back-off sequence; readiness state field written; `try_start`
outcome mapping with fake agent (silent ⇒ Busy, EOF ⇒ transient).

---

### TTY-5 — Guest exec-agent concurrency (P1)

**Step 0 — repro (record in PR):** interactive panel open (`vm_test`
harness), then `exec_upload` of 1 MiB from a second thread; expect it to hang
until the agent exits (see P4).

**Guest (`guest/crates/exec-agent/src/main.rs`)**
- `run()` (`:223`): `accept` → `std::thread::Builder::new().name("conn-N").spawn(move || serve(stream))`.
- Connection cap: `static ACTIVE: AtomicUsize`; above 64 → write one
  `ExecEvent::Error { message: "exec agent busy: too many connections" }` frame and close.
  Decrement in a guard `Drop` so panics also release the slot.
- `serve()` already holds `active`/`fs_stream` as locals → per-connection by
  construction; audit for any `static`/global (none today besides env setup in
  `apply_startup_config`, which runs once before `accept`).
- Raise `listen` backlog (`vsock.rs:49`) from 16 to 128.

**Host**
- `ExecClient` fs calls and `exec_upload` (`src/tui/upload.rs:161`): set a
  per-call deadline (default 60 s, configurable via `ExecOptions`) and surface
  `ExecError::Timeout` instead of hanging.
- Update the comment at `src/supervisor/proto.rs:1107`.

**Build:** bump `guest/crates/exec-agent/Cargo.toml` version; rebuild for
`aarch64-unknown-linux-musl` + `x86_64-unknown-linux-musl`; refresh
`guest-bin/exec-agent` in the runtime bundle.

**Tests**
- Guest unit tests (run on Linux CI): N parallel fake-vsock (unix socket
  feature-gated transport) connections all served; cap enforced; 1,000
  connect/disconnect cycles with fd count stable (`/proc/self/fd`).
- VM E2E (`src/tui/vm_test.rs`): interactive PTY + concurrent `exec`,
  `fs_write`, `fs_read`, streamed upload; two concurrent PTY sessions. Closes #93.
- Shim/containerd regression: re-run epic #178 scenarios on Linux.

---

### TTY-6 — Byte-safe terminal streams (P2)

**Shared helper:** `Utf8Carry { pending: [u8; 3], len: u8 }` with
`fn decode(&mut self, chunk: &[u8]) -> String` — emits all complete UTF-8,
carries an incomplete tail (≤3 bytes), replaces truly invalid bytes with
U+FFFD without dropping neighbors (use `std::str::from_utf8` +
`Utf8Error::error_len()`). One copy in the guest crate, one in `crates/protocol`
(or `runtime`) for host use — the guest is outside the workspace, so it
cannot share code; keep both identical and test both.

**Apply at**
- Guest `main.rs:609`, `:664`, `:678` (one carry per stream per session).
- Supervisor `mod.rs:907`, `:995`, `:1310`, `:1366`, `:1379` (one carry per
  console reader / per exec stream).
- TUI `terminal.rs:234` (console input) and `:345` (exec stdin).

**Input-path decision (record in PR + protocol doc):** add optional
`data_b64: Option<String>` to guest `ExecControl::Stdin` and to the
supervisor attach `input` frame; host sends `data_b64` only when the bytes
are not valid UTF-8 **and** the guest/supervisor advertises support
(hello capability `stdin_bytes`); otherwise falls back to lossy `data`.
TTY-7's binary framing then makes this the native path.

**Tests:** emoji (4 B) and CJK (3 B) split at every offset for each reader;
invalid bytes mid-stream keep surrounding text; VM E2E `cat` of a 1 MiB
multi-byte file → checksum round-trip via `sha256sum` vs vt100 screen
reconstruction; non-UTF-8 input byte reaches guest (`od -An -tx1`).

---

### TTY-7 — Exec channel v2: handshake + binary framing (P2)

**Handshake (first frame on a connection)**
- Host sends v1-shaped JSON `{"type":"hello","versions":[2,1],"features":[...]}`.
  A v1 guest fails to parse it as `ExecRequest`/`ExecControl`/`FsRequest` and
  replies with an error frame (or closes) → host reconnects in v1 mode and
  caches "v1" for that socket path for the process lifetime. A v2 guest
  replies `{"type":"hello_ack","version":2,"features":[...]}` and both switch
  to v2 framing.
- Old host → new guest: the new guest accepts v1 frames when the first frame
  is not `hello` (current behavior preserved).

**v2 frame:** `[type u8][flags u8][len u32 LE][payload]`; types: `REQ` (JSON
`ExecRequest`, rare), `STDIN`, `STDOUT`, `STDERR`, `RESIZE` (u16,u16),
`SIGNAL` (i32), `EXIT` (i32), `ERROR` (utf8), `FS_REQ` (JSON),
`FS_DATA` (raw), `FS_END`, and session ops reserved for TTY-8.
Max payload 4 MiB (data) / 64 KiB (control); violations ⇒ protocol error + close.

**Implementation**
- Guest: new `proto_v2.rs`; `Writer::send_raw(type, flags, &[u8])` using a
  single `write_all` of a pre-assembled header+payload (`writev` via
  `libc::writev` for large payloads). PTY/stdout reads into 64 KiB buffers;
  after a read, `poll(0)` and append more if immediately readable (≤ 64 KiB)
  to coalesce.
- Host (`exec.rs`): `ExecHandle` gets `mode: Wire::{V1, V2}`; the restartable
  reader from TTY-3 decodes both. `fs_read` becomes streamed
  (`FS_DATA` chunks of 1 MiB) behind the existing API (collects into Vec)
  plus a new `fs_read_stream(path, impl Write)`; `fs_write_stream` sends raw
  chunks.
- `exec_upload` (`upload.rs`) switches to `fs_write_stream` (no base64 shell
  pipe) when v2 is negotiated.

**Public protocol:** unchanged. `crates/protocol` NDJSON and all 8 SDK
conformance suites must pass untouched.

**Docs:** new `docs/protocol/exec-channel.md` (frame layout, versions,
limits, handshake, fallback), linked from `docs/protocol/README.md`.

**Tests:** handshake matrix (new/new, new host/old guest, old host/new guest)
with fake agents; proptest-style random byte round-trip (use a simple
seeded RNG loop; avoid a new dependency unless `proptest` is already
present); 100 MiB upload/download with peak RSS bound asserted on host; TTY-1
throughput ≥ 3×; interactive p95 not regressed.

---

### TTY-8 — Persistent guest sessions (P2)

**Guest**
- `SessionRegistry` (global `Mutex<HashMap<SessionId, Arc<SessionCore>>>`):
  `SessionCore` owns child, PTY master, a 1 MiB ring buffer, an attached
  writer slot (`Option<Writer>`), `last_detach: Instant`, policy.
- A per-session output thread reads the PTY → appends to ring → forwards to
  the attached writer if any. Detach = clear the writer slot (never kill).
- Ops (v2 frame types, JSON payloads): `session_open{req, policy}` →
  `{id, pid}`, `session_attach{id, replay: bool}` → replay ring then live,
  `session_detach`, `session_list`, `session_close{id}`.
- Policy: `KeepRunning { idle_limit }` (TUI default, e.g. 24 h) or
  `KillAfter { grace }` (one-shot default = 0 → today's semantics).
- Reaper thread: kills sessions past idle limit; all sessions killed on agent
  SIGTERM (sandbox stop).
- Non-session `exec` path untouched.

**Host / TUI**
- `ExecClient::session_open/attach/list/close`; error if guest is v1 (TUI
  then falls back to today's start-new behavior).
- `AgentPanel` gains `exec_session_id: Option<String>`, persisted in the TUI
  session file used by `resume_session` so a relaunched TUI re-attaches.
- `connect_exec_pty` → `attach_or_open(sock, session_id, program, args)`.
  On replay, reset `panel.terminal` (fresh vt100 parser) and feed the ring
  bytes so the screen is reconstructed; on normal reconnect keep the parser.
- `/reconnect` and `spawn_panel_reconnect` attach by id; only if the guest
  reports "no such session" do they open a new one (and show a notice).
- Pause/resume (epic #207): sessions are in-guest memory → survive pause;
  after restart the agent is new → attach returns "no such session" → panel
  shows "session ended (sandbox restarted)" and offers to start fresh.

**Tests:** `tests.rs` — reconnect keeps `panel.terminal` + attaches by id;
fallback when session gone; resume-session restores id. `vm_test.rs` — kill
the TUI process (spawned `nanosb` child), relaunch, same guest PID, screen
restored; forced drop mid-output loses ≤ ring bound; no leaked PTYs after
stop (`ls /dev/pts` count in guest). Harness: reconnect p95 ≤ 50 ms.

**Docs:** repo `README.md` TUI section, `docs/protocol/exec-channel.md`
session ops; web `content/docs/cli/tui-mode.md` reconnect behavior.

---

### TTY-9 — Security hardening (P1)

1. **Frame cap on host** — `exec.rs:463`, `:557`: check `len > MAX_FRAME`
   (64 MiB, same as guest `main.rs:822`) *before* allocating → `ExecError::Protocol`
   + close. TUI shows the error in the panel (existing `SshDisconnected { error }` path).
2. **macOS peer check** — `src/supervisor/mod.rs:1167-1172`: `libc::getpeereid(fd, &mut uid, &mut gid)`
   under `#[cfg(target_os = "macos")]`; reject `uid != geteuid()` with the same
   error frame as Linux. Factor into `fn peer_uid(&UnixStream) -> io::Result<u32>`
   with both cfg arms + a unit test that a same-UID connection passes.
3. **`exec.sock` mode** — after libkrun creates it (it appears during boot;
   `wait_for_guest_exec` is the first point it exists), `chmod 0600` and verify
   with `metadata().permissions().mode() & 0o777 == 0o600`; fail loudly if not.
   Do the same in the TUI direct path (`run.rs:1573`) and `src/main.rs:1477`.
   Test: after boot, assert mode in `vm_test` and in runtime integration tests.
4. **Guest vsock peer** — in `VsockListener::accept` (`guest/.../vsock.rs`),
   read the peer `sockaddr_vm` and drop connections where `svm_cid != VMADDR_CID_HOST (2)`.
   Loopback is enabled in the shipped kernel (P7b), so this is a confirmed,
   high-severity fix. Add a VM test that runs as the unprivileged guest user,
   tries `connect(VMADDR_CID_LOCAL /*1*/, port)` and expects the connection
   to be refused or closed without a reply. Land this item first, in its own
   PR, ahead of the other TTY-9 items.
5. **gvproxy SSH listener** — `gvproxy.rs:405-424`: delete the port
   reservation and pass `-ssh-port -1` (supported at pinned `aca08de`, P6).
   Integration test: after boot, `lsof -nP -a -p <gvproxy pid> -iTCP -sTCP:LISTEN`
   (macOS) / `/proc/<pid>/net/tcp` (Linux) lists only exposed ports.
6. **Bounded control lines** — `mod.rs:1221` and `:1336` `read_line` →
   `read_line_bounded(reader, 1 MiB)` helper (reads via `fill_buf`, errors on
   overflow); oversized line ⇒ error frame + close. Audit `src/supervisor/client.rs`
   and `crates/client` readers too (a malicious supervisor is lower risk, but
   cheap to bound).

**Docs:** new `docs/architecture/terminal-transport-security.md` (or extend
`runtime/docs/zero-image-customization-security.md`): sockets table
(`control.sock`, `exec.sock`, vsock port, gvproxy control) × who can connect
× what it grants. Run `/security-review` on the diff.

**Compat:** all three front doors use the same supervisor/runtime code; the
peer check only rejects other UIDs (node agent and shim run as the same UID as
the supervisor they spawn — confirm in the shim repo before merge).

---

### TTY-10 — Retire SSH naming (P3) — after TTY-2/TTY-3 merge

- Mechanical renames (`src/tui/terminal.rs:15`, `:177`; `event.rs:32`, `:46`;
  11 uses in `run.rs`, 3 in `event.rs`): `SshTerminal`→`PanelTerminal`,
  `SshTerminalHandle`→`TerminalHandle`, `SshConnected/SshDisconnected`→
  `TerminalConnected/TerminalDisconnected`. Do it with `rg -l | xargs sed` in
  one commit, then `cargo fmt`.
- User-visible: `renderer.rs:462` "SSH Terminal" → "Terminal";
  `commands.rs:72`, `:264` "Reconnect SSH terminal" → "Reconnect the panel's terminal".
  Update renderer/help tests.
- `sandbox/crates/sandbox/src/sandbox.rs:24-26` (+ `ssh_command`) and
  `runtime-config/src/lib.rs:151` `ssh_pubkey`: mark `#[deprecated(note = "SSH access was removed; field is ignored")]`
  — no removal in this epic. Cross-check
  `runtime/docs/plans/2026-10-06-remove-agent-gateway-plan.md`; mark
  superseded parts.
- Docs: grep `-i ssh` across `*.md` (excluding `runtime/deps`) and fix stale
  access descriptions; web `tui-mode.md`, `commands.md`.

---

### TTY-11 — Spike: guest egress benchmark (P3)

No product code. Scripts under `scripts/bench/net/` (bash + `iperf3`,
`curl -w`, `dig`), run with a test image that includes `iperf3`.
Backends: gvproxy (default), TSI (force by disabling gvproxy — document the
switch, e.g. an env var already honored by `libkrun.rs:1555-1590` or a
temporary local patch), passt (Linux; check upstream libkrun
`krun_add_net_unixstream`/passt support vs fork pin). Report under
`docs/reports/2026-12-guest-egress-benchmark.md` with recommendation and
isolation trade-offs (TSI shares the host netns — note the comment at
`libkrun.rs:1567`).

---

### TTY-12 — Verification matrix + docs (P1, last)

- Run the matrix from the issue; store evidence (logs, harness tables) under
  `docs/reports/2026-12-terminal-transport-verification.md`; add a summary
  row to `docs/live-verification.md` and `docs/live-verification-linux.md`.
- Version-skew rows: build an "old" guest agent from tag `v0.3.0` and an old
  host from the same tag; script the two cross combinations.
- Docs sweep: `README.md`, `runtime/README.md`, `docs/protocol/protocol.md`
  (state field, `exec_ready` event, `stdin` bytes field),
  `docs/protocol/exec-channel.md`, `docs/runtime-capability-contract.md`,
  security page, `AGENTS.md` (add `tui::latency_test` command; add
  `docs/protocol/exec-channel.md` to "Sources of truth").
- Web docs PR in `nanosandboxai/nanosandboxai.github.io`:
  `content/docs/cli/tui-mode.md`, `commands.md`,
  `content/docs/architecture/terminal-transport.md` + `_meta.json`.
- Decide version bump (expected MINOR → `0.4.0`), list deprecations.

---

## 3. Cross-cutting rules for every PR in the epic

- `cargo fmt --all`, `cargo clippy --workspace -- -D warnings`,
  `cargo test -p nanosb-cli`, `cargo test -p sandbox -p gateway`,
  `cargo test -p runtime --lib`; guest crate built for both musl targets when touched.
- TUI changes ship with `src/tui/tests.rs` / `vm_test.rs` coverage.
- Runtime/supervisor/guest PRs state local + node-agent + shim impact and
  are exercised via `nanosb run` and `nanosb supervise --spec -`.
- Each PR posts its TTY-1 harness delta (p50/p95/max) in the description.
- Docs (repo + web) in the same PR series.

## 4. Open decisions (need an owner before the wave starts)

1. TTY-6: optional `data_b64` now vs. wait for TTY-7 (plan recommends adding
   it now — small, additive, fixes real input corruption).
2. TTY-8 idle limit default for TUI sessions (plan suggests 24 h).
3. TTY-10: deprecate vs remove SSH fields (plan recommends deprecate).
4. TTY-11: whether passt is in scope for Linux if the fork pin lacks it.
