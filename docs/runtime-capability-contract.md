# Runtime & Capability Contract (for host-side consumers / shim authors)

This document is the contract a host-side consumer (e.g. the containerd shim)
relies on when talking to the Nanosandbox runtime helper. It is part of
Epic 10 (#168).

## 1. Protocol version

The wire protocol is versioned and implemented by the `nanosb-protocol` crate:

- **Current version:** `1.0.0` (`nanosb_protocol::PROTOCOL_VERSION`), plus the
  additive revision `1.1.0` (`nanosb_protocol::PROTOCOL_VERSION_MAX`) that lets
  the capability list carry `docker` / `docker_bridge`.
- Every connection begins with a **`hello`** handshake. The helper replies with
  the negotiated protocol version (the newest it implements inside the
  client's `protocol_min`..`protocol_max`) and the capability list it
  implements for that version.
- Version compatibility helpers: `nanosb_protocol::{cmp_version, version_in_range}`.

Clients **must** negotiate before issuing any optional verb.

## 2. Capabilities

Capabilities are declared in `nanosb_protocol::hello::Capability`. A consumer
must check that a capability is present before calling the verbs it gates
("no half-implemented verb set").

| Capability | Gates |
|-----------|-------|
| `lifecycle` | create/start/stop/kill/remove/get/list/modify/drain/touch/ping |
| `exec` | exec / exec_stream / shell / attach |
| `fs` | `fs/*` verbs |
| `logs` | logs (+ follow + cursor) |
| `metrics` | metrics / metrics_stream |
| `volumes` | `volumes/*` verbs |
| `secrets` | `secrets/*` verbs |
| `snapshots` | `snapshot/*` verbs |
| `pause` | pause / resume |
| `restart` | restart (in-process when running, helper-spawned when stopped) |
| `networking` | publish TCP/UDP ports + policy passthrough |
| `handles` | labels + handles |
| `ephemeral` | ephemeral sandboxes |
| `signal` | reserved — never advertised. `kill` accepts only SIGTERM/SIGKILL |
| `wait` | blocking `wait` verb (returns exit code) |
| `exec_pty` | `exec_stream` with a PTY + live stdin/resize frames |
| `docker` | helper advertises Docker-in-VM config support; clients gate on it. Container operations use `exec`; bridge networking needs `docker_bridge`. Advertised only on a `1.1.0` hello (see below). |
| `activity_host` | helper advertises host-side activity monitoring and the `activity` / `activity_stream` verbs: it honours the sandbox `monitor` block: each layer in `monitor.layers` that is on must be able to run, otherwise the start is refused naming the layer (`monitor.require` is deprecated and ignored); a host policy only sets defaults. Consumers must check for the capability; an older runtime ignores the unknown `monitor` field. Advertised only on a `1.1.0` hello. |
| `kernel_sensor` | the installed guest firmware carries the eBPF kernel-sensor overlay (`libkrunfw.activity-ebpf`: BPF LSM, BTF) at the overlay revision this runtime needs (the marker's `overlay-revision=` line; a firmware from an earlier overlay does not count), so the `proc` monitoring layer can run (process activity, `proc.*` and `fs.local.*`, from the in-guest eBPF sensor). Without it, a sandbox with the `proc` layer on is refused (turn it off with `monitor.layers.proc: false`). With it, the layer fails closed while the sandbox runs: if the guest sensor does not start within 30 s, reports an error, stops sending heartbeats for 6 s, its stream ends or another process dials its port, `nanosb supervise` stops the sandbox (state `error`, exit code 1, the cause in the activity log and `supervisor.log`; see [`protocol/activity-relay.md`](protocol/activity-relay.md) "Host behaviour"). Replaces `activity_audit` (the audit overlay and its `libkrunfw.activity-audit` marker are gone; a client that still knows `activity_audit` never sees it again). Advertised only on a `1.1.0` hello. |
| `docker_bridge` | helper advertises Docker-in-VM bridge networking (Epic 8 Tier 2). Clients gate `docker.network: bridge` on it; without it use `host` (`none` is rejected). Advertised only when the installed libkrunfw carries the `libkrunfw.docker-netfilter` marker (the Docker netfilter kernel overlay); `docker` is advertised regardless of the firmware. Both are advertised only on a `1.1.0` hello (see below). |

Clients MUST tolerate capability strings they do not know (a newer helper) and
treat them as unsupported; the Rust client maps them to `Capability::Unknown`,
which is never advertised and never satisfies `supports`. Rust clients built
against `nanosb-protocol` 1.0.0 (an older shim or node agent) parse
capabilities strictly, so a helper advertises `docker`/`docker_bridge`/`activity_host`/`kernel_sensor` only when
the hello negotiates `1.1.0` (`protocol_max` >= `1.1.0`, as
`HelloRequest::current` sends). A 1.0.0-only peer gets protocol `1.0.0` without
them; clients and helpers can be upgraded in any order.

`ExecPty`, `Wait` and `Lifecycle`/`Pause`/`Restart` are the shim-facing surface
used by containerd/CRI integration on Linux/KVM. `Signal` is deliberately not
advertised: the shim's `kill` path uses SIGTERM then SIGKILL, both of which the
supervisor honours. A consumer that gates on `Signal` must be updated to gate on
`lifecycle` instead — recorded here as the compatibility note for that surface.

`exec` and `exec_pty` are advertised **only when the exec channel is configured**
(the resident agent is up); a consumer should treat their absence as "no exec
here" rather than retrying. See §3.3.

**On Windows VM sandboxes are not supported yet** (no VM driver), so the helper
advertises only `lifecycle`, `handles`, `volumes` and `wait`. It omits `exec`,
`exec_pty`, `fs`, `logs`, `metrics`, `networking`, `ephemeral`, `secrets`,
`snapshots`, `pause` and `restart`, because no sandbox can be created or run
there. See §3 for how the verbs behave.

## 3. Process contract

- The runtime helper binary is **`nanosb-runtime`** (`src/bin/nanosb_runtime.rs`).
  It serves the protocol on a local socket and is the only process a consumer
  needs to speak to. On macOS/Linux the control endpoint is a Unix socket.
  On Windows (where VM sandboxes are not supported yet) it is a per-user
  named pipe derived from the same path, and, lacking a VM driver, the helper
  serves `volumes/*`, `ping`, `list`, `get`, `remove`, `status`, `wait` and snapshot
  list/remove itself. Verbs that need a VM (`create`, `start`, `restart`,
  `exec*`, `shell`, `attach*`, `pause`/`resume`, `fs/*`, `metrics*`,
  `mount_add`, `snapshot` create/restore/fork) answer `unsupported`. Verbs
  proxied to a sandbox's supervisor (`stop`, `kill`, `drain`, `touch`,
  `modify`, `logs`, `secrets/*`) answer `invalid_state`, since no supervisor
  can be running.
- The **supervisor** for a sandbox is a separate process; control flows over
  `$NANOSB_HOME/<sandbox>/control.sock` (see `supervisor::client`).

### 3.1 Supported supervisor entrypoint — `nanosb supervise`

`nanosb supervise --name <n> --spec <SandboxSpec.json|->` is the supported,
stable way for a host-side consumer (the shim) to spawn a supervisor. It performs
the same pre-spawn wiring as the helper:

- stages the guest `exec-agent` into `<sandbox_dir>/agent` (virtiofs read-write at
  `/agent`, which only carries the boot env file; the exec agent binary is on
  its own read-only share `agent-bin` at `/.nanosb-bin`),
- sets `vsock_socket = <sandbox_dir>/exec.sock` and `vsock_port = 1024`
  (`EXEC_VSOCK_PORT`),
- runs the guest `exec-agent` **resident alongside the workload** (Epic 178):
  when the spec has no `command` the agent itself is PID 1; when it has a
  workload command the workload stays PID 1 and the runtime exports
  `KRUN_EXEC_AGENT=/.nanosb-bin/exec-agent:<port>` so the guest init backgrounds the
  agent. Either way `exec` / `exec_pty` work. See §3.3.

**`--foreground`** spawns the supervisor as a **live child of the caller** (no
`setsid`, not re-parented) so the caller owns and reaps it:

- It reports only once the sandbox reaches `Running` (readiness handshake; typed
  failure on `Error`/timeout), removing the create→start race.
- It writes `<sandbox_dir>/supervisor.pid` (the child pid) and prints the pid.
- When the supervisor exits, the command exits with the **same code**; a signal
  death maps to `128 + signal` (the #164 contract).

Without `--foreground` the supervisor is spawned **detached** (`setsid`; the child
is re-parented to init) and the command prints the pid and returns immediately —
use this when the caller does not need to own the process.

### 3.2 Non-OCI rootfs (containerd snapshotter mounts)

A `SandboxSpec.rootfs` of `{ "kind": "local_dir", "path": "<dir>" }` (or
`"kind": "disk_image"` with `path`/`format`) boots **directly from that host path** — no
OCI image pull and no OCI bundle. This is how a containerd snapshotter mount is
handed to the VM. `start` and `start_next` support it, and `restart` re-runs
`start_next` on the same sandbox, so a non-OCI rootfs survives a restart; an OCI
rootfs still uses the bundle prepared by `create`. The old
`RuntimeSandbox::restart` helper was removed because it re-created through
`create` and dropped the next-mode console and mounts.

### 3.3 Resident exec agent and workload stdin (Epic 178)

The exec channel is served by the guest `exec-agent` (a vsock server on port
1024, bridged to `<sandbox_dir>/exec.sock`). It runs **resident alongside the
PID-1 workload**, so exec works for a normal container that supplies a command
(`/bin/echo`, `/bin/sleep`, …), not only for the no-command case:

- The runtime exports `KRUN_EXEC_AGENT=/.nanosb-bin/exec-agent:<port>` in the next-mode
  env; the libkrun fork's init backgrounds the agent (it detaches from PID 1's
  session and silences its stdio) and PID 1 reaps it if it dies.
- `hello` advertises `exec` / `exec_pty` **only when the exec channel is
  configured** (`SandboxConfig.vsock_socket`), so a client can fail loudly instead
  of hitting a reset.
- The host exec client retries a new exec while the socket exists and the agent is
  still binding (back-off from 10 ms doubling to 500 ms), so a freshly booted
  sandbox is reliable.
- **Readiness.** The supervisor waits for a real handshake with the agent
  (`ExecClient::probe`), not just for the socket to exist. It records the
  result as `exec_ready` in `state.json`: an additive boolean that older state
  files read as `false`. It also restricts `exec.sock` to mode `0600`.
- **Exec channel v2** (epic #288). The agent serves connections concurrently
  (up to 64) and only from the host vsock CID. A host may negotiate v2: binary
  framing, exact bytes, and persistent sessions that survive a disconnect. The
  host falls back to v1 for older agents, and a v1 host keeps working against
  a new agent. See [`protocol/exec-channel.md`](protocol/exec-channel.md). The
  node agent and the shim reach the guest only through `nanosb supervise`'s
  `ExecClient`, so they get the same negotiation with no change on their
  side.
- A resident agent runs as root (the init starts it before the drop to the spec
  `user`). An exec request may set `workload_user: true` to run that session as
  the workload user instead (the uid/gid in `/.nanosb_user.json`); it is a no-op
  when the agent is not root or no user is configured. SDK exec does not set it
  (sessions keep the agent's identity); the TUI's agent PTY does. With Docker
  enabled and no workload `command`, the agent runs resident with an `idle`
  placeholder workload, because the Docker bootstrap needs root.

**Workload stdin** (the main process, not `exec`) is fed to the guest console:
write `attach_input` frames on the `attach` stream — the supervisor forwards them
to the guest console stdin (`Ctx.stdin_writer`), which the guest init wires to
PID 1's stdin. A consumer that needs container stdin (e.g. `ctr run --with-stdin`
or `-t`) bridges containerd's stdin FIFO to `attach_input`.

> **Limitation:** there is no stdin **EOF/close** verb. A consumer can feed bytes
> but cannot signal end-of-input, so a workload that reads until EOF (e.g.
> `cat`) does not terminate. Closing the guest console stdin needs a new
> console-stdin close frame.

## 4. Dependency contract (layering)

A host-side consumer must be able to depend on the **thin host layer** without
pulling in the TUI or the VM engine (libkrun FFI):

```
nanosb-protocol  (pure wire types)
  └─ nanosb-host (spec→config, deploy, supervisor client/state; no TUI, no FFI)
       └─ nanosb-cli (adds TUI)   ·   runtime (engine, libkrun FFI)
```

Target consumer dependencies: **`nanosb-protocol` + `nanosb-host` only**.
`nanosb-cli` must not be a dependency (it drags in ratatui/tui-term/arboard and
`runtime → libkrun-sys → krun.a`).

### Status (Epic 10 progress)

- ✅ **H1** — `runtime::config` types extracted into the FFI-free
  `runtime-config` crate (`runtime/crates/runtime-config`); `runtime` re-exports
  it as `runtime::config`. Image normalization (`normalize_image`) also moved there.
- ✅ **H2/H3** — `nanosb-host` (`crates/host`) provides the supervisor client +
  state, `spec::spec_to_config` (+ `mount_spec_to_mount`), and the FFI-free
  `deploy` helpers (`EXEC_VSOCK_PORT`, `stage_exec_agent`, `Origin`,
  `extract_boot_env`). `nanosb-cli` re-exports them for compatibility. The
  engine-coupled `sandbox` (`AgentSandbox`, `runtime::Sandbox`) stays in the CLI.
- ✅ **H4** — TUI deps gated behind the optional `tui` feature; the `runtime-host`
  profile builds with no TUI dependencies.
- ✅ **H5** (completed by Epic 11 M2/M3) — `nanosb supervise --foreground
  --name <n> --spec <file|->` spawns the supervisor as an **ownable, reapable**
  child of the caller, performs the readiness handshake, writes
  `<sandbox_dir>/supervisor.pid`, and stages the exec-agent + vsock wiring. See
  §3.1.
- ✅ **H7** — CI (`host-layer` job) asserts `nanosb-host` and the slim helper build
  without the engine or TUI dependencies.
- ✅ **Epic 178** — the guest exec agent runs **resident alongside the workload**
  (`KRUN_EXEC_AGENT`); `exec` / `exec_pty` are advertised only when the channel is
  configured and the host client retries while the agent binds. See §3.3.

A host-side consumer (the shim) can depend on **`nanosb-protocol` +
`nanosb-host` only** — for spec→config conversion, exec-agent staging, and
supervisor control — with no TUI and no libkrun.

## 5. Where the source of truth lives

| Concern | Source |
|---------|--------|
| Wire protocol | `docs/protocol/protocol.md`, `crates/protocol` |
| Capabilities / handshake | `crates/protocol/src/hello.rs` |
| Config types (FFI-free) | `runtime/crates/runtime-config/src/lib.rs` |
| Host layer (client/state/spec/deploy) | `crates/host/src/` |
