# Nanosandbox Control Protocol

Version `1.0.0`. This is the wire contract between the `nanosb-runtime` helper
and every language SDK. It is the frozen reference for Epic 1 (Multi-language
Sandbox SDK). The authoritative implementation lives in
`crates/protocol/src/`; this document mirrors it and must stay in sync.

## 1. Substrate: helper-based, no C FFI

The substrate is a single slim helper process, `nanosb-runtime`. Every SDK is a
**thin protocol client** that talks to the helper over a local Unix socket. There
is no C FFI and no native addon in any SDK (decision D2). The C ABI is retired.

All planning stays in the helper. Clients send intent and receive results; they
never reimplement mount planning, agent command construction, or secret
resolution. One transport carries everything: `exec_stream`, `attach`,
`logs --follow`, and `fs` streams all ride the same socket.

## 2. Transport

- **Socket:** a Unix stream socket. Three well-known socket files are defined in
  `crates/protocol/src/lib.rs`:
  - `control.sock` — per-sandbox control socket, relative to a sandbox's state
    directory. It is served from the moment the supervisor writes `starting`;
    until the guest agent answers only `ping`, `status` and `stop` / `kill` /
    `remove` / `drain` are served, every other verb answers `invalid_state`
    ("… is starting") (see `docs/runtime-capability-contract.md` §3.1).
  - `exec.sock` — per-sandbox exec bridge socket.
  - `helper.sock` — the global helper daemon socket, relative to
    `$HOME/.nanosandbox`.
- **Framing:** newline-delimited JSON (NDJSON). One compact JSON message per
  line, terminated by `\n`. See `crates/protocol/src/frame.rs`.
- **Encoding:** binary payloads are carried as standard base64 (RFC 4648, `=`
  padding). The single implementation is in `crates/protocol/src/base64.rs`, so
  every helper and SDK agrees byte-for-byte.
- **Blank lines** are skipped (keep-alive). A clean EOF returns no frame. A
  malformed line is answered with a `bad_request` error.

## 3. Handshake: hello / version / capability

Every connection opens with a `hello` request. The helper replies with the
negotiated protocol version and the capability list it implements. Clients must
check capabilities before calling an optional verb.

### `hello` request

```json
{
  "type": "hello",
  "client": "nanosb-sdk-python",
  "sdk_version": "0.1.0",
  "protocol_min": "1.0.0",
  "protocol_max": "1.0.0",
  "accept_unknown_capabilities": true
}
```

- `client` — client identity (informational).
- `sdk_version` — client version (informational).
- `protocol_min` / `protocol_max` — inclusive range of protocol versions the
  client understands. The helper negotiates a version in the intersection.
- `accept_unknown_capabilities` — optional, default `false`. `true` says the
  client ignores capability strings it does not know, so the helper may
  advertise capabilities added after 0.3.0 (today: `images`, `fs_write_relay`, `host_volumes`). A hello without
  it gets only the capabilities a 0.3.0 client knows. Additive: it never
  changes the protocol version.

### `hello_ok` response

```json
{
  "type": "hello_ok",
  "protocol": "1.0.0",
  "helper_version": "0.3.0",
  "capabilities": ["lifecycle", "exec", "fs", "logs", "metrics", "volumes", "secrets", "snapshots", "pause", "restart", "networking", "handles", "ephemeral", "signal", "wait", "exec_pty", "images", "fs_write_relay", "host_volumes"]
}
```

### Capabilities

Clients gate optional verbs on these. The full set (`Capability::all()`):

| Capability | Verbs it gates |
|---|---|
| `lifecycle` | create/start/stop/kill/remove/get/list/modify/drain/touch/ping |
| `exec` | exec / exec_stream / shell / attach |
| `fs` | fs/* verbs |
| `logs` | logs (+ follow + cursor) |
| `metrics` | metrics / metrics_stream |
| `volumes` | volumes/* verbs |
| `secrets` | secrets/* verbs |
| `snapshots` | snapshot/* verbs |
| `pause` | pause / resume |
| `restart` | restart |
| `networking` | publish TCP/UDP ports + policy passthrough |
| `handles` | labels + handles |
| `ephemeral` | ephemeral sandboxes |
| `signal` | reserved — never advertised. `kill` accepts only `SIGTERM`/`SIGKILL` |
| `wait` | blocking `wait` verb |
| `exec_pty` | tty `exec_stream` + live stdin/`exec_resize` frames |
| `images` | `image_list` / `image_pull` / `image_remove` / `image_prune` — advertised by the `nanosb-runtime` helper only, never by a sandbox supervisor |
| `fs_write_relay` | `fs_write_stream` through the `nanosb-runtime` helper relays the client's `fs_data` frames (a 0.3.0 helper does not, so an upload through it hangs) — advertised by the helper only; clients gate uploads through the helper on it |
| `host_volumes` | `volume_create` / `volume_list` / `volume_get` / `volume_remove` **without** a sandbox `name`, served by the `nanosb-runtime` helper from the host registry (an older helper answers "sandbox name is required") — advertised by the helper only; clients gate the name-less form on it |

Clients must **ignore capability strings they do not know**: new
capabilities are additive and never change the protocol version. Rust clients
up to and including 0.3.0 (`nanosb-protocol` ≤ 0.3.0 — the `nanosb` CLI/TUI,
the Rust SDK) reject an unknown capability in `hello_ok`, so the helper
withholds every capability added after 0.3.0 (today: `images`, `fs_write_relay`, `host_volumes`) unless the
`hello` sent `accept_unknown_capabilities: true`. Clients built from this
release on (`HelloRequest::new` in `nanosb-protocol`, and so `nanosb-client`,
the Rust SDK, the desktop app and the CLI) opt in. The other language SDKs
keep capabilities as plain strings and tolerate unknown ones; they may send
`accept_unknown_capabilities: true` to see `images`.

Version comparison is numeric segment-by-segment (`cmp_version`); a client's
range intersects a server version via `version_in_range`.

## 4. Verbs

`Request` is client → helper; `Response` is helper → client. Both are
serde-tagged by `"type"` with `snake_case` variant names. One request yields one
immediate `Response`; verbs that stream then emit additional `Guest` / `Event`
frames terminated by an exit/done (see §6).

Sandbox-scoped verbs carry an optional `name`. On a per-sandbox socket the name
may be omitted (the socket is already bound to one sandbox); on the global
helper socket it is required.

### 4.1 Request verbs

The complete inventory, matching `crates/protocol/src/verbs.rs` 1:1.

| `type` | Payload | Capability |
|---|---|---|
| `hello` | `HelloRequest` | — |
| `ping` | — | lifecycle |
| `status` | `{ name? }` | lifecycle |
| `create` | `CreateRequest { spec: SandboxSpec }` | lifecycle |
| `start` | `{ name? }` | lifecycle |
| `restart` | `{ name? }` | restart |
| `stop` | `{ name?, force }` | lifecycle |
| `kill` | `{ name?, signal? }` — `signal` is a selector: `SIGTERM` graceful, `SIGKILL`/none force; anything else is `unsupported` | lifecycle |
| `wait` | `{ name?, timeout_secs? }` | wait |
| `remove` | `{ name?, force }` | lifecycle |
| `get` | `{ name }` | lifecycle |
| `list` | `{ all, limit?, cursor?, label? }` | lifecycle |
| `modify` | `{ name?, spec: ModifySpec }` | lifecycle |
| `drain` | `{ name? }` | lifecycle |
| `touch` | `{ name? }` | lifecycle |
| `pause` | `{ name? }` | pause |
| `resume` | `{ name? }` | pause |
| `exec` | `ExecRequest` | exec |
| `exec_stream` | `ExecRequest` | exec |
| `exec_input` | `{ data }` — live stdin for a tty `exec_stream` | exec |
| `exec_resize` | `{ cols, rows }` — PTY resize for a tty `exec_stream` | exec |
| `shell` | `ShellRequest` | exec |
| `attach` | `{ name? }` | exec |
| `attach_input` | `{ data }` | exec |
| `attach_resize` | `{ cols, rows }` | exec |
| `fs_read` | `FsPathSpec` | fs |
| `fs_read_to_string` | `FsPathSpec` | fs |
| `fs_write` | `FsWriteSpec` | fs |
| `fs_write_stream` | `FsWriteStreamSpec` | fs |
| `fs_data` | `{ data_base64, eof }` | fs |
| `fs_list` | `FsPathSpec` | fs |
| `fs_stat` | `FsPathSpec` | fs |
| `fs_exists` | `FsPathSpec` | fs |
| `fs_mkdir` | `FsMkdirSpec` | fs |
| `fs_remove` | `FsPathSpec` | fs |
| `fs_remove_dir` | `FsRemoveDirSpec` | fs |
| `fs_copy` | `FsCopySpec` | fs |
| `fs_rename` | `FsCopySpec` | fs |
| `fs_copy_from_host` | `FsTransferSpec` | fs |
| `fs_copy_to_host` | `FsTransferSpec` | fs |
| `logs` | `LogsSpec` | logs |
| `metrics` | `{ name? }` | metrics |
| `metrics_stream` | `{ name?, interval_ms? }` | metrics |
| `volume_create` | `VolumeCreateSpec` | volumes |
| `volume_list` | `{ name? }` | volumes |
| `volume_get` | `VolumeRef` | volumes |
| `volume_remove` | `VolumeRef` | volumes |
| `mount_add` | `MountAddSpec` | volumes |
| `secret_set` | `SecretSetSpec` | secrets |
| `secret_list` | `{ name? }` | secrets |
| `secret_remove` | `SecretRef` | secrets |
| `snapshot_create` | `SnapshotCreateSpec` | snapshots |
| `snapshot_list` | — | snapshots |
| `snapshot_restore` | `SnapshotRestoreSpec` | snapshots |
| `snapshot_fork` | `SnapshotRestoreSpec` | snapshots |
| `snapshot_remove` | `{ snapshot }` | snapshots |
| `image_list` | — | images |
| `image_pull` | `ImagePullSpec` — streams progress (§6) | images |
| `image_remove` | `ImageRemoveSpec` | images |
| `image_prune` | — | images |

### 4.2 Response variants

The complete inventory, matching `crates/protocol/src/verbs.rs` 1:1.

| `type` | Payload |
|---|---|
| `hello_ok` | `HelloResponse` |
| `pong` | `{ version }` |
| `ok` | `{ version }` |
| `error` | `ProtocolError { code, message }` |
| `status` | `{ state, pid?, exit_code?, started_at?, config_hash? }` |
| `wait` | `{ exit_code, exited_at_ms, state }` |
| `sandbox` | `SandboxInfo` |
| `list` | `SandboxList` |
| `exec_result` | `ExecResult` |
| `fs_data` | `{ data_base64, eof }` |
| `fs_content` | `{ content }` |
| `fs_entries` | `{ entries: [FsEntry] }` |
| `fs_stat` | `FsStat` |
| `fs_exists` | `{ exists }` |
| `metrics` | `Metrics` |
| `logs` | `{ lines: [LogLine], next_cursor? }` |
| `volumes` | `{ volumes: [VolumeInfo] }` |
| `volume` | `VolumeInfo` |
| `secrets` | `{ secrets: [SecretEntry] }` |
| `snapshot` | `SnapshotInfo` |
| `snapshots` | `{ snapshots: [SnapshotInfo] }` |
| `images` | `{ images: [ImageInfo] }` |
| `image_pruned` | `ImagePruneResult` |
| `guest` | `GuestEvent` |
| `event` | `StreamEvent` |

### 4.3 Request payload structs

These are the body types referenced above.

**`ExecRequest`** — `{ name?, command, args, cwd?, env, user?, shell,
timeout_secs?, stdin?, rlimits, tty?, cols?, rows? }`. `shell: true` runs the
command through a shell. `tty: true` allocates a PTY (initial size `cols`×
`rows`) and makes `exec_stream` a bidirectional session (see §6).

**`ShellRequest`** — `{ name?, script, cwd?, env, user?, timeout_secs? }`.

**`FsPathSpec`** — `{ name?, path, offset?, length? }`. For `fs_read`,
`offset`/`length` select a window clamped to the end of the file: a `length`
past the end returns the rest of the file, an `offset` past the end returns no
bytes.
Runtimes whose guest exec agent predates this clamp return **no bytes** for a
window that runs past the end of the file; the fix ships with the next runtime
bundle / exec-agent release.

**`FsWriteSpec`** — `{ name?, path, data_base64, append, mode? }`.

**`FsWriteStreamSpec`** — `{ name?, path, append, mode? }`. The opening frame of
a streamed write; `fs_data` frames follow.

**`FsMkdirSpec`** — `{ name?, path, recursive, mode? }`.

**`FsRemoveDirSpec`** — `{ name?, path, recursive }`.

**`FsCopySpec`** — `{ name?, from, to }` (used by both `fs_copy` and
`fs_rename`).

**`FsTransferSpec`** — `{ name?, host_path, guest_path }` (used by
`fs_copy_from_host` / `fs_copy_to_host`).

**`LogsSpec`** — `{ name?, follow, tail?, cursor?, source? }`.

**`VolumeCreateSpec`** — `{ name?, volume: VolumeSpec }`.

**`VolumeRef`** — `{ name?, volume }`.

The volume registry is host-wide (`$NANOSB_HOME/volumes`), so `name` on
`volume_create` / `volume_list` / `volume_get` / `volume_remove` only picks
which sandbox's supervisor answers. Without `name` the runtime helper serves
the host registry directly, with no sandbox running; the responses and errors
are the same (`volume_create` of a taken name → `invalid_state`, unknown
volume → `not_found`), except that the helper refuses `volume_remove`
(`invalid_state`, naming the sandboxes) while a running sandbox mounts the
volume's backing path. That running-mount refusal applies only to the
helper's name-less `volume_remove`; a supervisor (a request with `name`)
removes as before. The helper advertises the name-less form with the
`host_volumes` capability. `mount_add` always needs a sandbox.

**`MountAddSpec`** — `{ name?, mount: MountSpec }`.

**`SecretSetSpec`** — `{ name?, key, value }`.

**`SecretRef`** — `{ name?, key }`.

**`SnapshotCreateSpec`** — `{ name?, dest?, include_memory }`.

**`SnapshotRestoreSpec`** — `{ snapshot, name }` (used by both
`snapshot_restore` and `snapshot_fork`).

**`ImagePullSpec`** — `{ reference }`.

**`ImageRemoveSpec`** — `{ reference, force }`. `force` defaults to `false`.

## 5. Shared message types

Defined in `crates/protocol/src/types.rs`. These are language-neutral and do not
depend on the runtime crate.

- **`SandboxState`** — `starting` | `running` | `stopped` | `error`.
- **`SandboxInfo`** — `{ name, state, image, pid?, exit_code?, started_at?,
  config_hash?, detached, ephemeral, labels }`.
- **`ExecResult`** — `{ exit_code, stdout, stderr, duration_ms }`.
- **`Stream`** — `stdout` | `stderr`.
- **`FsEntry`** — `{ name, path, is_dir, is_symlink, size, mode? }`.
- **`FsStat`** — `{ path, is_dir, is_symlink, size, mode?, modified_ms? }`.
- **`Metrics`** — `{ cpu_percent, memory_used_bytes, memory_total_bytes,
  disk_used_bytes, disk_total_bytes, net_rx_bytes, net_tx_bytes, timestamp_ms }`.
- **`LogLine`** — `{ cursor, timestamp_ms, source, data }`. `cursor` is
  monotonic; the client passes it back to resume after this line.
- **`LogSource`** — `stdout` | `stderr` | `pty` | `system`.
- **`MountSpec`** — `{ host_path, guest_path, readonly, mount_type, file, tmpfs,
  disk_image?, options, uid?, gid? }`.
- **`MountType`** — `bind` | `virtiofs` | `tmpfs`.
- **`PortPublish`** — `{ host_port, container_port, protocol, bind_address? }`.
  `protocol` defaults to `"tcp"`.
- **`NetworkSpec`** — `{ enabled, mode?, scope?, publish, dns, dns_zones,
  policy? }`. `enabled` defaults to `true` (sandbox egress on). This is the
  Epic 1 **config surface**; enforcement is Epic 3.
- **`Rlimit`** — `{ resource, soft?, hard? }`.
- **`PullPolicy`** — `always` | `missing` | `never`.
- **`VolumeSpec`** — `{ name, dir?, disk_image?, fstype?, quota_bytes? }`.
- **`VolumeInfo`** — `{ name, dir?, disk_image?, fstype?, used_bytes }`.
- **`SecretEntry`** — `{ key, value? }`. Values are never returned in responses
  and never persisted.
- **`SnapshotInfo`** — `{ id, sandbox, image?, path?, hash?, created_at_ms,
  includes_memory }`.
- **`ImageInfo`** — `{ reference, digest, size_bytes, pulled_at_ms, used_by,
  used_by_unknown? }`. `reference` is fully qualified
  (`docker.io/library/alpine:3.20`); `used_by` names every sandbox (running or
  stopped) whose persisted config uses the image. `used_by_unknown` (optional,
  omitted when `false`) says `used_by` may be incomplete: a sandbox dir has no
  readable `config.json` (a create in progress), so the helper cannot tell
  which image it uses.
- **`ImagePullProgress`** — `{ layer, current, total, done }`: bytes of one
  layer (blob digest) received so far; `done` marks that layer complete.
- **`ImagePruneResult`** — `{ removed: [reference], freed_bytes }`.
- **`ModifySpec`** — `{ idle_timeout_secs?, max_duration_secs?, labels }`.
- **`SandboxSpec`** — the full creation spec: `{ name?, image, cpus?,
  memory_mb?, env, mounts, network, workdir?, timeout_secs?, user?, home?,
  command?, command_args, rlimits, labels, ephemeral, pull_policy, scripts,
  detached, replace, hostname?, secret_env }`.
- **`SandboxList`** — `{ sandboxes: [SandboxInfo], next_cursor? }`.
- **`GuestEvent`** — `{ event: started | stdout | stderr | exit | error }`:
  `started { pid }`, `stdout { data }`, `stderr { data }`, `exit { code }`,
  `error { message }`.

## 6. Streaming semantics

Streaming verbs receive an opening ack, then frames until a terminal frame.

The streaming verbs are: `exec_stream`, `attach`, `metrics_stream`, `logs` with
`follow: true`, `image_pull`, and `fs_write_stream` (+ its `fs_data` body
frames).

The contract:

1. The client sends the request.
2. The helper answers an opening ack `{"type":"ok","version":"1.0.0"}` (or an
   `error`).
3. The helper then emits frames until a **terminal frame**:
   - `{"type":"guest","event":"exit"|"error",...}` for exec/attach streams.
   - `{"type":"event","event":"done"}` for logs-follow / metrics_stream /
     image_pull (a failed pull ends with an `error` frame instead).
4. The client must not send another request on the same connection until the
   stream has terminated.

**Interactive carve-out.** A tty `exec_stream` (`ExecRequest.tty: true`) is
bidirectional: after the opening ack the client may interleave `exec_input`
(live stdin) and `exec_resize` (PTY size) request frames, each answered with an
`ok` ack, until the terminal `guest exit`/`error` frame. This is the same
client→server-frame pattern already used by `fs_write_stream`. These frame
types are only valid during a tty `exec_stream`; sent standalone they answer
`invalid_state`.

### Exit-code contract

A sandbox is `starting → running → (stopped | error)`. A **terminal** state
(`stopped`/`error`) always carries an `exit_code` and an exit timestamp; the
`wait` response and the persisted `state.json` report both. A supervisor or VM
that dies without a clean exit is reconciled to a deterministic terminal code
(`128 + signal`, e.g. `137` for `SIGKILL`; `255` when unknowable) — a sandbox is
never left stuck in `running`.

While `starting`, the persisted `state.json` may also carry an optional `boot`
object with the current boot phase (`image`, `rootfs`, `network`, `vm`,
`guest`); it is omitted once the sandbox is `running` or terminal. See
`docs/runtime-capability-contract.md` §3.1. It is a file field only: no
protocol frame changes.

`fs_write_stream` is the inverse: the client sends the opening request, reads
the ack, then sends one `fs_data` frame per chunk (each answered with an `ok`
ack), the last with `eof: true`.

### restart

`restart` re-boots a sandbox while keeping its identity (same name and sandbox
directory). Two paths, chosen by the caller:

- **Running sandbox** — the supervisor answers it in process: it writes
  `starting`, stops the VM (sending `SIGCONT` first if it was paused), re-boots
  from the same config, swaps the console pipes in place, resets the exec
  session, and writes `running` with a new pid. The supervisor process and the
  control socket stay alive, so an attached client keeps its connection.
- **Stopped sandbox** — the supervisor for a stopped sandbox has already exited
  and removed its control socket. The long-lived helper (`nanosb-runtime`)
  serves `restart` (and `start`) by spawning a fresh supervisor from the
  persisted `deploy.json`, then answering once the sandbox is `running`.

In both cases `running → starting → running` is observable; a boot failure
leaves the sandbox in `error` and the request returns an `internal` error.
`stop` keeps the sandbox directory (and therefore its persisted spec);
`nanosb gc` may reclaim it, after which `restart`/`start` answer
`invalid_state` because there is no spec left to boot.

### images

`image_*` verbs operate on the helper's shared OCI image cache
(`~/.nanosandbox`). `image_pull` acks, then emits `event: image_pull` frames
until `event: done`. **Closing the connection cancels the pull**: the helper
notices the hang-up, aborts the download tasks and removes their temp files;
an image's cache entry (its manifest) is written only after every blob is
downloaded and verified, so a cancelled pull leaves nothing marked as cached.

`image_remove` answers `invalid_state` (naming the sandboxes) when any sandbox,
running or stopped, uses the image; `force: true` removes it anyway **unless a
running sandbox uses it**, which is always refused. Removing deletes the
cache entry plus the blobs, decompressed layers and golden rootfs no other
cached image references. `image_prune` removes every image no sandbox uses and
reports the bytes actually freed. `used_by` is computed from the sandbox
configs in the helper's state dir. Supervisors answer these verbs
`unsupported`.

References are normalized the way sandbox configs are (`normalize_image`:
agent short names such as `claude` resolve to the agent image registry, other
bare names to `docker.io/library/`), so `image_pull claude` and a config that
says `claude` name the same image.

`image_list` tolerates such a config-less sandbox dir: it lists every image
with `used_by_unknown: true` instead of failing. Removal **fails closed**:
`image_remove` and `image_prune` answer an error and
delete nothing when the helper cannot tell which images are in use — the
sandboxes dir cannot be read (`io`), or a sandbox dir has a missing,
unreadable or half-written `config.json` (`invalid_state`, naming the dir). A
sandbox whose `state.json` cannot be parsed counts as running. They also
refuse (`invalid_state`) when the helper's state root (`$NANOSB_HOME`) is not
the image cache's root (`~/.nanosandbox`), since sandboxes under the other
root would be invisible to `used_by`.

**Cache lock.** Every pull — `image_pull` and the pull a sandbox create does —
holds an advisory `flock` on `~/.nanosandbox/images.lock` **shared** from its
cached-layer check through its manifest write (pulls are safe with each other:
each blob lands by atomic rename). `image_remove` / `image_prune` take it
**exclusively** and run the in-use scan and the deletions inside it, so a
pull can never count a blob as cached that removal then deletes. Removal waits
up to 10 s for running pulls, then answers `invalid_state` ("the image cache
is busy"). Remaining window: after its pull, a create extracts the rootfs
outside the lock; it is protected only because the sandbox's `config.json`
already exists by then and marks the image in use. A sandbox created by a
front end that pulls before writing `config.json` into this state dir is not
protected during that gap.

### `StreamEvent`

A generic stream event, tagged by `event`:

| `event` | Payload |
|---|---|
| `log` | `LogLine` |
| `metrics` | `Metrics` |
| `image_pull` | `ImagePullProgress` |
| `done` | — (the stream ended cleanly) |

## 7. Error codes

Defined in `crates/protocol/src/error.rs`. `ProtocolError` is
`{ code, message }`; `code` is a stable, language-neutral string SDKs may branch
on.

| Code | Meaning |
|---|---|
| `bad_request` | The request could not be parsed / is malformed. |
| `incompatible_version` | The protocol version is incompatible. |
| `not_found` | The named sandbox does not exist. |
| `invalid_state` | The sandbox exists but is not in a state to serve the request. |
| `unsupported` | The requested verb is not supported by this helper build. |
| `unauthorized` | Authentication / authorisation failure. |
| `timeout` | A timeout elapsed. |
| `transport` | The underlying transport (socket) failed. |
| `io` | An I/O or filesystem error occurred. |
| `internal` | Anything else; see `message`. |

## 8. Guest filesystem frames

Defined in `crates/protocol/src/guest_fs.rs`. These ride the same
length-prefixed JSON transport as exec, so `fs` works even with networking
disabled. Both the in-guest exec-agent and the host (`runtime::exec`) use this
single definition.

### `FsRequest` (tagged by `type`)

| `type` | Payload |
|---|---|
| `fs_read` | `{ path, offset?, length? }` |
| `fs_write` | `{ path, data_base64, append, mode? }` |
| `fs_write_stream_open` | `{ path, append, mode? }` — opens a streamed write; the agent keeps the handle open across the following `fs_write_chunk` frames until `fs_write_close`. |
| `fs_write_chunk` | `{ data_base64 }` — one chunk of a streamed write. |
| `fs_write_close` | — flush and close the open streamed write. |
| `fs_list` | `{ path }` |
| `fs_stat` | `{ path }` |
| `fs_exists` | `{ path }` |
| `fs_mkdir` | `{ path, recursive, mode? }` |
| `fs_remove` | `{ path }` |
| `fs_remove_dir` | `{ path, recursive }` |
| `fs_copy` | `{ from, to }` |
| `fs_rename` | `{ from, to }` |

### `FsResponse` (tagged by `type`)

| `type` | Payload |
|---|---|
| `fs_data` | `{ data_base64 }` |
| `fs_entries` | `{ entries: [FsEntry] }` |
| `fs_stat` | `{ stat: FsStat }` |
| `fs_exists` | `{ exists }` |
| `ok` | — |
| `error` | `{ message }` |

## 9. Deliberate divergences

- **SSH is removed.** There is no `ssh` verb. Use `exec` / `attach` instead.
  SSH was a network-reachable surface that was deliberately dropped; `attach`
  over the console/vsock channel is arguably more secure because it exposes no
  network listener.
- **Networking enforcement is Epic 3.** This protocol carries only the
  networking **config surface** (`NetworkSpec`: published ports, DNS, policy
  passthrough). The enforcement engine (policy, allowlists, DNS/TLS
  interception, rate limits, interface overrides, host CA trust, host access,
  NAT64) is Epic 3 — Runtime Networking & Isolation.