---
name: windows-porting-rules
description: Use when writing or reviewing code for nanosandbox Windows support, `windows/` included, before adding any OS-specific code, cfg gate, named pipe, process-control or path handling.
---

# Rules for Windows work

History: `docs/windows/roadmap.md`; `WIN-<n>` issues are in
`docs/epics/epic-windows-support.md` and `docs/windows/epics.md`. Design:
`docs/windows/windows-runtime-analysis-and-design.md`.

## Fixed decisions

- Windows 11 x64 only. No Windows 10, no ARM.
- Native WHP through libkrun 2.0. No HCS, no second engine, no WSL unless the
  spike says NO-GO.
- No admin rights at run time.
- Protocol v1.0.0 does not change.
- Root filesystem on Windows is an ext4 disk image, never a directory on NTFS.
- Exit codes: 143 graceful stop, 137 kill.

## Where code goes

| Kind of code | Place |
|---|---|
| Any OS call (sockets/pipes, signals/jobs, home dir, memory, disk, locks) | `crates/platform` (`nanosb-platform`) — nowhere else |
| WHP VM boot, gvproxy on Windows, prerequisite checks | `windows/crates/` |
| `krun.dll`, `libkrunfw.dll`, `gvproxy.exe` builds and patches | `windows/deps/` |
| ext4 image builder | `crates/ext4` |
| `impl VmDriver`, supervisor, helper, CLI, SDKs | the rest of the workspace |

The crates in `windows/crates/` depend on no other crate of the workspace
(`scripts/check-win-layering.sh`, run by CI). The others depend on them only
under `[target.'cfg(windows)'.dependencies]`.

## Coding rules

1. Outside `nanosb-platform`, no `std::os::unix`, `libc::`, `windows_sys::`.
   If you need one, add an API to the platform crate with tests on both OSes.
2. Gate with `#[cfg(unix)]` / `#[cfg(windows)]`, never `target_os = "macos"`
   unless the code is truly macOS-only. A gate must not change Linux or macOS
   behaviour; say so in the report and let the reviewer check it.
3. A code path that cannot work on Windows yet returns a typed error
   (`unsupported`), never a silent no-op and never a panic.
4. Gate Unix-only tests; do not delete them.
5. State root comes from `nanosb_platform::sys::nanosb_home()` only. Do not
   read `HOME`, `USERPROFILE` or `NANOSB_HOME` directly.
6. Paths: accept `\` and `/`, drive letters, spaces, non-ASCII, and paths over
   260 characters. Add a test for each when you touch path code.

## Named pipes (lessons already paid for)

- Name: `\\.\pipe\nanosb-` + first 16 hex chars of SHA-256 of the normalised
  endpoint path. Use `nanosb_platform::local`; do not open pipes by hand.
- The pipe namespace is global. A DACL protects the server from other users;
  it does not protect clients from a fake server. Clients must verify the
  server (token user, with pipe-owner fallback) — `LocalStream::connect`
  does this. Any new transport (each SDK) needs the same check.
- Read timeouts surface as `TimedOut` on Windows and `WouldBlock` on Unix.
  Always match both.
- Named pipes cannot half-close. Do not design a protocol step that needs
  "shutdown write, then read".
- A listener's endpoint disappears when the listener is dropped. Code that
  uses "endpoint gone" as a signal (the helper's stop wait does) must keep
  the listener alive until teardown is finished.

## Process control

- Use `nanosb_platform::process`. Detached children: `configure_detached`.
  Owned children: keep the `own_child` guard for the child's lifetime.
- Graceful stop on Windows needs the target to have called
  `install_stop_handler`; otherwise it returns NotFound and the caller
  escalates to force.
- `pid <= 0` is an error (ESRCH), never a process group.

## Verification before claiming done

1. Mac: `cargo fmt --all --check`, `cargo test --workspace`, clippy on the
   crates you touched.
2. Windows: run it on the maintainers' Windows test machine. Anything touching
   identity, pipes, DACLs or processes must pass as the normal user, not only as
   SYSTEM.
3. Never report a Windows behaviour you only reasoned about as tested.
4. Do not push or open a PR without the user's go-ahead.
