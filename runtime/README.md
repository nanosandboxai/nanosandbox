# Nanosandbox Runtime

VM-based sandbox engine using libkrun FFI.

> **Platform Status**: **macOS Apple Silicon** is stable. **Linux x86_64 (KVM)** is
> live-verified (see [`../docs/live-verification-linux.md`](../docs/live-verification-linux.md));
> Linux aarch64 uses the same code path but is not yet exercised. On
> **Windows 11 x64** the host crates and the slim helper build and pass tests,
> but there is no VM driver yet (WHP driver in progress).

## Overview

Nanosandbox Runtime is a VM engine providing hardware-isolated execution
environments. Each sandbox runs in its own microVM, delivering stronger security
guarantees than traditional containers that share the host kernel.

This crate handles VM lifecycle, OCI image management, and containerization. It
does **not** contain agent logic — agent-specific functionality lives in the
in-repo [Sandbox SDK](../sandbox).

## Key Features

- **VM-Level Isolation** — Each sandbox runs in its own microVM via libkrun (KVM/HVF)
- **OCI Image Support** — Use any container image from Docker Hub, GHCR, or private registries
- **Sub-Second Boot Times** — Optimized VM startup using libkrun
- **TSI Networking** — Transparent Socket Impersonation for seamless network access
- **Next-Mode Console Boot** — console I/O fds, extra virtiofs mounts, and microVM-layer network bring-up for vanilla images
- **Cross-Platform** — macOS Apple Silicon (stable), Linux x86_64 KVM (live-verified)
- **Guest kernel hardening** — every boot sets `kernel.unprivileged_bpf_disabled=1`,
  `kernel.perf_event_paranoid=3`, `vm.unprivileged_userfaultfd=0`,
  `kernel.dmesg_restrict=1`, `kernel.kptr_restrict=2` and
  `kernel.io_uring_disabled=2` as `sysctl.*` kernel parameters
  (`GUEST_SYSCTLS` in `src/runtime/libkrun.rs`), so workloads cannot use
  unprivileged BPF, io_uring or userfaultfd, or read kernel pointers and the
  kernel log. Applies to every front door (local CLI, node agent, shim).

## Architecture

```
Application (CLI, SDKs)  [../src, ../sdk]
       |
   Sandbox SDK  [../sandbox]
       |
   Nanosandbox Runtime (this crate)
       |
   +-------+-------+
   |               |
   Image           Runtime Backend
   Manager         (libkrun FFI)
   |               |
   OCI             libkrun + libkrunfw
   Registry        |
                   Hardware Virtualization
                   (KVM / HVF)
```

## Public API

Key exports from the `runtime` crate:

| Export | Description |
|--------|-------------|
| `Sandbox` | Lifecycle management: create, start, stop, destroy, exec |
| `SandboxConfig` | Builder for VM configuration (CPUs, memory, image, mounts, networking) |
| `ImageManager` | OCI image operations: pull, list, remove, prune |
| `Runtime` | Low-level platform abstraction over libkrun FFI |

Additional re-exports include `SandboxConfig`, `ExecResult`, `ExecOptions`,
`SandboxStatus`, `SandboxRegistry`, `SandboxInfo`, `OciBundle`, `CredentialStore`,
`NetworkConfig`, `NetworkMode`, `NetworkScope`, `Mount`, `MountType`,
`PortMapping`, `ImageRef`, `PulledImage`, `PruneResult`. The exact set is defined
in `crates/runtime/src/lib.rs`.

## Platform Support

| Platform | Runtime | Hypervisor | Status |
|----------|---------|------------|--------|
| **macOS** | libkrun FFI | HVF (Hypervisor.framework) | **Stable** |
| **Linux** | libkrun FFI | KVM | **Live-verified (x86_64)** |

### Platform Notes

- **macOS Apple Silicon (M1/M2/M3/M4)**: Stable. Use the install script for setup.
- **Linux x86_64**: Live-verified on KVM. Requires `/dev/kvm` accessible to the user.
- **Windows 11 x64**: Host crates and the slim helper build and pass tests; no VM driver yet (WHP driver in progress).

### Directory mode (`NANOSB_OCI_ROOTFS=dir`)

The root is the extracted image directory, shared over virtiofs. Guest
ownership and modes live in the `user.containers.override_stat` xattr
(`uid:gid:mode`) wherever the host user cannot chown: always on macOS, and on
Linux when the runtime runs as an unprivileged user (the libkrun fork's Linux
server, branch `feat/linux-virtiofs-override-stat`, see
`runtime/scripts/patches/README.md`). On such a Linux host:

- The root share is root's where no owner is kept: an entry without an
  override shows `0:0`, so a workload running with the host user's uid
  cannot write what the host user owns. Host modes there are the server's
  own access only (0600 / 0700); the guest's mode is in the override.
  Image files get the same when extracted.
- A host file system without `user.*` xattrs (tmpfs before Linux 6.6, many
  NFS mounts) is refused as a writable root (a read-only root is served).
- What the runtime makes for the workload carries its owner: the home and
  working folders it creates (`uid:gid:755`), `/.nanosb_user.json`
  (`0:0:444`), and the root folder itself when the image names no owner
  for it (`0:0:755`; without it the macOS server shows the host user's uid,
  which a runtime-created workload user has). Its own `agent` share is
  `0:0:700` (the boot env file `0:0:600`); the exec agent's share
  `/.nanosb-bin` is read-only.
- Project and agent-state mounts keep the host user's owner where none is
  kept (the workload must write them) and the guest's rwx bits plus owner
  access on the host; guest chown there is kept in the override.
- `trusted.*` attributes (overlayfs in the guest, e.g. dockerd) are kept as
  `user.virtiofs.trusted.*`; symlink, fifo and socket owners are kept for
  one VM run (after a restart they show as root's on the root share).
- Cost: each lookup or getattr of a regular file or folder costs about
  1.1 µs more (an open, `fgetxattr` and close on the host); on a project
  mount each stat therefore opens and closes the file on the host, so host
  file watchers see one event per stat.

## Build Instructions

### Prerequisites

- Rust (see `rust-toolchain.toml`)
- libkrunfw (guest firmware) — built from the submodule
- macOS: `brew install lld llvm` (for cross-compiling libkrun's init blob)
- Linux: KVM enabled (`/dev/kvm` accessible)

### Build libkrun (first time only)

libkrun is consumed as a prebuilt static library from the nanosandbox fork. Build it once:

```bash
./scripts/build-libkrun.sh
```

This clones [nanosandboxai/libkrun](https://github.com/nanosandboxai/libkrun)
branch `nanosandbox` (base upstream v1.19.5) at a pinned SHA, builds it as
`libkrun.a`, and places it in `~/.nanosandbox/lib/`. The fork carries the
nanosandbox customizations (next-mode init, macOS virtiofs hardening) as commits.

### Build

```bash
cargo build -p runtime
```

### Test

```bash
cargo test -p runtime --lib
```

### Custom libkrun path

```bash
export LIBKRUN_LIB_DIR=/path/to/libkrun.a/dir
cargo build -p runtime
```

## Driving the runtime

The runtime is driven in-process by the `nanosb` supervisor and out-of-process
through the `nanosb-runtime` helper over the versioned NDJSON protocol (`exec`,
`wait`, `kill`, PTY). See [`../docs/protocol/protocol.md`](../docs/protocol/protocol.md)
and the [`../sdk`](../sdk) clients.

The in-guest exec agent runs **resident alongside the PID-1 workload** (Epic 178):
when a workload command is set the runtime exports `KRUN_EXEC_AGENT` so the
libkrun fork's init backgrounds the agent, keeping the workload as PID 1. So
`nanosb exec` and the containerd shim's `exec` work for a normal container, not
only for the no-command case. See
[`../docs/runtime-capability-contract.md`](../docs/runtime-capability-contract.md) §3.3.

`runtime::exec::ExecClient` negotiates the exec channel version with the
agent. v2 brings binary framing, exact bytes (`next_raw_event`,
`write_stdin_bytes`) and persistent sessions (`session_open`,
`session_attach`, `session_list`, `session_close`). The client falls back to
v1 for older agents. See
[`../docs/protocol/exec-channel.md`](../docs/protocol/exec-channel.md) and the
threat model in
[`../docs/architecture/terminal-transport-security.md`](../docs/architecture/terminal-transport-security.md).
The guest agent's tests (the `exec_agent` lib's unit tests and the bin's
connection tests) run with `scripts/guest-test.sh` (aarch64 musl build,
executed in an `alpine` container on macOS).

## This Crate Does NOT Contain

| Concern | Where to find it |
|---------|-----------------|
| Console streaming / logs | CLI ([`../src`](../src), `nanosb`) |
| MCP server management | [Sandbox SDK](../sandbox) |
| Agent configuration / `sandbox.yml` parsing | [Sandbox SDK](../sandbox) |
| Docker images for agents | [Registries](../registries) |
| Session management | [Sandbox SDK](../sandbox) |

## Related Components (monorepo)

- [Sandbox SDK](../sandbox) — Agent-aware SDK and `sandbox.yml` parsing
- [Language SDKs](../sdk) — Eight protocol clients + conformance harness
- [Registries](../registries) — Open-source MCP registry sources, agent VM images
- [CLI](../src) — `nanosb` CLI + TUI
- [Docker-in-microVM test matrix](../docs/docker-in-microvm-test-matrix.md) — every Docker behavior mapped to its unit/live test, with the open gaps

## Comparison with Alternatives

| Feature | Nanosandbox | Microsandbox | Docker | gVisor |
|---------|-------------|--------------|--------|--------|
| Isolation | VM (KVM/HVF) | VM (libkrun) | Namespace | User-space kernel |
| OCI Registry Support | Any | Own registry | Any | Any |
| Linux Support | Yes (KVM) | Yes | Yes | Yes |
| macOS Support | Apple Silicon | Apple Silicon | Yes | No |
| Windows Support | Host + helper only (no VM driver yet) | No | Yes | No |
| Boot Time | <1s | <1s | <0.5s | <0.5s |
| Self-Hosted | Yes | Requires server | Yes | Yes |

## License

Apache-2.0
