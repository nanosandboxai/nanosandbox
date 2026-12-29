# Dependency updates and libkrun 1.19.8 Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** One pull request carries all open dependency updates and the CI fixes they need; a second one moves our libkrun fork from v1.19.5 to v1.19.8 with every change of ours intact.

**Architecture:** PR A changes agent versions, GitHub Actions and broken workflows. PR B merges upstream's `v1.19.8` tag into the fork's `nanosandbox` branch, then bumps `LIBKRUN_SHA`. They are separate so that a problem in a VM boot can be traced to one of them, and so that B can be reverted alone.

**Tech Stack:** GitHub Actions, npm-pinned agent images, Rust, libkrun (KVM / Hypervisor.framework).

**Spec:** the Findings section below (analysis of 2026-12-28, main `efcc7e66`, fork `fb19f561`).

## Findings

### Open dependency pull requests

| PR | Update | State |
|---|---|---|
| 430 | claude-code 2.1.330 → 2.1.355 (npm has 2.1.358) | fails the gate |
| 428 | codex 0.171.0 → 0.179.0 (npm has 0.180.0) | fails the gate |
| 432 | gemini-cli 0.70.0 → 0.74.1 | fails the gate |
| 433 | crush 0.102.0 → 1.1.0 (npm has 1.2.1) | fails the gate; **major version** |
| 427 | omo-ai 5.1.81 → 5.1.164 | fails the gate |
| 429 | oh-my-codex 0.22.15 → 0.27.6 (npm has 0.31.7) | fails the gate; **resume behaviour changed** |
| 431 | oh-my-claude 5.8.4 → 5.29.0 (npm has 5.30.1) | fails the gate |
| 259 | setup-buildx-action 3 → 4 | green |
| 263 | setup-python 5 → 7 | draft; its last run was cancelled |
| 260, 261 | checkout 4 → 7, download-artifact 4 → 8 | drafts, conflict with main |

- **Why all seven agent PRs fail:** Dependabot edits only `registries/docker/package.json`. The same version is also an `ARG` in the Dockerfiles, and `scripts/check-agent-image-deps.sh` requires both to match. No agent PR can pass by itself. PR 256 solved this the same way: one consolidated PR.
- PR 433 and PR 427 each also had one other failing test (`a_free_lock_file_does_not_hide_an_older_runtimes_vm`, `detached_spawner_runs_serve_with_the_socket_on_windows`). Neither PR touches Rust. CI on main `efcc7e66` passed.
- Agent images are built only after a merge to main, never on a pull request. A broken image is not seen before the merge.

### Workflows that are red on main

- **Deps Build** (red in all of its last 10 runs, since at least 2026-12-16): the install scripts put `cargo` on the PATH of their own shell only, so the next step has none; Fedora's libclang is in `/usr/lib64`, where nobody looked; openSUSE has a package conflict (`busybox-gawk`). The macOS job is cancelled after 15 minutes when GitHub has no hosted Mac free. The fork is not the cause.
- **Upstream Sync** (red in all of its last 8 weekly runs): after `cd runtime/deps/libkrunfw`, `cd ../..` ends in `runtime/`, not in the root, so `git add runtime/deps/…` finds nothing. No git identity is set either, and the repository does not let workflows open pull requests. It also follows libkrunfw's newest commit, which is now 6.x, while we need the 5.x ABI. It does not watch libkrun at all.
- **Linux/KVM E2E**: `sudo: a password is required` on our own runner, at `apt-get` in `install-deps-apt.sh`.

### libkrun: our fork against upstream

| Target | Commits ahead of our base | Conflicting files | C functions we bind that are gone |
|---|---|---|---|
| **v1.19.8** (2026-11-06) | 44 | 6 | none (only our own `krun_set_workload_ran_file`) |
| v2.0.0 (2026-12-18) | 756 | 84 | nearly all, `krun_create_ctx` and `krun_start_enter` included |

**Verdict: v1.19.8 is safe to take with care. v2.0.0 is a rewrite of our integration, not an update:** new API, `init.c` replaced by Rust (we have about 1,700 changed lines in it), `vmm` merged into `libkrun`.

A trial merge of v1.19.8 was made in a scratch clone on macOS:

| Tested | Result |
|---|---|
| Our fork, unchanged | 146 of 146 device tests pass |
| Merge as git makes it, conflicts resolved to our side | **2 of 172 fail** |
| The same with our whole `vsock/unix.rs` kept | 172 of 172 pass |
| `vmm` crate after the merge | 29 of 29 pass |

The two failures are a **silent** merge error: upstream's new hang-up condition is taken without a conflict and skips our `host_leaves()`, so a guest is no longer told that its host client left.

**Not tested yet:** the Linux half, the `libkrun` API crate with its init (needs the Linux sysroot), and any real VM boot.

What v1.19.8 changes for us:

| Change | Effect on nanosandbox |
|---|---|
| macOS: READDIRPLUS and parallel lookups in a folder | Faster listings (upstream: `find` over 63,000 files 3.1 s → 1.3 s). **Largest risk**: it changes which lookups our stale-file logic (`stale.rs`) sees. Our Linux side already uses READDIRPLUS, not parallel lookups. |
| macOS: the VMM worker thread always runs | New thread in every VM process |
| macOS: guest clock right after the host slept | Overlaps with our own clock setting over the exec channel |
| macOS: SME masked on every vCPU | Changes the CPU features a guest sees on newer Macs |
| vsock: control packets are sent first under load | Useful; the exec channel uses this path |
| net: retry on a full gvproxy socket on Linux | Useful; fixes lost frames |
| AMD: newer CPU leaves are visible | Faster system calls in the guest |
| vsock: read to the end after a host closes | We have this already, with limits |
| Balloon "replace" mode, reset exit code | Off unless called; we call neither |

## Global Constraints

- Every check is PASS or OPEN, never "partial"; results count only from the target platform (AGENTS.md, Definition of done).
- The fork stays on branch `nanosandbox`, 1.19 line. Never move it to the fork's `main` (2.0).
- Merge the tag, do not rebase: earlier `LIBKRUN_SHA` pins must stay on the branch.
- `LIBKRUN_SHA` is pushed and on the fork's `nanosandbox` before PR B is marked ready.
- Never edit `registries/models/*` by hand.
- Ask the user before: pushing to the fork, opening or merging a PR, closing the Dependabot PRs, starting the Windows VM.
- Windows keeps its own pin (`f6f5811a` plus patches). It is not part of this plan.

## Review Focus

- A program in the guest lists a folder on macOS while the host replaces files in it: every open gets the new content, with no ESTALE reaching the program (Task 5).
- The host client of `exec.sock` disconnects in the middle of a large output: the guest is told, and other sessions go on (Task 4).
- `omx resume` with a conversation that OMX does not know: the pane falls back to a new conversation and does not stay on an error (Task 2).
- A Crush config written by an older sandbox is opened by Crush 1.x: MCP servers and `--continue` still work (Task 2).
- The Mac sleeps with a sandbox running: the guest's clock is right after waking and does not jump twice (Task 5).

---

## PR A: dependency updates and CI fixes

Branch `chore/dependency-updates-2026-12` from `origin/main`. PR 483 also edits `release.yml` and `release-windows.yml`: merge it first, or rebase A on it.

### Task 1: Agent versions

**Files:** Modify `registries/docker/package.json`, `registries/docker/Dockerfile.{claude,codex,gemini,crush,oh-my-claude,oh-my-codex,oh-my-openagent}`, `docs/desktop.md:5066`

- [ ] **Step 1:** Set the versions in `package.json`: claude-code `2.1.358`, codex `0.180.0`, gemini-cli `0.74.1`, crush `1.2.1`, omo-ai `5.1.164`, oh-my-codex `0.31.7`, oh-my-claude-sisyphus `5.30.1`.
- [ ] **Step 2:** Run `bash scripts/check-agent-image-deps.sh`. Expected: FAIL, naming each Dockerfile that is behind.
- [ ] **Step 3:** Set each `ARG *_VERSION` to the same value. `CLAUDE_VERSION` and `CODEX_VERSION` occur in two Dockerfiles each.
- [ ] **Step 4:** Run it again. Expected: `7/7 packages wired — gate passed`.
- [ ] **Step 5:** Commit: `chore(deps): update the agent CLIs`.

### Task 2: The new agents work in a sandbox

**Files:** Modify if a check fails: `desktop/src-tauri/src/resume.rs`, `desktop/src-tauri/src/sessions.rs`, `sandbox/crates/sandbox/src/deploy/config_gen.rs`, with their tests

- [ ] **Step 1:** Build the seven images locally for arm64. Expected: each build ends with the agent's own `--version`.
- [ ] **Step 2:** In each image, check the flags we pass: codex `resume --last` and `resume <id>`; crush `--continue` and `--session <id>`; `omx --direct resume --last`; `omc launch --continue`. Expected: accepted. OMX 0.31.4 refuses a conversation it cannot verify, and 0.31.6 adds `--no-daemon`.
- [ ] **Step 3:** For Crush, start it with the `crush.json` that `generate_crush` writes. Expected: the MCP server is listed.
- [ ] **Step 4:** For each difference, first change the test of `resume_args` / `resume_by_id_command` / `test_generate_crush` to the new behaviour, see it fail, then change the code.
- [ ] **Step 5:** Run `cargo test -p sandbox` and `cargo test -p nanosb-desktop`. Expected: PASS. Commit.

### Task 3: GitHub Actions and red workflows

**Files:** Modify `.github/workflows/*.yml`, `.github/actions/**`, `runtime/scripts/ci/install-deps-{apt,apk,dnf,zypper}.sh`, `.github/workflows/upstream-sync.yml`, `.github/workflows/linux-kvm.yml`

- [ ] **Step 1:** Update to `docker/setup-buildx-action@v4`, `actions/setup-python@v7`, `actions/checkout@v7`, `actions/download-artifact@v8`, and the three left `upload-artifact@v4` to `@v7`. Read the release notes of checkout 5–7 and download-artifact 5–8 for changed defaults (credentials, artifact paths) first.
- [ ] **Step 2:** In the install scripts, append `$HOME/.cargo/bin` to `$GITHUB_PATH` when that variable is set. On Fedora and openSUSE, export `LIBCLANG_PATH` through `$GITHUB_ENV`; Fedora's rustup also reports that `$HOME` is not root's.
- [ ] **Step 3:** In `upstream-sync.yml`, use `git -C runtime/deps/<name>` in place of the two `cd`s, set a git identity, and take the newest `v5.*` tag of libkrunfw.
- [ ] **Step 4:** Add a job there that opens an issue when upstream has a `v1.19.*` tag that is not in the fork's `nanosandbox` branch. It never merges.
- [ ] **Step 5:** In `linux-kvm.yml`, install `libkrunfw` as `libkrunfw.so.5` in `~/.nanosandbox/libs` in place of `sudo cp`, and let `install-deps-apt.sh` call apt only for missing packages. If packages are missing on the runner, this step is BLOCKED until they are installed there.
- [ ] **Step 6:** Commit each workflow fix by itself. Push, then run Deps Build, Linux/KVM E2E and the release dry run (`gh workflow run release.yml --ref <branch> -f dry_run=true -f version=<VERSION>`). Expected: all green.
- [ ] **Step 7:** After the merge, close PRs 259, 260, 261, 263 and 427–433 with a link to PR A.

## PR B: libkrun fork to v1.19.8

### Task 4: Merge v1.19.8 into the fork

**Files (fork):** the six conflicting files, branch `update/v1.19.8` from `nanosandbox`

- [ ] **Step 1:** `git merge --no-commit v1.19.8`, and resolve:

| File | Resolution |
|---|---|
| `vsock/unix.rs` | Take **our whole file**: `git checkout nanosandbox -- src/devices/src/virtio/vsock/unix.rs`. Do not trust the parts git merged. |
| `vsock/muxer.rs` | Ours (`poll_locked` does the same as upstream) |
| `vsock/muxer_thread.rs` | Ours in the conflict; keep upstream's new `drain_rxq` |
| `fs/linux/passthrough.rs` | Ours; upstream only changed a log line there |
| `fs/macos/passthrough.rs` | Our `readdirplus` body; keep upstream's new options in `init` |
| `fs/augment_fs.rs` | Both: a folder with overlay entries uses upstream's `readdir` path, any other our audit path. Keep both sets of tests. |

- [ ] **Step 2:** Check by hand the files that merged without a conflict and that both sides changed: `vmm/src/builder.rs`, `vmm/src/resources.rs`, `libkrun/src/lib.rs`, `fs/filesystem.rs`.
- [ ] **Step 3:** Decide on `Err(ECONNRESET)` in `UnixProxy::recv_pkt`: upstream now closes, ours goes on. Write a test `a_host_that_resets_ends_the_connection`; if it fails with ours, take upstream's `match`.
- [ ] **Step 4:** Write a test that `drain_rxq` keeps the order of the packets that waited, and one that a host client that leaves during a large output ends only its own connection.
- [ ] **Step 5:** On macOS **and on Linux** run `cargo test --manifest-path src/devices/Cargo.toml --features net,blk --lib` and the same for `src/vmm`. Expected on macOS: at least 172 and 29 passed, 0 failed.
- [ ] **Step 6:** Look at upstream's 7 commits after v1.19.8. `5ca6a24b` (init with closed stdio) overlaps with our `3c96d268`: take it only if a test shows a case ours misses. `f05cc0fa` (zstd, CVE-2026-124851): zstd is in the lock file but not in our macOS build; check with `cargo tree -i zstd-sys` on Linux and take it if it is in that build.
- [ ] **Step 7:** Commit the merge. Ask the user, then push the branch.

### Task 5: The runtime works with it

**Files:** Modify `runtime/scripts/build-libkrun.sh:51`; add the live test to `crates/client/tests/host_writes_live.rs`

- [ ] **Step 1:** Build with `LIBKRUN_CACHE_DIR=<fork checkout> LIBKRUN_OUTPUT_DIR=<scratch> runtime/scripts/build-libkrun.sh`, then `nanosb`. Expected: it links, with no missing symbol.
- [ ] **Step 2:** Write a live test on a shared folder: the host replaces files by rename in a loop while the guest runs `ls -l` and reads each file from several processes. Expected: no error, always the newest content once the rename is done.
- [ ] **Step 3:** Run the live suites of group `runtime` on macOS and on the Linux/KVM host, among them `host_writes_live`, `unix_disk_live`, `supervise_live`, `sandbox_end_live`, `kill_durability_live`, then `tui::vm_test` and the desktop's `e2e_vm`. Expected: PASS on both.
- [ ] **Step 4:** Put the Mac to sleep with a sandbox running and compare `date` on both sides after waking. Expected: at most 1 s apart. (Needs the user or a machine that may sleep.)
- [ ] **Step 5:** Measure `find` over a large `node_modules` on macOS before and after. Record it in `docs/reports/`.
- [ ] **Step 6:** Start one sandbox through `nanosb run` and one through `nanosb supervise --spec -`, as the cloud's node agent and the shim do.
- [ ] **Step 7:** Any failure is fixed in the fork, with a test there; then repeat from Step 1.

### Task 6: Pin, documents, pull request

**Files:** Modify `runtime/scripts/build-libkrun.sh`, `runtime/scripts/patches/README.md`, and each place that names v1.19.5 as the current base: `AGENTS.md`, `runtime/README.md`, `runtime/Makefile`, `runtime/docs/ARCHITECTURE.md`, `.github/workflows/deps-build.yml`, `runtime/crates/runtime/src/runtime/libkrun.rs:1671`

- [ ] **Step 1:** Ask the user, then fast-forward the fork's `nanosandbox` to the merge. Set `LIBKRUN_SHA`.
- [ ] **Step 2:** Run the pin check from AGENTS.md. Expected: `identical`.
- [ ] **Step 3:** Update the documents. Leave dated reports and old plans as they are. State the cloud and shim impact in the PR: same API, no change to `SandboxSpec`.
- [ ] **Step 4:** Open PR B as a draft, and mark it ready when Task 5 is PASS on both systems.

## Later, not in this plan

- **libkrun 2.0** for macOS and Linux: a project of its own (new API, init in Rust, 74 commits to port). It would bring all three systems onto one line, as Windows is already on 2.0.
- **libkrunfw** is 43 commits behind v5.6.5 on the 5.x line, kernel updates included. A PR of its own after B, since a new kernel also changes every boot.
- **Windows pin** from `f6f5811a` to v2.0.0: most of the patches need work (see `runtime/scripts/patches/README.md`).
