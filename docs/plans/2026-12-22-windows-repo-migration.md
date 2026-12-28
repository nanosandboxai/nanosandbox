# Moving `nanosanbox-win` into `nanosandbox`, then removing it

Status: rewritten 2026-12-28 for the current `main` of both repositories. The
import is on the PR's branch; the plan has the state of each task. Implementation plan:
[2026-12-24-windows-repo-migration.md](../superpowers/plans/2026-12-24-windows-repo-migration.md).

## 1. Goal

One repository for macOS, Linux and Windows. Done means:

1. Everything in `nanosanbox-win` that is still used lives in `nanosandbox`, with its history.
2. A Windows change is one PR, built, tested and released from one commit. No `rev` pin, no second checkout, no artifact from another repository.
3. What exists twice today exists once (§4).
4. `nanosanbox-win` can be **deleted** and nothing that is supported stops building.
5. Every check in §7 is PASS.

Not part of it: the Windows runtime's behaviour, the CLI, `sandbox.yml`, the protocol, the install layout and the names of release files.

## 2. Decisions

| Decision | By |
|---|---|
| The code lands in `windows/`, its folders unchanged | user, 2026-12-24 |
| Rust 1.101.0 for the whole workspace | user, 2026-12-25 |
| One PR, [#436](https://github.com/nanosandboxai/nanosandbox/pull/436), merged with a merge commit | user, 2026-12-25 |
| The old repository is removed, not kept beside the new home | user, 2026-12-28 |
| First archived (read-only), deleted when the gates in §6 pass | proposed |
| Issues and PR texts of the old repository are kept as files in `docs/windows/history/` | proposed |
| 0.4.0 is released before the PR is merged | proposed (§5) |

## 3. Where both repositories are (2026-12-28)

| | `nanosandbox` | `nanosanbox-win` |
|---|---|---|
| `main` | `67a05382`, `VERSION` 0.4.0, **no `v0.4.0` tag yet** | `19b76a4` (PRs #39–#42 are new) |
| Link between them | `rev` `f0187c2c` in two manifests | that commit has the same tree as `main` |
| Windows deps zip | artifact of run 52242102021, **expires 2027-03-28** | built there, never released |
| Open work | 11 PRs from people carry the pin | `fix/gateway-services`: 2 commits, **only on the maintainer's Mac** |

What changed since the first version of this plan:

- **The libkrun part is gone.** `main` pins the fork's newest commit (`fb19f561`) and has the Linux ownership changes. The PR now adds only the toolchain and these documents.
- CI is split into `checks-{runtime,tui,desktop,sdk}.yml`, and `scripts/ci/live-suites.tsv` must list every live test. The import adds one: `windows/crates/nanosb-win-vmm/tests/live.rs`.
- libkrun patches 0025–0027 and the gvproxy exit reason are on the Windows `main` and come with the import.

Rehearsed in a scratch clone on these commits:

| Check | Result |
|---|---|
| `git subtree add`, workspace fold | no conflicts; `Cargo.lock` changes 13 lines |
| fmt, docs gate, tests of the three Windows crates (macOS) | pass, 55 tests |
| Windows crates depend on nothing else in the workspace | holds |
| `clippy -D warnings` on 1.101.0 | **fails on one line** that came from `main`: `crates/host/src/clone_ops.rs:945` |
| version scripts, live-suite list | fail until the Windows crates and the live test are added, as intended |
| `fix/gateway-services` replayed with `git am --directory=windows` | applies cleanly |

Not rehearsed: anything on Windows itself, and the workflows.

## 4. Where everything goes

| In `nanosanbox-win` | In `nanosandbox` |
|---|---|
| `crates/*` | `windows/crates/*`, members of the root workspace |
| `deps/` (krun.dll, libkrunfw.dll, gvproxy.exe builds and patches) | `windows/deps/` |
| `install/`, `scripts/`, `spike/` | `windows/install/`, `windows/scripts/`, `windows/spike/` |
| `Cargo.toml`, `Cargo.lock`, `rust-toolchain.toml`, `.cargo/` | removed; the root ones apply |
| `.github/workflows/ci.yml` | `windows-host` in `checks-runtime.yml` |
| `.github/workflows/release-deps.yml`, `windows-vm.yml` | `.github/workflows/windows-deps.yml`, `windows-vm.yml` |
| `.claude/skills/windows-*` | the root copies, merged |
| `docs/` | `docs/windows/` |
| `AGENTS.md` | `windows/AGENTS.md`, only what is specific to Windows |
| 35 issues (all closed), 7 PRs | `docs/windows/history/` |
| `.env` (VM password, a token; not in git) | `windows/.env`, moved by the user. **Not the repository root**: `nanosb` loads a `.env` from the folder it is started in |

What exists twice and becomes one:

| | When |
|---|---|
| Rust toolchain, `Cargo.lock`, version, CI, agent rules, skills | this PR |
| The three kernel-config scripts (`runtime/scripts/ci/*netfilter*`; identical today) | this PR |
| gvproxy patches: `windows/deps/gvproxy-patches`, and `runtime/scripts/patches/gvproxy` once #478 lands | afterwards (§8): the two sides build gvproxy versions 217 commits apart, so it changes the macOS and Linux binary |
| libkrun: v1 fork on macOS/Linux, 2.0 with patches on Windows | afterwards, #321 |

## 5. Order

```
release 0.4.0 ─► merge PR #436 ─► archive ─► next release from the merged tree ─► delete
                 (merge commit)              (0.4.1 or 0.5.0)                     (gates in §6)
```

- **0.4.0 first.** It has been tested on Rust 1.94 with today's release workflows. Changing toolchain and Windows packaging just before the tag would put that at risk.
- **Import early in the PR, merge soon.** `nanosanbox-win` takes no merges from the import on. If one lands anyway, `git subtree pull --prefix=windows` brings it over.
- **Open PRs** merge `main` after this lands. Their pin lines go away; `Cargo.lock` is regenerated.
- **Rollback:** revert the merge commit. It works until the old repository is deleted, and afterwards with the redirect in §6.

## 6. Deleting the old repository

**What breaks.** Every `nanosandbox` commit from the first pin to the import names the old repository in `Cargo.lock`. Cargo reads that source on every system, so without the repository those commits build **nowhere, not even on macOS** (tested). That covers `v0.4.0-rc1` to `rc5`, `v0.4.0` itself, and every open PR that has not merged `main`.

**What keeps them buildable.** The merge commit brings the old commits into `nanosandbox`, so git can fetch them from there (tested, dependency resolution only):

```bash
GIT_CONFIG_COUNT=1 \
GIT_CONFIG_KEY_0=url.https://github.com/nanosandboxai/nanosandbox.insteadOf \
GIT_CONFIG_VALUE_0=https://github.com/nanosandboxai/nanosanbox-win \
CARGO_NET_GIT_FETCH_WITH_CLI=true cargo build -p nanosb-cli
```

This is why a squash merge is not an option.

**Gates.** All must pass before deletion:

1. `main` names the old repository only in history documents.
2. The deps zip comes from a `windows-deps-v*` release of `nanosandbox`.
3. No open PR still pins the old repository.
4. A stable release newer than 0.4.0 was built from the merged tree and installed on Windows.
5. The redirect above builds `v0.4.0` against GitHub.
6. A full copy (`git bundle`, all branches and PR refs) is stored and restores; issues and PR texts are in `docs/windows/history/`.
7. On the Mac: `.env` moved, unpushed branches moved or given up by the user, no session working in the old checkout.

Archiving right after the merge gives the same daily benefit (nobody can change it), so waiting for the gates costs nothing.

## 7. Verification matrix (all must be PASS)

| # | Check | Where |
|---|---|---|
| 1 | fmt, `Cargo.lock` up to date, docs gate, version scripts, live-suite list | CI |
| 1a | `clippy --workspace --all-targets -D warnings` (CI runs clippy for each group of crates) | macOS |
| 2 | All of `ci.yml`, "All checks" green, with the three Windows crates tested and linted on `windows-latest` | CI |
| 3 | `scripts/check-win-layering.sh` | CI |
| 4 | `windows-deps.yml` builds the zip; contents match its `SHA256SUMS` | CI |
| 5 | `release-windows.yml` builds, packages and install-tests from this repository alone | CI |
| 6 | `release.yml` dry run on Rust 1.101.0 | CI + Mac mini |
| 7 | Live tests on the Azure VM as the normal user, with the released deps zip | Azure VM |
| 8 | `windows-vm.yml` from `nanosandbox` | BLOCKED until the user adds Azure access |
| 9 | Old commits are ancestors of `main` after the merge | git |
| 10 | The deletion gates in §6 | before deletion |

## 8. Afterwards, separate work

- `fix/gateway-services` as a normal PR on `windows/`, with #478, then **one gvproxy**: the submodule moves to v0.9.1, one patch folder, both build scripts read it.
- `claude/deps-pins-p0` (one file for all dependency pins): redo it for the merged tree. It conflicts with today's `main`.
- libkrun 2.0 on macOS and Linux (#321).
- `windows/spike/`: remove once `build-libkrunfw.ps1` no longer boots its `boot.exe`.

## 9. Alternatives not taken

- **Spread the code by function** (`crates/win-*`, `runtime/deps-windows/`): tidier, but it breaks every relative path at once. Each folder can still move later.
- **Keep two repositories and automate the pin**: two PRs, two CIs and two toolchains remain.
- **Copy the files without history**: old versions could not be built after the deletion.
- **Delete right after the merge**: breaks 0.4.0 and all open PRs on the same day.
