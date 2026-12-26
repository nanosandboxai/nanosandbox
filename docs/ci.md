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
| `runtime` | `checks-runtime.yml` | workspace check, the runtime, protocol, host, sandbox, gateway, ext4, platform and MCP broker crates (Linux, with libkrun), the host layer, the Windows host crates, the in-guest exec agent, Docker-only coverage, and that every live suite is listed |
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
