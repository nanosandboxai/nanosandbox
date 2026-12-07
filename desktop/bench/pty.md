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

## 2. Live end-to-end bench — NOT YET RUN (needs a VM)

Not run: the machine this was built on has no `libkrun.a`, so no sandbox boots.
**The live budget is unverified.** Procedure:

1. Build and run the app: `npm --prefix desktop run tauri dev` with a runtime
   that can boot sandboxes; create a sandbox (`nanosb run …`), open
   Sandboxes → row → **Open terminal**.
2. Throughput: in the pane run

   ```sh
   time (yes | head -c 200M)
   ```

   Record wall time → MB/s (200 MB / seconds). Pass: ≥ 20 MB/s.
3. Frame time: with the WebView inspector open (Safari Web Inspector on macOS:
   Develop → Nanosandbox), record a Timeline during step 2. Pass: frames stay
   ≤ 16.7 ms (60 fps), no long tasks > 50 ms.
4. Keystroke echo: in the console, patch the pane to log
   `performance.now()` at `term.onData` and at the next `on_data` callback;
   type 200 characters at a shell prompt; report p50/p95. Record the target
   alongside (spec §6).
5. UTF-8 integrity (the spike's case): `printf '\xe2\x94\x80%.0s' {1..40000}`
   must render 40000 `─` with no `�`. See "Known gap" — expected to FAIL today.

Record results here with date, machine, runtime version, and sandbox image.

## Known gap: guest-side UTF-8 lossiness

Static analysis (no VM available) of the output path, every bytes→`String`
conversion:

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
