# Nanosandbox Desktop on Windows — Design

**Status:** implemented on the desktop branch for 0.4.0. The runtime is installed into the per-version folder `<NANOSB_HOME>\desktop\runtime\<version>\bin` (as on macOS and Linux), not `%USERPROFILE%\.nanosandbox\bin`; that layout is still to be re-verified on the Windows test machine (`docs/desktop.md`, Platforms).
**Goal:** the desktop app (Tauri 2 + Lit) runs on Windows 11 x64 with the same features as on macOS: create, start, stop and remove sandboxes, the workspace terminals, the stores, MCP sign-in, and Import sandbox.yml. It must be verified on the Azure Windows VM as a normal user.

## 1. Where things stand

### Runtime on Windows (main, `f760278`)
Windows runtime support is done and live-verified.

- A microVM boots through WHP + libkrun.
- These run on Windows: the helper (`nanosb-runtime.exe`, slim `runtime-host` build), the supervisor, the CLI and the TUI (ConPTY).
- Live suites pass on the VM: CLI 13/13, TUI 84/84, conformance 40/40, plus network, mounts, disk and workspace.
- The OS seam is `nanosb-platform`:
  - **IPC:** `local::{LocalStream, LocalListener}`. Named pipes on Windows, verified server identity.
  - **Processes:** `process::{configure_detached, own_child, terminate(Graceful|Force), is_alive, install_stop_handler, …}`.
  - **System:** `sys::{nanosb_home, lock_exclusive, restrict_to_user, set_executable, disk_free_bytes, …}`.
- `crates/client` and `crates/host` already use it on main.
- **Runtime layout on Windows:**
  - `%USERPROFILE%\.nanosandbox`, or `NANOSB_HOME`.
  - `bin\` holds `nanosb-runtime.exe`, `krun.dll`, `libkrunfw.dll`, `krun-init`, `gvproxy.exe` and `exec-agent`.
  - The rootfs is an ext4 image per OCI digest.
- **Networking:** gvproxy, unchanged. The guest reaches the host's loopback at `192.168.127.254`, so the MCP sign-in proxy design carries over.
- **Install:** the only admin step is enabling the *Windows Hypervisor Platform* feature once.

### Desktop app
The desktop app is not on main. It lives on `claude/desktop-ui-tauri-design-8b02b8`: pushed up to `166ff55`, with about 300 uncommitted files in that worktree (the MCP broker, Connect rows, the panel and drawer work).

- Its docs say Windows is "Not supported".
- It does not compile for Windows:
  - `desktop/src-tauri` uses `std::os::unix` about 80 times and `libc::` about 60 times, mostly without guards.
  - `crates/host` and `crates/client`, as changed on that branch, add more. Main has since ported the main parts of those crates.

## 2. What has to change (from the code survey)

| Area | Today (macOS/Linux) | Windows |
|---|---|---|
| **IPC to helper and supervisors** | `UnixStream` in `helper_stop.rs`, `force_stop.rs`, `stopping.rs` (raw `libc` connect) and `helper_diag.rs` (`sun_path` limit) | `nanosb_platform::local`. Drop the `sun_path` check. "Endpoint exists" checks become a connect probe, because a pipe is not a file. |
| **Helper pid / other clients** | `LOCAL_PEERPID` / `SO_PEERCRED`; `lsof` | Add `local::server_pid` (`GetNamedPipeServerProcessId`) to the platform crate. Client count is `None`, so the quit policy leaves the helper running. |
| **Process control** | `setsid`, `kill(SIGTERM/SIGKILL)`, `kill(pid,0)`, `ps -A` listing, `process_group`, `sysctl kern.boottime` | `configure_detached`, `terminate`, `is_alive`. Add to the platform crate: `list_processes` (Toolhelp32) and `boot_time` (`GetTickCount64`). |
| **Spawning tools** (git, gh) | plain `Command` | A platform helper sets `CREATE_NO_WINDOW`, so no console flashes for each git or gh call. |
| **Files** | `flock`, mode `0600`/`0700`, `O_NOFOLLOW`, temp + rename + directory fsync, `statvfs`, `MetadataExt` (vault, persist, settings, recent, env, skills, MCP, routes, logs, …) | `sys::lock_exclusive`, `sys::restrict_to_user`. Add to the platform crate: `open_nofollow` (`FILE_FLAG_OPEN_REPARSE_POINT`) and `replace_file` (`MoveFileExW` with retry while the target is open). Skip the directory fsync. Use `sys::disk_free_bytes`. File identity comes from the file index. |
| **Home and paths** | `HOME` read in ~12 places, `/tmp` fallbacks, `~/` expansion, `/`-only path checks in `validation.ts`, `canonicalize` (`\\?\C:\…`) | Use `sys::nanosb_home()` only. Accept drive letters, `\`, spaces, non-ASCII and paths over 260 characters. Strip UNC prefixes (`dunce`) wherever a path is compared or shown. "Show in Explorer" wording. |
| **Pre-flight** | `libkrunfw.5.dylib`/`.so.5`, Homebrew and `/usr` paths, Hypervisor entitlement and `codesign` | Check `krun.dll`, `libkrunfw.dll`, `krun-init` and `gvproxy.exe` beside the helper, and the WHP feature (as `nanosb doctor` does on Windows). No entitlement step. |
| **Bundled runtime** | sidecars `*-aarch64-apple-darwin`, `entitlements.plist`, quarantine, rename over `.prev` | Sidecars `*-x86_64-pc-windows-msvc.exe` plus the DLLs as resources. A running helper's exe can't be replaced, so stop it first. The existing rule already refuses to update while a sandbox runs. |
| **Env import** | login shell `-l -c 'env -0'` (`keys.rs`) | Not needed. A Windows GUI app gets the full user environment. Use the process environment. |
| **Window chrome** | `tauri.macos.conf.json`: overlay title bar, native traffic lights (objc2 code is already macOS-only) | Add `tauri.windows.conf.json` and Windows caption controls (see decision D2). Minimize and Full Screen, which live in the macOS menu, need shortcuts on Windows. |
| **Keys** | `isMac()`: ⌘ vs Ctrl+Shift | Already falls back to Ctrl+Shift. Check collisions with WebView2's dev shortcuts (only in debug builds) and Windows terminal habits (Ctrl+Shift+C/V). |
| **MCP import** | Claude Desktop config under `Library/Application Support` and `.config` | Add `%APPDATA%\Claude\claude_desktop_config.json`. Cursor and Codex paths use `%USERPROFILE%`. |
| **Packaging** | `.dmg` (ad-hoc signed), `.deb`, `.AppImage`; `bundle-sidecars.sh` (bash, codesign) | NSIS per-user installer (no admin), WebView2 bootstrapper, a `bundle-sidecars.ps1` (or the bash script run under Git Bash with Windows branches), and a `build-desktop-windows` release job with a size gate. |
| **CI** | desktop jobs on Ubuntu (Rust, Vitest, Playwright chromium + webkit) | A `desktop-windows` job on `windows-latest`: build + `cargo test -p nanosb-desktop` + clippy + Vitest + `npm run build` + Playwright chromium (WebView2 is Chromium) + `tauri build --bundles nsis`. Test isolation sets `USERPROFILE`/`NANOSB_HOME` as well as `HOME`. |

### Unchanged
The terminal path is unchanged. The PTY lives in the Linux guest, so `pty_bridge`, xterm.js and the guest shell commands are platform-neutral. Also unchanged:
- the MCP broker (127.0.0.1, `192.168.127.254`);
- the UI kit;
- the stores' logic;
- the protocol.

## 3. Approach

Follow the Windows porting rules:
- Every OS call goes through `nanosb-platform`.
- No `std::os::unix`, `libc::` or `windows_sys::` outside it.
- Gate with `cfg(unix)` / `cfg(windows)`, never by OS name.
- A path that can't work yet returns a typed `unsupported` error.

On macOS and Linux behaviour does not change, and every Mac test stays green.

### Phases
Each phase ends PASS on the Mac and on the VM.

**P0 — One branch with both.**
1. Commit the desktop branch's uncommitted work, with your OK.
2. Merge `origin/main` (`f760278`) into it.
3. Resolve conflicts by combining both sides. This matters most in `crates/client` and `crates/host`, which main moved onto the platform crate while the desktop branch extended them (`clone_ops`, `gitcmd`, `apply`, supervisor boot).
4. Re-run all desktop tests on the Mac.

The Windows work then happens on a branch cut from that merge.

**P1 — Platform crate additions.** Each addition is tested on both OSes, on the VM as `--as user`:
- `local::server_pid`
- `process::list_processes`
- `process::boot_time`
- `process::command_no_window`
- `fs::open_nofollow`
- `fs::replace_file`
- path helpers: UNC strip, `~` expansion

**P2 — Shared crates.** Finish `crates/host` on Windows: `disk.rs` (boot time, usage), `agent/abort.rs` (terminate instead of `waitpid`), `lock.rs`, and the desktop-branch additions to `gitcmd`, `clone_ops` and `apply`. `crates/mcp-broker` already compiles anywhere; prove it on Windows.

**P3 — Desktop core.** Port the Rust core module by module, in this order:
1. IPC + process: `runtime_mgr`, `runtime_sup`, `helper_stop`, `force_stop`, `stopping`, `helper_diag`.
2. Files: vault, persist, settings, recent, env, skills, MCP, routes, logs, `fs`, workspace.
3. Home and paths.
4. Pre-flight for Windows.
5. Bundled runtime install.
6. Env import.
7. git/gh lookup.
8. MCP import paths.

After this phase, `nanosb-desktop` builds, and its unit tests pass on Windows, with Unix-only tests gated, not deleted.

**P4 — Window and UX.**
- Sketch first: a Windows title bar variant in `desktop/design/sketches/index.html` (D2).
- `tauri.windows.conf.json`.
- Caption buttons, the resize border, and Snap behaviour.
- Shortcuts for Minimize and Full Screen.
- Path input and display with drive letters.
- "Show in Explorer" wording.
- Re-capture the parity pairs.

**P5 — Packaging and release.**
- Sidecars and resources for `x86_64-pc-windows-msvc`.
- The NSIS per-user installer with the WebView2 bootstrapper.
- The bundled-runtime install into the desktop's runtime folder (see D3).
- A `build-desktop-windows` job in `release.yml` plus `publish-desktop`.
- A size gate.
- A CI `desktop-windows` job.

**P6 — Verification on the VM, as a normal user (`--as user`).**
1. **Rust integration against a real helper:** port `desktop/src-tauri/tests/{e2e_vm,live_vm}.rs` to Windows. Cover: start the helper from the desktop core, create a sandbox, `exec_pty` round trip, stop / kill / remove, Apply skills/MCP, and the MCP proxy reached from the guest at `192.168.127.254` (a `curl` from inside the VM to a test route).
2. **Installer:** run the NSIS installer silently (`/S`) as the user. Then check the install folder, the runtime install, and that the app starts and its helper answers (headless check through a command-line flag; see D4).
3. **GUI:** see D4.

## 4. Testing on the Windows VM — what is possible

The maintainers' Windows test machine is driven only by remote commands: one command at a time, 30–90 s each, no interactive desktop session. Every report names the context: commit, command, exit code, normal user.

**Works over remote commands:**
- builds;
- `cargo test`;
- the desktop core's integration tests against a real helper and real microVMs;
- the installer in silent mode;
- launching the app's binary without a window for a self-check.

**Does not work over remote commands:** showing the WebView2 window, clicking through the UI, and screenshots. A GUI needs a logged-on, interactive session.

**What covers the UI anyway:**
- **Playwright on `windows-latest` with the Chromium project.** This is the same engine as WebView2, so it covers rendering and behaviour of the whole UI against the IPC stub.
- **On the VM, the real app driven with `tauri-driver` + `msedgedriver` (WebDriver).** This runs inside an interactive session. Getting one needs a one-time setup only you can do (D4).

## 5. Decisions for you

**D1 — Integration.**
- **Proposed:** commit the desktop work and merge main into the desktop branch (P0), then cut `claude/desktop-windows` from it.
- **Alternative:** wait until the desktop branch is merged to main, then start from main.

**D2 — Windows title bar.**
- **Proposed:** keep the app's own title bar, frameless as today, with Windows-style minimize / maximize / close buttons on the right, the native resize border, and `Win+←/→/↑` snapping.
  - Missing: the Windows 11 Snap Layouts flyout on hover over maximize. Tauri can't provide it for a frameless window without native hit-test work.
- **Alternative:** the native Windows title bar (`decorations: true`). You get full Snap Layouts, but there are two bars and the app's look doesn't match macOS.

**D3 — Runtime install location for the desktop app.**
- **Proposed:** the same rule the `install-phase0` work set for macOS: the app installs its own runtime into `<NANOSB_HOME>\desktop\runtime\<version>\` and never touches the CLI's `bin\`. They share sandboxes and images.
- **Depends on:** that branch landing.

**D4 — GUI test session on the VM.**
- **Proposed:** you set up auto-logon for the VM's test account once. This needs its password, which agents must not handle. A logon task then starts an interactive session on boot, and `tauri-driver` runs the WebDriver suite and saves screenshots that I can collect.
- **Alternative:** you check the UI by hand through a remote desktop. The cost is per hour; the VM has no public IP.
- Until one of these exists, the GUI items are **BLOCKED** (needs you). Everything else proceeds.

**D5 — Signing.**
- **Proposed:** unsigned at first (SmartScreen warns, like the ad-hoc macOS build). Authenticode signing comes later, with a certificate you provide.

## 6. Definition of done
- Every phase item **PASS** on the Mac and on the VM (`--as user`).
- An item that doesn't pass stays **OPEN** with its failure and fix.
- An item that needs you is **BLOCKED** with what's needed.
- Docs move in the same change:
  - `docs/desktop.md`: platform support, Windows section.
  - `docs/windows.md`.
  - the pending web docs.
  - AGENTS.md rows and commands.
