# `nanosanbox-win` → `nanosandbox/windows/` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Bring the whole Windows repository into `nanosandbox` under `windows/`, so a Windows change is one PR, built, tested and released from one commit.

**Architecture:** Import with `git subtree` (history kept), fold the three crates into the root Cargo workspace, and turn the git `rev` pins into path dependencies. The Windows workflows move to the root `.github/`. The native deps zip keeps coming from the already pinned artifact until the first `windows-deps-v1` release replaces it. The old repository is archived last.

**Tech Stack:** Cargo workspace (Rust 1.101.0), git subtree, GitHub Actions, PowerShell, bash, Azure Windows 11 test VM.

**Spec:** [docs/plans/2026-12-22-windows-repo-migration.md](../../plans/2026-12-22-windows-repo-migration.md)

## Baseline

Checked on 2026-12-24 against the latest `main` of both repositories. Line numbers below refer to these commits.

| Repository | `main` | Notes |
|---|---|---|
| `nanosandbox` | `0fc14377` | `VERSION` 0.3.0, Rust 1.94.0, pin `878a3c42` in two manifests |
| `nanosanbox-win` | `1a79077` | no open PRs; contains the pin; `deps/` identical to the pin's |

Before starting a part, run `git fetch` and `git log --oneline 0fc14377..origin/main -- .github Cargo.toml rust-toolchain.toml scripts install-deps runtime/crates/runtime/Cargo.toml desktop/src-tauri/Cargo.toml`. If it lists commits, recheck that part's line references first.

## Global Constraints

- Rust toolchain is `1.101.0` everywhere; `nanosandbox-sdk` must still build on `1.94.0` (its README promises it).
- The import lands at `windows/`; files inside it keep their relative layout.
- The PR is merged with **"Create a merge commit"**, never squash or rebase. While it is open, update it by merging `main` into it; a rebase would flatten the subtree merge.
- `windows/crates/*` never depend on any other crate of this workspace.
- No `[workspace.lints]` in the root `Cargo.toml`. The Windows crates carry `rust-version`, `publish` and `[lints.rust]` themselves.
- No change to CLI, `sandbox.yml`, protocol, install layout or release asset names.
- `windows-vm.yml` never runs on `pull_request` (public repo, real Azure VM).
- Windows results count only from the Azure VM with `--as user`, or `windows-latest` where no microVM is needed.
- Every matrix row in the spec's §8 ends as PASS, OPEN or BLOCKED. Never "partial".
- Needs the user's explicit go-ahead each time: pushing, opening or merging a PR, pushing a tag, publishing a release, starting the Azure VM, adding secrets, archiving a repository, deleting a branch.

## Review Focus

1. **The PR gets squash-merged** → the history of `windows/` is gone. Expected: old commits are ancestors of `main`. Checked in Task 7, step 5.
2. **An installer or uninstaller resolves "latest" to a deps release.** `uninstall.sh` takes the newest tag of *any* kind today. Expected: only `v*` tags count. Tested in Task 2.
3. **A Windows checkout rewrites the `.patch` files (autocrlf)** and the patches stop applying. Expected: the nested `.gitattributes` still governs them. Checked in Task 3, step 6.
4. **A version bump leaves the Windows crates stale in `Cargo.lock`.** Expected: `set-version.sh` moves them too. Tested in Task 3.
5. **`sync-to-vm.sh` on a branch with a merge commit** sends broken patches (`git format-patch` skips merges, and the imported commits lack the `windows/` prefix). Expected: it uses the pushed commit or stops with a clear message. Tested in Task 6.

## One pull request

The whole migration is **one PR** (user decision, 2026-12-25): branch `feat/windows-monorepo-import`, opened as a draft, merged with a merge commit. Each part is its own commit or commits, in this order, so it can still be reviewed step by step:

| Part | Tasks | What |
|---|---|---|
| A | 1 | Rust 1.101.0 |
| A2 | — | libkrun fork at `e506c631` |
| B | 2 | only `v*` tags are product releases |
| C | 3–7 | import, workspace, workflows, release, docs, verification |
| F, G | 10, 11 | one copy of the overlay scripts; Windows docs in `docs/` |
| D | 8 | deps release `windows-deps-v1`, tagged on this branch, then the pin |

Part E (Task 9) closes the old repository. It can only follow the merge, and its commits are in that repository.

What one PR costs: a problem in any part holds back all of them, and a revert takes all of them back. The parts stay separate commits, so a single one can still be reverted.

A2 (user request, 2026-12-25) moves `LIBKRUN_SHA` to the fork's `e506c631` with the runtime changes it needs on Linux. How the fork, the Windows patches and upstream relate is in `runtime/scripts/patches/README.md`. #394 carries the same pin and runtime commits on an older base: whoever lands second drops them.

`nanosanbox-win` takes no merges from the import commit (Task 3) until it is archived. If it does, `git subtree pull --prefix=windows` brings them in before the merge.

---

### Task 1: One Rust toolchain (part A)

The rehearsal showed fmt, clippy (`-D warnings`, all targets) and both exec-agent cross-builds clean on 1.100.1 without code changes, and the same checks pass on 1.101.0. Part A uses 1.101.0 (user decision, 2026-12-25): on macOS arm64 the `rust-objcopy` of 1.100.1 cannot load `libLLVM.dylib`, so `strip = true` in the release profile only warns and strips nothing. The PR's CI proves the same on Linux, Windows and in the release jobs.

**Files:**
- Modify: `rust-toolchain.toml`
- Modify: `.github/workflows/{ci,release,release-windows,sdk-ci,sdk-release,sdk-smoke}.yml`
- Modify: `docs/desktop.md:214-217`, `docs/web-docs-pending/desktop/building.md:6,51`, `docs/live-verification-linux.md:71`, `AGENTS.md:167`, `sdk/rust/README.md:9`, `.claude/skills/windows-vm-testing/SKILL.md:20`
- Create (commit with this part): the spec and this plan

**Interfaces:**
- Produces: the root toolchain is `1.101.0`, and no workflow sets `RUSTUP_TOOLCHAIN` to a different version.

- [ ] **Step 1: Set `channel = "1.101.0"` in `rust-toolchain.toml`.** Keep `components`. Do not add `targets`: jobs that cross-build already name theirs.
- [ ] **Step 2: Replace every `dtolnay/rust-toolchain@1.94.0` with `@1.101.0`.** In `release.yml` set the workflow-level `RUSTUP_TOOLCHAIN` to `"1.101.0"`. Remove the job-level `RUSTUP_TOOLCHAIN: "1.100.1"` overrides and their "needs 1.100" comments from `ci.yml` (`windows-host`, `desktop-windows`), `release-windows.yml` (`build`), `release.yml` (`build-desktop-windows`) and `sdk-ci.yml` (two jobs).
- [ ] **Step 3: Pin the SDK's minimum version.** In `sdk-ci.yml`, job `rust`, add a last step:

```yaml
      - name: Rust SDK still builds on its documented minimum (1.94)
        run: |
          rustup toolchain install 1.94.0 --profile minimal
          cargo +1.94.0 check -p nanosandbox-sdk
```

  In `sdk/rust/README.md:9` drop "(the release toolchain)"; "1.94 or newer" stays.
- [ ] **Step 4: Check that nothing was missed.**

Run: `git grep -nE "1\.94" -- .github rust-toolchain.toml docs/desktop.md docs/web-docs-pending AGENTS.md .claude`
Expected: only the new step in `sdk-ci.yml`.

- [ ] **Step 5: Run the local checks** (use rustup's 1.101.0; a Homebrew `cargo` first on `PATH` ignores `rust-toolchain.toml`).

Run: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p nanosb-cli`, `cargo test -p sandbox -p gateway`, `cargo test -p runtime --lib`
Expected: all exit 0.

- [ ] **Step 6: Commit** as `chore(toolchain): Rust 1.101.0 for the whole workspace`.
- [ ] **Step 7: After the push, prove CI and the release build.** PR checks green (CI, SDK CI, E2E). Then `gh workflow run release.yml --ref chore/rust-1.101 -f dry_run=true`: every build job green, nothing published (the publish jobs need a `v*` tag and `dry_run` off). Note: on `main` the macOS jobs were cancelled before they started (0 steps) on 2026-12-24. If they are again, that is a runner/billing blocker for the user, not a PASS.

---

### Task 2: Only `v*` tags are product releases (part B)

Five scripts skip `sdk-*` tags by name. Turn each into "accept only `v` followed by a digit", so `windows-deps-v*` and the existing `desktop-stable` can never be picked.

**Files:**
- Modify: `scripts/install.sh:79-106`, `scripts/uninstall.sh:112-123`, `install-deps/install.sh:120-135`, `scripts/desktop/install-desktop.sh:119-147`, `scripts/desktop/install-desktop.ps1:93-100`, `.github/workflows/sdk-smoke.yml`
- Test: `test/test_desktop_installer.sh:200-201`, `test/desktop-installer.Tests.ps1:65-70`, create `test/test_release_tag_filter.sh`

**Interfaces:**
- Produces: tag rule `^v[0-9]`. The function names (`resolve_latest_tag`, `resolve_deps_version`, `Select-ProductTag`) stay as they are.

- [ ] **Step 1: Write the failing tests.**

  `test/desktop-installer.Tests.ps1`:

```powershell
  It 'skips windows-deps and desktop-stable tags' {
    Select-ProductTag @('windows-deps-v1', 'desktop-stable', 'v0.4.0') | Should -Be 'v0.4.0'
  }
```

  `test/test_release_tag_filter.sh`: put a stub `curl` first on `PATH` that answers `*/releases/latest` with `"tag_name": "windows-deps-v1"` and `*/releases*` with, in this order and one per line, `windows-deps-v1`, `desktop-stable`, `sdk-v9.9.9`, `v0.7.1`. Extract each resolver function from its script with `sed -n '/^NAME() {/,/^}/p'`, `eval` it with `RELEASE_REPO` set, and assert:

```bash
[ "$(resolve_latest_tag)" = v0.7.1 ]      # scripts/install.sh, scripts/desktop/install-desktop.sh
[ "$(resolve_deps_version)" = v0.7.1 ]    # scripts/uninstall.sh
```

  `install-deps/install.sh` resolves inside a larger function: run the script itself with the stub `curl` and assert that the first asset URL it requests contains `/v0.7.1/`. The stub logs URLs, as in `test/test_desktop_installer.sh`.

- [ ] **Step 2: Run them.** `bash test/test_release_tag_filter.sh`. Expected: FAIL, resolved `windows-deps-v1`.
- [ ] **Step 3: Implement.** Shell: `[[ "$tag" =~ ^v[0-9] ]]` for the `/latest` answer and `grep -E '^v[0-9]'` in the lists. PowerShell: `$t -match '^v[0-9]'`. Update the comments that say "sdk-* skipped".
- [ ] **Step 4: Guard the SDK smoke run.** In `sdk-smoke.yml`, job `smoke`: `if: github.event_name == 'workflow_dispatch' || startsWith(github.event.release.tag_name, 'sdk-v')`.
- [ ] **Step 5: Run the new test and `bash test/test_desktop_installer.sh`.** Expected: PASS. Add `bash test/test_release_tag_filter.sh` to `ci.yml` next to `test/test_install_replace.sh` (line 493).
- [ ] **Step 6: Commit** as `fix(install): only v* tags are product releases`.

---

### Task 3: Import and fold the workspace (part C, part 1)

**Files:**
- Create: `windows/**` (subtree)
- Delete: `windows/Cargo.toml`, `windows/Cargo.lock`, `windows/rust-toolchain.toml`, `windows/.cargo/config.toml`
- Modify: `Cargo.toml`, `Cargo.lock`, `runtime/crates/runtime/Cargo.toml:69-74`, `desktop/src-tauri/Cargo.toml:79-83`, `windows/crates/*/Cargo.toml`, `scripts/set-version.sh:84`, `scripts/set-sdk-version.sh:40-44`, `.cargo/config.toml:27`
- Test: `scripts/test-set-version.sh`, `scripts/test-set-sdk-version.sh` (they already read the members from the manifests; no edits)

**Interfaces:**
- Produces: workspace members `nanosb-win-vmm`, `nanosb-win-net`, `nanosb-win-setup` at the workspace version; `cargo -p nanosb-win-*` works from the root.

- [ ] **Step 1: Import**, on the migration branch:

```bash
git fetch https://github.com/nanosandboxai/nanosanbox-win main
git rev-parse FETCH_HEAD        # expected 1a79077… or newer; write it into the PR description
git subtree add --prefix=windows https://github.com/nanosandboxai/nanosanbox-win main
```

- [ ] **Step 2: Check that the deps sources match the pinned artifact.** The release keeps using the zip that run 51438196848 built from rev `878a3c42`.

Run: `[ "$(git rev-parse 878a3c42:deps)" = "$(git rev-parse HEAD:windows/deps)" ] && echo SAME`
Expected: `SAME`. If not, the Windows repo's `deps/` moved after the pin: take the newer run's ID, SHA-256 and expiry into `release-windows.yml` in Task 5.

- [ ] **Step 3: Fold the manifests.**
  - Delete the four nested files listed above. The root `.cargo/config.toml` already has the same `+crt-static` block; reword its comment to `windows/deps/check-pe-imports.ps1`.
  - Root `Cargo.toml` `members`: add the three `windows/crates/*` paths under the comment `# Windows backend (WHP microVM, gvproxy sidecar, setup checks).`
  - In each `windows/crates/*/Cargo.toml`: `rust-version = "1.100"`, `publish = false`, and `[lints.rust] unsafe_op_in_unsafe_fn = "deny"` in place of the three `workspace = true` forms. `version`, `edition`, `license` and `repository` stay inherited.
  - `runtime/crates/runtime/Cargo.toml`: three `path = "../../../windows/crates/<name>"`. `desktop/src-tauri/Cargo.toml`: `nanosb-win-setup = { path = "../../windows/crates/nanosb-win-setup" }`. Drop "pinned by commit" and "Same pin as the runtime's" from the comments.
  - `cargo metadata --format-version 1 >/dev/null` updates the lockfile.

- [ ] **Step 4: Run the version tests to see them fail.**

Run: `bash scripts/test-set-version.sh; bash scripts/test-set-sdk-version.sh`
Expected: `FAIL: Cargo.lock nanosb-win-vmm is 9.9.9`, and the same for `-net` and `-setup`.

- [ ] **Step 5: Add the three crates** to `LOCK_MEMBERS` (`set-version.sh`) and `CARGO_PACKAGES` (`set-sdk-version.sh`). Rerun both tests. Expected: PASS. `scripts/set-sdk-version.sh --check` exits 0.
- [ ] **Step 6: Check the result.**

```bash
! grep -q nanosanbox-win Cargo.lock && echo NO_GIT_PIN
git diff --stat main -- Cargo.lock          # about 13 lines
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test -p nanosb-win-vmm -p nanosb-win-net -p nanosb-win-setup
git check-attr text -- "$(git ls-files 'windows/deps/libkrun-patches/0001*')"   # text: unset
```

Expected: all pass. In the rehearsal, 50 tests passed on macOS.

- [ ] **Step 7: Commit** as `build(windows): the Windows crates join the workspace`.

---

### Task 4: Windows workflows at the root (part C, part 2)

**Files:**
- Modify: `.github/workflows/ci.yml` (`windows-host`, `host-layer`)
- Create: `scripts/check-win-layering.sh`, `.github/workflows/windows-deps.yml`, `.github/workflows/windows-vm.yml`
- Delete: `windows/.github/`

**Interfaces:**
- Produces: `scripts/check-win-layering.sh [crate...]` (default: the three Windows crates; exit 1 on a workspace dependency outside `windows/crates/`); the artifact `deps-windows-amd64` and the tag pattern `windows-deps-v*`, used by Task 8.

- [ ] **Step 1: Write the layering check.** For each crate, run `cargo tree -p "$c" -e normal --target x86_64-pc-windows-msvc --prefix none`. A line with a local path, `(/…)`, that is not under `$ROOT/windows/crates/` is an error that names the crate and the dependency. A `cargo tree` failure is also an error. Follow the style of `scripts/check-no-ffi.sh`.
- [ ] **Step 2: Test both ways.**

Run: `scripts/check-win-layering.sh`. Expected: exit 0, three `ok:` lines.
Run: `scripts/check-win-layering.sh nanosb-host`. Expected: exit 1.

- [ ] **Step 3: Wire CI.** `host-layer`: run the check, then assert that the `nanosb-host` call fails (same pattern as the docs gate's negative fixture). `windows-host`: add `-p nanosb-win-vmm -p nanosb-win-net -p nanosb-win-setup` to "Test host-side crates" and, with `--all-targets`, to the clippy step. Reword the job comment that names `nanosanbox-win`.
- [ ] **Step 4: Create `windows-deps.yml`** from `windows/.github/workflows/release-deps.yml`, with these changes:
  - tag `windows-deps-v*`; `pull_request` paths `windows/deps/**` and `.github/workflows/windows-deps.yml`; `workflow_dispatch`;
  - `defaults.run.working-directory: windows`, so the `run` steps stay as they are. Action paths ignore that default, so they become `windows/out/`, `windows/in`, `windows/dist/`;
  - the publish step's condition is `startsWith(github.ref, 'refs/tags/windows-deps-v')`, and `gh release create` gets `--prerelease --latest=false`.
- [ ] **Step 5: Create `windows-vm.yml`** from the old one:
  - input `ref` (default `main`) replaces `nanosandbox_ref`; a single checkout with `ref` and `fetch-depth: 0`; no second checkout;
  - script paths `windows/scripts/vm/*`; the sync step runs `SRC="$PWD" BASE="$(git rev-parse HEAD)" windows/scripts/vm/sync-to-vm.sh`;
  - default cargo arguments: the old list plus `-p nanosb-win-vmm -p nanosb-win-net -p nanosb-win-setup`;
  - job `environment: windows-vm`; triggers `schedule` and `workflow_dispatch` only;
  - `if: github.event_name == 'workflow_dispatch' || vars.WINDOWS_VM_ENABLED == 'true'`, so the nightly run does not fail every day until the user has added the secrets.
- [ ] **Step 6: Delete `windows/.github/`** and lint: `actionlint .github/workflows/{ci,windows-deps,windows-vm}.yml`. Expected: no findings on the changed lines.
- [ ] **Step 7: Commit** as `ci(windows): Windows crates, deps build and VM tests run from this repository`.

---

### Task 5: Release Windows from one checkout (part C, part 3)

**Files:**
- Modify: `.github/workflows/release-windows.yml`, `.github/workflows/release.yml:1247`, `scripts/release/windows/package.ps1:11,49` (comments)

**Interfaces:**
- Consumes: `nanosb-win-setup` as a workspace member (Task 3).
- Produces: `WIN_DEPS_RELEASE`, `WIN_DEPS_RUN_ID` and `WIN_DEPS_SHA256` stay the only deps pins. Task 8 changes their values.

- [ ] **Step 1: Edit `release-windows.yml`.**
  - Remove the `Checkout nanosanbox-win` step, the `$toml`/`$revs` lines and the `win_rev` output. Rename the step to `Resolve version`.
  - Setup build: `cargo build --release -p nanosb-win-setup`.
  - Package arguments: `-Setup target/release/nanosb-win-setup.exe -InstallerDir windows/install -PeCheck windows/deps/check-pe-imports.ps1`.
  - Rename `WIN_REPO` to `WIN_DEPS_REPO` (still `nanosandboxai/nanosanbox-win`; only the deps zip comes from there now).
  - `pull_request.paths`: add `windows/install/**`, `windows/crates/nanosb-win-setup/**`, `windows/deps/check-pe-imports.ps1`.
  - Rewrite the "Pins" header comment to match.
- [ ] **Step 2: Check.** `actionlint .github/workflows/release-windows.yml` is clean, and `git grep -nE "_win/|win_rev" .github` prints nothing.
- [ ] **Step 3: Commit** as `ci(release): Windows assets build from this repository's windows/`.
- [ ] **Step 4: After the push,** the PR run of "Release (Windows)" is green, including "Install test (windows-amd64)". Compare the zip's file list with one from the last `main` run: same names.

---

### Task 6: VM scripts, skills and docs (part C, part 4)

**Files:**
- Modify: `windows/scripts/vm/{_common.sh,sync-to-vm.sh}`, `windows/scripts/vm/sdk-examples/README.txt:38`
- Delete: `windows/scripts/vm/sync-win-repo.sh`, `windows/.claude/`
- Create: `test/test_sync_to_vm_base.sh`
- Modify: `.claude/skills/windows-vm-testing/SKILL.md`, `.claude/skills/windows-porting-rules/SKILL.md`, `AGENTS.md`, `windows/AGENTS.md`, `windows/docs/roadmap.md`, `docs/windows.md:395-425`, `docs/epics/epic-windows-support.md:1-15`, `docs/live-verification-windows.md:466`, `README.md`

**Interfaces:**
- Produces: `resolve_base <repo-dir>` in `windows/scripts/vm/_common.sh`: prints the base commit, or returns 1 with a message on stderr.

- [ ] **Step 1: Write the failing test** `test/test_sync_to_vm_base.sh`. It builds a temporary origin and clone and asserts:

```bash
# HEAD is on a remote branch  -> HEAD itself, nothing to patch
[ "$(resolve_base "$clone")" = "$(git -C "$clone" rev-parse HEAD)" ]
# local linear commits        -> merge-base with origin/main
[ "$(resolve_base "$clone")" = "$(git -C "$clone" merge-base HEAD origin/main)" ]
# local merge commit, not pushed -> refuses and says what to do
! resolve_base "$clone" 2>err && grep -q "push the branch" err
```

Run it. Expected: FAIL, `resolve_base: command not found`.

- [ ] **Step 2: Implement `resolve_base`**: if `git branch -r --contains HEAD` prints anything → HEAD. Otherwise take the merge-base with `origin/main`; if `git rev-list --merges <base>..HEAD` is not empty → the error. In `sync-to-vm.sh`: `SRC` defaults to `git -C "$(dirname "$0")" rev-parse --show-toplevel`, `BASE=${BASE:-$(resolve_base "$SRC")}`, and `BRANCH` falls back to `sync` on a detached HEAD, where `--abbrev-ref` prints `HEAD`. Rerun the test. Expected: PASS. Add it to `ci.yml` next to the other script tests.
- [ ] **Step 3: One copy of each skill.** Update the root skills to `windows/scripts/vm`, add the `vm-put.sh` bullet that only the Windows copy has, state the 1.101.0 toolchain, and replace the "never depends on the nanosandbox workspace" text with `scripts/check-win-layering.sh`. Delete `windows/.claude/` and `sync-win-repo.sh`.
- [ ] **Step 4: AGENTS and docs.**
  - Root `AGENTS.md`: a `windows/` row in the layout table; the crate tests and `scripts/check-win-layering.sh` in "Build, test, and lint"; in the libkrun section `windows/deps/build-libkrun.ps1` instead of the other repo, and the `rev` half of rule 4 removed (the `LIBKRUN_SHA` half stays). Leave the "must be copied there" note on the overlay scripts, now with the path `windows/deps/libkrunfw/`, until Task 10.
  - `windows/AGENTS.md`: keep only what is specific to Windows. The definition of done and commit rules live in the root file.
  - `docs/windows.md` "Release pins": the crates and installer come from this commit; the deps zip is the only pin; fix its expiry date from 2027-03-16 to **2027-03-23**.
  - The remaining listed files: replace the repo name and paths. Links to `nanosanbox-win` *issues* stay; they are history.
- [ ] **Step 5: Check.** `bash scripts/check-docs.sh` passes. `git grep -nI nanosanbox-win -- ':!windows/docs' ':!docs/superpowers' ':!docs/plans'` lists only issue links, `WIN_DEPS_REPO`, and dated verification reports.
- [ ] **Step 6: Web docs.** `gh search code --owner nanosandboxai --repo nanosandboxai/nanosandboxai.github.io nanosanbox-win`. Expected: no hits; otherwise open the matching web-docs PR.
- [ ] **Step 7: Commit** as `docs(windows): VM scripts, skills and docs point at windows/`.

---

### Task 7: Verify and land the import (part C)

- [ ] **Step 1: Announce the freeze** on `nanosanbox-win`, push, open the PR. Description: `Imported-from: nanosandboxai/nanosanbox-win@<sha>` and, in bold, "merge with a merge commit, do not squash".
- [ ] **Step 2: CI green**, including `windows-deps.yml` (its paths match in this PR). Compare the `SHA256SUMS` inside its zip with the pinned zip's and record any difference.
- [ ] **Step 3: Azure VM as the normal user** (ask before starting it; follow the `windows-vm-testing` skill). Sync the pushed branch, then run: `cargo test -p nanosb-win-vmm` including `tests/live.rs`, `cargo test -p nanosb-win-net -p nanosb-win-setup`, `cargo test -p runtime --lib`, and `crates/client/tests/windows_*_live.rs`. `live.rs` runs only when built with `NANOSB_LIVE_VM=1` and needs `NANOSB_DEPS_DIR` and `NANOSB_ROOT_IMAGE`; a run that reports its tests as ignored is not a PASS. The `crates/client` tests name their own variables in their headers. Expected: PASS. Deallocate the VM afterwards.
- [ ] **Step 4: Warn the open PRs.** #394 and #411 already conflict with `main` today and do not edit the pins themselves. #394 also edits `Cargo.toml`, `Cargo.lock` and `release-windows.yml`; both edit `ci.yml` and `AGENTS.md`. Comment on each, once the user agrees: when merging `main`, keep the `windows/` path dependencies, use Rust 1.101.0 in any workflow the PR adds, and regenerate `Cargo.lock`. If the user wants either of them in first, merge `main` into the branch afterwards and recheck the baseline.
- [ ] **Step 5: Merge with a merge commit** (user go-ahead), then check:

```bash
git fetch origin
git merge-base --is-ancestor 878a3c42 origin/main && echo HISTORY_KEPT
```

Expected: `HISTORY_KEPT`. If it is missing, the PR was squashed: revert it and merge again.

**Rollback:** `git revert -m 1 <merge commit>`. The old repository still serves rev `878a3c42`, so the previous build works again.

---

### Task 8: First deps release from this repository (part D)

**Deadline: before 2027-03-23**, when the pinned artifact expires and `release-windows.yml` stops working.

**Files:**
- Modify: `.github/workflows/release-windows.yml` (env and two download steps), `windows/deps/package-deps.ps1:80`, `windows/deps/README.md:273`, `docs/windows.md` "Release pins"

- [ ] **Step 1:** Replace `release-deps.yml` with `windows-deps.yml` in the `package-deps.ps1` release note and the README. Commit that first, so the release notes are right.
- [ ] **Step 2: Tag** (user go-ahead): `git tag windows-deps-v1 HEAD && git push origin windows-deps-v1`, on the pushed branch. The merge commit keeps the tagged commit in `main`'s history.
- [ ] **Step 3: Check the release.** It is a prerelease, and `gh api repos/nanosandboxai/nanosandbox/releases/latest --jq .tag_name` still prints a `v*` tag. The zip matches its `.sha256`, and the kernel source tarball is attached (GPL).
- [ ] **Step 4: Switch the pin.** `WIN_DEPS_REPO: nanosandboxai/nanosandbox`, `WIN_DEPS_RELEASE: windows-deps-v1`, `WIN_DEPS_SHA256` from the published `.sha256`. Remove `WIN_DEPS_RUN_ID`, the artifact download step and `permissions.actions: read`. In `release.yml:1247` remove the permission that only served that download.
- [ ] **Step 5: Verify.** The "Release (Windows)" PR run is green. If any binary's hash differs from the old zip's, repeat Task 7, step 3 with the new zip.
- [ ] **Step 6: Commit** as `ci(release): Windows deps come from the windows-deps-v1 release`.

---

### Task 9: Close the old repository (part E and user actions)

- [ ] **Step 1 (user): Azure access.** Create the environment `windows-vm` in `nanosandbox`; add an Entra federated credential for the subject `repo:nanosandboxai/nanosandbox:environment:windows-vm`; add the environment secrets `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`; then set the repository variable `WINDOWS_VM_ENABLED=true`. Until then spec row 10 is **BLOCKED**.
- [ ] **Step 2:** `gh workflow run windows-vm.yml -R nanosandboxai/nanosandbox`. Expected: green, and the VM is deallocated afterwards.
- [ ] **Step 3: PR in `nanosanbox-win`:** a `README.md` saying "Moved to nanosandboxai/nanosandbox, folder `windows/`" with the import commit, the same line at the top of `AGENTS.md`, and `.github/workflows/windows-vm.yml` deleted (it has failed every night).
- [ ] **Step 4: Check for unmerged work** before archiving: `claude/deps-pins-p0` (1 commit, conflicts with the Windows repo's `main` in 3 files) and `fix/virtiofs-default-owner` (landed in rewritten form as PR #38; confirm with the user). Work that should continue moves over with:

```bash
git -C <nanosanbox-win> format-patch origin/main..<branch> -o <empty dir>
git am -3 --directory=windows <empty dir>/*.patch
```

- [ ] **Step 5: Archive** (user go-ahead): `gh repo archive nanosandboxai/nanosanbox-win`. Keep it public and do not delete it: older `nanosandbox` commits build from its revs, and #385 links to its issues.
- [ ] **Step 6:** Update #385: the toolchain item is done, the "Publish the deps zip" part is done, and the VM job points to its new home.

---

### Task 10: One copy of the netfilter overlay scripts (part F)

**Files:**
- Delete: `windows/deps/libkrunfw/{enable-docker-netfilter.py,check-docker-netfilter-config.py,write-netfilter-marker.sh}`
- Modify: `windows/deps/libkrunfw/{build-dll.sh,build-in-guest.sh}`, `windows/deps/build-libkrunfw.ps1:75`, `.github/workflows/windows-deps.yml`, `windows/deps/README.md`, `AGENTS.md`

- [ ] **Step 1:** Confirm that the three files are still identical to `runtime/scripts/ci/`: `cmp` each pair, expected no output.
- [ ] **Step 2:** `build-dll.sh` reads them from the directory in `NETFILTER_SCRIPTS`, defaulting to its own directory. The workflow mounts `runtime/scripts/ci` read-only into the container and sets the variable. `build-libkrunfw.ps1` copies them from `..\..\runtime\scripts\ci` into the guest's input directory. Add `runtime/scripts/ci/*netfilter*` to the workflow's `pull_request.paths`.
- [ ] **Step 3:** Delete the copies and the "must be copied there" rule in `AGENTS.md`.
- [ ] **Step 4:** `windows-deps.yml` on the PR: `libkrunfw.dll` and `libkrunfw.docker-netfilter` have the same SHA-256 as in the pinned deps zip.
- [ ] **Step 5: Commit** as `build(windows): the netfilter overlay has one source`.

---

### Task 11: Windows docs in the main docs tree (part G)

- [ ] **Step 1:** `git mv windows/docs docs/windows` and fix relative links. `docs/windows.md` stays the user guide and links to the folder. Mark `roadmap.md` and the epics as **historical**: they describe the two-repo split.
- [ ] **Step 2:** `bash scripts/check-docs.sh`. Expected: PASS. The gate now covers these files too, so fix every command or link it reports.
- [ ] **Step 3: Commit** as `docs(windows): design and roadmap move to docs/windows`.

---

## After the plan

- `windows/spike/` stays: `build-libkrunfw.ps1` still boots its `boot.exe`. Removing it needs `nanosb-vm` as the runner first, which is separate work.
- Stale branches and worktrees (`feat/windows-*`, `worktree-agent-a01dd3abf0de19acb`, whose commits are already on `main`) are deleted only after the user confirms each one.
- The macOS/Linux move to libkrun 2.0 (#321) is separate work.
