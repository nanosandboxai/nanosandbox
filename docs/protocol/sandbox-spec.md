# SandboxSpec — field inventory

The authoritative definition of the sandbox creation specification. This
document inventories every field of the protocol `SandboxSpec` and its nested
types, mirroring `crates/protocol/src/types.rs` 1:1. It is the canonical field
vocabulary that the cloud "Sandbox resource"
([nanosandboxai/cloud#41](https://github.com/nanosandboxai/cloud/issues/41))
projects onto.

- **Wire type**: `{"type":"create","spec":{...}}` — see
  [`verbs.rs`](../../crates/protocol/src/verbs.rs) (`CreateRequest`).
- **JSON encoding**: `snake_case` field names, serde defaults, and
  `skip_serializing_if` rules exactly as declared on the Rust struct.
- **Machine-readable form**: [`sandbox-spec.schema.json`](sandbox-spec.schema.json)
  (JSON Schema, draft 2020-12), guarded against drift by a Rust test in
  `crates/protocol`.
- **Unknown keys**: the schema is strict (`additionalProperties: false` on
  `SandboxSpec` and its nested objects, including `docker` and `monitor`): clients must send
  only declared keys. The helper's serde decoding ignores unknown keys, so an
  older helper tolerates a newer client's additions instead of rejecting the
  create. Both rules apply to every spec object alike.
- **Cloud ↔ runtime naming**: [`sandbox-resource-naming.md`](sandbox-resource-naming.md).

## Conventions used in the tables

- **Required** — `yes` means the field has no serde default and no
  `skip_serializing_if`; it is always present on the wire. `no` means it is
  optional (an `Option`, or a field with a serde default).
- **Default** — the value applied when the key is absent. `—` means the field
  is required (no default). `skip` means the key is omitted from the JSON when
  it holds its default/`None`/empty value.
- **Units** — the physical unit of the value, where meaningful.

## `SandboxSpec`

The full creation spec. Only `image` is required; every other field is optional
or has a serde default, so a minimal create is `{"image":"alpine"}`.

| Field | Type | JSON key | Default | Required | Units | Notes |
|---|---|---|---|---|---|---|
| `name` | `Option<String>` | `name` | `None` (skip) | no | — | Optional sandbox handle name: a single name, not a path (protocol.md §4); anything else is `bad_request`. |
| `image` | `String` | `image` | — | **yes** | — | OCI image reference. |
| `cpus` | `Option<u32>` | `cpus` | `None` (skip) | no | vCPU count | Cloud `vcpu`. |
| `memory_mb` | `Option<u32>` | `memory_mb` | `None` (skip) | no | MiB | Cloud `memory_mib`. |
| `env` | `HashMap<String,String>` | `env` | `{}` | no | — | Environment variables. Without one of their own the sandbox gets `PATH`, `HOME`, `COLORTERM`, `COLORFGBG` and `TERM=xterm-256color`, on every system and also without a terminal. |
| `mounts` | `Vec<MountSpec>` | `mounts` | `[]` | no | — | See [`MountSpec`](#mountspec). |
| `network` | `NetworkSpec` | `network` | enabled | no | — | See [`NetworkSpec`](#networkspec). |
| `workdir` | `Option<String>` | `workdir` | `None` (skip) | no | — | Working directory. Cloud `working_dir`. |
| `timeout_secs` | `Option<u32>` | `timeout_secs` | `None` (skip) | no | seconds | Cloud `ttl_seconds`. |
| `user` | `Option<String>` | `user` | `None` (skip) | no | — | `uid` / `uid:gid` / name. |
| `home` | `Option<String>` | `home` | `None` (skip) | no | — | Home directory override. |
| `command` | `Option<String>` | `command` | `None` (skip) | no | — | Entrypoint as a **single string**. Cloud `command[0]`. |
| `command_args` | `Vec<String>` | `command_args` | `[]` | no | — | Args appended to `command`. Cloud `command[1:]` + `args`. |
| `rlimits` | `Vec<Rlimit>` | `rlimits` | `[]` | no | — | See [`Rlimit`](#rlimit). |
| `labels` | `HashMap<String,String>` | `labels` | `{}` | no | — | Arbitrary labels. |
| `ephemeral` | `bool` | `ephemeral` | `false` | no | — | Remove automatically on stop. |
| `pull_policy` | `PullPolicy` | `pull_policy` | `always` | no | — | When a start (create and every later one) asks the registry. `always`: when the registry last confirmed the tag longer ago than `NANOSB_IMAGE_MAX_AGE_SECS` (default 3600 s; `0`: every start), or the image is not whole here. If it is whole here, one try of 5 s is enough, and without an answer the start uses it, as it does when a newer image can't be pulled whole; a notice says so (offline: only once the registry's last word is 24 h old). `missing`: only when the image is not here, or not whole; one that is here is used however old it is. `never`: not at all; an image that is not here, or not whole, is refused with the `nanosb pull` command for it. `nanosb pull` always asks. No effect with a `rootfs` that is not `oci`. |
| `scripts` | `HashMap<String,String>` | `scripts` | `{}` | no | — | Named scripts at `/.nanosb/scripts/<name>` (mode 0755), written anew on every boot. |
| `detached` | `bool` | `detached` | `true` | no | — | Helper owns the lifecycle. |
| `replace` | `bool` | `replace` | `false` | no | — | Replace an existing sandbox of the same name. |
| `hostname` | `Option<String>` | `hostname` | `None` (skip) | no | — | Guest hostname override. |
| `secret_env` | `BTreeMap<String,String>` | `secret_env` | `{}` (skip) | no | — | Env key → secret key. |
| `secrets` | `Vec<SecretEntry>` | `secrets` | `[]` (skip) | no | — | See [`SecretEntry`](#secreentry). |
| `rootfs` | `Option<RootfsSpec>` | `rootfs` | `None` (skip) | no | — | See [`RootfsSpec`](#rootfsspec). |
| `patches` | `Vec<RootfsPatch>` | `patches` | `[]` (skip) | no | — | See [`RootfsPatch`](#rootfspatch). |
| `registry` | `Vec<RegistrySpec>` | `registry` | `[]` (skip) | no | — | See [`RegistrySpec`](#registryspec). |
| `stat_virtualization` | `Option<StatVirtualization>` | `stat_virtualization` | `None` (skip) | no | — | `strict` \| `relaxed` \| `off`. Accepted, and has no effect on any system yet. |
| `security_profile` | `SecurityProfile` | `security_profile` | `default` | no | — | `default` \| `restricted`. |
| `security` | `Option<SecurityContext>` | `security` | `None` (skip) | no | — | See [`SecurityContext`](#securitycontext). |
| `docker` | `Option<DockerConfig>` | `docker` | `None` (skip) | no | — | Docker-in-VM. Absent (or `enabled: false`) means no Docker and no runtime change. See [`DockerConfig`](#dockerconfig). |
| `monitor` | `Option<MonitorConfig>` | `monitor` | `None` (skip) | no | — | Activity monitoring. Absent means defaults (monitoring on). See [`MonitorConfig`](#monitorconfig). |
| `agent_config` | `HashMap<String,String>` | `agent_config` | `{}` (skip) | no | — | Inline agent-native config files. Keys are guest-relative to the guest home (e.g. `.omo/omo.jsonc`); values are the raw file body. The host layer writes each file to `<sandbox_dir>/agent-config/<key>` and mounts it at `<home>/<key>` (read-write, single-file). Keys must be relative, non-empty, NUL-free, and contain no `..`, `.`, or empty components; limits are 32 files / 256 KiB each / 1 MiB total; symlinked host parents or targets are rejected. |

The runtime's own configuration (`config.json`) has three more fields that no spec sets.
They are accepted and have no effect on any system: `max_inodes`, `io_bps` and
`ssh_pubkey`.

## `MountSpec`

A mount in a create request.

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `host_path` | `String` | `host_path` | — | **yes** | Host path (bind/virtiofs) or image-backed volume name. |
| `guest_path` | `String` | `guest_path` | — | **yes** | Mount point inside the guest. |
| `readonly` | `bool` | `readonly` | `false` | no | |
| `mount_type` | `MountType` | `mount_type` | `bind` | no | `bind` \| `virtiofs` \| `tmpfs`. |
| `file` | `bool` | `file` | `false` | no | Host path is a file, not a directory. |
| `tmpfs` | `bool` | `tmpfs` | `false` | no | tmpfs mount (`host_path` ignored). |
| `disk_image` | `Option<String>` | `disk_image` | `None` (skip) | no | `raw`/`qcow2`/`vmdk`; `host_path` is the image file. |
| `fstype` | `Option<String>` | `fstype` | `None` (skip) | no | Filesystem type (e.g. `ext4`). |
| `options` | `Vec<String>` | `options` | `[]` | no | e.g. `noexec`, `nosuid`, `nodev`. |
| `uid` | `Option<u32>` | `uid` | `None` (skip) | no | |
| `gid` | `Option<u32>` | `gid` | `None` (skip) | no | |

`MountType` — `bind` | `virtiofs` | `tmpfs` (serde `lowercase`).

## `NetworkSpec`

Networking config surface. Enforcement is a separate epic; the protocol only
carries the configuration.

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `enabled` | `bool` | `enabled` | `true` | no | Egress on unless explicitly disabled. |
| `mode` | `Option<String>` | `mode` | `None` (skip) | no | |
| `scope` | `Option<String>` | `scope` | `None` (skip) | no | |
| `publish` | `Vec<PortPublish>` | `publish` | `[]` | no | See [`PortPublish`](#portpublish). |
| `dns` | `Vec<String>` | `dns` | `[]` | no | |
| `dns_zones` | `HashMap<String,String>` | `dns_zones` | `{}` | no | |
| `policy` | `Option<serde_json::Value>` | `policy` | `None` (skip) | no | Opaque policy passthrough. |

### `PortPublish`

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `host_port` | `u16` | `host_port` | — | **yes** | |
| `container_port` | `u16` | `container_port` | — | **yes** | Cloud `ports[].container_port`. |
| `protocol` | `String` | `protocol` | `"tcp"` | no | Cloud `ports[].protocol`. |
| `bind_address` | `Option<String>` | `bind_address` | `None` (skip) | no | `127.0.0.1` (or `localhost`), the only one there is: another address is refused, `::1` too. |

## `Rlimit`

A POSIX resource limit applied to executions.

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `resource` | `String` | `resource` | — | **yes** | e.g. `nofile`. |
| `soft` | `Option<u64>` | `soft` | `None` (skip) | no | |
| `hard` | `Option<u64>` | `hard` | `None` (skip) | no | |

## `RootfsSpec`

A non-OCI rootfs source. Only meaningful when `SandboxSpec.rootfs` is set.

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `kind` | `RootfsKind` | `kind` | `oci` | **yes** | `oci` \| `local_dir` \| `disk_image`. See below for a `disk_image`. |
| `path` | `Option<String>` | `path` | `None` (skip) | no | Directory (`local_dir`) or image file (`disk_image`). |
| `fstype` | `Option<String>` | `fstype` | `None` (skip) | no | The `disk_image`'s file system: `ext4` (when absent), `ext3` or `ext2`; another one is refused. |
| `format` | `Option<String>` | `format` | `None` (skip) | no | `raw` (default), `qcow2`, `vmdk`. |
| `read_only` | `bool` | `read_only` | `false` | no | Has to be `true` for a `disk_image`. |

`RootfsKind` — `oci` | `local_dir` | `disk_image` (serde `snake_case`).

A **`disk_image`** root is the same on macOS, Linux and Windows. Nothing is ever written
into the image: the sandbox gets a writable disk of its own over it, as over an image from
a registry, which a stop keeps and a snapshot copies. So `read_only: true` has to be given,
and several sandboxes can use one image at the same time, but no sandbox can have it as a
writable mount meanwhile. That holds among sandboxes only: another program on the
computer can still write to it, so leave it alone while a sandbox uses it. The sandbox's
disk has only what differs from the image. When the image at the path is another one by the
next start, also of a snapshot's copy, the start is refused. It is told by its size and its
first 64 KiB as the sandbox reads them, where the file system has its UUID and when it was last
written: a copy, a backup that is put back, another time of the file or the same disk as qcow2 are
the same image. (An image that is built so that every build has the same UUID and times can be
another one unseen: give each build its own.) Put the first one or a copy of it back, or give the
sandbox a new disk with `nanosb restart --new-disk`: the old one is kept in the sandbox's folder
as `rw-other-image.ext4`. To go on with it over the first image, stop the sandbox, first give the
`rw.ext4` that is there now another name (else it is overwritten: it has the files written since),
and then give the kept one the name `rw.ext4`. An
image that was not unmounted cleanly lacks its last changes: its journal is not applied, as
nothing is written to it. Run `e2fsck` on it first. The file system begins with the image; one with partitions is
refused. The image needs no boot loader, kernel or init. Its architecture has to be that of
the computer. On macOS, Linux and Windows a sandbox with such a root did not start up to
0.4.0-rc5.

## `RootfsPatch`

A pre-boot patch applied to the rootfs before the VM boots. Tagged union on
`op` (serde `tag = "op"`, `snake_case`).

All `patches` of a spec together can have 127 KiB as JSON, and so can all `scripts`,
unless the root is a folder: more is refused at the create. (The path of a `from` does not
count.) Put a long text into a
file, and use `copy_file`.

They are applied in order, as root, before the workload starts, on every boot over what
the disk has by then: on a `local_dir` root by the host, on an image's root by the
guest's agent, on every system the same. What they make below the user's home is the
user's. `from` is read anew on each boot, so it has to stay there: one that is missing
fails the start with its path, a patch that can't be applied fails the boot. On Windows a
copied file is executable when a sandbox marked it so (`chmod +x` in a shared folder),
otherwise its mode is 0644; `mode` says it for a single file.

| `op` | Fields | Notes |
|---|---|---|
| `mkdir` | `path` (string), `mode?` (u32) | Create a directory (parents as needed). |
| `text` | `path` (string), `content` (string), `mode?` (u32) | Write/replace a text file. |
| `copy_file` | `from` (string), `to` (string), `mode?` (u32) | Copy a single host file into the rootfs. |
| `copy_dir` | `from` (string), `to` (string) | Recursively copy a host directory. |
| `remove` | `path` (string), `recursive` (bool) | Remove a path from the rootfs. |

## `RegistrySpec`

Per-sandbox registry configuration.

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `host` | `String` | `host` | — | **yes** | e.g. `ghcr.io` or `localhost:5050`. |
| `insecure` | `bool` | `insecure` | `false` | no | Allow insecure HTTP. |
| `skip_tls_verify` | `bool` | `skip_tls_verify` | `false` | no | |
| `username` | `Option<String>` | `username` | `None` (skip) | no | |
| `password` | `Option<String>` | `password` | `None` (skip) | no | |

## `SecurityProfile`

`default` | `restricted` (serde `snake_case`). `default` is the serde default.

## `SecurityContext`

In-guest OCI security context. This build enforces **no** in-guest
seccomp/capabilities/apparmor; any unenforced field is rejected at create (see
`SecurityContext::unenforced_field`). `run_as_user` is always allowed.

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `capabilities` | `Vec<String>` | `capabilities` | `[]` | no | Non-empty → rejected. |
| `seccomp_profile` | `Option<String>` | `seccomp_profile` | `None` (skip) | no | Non-empty → rejected. |
| `apparmor_profile` | `Option<String>` | `apparmor_profile` | `None` (skip) | no | Non-empty → rejected. |
| `no_new_privileges` | `Option<bool>` | `no_new_privileges` | `None` (skip) | no | `true` → rejected. |
| `run_as_user` | `Option<String>` | `run_as_user` | `None` (skip) | no | Allowed; cloud `security_context.run_as_user`. |

## `DockerConfig`

Docker-in-VM configuration: a `dockerd` inside the sandbox microVM, with its
data root on a dedicated ext4 disk image. Every field has a serde default, so
`{"enabled":true}` is a complete block. The same struct backs the `docker:`
block of `sandbox.yml`, and both front doors (local CLI and `nanosb supervise
--spec -`) apply the same validation (`DockerConfig::validate` in
`runtime/crates/runtime-config`). A block with `enabled: false` is never
validated and has no runtime effect.

| Field | Type | JSON key | Default | Required | Units | Notes |
|---|---|---|---|---|---|---|
| `enabled` | `bool` | `enabled` | `false` | no | — | Start the in-VM Docker daemon. |
| `runtime` | `DockerRuntime` | `runtime` | `dockerd` | no | — | Wire values `dockerd` \| `podman` \| `containerd`; only `dockerd` is supported, the others are rejected at create. |
| `storage_driver` | `DockerStorageDriver` | `storage_driver` | `overlay2` | no | — | Wire values `overlay2` \| `vfs` \| `fuse-overlayfs`; `overlay2` and `vfs` are supported, `fuse-overlayfs` is rejected at create. |
| `data_size_bytes` | `u64` | `data_size_bytes` | `21474836480` (20 GiB) | no | bytes | Size of the sparse ext4 data disk mounted at `/var/lib/docker`. Minimum `1073741824` (1 GiB, `DOCKER_MIN_DATA_SIZE_BYTES`). An existing disk is grown to a larger size on the next create and never shrunk; the host warns when free space is short. |
| `network` | `DockerNetwork` | `network` | `host` | no | — | Wire values `host` \| `bridge` \| `none`; `host` and `bridge` are supported, `none` is rejected at create. `bridge` (Tier 2) needs the netfilter-enabled libkrunfw: the helper advertises the `docker_bridge` capability only then (and, like `docker`, only on a protocol `1.1.0` hello; see [protocol.md §3](protocol.md#3-handshake-hello--version--capability)), and create fails without the firmware. With `host`, containers use the guest network (`docker run --network host ...`). |
| `daemon_json` | `HashMap<String, JSON>` | `daemon_json` | `{}` | no | — | Extra `daemon.json` keys. Only the Tier-1 allowlist is accepted (`log-driver`, `log-level`, `log-opts`, `registry-mirrors`, `insecure-registries`, `dns`, `dns-opts`, `dns-search`, `mtu`, `default-address-pools`, `max-concurrent-downloads`, `max-concurrent-uploads`, `max-download-attempts`, `shutdown-timeout`, `default-ulimits`, `labels`, `features`, `live-restore`); keys that would widen isolation (`iptables`, `bridge`, `data-root`, `storage-driver`, `hosts`, `tls*`, `runtimes`, `userns-remap`, ...) are rejected. Mirror and insecure-registry entries must be strings without embedded credentials. |
| `preload_images` | `Vec<String>` | `preload_images` | `[]` | no | — | Images pulled once the daemon is ready. Entries must be non-empty, not URLs, and must not embed credentials. |
| `rootless` | `bool` | `rootless` | `false` | no | — | `true` is rejected at create (rootless Docker is not supported). |
| `socket` | `String` | `socket` | `/var/run/docker.sock` | no | — | Daemon socket path in the guest. Must be an absolute path under `/run/` or `/var/run/` (the guest tmpfs), checked per path segment: no empty segment (`//`), no `..` segment (`..` inside a name such as `foo..sock` is fine), a non-empty final file name, and no whitespace. The socket is group-owned by `developer` when that guest group exists (the runtime creates it when `user` is `developer`); otherwise it is root-only. |

Registry credentials are not part of `DockerConfig`. When `enabled` is true,
every [`RegistrySpec`](#registryspec) entry with both `username` and `password`
also logs the in-VM daemon in to that registry. The credentials travel only in
the boot env (`NANOSB_DOCKER_AUTH`), never in `config.json`; the guest init
unlinks the boot env file once loaded and scrubs `NANOSB_DOCKER_AUTH` from the
workload `command`'s env. The workload gets `DOCKER_CONFIG=/run/nanosb/docker`.

Example:

```json
{
  "image": "ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest",
  "docker": {
    "enabled": true,
    "data_size_bytes": 21474836480,
    "network": "host",
    "daemon_json": { "log-driver": "json-file" },
    "preload_images": ["alpine:3.20"]
  }
}
```

### `DockerStatus` (in the `status` response)

`Response::Status` carries an optional `docker` field of type `DockerStatus`.
It is present only when the sandbox's config enables Docker and is omitted
otherwise (so a status without Docker is wire-identical to older builds). A
sandbox whose VM is not running reports no `docker` field.

| Field | Type | JSON key | Default | Required | Units | Notes |
|---|---|---|---|---|---|---|
| `state` | `DockerState` | `state` | — | **yes** | — | `starting` \| `ready` \| `restarting` \| `failed` \| `stopped`. `ready` means dockerd answered `GET /_ping`. The supervisor reports `starting` until the guest has written its status (or when the guest cannot be reached within 3 s). The whole `docker` object is omitted unless the VM is `running` and not paused: a stopped or exited sandbox has no daemon, and a paused VM is not probed. |
| `error` | `Option<String>` | `error` | `None` (skip) | no | — | Failure reason when `state` is `failed`, or the last restart cause. |
| `restarts` | `u32` | `restarts` | `0` | no | count | Daemon restarts attempted so far. |
| `updated_ms` | `u64` | `updated_ms` | — | **yes** | ms since epoch | Time of the guest's last status write. |

The guest writes the status atomically to `/run/nanosb/docker-status.json`.
Example: `{"type":"status","state":"running","pid":4242,"docker":{"state":"ready","restarts":0,"updated_ms":1765280000000}}`.

## `MonitorConfig`

Activity-monitoring configuration. Absent (`monitor` omitted) means defaults:
monitoring **on**, every layer on. Every field has a default, so
`{"layers":{"proc":false}}` is a complete block. The same fields back the
`monitor:` block in `sandbox.yml` (where `redact.extra_patterns` is flattened
into `redact_extra_patterns`).

The person who launches the sandbox decides which layers run. Nothing a host
policy file says can refuse a sandbox; its `layers` and `max_size_bytes` are
defaults that apply only to values the sandbox does not set (an explicit
`true` is the sandbox's choice and wins).

> **Status:** the block is validated identically for `sandbox.yml` and for a
> `SandboxSpec` passed to `nanosb supervise` (an invalid block, or a `pty` that
> conflicts with `layers.pty`, is rejected with an error naming the field).
> **Older runtimes fail open.** `SandboxSpec` is decoded without
> `deny_unknown_fields`, so a runtime that predates `layers` silently ignores it.

| Field | Rust type | JSON key | Default | Required | Unit | Notes |
|---|---|---|---|---|---|---|
| `enabled` | `bool` | `enabled` | `true` | no | — | Master switch: turn monitoring off for this sandbox. |
| `layers` | `MonitorLayers` | `layers` | all unset (on) | no | — | Which layers run; see [`MonitorLayers`](#monitorlayers). |
| `pty` | `Option<bool>` | `pty` | — | no | — | **Deprecated** alias of `layers.pty`, also emitted (equal to `layers.pty`) so older supervisors keep honouring it. Both set to different values is an error. |
| `require` | `Vec<MonitorSource>` | `require` | `[]` (skip) | no | — | **Deprecated and ignored.** Still accepted so old specs load. A layer that is on must run, so a separate "required" list has no purpose. |
| `keep` | `bool` | `keep` | `false` | no | — | Keep the activity log after the sandbox is removed. |
| `max_size_bytes` | `Option<u64>` | `max_size_bytes` | `None` (skip; effective `268435456`, 256 MiB) | no | bytes | Per-sandbox log cap. Minimum `16777216` (one 16 MiB segment); smaller values are rejected. |
| `redact_extra_patterns` | `Vec<String>` | `redact_extra_patterns` | `[]` (skip) | no | — | Extra regexes applied to terminal output only. A pattern that does not compile, matches the empty string, or is broad enough to match ordinary text is rejected. |

### `MonitorLayers`

Every field is `Option<bool>`, default `None` (skip): unset means "the sandbox
did not choose", which is on unless a host policy default says otherwise.

| Field | JSON key | Notes |
|---|---|---|
| `net` | `net` | Network flows. |
| `fs` | `fs` | Shared-folder file activity. |
| `proc` | `proc` | Processes, connections, privilege, tamper (guest kernel sensor). |
| `exec` | `exec` | Exec requests and results through the exec channel. |
| `pty` | `pty` | Terminal input/output (redacted). Unset: decided by the front door (on for the local CLI/TUI, off for the node agent / shim). |
| `console` | `console` | Guest console output (redacted). |

A layer that is off is not collected at all. `MonitorSource` is `net` \| `fs`
\| `proc` \| `exec` \| `pty` \| `console` (lowercase). There is no export
destination field: a spec cannot choose where activity data is sent.

## `SecretEntry`

| Field | Type | JSON key | Default | Required | Notes |
|---|---|---|---|---|---|
| `key` | `String` | `key` | — | **yes** | |
| `value` | `Option<String>` | `value` | `None` (skip) | no | Never returned in responses, never persisted. |

## Related enums

- **`PullPolicy`** — `always` | `missing` | `never` (serde `snake_case`).
- **`DockerRuntime`** — `dockerd` | `podman` | `containerd` (serde `snake_case`); only `dockerd` is supported.
- **`DockerStorageDriver`** — `overlay2` | `vfs` | `fuse-overlayfs`; `fuse-overlayfs` is rejected.
- **`DockerNetwork`** — `host` | `bridge` | `none` (serde `snake_case`); `none` is rejected.
- **`DockerState`** — `starting` | `ready` | `restarting` | `failed` | `stopped` (serde `snake_case`).
- **`StatVirtualization`** — `strict` | `relaxed` | `off` (serde `snake_case`); no effect yet.