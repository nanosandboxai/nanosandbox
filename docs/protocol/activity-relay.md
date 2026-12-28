# Activity relay (guest kernel sensor → host)

The private channel between the in-guest sensor relay (`exec-agent monitor`)
and the supervisor's proc collector. Source of truth:
`crates/protocol/src/activity_relay.rs` (framing) and
`guest/crates/ksensor-common` (binary records). Design:
[`2026-12-21-ebpf-kernel-sensor-design.md`](../plans/2026-12-21-ebpf-kernel-sensor-design.md)
§4.3; the audit relay it replaces is §6.7 of
[`2026-12-13-microvm-activity-monitoring-design.md`](../plans/2026-12-13-microvm-activity-monitoring-design.md).

## Transport

The relay dials guest vsock port **1025**; libkrun bridges it to
`<sandbox_dir>/monitor.sock`. The host accepts exactly one connection per
boot; any other dialler is closed, recorded as `sensor.spoof`, and stops the
sandbox (see "Host behaviour" below).

Every frame is `[kind u8][len u32 LE][payload]`, payload at most 64 KiB.

| kind | dir | payload |
|---|---|---|
| 1 Hello | guest → host | JSON hello (below) |
| 2 Ack | host → guest | empty: stream accepted |
| 3 Record | guest → host | `[frame u64 LE][type u16 LE][body]` |
| 4 Heartbeat | guest → host | `[frame u64 LE]` + JSON status, every 2 s |
| 5 Error | guest → host | UTF-8 text: the sensor is not running (the relay exits) |

`frame` numbers Record and Heartbeat frames from 1, so the host sees gaps.
A frame that breaks this format ends the stream (`sensor.spoof`), and so
does a second hello on the same connection, or a Record or Heartbeat frame
that does not follow a v2 hello (the decoder reads the frames after the
first hello only).

## Relay start (v2)

The relay sends its hello and waits for the Ack before it loads the sensor.
It then resolves the sensor's kernel layout table from the guest kernel's
BTF, loads and attaches every program, fills the watched directories and
tags the mounts already inside them; only then does it write init's ready
byte and send its first heartbeat (`programs` = programs attached). If any
of these steps fails (an unresolved layout entry, a field of another size, a
program that does not load or attach), the relay sends **one Error frame**
naming the failure and exits **without** the ready byte: there are no
Record or Heartbeat frames after an Error frame, and the connection closes.
A ready byte that init no longer waits for (it gives up after 30 s and stops
the VM) is an Error frame (`late start: init stopped waiting`) and an exit as
well. Every later fail path sends the records still in the ring before its
Error frame.

With the pinned fork init (`nanosandbox@ac1c9923`, from branch
`feat/init-wait-relay`; the earlier pin `318bec16` passed a pipe and started
the workload after 10 s), the
ready fd is the relay's end of a unix socket pair with init; a pipe from an
older init is closed after the byte, as before. The relay moves it to its
highest fd, keeps it open, and shuts it down when it ends; its end reaches
init first on every death (an exiting task releases its files last-closed
first), and init stops the VM (exit code 122). At the workload's end init
kills and reaps every other process, then sends `E` and a nonce byte; the
relay sends every record left in the ring and its **final heartbeat**
(status `"final": true`), waits up to 2 s for the host's **Ack** of it, and
answers `D` and the nonce. Only then does init power off (no answer within
5 s: exit code 122).

The hello announces this drain: `"drain": true` when init passed a socket.

On the same socket the relay sends init a tick (`T`) every 100 ms from a
thread of its own (`SCHED_FIFO` 1, set before the ready byte; a refusal is
a failed start: Error frame `sensor start: tick thread: SCHED_FIFO refused
…` and no ready byte); without any byte for about 2.5 s (25
checks at least 100 ms apart) init stops the VM (122). After the ready
byte init enables the cgroup controllers `KRUN_MONITOR_CGROUPS` lists for
the workload's cgroups (unset: all); `cpu` only when listed or unset, i.e.
in Docker mode (user decision 2026-12-24, "cpu only with Docker"), and
then it stops the VM (122) before the workload starts when it cannot. The
relay holds `cpu.weight` 10000 only when that controller is on. (**OPEN:** the
pinned init does not have this yet, fork commit `ed09d7a8`: it enables `cpu`
for every monitored sandbox.) The relay passes the host's `Stop`
frame to init as `S`: init sends the workload SIGTERM, SIGKILL 3 s later,
then its own kill, reap and drain run.

## Host frames

After the hello's Ack the host may send, on the same stream:

| Kind | Payload | Meaning |
|---|---|---|
| 2 `Ack` | empty | the final heartbeat arrived (the relay waits up to 2 s for it before it answers init's `E`) |
| 6 `Drain` | empty | a forced stop is coming (timeout, disk quota, `--force`, a Kill): send every record in the ring and a final heartbeat now, then go on forwarding. The host waits at most 2 s, then kills the VM; without the final heartbeat it records `sensor.gap` (`reason: "stopped by the host before the final drain"`) |
| 7 `Stop` | empty | a graceful stop (`nanosb stop`, a stop signal, an in-place restart): the relay passes it to init (`S`), which ends the workload; init's drain follows, and the host waits up to 16 s for the VM to end on its own; without the final heartbeat by then that end is `sensor.dead` and a monitoring failure |

A `poweroff` or `reboot` from an exec session (or a `reboot(2)` from the
workload) ends the VM past init's drain: no final heartbeat, so a
monitoring failure.

The host sends them only to a relay that announced the drain. `Drain` and
`Stop` from the guest are refused (`sensor.spoof`, the stream closed).

In disk mode the relay also takes the image's root from `exec-agent boot`:
boot connects first thing (the relay checks the peer then) and sends the
root after its root switch. A rejected peer, no connection within 30 s of
the ready byte, a connection closed before the root, or a failed handoff is
an Error frame (`disk-mode root: …`) followed by the relay's exit (links
detached, `sensor.dead`). Boot's setup may take as long as it needs between
the two. Boot does not start the workload without the relay's ack when the
relay is configured, so these end in a failed sandbox start, never in an
unrecorded workload.

## Hello

`{"v":2,"arch":"x86_64"|"aarch64","pid":<relay tgid>,"abi":<record ABI>}`,
plus `"drain":true` when the guest init drains the relay at the workload's
end (above).
`abi` is `ksensor_common::ABI_VERSION` (currently 1). Record `body` is one
binary record and `type` its record kind; the heartbeat status is
`{"lost":<u64>,"ringbuf_bytes":<u32>,"programs":<u32>}` (`lost`: ring-buffer
reserve failures summed over CPUs since boot; the host emits `sensor.lost`
for each increase), plus `"final":true` on the final heartbeat of the
end-of-workload drain, which the host answers with an Ack frame (the only
frame the host sends after the hello's Ack).

The host accepts only v2 with its own `abi`, a known `arch`, as the first
frame of the connection (`Hello::require_sensor`). Anything else (the
removed audit relay's v1 hello included) is refused: `sensor.spoof`
(`reason: "hello refused: …"`), no Ack, the connection closed, no events
from it, and the sandbox is stopped (below).

## Host behaviour: the `proc` layer fails closed

A layer that is on must run. The pinned fork init (above) holds the
workload back until the relay is ready and stops the VM when the relay ends
(exit code 122, `runtime::MONITOR_STOP_EXIT`). The host is the last line: with the `proc` layer on, the supervisor
**stops the sandbox** when the sensor is not running. The collector records
the cause in the activity log first; the supervisor then tears the VM down
without a Docker drain, logs `ERROR Stopping sandbox '<name>': monitoring
layer 'proc' is on but cannot run: <cause>; turn it off with
monitor.layers.proc: false` in `logs/supervisor.log`, writes state `error`
and exits with code 1 (the log's `exec.exit` keeps the VM's own status, and
`sensor.stop` closes the log as usual, so `nanosb activity verify` passes).
A sandbox that failed before `wait_for_guest_exec` ended (at the first
boot or after an in-place restart) is never reported as `running`.

| Cause | Recorded first | Deadline |
|---|---|---|
| An Error frame (any text) | `sensor.dead` (`reason: "relay error"`, `error`: the text, sanitised, at most 500 characters) | at once |
| No hello **and** first heartbeat after the VM's start | `coverage.missing` (`reason`: the deadline) | **30 s** after the VM started (relay start measured at 0.72 s; the rest is margin for a loaded host) |
| The connection ended while the VM runs | `sensor.dead` (`reason: "relay stream ended while the VM runs"`) | **5 s** grace: the stream also ends when the guest shuts down on its own, and the supervisor's stop within the grace makes it expected |
| No **heartbeat** (the relay sends one every 2 s); Record frames do not count | `sensor.gap` (`reason: "heartbeat"`, `state: "open"`) | **6 s** since the last heartbeat (three missed heartbeats); time while the VM is paused, or up to 60 s while the host has unread bytes of the stream (it is behind, the heartbeats wait behind records), does not count |
| A refused hello, a second hello, a frame without a v2 hello, a broken frame, an Ack from the guest | `sensor.spoof` (`reason`) | at once |
| A `frame` number other than the one due (a gap, a repeat): over a reliable stream only a misbehaving relay does that | `sensor.spoof` (`reason: "frame N where M was due"`) | at once |
| Another connection on the relay port during a boot (the first dialler is accepted, so a second one means something else got there, first or now) | `sensor.spoof` (`reason: "another connection on the relay port"`, `connections: 1`; further ones summed at the end) | at once |
| A heartbeat with `programs` 0 or lower than before | `sensor.dead` (`reason`) | at once |
| Reading the stream at the VM's own end takes longer than 2 s without the final heartbeat | `sensor.gap` (`reason: "the activity collector could not read … within 2 s of the VM's end"`), a failure | 2 s after the VM's end |
| The collector does not tell the supervisor within 7 s whether a VM's own end, or a graceful stop's end, came with the final heartbeat (the collector is busy or gone, so the supervisor records it) | `sensor.gap` (`reason: "the activity collector did not answer within 7 s of the VM's end…"` / `"…of a graceful stop's end…"`, `exit_code`), a failure | 7 s after the end |
| The VM ended on its own without the final heartbeat, from a relay that announced the drain (exit code 122: the guest init stopped it; any other: the VM ended past init's drain, e.g. a `reboot(2)` from the workload), or before any hello | `sensor.dead` (`reason`: "the guest init stopped the VM…" or "…without the kernel-sensor relay's final drain…", `exit_code`), or `coverage.missing` without a hello; unless a cause is already recorded | at the VM's exit |

**Real bounds.** The collector checks its deadlines every **250 ms** and the
supervisor polls every 25 ms, so a deadline failure stops the VM at most
about 275 ms after the deadline (for example 6.0 to 6.3 s of heartbeat
silence; the message gives the measured value: `no heartbeat from the
kernel-sensor relay for 6.2 s (limit 6 s)`, `… stream ended while the VM
runs (5.1 s ago; grace 5 s)`). Frame-driven causes (Error frame, spoof) are
seen within the 100 ms read timeout.

**The VM's own exit wins** only after the final heartbeat, or for a relay
that announced no drain (an older init): then a VM's exit code is the
workload's own, 122 included. A VM process that has exited (or is a zombie)
explains the relay's end: the collector does not fail on the end of the
stream, silence or the boot deadline once the VM process is gone, and the
supervisor checks for the VM's exit before it acts on a failure, so a
workload that ends never turns into an `error` state.

The known Error texts and what the supervisor's message says about them:

- `sensor start: <reason>`: the eBPF kernel sensor did not start in the
  guest (sent before any Record or Heartbeat frame, without the ready
  byte);
- `late start: init stopped waiting (…)`: the sensor became ready only
  after the workload had started;
- `disk-mode root: <boot did not connect within 30 s | peer pid N … |
  receive root: connection closed before the root arrived | handoff failed
  …>`: the disk-mode root handoff to the relay failed;
- any other text: the relay reported an error.

Paused time (a `SIGSTOP`ped VM) counts towards neither the boot deadline,
the end-of-stream grace nor the heartbeat gap. While the supervisor stops
or restarts the VM nothing fails; a restart accepts the new boot's relay
(one connection per boot, numbered from frame 1 again) and starts a new
boot deadline.

Records are written to the ring buffer without waking the relay; the
relay drains it at least every 20 ms (sooner once 1 MiB waits, and at each
heartbeat), so records reach the host within about 20 ms of the call
(`ksensor_common::wake`; design §4.3).

`sensor.start` (`source: proc`) is recorded at the first heartbeat, with
`programs` and `ringbuf_bytes`. Each increase of the heartbeat's `lost` is
a `sensor.lost` (`reason: "kernel"`, `count`: the increase).

## v2 records

All records are `#[repr(C)]`, little-endian, explicit padding, fixed size;
the host rejects any other length. Every record starts with a 40-byte header:
`kind u16, flags u16, pid u32 (thread), tgid u32 (process), ppid u32, uid u32,
euid u32, ktime_ns u64, result i64` (`>= 0` success, `-errno` failure).

| type | record | size | event |
|---|---|---|---|
| 1 | `Exec` | 4680 | `proc.exec` |
| 2 | `Exit` | 64 | `proc.exit` |
| 3 | `Fork` | 72 | none (process lineage for `exe`) |
| 4 | `Connect` (`Sock`) | 192 | `proc.connect` (`connect`, `sendto`, `sendmsg`, `sendmmsg`) |
| 5 | `Bind` (`Sock`) | 192 | `proc.connect` (`bind`) |
| 6 | `Accept` (`Sock`) | 192 | `proc.connect` (`accept`, `accept4`) |
| 7 | `Priv` | 120 | `proc.priv` (setuid/setgid family, `capset`) |
| 8 | `Tamper` | 72 | `proc.tamper` (`ptrace`, `process_vm_writev`, `kill`/`tgkill`/`tkill` of init or the relay, `mount`, `umount2`, `move_mount`, `bpf`, `perf_event_open`, `io_uring_setup`, module calls; and the denial-only ops `protected_write`, `prlimit64`, `sched_setscheduler`, `setpriority`, `ioprio_set`, `fcntl`, always with `denied: true`) |
| 9 | `FileChange` | 584 | `fs.local.write` / `fs.local.unlink` / `fs.local.rename` |
| 10 | `Ns` | 72 | `proc.priv` (`unshare`, `setns`); `proc.tamper` (`clone`/`clone3` with namespace flags) |
| 11 | `Memfd` | 64 | `proc.tamper` (`memfd_create`) |
| 12 | `Chroot` | 64 | `proc.tamper` (`chroot`, `pivot_root`) |
| 13 | `Reboot` | 64 | `proc.tamper` (`reboot`) |

Field offsets, flags (`TRUNC_*`, `DENIED`, `NO_ADDR`) and the operation
codes are documented in the `ksensor-common` crate docs. An unknown record
type or an invalid record is reported as `sensor.spoof`
(`reason: "unknown record kind"` / `"malformed record"`, `record_type`,
`count`): the first of each reason at once, later ones summed per
heartbeat.

`exe` is the process's image at syscall exit, as with audit: the host keeps
a process → executable map fed by successful `Exec`, `Fork` (the child
inherits; a child of an unknown parent starts unknown) and `Exit` records,
so after a failed exec `exe` is still the caller's (the attempted path is
`argv[0]`). The map holds at most 65,536 processes; processes it had no room
for are reported per heartbeat as `sensor.lost` (`source: proc`,
`reason: "exe map full"`, `count`), and their events carry `exe: ""`.

The kernel's one-time watched-mount table overflow record (`Tamper`, `op`
`mount`, `arg` all ones, `target_pid` 0, `result` 0) is also reported as
`sensor.lost` (`reason: "watched-mount table full"`, `count: 1`), before
its `proc.tamper` event, even when the relay's own start-up tagging
overflowed.

Events keep the audit sensor's fields: `proc.*` carry `op` (the syscall
name), `pid`, `ppid`, `uid`, `euid`, `exe`, `comm`, `success`, `exit`, plus
`argv`/`cwd` (exec), `family`/`dst_ip`/`dst_port` (connect) and `target_pid`
(signals); `fs.local.*` carry `op`, `pid`, `exe`, `success`, `paths`. New:
`denied` (bool) on every `proc.tamper`, `truncated: true` when a string was
cut, `code`/`signal` on `proc.exit`. There is no `integrity: degraded`
marking.
