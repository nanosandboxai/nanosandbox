# MicroVM activity monitoring — delivery roadmap

**Spec:** [`2026-12-13-microvm-activity-monitoring-design.md`](2026-12-13-microvm-activity-monitoring-design.md) (approved 2026-12-13)

The spec covers several independent subsystems (host crate, supervisor,
libkrun fork, guest kernel, guest init, exporters, TUI). It is delivered as a
**series of plans**, each producing working, testable software on its own. A
plan is written in full detail only when its inputs exist — writing exact
signatures for kernel and fork work before the spikes have run would be
guessing.

## Plan series

| # | Plan | Spec sections | Needs first | Status |
|---|---|---|---|---|
| 0 | Spikes (below) | §12 phase 0 | — | A, B, C, D done (reports in `docs/reports/`; spike C in the `fs-e2e.sh` CI artifact); B question 2 (overhead) is over budget and **OPEN** pending a decision |
| 1 | [Core crate + redaction + config surface](2026-12-13-activity-monitoring-plan-1-core-redaction.md) | §6.1, §7, §8, §10 (config) | — | **written, ready** |
| 2 | Host capture I: exec proxy with off-path tee, terminal/console tap, network flows, sensor health with pause awareness, **host policy floor** + `monitor.config` event, capabilities `activity_host`, secret seeding (exec env, staged config files, agent login state, re-seed after supervisor restart), redaction of **all** supervisor raw logs, display sanitising, `nanosb activity show/verify/scan`, `--no-monitor`, parser fuzz targets | §6.2–6.4, §6.8, §7, §8.3, §8.9, §10 | plan 1; spike A; latency gate | [written](2026-12-19-activity-monitoring-plan-2-host-capture.md); implemented and verified on Linux/KVM in CI: network tap (fork, merged into `nanosandbox` and pinned as `be8be873`), console capture, raw-log redaction, policy floor, `--no-monitor`, wider secret seeding, `activity_host`, exec proxy (latency gate on macOS, throughput gate on Linux/KVM), `nanosb activity`, parser fuzz targets in CI. **OPEN:** sensor health is built (`Health`) but has no heartbeat source until plan 5 |
| 3 | Host capture II: virtiofs audit in the libkrun fork + collector (and the virtio-net frame tap, if spike A sends network capture there) | §6.5 | plan 2; spike C; fork check per `AGENTS.md` | implemented and verified on Linux/KVM and aarch64 (`fs-e2e.sh`, spike C answered). fork commit `318bec16` merged into `nanosandbox` and pinned; the file tap is on for every Unix build |
| 4 | Guest hardening: resident root exec-agent in all modes, read-only binaries, user-file integrity, init sysctls and overlay trims (§6.6.6), TSI off when networking is disabled, stale-doc fixes | §6.4, §6.6 | spikes A, B, D | implemented and verified on Linux/KVM and aarch64: exec identity, read-only agent binary, root-owned user file, boot sysctls, kernel trims, TSI off without networking (`spike-d-e2e.sh`, `hardening-e2e.sh`) |
| 5 | Kernel sensor: audit overlay + marker + firmware gate, `KRUN_MONITOR` hook with nonce on an inherited fd, one-shot relay (no respawn), `integrity: degraded` marking, proc collector | §5, §6.7 | plans 2, 4; spike B | implemented and verified on Linux/KVM x86_64 and aarch64: relay, init hook, parser, collector, capability `activity_audit`, firmware overlay and marker (wired into releases), evasion cases (relay kill, io_uring, 32-bit, user namespaces, floods). **OPEN:** overhead +16 % (budget 5 %; cost of enabling audit, see the spike B report) needs a decision — **superseded** by the eBPF sensor (`2026-12-21-ebpf-kernel-sensor-design.md`): firmware overlay `enable-activity-ebpf.py`, marker `libkrunfw.activity-ebpf`, capability `kernel_sensor` replace the audit overlay, its marker and `activity_audit` |
| 6 | Detection: rule engine, default rules, consistency rules, host-level baseline, **evasion suite as acceptance** (§9.5) | §9 | plan 2 (grows with 3, 5) | implemented: signature, consistency and sequence rules, per-agent baselines (`nanosb activity detect/learn`), live detection in the supervisor (`findings.jsonl`, `detect.finding`). **OPEN:** evasion suite as acceptance |
| 7 | Surfaces: `Activity`/`ActivityStream` verbs, TUI view, web docs | §7 (protocol), §10 (TUI) | plans 2, 6 | implemented: `activity` / `activity_stream` verbs + Rust client, TUI `/activity` and sidebar `⚑N` badge. **OPEN:** web docs (separate repository) |
| 8a | Cloud storage archive (S3, Google, Azure), OCSF mapping, run attribution + `nanosb monitor features` (per-run ML rows, §10B), `nanosb monitor serve/upload/status/verify-archive/features` | §10A.7–8 | plan 1 | [written](2026-12-19-activity-monitoring-plan-8a-cloud-archive.md) |
| 8b | Rest of portable export: Prometheus, OTLP, OCSF file sink | §10A.4–6 | plan 2 (mapping grows with 3–6) | implemented (`monitor metrics/export-file/otlp`, `crates/monitor-export/src/sinks.rs`) |

Plans 3, 4 and 6 are independent of each other once plan 2 is in.
Plan 5 is the only one that needs both the fork and the kernel build.

## Plan 0 — spikes

Throwaway. Nothing is merged. Each spike ends with a short report under
`docs/reports/2026-12-activity-monitoring-spike-<letter>.md` stating the
answers below. These answers are inputs to the later plans.

### Spike A — gvproxy pcap as a live flow source (gates plan 2)

**Done 2026-12-19: failed, the libkrun tap is used instead.** See the [report](../reports/2026-12-activity-monitoring-spike-a.md). Questions 6 and 7 are still open.

Run gvproxy as the runtime does
(`runtime/crates/runtime/src/runtime/gvproxy.rs`) plus `-pcap <fifo>` where
`<fifo>` is a named pipe a reader holds open.

Answer:
1. Does gvproxy start and stay healthy writing to a FIFO (not a regular file)?
2. What happens when the reader is slow or dies — does guest networking stall?
   **Pass: guest traffic is never blocked.** If it blocks, the fallback is a
   regular file tailed and truncated, or waiting for Epic 3's egress engine.
3. Can DNS answers, TCP/UDP flow open/close with byte counts, TLS SNI and
   plaintext HTTP request lines be parsed from the stream?
4. Does the Seatbelt/Landlock profile for the gvproxy process need a new
   allowlist entry?
5. CPU cost of capture at ~1 Gbit/s guest download (`docs/reports/2026-12-guest-egress-benchmark.md` method). `-pcap` appears to have no snap length, so every payload byte passes through the reader. **Hard gate: ≤ 5 % of one core and no forwarding stall.** If it fails, the path forward is a frame tap in our own libkrun fork (copy the first bytes of each virtio-net frame to a datagram socket; spec §6.4) — gvproxy is unforked upstream and stays that way. Prototype that tap in this spike if the gate fails, and measure it the same way. Patching gvproxy is the last resort and needs an owner decision.
6. With `network.enabled=false`, does the guest still have outbound sockets through libkrun's implicit socket passthrough (TSI)? Prove with a guest `curl` to a host listener. Then configure vsock with passthrough off and prove egress is gone.
7. Confirm that with gvproxy active the guest cannot use TSI to bypass it (expected: passthrough flags are empty).

### Spike B — audit in the libkrunfw guest kernel (gates plan 5)

**Ran 2026-12-21 in CI — see the [report](../reports/2026-12-activity-monitoring-spike-b.md).** Audit works and its lock holds on x86_64 with no overlay; arm64 needs one. Worst-case overhead is far over budget (+62 % exec storm with auditd) and guest root can replace the audit daemon; questions 6, 7, 9 and 11 are still open.

Add `CONFIG_AUDIT=y`, `CONFIG_AUDITSYSCALL=y` to the five
`config-libkrunfw_*` files (copy the pattern of
`runtime/scripts/ci/enable-docker-netfilter.py`), also try `DEVMEM`,
`PROC_KCORE`, `MAGIC_SYSRQ` off. Build with `runtime/scripts/build-all.sh`.

Answer:
1. Does it build and boot on macOS/arm64 and Linux/KVM x86_64? Kernel size
   and boot-time delta (**budget: ≤ 50 ms**).
2. With the spec §6.7 rule set loaded by a root test program: wall-clock
   overhead on `cargo build` of a mid-size crate and on `npm install`
   (**budget: ≤ 5 %**), and events/second produced.
3. Does immutable mode (`enabled=2`) reject rule changes from guest root?
4. Can a second process re-register as audit daemon after the first exits
   while immutable? What record does the kernel emit?
5. With no daemon registered: do records reach the kernel console, are they
   distinguishable from workload output in what the supervisor reads, and
   what is lost to rate limiting?
6. Volume of write-open rules on `/tmp`, `/dev/shm`, `/run`,
   `/var/lib/docker` during a Docker build — which filter form is affordable?
7. Does anything break with `DEVMEM`/`PROC_KCORE`/`MAGIC_SYSRQ`/`DEBUG_FS`/
   `DEVPORT` off and, on aarch64, `COMPAT` off (Docker tier 1 and tier 2
   smoke; every supported agent image starts)?
8. Set `backlog_wait_time=0` before locking. `SIGSTOP` the test daemon during
   an exec storm: **workload latency must not change** (the kernel default
   sleeps callers up to 60 s).
9. With `kernel.io_uring_disabled=2`: do the supported agents (node, python,
   rust toolchains) and dockerd still work? If io_uring must stay, load rules
   on the io_uring exit filter list and show `connect`/`openat` issued through
   io_uring are recorded.
10. Do `kernel.unprivileged_bpf_disabled=1`, `kernel.perf_event_paranoid=3`,
    `vm.unprivileged_userfaultfd=0`, `kernel.dmesg_restrict=1` break anything?
11. Is the kernel→console audit path (no daemon, or alongside one) usable as
    an independent cross-check of the relay stream?
12. As guest root, hijack the audit feed (kill the daemon, register another).
    Record exactly what the host can and cannot observe — this calibrates the
    "degraded" marking in spec §5.

### Spike C — guest pid in virtiofs requests (gates plan 3)

In a local build of the fork (`nanosandboxai/libkrun@nanosandbox`), log
`ctx.pid/uid/gid` in `open`/`create`/`unlink`/`rename` of
`src/devices/src/virtio/fs/{macos,linux}/passthrough.rs`.

Answer:
1. Is the pid the guest process's pid as seen in the guest's root pid
   namespace, on both macOS and Linux hosts? What is it for a process inside a
   Docker container in the guest?
2. Can the guest-relative path be reconstructed at each of the ops listed in
   spec §6.5 (inode → path), and at what cost?
3. Ops/second during `git status` on a large repo and `npm install` — size
   the record format and the datagram socketpair (confirm records cannot tear
   under concurrent fs worker threads on macOS).
4. Confirm the header id is the **thread** id and is 0 for kernel
   writeback/release; measure how often a tid has no known process.

### Spike D — ownership of host-created files in the guest (gates plan 4)

In a default-mode sandbox, as `developer`: try to write
`/.nanosb_user.json` and replace `/agent/exec-agent`, on macOS and Linux
hosts.

Answer:
1. Which of the two are writable? (Confirms or clears recon finding 6.)
2. Does serving `/agent` as a read-only virtiofs share break the boot env file
   flow (init reads and unlinks it)? If so, where should the env file move?
3. With the exec-agent resident as root and Docker off, does every client
   (TUI, `nanosb exec`, SDK verbs) still land as `developer` when the agent
   defaults `workload_user` to true?
4. At the **pinned** fork revision (`LIBKRUN_SHA`): does init unlink the boot
   env file, and are its pairs exported into PID 1's environment (and so
   inherited by the workload)? Is the file readable by `developer` before
   that? This decides how the relay nonce and other boot secrets may travel. The fork is ours, so whatever the answer, plan 5 changes init to hand the nonce over on an inherited fd; this spike only establishes today's behaviour and whether existing boot secrets are already exposed (a separate fix if so).

## Cross-cutting rules for every plan

- `AGENTS.md` applies: docs move with the change (repo docs **and** the web
  docs repo `nanosandboxai/nanosandboxai.github.io`), TUI changes carry Rust
  tests, fork and libkrunfw procedures are mandatory, all three front doors
  stay compatible, commits are atomic and conventional, and **nothing is
  committed unless the owner asked**.
- Nothing writes to `<sandbox_dir>/activity/` except through
  `nanosb_monitor::ActivityWriter` (plan 1). New collectors hand `RawEvent`s
  to a `Redactor`; they never serialize or `tracing`-log a raw event.
- Every parser of guest-controlled bytes (exec frames, pcap, fs-audit
  records, audit records) ships with size caps and a fuzz target in CI.
- Event fields are guest-chosen strings: anything that prints them to a
  terminal sanitises control characters.
- PTY logs need a directory-wide budget (or take part in oldest-first
  retention); otherwise many sessions push all event history out (final
  review of plan 1, I4).
- Release: MINOR bump when plan 2 ships (new CLI surface and `sandbox.yml`
  field).
