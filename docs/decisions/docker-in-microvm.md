# Decision — Docker in the microVM (Epic 7)

Status: accepted — Tier 1 implemented (2026-10-19); Tier 2 kernel support implemented (2026-10-24)
Related: Epic 7 (#132), Epic 8 (#143), `docs/decisions/volume-backings.md`,
`docs/decisions/security-context-contract.md`, `docs/protocol/protocol.md`.
Tests: [`docs/docker-in-microvm-test-matrix.md`](../docker-in-microvm-test-matrix.md) (behavior → test → level).

## 1. Context

Epic 7 adds a Docker runtime inside the microVM so agents can build and run
containers without touching the host. The guest kernel is libkrunfw Linux
6.12.76. The runtime is delivered as a config surface plus a `Capability::Docker`
advertisement and a guest delivery channel (`NANOSB_DOCKER` JSON, present only
when Docker is configured, omitted otherwise).

Two tiers are planned:

- **Tier 1** runs `dockerd` with `--bridge=none --iptables=false
  --ip6tables=false`; containers use `--network host`. Outbound traffic goes
  through gvproxy virtio-net / TSI. No kernel change is required.
- **Tier 2** needs kernel modules (`BRIDGE`, `NETFILTER`, `NF_NAT`, `IP_NF_*`,
  `NETFILTER_XTABLES`, `NFT_*`, `NET_SCHED`, `NET_CLS_CGROUP`), a libkrunfw
  rebuild, and a deps bundle update. `NFT_COMPAT` is required too: current
  Debian/Ubuntu images ship iptables-nft, which runs every xtables match and
  target (`addrtype`, `MASQUERADE`, `DNAT`) through nft_compat; without it
  dockerd fails to install its bridge NAT rules. That is Epic 8 (#143); the kernel support
  and daemon-side bridge wiring are implemented (see §4). The rebuilt firmware
  has been installed into the local deps bundle (`~/.nanosandbox/libs/`).

This document records the security and isolation posture for the feature and
the safe defaults that ship with it.

## 2. Threat model

The microVM (libkrun) is the trust boundary. Everything inside it is guest
state; everything outside it is host state. The model below lists the surfaces
and how each is contained.

- **Container reach (guest only).** Containers run inside the guest kernel.
  A container can only reach other guest processes, the guest filesystem, and
  whatever the guest network exposes. It has no direct path to the host.
- **Host boundary.** The microVM is the boundary. A container escape is a guest
  compromise, not a new host surface: the host already treats the guest as
  untrusted and isolates it via libkrun. Docker adds no host-facing attack
  surface beyond what the VM already presents.
- **dockerd as guest root.** `dockerd` runs as root inside the guest. Access to
  the Docker socket is guest-root-equivalent: anyone who can reach the socket
  can start privileged containers and read guest secrets. The socket is a guest
  resource, so this does not cross the boundary, but it does concentrate
  privilege inside the guest.
- **Container to virtiofs workspace.** The workspace is mounted into the guest
  via virtiofs. A container can read and write the workspace like any guest
  process. Workspace isolation keeps the host project behind virtiofs, so a
  container cannot reach host files outside the mounted tree.
- **Container to network.** Container traffic is subject to the same
  `NetworkConfig` / gvproxy / TSI rules as the rest of the guest. In Tier 1 the
  container shares the guest network namespace (`--network host`), so it is
  bounded by the guest's network policy, not by a per-container policy.
- **Privileged containers.** A privileged container runs with guest root and
  can mount devices, load kernel modules, and otherwise act as the guest root.
  Because the guest is already the boundary, this is contained, but it is still
  the highest-privilege guest actor and should be off by default.
- **Tier-2 netfilter attack surface.** Tier 2 enables bridge networking and
  netfilter inside the guest. That adds a large, kernel-level attack surface
  (iptables/nftables parsing, NAT, bridge handling) inside the guest. It is
  contained by the VM boundary, but it is a meaningful increase in guest kernel
  exposure. It was deferred to Epic 8 for that reason and is now implemented
  behind the opt-in `docker_bridge` capability.

## 3. Safe defaults

- **`docker.enabled` defaults to `false`.** Docker is opt-in. A sandbox does not
  run a daemon unless the user asks for it.
- **Host networking is the Tier 1 default.** `network: host` keeps containers
  on the guest network namespace, subject to the existing gvproxy / TSI policy,
  and avoids the netfilter surface entirely.
- **Privileged containers are not prevented.** Anyone with access to the Docker
  socket (including the `developer` agent user) can start privileged
  containers. That is guest-root-equivalent and is contained by the VM boundary,
  not by Docker. There is no in-guest enforcement: Docker authorization plugins
  are deliberately forbidden in `daemon_json`.
- **Resource limits.** Docker inherits the existing VM ceilings (CPU, memory,
  PID, inode, IO). `data_size_bytes` (default 20 GiB) deliberately bounds the
  Docker storage footprint so a runaway image or layer cannot exhaust the guest
  disk. These are guidance, not a separate quota mechanism.
- **`daemon_json` is validated against a Tier-1 allowlist.** Only keys that do
  not widen or subvert the Tier-1 isolation surface are accepted; keys such as
  `bridge`, `iptables`, `runtimes`, `default-runtime`, and `data-root` are
  rejected, as are unknown keys (so a typo fails loudly instead of being
  dropped). Validation runs host-side in `DockerConfig::validate()` and is
  enforced again in the guest before the daemon starts.
- **Secrets are never persisted into Docker state or preload images.** Secrets
  are injected into the guest environment and must not be written into the
  Docker storage directory, image layers, or container metadata. `preload_images`
  must not embed secret material, and registry mirror / insecure-registry
  entries must not carry `userinfo@`; both are rejected by `validate()`.
- **Registry credentials authenticate the daemon through the secrets
  channel.** There is no Docker-specific credential field: `spec_to_config`
  copies every `SandboxSpec.registry[]` entry with both `username` and
  `password` into `DockerConfig.registry_auths` when Docker is enabled
  (`DockerRegistryAuth`'s `Debug` redacts the password). `extract_boot_env`
  moves them into the boot env as `NANOSB_DOCKER_AUTH` (plus
  `DOCKER_CONFIG=/run/nanosb/docker` unless the user set it), so
  `config.json`, `deploy.json`, the supervisor argv and `NANOSB_DOCKER` never
  carry them; the runtime strips any left on the config before building
  `NANOSB_DOCKER`. They are not on the kernel command line.
  **In plaintext they pass through the boot env file (shared with sandbox
  secrets) and then rest in one place:**
  - host `<sandbox_dir>/agent/env`, the boot env file (written owner-only
    0600, inside the 0700 sandbox dir), seen by the guest as `/agent/env`
    through the read-write `agent` virtiofs share. It exists only during
    boot: the guest init (libkrun fork `9fbc8426`) unlinks it right after
    loading it, before the exec-agent or the workload starts, which removes
    the host copy too; if the unlink fails it truncates the file. The runtime
    also removes any leftover file when the VM stops (`LibkrunRuntime::stop`);
  - guest `/run/nanosb/docker/config.json` on the `/run` tmpfs, mode 0640,
    group `developer` when that group exists. This copy stays for the VM's
    lifetime because the Docker CLI reads it.

  No workload environment carries `NANOSB_DOCKER_AUTH`: the runtime sets the
  init hook `KRUN_SCRUB_ENV=NANOSB_DOCKER_AUTH`, and the init unsets the
  listed names (plus `NANOSB_ENV_FILE`) in a workload `command` (PID 1, exec'd
  by the init) just before exec. The exec-agent, spawned earlier as a sibling,
  inherits the credentials, writes `config.json`, and unsets them in its own
  env, so exec sessions do not inherit them. Sandbox secrets are deliberately
  not scrubbed — they are meant for the workload and exec sessions. Guest root
  can still read the exec-agent's initial environment
  (`/proc/<pid>/environ`). Verified live on macOS/HVF (2026-12-09) by
  `crates/client/tests/boot_env_live.rs`: the env file is gone in the guest
  and on the host, the workload and exec sessions keep the sandbox secret
  without `NANOSB_DOCKER_AUTH`, and `config.json` still carries the
  registry. The runtime refuses to put
  `NANOSB_DOCKER_AUTH` on the kernel command line: with no boot env file
  (legacy mode, or next mode without an `agent` extra mount) it drops the
  credentials and logs why. `auths` keys are the registry host verbatim,
  except Docker Hub (`docker.io`, `index.docker.io`, `registry-1.docker.io`),
  which is keyed `https://index.docker.io/v1/` as the Docker CLI expects. The exec-agent writes `config.json` atomically, and only
  once `/run` is a tmpfs, so the Docker copy never lands on the data disk.
  `/run/nanosb/docker` is setgid 2770 `root:developer`, so the workload's
  `docker login` and buildx can keep state under `DOCKER_CONFIG`; without a
  `developer` group it stays root 0750 and the guest logs why. Preload pulls
  run with `DOCKER_CONFIG=/run/nanosb/docker`. Remaining edges:
  `DOCKER_CONFIG` is exported to the workload even when the guest refused or
  failed to write `config.json` (the Docker CLI then finds no credentials), and
  credentials are not re-resolved on a cold restart: a spec-origin sandbox
  restarted through the helper (`start_or_restart` → `restart_sandbox`) boots
  without registry auths, exactly like its sandbox secrets, because the helper
  records no source to re-resolve them from.

## 4. Current state (Tier 1 daemon + Tier 2 bridge networking)

D5 ships the config surface, `Capability::Docker`, and guest delivery; D3/D4
provision the data disk and start the Tier-1 daemon:

- `docker.enabled` (default `false`)
- `runtime` (`dockerd` only)
- `storage_driver` (`overlay2` | `vfs`)
- `data_size_bytes` (default 20 GiB, minimum 1 GiB)
- `network` (`host` | `bridge`)
- `daemon_json`
- `preload_images`
- `rootless`
- `socket` (default `/var/run/docker.sock`; must be an absolute path under
  `/run` or `/var/run`, with no `..` or whitespace, so it lives on the per-boot
  tmpfs and cannot go stale)

`DockerConfig::validate()` rejects everything else when `enabled: true`:
`podman`/`containerd` runtimes (not implemented), the `fuse-overlayfs` storage
driver (not in the guest image), `network: none` (it had no behavior distinct
from Tier 1's default of no container network), a data disk under 1 GiB, and
sockets outside `/run` or `/var/run`. The enum values still deserialize so the
error is a clear validation message rather than a parse failure.

Guest delivery is `NANOSB_DOCKER` JSON, present only when Docker is configured
and omitted otherwise.

Every front door wires Docker through one host helper, split into a pure
half and a side-effect half in `nanosb_host::deploy`:

- `plan_docker` (no I/O) adds the `/var/lib/docker` disk-image mount and, when
  the exec channel is not wired yet, plans the guest exec-agent with the
  `agent` extra mount, because the exec-agent is what bootstraps `dockerd`.
  With Docker the agent always runs **resident** (`KRUN_EXEC_AGENT`), which
  the guest init starts as root before it drops the workload to the spec
  `user`: bootstrapping needs root (mount `/run` and the data disk, start
  `dockerd`). With no workload `command`, the workload is the agent's `idle`
  placeholder (run as the spec user). Exec sessions run as root unless the
  request sets `workload_user`, which drops that session to the workload user
  (`/.nanosb_user.json`); the TUI's agent PTY and the desktop's terminal always
  ask for it, so the code agent still runs as `developer`. Without this a `developer` workload made
  the agent itself non-root, and Docker could not start at all.
- `materialize_docker` creates/grows the sparse data disk and, when planned,
  stages the exec-agent binary. Staging writes a temp file and renames it over
  the old one (identical content is left alone), so a guest executing the old
  binary keeps its inode; it also clears a stale `exec.sock` from a previous
  VM (libkrun unlinks and rebinds that path at boot).
- `wire_docker` = both, used by the paths that always (re)spawn: the spec path
  (`prepare_supervisor_spawn`, used by `nanosb supervise` and the helper's
  `create_sandbox`) and the TUI.
- `nanosb apply` hashes the *planned* config the same way the supervisor
  records `config_hash` (boot env merged back in, sorted keys), so `--dry-run`
  reports the same action as a real apply and a running, unchanged Docker
  sandbox stays `unchanged`. It runs `materialize_docker` only for a sandbox it is about to
  spawn (`created`, `recreated` or `started`), after stopping any running VM,
  so it never unlinks a live `exec.sock` or rewrites the agent a running guest
  executes.

A `sandbox.yml` `docker:` block therefore needs the exec-agent installed in
the guest-bin dir, the same as `nanosb exec`.

**Tier 1 is implemented.** Setting `docker.enabled: true` provisions a sparse
raw data disk (`disk_image: "raw"`, `fstype: "ext4"`) attached as virtio-blk
with block_id `diskN`, mounts it at `/var/lib/docker`, writes `/etc/docker/daemon.json` (one that the user mounts there replaces it, the pinned storage settings included), and starts
`dockerd` in the guest at boot with `--bridge=none --iptables=false
--ip6tables=false`. `DOCKER_HOST` is set in the boot environment by the
host runtime (the exec-agent no longer sets it). The guest exec-agent links
`runtime-config` and re-runs `DockerConfig::validate()` before starting
`dockerd`, so there is a single policy source and no copied key lists; its
dockerd flags and daemon.json are built by the pure `docker_plan` module. `rootless` is not supported in Tier 1: a `rootless: true` block
is rejected loudly at config resolution (and refused again in the guest) instead of
booting without a daemon. Tier 2 (bridge networking, netfilter, kernel rebuild)
is Epic 8 (#143); the kernel support is implemented and verified with Docker's
`check-config.sh` (all "Generally Necessary" options enabled).

Tier 1 has no default bridge. Containers must use `docker run --network host
...` (or `network_mode: host` in Compose, `--network none` for no network), and
image builds `docker build --network host ...`: without it a `RUN` step fails
with `network bridge not found`. Docker's default bridge requires the Tier-2
kernel. With a helper that advertises the
`docker_bridge` capability (advertised, like `docker`, only on a protocol
`1.1.0` hello; see `docs/protocol/protocol.md`), set `docker.network: bridge` and Docker starts with
its default `docker0` bridge, iptables/NAT, and IPv4 forwarding (the exec-agent
enables the bridge sysctls at boot, and passes no networking flags to
`dockerd`: an `mtu` comes only from `daemon.json`, since a duplicate `--mtu`
flag makes dockerd refuse to start). `docker run hello-world` works once the
image is present because it needs no networking.

**Firmware gating.** Bridge mode is only advertised and allowed when the
installed libkrunfw was built with the netfilter overlay. The build
(`runtime/scripts/ci/write-netfilter-marker.sh`, run after
`check-docker-netfilter-config.py --built` passes) writes the marker
`libkrunfw.docker-netfilter` (content: the kernel version) next to the firmware;
`install-deps` copies it alongside `libkrunfw*`. `runtime::firmware::
docker_netfilter_supported()` searches the same directories as
`preload_libkrunfw` (plus `/usr/lib64` and `/usr/lib` on Linux) and is true only
when the marker sits in the first directory that contains a libkrunfw library,
so a stale marker elsewhere never counts. When unsupported: the supervisor and
`nanosb-runtime` omit `docker_bridge` (`docker` stays advertised), sandbox
creation with `docker.network: bridge` fails with an actionable error, and the
guest exec-agent reports status `failed` ("guest kernel lacks bridge netfilter")
without starting dockerd if `/proc/sys/net/bridge/bridge-nf-call-iptables` is
missing.

**Data disk handling (fail closed).** The guest selects the disk whose virtio-blk
serial equals the exact tag from `NANOSB_MOUNTS` (no prefix guessing), then
inspects its first 1 MiB. It runs `mkfs.ext4` only when the disk is entirely
blank; an ext4 disk is mounted as is; any other content is refused rather than
formatted. A missing tag or device, a refused disk, or an `mkfs`/`mount`
failure stops Docker: `dockerd` is not started and the failure is logged and
recorded as status `failed` (see below), never silently falling back to rootfs
storage. Growth is applied on the next boot: when the host enlarges
`docker-data.img` (it grows, never shrinks), the guest runs `resize2fs` after
mounting an existing filesystem if the device exceeds the size recorded in
its ext4 superblock by more than 1 MiB (never after a fresh `mkfs`; a resize
failure is only a warning). The host also re-applies the size before every
boot, including an in-place `restart`: libkrun's raw block backend (imago)
serves a guest discard that reaches the end of the disk by truncating the
host file, and `mkfs.ext4` discards the whole device, so after the first boot
`docker-data.img` can be shorter than the ext4 inside it (64 KiB short on a
4 GiB disk, observed live on macOS arm64). Without the regrow
the next boot sees a smaller device and the mount fails with ext4 "bad
geometry" (`EINVAL`); the regrown tail reads as zeroes, as the discard
promised. The sparse image is not reserved up front, so the
host logs a warning when free space on the sandbox directory's filesystem is
below `data_size_bytes`; it does not fail, since oversubscription is intended.

**Readiness, status, and supervision.** The guest reports dockerd's state in
`/run/nanosb/docker-status.json` (`DockerStatus` in `nanosb-protocol`:
`state` of `starting`/`ready`/`restarting`/`failed`/`stopped`, optional `error`,
`restarts`, `updated_ms` in epoch milliseconds), written atomically (tmp +
rename, mode 0644). Readiness is a successful `GET /_ping` (`200 OK`) on the
configured socket, polled every 200 ms for up to 60 s, not the mere existence
of the socket file. If the socket already answers, dockerd is considered
running (`ready`) and not started again; a leftover socket file with no daemon
is removed before spawning. A missing `dockerd` binary, an invalid config, a
data disk failure, or a readiness timeout yields `failed` with a reason (the
last 2000 bytes of `/var/log/dockerd.log` on timeout). After `ready`, a
supervisor thread reaps dockerd; an unexpected exit sets `restarting` and
restarts it after 1 s, 2 s, then 4 s, then `failed` once three consecutive
restart attempts fail to reach `ready`. A restart that reaches `ready` resets
that streak, so occasional crashes over a long session never exhaust it; the
status file's `restarts` stays cumulative. Only an explicit `stopped` state in the status file
(written by the clean-shutdown path) suppresses a restart; a missing or
unparsable file does not.

**Graceful stop.** Before the VM is shut down, a graceful sandbox stop drains
dockerd: the host supervisor runs a short POSIX sh script in the guest through
the exec agent (bounded to 20 s). It writes `stopped` to the status file first
(so the supervisor thread does not restart the daemon), sends `TERM` to the pid
in `/run/docker.pid`, waits up to 15 s for it to exit, then runs `sync` and
unmounts `/var/lib/docker` (falling back to a read-only remount if it is still
busy), so the next boot mounts a clean ext4 journal instead of replaying it. A
missing pidfile or dead pid skips the kill but still syncs. A drain failure is
logged and the stop continues. `--force` stops and SIGKILL do not drain, nor
does a sandbox whose exec agent is unreachable.
`nanosb stop` waits up to 45 s (drain worst case plus normal stop) for the sandbox to reach
`stopped`/`error`, and fails with an error rather than reporting success if it is still stopping.
`nanosb apply` (recreate) and `nanosb delete` force-stop, which skips the drain, but they
wait the same 45 s bound so a graceful stop already draining does not make them fail early.

**Live evidence (2026-10-19, macOS arm64, next mode).** With
`claude-docker` from a local registry and a 4 GiB `data_size_bytes`, the sandbox
booted with `/dev/vda` (virtio-blk serial `disk0`) formatted ext4 and mounted at
`/var/lib/docker`; `docker info` reported `Storage Driver: overlay2`,
`Cgroup Version: 2`, `Docker Root Dir: /var/lib/docker`; and
`docker run --rm --network host hello-world` exited 0 with
"Hello from Docker!". The opt-in assertion is
`crates/client/tests/epic7_docker_live.rs`.

`dockerd` is started with `--group developer` when that group exists. Like
the plain agent images, `docker-base` (and so every `<agent>-docker` image,
including `claude-docker`) ships no user. When the workload user is
`developer` (the default for `sandbox.yml` agents; a protocol `SandboxSpec`
sets `user: "developer"`), the runtime creates that guest user and group at
boot (with the host's uid/gid, so an image may show that gid under another
name such as `dialout`, plus a locked `/etc/shadow` entry so `su`/`runuser`
from root work), so the socket is group-owned by `developer`'s group and the
non-root code agent can use the daemon. Otherwise the workload runs as root, and the socket and
`DOCKER_CONFIG` stay root-only. Socket access is still guest-root-equivalent
(§2): the agent is the intended privileged guest actor.

**Disk quota.** The data disk image (`<sandbox_dir>/docker-data.img`) lives in
the sandbox dir that the supervisor's per-sandbox disk quota
(`resources.disk` / `NANOSB_SANDBOX_DISK_MB`) monitors. The quota counts
allocated blocks (`st_blocks × 512` on unix), not apparent sizes, so the sparse
image counts only what `dockerd` has actually written: images, containers,
build cache and volumes all count toward the quota, and exceeding it stops the
VM like any other sandbox write. Set `disk` with Docker's working set in mind
(or leave it unlimited). Deleting images inside the guest does not shrink the
image's allocation unless the guest discards the freed blocks.

## 5. Acceptance criteria mapping

- **#137 AC1** — The `docker` config round-trips protocol → runtime → guest.
  Covered by D5: the protocol `DockerConfig` maps into the runtime config and
  is delivered as `NANOSB_DOCKER`; the no-silent-drop test asserts every field.
- **#137 AC2** — The default (`None` / `enabled: false`) is a no-op with a
  byte-identical boot. Covered by D5: the field is omitted from serialized
  config and the guest env var is omitted when Docker is not configured.
- **#137 AC3** — A `docker` capability is advertised and can be gated by
  clients. Covered by D5: `Capability::Docker` is part of the protocol
  capability vocabulary.
- **#141 AC1** — A threat model for in-VM containers is documented. Covered by
  §2 of this document.
- **#141 AC2** — Defaults are safe and risky options are opt-in. Covered by §3.
- **#141 AC3** — No host escape beyond the existing microVM boundary is
  introduced. Covered by §2: the microVM remains the trust boundary.

## 6. Consequences

- Docker is opt-in and off by default, so existing sandboxes are unaffected.
- Tier 2 changes the guest kernel: the netfilter/bridge/NAT stack is compiled
  in. The VM boundary still contains the added attack surface (§2).
- `daemon_json` is validated against a Tier-1 allowlist before a daemon start;
  unsafe, unknown, and credential-bearing entries fail loudly at resolution.
- The guest remains the trust boundary; container compromise is a guest
  compromise, contained by libkrun.

## 7. Follow-ups

- Unsupported options: **rejected.** `runtime` other than `dockerd`,
  `storage_driver: fuse-overlayfs`, `network: none`, `data_size_bytes` below
  1 GiB, and sockets outside `/run` / `/var/run` fail `validate()` loudly.

- `daemon_json` validation: **done.** `DockerConfig::validate()` enforces a
  Tier-1 allowlist host-side, and the guest guard enforces the same rules before
  starting `dockerd`.
- Secrets-never-persisted: **enforced.** `preload_images` and registry mirror /
  insecure-registry entries that embed credentials are rejected.
- `rootless`: **decided — unsupported in Tier 1.** A `rootless: true` block is
  rejected explicitly rather than silently booting without a daemon. Revisiting
  rootless and its socket-permission model is Tier 2+ work.
- Tier 2 kernel rebuild and deps bundle (Epic 8, #143): **kernel rebuild done.**
  The base configs enable the netfilter/bridge/NAT stack; `check-config.sh`
  reports all "Generally Necessary" options enabled. The daemon-side bridge
  wiring is implemented in the exec-agent; the rebuilt firmware was installed
  into the local deps bundle (`~/.nanosandbox/libs/`). A live bridge-mode VM
  test remains opt-in.
