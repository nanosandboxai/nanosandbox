# End-to-end Fixes and Rust Tests Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Every live suite passes on Linux, macOS and Windows, and every test case is written in the language of the code it tests.

**Architecture:** Product bugs are fixed where they are (runtime crate, the Windows repository, our libkrun fork); tests that no longer match the product are corrected without testing less. Shell and Python test cases then move into Rust test programs that run on all three systems; scripts only start things.

**Tech Stack:** Rust (`cargo test`, `assert_cmd`, `tempfile`), the libkrun fork (Rust + the C guest init), GitHub Actions, Azure images (`devops-computes`).

**Spec:** `docs/superpowers/specs/2026-12-25-ci-test-layers-design.md` (the live layer) and the findings below. Refs #413, #414, #174, #175.

## Decisions (maintainer, 2026-12-26)

1. **A folder sandbox passes on its program's own exit code.** A start from a `local_dir` root whose program ends at once with code 42 is a sandbox that ran, not a failed start.
2. **Owners in shares on Linux are stored beside the file, as on macOS,** when the host user cannot change owners.
3. **Tests are written in the app's language.** Scripts only start or coordinate processes. Recorded in `AGENTS.md`.
4. **Every feature behaves the same on Windows, macOS and Linux.** macOS and Linux are the reference: on Windows the desktop and the TUI share the host's clone with the sandbox. A difference that cannot be removed is the maintainer's decision.
5. **The Windows repository is tested from its `main`,** then moves into this repository in its own pull request (#436), after this one.
6. **The missing end-to-end tests land in this pull request too** (Part 4), not in a second one.

## Findings

Linux run 51945021298 plus re-runs 51949842742 and 51949840012: **9 of 17 suites pass, 8 are OPEN.** Windows run 51948382843, cancelled after 7 suites and most of the eighth: **0 of 7 pass, OPEN**; the last four have no result.

| # | Suite (system) | Failure | Root cause | Task |
|---|---|---|---|---|
| 1 | nearly all (Windows) | `Failed to pull image: docker.io/…: error sending request` | a fresh Windows does not have Docker Hub's root certificate yet, and `tls_roots.rs` uses the bundled roots only when the Windows store has none. Proven in run 51956481030: the pull fails, a request through Windows' own TLS adds the Starfield G2 root to the store, and the same pull then succeeds | 1 |
| 2 | `docker_lifecycle_live`, `windows_workspace_live` (Windows) | `gvproxy did not create …\gvproxy-vm.sock within 15 s (exited: true)` | the socket's path is 110 characters. Proven in run 51956481030: gvproxy listens at 108 characters (drive included) and exits at 110 with `qemu listen error` | 2 |
| 3 | `host_writes_live` `read-replaced-size` (Linux) | `stat` says 4 bytes, not 26, right after the host renames a new file over the name; 20 of 20 | Linux `do_getattr` asks the descriptor of the old file; macOS asks by path | 3 |
| 4 | `host_writes_live` `calls_on_a_file_whose_name_is_gone` (Linux) | `chown`/`fchown`: Operation not permitted | `fchownat` on the real file by an unprivileged host user | 4 |
| 5 | `unix_disk_live`, 2 tests (Linux) | root's files in a share belong to the host user's uid | as 4: `set_creds` lets root through but records no owner | 4 |
| 6 | `linux-kvm-e2e.sh` (Linux) | `supervise --foreground` exits 1, not 42; no `supervisor.pid` | `workload_ran` accepts only code 0 for a directory root, because the guest gives no sign | 5 |
| 7 | `kill_durability_live` "kill after stop" (Linux) | `is not running` | the stop finished within the test's 300 ms sleep | 6 |
| 8 | `docker_lifecycle_live` `offline_cached_image_live` (Linux, macOS) | the "registry unavailable" path is not taken | the test's fresh record is younger than `cached_tag_max_age()`, so the registry is not asked | 6 |
| 9 | `clone_worker` `an_object_that_grows_is_stopped` (Linux, macOS) | the save succeeds | `big_blob.rs` copies loose objects piece by piece, so size alone no longer hits the limit | 6 |
| 10 | `windows_conformance_live`, 3 of 40 (Linux, macOS) | `capability_gating`, `exec_env_cwd`, `volumes_mount_add` | they assert the Windows side of documented differences | 6 |
| 11 | `windows_cli_live` `a_version_help_and_doctor` (Windows) | `status` is `ok`, the test wants `pass` | `doctor`'s JSON changed, the test did not | 6 |
| 12 | `windows_tui_live` (Windows) | hangs 15 minutes, then 12 checks fail | the test runs `su developer`; `exec` is already that user, so `su` waits for a password until the sandbox's `--timeout 900` ends it. Most checks after it meet a stopped sandbox; `/restart runs it again` is looked at again once this is fixed | 6 |
| 13 | `e2e_vm` (Linux) | does not build | no WebKitGTK in the runner image | 7 |

Found while these were fixed (Windows runs 51960991991 and 51974346051, reviews, and new tests):

| # | Where | Failure | Root cause | Task |
|---|---|---|---|---|
| 14 | `windows_cli_live` (Windows), once | a line of output came twice | not known; not seen again in two runs | open |
| 15 | TUI, CLI, desktop, SDKs | `/restart` after `/stop`: "failed to start (state: Stopped)" | every wait for a start read the previous run's `state.json` | 13 |
| 16 | a user's `disk_image` root (macOS, Linux) | never boots; could count as a success | the runtime never asks libkrun for it. It never started on Windows either. It boots as an image from a registry does now, on every system | 44 |
| 17 | `NANOSB_MAX_VMS=1` | no sandbox starts | the supervisor counts itself in its admission check | open |
| 18 | `nanosb run` under a used name | prints the last run's output first | `console.log` is appended to and read from its start | open |
| 19 | `e2e_vm` (Windows), 6 of 13 | work not saved, changes not shown, a failed create, `\\?\` paths, no `e2fsck` | the desktop and the guest work in two clones; the rest are test and machine faults | 14, 16 |
| 20 | `windows_workspace_live` (Windows), 1 of 5 | a saved run is recorded as "unsaved" | a second save while the VM ends | 15 |
| 21 | TUI | `/destroy` during a start leaves the sandbox running | only the start's own task knew it | 13 |

## Global Constraints

- PASS means a green run on that system. A failure is OPEN with its cause; never narrow a test to pass it.
- No self-hosted job runs for a pull request.
- `LIBKRUN_SHA` points at a commit on the fork's `nanosandbox` branch, and the Windows crates' `rev` at one on its `main`, before a PR opens. Record each fork commit in `runtime/scripts/patches/README.md`.
- Local CLI, cloud node agent and containerd shim stay compatible; `SandboxSpec` does not change.
- Docs change with the behaviour, in the same commit.
- Conventional commit subjects, one logical change each.

## Review Focus

1. **A company CA in the Windows store.** It must still be trusted once the bundled roots are added (Task 1).
2. **A long `NANOSB_HOME` or sandbox name on Windows.** Networking and the exec channel both work, or the error names the length (Task 2).
3. **An open file whose name the host replaced.** `fstat` keeps describing the open file; only a path lookup sees the new one (Task 3).
4. **A read-only (0400) file in a Linux share.** Storing its owner needs write permission; `chown` must work and leave the mode as it was (Task 4).
5. **A boot that fails with a code of its own.** A missing program (127) or an unusable root must stay a failed start (Task 5).

---

### Task 1: Trust Docker Hub on a fresh Windows machine

**Files:** Modify and test `runtime/crates/runtime/src/tls_roots.rs`.

**Interfaces:** Produces `fn choose_roots(os: Vec<CertificateDer<'static>>, add_bundled: bool) -> (RootSource, Vec<Certificate>)` and `RootSource::OsAndBundled`. `load_roots` passes `cfg!(windows)`.

- [ ] **Step 1: Write the failing tests:** `windows_adds_the_bundled_roots` (one OS root not in the Mozilla set, `add_bundled = true`: the result holds it and every bundled root, each DER once) and `elsewhere_the_os_store_alone_is_used` (`false`: exactly the OS root).
- [ ] **Step 2:** `cargo test -p runtime --lib tls_roots`. Expected: does not compile (missing argument).
- [ ] **Step 3: Implement.** Also correct the module comment: Windows adds a root to its store only when Windows' own TLS first needs it, so the store of a fresh machine is not complete. Note there that a root an administrator removed is trusted again through the bundled set.
- [ ] **Step 4:** Same command. Expected: PASS.
- [ ] **Step 5: Prove it on Windows.** On a new runner VM, `nanosb pull library/alpine:latest` as the first network command. Expected: exit 0.
- [ ] **Step 6: Commit** `fix(runtime): pull from Docker Hub on a fresh Windows machine`.

### Task 2: Keep gvproxy's sockets within Windows' path limit

**Files:** Modify `runtime/crates/runtime/src/runtime/whp.rs` (the `GvproxyConfig::new` call); in the Windows repository, `crates/nanosb-win-net/src/{lib,sidecar}.rs`; then the `rev` in `runtime/crates/runtime/Cargo.toml` and `desktop/src-tauri/Cargo.toml`.

**Interfaces:** Produces `fn net_dir(run_dir: &Path, temp: &Path, id: &str) -> PathBuf`: `run_dir\net` when `run_dir\net\gvproxy-api.sock` is at most 107 bytes of UTF-8, else `temp\nsb-<first 12 hex digits of id>`.

- [ ] **Step 1: Write the failing tests:** `a_short_home_keeps_its_net_folder`; `a_long_home_moves_the_sockets_to_temp` (home `C:\actions-runner\_work\_temp\nanosb-home`: result under `temp`, socket path at most 107 bytes); `bytes_count_not_characters` (a home of `ü`s).
- [ ] **Step 2: Implement `net_dir`** and remove the temp folder when the sandbox ends.
- [ ] **Step 3: Say why gvproxy ended.** In the Windows repository, when the child has exited, return a new `Error::Exited { code: Option<i32>, last_line: String, log: PathBuf }` instead of `StartTimeout`. Test it with an executable that prints a line and exits.
- [ ] **Step 4: Live test** in `windows_network_live.rs`: `a_long_home_still_has_a_network`, with the helper's `NANOSB_HOME` at 60 characters and a 40-character sandbox name; the guest resolves a name and `exec` answers.
- [ ] **Step 5: Commit** in both repositories; push the Windows repository to `main` before moving the `rev`.

### Task 3: The size of a file the host replaced (libkrun fork, Linux)

**Files:** In `nanosandboxai/libkrun`, branch `nanosandbox`: `src/devices/src/virtio/fs/linux/passthrough.rs` (`do_getattr`).

- [ ] **Step 1: Write the failing test** beside the existing `stale_tests`: look a file up, rename another over its name on the host, `getattr` the old inode: the size is the new file's.
- [ ] **Step 2: Write the guard tests:** the same with the old file open, and with the name removed: `getattr` still describes the old file.
- [ ] **Step 3: Implement.** When the inode has no open handle and one of its names (`data.told.names`) now leads to another file of the same type, answer with that file's attributes, as macOS does by path. Do not record them as the old inode's version. Do not answer ESTALE: the guest's `fstat` sends no handle and would hand the error to the program.
- [ ] **Step 4:** Run the fork's device tests on Linux. Expected: PASS.
- [ ] **Step 5: Commit** `virtiofs(linux): stat a replaced file by its name`.

### Task 4: Owners in shares on Linux (libkrun fork)

**Files:** In the fork: `src/devices/src/virtio/fs/linux/passthrough.rs`, the `Config` it is given, and where `krun_add_virtiofs*` fills it. Here: `docs/runtime-capability-contract.md` ("Owners in shares").

**Interfaces:** Produces `Config.store_owners: bool`, true for shares, false for the root file system. It acts only when the server cannot change owners (`my_uid` is `Some`); as root (the cloud) real owners are used, as today. The record is macOS's: xattr `user.containers.override_stat`, value `uid:gid:x`.

- [ ] **Step 1: Write the failing tests** as an unprivileged user: chown to 0:0, then getattr, lookup and readdirplus all say 0:0 while the host file's owner is unchanged; files, folders and links created by guest uid 0 and by a uid other than the host's; a 0400 file keeps its mode after chown; the guest can neither list, read, set nor remove the record; `store_owners = false` behaves as before.
- [ ] **Step 2: Implement one helper each for reading and writing the record,** and use the read one in every reply that carries attributes and in `access`. `set_creds` no longer refuses a foreign uid when owners are stored: create as the host user, then write the record. For a file without owner write permission, add it, write the record, restore the mode.
- [ ] **Step 3: What cannot hold a record.** Linux allows `user.*` only on regular files and folders. A `chown` of a link or special file succeeds without a record; a file system without xattrs keeps today's `EPERM`.
- [ ] **Step 4:** Fork tests on Linux, then `host_writes_live` and `unix_disk_live` on the KVM runner. Expected: 14/14 and 16/16.
- [ ] **Step 5: Document** that a file the host user replaces loses its record and is the host user's again.
- [ ] **Step 6: Commit** `virtiofs(linux): keep guest owners when the host user cannot change them`.

### Task 5: A folder sandbox passes on its program's exit code

**Files:** In the fork: `src/init_blob/init/init.c`, `src/devices/src/virtio/fs/augment_fs.rs` (beside `VIRTIO_IOC_EXIT_CODE_REQ`), `src/libkrun/src/lib.rs`. Here: `runtime/crates/libkrun-sys`, `runtime/crates/runtime/src/runtime/libkrun.rs` (`workload_ran`), `src/main.rs` (`cmd_supervise`), `docs/runtime-capability-contract.md`.

**Interfaces:** ioctl `KRUN_WORKLOAD_RAN_IOCTL 0x7603`, sent by the guest init once the program was executed. `int32_t krun_set_workload_ran_file(uint32_t ctx_id, const char *path)`: libkrun writes `1` to that host file when the ioctl arrives. The host passes `<sandbox_dir>/workload-ran`, removed before each boot. Nothing is written into the user's folder.

- [ ] **Step 1: Write the failing live tests** in a new `crates/client/tests/supervise_live.rs` (Linux and macOS), with a `local_dir` root holding one static program:
  - `a_folder_sandbox_passes_on_its_exit_code`: exits 42 at once; `supervise --foreground` exits 42, `state.json` is `stopped`, `exit_code` 42, `workload_ended` true.
  - `a_missing_program_is_a_failed_start` and `an_unusable_root_is_a_failed_start` (no program can be executed): exit 1, state `error`.
  - `a_foreground_sandbox_writes_its_pid`: a program that runs on; `supervisor.pid` holds the printed pid, and is gone after a stop.
- [ ] **Step 2: Implement the sign in the init.** The child holds the write end of a close-on-exec pipe and writes a byte if `execvp` fails; end of file without a byte means the program runs, and the parent sends the ioctl before it waits. With `KRUN_INIT_PID1` there is no parent: that mode keeps today's rule.
- [ ] **Step 3: Use it in `workload_ran`** for directory roots, keeping exit code 0 as a yes. In `cmd_supervise`, write no pid file when the child has already ended.
- [ ] **Step 4:** Run the tests on the KVM runner and the Mac mini. Expected: PASS.
- [ ] **Step 5: Correct the contract:** delete "so there only exit code 0 counts". Shim and node agent: nothing to change; a container that fails at once now reports its own code.
- [ ] **Step 6: Commit** in the fork, bump `LIBKRUN_SHA` once for Tasks 3 to 5, then commit here.

### Task 6: Tests that no longer match the product

**Files:** Modify the test files named in each step, all under `crates/client/tests/` unless given.

- [ ] **Step 1: `kill_durability_live.rs`.** For "kill after stop", drop the fixed 300 ms sleep: send the kill as soon as `state.json` says the stop began, from a second connection. If the sandbox is already `Stopped`, "is not running" is the right answer; any other error fails.
- [ ] **Step 2: `docker_lifecycle_live.rs` `offline_cached_image_live`.** Set the record's modification time to `cached_tag_max_age()` plus one minute ago (`filetime`). Add the other half: with a fresh record the start succeeds and the registry is not asked.
- [ ] **Step 3: `tests/clone_worker.rs`.** Rename the test to `a_large_object_is_saved_within_the_memory_limit` and assert the save succeeds. Add `a_packed_object_that_grows_is_stopped` with a hand-written delta (packed objects that are no deltas are copied piece by piece too; libgit2 refuses a delta this large) and `a_commit_that_grows_is_stopped`, which reaches the worker's memory limit.
- [ ] **Step 4: `windows_conformance_live.rs`.** Rename the file to `conformance_live.rs` (update `live-suites.tsv`) and assert each system's documented behaviour: `capability_gating` checks `docker_bridge` on Unix, withheld without the netfilter marker (the Unix helper always advertises `exec`, whatever `NANOSB_GUEST_BIN_DIR` holds); `exec_env_cwd` expects the `user` rule of `docs/protocol/protocol.md`; `volumes_mount_add` expects the typed `unsupported` on Unix. Still 40 scenarios everywhere.
- [ ] **Step 5: `windows_cli_live.rs`.** `status` is `"ok"`.
- [ ] **Step 6: `windows_tui_live.rs`.** Replace the `su` command with `id -un; touch /home/developer/from-agent && echo write-ok` and expect `developer`. Give the suite's `guest()` helper a 60 s limit, so a command that waits for input fails at once.
- [ ] **Step 7: Commit** one `test:` commit per step.

### Task 7: The machines

**Files:** `devops-computes`: `image/install.sh`, `image-windows/install.ps1` and their tests.

- [ ] **Step 1:** Linux image: `libwebkit2gtk-4.1-dev`, `libsoup-3.0-dev` and the other packages `runtime/scripts/ci/install-deps-apt.sh` and the desktop checks install.
- [ ] **Step 2:** Windows image: LLVM's `clang` and `ld.lld`, so the job that packs them can go.
- [ ] **Step 3:** Mac mini, by its administrator: `brew install e2fsprogs git-lfs`.
- [ ] **Step 4:** The maintainer builds and rolls out the images. Applying infrastructure is not part of an agent's work here.

---

## Part 2: test cases move from scripts to Rust

**What is there:** the 12 shell suites in `test/` that no workflow runs hold **147 test cases**, and 60 of them cannot fail: `output=$(assert_failure …) && pass_test || true` counts the failure in a subshell, where it is lost. Checked with a command that wrongly succeeds: the harness counts `failed=0`, and its summary then says "ALL TESTS PASSED". Rust already covers this ground well: `assert_cmd` is a dev-dependency, `tests/apply_cli.rs` and `tests/cleanup_cli.rs` drive the real binary, and `windows_cli_live.rs` covers the whole CLI against real sandboxes, but only on Windows. **So yes: every scenario we have in scripts can be a Rust test.**

| Scripts | Becomes | Task |
|---|---|---|
| `runtime/scripts/linux-kvm-e2e.sh`, `linux-kvm-verbs-e2e.py` | `crates/client/tests/supervise_live.rs` | 8 |
| `test/test_{lifecycle,ps,pull,images,apply_docker_live}.sh`, `scripts/release/windows/live-verification/*` | `crates/client/tests/cli_live.rs`, from `windows_cli_live.rs` | 9 |
| `test/test_{help,doctor,error_handling,global_flags,config,cache,cleanup}.sh`, `test/run_all.sh` | `tests/cli.rs`, `tests/cleanup_cli.rs` (no VM, every pull request); `test/lib.sh` goes with the last of them | 10 |
| `scripts/tui-smoke.sh` | a pseudo-terminal test in Rust | 11 |
| `runtime/scripts/{run-e2e-tests,check-e2e-prereqs}.sh` | deleted: `cargo test` and `nanosb doctor` do it | 11 |
| `scripts/sdk/live-e2e.sh`, `scripts/test-packaged-boot.sh` | start only; the assertions move to each SDK's own test and to `cli_live.rs` | 11 |
| `test/test_{installer,install_replace,desktop_installer}.sh`, `test/*esktop-installer*.ps1` | **stay**: the installer script is the product (`test_installer.sh` runs in no workflow: add it to `checks-runtime.yml`) | 11 |
| `test/test_netfilter_overlay.sh` | Python `unittest`, as the scripts it tests are Python | 11 |
| Build, packaging, `set-version`, `with-helper.ps1`, `guest-test.sh`, CI setup | **stay**: they start or prepare things | – |

### Task 8: `supervise_live.rs` replaces the KVM scripts

**Interfaces:** Consumes the file from Task 5. Runs on Linux and macOS.

- [ ] **Step 1:** Add `run_passes_on_output_and_exit_code` and `exec_works_beside_a_workload` (from the shell script).
- [ ] **Step 2:** Add, from the Python script: `a_terminal_takes_input_and_a_resize`, `wait_returns_the_exit_code`, `an_unknown_signal_is_unsupported`, `hello_lists_the_capabilities`.
- [ ] **Step 3:** Each needs KVM or Hypervisor.framework and **fails** without it: the script's silent skip on a machine without KVM counted as a pass.
- [ ] **Step 4:** List the suite in `live-suites.tsv`, delete both scripts, update `docs/live-verification-linux.md`, and replace their use in `e2e.yml` and `linux-kvm.yml` with the `cargo test` command.
- [ ] **Step 5: Commit** `test: the KVM checks are Rust tests`.

### Task 9: One CLI live suite for the three systems

- [ ] **Step 1:** `git mv` `windows_cli_live.rs` to `cli_live.rs` and `win_cli/` to `cli/`; remove `#![cfg(windows)]`. Paths, the home folder and the binary's name come from the helper module, by `cfg!`.
- [ ] **Step 2:** List every case of the five shell suites and mark the test that covers it; add the missing ones (at least `restart` after `stop` with a Docker volume, `rm -f` on a running sandbox, and `--env-file`).
- [ ] **Step 3:** Run on all three systems, then delete the scripts and `live-verification/`, and update the docs that name them.
- [ ] **Step 4: Commit** `test: the CLI live suite runs on every system`.

### Task 10: CLI tests without a VM, on every pull request

- [ ] **Step 1:** Write `tests/cli.rs` with modules `help`, `doctor`, `errors`, `global_flags`, `config`, `cache`. Each command gets its own temporary `HOME`, `USERPROFILE` and `NANOSB_HOME`, as `dry_run` in `tests/apply_cli.rs` does.
- [ ] **Step 2:** Assert exit code and message, not only "produced output". The 60 cases that could not fail have never been checked, so expect findings: fix the product or the documented behaviour, and say which.
- [ ] **Step 3:** `cargo test -p nanosb-cli --test cli`. Expected: PASS on Linux and, in the Windows checks, on Windows.
- [ ] **Step 4:** Delete the scripts. **Commit** `test: CLI tests in Rust, run on every pull request`.

### Task 11: The rest, and a guard

- [ ] **Step 1:** Convert the remaining rows of the table, one commit each.
- [ ] **Step 2: Write the guard** `tests/test_languages.rs`, `scripts_hold_no_test_cases`: it lists the `.sh`, `.ps1` and `.py` files under `test/` and every file named `*e2e*` or `*smoke*` under `scripts/` and `runtime/scripts/`, and fails on one that is not in its list of allowed files. Each allowed file has a reason.
- [ ] **Step 3:** Update `README.md`, `runtime/docs/TESTING.md`, `docs/live-verification.md` and `AGENTS.md` (remove the bullet about old scripts).

### Task 12: The full run

- [ ] **Step 1:** Run the end-to-end workflow with `platform=all` on the finished branch.
- [ ] **Step 2:** Every suite PASS on every system it lists. What fails is OPEN with its cause and goes back to its task.
- [ ] **Step 3:** Record the run in #413 and #414.

## Part 3: found on the way

### Task 13: One start at a time, and no wait reads the last run's state

- [x] Waits skip the run that was there before (`Spawned`, `StartWatch`); `start.lock` is held from before anything is touched until the sandbox runs; nothing is removed or written over under a sandbox that runs.
- [ ] `/kill` during a start, then Ctrl+C, leaves nothing behind.
- [ ] Detached `supervise` under a new name keeps its lock until the first state is written.

### Task 14: One clone on Windows for the desktop and the TUI

- [ ] The host's clone is shared into the sandbox, as on macOS. A Kill checks that the work is saved before it deletes a clone or says so. Sandboxes of 0.4.0-rc1 to rc5 keep a way to their work.

### Task 15: Work on the guest's disk is always saved (Windows)

- [ ] A complete save stands. One branch name for a sandbox's life. A folder that is no repository is shared, as on macOS and Linux.

### Task 16: The desktop suite runs on Windows

- [ ] Paths and tools of the tests; the guest's boot messages reach the failure reason; no process of a test keeps the step waiting.

### Task 17: Two small bugs

- [ ] Findings 17 and 18, each with a failing test first.

### Task 18: Same behaviour, and what no test covers

- [x] The check was made on 2026-12-26 for the runtime and CLI, the TUI, the desktop and the SDKs. The faults it found are fixed before the new tests (Tasks 19 to 24); the new tests are Part 4.
- [ ] After the full run: every difference between the three systems that is left, for the maintainer to decide.

### Tasks 19 to 24: faults the check found

- [ ] 19: the TUI: session files, sign-in links on Windows, `/env`.
- [ ] 20: the SDKs: attach, text, waits, builders, verified downloads; the scripted stand-in refuses what the helper refuses.
- [ ] 22: only a name is accepted as a sandbox's name, on every way in.
- [ ] 23: network and security settings do what they say on every system.
- [ ] 24: a sandbox keeps its environment over a stop and a start; the old sandbox registry goes; smaller points.

## Part 4: the missing end-to-end tests

Every one is listed for macOS, Linux and Windows, fails when its precondition is missing, and is written in the language of what it tests.

- [ ] **25, SDKs:** the live smoke test of each of the seven other SDKs, never skipped; then about twelve shared cases against real sandboxes (streams, large and binary data, attach, cancel, first use from an empty home).
- [ ] **26, TUI:** one suite for the three systems from `windows_tui_live.rs`. It checks with git on the host that an agent's work reaches the project after `/sync`, `/apply`, `/kill`, `/quit` and `/destroy`, and that a resumed session still has it.
- [ ] **27, CLI:** Tasks 9 to 11, with every `sandbox.yml` field and a guard for new ones.
- [ ] **28, desktop, no VM:** the UI and the core agree on every command, argument, event and permission; on every pull request.
- [ ] **29, desktop, whole app:** window, create, terminal, Changes, Kill, a crash of the app and of the helper. A test-only build carries the driver; no release build does.
- [ ] **30, release:** the built installers and bundles are installed, started, and start a sandbox.
- [ ] **31, upgrade:** a home folder of the last release, with a stopped sandbox, opened by the new one.
- [ ] **32, limits and boundaries:** network settings, secrets in no file and no log, time and resource limits, a full disk, no network.
- [ ] **33, cloud:** the specs that the node agent and the containerd shim really send.
- [ ] **34, the live workflow:** all live suites after a merge and in the release, on the self-hosted machines, blocking (#413, #414); the old `e2e.yml` and `linux-kvm.yml` go.

## Order

Tasks 1, 2 and 6 first: small, and they open up Windows. Then 3 to 5 with one fork bump. Task 7 runs beside them. Part 2 follows Task 5; Tasks 8 to 11 are independent of each other. Part 3 comes before Tasks 9 to 12: 13, 14, 22, 19, 15, 23, 24, 17, 16, with 20 beside them. Then Part 4, with Tasks 9 to 11 as its 27, and 28 first, since it is cheap. Task 12, the full run, is last, then the rest of Task 18.

## Not known yet

- Why a Windows machine went offline during the workspace tests in run 51953601176. It has not happened again (run 51960991991 finished).
- macOS-only findings from run 51848100318: `a_file_the_host_moved_aside…` failed once with "Directory not empty" and passed in the run before; `test_interactive_launches_agent_command` got no terminal output. Neither has a root cause; they need their own investigation before a fix.
