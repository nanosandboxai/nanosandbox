# Nanosandbox on Windows — analysis and design

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](README.md).

Status: draft for review (2026-12-10)
Source runtime analysed: `/Users/janvaca/devdone-labs/nanosandbox` at `cb8cca0` (v0.3.0)

## 1. Summary

**Goal.** Run the same nanosandbox runtime on Windows: same `nanosb` CLI/TUI, same
`sandbox.yml`, same protocol v1.0.0, same eight SDKs, same agent images, each
sandbox in its own hardware-isolated microVM that our runtime creates and manages.

**Conclusion.** It is feasible, and the cleanest route is the one Docker took:
a VMM that calls the **Windows Hypervisor Platform (WHP)** directly, with no
Hyper-V role, no WSL and no admin rights at run time. For nanosandbox that
VMM should stay **libkrun**, whose upstream `main` (2.0) now carries a WHP
backend. That backend is unreleased, so the design keeps a driver seam with a
contingency:

| Driver | What it is | Role |
|---|---|---|
| `whp` (native) | `nanosb.exe` + libkrun 2.0 WHP backend, one VMM process per sandbox | **Built first (decided 2026-12-10)**; the Windows default |
| `wsl` (bridge) | The existing Linux x86_64 runtime, unchanged, inside a dedicated WSL2 distro using nested KVM; Windows `nanosb.exe` is a protocol client | Contingency only: built if the step 0 spike fails, or later as a fallback |

Docker Sandboxes cannot be the base: its local runtime is a closed product
with no local API (section 3).

**Decided:** native WHP first; Windows 11 x64 only; ext4 disk-image rootfs on
Windows only (opt-in flag elsewhere). **Still open** (section 10): why the
first Windows track was archived.

## 2. How the runtime works today

Layering, top to bottom:

```
nanosb CLI/TUI, 8 SDKs            src/, sdk/
   │  NDJSON protocol v1.0.0 over a Unix socket
nanosb-runtime helper             src/bin/nanosb_runtime.rs
   │  control.sock per sandbox
supervisor (one per sandbox)      src/supervisor/      setsid, owns VM, console, logs, gvproxy
   │  spawns `internal-boot-vm`, JSON request on stdin
runtime crate                     runtime/crates/runtime   OCI pull, rootfs bundle, libkrun FFI
   │  krun_start_enter (never returns)
libkrun.a (fork of v1.19.5) + libkrunfw (kernel)   →   KVM / Hypervisor.framework
   │
guest: patched init (next mode) + resident exec-agent on vsock port 1024
```

What each sandbox VM is built from:

| Function | Mechanism today | Where |
|---|---|---|
| Root filesystem | OCI layers unpacked to a host directory, shared via virtio-fs (`krun_set_root`); disk image also supported (`krun_set_root_disk`) | `runtime/src/image.rs`, `libkrun.rs:981` |
| Extra mounts, workspace | virtio-fs shares; workspace is a `git clone --local` on the host | `libkrun.rs:1155`, `sandbox/src/project.rs` |
| Network | virtio-net over a Unix **datagram** socket to a gvproxy sidecar; TSI fallback | `libkrun.rs:988`, `runtime/gvproxy.rs` |
| Port publish | gvproxy forwarder API | `runtime/mod.rs` `expose_port_to` |
| Exec channel | guest vsock port bridged to `<sandbox>/exec.sock` | `libkrun.rs:1180`, `guest/crates/exec-agent` |
| Console | virtio-console wired to inherited file descriptors | `libkrun.rs:1355` |
| Pause / resume | `SIGSTOP` / `SIGCONT` to the VMM process | `src/supervisor/proto.rs:251` |
| Stop / kill | `SIGTERM`, then `SIGKILL`; exit code `128 + signal` | `runtime/mod.rs`, capability contract §3.1 |
| Disk quota | supervisor polls directory size | `src/supervisor/mod.rs:597` |
| Snapshots | recursive directory copy | `src/supervisor/snapshots.rs` |

Unix-only code is concentrated, which makes a port tractable. Lines matching
`libc::`, Unix sockets or `std::os::unix`, by file:

| File | Hits | Nature |
|---|---|---|
| `src/supervisor/proto.rs` | 55 | Unix sockets, signals |
| `src/supervisor/mod.rs` | 40 | `setsid`, sockets, signals |
| `runtime/src/runtime/libkrun.rs` | 26 | process spawn, fds, paths as bytes |
| `src/bin/nanosb_runtime.rs` | 16 | Unix listener |
| `runtime/src/exec.rs` | 14 | Unix socket to exec agent |
| `crates/host/src/supervisor/client.rs` | 11 | Unix socket client |
| TUI, deploy, client, others | under 10 each | terminal, sockets |

Everything above the socket layer (protocol, spec parsing, OCI pull, admission
logic, TUI rendering) is portable Rust.

### 2.1 The archived Windows track

Windows was supported until October 2026 and removed in PR #90 (about 20,000
lines; branch `archive/windows-track`). It used a different architecture from
macOS and Linux:

- **HCS** (Host Compute Service, `computecore.dll`), the API WSL2 uses, rather (not supported)
  than WHP. One HCS utility VM per sandbox. (not supported)
- **HvSocket** for every host-guest channel, with a registered service GUID
  per port (FUSE rootfs 50000, gateway 50001, blobs 50002, SSH 50022, workspace
  shares 50010-50025).
- **HCN NAT** networking. The source notes a roughly 60 second TCP convergence
  delay, which is why channels were moved to HvSocket.
- **FUSE over vsock** for the rootfs, because a rootfs directory on NTFS loses
  POSIX permissions; an SSH key was passed on the kernel command line.
- A vendored libkrun tree, a forked `vm-memory`, a `libkrunfw-win` DLL crate and
  a kernel extraction tool.
- A separate gateway transport (`hvsocket.rs`, 887 lines) and SSH path that the
  other platforms did not use.

The repository does not record why it was archived. The code suggests the cost:
a second engine and a second transport stack to maintain, and HCS needing (not supported)
elevated rights (a third-party analysis states HCS requires admin or membership (not supported)
of Hyper-V Administrators; not verified here). **Lesson for this design: Windows
must reuse the same engine, protocol and guest contract, differing only in a
thin platform layer.**

## 3. What others do

### 3.1 Docker Sandboxes

Verified from Docker's install and architecture docs and its April 2026
architecture post:

- Docker wrote its own VMM. It uses Hypervisor.framework on macOS, **Windows
  Hypervisor Platform** on Windows and KVM on Linux.
- Windows requirements: **Windows 11, 64-bit Intel or AMD**, the
  `HypervisorPlatform` optional feature. No Hyper-V role, no Docker Desktop.
  Installed with `winget install Docker.sbx`.
- Workspace arrives through filesystem passthrough (virtio-fs with caching).
- All outbound TCP goes through a host proxy; an HTTP(S) forward proxy injects
  credentials outside the VM.
- Each sandbox has its own Docker daemon inside the VM.
- The API and TypeScript SDK cover **cloud sandboxes only** and need a paid
  subscription. Local sandboxes are driven only by the `sbx` CLI.

So Docker confirms the target shape (WHP direct, unprivileged, Windows 11 x64)
but offers nothing to build on. Its VMM is not published as a library, and
wrapping `sbx` would mean a Docker login, Docker's image and kit model, and none
of our protocol verbs. It could be an optional "delegate" driver later; it is
not a base.

### 3.2 libkrun

- Latest stable release is **v1.19.8** (6 Nov 2026). The 1.x line has no Windows
  support. Nanosandbox pins a fork based on v1.19.5 carrying the next-mode init
  and macOS virtio-fs patches.
- Upstream `main` is **libkrun 2.0**. It contains a `src/whp` crate and the
  README lists WHP "on Windows (upcoming)". The README warns the 2.0 API is not
  backwards compatible and may still change.
- Not verified, reported secondhand: a Windows virtio-fs host implementation
  under `src/devices/src/virtio/fs/windows/`, x86_64 only, and 2.0 expected
  around the end of 2026. One fork's README mentions a single-vCPU limit on
  Windows. **These need a hands-on spike (section 8, step 0).**

### 3.3 Other VMMs considered

| Option | Windows host | Why not the base |
|---|---|---|
| OpenVMM (Microsoft, Rust) | Yes, WHP, x64 and ARM64 | No stable embedding API, not on crates.io; would be a second engine |
| crosvm | WHPX code exists | Reported as untested upstream; directory sharing Linux only (not supported) |
| Cloud Hypervisor | No (MSHV is a Linux host) | Not applicable |
| Firecracker | No | Linux/KVM only |
| QEMU + WHPX | Yes | Heavy, slow boot, GPL binary to ship, no virtio-fs daemon on Windows (not supported) |
| HCS (archived approach) | Yes | Second engine, elevated rights, HCN NAT problems |

## 4. Approaches

### A. Native WHP through libkrun 2.0 (chosen)

`nanosb.exe` links or loads libkrun built for `x86_64-pc-windows-msvc`. One VMM
process per sandbox, exactly as on macOS and Linux.

- For: one engine on three platforms; unprivileged; no WSL dependency; best
  startup and I/O; our runtime truly manages its own sandboxes.
- Against: depends on an unreleased backend; requires migrating the fork's
  patches and the FFI from 1.19 to 2.0 on all platforms; x86_64 only at first.

### B. WSL2 bridge (contingency)

Ship a dedicated WSL2 distro (`wsl --import nanosandbox …`) containing the
existing Linux x86_64 `nanosb-runtime`, libkrunfw and gvproxy. Sandboxes are
KVM microVMs nested inside the WSL2 utility VM. Windows `nanosb.exe` runs the
TUI and SDK transport and forwards protocol frames into the distro.

- For: the Linux/KVM path is already live-verified, so almost no engine work;
  full feature parity on day one; lets the Windows client, installer, SDK and
  CI work start immediately.
- Against: needs WSL2 and nested virtualization (reported working on Windows 11
  only; absent on Windows 10 and on Snapdragon); a second layer of
  virtualization; Windows-side project files reach the guest through `/mnt/c`
  (9p), which is slow; `.wslconfig` settings are per user and shared with the
  user's other distros; some managed machines disable WSL.

### C. Revive the HCS track (not supported)

Rejected. It reintroduces the second engine that was removed.

### D. Delegate to Docker `sbx`

Rejected as the base (section 3.1). Possible later as an optional driver for
users who already have it.

### Decision

**A, native WHP first** (chosen 2026-12-10). The original recommendation was B
first because it does not wait on libkrun 2.0; the choice of A accepts that
dependency in exchange for a single engine and no WSL requirement.

Consequences:

- The step 0 spike becomes a hard gate. If a device the design needs
  (virtio-blk root, vsock bridge, virtio-net, console) does not work under WHP,
  the options are to fix it upstream, or fall back to B.
- The libkrun 2.0 migration moves onto the critical path and touches macOS and
  Linux too.
- The driver seam is still built, so B can be added later without rework. Both
  drivers would present the same protocol and capability list.

## 5. Target architecture

```
                 Windows host
 nanosb.exe (CLI/TUI)      SDKs (ManagedRuntime)
        │ NDJSON protocol v1.0.0 over a named pipe
 nanosb-runtime.exe  ── driver selection: whp | wsl
        │
   ┌────┴─────────────────────────────┬───────────────────────────────┐
   │ whp driver                       │ wsl driver                    │
   │ supervisor.exe per sandbox       │ wsl.exe -d nanosandbox        │
   │  (Job Object, named pipes)       │   nanosb-runtime (Linux)      │
   │ boot-vm process: libkrun 2.0     │   supervisor → libkrun → KVM  │
   │  → WHP partition                 │   (existing code, unchanged)  │
   │ gvproxy.exe sidecar              │   gvproxy                     │
   └──────────────────────────────────┴───────────────────────────────┘
   guest (both): libkrunfw kernel, patched init, exec-agent, linux/amd64 images
```

### 5.1 The platform seam (prerequisite for both drivers)

Introduce a small `nanosb-platform` crate and move every OS-specific call behind
it. This is a refactor of the existing code with no behaviour change on macOS
and Linux.

| Abstraction | Unix implementation | Windows implementation |
|---|---|---|
| `LocalListener` / `LocalStream` | Unix stream socket, mode 0600 | Named pipe `\\.\pipe\nanosb-<user SID>-<name>`, DACL limited to the user |
| `spawn_detached` / `spawn_owned` | `setsid` / plain child | `CreateProcess` with `DETACHED_PROCESS`, plus a Job Object with kill-on-close for owned children |
| `terminate(graceful)` / `kill` | `SIGTERM` / `SIGKILL` | control message, then `TerminateJobObject` |
| `pause` / `resume` | `SIGSTOP` / `SIGCONT` | suspend and resume the VMM process threads (or a libkrun pause call if 2.0 offers one) |
| exit status mapping | `128 + signal` | fixed codes: 143 for graceful stop, 137 for kill, to keep the contract |
| host capacity | `sysconf`, `statvfs` | `GlobalMemoryStatusEx`, `GetDiskFreeSpaceEx` |
| paths | bytes | UTF-16, long-path prefix, `%USERPROFILE%\.nanosandbox` |

Also replace `RuntimeBackend`'s single-variant enum with a `VmDriver` trait so
`whp` and `wsl` plug in beside `Libkrun`.

Why named pipes rather than Unix sockets on Windows: Windows has `AF_UNIX`
stream sockets, but Rust's standard library and tokio do not expose them, and
there is no datagram variant. Named pipes have first-class tokio support, a real
ACL model, and are reachable from all eight SDK languages. Each SDK gains a
small Windows transport; the frames on the wire are unchanged.

### 5.2 Native WHP driver, device by device

| Function | Windows design | Risk |
|---|---|---|
| Hypervisor | WHP via libkrun 2.0. Needs the `HypervisorPlatform` feature (one-time admin and reboot to enable), then runs unprivileged | Medium: backend maturity |
| Guest kernel | libkrunfw built as `krunfw.dll`, loaded dynamically (keeps the LGPL boundary) | Low: done before in the archived track |
| Guest arch | x86_64. Agent images need `linux/amd64` manifests; the exec-agent needs an x86_64 musl build (both already needed for Linux x86_64 hosts) | Low |
| Root filesystem | **ext4 disk image**, built in user space from OCI layers, attached read-only via virtio-blk; per-sandbox writable overlay disk mounted by the guest init with overlayfs | Medium: new image builder and init change |
| Workspace | Default `isolated` mode: clone into the guest's ext4 disk and sync through the exec channel's `fs` verbs or git. `shared` mode: virtio-fs passthrough from NTFS | High for shared mode (see 5.3) |
| Network | gvproxy Windows build as sidecar. Replace the Unix datagram link with a stream link (`krun_add_net_unixstream` equivalent, or TCP loopback / named pipe to gvproxy's QEMU-style listener). TSI as fallback only if the WHP backend supports it | Medium: transport must be verified |
| Port publish, OAuth callback forwarding | gvproxy forwarder API, bound to loopback to avoid firewall prompts | Low |
| Exec channel | guest vsock port 1024 bridged to a host named pipe or loopback socket, wrapped as `LocalStream` | Medium: depends on what the WHP backend can bridge to |
| Console | virtio-console attached to pipe handles in place of fds; PTY handling stays in the guest exec-agent, so no ConPTY is needed on the host side | Low |
| Disk quota | Fixed-size overlay disk gives a hard limit, replacing the polling check | Improvement |
| Snapshots | Copy the overlay disk file; block cloning on ReFS/Dev Drive where available | Improvement |
| vCPU count | Cap to what the backend supports; report through `nanosb capacity` | Unknown until spike |

### 5.3 Filesystem: the hardest part

A Linux root filesystem cannot live as plain files on NTFS. Ownership, modes,
symlinks, device nodes, hard links and case-sensitive names are lost or need
privileges. The archived track hit this and worked around it with FUSE over
vsock. macOS avoids it with extended attributes.

**Proposal: on Windows the rootfs is always an ext4 image.**

- Build ext4 directly from the layer tarballs in user space (no mount, no
  admin). One read-only base image per OCI image digest, cached.
- Each sandbox gets a sparse writable disk; the guest init stacks it over the
  base with overlayfs. `fresh_rootfs` becomes "delete the overlay".
- Side benefits: hard disk quotas, fast snapshots, far fewer host files (which
  also removes most Windows Defender scanning overhead that the archived track
  fought with an exclusion rule), and no path-length problems.
- The runtime already has `RootfsSource::DiskImage` and `krun_set_root_disk`,
  so the boot path exists. On macOS and Linux it is opt-in behind a flag; the
  virtio-fs directory rootfs stays their default.

**Workspace sharing** is where Windows semantics leak:

| Concern | Effect on a Linux guest over virtio-fs from NTFS |
|---|---|
| Case-insensitive names | Repos with names differing only by case break |
| No POSIX modes or owners | Executable bit and ownership must be synthesised |
| Symlinks | Creation needs Developer Mode or privilege |
| Line endings | `core.autocrlf` checkouts show as modified inside the guest |
| Change notifications | inotify does not see host-side edits |
| Performance | Many small files (node_modules) are slow |

Because nanosandbox's default workspace is already a disposable per-sandbox
clone, the recommended Windows default keeps that clone **inside the guest
disk** and moves changes with git (fetch/push between the host repo and the
guest clone over the exec channel). Shared mode stays available, documented as
best effort.

### 5.4 WSL driver

- **Distro**: a minimal rootfs tarball (the Linux release bundle plus libkrunfw
  and gvproxy), imported with `wsl --import` into
  `%USERPROFILE%\.nanosandbox\wsl`. Versioned with the release; upgraded by
  re-import, with state kept on a separate VHD.
- **Transport**: `nanosb-runtime.exe` starts
  `wsl.exe -d nanosandbox --exec nanosb-runtime serve --stdio` and relays frames
  between its named pipe and the child's stdio. This needs one new, small
  feature in the Linux helper: serve the protocol on stdio as well as on a
  socket.
- **Prerequisite checks** in `nanosb doctor`: WSL2 present and recent, nested
  virtualization on, `/dev/kvm` accessible in the distro.
- **Files**: project paths are translated (`C:\src\app` → `/mnt/c/src/app`);
  isolated clones are created on the distro's ext4 disk so the microVM never
  reads through 9p.
- **Ports**: published ports rely on WSL's localhost forwarding; the driver
  verifies reachability and reports a typed error if mirrored or NAT mode
  blocks it.
- **Lifetime**: the driver keeps the distro alive while any sandbox runs and
  lets WSL idle it out afterwards.
- **Capability differences** are reported through `hello`, not hidden.

### 5.5 Client, packaging and operations

| Area | Change |
|---|---|
| CLI/TUI | Terminal input through crossterm's Windows backend; clipboard via `arboard` (already cross-platform); remove direct `libc` calls from `src/tui` |
| `nanosb doctor` | Windows build number, CPU virtualization enabled in firmware, `HypervisorPlatform` feature state, WSL state, conflicting hypervisors, Smart App Control, free disk |
| Installer | `install.ps1` and a winget package; per-user install into `%USERPROFILE%\.nanosandbox` (the layout the archived track settled on); offers to enable the Windows feature with an elevation prompt |
| Signing | Authenticode-sign `nanosb.exe`, `nanosb-runtime.exe`, `gvproxy.exe` and the DLLs; unsigned binaries trip SmartScreen |
| SDKs | Named-pipe transport in each of the eight SDKs; `ManagedRuntime` learns the `windows-amd64` bundle and the `.exe` helper name |
| Release pipeline | New `windows-amd64` artifacts: CLI zip, deps zip (`krunfw.dll`, libkrun, gvproxy), WSL rootfs tarball |
| CI | Protocol conformance harness and unit tests on `windows-latest` (no VM needed). VM end-to-end tests need a runner with nested virtualization: a self-hosted Windows 11 machine or an Azure VM size that exposes it |
| Docs | Requirements, driver selection (`NANOSB_DRIVER=whp|wsl|auto`), workspace-mode caveats |

## 6. Capability parity

| Capability | whp driver | wsl driver | Note |
|---|---|---|---|
| lifecycle, exec, exec_pty, wait, fs, logs, metrics | Yes | Yes | |
| pause / restart | Yes | Yes | whp: thread suspend or VMM pause |
| networking (publish, policy) | Yes | Yes | wsl: depends on localhost forwarding |
| volumes (dir-backed) | Yes, via virtio-fs with NTFS caveats | Yes | Disk-image volumes become natural on Windows |
| snapshots | Yes | Yes | |
| secrets, handles, ephemeral | Yes | Yes | |
| containerd / CRI shim | No | No | Linux-only by design |
| Docker-in-microVM (epic 7) | Follows Linux work | Follows Linux work | Guest-side feature |

## 7. Goals, non-goals, anti-goals

- **Goals**: same protocol, CLI, config and images as macOS/Linux; per-sandbox
  microVM isolation; no admin rights at run time; one VM engine across
  platforms.
- **Non-goals (first release)**: Windows 10; Windows on ARM; Windows containers or Windows guests; GPU
  passthrough; containerd integration on Windows; Windows Server; the Tauri
  desktop app on Windows.
- **Anti-goals**: a second engine or second transport stack only Windows uses;
  requiring Docker Desktop or the Hyper-V role; silently weaker isolation than
  the other platforms.

## 8. Phased plan

| Step | Content | Exit criterion |
|---|---|---|
| 0. Spike (gate) | On a Windows 11 x64 machine: build libkrun `main`; boot the libkrunfw kernel under WHP; test virtio-blk root, vsock bridge, virtio-net to gvproxy, virtio-fs, multi-vCPU, console handles | Written go/no-go per device. A no-go on a required device means fix upstream or switch to the WSL contingency |
| 1. Platform seam | `nanosb-platform` crate, `VmDriver` trait, named-pipe transport, Windows build of CLI/helper/host crates, conformance harness green on Windows CI | `cargo test` passes on `windows-latest`; no behaviour change on macOS/Linux |
| 2. libkrun 2.0 migration | Port the fork's patches and `libkrun-sys` to 2.0 on macOS/Linux first | Existing live verification passes on 2.0 |
| 3. ext4 rootfs | User-space ext4 builder, overlay disk, init change; behind a flag on macOS/Linux | Agent images boot from disk images on macOS/Linux |
| 4. WHP driver | Boot process, gvproxy stream link, exec bridge, pause, Job Objects, quotas, in-guest workspace clone | Full conformance (40 scenarios) natively on Windows 11; live-verification report |
| 5. Release | Installer, winget package, signing, SDK named-pipe transports, `ManagedRuntime` Windows bundle, docs | Signed `windows-amd64` release |
| Later, optional | WSL driver as a fallback | Only if demand or the spike requires it |

Steps 1 and 3 can run in parallel with step 0 and do not depend on libkrun 2.0.
Steps 2 and 4 depend on the spike's result and on how stable upstream `main` is;
pinning a `main` commit in the nanosandbox fork avoids waiting for the 2.0
release.

## 9. Risks

| Risk | Likelihood | Mitigation |
|---|---|---|
| libkrun WHP backend incomplete or slow to stabilise | Medium, and now on the critical path | Step 0 gate before other WHP work; pin a `main` commit in our fork; contribute fixes upstream; WSL driver, then OpenVMM, as contingencies |
| libkrun 2.0 API churn breaks the fork's patches | Medium | Upstream the next-mode init changes before migrating |
| virtio-fs on NTFS semantics break agents in shared mode | High | In-guest clone as the Windows default |
| Nested virtualization unavailable (Windows 10, ARM, managed PCs) | Medium | Clear doctor message; native driver removes the dependency |
| No CI runner with nested virtualization | Medium | Self-hosted runner budgeted in step 1 |
| Enterprise policy blocks `HypervisorPlatform` or WSL | Low to medium | Document both requirements; machine-wide MSI for admins |
| Antivirus overhead on image cache | Low with disk images | ext4 images keep file counts small |

## 10. Open decisions

1. ~~Order of delivery.~~ **Decided: native WHP first.**
2. ~~Supported Windows versions.~~ **Decided: Windows 11 x64 only** for the
   first release. Windows 10 and Windows on ARM are out of scope; `nanosb doctor`
   and the installer reject them with a clear message.
3. ~~ext4 rootfs.~~ **Decided: Windows only** for the first release. macOS and
   Linux keep the virtio-fs directory rootfs as default and can opt in behind a
   flag (which is also how the builder is tested before a Windows VM exists).
4. **Why the first Windows track was archived.** If the reason was something
   other than maintenance cost (for example a specific customer or platform
   blocker), it may change the priorities above.

## 11. Sources

Codebase: `nanosandbox` at `cb8cca0`; history of PR #90 and branch
`archive/windows-track`; `docs/runtime-capability-contract.md`;
`docs/decisions/volume-backings.md`.

External:

- [Why MicroVMs: the architecture behind Docker Sandboxes](https://www.docker.com/blog/why-microvms-the-architecture-behind-docker-sandboxes/)
- [Docker Sandboxes install requirements](https://docs.docker.com/ai/sandboxes/install/)
- [Docker Sandboxes architecture](https://docs.docker.com/ai/sandboxes/architecture/)
- [Docker Sandboxes API (cloud)](https://docs.docker.com/ai/sandboxes-api/)
- [libkrun upstream repository](https://github.com/containers/libkrun)
- [stacklok/go-microvm issue 2: Windows backend options](https://github.com/stacklok/go-microvm/issues/2) (secondhand claims about libkrun WHP and HCS privileges) (not supported)
- [OpenVMM guide](https://openvmm.dev/guide/)
- [crosvm repository](https://github.com/google/crosvm)
- [gvisor-tap-vsock](https://pkg.go.dev/github.com/containers/gvisor-tap-vsock)
- [Accelerated KVM guests on WSL 2](https://boxofcables.dev/accelerated-kvm-guests-on-wsl-2/)
- [WSL issue 13796: no nested virtualization on Windows 10](https://github.com/microsoft/WSL/issues/13796)
