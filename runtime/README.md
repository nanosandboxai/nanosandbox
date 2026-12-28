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
| **Windows 11 x64** | libkrun (`krun.dll`) | WHP (Windows Hypervisor Platform) | **Live-verified (test VM)** |

### Platform Notes

- **macOS Apple Silicon (M1/M2/M3/M4)**: Stable. Use the install script for setup.
- **Linux x86_64**: Live-verified on KVM. Requires `/dev/kvm` accessible to the user.
- **Windows 11 x64**: Windows Hypervisor Platform (WHP) driver (`crates/runtime/src/runtime/whp.rs`), run as the normal user; needs firmware virtualization and the Windows Hypervisor Platform feature (see [`docs/windows.md`](../docs/windows.md)).

### Registry TLS trust

Image pulls verify registry certificates against an explicit root store: the
OS trust store (macOS keychains with their trust settings; on Linux the
system CA bundle; on Windows the certificate store), or, on every system, the
certificates named by `SSL_CERT_FILE` / `SSL_CERT_DIR` in place of it, so
corporate or locally added CAs work. When that set is empty or cannot be
loaded, the bundled Mozilla roots are used. Windows also
adds the bundled roots to its OS set: it puts a root in its store only when its
own TLS first needs it, so a fresh machine's store lacks roots such as Docker
Hub's. A root an administrator removed from the Windows store is therefore
still trusted if the bundled set has it. With `SSL_CERT_FILE` or
`SSL_CERT_DIR` set, Windows adds nothing to the list you chose. The same code
serves every front door
(`nanosb pull`/`run`, `nanosb supervise`, the `nanosb-runtime` helper and the
desktop app). Pulls no longer use the macOS platform verifier, so revocation
is not checked through the OS; a registry configured with `skip_tls_verify`
still skips verification. See `crates/runtime/src/tls_roots.rs`.

### Broken and silent downloads

A registry connection must be made within 15 s and may not go 30 s without a
byte. A layer or the config blob that breaks off is tried again, from where it
stopped if the registry sends parts, until three tries in a row bring nothing
new; the progress never runs backwards. The same for one that a server does not
have at the moment (404, or an error of its own, 5xx): each try asks the
registry itself again, which often sends to a download address that lasts only
for a short time. Not tried again: an answer that will be the same the next
time (401, 403, a pull limit, a wrong digest). The manifest is tried three
times too when the connection breaks or for 5xx, and the token that a registry
gives for it whatever the failure; then the manifest is asked for without one.
A password is sent only once when the token server answers at all: if it is
refused, the pull goes on without the sign-in, which is enough for a public
image. A missing manifest, 401, 403 and a pull limit are told at once, the last
with what helps (`docker login`). A registry that has too many requests at the
moment (429 without a word of pulls) is asked again after 2 s and after 4 s,
for the manifest, a layer and the token (not with a password, see above). A
sandbox start whose image is complete in the cache asks the registry once, and
waits 5 s for its answer (the time of Docker's credential helper does not
count): without one it starts with the cached image, and a notice says so. When
nothing answers at all (no network, an unknown name, or no connection to the
registry within those 5 s), the notice only comes once the registry's last word
on the image is 24 h old. It does the same when a newer image can't be pulled
whole. With the pull policy `missing` a start asks only for an image that is
not whole here, with `never` not at all. A pull that fails keeps the layers
that came, and the next one goes on with them. See
`crates/runtime/src/blob_download.rs`. A start holds the cache lock until its
root is made, and `nanosb cache prune` waits up to 10 s for that and for pulls.

### Firmware library (`libkrunfw`)

The VM boot child loads `libkrunfw` (`libkrunfw.5.dylib` / `libkrunfw.so.5`)
from one folder, `runtime_config::firmware_dir()`:

- `NANOSB_HOME` unset, empty, relative or not an existing folder:
  `~/.nanosandbox/libs`;
- otherwise `$NANOSB_HOME/libs` if the library is there, else
  `~/.nanosandbox/libs` if it is there, else `$NANOSB_HOME/libs` (so a
  missing library is reported where it is expected).

On macOS that folder is the only one besides system paths that the boot
child's deny-default Seatbelt profile may read, and `preload_libkrunfw`
loads from it (then `/opt/homebrew/lib`, `/usr/local/lib`); on Linux it
leads the boot child's `LD_LIBRARY_PATH`. The doctor checks
(`runtime/validation.rs`) and the desktop pre-flight look in the same
folder. The exec agent follows the same `NANOSB_HOME` rule
(`NANOSB_GUEST_BIN_DIR`, else `$NANOSB_HOME/guest-bin` for an existing
absolute `NANOSB_HOME`, else `~/.nanosandbox/guest-bin`); `gvproxy` is
taken from `PATH`, then `$NANOSB_HOME/bin`, then `~/.nanosandbox/bin`.

Behaviour note (local and cloud): installs that set `NANOSB_HOME` load the
library from `$NANOSB_HOME/libs` on macOS too (before, only the folder under
`HOME` was readable to the VM there, so such installs failed to boot);
setups that set `NANOSB_HOME` but keep the library in `~/.nanosandbox/libs`
keep working on both OSes. The cloud node agent and the containerd shim run
`nanosb supervise`, which inherits their environment; nothing in this repo
sets `NANOSB_HOME` for them (`crates/host/src/agent/spawn.rs` passes only
`NANOSB_BOOT_ENV`), so without it they keep loading from
`~/.nanosandbox/libs` (Linux: plus the system library folders) as before.

### Root filesystem cache

Every sandbox gets its own rootfs (`bundles/<id>/rootfs` under the image
cache, `~/.nanosandbox`), built from the image layers in order. OCI
whiteouts are applied while extracting (`.wh.<name>` deletes `<name>` from
lower layers, `.wh..wh..opq` empties the directory of lower-layer content)
and are never written, and a whiteout never acts through a symlink. Each
entry's image uid/gid/mode is stored in the `user.containers.override_stat`
xattr where the host user cannot chown (macOS, and Linux as an unprivileged
user), which libkrun's virtiofs reports to the guest. On such a Linux host the
files themselves get only the server's own access (0600, folders 0700).
Extracted as root on Linux nothing is recorded, and every file stays readable
(and every directory writable) by its owner: a `0000` file reads as `0400`.

On Linux "unprivileged" means without an effective `CAP_SETUID`, whatever the
uid, as libkrun's server decides it. For such a user:

- The file system `NANOSB_HOME` is on must have `user.*` xattrs, in every disk
  mode (tmpfs has them since Linux 6.6, many NFS mounts do not); otherwise the
  start fails and says so.
- With a directory root (`NANOSB_OCI_ROOTFS=dir`) an entry without a recorded
  owner is root's in the guest. The runtime records the owner of what it makes:
  the workload's home, the folders for mounts and what patches add in it are the
  workload's; the rest, `/.nanosb_user.json` and the `agent` share are root's
  (the share 0700, its env file 0600; the agent program is in the read-only share
  `/.nanosb-bin`). A patch's `mode` goes into the record.
- A directory root kept from an older version has no records, so its files are
  root's in the guest until the sandbox gets a new root (stop and start, or
  recreate it). The image cache is rebuilt once; its stamp also names where the
  owners are, so root and an unprivileged user never use each other's entry.

The first create of an image extracts it once into the rootfs cache,
`extracted/<image config digest>/rootfs` plus a `format` stamp. The tree is
built in a temp dir beside it and renamed into place, so the cache is always
a pristine extraction (never a sandbox's modified rootfs) and a failed build
leaves nothing behind; an entry without the current stamp (older versions,
which kept whiteout files in the tree or, on Linux, recorded no owners) is
rebuilt. Every create then clones
the cached tree: APFS `clonefile` on macOS (copy-on-write, about 0.1–0.3 s
for the 1.2 GB Claude image; hard links become separate copy-on-write
files), a file copy on Linux (`copy_file_range`, which reflinks on
btrfs/XFS; hard links, fifos and the ownership xattr are kept, sockets and
device nodes skipped). Extraction streams each layer straight from its blob,
decompressing on a read-ahead thread; it no longer writes decompressed
`<layer>.tar` files (ones left by older versions are still used, and
`nanosb cache prune` removes them). Removing the image (`image_remove`) or
`nanosb cache prune --all` removes the cache entry (not the disk that a sandbox has as
its root, from its start until it is over). See `crates/runtime/src/image.rs` (`create_rootfs`).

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
