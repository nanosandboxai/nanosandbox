# CI: how the checks are organized

Every test in CI belongs to one of four groups, and the **runtime** group always
runs first: the TUI, desktop and SDK build on the runtime, so their checks wait
for it.

```
runtime ──┬── tui
          ├── desktop
          └── sdk
```

There are two layers with the same groups (design:
[`docs/superpowers/specs/2026-12-25-ci-test-layers-design.md`](superpowers/specs/2026-12-25-ci-test-layers-design.md),
epic #413):

| Layer | Runs on | When | Status |
|---|---|---|---|
| **Checks**: builds, unit tests, lints, the headless TUI and desktop suites | GitHub's runners | every commit of every pull request, every push to `main`, by hand | in place |
| **Live**: the `#[ignore]`d suites that boot real microVMs | the project's own machines (Mac mini, Linux/KVM, Windows) | once after a merge to `main` or `release/**`, in the release process before publishing, by hand; never for a pull request's commits | not built yet; it will be the workflow "End-to-end tests (Linux, macOS, Windows)", and `e2e.yml` and `linux-kvm.yml` remain until then |

The repository is public, so no self-hosted runner ever runs a pull request's
code. Today the self-hosted jobs are the four macOS jobs of `release.yml` (see
[release verification](release-verification.md), "The macOS runner") and
`linux-kvm.yml` (by hand and weekly, `[self-hosted, linux, kvm]`).

## The checks layer

`.github/workflows/ci.yml` runs the checks: the gates, then one reusable
workflow per group. Until the live layer replaces them, `e2e.yml` (on pull
requests it builds a guest kernel; its live macOS job, on GitHub's runner,
runs on pushes to `main` and by hand) and
`release-windows.yml` (path-filtered pull requests) keep triggers of their
own.

| Job in `ci.yml` | Workflow | What it checks |
|---|---|---|
| `docs`, `models`, `agent-image-deps`, `version-drift` | (in `ci.yml`) | docs accuracy, the models registry, agent image dependencies, SDK version drift; they gate nothing |
| `runtime` | `checks-runtime.yml` | workspace check, the runtime, protocol, host, sandbox, gateway, ext4, platform and MCP broker crates (Linux, with libkrun), the host layer, the Windows host crates (`sandbox` among them), the in-guest exec agent, Docker-only coverage, and that every live suite is listed |
| `tui` (needs `runtime`) | `checks-tui.yml` | `cargo test -p nanosb-cli`: the CLI and the headless TUI suite |
| `desktop` (needs `runtime`) | `checks-desktop.yml` | desktop core tests and IPC bindings (Linux), frontend and UI kit, the Windows desktop job, the desktop installer |
| `sdk` (needs `runtime`) | `checks-sdk.yml` | every language SDK against the conformance harness, on Linux and Windows |
| `ci-ok` "All checks" | (in `ci.yml`) | passes only when every job above passed |

- If the runtime group fails, TUI, desktop and SDK are skipped and **All
  checks** fails. A skipped check is never a pass. If branch protection is
  added, require **All checks** only.
- A new commit cancels its pull request's older run. A push to `main` or a
  manual run never cancels another run.
- The Rust tests that could touch `~/.nanosandbox` run with `HOME` set to a
  fresh temp folder and fail if `$HOME/.nanosandbox` appears.
- The Linux setup with libkrun is one composite action,
  `.github/actions/rust-libkrun`. It caches `libkrun.a` under a key made from
  `runtime/scripts/build-libkrun.sh` (which pins `LIBKRUN_SHA`), so the jobs
  that use it build it only after a pin change, and it exports
  `LIBKRUN_LIB_DIR`. The Docker coverage job still builds libkrun itself. The
  cargo cache is saved by the Runtime crates job and restored by the others.

## The runner stays clean

The Mac mini is kept between jobs, so every job on the label `nanosb-mac`
removes what it built. One composite action does it,
`.github/actions/clean-runner` (its logic:
[`scripts/ci/clean-runner.py`](../scripts/ci/clean-runner.py)), used twice:

```yaml
    steps:
      - uses: actions/checkout@v4            # first: the action is in the checkout
      - uses: ./.github/actions/clean-runner # second: what a killed job or a restart left
        with:
          phase: start
          min-free-gb: ${{ vars.MACOS_MIN_FREE_GB || '30' }}
      # ... the job, its uploads, its keychain removal ...
      - if: always() && hashFiles('.github/actions/clean-runner/action.yml') != ''
        continue-on-error: true              # it never fails a job
        timeout-minutes: 15                  # and never holds one
        uses: ./.github/actions/clean-runner # last
        with:
          phase: end
```

The `hashFiles` condition skips the last step when the checkout itself failed,
so that the first error stays the only one.
`scripts/ci/check-clean-runner.py` (in the runtime group) fails when a job
naming `nanosb-mac` lacks either step, or its end step lacks
`continue-on-error: true` or `timeout-minutes`. A workflow that hides the label behind a
variable is not seen by it.

Both phases clean the same, in this order:

| What | Cleaned |
|---|---|
| Temp folder | everything but the runner's own `_*` entries and checkout's `git-credentials-*` |
| `$TMPDIR` | only the folders our scripts make there, by name: `nanosb-ci-bundle.*`, `nanosb-desktop.*`, `guest-test.*`, `nanosb-imgbuild.*`, `nanosb-fwbuild.*`. A new script that uses `mktemp -d` in a job here takes one of these names or adds its own to `OWN_TMP_PREFIXES` |
| Checkout | `git clean -ffdx`, submodules too (`target/`, `node_modules`, `dist/`) |
| Shared caches | emptied only when over their limit (below) |

| Cache | Folders under `$HOME` | Limit (input) |
|---|---|---|
| cargo | `.cargo/registry/{cache,src,index}`, `.cargo/git/{db,checkouts}` | 10 GB (`cargo-limit-gb`) |
| npm | `.npm/{_cacache,_npx,_logs}` | 5 GB (`npm-limit-gb`) |
| Go | `go/pkg/mod`, `Library/Caches/go-build`, `.cache/go-build` | 5 GB (`go-limit-gb`) |
| libkrun build | `.cache/nanosandbox/libkrun` (removed as a whole) | 5 GB (`libkrun-limit-gb`) |

The action stops no process and detaches no disk image. The runner ends a job's
orphan processes itself. The live job, when it is added, starts VMs and mounts a
disk image: it must stop its own VMs and detach its own image in a step of its
own, by exact path, before the clean-up. A folder with something still mounted
under it is not cleaned.

It keeps the runner itself, the Rust toolchains, `~/.cargo/bin` with cargo's
settings and credentials, Homebrew, the tool cache and
`~/.nanosandbox/lib/libkrun.a`. It follows no link, deletes nothing else, and
does nothing when the checkout or temp path is empty, `/`, the home folder or
holds it, or outside GitHub Actions. While something is still mounted under the
checkout or the temp folder, that folder is left as it is, with a warning.

Free space is printed before and after. When the `start` phase finds less than
30 GB free after cleaning, it empties every cache above whatever its size and,
if that is still not enough, fails the job with a plain message. The repository
variable `MACOS_MIN_FREE_GB` changes the minimum without a new commit or tag:
set it and run the job again. A part that cannot be cleaned is a warning, and
the end step never fails a job.

`actions/cache` saves after a job's last step, so a job here that caches a
folder of the checkout uses `actions/cache/restore` and `actions/cache/save`
as steps before the clean-up. For the same reason the jobs here use no
`cache: npm` of `setup-node` and `cache: false` for `setup-go`: the Mac keeps
those caches itself.

The clean-up's tests (`scripts/ci/test_clean_runner.py`) set
`CLEAN_RUNNER_FENCE` to their throwaway folder; while it is set, the script
deletes nothing outside it. No workflow sets it.

The Linux and Windows jobs run on GitHub's machines, which are thrown away, and
do not use the action.

## Live suites

[`scripts/ci/live-suites.tsv`](../scripts/ci/live-suites.tsv) is the one list
of live suites: every Rust file with `#[ignore]` tests, an integration test
file or a source file with ignored unit tests (its note names the test). Each row has the file, its group
(`runtime`, `tui`, `desktop`, `sdk`) and the platforms it runs on
(`macos`, `linux`, `windows`), tab-separated. A file that is not run has group
`none`, platforms `-`, and a note saying why (an issue number when it is
work to do).

`scripts/ci/check-live-suites.py` (in the runtime group) fails when a file
with `#[ignore]` tests is missing from the list, or a listed file is gone:

```bash
python3 -m unittest discover -s scripts/ci -p 'test_*.py'
python3 scripts/ci/check-live-suites.py
```

**Adding a live suite:** write it in Rust (scripts only start things: `AGENTS.md`,
"Tests are written in the language of the code they test") and add its row in the same change, in the group of the
part it tests, with every platform it supports.
