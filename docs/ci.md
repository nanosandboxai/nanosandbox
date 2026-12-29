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
| **Checks**: builds, unit tests, lints, the headless TUI and desktop suites | GitHub's runners; macOS jobs on the Mac mini | every commit of a pull request that is ready for review (never a draft), every push to `main`, by hand | in place |
| **Live**: the `#[ignore]`d suites that boot real microVMs | the project's own machines (Mac mini, Linux/KVM, Windows) | once after a merge to `main` or `release/**`, in the release process before publishing, by hand; never for a pull request's commits | not built yet; it will be the workflow "End-to-end tests (Linux, macOS, Windows)", and `e2e.yml` and `linux-kvm.yml` remain until then |

Today the self-hosted jobs are the four macOS jobs of `release.yml` (see
[release verification](release-verification.md), "The macOS runner"), the macOS
installer job of `checks-desktop.yml`, the macOS jobs of `e2e.yml` and
`deps-build.yml` (pushes to `main` and by hand), and `linux-kvm.yml` (by hand and
weekly, `[self-hosted, linux, kvm]`). Every macOS job runs on the Mac mini. GitHub's
Macs are only for code from outside, and while that Mac is down (below).

### Which code the Mac mini runs

The repository is public, so no self-hosted runner runs code from outside. The
Mac mini runs releases, pushes to `main`, runs started by hand, and pull requests
from branches of this repository, which only people with write access can push.
A fork's pull request and Dependabot's get a GitHub runner: the job chooses it in
`runs-on`, as `desktop-installer-macos` does. A fork could edit that line in its
own pull request, so the setting that every external contributor's run needs an
approval has to stay on, and nobody approves a run without reading its changes.
The other self-hosted machines run no pull request's code at all.

While that Mac is down, set the repository variable `MACOS_CHECKS_ON_GITHUB` to
`true`: the installer job then runs on GitHub's macOS runners. Otherwise it waits in the
queue, and "All checks" with it. A run that already waits has to be started again.

## The checks layer

`.github/workflows/ci.yml` runs the checks: the gates, then one reusable
workflow per group. Until the live layer replaces them, `e2e.yml` (on pull
requests it builds a guest kernel; its live macOS job, on the Mac mini,
runs on pushes to `main` and by hand) and
`release-windows.yml` (path-filtered pull requests) keep triggers of their
own. `windows-deps.yml` builds the native Windows dependencies (`krun.dll`,
`libkrunfw.dll`, `gvproxy.exe`) on pull requests that touch `windows/deps/`, and
publishes them on a `windows-deps-v*` tag. `windows-vm.yml` runs tests on the
Azure Windows 11 VM, by hand and, once the variable `WINDOWS_VM_ENABLED` is
`true`, nightly; never for a pull request.

| Job in `ci.yml` | Workflow | What it checks |
|---|---|---|
| `docs`, `models`, `agent-image-deps`, `version-drift` | (in `ci.yml`) | docs accuracy, the models registry, agent image dependencies, SDK version drift; they gate nothing |
| `runtime` | `checks-runtime.yml` | workspace check, the runtime, protocol, host, sandbox, gateway, ext4, platform and MCP broker crates (Linux, with libkrun), the host layer, the Windows host and backend crates (`sandbox` and `windows/crates/*` among them), the in-guest exec agent, Docker-only coverage, and that every live suite is listed |
| `tui` (needs `runtime`) | `checks-tui.yml` | `cargo test -p nanosb-cli`: the CLI and the headless TUI suite |
| `desktop` (needs `runtime`) | `checks-desktop.yml` | desktop core tests and IPC bindings (Linux), frontend and UI kit, the Windows desktop job, the desktop installer (Linux, and macOS on the Mac mini) |
| `sdk` (needs `runtime`) | `checks-sdk.yml` | every language SDK against the conformance harness, on Linux and Windows |
| `ci-ok` "All checks" | (in `ci.yml`) | passes only when every job above passed |

- If the runtime group fails, TUI, desktop and SDK are skipped and **All
  checks** fails. A skipped check is never a pass. If branch protection is
  added, require **All checks** only.
- **A draft pull request runs no checks**, in `ci.yml`, `e2e.yml`,
  `release-windows.yml` and `windows-deps.yml`. Open unfinished work as a draft
  (`gh pr create --draft`). "Ready for review" (`gh pr ready <number>`) starts
  them all, and so does every commit after that. "Convert to draft"
  (`gh pr ready --undo <number>`) cancels what still runs. To see the checks of
  a draft, start them by hand: `gh workflow run ci.yml --ref <branch>`.
- A new workflow with a `pull_request` trigger follows the same rule: the same
  `types`, and `if: ${{ !github.event.pull_request.draft }}` on every job that
  needs no other.
- On a draft, GitHub shows the jobs as skipped. That is not a pass: GitHub does
  not merge a draft, and marking it ready runs them.
- A new commit cancels its pull request's older run. A push to `main` or a
  manual run never cancels another run. A cancelled run has no **All checks**
  result, so only one that says success counts.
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
      - uses: actions/checkout@v7            # first: the action is in the checkout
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
| `$TMPDIR` | only the folders our scripts make there, by name: `nanosb-ci-bundle.*`, `nanosb-desktop.*`, `guest-test.*`, `nanosb-imgbuild.*`, `nanosb-fwbuild.*`, `nsb-e2e.*`. A new script that uses `mktemp -d` in a job here takes one of these names or adds its own to `OWN_TMP_PREFIXES` |
| Checkout | `git clean -ffdx`, submodules too (`target/`, `node_modules`, `dist/`) |
| Shared caches | emptied only when over their limit (below) |

| Cache | Folders under `$HOME` | Limit (input) |
|---|---|---|
| cargo | `.cargo/registry/{cache,src,index}`, `.cargo/git/{db,checkouts}` | 10 GB (`cargo-limit-gb`) |
| npm | `.npm/{_cacache,_npx,_logs}` | 5 GB (`npm-limit-gb`) |
| Go | `go/pkg/mod`, `Library/Caches/go-build`, `.cache/go-build` | 5 GB (`go-limit-gb`) |
| libkrun build | `.cache/nanosandbox/libkrun` (removed as a whole) | 5 GB (`libkrun-limit-gb`) |

The action stops no process and detaches no disk image. The runner ends a job's
orphan processes itself. A job that starts VMs or mounts a disk image must stop its
own VMs and detach its own image in a step of its own, by exact path, before the
clean-up, as `e2e-macos` does with its VMs. A folder with something still mounted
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
file or a source file with ignored unit tests (its note names the test), and
the live tests of the other language SDKs (`NANOSB_E2E=1`). Each row has the file, its group
(`runtime`, `tui`, `desktop`, `sdk`) and the platforms it runs on
(`macos`, `linux`, `windows`), tab-separated. A file that is not run has group
`none`, platforms `-`, and a note saying why (an issue number when it is
work to do).

`scripts/ci/check-live-suites.py` (in the runtime group) fails when a file
with live tests, in any of the languages, is missing from the list, when an SDK
has none, or when a listed file is gone. In the SDKs it looks at every source
file, whatever its name; the few that only support the live tests are named in
its `SDK_SUPPORT`:

```bash
python3 -m unittest discover -s scripts/ci -p 'test_*.py'
python3 scripts/ci/check-live-suites.py
```

**Adding a live suite:** write it in Rust, or in the SDK's language for an SDK
(scripts only start things: `AGENTS.md`,
"Tests are written in the language of the code they test"), and add its row in the same change, in the group of the
part it tests, with every platform it supports.

**Images.** Docker Hub refuses an address after 100 pulls in 6 hours, and the test
machines share theirs. So the tests take no image from it when these are set:

```bash
export NANOSB_TEST_HUB=mirror.gcr.io     # a copy of Docker Hub; read by live_common/hub.rs
export NANOSB_TEST_IMAGE=mirror.gcr.io/library/alpine:latest
export NANOSB_GIT_TEST_IMAGE=mirror.gcr.io/alpine/git:latest
```

A test that names an image of Docker Hub does so through `hub("node:22-alpine")`, also
for a `docker pull` in a guest. Only `cli_state_live`'s `a_short_name_is_docker_hubs`
asks Docker Hub itself, once in a run, and takes its refusal for an answer. The mirror
has what is used often; for another image look first that it is there.

A registry has a hiccup now and then. A suite pulls the image of its sandboxes before
the first one with `pull_once` (`live_common/images.rs`): once in a run, three tries, and
when none does it, every test fails with what the registry said. A try that fails is a
warning of the run, so that one which the product should have managed itself is seen.

### The SDKs' live tests

Seven SDKs (Python, TypeScript, Go, Ruby, Java, Kotlin, .NET) have three live
suites each: a smoke test, the
[live corpus](../sdk/conformance/README.md#the-live-corpus) and the first use
from an empty `NANOSB_HOME` (download, checksum, install, start, one command).
One command starts them, for all languages or for the ones named:

```bash
export NANOSB_RUNTIME_BIN=$PWD/target/release/nanosb-runtime   # macOS: signed with the hypervisor entitlement
export NANOSB_HOME=/tmp/nsb-live      # bin/gvproxy, libs/libkrunfw*, guest-bin/exec-agent
export NANOSB_TEST_IMAGE=public.ecr.aws/docker/library/alpine:3.22
python3 scripts/sdk/live.py           # all; one: python3 scripts/sdk/live.py go
python3 scripts/sdk/live.py --tools   # only look for the toolchains
```

- On Windows the runtime's files are in `NANOSB_DEPS_DIR` or `%NANOSB_HOME%\bin`,
  and the guest agent in `NANOSB_GUEST_BIN_DIR`, `guest-bin` or `bin`.
- It runs what `live-suites.tsv` lists for the language on this system, from a
  copy of `sdk/` in the temporary folder, and packs the runtime bundle for the
  first use itself.
- A missing helper, image or toolchain is a failure that names it, never a skip.
  Without `NANOSB_E2E=1`, which the script sets, the tests stay out of the unit
  run and say so.
- After a language that did not pass, the log of the helpers it started is
  printed too (`NANOSB_HELPER_LOG`).
- Every run has a random id (printed first), which is part of the name of every
  sandbox, volume and snapshot. After a language that did not pass, however it
  ended (a failure, a crash, the time limit, a cancelled run), what is left with
  exactly that id is removed, in `NANOSB_HOME` and in the home of the first use.
- It refuses your own `~/.nanosandbox` as `NANOSB_HOME`, unless you say
  `--real-home`.
- Three languages run at a time (`--jobs`), each with a helper of its own. A
  language has at most three sandboxes at once, of 1 vCPU and 256 MB each. It
  takes about a minute, plus the first build of Java, Kotlin, Go and .NET.
- The first use pulls the image into an empty home, once per language and run:
  use an image from a registry without a pull limit, not Docker Hub.
- Keep the path of `NANOSB_HOME` short (at most about 60 characters on macOS and
  Linux): the sockets of a sandbox are below it.

Toolchains, on the `PATH` of the user who runs the job (no sudo, no
administrator rights):

(Which action can bring one is not tried on our machines yet.)

| Language | Needs | A setup action can bring it |
|---|---|---|
| all, Python | Python 3.9 or newer (3.12 in the checks), as macOS has it; `--tools` says when it is older | put it in the image: `setup-python`'s builds are made for GitHub's own machines |
| TypeScript | Node.js 24 or newer | `actions/setup-node` |
| Go | Go 1.27 | `actions/setup-go` |
| Ruby | Ruby 2.6 or newer (3.3 in the checks) with minitest 5; on Windows with Fiddle (RubyInstaller) | put it in the image, as with Python |
| Java | JDK 21 or newer, Maven 3.9 | the JDK: `actions/setup-java`; Maven: in the image |
| Kotlin | JDK 21; `gradlew` fetches Gradle 9 | `actions/setup-java` |
| .NET | .NET SDK 8; on Linux ICU, or `DOTNET_SYSTEM_GLOBALIZATION_INVARIANT=1` | `actions/setup-dotnet` |

Also: `bash`, `curl`, `tar`, `ps` (procps; slim Linux images lack it, and the
clean-up after a failure then misses what left its process group) and `sha256sum`
or `shasum` (Linux, macOS), and `codesign` (macOS); Windows PowerShell 5.1 is part of Windows. Maven, Gradle,
NuGet and Ruby's minitest come from the internet on a first run unless their
caches are in the image.

### The upgrade suite

`crates/client/tests/upgrade_live.rs` proves that installing this version over
an old release loses nothing of the user's. **It has to pass on the three systems
before a version is tagged.** For each old release (`v0.3.0`: macOS and Linux;
`v0.4.0-rc5`: also Windows) it installs the published files into a home of its
own, makes there what a user of that release has with its programs (sandboxes of
`nanosb run`, `nanosb apply`, an SDK, the TUI and the desktop app, running and
stopped, a volume, a snapshot, a fork, a saved session), puts the new programs
over the old ones as the installer does, and runs a table of cases with them.
Each case prints `PASS` or `FAIL`; the test fails at the end with the list.
What can't be made with the old release is a failed case too (`prepared: …`), and the
rest goes on. On Linux a restart in place of what runs since the old release is
expected to be refused, and the way out that the refusal names is followed to its end.

```bash
NANOSB_HOME=<home> NANOSB_CLI=<nanosb> NANOSB_RUNTIME_BIN=<nanosb-runtime> \
  cargo test -p nanosb-client --test upgrade_live -- --ignored --nocapture --test-threads=1
```

| Variable | What it is |
|---|---|
| `NANOSB_RUNTIME_BIN`, `NANOSB_CLI` | the new programs (`NANOSB_CLI` defaults to `nanosb` beside the runtime); on macOS signed with `runtime/entitlements.plist` |
| `NANOSB_HOME` (macOS, Linux) | a folder with the new version's `bin/gvproxy`, `libs/` and `guest-bin/exec-agent`, as the other suites have it; only read |
| `NANOSB_DEPS_DIR` (Windows) | the folder with `krun.dll`, `libkrunfw.dll`, `libkrunfw.docker-netfilter`, `krun-init`, `gvproxy.exe` and `exec-agent` (default: beside the runtime) |
| `NANOSB_UPGRADE_CACHE` | where the old releases' files stay between runs (default: `nanosb-upgrade-cache` in the temp folder); a missing file is downloaded, and each is checked against its published SHA-256 |
| `NANOSB_TEST_IMAGE`; Windows: `NANOSB_GIT_TEST_IMAGE` | the image (default `library/alpine:latest`; `alpine/git`, as a project on the sandbox's own disk needs git) |
| `NANOSB_UPGRADE_KEEP=1` | leaves the home for a look at it |

It never runs the installers themselves (`install.sh` links into
`/usr/local/bin` and edits shell profiles): it lays their files out as they do.
When a new release becomes the one to upgrade from, add it to `Old` in
`crates/client/tests/upgrade/mod.rs` with the SHA-256 of its files. The desktop
app's own files are covered without a VM by
`desktop/src-tauri/tests/upgrade_stores.rs`, on files that the old release's
code wrote.
