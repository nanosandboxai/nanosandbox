# Desktop on Windows — P1: Platform Crate Additions

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0. (`crates/platform`).

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Add to `nanosb-platform` the OS primitives the desktop app still needs, so that the desktop core can be ported without any `libc::` or `windows_sys::` outside the platform crate.

**Architecture:** One module per concern, following the crate's existing `*_unix.rs` / `*_windows.rs` split:
- a public API in a neutral file;
- tests that run on both OSes;
- the Windows behaviour verified on the maintainers' Windows test machine as the normal user.

**Spec:** `docs/superpowers/specs/2026-12-16-desktop-windows-design.md` §2 and §3 (P1). Rules: `.claude/skills/windows-porting-rules/SKILL.md`.

## Global Constraints
- No `std::os::unix`, `libc::` or `windows_sys::` outside `crates/platform`.
- Gate with `cfg(unix)` / `cfg(windows)`. macOS and Linux behaviour does not change.
- A path that can't work yet returns `io::ErrorKind::Unsupported`. It is never a silent no-op and never a panic.
- **Mac:** `cargo fmt --all --check`, `cargo test -p nanosb-platform`, and clippy `-D warnings` on the crate.
- **Windows:** `cargo test -p nanosb-platform` on the test machine, as the normal user: PASS. Name the context in every report.
- Use one command on the test machine at a time. Coordinate with the other session that uses the VM (Windows epics, `local_b11b2b53-…`). Always stop the machine when finished.
- Nothing is pushed. Commit only with the user's OK.

## Review Focus
1. **`replace_file` while the target is open.** On Windows a reader holding the file open must not make a save fail permanently. Retry briefly, then return a clear error.
2. **`list_processes`:** our own process is always in the list. A process that exits mid-scan doesn't error.
3. **`open_nofollow`:** it refuses a symlink and a junction on Windows, and a symlink on Unix.
4. **`server_pid` on Windows:** it names the real pipe server process, and never trusts an impostor (reuse the identity check).
5. **Path helpers:** `C:\a b\é\…` (over 260 chars), `\\?\C:\x` and `~\x` all round-trip.

---

### Task P1-1: `local::server_pid(&LocalStream) -> io::Result<u32>`
- **Behaviour:**
  - Unix: the peer pid (`LOCAL_PEERPID` on macOS, `SO_PEERCRED` on Linux). Move the code the desktop has in `helper_stop.rs`.
  - Windows: `GetNamedPipeServerProcessId`.
- **Tests:** `server_pid_is_the_listener_process`, using a listener in this process with a client in this process, so the pid equals `std::process::id()`.

### Task P1-2: `process::list_processes() -> io::Result<Vec<ProcInfo>>`
- `ProcInfo { pid: u32, ppid: u32, exe: PathBuf /*may be empty*/, cmdline: Option<String> }`.
- **Behaviour:**
  - Unix: `ps -A -ww -o pid=,ppid=,command=`, as the desktop `force_stop.rs` does today; move it here.
  - Windows: Toolhelp32 (`CreateToolhelp32Snapshot`), plus `QueryFullProcessImageNameW` for `exe`. `cmdline` is `None` on Windows unless it is cheap to get.
- **Tests:** `list_contains_self`, and `list_survives_exiting_children` (spawn and wait for 20 short children while listing).

### Task P1-3: `process::boot_time_ms() -> io::Result<u64>`
- **Behaviour:**
  - macOS: `sysctl kern.boottime`. Move it from `crates/host/src/disk.rs`.
  - Linux: `/proc/stat btime`.
  - Windows: now minus `GetTickCount64`.
- **Tests:** `boot_time_is_in_the_past_and_stable` (two calls within 1 s of each other).

### Task P1-4: `process::command_no_window(&mut Command)`
- **Behaviour:**
  - Windows: sets `CREATE_NO_WINDOW`, so a GUI app's `git` / `gh` call shows no console.
  - Unix: no-op. This is the one allowed no-op, because there is nothing to do.
- **Tests:** compile-level, plus a Windows test that runs `cmd /C exit 3` through it and gets 3.

### Task P1-5: `fs::open_nofollow(&Path) -> io::Result<File>` and `fs::replace_file(tmp: &Path, dst: &Path) -> io::Result<()>`
- **`open_nofollow`:**
  - Unix: `O_NOFOLLOW`.
  - Windows: `FILE_FLAG_OPEN_REPARSE_POINT` with a check that the opened handle is not a reparse point. A link or junction is refused with `io::ErrorKind::Other` or `InvalidInput` and a clear message.
- **`replace_file`:**
  - Unix: `rename`, then fsync the parent directory.
  - Windows: `MoveFileExW(MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH)`, retrying with backoff for up to ~1 s on a sharing violation or access denied. No directory fsync.
- **Tests:** `open_nofollow_refuses_a_symlink` (Unix; Windows when the token may create symlinks, else a junction made with `mklink /J`), `replace_file_overwrites`, and on Windows `replace_file_waits_for_a_brief_reader` (a reader thread closes after 200 ms).

### Task P1-6: `restrict_to_user` for real on Windows (WIN-15)
- **Check first** whether WIN-15 is already being done in the other Windows session. If it is, wait for it and only add the tests below.
- **Behaviour:**
  - Windows: a protected DACL granting only the current user's SID (plus SYSTEM) full control, with inheritance for directories.
  - Unix: unchanged (0600/0700).
- **Tests:** `restrict_to_user_leaves_only_the_owner` (read back the DACL; for a directory, a child file inherits it) and `restricted_file_still_readable_by_owner`. Run `--as user`.

### Task P1-7: `path` helpers
- `path::simplify(&Path) -> PathBuf` strips `\\?\` from a local drive path (`\\?\UNC\…` becomes `\\…`), using `dunce`-style logic.
- `path::expand_home(&str, home: &Path) -> PathBuf` handles `~`, `~/` and `~\`.
- `path::display_short(&Path, home: &Path) -> String` gives `~\x` on Windows and `~/x` on Unix.
- **Tests:** each case from Review Focus 5, on both OSes.

### Task P1-8: docs and the Windows run
- Update the crate's doc comments and `docs/windows.md` (platform API list) or the platform crate README if one exists.
- Run the full crate tests on the VM `--as user` and as SYSTEM, and record the results with commit, command, `EXIT=` and context.
