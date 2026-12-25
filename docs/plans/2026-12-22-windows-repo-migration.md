# Migrating `nanosanbox-win` into `nanosandbox`: strategy

Status: **approved** (2026-12-24): layout A (`windows/`) and Rust 1.101 for the
whole repo. Nothing has been migrated yet. Implementation plan:
[2026-12-24-windows-repo-migration.md](../superpowers/plans/2026-12-24-windows-repo-migration.md).

> **Changes since this was written (checked 2026-12-24). Where they differ from
> the text below, these and the implementation plan win.**
>
> - `nanosanbox-win` `main` (`1a79077`) now has its **full history** (PRs #37 and
>   #38 were merged with merge commits), including the libkrun file-sharing
>   patches 0007–0024. The pin moved to `878a3c42`, which **is on `main`**.
> - The pin is now in **two** manifests: `runtime/crates/runtime/Cargo.toml` and
>   `desktop/src-tauri/Cargo.toml` (`nanosb-win-setup`).
> - The deps artifact is run 51438196848 and expires **2027-03-23**, not 03-16.
>   Its sources are identical to `deps/` on the Windows repo's `main`.
> - `nanosb-ext4` is already in both version scripts; only the three Windows
>   crates are missing.
> - A second rehearsal on the current heads passes fmt and clippy
>   (`--workspace --all-targets -D warnings`) on macOS with Rust 1.100.1 and
>   **no code changes**. The guest exec-agent cross-builds for both targets.
> - The toolchain is **1.101.0**, not 1.100.1 (user decision, 2026-12-25):
>   1.100.1 does not strip release binaries on macOS arm64. The Windows repo's
>   own pins (`rust-toolchain.toml`, `deps/build-libkrun.ps1`) are still
>   1.100.1; the import moves the first, the next deps build the second.
> - Only `claude/deps-pins-p0` is still unmerged in the Windows repo. It
>   conflicts with that repo's `main` in 3 files and does not block the import.
> - `scripts/uninstall.sh` picks the newest release tag of any kind except
>   `sdk-*`, so a deps prerelease would mislead it. The plan makes every
>   installer accept only `v*` tags before the first deps release.

## 1. Why, and what "done" looks like

Windows support works, but it is split across two repositories that move in
lockstep:

- `nanosandbox` depends on the `nanosb-win-*` crates through a **git `rev` pin**
  (`runtime/crates/runtime/Cargo.toml`, rev `5a5937f`).
- `release-windows.yml` checks out `nanosanbox-win` **a second time** at that rev
  to build `nanosb-win-setup.exe` and pick up `install/` and `check-pe-imports.ps1`.
- The release pulls `deps-windows-amd64.zip` from **an Actions artifact of a
  single workflow run** (`WIN_DEPS_RUN_ID=49844866540`).
- Every Windows change is two PRs, a new rev, a new run ID and a new SHA-256,
  all kept in sync by hand.

Done means:

1. One repository, one Cargo workspace, one `Cargo.lock`, one toolchain.
2. A Windows change is one PR in `nanosandbox`, tested by the same CI.
3. The release builds every Windows asset from the same commit, without
   checking out another repo or using an artifact that expires.
4. `nanosanbox-win` is archived (read-only, still public) and points to the new
   location. Nothing that used to build stops building.
5. Every check in §8 is PASS (AGENTS.md: there is no "partial").

Non-goals: changing the Windows runtime's behaviour, the CLI surface,
`sandbox.yml`, the protocol, or the install layout. The migration is internal
and needs no release of its own (PATCH-class change if it ships with other work).

## 2. Current state (verified 2026-12-21/22)

### `nanosanbox-win`

| Item | State |
|---|---|
| Size | 145 files, ~7.8k lines of Rust, 6.6 MB of git history |
| Workspace | 3 crates: `nanosb-win-vmm`, `nanosb-win-net`, `nanosb-win-setup` (`version 0.1.0`, `rust-version 1.100`, `publish = false`, `[workspace.lints]`) |
| Other content | `deps/` (pinned builds of `krun.dll`, `libkrunfw.dll`, `gvproxy.exe`, plus patch stacks), `install/` (`install.ps1`, winget), `scripts/vm/` (Azure test VM), `spike/`, `docs/`, `.claude/skills/` |
| Toolchain | Rust **1.100.1** (libkrun 2.0 needs ≥ 1.100) + `x86_64-unknown-linux-musl` |
| `main` history | 2 commits; PR #36 was **squash-merged** |
| Issues | 35, **all closed** |
| Releases / tags | **none** (no `deps-v*` was ever published) |
| Secrets | **none**, so the nightly `windows-vm` workflow has **failed every night** since 2026-12-17 |
| Branch protection | none |

**The pinned rev `5a5937f` is not on `main`.** It sits on
`feat/w0-w1-test-infra-spike` (and `refs/pull/36/head`). Deleting that branch
would leave `nanosandbox` `main` depending on a commit that only a PR ref keeps
alive. Do not delete it before the migration.

### `nanosandbox`

| Item | State |
|---|---|
| Toolchain | `rust-toolchain.toml` = **1.94.0**; Windows jobs override with `RUSTUP_TOOLCHAIN=1.100.1` (`ci.yml` `windows-host`, `release-windows.yml`, `sdk-ci.yml` ×2) |
| Already moved | `nanosb-ext4` is in `crates/ext4` (2026-12-16) |
| Windows code | `runtime/src/runtime/whp.rs` (driver), `validation.rs`, `mod.rs`; `scripts/release/windows/`; `scripts/sdk/*.ps1`; `docs/windows.md`, `docs/live-verification-windows.md` |
| Duplicated from `nanosanbox-win` | `.claude/skills/windows-{vm-testing,porting-rules}` (the two copies **differ**); the 3 libkrunfw netfilter overlay scripts (copies are **byte-identical**) |
| Deps artifact | run 49844866540's artifact **expires 2027-03-16**. After that, `release-windows.yml` fails |
| Open tracking | #385, "Windows support: remaining work" |

### Work in flight that touches the boundary

| Branch | Repo | Last change | Risk |
|---|---|---|---|
| `fix/virtiofs-default-owner` | win | 2026-12-21, 8 commits, +13.7k (libkrun patches) | **active**: land it before the freeze or move it with `git am --directory` |
| `claude/deps-pins-p0` | win | 2026-12-17 (one pins file for `deps/`) | restructures `deps/`; land or rebase first |
| `worktree-agent-a01dd3abf0de19acb` | win | 2026-12-12 | probably superseded by PR #36; confirm before deleting |
| `claude/desktop-windows-share-owner` | nsb | 2026-12-21; edits `release-windows.yml`, the pin, `Cargo.lock` | conflicts with the import; rebase after it |
| `claude/desktop-windows` | nsb | 2026-12-17; same files | same |
| `feat/windows-{release,sdk,whp-driver-land}` | nsb | 2026-12-13; old pin `0a04bbe`, ext4 still from win | stale, likely superseded |
| PR #394 (monitoring) | nsb | open; edits `Cargo.toml`, `Cargo.lock`, `ci.yml`, `release.yml` | lockfile/CI conflicts only, mechanical |

## 3. Rehearsal (done in a scratch clone, not committed)

On a throwaway clone of `nanosandbox` at `5bdf21b2`:

1. `git subtree add --prefix=windows <nanosanbox-win> main`: clean, no conflicts.
2. Removed the nested `windows/{Cargo.toml,Cargo.lock,rust-toolchain.toml,.cargo/config.toml}`;
   added the 3 crates as root workspace members; replaced the three git pins
   with `path = "../../../windows/crates/…"`.
3. Result: `cargo metadata` OK; the `Cargo.lock` diff is **13 lines** (3 crates
   lose `source = git+…` and become `0.3.0`); `cargo check --workspace` OK on
   macOS; the Windows crates' unit tests pass on macOS (49 tests); `cargo check
   --target x86_64-pc-windows-msvc -p nanosb-win-setup -p nanosb-win-net` OK.

Two findings:

- **Rust 1.94 refuses the workspace** (`rustc 1.94.0 is not supported by the
  following packages`). The toolchain must move to 1.101.0 for the whole repo
  before, or together with, the import (§5.1).
- **`[workspace.lints]` at the root warns on all 12 existing members**
  (`missing [lints] to inherit`). Keep the lint as `[lints.rust]` in each
  Windows crate instead of adding `[workspace.lints]`.

Not rehearsed: a full Windows build/test of the merged tree (CI already builds
these crates on Windows via the git pin, and the change is pin → path), Linux,
and the release workflows. These are in the §8 matrix.

## 4. Approaches considered

| | A. Import under `windows/` **(recommended)** | B. Spread by function | C. Keep two repos, automate the pin |
|---|---|---|---|
| What | Whole repo lands at `windows/` (`windows/crates/*`, `windows/deps`, `windows/install`, `windows/scripts/vm`…). Only the files that *must* change move out (workspace files, workflows, skills) | Crates to `crates/win-*`, deps to `runtime/deps-windows/`, install to `scripts/install/windows/`, VM scripts to `scripts/vm/`… | Publish `deps-v*`, a bot opens PRs to bump the rev |
| Effort | ~1–2 days | ~3–4 days (every relative path, every doc, every skill) | ~1 day, then forever |
| In-flight branches | `git format-patch` + `git am --directory=windows` replays them unchanged | each patch needs path rewriting (`filter-repo --path-rename`) | unaffected |
| History / blame | `git log -- windows/` works; subtree history kept | lost unless every path is renamed in history | kept |
| Pain removed | all of §1 | all of §1 | only the manual pin bumps; still two PRs, two CIs, two toolchains |
| Risk | low: relative paths inside `windows/` keep working | medium | low, but the coupling stays |

**Recommendation: A**, done in two steps. First a mechanical import that changes
as little as possible. Then targeted cleanups (§7), each its own small PR. B's
tidier tree is not worth breaking every relative path and in-flight patch at the
same moment. Anything from B can still be done later, one directory at a time.
C does not solve the problem.

## 5. Design

> **One PR** (user decision, 2026-12-25): steps 0, 1 and 3 and the deps release
> of step 2 land in a single PR, as separate commits, merged with a merge
> commit. Only closing the old repository follows it. Where this document says
> "separate PR", "own PR" or "import PR", read "part of that PR"; the plan has
> the order.

### 5.1 Step 0: one toolchain (separate PR, before the import)

- `rust-toolchain.toml` → `1.101.0`, plus `targets = ["x86_64-unknown-linux-musl"]`
  (used by the `krun-init-blob` cross-build on Windows and by the exec-agent).
- Every `dtolnay/rust-toolchain@1.94.0` → `@1.101.0`; drop the
  `RUSTUP_TOOLCHAIN: "1.100.1"` overrides (ci, release, release-windows,
  sdk-ci, sdk-release).
- Fix whatever new clippy lints 1.101 raises in existing code (the rehearsal
  showed a few `unused dependency` warnings; each must be fixed, not allowed).
- Verify the macOS/Linux release build (static `libkrun.a` link, codesign) with
  `release.yml` `workflow_dispatch`, plus the SDK CI.
- Closes the toolchain item of #385. Landing it alone keeps the import PR purely
  mechanical, and if 1.101 breaks something on macOS/Linux it shows up here,
  not mixed into the migration.

### 5.2 Step 1: the import PR (one PR, merged with a **merge commit**)

Everything below has to land together: once the pin becomes a path, the
workflows that check out the other repo break.

**Git:**

```bash
git subtree add --prefix=windows https://github.com/nanosandboxai/nanosanbox-win <frozen-main-sha>
```

Merge the PR with **"Create a merge commit"**, not squash (merge commits are
enabled on the repo). A squash would flatten the subtree merge and lose
`git log -- windows/`. Add `Imported-from: nanosandboxai/nanosanbox-win@<sha>`
to the PR description.

**Cargo:**

- Delete `windows/Cargo.toml`, `windows/Cargo.lock`, `windows/rust-toolchain.toml`
  and `windows/.cargo/config.toml` (the root config already has the same
  `+crt-static` block).
- Root `Cargo.toml`: add the three crates to `members`.
- Each Windows crate: `version.workspace = true` (becomes 0.3.0);
  `rust-version = "1.100"` and `publish = false` written per crate, not inherited;
  `[lints.rust] unsafe_op_in_unsafe_fn = "deny"` per crate, not `[workspace.lints]`.
- `runtime/crates/runtime/Cargo.toml`: the three `git = …, rev = …` lines →
  `path = "../../../windows/crates/…"`. Regenerate `Cargo.lock`.
- `scripts/set-version.sh` and `scripts/set-sdk-version.sh`: add the three
  crates to `LOCK_MEMBERS` / `CARGO_PACKAGES`. **Add `nanosb-ext4` as well**: it
  is a workspace member at 0.3.0 that is missing from both lists today, so the
  next version bump would leave its lock entry stale. `scripts/test-set-version.sh`
  must cover them.
- **Keep the one-way dependency rule as a check, not a convention.** Add a step
  to `ci.yml` next to the `host-layer` assertions: `cargo tree -p nanosb-win-vmm
  -p nanosb-win-net -p nanosb-win-setup -e normal` must not contain `runtime`,
  `sandbox`, `nanosb-cli` or `nanosb-host`. The building-block crates stay
  reusable and the layering the two repos enforced survives the merge.

**Workflows** (`windows/.github/` is deleted; GitHub only runs root workflows):

| From `nanosanbox-win` | Becomes |
|---|---|
| `ci.yml` (fmt, clippy, test on `windows-latest`) | Folded into `ci.yml` `windows-host`: add `-p nanosb-win-vmm -p nanosb-win-net -p nanosb-win-setup` to its test and clippy steps. Root `cargo fmt --all --check` already covers them |
| `release-deps.yml` | `.github/workflows/windows-deps.yml`: `pull_request` filtered on `windows/deps/**` and the workflow itself; tag `windows-deps-v*`; `working-directory`/paths under `windows/` |
| `windows-vm.yml` | `.github/workflows/windows-vm.yml`: drop the second checkout (it *is* the repo now); `schedule` + `workflow_dispatch` only, **never** `pull_request` (public repo, real Azure VM); a `windows-vm` environment for the OIDC secrets |

Changes to existing `nanosandbox` workflows:

- `release-windows.yml`: remove the `_win` checkout and the rev regex. Build
  `nanosb-win-setup.exe` with `cargo build --release -p nanosb-win-setup`. Use
  `-InstallerDir windows/install` and `-PeCheck windows/deps/check-pe-imports.ps1`.
  Take the deps zip from a `windows-deps-v*` release of this repo (§5.3).
- `release.yml`: update the comments that name `nanosanbox-win`.
- `sdk-smoke.yml` triggers on **every** `release: published`. Guard it with
  `if: startsWith(github.event.release.tag_name, 'sdk-v')` so a deps release
  never starts an SDK smoke run.

**Scripts:**

- `windows/scripts/vm/sync-to-vm.sh` defaults `SRC` to a personal worktree path
  (`/Users/…/nanosandbox-win-seam`). Default it to `git rev-parse --show-toplevel`.
  `sync-win-repo.sh` becomes redundant (same repo); remove it.
- The `deps/libkrunfw/*` overlay scripts locate the submodule with
  `../../deps/libkrunfw`. Unchanged in step 1 (they still resolve inside
  `windows/`). Deduplicated in §7.

**Docs and agent files (same PR, per AGENTS.md):**

- `.claude/skills/windows-*`: keep one copy at the root (merge the two
  differing versions) with paths `windows/scripts/vm`; delete `windows/.claude/`.
- `windows/AGENTS.md` stays as a nested AGENTS file for the Windows tree,
  trimmed of what the root file already says. The root AGENTS.md gets a
  `windows/` row in the layout table, the Windows build/test commands, and loses
  "a change to the scripts here must be copied there".
- Rewrite every `nanosanbox-win` reference in `docs/windows.md`,
  `docs/epics/epic-windows-support.md`, `docs/live-verification-windows.md`,
  `README.md` and `.cargo/config.toml` comments.
  `grep -rn nanosanbox-win --include='*.md' .` must come back with historical
  references only.
- Web docs (`nanosandboxai.github.io`): no user-visible change. Only check for
  links to the old repo.

### 5.3 Step 2: cut-over

1. **Deps zip into this repo's releases.** Tag `windows-deps-v1` in
   `nanosandbox`. `windows-deps.yml` publishes `deps-windows-amd64.zip` +
   `.sha256` + the kernel source tarball as a release **marked `--prerelease`
   (or `--latest=false`)**. Otherwise it becomes "Latest" and breaks
   `install.ps1` (it downloads from `/releases/latest/download/`). `install.sh`'s
   fallback (`resolve_latest_tag`, used when no stable release exists) skips
   only `sdk-*` tags, so it must also skip `windows-deps-*`. `release-windows.yml`
   then pins `WIN_DEPS_RELEASE=windows-deps-v1` + its SHA-256. **Hard deadline:
   2027-03-16**, when the current artifact expires.
   - Note the hosted runner's MSVC gives a different, equally reproducible
     `krun.dll` hash than the test VM (`windows/deps/README.md`). The release
     records whichever hash it actually ships.
2. **Azure OIDC** (only the user can do this): create the federated credential
   for `repo:nanosandboxai/nanosandbox:environment:windows-vm` and add
   `AZURE_CLIENT_ID`, `AZURE_TENANT_ID` and `AZURE_SUBSCRIPTION_ID` to that
   environment. Until then `windows-vm` stays BLOCKED, as it is today.
3. **Archive `nanosanbox-win`.** First a last commit to its README/AGENTS: "moved
   to `nanosandboxai/nanosandbox` under `windows/`". Disable its scheduled
   `windows-vm` workflow. Then archive. Do **not** delete or make it private:
   its issues are linked from #385 and the epics, and old branches of
   `nanosandbox` still pin revs in it.
4. Update the GitHub tracking issue #385 and the epics doc with the new paths.

## 6. Order and freeze

```
Step 0  toolchain 1.101 PR ─────────────┐
Freeze  land/close win branches ────────┼─► Step 1 import PR ─► Step 2 cut-over ─► Step 3 cleanups
        (virtiofs-default-owner,        │       (merge commit)     (deps release,     (one small PR each)
         deps-pins-p0)                  │                           OIDC, archive)
nsb branches on the pin: rebase after ──┘
```

- **Freeze**: once the import PR opens, `nanosanbox-win` takes no more merges.
  Work that misses the freeze moves over unchanged:
  ```bash
  git -C nanosanbox-win format-patch origin/main..<branch> -o /tmp/p
  git -C nanosandbox am --directory=windows /tmp/p/*.patch
  ```
- `nanosandbox` branches that edit the pin or `release-windows.yml`
  (`claude/desktop-windows*`) rebase after step 1. Their pin lines simply go away.
- Rollback: revert the import PR's merge commit. The archived repo and its rev
  still resolve, so the old git-pin build works again.

## 7. Step 3: cleanups (after cut-over, each its own PR)

| Cleanup | Why |
|---|---|
| Overlay scripts: `windows/deps/libkrunfw/{enable-docker-netfilter.py,check-docker-netfilter-config.py,write-netfilter-marker.sh}` → call `runtime/scripts/ci/*` (identical today) | one source; the "copy it there" rule disappears |
| `windows/spike/`: delete, or keep as reference | `build-libkrunfw.ps1`'s local path uses `spike/boot`'s `boot.exe` as its runner. Switch it to `nanosb-vm` (from `nanosb-win-vmm`) first. CI uses `build-dll.sh` and is unaffected |
| `windows/docs/` → `docs/windows/` (design, roadmap, spike results, upstream notes, epics) | one docs tree |
| Libkrun pins: Windows uses libkrun 2.0 @ `f6f5811` + `windows/deps/libkrun-patches`; macOS/Linux use the v1 fork via `LIBKRUN_SHA`. One pins file in one repo makes the libkrun 2.0 migration (#321) easier to track | the follow-on, out of scope here |
| Delete stale branches/worktrees (`feat/windows-*`, `worktree-agent-a01dd…`) | **only after the user confirms each one** |

## 8. Verification matrix (all must be PASS)

| # | Check | Where |
|---|---|---|
| 1 | `cargo fmt --all --check`; `cargo clippy --workspace -- -D warnings`; `cargo check --workspace` | Linux + macOS CI |
| 2 | `cargo test -p nanosb-cli`, `-p sandbox -p gateway`, `-p runtime --lib` | Linux + macOS CI |
| 3 | `windows-host`: host crates, runtime lib, CLI, **plus the three Windows crates** (tests and clippy) | `windows-latest` |
| 4 | One-way dependency assertion (§5.2) | CI |
| 5 | `scripts/test-set-version.sh`; `set-sdk-version.sh --check` with the new members | CI |
| 6 | `windows-deps.yml` on a PR: builds the zip; contents match `SHA256SUMS` | CI |
| 7 | `release-windows.yml` `workflow_dispatch`: builds, packages and install-tests; `nanosb-win-setup.exe` built from the workspace | CI |
| 8 | `release.yml` `workflow_dispatch` dry run (macOS/Linux with 1.101) | CI |
| 9 | Windows live tests (`nanosb-win-vmm` `tests/live.rs`, `crates/client` live conformance) on the Azure VM, **`--as user`**, from the merged tree | Azure VM |
| 10 | `windows-vm.yml` nightly green from `nanosandbox` | BLOCKED until §5.3 step 2 |
| 11 | `grep -rn nanosanbox-win` leaves only historical references; skills resolve `windows/scripts/vm` | repo |

## 9. Decisions needed from you

1. **Layout**: import under `windows/` (A, recommended) or spread by function (B)?
2. **Toolchain**: move the whole repo to Rust 1.101.0 (required for one
   workspace)? The only alternative is keeping the Windows crates out of the
   workspace, which keeps most of today's pain.
3. **History**: subtree import with a merge commit (recommended), or one squashed
   import commit plus a link to the archived repo?
4. **Freeze timing**: who lands `fix/virtiofs-default-owner` and `deps-pins-p0`
   first, and when the freeze starts. Must be before 2027-03-16.
5. **Azure OIDC for `nanosandbox`**: needs you (Entra app + federated credential).
