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
| `start_env` | `env` of `start` / `restart` of a stopped sandbox (helper only) |
| `networking` | publish TCP/UDP ports + policy passthrough |
| `handles` | labels + handles |
| `ephemeral` | ephemeral sandboxes |
| `signal` | reserved — never advertised. `kill` accepts only SIGTERM/SIGKILL |
| `wait` | blocking `wait` verb (returns exit code) |
| `exec_pty` | `exec_stream` with a PTY + live stdin/resize frames |
| `images` | `image_list` / `image_pull` (streamed, cancellable) / `image_remove` / `image_prune` over the helper's OCI image cache — **helper only** |
| `docker` | helper advertises Docker-in-VM config support; clients gate on it. Container operations use `exec`; bridge networking needs `docker_bridge`. Advertised only on a `1.1.0` hello (see below). |
| `activity_host` | helper advertises host-side activity monitoring and the `activity` / `activity_stream` verbs: it honours the sandbox `monitor` block: each layer in `monitor.layers` that is on must be able to run, otherwise the start is refused naming the layer (`monitor.require` is deprecated and ignored); a host policy only sets defaults. Consumers must check for the capability; an older runtime ignores the unknown `monitor` field. Advertised only on a `1.1.0` hello. |
| `kernel_sensor` | the installed guest firmware carries the eBPF kernel-sensor overlay (`libkrunfw.activity-ebpf`: BPF LSM, BTF) at the overlay revision this runtime needs (the marker's `overlay-revision=` line; a firmware from an earlier overlay does not count), so the `proc` monitoring layer can run (process activity, `proc.*` and `fs.local.*`, from the in-guest eBPF sensor). Without it, a sandbox with the `proc` layer on is refused (turn it off with `monitor.layers.proc: false`). With it, the layer fails closed while the sandbox runs: if the guest sensor does not start within 30 s, reports an error, stops sending heartbeats for 6 s, its stream ends or another process dials its port, `nanosb supervise` stops the sandbox (state `error`, exit code 1, the cause in the activity log and `supervisor.log`; see [`protocol/activity-relay.md`](protocol/activity-relay.md) "Host behaviour"). Replaces `activity_audit` (the audit overlay and its `libkrunfw.activity-audit` marker are gone; a client that still knows `activity_audit` never sees it again). Advertised only on a `1.1.0` hello. |
| `docker_bridge` | helper advertises Docker-in-VM bridge networking (Epic 8 Tier 2). Clients gate `docker.network: bridge` on it; without it use `host` (`none` is rejected). Advertised only when the installed libkrunfw carries the `libkrunfw.docker-netfilter` marker (the Docker netfilter kernel overlay); `docker` is advertised regardless of the firmware. Both are advertised only on a `1.1.0` hello (see below). |

Clients MUST tolerate capability strings they do not know (a newer helper) and
treat them as unsupported; the Rust client drops them from the `hello_ok`
list (a lone unknown string parses as `Capability::Unknown`, which is never
advertised and never satisfies `supports`). Rust clients built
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

`images` is advertised only by the `nanosb-runtime` helper (it owns the shared
image cache); per-sandbox supervisors never advertise it and answer the image
verbs `unsupported`. It is additive: the node agent and the containerd shim
spawn `nanosb supervise` and never call image verbs, so they are unaffected.

A buffered `exec` (and `shell`) answer holds at most 64 MB of stdout and
stderr together; past that the supervisor answers an error and ends the
command. `exec_stream` streams the output and has no limit. The cloud node
agent and the containerd shim, which run commands through the same
supervisor, use `exec_stream` for anything that may print more.

A sandbox's **supervisor** advertises `exec` and `exec_pty` **only when the exec
channel is configured** (`vsock_socket` in the sandbox's `config.json`); a
consumer should treat their absence as "no exec here" rather than retrying. See
§3.3. The **`nanosb-runtime` helper** speaks for no single sandbox: it always
advertises `exec` (on Windows only with a VM driver, see below) and never
`exec_pty`. So ask the sandbox's own control socket whether it has a terminal.

**On Windows** VM sandboxes run through the WHP driver (`whp.rs`), and the
helper advertises the same capabilities as on macOS and Linux. Only when the
driver is unavailable (its support files `krun.dll`, `libkrunfw.dll`,
`krun-init` are missing, or Windows Hypervisor Platform is off) does it
advertise just `lifecycle`, `handles` and `wait`, omitting everything that needs
a sandbox to be created or run. See §3 for how the verbs behave then.

## 3. Process contract

- The runtime helper binary is **`nanosb-runtime`** (`src/bin/nanosb_runtime.rs`).
  It serves the protocol on a local socket and is the only process a consumer
  needs to speak to. On macOS/Linux the control endpoint is a Unix socket.
  On Windows it is a per-user named pipe derived from the same path. When
  the WHP driver is unavailable there, the helper
  serves `volumes/*`, `ping`, `list`, `get`, `remove`, `status`, `wait` and snapshot
  list/remove itself. Verbs that need a VM (`create`, `start`, `restart`,
  `exec*`, `shell`, `attach*`, `pause`/`resume`, `fs/*`, `metrics*`,
  `mount_add`, `snapshot` create/restore/fork) answer `unsupported`. Verbs
  proxied to a sandbox's supervisor (`stop`, `kill`, `drain`, `touch`,
  `modify`, `logs`, `secrets/*`) answer `invalid_state`, since no supervisor
  can be running. With the driver, every verb behaves as on macOS and Linux.
- `nanosb-runtime serve [--socket PATH]` is idempotent. If a live helper
  already accepts connections on the socket, it prints
  `nanosb-runtime: already serving on <path>` and exits 0 without unlinking the
  socket. It removes the socket file and rebinds only when the file is stale,
  meaning nothing is accepting on it. Front ends that start the helper on demand,
  such as the desktop app, also serialize their start-up through an exclusive
  `flock` on a spawn lock beside their socket (the desktop app's own socket
  and lock are `$NANOSB_HOME/desktop/helper.sock` and
  `$NANOSB_HOME/desktop/helper.spawn.lock`).
- **`NANOSB_RUNTIME_DIR`** (optional, additive): a folder holding a complete
  runtime (`bin/gvproxy`, `libs/libkrunfw*` and the
  `libkrunfw.docker-netfilter` and `libkrunfw.activity-ebpf` markers,
  `guest-bin/exec-agent`). When it names
  an existing absolute folder, the helper and every supervisor use only those
  files: gvproxy is not looked up on `PATH`, the firmware folder (also the
  macOS Seatbelt allow-list and the Linux `LD_LIBRARY_PATH`) is `<dir>/libs`,
  and the exec agent comes from `<dir>/guest-bin` unless
  `NANOSB_GUEST_BIN_DIR` is set. On Windows the runtime keeps every support
  file (`krun.dll`, `libkrunfw.dll`, `krun-init`, `gvproxy.exe`, the marker,
  `exec-agent`) in `<dir>\bin`, its WHP support folder unless
  `NANOSB_DEPS_DIR` is set. Supervisors inherit it from the process that
  starts them. The desktop app sets it to its own runtime folder so it never
  uses another installation's files. Unset (the CLI, the cloud node agent and
  the containerd shim), every lookup is unchanged: no impact on those front
  doors.
- The **supervisor** for a sandbox is a separate process; control flows over
  `$NANOSB_HOME/<sandbox>/control.sock` (see `supervisor::client`).

### 3.1 Supported supervisor entrypoint — `nanosb supervise`

`nanosb supervise --name <n> --spec <SandboxSpec.json|->` is the supported,
stable way for a host-side consumer (the shim) to spawn a supervisor. It performs
the same pre-spawn wiring as the helper:

- stages the guest `exec-agent` into `<sandbox_dir>/agent-bin`, a share of its
  own that is read-only in the guest, at `/.nanosb-bin`; the share
  `<sandbox_dir>/agent` at `/agent` (read-write, root's and private) only
  carries the boot env file,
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
  The file is there only while the supervisor lives: none is written for a
  workload that was over before the command looked, and it goes with the
  supervisor.
- When the supervisor exits, the command exits with the **same code**; a signal
  death maps to `128 + signal` (the #164 contract). For a workload that ended
  by itself that is the workload's own code, on a folder root too (§3.3). A
  failed start exits 1.

Without `--foreground` the supervisor is spawned **detached** (`setsid`; the child
is re-parented to init) and the command prints the pid and returns once that
supervisor has written its first state: moments later, before the image is pulled
or the VM boots. It exits 1 when the supervisor ends before that, with the last
line of `supervisor.log`, or when that state is already an `error`. Use this when
the caller does not need to own the process.

**A name that ran before.** `state.json` stays the last run's, with its exit code
and `failure`, until the new supervisor writes its first one. A start the command
refuses, or whose supervisor ends before that, leaves it as it was; a supervisor
that is denied the capacity by its own check writes `error` (exit code -1). No host front
end takes it for the new run's: every wait for a start skips the run
(`started_at`) that was there before the spawn (`nanosb_host::deploy::Spawned`),
and fails at once, with the last line of `supervisor.log`, when the supervisor
ends without a state of its own. A caller that reads the file after the detached
form has returned never sees the old one.

**One start at a time.** Every host front end holds a lock on
`<sandbox_dir>/start.lock` (`nanosb_host::starting`) from before it touches
anything of the sandbox until the start is over. `nanosb supervise` and `nanosb
run` of a sandbox that runs, or that somebody else is starting, exit 1 and change
nothing in its folder. A supervisor that is on its way out does not count as
running: one that was told to stop, whose sandbox ended, or whose restart failed
(`state.json` `ending`, additive, or a terminal state while it still answers).
Every start waits up to 10 s for it (`apply` and `restart`, which have just
stopped it, as long as any stop takes), and longer while it saves the sandbox's
work and that moves on (Windows), says so after one second, and is refused
("still stopping") only after that. While a front end clones the project it names
the clone in `start-clone.json` beside the lock, so whoever removes a clone knows
who will work in it. A claim that is held to save the work of the last run, not to
start, has `last-run-saved` beside it, and who wants to start is told that. `gc`
keeps a folder whose start is under way.
The detached form gives the lock up with its return: from then on the state says that the
sandbox is started. On Windows it can take longer while a desktop update replaces
the runtime's files, which the supervisor waits for.

A folder whose start is under way is not removed either: `nanosb rm`, the
helper's `remove` and a `create` with `replace` answer an error (`invalid_state`)
that names `nanosb stop`, after 5 s in which a start that was just stopped is
given up. So does the removal of a sandbox that still runs by then; before, the
helper's `remove` without `force` deleted its folder. A snapshot is not restored
or forked into a sandbox that runs or is being started, and an `ephemeral`
sandbox's supervisor leaves the folder when somebody has started the sandbox
again. `nanosb stop` ends a start as soon as it has a supervisor. Cloud / shim
impact: no field or meaning changed. The detached form returns a moment later for
the first start of a name too, and exits 1 where it printed the pid of a
supervisor that had already ended.

`--name` / `SandboxSpec.name` is a single name, never a path (`protocol.md` §4).
`supervise` refuses anything else as a wrong argument (exit code 2) and the helper
with `bad_request`, before anything is touched; a removal deletes nothing but a
folder directly in `$NANOSB_HOME/sandboxes`. Cloud / shim impact: none for the
ids they use as names.

**Boot phases in `state.json`.** While a sandbox is `starting`, the supervisor
records its current boot phase in `<sandbox_dir>/state.json` as an optional
`boot` object: `{ "phase", "detail"?, "phase_started_at", "bytes_done"?,
"bytes_total"? }`. Phase ids, in order: `image` (detail `cached`, or
`pulling <ref> <done>/<total> MB` with the pull's bytes, written at most 4
times a second), `rootfs`, `network` (VM configuration and the gvproxy
sidecar), `vm` (the VM subprocess spawned, kernel boot), `guest` (waiting for
the guest exec agent). A non-OCI rootfs skips `image` and `rootfs`. The key is
absent once the sandbox is `running` or terminal, and in a `state.json` written
before boot phases; readers that do not know it ignore it. `admission` (the
capacity check) is reported by the host front ends, not written: the
supervisor checks admission before it writes any state. The ids and the
throttled writer live in `nanosb_host::supervisor::boot`
(`crates/host/src/supervisor/boot.rs`); the runtime SDK reports `image` …
`vm` through `Sandbox::create_with_boot_progress` (every other constructor
reports nothing). Additive only: the `SandboxSpec`, the protocol and the
`nanosb supervise` contract are unchanged, so the node agent and the shim need
no change and may read the field to show progress.

**A failed start in `state.json`.** When a start fails, the supervisor writes
a terminal `error` state with an optional `failure` object:
`{ "phase", "reason" }` — the boot phase id that failed and why, in the
runtime's words. A boot error before the VM runs records the phase it was in
and the runtime's error. While the supervisor waits for the guest exec agent
(`guest`, capped for a VM that runs: see below), it watches the VM subprocess:
if the VM exits first, the wait ends at once and the failure is `guest` with
`the VM exited (code N) before its guest agent answered: <the VM's last log
lines>`. Those lines are, on every system, first the guest kernel's, its init's and
the VM process's own (e.g. "Couldn't find or load libkrunfw.5.dylib"), and then the
guest agent's, which come on the console. When the agent ended the boot itself, only
its last line is quoted, which says why: `the VM exited (code 125) before its guest
agent answered: exec-agent boot: rootfs patches: remove /etc: Is a directory (os
error 21)`. The agent's lines count only when the console ended without the line by
which the agent says that its boot is over (`NANOSB_BOOT_END_MARK`, taken out of the
log; an agent from before gives no lines), so a workload's own are never among them.
What is needed to become the workload's user is tried before that line, in a process of
its own. The line is only asked for by the supervisor, which takes it out
(`SandboxConfig.hears_boot`): whoever uses the runtime crate directly never sees it.
Each line is made one plain line of at most 300 characters; a longer one loses its
middle, as the cause stands at its end. The first kind is
forwarded to the supervisor's log on macOS and Linux and kept in memory from there,
so the reason does not depend on where that log goes; on Windows it is read from the
VM process's own log, and counts only under the same condition. A root that is a
folder has no agent that sets it up: there are only the lines of the first kind.
Damage that shows only when the workload's program is read (exit code 126 or 127)
comes after that line: on Windows such a start fails with that program as the
reason, and the disk is not called damaged. On
macOS and Linux they count only when the workload is not known to have run.
A start that failed because the guest found the sandbox's own disk damaged also
has `"disk_damaged": true`; `false` or no key otherwise. A block that could not be
read is not damage. `nanosb supervise` then exits 1
right away (before, it went on to `running` and only stopped after the
guest wait, ending as `stopped`). Every host front end (`nanosb_host::deploy`
`wait_for_running*`, `wait_for_exec_channel*`, `apply::wait_running`, the
TUI and the helper's restart) ends its wait as soon as the state is terminal
or a `starting` state's supervisor process is gone, and quotes the reason
(`SupervisorState::start_failure_message`). The key is absent otherwise and
in older files. Cloud / shim impact: additive only; the node agent and the
shim see the same exit code 1 they see for any boot error, only sooner, and
may read `failure` to report why.

**What a stop keeps.** A Stop, a Restart and a Kill first ask the guest agent to
write everything to the disks and to hold them (exec channel `FLUSH`; see
`docs/protocol/exec-channel.md`). What a program had written by then is on the
disk afterwards; a program that writes later waits until the VM ends. A snapshot
writes the disks the same way and holds nothing; where the host clones files
(APFS) the VM goes on meanwhile, and a sandbox's disks are copied one after
another, so a program that writes to two of them can find them a moment apart. A Stop waits up to 15 s for it,
a Kill 1 s; when that is not enough, the sandbox's notices (and a snapshot's
`notice`) say that the last changes may be missing. Up to v0.3.0 the host ran the
image's `sync` program, and an image without one lost what had been written in
the last half minute. Cloud / shim impact: none; `nanosb supervise` does it.

**A VM ends with its supervisor.** The process that boots the VM watches the
supervisor that started it (`NANOSB_VM_OWNER`; on Windows a job object) and
ends itself within a second once that is gone, however it ended. What the
guest had not synced is lost then, as in a power cut; its disk stays sound
(ext4 journal). While it runs it holds an exclusive lock on
`<sandbox>/vm.lock` (its pid and creation stamp are in it), so two VMs never
share a disk; `$NANOSB_HOME` must be on a file system with file locks
(`flock`), and the error says so when it is not. Cloud / shim impact: `nanosb
supervise` must live as long as its sandbox. The node agent and the shim must
not kill it to detach, nor expect a VM to survive their restart if the
supervisor goes with them (a service manager that kills the whole control
group takes the sandboxes along).

**What a killed supervisor leaves.** The VM and gvproxy end when their
supervisor is gone, however it ended (macOS and Linux: the VM looks for it, and
a small helper process waits for gvproxy's; Windows: a job object). `nanosb gc`
ends a gvproxy that was left all the same, if its command line proves that it is
a sandbox's and nobody owns it. Cloud / shim impact: one more process
(`nanosb-heir`, `/bin/sh`) beside each networked sandbox.

**The guest's clock follows the host's**, over the exec channel
([exec-channel.md](protocol/exec-channel.md#the-guests-clock-v2)). Cloud / shim
impact: a workload that sets its sandbox's clock as root has it set back within a
minute. After a resume the clock is right within about a second (about ten at most).

**A published port works, or the start fails.** A port that another program has,
or a `bind_address` other than `127.0.0.1`, was only a line in the log on macOS and
Linux; it is the reason of a failed start now, on every system, and it is found before the
VM boots: nothing of the workload has run. The same port asked for twice is
published once. Cloud / shim
impact: a taken `host_port` fails the pod's start instead of leaving it
unreachable.

**A start of a stopped sandbox needs its environment.** `origin.json` has the
names of the variables and where each came from, never a value (but those that
the agent's own plan sets, such as `TMPDIR`: `own_env`). `nanosb_host::boot_env`
looks them up again for every front door; a name without a value refuses the
start before anything is touched. A sandbox of an earlier version without names on
record starts with a notice. Cloud / shim impact: none for `nanosb
supervise`, which gets the whole spec at each start; a caller that starts a
stopped sandbox through the helper gets `invalid_state` with the names instead of
a sandbox without them, and sends `env` ([protocol](protocol/protocol.md#restart)).

**A restart is a new run.** An in-place `restart` writes `starting` with a
new `started_at` (the restart handler), and the supervisor keeps that
`started_at` in every state it then writes for the run: `running`, the
`error` of a failed boot and the final `stopped` (before, `running` got a
third timestamp and the final states kept the supervisor's first one). A
client can so tell the runs apart and match a run's end to it (the desktop
app's restart wait and its requested-stop record). Cloud / shim impact: none;
`started_at` is an internal `state.json` field they do not read, and its
format is unchanged. A restart in place that fails ends its supervisor at once:
`state.json` keeps the `error` with its reason, `control.sock` goes with the
supervisor, and its exit code is not 0 (1 when the VM gave none).

**The guest agent must answer.** The guest wait ends `Ready` only when the
exec agent answers the exec channel's handshake on `exec.sock`
(`ExecClient::probe`: the v2 negotiation, or an `fs_exists /` round trip
with `NANOSB_EXEC_PROTOCOL=1`): libkrun's end of that socket accepts as soon
as the VM runs, whether or not the agent listens in the guest, so a connect
proves nothing. Polls back off from 10 ms to 500 ms; the socket is set to
0600 as soon as it appears. A start that gets past the wait records
`exec_ready: true` in `state.json`.
A VM that runs but whose agent does not answer within the cap now
fails the start: `error`, exit code 1, failure `guest` with `the guest agent
did not answer within N s; the VM's last lines: <…>`, and the supervisor
exits 1 (before, it wrote `running` with no agent to talk to). The cap is
**90 s** by default (it was 30 s, after which the sandbox went `running`
anyway); `NANOSB_GUEST_WAIT_SECS` (whole seconds, > 0; an invalid value is
logged and ignored) in the supervisor's environment overrides it. The
supervisor logs how long the agent took to answer ("the guest agent
answered after N ms"). The host restart waits (`nanosb restart`, the
helper's `start` / `restart` of a stopped sandbox) wait as a create does, so
they outlast the cap: a start is given up after 300 s **without getting any
further** (a new boot phase, more image bytes, or in a phase without bytes
another detail; `nanosb_host::deploy::StartWatch`), however long it takes in
all, and the error names the phase and how far it got. Cloud / shim impact: a
guest that needs longer than 90 s fails the start unless the node agent /
shim sets `NANOSB_GUEST_WAIT_SECS` for `nanosb supervise`. A sandbox
with no exec channel (no `vsock_socket`) has nothing to wait for: it is
`running` at once, and when its VM ends before the workload's program ran (a
boot that failed, a VM that crashed, a program that is not there), it ends
`error` with the same `failure`, not `stopped`.

**The control socket while the sandbox starts.** The supervisor binds
`control.sock` right after it writes `starting`, before the image pull and
the VM boot (replacing a stale file a killed supervisor left, which used to
make every connect fail with "Connection refused" until the boot ended). A
socket that a live supervisor answers on is never taken: a second
supervisor for the same sandbox exits 1 at once ("… is already supervised";
on Windows also when every pipe instance stays busy) without writing
`state.json`. An endpoint owned by another user (for example a socket file a
`sudo` run left) is never taken either: the supervisor exits 1 with "the
control socket is owned by another user". A supervisor only ever removes the
socket file it bound itself (same device and inode). The boot-time server's
accept loop is the endpoint's only one: once the start is over it passes
every connection on to the full server. Until
the guest agent answers it serves only: `ping`, `status` (`starting`, with
the boot phases in `state.json`), and `stop` / `kill` / `remove` / `drain`,
which are acknowledged at once; every other verb answers `invalid_state`
"sandbox '<name>' is starting; … works once it runs". A stop during the start
takes effect as soon as the current boot step returns (at once during the
guest wait) and ends the sandbox `stopped` (exit code 0, no `failure`),
never `running`; a start that ends removes the socket. Both framings (legacy
`ControlRequest` and `hello`-first protocol) are served. Cloud / shim impact:
none to the `SandboxSpec` or the protocol; a consumer that connects during
`starting` now gets an answer instead of a refused or missing socket, and can
stop a sandbox that is still starting.

**The control socket while the sandbox stops.** From the stop on, or from the end
of its program, the supervisor serves `ping`, `status`, `stop` / `kill` /
`remove` / `drain` (a kill cuts the stop short) and `wait`, which is answered once
the end is written to `state.json`; every other verb answers `invalid_state` "the
sandbox is stopping; …". Before, it closed the connection. The supervisor exits
after the requests it took are answered (up to 5 s), so a `wait`, a followed log
and the metrics all get their last word. What the helper tells a client whose
supervisor dies: `docs/protocol/protocol.md`, "When the sandbox ends". Cloud /
shim impact: none to the `SandboxSpec`; a consumer that asked during the stop now
reads an answer where it read the end of the connection.

### 3.2 Non-OCI rootfs (containerd snapshotter mounts)

A `SandboxSpec.rootfs` of `{ "kind": "local_dir", "path": "<dir>" }` (or
`"kind": "disk_image"` with `path`/`format` and `read_only: true`)
boots **directly from that host path** — no OCI image pull.
This is how a containerd snapshotter mount is handed to the VM. `start` and `start_next` support it, and `restart` re-runs
`start_next` on the same sandbox, so a non-OCI rootfs survives a restart; an OCI
rootfs still uses the bundle prepared by `create`. The old
`RuntimeSandbox::restart` helper was removed because it re-created through
`create` and dropped the next-mode console and mounts.

A `disk_image` root boots as an OCI image does, on every system: the image is attached
read-only and the guest's agent puts the sandbox's own writable disk over it
([`sandbox-spec.md`](protocol/sandbox-spec.md#rootfsspec)). Cloud / shim impact: such a
spec started nowhere before, so none.

The runtime never re-owns or chmods the path it is given. On Linux without
`CAP_SETUID`, though, libkrun shows the files of a `local_dir` root as root's
(it keeps guest owners in an xattr, and these have none), so a workload with
another `user` cannot write to folders that were there before, its home
included. Folders the runtime makes for it (a missing home, mount targets) are
its own. A root host, such as a node agent or shim run as root, is unaffected.

### 3.3 Resident exec agent and workload stdin (Epic 178)

The exec channel is served by the guest `exec-agent` (a vsock server on port
1024, bridged to `<sandbox_dir>/exec.sock`). It runs **resident alongside the
PID-1 workload**, so exec works for a normal container that supplies a command
(`/bin/echo`, `/bin/sleep`, …), not only for the no-command case:

- The runtime exports `KRUN_EXEC_AGENT=/.nanosb-bin/exec-agent:<port>` in the next-mode
  env; the libkrun fork's init backgrounds the agent (it detaches from PID 1's
  session and silences its stdio) and PID 1 reaps it if it dies.
- The `hello` of the sandbox's supervisor advertises `exec` / `exec_pty` **only
  when the exec channel is configured** (`SandboxConfig.vsock_socket`), so a
  client can fail loudly instead of hitting a reset. The helper's does not
  depend on it (§2).
- The host exec client retries a new exec while the socket exists and the agent is
  still binding (back-off from 10 ms doubling to 500 ms), so a freshly booted
  sandbox is reliable.
- **Readiness.** The supervisor waits for a real handshake with the agent
  (`ExecClient::probe`), not just for the socket to exist. It records the
  result as `exec_ready` in `state.json`: an additive boolean that older state
  files read as `false`. It also restricts `exec.sock` to mode `0600`.
- **Supervisor identity.** With `supervisor_pid` the supervisor writes
  `supervisor_created`, its own process creation stamp (an opaque `u64` from
  the kernel: `GetProcessTimes` on Windows, `proc_pidinfo` on macOS,
  `/proc/<pid>/stat` ticks and the boot id on Linux). A client that must act
  on the recorded pid (the desktop's force stop on Windows) acts only when the
  live process's stamp is **equal**, so a reused pid is never signalled,
  whatever the clock did. The field is optional and additive: older files read
  as absent, it is omitted when unreadable, and the node agent and the shim,
  which read `state.json` only through `nanosb supervise`, need no change.
- **The guest agent is the runtime's.** Right before every boot (first start,
  in-place restart, a start after an update, a restored or forked sandbox) the
  supervisor puts the agent of the runtime it belongs to into
  `<sandbox_dir>/agent-bin/exec-agent`: an identical copy is left alone, another
  one is replaced by rename, and never while the sandbox's VM runs. A sandbox
  made by an earlier version therefore starts after an update; one whose records
  still name `/agent/exec-agent` is run with the agent in its own share, and
  `nanosb apply` takes both paths for the same configuration. A supervisor
  reads the agent once, when it starts: a restart in place keeps that one, also
  when an update has replaced the installed file. When the runtime's agent is
  missing or unreadable, the sandbox keeps its copy and the supervisor logs a
  warning. A node needs `exec-agent` where `nanosb supervise` already looks for
  it; nothing else changes for the node agent or the shim.
- **The user's home on a disk root.** Every boot prepares the root as guest
  root. Inside the spec `user`'s home, the directories it creates for mounts and
  the `workdir`, and what rootfs patches create, belong to that user; what the
  image ships keeps its owner. A symlink on the way to a mount, the home, the
  `workdir` or a patch is followed where the user cannot have made it (in a
  folder only root can write, or the same link is in the image), and where it
  leads to an existing place in the home on the sandbox's own disk (dotfiles
  setups), or in the same share. Anything else in the way is renamed to
  `<name>.nanosb-moved-<n>`, only on the sandbox's own disk and in a folder the
  user can write. **In a share nothing is removed, renamed, replaced or given
  another owner:** it holds the user's files on the host, such as a project
  mounted at the home. Only a missing folder for a mount is created there. If
  something is in the way, that one mount fails. Without a workload user every
  link is followed and nothing is moved.
- **Notices of a boot.** A mount that failed or an entry that was moved is in
  `state.json` `notices` (additive, strings), for as long as that run's state is
  kept, and in `supervisor.log`. At most 20, each one plain line of at most 300
  characters: guest text is cleaned before it is stored or shown, as are the VM's
  last log lines in `failure` and the Docker status. The CLI prints them (`run`, `restart`,
  `describe`), the TUI and the desktop show them.
- **Read-only mounts** (folders and single files) are read-only at the virtio-fs
  device, on the host's side: root in the guest can remount the share, but not
  write through it. A live read-only mount (`mount_add`) cannot be, so it is
  refused on Windows; macOS and Linux have no live mounts.
- **Single-file mounts** (`MountSpec.file`, `agent_config`, and a plain mount
  whose source is a file, such as a Pod's `/etc/hosts`). virtio-fs shares
  folders, so on every platform the file gets a folder of its own
  (`<bundle>/files`, for the user only), made on every boot and removed at stop:
  nothing beside the file is in the guest. In the guest the folder is mounted
  below `/.nanosb/mnt`, which only root can enter (0700, on every platform); the
  file is bound to its target from there. The host's folder holds a hard link,
  so changes show on both sides. **A file that the host replaces while the sandbox
  runs, as most editors do when they save, is another file from then on:** the
  guest keeps the old one until the next boot, and what it writes there is lost.
  A file that cannot be hard-linked (another disk, another user's file) is
  copied as of the boot when the mount is read-only, with a notice. When it is
  writable, a mount with `file: true` fails the start and says why; a plain one
  is left out, with a notice, and the start goes on.
  When a single mounted file is saved in place on the host, `stat`, and
  programs that read exactly the size `fstat` reports, can see the old size for
  up to 5 seconds; a plain read gets the whole file.
- **One writer for each disk image.** The host locks the user's disk images
  (`disk_image`, and what a VMDK or qcow2 refers to) for the life of the VM: a
  writable one for that sandbox alone, a read-only one together with other
  readers. A start that finds one locked otherwise fails and names the other
  sandbox. So a fork, or a restored snapshot, of a sandbox with a writable disk
  volume cannot run beside its source. (Up to v0.3.0 nothing kept two sandboxes from writing to one image,
  which destroys its file system.) A file system that cannot lock gives a notice,
  and the start goes on. On macOS and Linux the lock is an advisory one (`flock`)
  on the image file, held by the VM process. On Windows, and for an image on a
  Windows share (SMB/CIFS) from macOS or Linux, where a lock would keep the VM
  itself out, it is on a file under `$NANOSB_HOME/locks/disks`: another nanosandbox
  home, another computer or another path to the same file is not seen then.
- **Read-only disk images after a forced stop.** An ext4 image whose sandbox was
  killed has a journal to recover, and a read-only device cannot take that. It is
  mounted without the journal (`noload`) then, with a notice: files or folders can
  be damaged, and the last writes missing. Mounted writable, once no other sandbox
  uses it, it is repaired.
- **Open files.** Each file that a program has open in a share is an open file of
  the VM process, on Linux each file that the guest knows. The helper, the
  supervisor and the VM process raise their soft limit (`ulimit -n`; 256 for an app
  that macOS starts) to the hard one, on macOS at most `kern.maxfilesperproc`. A
  low hard limit gives a notice with the number, also in `nanosb doctor`.
- **What the host changes in a share.** The guest can go by what it knows for up
  to 5 s: `stat` can show the old size, or a file that was deleted, so `set -C` in
  a shell can say "File exists". On macOS and Linux, when
  the guest's kernel asks again, a file that was replaced by rename is described as
  the new one, unless a program in the sandbox has the old one open or another name
  the guest knows leads elsewhere. For a single mounted
  file (`file: true`), `fstat`, `SEEK_END` and `sendfile` can give the old size too.
  A change by a path (`chmod`, `chown`, `truncate`, `utimes`, xattrs) of a file
  that the host has replaced, while a program in the sandbox still has the old
  one open, can reach the old file: the guest's kernel sends such calls with the
  inode only, as it does for `fchmod`. A small patch to the guest kernel, so that
  calls by a descriptor pass its handle, would let the server tell them apart.
  What the host moves out of the share is gone for the guest, unless a program has
  it open. A network drive shared from macOS may give the number of a deleted file to
  a new one, and the guest can then take the one for the other.
- **Owners set by the spec.** `MountSpec.uid` / `gid` change the owner of the
  mounted folder or file itself, also on the host when that is a share. This is
  the one case in which a boot does so, because the spec asks for it. On a
  read-only mount they have no effect, and a notice says so.
- **What root writes to `/etc`** (`hostname`, `resolv.conf`, `passwd`, `group`,
  Docker's `daemon.json`) is written before the mounts. A file mounted over one
  of them is used as it is and never written. So a `daemon.json` of the user's
  replaces the pinned Docker storage settings (`data-root`, storage driver) too.
- **A start with a workload command.** The guest agent answers only once the
  workload's program was executed, so a sandbox that is `running` really runs it.
  A program that cannot be executed is a failed start (or restart), and the
  reason names it, however late its VM ends.
- **A workload that ends at once.** It may be over before the guest agent was
  asked. That sandbox has run: `create` and `start` succeed, and it is `stopped`
  with the workload's exit code (`state.json` `workload_ended`, additive). A VM
  that ended without running the workload is still a failed start: no firmware, a
  root that could not be set up, a program that does not exist (126, 127). The
  guest reports that the workload ran: on a disk root in a file of its boot
  root, on a directory root through libkrun (`krun_set_workload_ran_file`), which
  writes `<sandbox_dir>/workload-ran`, never a file in the directory. The
  supervisor removes it before each boot. So a container that fails at once ends
  `stopped` with its own code, also 125, 126 or 127. Where a directory root's
  init has no way to report it, only exit code 0 counts. The sign comes from the guest: a program in it can claim that the workload
  ran, which changes how the end of its own sandbox is recorded and nothing else.
  On a directory root the agent may answer before a program that does not exist has ended the VM.
- **A workload that ends on Windows with an isolated workspace.** The work is on
  the guest's disk alone, so the guest keeps the VM up after the workload ended
  (Windows only, isolated workspace only; the host sets
  `NANOSB_WORKLOAD_HOLD_SECS`, 120, in the guest agent's boot environment, never
  the workload's). The guest agent writes the workload's exit code to
  `<ran file>.ended` in the share that holds the ran sign; the supervisor then
  writes `state.json` with `workload_ended: true` and a notice that the work is
  being saved, saves it as a Stop does, writing a new word to `<ran file>.saving`
  every 2 s meanwhile (the guest holds on while that word changed within the last
  30 s by its own clock, 2 h at most),
  and writes `<ran file>.release`; the guest ends the VM with the workload's
  exit code, which stays the sandbox's. The guest ends the workload's process
  group first, reaps every orphan, and takes only a release written after its
  word. A host that does not answer within the 120 s leaves the run recorded as
  unsaved. One such save per run, and a complete one stands: neither the VM's end
  nor a Stop, Kill or Restart in the 20 s after the release saves again (the guest is on
  its way out, and a failure would be recorded over it); one that failed is tried
  again by them. A Stop or Restart during it ends it and keeps
  the guest held for its own save, a Kill releases it. A guest that runs on for
  more than 20 s after its release had said too early that its workload ended:
  the run is recorded as unsaved. From the guest's word until its VM is gone,
  the supervisor keeps `.saving` fresh, so a Stop's or Restart's own save holds
  the guest as long as it moves on. Processes outside the workload's group (an
  interactive shell's jobs, `setsid` daemons, containers under dockerd) can
  still write during the save; it takes what is there when it reads. macOS, Linux, the shared mode, the cloud node agent and the shim
  are unchanged, and so is the `SandboxSpec`.
- **A start only to save (Windows).** A `save-only` file in the sandbox's folder
  (written by the desktop's Save and remove) makes the next start boot without
  its workload, if that start comes within 2 minutes: the guest agent serves,
  `state.json` says so in a notice, and the stop after it saves. The file is
  used once, and removed by any start or by a Save and remove that failed.
- **Owners in shares.** On macOS and Linux, files that root left in the
  sandbox's own `state/` folders are given to the user at boot; the supervisor
  marks those shares (`ExtraMount.give`). A project or any other mounted folder
  is never walked or changed. On Windows every writable share is walked, because
  the host's files appear as root's in the guest: the boot costs at least one
  request to the share per file and folder. (On a Mac a project of 300,000 files
  took 19 s; Windows is not measured.)
- **Owners in shares on Windows.** NTFS has no POSIX owner. `krun.dll` with
  libkrun patch 0007 reports a file without a stored owner as the owner of its
  share's root. So the guest first makes the root of every writable share
  the spec's `uid` / `gid`, or the workload user's where one is not given,
  whoever owned it before (`give_root` in the guest plan; only the Windows
  driver sends it, so macOS and Linux are unchanged). Files that the host adds,
  replaces or saves while the sandbox runs are then the user's at once. The walk
  after it still gives the user what is stored as root's (`0:0`). An entry with
  another stored owner stays that owner's. Read-only shares are left alone, and
  an owner that cannot be changed is a notice, not a failed start. Without a
  workload user only the spec's `uid` / `gid` are applied. Limits:
  - For up to 5 s after an owner changed, `ls` may show the old one, calls for
    the owner only, such as `chmod`, can fail with `EPERM`, and access that was
    taken away can last. Access the user has now is not refused.
  - Of two running sandboxes with different users on one folder, each has the
    folder and the files without a stored owner. A file that one of them creates
    stays its own.
  - A **single file** mounted writable stays the user's (or the spec's owner's)
    when a program on the host saves it in place and drops the stored owner
    (`echo x> file` in `cmd`): the folder it is shared from has that owner too.
    A single file with another user's stored owner stays that user's.
  - A **live mount** (`mount_add`) comes through a share that stays root's. The
    supervisor has the guest agent give the folder (or file) and what is root's
    in it to the spec's `uid` / `gid`, else to the workload user, when it is
    added. What the host adds or replaces there later is root's.
  - **The guest agent and `krun.dll` ship together.** After an update, stop and
    start running sandboxes; a restart in place keeps the supervisor's old
    `krun.dll` and boots the new agent. A new agent with a
    `krun.dll` without 0007: files that the host adds or replaces are root's
    until the next boot, as before, and a second sandbox with another user takes
    the folder from the one that runs. An old agent with a `krun.dll` with 0007
    is worse than before: where the folder belongs to another user than this
    run's, or only `gid` is set, the user cannot write any file without a stored
    owner, and a restart does not help.
- **Sandboxes from builds between v0.3.0 and v0.4.0.** Their agents ran as root
  with `HOME=/root`. What an agent kept there (on the sandbox's own disk) is not
  moved to the user's home, and files it created in a mounted project may stay
  root's inside the guest: recreate such a sandbox, or copy the data with a root
  session.
- **Exec channel v2** (epic #288). The agent serves connections concurrently
  (up to 64) and only from the host vsock CID. A host may negotiate v2: binary
  framing, exact bytes, and persistent sessions that survive a disconnect. The
  host falls back to v1 for older agents, and a v1 host keeps working against
  a new agent. See [`protocol/exec-channel.md`](protocol/exec-channel.md). The
  node agent and the shim reach the guest only through `nanosb supervise`'s
  `ExecClient`, so they get the same negotiation with no change on their
  side.
- **Identity of exec and file verbs.** With a spec `user`, no `command` and no
  Docker, they run as that user with its home; beside a `command`, with Docker,
  or without a `user` they run as root. That is what v0.3.0 did without Docker.
  The guest agent of a disk root is always root and drops per request. A command
  without a `cwd` starts in the `workdir` as it is mounted. An exec request may set
  `workload_user: true` to run as the workload user (the uid/gid in
  `/.nanosb_user.json`) in every sandbox that has one: the TUI's and the
  desktop's agent terminals do. It is also an optional field of the wire
  `ExecRequest`. The node agent and the shim need no change: a Pod with a
  `command` keeps root exec, a spec without one gets its `user` again. With Docker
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
  └─ nanosb-host (spec→config, deploy, agent create path, supervisor client/state; no TUI, no FFI)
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
- ✅ **DSK-2** — the agent create path lives in `nanosb_host::agent`
  (`crates/host/src/agent/`): `deploy_plan_for`, `materialize_plan`,
  `extra_mounts_from_plan`, `prepare_agent_spawn`, project-mount setup,
  `spawn_supervisor_with_pid` / `spawn_supervisor_foreground` (explicit
  supervisor executable; `supervisor_exe_default()` = `NANOSB_BINARY_PATH`, else
  the current executable), and the blocking `create_agent` orchestration. It
  depends on `sandbox` with `default-features = false`, so it links no libkrun
  (`scripts/check-no-ffi.sh sandbox nanosb-host`). The TUI and `src/deploy.rs`
  call into it; the desktop app uses `create_agent`.
- ✅ **DSK-15** — the `nanosb apply` orchestration lives in
  `nanosb_host::apply` (`crates/host/src/apply.rs`): `resolve_agent_configs`
  (registry agents/skills), `plan_apply` (deploy plan + the
  created/recreated/started/unchanged action from `state.json`'s config hash —
  `config_hash`, the one function the supervisor also records it with (env
  and `nanosb.*` labels excluded; a pre-upgrade `legacy_config_hash` of the
  same config_json is accepted too) —
  the `--dry-run` answer), and the blocking `apply_planned` (stop → materialize
  → spawn with a `manifest` origin → wait for `Running`) behind an
  `ApplyBackend` seam. `nanosb apply` and the desktop's Import sandbox.yml both
  call it; `--prune` stays CLI-only.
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
  (`KRUN_EXEC_AGENT`); a supervisor advertises `exec` / `exec_pty` only when the
  channel is configured and the host client retries while the agent binds. See §3.3.

A host-side consumer (the shim) can depend on **`nanosb-protocol` +
`nanosb-host` only** — for spec→config conversion, exec-agent staging, and
supervisor control — with no TUI and no libkrun.

## 5. Where the source of truth lives

| Concern | Source |
|---------|--------|
| Wire protocol | `docs/protocol/protocol.md`, `crates/protocol` |
| Capabilities / handshake | `crates/protocol/src/hello.rs` |
| Config types (FFI-free) | `runtime/crates/runtime-config/src/lib.rs` |
| Host layer (client/state/spec/deploy/agent create path) | `crates/host/src/` |
