# Terminal fast-path benchmark

Budget (design spec §6): a pane sustains **≥ 20 MB/s** of PTY output while the
WebView keeps **60 fps**; keystroke echo **p95** is measured from input to the
first output byte.

Path under test: guest PTY → exec-agent → supervisor `control.sock`
(`exec_stream`, `GuestEvent::Stdout`) → `PtyReader` (desktop reader thread) →
`Utf8Carry` → coalescing buffer (`desktop/src-tauri/src/pty_bridge.rs`) →
`tauri::ipc::Channel` (raw `ArrayBuffer`) → `xterm.write(Uint8Array)`.

Flow control: the WebView acknowledges the **cumulative** number of bytes it
has rendered (`pty_ack(pane_id, total)`); the bridge keeps the maximum, so a
lost or reordered ack is repaired by the next one. `PtyExit.bytes` is the total
sent on the channel, and the pane writes its exit line only after that many
bytes have arrived.

## 1. Synthetic bridge bench (in-process, no VM) — run

Pushes 200 MiB through `Bridge::run` as 4 KiB reads (the guest exec-agent's read
size) into an in-process sink. No socket, no supervisor, no WebView: it
measures the bridge's own overhead and checks its memory bound, nothing else.

```bash
cargo test -p nanosb-desktop --release --lib -- --ignored bench_synthetic_200mb --nocapture
```

Two consumers: `ack` acknowledges each batch immediately (bridge overhead only);
`hash` FNV-hashes every byte before acking (~1 GB/s — a stand-in for a consumer
slower than the producer) and verifies order/integrity.

Result (2026-12-07, Apple M3 Pro, release, 3 runs):

| consumer | throughput | sends | avg batch | max bridge buffer |
|---|---|---|---|---|
| ack  | 4666–4871 MiB/s | 1594–1780 | 115–128 KiB | 564–972 KiB |
| hash | 858–874 MiB/s   | 27        | 7585 KiB    | 8192 KiB (= cap) |

Reading: the bridge is two orders of magnitude above the 20 MB/s budget, so it
is not the bottleneck; with a consumer slower than the producer the buffer sits
at its 8 MiB cap and never above it (the reader blocks — `burst_memory_is_bounded`
asserts this on every `cargo test`).

## 2. Live bench against a real microVM — run 2026-12-08

Machine: Apple M3 Pro, macOS 26.6. Runtime: this repo's release
`nanosb`/`nanosb-runtime` (0.3.0), ad-hoc signed with the hypervisor
entitlement, fresh `NANOSB_HOME`. Sandbox: `alpine:latest`, 1 vCPU, 512 MiB,
started with `nanosb run --exec`; pane command `/bin/sh -l`, 120×40.

The WebView could not be driven (no WKWebView WebDriver, no screen-control
permission), so the bench runs the app's own Rust path up to the WebView —
`exec_pty` on the supervisor's `control.sock` → `PtyReader` → `Bridge` →
a sink that acks every batch at once — as an opt-in test:

```bash
NANOSB_LIVE_SANDBOX=<sandbox> \
  cargo test -p nanosb-desktop --release --test live_vm live_pty_bench -- --ignored --nocapture
```

| Measurement | Result | Budget |
|---|---|---|
| Keystroke echo, 200 keys (key written → its echo out of the bridge) | p50 0.70 ms, **p95 1.28 ms**, p99 3.63 ms, max 5.97 ms | p95 ≤ 5 ms — met (core path) |
| Same, before the fix in `cf1c932` (bridge held the first byte for `FLUSH_INTERVAL`) | p50 10.38 ms, p95 11.01 ms, max 14.32 ms | not met |
| `yes \| head -c 209715200` in the PTY, bytes out of the bridge (PTY turns `\n` into `\r\n`: 314,572,8xx B per run) | 5.8, 1.5, 4.3, 5.8 MB/s (4 runs; 54–207 s each) | ≥ 20 MB/s — **not met** |
| Same output over non-TTY `nanosb exec` (no PTY), 50 MiB | ~53 MB/s | — |
| `printf '\342\224\200%.0s' $(seq 1 40000)` | 39,939 / 39,947 `─` and 147 / 128 U+FFFD (2 runs) | 40000, no U+FFFD — **fails** (see Known gap) |

The non-TTY figure undercounts slightly: non-TTY exec loses the tail of its
output (52,381,929 of 52,428,800 B arrived) because the guest exec agent sends
`Exit` before its reader threads drain — see Known limitations in
[`docs/desktop.md`](../../docs/desktop.md#known-limitations). The PTY runs
received every byte.

Reading: the bridge moves > 4 GB/s (section 1) and non-TTY exec ~53 MB/s, so
the PTY throughput limit is on the guest side of the PTY path (the exec
agent's 4 KiB PTY reads, one `ExecEvent::Stdout` JSON frame each), not in the
app. Not measured: the WebView half (xterm.js write/render, 60 fps frame
time) — it needs the window driven (procedure below).

Procedure for the WebView half (when the window can be driven):

1. `npm --prefix desktop run tauri dev` with a runtime that can boot
   sandboxes; open a pane (`/add shell --image alpine:latest`, or Sandboxes →
   row → **Open terminal**).
2. Throughput: in the pane run `time (yes | head -c 200M)`; 200 MB / seconds.
3. Frame time: Safari Web Inspector (Develop → Nanosandbox) Timeline during
   step 2; frames ≤ 16.7 ms, no long tasks > 50 ms.
4. Keystroke echo: start the app with `NANOSB_DESKTOP_TIMING=1` (stderr shows
   `echo pane=<id> us=<µs>` per keystroke, input reaching the core → next
   output byte) and add the WebView's own `performance.now()` at
   `term.onData` and at the next `on_data` callback for the full round trip.

## Known gap: guest-side UTF-8 lossiness

Confirmed live on 2026-12-08 (section 2: 128–147 U+FFFD per 40000 `─`).
Static analysis of the output path, every bytes→`String` conversion:

| Step | File:line | Conversion | Lossy at chunk boundaries? |
|---|---|---|---|
| guest PTY master read (tty exec) | `guest/crates/exec-agent/src/main.rs:603-609` | 4096-byte `read` → `String::from_utf8_lossy` → `ExecEvent::Stdout { data }` | **yes** |
| guest stdout pipe (non-tty) | `guest/crates/exec-agent/src/main.rs:658-664` | same | **yes** |
| guest stderr pipe (non-tty) | `guest/crates/exec-agent/src/main.rs:672-678` | same | **yes** |
| host exec client decode | `runtime/crates/runtime/src/exec.rs:465-473` | `serde_json::from_slice` of the frame → `String` | no (already a `String`) |
| supervisor → protocol | `src/supervisor/proto.rs:1066-1072` | `chunk.data` moved into `GuestEvent::Stdout { data }` | no |
| client | `crates/client` `PtyReader::next` | NDJSON `String` | no |
| desktop bridge | `pty_bridge.rs` `pty_item` | `String::into_bytes` | no |

So a multi-byte character split across two 4096-byte guest reads becomes one or
more U+FFFD **inside the guest**, before any host code sees it. A host-side
`data_base64` (`pty_bytes`) capability cannot recover those bytes; fixing it
needs the guest framing (`ExecEvent::Stdout`) to carry raw bytes or the guest to
carry incomplete sequences between reads. Pending a decision; the desktop's
`Utf8Carry` is in place for a byte-exact stream.

(Related, not on the exec path: the attach/console path converts lossily too —
`src/supervisor/mod.rs:907` and the scrollback replay at
`src/supervisor/proto.rs:1164`.)
