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
boot; any other dialler is closed and counted as `sensor.spoof`.

Every frame is `[kind u8][len u32 LE][payload]`, payload at most 64 KiB.

| kind | dir | payload |
|---|---|---|
| 1 Hello | guest → host | JSON hello (below) |
| 2 Ack | host → guest | empty: stream accepted |
| 3 Record | guest → host | `[frame u64 LE][type u16 LE][body]` |
| 4 Heartbeat | guest → host | `[frame u64 LE]` + JSON status, every 2 s |
| 5 Error | guest → host | UTF-8 text: a setup step failed |

`frame` numbers Record and Heartbeat frames from 1, so the host sees gaps.
A frame that breaks this format ends the stream (`sensor.spoof`).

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
A ready byte that init no longer waits for (it gives up after 10 s) is an
Error frame (`late start: init stopped waiting`) and an exit as well.

In disk mode the relay also takes the image's root from `exec-agent boot`:
boot connects first thing (the relay checks the peer then) and sends the
root after its root switch. A rejected peer, no connection within 30 s of
the ready byte, a connection closed before the root, or a failed handoff is
an Error frame (`disk-mode root: …`) followed by the relay's exit (links
detached, `sensor.dead`). Boot's setup may take as long as it needs between
the two. Boot does not start the workload without the relay's ack when the
relay is configured, so these end in a failed sandbox start, never in an
unrecorded workload.

## Hello versions

The hello's `v` decides how the Record and Heartbeat frames after it are
decoded.

- **v2 (eBPF kernel sensor):**
  `{"v":2,"arch":"x86_64"|"aarch64","pid":<relay tgid>,"abi":<record ABI>}`.
  `abi` is `ksensor_common::ABI_VERSION` (currently 1). Record `body` is one
  binary record and `type` its record kind; the heartbeat status is
  `{"lost":<u64>,"ringbuf_bytes":<u32>,"programs":<u32>}` (`lost`: ring-buffer
  reserve failures summed over CPUs since boot; the host emits `sensor.lost`
  for each increase).
- **v1 (audit relay, being removed):** `{"v":1,"arch":..,"pid":..}`; Record
  `body` is one raw kernel audit record as text, `type` its audit type; the
  heartbeat status is the kernel's audit status.

A kernel-sensor host accepts only v2 with its own `abi`
(`Hello::require_sensor`); there is no fallback to v1.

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

Events keep the audit sensor's fields: `proc.*` carry `op` (the syscall
name), `pid`, `ppid`, `uid`, `euid`, `exe`, `comm`, `success`, `exit`, plus
`argv`/`cwd` (exec), `family`/`dst_ip`/`dst_port` (connect) and `target_pid`
(signals); `fs.local.*` carry `op`, `pid`, `exe`, `success`, `paths`. New:
`denied` (bool) on every `proc.tamper`, `truncated: true` when a string was
cut, `code`/`signal` on `proc.exit`. There is no `integrity: degraded`
marking.
