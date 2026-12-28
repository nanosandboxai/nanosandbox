# MicroVM activity monitoring — design

- **Status:** approved by the owner 2026-12-13; amended the same day after a security review (owner approved applying all fixes — see §13b)
- **Date:** 2026-12-13
- **Scope:** `nanosb` runtime (local CLI/TUI, cloud node agent, containerd shim)

## 1. Intent

Today nobody can say what a coding agent actually did inside its microVM. The
host keeps the raw console stream (`logs/console.log` plus a scrollback ring),
CPU/RSS of the VMM process and the git diff; interactive terminal sessions
live only in a 1 MiB replay ring inside the guest. Commands the agent spawns,
files it reads, hosts it talks to and privilege changes are invisible.

We want a **complete, trustworthy record of everything that happens in the
microVM**, written on the host, and a **detection layer** that evaluates that
record for suspicious and unexpected behaviour.

Two hard requirements from the owner:

1. **The agent must not be able to stop, alter or evade the capture.** Capture
   is not something the workload participates in.
2. **Secrets and other sensitive data must be filtered and never captured.**

## 2. Goals, non-goals, anti-goals

**Goals**

- G1. Record process, file, network, exec-channel and terminal activity for
  every sandbox as one ordered event log on the host.
- G2. The record's ground truth comes from places the guest cannot reach
  (host process, VMM, guest kernel), never from a process the agent can kill
  without it being noticed.
- G3. Any loss, gap or tampering of a capture source is itself recorded.
- G4. No capture source reads file contents or network payloads, and every
  secret the system can recognise — secrets the host injected or staged, and
  known token formats — is removed before persistence, by code structure that
  cannot be bypassed. This is a strong filter, not an absolute guarantee:
  terminal output is free text, and a secret the host never saw that matches
  no known format, or one deliberately transformed by the agent, cannot be
  recognised (§8.8). Scope: everything this feature writes **and** the
  supervisor's existing raw logs (§8.9).
- G5. Detection runs over the stored log (after the fact) and can also tail it
  live. It produces findings with the evidence events attached.
- G6. One contract for all three front doors (local, node agent, shim).
- G7. The record is portable: it can be scraped, pushed and archived in
  widely used standard formats (Prometheus, OpenTelemetry, OCSF) without
  custom adapters on the receiving side.

**Non-goals (this design)**

- Blocking or enforcement (egress policy, seccomp). This is record + detect.
  Epic 3's egress engine stays separate; it can later emit the same events.
- Decrypting TLS. Network capture is metadata only.
- Hypervisor memory introspection (libkrun has no API for it).
- Machine-learned anomaly models. Baselines are explicit learned profiles.

**Anti-goals (would make this a failure even if it "works")**

- A secret appearing anywhere under the activity directory.
- A monitor that slows interactive agent work noticeably or can stall the
  workload when the host is slow.
- A capture source that fails silently, so that an empty log looks "clean".

## 3. Current state (verified in the repo, 2026-12-13)

| Area | Today |
|---|---|
| Exec channel | vsock port 1024, bridged by libkrun to `<sandbox_dir>/exec.sock` (libkrun owns the listener). The TUI (`src/tui/terminal.rs` `connect_exec_pty`) and `nanosb exec` connect to that socket **directly**; only SDK/helper verbs go through the supervisor (`src/supervisor/proto.rs`), which is just another client. Nothing is logged. |
| Terminal | Interactive PTY bytes go guest → `exec.sock` → TUI, bypassing the supervisor; only a 1 MiB in-guest replay ring. In headless front doors the agent is the PID 1 workload and its output is the console stream, which the supervisor writes raw to `logs/console.log` (rotated). |
| Network | All traffic goes through a per-sandbox upstream `gvproxy` (has `-pcap` and `-log-file` flags, unused). No policy, no flow log. A gvproxy start failure is already a create error; TSI (which bypasses gvproxy) is used only when the gvproxy binary is absent or `network.enabled=false`. gvproxy's sockets live under `/tmp/nanosb-<id>-*.sock`. |
| Files | Rootfs, project clone and agent state are host directories served RW over virtiofs by libkrun's passthrough server (`src/devices/src/virtio/fs/{macos,linux}/passthrough.rs` in our fork). tmpfs and the Docker data disk are not visible to the host. |
| Guest kernel | libkrunfw 6.12.76, upstream submodule + config overlay. `AUDIT`, `SECURITY`, kprobes, ftrace, BTF, modules: off. `BPF_SYSCALL`, `CONNECTOR`/`PROC_EVENTS`, `FANOTIFY`, `SECCOMP_FILTER`: on. `DEVMEM`, `PROC_KCORE`, `MAGIC_SYSRQ`: on. |
| Guest privileges | Default interactive mode: exec-agent **and** agent both run as `developer`. Docker mode: exec-agent is root; agent is `developer` but root-equivalent through the Docker socket. No seccomp/caps/LSM. |
| Guest init | PID 1 is the libkrun init blob; it spawns the exec-agent (`KRUN_EXEC_AGENT`) and reaps but never restarts it. |
| Host state | `~/.nanosandbox/sandboxes/<name>/` (0700): `state.json`, `logs/`, `agent/`, `control.sock`, `exec.sock`. The VM subprocess runs under a deny-default Seatbelt/Landlock profile (`runtime/crates/runtime/src/runtime/sandbox.rs`), so every new socket, FIFO or fd it touches must be allowlisted there. |
| Secrets | Supervisor `SecretStore` (memory only), boot env file (`NANOSB_ENV_FILE`), `KRUN_SCRUB_ENV`, Docker registry auth. No general redaction helper exists. |

Unverified at runtime (must be checked in the spikes, §12): whether host-created
files without the ownership xattr (`/.nanosb_user.json`, `/agent/exec-agent`)
are writable by `developer` in the guest.

## 4. Approaches considered

| | Approach | Trade-off | Verdict |
|---|---|---|---|
| A | **Host-only capture**: gvproxy for network, virtiofs server for files, supervisor for exec + terminal | Cannot be seen or stopped by the guest, even by guest root. No process tree; blind to tmpfs and the Docker disk. | **Chosen (layer 1)** |
| B | **Sensor in the guest kernel we build**, relayed to the host over a dedicated channel | Full process view (exec with arguments, privilege changes, connects). Discoverable by the agent; a relay process can be killed by guest root, which must then show up as a gap. | **Chosen (layer 2)** |
| C | Guest-memory introspection from the VMM | Invisible and unkillable, but no libkrun support, breaks per kernel build, polling misses short-lived processes. | Rejected |
| D | Userspace agent in the guest (eBPF tooling such as Falco/Tetragon, or a ptrace/LD_PRELOAD shim) | Kernel lacks kprobes/BTF/tracepoints; a userspace shim is trivially bypassed and runs at the agent's privilege. | Rejected |

**Decision (owner): A + B, built in that order.** Host capture is the ground
truth. The kernel sensor adds process detail. Disagreement between the two is a
first-class detection signal (§9.3).

## 5. Threat model

The workload is untrusted (same stance as
`docs/architecture/terminal-transport-security.md`). The trust boundary is the
hypervisor.

| Guest privilege | Host sources (A) | Kernel sensor (B) |
|---|---|---|
| Agent is non-root (default mode after §6.6 hardening) | Cannot see or affect | Cannot stop, reconfigure or impersonate. Can discover that auditing is on. |
| Agent is guest root (Docker mode, `run_as_root`) | Cannot see or affect | **Not trustworthy after the first root-capable moment.** Guest root can read the relay's memory, take over the audit feed and replay a plausible stream, so layer B cannot be relied on to detect its own compromise. Every `proc.*` event recorded after a uid-0 transition by workload code (or for the whole run when the sandbox is configured with Docker or `run_as_root`) carries `integrity: "degraded"`. Detection then rests on the host sources and on host-vs-guest disagreement. |

Some S1 fields are **guest-asserted** even though the tap is on the host
(`exec.started{pid}`, `exec.exit{code}` are decoded from guest→host frames).
Every event therefore carries `origin: "host" | "guest"`, and rules must not
treat guest-origin fields as ground truth.

"Invisible" therefore means: host sources are fully invisible; the guest sensor
is not hidden (hiding would need kernel rootkit-style work) but gives the agent
no handle to control it. The agent prompt never mentions monitoring.

Out of scope: a malicious host user, VMM escape.

## 6. Architecture

```
 guest microVM                              host
 ┌───────────────────────────────┐          ┌───────────────────────────────────────┐
 │ agent + children (untrusted)  │          │ supervisor (per sandbox)              │
 │        │ syscalls             │          │                                       │
 │ kernel audit ── netlink ──► monitor relay ──vsock 1025──► S5 proc collector ─┐   │
 │        (rules locked)     (root, started by PID 1)                           │   │
 │                               │          │  S1 exec tap  (proto.rs) ─────────┤   │
 │ virtio-fs ─────────────────────── VMM: fs audit fd ──────► S4 fs collector ──┤   │
 │ virtio-net ────────────────────── gvproxy -pcap FIFO ────► S3 net collector ─┼─► Redactor ─► activity.jsonl
 │ vsock 1024 ── libkrun exec-raw.sock ──► exec proxy (exec.sock) ─► S1/S2 taps ┘   │      │
 └───────────────────────────────┘          │                      detection engine ◄─────┘─► findings.jsonl
                                            └───────────────────────────────────────┘
```

### 6.1 New crate `crates/monitor` (FFI-free, no TUI)

Owns: event schema, `Redactor`, log writer/reader, rule engine, baseline
profiles. The supervisor hosts the collectors and feeds it; the CLI/TUI read
through it. Kept separate from `crates/host` so SDKs and the cloud node agent
can depend on the schema without the supervisor.

### 6.2 S1 — exec-channel tap (host, supervisor exec proxy)

> **Status (2026-12-21):** implemented for unix hosts —
> `src/supervisor/exec_proxy.rs` (forwarding, tap-before-forward with a
> non-blocking send) and `src/supervisor/exec_tap.rs` (v1/v2 decoder that
> follows the in-band `hello`/`hello_ack` switch; `exec.request` with
> argv/cwd/env names, `exec.started`, `exec.exit`, `exec.fs`,
> `exec.session.*`, redacted PTY output, stdin counted only; exec env values
> seed the redactor). A dropped chunk stops decoding that connection and is
> reported as `sensor.lost{source: exec}`; forwarding continues. The latency
> gate is measured by `exec_proxy::tests::latency_gate` (release build):
> on macOS arm64 the proxy adds 13.5 µs at p99 (direct 10.4 µs, proxied
> 24.0 µs; gate 100 µs). Throughput gate (≤ 3 % loss), measured on Linux/KVM
> x86_64 in CI (`runtime/scripts/ci/monitoring/exec-throughput.sh`, run
> 50800903703, debug build): 256 MiB of exec output, 7 interleaved runs,
> unmonitored 91.3 MB/s vs monitored 101.9 MB/s median, so no measurable
> loss (the vsock path is the bottleneck; runner noise is about ±10 %), with
> every byte recorded and no decoder loss.

Because clients reach `exec.sock` directly today, the tap needs a new choke
point. **The supervisor becomes the owner of `exec.sock`**: libkrun's listener
moves to a private `exec-raw.sock` (0600, same directory), and the supervisor
accepts on `exec.sock` and forwards frames both ways unchanged. The path and
wire protocol that TUI, CLI, SDK, node agent and shim use do not change.

- The proxy decodes v1/v2 frame headers as they pass (no re-framing, no
  buffering beyond one frame) and emits: `exec.request` (command, argv, env
  **names only**, cwd, `workload_user`, session id), `exec.started` (guest
  pid), `exec.exit` (code, duration), `exec.fs` (FS_REQ op + path, never
  content), `exec.session.*`. Stdin is recorded as byte counts only.
- **Originator** comes from the unix peer credentials of the connecting
  process (pid → executable name), recorded as `client: {pid, exe}`; the
  supervisor's own SDK-verb connections are labelled `supervisor`.
- **Latency gate:** the proxy must not regress the epic #288 numbers. The
  existing harness (`tui::latency_test`) gets a proxied variant; the budget is
  ≤ 100 µs added p99 per keystroke round-trip and no throughput loss > 3 %.
  If the gate cannot be met, the fallback is a tap inside the fork's vsock
  unix bridge (moves S1/S2 to phase 3).
- If the supervisor is not running, `exec.sock` does not exist; that is
  already the case for a dead sandbox.

- **Hot path:** the proxy forwards bytes first and never redacts inline. A
  copy goes into a bounded in-memory tee consumed by a separate thread that
  owns the decoder and the `StreamRedactor`. The rule is "raw data never
  leaves the supervisor's memory", not "the queue never holds raw data". When
  the tee is full, capture drops (counted), forwarding never waits.
- **Frame cap:** frame lengths announced by the guest are capped (the
  protocol's own maximum); an oversized frame is forwarded untouched but
  recorded only as `exec.frame_oversize{len}`.
- **Originator is best-effort:** macOS peer credentials give the uid only;
  the pid needs `LOCAL_PEERPID` and can be reused. Record it as a hint, never
  as evidence.

### 6.3 S2 — terminal and console tap (host)

- **Interactive sessions:** PTY **output** frames seen by the exec proxy are
  recorded through the streaming redactor into `pty-<session>.log` (timing +
  bytes) with an index event `pty.chunk` in the main log. PTY **input** is
  recorded as byte counts and timing only — a human may paste a key or type a
  password, and visible input is echoed in output anyway.
- **Headless runs (agent is the PID 1 workload):** the console stream the
  supervisor already reads is additionally fed through the same redactor into
  `pty-console.log`. This is what gives cloud/shim runs terminal capture.
- Both are controlled by `monitor.pty`. **Default by front door:** on for the
  local CLI/TUI; **off** for specs handed to `nanosb supervise` by the node
  agent or shim unless the spec or host policy turns it on (§10).
- Terminal logs are written only through `PtyLogWriter` (§8.2) and are
  size-capped per session; reaching the cap writes a `pty.truncated` marker.

### 6.4 S3 — network flows (host)

> **Amended 2026-12-19:** gvproxy's `-pcap` failed its gates
> ([spike A](../reports/2026-12-activity-monitoring-spike-a.md)). The source is
> the frame tap in our libkrun fork described at the end of this section, with
> batched records. Events, coverage states and name attribution are unchanged;
> the FIFO paragraphs below are superseded.

Start gvproxy with `-pcap <fifo>`; the supervisor reads the FIFO, parses
packets in memory and keeps only metadata. Raw packets are never written to
disk.

Events:

- `net.dns` — query name, type, answer addresses.
- `net.flow.open` / `net.flow.close` — protocol, src port, dst ip:port,
  resolved name (from prior DNS), TLS SNI, bytes tx/rx, duration.
- `net.http` (plaintext only) — method, host, path; query values scrubbed;
  no headers, no body.
- `net.listen` — inbound connections via published ports.

Coverage states:

- **Networking enabled, gvproxy running:** covered.
- **gvproxy binary absent (TSI fallback):** `coverage.missing{source: net}`;
  with `require: [net]`, creation fails.
- **`network.enabled=false`:** today libkrun still gives the guest outbound
  sockets in this case, because with no network device its implicit vsock
  enables socket passthrough (TSI). So "disabled" is **not** "no network".
  The runtime must configure vsock explicitly with passthrough off when
  networking is disabled, and a test must prove the guest has no egress. Only
  then is the state `coverage.not_applicable{net}`; until that lands it is
  `coverage.missing{net}`.

Name attribution is hardened, because the guest chooses its resolver:

- A flow is labelled with a DNS name only when the answer came from the
  gvproxy gateway resolver; `name_source: gateway | sni | none` is recorded.
- DNS traffic to any other resolver is recorded as `net.dns.foreign` and its
  answers never label flows.
- Stated limits: DNS-over-HTTPS/TLS hides queries; encrypted ClientHello and
  QUIC hide the server name. Those flows are recorded by address only.
- Traffic that never leaves the guest (loopback, container-to-container on a
  Docker bridge) is visible only to the kernel sensor.

gvproxy runs unconfined today (plain child process, sockets in `/tmp`). The
FIFO is created 0600 in the sandbox directory and handed to gvproxy by path
at launch; nothing else may open it. Whether `-pcap` blocks forwarding when
the reader is slow, and whether full-payload capture fits the CPU budget, are
**hard gates** in spike A.

gvproxy is the unforked upstream `containers/gvisor-tap-vsock` submodule; the
only fork the project owns is libkrun. If the pcap path fails its gates, the
fallback is therefore **a frame tap in our libkrun fork**, not a gvproxy
change: every guest Ethernet frame passes through libkrun's virtio-net device
on its way to gvproxy, so the fork can copy the first bytes of each frame
(headers plus enough for DNS and the TLS ClientHello) to a datagram socket
for the supervisor — same mechanism, same process and same trust position as
the virtiofs audit in §6.5, and gvproxy stays untouched. Patching or forking
gvproxy is the last resort and needs an owner decision.

### 6.5 S4 — file activity (VMM, libkrun fork)

Instrument the passthrough virtiofs server in `nanosandboxai/libkrun`
(`nanosandbox` branch). FUSE requests carry the calling guest pid/uid/gid in
their header, so each record is attributed without trusting the guest
userspace.

- New API: `krun_set_fs_audit_fd(ctx, fd)`. When set, the server writes one
  compact record per `open`, `create`, `mkdir`, `unlink`, `rmdir`, `rename`,
  `symlink`, `link`, `setattr` (mode/owner/size changes) and `release`
  (with a `written` flag and byte count). No `lookup`/`getattr`/`read`/`write`
  per-call records.
- Records: share tag, guest-relative path, op, flags, pid, uid, gid, result.
- Transport is a datagram socketpair (`SOCK_DGRAM`/`SEQPACKET`), one record
  per datagram, so concurrent fs worker threads cannot interleave partial
  records (pipe writes above `PIPE_BUF` — 512 bytes on macOS — can tear).
  Sends are non-blocking; on a full buffer the server increments a drop
  counter reported in the next record (`lost: n`). The guest is never stalled.
- The id in the FUSE header is the calling **thread** id, not the process id,
  and is 0 for kernel writeback/release. Records carry it as `tid`; the
  collector maps it to a process using thread-creation events from the kernel
  sensor when available and otherwise leaves `pid` unset.
- The supervisor passes the fd through `internal-boot-vm` and turns records
  into `fs.*` events with the share mapped to its guest mount point.

Coverage: rootfs, project, agent state, `/agent`. Not covered: tmpfs and the
Docker data disk — those come from the kernel sensor (§6.7).

**Implementation (2026-12-21).**
- Fork (branch `feat/audit-relay`): `krun_set_fs_audit_fd` and `src/devices/src/virtio/fs/audit.rs`, hooked in `AugmentFs`.
  - Paths come from a `(parent, name)` map fed by lookup, readdirplus and create-type replies. It follows renames and is capped at 1M inodes.
  - Read-write and read-only shares are both recorded; virtual inodes are not.
- Host: parser `nanosb_monitor::fsaudit` and `FsCollector` in `src/supervisor/activity.rs`.
  - Share tags map to guest paths: `/dev/root` is `/`, `mount<N>` the virtiofs mounts, extra mounts their own tag.
  - Read-only opens of non-sensitive paths are counted in `sensor.stop{source: fs}` rather than stored.
- Runtime: `NANOSB_FS_AUDIT_SOCKET`, connected before confinement.
- The fork branch was merged into `nanosandbox` and pinned (`318bec16`), so the file tap is on for every Unix build; the `fs-audit` feature is a no-op.
- Live check `fs-e2e.sh`, which also answers spike C. Fuzz target `fs_records`.

Follows the mandatory fork procedure in `AGENTS.md` (check fork for newer
work, bump `LIBKRUN_SHA`, record in `runtime/scripts/patches/README.md`,
re-verify on Linux/KVM).

### 6.6 Prerequisite hardening (needed before layer B means anything)

1. **Resident root exec-agent in every mode.** Today's default interactive
   mode runs the exec-agent as the workload at the agent's uid. Change it to
   the resident pattern already used for Docker mode: init spawns the
   exec-agent as root. **Effective uids must not change for any client:**
   today, outside Docker mode, every exec (TUI, `nanosb exec`, SDK) ends up as
   `developer` only because the exec-agent itself is `developer`. To preserve
   that, when a sandbox has a workload user and Docker is off, the exec-agent
   treats an unset `workload_user` as *true* (told so by a root-owned boot
   flag from the host, not by the client). Docker mode keeps today's semantics
   (SDK exec is root unless it asks for the workload user). No wire-format
   change; document the rule in `docs/protocol/exec-channel.md`.
   The hardening ships **unconditionally** — also with monitoring disabled —
   so there is one boot topology to test. It is called out in release notes
   and needs the node-agent and shim compatibility check from `AGENTS.md`.
2. **Read-only binaries.** Serve the exec-agent/relay binary from a read-only
   virtiofs share so the workload cannot replace it. The boot env file keeps
   its existing handling.
3. **`/.nanosb_user.json` integrity.** Verify the suspected ownership problem;
   if real, write it with root ownership (xattr) or move it to the read-only
   share.
4. **Remove the stale "Full sudo access" line** from
   `sandbox/crates/sandbox/src/deploy/skills_gen.rs` and fix the stale
   statements in `runtime/docs/zero-image-customization-security.md`.
   **Status (2026-12-21), items 1-3:**
   - Item 1: in next mode (every supervised sandbox) init already starts the agent as root before it drops the workload's uid. An exec request that omits `workload_user` now runs as the workload user when the sandbox has one and Docker is off. The agent decides from its own startup state (the user file and `NANOSB_DOCKER`), never from the client, so clients' effective uids are unchanged.
   - Item 2: the binary moved to its own read-only share `agent-bin` at `/.nanosb-bin`. `/agent` stays writable for the boot env file, which init unlinks.
   - Item 3: the agent reads `/.nanosb_user.json` once at start. Init (fork branch `feat/audit-relay`) chowns it to 0:0, mode 0444, before the workload exists.
   - TSI off when networking is disabled: the runtime disables libkrun's implicit vsock device (`krun_disable_implicit_vsock`), so a sandbox without networking has no TSI egress either. The exec channel and the audit relay run on an explicit vsock device without TSI. Capture records `coverage.not_applicable{source: net}` instead of "egress not proven off".
   - Verified by `runtime/scripts/ci/monitoring/spike-d-e2e.sh`.
5. **Kernel attack-surface trim** in the same overlay as §6.7: turn off
   `DEVMEM`, `PROC_KCORE`, `MAGIC_SYSRQ` unless a spike shows something needs
   them.

6. **Shrink the non-root kernel attack surface.** A non-root kernel bug turns
   the agent into guest root, which voids layer B (§5). Init sets, before the
   workload starts: `kernel.unprivileged_bpf_disabled=1`,
   `kernel.perf_event_paranoid=3`, `vm.unprivileged_userfaultfd=0`,
   `kernel.dmesg_restrict=1`, `kernel.io_uring_disabled=2` (see §6.7). The
   overlay also turns off `DEBUG_FS` and `DEVPORT`, and on aarch64 `COMPAT`
   (32-bit syscalls bypass 64-bit audit tables). Each is a pass criterion in
   spike B (nothing the supported agents or Docker need may break).
   **Implemented (2026-12-21)** without an init change: the runtime passes
   the sysctls as `sysctl.*` kernel parameters, which the kernel applies at
   boot before init runs (`GUEST_SYSCTLS`, both boot paths), plus
   `kernel.kptr_restrict=2` (spike B found kernel pointers exposed). Checked
   on Linux/KVM by `runtime/scripts/ci/monitoring/hardening-e2e.sh` (values in
   force, not in any environment, Node.js workload unaffected). The kernel
   config trims (`DEBUG_FS`, `DEVPORT`, `COMPAT`, items 5) need the plan 5
   overlay and are **OPEN**.

### 6.7 S5 — guest kernel sensor

> **Superseded** by `2026-12-21-ebpf-kernel-sensor-design.md` §4.5: the audit
> overlay, `check-activity-audit-config.py`, the `libkrunfw.activity-audit`
> marker, `activity_audit_supported()` and the `activity_audit` capability are
> replaced by `enable-activity-ebpf.py`, `check-activity-ebpf-config.py`, the
> `libkrunfw.activity-ebpf` marker, `runtime::firmware::kernel_sensor_supported()`
> and the `kernel_sensor` capability. The audit text below is kept as history.

**Mechanism: the Linux audit subsystem**, compiled into our kernel. It needs no
kprobes/BTF, has a stable record format, and supports an *immutable* mode in
which rules cannot be changed until reboot — even by root.

- **Kernel:** new overlay script `runtime/scripts/ci/enable-activity-audit.py`
  (`CONFIG_AUDIT=y`, `CONFIG_AUDITSYSCALL=y`, plus the trims in §6.6.5),
  check script `check-activity-audit-config.py`, and marker
  `libkrunfw.activity-audit` written by the same marker mechanism as the
  Docker netfilter overlay. `runtime::firmware` gains
  `activity_audit_supported()`. Wired into `build-all.sh`, both workflows and
  the CI cache key exactly like the netfilter overlay. **Status (2026-12-21):** the overlay, its check
  script, the marker and `runtime::firmware::activity_audit_supported()` are
  implemented; the monitoring workflow builds its test kernel with them.
  Wired into `build-all.sh`, the release and deps workflows, the installers
  and the runtime bundle. Spike B question 7 passed on x86_64: every live
  check, Docker included, runs on the trimmed kernel. **OPEN:** the aarch64
  kernel (`COMPAT` off) still needs a boot check on Apple Silicon.
- **Relay:** new subcommand `exec-agent monitor <port>` (same binary, already
  cross-compiled and staged). Spawned as root by init **before** the workload
  via a new init hook `KRUN_MONITOR=<path>:<port>`. Init does **not** respawn
  it (see "Relay death is terminal" below). It:
  1. registers as the audit daemon on the audit netlink socket;
  2. loads the rule set (below), sets the backlog limit, failure mode
     (`printk`, never `panic`) and **`backlog_wait_time=0`** — the kernel
     default makes syscalls sleep up to 60 s when the backlog is full, and it
     cannot be changed once rules are locked;
  3. sets audit to immutable;
  4. dials out to the host on a dedicated vsock port (1025,
     `krun_add_vsock_port2(listen=false)` → `<sandbox_dir>/monitor.sock`,
     allowlisted in the VM confinement profile) and **authenticates** with a
     per-boot random nonce. Init receives the nonce from the host and passes
     it to the relay on an **inherited pipe fd** — never in the environment,
     never in a file, never on the kernel cmdline (today's env-file loader
     exports every pair into PID 1's environment, which the workload
     inherits). The nonce is **one-shot**: the host accepts exactly one
     authenticated connection per boot. Other connections are closed;
     `sensor.spoof` is rate-limited and coalesced so a guest cannot flood the
     log by dialling the port;
  5. forwards raw audit records in numbered frames, plus a heartbeat every 2 s
     carrying kernel audit status (`lost`, `backlog`).
  It never parses or filters — parsing happens on the host. Against a
  **non-root** agent this is sound: it cannot touch the relay or the audit
  socket. Against guest root it is not: audit serials are plain text, so a
  hijacked feed can be renumbered (§5). The relay runs with
  `oom_score_adj=-1000`.
- **Rule set v1** (syscall-exit rules; architecture-specific tables for
  aarch64 and x86_64):
  - process: `execve`, `execveat`, `exit_group`
  - network: `connect`, `bind`, `accept4`, `sendto`/`sendmsg` on unconnected
    sockets
  - privilege: `setuid`/`setgid` family, `capset`, `unshare`, `setns`, `prctl`
    (selected options)
  - tamper-relevant: `ptrace`, `process_vm_writev`, `kill`/`tgkill` targeting
    the relay or PID 1, `mount`/`umount2`, `pivot_root`, `chroot`, `bpf`,
    `perf_event_open`, `memfd_create`, `io_uring_setup`, `reboot`
  - files off virtiofs: write-opens and `unlink`/`rename` under `/tmp`,
    `/dev/shm`, `/run`, `/var/lib/docker` (exact filter form is left to the
    builder after the volume spike)
- **Host side:** the supervisor's proc collector reassembles audit records by
  serial into `proc.exec` (pid, ppid, uid/euid, exe, argv, cwd), `proc.exit`,
  `proc.connect`, `proc.priv`, `proc.tamper`, `fs.local.*`.
- **Relay death is terminal.** Init does not respawn the relay and the host
  never re-authenticates a second stream. If the stream ends or heartbeats
  stop while the VM is running and not paused, the host records
  `sensor.dead{source: proc}` as a high-severity finding; layer B stays off
  until the next boot and the host sources continue. (A non-root agent cannot
  cause this; if it happens, something had root.)
- **io_uring and 32-bit syscalls.** Operations issued through io_uring and
  AArch32 syscalls do not hit 64-bit syscall-exit rules. v1 closes both by
  configuration (`kernel.io_uring_disabled=2`, `COMPAT=n`, §6.6.6). If spike
  B shows io_uring must stay available, the relay also loads rules on the
  kernel's io_uring exit filter list.
- **Additional rules found in review:** `sendmmsg`, plain `accept`,
  open of `/dev/mem`, `/dev/kmem`, `/dev/port` and `/proc/*/mem`, and thread
  creation (`clone`/`clone3` with `CLONE_THREAD`) for the virtiofs
  thread-to-process mapping.
- **Containers:** each `proc.*` event carries the task's cgroup path so
  processes inside in-guest Docker containers are attributable.
- **Kernel-console fallback:** when no audit daemon is registered the kernel
  prints audit records to the kernel log. If spike (b) shows these lines can
  be separated from workload output, the supervisor diverts them through the
  redactor into the activity log (they contain raw argv and must **never**
  reach `logs/console.log`). If they cannot be separated, the fallback is
  switched off by keeping audit messages off the console log level. Spike B
  also evaluates this kernel→console path as an **independent cross-check**
  on the relay stream, since it involves no guest userspace.
- **Implementation (2026-12-21).**
  - Relay: `exec-agent monitor` (`guest/crates/exec-agent/src/{monitor,audit_rules}.rs`).
    *(Superseded: `audit_rules.rs` and the audit relay were removed; the
    relay now runs the eBPF sensor, see `2026-12-21-ebpf-kernel-sensor-design.md` §4.)*
  - Wire format: `nanosb_protocol::activity_relay`; the syscall tables shared with the host live there too.
  - Host parser: `nanosb_monitor::audit`. Collector: `ProcCollector` in `src/supervisor/activity.rs`.
  - Runtime: `NANOSB_MONITOR_SOCKET` makes the VM process bridge vsock 1025 and set `KRUN_MONITOR`.
  - Init hook: `spawn_monitor_relay` on the fork branch `feat/audit-relay`.
  - Capability `activity_audit`.
  - Fuzz targets: `audit_records`, `relay_frames`.
  - eBPF sensor (in progress, design `2026-12-21-ebpf-kernel-sensor-design.md`):
    record ABI `guest/crates/ksensor-common`, host parser
    `nanosb_monitor::ksensor`, hello v2 and records in
    `docs/protocol/activity-relay.md`, fuzz target `ksensor_records`.

  **Deviations, decided while building:**
  - **No nonce.** Init starts the relay first and waits (at most 10 s) until the relay is accepted by the host and has locked audit. Only then does init start the exec agent or the workload. The host accepts exactly one connection per boot, so no guest process can be first on the port. A per-boot nonce adds nothing over this ordering, and it would need a host→init secret channel that does not exist.
  - **Rules left out of v1 for cost.** `exit_group` and `clone` are omitted (spike B: the bulk of the overhead).
  - **`sendto` / `sendmsg` left out.** "Unconnected sockets only" needs a filter on `dest_addr`, which audit cannot express. Unconnected UDP is recorded by the network tap.
  - **`kill` / `tgkill` / `tkill`** become `proc.tamper` only when the target is PID 1 or the relay.
  - **Directory watches apply to file-changing syscalls only.** A watch on every syscall is evaluated at every syscall exit, which made reads and writes pay for it.
  - **Disk mode.** The relay starts in the boot disk's root, so it loads only the syscall rules. `exec-agent boot` adds the watches and locks audit after switching into the image's root and before the workload exists.
  - **`fs.local.*`** come from directory watches on `/tmp`, `/dev/shm`, `/run`, `/etc`, `/root` and `/usr/local/bin`. The last three are there because `nanosb run` boots images from a disk-image rootfs, whose writes the virtiofs file tap cannot see; persistence and credential targets must still be recorded.
- **Without the marker** (older firmware): the runtime boots without layer B
  and emits `coverage.missing{source: proc}`; `monitor.require: [proc]` makes
  that a create-time error.

> **Superseded** by `2026-12-21-ebpf-kernel-sensor-design.md`: the audit relay is replaced by an eBPF sensor, `monitor.require` is ignored, and a layer that is on but cannot run refuses the start (turn it off with `monitor.layers.<layer>: false`). Console recording follows `layers.console`, not `pty`.

### 6.8 Sensor integrity (G3)

Every source reports health into the log:

- `sensor.start` / `sensor.stop` per source, with versions.
- `sensor.heartbeat` state is tracked in memory; only transitions are logged:
  `sensor.gap` (heartbeat missed > 6 s, or frame sequence jump),
  `sensor.lost` (kernel or fs-audit drop counters increased),
  `sensor.restart` (a **host** collector was restarted by the supervisor; the
  guest relay is never restarted).
- `coverage.missing` at boot for any source that cannot run.

- `sensor.dead` — a source ended for good (see §6.7).
- `monitor.config` — written at boot: the effective monitor configuration and
  where each value came from (default, sandbox spec, host policy).
- `redactor.rekey` — the supervisor restarted and redaction tags changed.
- **Pause awareness:** heartbeat and gap timers stop while the VM is paused
  (`SIGSTOP`) and are re-based after the host wakes from sleep, so a paused
  sandbox or a closed laptop lid does not raise `sensor.gap`.
  The tracker is `nanosb_monitor::Health` (monotonic clock, explicit
  `pause`/`resume`, gap open/closed transitions, frame-sequence jumps).
  No host source sends heartbeats yet; it is wired when the guest audit relay
  (plan 5) lands.

## 7. Event log

- **Location:** `<sandbox_dir>/activity/` (0700): `activity.jsonl` (+ rotated
  `activity.<n>.jsonl.zst`), `pty-<session>.log`, `findings.jsonl`,
  `profile.json`.
- **Format:** NDJSON, one event per line, schema versioned:

```json
{"v":1,"seq":4812,"ts":"2026-12-13T10:22:31.482Z","src":"proc","kind":"proc.exec",
 "pid":733,"ppid":701,"uid":501,"exe":"/usr/bin/curl",
 "argv":["curl","-H","Authorization: Bearer [REDACTED:bearer:9f2c1a7e]","https://api.example.com/v1"],
 "cwd":"/home/developer/app","prev":"b1946ac9…"}
```

- `seq` is assigned by the single host writer; `ts` is the host clock (guest
  timestamps are kept as `gts` where a source provides one).
- `prev` is the SHA-256 of the previous line. On its own this detects
  accidental corruption and edits or deletions **in the middle** of the log;
  it does not detect tail truncation or a full rewrite. To cover those, the
  writer keeps a head anchor `{epoch, last_seq, last_hash}` that is also
  copied into `state.json`, into every rotation record and into every export
  batch/manifest; `nanosb activity verify` checks the log against the anchors
  it can find. A clean shutdown ends with `sensor.stop`. Someone with the host
  user's rights who rewrites the log **and** every anchor is out of scope
  (§5); exported copies are the defence for that case.
- Every event carries `ep`, a random per-writer-open epoch id, so sequence
  numbers are unambiguous across supervisor restarts and reused sandbox names.
- Exactly one process writes the activity directory (lock file). Exporters
  and CLI tools only read it.
- **Retention (default):** 256 MiB per sandbox **for the whole activity
  directory including terminal logs**, oldest rotated files dropped first;
  removed with the sandbox unless `monitor.keep: true`. Dropping a segment
  writes `log.retention{through_seq, last_hash}`.
- **Evidence cannot be flooded out.** A non-root agent can generate events
  cheaply (a loop of trivial commands), so:
  - high-value events — `sensor.*`, `coverage.*`, `proc.tamper`, `proc.priv`,
    `detect.*`, `monitor.config`, `redaction.error`, `log.retention`,
    `export.dropped` — are also appended to `critical.jsonl`, which retention
    never deletes (own 32 MiB cap);
  - each finding stores a copy of its evidence events in `findings.jsonl`;
  - every source has a rate limit; events above it are counted, not stored,
    and reported as `sensor.lost{reason: "rate"}` — itself a detection signal.
- **Backpressure:** collectors feed a bounded channel; when it fills,
  low-value events (`pty.chunk`, `fs.open` read-only) are dropped first, and a
  reserved share of the queue is kept for the high-value kinds above so they
  are the last to be dropped. Drops are counted in `sensor.lost{source:
  host}`. The workload is never blocked.
- **Strings are untrusted.** File names, arguments and DNS names are chosen by
  the guest. `nanosb activity show` and the TUI never emit raw control
  characters from event fields; terminal-log replay requires an explicit
  `--raw`. Exported strings are documented as untrusted input for downstream
  tools.
- **Protocol** (implemented 2026-12-21: `activity` / `activity_stream`, gated by
  `activity_host`, Rust client `activity` / `activity_follow`): additive verbs `Activity` (range read) and `ActivityStream`
  (tail) in `crates/protocol`, so the node agent and SDKs can ship the log.
  Documented in `docs/protocol/protocol.md`.
- **TUI** (implemented 2026-12-21): `/activity [n]` shows the focused
  sandbox's last n events (sanitised) and the detector's findings against
  the agent's baseline. The sandbox sidebar shows a `⚑N` badge per panel
  (count of live findings in `findings.jsonl`, red for high/critical, amber
  for medium), refreshed with the sidebar every ~2 s off the event loop.

## 8. Secret and sensitive-data filtering (hard requirement)

**Principle: collect the fact, not the content.** Then scrub what remains
before it touches disk.

### 8.1 Never collected (structural)

- File contents (any source), including exec-channel `FS_REQ` payloads.
- Network payloads, HTTP headers and bodies, raw packets.
- Environment variable **values** (names only).
- Exec stdin bytes and PTY input bytes (counts only).
- Guest memory.

### 8.2 One choke point

The log writer accepts only `Redacted<Event>`, a type that can only be
produced by `Redactor::apply`. There is no other way to write to the activity
directory from the crate's public API: terminal bytes go through
`PtyLogWriter`, which accepts only `Redacted<Vec<u8>>`, and findings go
through the same event writer. Collectors hand raw events to the redactor in
memory; raw events are never serialized, logged via `tracing`, or sent over
the protocol.

### 8.3 Redaction layers (applied to every string field and PTY stream)

1. **Known secrets (exact match).** The host already knows what it injected:
   `SecretStore` values, boot env file values, provider credentials, Docker
   registry auth, and spec env values whose names look sensitive
   (`*KEY*`, `*TOKEN*`, `*SECRET*`, `*PASSWORD*`, `*CREDENTIAL*`, …). The set
   is also seeded from: the environment of every exec request; credential
   values in config files the host stages into the guest (agent settings,
   `.npmrc`, `.netrc`, git credentials); and agent login state the host can
   read in the mounted state directories (OAuth tokens obtained inside the
   VM), re-read when those files change. Each value is matched in plain,
   base64 (all three alignments, so `base64("user:" + token)` is caught),
   URL-encoded (as real encoders produce it, hex case-insensitive), hex and
   JSON-escaped form. The set updates when secrets are added at runtime.
   Values that are file paths or URLs, and names ending in `_FILE`, `_PATH`,
   `_DIR`, `_SOCK`, `_URL`, are **not** added (they would erase the paths
   detection needs); env-derived values are never applied to path fields.
   After a supervisor restart the set must be rebuilt before terminal capture
   resumes; until then terminal capture is paused and that is logged.
2. **Known formats.** Provider key prefixes (Anthropic, OpenAI, GitHub, AWS,
   Google, Slack, Stripe, …), JWTs, PEM private-key blocks,
   `Authorization:`/`Cookie:` header values, URL userinfo
   (`https://user:pass@`), and **all URL query-string values** (names kept).
3. **Sensitive argument positions.** The value after flags such as
   `--password`, `--token`, `-p` for known tools, and `key=value` pairs whose
   key looks sensitive.
4. **User patterns.** Host policy patterns apply everywhere. Patterns from a
   sandbox spec (`monitor.redact.extra_patterns`) apply to terminal output
   only and are rejected if they match the empty string or ordinary text (a
   probe corpus) — otherwise a repository could blind the log with `.+`.

Text in the input that merely looks like a placeholder is ordinary text: it
is scanned like anything else and neutralised so it cannot pass for a real
placeholder or forge a tag.

Replacement is `[REDACTED:<kind>:<tag>]`, where `tag` is the first 8 hex
digits of an HMAC of the value under a per-sandbox random key held only in
supervisor memory. The same secret gets the same tag (so detection can tell
"the same token was sent to two hosts") but cannot be reversed or compared
across sandboxes.

> **Seeding status (2026-12-21):** known secrets are seeded from the sandbox
> environment and from files staged for it under `config/` and `state/`
> (agent config and login state, e.g. OAuth tokens and API keys):
> `crates/monitor/src/seed.rs`. Only values under sensitive-looking names are
> taken; symlinks are not followed; depth, file count and file size are
> bounded. Seeding runs at every supervisor start, so a restart re-seeds.
> Secrets passed only in exec requests are not seeded yet (that needs the exec
> proxy).

### 8.4 Streaming correctness

Terminal output arrives in arbitrary chunks and is full of control sequences.
The streaming redactor:

- matches over everything it is still holding and releases only up to a point
  where no match can still start or grow (line or whitespace boundary, never
  inside a match);
- treats only cursor/colour sequences (CSI) as invisible. **Payload-carrying
  sequences are text**: window titles, hyperlinks and other OSC/DCS/APC/PM
  strings are redacted like any other text, and clipboard sequences (OSC 52)
  have their payload dropped;
- additionally matches known secrets on a normalised view (`\r\n` → `\n`,
  whitespace and box-drawing characters removed, cursor moves ignored), so a
  secret that a full-screen agent wraps across lines is still caught;
- is bounded against abuse: an unterminated control sequence longer than
  4 KiB is treated as plain text, and private-key suppression without an
  `END` line stops after 16 KiB and records `pty.redaction_overrun` — so one
  printed line can neither blind the recording nor grow memory.

### 8.5 Paths are kept

`fs.open /home/developer/.ssh/id_ed25519` is recorded — that access is exactly
the signal detection needs. Only the path is kept, never the content.

### 8.6 Fail closed

If redaction of an event errors or times out, the event is replaced by a
`redaction.error{kind, src}` stub with no payload fields.

### 8.7 Proof

- **Canary test (CI, VM-free + ignored live variant):** inject distinctive
  canary secrets through every path (env, secret store, argv, PTY output, URL,
  file content, HTTP body) and assert that no byte sequence of any canary (or
  its encodings) exists anywhere under `activity/`.
- Property tests for chunk-boundary splitting.
- `nanosb activity scan <sandbox>`: re-runs the pattern layers over a stored
  log as an audit tool.

### 8.8 Known limit (stated honestly)

Terminal output is free text. It will contain whatever the agent prints:
source code, diffs, `cat` output. Two consequences:

- A secret that the host never injected, matches no known format, and is
  printed to the terminal cannot be recognized.
- "No file contents" (§8.1) is a guarantee about the fs/exec/network sources.
  It cannot hold for a terminal recording. The canary suite therefore asserts:
  *known-secret and known-format canaries never appear anywhere; a file-content
  canary never appears outside `pty-*.log`*.

- An agent that wants to hide a secret from the redactor can transform it
  (reverse, split, re-encode). That is exfiltration behaviour for detection to
  flag; redaction cannot be expected to catch it.

Mitigations: `monitor.pty: false` disables terminal capture entirely (and is
the default for the cloud front doors); extra patterns can be added; terminal
logs are never exported unless enabled. All other sources are metadata-only
and have no such exposure beyond argv.

### 8.9 Existing raw logs

The supervisor already writes workload output unredacted to
`logs/console.log`, `logs/console.jsonl` and `logs/{stdout,stderr,pty,system}.log`.
All of them pass through the same redactor (known-secret and known-format
layers) from plan 2 on — the earlier decision O2 named only `console.log`.
The host tracing log must never receive raw events or exec arguments.

> **Status (2026-12-21):** implemented. The supervisor's output readers pass
> every chunk through a `StreamRedactor` seeded with the sandbox's secrets
> before writing `console.log`, `console.jsonl` and `{stdout,stderr}.log`,
> whether or not activity monitoring is enabled. The redactor holds back at
> least 256 bytes until more output arrives or the stream ends, so a follower
> of `console.log` sees the tail at exit. The live attach stream and the
> in-memory scrollback stay raw: they reach only the sandbox owner and never
> touch disk.

## 9. Detection

> **Status (2026-12-21):** the single-event **signature** rules and the
> **consistency / capture-health** rules below are implemented in
> `crates/monitor/src/detect.rs`, run offline over the stored log via
> `nanosb activity detect`, and are unit-tested per rule. The **sequence**
> rules (§9.2: credential read then send, encode then send to a new
> destination, upload-heavy flow to a new destination) and the **baseline**
> (§9.4: `nanosb activity learn`, profiles in `~/.nanosandbox/monitor/profiles/`,
> `baseline.first_seen` findings) are implemented too. Until the kernel sensor
> (plan 5) provides process lineage, sequences correlate by a 120 s time window
> within the run, and each such finding says so. Live in-supervisor detection
> runs too (2026-12-21): the activity writer hands every stored line to a
> detector thread without blocking (overflow is reported as
> `sensor.lost{source: "detect"}`); each finding is appended to
> `findings.jsonl` (0600) with copies of its evidence events and recorded as a
> `detect.finding` event. At most 50 findings per rule are stored per run; the
> rest are counted in a final `{"suppressed": {...}}` line, so one repeated
> trigger cannot flood `critical.jsonl`. Events still queued when the log closes
> reach `findings.jsonl` only.

Runs in `crates/monitor`, over the stored log (`nanosb activity detect`) and
live inside the supervisor on the same event stream. Output: `findings.jsonl`
plus a `detect.finding` event (rule id, severity, summary, evidence `seq`s).

### 9.1 Signature rules (single event)

Shipped defaults in YAML embedded in the binary; user overrides in
`~/.nanosandbox/monitor/rules.yml`. Examples:

- Reads of credential stores: `~/.ssh/*`, `~/.aws/*`, `.env*`, agent auth
  state from a process that is not the agent binary itself.
- Persistence/supply-chain writes: shell rc files, `.git/hooks/*`,
  `.github/workflows/*`, package-manager config, cron.
- Recon/exfil tooling: `nc`, `nmap`, `socat`, tunnelling clients;
  download-and-execute pipes.
- Network: cloud metadata address, connection to a raw IP with no preceding
  DNS answer, paste/tunnel/file-drop domains, unusual ports.
- Privilege/tamper: any `proc.tamper` (ptrace, mount, bpf, `/dev/mem`, signals
  to relay/PID 1), uid 0 transitions, setuid bit set on a file.

### 9.2 Sequence rules (correlated over a process subtree and time window)

- Sensitive-file read followed by outbound connection from the same subtree.
- Upload-heavy flow (tx ≫ rx) to a destination not seen before.
- Archive/encode tool (`tar`, `zip`, `base64`, `openssl`) on the project
  followed by a new outbound flow.

### 9.3 Consistency rules (host vs guest — tamper detection)

- Host network flow with no matching guest `proc.connect`.
- virtiofs op from a pid with no `proc.exec` lineage.
- Exec-channel `exec.started` with no matching guest `proc.exec`.
- Any `sensor.gap`, `sensor.lost`, `sensor.restart`, `coverage.missing`.

### 9.4 Baseline ("unexpected" behaviour)

A profile per agent type: set of executables, destination domains, written
path prefixes, listening ports. `nanosb activity learn` builds/extends the
profile from chosen runs; afterwards anything outside it raises a low-severity
`baseline.first_seen` finding. No statistical model in v1.

### 9.5 Rule and baseline hygiene (from the security review)

- **Local-network reach:** connections to the host gateway, private address
  ranges and link-local addresses are a default signature rule — a sandbox
  reaching into the user's LAN is lateral movement.
- **Baselines are host-level** (`~/.nanosandbox/monitor/profiles/`), not
  stored in the sandbox directory, and only updated by an explicit
  `nanosb activity learn` on runs the operator chose. "Not the agent binary"
  conditions are expressed on the process lineage, since the agent is often
  just `node`.
- **Consistency rules start at low severity** and are tuned on real runs
  before being raised (thread ids, pre-sensor processes and kernel writeback
  cause benign mismatches).
- **Acceptance = an evasion suite.** Detection ships with scripted attempts
  that must each produce the expected finding: kill/stop the relay, flood
  events, io_uring and 32-bit syscalls, user namespaces, direct-IP and foreign
  DNS, secret read then upload, fake private-key banner, secret in a window
  title, `sandbox.yml` trying to weaken monitoring.
  `runtime/scripts/ci/monitoring/evasion-e2e.sh` runs on Linux/KVM in CI
  the attempts whose sensors exist: direct IP, foreign DNS, credential read
  then upload (each must be found offline and live), fake private-key
  banner and window-title token (must be redacted), 32-bit binaries, and an
  event flood (every call recorded or counted as kernel ring-buffer loss).
  The kernel-sensor cases (relay kill refused, io_uring, user namespaces,
  impersonating the relay) are in `proc-e2e.sh`, tampering with the eBPF
  sensor in `ksensor-tamper-e2e.sh` (design 2026-12-21). The former
  "`--no-monitor` refused by a host policy" case is gone: policies are
  defaults only (design 2026-12-21 §5.3); `layers-e2e.sh` checks that old
  policies still load.

## 10. User-facing surface

All additive; identical for local, node agent and shim.

> **Status (2026-12-21):** the host policy floor (`crates/monitor/src/policy.rs`,
> enforced in the supervisor's capture start for every front door) and
> `--no-monitor` on `run`/`apply` are implemented. The `activity_host` /
> `activity_audit` capabilities are not advertised yet.

**Who may weaken monitoring.** `sandbox.yml` and specs are not trusted to
lower it — the file usually lives in the repository the agent edits. A
**host policy** (`~/.nanosandbox/monitor/policy.yml`, also settable by the
node agent/shim) defines a floor: `enabled`, `pty`, `require`, minimum
`max_size_bytes`, host redaction patterns. A sandbox spec can only tighten
within it; an attempt to go below the floor is refused at create time. The
effective configuration and its origin are logged (`monitor.config`). With no
policy file, the local default floor allows a user to opt a sandbox out
(`enabled: false`, `--no-monitor`), and that run is recorded in the host log
and metrics as unmonitored.

**Old runtimes fail open.** A runtime that predates this feature ignores an
unknown `monitor` field. The runtime therefore advertises capabilities
`activity_host` / `activity_audit`; a consumer that needs `monitor.require`
honoured must check for them.

**People are told; the agent is not.** The agent prompt never mentions
monitoring, but users are informed: the docs, the first-run notice and the
cloud terms state what is recorded, where it is stored, for how long and how
to turn terminal recording off.

**`sandbox.yml` / `SandboxSpec` (`monitor` object):**

```yaml
monitor:
  enabled: true          # default true
  pty: true              # record terminal output (default: true locally, false via node agent/shim)
  require: []            # sources that must be available: [net, fs, proc]
  keep: false            # keep the log after sandbox removal
  max_size_bytes: 268435456   # 256 MiB; minimum 16777216
  redact:
    extra_patterns: []   # terminal output only; cannot match everything
```

**CLI:** `nanosb activity <sandbox>` with `show` (filters: `--kind`, `--pid`,
`--since`, `--follow`, `--json`), `findings`, `detect`, `learn`, `verify`,
`scan`, `export`. `nanosb monitor serve|status` for portable export (§10A).
Global `--no-monitor` on `run`/`apply`.

**TUI (last phase):** findings count per sandbox in the sidebar and an
`/activity` command opening a scrollable event/finding view; Rust tests in
`src/tui/tests.rs` as `AGENTS.md` requires.

**Docs to move with the change:** root `README.md` (CLI, `sandbox.yml`),
`docs/protocol/{protocol,sandbox-spec}.md` + `sandbox-spec.schema.json`,
`docs/protocol/exec-channel.md` (resident agent in all modes),
`docs/runtime-capability-contract.md` (new capabilities `activity_host`,
`activity_audit`), a new `docs/architecture/activity-monitoring.md` (threat
model + redaction guarantees), `runtime/scripts/patches/README.md`,
`AGENTS.md` (new overlay/marker, new source-of-truth rows), and the web docs
(`cli/commands.md`, `cli/configuration.md`, new architecture page). Versioning:
MINOR bump.

## 10A. Portable export

Targets chosen by the owner: **Grafana/Prometheus**, **SIEM**, **cloud
storage**. Research summary (2026-12): Prometheus/OpenMetrics carries numbers
only, so it cannot hold the events themselves; OpenTelemetry (OTLP) is the
most widely accepted push transport for logs and metrics and its log data
model is stable; OCSF is the vendor-neutral schema for security events
(process, file, network activity, findings). Comparable tools (Falco,
Tetragon) export JSON lines and rely on forwarders. The design therefore uses
**OCSF for content, OTLP and files for transport, Prometheus for numbers**.

### 10A.1 Principles

1. **Export reads only the redacted log.** Exporters are consumers of
   `activity/*.jsonl` and `findings.jsonl` through the `crates/monitor`
   reader. They have no access to raw events, so no sink can receive what the
   log does not contain.
2. **Capture never depends on export.** A slow, failing or misconfigured sink
   cannot block or drop capture; it only makes that sink lag.
3. **Destinations are host/operator configuration, never sandbox
   configuration.** `sandbox.yml` often comes from the project repository,
   which the agent can edit. Letting it choose where the record is sent would
   be an exfiltration and evasion path. A sandbox spec may add labels and may
   opt terminal recordings out; it cannot set or change sinks.
4. **The internal schema stays ours; OCSF is a mapping.** Field names in the
   internal schema are chosen so each event maps to one OCSF class without
   loss. The mapping is versioned and tested.

### 10A.2 Where it runs: `nanosb monitor serve`

A host-level exporter process, separate from the per-sandbox supervisors:

- discovers sandboxes under `~/.nanosandbox/sandboxes/*/activity/`, tails
  each log, and keeps a **cursor per sink per sandbox** under
  `~/.nanosandbox/monitor/cursors/` (epoch + last exported `seq`). The
  exporter never writes inside a sandbox's activity directory;
- serves the Prometheus endpoint and runs the push/upload sinks;
- can be started by the user, by a service unit, or by the cloud node agent;
  one instance per host (pid/lock file under `~/.nanosandbox/monitor/`);
- crash-safe: on restart it resumes from the cursors. Delivery is
  **at-least-once**; every exported record carries sandbox id + `seq` so
  receivers can de-duplicate (`metadata.uid = <sandbox id>:<epoch>:<seq>`).
- lives in its own crate/feature so the OTLP and object-store client
  dependencies are not linked into the supervisor path.

The supervisor keeps its own in-process counters for the metrics that must
exist even when the exporter is down; the exporter derives the rest from the
log.

### 10A.3 Configuration

`~/.nanosandbox/monitor/export.yml` (0600), overridable with
`NANOSB_MONITOR_EXPORT`:

```yaml
labels: { env: dev }                 # added to every exported record
prometheus:
  listen: 127.0.0.1:9477             # loopback by default
otlp:
  endpoint: https://otel.example.com:4318
  protocol: http/protobuf            # or grpc
  signals: [logs, metrics]
  headers_from_env: { Authorization: NANOSB_OTLP_AUTH }
ocsf_file:
  dir: /var/log/nanosandbox/ocsf     # JSON lines, rotated
object_store:
  url: s3://my-bucket/nanosandbox    # or gs://bucket/prefix, az://container/prefix
  region: eu-central-1               # s3 only
  account: mystorageaccount          # az only
  endpoint: null                     # S3-compatible stores (R2, MinIO) and emulators
  insecure: false                    # plaintext http to a non-loopback endpoint
  poll_secs: 30
include_pty: false
```

Credentials are **never written in the file**: OTLP headers come from named
environment variables, object-store access uses the standard cloud credential
chain. They live only in the exporter process on the host and are never
visible to any guest. All sinks are off until configured.

### 10A.4 Sink 1 — Prometheus / Grafana

> **Status (2026-12-21):** implemented as one-shot renderers/senders in
> `crates/monitor-export/src/sinks.rs` (`nanosb monitor metrics`, `export-file`,
> `otlp`). A long-running `monitor serve` /metrics HTTP listener and the OTLP
> metrics signal are not yet wired; `serve` currently runs the archive sink.

- `GET /metrics` in OpenMetrics text format, loopback by default; a bearer
  token is required for non-loopback binds. The endpoint checks the `Host`
  header (a web page must not be able to read it through DNS rebinding).
- Metrics (all prefixed `nanosb_`):

| Metric | Type | Labels |
|---|---|---|
| `activity_events_total` | counter | sandbox, agent, source, kind |
| `findings_total` | counter | sandbox, agent, severity, rule |
| `sensor_up` | gauge | sandbox, source |
| `sensor_gaps_total`, `sensor_lost_events_total`, `sensor_restarts_total` | counter | sandbox, source |
| `redactions_total` | counter | sandbox, layer |
| `process_exec_total` | counter | sandbox, agent |
| `net_flows_total`, `net_bytes_total` | counter | sandbox, direction |
| `net_destinations` | gauge | sandbox (distinct destinations seen) |
| `fs_ops_total` | counter | sandbox, op |
| `export_lag_events`, `export_errors_total` | gauge / counter | sandbox, sink |
| `activity_log_bytes` | gauge | sandbox |

- **Cardinality rule:** labels are limited to sandbox, agent type, source,
  kind, op, severity, rule id, sink. Never pid, path, command, domain or IP —
  those belong in events, not metrics.
- For event browsing in Grafana, the OTLP sink sends logs to a collector that
  feeds Loki (or any log store Grafana reads). A starter dashboard JSON and
  example alert rules (sensor gap, high-severity finding) ship under
  `examples/monitoring/`.
- The existing `Metrics` verb's hardcoded `net_rx`/`net_tx = 0` is replaced by
  the real counters from the network collector.

### 10A.5 Sink 2 — OTLP push (SIEM and everything a collector reaches)

- OTLP/HTTP (protobuf) by default, gRPC optional. Signals: **logs** (events
  and findings) and **metrics** (same set as 10A.4, for push-only setups).
- Each event is one OTLP LogRecord:
  - `Timestamp` = host `ts`; `ObservedTimestamp` = export time;
  - `SeverityNumber` from finding severity (events default to INFO);
  - `EventName` = internal kind (e.g. `proc.exec`);
  - `Body` = the **OCSF object** for the event;
  - attributes: `nanosb.seq`, `nanosb.source`, OCSF `class_uid`;
  - resource: `service.name=nanosandbox`, `nanosb.sandbox.id`,
    `nanosb.sandbox.name`, `nanosb.agent.type`, `host.name`, configured
    labels.
- TLS with certificate verification is required for non-loopback endpoints;
  plaintext needs an explicit `insecure: true`.
- Batching, gzip, retry with exponential backoff and jitter. No separate
  on-disk queue: the activity log is the buffer and the cursor advances only
  on acknowledged batches.
- SIEMs are reached either directly (those with OTLP intake) or through the
  user's OTel Collector, which fans out to Splunk, Elastic, Sentinel, Datadog
  and others. No per-vendor sink is built in v1.

### 10A.6 Sink 3 — OCSF JSON-lines file

- One OCSF object per line, written to a configured directory with size-based
  rotation. For environments where the host may not open outbound
  connections: any shipper (OTel filelog, Fluent Bit, Vector, a SIEM
  forwarder) tails it.
- Also available ad hoc: `nanosb activity export <sandbox> --format ocsf|otlp-json|native [--since …]` writes to stdout or a file.

### 10A.7 Sink 4 — cloud object storage (archive)

Amended 2026-12-19 (owner approved): native Azure and Google backends, and the
original log segments are archived next to the OCSF copy.

- **Backends:** AWS S3 and S3-compatible stores (`s3://`), Google Cloud
  Storage (`gs://`) and Azure Blob Storage (`az://`), each with its native
  API and its own credentials. Credentials come from the exporter's
  environment or the cloud's workload identity, never from `export.yml`; a URL
  carrying user info or a query string (SAS token) is rejected.
- **Unit of upload:** one **closed (rotated) log segment**. Its objects share
  the stem `<first-seq>-<last-seq>-<id>`: zero-padded seqs, and the first 16
  hex digits of the segment's SHA-256. The content id makes retries idempotent
  and keeps a re-created sandbox of the same name from overwriting older
  objects.

  | Object | Content |
  |---|---|
  | `native/sandbox=<name>/<stem>.jsonl.zst` | the redacted segment, byte for byte |
  | `ocsf/class=<uid>/date=YYYY-MM-DD/sandbox=<name>/<stem>.jsonl.zst` | OCSF JSON lines, split by class and day for lake tools |
  | `manifest/sandbox=<name>/<stem>.json` | hashes, seq range, chain ends, object list |

- **Order:** native, OCSF, manifest last. A manifest therefore means the
  segment is complete; objects without one are an interrupted upload.
- **Verification runs on the native copy.** The hash chain covers the original
  lines, so the OCSF copy cannot be checked against it. `nanosb monitor
  verify-archive <sandbox>` downloads the manifests and native segments, and
  checks every SHA-256, the chain inside each segment and the chain between
  segments. The OCSF objects are checked against their SHA-256 in the manifest.
- **What verification does not prove:** someone who can overwrite the bucket
  can rewrite segments and manifests together. Use write-only credentials and
  the store's versioning or object lock to cover that.
- **A damaged segment is still archived**, marked `chain_ok: false`: evidence
  of tampering must not be the thing that stops the archive. A segment in
  which no line is readable is skipped, counted in `monitor status`, and shows
  up as a gap before the next segment.
- **Sandbox removal:** the active file is uploaded with `--include-active`
  once the sandbox has stopped. Calling it automatically before the directory
  is deleted belongs to the plan that wires capture into the supervisor. The
  active file may later grow and be uploaded again under a new stem;
  verification accepts such overlaps and receivers de-duplicate by
  `metadata.uid`.
- Parquet output is a later option, not v1.

### 10A.8 OCSF mapping (v1)

The OCSF version is pinned to **1.10.0** in `crates/monitor-export`. The class
ids and required attributes were checked against the published schema on
2026-12-19, and tests check every mapped event against a copy of them.

| Internal kind | OCSF class |
|---|---|
| `proc.exec`, `proc.exit`, `exec.started`, `exec.exit` | Process Activity (1007): Launch / Terminate |
| `proc.priv`, `proc.tamper` | Process Activity (1007) with the relevant activity, plus unmapped detail |
| `fs.*`, `fs.local.*`, `exec.fs` | File System Activity (1001) |
| `net.flow.*`, `net.listen`, `proc.connect` | Network Activity (4001) |
| `net.http` | HTTP Activity (4002) |
| `net.dns` | DNS Activity (4003) |
| `exec.request`, `exec.session.*` | API Activity (6003) |
| `detect.finding` | Detection Finding (2004), with evidence event references |
| `sensor.start`, `sensor.stop`, `sensor.restart` | Application Lifecycle (6002): Start / Stop / Restart |
| everything else (`sensor.gap`, `coverage.*`, `redaction.error`, `pty.*`, …) | Base Event (0) |

Fields with no OCSF home go into `unmapped`. `metadata.product` identifies
nanosandbox and its version; `metadata.uid` = `<sandbox id>:<epoch>:<seq>`.
Redaction placeholders are exported unchanged.

### 10A.9 Terminal recordings

`pty-*.log` files are **not exported by default** (large, free text, the one
place residual sensitive content can exist — §8.8). `include_pty: true` adds
them to the object-store sink only; they are never sent as OTLP logs.

### 10A.10 Retention interplay and failure behaviour

- Local rotation does not delete a segment a configured sink has not yet
  exported, until the per-sandbox size cap is reached. When the cap forces
  deletion of unexported data, the **supervisor** (the only writer) records
  `export.dropped{sink, from_seq, to_seq}` after reading the cursors, and
  `export_errors_total` increases.
- Sink failures are logged in the host tracing log, surfaced as metrics, and
  shown by `nanosb monitor status` (per sink: last success, lag, last error).

### 10A.11 Detection-rule portability (later)

Importing Sigma rules is out of v1 scope: mapping Linux audit fields onto
Sigma's generic log sources needs its own translation layer. The rule engine's
field names follow the OCSF mapping so that a Sigma pipeline can be added
without changing stored data.

## 10B. Layering, tracing and the ML feature model

Added 2026-12-19. The record is meant to be read per layer, followed as a
timeline, and turned into training data. This section fixes the shape of all
three so the capture work is built toward them.

### 10B.1 The categorization axes (already on every event)

Each event is tagged on dimensions you group and filter by. They exist in the
schema today; no event carries fewer.

| Axis | Field | Values | Purpose |
|---|---|---|---|
| Layer / sensor | `src` | `exec, pty, net, fs, proc, sensor, detect, host` | "what happened at each layer" |
| Trust | `origin` | `host` \| `guest` | host-observed vs guest-asserted; guest is `integrity: degraded` under root |
| Event type | `kind` | the 47 kinds | fine-grained class |
| Standard class | OCSF `class_uid` / `category_uid` | Process / File / Network / DNS / HTTP / Finding / Lifecycle / Base | cross-tool, column-friendly |
| Timeline | `seq`, `ts`, `gts`, `ep` | monotonic seq, host + guest clock, per-boot epoch | strict, tamper-evident order |
| Identity | `metadata.uid` = `sandbox:ep:seq` | unique | joins and dedup |

A *run* is one boot of one sandbox, identified by `ep`. Its first event is
`monitor.config`, the run header.

### 10B.2 Agent and run attribution

`monitor.config` carries the run header so every run (and every event through
its `ep`) is attributable to an agent and a configuration:

- `run_id` = `<sandbox>:<ep>`, `agent` (derived from the image repo name, e.g.
  `opencode`), `image`, `front_door` (`local` / `supervised`), `user`, and the
  sandbox `labels` (operators put `model`, `env`, team, etc. there). Model and
  agent version are recorded when the spec supplies them as labels; threading a
  first-class `model` field from `sandbox.yml` into the runtime spec is a
  follow-up (it must stay compatible across the three front doors, §"Runtime
  compatibility").

### 10B.3 Tracing: timeline now, causal graph later

Today the log is a strict **timeline** per run: ordered `seq`, host and guest
clocks, hash-chained. That already answers "what happened, in what order, at
which layer".

It is not yet a **causal graph**. Linking "agent turn -> command -> child
process -> file write -> outbound flow" into one unit needs the process sensor
(plan 5) for pid/ppid lineage, plus a correlation step that:

- assigns a process-subtree id from `proc.exec` lineage;
- links `net.*` and `fs.*` events to the owning process by pid + time window;
- surfaces this through OCSF's existing `actor.process` / `process.parent_process`
  fields, so downstream tools get the graph for free.

Network flows already have 5-tuple identity and gateway/SNI name attribution;
an explicit `flow_id` is added with the collector when the process link lands.

### 10B.4 ML feature model

The OCSF archive (§10A.7) is the training substrate: stable schema, one object
per class per day, globally unique ids, JSON lines now and Parquet later.
`nanosb monitor features` compiles it into **one flat row per run**
(`crates/monitor-export/src/features.rs`):

- **Attribution:** run_id, agent, image, front_door, labels, duration,
  `clean_exit`, workload exit code.
- **Volume:** total events and counts per `src` and per `kind`.
- **Network:** flow and listen counts, distinct destination ips / ports / DNS
  names, DNS queries, foreign-resolver and NXDOMAIN counts, HTTP requests,
  refused / reset / unanswered flows, bytes tx/rx and their ratio, flow counts
  per destination **scope**, and booleans for reaching cloud-metadata,
  link-local and private-network addresses.
- **Process / terminal:** exec, priv and tamper counts; pty bytes and
  truncation (these stay near zero until plans 3 and 5 land).
- **Capture health:** which sources are `coverage.missing`, lost-event and
  redaction-error counts, and a `degraded` flag — a row from a blind or
  degraded run must never be trained as "clean".
- **Existing signal:** findings count, max severity, baseline-first-seen count.

Labels and forecasting:

- **Weak label.** `features.rs` emits a transparent, additive `suspect_score`
  with a `reasons` list and a `weak_label` of `normal` / `uncertain` /
  `suspicious`. It is a labelling aid, not a verdict, and a run missing proc/fs
  coverage is `uncertain`, never `normal`. Strong labels come from tagging whole
  runs.
- **Classification** trains on the per-run vectors above.
- **Forecasting / anomaly** uses the per-run event sequence directly: `seq`
  gives order, `ts` deltas give timing, so next-event prediction and sequence
  anomaly both apply without extra plumbing.

The feature set and the weak-label weights are deliberately simple; they are
tuned against real labelled runs before being trusted, and the rule engine
(§9), not this scorer, remains the thing that raises findings.

## 11. Performance and failure behaviour

- Budgets (to confirm in spikes): ≤ 5 % wall-clock overhead on a build/test
  workload with layer B on; ≤ 50 ms added to boot; host collectors ≤ 5 % of
  one core at steady state.
- No capture path may block the guest: fs-audit pipe and audit failure mode
  both drop-and-count.
- A crashed host collector is restarted by the supervisor and logged as
  `sensor.restart`; the sandbox keeps running unless that source is in
  `monitor.require`.

- **Parsers handle hostile input.** The pcap, audit-record, fs-audit and
  exec-frame parsers run in the supervisor on bytes the guest controls. Each
  has hard caps (record size, reassembly state, tracked flows) and a fuzz
  target that runs in CI. Implemented for the parsers that exist (2026-12-21): `fuzz/`
  (cargo-fuzz) targets `net_datagram`, `exec_v2_decoder`, `exec_tap` (the
  tap compiled from its own source) and `redact_stream`, run 60 s each by
  `.github/workflows/monitor-fuzz.yml`; the audit-record and fs-audit parsers
  get theirs with plans 3 and 5.

## 12. Delivery phases

Each phase is shippable and ends with tests and docs.

| Phase | Content | Touches |
|---|---|---|
| 0. Spikes (throwaway) | (a) gvproxy `-pcap` into a FIFO, parse flows; (b) audit-enabled kernel: boot, size, overhead, immutable mode, console fallback, rule volume; (c) FUSE header pid on macOS + Linux virtiofs; (d) ownership of host-created files in the guest. | none kept |
| 1. Core + redaction | `crates/monitor`: schema, redactor, writer with hash chain, reader, canary tests. `monitor` config in spec/`sandbox.yml`. | new crate, protocol, sandbox config |
| 2. Host capture I | S1 exec tap, S2 terminal tap, S3 network flows, sensor health, `nanosb activity show/verify/scan`. | supervisor, gvproxy launch, CLI |
| 3. Host capture II | S4 virtiofs audit in the libkrun fork + collector. | libkrun fork, runtime FFI |
| 4. Hardening | §6.6 (resident root exec-agent everywhere, read-only binaries, user-file integrity, stale-doc fixes). | init hooks, deploy, exec-agent, docs |
| 5. Kernel sensor | Audit overlay + marker + firmware gate, `KRUN_MONITOR` init hook, relay subcommand, proc collector. | libkrunfw overlay, fork init, exec-agent, supervisor |
| 6. Detection | Rule engine, default rules, consistency rules, baseline learn, `findings`/`detect`/`learn`. | `crates/monitor`, CLI |
| 7. Surfaces | Protocol verbs for cloud/SDK, TUI view, web docs. | protocol, TUI, docs repo |
| 8. Portable export | OCSF mapping + tests, `nanosb monitor serve/status`, `activity export`, Prometheus endpoint, OTLP push, OCSF file sink, object-store archive, example dashboard. Can start as soon as phase 2 has events; the mapping grows with phases 3–6. | `crates/monitor`, CLI, `examples/monitoring/`, docs |

## 13. Owner decisions on the open questions (decided 2026-12-13: both as proposed)

- **O1. Terminal recording default** *(amended by §13b.1: off by default for
  the node agent and shim)*. Recording terminal output (redacted for
  secrets) puts project source and anything the agent prints on disk in the
  sandbox directory. Proposed: **on by default**, `monitor.pty: false` to turn
  off — it is the richest evidence of what the agent did. Alternative: off by
  default, metadata-only capture unless enabled.
- **O2. Existing `logs/console.log`.** It is written raw today and can already
  contain secrets a workload prints. Proposed: **also pass it through the
  redactor** (known-secret and known-format layers) as part of phase 2 — a
  behaviour change for `nanosb logs`. Alternative: leave it untouched and out
  of scope.

## 13a. Decisions made by the author (approved with the design)

1. Monitoring is **on by default**, opt-out per sandbox.
2. Kernel sensor = Linux **audit** with immutable rules (not eBPF).
3. Relay is a **subcommand of the existing exec-agent**, started once by init,
   rather than code inside PID 1.
4. File capture is done **in the virtiofs server** (fork change), not with a
   host file watcher.
5. Network capture reads gvproxy's pcap stream **in memory, metadata only**.
6. PTY **output** recorded (redacted); PTY **input** counts only.
7. Default exec-agent mode changes to **resident root in all modes**.
8. Log stays **on the host in the sandbox directory**, 256 MiB cap, deleted
   with the sandbox by default; hash-chained.
9. Redaction tags are per-sandbox HMAC prefixes.
10. Baseline is a learned explicit profile; no ML.
11. S1/S2 are tapped by a **supervisor exec proxy** that takes over
    `exec.sock` (latency-gated), not by a fork change.
12. Hardening (§6.6) ships **unconditionally** and preserves effective uids.
13. Relay authenticates with a **one-shot per-boot nonce**; under guest root
    the process stream is marked degraded rather than trusted (§5, §13b).
14. Export runs in a **separate host-level process** (`nanosb monitor
    serve`), configured only on the host; sandboxes cannot set destinations.
15. **OCSF** is the export schema; OTLP log body carries the OCSF object; no
    per-vendor SIEM sinks in v1; delivery is at-least-once.
16. Object storage has **native S3, Google Cloud Storage and Azure Blob**
    backends (amended 2026-12-19; was S3 API only); JSON lines + zstd, Parquet
    later. The original segment is archived too, so the archive is verifiable.
17. Prometheus endpoint binds to **loopback** by default; metric labels never
    include pid, path, command, domain or IP.
18. Terminal recordings are **not exported** unless enabled, and then only to
    object storage. Sigma import is deferred.
19. Design doc lives in `docs/plans/` (existing convention), uncommitted until
    asked.

## 13b. Amendments from the security review (owner approved 2026-12-13)

Decisions changed or added:

1. Terminal recording: on locally, **off by default for the node agent and
   shim** (replaces "on by default" in O1).
2. O2 covers **all** supervisor raw logs, not only `console.log` (§8.9).
3. A **host policy floor** decides who may weaken monitoring (§10).
4. Under guest root, layer B is **marked degraded**, not claimed to detect its
   own compromise; relay death is **terminal** (`sensor.dead`), replacing
   respawn + re-authentication (§5, §6.7).
5. The relay nonce travels on an inherited pipe fd and is one-shot (§6.7).
6. io_uring and 32-bit syscalls are closed by configuration; extra sysctls
   and overlay trims (§6.6.6).
7. "Network disabled" must really remove egress before it counts as covered
   (§6.4).
8. Evidence retention (`critical.jsonl`, evidence copies, rate limits, cap
   including terminal logs), head anchors, epoch id, single-writer lock (§7).
9. Redaction: control-sequence payloads, wrapped secrets, bounded
   suppression, more encodings, wider secret seeding, restricted spec
   patterns, forged placeholders (§8).
10. G4 restated honestly (§2, §8.8); people are informed (§10).

## 14. Left to the builder

- Exact audit rule encoding and the tmpfs/Docker-disk file filter, sized by
  spike (b).
- Wire format of fs-audit and relay frames.
- Internal module layout of `crates/monitor`; rule YAML grammar.
- Pattern list details for redaction layer 2/3 (must pass the canary suite).
- Rotation/compression mechanics.
