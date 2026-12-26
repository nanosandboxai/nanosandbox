# CI test layers: runtime first, then TUI, desktop and SDK

Date: 2026-12-25. Status: approved 2026-12-25. Tracks #413.

## Intent

Real microVM tests need virtualization, which GitHub's runners do not offer.
The project now has its own machines: `mac-mini-1` (Apple silicon,
Hypervisor.framework; workflows ask for it as `[self-hosted, macOS, ARM64,
nanosb-mac]`), a Linux machine with `/dev/kvm` and a Windows 11
machine with the Windows Hypervisor Platform. The maintainer wants:

- every test that needs a real microVM to run on those machines, and nothing
  else: builds, unit tests and all other checks stay on GitHub's runners;
- testing split into four groups: **runtime**, **TUI**, **desktop**, **SDK**;
- the runtime tested first; the other three run only when it passed;
- the tests reviewed on the way, and made simpler where that is possible.

Why: of about 30 live suites, CI runs two today (`live_conformance`,
`epic5_live`), on GitHub's macOS runner and allowed to fail. The Linux job in
`e2e.yml` skips itself (no `/dev/kvm`), and no workflow runs a Windows live
suite, the TUI's `vm_test` or the desktop's `e2e_vm`. A broken runtime is
found by hand, late.

## Goals

1. Two layers with the same four groups and the same order.
   - **Checks** (GitHub's runners): on every commit of a pull request and
     on pushes to `main` (maintainer's decision, 2026-12-25).
   - **Live** (self-hosted runners): once after a merge, as the final
     verification of what landed, and again in the release process before
     anything is published. Never for the commits of an open pull request.
2. In both layers, TUI, desktop and SDK jobs `need` the runtime jobs.
3. Every live suite belongs to exactly one group and runs in CI on every
   platform it supports.
4. One place lists the live suites; a check fails when a suite is in none.
5. One setup for all live jobs (build once, stage once, one set of variables).

## Non-goals

- Rewriting or merging test code. Suites keep their files and names in this
  change; renames are listed under "Later".
- Moving builds to the self-hosted machines. The one exception stays: the
  four macOS release jobs (`release.yml`, #434), because GitHub's macOS
  runners cancelled them.
- `release-windows.yml`, `deps-build.yml`, `sdk-release.yml`, `sdk-smoke.yml`,
  `registry-docker-build.yml`: unchanged. `release.yml` changes only by the
  verification stage below.

## Anti-goals

- A pull request from a fork reaching a self-hosted runner.
- A live suite marked optional, allowed to fail or skipped to get a green
  run. A suite that fails is OPEN (AGENTS.md, "Definition of done") and gets
  fixed or tracked in an issue; `continue-on-error` is not used in the live
  layer.
- A job that reports success because it skipped itself (today's `e2e-linux`).

## Constraints

- The repository is public. Live jobs start only from a `push` to `main` or
  `release/**` (a merge), from the release workflow, and from
  `workflow_dispatch`. Never `pull_request` or `pull_request_target`.
- A self-hosted runner takes one job at a time, and the machines are
  long-lived unless the maintainer says otherwise (see "Needed from the
  maintainer"). Jobs must leave nothing behind.
- The Mac's runner user has no `sudo` and cannot write to Homebrew.
- Windows live tests must run as a normal user, not SYSTEM or an elevated
  admin (`windows-vm-testing` skill).
- Reusable workflows change check names. `main` has no branch protection and
  no rulesets today, so no required check breaks.

## Approaches

1. **Both layers, by group, runtime first (picked by the maintainer).**
   Reusable workflows per group, called in order by `ci.yml` (checks) and
   `live.yml` (live). Costs: TUI, desktop and SDK results on a pull request
   arrive after the runtime jobs; check names change.
2. **Live layer only.** Less churn, but pull request checks keep mixing
   runtime and TUI in one job and start desktop and SDK work on a broken
   runtime.
3. **One workflow with a platform × group matrix.** Fewer files, but a
   matrix cannot express "group B needs group A on the same platform"
   without `if` chains, and one file would hold 2 000+ lines.

## Design

### Groups

| Group | What it owns |
|---|---|
| **Runtime** | `runtime`, `libkrun-sys`, `sandbox`, `gateway`, `nanosb-protocol`, `nanosb-client`, `nanosb-conformance`, `nanosb-host`, `nanosb-platform`, `nanosb-ext4`, `nanosb-commands`, `nanosb-mcp-broker`, the guest `exec-agent`, the `nanosb-runtime` helper, `check-no-ffi.sh` |
| **TUI** | `nanosb-cli` (the `nanosb` command and its TUI) |
| **Desktop** | `nanosb-desktop`, `desktop/`, `ui/`, the installer scripts |
| **SDK** | `sdk/**`, `sdk/conformance` |

Repository gates that belong to no group (docs accuracy, models registry,
agent image dependencies, SDK version drift) run beside the runtime jobs and
gate nothing.

### Layer 1: checks (GitHub's runners)

`ci.yml` keeps its triggers and becomes the caller:

```
gates ─────────────────────────────── (docs, models, agent-image-deps)
runtime ──┬── tui
          ├── desktop
          └── sdk
```

Each group is a reusable workflow (`on: workflow_call`):

| File | Jobs, moved from today's workflows |
|---|---|
| `checks-runtime.yml` | `workspace-check`, `host-layer`, `exec-agent`, `docker-coverage`, `windows-host`, and the runtime half of `rust` |
| `checks-tui.yml` | the TUI half of `rust`: `cargo test -p nanosb-cli` |
| `checks-desktop.yml` | `desktop-frontend`, `desktop-windows`, `desktop-installer` |
| `checks-sdk.yml` | all of `sdk-ci.yml` (which loses its own `pull_request` / `push` triggers so it does not run twice) |

Splitting `rust`: the runtime half keeps the libkrun build, `cargo check
--workspace`, `cargo test -p sandbox -p gateway`, the `no_vm` test,
`check-no-ffi.sh`, `cargo test -p runtime --lib`, `-p nanosb-protocol`,
`-p nanosb-ext4 -p nanosb-platform`. The TUI half needs `libkrun.a` too; it
restores it from the cache the runtime half saves (key: `LIBKRUN_SHA` plus
`build-libkrun.sh`), and builds it only on a cache miss.

The other steps of `rust` (builder's calls):

- `cargo test -p nanosb-desktop` and the "IPC bindings are up to date" check
  move to `checks-desktop.yml` as a Linux job (it installs the WebKitGTK
  packages, as `rust` does today).
- `nanosb-mcp-broker` test and clippy stay in the runtime half.
- The isolated-HOME guard is kept for every crate it covers today, split by
  group: `nanosb-host` and `sandbox` in the runtime half, `nanosb-cli` in
  the TUI half, `nanosb-desktop` in the desktop job. Where a crate's tests
  run twice today (plain and under the guard), only the guarded run stays.
- `windows_endpoint_vectors` and `windows_helper_hello` are not live suites:
  they stay in `windows-host`'s `cargo test -p nanosb-client`.

`ci.yml` runs on every pull request (today: only those to `main`), because
`sdk-ci.yml` does and the SDK checks must not get narrower.

Every test and check that runs today runs afterwards. The plan must include
a before/after list of `run:` lines to prove none was lost.

### Layer 2: live (self-hosted runners)

One caller, `live.yml`, and one reusable workflow per platform
(`live-platform.yml`, input: platform), so the three platforms run side by
side and each has the same shape. In GitHub the workflow is named
**End-to-end tests (Linux, macOS, Windows)** and its jobs **End-to-end
(Linux)**, **(macOS)** and **(Windows)**; the names "Linux/KVM E2E" and
"E2E Tests" go away with the workflows it replaces:

```
prepare (GitHub's runner where possible)
   └── runtime ──┬── tui
                 ├── desktop
                 └── sdk
```

- **When it runs (maintainer's decision, 2026-12-25):**
  1. **After a merge:** `push` to `main` and `release/**`. One run per
     merge, as the final verification. Commits pushed to an open pull
     request never start it.
  2. **In the release process:** `release.yml` calls the same reusable
     workflow, see "Release verification" below.
  3. **By hand:** `workflow_dispatch` with inputs `platform` (all / macos /
     linux / windows) and `group` (all / runtime / tui / desktop / sdk; a
     single group still runs the runtime group first).

  There is no nightly run (builder's call: none was asked for, and the
  machines are few).
- **Concurrency:** one run at a time per platform and branch. A newer merge
  to the same branch cancels a run that is still waiting or running, so the
  machines always test the newest state; the cost is that a failure may be
  found one merge later than the commit that caused it.
- **A failed run after a merge** shows as a failed check on the merge
  commit. Nothing reverts by itself: the maintainer decides. The failure is
  recorded as OPEN in an issue.
- **Timeouts:** every job has `timeout-minutes` of about twice its measured
  time; measured on the first runs, then written down.
- **Guard:** `if: github.repository == 'nanosandboxai/nanosandbox'` on every
  live job.

**prepare** builds what the tests run against, once, and uploads it as one
artifact (the layout of the runtime bundle: `bin/`, `libs/`, `guest-bin/`):

| Platform | Where prepare runs |
|---|---|
| Linux x86_64 | `ubuntu-24.04` (kernel bundle from the existing cache) |
| Windows x64 | `windows-latest` |
| macOS arm64 | `mac-mini-1` (the exception above; signs ad hoc with the hypervisor entitlement) |

**Release verification.** `release.yml` gets one stage between its build
jobs and `publish`:

```
build jobs ── verify (live, 3 platforms) ── publish ── publish-desktop
```

- `verify` calls `live-platform.yml` once per platform with the input
  `artifact`: the release's own runtime bundle
  (`nanosandbox-runtime-<os>-<arch>`), the CLI and, for the desktop group,
  the built app's runtime. `prepare` is skipped: the tests run against the
  exact files that would be published.
- `publish` needs `verify`. A failed live suite stops the release; nothing
  is published. A `dry_run` runs `verify` too.
- While `MACOS_RELEASE_JOBS` is not `on`, the macOS half of `verify` is
  skipped together with the macOS builds, and the release notes say so.
- Until a platform's live layer has landed (see "Rollout"), `verify` covers
  only the platforms that have; the release notes name the ones it did not.

The test harnesses themselves (`cargo test … --no-run`) are compiled on the
self-hosted machine in the first version: they need the checkout and a Rust
toolchain there (accepted by the maintainer, 2026-12-25). Shipping prebuilt test archives from GitHub's runners is
listed under "Later".

**Suites.** One manifest, `scripts/ci/live-suites.tsv`, is the only place
that says which suite belongs to which group and platform. First version:

| Group | macOS and Linux | Windows |
|---|---|---|
| **Runtime** | `live_conformance`, `helper_e2e`, `epic5_live`, `boot_env_live`, `host_writes_live`, `unix_disk_live`, `kill_durability_live`, `epic7_docker_live`, `epic8_bridge_live`, `docker_lifecycle_live`, `registry_auth_live`, `next_mode_test`, `tests/clone_worker` (no VM, found by the manifest check); Linux also `runtime/scripts/linux-kvm-e2e.sh` | `windows_disk_live`, `windows_mounts_live`, `windows_network_live`, `windows_workspace_live`, `windows_cli_live`, `kill_durability_live`, `docker_lifecycle_live` |
| **TUI** | `nanosb-cli` `tui::vm_test` | `windows_tui_live`, `windows_tui_screen` |
| **Desktop** | `nanosb-desktop` `e2e_vm` | `nanosb-desktop` `e2e_vm` |
| **SDK** | the 40 scenarios of `sdk/conformance/scenarios` against the real helper | the same |

`windows_conformance_live` is the SDK group's suite, so it is not listed a
second time under runtime.

Marked "not run" in the manifest, with the reason: `windows_agents_live` and
the old runtime integration tests (see "Needed from the maintainer", 5 and
6), `live_vm` (a bench
against a sandbox someone already started), `measure_clone` (a measurement),
`crates/mcp-broker/tests/live_discovery.rs` (needs the public internet and
no VM).

A check in `checks-runtime.yml` (GitHub's runner) fails when a file with
`#[ignore]` tests anywhere in the repository (outside `runtime/deps`,
`target` and other build folders), source files with ignored unit tests
included, is neither in the
manifest nor in its "not run" list.

**No pass by skipping.** Some suites skip a test and pass when an input is
missing (`unix_disk_live` without `NANOSB_BOOT_FILES` or
`NANOSB_AGENT_TESTS_DIR`; `linux-kvm-e2e.sh` without `/dev/kvm`). The live
jobs set `NANOSB_LIVE_STRICT=1`; under it a missing input is a failure. This
is the one edit to test code this change makes (builder's call), a few lines
per skip. The setup script supplies every input it can; inputs that only the
maintainer can supply are in "Needed from the maintainer".

`tui::vm_test` has no platform gate. The Windows table lists only the
`windows_tui_*` suites because those are what has run there; the plan's
first TUI task on Windows is to run `vm_test` too and add it to the
manifest, or record in the manifest why it cannot run there.

**SDK live group.** `windows_conformance_live` already runs the 40 scenarios
against real microVMs and has no `cfg(windows)` gate. The plan's first task
for this group is to run it on macOS and Linux. If it passes, it is the SDK
live suite on all three platforms. If it does not, that is an OPEN item to
fix, not a reason to drop the platform. Each language SDK against a real
microVM is under "Later".

**Setup and cleanup.** Two scripts, used by every live job:

- `scripts/ci/live-env.sh` (and `live-env.ps1`): unpacks the prepare
  artifact into a fresh `NANOSB_HOME` under `$RUNNER_TEMP`, and exports every
  variable the suites read today, all pointing at those binaries:
  `NANOSB_RUNTIME_BIN`, `NANOSB_BINARY_PATH`, `NANOSB_BIN`, `NANOSB_CLI`,
  `NANOSB_DEPS_DIR`, `NANOSB_GUEST_BIN_DIR`, and the test images.
- `scripts/ci/live-run.sh <group>` (and `.ps1`): reads the manifest, runs
  each suite of the group for this platform with `--ignored --nocapture
  --test-threads=1`, keeps going after a failure so one run shows every
  failing suite, and exits non-zero if any failed. It writes a result table
  to the job summary.
- A last step with `if: always()` stops every sandbox and VM the job
  started and removes its `NANOSB_HOME`. It must never touch a `NANOSB_HOME`
  outside `$RUNNER_TEMP`.

The tests never write into the runner user's real `~/.nanosandbox`.

### What goes away

- `e2e.yml` (its kernel job, the macOS job on GitHub's runner and the Linux
  job that skips itself) and `linux-kvm.yml`: replaced by the live layer.
- The copies of the build steps those two files carry.

### Documentation

Same change: `AGENTS.md` (build/test section, sources of truth), `README.md`
if it names a workflow, `docs/live-verification*.md`,
`docs/release-verification.md` (runner section: the Linux and Windows
machines), and a short `docs/ci.md` with the diagram above, the manifest and
how to run one group by hand. Web docs do not describe CI; none to change.

### Rollout

Each step is its own pull request and lands only when its runs pass.

1. Checks layer (GitHub's runners only; needs nothing from the maintainer).
2. Live layer on macOS (`mac-mini-1` is known and working).
3. Live layer on Linux/KVM.
4. Live layer on Windows.
5. Remove `e2e.yml` and `linux-kvm.yml` once the live layer covers them.
6. Release verification in `release.yml`, proven by a `dry_run`.

Suites that have never run on a machine will fail there at first. Each
failure is recorded as OPEN in #413 (or its own issue) with the exact error,
and fixed; the step is not done until its suites pass.

## Needed from the maintainer

1. The Linux and Windows runners' names, labels and runner group (the
   organization's runner list is not readable with the current sign-in), and
   that the group allows this public repository. `linux-kvm.yml` expects
   `[self-hosted, linux, kvm]`; the new workflow uses whatever the runners
   really have.
2. Whether those machines are long-lived or created per job.
3. Whether the Windows runner's service runs as a normal user; the live
   suites must not run as SYSTEM.
4. The Docker suites need a Docker-enabled agent image
   (`NANOSB_TEST_DOCKER_IMAGE`); if it has to be pulled from a private
   registry, the credentials as repository secrets.

5. **Agent credentials.** `windows_agents_live` (and the agent tests of
   `unix_disk_live`) check a real agent sign-in only when an agent API key is
   set. Decided 2026-12-25: listed as "not run" with that reason (#357).
6. **Old runtime integration tests.** `runtime/crates/runtime/tests/`
   (`integration_test`, `agents_e2e_test`, `parallel_sandboxes_test`, behind
   `--features integration-tests`, marked "Disabled in CI") pull all 11
   agent images and include an SSH-era test. Decided 2026-12-25: not in the
   first rollout; listed as "not run" and tracked in their own issue, where each is
   revived or deleted. `next_mode_test` is in.
7. **Desktop libraries on the runners.** The desktop's `e2e_vm` links Tauri:
   the Linux runner needs the WebKitGTK packages CI installs
   (`libwebkit2gtk-4.1-dev`, `libsoup-3.0-dev`, …), the Windows runner
   WebView2 and the MSVC build tools.

## Left to the builder

- Exact job names, cache keys, timeouts and the manifest's file format.
- How prepare reuses `release.yml`'s build steps without copying them a
  third time (a composite action under `.github/actions/` is the expected
  answer).

## Later (not in this change)

- Rename suites by what they test (`epic5_live`, `epic7_docker_live`,
  `epic8_bridge_live`, `windows_conformance_live`), and fold `helper_e2e`
  into `live_conformance` if they prove to overlap.
- One name for "the binary under test" in the test code, replacing the four
  variables.
- Prebuilt test archives from GitHub's runners, so the self-hosted machines
  need no Rust toolchain.
- Each of the eight language SDKs against a real microVM.
