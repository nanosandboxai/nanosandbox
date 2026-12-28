# Windows parity roadmap

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](README.md).

Status: draft for review (2026-12-11)
Design: [windows-runtime-analysis-and-design.md](windows-runtime-analysis-and-design.md)
Goal: every capability nanosandbox has on macOS and Linux also works on
Windows 11 x64, using a native WHP microVM per sandbox.

## 1. Where we are

Done (branch `feat/windows-platform-seam` in `nanosandbox`, not yet pushed):
the `nanosb-platform` crate, host crates and the slim `nanosb-runtime` helper
build and pass tests on Windows; `VmDriver` trait in place. On Windows the
helper advertises 4 of 14 capabilities (lifecycle, handles, volumes, wait); no
sandbox can be created yet.

Not done: everything that needs a VM, the full CLI/TUI, SDK transports,
installer and release. Details in section 4.

## 2. How the two repositories split

| Repo | Holds | Depends on |
|---|---|---|
| `nanosandbox` | Product: protocol, CLI/TUI, helper, supervisor, runtime, SDKs, `nanosb-platform`, the `WhpDriver` adapter (`cfg(windows)`) | `nanosanbox-win` crates, by git tag, only under `[target.'cfg(windows)'.dependencies]` |
| `nanosanbox-win` (this repo) | Windows building blocks as crates, Windows dependency builds, installer, test infrastructure, spike | crates.io `nanosb-platform` / `nanosb-protocol` only. **Never** depends on the `nanosandbox` workspace |

The dependency is one-way. Crates here expose their own plain API; the
`impl VmDriver` that adapts them lives in `nanosandbox`. This avoids a
cross-repo cycle and two copies of the trait.

Crates in this repo:

| Crate | Responsibility | Runs on |
|---|---|---|
| `nanosb-win-vmm` | Boot and own one WHP microVM through libkrun 2.0: boot subprocess, console pipes, vsock bridge, pause, stop | Windows |
| `nanosb-win-net` | `gvproxy.exe` sidecar: lifecycle, stream link to the VM, port-forward API | Windows |
| `nanosb-ext4` | Moved to the `nanosandbox` repo (`crates/ext4`, 2026-12-16): disk mode now runs on macOS and Linux too | — |
| `nanosb-win-setup` | Prerequisite checks (Windows build, x64, `HypervisorPlatform`, firmware virtualization) for `nanosb doctor` and the installer | Windows |

Also here: `deps/` (pinned builds of libkrun 2.0, the libkrunfw kernel DLL,
`gvproxy.exe`, published as `deps-windows-amd64.zip`), `install/`
(`install.ps1`, winget manifest), `spike/`, `scripts/vm/`, `.claude/skills/`.

## 3. Epics

Issue IDs use the prefix `WIN-`. Full issue lists:
[epics for this repo](epics.md) and
`docs/epics/epic-windows-support.md` in `nanosandbox`.

| Epic | Title | Repo | Issues | Depends on |
|---|---|---|---|---|
| W0 | Windows test infrastructure | win | WIN-1 – 4 | — |
| W1 | WHP spike (go/no-go gate) | win | WIN-5 – 9 | W0 |
| W2 | Land the platform seam | nanosandbox | WIN-10 – 16 | — |
| W3 | Windows dependency builds | win | WIN-17 – 21 | W1 = GO |
| W4 | libkrun 2.0 migration | nanosandbox | WIN-22 – 25 | W1 = GO |
| W5 | ext4 disk-image rootfs | both | WIN-26 – 31 | — |
| W6 | WHP VM and network crates | win | WIN-32 – 37 | W3, W4 |
| W7 | Windows driver and supervisor | nanosandbox | WIN-38 – 47 | W2, W5, W6 |
| W8 | CLI and TUI on Windows | nanosandbox | WIN-48 – 51 | W2 |
| W9 | SDK transports | nanosandbox | WIN-52 – 62 | W2 |
| W10 | Installer and release | both | WIN-63 – 69 | W7, W8, W9 |
| W11 | WSL bridge (contingency) | both | parked | only if W1 = NO-GO |

Order of work:

```
W0 ──► W1 (gate) ──► W3 ──┐
                     W4 ──┴─► W6 ──┐
W2 ───────────────────────────────┼─► W7 ──┐
W5 ───────────────────────────────┘        ├─► W10
W2 ──► W8 ─────────────────────────────────┤
W2 ──► W9 ─────────────────────────────────┘
```

W2, W5, W8 and W9 do not wait for the spike and can start now.

## 4. Parity checklist

Each row is closed by the named issues. "Windows today" is the state at the
top of this document.

| Capability / feature | Windows today | Closed by |
|---|---|---|
| lifecycle: create, start, stop, kill, remove | list/get only | WIN-38, 39 |
| exec, shell, attach, exec_pty | unsupported | WIN-34, 40 |
| fs verbs | unsupported | WIN-40 |
| logs, metrics | unsupported | WIN-39, 41 |
| pause, restart | unsupported | WIN-35, 39 |
| snapshots | unsupported | WIN-31 |
| networking, publish, policy, OAuth callback | unsupported | WIN-36, 46 |
| secrets, handles, ephemeral | handles only | WIN-41 |
| volumes and mounts into a VM | registry only | WIN-45 |
| wait | from disk state only | WIN-39 |
| workspace: isolated clone | none | WIN-43 |
| workspace: shared | none | WIN-44 |
| disk quota, max_pids, admission control | none | WIN-31, 37 |
| all 11 agent images | none | WIN-69 |
| `nanosb` CLI commands | not built | WIN-48, 51 |
| TUI | not built | WIN-49 |
| `nanosb doctor` | no Windows checks | WIN-50 |
| 8 language SDKs + ManagedRuntime | no transport | WIN-52 – 62 |
| install, uninstall, signing, winget | none | WIN-63 – 66 |
| protocol conformance (40 scenarios) | harness only | WIN-47, 62 |
| containerd / CRI shim | — | out of scope (Linux only) |

Parity is reached when WIN-47, WIN-62 and WIN-68 pass.

## 5. Risks carried from the design

- libkrun's WHP backend is unreleased; W1 decides. NO-GO on a required device
  means fix upstream or activate W11. **W1 result (2026-12-11): GO** — all
  required devices pass on libkrun `main` @ `f6f5811` as a non-admin user; see
  `docs/spike-results.md` for the follow-ups (Rust toolchain bump, `-windows`
  kernel DLL, pause clock resync). W11 stays parked.
- Tests on the Azure VM run as SYSTEM unless WIN-1 is done; identity and
  integrity-level paths are untested until then.
- No CI runner can do nested virtualization on GitHub-hosted Windows; WIN-3
  provides the VM-backed job.

## 6. GitHub tracking issues

Created 2026-12-11. Each epic issue lists its sub-issues.

| Epic | Repo | Tracking issue | Sub-issues |
|---|---|---|---|
| W0 Windows test infrastructure | `nanosanbox-win` | [#5](https://github.com/nanosandboxai/nanosanbox-win/issues/5) | #1–#4 (WIN-1–WIN-4) |
| W1 WHP spike (go/no-go gate) | `nanosanbox-win` | [#11](https://github.com/nanosandboxai/nanosanbox-win/issues/11) | #6–#10 (WIN-5–WIN-9) |
| W3 Windows dependency builds | `nanosanbox-win` | [#17](https://github.com/nanosandboxai/nanosanbox-win/issues/17) | #12–#16 (WIN-17–WIN-21) |
| W5 ext4 disk-image rootfs (crate part) | `nanosanbox-win` | [#21](https://github.com/nanosandboxai/nanosanbox-win/issues/21) | #18–#20 (WIN-26–WIN-28) |
| W6 WHP VM and network crates | `nanosanbox-win` | [#28](https://github.com/nanosandboxai/nanosanbox-win/issues/28) | #22–#27 (WIN-32–WIN-37) |
| W10 Installer and release (this repo's part) | `nanosanbox-win` | [#32](https://github.com/nanosandboxai/nanosanbox-win/issues/32) | #29–#31 (WIN-63–WIN-65) |
| W2 Land the platform seam | `nanosandbox` | [#316](https://github.com/nanosandboxai/nanosandbox/issues/316) | #309–#315 (WIN-10–WIN-16) |
| W4 libkrun 2.0 migration | `nanosandbox` | [#321](https://github.com/nanosandboxai/nanosandbox/issues/321) | #317–#320 (WIN-22–WIN-25) |
| W5 ext4 disk-image rootfs (integration part) | `nanosandbox` | [#325](https://github.com/nanosandboxai/nanosandbox/issues/325) | #322–#324 (WIN-29–WIN-31) |
| W7 Windows driver and supervisor | `nanosandbox` | [#336](https://github.com/nanosandboxai/nanosandbox/issues/336) | #326–#335 (WIN-38–WIN-47) |
| W8 CLI and TUI on Windows | `nanosandbox` | [#341](https://github.com/nanosandboxai/nanosandbox/issues/341) | #337–#340 (WIN-48–WIN-51) |
| W9 SDK transports | `nanosandbox` | [#353](https://github.com/nanosandboxai/nanosandbox/issues/353) | #342–#352 (WIN-52–WIN-62) |
| W10 Release (product part) | `nanosandbox` | [#358](https://github.com/nanosandboxai/nanosandbox/issues/358) | #354–#357 (WIN-66–WIN-69) |
