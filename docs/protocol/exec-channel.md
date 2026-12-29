# Exec channel (host ↔ in-guest exec agent)

The exec channel is the **private** link between the host and the guest
`exec-agent` (`guest/crates/exec-agent`). It carries `nanosb exec`, the TUI's
interactive agent terminals, guest filesystem calls and uploads. It is not the
public NDJSON protocol ([`protocol.md`](protocol.md)); SDKs never speak it
directly.

- **Transport.** The agent listens on vsock port 1024 inside the guest. libkrun
  bridges it to the host unix socket `<sandbox_dir>/exec.sock`. The supervisor
  chmods that socket to `0600` as soon as it appears.
- **Admission.** The agent serves only connections whose vsock peer is the host
  (CID 2). Connections from inside the guest (loopback CID 1) are closed. See
  [`../architecture/terminal-transport-security.md`](../architecture/terminal-transport-security.md).
- **Concurrency.** Each connection is served on its own thread, up to 64 at
  once. Connection 65 receives a v1 `error` event, `exec agent busy: too many
  connections`, and is closed. The host maps that to `ExecError::Busy`, which
  it retries.
- **Implementations.** The guest is `guest/crates/exec-agent/src/{serve,wire,process,session}.rs`.
  The host is `runtime/crates/runtime/src/exec.rs` (`ExecClient`). The shared
  codec is `crates/protocol/src/exec_v2.rs`, with `utf8_carry.rs` beside it.

## Version negotiation

Every connection starts in **v1**. A v2-capable host sends this as its first
v1 frame:

```json
{"type": "hello", "versions": [2, 1]}
```

| Guest | Reply (v1 frame) | Then |
|---|---|---|
| v2 agent | `{"type":"hello_ack","version":2}` | both sides switch to v2 framing |
| pre-v2 agent | `{"type":"error","message":…}` (it cannot parse the frame) | the host continues **in v1 on the same connection** |

So a new host works with an old guest, and an old host (which never sends
`hello`) works with a new guest. Set `NANOSB_EXEC_PROTOCOL=1` on the host to
never offer v2; this is an escape hatch. `ExecClient::probe()` performs the
handshake alone. The supervisor uses it as the readiness signal, and the result
is recorded as `exec_ready` in `state.json`.

## v1 framing

Each frame is a `u32` little-endian length followed by that many bytes of JSON.
The maximum frame is 64 MiB in both directions. The host rejects a larger
length from the header alone, without allocating.

| Direction | Frame |
|---|---|
| host → guest | `ExecRequest` `{id?, command, args, shell, cwd?, env, timeout_secs, rlimits, tty, cols, rows, workload_user?, agent_identity?}` starts a command, with the identity described in [Identity](#identity) |
| host → guest | control: `{"type":"stdin","data":…,"data_b64"?:…}`, `stdin_close`, `signal {signal}`, `resize {cols,rows}`, `kill` |
| host → guest | `FsRequest` (see [`protocol.md` §8](protocol.md#8-guest-filesystem-frames)) |
| guest → host | `started {pid}`, `stdout {data}`, `stderr {data}`, `exit {code}`, `error {message}`, `FsResponse` |

### Identity

Who a command, a session or a file operation runs as in the guest:

| Sandbox | By default | `workload_user: true` | `agent_identity: true` |
|---|---|---|---|
| spec `user`, no `command`, no Docker | the user | the user | the agent: root |
| spec `user` and a `command`, or Docker | root | the user | root |
| no spec `user` | root | root | root |

The agent of a disk root stays root, so it drops per request: a command gets
the user's uid, gid and home (`HOME` from `KRUN_HOME`), and its PTY and pipes
belong to that user. An `FsRequest` is not handed to that user's process: the
agent's thread takes the user's uid and gid for file access only (`setfsuid`),
so what it creates is the user's and permissions are checked as for the user,
while the process itself stays root. On a directory root the init starts the
agent as the user when it is the workload, and nothing can be asked back from it.
(With a shared volume or a required disk it stays root there too, to mount them, and
drops per request as on a disk root.)

`FsMkdir` and `FsWriteStreamOpen` take the optional `workload_user` as well: the
desktop's uploads into the user's home set it, so the pane's agent can edit them
in a Docker sandbox.

`agent_identity` is for the host's own work in the guest, on Windows: live
mounts, port relays, the isolated workspace's git, and the `su` an `exec` with
an explicit `user` starts from. No caller can ask for it by itself. All these
flags are optional, omitted = `false`.

On a disk root, a request that is to run as the workload user fails when that
user is not known; it never runs as root instead.

v1 strings are JSON, so they can't carry arbitrary bytes:

- **Output.** The guest decodes output with a carry-over UTF-8 decoder
  (`Utf8Carry`). A character split across reads is sent whole, and only bytes
  that really are invalid become `U+FFFD`.
- **Input.** When stdin bytes are not valid UTF-8, the host also sends
  `data_b64` (the exact bytes, base64). A guest that knows the field writes
  those bytes. An older guest ignores it and writes the lossy `data`.

## v2 framing

Each frame is `[kind: u8][flags: u8][len: u32 LE][payload]`. `flags` is
reserved and set to 0. The header and payload are always written with a single
`write`, so writers never interleave.

| Kind | Code | Dir | Payload |
|---|---|---|---|
| `REQ` | `0x01` | h→g | JSON `ExecRequest` |
| `STDIN` | `0x02` | h→g | raw bytes |
| `STDOUT` | `0x03` | g→h | raw bytes (PTY output in tty mode) |
| `STDERR` | `0x04` | g→h | raw bytes |
| `RESIZE` | `0x05` | h→g | JSON `{cols, rows}` |
| `SIGNAL` | `0x06` | h→g | JSON `{signal}` |
| `EXIT` | `0x07` | g→h | JSON `{code}` |
| `ERROR` | `0x08` | g→h | JSON `{message}` |
| `STARTED` | `0x09` | g→h | JSON `{pid}` |
| `STDIN_CLOSE` | `0x0A` | h→g | — |
| `KILL` | `0x0B` | h→g | —, or JSON `{id}` for the command of another connection |
| `FS_REQ` / `FS_RESP` | `0x10` / `0x11` | h→g / g→h | JSON `FsRequest` / `FsResponse` |
| `FS_DATA` / `FS_END` | `0x12` / `0x13` | — | reserved (not used yet) |
| `SESSION_OPEN` | `0x20` | h→g | JSON `{request: ExecRequest, policy: DetachPolicy}` |
| `SESSION_ATTACH` | `0x21` | h→g | JSON `{id, since}` |
| `SESSION_DETACH` | `0x22` | h→g | — |
| `SESSION_LIST` | `0x23` | h→g | — (reply `SESSION_LIST_RESP`) |
| `SESSION_CLOSE` | `0x24` | h→g | JSON `{id}` (reply `SESSION_INFO`) |
| `SESSION_INFO` | `0x25` | g→h | JSON `SessionInfo {id, pid, offset, ring_start, exited?, attached}` |
| `SESSION_LIST_RESP` | `0x26` | g→h | JSON `{sessions: [SessionInfo]}` |
| `FLUSH` | `0x30` | h→g | JSON `{hold}` (reply `FLUSHED`) |
| `FLUSHED` | `0x31` | g→h | JSON `{errors: [string], held}` |
| `QUIESCE` | `0x32` | h→g | JSON `{word, grace_secs}` (reply `QUIESCED`) |
| `QUIESCED` | `0x33` | g→h | JSON `{left: [string]}` |
| `CLOCK` | `0x34` | h→g | JSON `{unix_ms}` (reply `CLOCK_CHECKED`) |
| `CLOCK_CHECKED` | `0x35` | g→h | JSON `{off_ms, set, error?, late?}` |

There are three payload limits:

- Data kinds: 4 MiB.
- `FS_REQ`/`FS_RESP`: 64 MiB.
- Every other kind: 64 KiB.

A header over the limit closes the connection before the body is read. An
unknown kind gets an `ERROR` reply and the connection keeps serving. The host
skips unknown kinds it receives. These codes are pinned by
`v2_kind_codes_are_pinned`.

Host filesystem calls (`fs_*`, uploads) still use v1 framing. `FS_REQ` exists
so a v2 connection can make them, and streamed `FS_DATA` is reserved for later.

## Writing the disks before a stop (v2)

Before a stop, a kill, a restart or a snapshot the host sends `FLUSH`. The
agent writes what the guest keeps in memory to its file systems itself
(`syncfs` on each writable disk, the overlay root and the shares, then `sync`),
so the image need not have a `sync` program, and answers `FLUSHED` when it is
done: `errors` names what could not be written. With `hold: true` (a stop, a
kill, a restart: the VM ends right after) it also freezes each disk
(`FIFREEZE`): a program that writes after that waits until the VM ends, and is
never told that something is written which is then lost. `held` says whether
every disk could be frozen (a disk whose mount point another mount covers is
not). Disks are frozen in the reverse order of their mounting, the sandbox's own
disk last, so an image on a disk is frozen before the disk it lies on. One flush
runs at a time: the agent answers within 20 s whatever the file systems do (a
`sync` can wait for a network server that is gone), and a `FLUSH` while an
earlier one still runs gets an error at once.

The host waits 15 s for the answer (`exec_v2::FLUSH_WITHIN_SECS`; 1 s for a
kill, and only a sandbox with disks: what is in a share is with the host at
once). Every wait for a stop to end includes the 15 s.
After that, or with an error, the VM still stops, and the sandbox's notices say
that the last changes may be missing. An agent without `FLUSH` answers with an
`ERROR`; the host then runs the image's `sync` program as before, which holds
nothing and fails where there is none.

## Ending every program before the last save (v2)

On Windows, a sandbox with its workspace on its own disk is saved when it ends.
What a program writes after that save would stay in the sandbox alone, so before the
last part of it the host sends `QUIESCE`. The agent refuses every new command,
session and file request from then on (a command of the host's own names `word` in
`quiet_word`), sends SIGTERM (and SIGCONT) to every program, waits up to `grace_secs`, then sends
SIGKILL until none is left. Before that it takes the terminals from their sessions: the
kernel would send SIGHUP to the programs in a terminal when its first program or its
holder (tmux) ends, also while they save their work. They can go on reading and writing
there while the terminal's holder runs; once that has ended too, they get I/O errors.
`/dev/tty` is gone for them at once. (Where the agent may not do that, a program in a terminal
can still be ended by such a SIGHUP.) An interactive shell ignores SIGTERM: it gets
SIGHUP, as when its terminal closes, once nothing but such shells runs in its session, as it
passes it on to its jobs. It spares itself and what it was started
by: the VM's `init` and the boot, with which the VM would end. A boot that became the
workload itself is not ended, but named. `QUIESCED` names what still runs after 3 s more. It is never
undone: the VM ends next. An agent without `QUIESCE` answers with an `ERROR`, and the
save counts as incomplete.

## The guest's clock (v2)

A guest does not notice that its host slept, and would go on hours late. The
supervisor sends the host's time in `CLOCK`, on a connection of its own right after
the handshake, when its sandbox runs, every minute, and within a second after the host
woke up, its clock was set, or a paused sandbox was resumed. The agent sets the
guest's clock when that is off by more than a second, forward or back, and says in
`off_ms` how far it was ahead (behind: negative). A time that comes more than a second
after the handshake, by the guest's own count, waited while the VM was paused: it is
not used, and the answer has `late`. A guest that did not answer within half a second
is told again after 5 s.

A paused sandbox is not asked, and no second attempt is begun while one hangs. So the
clock of a resumed guest is right within about a second; when the pause began just
while the guest was being told, within about ten.

Only the host can ask for it: the agent takes connections from no program of the
guest. An agent without `CLOCK` answers `unknown frame kind`, and is not asked again;
after any other error (too many connections) it is. A
sandbox without an exec channel (`nanosb run` without `--exec`, an entry of
`nanosb apply` without Docker) has no agent that could set its clock, and an agent
that is not root (a folder as root, with a `user` and no `command`) may not.

## Persistent sessions (v2)

A plain `REQ` command is bound to its connection: it is SIGKILLed when the
connection closes. One that reads no input while more is on its way keeps the agent
from reading on, so it takes no `KILL` either, and libkrun on macOS does not tell
the guest that the host has closed a connection which has no credit left. The host
then ends it over another v2 connection: `KILL` with the `id` that its request
carried (`ExecClient::end`; additive, an older agent ignores both). With
`NANOSB_EXEC_PROTOCOL=1` there is no v2 connection, and such a command goes on until
it ends by itself or the sandbox stops.

A **session** (`SESSION_OPEN`) outlives its connection:

- **Replay ring.** Output also goes into a 1 MiB ring buffer. `offset` counts
  every output byte the session has produced, and `ring_start` is the offset of
  the oldest byte still held.
- **Detach.** When the connection closes or sends `SESSION_DETACH`, the process
  keeps running.
- **Attach.** `SESSION_ATTACH {id, since}` replies with `SESSION_INFO`, then
  every byte after `since` that is still in the ring, then the exit code if the
  process already exited, then live output. While the replay is sent, live
  output is held back, so nothing is duplicated or reordered.
- **One client at a time.** A session takes input only from the client attached to
  it. Once another connection has attached, the older one gets no more output, and
  the `STDIN`, `STDIN_CLOSE`, `RESIZE`, `SIGNAL` and `KILL` (without an `id`) that
  it still sends are ignored, the rest of a `STDIN` that waited for the program
  too. `SESSION_CLOSE` names its session, so any connection may send it.
- **Detach policy.** `{"mode":"keep_running","idle_limit_secs":N}` kills the
  process after N seconds detached (0 = never). `{"mode":"kill_after","grace_secs":N}`
  kills it N seconds after the last detach. A reaper runs every second.
- **Exited sessions.** A session that has exited and is detached is forgotten
  after 5 minutes.
- **Limit.** An agent has at most 16 sessions. A `SESSION_OPEN` beyond that forgets
  the session that exited first, or, when all of them still run, is answered with
  `ERROR` ("too many sessions") and `EXIT` 127, as any command that cannot start.
- **Process groups.** A tty session's process group is killed as a whole, so no
  orphan keeps the PTY open.

The TUI opens every interactive agent as a session with
`keep_running { idle_limit_secs: NANOSB_SESSION_IDLE_SECS }` (default 3600). It
re-attaches at three points:

- **Transient disconnect.** It attaches to the panel's session id from the last
  offset it displayed, so only the missed output is replayed.
- **`/reconnect`.** The screen is cleared, so it replays from `ring_start`.
- **Fresh attach to a running sandbox (e.g. after the TUI was killed).** It picks
  up the newest live, detached session with a full replay, instead of starting a
  second agent.

If the session is gone, or the guest predates v2, the TUI starts a new agent as
before.

## Compatibility matrix

| Host \ Guest | v1 agent (≤ 0.3.x) | v2 agent |
|---|---|---|
| ≤ 0.3.x host | v1 | v1 (no `hello` sent) |
| current host | v1 after the `hello` error; no sessions (TUI falls back to plain exec) | v2 with sessions |

Local CLI, the cloud node agent (`nanosb supervise --spec -`) and the
containerd shim all reach the guest through this same `ExecClient`. None of
them builds exec frames itself, so all three negotiate identically.
