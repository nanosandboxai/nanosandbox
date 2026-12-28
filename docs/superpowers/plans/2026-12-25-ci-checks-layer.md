# CI Checks Layer Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Split the pull request checks into runtime, TUI, desktop and SDK groups on GitHub's runners, with the runtime group gating the other three.

**Architecture:** `ci.yml` becomes the only entry point and calls one reusable workflow per group. `sdk-ci.yml` becomes `checks-sdk.yml`. Today's combined `rust` job is split into three, sharing one composite setup action. A manifest lists every live suite, and a check fails when one is missing from it.

**Tech Stack:** GitHub Actions (reusable workflows, one composite action), Python 3 standard library, actionlint.

**Spec:** `docs/superpowers/specs/2026-12-25-ci-test-layers-design.md` (rollout step 1, "Layer 1: checks"). The live layer (steps 2 to 6) gets its own plans.

## Global Constraints

- Every job in this plan runs on a GitHub-hosted runner. No `self-hosted` label appears in any file it touches.
- Checks run on every commit of every pull request, on pushes to `main`, and on `workflow_dispatch`.
- TUI, desktop and SDK `need` runtime. The gates (docs, models, agent image dependencies, SDK version drift) gate nothing.
- Every test and check that runs today runs afterwards.
- No `continue-on-error`. Job `timeout-minutes` values move with their jobs.
- `release.yml`, `release-windows.yml`, `deps-build.yml`, `sdk-release.yml`, `sdk-smoke.yml`, `registry-docker-build.yml`, `e2e.yml` and `linux-kvm.yml` are not changed.
- Rust toolchain `1.94.0`, except where a moved job already names another.
- Commit messages: conventional subject, `Refs #413`.

## Review Focus

1. **Runtime fails.** TUI, desktop and SDK are skipped, and a skipped job is not red. The run must still end red: `ci-ok` (Task 5), proven in Task 7.
2. **Isolated HOME without a libkrun path.** `libkrun-sys/build.rs` falls back to `$HOME/.nanosandbox/lib`, so a guarded test in a fresh job cannot find `libkrun.a`. `LIBKRUN_LIB_DIR` is always exported (Task 2).
3. **Cold libkrun cache.** The first run, or a change to `build-libkrun.sh`, must build the library in whichever job needs it, not fail (Task 2).
4. **Two quick pushes to a pull request.** The older run is cancelled; a push to `main` never cancels another commit's run (Task 5).
5. **A new live suite nobody listed.** The manifest check fails and names the file (Task 1).

## File Structure

| File | Responsibility |
|---|---|
| `scripts/ci/live-suites.tsv` (new) | Which live suite belongs to which group and platform |
| `scripts/ci/check-live-suites.py` (new) | Fails when a live suite file is not listed |
| `scripts/ci/test_check_live_suites.py` (new) | Unit tests for that check |
| `.github/actions/rust-libkrun/action.yml` (new) | Linux Rust setup with `libkrun.a` |
| `.github/workflows/checks-{runtime,tui,desktop}.yml` (new) | One group each |
| `.github/workflows/checks-sdk.yml` (renamed from `sdk-ci.yml`) | SDK group |
| `.github/workflows/ci.yml` | Triggers, gates, order, final result |
| `docs/ci.md` (new), `AGENTS.md`, `docs/desktop.md`, `registries/README.md` | Documentation |

---

### Task 1: Live suite manifest and its check

**Files:**
- Create: `scripts/ci/live-suites.tsv`, `scripts/ci/check-live-suites.py`
- Test: `scripts/ci/test_check_live_suites.py`

**Interfaces:**
- Produces: `python3 scripts/ci/check-live-suites.py [--root DIR]`, exit 0 when complete, 1 with one line per problem. Functions `find_suites(root: Path) -> set[str]` and `problems(root: Path) -> list[str]`.
- Produces: tab-separated manifest, `#` starts a comment, columns `path`, `group`, `platforms`, `note`. `group` is `runtime`, `tui`, `desktop`, `sdk` or `none`. `platforms` is a comma list of `macos`, `linux`, `windows`, or `-` for `none`. A path may appear once per group. A `none` row must have a note.

- [ ] **Step 1: Write the failing tests**

Each test builds a temporary root with `scripts/ci/live-suites.tsv` and the named files. Load the script with `importlib.util.spec_from_file_location`, since its name has hyphens.

```python
def test_listed_suite_passes(self):          # a/tests/x_live.rs with #[ignore], listed
    self.assertEqual(problems(root), [])
def test_unlisted_suite_is_named(self):      # same file, empty manifest
    self.assertEqual(problems(root), ["a/tests/x_live.rs: has #[ignore] tests but is not in scripts/ci/live-suites.tsv"])
def test_listed_file_that_is_gone(self):     # listed, no file on disk
    self.assertEqual(problems(root), ["a/tests/x_live.rs: listed in scripts/ci/live-suites.tsv but does not exist"])
def test_not_run_needs_a_reason(self):       # group none, empty note
    self.assertEqual(problems(root), ["a/tests/x_live.rs: group none needs a note saying why it is not run"])
def test_unknown_group_and_platform(self):   # group "cli"; then platform "bsd"
    self.assertIn('unknown group "cli"', problems(root)[0])
    self.assertIn('unknown platform "bsd"', problems(root_bsd)[0])
def test_plain_and_vendored_files_are_ignored(self):
    # tests/plain.rs without #[ignore]; target/tests/y.rs and runtime/deps/z/tests/y.rs with it
    self.assertEqual(find_suites(root), set())
def test_tui_vm_test_is_found_outside_a_tests_dir(self):  # src/tui/vm_test.rs with #[ignore]
    self.assertEqual(find_suites(root), {"src/tui/vm_test.rs"})
```

- [ ] **Step 2: Run them and see them fail**

Run: `python3 -m unittest discover -s scripts/ci -p 'test_*.py'`
Expected: errors, `check-live-suites.py` does not exist.

- [ ] **Step 3: Implement `scripts/ci/check-live-suites.py`**

`find_suites` returns repo-relative paths of `*.rs` files containing `#[ignore` in any directory named `tests`, plus `src/tui/vm_test.rs`. Prune `target`, `node_modules`, `.git`, `.claude` and `runtime/deps`.

- [ ] **Step 4: Write the manifest**

| Path | Group | Platforms |
|---|---|---|
| `crates/client/tests/`: `live_conformance.rs`, `helper_e2e.rs`, `epic5_live.rs`, `boot_env_live.rs`, `host_writes_live.rs`, `unix_disk_live.rs`, `epic7_docker_live.rs`, `epic8_bridge_live.rs`, `registry_auth_live.rs` | runtime | macos,linux |
| `crates/client/tests/`: `kill_durability_live.rs`, `docker_lifecycle_live.rs` | runtime | macos,linux,windows |
| `runtime/crates/runtime/tests/next_mode_test.rs` | runtime | macos,linux |
| `crates/client/tests/`: `windows_disk_live.rs`, `windows_mounts_live.rs`, `windows_network_live.rs`, `windows_workspace_live.rs`, `windows_cli_live.rs` | runtime | windows |
| `crates/client/tests/windows_conformance_live.rs` | sdk | macos,linux,windows |
| `src/tui/vm_test.rs` | tui | macos,linux |
| `crates/client/tests/`: `windows_tui_live.rs`, `windows_tui_screen.rs` | tui | windows |
| `desktop/src-tauri/tests/e2e_vm.rs` | desktop | macos,linux,windows |

Rows with group `none`, platforms `-`, and these notes:

| Path | Note |
|---|---|
| `crates/client/tests/windows_agents_live.rs` | needs real agent API keys (#357) |
| `runtime/crates/runtime/tests/`: `integration_test.rs`, `agents_e2e_test.rs`, `parallel_sandboxes_test.rs` | old suites, to revive or delete (issue number from Task 6) |
| `desktop/src-tauri/tests/live_vm.rs` | bench against a sandbox someone already started |
| `sandbox/crates/sandbox/tests/measure_clone.rs` | a measurement, not a test |
| `crates/mcp-broker/tests/live_discovery.rs` | needs the public internet, no VM |

`windows_conformance_live.rs` is one test over all 40 scenarios, so it is listed once, under `sdk`.

- [ ] **Step 5: Run the tests and the check**

Run: `python3 -m unittest discover -s scripts/ci -p 'test_*.py' && python3 scripts/ci/check-live-suites.py`
Expected: 7 tests OK, exit 0, no problems (30 files listed; `tests/clone_worker.rs` is runtime, macos,linux).

- [ ] **Step 6: Commit** `ci: list every live suite and check the list is complete`

---

### Task 2: Shared Linux Rust setup

**Files:**
- Create: `.github/actions/rust-libkrun/action.yml`

**Interfaces:**
- Produces: `uses: ./.github/actions/rust-libkrun`, after a checkout with `submodules: recursive`. Input `save-cargo-cache` (`"true"` or `"false"`, default `"false"`). Exports `LIBCLANG_PATH` and `LIBKRUN_LIB_DIR`, and leaves `libkrun.a` in `LIBKRUN_LIB_DIR`.

- [ ] **Step 1: Write the composite action**

Steps in order, moved unchanged from the `rust` job in `ci.yml` unless noted:
1. `bash runtime/scripts/ci/install-deps-apt.sh`
2. `dtolnay/rust-toolchain@1.94.0` with `clippy`
3. Cargo cache with today's paths and key. `actions/cache@v6` when `save-cargo-cache` is `"true"`, otherwise `actions/cache/restore@v6` with the same key and restore keys.
4. "Resolve libclang for the libkrun build"
5. New: `actions/cache@v6`, `path: ~/.nanosandbox/lib/libkrun.a`, `key: libkrun-${{ runner.os }}-${{ runner.arch }}-${{ hashFiles('runtime/scripts/build-libkrun.sh') }}`, `id: libkrun`. No restore keys: a different pin must never match. `LIBKRUN_SHA` lives in that script, so the hash covers it.
6. `bash runtime/scripts/build-libkrun.sh`, only if `steps.libkrun.outputs.cache-hit != 'true'`
7. `echo "LIBKRUN_LIB_DIR=$HOME/.nanosandbox/lib" >> "$GITHUB_ENV"`

Every `run` step needs `shell: bash`.

- [ ] **Step 2: Check it parses**

Run: `ruby -ryaml -e 'p YAML.load_file(".github/actions/rust-libkrun/action.yml")["runs"]["using"]'`
Expected: `"composite"`. Its behavior is proven by the first run in Task 7.

- [ ] **Step 3: Commit** `ci: share the Linux Rust and libkrun setup`

---

### Task 3: Runtime and TUI groups

**Files:**
- Create: `.github/workflows/checks-runtime.yml`, `.github/workflows/checks-tui.yml`
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Consumes: the action from Task 2 and the check from Task 1.
- Produces: two workflows with `on: workflow_call` and no inputs. `ci.yml` jobs `runtime` and `tui`.

- [ ] **Step 1: Create `checks-runtime.yml`**

Top level: `env: CARGO_TERM_COLOR: always`, because a caller's `env` does not reach a called workflow. Jobs:
- Moved unchanged: `workspace-check`, `host-layer`, `exec-agent`, `docker-coverage`, `windows-host`.
- `live-suites` (new, `ubuntu-latest`, 5 minutes): the two commands of Task 1 Step 5.
- `rust`, named "Runtime crates", 45 minutes: checkout with submodules, the WebKitGTK step (`cargo check --workspace` includes `nanosb-desktop`), the Task 2 action with `save-cargo-cache: "true"`, then:

```
cargo check --workspace
cargo test -p gateway
cargo test -p sandbox --no-default-features --test no_vm
scripts/check-no-ffi.sh sandbox nanosb-host nanosb-commands nanosb-desktop nanosb-mcp-broker
cargo test -p runtime --lib
cargo test -p nanosb-protocol
cargo test -p nanosb-ext4 -p nanosb-platform
isolated HOME: cargo test -p nanosb-host -p sandbox
isolated HOME: cargo test -p nanosb-mcp-broker
isolated HOME: cargo clippy -p nanosb-mcp-broker --all-targets --no-deps -- -D warnings
```

Any other step of the old `rust` job not named here or in Tasks 3 and 4 also moves to this job. "Isolated HOME" is today's guard block, copied with its `$HOME/.nanosandbox` assertion and error text.

- [ ] **Step 2: Create `checks-tui.yml`**

One job `tui`, named "CLI and TUI", `ubuntu-latest`, 30 minutes: checkout with submodules, the Task 2 action with default input, then isolated HOME `cargo test -p nanosb-cli`.

- [ ] **Step 3: Call them from `ci.yml`**

Delete the moved jobs. Leave the desktop steps of `rust` for Task 4 by keeping them in a temporary `ci.yml` job `desktop-core`, written as Task 4 Step 1 describes. Add:

```yaml
  runtime:
    uses: ./.github/workflows/checks-runtime.yml
  tui:
    needs: runtime
    uses: ./.github/workflows/checks-tui.yml
```

- [ ] **Step 4: Lint**

Run: `actionlint .github/workflows/ci.yml .github/workflows/checks-runtime.yml .github/workflows/checks-tui.yml`
Expected: no output.

- [ ] **Step 5: Commit** `ci: runtime and TUI checks as their own groups`

---

### Task 4: Desktop group

**Files:**
- Create: `.github/workflows/checks-desktop.yml`
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Produces: `checks-desktop.yml` with `on: workflow_call` and no inputs. `ci.yml` job `desktop` with `needs: runtime`.

- [ ] **Step 1: Create `checks-desktop.yml`**

`env: CARGO_TERM_COLOR: always`. Jobs:
- Moved unchanged: `desktop-frontend`, `desktop-windows`, `desktop-installer` (its macOS leg stays on `macos-latest`).
- `desktop-core`, named "Desktop core (Linux)", `ubuntu-latest`, 30 minutes: checkout, the WebKitGTK step, `dtolnay/rust-toolchain@1.94.0`, cargo cache with key prefix `${{ runner.os }}-desktop-core-cargo-`, isolated HOME `cargo test -p nanosb-desktop`, then "Desktop IPC bindings are up to date". It links no libkrun, so it does not use the Task 2 action.

- [ ] **Step 2: Call it from `ci.yml`** in the same form as `tui`, and delete the moved jobs and the temporary `desktop-core`.

- [ ] **Step 3: Lint** both files with `actionlint`. Expected: no output.

- [ ] **Step 4: Commit** `ci: desktop checks as their own group`

---

### Task 5: SDK group, gates and the final result

**Files:**
- Rename: `.github/workflows/sdk-ci.yml` to `.github/workflows/checks-sdk.yml` (`git mv`)
- Modify: `.github/workflows/ci.yml`

**Interfaces:**
- Produces: `ci.yml` jobs `sdk` (`needs: runtime`) and `ci-ok`. `ci-ok` is the one check to require if branch protection is added later.

- [ ] **Step 1: Turn `sdk-ci.yml` into `checks-sdk.yml`**

Replace its triggers with `on: workflow_call`. Remove its `concurrency` block. Keep `permissions`. Move the `version-drift` job to `ci.yml` as a gate.

- [ ] **Step 2: Finish `ci.yml`**

- `on.pull_request` loses its `branches` filter, because `sdk-ci.yml` had none.
- `permissions: contents: read` at the top level.
- Concurrency, so a new commit replaces the pull request's older run and nothing else:

```yaml
concurrency:
  group: ci-${{ github.event.pull_request.number || github.run_id }}
  cancel-in-progress: true
```

- Jobs in this order: `docs`, `models`, `agent-image-deps`, `version-drift`, `runtime`, `tui`, `desktop`, `sdk`, `ci-ok`.
- `ci-ok`, named "All checks", `ubuntu-latest`, 5 minutes, `if: always()`, `needs` all eight others. It prints each job's result and fails unless every one is `success`:

```yaml
        env:
          RESULTS: ${{ toJSON(needs) }}
        run: |
          jq -r 'to_entries[] | "\(.value.result)\t\(.key)"' <<<"$RESULTS"
          jq -e 'all(.[]; .result == "success")' <<<"$RESULTS" >/dev/null \
            || { echo "::error::a check failed, was cancelled or was skipped"; exit 1; }
```

- [ ] **Step 3: Test the result logic locally**

Run the second `jq` with `{"a":{"result":"success"},"b":{"result":"skipped"}}`: expected exit 1. With both `success`: expected exit 0.

- [ ] **Step 4: Prove no check was lost**

Save this outside the repository as `steps.rb`. It prints every `run` and `uses` step, normalized:

```ruby
require "yaml"
ARGV.each { |f| YAML.load_file(f)["jobs"]&.each_value { |j| (j["steps"] || []).each { |s|
  (s["run"] || "uses #{s["uses"]}").each_line { |l| l = l.strip; puts l unless l.empty? || l.start_with?("#") } } } }
```

Run it on `origin/main`'s `ci.yml` and `sdk-ci.yml` (from `git show`), then on the new `ci.yml` and `checks-*.yml`, and compare with `sort -u` and `diff`.
Expected lines only on the old side:
- setup lines that moved into the Task 2 action and that no other job (such as `docker-coverage`) still runs itself; check each one against `action.yml`
- `cargo test -p nanosb-cli` and `cargo test -p sandbox -p gateway`, the unguarded duplicates
- `HOME="$test_home" cargo test -p nanosb-host -p sandbox -p nanosb-cli`, now split by group
- `sdk-ci.yml`'s and `ci.yml`'s own lines are otherwise all present

Any other missing line is a lost check: restore it. Paste the final diff into the pull request.

- [ ] **Step 5: Lint** all workflows this plan touches. Expected: no output.

- [ ] **Step 6: Commit** `ci: SDK checks behind the runtime group, one final result`

---

### Task 6: Documentation and the issue for the old suites

**Files:**
- Create: `docs/ci.md`
- Modify: `AGENTS.md`, `docs/desktop.md`, `registries/README.md`, `scripts/ci/live-suites.tsv`

- [ ] **Step 1: Open the issue** "Revive or delete the old runtime integration tests", covering the three files listed as `none` in Task 1, why they are not run, and `test_cursor_ssh_and_gateway` as the SSH-era example. Put its number in the three manifest notes.

- [ ] **Step 2: Write `docs/ci.md`**: the four groups and what each owns, the order diagram from the spec, which runners are used, when checks run, what `ci-ok` means, the manifest format, and how to add a live suite. State that the live layer is not built yet and link the spec.

- [ ] **Step 3: Update references**
- `AGENTS.md`: the `sdk-ci.yml` bullet under "SDK versioning & publishing", the CI job names in "Build, test, and lint", the desktop release row, the `models` sentence, and a new "Sources of truth" row for the CI layout and manifest.
- `docs/desktop.md`: the CI job references near lines 127, 137 and 367.
- `registries/README.md`: line 114, only if the sentence is no longer true.
- Leave historical epics and dated specs as they are.

- [ ] **Step 4: Check**

Run: `grep -rn "sdk-ci" AGENTS.md README.md docs/*.md sdk/README.md .github; bash scripts/check-docs.sh; python3 scripts/ci/check-live-suites.py`
Expected: no `sdk-ci.yml` left in those files, both checks pass.

- [ ] **Step 5: Commit** `docs: how the CI checks are organized`

---

### Task 7: Prove it on GitHub

- [ ] **Step 1: Push the branch and open the pull request to `main`.** Its own run uses the new files.

- [ ] **Step 2: Check the order and the result.** `tui`, `desktop` and `sdk` start only after every runtime job passed, and "All checks" is green. No job ran on `mac-mini-1` or another self-hosted runner.

- [ ] **Step 3: Check the libkrun cache.** In the TUI job's log the cache is restored and the build step is skipped. On the very first run it may have been built by the runtime job minutes earlier.

- [ ] **Step 4: Prove the gate.** On a throwaway branch `ci/gate-proof`, make the first step of `live-suites` run `exit 1`, push, and start `gh workflow run ci.yml --ref ci/gate-proof`.
Expected: `tui`, `desktop` and `sdk` skipped, "All checks" red. Link the run in the pull request, then delete the branch.

- [ ] **Step 5: Prove cancellation.** Push two commits to the pull request within a minute, for example the review fixes. Expected: the first run is cancelled, the second completes.

- [ ] **Step 6: Record the time** from push to "All checks", next to the old `CI` and `SDK CI` times from #434, in the pull request.
