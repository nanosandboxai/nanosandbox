# Epic — Windows support (product repo part)

Status: draft
Date: 2026-12-11
Roadmap and design: [`docs/windows/roadmap.md`](../windows/roadmap.md),
[`docs/windows/windows-runtime-analysis-and-design.md`](../windows/windows-runtime-analysis-and-design.md).
The other half of the issues (test infrastructure, WHP spike, dependency builds,
the `nanosb-win-*` crates, installer) was in a repository of its own, now
`windows/`: [`docs/windows/epics.md`](../windows/epics.md).

Target: Windows 11 x64 only; native WHP microVM per sandbox; no admin at run
time; protocol v1.0.0 unchanged; one engine (libkrun) on all platforms.

Dependency rule: the workspace depends on the crates in `windows/crates/` only
under `[target.'cfg(windows)'.dependencies]`. Those crates never depend on another
workspace crate; the `impl VmDriver` adapter lives here.

Conventions: title `WIN-<n> — <title>`; labels `windows`, `P1`/`P2`/`P3`, epic
label.

## W2 — Land the platform seam

Branch `feat/windows-platform-seam` (22 commits, reviewed, not pushed).

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-10 | Push the branch, open the PR, get CI green | Every job passes, including `windows-host` and `host-layer` | P1 |
| WIN-11 | Live macOS lifecycle check | `nanosb run alpine echo ok`; pause, resume, stop; `nanosb ps -a` shows exit 143; `rm -f` on a running sandbox leaves no directory | P1 |
| WIN-12 | Linux compile of the peer-credential path | Linux CI job builds and tests the supervisor (`SO_PEERCRED` via `AsRawFd`) | P1 |
| WIN-13 | Windows tests as a normal user | `nanosb-platform` and host-crate tests pass at medium integrity and elevated (needs WIN-1); cross-integrity connect test added | P1 |
| WIN-14 | Harden the Windows stop event | Event is not squattable (DACL to the user, fail if it already exists) and works across sessions, or is replaced by a control message | P1 |
| WIN-15 | Real `restrict_to_user` on Windows | Protected DACL for the current user when the path is outside the profile; test with `NANOSB_HOME` on another drive | P2 |
| WIN-16 | Clean-ups | `libkrun.rs` and `gvproxy.rs` use `sys::nanosb_home()`; workspace `clippy -D warnings` clean | P3 |

## W4 — libkrun 2.0 migration

Gated by the spike verdict (WIN-9). macOS and Linux first.

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-22 | Port the fork's patches to libkrun 2.0 | next-mode init, `KRUN_EXEC_AGENT`, macOS virtio-fs hardening rebased on a pinned `main` commit in `nanosandboxai/libkrun` | P1 |
| WIN-23 | `libkrun-sys` for the 2.0 API | Bindings regenerated; `runtime` compiles against them | P1 |
| WIN-24 | Live verification on 2.0 | `docs/live-verification.md` and `-linux.md` scenarios pass; boot time within 10% of 1.19 | P1 |
| WIN-25 | Upstream the init changes | PRs opened upstream for the generic parts; fork delta documented | P3 |

## W5 — ext4 disk-image rootfs (integration part)

Windows default; opt-in on macOS/Linux with `NANOSB_ROOTFS=disk`.

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-29 | Image cache builds ext4 per digest | `ImageManager` produces and caches one read-only ext4 image per OCI digest using `nanosb-ext4`; `RootfsSource::DiskImage` used when the flag is set | P1 |
| WIN-30 | Guest init overlay | Guest init mounts a per-sandbox writable disk over the base with overlayfs; `fresh_rootfs` deletes the overlay | P1 |
| WIN-31 | Quota and snapshots on disks | Fixed-size overlay enforces `disk`; snapshot create/restore/fork copy the overlay file; all snapshot conformance scenarios pass in disk mode on Linux | P1 |

## W7 — Windows driver and supervisor

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-38 | `WhpDriver` implements `VmDriver` | Maps `SandboxConfig` to `nanosb_win_vmm::VmSpec`; `detect_driver()` returns it on Windows | P1 |
| WIN-39 | Supervisor runs on Windows | Detached and foreground modes, control pipe, logs, timeout, stop/kill with exit codes 143/137, restart; state files as on Unix | P1 |
| WIN-40 | Exec channel | `exec`, `exec_stream`, `shell`, `attach`, PTY, and all `fs/*` verbs work through the vsock bridge | P1 |
| WIN-41 | Full capability list on Windows | Helper advertises all 14 capabilities; Windows-only volume dispatch removed in favour of the supervisor path | P1 |
| WIN-42 | Exec-agent staging on Windows | x86_64 musl agent staged without relying on a host exec bit; guest sees it executable | P1 |
| WIN-43 | Isolated workspace inside the guest | Clone lives on the guest disk; changes move between the host repo and the guest by git over the exec channel; `auto_sync` honoured | P1 |
| WIN-44 | Shared workspace (best effort) | virtio-fs from NTFS; documented limits (case, modes, symlinks, CRLF, notifications) | P2 |
| WIN-45 | Mounts and volumes into the VM | Bind mounts, read-only mounts, dir-backed volumes attach; disk-image volumes supported | P2 |
| WIN-46 | Networking | gvproxy link, publish TCP/UDP, `scope: private`, DNS overrides, OAuth callback forwarding | P1 |
| WIN-47 | Conformance on Windows | All 40 protocol scenarios pass against the real helper on the Windows VM as a normal user | P1 |

## W8 — CLI and TUI on Windows

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-48 | Full `nanosb` builds on Windows | `cargo build -p nanosb-cli` (default features) succeeds; Unix-only code in `src/main.rs`, `src/gitcmd.rs`, `sandbox`, `gateway` moved behind `nanosb-platform` or gated | P1 |
| WIN-49 | TUI on Windows Terminal | Input, resize, paste, clipboard, colours; headless TUI test suite passes on Windows | P1 |
| WIN-50 | `nanosb doctor` Windows checks | Windows 11 build, x64, firmware virtualization, `HypervisorPlatform`, deps present, free disk; each failure names the fix (uses `nanosb-win-setup`) | P1 |
| WIN-51 | Windows paths in config and CLI | Drive letters, `\` and `/`, long paths, `mounts.host`, `--project`, `env_file`; tests for each | P1 |

## W9 — SDK transports

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-52 | Specify the Windows endpoint | `docs/protocol/protocol.md` defines the pipe name (`\\.\pipe\nanosb-` + first 16 hex of SHA-256 of the normalised path) with test vectors, and the server-identity check SDKs must perform | P1 |
| WIN-53 | Python transport | Named-pipe client + identity check; conformance green on Windows | P1 |
| WIN-54 | TypeScript/Node transport | same | P1 |
| WIN-55 | Go transport | same | P1 |
| WIN-56 | Ruby transport | same | P2 |
| WIN-57 | Java transport | same | P2 |
| WIN-58 | C#/.NET transport | same | P1 |
| WIN-59 | Kotlin transport | same | P2 |
| WIN-60 | Rust SDK on Windows | `nanosandbox-sdk` tests pass on Windows (uses `nanosb-client`) | P1 |
| WIN-61 | `ManagedRuntime` on Windows | Downloads and installs the `windows-amd64` bundle into `NANOSB_HOME`; `.exe` helper name; offline mode | P1 |
| WIN-62 | SDK CI on Windows | `sdk-ci` runs every SDK's conformance driver on `windows-latest` | P1 |

## W10 — Release (product part)

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-66 | `windows-amd64` release artifacts | Release pipeline builds and uploads `nanosb.exe`, `nanosb-runtime.exe`, the exec-agent and pulls `deps-windows-amd64.zip`; checksums published | P1 |
| WIN-67 | Documentation | Install, requirements, workspace-mode differences, troubleshooting on the docs site | P2 |
| WIN-68 | Live verification report | `docs/live-verification-windows.md`: every CLI command and capability exercised on a clean Windows 11 machine | P1 |
| WIN-69 | Agent images on Windows | All 11 agents start, sign in and complete a headless prompt from `linux/amd64` images | P1 |

Parity is reached when WIN-47, WIN-62 and WIN-68 pass.
