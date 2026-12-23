# eBPF kernel sensor and per-layer monitoring settings — implementation plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Replace the Linux-audit guest kernel sensor with an eBPF sensor (LSM hooks + scheduler tracepoints) with full audit parity, and make every monitoring layer switchable per sandbox.

**Architecture:** The guest relay (`exec-agent monitor`) loads `aya` eBPF programs instead of configuring audit, streams fixed binary records from a ring buffer over the existing vsock relay framing (hello v2), and the host turns them into the same `RawEvent`s through a new `nanosb_monitor::ksensor` parser. A firmware overlay swaps audit for BPF LSM + BTF. A new `monitor.layers` block in `sandbox.yml`, the runtime config and the protocol `SandboxSpec` decides which collectors start; a layer that is on but cannot run refuses the start.

**Tech Stack:** Rust 2021; `aya` / `aya-ebpf` / `aya-build` (eBPF, nightly + `rust-src` + `bpf-linker` for the BPF target only); Python overlay scripts; bash live checks; GitHub Actions (Linux/KVM).

**Spec:** [2026-12-21-ebpf-kernel-sensor-design.md](2026-12-21-ebpf-kernel-sensor-design.md) (the authority; section numbers below refer to it). Background: [2026-12-13-microvm-activity-monitoring-design.md](2026-12-13-microvm-activity-monitoring-design.md).

## Global Constraints

- Definition of done (AGENTS.md): every item PASS on the target platform; anything else is `OPEN` with the failure and root cause. Never narrow a test to pass.
- PASS platforms: Linux/KVM x86_64 (CI `monitoring-linux.yml`), macOS aarch64 (this Mac), Windows (test VM, normal user). Windows has all six layers, including the network and file taps (design §6A; user decision 2026-12-21). SEV, TDX, riscv64 firmware: build + `--built` check only.
- Budgets: realistic-workload overhead ≤ 5 %, exec-throughput loss ≤ 3 %, on all three PASS platforms.
- Full parity: every syscall in audit rule set v1 (`guest/crates/exec-agent/src/audit_rules.rs` at plan start) recorded, failures included, with `success` and `exit`. A hook that alone breaks the budget goes to the user; never drop it silently.
- Event kinds and field names unchanged (`proc.exec`, `proc.exit`, `proc.connect`, `proc.priv`, `proc.tamper`, `fs.local.write|unlink|rename`, `sensor.*`); log format and hash chain unchanged.
- No fallback: no audit code remains; the host refuses relay hello `v:1`.
- A layer that is on and cannot run refuses the start, naming the layer and the reason. `require` is accepted, ignored, and warned about once.
- Host policy (`NANOSB_MONITOR_POLICY`) is defaults only; old floor fields load as defaults with one deprecation warning; `redact_patterns` stays additive.
- Marker name `libkrunfw.activity-ebpf`, capability name `kernel_sensor`, function `runtime::firmware::kernel_sensor_supported()`; keep the three in sync everywhere (scripts, workflows, installers, bundle, provisioner, `firmware.rs`, hello).
- `scripts/sdk/ensure-runtime.sh` stays byte-identical in its 7 embeds (AGENTS.md table).
- `runtime/scripts/ci/*` overlay scripts must be copied to `nanosanbox-win` (`deps/libkrunfw/`).
- `runtime/crates/runtime/src/firmware.rs` stays at 100 % line coverage (`docker-coverage` job).
- Never edit `runtime/deps/**`; firmware changes only through the overlay scripts. No libkrun fork change is needed (the `KRUN_MONITOR` hook is unchanged); if one turns out to be needed, it goes on a fork feature branch per AGENTS.md.
- Local, node-agent and shim front doors stay compatible: every new field has a serde default; old `sandbox.yml`, specs and policies load unchanged.
- Builds: `CARGO_INCREMENTAL=0`, `LIBKRUN_LIB_DIR=$HOME/.nanosandbox/lib`. Split slow suites into parallel independent runs.
- Docs and web docs (`nanosandboxai/nanosandboxai.github.io`) move with each change.
- Commit trailer: `Co-Authored-By: Claude Opus 5.5 <noreply@anthropic.com>`; conventional-commit subjects; one logical change per commit.

## Review Focus

1. **Docker inside the guest** (runc loads `BPF_PROG_TYPE_CGROUP_DEVICE` programs on cgroup v2): the `bpf()` deny rules must let it through — `docker run` and `docker build` keep working. Owner: Task 5 (unit test of the decision table) and Tasks 8–9 (`toolchains-e2e`).
2. **Old settings files**: a `sandbox.yml` with `pty: false` and no `layers`, one with `require: [proc]`, and a policy with `enabled: true` floors must all load and behave as before minus the floors. Owner: Task 1.
3. **Disk-mode root switch**: a write to `/tmp` as the workload's very first action must be recorded (the watched-inode map is filled before the workload starts). Owner: Task 6 (unit) and Tasks 8–9 (`proc-e2e` disk-mode case).
4. **Ring-buffer flood**: `sensor.lost` must equal the kernel-side lost counter exactly, and the relay must survive the flood. Owner: Tasks 8–9 (`evasion-e2e`).
5. **Firmware with only the old audit marker**: the start must refuse with a message naming `proc`, the missing `libkrunfw.activity-ebpf` marker, and both fixes. Owner: Task 2.

---

### Task 1: Layer settings model

**Files:**
- Modify: `runtime/crates/runtime-config/src/lib.rs` (`MonitorConfig`, `MonitorSource`, new `MonitorLayers`)
- Modify: `crates/protocol/src/types.rs` (`MonitorConfig`, `MonitorLayers`)
- Modify: `sandbox/crates/sandbox/src/config/file.rs` (`MonitorDef.layers`, conversion near the `monitor` block ~line 516)
- Modify: `crates/monitor/src/policy.rs` (defaults-only)
- Modify: `docs/protocol/sandbox-spec.md`, `docs/protocol/sandbox-spec.schema.json`

**Interfaces:**
- Produces: `pub struct MonitorLayers { pub net: bool, pub fs: bool, pub proc: bool, pub exec: bool, pub pty: Option<bool>, pub console: bool }` in both config crates (serde: every field defaulted, `pty` `None` = front door decides as today); `MonitorConfig.layers: MonitorLayers`; `MonitorConfig::effective_pty(&self, door: FrontDoor) -> bool`; `MonitorLayers::enabled(&self, door: FrontDoor) -> Vec<MonitorSource>` where `MonitorSource` gains `Exec`, `Pty`, `Console`.
- Produces: `MonitorPolicy::apply_defaults(&self, sandbox: &mut MonitorConfig)` replacing the floor check; `MonitorPolicy::deprecated_fields(&self) -> Vec<&'static str>`.
- `require` stays a deserialized field on all three structs but is never read except to warn.

- [ ] **Step 1: Write failing tests**
  - `runtime-config`: `layers_default_all_on` (`MonitorConfig::default().layers` → net/fs/proc/exec/console `true`, pty `None`); `old_json_without_layers_deserializes` (`{"enabled":true,"pty":false}` → `layers.pty == Some(false)`).
  - `protocol`: `spec_monitor_layers_round_trip` and `spec_without_layers_is_all_on`.
  - `sandbox` config: `yaml_layers_parse` (`monitor: {layers: {proc: false}}` → proc false, others true); `yaml_pty_alias_sets_layer` (`pty: false` → `layers.pty == Some(false)`); `yaml_pty_conflict_is_error` (`pty: true` + `layers: {pty: false}` → error containing `monitor.pty`); `yaml_require_is_accepted_and_ignored`.
  - `policy`: `policy_floor_fields_become_defaults` (`enabled: true`, `require: [proc]` → loads, `deprecated_fields()` lists both, sandbox with `layers.proc: false` keeps it false); `policy_default_layers_fill_unset_only`; `policy_redact_patterns_still_additive`.
- [ ] **Step 2:** `cargo test -p runtime-config -p nanosb-protocol -p sandbox -p nanosb-monitor` → the new tests fail.
- [ ] **Step 3: Implement** the types and conversions. The sandbox YAML `MonitorDef` needs `layers: Option<MonitorLayersDef>` with every field `Option<bool>` so policy defaults can fill only unset ones; resolve to `MonitorLayers` after policy defaults.
- [ ] **Step 4:** Same command → PASS; `cargo clippy --workspace -- -D warnings` clean.
- [ ] **Step 5:** Update `sandbox-spec.md` + schema (new `layers` object, `require` marked deprecated). Commit `feat(monitor): per-layer monitoring settings`.

### Task 2: Supervisor honours the layers

**Files:**
- Modify: `src/supervisor/activity.rs` (`Capture::start_with_policy`, collectors, `monitor.config` event, console no longer tied to `pty`)
- Modify: `src/supervisor/mod.rs` (warnings for `require` / policy floors), `src/supervisor/exec_tap.rs` if `exec` recording needs its own switch
- Modify: `src/activity_cmd.rs` (`nanosb activity` status output lists which layers ran, read from `monitor.config`)

**Interfaces:**
- Consumes: Task 1 types.
- Produces: `Capture::start_with_policy` returns `Err(StartError::LayerUnavailable { layer: MonitorSource, reason: String })` when any layer that is on cannot start; its `Display` is `monitoring layer '<layer>' is on but cannot run: <reason>; turn it off with monitor.layers.<layer>: false`. For `proc` without the marker the reason is `the guest firmware has no eBPF sensor (libkrunfw.activity-ebpf missing); update the runtime`.
- `monitor.config` event gains `layers: {net, fs, proc, exec, pty, console}` booleans.

- [ ] **Step 1: Write failing tests** (in `activity.rs` tests; tests never read host firmware — keep the `proc_sensor_available()` test seam, renamed `kernel_sensor_available()`, returning `false` under `cfg(test)`):
  - `layer_off_starts_no_collector` — for each of net/fs/console/pty/exec off: no events of that source, `monitor.config.layers.<x> == false`.
  - `proc_on_without_sensor_refuses_start` — default config → `Err` whose text contains `'proc'`, `libkrunfw.activity-ebpf` and `monitor.layers.proc: false`.
  - `proc_off_starts` — `layers.proc: false` → `Ok`, no `coverage.missing` for proc.
  - `console_recorded_without_pty` — `layers.pty: false`, console on → console chunks recorded.
  - `activity_status_lists_layers` (in `activity_cmd.rs` tests) — a log whose `monitor.config` has `proc: false` → status output shows `proc  off`.
  - Rewrite `host_policy_adds_required_sources_and_host_patterns` and `a_required_source_that_is_missing_fails_the_start` to the new semantics (policy cannot force a layer; `require` is ignored).
- [ ] **Step 2:** `cargo test -p nanosb-cli --lib supervisor::activity` → new tests fail.
- [ ] **Step 3: Implement.** Collectors start only when their layer is on; any on-layer failing returns `LayerUnavailable` and tears down what started. Remove `coverage.missing` emission for layers that are on (they now refuse) and keep it only for informational sources the design does not list as layers.
- [ ] **Step 4:** Full `cargo test -p nanosb-cli --lib` and `cargo test -p nanosb-host --lib` in parallel → PASS. Exercise locally: `nanosb run` with `monitor.layers.proc: false` on current firmware starts; with default refuses with the message above.
- [ ] **Step 5:** Commit `feat(monitor): start only the layers a sandbox turns on`.

### Task 3: Firmware overlay, marker and capability

**Files:**
- Create: `runtime/scripts/ci/enable-activity-ebpf.py`, `runtime/scripts/ci/check-activity-ebpf-config.py`
- Delete: `runtime/scripts/ci/enable-activity-audit.py`, `runtime/scripts/ci/check-activity-audit-config.py`
- Modify: `runtime/scripts/ci/write-netfilter-marker.sh`, `runtime/scripts/build-all.sh`, `scripts/dev/build-netfilter-firmware-macos.sh`, `.github/workflows/{deps-build,release,monitoring-linux}.yml` (overlay + `pahole`/`dwarves` install + cache key), `install-deps/install.sh`, `scripts/install.sh`, `scripts/sdk/build-runtime-bundle.sh`, `scripts/sdk/ensure-runtime.sh` + its 7 embeds
- Modify: `runtime/crates/runtime/src/firmware.rs`, `crates/protocol/src/hello.rs`, `src/supervisor/proto.rs`, `src/bin/nanosb_runtime.rs`, `runtime/crates/runtime/src/runtime/libkrun.rs` (`GUEST_SYSCTLS` unchanged; confirm `unprivileged_bpf_disabled=1`)

**Interfaces:**
- Produces: `runtime::firmware::EBPF_MARKER = "libkrunfw.activity-ebpf"`, `kernel_sensor_supported() -> bool`; capability string `kernel_sensor` (replaces `activity_audit`, same hello-version rule).
- Overlay option list: exactly design §4.5 (on: `SECURITY`, `BPF_LSM`, `CONFIG_LSM` with `bpf` appended, `BPF_JIT`, `BPF_JIT_ALWAYS_ON`, `PERF_EVENTS`, `UPROBES`, `UPROBE_EVENTS`, `BPF_EVENTS`, `TRACEPOINTS`, `FTRACE`, `FUNCTION_TRACER`, `DYNAMIC_FTRACE`, `DYNAMIC_FTRACE_WITH_DIRECT_CALLS` (arm64 also `DYNAMIC_FTRACE_WITH_CALL_OPS`), `DEBUG_INFO`, `DEBUG_INFO_DWARF_TOOLCHAIN_DEFAULT`, `DEBUG_INFO_BTF`, `SYSFS`; off: `AUDIT`, `AUDITSYSCALL`, `DEBUG_INFO_REDUCED`; kept off: `MODULES`, `KEXEC`, `DEVMEM`, `DEVPORT`, `PROC_KCORE`, `MAGIC_SYSRQ`, `DEBUG_FS`, `KPROBES`, aarch64 `COMPAT`, `RT_GROUP_SCHED`).

- [ ] **Step 1: Write failing tests**
  - Python: `runtime/scripts/ci/test_activity_ebpf.py` (run with `python3 -m unittest`): overlay on a copy of each of the five configs, then `check --configs` passes; a config missing `BPF_LSM` fails naming it; `--built` on a `.config` where `olddefconfig` dropped `BPF_LSM` (no `BPF_EVENTS`) fails naming both.
  - Rust `firmware.rs`: `ebpf_marker_detected`, `audit_marker_alone_is_not_supported` (keeps 100 % coverage).
  - `hello.rs`: `kernel_sensor_capability_only_on_1_1_0`.
- [ ] **Step 2:** Run them → fail.
- [ ] **Step 3: Implement**, then rebuild the aarch64 firmware on this Mac with `scripts/dev/build-netfilter-firmware-macos.sh` and the x86_64 firmware in CI; `--built` must pass for both; record the kernel image size before/after (BTF growth) for the report.
- [ ] **Step 4:** Tests PASS; `scripts/sdk/ensure-runtime.sh` diffed against all 7 embeds → identical; `coverage` job command from AGENTS.md → `firmware.rs` 100 %.
- [ ] **Step 5:** Commit `feat(firmware): eBPF sensor overlay replaces the audit overlay`.

### Task 4: Shared record ABI and host parser

**Files:**
- Create: `guest/crates/ksensor-common/` (`#![no_std]`, `repr(C)` records, no dependencies; path-depended on by the eBPF crate, the relay and `crates/monitor`)
- Create: `crates/monitor/src/ksensor.rs`; Delete: `crates/monitor/src/audit.rs`
- Modify: `crates/protocol/src/activity_relay.rs` (hello `v:2`; `Record` payload `[frame u64][record type u16][record bytes]`; keep `PORT`, `HEADER`, `MAX_PAYLOAD`, heartbeat; `AuditStatus` → `SensorStatus { lost: u64, ringbuf_bytes: u32, programs: u32 }`)
- Modify: `fuzz/` (`audit_records` → `ksensor_records`), `.github/workflows/monitor-fuzz.yml`

**Interfaces:**
- Produces in `ksensor-common`: `pub const ABI_VERSION: u16 = 1;` a common header `RecordHeader { kind: u16, flags: u16, pid: u32, tgid: u32, ppid: u32, uid: u32, euid: u32, ktime_ns: u64, result: i64 }` and one record struct per kind (`Exec`, `Exit`, `Fork`, `Connect`, `Bind`, `Accept`, `Priv`, `Tamper`, `FileChange`, `Ns`, `Memfd`, `Chroot`, `Reboot`), each with fixed-size byte arrays for strings and a `truncated` flag bit. Exact sizes: builder's call within `MAX_PAYLOAD` and the BPF stack limit (use per-CPU scratch maps for large records).
- Produces in `crates/monitor`: `pub struct KsensorParser` with `new(arch: Arch, relay_tgid: Option<u32>) -> Self` and `push(&mut self, record_type: u16, bytes: &[u8], out: &mut Vec<RawEvent>)`, emitting exactly the fields today's `AuditParser` emits (see the old `audit.rs` mapping) plus `denied` on `proc.tamper`. No `integrity: degraded` marking (design §4.3).

- [ ] **Step 1: Write failing tests** in `ksensor.rs`, one per event kind, built from struct bytes: `exec_record_becomes_proc_exec` (argv, cwd, exe, success), `failed_exec_is_recorded_with_exit`, `connect_record_has_family_ip_port_result`, `priv_gaining_root`, `tamper_denied_flag`, `file_change_kinds_map_to_fs_local_*`, `relay_own_records_dropped`, `truncated_record_is_rejected_not_panicking`, `unknown_kind_is_counted_not_dropped_silently` (emits `sensor.spoof`); protocol: `hello_v1_is_refused`, `heartbeat_carries_lost`.
- [ ] **Step 2:** `cargo test -p nanosb-monitor -p nanosb-protocol` → fail.
- [ ] **Step 3: Implement.** Parse with explicit little-endian field reads (no `transmute` of untrusted bytes).
- [ ] **Step 4:** Tests PASS; `(cd fuzz && cargo +nightly fuzz run ksensor_records -- -max_total_time=60)` and `relay_frames` → no crash.
- [ ] **Step 5:** Commit `feat(monitor): binary kernel-sensor records and host parser`.

### Task 5: eBPF programs and build integration

**Files:**
- Create: `guest/crates/ksensor-ebpf/` (`#![no_std]`, `aya-ebpf`, target `bpfel-unknown-none`), with one module per hook group: `exec.rs`, `net.rs`, `priv_.rs`, `tamper.rs`, `files.rs`, `misc.rs` (setns, memfd, chroot, pivot_root, reboot), `maps.rs`, `path.rs` (bounded dentry walk)
- Modify: `guest/crates/exec-agent/Cargo.toml` + `build.rs` (`aya-build` on `target_os = "linux"`; non-Linux host builds embed an empty object so `cargo test` works on macOS)
- Modify: every place that builds exec-agent: `.github/workflows/{ci,monitoring-linux,release,deps-build}.yml`, `scripts/guest-test.sh` (install nightly + `rust-src` + `bpf-linker`)

**Interfaces:**
- Consumes: `ksensor-common` records.
- Produces: program names (attach targets) exactly per design §4.2 table; maps `EVENTS` (`RingBuf`), `LOST` (`PerCpuArray<u64>`), `RELAY_TGID` (`Array<u32>`, 1 entry), `WATCHED` (`HashMap<u64 /*ino*/, u8>`), `SENSOR_IDS` (`HashMap<u32, u8>`: own prog/map/link ids for the tamper rules), `SCRATCH` (`PerCpuArray` for large records). Programs read results with `fexit` where design §2 parity needs one.
- The tamper decision is a pure function in `ksensor-common`: `fn bpf_cmd_allowed(cmd: u32, prog_type: u32, target_is_sensor: bool, caller_is_relay: bool) -> bool` so it is unit-tested on the host and called from the BPF program.

- [ ] **Step 1: Write failing tests** (host, in `ksensor-common`): `cgroup_device_prog_load_allowed`, `tracing_lsm_ext_perf_prog_load_denied`, `detach_or_get_fd_of_sensor_object_denied`, `relay_may_do_anything`, `unrelated_map_ops_allowed`.
- [ ] **Step 2:** `cargo test -p ksensor-common` → fail.
- [ ] **Step 3: Implement** the decision function and all programs. Every LSM program returns 0 except the tamper rules. `exe`/`cwd`/paths via `path.rs` bounded walk (depth constant, `truncated` flag).
- [ ] **Step 4:** Tests PASS; `cargo +nightly build` of the eBPF crate for `bpfel-unknown-none` succeeds; the guest agent builds for both musl targets with `RUSTFLAGS="-D warnings -C linker=rust-lld"`. (Verifier acceptance is proven live in Task 8.)
- [ ] **Step 5:** Commit `feat(guest): eBPF sensor programs`.

### Task 6: Relay loads the sensor; audit removed from the guest

**Files:**
- Modify: `guest/crates/exec-agent/src/monitor.rs` (load + attach via `aya`, fill `RELAY_TGID`, `SENSOR_IDS`, `WATCHED`; ring buffer → `Record` frames; heartbeat from `LOST`; `oom_score_adj = -1000`; ready byte only after every program attached — any attach failure sends `Error` and no ready byte, so init's 10 s wait expires and the host sees no sensor)
- Modify: `guest/crates/exec-agent/src/boot.rs` (disk mode: after root switch, send the new root dir fd to the relay over the inherited unix socket; wait for the relay's ack before starting the workload)
- Delete: `guest/crates/exec-agent/src/audit_rules.rs`; remove the audit netlink code and `finalize_after_root_switch`'s audit steps

**Interfaces:**
- Consumes: Task 5 object (embedded), Task 4 framing.
- Produces: `monitor::WATCHED_DIRS: [&str; 6] = ["/tmp", "/dev/shm", "/run", "/etc", "/root", "/usr/local/bin"]`; `fn resolve_watched(root: BorrowedFd) -> Vec<u64>`; the root-handoff message format (one `SCM_RIGHTS` fd, one ack byte).

- [ ] **Step 1: Write failing tests** (exec-agent `--lib`, Linux; run on macOS through `scripts/guest-test.sh`): `resolve_watched_skips_missing_dirs`, `resolve_watched_uses_given_root_not_process_root` (tempdir as root), `handoff_round_trip_passes_fd_and_acks`, `ringbuf_bytes_become_record_frames` (fake reader), `heartbeat_reports_lost_sum_over_cpus`.
- [ ] **Step 2:** `(cd guest/crates/exec-agent && cargo test --lib --bins)` → fail.
- [ ] **Step 3: Implement.**
- [ ] **Step 4:** Tests PASS; `grep -rn "audit" guest/crates/exec-agent/src` → only historical comments, none in code.
- [ ] **Step 5:** Commit `feat(guest): relay runs the eBPF sensor; audit removed`.

### Task 7: Host collector on the new sensor

**Files:**
- Modify: `src/supervisor/activity.rs` (`ProcCollector` uses `KsensorParser`, hello v2, `kernel_sensor_available()`), `src/supervisor/proto.rs`, `crates/monitor/src/lib.rs`, `crates/monitor/src/health.rs` (lost/gap from `SensorStatus`)

**Interfaces:**
- Consumes: Tasks 2, 4.

- [ ] **Step 1: Write failing tests:** `proc_collector_turns_records_into_events` (fake vsock peer sending v2 hello + records), `proc_collector_refuses_v1_hello` (records `sensor.spoof`, no events), `sensor_dead_on_disconnect`, `lost_from_heartbeat_becomes_sensor_lost`.
- [ ] **Step 2–4:** fail → implement → `cargo test -p nanosb-cli --lib` and `-p nanosb-monitor` in parallel PASS; clippy clean.
- [ ] **Step 5:** Commit `feat(monitor): host collector for the eBPF sensor`.

### Task 8: Live checks, local aarch64

**Files:**
- Modify: `runtime/scripts/ci/monitoring/{proc-e2e,evasion-e2e,hardening-e2e,toolchains-e2e,fs-e2e,spike-d-e2e,exec-throughput}.sh`
- Rename: `audit-overhead.sh` → `sensor-overhead.sh`
- Create: `runtime/scripts/ci/monitoring/parity-e2e.sh`, `runtime/scripts/ci/monitoring/ksensor-tamper-e2e.sh`, `runtime/scripts/ci/monitoring/layers-e2e.sh`
- Delete: `spike-b-audit.sh`, `spike-b-probe.sh` (history kept in the spike B report)

**What each new script proves** (each finishes in about a minute; split heavy ones):
- `parity-e2e.sh`: drives every audit-v1 syscall once successfully and once failing (a small static helper binary built in the script, as the evasion suite does) and asserts exactly one event per call with the right `op`, `success`, `exit`.
- `ksensor-tamper-e2e.sh` (guest root, Docker mode): `bpftool`-equivalent attempts (a static helper: prog/link/map get-fd-by-id + detach, load a `tp_btf` and an `freplace` program), `kill -9` and `ptrace` of the relay, `mount` / `move_mount` over `/sys/fs/bpf`, `umount` — each fails with `EPERM` and produces `proc.tamper` with `denied: true`; the sensor keeps reporting afterwards.
- `layers-e2e.sh`: six sandboxes, one layer off each → no events of that layer, `monitor.config` shows it; one sandbox on firmware without the marker → start refused with the Task 2 message.
- `proc-e2e.sh`: existing 13 checks plus the disk-mode first-action `/tmp` write (Review Focus 3).
- `evasion-e2e.sh`: flood → `sensor.lost` equals the kernel counter (Review Focus 4).
- `toolchains-e2e.sh`: Docker run + build still pass (Review Focus 1).

- [ ] **Step 1:** Build firmware (Task 3), libkrun (current pin), exec-agent aarch64, `nanosb`; codesign.
- [ ] **Step 2:** Run every script above on this Mac → all PASS (fix and repeat; record OPEN items with cause if any remain).
- [ ] **Step 3:** `sensor-overhead.sh` (9 runs) and `exec-throughput.sh` (11 runs) → ≤ 5 % and ≤ 3 %. Any hook over budget → stop and ask the user (Global Constraints).
- [ ] **Step 4:** Commit `test(monitor): live checks for the eBPF sensor and layers`.

### Task 9: Linux/KVM CI

**Files:** Modify `.github/workflows/monitoring-linux.yml` (nightly + `rust-src` + `bpf-linker` + `pahole`; new scripts as steps; remove the Spike B audit steps; cache keys include the new overlay scripts).

- [ ] **Step 1:** Push; watch the run in the background.
- [ ] **Step 2:** Every step PASS, including overhead and throughput gates. Fix and re-run until it does.
- [ ] **Step 3:** Commit any fixes as `fix(monitor): …` / `ci: …`.

### Task 10: Windows — fork build, network and file taps, kernel sensor

Spec: design §6A. Everything in `nanosanbox-win` and on the fork needs the user's go-ahead before it is pushed (both repos' AGENTS.md); ask once, with the list of branches and PRs, when this task starts.

**10a. Fork branch `nanosandbox-windows`.** Clone the fork (scratchpad), branch from `nanosandbox` (`318bec16`), apply the six patches from `nanosanbox-win/deps/libkrun-patches/` as commits (resolve conflicts against the fork commits, keeping both sides). Build `krun.dll` on the Windows test VM with `build-libkrun.ps1 -Repo <fork> -Commit <sha> -NoPatches` → boots, exec works (existing Windows smoke checks PASS).

**10b. Windows tap entry points (fork feature branch off `nanosandbox-windows`).** `krun_set_net_audit_socket(ctx_id: u32, socket: u64) -> i32` and `krun_set_fs_audit_socket(ctx_id: u32, socket: u64) -> i32`, `cfg(windows)`, sending the same KNA1/KFA1 datagrams with `send()` on the given connected socket; drop-on-full semantics identical to Unix (never block the device thread). Unit tests in the fork for the Windows send path where they can run; build on the VM.

**10c. `nanosanbox-win`.** `build-libkrun.ps1` default source → fork + pinned commit + `-NoPatches`; remove `deps/libkrun-patches/`; copy the eBPF overlay scripts (Task 3) into `deps/libkrunfw/`, add `pahole`; `nanosb-win-vmm` exposes `set_net_audit_socket` / `set_fs_audit_socket`. Its own tests and the VM boot checks PASS.

**10d. This repo.** `runtime/crates/libkrun-sys` (Windows decls) and the Windows driver attach the taps; `src/supervisor/activity.rs` `NetCollector` / `FsCollector` Windows receive path: create a connected loopback UDP pair, hand one end to the runtime, receive on the other with the existing decoders; gates become `cfg(any(unix, windows))`. Bump the `nanosb-win-*` git rev. Tests: `windows_tap_socket_pair_carries_a_kna1_datagram` and `..._kfa1_...` (run on Windows CI/VM), and the Unix tests unchanged.

**10e. Verification on the Windows test VM as the normal user** (`windows-vm-testing` skill): Windows ports of `net-tap-e2e` and `fs-e2e`; `--built` check on the 7.3 kernel; the CO-RE sensor object loads; `proc-e2e`, `parity-e2e`, `ksensor-tamper-e2e`, `layers-e2e`, overhead and throughput gates PASS. Record results for the report (Task 11).

### Task 11: Docs, web docs, report

**Files:**
- Modify: `docs/plans/2026-12-13-microvm-activity-monitoring-design.md` (§6 points to the eBPF design; audit text marked superseded), `docs/plans/2026-12-13-activity-monitoring-roadmap.md`, `docs/plans/2026-12-21-ebpf-kernel-sensor-design.md` (status: implemented), `docs/reports/2026-12-activity-monitoring-spike-{b,c}.md` (superseded note), `docs/runtime-capability-contract.md`, `docs/protocol/{protocol,conformance}.md`, `sdk/README.md`, `sdk/conformance/SPEC.md`, `README.md` (`monitor.layers` example), `runtime/README.md`, `AGENTS.md` (overlay section: eBPF overlay, marker, `pahole`; fuzz target list)
- Create: `docs/reports/2026-12-ebpf-kernel-sensor.md` (results per platform, overhead table vs the audit table, BTF size growth, every check PASS)
- Web docs: update PR nanosandboxai/nanosandboxai.github.io#29 — `content/docs/cli/configuration.md` (`monitor.layers`, `require` deprecated, policy defaults-only), the architecture page for the kernel sensor.

- [ ] **Step 1:** `grep -rn "activity-audit\|activity_audit\|AuditParser\|audit relay\|require: \[" --include='*.md' . | grep -v runtime/deps` → only superseded/history notes remain.
- [ ] **Step 2:** Commit `docs(monitor): eBPF kernel sensor and per-layer settings`; push the web-docs PR update.

### Task 12: Final verification

- [ ] Workspace checks from AGENTS.md (`cargo check …`, `cargo test` suites split in parallel, `cargo fmt --all --check`, `cargo clippy --workspace -- -D warnings`, guest agent tests and both musl builds, fuzz 60 s each, coverage gate).
- [ ] Local front door: `nanosb run` with default layers and with each layer off; supervised front door: `nanosb supervise --spec -` with a spec that has `monitor.layers` and one without. State the node-agent/shim impact (none required; field available).
- [ ] Every design §7 item PASS on Linux, macOS and Windows, or listed `OPEN` with cause. Report to the user.
