# Nanosandbox Control Protocol

Version `1.0.0`, with the additive revision `1.1.0` (negotiated in `hello`; it
only lets the capability list carry `docker` / `docker_bridge` / `activity_host` / `kernel_sensor`). This is the wire contract between the `nanosb-runtime` helper
and every language SDK. It is the frozen reference for Epic 1 (Multi-language
Sandbox SDK). The authoritative implementation lives in
`crates/protocol/src/`; this document mirrors it and must stay in sync.

## 1. Substrate: helper-based, no C FFI

The substrate is a single slim helper process, `nanosb-runtime`. Every SDK is a
**thin protocol client** that talks to the helper over a local socket (a Unix
socket; a named pipe on Windows, §2.1). There is no C FFI and no native addon in any SDK (decision D2). The C ABI is retired.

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
    ("… is starting") (see `docs/runtime-capability-contract.md` §3.1). While
    the sandbox stops, `wait` is served beside those, and every other verb
    answers `invalid_state` ("… is stopping").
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

On Windows the same endpoint paths name **named pipes** instead of Unix
sockets (§2.1). Framing, encoding and every message are identical; only the
dial differs.

### 2.1 Windows endpoint (named pipe)

The reference implementation is `nanosb_platform::local` (Windows:
`crates/platform/src/local_windows.rs`); every SDK must behave the same way.
An endpoint is still identified by a **filesystem path** (`helper.sock`,
`control.sock`, the path printed by `nanosb-conformance`, the `--socket` of
`nanosb-runtime serve`), so APIs, configs and docs keep one path type on every
OS.

**Pipe name.** The path maps to

```
\\.\pipe\nanosb-<h>
```

where `<h>` is the first 16 lowercase hex characters (the first 8 bytes) of
the SHA-256 of the UTF-8 bytes of the *normalised path*:

1. **Absolute.** If the path is absolute it is used as is — no `.`/`..`
   collapsing, no case or separator changes yet. A path is absolute when,
   after reading `/` as `\`, it starts with `\\` (UNC `\\server\share`,
   verbatim `\\?\`, device `\\.\`) or with a drive letter, `:` and a
   separator (`C:\`). Anything else (`helper.sock`, `.\x`, `\x`, `C:x`) is
   resolved against the current directory with `GetFullPathNameW`
   semantics (Rust `std::path::absolute`). Clients should pass absolute
   paths; every path the helper, the CLI and the harness print is absolute.
2. **Separators.** Replace every `/` with `\`.
3. **Verbatim prefix.** `\\?\UNC\server\…` becomes `\\server\…`; any other
   leading `\\?\` is removed (`\\?\C:\x` → `C:\x`).
4. **Case.** Lowercase the whole string with the Unicode default *full*
   lowercase mapping, as Rust's `str::to_lowercase`: `İ` (U+0130) becomes
   `i̇` (`i` U+0069 + U+0307), and a capital sigma `Σ` becomes final `ς` only
   when it ends a word (preceded by a cased letter and not followed by one,
   skipping case-ignorable characters such as `.` and `'`), else `σ`.
   Python `str.lower`, JavaScript `toLowerCase` and Java
   `toLowerCase(Locale.ROOT)` do exactly this. Ruby `downcase` maps `İ` but
   has no final-sigma rule, and Go and .NET lowercase per code point; those
   three SDKs add the missing cases themselves.
5. **Hash.** SHA-256 over the UTF-8 encoding; hex-encode the first 8 bytes.

Test vectors: [`sdk/conformance/windows-endpoint-vectors.json`](../../sdk/conformance/windows-endpoint-vectors.json)
(`path` → `normalized` → `pipe`). Every SDK's unit tests check all of them on
every OS, and `crates/client/tests/windows_endpoint_vectors.rs` checks them
against `endpoint_name` on Windows. Two of them for reference:

| Path | Pipe |
|---|---|
| `C:\Users\alice\.nanosandbox\helper.sock` (also `c:/users/alice/.nanosandbox/helper.sock`, `\\?\C:\Users\alice\.nanosandbox\helper.sock`) | `\\.\pipe\nanosb-535010f17aeef87b` |
| `\\?\UNC\fileserver\share\nanosb\helper.sock` | `\\.\pipe\nanosb-c8d731b7e0d01b9d` |

**Endpoint file.** A server creates the pipe first and then an empty file at
the endpoint path, and removes that file before it stops serving. A client
**must** fail with "not found" (the `ENOENT` of a Unix socket) when no file
exists at the path, without opening the pipe: a pipe instance can outlive its
server for a moment, and the file is what says the endpoint is live.

**Dial.** Open the pipe name with `CreateFileW(GENERIC_READ | GENERIC_WRITE,
OPEN_EXISTING)` in byte mode, requesting identification-level impersonation
(`SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION`) so the server can learn
who the client is but never act as it. If the open fails with
`ERROR_PIPE_BUSY` (231), wait with `WaitNamedPipeW` and retry, for up to 5
seconds in total, then fail with a timeout. A pipe is full duplex: clients
that read and write the same connection from different threads (streaming
stdin, attach) must use overlapped or asynchronous I/O, because synchronous
I/O on one handle is serialised by Windows and a blocked read would stall
every write. Runtimes that cannot set the impersonation level (Node.js
`net.connect`, Java channels) open the pipe with their default; their
identity check below still applies before any byte is sent.

**Server identity check.** Before writing the first byte (the `hello`), the
client **must** establish that the server runs as the **same Windows user**
as the client, and otherwise close the connection and fail with a
permission error naming the pipe. A different user could otherwise create
the pipe name first (it is derived from a predictable path) and receive the
client's requests, including secrets. The server side of this is the pipe's
security descriptor: `nanosb-runtime` and the harness create every pipe with
the user as **owner** and a protected DACL with a single allow ACE for that
user, and they reject remote clients. The reference check
(`verify_server_user`) is:

1. `GetNamedPipeServerProcessId` on the connected handle →
   `OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION)` → `OpenProcessToken` →
   `GetTokenInformation(TokenUser)`. If this succeeds, accept if and only if
   that SID equals the client's own token user SID.
2. If step 1 fails with `ERROR_ACCESS_DENIED` (5) — a same-user server
   running elevated, seen from a non-elevated client — read the **owner SID**
   of the pipe (`GetSecurityInfo(handle, SE_KERNEL_OBJECT,
   OWNER_SECURITY_INFORMATION)`) and accept if and only if it equals the
   client's token user SID.
3. Any other failure rejects.

The owner rule is equally strong against other non-administrator users: no
one else can make our SID the owner of an object without take-ownership or
restore privileges, and the user-only DACL means only the owner can add pipe
instances.

A client runtime that cannot call these Win32 functions on its own handle
(Node.js; Java, whose minimum JDK 21 has the foreign-function API only as a
preview) runs steps 1–3 through the checker
[`scripts/sdk/pipe-identity.ps1`](../../scripts/sdk/pipe-identity.ps1), a
Windows PowerShell process the SDK starts once and reuses (the SDKs embed a
copy). The protocol cannot carry this proof itself: a `hello_ok` says nothing
about who sent it, and the protocol stays unchanged. Starting PowerShell
costs a few hundred milliseconds, so these clients check **once per endpoint
per process** and keep the answer valid only while it provably still holds:

1. Open a **pin**: a connection to the pipe that never carries data and stays
   open (it does not keep the process alive).
2. Ask the checker about the pipe name. It opens its own connection (no
   data), applies steps 1–3 and closes it. While the pin is open the pipe
   object cannot be replaced — no other user can create the name or add an
   instance to it — so the checked server is the server of every later
   connection to that name.
3. Cache "verified" for the pipe name until the pin ends (EOF or error,
   e.g. the helper exited); the next connection then repeats 1–3.

Every request connection is opened only while a pin is live and verified,
so the property is the same as the Rust client's: no byte reaches a server
that does not run as the current user. If PowerShell is missing or blocked
(for example Constrained Language Mode forbids `Add-Type`), the check fails
closed with a permission error that names the cause. The helper sees the pin
as one idle connection per client process and the checker's connection as a
client that leaves at once. When the minimum JDK becomes 22 the Java SDK can
switch to the foreign-function API and drop the checker.

| SDK | Pipe I/O | Identity check |
|---|---|---|
| Rust (`nanosb-client`) | overlapped `CreateFileW` (`nanosb_platform::local`) | steps 1–3 |
| Python | overlapped `CreateFileW` via `ctypes`/`_winapi` | steps 1–3 (`ctypes`) |
| Go | overlapped `CreateFile` via `syscall` | steps 1–3 (`syscall`) |
| Ruby | overlapped `CreateFileW` via `Fiddle` | steps 1–3 (`Fiddle`) |
| C#/.NET | `NamedPipeClientStream` (Identification) | steps 1–3 (P/Invoke) |
| Java, Kotlin | `AsynchronousFileChannel` | steps 1–3 once per endpoint, pinned (`pipe-identity.ps1`) |
| TypeScript/Node | `net.connect` on the pipe name | steps 1–3 once per endpoint, pinned (`pipe-identity.ps1`) |

**Helper lifecycle on Windows.** `ManagedRuntime` looks for
`nanosb-runtime.exe` (`NANOSB_RUNTIME_BIN` → `%NANOSB_HOME%\bin` → `PATH` →
the repo `target\debug`), with `NANOSB_HOME` defaulting to
`%USERPROFILE%\.nanosandbox`. When it is missing it runs
`scripts/sdk/ensure-runtime.ps1` (or the copy embedded in the SDK) with
`powershell.exe -NoProfile -NonInteractive -ExecutionPolicy Bypass -File`,
which downloads `nanosandbox-runtime-windows-amd64.zip` from
`$NANOSB_RUNTIME_URL/v$NANOSB_VERSION/`, verifies its sha256
(`NANOSB_RUNTIME_SHA256`, else the published `<bundle>.sha256`), honours `NANOSB_OFFLINE=1`, and unpacks it into `NANOSB_HOME`
(everything in `bin\`: `nanosb-runtime.exe`, `krun.dll`, `libkrunfw.dll`,
`krun-init`, `gvproxy.exe`, `exec-agent`). It then starts `nanosb-runtime.exe
serve --socket <private temp dir>\helper.sock`, waits for the endpoint file,
and terminates the process on close.

## 3. Handshake: hello / version / capability

Every connection opens with a `hello` request. The helper replies with the
negotiated protocol version and the capability list it implements. Clients must
check capabilities before calling an optional verb.

### `hello` request

```json
{
  "type": "hello",
  "client": "nanosb-client",
  "sdk_version": "0.3.0",
  "protocol_min": "1.0.0",
  "protocol_max": "1.1.0",
  "accept_unknown_capabilities": true
}
```

- `client` — client identity (informational).
- `sdk_version` — client version (informational).
- `protocol_min` / `protocol_max` — inclusive range of protocol versions the
  client understands. The helper negotiates the newest version it implements
  (`1.1.0`, then `1.0.0`) that lies in the range, and answers it in `protocol`;
  a disjoint range gets an `incompatible_version` error. Every SDK (the Rust
  client via `HelloRequest::current`) sends `1.0.0`..`1.1.0` and accepts
  either answer.
- `accept_unknown_capabilities` — optional, default `false`. `true` says the
  client ignores capability strings it does not know, so the helper may
  advertise capabilities added after 0.3.0 (today: `images`, `fs_write_relay`, `host_volumes`, `start_env`). A hello without
  it gets only the capabilities a 0.3.0 client knows. Additive: it never
  changes the protocol version.

### `hello_ok` response

```json
{
  "type": "hello_ok",
  "protocol": "1.1.0",
  "helper_version": "0.3.0",
  "capabilities": ["lifecycle", "exec", "fs", "logs", "metrics", "volumes", "secrets", "snapshots", "pause", "restart", "networking", "handles", "ephemeral", "signal", "wait", "exec_pty", "images", "fs_write_relay", "host_volumes", "start_env", "docker", "docker_bridge", "activity_host", "kernel_sensor"]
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
| `start_env` | `start` / `restart` of a stopped sandbox take its `env`, and are refused with the names when a part of it can't be found (an older helper ignores the field and starts without) — advertised by the helper only; clients gate `env` on it |
| `docker` | helper advertises Docker-in-VM config support; clients gate on it. Container operations use `exec`; bridge networking needs `docker_bridge`. Advertised only on a `1.1.0` hello (see below). |
| `activity_host` | helper advertises host-side activity monitoring and the `activity` / `activity_stream` verbs: it honours the sandbox `monitor` block (refusing a sandbox whose `monitor.require` sources are unavailable) and the host monitor policy floor. Consumers that need `monitor.require` honoured must check for it; an older runtime ignores the unknown `monitor` field. Advertised only on a `1.1.0` hello. |
| `kernel_sensor` | the installed guest firmware carries the eBPF kernel-sensor overlay (`libkrunfw.activity-ebpf`: BPF LSM, BTF) at the overlay revision this runtime needs (the marker's `overlay-revision=` line; a firmware from an earlier overlay does not count), so the `proc` monitoring layer can run (process activity, `proc.*` and `fs.local.*`, from the in-guest eBPF sensor). Without it, a sandbox with the `proc` layer on is refused (turn it off with `monitor.layers.proc: false`). Replaces `activity_audit` (the audit overlay and its `libkrunfw.activity-audit` marker are gone; a client that still knows `activity_audit` never sees it again). Advertised only on a `1.1.0` hello. |
| `docker_bridge` | helper advertises Docker-in-VM bridge networking (Epic 8 Tier 2). Clients gate `docker.network: bridge` on it; without it use `host`. Advertised only when the installed libkrunfw carries the `libkrunfw.docker-netfilter` marker. `docker.runtime` must be `dockerd`, `storage_driver` `overlay2`/`vfs`, `network` `host`/`bridge`, `data_size_bytes` >= 1 GiB, `socket` under `/run` or `/var/run`; other values are rejected. Like `docker`, it also needs a `1.1.0` hello (see below). |

Clients must **ignore capability strings they do not know**: new
capabilities are additive and never change the protocol version. Rust clients
up to and including 0.3.0 (`nanosb-protocol` ≤ 0.3.0 — the `nanosb` CLI/TUI,
the Rust SDK) reject an unknown capability in `hello_ok`, so the helper
withholds every capability added after 0.3.0 (today: `images`, `fs_write_relay`, `host_volumes`, `start_env`) unless the
`hello` sent `accept_unknown_capabilities: true`. Clients built from this
release on (`HelloRequest::new` in `nanosb-protocol`, and so `nanosb-client`,
the Rust SDK, the desktop app and the CLI) opt in. The other language SDKs
keep capabilities as plain strings and tolerate unknown ones; they may send
`accept_unknown_capabilities: true` to see `images`.

**Unknown capabilities.** A helper may advertise capabilities newer than the
client. Clients MUST tolerate unknown capability strings in `hello_ok` and
treat them as unsupported (never fail the handshake). The Rust client drops
them from the `hello_ok` list; a lone unknown string parses as
`Capability::Unknown` (`#[serde(other)]`), which is never advertised, is not
in `Capability::all()`, never satisfies `supports`/`require`, and is filtered
out of `SandboxClient::capabilities()`.

**`docker` / `docker_bridge` / `activity_host` / `kernel_sensor` need protocol `1.1.0`.** Rust consumers built
against `nanosb-protocol` 1.0.0 (for example an older cloud node agent or
containerd shim) parse `Capability` strictly. A helper therefore advertises
`docker`, `docker_bridge` and `activity_host` only when the hello negotiates `1.1.0`
(`protocol_max` >= `1.1.0`); a `1.0.0`-only peer gets `protocol: "1.0.0"` and
the capability list without them (`nanosb_protocol::capabilities_for`). Old and
new clients and helpers can be upgraded in any order.

Version comparison is numeric segment-by-segment (`cmp_version`); a client's
range intersects a server version via `version_in_range`.

## 4. Verbs

`Request` is client → helper; `Response` is helper → client. Both are
serde-tagged by `"type"` with `snake_case` variant names. One request yields one
immediate `Response`; verbs that stream then emit additional `Guest` / `Event`
frames terminated by an exit/done (see §6).

Sandbox-scoped verbs carry an optional `name`. On a per-sandbox socket the name
may be omitted (the socket is already bound to one sandbox); on the global
helper socket it is required: without it the answer is `bad_request`, and for a
sandbox that does not exist it is `not_found`, whatever the verb.

A name is one normal path component, as it names a folder of the host: not empty
or blank, not `.` or `..`, and without `/`, `\`, control characters or a drive
(`C:`), on every system; on Windows also without any other `:` and without a dot
or a space at the end, which Windows leaves out (`box ` would be `box`). Anything else is answered with `bad_request` before the sandbox is looked
for, and nothing is read, written or removed. The same holds for the names of
snapshots and volumes. A name is taken as it is given: `v ` is not `v`.
A sandbox that an earlier version gave a name that is refused now is still in
`list`; only `nanosb stop` and `nanosb rm` take its name, if a sandbox's folder
is called exactly that. Unusual names that are one (spaces, capitals, `.hidden`)
stay usable.

### 4.1 Request verbs

The complete inventory, matching `crates/protocol/src/verbs.rs` 1:1.

| `type` | Payload | Capability |
|---|---|---|
| `hello` | `HelloRequest` | — |
| `ping` | — | lifecycle |
| `status` | `{ name? }` | lifecycle |
| `create` | `CreateRequest { spec: SandboxSpec }` | lifecycle |
| `start` | `{ name?, env? }` — `env` see [restart](#restart) | lifecycle (`env`: start_env) |
| `restart` | `{ name?, env? }` | restart (`env`: start_env) |
| `stop` | `{ name?, force }` | lifecycle |
| `kill` | `{ name?, signal? }` — `signal` is a selector: `SIGTERM` graceful, `SIGKILL`/none force; anything else is `unsupported` | lifecycle |
| `wait` | `{ name?, timeout_secs? }` | wait |
| `remove` | `{ name?, force, discard_unsaved? }` — a sandbox whose workspace is on its own disk (Windows, `nanosb apply`) is refused with `invalid_state`, also with `force` and also by a `create` with `replace` or a `snapshot_restore` over it (remove it first), unless `discard_unsaved` is `true` (additive; an older helper ignores it and removes); `force` stops the sandbox first; one that still runs, or is being started, is refused with `invalid_state`: wait until it has stopped, or try again | lifecycle |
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
| `activity` | `ActivitySpec` | activity_host |
| `activity_stream` | `ActivitySpec` | activity_host |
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
| `error` | `ProtocolError { code, message, started_again? }` — `started_again` (additive, left out when false): the request was for a run that is over, the sandbox was started again meanwhile and the new run was left alone; asking again reaches it |
| `status` | `{ state, pid?, exit_code?, started_at?, config_hash?, docker? }` — `docker` is `DockerStatus { state, error?, restarts, updated_ms }`, present only when Docker is enabled for the sandbox and the VM is `running` and not paused (`starting` until the guest reports); absent for a stopped, exited, starting or paused sandbox |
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
| `activity` | `{ events: [object], next_seq? }` — stored activity events (redacted; their strings are guest-chosen, so sanitise before display) |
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
timeout_secs?, stdin?, rlimits, tty?, cols?, rows?, workload_user? }`.
`shell: true` runs the command through a shell. `tty: true` allocates a PTY
(initial size `cols`×`rows`) and makes `exec_stream` a bidirectional session
(see §6).

**`stdin`** is for `exec` alone: the command gets all of the text and then the end
of its input, and may leave a part unread; with `""` it gets the end at once.
Without the field its input stays open and empty, so a command that reads to the
end of it does not end. Helpers up to 0.3.0 ignored the field. An `exec_stream`
takes its input as `exec_input` frames instead.

**Who it runs as.** `exec`, `exec_stream`, `exec_default`, `shell` and the
`fs_*` verbs run as the spec `user`, with that user's home, when the spec has
no `command` and no Docker; beside a `command`, with Docker, or without a spec
`user` they run as root. `attach` is the workload's own console.
`workload_user: true` (optional, for `exec` and `exec_stream`; additive, an
older helper ignores it) asks for the spec `user` in every sandbox that has
one; `fs_mkdir` and `fs_write_stream` take it too. `user` is honoured by `exec` on Windows hosts only; elsewhere it is
ignored.

**`ShellRequest`** — `{ name?, script, cwd?, env, user?, timeout_secs? }`.

**`FsPathSpec`** — `{ name?, path, offset?, length? }`. For `fs_read`,
`offset`/`length` select a window clamped to the end of the file: a `length`
past the end returns the rest of the file, an `offset` past the end returns no
bytes.
Runtimes whose guest exec agent predates this clamp return **no bytes** for a
window that runs past the end of the file; the fix ships with the next runtime
bundle / exec-agent release.

**`FsWriteSpec`** — `{ name?, path, data_base64, append, mode? }`. The whole
request, as one line, is at most 16 MiB: a file of about 12 MB. A longer one is
answered `bad_request`; write such a file with `fs_write_stream`. The same holds for
every request, so for the `stdin` of an `exec` too, and the connection goes on. (Helpers up to
0.3.0 took 1 MiB, about 768 KB of a file, and closed the connection on more.)

A body frame of a stream (`fs_data`, `exec_input`, `attach_input`) has the same
limit. A longer one ends its stream: the client gets an `error` frame
(`bad_request`) as the last frame, the command of an `exec_stream` is killed, and
the connection serves the next request. Clients send input in smaller frames, each
cut at a character: at most 64 KiB in the SDKs. (Helpers up to 0.3.0 took 1 MiB for these
too, and did not answer a longer one.)

**`FsWriteStreamSpec`** — `{ name?, path, append, mode? }`. The opening frame of
a streamed write; `fs_data` frames follow.

**`FsMkdirSpec`** — `{ name?, path, recursive, mode? }`.

**`FsRemoveDirSpec`** — `{ name?, path, recursive }`.

**`FsCopySpec`** — `{ name?, from, to }` (used by both `fs_copy` and
`fs_rename`).

**`FsTransferSpec`** — `{ name?, host_path, guest_path }` (used by
`fs_copy_from_host` / `fs_copy_to_host`).

**`LogsSpec`** — `{ name?, follow, tail?, cursor?, source? }`.

**`ActivitySpec`** — `{ name?, since?, limit? }`: events with `seq >= since` (default 0), at most `limit` (default 1000, max 10000). The helper serves `activity` from disk, so it also works for a stopped sandbox; `activity_stream` needs the running supervisor.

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
Only Windows has live mounts, and only writable ones: a read-only mount, whose
protection would end at the guest's root, answers `unsupported`; declare it at
create time.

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
  config_hash?, detached, ephemeral, labels, paused?, snapshotting?, held? }`. `paused` is `true`
  after `pause` until `resume` (or a stop) and left out otherwise, also by a
  helper that does not report it; `state` stays `running` meanwhile (there is
  no `paused` state value, so older clients keep decoding `list` and `get`).
  `pause` on a paused sandbox is acknowledged and changes nothing: one
  `resume` is always enough. `paused` is read from the VM process itself (stopped by a signal, or every thread
  suspended on Windows), not remembered. `snapshotting` is `true` while a
  snapshot of the running sandbox is being taken (`paused` is
  then left out), `held` while its VM is suspended for the copy, and `pause`, `resume` and another
  `snapshot_create` answer `invalid_state`; `stop`, `kill` and `restart` go
  ahead, and the snapshot fails. `config_hash` is the SHA-256
  of the sandbox's effective runtime config (boot env merged back into `env`,
  serialized with sorted keys); `nanosb apply` compares it to decide
  `unchanged`/`started` versus `recreated`. Sandboxes started by an older
  release recorded a different hash and are `recreated` once on the first apply.
- **`ExecResult`** — `{ exit_code, stdout, stderr, duration_ms }`. The
  supervisor buffers at most 64 MB of `stdout` and `stderr` together for
  `exec` and `shell`; past that the call answers an error (use
  `exec_stream` for more).
- **`Stream`** — `stdout` | `stderr`.
- **`FsEntry`** — `{ name, path, is_dir, is_symlink, size, mode? }`.
- **`FsStat`** — `{ path, is_dir, is_symlink, size, mode?, modified_ms? }`.
- **`Metrics`** — `{ cpu_percent, cpus?, memory_used_bytes,
  guest_memory_used_bytes?, memory_total_bytes, disk_used_bytes,
  disk_total_bytes, net_rx_bytes, net_tx_bytes, timestamp_ms }`.
  - `cpu_percent`: CPU use of the VM process since the previous sample (of
    any client), in percent of **one** CPU; the first sample says 0. Divide
    by `cpus` (the sandbox's vCPUs) for the share of the whole sandbox: 110
    with two vCPUs is 55 %. The VM's own device work can take it over
    `cpus * 100`.
  - `memory_used_bytes`: the host memory the sandbox takes, with the guest's
    file cache (Windows: as `guest_memory_used_bytes`).
    `guest_memory_used_bytes`: what the guest's programs use (`MemTotal` −
    `MemAvailable`); absent when the guest does not answer within 500 ms.
    `memory_total_bytes`: the sandbox's memory size.
  - `disk_used_bytes`: what the sandbox's folder takes on the disk; holes in
    its disk image don't count.
  - `cpus` and `guest_memory_used_bytes` are new in 0.4.0; an older runtime
    leaves them out and says 0 for `memory_total_bytes` on macOS and Linux.
- **`LogLine`** — `{ cursor, timestamp_ms, source, data }`. `cursor` is
  monotonic; the client passes it back to resume after this line.
- **`LogSource`** — `stdout` | `stderr` | `pty` | `system`.
- **`MountSpec`** — `{ host_path, guest_path, readonly, mount_type, file, tmpfs,
  disk_image?, options, uid?, gid? }`.
- **`MountType`** — `bind` | `virtiofs` | `tmpfs`.
- **`PortPublish`** — `{ host_port, container_port, protocol, bind_address? }`.
  A port is published on `127.0.0.1`; another `bind_address` (`localhost` is the
  same) is refused, `::1` too, and a port that can't be published fails the start.
  `protocol` defaults to `"tcp"`.
- **`NetworkSpec`** — `{ enabled, mode?, scope?, publish, dns, dns_zones,
  policy? }`. `enabled` defaults to `true` (sandbox egress on). This is the
  Epic 1 **config surface**; enforcement is Epic 3.
- **`Rlimit`** — `{ resource, soft?, hard? }`.
- **`PullPolicy`** — `always` (default) | `missing` | `never`: when a start asks the
  registry; see [`sandbox-spec.md`](sandbox-spec.md).
- **`VolumeSpec`** — `{ name, dir?, disk_image?, fstype?, quota_bytes? }`.
- **`VolumeInfo`** — `{ name, dir?, disk_image?, fstype?, used_bytes }`.
- **`SecretEntry`** — `{ key, value? }`. Values are never returned in responses
  and never persisted.
- **`SnapshotInfo`** — `{ id, sandbox, image?, path?, hash?, created_at_ms,
  includes_memory, notice? }`. `notice` says that the last changes before the
  snapshot may be missing, and why.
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
  detached, replace, hostname?, secret_env, registry, agent_config, docker? }`
  (field-by-field: [`sandbox-spec.md`](sandbox-spec.md), including the
  `docker` block and `DockerStatus`).
- **`RegistrySpec`** — `{ host, insecure, skip_tls_verify, username?, password? }`.
  When `docker.enabled` is true, every entry with both `username` and
  `password` also authenticates the in-VM Docker daemon: the credentials reach
  the guest through the boot env (the secrets channel, `NANOSB_DOCKER_AUTH`),
  never `config.json` or `NANOSB_DOCKER`. Like sandbox secrets they travel in
  plaintext in the boot env file (host `<sandbox_dir>/agent/env`, mode 0600;
  guest `/agent/env`), which the guest init unlinks as soon as it has loaded
  it, and the guest writes them to
  `/run/nanosb/docker/config.json` on the `/run` tmpfs (mode 0640, group
  `developer`). The workload gets `DOCKER_CONFIG=/run/nanosb/docker`.
  `auths` is keyed by `host` verbatim, except Docker Hub: `docker.io`,
  `index.docker.io` and `registry-1.docker.io` are written under
  `https://index.docker.io/v1/`, the key the Docker CLI looks up for Hub.
  Exposure and limits:
  - The boot env file exists only during boot: the guest init unlinks it
    (truncating it if the unlink fails) right after loading it, before the
    exec-agent or the workload starts, which removes the host copy through the
    `agent` share; the runtime also removes any leftover file when the VM
    stops. Between the host writing it and the init loading it, it sits on the
    host (0600, in the 0700 sandbox dir).
  - Neither the workload nor exec sessions inherit `NANOSB_DOCKER_AUTH`: the
    runtime sets the init hook `KRUN_SCRUB_ENV=NANOSB_DOCKER_AUTH`, so the init
    unsets it (and `NANOSB_ENV_FILE`) in a workload `command` just before
    exec, and the exec-agent unsets it in its own env. Sandbox secrets are not
    scrubbed: they are meant for the workload and exec sessions.
  - Guest root can still read the credentials from the exec-agent's
    `/proc/<pid>/environ` (its initial environment) and from
    `/run/nanosb/docker/config.json`.
  - The credentials only travel in the boot env file. When there is none (the
    legacy runtime mode, or next mode without an `agent` extra mount) the
    runtime drops `NANOSB_DOCKER_AUTH` with a warning rather than put it on the
    kernel command line.
  - A spec-origin sandbox cold-restarted through the helper (`start` /
    `restart` of a stopped sandbox: `start_or_restart` → `restart_sandbox`)
    is refused unless its registry auths are given again, exactly like its
    sandbox secrets: the error asks for "the registry login
    (`NANOSB_DOCKER_AUTH`)". Give it in `env`, as the JSON array of the spec's
    `registry` (`[{"host": …, "username": …, "password": …}]`), or recreate the
    sandbox with the spec.
- **`DockerState`** — `starting` | `ready` | `restarting` | `failed` | `stopped`.
- **`DockerStatus`** — `{ state, error?, restarts, updated_ms }`. The guest
  writes it atomically to `/run/nanosb/docker-status.json` (`updated_ms` is
  epoch milliseconds, `restarts` the restarts attempted so far). `ready` means
  dockerd answered `GET /_ping`; `failed` carries the reason in `error`.
- **`SandboxList`** — `{ sandboxes: [SandboxInfo], next_cursor? }`.
- **`GuestEvent`** — `{ event: started | stdout | stderr | exit | error }`:
  `started { pid }`, `stdout { data }`, `stderr { data }`, `exit { code }`,
  `error { message }`.

## 6. Streaming semantics

Streaming verbs receive an opening ack, then frames until a terminal frame.

The streaming verbs are: `exec_stream`, `attach`, `metrics_stream`, `logs` with
`follow: true`, `image_pull`, `activity_stream`, and `fs_write_stream` (+ its
`fs_data` body frames).

The contract:

1. The client sends the request.
2. The helper answers an opening ack `{"type":"ok","version":"1.0.0"}` (or an
   `error`).
3. The helper then emits frames until a **terminal frame**:
   - `{"type":"guest","event":"exit"|"error",...}` for exec/attach streams.
   - `{"type":"event","event":"done"}` for logs-follow / metrics_stream /
     image_pull (a failed pull ends with an `error` frame instead).
   - An `error` frame can end any of them, also after other frames. The client
     must report it: nothing follows, and the connection can stay open.
     When an input to a console can't be sent because the helper hung up, what it
     sent before is read first (for a second at most): an `error` frame in it is
     what the client reports.
4. The client must not send another request on the same connection until the
   stream has terminated. Then the connection serves the next one, as after any
   other answer. (Helpers up to 0.3.0 did not after `exec_stream` and `attach`: a
   client that has to work with them opens a new connection.) Input frames that
   were still under way when the stream ended are dropped without an answer, also one
   that is too long: a stream has one last frame.
5. A client ends a stream early by closing the connection. The helper notices it
   at once for `exec_stream` and `attach`, also when they say nothing (closing only
   the sending side counts, too): the command of an `exec_stream` is killed, a
   console only loses a listener. Input that was sent before is still handed on as
   long as it is taken; when nothing takes it for half a second the rest is dropped.
   A sandbox's own socket does the same for `exec_stream`. An `exec_stream` that ends
   with an error, and not with the command's exit, ends the command too.
   For `create`, `start`, `restart` and `image_pull` a client that only closed its
   sending side has not left: it gets the answers to all it had sent.

**Interactive carve-out.** A tty `exec_stream` (`ExecRequest.tty: true`) is
bidirectional: after the opening ack the client may interleave `exec_input`
(live stdin) and `exec_resize` (PTY size) request frames, each answered with an
`ok` ack, until the terminal `guest exit`/`error` frame. This is the same
client→server-frame pattern already used by `fs_write_stream`. An
`exec_stream` without a tty takes `exec_input` too. Sent outside an
`exec_stream` and not right behind one, these frames are answered `unsupported` by
the helper (`invalid_state` on a sandbox's own socket).

`attach` works the same way with `attach_input` and `attach_resize`. The ack of
such a frame is not always the next frame: the helper sends `guest` output as
the console prints it (right after the opening ack, everything it printed
before), so a client that waits for an ack must keep the `guest` frames it reads
meanwhile.

### Exit-code contract

A sandbox is `starting → running → (stopped | error)`. A **terminal** state
(`stopped`/`error`) always carries an `exit_code` and an exit timestamp; the
`wait` response and the persisted `state.json` report both. A supervisor or VM
that dies without a clean exit is reconciled to a deterministic terminal code
(`128 + signal`, e.g. `137` for `SIGKILL`; `255` when unknowable) — a sandbox is
never left stuck in `running`.

### When the sandbox ends

A client that asks the helper is always told, however the sandbox ends: its
program ends, it is stopped, killed or removed, or its supervisor dies.

| Request under way, or sent while it ends | Answer |
|---|---|
| `wait` | `wait` with the exit code and the state. When the supervisor died without saying how the run ended: `stopped` (`error` while it was starting) with 255 |
| `status` | the state; once it is over, the terminal one |
| `logs` with `follow: true` | the rest of the log, then `done`; an `error` frame (`transport`) when the rest is gone, as the sandbox was started again or its folder removed |
| `metrics_stream` | `done` |
| `attach` | `guest exit` with the exit code |
| `exec_stream`, `fs_write_stream` | `guest error` for the command, or an `error` frame (`transport`) |
| `stop`, `kill`, `drain`, `remove` | `ok` |
| anything else | `invalid_state` while it stops and afterwards; `transport` for a request the sandbox had taken and can't answer any more |

`wait` is about the run that is under way when it is asked. It does not end with a
`restart` of the running sandbox, which is the same supervisor going on, but with
that of the last boot. A sandbox that was stopped and then started again is
another run: who waited is told the end of the first, or 255 when that is not known
any more. `get`, `list` and `status` show a sandbox whose supervisor died as
`stopped` (`error` while it was starting) with 255, too: "not known", not an exit
code of its program (`state.json` then has `ended_unseen`, additive; one that had
been asked to stop, `stop_asked`, is `stopped`, also while it was starting); the time of such an end is that of the last word in its
state and logs.

On a sandbox's own socket the supervisor answers in the same way, and exits only
after the requests it took are answered (up to 5 s). One that dies closes the
connection.

While `starting`, the persisted `state.json` may also carry an optional `boot`
object with the current boot phase (`image`, `rootfs`, `network`, `vm`,
`guest`); it is omitted once the sandbox is `running` or terminal. See
`docs/runtime-capability-contract.md` §3.1. It is a file field only: no
protocol frame changes.

`state.json` also carries `exec_ready` (boolean, default `false`). It becomes
`true` once the in-guest exec agent answered a handshake on `exec.sock`. This
field is additive, and readers that don't know it must ignore it.

`ending: true` in `state.json`, beside `starting` or `running`, says that the
supervisor is on its way out: it was told to stop (written before the stop is
answered), or the sandbox ended. A terminal state whose `supervisor_pid` still
runs and whose control socket still answers means the same (a restart in place that failed). Whoever
starts the sandbox waits for such a supervisor instead of taking it for a running
one. The field is additive and omitted when false. Beside it, `stop_asked: true`
(additive too) says that somebody asked for that stop: a supervisor that tears
down because its program ended says only `ending`.

That wait can be longer than a client's read timeout. A `create`, `start` or
`restart` whose client has closed the connection before the wait is over starts
nothing. Once the supervisor is spawned the start goes on, whoever is there: a
client that timed out later finds the sandbox with `status`. (So does the start of
a sandbox that the request itself has stopped or replaced.)

Next to `supervisor_pid`, `state.json` may carry `supervisor_created`, an
optional unsigned 64-bit integer: the supervisor process's own creation
stamp, which it reads from the kernel at start. The encoding is fixed; a
different encoding would need a new field name:

- **Windows:** the `GetProcessTimes` creation FILETIME (100 ns ticks since
  1601-01-01 UTC) as `(dwHighDateTime << 32) | dwLowDateTime`.
- **macOS:** `pbi_start_tvsec * 1_000_000 + pbi_start_tvusec` from
  `proc_pidinfo(PROC_PIDTBSDINFO)`.
- **Linux:** FNV-1a 64 (offset basis `0xcbf29ce484222325`, prime
  `0x100000001b3`) over the bytes of the trimmed text of
  `/proc/sys/kernel/random/boot_id`, followed by the process's `starttime`
  (`/proc/<pid>/stat` field 22, clock ticks since boot) as 8 little-endian
  bytes. When the boot id cannot be read there is no stamp and the field is
  omitted.

Compare it only for equality with the same stamp read from a live process
(`nanosb_platform::process::ProcessHandle::creation_stamp`): equal means that
pid is still this supervisor, different means the pid was reused. Clock
changes do not affect it. A reader that cannot read a stamp (or finds none in
the file) must not treat that as a mismatch. It is omitted when it could not
be read, and files written before it existed read as absent; it is a file
field only. A terminal state keeps it without a `supervisor_pid`: it tells whose
end that is, when the sandbox has been started again since.

`fs_write_stream` is the inverse: the client sends the opening request, reads
the ack, then sends one `fs_data` frame per chunk (each answered with an `ok`
ack), the last with `eof: true`.

### restart

`restart` re-boots a sandbox while keeping its identity (same name and sandbox
directory). Two paths, chosen by the caller:

- **Running sandbox** — the supervisor answers it in process: it writes
  `starting`, stops the VM (sending `SIGCONT` first if it was paused), grows a
  Docker data disk back to `docker.data_size_bytes` if a guest discard
  truncated it, re-boots
  from the same config, swaps the console pipes in place, resets the exec
  session, and writes `running` with a new pid. The supervisor process and the
  control socket stay alive, so an attached client keeps its connection.
- **Stopped sandbox** — the supervisor for a stopped sandbox has already exited
  and removed its control socket. The long-lived helper (`nanosb-runtime`)
  serves `restart` (and `start`) by spawning a fresh supervisor from the
  persisted `deploy.json`, then answering once the sandbox is `running`.

A stopped sandbox needs its environment again. The values (the spec's `env`,
`secret_env` and registry auths) are in none of its files; their names are. The
helper looks for them where they came from (`nanosb run` files, the `sandbox.yml`).
A value of its own environment (for `-e NAME`, for a `${VAR}` of the `sandbox.yml`,
or for what a client gave with `create`, which has no other place) is used only when
the whole environment is then that of the last run: the helper may have been started
in another shell. When a name is left without a value,
nothing is started and the answer is `invalid_state` with the names: those without a
value, and those whose value may have changed since the last run. The client
then sends them in `env` (`start_env` capability); values in `env` win over those
the helper finds. A sandbox whose names are not on record (an earlier
version made it) starts, and its notices say that nobody knows whether it had an
environment; an `env` is taken as all it had, and `{}` says that it had none. For a
running sandbox a non-empty `env` is `invalid_state`: a restart in place keeps
the environment.

In both cases `running → starting → running` is observable; a boot failure
leaves the sandbox in `error` and the request returns an `internal` error. One
that could not be tried (the sandbox is being started already, has no spec, or the
host has no room for it) is `invalid_state`. The same holds for `start`.

The in-place path can take longer than the usual per-request timeout: with
Docker enabled it first drains dockerd (up to 25 s), then stops, re-boots, and
waits up to 30 s for the guest exec agent. The supervisor bounds the whole
restart at 900 s (then answers `timeout`), so clients read the `restart` ack
without their default 30 s read timeout (`nanosb-client` does). `nanosb
restart` falls back to respawning the supervisor only when the request was
never delivered (no endpoint, broken connection, or `restart` unsupported),
never after a delivered request, so it cannot race an in-place restart.
`stop` keeps the sandbox directory (and therefore its persisted spec);
`nanosb gc` may reclaim it, after which `restart`/`start` answer `not_found`.
A directory without a spec to boot answers `invalid_state`.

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
| `activity` | `{ record }` — one stored activity event (`activity_stream`) |
| `image_pull` | `ImagePullProgress` |
| `done` | — (the stream ended cleanly) |

## 7. Error codes

Defined in `crates/protocol/src/error.rs`. `ProtocolError` is
`{ code, message }`; `code` is a stable, language-neutral string SDKs may branch
on.

| Code | Meaning |
|---|---|
| `bad_request` | The request could not be parsed / is malformed, or a name in it is none or missing (§4). |
| `incompatible_version` | The protocol version is incompatible. |
| `not_found` | The named sandbox (snapshot, volume) does not exist. |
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
single definition. The host ↔ guest exec channel itself (v1 framing, the
negotiated v2 binary framing and persistent sessions) is specified in
[`exec-channel.md`](exec-channel.md).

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