# `nanosanbox-win` → `nanosandbox/windows/` Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Everything of `nanosanbox-win` lives in `nanosandbox`, built, tested and released from one commit, and the old repository can be deleted.

**Architecture:** `git subtree` brings the code and its history to `windows/`. The three crates join the root workspace, workflows move to the root `.github/`, and duplicates go. The native deps zip becomes a release of `nanosandbox`. The old repository is archived after the merge and deleted when nothing supported needs it.

**Tech Stack:** Cargo workspace (Rust 1.101.0), git subtree, GitHub Actions, PowerShell, bash, Azure Windows 11 test VM.

**Spec:** [docs/plans/2026-12-22-windows-repo-migration.md](../../plans/2026-12-22-windows-repo-migration.md)

## Baseline (2026-12-28)

`nanosandbox` `main` `67a05382`, `nanosanbox-win` `main` `19b76a4`, pin `f0187c2c`. Before starting a task, `git fetch` and look at `git log --oneline 67a05382..origin/main -- .github Cargo.toml scripts install-deps runtime/crates/runtime/Cargo.toml desktop/src-tauri/Cargo.toml`; recheck what the task names if it lists commits.

## Global Constraints

- Rust is `1.101.0` everywhere; `nanosandbox-sdk` must still build on `1.94.0`.
- One PR (#436, branch `feat/windows-monorepo-import`), merged with **"Create a merge commit"**. Never squash, never rebase the branch: old versions build from the imported commits after the deletion.
- Files keep their relative layout inside `windows/`, except where a task moves them.
- `windows/crates/*` depend on no other crate of the workspace.
- No `[workspace.lints]` in the root `Cargo.toml`.
- No change to CLI, `sandbox.yml`, protocol, install layout or release file names.
- `windows-vm.yml` never runs on `pull_request`.
- No `.env` in the repository root: `nanosb` loads it into sandboxes started there.
- Windows results count only from the Azure VM with `--as user`, or from `windows-latest` where no microVM is needed.
- Ask the user each time before: merging, pushing a tag, publishing a release, starting the Azure VM, adding secrets, archiving or deleting a repository, deleting a branch or worktree, commenting on other PRs.

## Review Focus

1. **Squash merge** → old versions can never be built again. Checked in Task 9, step 5.
2. **An installer takes a `windows-deps-*` release for a product release.** Tested in Task 2.
3. **A Windows checkout rewrites `.patch` files** and they stop applying. Checked in Task 3, step 6.
4. **A version bump forgets the Windows crates in `Cargo.lock`.** Tested in Task 3.
5. **`sync-to-vm.sh` on a branch with merge commits** sends broken patches. Tested in Task 6.

## Status

| Task | What | State |
|---|---|---|
| 1 | Rust 1.101.0 | done; CI open |
| — | libkrun update | done, on `main` without this PR |
| 2 | Only `v*` tags are product releases | done; the Pester test runs in CI |
| 3 | Import (`19b76a4`), workspace | done |
| 4 | Workflows | done; CI open |
| 5 | Windows release from one checkout | done; CI open |
| 6 | VM scripts, skills, agent rules, docs | done |
| 7 | One copy of scripts and docs; the old repository's history | done; `libkrunfw.dll` hash to compare in CI |
| 8 | Deps release `windows-deps-v1` | open |
| 9 | Verify and merge | open; after the `v0.4.0` tag |
| 10 | Archive, then delete | open |

---

### Task 1: Finish the toolchain

**Files:** Modify `crates/host/src/clone_ops.rs:945`, `.github/workflows/deps-build.yml:261`, `.github/workflows/e2e.yml:94`

- [ ] **Step 1:** In `clone_ops.rs:945` write `.and_then(real)` instead of `.and_then(&real)`. The closure captures nothing, so it is `Copy` and its later uses still compile. It was the only finding in the whole workspace on macOS; Linux and Windows show in CI.
- [ ] **Step 2:** `dtolnay/rust-toolchain@stable` → `@1.101.0` in both workflows.
- [ ] **Step 3:** Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test -p nanosb-host`. Expected: all exit 0.
- [ ] **Step 4:** Commit as `fix(host): clippy on Rust 1.101`, and the workflows as `ci: one pinned Rust toolchain`.

---

### Task 2: Only `v*` tags are product releases

The installers skip `sdk-*` by name. They must accept only `v` and a digit, so `windows-deps-v1` can never be picked.

**Files:**
- Modify: `scripts/install.sh`, `scripts/uninstall.sh`, `install-deps/install.sh`, `scripts/desktop/install-desktop.sh`, `scripts/desktop/install-desktop.ps1` (`Select-ProductTag`), `.github/workflows/sdk-smoke.yml`
- Test: `test/desktop-installer.Tests.ps1`, `test/test_desktop_installer.sh`, create `test/test_release_tag_filter.sh`

**Interfaces:** Produces the tag rule `^v[0-9]`. Function names stay.

- [ ] **Step 1: Failing tests.** Pester:

```powershell
  It 'skips windows-deps and desktop-stable tags' {
    Select-ProductTag @('windows-deps-v1', 'desktop-stable', 'v0.4.0') | Should -Be 'v0.4.0'
  }
```

  `test/test_release_tag_filter.sh`: a stub `curl` first on `PATH` answers `*/releases/latest` with `windows-deps-v1`, and `*/releases*` with `windows-deps-v1`, `desktop-stable`, `sdk-v9.9.9`, `v0.7.1` in this order. Extract each resolver function with `sed -n '/^NAME() {/,/^}/p'`, `eval` it, and assert `v0.7.1` for `resolve_latest_tag` (`install.sh`, `install-desktop.sh`) and `resolve_deps_version` (`uninstall.sh`). Run `install-deps/install.sh` whole and assert that the first file URL it asks for contains `/v0.7.1/`.
- [ ] **Step 2:** `bash test/test_release_tag_filter.sh`. Expected: FAIL, `windows-deps-v1` chosen.
- [ ] **Step 3:** Shell: `[[ "$tag" =~ ^v[0-9] ]]` and `grep -E '^v[0-9]'`. PowerShell: `$t -match '^v[0-9]'`. Update the comments.
- [ ] **Step 4:** `sdk-smoke.yml`, job `smoke`: `if: github.event_name == 'workflow_dispatch' || startsWith(github.event.release.tag_name, 'sdk-v')`.
- [ ] **Step 5:** Add the new test to the script tests in `checks-runtime.yml` (job `docker-coverage`). Run it, `test/test_desktop_installer.sh` and `test/test_installer.sh`. Expected: PASS.
- [ ] **Step 6:** Commit as `fix(install): only v* tags are product releases`.

---

### Task 3: Import and fold the workspace

**Files:**
- Create: `windows/**`
- Delete: `windows/{Cargo.toml,Cargo.lock,rust-toolchain.toml,.cargo/config.toml}`
- Modify: `Cargo.toml`, `Cargo.lock`, `runtime/crates/runtime/Cargo.toml`, `desktop/src-tauri/Cargo.toml`, `windows/crates/*/Cargo.toml`, `scripts/set-version.sh` (`LOCK_MEMBERS`), `scripts/set-sdk-version.sh` (`CARGO_PACKAGES`), `scripts/ci/live-suites.tsv`, `.cargo/config.toml` (comment)

**Interfaces:** Produces workspace members `nanosb-win-vmm`, `nanosb-win-net`, `nanosb-win-setup`.

- [ ] **Step 1:** Tell the user that `nanosanbox-win` takes no merges from now on. Then:

```bash
git fetch https://github.com/nanosandboxai/nanosanbox-win main && git rev-parse FETCH_HEAD
git subtree add --prefix=windows https://github.com/nanosandboxai/nanosanbox-win main
```

  Write the printed commit into the PR description as `Imported-from:`.
- [ ] **Step 2:** `[ "$(git rev-parse 'FETCH_HEAD:deps')" = "$(git rev-parse HEAD:windows/deps)" ]`, and compare it with `<pin>:deps`, the pin being the `rev` in `runtime/crates/runtime/Cargo.toml`. Different: the pinned zip is older than the sources; Task 8 settles it, so note it in the ledger.
- [ ] **Step 3: Fold the manifests.**
  - Delete the four files. Root `members`: the three paths under `# Windows backend (WHP microVM, gvproxy sidecar, setup checks).`
  - Each Windows crate: `rust-version = "1.100"`, `publish = false`, `[lints.rust] unsafe_op_in_unsafe_fn = "deny"` instead of the `workspace = true` forms.
  - `runtime/crates/runtime/Cargo.toml`: `path = "../../../windows/crates/<name>"` (three). `desktop/src-tauri/Cargo.toml`: `path = "../../windows/crates/nanosb-win-setup"`. Remove the comments about pins.
  - `cargo metadata --format-version 1 >/dev/null` updates the lockfile.
- [ ] **Step 4:** See these fail, each naming the Windows crates or `live.rs`: `bash scripts/test-set-version.sh`, `bash scripts/test-set-sdk-version.sh`, `python3 scripts/ci/check-live-suites.py`.
- [ ] **Step 5:** Add the crates to both lists, and to `live-suites.tsv`, tab-separated: `windows/crates/nanosb-win-vmm/tests/live.rs`, `runtime`, `windows`, `built with NANOSB_LIVE_VM=1; needs NANOSB_DEPS_DIR and NANOSB_ROOT_IMAGE`. Rerun. Expected: PASS.
- [ ] **Step 6: Check.**

```bash
! grep -q nanosanbox-win Cargo.lock && echo NO_GIT_PIN
cargo fmt --all -- --check && cargo clippy --workspace --all-targets -- -D warnings
cargo test -p nanosb-win-vmm -p nanosb-win-net -p nanosb-win-setup      # 55 passed on macOS in the rehearsal
git ls-files 'windows/deps/*.patch' | git check-attr --stdin text | grep -v 'text: unset'   # prints nothing
```

- [ ] **Step 7:** Commit as `build(windows): the Windows crates join the workspace`.

---

### Task 4: Workflows

**Files:**
- Modify: `.github/workflows/checks-runtime.yml` (`host-layer`, `windows-host`), `docs/ci.md`
- Create: `scripts/check-win-layering.sh`, `.github/workflows/windows-deps.yml`, `.github/workflows/windows-vm.yml`
- Delete: `windows/.github/`

**Interfaces:** Produces `scripts/check-win-layering.sh [crate...]` (default: the three crates), the artifact `deps-windows-amd64`, the tag pattern `windows-deps-v*`.

- [ ] **Step 1:** The layering check, in the style of `scripts/check-no-ffi.sh`: `cargo tree -p "$c" -e normal --target x86_64-pc-windows-msvc --prefix none`; a local path outside `$ROOT/windows/crates/` is an error naming both crates; so is a failing `cargo tree`. It also fails when `Cargo.lock` contains `nanosanbox-win`, so the pin cannot come back with a merge.
- [ ] **Step 2:** `scripts/check-win-layering.sh` → exit 0. `scripts/check-win-layering.sh nanosb-host` → exit 1.
- [ ] **Step 3:** `host-layer`: run it, and assert that the `nanosb-host` call fails. `windows-host`: add the three crates to "Test host-side crates" and, with `--all-targets`, to clippy.
- [ ] **Step 4: `windows-deps.yml`** from `release-deps.yml`:
  - tag `windows-deps-v*`; `pull_request` paths `windows/deps/**` and the workflow itself; `workflow_dispatch`;
  - `defaults.run.working-directory: windows`; action paths become `windows/out/`, `windows/in`, `windows/dist/`; `actions/upload-artifact@v7` as elsewhere here;
  - publish only on `refs/tags/windows-deps-v*`, with `--prerelease --latest=false`;
  - a `pull_request` concurrency group that cancels the older run.
- [ ] **Step 5: `windows-vm.yml`** from the old one: one checkout of input `ref` (default `main`) with `fetch-depth: 0`; script paths `windows/scripts/vm/*`; `SRC="$PWD" BASE="$(git rev-parse HEAD)"` for the sync; the three crates added to the default arguments; `environment: windows-vm`; only `schedule` and `workflow_dispatch`; `if: github.event_name == 'workflow_dispatch' || vars.WINDOWS_VM_ENABLED == 'true'`.
- [ ] **Step 6:** If #479 (draft PRs run no checks) is on `main`, give `windows-deps.yml` the same draft condition.
- [ ] **Step 7:** Delete `windows/.github/`; add both workflows to `docs/ci.md`; `actionlint` on the changed files is clean.
- [ ] **Step 8:** Commit as `ci(windows): Windows crates, deps build and VM tests run from this repository`.

---

### Task 5: Windows release from one checkout

**Files:** Modify `.github/workflows/release-windows.yml`, `.github/workflows/release.yml` (the permission comment), `scripts/release/windows/package.ps1` (comments)

- [ ] **Step 1:** In `release-windows.yml` remove the `_win` checkout, the `rev` lookup and `win_rev`. Build with `cargo build --release -p nanosb-win-setup`; use `target/release/nanosb-win-setup.exe`, `-InstallerDir windows/install`, `-PeCheck windows/deps/check-pe-imports.ps1`. Rename `WIN_REPO` to `WIN_DEPS_REPO`; it still names the old repository until Task 8.
- [ ] **Step 2:** `pull_request.paths`: add `windows/install/**`, `windows/crates/nanosb-win-setup/**`, `windows/deps/check-pe-imports.ps1`. Rewrite the "Pins" comment.
- [ ] **Step 3:** `actionlint` is clean; `git grep -nE '_win/|win_rev' .github` prints nothing.
- [ ] **Step 4:** Commit as `ci(release): Windows assets build from this repository`.
- [ ] **Step 5:** After the push: "Release (Windows)" is green, "Install test" included, and the zips hold the same file names as those of the last run on `main`.

---

### Task 6: VM scripts, skills, agent rules, docs

**Files:**
- Modify: `windows/scripts/vm/{_common.sh,sync-to-vm.sh}`, `windows/scripts/vm/sdk-examples/README.txt`, `.claude/skills/windows-{vm-testing,porting-rules}/SKILL.md`, `AGENTS.md`, `windows/AGENTS.md`, `README.md`, `docs/windows.md`, `docs/epics/epic-windows-support.md`, `docs/live-verification-windows.md`, `runtime/scripts/patches/README.md`, `crates/platform/src/lx.rs` (comment)
- Delete: `windows/scripts/vm/sync-win-repo.sh`, `windows/.claude/`
- Create: `scripts/ci/test_sync_to_vm.py`

**Interfaces:** Produces `resolve_base <repo-dir>` in `_common.sh`: prints the base commit, or returns 1 with a message on stderr.

- [ ] **Step 1: Failing test** with a temporary origin and clone:

```bash
[ "$(resolve_base "$clone")" = "$(git -C "$clone" rev-parse HEAD)" ]                    # HEAD is pushed
[ "$(resolve_base "$clone")" = "$(git -C "$clone" merge-base HEAD origin/main)" ]       # local linear commits
! resolve_base "$clone" 2>err && grep -q "push the branch" err                          # local merge commit
```

- [ ] **Step 2:** Implement it (`git branch -r --contains HEAD`; else the merge-base, refusing when `git rev-list --merges <base>..HEAD` prints anything). `sync-to-vm.sh`: `SRC` defaults to `git -C "$(dirname "$0")" rev-parse --show-toplevel`, `BASE=${BASE:-$(resolve_base "$SRC")}`, `BRANCH` is `sync` on a detached HEAD. Test passes; add it next to the script tests of Task 2.
- [ ] **Step 3: Skills.** One copy at the root, with what only the Windows copy says merged in, paths `windows/scripts/vm`, Rust 1.101.0, and the layering rule as `scripts/check-win-layering.sh`.
- [ ] **Step 4: Agent rules.** Root `AGENTS.md`: a `windows/` row, the crate tests and the layering check, `windows/deps/build-libkrun.ps1` in the libkrun section, the `rev` half of rule 4 removed. `windows/AGENTS.md`: only what is specific to Windows, including "one VM command at a time; deallocate when done; never touch the VM password in `windows/.env`".
- [ ] **Step 5: Docs.** `docs/windows.md` "Release pins": the deps zip is the only pin; also add "Building versions up to 0.4.0" with the redirect command of spec §6. Other files: new paths. In `runtime/scripts/patches/README.md` the row "An init that starts before its console's ports" says Windows has no counterpart; patch 0026 is that counterpart.
- [ ] **Step 6:** `bash scripts/check-docs.sh` passes. `git grep -nI nanosanbox-win` lists only: the redirect, `WIN_DEPS_REPO`, `windows/docs`, `docs/plans`, `docs/superpowers`, dated reports.
- [ ] **Step 7:** Search the other repositories of the organization, `nanosandboxai.github.io`, `cloud` and `nanosandbox-shim` first, for `nanosanbox-win` in a fresh clone (GitHub's code search misses files). A hit gets a PR there before Task 10.
- [ ] **Step 8:** Commit as `docs(windows): one set of rules, skills and docs`.

---

### Task 7: One copy, and the old repository's history

**Files:**
- Delete: `windows/deps/libkrunfw/{enable-docker-netfilter.py,check-docker-netfilter-config.py,write-netfilter-marker.sh}`
- Modify: `windows/deps/libkrunfw/{build-dll.sh,build-in-guest.sh}`, `windows/deps/build-libkrunfw.ps1`, `windows/deps/README.md`, `.github/workflows/windows-deps.yml`, `AGENTS.md`
- Move: `windows/docs/` → `docs/windows/`
- Create: `docs/windows/history/{issues,pull-requests}.txt`

- [ ] **Step 1:** `cmp` the three scripts with `runtime/scripts/ci/`: no difference. `build-dll.sh` reads them from `NETFILTER_SCRIPTS` (default: its own directory); the workflow mounts `runtime/scripts/ci` read-only and sets it; `build-libkrunfw.ps1` copies them into the guest's input. Add `runtime/scripts/ci/*netfilter*` to the workflow's paths. Delete the copies and the "must be copied there" rule.
- [ ] **Step 2:** Commit as `build(windows): the kernel config scripts have one source`. On the PR, `libkrunfw.dll` and its marker have the same SHA-256 as in the pinned zip.
- [ ] **Step 3:** `git mv windows/docs docs/windows`. The docs gate then reports 14 places (rehearsed): 4 dead links, which get `../../windows/…` paths, and 10 lines in the old design that name WHPX or HCS, which get "(not supported)" or "(archived)" on the line. Mark the roadmap and epics as historical. `docs/windows.md` stays the user guide. `bash scripts/check-docs.sh` passes.
- [ ] **Step 4:** Export every issue (35) and PR (7) with number, title, state, author, dates, body, comments and reviews, using `gh issue list --state all --json` and `gh pr list --state all --json`. Text files, because the docs gate would check commands in Markdown. Count: 35 and 7. Read them for secrets before the commit.
- [ ] **Step 5:** Commit as `docs(windows): design, roadmap, issues and pull requests of the old repository`.

---

### Task 8: `windows-deps-v1`

**Deadline: before 2027-03-28**, when the pinned artifact expires.

**Files:** Modify `windows/deps/package-deps.ps1` and `windows/deps/README.md` (workflow name), `.github/workflows/release-windows.yml`, `.github/workflows/release.yml`, `docs/windows.md`

- [ ] **Step 1:** Replace `release-deps.yml` with `windows-deps.yml` in the release note and README; commit; push; `windows-deps.yml` green.
  Know before asking: `uninstall.sh` of versions up to 0.4.0 without Task 2 takes the newest release of any kind. While `windows-deps-v1` is the newest, it warns and leaves `libkrunfw` and `gvproxy` in place; the next product release ends that. Best: `windows-deps-v1` first, 0.4.0 after it, or Task 2 in 0.4.0.
- [ ] **Step 2 (ask):** `git tag windows-deps-v1 HEAD && git push origin windows-deps-v1`.
- [ ] **Step 3:** The release is a prerelease; `gh api repos/nanosandboxai/nanosandbox/releases/latest --jq .tag_name` still prints a `v*` tag; the zip matches its `.sha256`; the kernel source is attached (GPL).
- [ ] **Step 4:** `WIN_DEPS_REPO: nanosandboxai/nanosandbox`, `WIN_DEPS_RELEASE: windows-deps-v1`, the new `WIN_DEPS_SHA256`. Remove `WIN_DEPS_RUN_ID`, the artifact download step and the `actions: read` permission in both workflows. Update "Release pins".
- [ ] **Step 5:** "Release (Windows)" is green. Commit as `ci(release): Windows deps come from the windows-deps-v1 release`.

---

### Task 9: Verify and merge

- [ ] **Step 1:** Merge `main`; "All checks", "Release (Windows)" and `windows-deps.yml` are green. After #479, mark the PR ready for review first, or the checks do not run.
- [ ] **Step 2:** `gh workflow run release.yml --ref feat/windows-monorepo-import -f dry_run=true -f version=<VERSION>`: every build job green, nothing published.
- [ ] **Step 3 (ask): Azure VM**, following the `windows-vm-testing` skill, `--as user`, with the zip of `windows-deps-v1`: `cargo test -p nanosb-win-vmm` with `tests/live.rs`, `-p nanosb-win-net -p nanosb-win-setup`, `-p runtime --lib`, and the suites `live-suites.tsv` lists for `windows` in the groups `runtime` and `tui`. Tests reported as ignored are not a PASS. Deallocate the VM.
- [ ] **Step 4:** One fresh reviewer for the whole branch; fix what is critical or important.
- [ ] **Step 5 (ask):** After `v0.4.0` is tagged and released: merge with a merge commit, then

```bash
git fetch origin && git merge-base --is-ancestor f0187c2c origin/main && echo HISTORY_KEPT
```

  Expected: `HISTORY_KEPT`. If not, revert and merge again.
- [ ] **Step 6 (ask):** Comment on every open PR that pins the old repository (spec §3): merge `main`, keep the `windows/` paths, regenerate `Cargo.lock`, use Rust 1.101.0 in new workflows.

---

### Task 10: Archive, then delete

- [ ] **Step 1 (ask), right after the merge:** in `nanosanbox-win` replace the README with "Moved to nanosandboxai/nanosandbox, folder `windows/`" and delete `windows-vm.yml` (it fails every night). Then `gh repo archive nanosandboxai/nanosanbox-win`.
- [ ] **Step 2 (user):** Azure access for `nanosandbox`: environment `windows-vm`, a federated credential for `repo:nanosandboxai/nanosandbox:environment:windows-vm`, the secrets `AZURE_CLIENT_ID`, `AZURE_TENANT_ID`, `AZURE_SUBSCRIPTION_ID`, the variable `WINDOWS_VM_ENABLED=true`; the environment's deployment branches limited to `main`, or anyone with write access could use the login from any branch. Then `gh workflow run windows-vm.yml` is green. Until then BLOCKED; it does not hold up the deletion.
- [ ] **Step 3:** Save a full copy and prove that it restores:

```bash
git clone --mirror https://github.com/nanosandboxai/nanosanbox-win win.git
git -C win.git bundle create ../nanosanbox-win.bundle --all
git clone --mirror nanosanbox-win.bundle check.git
diff <(git -C win.git show-ref) <(git -C check.git show-ref) && echo COMPLETE
```

  Ask the user where it is kept (proposal: a file on the `windows-deps-v1` release).
- [ ] **Step 4: The Mac.** The user moves `.env` to `windows/.env` in the checkout they use. `fix/gateway-services` exists only here: move it with the commands below, as its own PR. For `claude/deps-pins-p0` ask the user: redo later or drop. `fix/virtiofs-default-owner` landed as PR #38, the squashed branches of #40 and #41 have the same content as `main`, and `test/late-console-*` are marked throwaway.

```bash
git -C <nanosanbox-win> format-patch origin/main..fix/gateway-services -o <empty dir>
git am -3 --directory=windows <empty dir>/*.patch
```

- [ ] **Step 5: Check the gates of spec §6**, each with its command and output in the ledger:

```bash
git grep -nI nanosanbox-win origin/main -- ':!docs' ':!scripts/check-win-layering.sh'      # nothing
git grep -n 'WIN_DEPS_' origin/main -- .github                                             # nanosandbox, windows-deps-v*
for p in $(gh pr list --state open --limit 200 --json number --jq '.[].number'); do
  git fetch -q origin "pull/$p/head" && git grep -q nanosanbox-win FETCH_HEAD -- Cargo.lock && echo "#$p still pins"
done                                                                                       # nothing
gh release list --exclude-pre-releases --limit 3                                           # newer than v0.4.0
```

  Then, in a fresh clone at `v0.4.0` with an empty `CARGO_HOME`: the redirect command of spec §6. Expected: it builds.
- [ ] **Step 6 (user):** Delete `nanosandboxai/nanosanbox-win` in its GitHub settings. This cannot be counted on to be undone.
- [ ] **Step 7:** Afterwards, without the redirect: a fresh clone of `main` builds with an empty `CARGO_HOME`, and a "Release (Windows)" run is green. Update #385. The user removes the local checkout and its worktrees.

---

## After the plan

Spec §8: one gvproxy for all systems (with #478), one file for dependency pins, libkrun 2.0 (#321), `windows/spike/`.
