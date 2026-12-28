# Host Capture Implementation Plan (2)

**Goal:** a real sandbox records what its agent does, as seen from the host:
commands, terminal output and network connections.

**Spec:** [design](2026-12-13-microvm-activity-monitoring-design.md) §6.2–6.4,
§6.8, §7, §8.9, §10. **Issue:** #377. **Input:**
[spike A](../reports/2026-12-activity-monitoring-spike-a.md).

**Base:** current `main`. It rewrote the supervisor, its socket layer and
`exec.rs` for Windows (42 files under the areas this plan touches). Building on
the old base would mean doing the supervisor work twice.

## Constraints

- Forward first, record second. No capture path may block or slow the sandbox;
  when a queue is full, drop and count.
- Raw data never leaves the supervisor's memory; everything goes through
  `Recorder` or `PtyLogWriter`.
- The guest controls every byte that is parsed: hard caps on sizes and tracked
  state, and a fuzz target per parser.
- Local, node agent and shim keep working unchanged. On Windows capture is off
  and reported as `coverage.missing`, not silently absent.

## Tasks

| # | Deliverable | Proof |
|---|---|---|
| 1 | Supervisor owns a `Recorder`: `monitor.config` at boot, `sensor.start/stop`, host policy floor, `--no-monitor` | log exists and verifies after a normal stop and after a kill |
| 2 | Secret seeding from exec env, staged config and agent login state | canary test through a real supervisor |
| 3 | Exec proxy on `exec.sock` (libkrun listens on `exec-raw.sock`) with an off-path decoder: `exec.*` events | fake exec agent; ≤ 100 µs added p99 per keystroke, ≤ 3 % throughput loss |
| 4 | Terminal and console recording; redaction of all existing raw supervisor logs | canaries split across chunks never reach disk |
| 5 | libkrun fork: `krun_set_net_audit_fd`, batched, non-blocking; `LIBKRUN_SHA` bump | ≤ 5 % of a core at 1 Gbit/s in a VM; a stalled reader does not slow the guest |
| 6 | Network collector: `net.dns`, `net.flow.*`, `net.http`, `net.listen`, `net.dns.foreign` | recorded packet samples and fuzzing |
| 7 | Sensor health with pause and sleep awareness; `activity_host` capability | no false `sensor.gap` after pause or host sleep |
| 8 | `nanosb activity show / verify / scan`; upload of the last segment on sandbox removal; `export.dropped` | CLI tests |
| 9 | End to end: real sandbox, known agent actions, upload to Azure, checklist of expected events | every expected host-side event present, no canary |

Tasks 1–4 deliver useful logs alone. Tasks 5–6 add the network.

## Still not recorded after this plan

Files (plan 3) and processes started inside the VM without going through the
exec channel (plan 5). An agent's own child processes belong to the latter.

## Open from spike A

With networking disabled, does the guest still get out through TSI? Answer it
in task 5's VM test, before `coverage.not_applicable{net}` may be reported.
