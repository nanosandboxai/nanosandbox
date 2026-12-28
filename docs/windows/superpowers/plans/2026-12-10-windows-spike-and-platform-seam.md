# Windows: WHP Spike and Platform Seam Implementation Plan

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](../../README.md).

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Prove libkrun's WHP backend can carry nanosandbox on Windows 11 x64, and make the nanosandbox host-side crates build and pass their tests on Windows behind a platform seam, with no behaviour change on macOS and Linux.

**Architecture:** Part A is a throwaway spike on a Windows machine that boots the libkrunfw kernel through libkrun `main` and records a go/no-go per device. Part B adds a `nanosb-platform` crate that owns every OS-specific call (local IPC, process control, host facts) and migrates the existing crates onto it; Windows gets named-pipe IPC and Job Object process control. A `VmDriver` trait replaces the single-variant `RuntimeBackend` enum so a WHP driver can be added later.

**Tech Stack:** Rust 1.94.0 (`rust-toolchain.toml`), `windows-sys` for Win32, `libc` on Unix, GitHub Actions `windows-latest`, libkrun upstream `main` (2.0), libkrunfw, gvproxy (gvisor-tap-vsock).

**Spec:** `/Users/janvaca/devdone-labs/nanosanbox-win/docs/windows-runtime-analysis-and-design.md` (sections 5.1, 5.2, 8 steps 0 and 1).

**Scope:** This plan covers spec steps 0 and 1 only. Steps 2 (libkrun 2.0 migration), 3 (ext4 rootfs), 4 (WHP driver) and 5 (release) each get their own plan; steps 2 and 4 cannot be planned in detail until Part A's results exist.

**Repositories:**
- Part A lives in `/Users/janvaca/devdone-labs/nanosanbox-win` (this repo), under `spike/`.
- Part B lives in `/Users/janvaca/devdone-labs/nanosandbox`, on a new branch `feat/windows-platform-seam` cut from `main` in a git worktree (the main checkout is on another branch with unrelated work).

## Global Constraints

- Target is **Windows 11, x86_64 only**. Windows 10 and Windows on ARM are out of scope.
- No admin rights at run time. Enabling the `HypervisorPlatform` feature once (elevated, reboot) is the only privileged step.
- Wire protocol stays **v1.0.0**; no frame changes.
- Windows IPC is **named pipes**: `\\.\pipe\nanosb-<16 hex chars>`, DACL restricted to the current user.
- Exit-code contract is kept: **143** for graceful stop, **137** for kill.
- State root on Windows is `%USERPROFILE%\.nanosandbox`; `NANOSB_HOME` overrides it on every platform.
- No second engine, no HCS, no WSL in this plan. (not supported)
- Part B must not change behaviour on macOS or Linux: `cargo test --workspace` passes there after every task.
- `nanosb-host` must stay free of the VM engine and TUI (existing CI job `host-layer`).

## Review Focus

1. **Two paths that name the same file** (`C:\Users\Jan\.nanosandbox\x\control.sock` vs `c:\users\jan\...`, or with `\\?\` prefix) must map to the same pipe; otherwise the client cannot find the server. Test in Task 4.
2. **Another Windows user connecting to the pipe** must be refused; the Unix socket is 0600. Test in Task 4.
3. **Stale endpoint after a crashed server**: `path.exists()` checks in existing code must not report a dead supervisor as reachable. Test in Task 4.
4. **A client that connects and then hangs** must not block a reader forever: read timeouts must work on named pipes. Test in Task 4.
5. **Non-ASCII or spaced profile paths** (`C:\Users\Jan Vaća\`) must work for home resolution and endpoint naming. Tests in Tasks 4 and 6.

---

## Part A — WHP spike (throwaway)

Spike code is not production code: no TDD, no review gate. It must run on a Windows 11 x64 machine with virtualization enabled in firmware. The deliverable is the results document.

### Task 1: Boot the libkrunfw kernel under WHP

**Files:**
- Create: `spike/README.md` (exact build steps as actually performed)
- Create: `spike/boot/Cargo.toml`, `spike/boot/src/main.rs`
- Create: `docs/spike-results.md`

- [ ] **Step 1: Prepare the machine.** In elevated PowerShell run `Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All`, reboot. Install Rust 1.94.0 MSVC toolchain and LLVM (for bindgen). Record Windows build (`winver`) and CPU model in `docs/spike-results.md`.

- [ ] **Step 2: Build libkrun for Windows.** Clone `https://github.com/containers/libkrun`, check out the tip of `main`, record the commit SHA in `docs/spike-results.md`. Build for `x86_64-pc-windows-msvc`. Record every command, every patch needed, and the produced artifact names in `spike/README.md`. If it does not build after one working day of effort, stop and record NO-GO with the errors.

- [ ] **Step 3: Obtain a guest kernel.** Build or download libkrunfw for x86_64 in the form the WHP backend expects (find out from `src/whp` and the libkrun build scripts; the archived nanosandbox track used a `krunfw.dll`, see `git show 21c3b4d^:runtime/deps/libkrun/src/libkrunfw-win/build.rs` in the nanosandbox repo). Record how the kernel is located at run time.

- [ ] **Step 4: Write `spike/boot`.** A binary that reads the C header shipped at that commit (`include/libkrun.h`), creates a context, sets 2 vCPUs and 1024 MiB, attaches a root filesystem, sets the command to `/bin/sh -c "uname -a; nproc; echo SPIKE_OK"`, and starts the VM. Use an Alpine x86_64 minirootfs. Try the root as an ext4 raw image first (build it on any Linux box with `mkfs.ext4 -d`).

- [ ] **Step 5: Verify.**
  Run: `cargo run --release -p boot` as a normal (non-admin) user.
  Pass: output contains `SPIKE_OK` and a Linux `uname` line. Record boot time from process start to `SPIKE_OK` (wall clock, 5 runs, median).

- [ ] **Step 6: Commit** `spike/` and `docs/spike-results.md` with message `spike: boot libkrun under WHP`.

### Task 2: Device matrix and go/no-go

**Files:**
- Modify: `spike/boot/src/main.rs` (one subcommand per check)
- Modify: `docs/spike-results.md`

Run each check as a non-admin user. For each, record PASS / FAIL / PARTIAL, the libkrun API calls used, and any error text.

- [ ] **Step 1: virtio-blk root (required).** Root from a read-only ext4 raw image plus a second writable raw disk; guest mounts the second disk and writes a file; a second boot reads it back. Pass: file content matches.

- [ ] **Step 2: Multi-vCPU (required).** Boot with 1, 2, 4 and 8 vCPUs. Pass: guest `nproc` equals the requested count for at least 4. Record the maximum that works.

- [ ] **Step 3: Console on handles (required).** Attach the guest console to anonymous pipe handles, not the process console. Pass: host reads `SPIKE_OK` from the pipe and a line written to the stdin pipe is echoed by `cat` in the guest.

- [ ] **Step 4: vsock bridge (required).** Cross-compile `guest/crates/exec-agent` from the nanosandbox repo for `x86_64-unknown-linux-musl`, place it in the rootfs, start it on vsock port 1024, and bridge that port to a host endpoint. Record which host endpoint types the backend accepts (AF_UNIX path, named pipe, TCP). Pass: a host program connects and completes one request/response round trip with the agent.

- [ ] **Step 5: virtio-net to gvproxy (required).** Run the Windows build of gvproxy from gvisor-tap-vsock and connect libkrun's virtio-net to it. Record which link types work (unix stream, TCP, other) and the exact gvproxy flags. Pass: guest gets an address and `wget -qO- http://example.com` succeeds. Then publish guest port 8080 through gvproxy's forwarder API and fetch it from the host on `127.0.0.1`.

- [ ] **Step 6: TSI networking (optional).** Boot without gvproxy. Pass: same `wget` succeeds.

- [ ] **Step 7: virtio-fs from NTFS (optional).** Share a host directory. Record behaviour for: create/read/write, `chmod +x` then `stat`, `ln -s`, two files differing only by case, and time to `git status` a 10,000-file repository.

- [ ] **Step 8: Pause (optional).** Suspend all threads of the VMM process for 10 seconds, resume. Pass: guest keeps running; record guest clock skew.

- [ ] **Step 9: Write the verdict** in `docs/spike-results.md`: a table of the eight checks, then one of:
  - **GO**: all required checks pass.
  - **GO WITH FIXES**: list each failing required check with an estimated upstream fix.
  - **NO-GO**: a required check fails with no workable fix; the spec's WSL contingency applies.

- [ ] **Step 10: Commit** with message `spike: WHP device matrix and verdict`. Stop and report the verdict to the human before any WHP driver planning.

---

## Part B — Platform seam

Part B does not depend on Part A and can run in parallel. All paths below are relative to the nanosandbox repo.

**File map:**

| File | Responsibility |
|---|---|
| `crates/platform/Cargo.toml` | New crate `nanosb-platform`; deps: `libc` (unix), `windows-sys` (windows), `sha2` |
| `crates/platform/src/lib.rs` | Re-exports |
| `crates/platform/src/local.rs` | `LocalListener`, `LocalStream`, `endpoint_name` — public API and shared tests |
| `crates/platform/src/local_unix.rs` | Unix domain socket implementation |
| `crates/platform/src/local_windows.rs` | Named pipe implementation |
| `crates/platform/src/process.rs` | Process liveness, stop, suspend, detach — API and tests |
| `crates/platform/src/process_unix.rs`, `process_windows.rs` | Implementations |
| `crates/platform/src/sys.rs` | Home directory, memory, disk, file lock |
| `runtime/crates/runtime/src/runtime/driver.rs` | `VmDriver` trait |

### Task 3: `nanosb-platform` crate with Unix local IPC

**Files:**
- Create: `crates/platform/Cargo.toml`, `crates/platform/src/lib.rs`, `crates/platform/src/local.rs`, `crates/platform/src/local_unix.rs`
- Modify: `Cargo.toml` (add `"crates/platform"` to `[workspace] members`)

**Interfaces:**
- Produces:

```rust
// nanosb_platform::local
pub struct LocalListener { /* private */ }
impl LocalListener {
    /// Removes a stale endpoint at `path`, binds, restricts access to the current user.
    pub fn bind(path: &Path) -> io::Result<Self>;
    pub fn accept(&self) -> io::Result<LocalStream>;
    pub fn incoming(&self) -> Incoming<'_>; // Iterator<Item = io::Result<LocalStream>>
}
impl Drop for LocalListener { /* removes the endpoint file */ }

pub struct LocalStream { /* private */ }
impl LocalStream {
    pub fn connect(path: &Path) -> io::Result<Self>;
    pub fn try_clone(&self) -> io::Result<Self>;
    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()>;
    pub fn set_write_timeout(&self, t: Option<Duration>) -> io::Result<()>;
    pub fn shutdown(&self, how: std::net::Shutdown) -> io::Result<()>;
}
impl Read for LocalStream; impl Write for LocalStream;
impl Read for &LocalStream; impl Write for &LocalStream;
```

- [ ] **Step 1: Create the worktree and branch.**

```bash
cd /Users/janvaca/devdone-labs/nanosandbox
git worktree add ../nanosandbox-win-seam -b feat/windows-platform-seam main
cd ../nanosandbox-win-seam
```

- [ ] **Step 2: Write failing tests** in `crates/platform/src/local.rs` (`#[cfg(test)] mod tests`, platform-neutral so they later run on Windows too):

```rust
#[test]
fn round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sock");
    let l = LocalListener::bind(&path).unwrap();
    let t = std::thread::spawn(move || {
        let mut s = l.accept().unwrap();
        let mut buf = [0u8; 4];
        s.read_exact(&mut buf).unwrap();
        s.write_all(&buf).unwrap();
    });
    let mut c = LocalStream::connect(&path).unwrap();
    c.write_all(b"ping").unwrap();
    let mut out = [0u8; 4];
    c.read_exact(&mut out).unwrap();
    assert_eq!(&out, b"ping");
    t.join().unwrap();
}

#[test]
fn bind_replaces_stale_endpoint() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sock");
    drop(LocalListener::bind(&path).unwrap());
    std::fs::write(&path, b"").unwrap(); // leftover file
    assert!(LocalListener::bind(&path).is_ok());
}

#[test]
fn connect_fails_when_no_listener() {
    let dir = tempfile::tempdir().unwrap();
    assert!(LocalStream::connect(&dir.path().join("none.sock")).is_err());
}

#[test]
fn endpoint_removed_on_drop() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.sock");
    drop(LocalListener::bind(&path).unwrap());
    assert!(!path.exists());
}

#[test]
fn clone_reads_what_original_peer_writes() { /* try_clone, write on one half, read on the other */ }

#[test]
fn read_timeout_fires() {
    // connect, set_read_timeout(100ms), read with a silent peer:
    // error kind is WouldBlock or TimedOut, within 2 seconds.
}
```

- [ ] **Step 3: Run** `cargo test -p nanosb-platform`. Expected: compile failure, types not defined.

- [ ] **Step 4: Implement `local_unix.rs`** wrapping `std::os::unix::net::{UnixListener, UnixStream}`; `bind` does `remove_file`, bind, `chmod 0600`. `local.rs` selects the implementation with `#[cfg(unix)]`.

- [ ] **Step 5: Run** `cargo test -p nanosb-platform`. Expected: 6 passed.

- [ ] **Step 6: Commit** `feat(platform): add nanosb-platform crate with local IPC (unix)`.

### Task 4: Named-pipe local IPC on Windows, and Windows CI

**Files:**
- Create: `crates/platform/src/local_windows.rs`
- Modify: `crates/platform/src/local.rs`, `crates/platform/Cargo.toml`
- Modify: `.github/workflows/ci.yml` (new job `windows-host`)

**Interfaces:**
- Consumes: Task 3's `LocalListener` / `LocalStream` API (must be identical on Windows).
- Produces:

```rust
/// Windows pipe name for a filesystem endpoint path.
/// `\\.\pipe\nanosb-` + first 16 hex chars of SHA-256 over the normalised path.
/// Normalisation: absolute, `\\?\` prefix stripped, `/` → `\`, lowercased.
#[cfg(windows)]
pub fn endpoint_name(path: &Path) -> String;
```

- [ ] **Step 1: Add the CI job first** so every later step is checked on Windows. In `.github/workflows/ci.yml` add job `windows-host`, `runs-on: windows-latest`, toolchain `dtolnay/rust-toolchain@1.94.0`, single step `cargo test -p nanosb-platform`. Push; expected: job fails to compile.

- [ ] **Step 2: Write failing Windows-only tests** in `local.rs`:

```rust
#[cfg(windows)]
#[test]
fn endpoint_name_is_stable_across_spellings() {
    let a = endpoint_name(Path::new(r"C:\Users\Jan\.nanosandbox\x\control.sock"));
    let b = endpoint_name(Path::new(r"c:\users\jan\.nanosandbox\x\control.sock"));
    let c = endpoint_name(Path::new(r"\\?\C:\Users\Jan\.nanosandbox\x\control.sock"));
    let d = endpoint_name(Path::new("C:/Users/Jan/.nanosandbox/x/control.sock"));
    assert_eq!(a, b); assert_eq!(a, c); assert_eq!(a, d);
    assert!(a.starts_with(r"\\.\pipe\nanosb-"));
    assert_eq!(a.len(), r"\\.\pipe\nanosb-".len() + 16);
}

#[cfg(windows)]
#[test]
fn endpoint_name_handles_non_ascii() {
    let a = endpoint_name(Path::new(r"C:\Users\Jan Vaća\.nanosandbox\x\control.sock"));
    assert!(a.is_ascii());
}

#[cfg(windows)]
#[test]
fn pipe_dacl_allows_only_current_user() {
    // bind, read the pipe's security descriptor (GetSecurityInfo),
    // assert the DACL has exactly one allow ACE and its SID equals the process token user SID.
}

#[cfg(windows)]
#[test]
fn stale_marker_without_server_is_not_connectable() {
    // write an empty file at `path` with no listener; LocalStream::connect(path) is Err.
}
```

- [ ] **Step 3: Implement `local_windows.rs`** with `windows-sys`:
  - `bind`: `CreateNamedPipeW` with `PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED | FILE_FLAG_FIRST_PIPE_INSTANCE`, byte mode, `PIPE_REJECT_REMOTE_CLIENTS`, security attributes built from the current token user SID (one allow ACE, `GENERIC_READ | GENERIC_WRITE`). Then create an empty **marker file** at `path` so existing `path.exists()` checks keep working; `Drop` deletes it.
  - `accept`: `ConnectNamedPipe`, then create the next pipe instance for the following client.
  - `connect`: `CreateFileW` on `endpoint_name(path)`; on `ERROR_PIPE_BUSY` call `WaitNamedPipeW` for up to 5 seconds and retry.
  - `try_clone`: `DuplicateHandle`.
  - Timeouts: overlapped `ReadFile` / `WriteFile` plus `WaitForSingleObject(timeout)`; on timeout `CancelIoEx` and return `io::ErrorKind::TimedOut`.
  - `shutdown`: `FlushFileBuffers` then `DisconnectNamedPipe` (server side) or close (client side).

- [ ] **Step 4: Verify.** Push; expected: `windows-host` job passes with the 6 shared tests plus 4 Windows tests. Locally `cargo test -p nanosb-platform` still shows 6 passed.

- [ ] **Step 5: Commit** `feat(platform): named-pipe local IPC on Windows; add windows-host CI job`.

### Task 5: Process control

**Files:**
- Create: `crates/platform/src/process.rs`, `process_unix.rs`, `process_windows.rs`

**Interfaces:**
- Produces:

```rust
// nanosb_platform::process
pub const EXIT_TERMINATED: i32 = 143;
pub const EXIT_KILLED: i32 = 137;

pub enum StopKind { Graceful, Force }

pub fn is_alive(pid: i32) -> bool;
/// Graceful: SIGTERM on Unix; on Windows sets the named event
/// `Local\nanosb-stop-<pid>` and returns NotFound if the target never created it.
/// Force: SIGKILL on Unix; `TerminateProcess(pid, 137)` on Windows.
pub fn terminate(pid: i32, kind: StopKind) -> io::Result<()>;
pub fn suspend(pid: i32) -> io::Result<()>;   // SIGSTOP | NtSuspendProcess
pub fn resume(pid: i32) -> io::Result<()>;    // SIGCONT | NtResumeProcess
/// Call early in a process that wants graceful stops. Sets `flag` on
/// SIGTERM/SIGINT (Unix) or when `Local\nanosb-stop-<own pid>` is signalled / Ctrl-C (Windows).
pub fn install_stop_handler(flag: &'static AtomicBool);
/// Unix: `setsid()`. Windows: no-op (detachment is set at spawn time).
pub fn detach_current_process();
/// Configure `cmd` so the child outlives and is independent of the caller.
/// Unix: nothing. Windows: DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP | CREATE_BREAKAWAY_FROM_JOB.
pub fn configure_detached(cmd: &mut std::process::Command);
/// Windows: assign the child to a kill-on-close Job Object held by the returned guard,
/// so the child tree dies if the owner dies. Unix: guard is empty.
pub fn own_child(child: &std::process::Child) -> io::Result<OwnedChildGuard>;
/// Map an `ExitStatus` to the contract code: Unix signal death → 128 + signal; otherwise the code.
pub fn contract_exit_code(status: std::process::ExitStatus) -> i32;
```

- [ ] **Step 1: Write failing tests** in `process.rs` (platform-neutral; each spawns the test binary's own helper via `std::env::current_exe()` with an env var selecting a "sleep 60" or "wait for stop flag then exit 0" mode):

```rust
#[test] fn is_alive_true_for_running_child_false_after_exit() { /* spawn, assert true, kill+wait, assert false */ }
#[test] fn is_alive_false_for_nonsense_pid() { assert!(!is_alive(i32::MAX - 7)); }
#[test] fn force_terminate_yields_137() { /* terminate(Force); contract_exit_code(wait) == EXIT_KILLED */ }
#[test] fn graceful_terminate_sets_flag_in_cooperating_child() { /* child installed handler; exits 0 within 5s */ }
#[test] fn graceful_terminate_without_handler_on_windows_is_not_found() { /* cfg(windows) */ }
#[test] fn suspend_then_resume_keeps_child_alive() { /* suspend, sleep 200ms, resume, is_alive */ }
#[test] fn owned_child_dies_when_guard_dropped() { /* cfg(windows): drop guard, child gone within 5s */ }
```

- [ ] **Step 2: Run** `cargo test -p nanosb-platform process`. Expected: compile failure.

- [ ] **Step 3: Implement `process_unix.rs`** with `libc::{kill, setsid, signal}`; behaviour identical to the current code in `crates/host/src/supervisor/client.rs` (`pid_alive`), `src/supervisor/mod.rs:219-243` and `src/supervisor/proto.rs:552`.

- [ ] **Step 4: Implement `process_windows.rs`.** `is_alive`: `OpenProcess(SYNCHRONIZE)` + `WaitForSingleObject(0) == WAIT_TIMEOUT`. Suspend/resume through `NtSuspendProcess` / `NtResumeProcess` from `ntdll`. `install_stop_handler`: create the named event, spawn a thread that waits on it, and `SetConsoleCtrlHandler`.

- [ ] **Step 5: Extend the `windows-host` CI step** to `cargo test -p nanosb-platform` (already covers it). Push; expected: pass on both OSes.

- [ ] **Step 6: Commit** `feat(platform): process control (signals on unix, job objects on windows)`.

### Task 6: Host facts

**Files:**
- Create: `crates/platform/src/sys.rs`

**Interfaces:**
- Produces:

```rust
// nanosb_platform::sys
/// `NANOSB_HOME` if set; else `<user home>/.nanosandbox`
/// (user home = `HOME` on Unix, `USERPROFILE` on Windows).
pub fn nanosb_home() -> PathBuf;
pub fn total_memory_bytes() -> Option<u64>;
pub fn available_memory_bytes() -> Option<u64>;
pub fn disk_free_bytes(path: &Path) -> Option<u64>;
/// Exclusive advisory lock, released on drop. Uses `std::fs::File::lock`.
pub fn lock_exclusive(path: &Path) -> io::Result<std::fs::File>;
/// Restrict a file or directory to the current user (0600/0700 on Unix; no-op on Windows,
/// where the profile directory ACL already does this).
pub fn restrict_to_user(path: &Path, is_dir: bool) -> io::Result<()>;
```

- [ ] **Step 1: Write failing tests:**

```rust
#[test] fn nanosb_home_honours_env_override() { /* set NANOSB_HOME to a temp dir; equals it */ }
#[test] fn nanosb_home_default_ends_with_dot_nanosandbox() { /* unset; file_name == ".nanosandbox" */ }
#[cfg(windows)] #[test] fn nanosb_home_handles_non_ascii_profile() {
    // set USERPROFILE to r"C:\Users\Jan Vaća"; result == that joined with ".nanosandbox"
}
#[test] fn memory_and_disk_are_plausible() {
    assert!(total_memory_bytes().unwrap() > 256 * 1024 * 1024);
    assert!(available_memory_bytes().unwrap() <= total_memory_bytes().unwrap());
    assert!(disk_free_bytes(&std::env::temp_dir()).unwrap() > 0);
}
#[test] fn second_exclusive_lock_blocks_until_first_dropped() { /* thread + channel, 200ms */ }
```

  Tests that mutate environment variables must take a shared `static Mutex`.

- [ ] **Step 2: Run**; expected: compile failure.

- [ ] **Step 3: Implement.** Unix bodies move from `crates/host/src/capacity.rs:343-410` unchanged. Windows: `GlobalMemoryStatusEx`, `GetDiskFreeSpaceExW`.

- [ ] **Step 4: Run** `cargo test -p nanosb-platform`; push; expected: pass on both OSes.

- [ ] **Step 5: Commit** `feat(platform): host facts and file locking`.

### Task 7: Move protocol clients and test servers onto the seam

**Files:**
- Modify: `crates/client/src/connection.rs`, `crates/client/src/testserver.rs`, `crates/client/Cargo.toml`
- Modify: `crates/conformance/src/server.rs`, `crates/conformance/Cargo.toml`
- Modify: `crates/host/src/supervisor/client.rs`, `crates/host/src/supervisor/mod.rs`, `crates/host/src/capacity.rs`, `crates/host/src/deploy.rs`, `crates/host/Cargo.toml`
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: `nanosb_platform::local::{LocalListener, LocalStream}`, `process::is_alive`, `sys::{nanosb_home, total_memory_bytes, available_memory_bytes, disk_free_bytes, lock_exclusive, restrict_to_user}`.
- Produces: `AttachConnection::writer_clone(&self) -> ClientResult<LocalStream>` (return type changes from `UnixStream`); every other public signature in these crates is unchanged.

This task is a mechanical substitution; the existing test suites are the tests.

- [ ] **Step 1: Record the baseline.** Run `cargo test -p nanosb-protocol -p nanosb-client -p nanosb-conformance -p nanosb-host` and note the pass counts.

- [ ] **Step 2: Substitute.** Replace every `std::os::unix::net::UnixStream` / `UnixListener` with `LocalStream` / `LocalListener`; replace `SupervisorClient::pid_alive` body with `process::is_alive`; replace the three `nanosb_home()` copies (`crates/host/src/supervisor/mod.rs:12`, `crates/host/src/capacity.rs:343`) with `sys::nanosb_home`; replace `libc::flock` in `capacity.rs:161-180` with `sys::lock_exclusive`; replace the memory and disk helpers in `capacity.rs:347-410` with the `sys` functions; replace the `#[cfg(unix)]` chmod in `deploy.rs:52` with `sys::restrict_to_user`. Remove the `libc` dependency from `crates/host/Cargo.toml`.

- [ ] **Step 3: Gate the one Unix-only test.** `crates/host/src/deploy.rs:477` uses `std::os::unix::fs::symlink`; mark that test `#[cfg(unix)]`.

- [ ] **Step 4: Run** the Step 1 command. Expected: identical pass counts.

- [ ] **Step 5: Confirm no Unix imports remain:**

```bash
grep -rnE "std::os::unix|libc::" crates/client/src crates/conformance/src crates/host/src | grep -v "cfg(unix)"
```
  Expected: no output except lines inside `#[cfg(unix)]` items.

- [ ] **Step 6: Widen Windows CI** to `cargo test -p nanosb-platform -p nanosb-protocol -p nanosb-client -p nanosb-conformance -p nanosb-host`. Push; expected: pass. The `host-layer` job must still pass.

- [ ] **Step 7: Commit** `refactor: move client, conformance and host crates onto nanosb-platform`.

### Task 8: Move the helper and supervisor onto the seam

**Files:**
- Modify: `src/bin/nanosb_runtime.rs`, `src/supervisor/mod.rs`, `src/supervisor/proto.rs`, `src/supervisor/snapshots.rs`, `src/deploy.rs`, `src/main.rs`, `Cargo.toml`
- Modify: `runtime/crates/runtime/src/exec.rs`, `runtime/crates/runtime/src/runtime/mod.rs`

**Interfaces:**
- Consumes: all of `nanosb_platform`.
- Produces: `Runtime::pause(&self, id: &str) -> Result<()>`, `Runtime::resume(&self, id: &str) -> Result<()>`, `Runtime::stop_vm(&self, id: &str, kind: StopKind) -> Result<()>`, replacing `Runtime::signal(&self, id: &str, sig: i32)`.

- [ ] **Step 1: Record the baseline:** `cargo test -p nanosb-cli -p runtime --lib`, note pass counts.

- [ ] **Step 2: Write failing tests** for the new `Runtime` methods' error path in `runtime/crates/runtime/src/runtime/mod.rs`:

```rust
#[tokio::test]
async fn pause_unknown_sandbox_is_invalid_state() {
    if let Ok(rt) = Runtime::new().await {
        assert!(matches!(rt.pause("no-such-sandbox"), Err(crate::error::Error::InvalidState(_))));
    }
}
```
  and the same for `resume` and `stop_vm`.

- [ ] **Step 3: Implement** the three methods using `process::{suspend, resume, terminate}`; delete `Runtime::signal`.

- [ ] **Step 4: Substitute in the supervisor and helper.**
  - `src/supervisor/proto.rs:251-252`: `Pause` → `process::suspend(pid)`, `Resume` → `process::resume(pid)`; `signal_vm` is replaced by two small functions.
  - `src/supervisor/mod.rs:219-243`: `libc::signal` block → `process::install_stop_handler(&STOP_SIGNAL)`; `libc::setsid()` → `process::detach_current_process()`.
  - `src/supervisor/mod.rs:512-514`: `runtime.signal(id, SIGCONT)` → `runtime.resume(id)`.
  - `src/supervisor/mod.rs:625`: `runtime.signal(id, SIGKILL)` → `runtime.stop_vm(id, StopKind::Force)`.
  - `runtime/crates/runtime/src/sandbox.rs:470-509`: the private `signal(sig)` helper and its three callers (`SIGSTOP`, `SIGCONT`, `SIGKILL`) → `runtime.pause`, `runtime.resume`, `runtime.stop_vm(.., StopKind::Force)`.
  - `src/deploy.rs:78`: `status.signal()` mapping → `process::contract_exit_code(status)`.
  - `set_permissions(..0o700)` / `0o600` calls → `sys::restrict_to_user`.
  - Every `UnixStream` / `UnixListener` in `src/bin/nanosb_runtime.rs`, `src/supervisor/*.rs` and `runtime/src/exec.rs` → `LocalStream` / `LocalListener`.
  - Supervisor spawn sites in `src/deploy.rs` and `src/bin/nanosb_runtime.rs`: call `process::configure_detached(&mut cmd)` when not foreground; in foreground mode call `process::own_child(&child)` and keep the guard for the child's lifetime.
  - `src/bin/nanosb_runtime.rs:78-84` `nanosb_home()` → `sys::nanosb_home()`.
  - `src/supervisor/snapshots.rs:228`: skip endpoint files by name (`control.sock`, `exec.sock`) instead of by Unix file type.

- [ ] **Step 5: Run** the Step 1 command. Expected: baseline counts plus 3.

- [ ] **Step 6: Run the live check on macOS** (requires the local runtime install): `nanosb run alpine echo ok`, then start a sandbox and run `nanosb pause <name>`, `nanosb resume <name>`, `nanosb stop <name>`. Expected: `ok` printed; `nanosb ps -a` shows the sandbox stopped with exit code 143. If no runtime is installed on the machine, say so in the task report instead of skipping silently.

- [ ] **Step 7: Commit** `refactor: move helper and supervisor onto nanosb-platform`.

### Task 9: `VmDriver` trait and a Windows build of the helper

**Files:**
- Create: `runtime/crates/runtime/src/runtime/driver.rs`
- Modify: `runtime/crates/runtime/src/runtime/mod.rs`, `runtime/crates/runtime/src/runtime/libkrun.rs`, `runtime/crates/runtime/src/runtime/validation.rs`, `runtime/crates/runtime/src/lib.rs`, `runtime/crates/runtime/Cargo.toml`
- Modify: `src/bin/nanosb_runtime.rs`, `.github/workflows/ci.yml`

**Interfaces:**
- Produces:

```rust
// runtime::runtime::driver
#[async_trait::async_trait]
pub trait VmDriver: Send + Sync {
    fn name(&self) -> &'static str;
    async fn create(&self, id: &str, config: &SandboxConfig, bundle_path: Option<&Path>) -> Result<()>;
    async fn start(&self, id: &str) -> Result<()>;
    async fn start_next(&self, id: &str, console: Option<ConsoleSpec>, extra_mounts: Vec<ExtraMount>) -> Result<()>;
    fn expose_port_to(&self, id: &str, port: u16, remote_host: &str) -> std::result::Result<(), String>;
    fn guest_ip(&self, id: &str) -> Option<String>;
    fn is_vm_running(&self, id: &str) -> bool;
    fn vm_pid(&self, id: &str) -> Option<i32>;
    fn vm_exit_code(&self, id: &str) -> Option<i32>;
    async fn stop(&self, id: &str) -> Result<()>;
    async fn destroy(&self, id: &str) -> Result<()>;
}

/// The driver for this platform. Unix: libkrun. Windows: the existing
/// `Err(Error::UnsupportedPlatform { .. })` (`runtime/src/error.rs:70`), whose
/// display text must contain "no VM driver for Windows yet".
pub async fn detect_driver() -> Result<Box<dyn VmDriver>>;
```

  `Runtime` holds `Box<dyn VmDriver>`; its public methods are unchanged. `RuntimeBackend` is deleted.

- [ ] **Step 1: Write failing tests** in `driver.rs`:

```rust
#[cfg(unix)]
#[tokio::test]
async fn unix_driver_is_libkrun() {
    if let Ok(d) = detect_driver().await { assert_eq!(d.name(), "libkrun"); }
}

#[cfg(windows)]
#[tokio::test]
async fn windows_has_no_driver_yet() {
    let err = detect_driver().await.err().expect("must be unsupported");
    assert!(err.to_string().contains("no VM driver for Windows yet"));
}
```

- [ ] **Step 2: Run** `cargo test -p runtime --lib driver`. Expected: compile failure.

- [ ] **Step 3: Implement.** `impl VmDriver for LibkrunRuntime` delegates to the existing inherent methods. Gate `mod ffi; mod libkrun; pub(crate) mod gvproxy;` and their re-exports with `#[cfg(unix)]`; on Windows `gvproxy_available()` returns `false` and `handle_boot_vm_subprocess` is not exported. In `validation.rs`, Windows returns a single failed check named `vm-driver` with the same message as above.

- [ ] **Step 4: Make the helper compile on Windows.** In `src/bin/nanosb_runtime.rs`, calls that require a driver return the typed protocol error `unsupported` when `detect_driver()` fails; `hello`, `list`, `capacity` and `volumes/*` work without a driver. The `capabilities()` list on Windows omits `Exec`, `Pause`, `Restart`, `Snapshots` until a driver exists.

- [ ] **Step 5: Run** `cargo test -p runtime --lib` and `cargo test -p nanosb-cli` on macOS or Linux. Expected: baseline from Task 8 plus 1.

- [ ] **Step 6: Add to the `windows-host` CI job:**

```yaml
- name: Build slim helper for Windows
  run: cargo build -p nanosb-cli --no-default-features --features runtime-host --bin nanosb-runtime
- name: Helper answers hello on a named pipe
  shell: pwsh
  run: cargo test -p nanosb-client --test windows_helper_hello
```

  and create `crates/client/tests/windows_helper_hello.rs` (`#![cfg(windows)]`): start the built `nanosb-runtime.exe serve --socket <temp>\helper.sock`, `Connection::dial` that path, assert the handshake succeeds with protocol `1.0.0` and that the capability list contains `Lifecycle` and does not contain `Exec`.

- [ ] **Step 7: Push.** Expected: all CI jobs pass, including `windows-host` and `host-layer`.

- [ ] **Step 8: Commit** `refactor(runtime): VmDriver trait; slim helper builds and answers hello on Windows`.

### Task 10: Close out

**Files:**
- Modify: `README.md`, `runtime/README.md`, `docs/runtime-capability-contract.md`

- [ ] **Step 1: Update the docs.** In both READMEs replace the "Windows support has been archived" lines with: "Windows 11 x64: host crates and the slim helper build and pass tests; no VM driver yet (WHP driver in progress)." In the capability contract §3, state that the control endpoint is a Unix socket on macOS/Linux and a per-user named pipe on Windows, derived from the same path.

- [ ] **Step 2: Full verification.** On macOS or Linux: `cargo fmt --check && cargo clippy --workspace -- -D warnings && cargo test --workspace`. Expected: clean, all pass. Confirm the latest CI run on the branch is green for every job.

- [ ] **Step 3: Commit** `docs: Windows platform-seam status` and open a pull request from `feat/windows-platform-seam` to `main` (ask the human before pushing the PR).

---

## What this plan does not cover

| Spec item | Where it goes |
|---|---|
| libkrun 2.0 migration on macOS/Linux | Next plan, after Part A's verdict |
| ext4 disk-image rootfs | Separate plan; independent of this one |
| WHP driver (boot, gvproxy link, exec bridge, quotas, in-guest workspace) | Plan written from Part A's results |
| SDK named-pipe transports, installer, signing, `nanosb doctor` Windows checks, TUI on Windows | Release plan |
