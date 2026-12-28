# AGENTS.md

Guidance for AI coding agents (and humans) working in the **Nanosandbox** monorepo.

Nanosandbox runs AI coding agents inside hardware-isolated microVM sandboxes
(via [libkrun](https://github.com/containers/libkrun)). This monorepo contains
the `nanosb` CLI + TUI, the microVM runtime, the agent-aware sandbox SDK, the
protocol-first language SDKs, the registries, and the release/dependency
tooling.

## Definition of done: everything PASS, nothing partial (MANDATORY)

A check, test, device, capability, acceptance criterion or issue is either
**PASS / DONE** or it is **not finished**. "Partial", "mostly", "good enough"
and "known limitation" never count as done.

- Every item in a verification matrix, test plan, spike or issue checklist
  must reach **PASS**, including items labelled optional.
- An item that does not pass is **OPEN**: record it as `OPEN` (never
  `PARTIAL`) with the exact failure, the root cause if known, and the fix in
  progress or the issue tracking it, then keep working on it.
- Never close an issue, mark a task done, write a verdict or report success
  while any item under it is OPEN. A summary with OPEN items says plainly
  that the work is not finished.
- Never reach PASS by redefining the item (narrowing the test, moving it to
  "documented limitations", relabelling it optional or out of scope). Scope
  changes need an explicit user decision recorded in the issue.
- Upstream breakage (libkrun, libkrunfw, gvproxy, the OS) is a root cause,
  not a status: fix it in our fork, carry a patch, or contribute upstream.
- PASS means verified on the target platform (macOS, Linux, or the Windows
  test VM run as the normal user; see the `windows-vm-testing` skill), not
  reasoned about from code.
- The only stop short of PASS is a blocker only the user can remove
  (credentials, paid resources, access, a product decision): report it as
  BLOCKED with what is needed, and carry on with everything else.

## Repository layout

| Path | Contents |
|------|----------|
| `src/` | `nanosb` CLI + TUI (clap surface in `src/main.rs`, TUI in `src/tui/`) |
| `crates/protocol` | Versioned NDJSON protocol types (source of truth for the wire) |
| `crates/client` | `SandboxClient` + live conformance tests |
| `crates/conformance` | CI-safe protocol conformance harness |
| `crates/monitor` | Activity monitoring core: event schema, secret redaction, tamper-evident log (`nanosb-monitor`; no TUI, no FFI) |
| `crates/monitor-export` | Export of the activity log: OCSF mapping, archive to S3 / Google Cloud Storage / Azure Blob (`nanosb-monitor-export`; feature `monitor-export` of the CLI, not in the slim helper) |
| `fuzz` | cargo-fuzz targets for the parsers of guest-controlled bytes (own workspace, nightly) |
| `crates/commands` | Shared slash-command parser, `HELP_ENTRIES`, completion (no TUI, no FFI; used by the TUI and the desktop palette) |
| `crates/host` | Thin host layer: supervisor client + state, host prerequisite checks shared by `nanosb doctor` and the desktop's startup screen (`doctor`), shared agent create path, `nanosb apply` orchestration (`apply`, also the desktop's Import sandbox.yml), clone git workflow (`clone_ops`: `/sync`, `/apply`, `/discard`, `/mounts`, commit poller) and `/disk`/`/gc` scan (`disk`) shared by the TUI and the desktop (no TUI, no FFI) |
| `crates/mcp-broker` | Host-side OAuth sign-in and the MCP proxy for the desktop (no TUI, no FFI, no Tauri) |
| `runtime/` | MicroVM engine (libkrun FFI), OCI images; `runtime/crates/runtime-config` is the FFI-free config-types crate (re-exported as `runtime::config`) |
| `sandbox/` | Agent-aware sandbox SDK + `deploy` module + `sandbox.yml` parsing |
| `sdk/` | 8 language SDKs (Rust, Python, TypeScript/Node, Go, Ruby, Java, C#/.NET, Kotlin) + `conformance/` |
| `registries/` | Open-source MCP registry sources, agent VM images |
| `examples/` | Runnable sample sandboxes (`sandbox.yml`) across all agent types |
| `install-deps/` | Runtime dependency (libkrunfw + gvproxy) installer |
| `guest/crates/exec-agent` | In-guest exec agent (linux/aarch64, cross-compiled) |
| `guest/crates/ksensor-common` | Kernel-sensor binary record ABI (`#![no_std]`, no deps; shared by the eBPF programs, the relay and `crates/monitor`; own workspace, test from its directory), plus the sensor's pure decisions (tamper rules, argv packing), syscall tables, program/attach list and the BTF relocation resolver |
| `guest/crates/ksensor-ebpf` | eBPF kernel-sensor programs (`aya-ebpf`, target `bpfel-unknown-none`, nightly; own workspace). Built and embedded by `guest/crates/exec-agent/build.rs` |
| `desktop/` | Nanosandbox Desktop (Tauri 2 + Lit + Vite): `desktop/src` UI, `desktop/src-tauri` Rust core (`nanosb-desktop` workspace member; protocol client only, no FFI), `desktop/design/sketches` visual design |
| `ui/` | `@nanosandbox/ui`: the shared UI kit (design tokens + `nsb-*` Lit components, Lit as the only, peer, dependency), its gallery (`ui/gallery.html`) and size gate; consumed as TypeScript sources by `desktop/` |
| `docs/` | Protocol spec, ADRs, epics/plans, live-verification reports |
| `scripts/` | Install, packaging, and smoke-test scripts |
| `test/` | Tests of the installer scripts, and old shell CLI tests being moved to Rust (add no new ones) |

> Content under `runtime/deps/**` is **vendored/submodule** (libkrunfw, gvproxy).
> Do not edit or document files there.

## Build, test, and lint

```bash
# Build the CLI (debug): binary at target/debug/nanosb
cargo build -p nanosb-cli

# Build the CLI (release)
cargo build --release -p nanosb-cli

# TUI + CLI tests (no TTY, no VM) — runs in CI
#   nanosb-cli includes the headless TUI suite (src/tui/tests.rs, ratatui TestBackend)
cargo test -p nanosb-cli
cargo test -p sandbox -p gateway -p nanosb-monitor -p nanosb-monitor-export
cargo test -p runtime --lib

# Workspace checks (what CI runs)
cargo check -p nanosb-cli -p sandbox -p gateway -p runtime -p nanosb-monitor -p nanosb-monitor-export

# Assert crates stay libkrun-free with --no-default-features (CI runs this)
scripts/check-no-ffi.sh sandbox nanosb-host nanosb-commands nanosb-desktop nanosb-mcp-broker

# Desktop app: Rust core tests (also regenerate desktop/src/ipc/bindings via ts-rs).
# CI runs them with HOME set to a fresh temp dir and fails if anything lands in
# $HOME/.nanosandbox: tests must never write into the real home.
cargo test -p nanosb-desktop
cargo clippy -p nanosb-desktop --all-targets --no-deps -- -D warnings
# MCP sign-in broker crate (CI runs both, isolated HOME; the live discovery
# test is #[ignore]d and stays out)
cargo test -p nanosb-mcp-broker
cargo clippy -p nanosb-mcp-broker --all-targets --no-deps -- -D warnings
# Desktop app: frontend tests (Vitest) and production build (tsc + vite)
npm --prefix desktop ci && npm --prefix desktop test
npm --prefix desktop run build
# UI kit (@nanosandbox/ui): Vitest + happy-dom, then tsc + library build +
# the 32 KB gz size gate (whole kit, Lit excluded)
npm --prefix ui ci && npm --prefix ui test && npm --prefix ui run build
# Desktop app: browser tests (Playwright, against its own `vite` on port 1431,
# never the `tauri dev` server on 1420, + a test-only IPC stub
# injected by desktop/e2e/support — the app itself has no mock;
# needs Playwright's Chromium and WebKit: `npx --prefix desktop playwright install chromium webkit`;
# the `webkit` project runs the field/overlay specs: `--project=webkit`)
npm --prefix desktop run test:e2e

# Format and lint
cargo fmt --all
cargo clippy --workspace -- -D warnings
```

Opt-in / environment-dependent checks:

```bash
# Build the libkrun static library (first time, requires submodules)
runtime/scripts/build-libkrun.sh

# Scripted VM end-to-end test (requires libkrun/gvproxy + a codesigned binary)
NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
  cargo test -p nanosb-cli tui::vm_test -- --ignored --nocapture

# Docker-only modules must stay at 100% line coverage (CI job `docker-coverage`).
# Needs cargo-llvm-cov + the llvm-tools component (use rustup's toolchain).
cargo llvm-cov --lib -p runtime --json --output-path cov-runtime.json
(cd guest/crates/exec-agent && cargo llvm-cov --lib --json --output-path ../../../cov-guest.json)
python3 scripts/ci/check-coverage.py --json cov-runtime.json cov-guest.json --require \
  guest/crates/exec-agent/src/docker_plan.rs \
  guest/crates/exec-agent/src/workload_user.rs \
  runtime/crates/runtime/src/firmware.rs

# Kernel-sensor record ABI (own workspace, no_std)
(cd guest/crates/ksensor-common && cargo test)

# eBPF kernel sensor (guest/crates/ksensor-ebpf, own workspace): needs the
# nightly pinned in its rust-toolchain.toml with rust-src, and bpf-linker
# (same LLVM major as that nightly). Install both with:
scripts/ci/install-ksensor-ebpf-toolchain.sh
# exec-agent's build.rs builds it for every Linux target (the macOS host gets
# an empty object); KSENSOR_EBPF_TOOLCHAIN=<name> picks another toolchain,
# KSENSOR_EBPF_OBJECT=<file> uses a prebuilt object. By hand
# (bpf_target_arch = the guest arch):
(cd guest/crates/ksensor-ebpf && \
  RUSTFLAGS='--cfg bpf_target_arch="aarch64" -C debuginfo=2 -C link-arg=--btf' \
  cargo +nightly-2026-12-21 build --release --target bpfel-unknown-none -Z build-std=core)
# Where the sensor's overhead goes, in one proc-off guest (informational;
# writes ksensor-profile.md): the overhead workloads with nothing loaded, in
# the init's cgroup set-up, with every program attached, and per-program
# run counts and times. KSENSOR_PROFILE_VARIANTS="name=prog1,prog2" adds a
# variant without those programs. Same needs as ksensor-runcount.sh.
#   runtime/scripts/ci/monitoring/ksensor-profile.sh target/debug/nanosb [runs]
# Where the exec throughput gate's time goes in the guest (informational;
# writes exec-throughput-perf.md): `perf record -a` (cpu-clock) inside a
# proc-off and a proc-on sandbox while the gate's stream runs; needs the
# network for `apk add perf`. The Linux/KVM workflow's workflow_dispatch
# input `only` ("profile perf supperf overhead throughput") runs just those steps.
#   runtime/scripts/ci/monitoring/exec-throughput-perf.sh target/release/nanosb [MiB] [runs]
# Where the host supervisor's time goes (informational; Linux, needs perf;
# writes supervisor-perf.md): perf on a proc-on sandbox's supervisor during
# the overhead gate's `real` workload and the throughput gate's stream.
#   runtime/scripts/ci/monitoring/supervisor-perf.sh target/release/nanosb [runs]
# Resolve the sensor's relocation table against a real kernel's BTF (a copy
# of a guest's /sys/kernel/btf/vmlinux); skipped when the variable is unset.
(cd guest/crates/ksensor-common && KSENSOR_TEST_BTF=/path/vmlinux.btf cargo test real_kernel)
# Run the relay in a guest without a running sensor (proc layer off), frames
# to a file (hello v2 first) instead of the host; 3>file receives the ready byte:
#   exec-agent monitor --to-file /agent/frames.bin 3 3>/tmp/ready
# Build-time only: NANOSB_RELAY_TEST=error|exit|vanish|freeze|nodrain|hang|noheartbeat|nohello|early|nofifo|nocpu makes
# the relay fail on cue (runtime/scripts/ci/monitoring/relay-failure-e2e.sh).
# Such a build prints "relay test hook"; release.yml, release-windows.yml and
# scripts/sdk/build-runtime-bundle.sh refuse it. Never export it for a release.

# In-guest exec-agent as CI runs it (job `exec-agent`; excluded from the workspace,
# so run from its own directory). Needs both musl targets via rustup, and the
# eBPF toolchain above (build.rs builds the sensor for Linux targets).
(cd guest/crates/exec-agent && cargo test)   # lib, bin and doc tests; tests that need root say SKIPPED
# (run by scripts/guest-test.sh, by CI's root step and by unix_disk_live)
(cd guest/crates/exec-agent && RUSTFLAGS="-D warnings -C linker=rust-lld" \
  cargo build --release --target aarch64-unknown-linux-musl)   # and x86_64-unknown-linux-musl

# Cloud archive against a real or emulated bucket (credentials from the environment)
NANOSB_TEST_EXPORT_CONFIG=/path/export.yml \
  cargo test -p nanosb-monitor-export --test live -- --ignored

# Fuzz the supervisor's guest-input parsers (nightly + cargo-fuzz; CI runs
# each for 60 s in .github/workflows/monitor-fuzz.yml). Targets: net_datagram,
# exec_v2_decoder, exec_tap, redact_stream, ksensor_records, relay_frames,
# fs_records. cargo-fuzz runs the `cargo` on PATH: put the
# nightly toolchain's first if `cargo` is not rustup's proxy.
(cd fuzz && cargo +nightly fuzz run exec_tap -- -max_total_time=60)

# Every live (#[ignore]) suite is listed with its group (CI runs this; docs/ci.md)
python3 -m unittest discover -s scripts/ci -p 'test_*.py'
python3 scripts/ci/check-live-suites.py
# Every job on the Mac mini cleans it before and after (CI runs this; docs/ci.md)
python3 scripts/ci/check-clean-runner.py
# Protocol conformance harness
cargo build -p nanosb-conformance

# Local PTY smoke harness (launch + /help only — NOT the TUI test suite)
scripts/tui-smoke.sh

# Desktop update manifest builder (signature checks, no network)
python3 -m unittest discover -s scripts/desktop -p 'test_*.py'

# Desktop app in dev mode (needs a GUI session; Linux needs the WebKitGTK
# packages CI installs: libwebkit2gtk-4.1-dev, libsoup-3.0-dev, …). A dev
# build installs no runtime files: a scratch NANOSB_HOME needs
# guest-bin/exec-agent, libs/libkrunfw.5.dylib (.so.5 on Linux) and
# bin/gvproxy beside the helper (copy them from ~/.nanosandbox or run
# scripts/install.sh), else sandboxes can't start.
npm --prefix desktop run tauri dev


# Desktop VM end-to-end test (real runtime + microVM; like tui::vm_test)
NANOSB_BINARY_PATH="$PWD/target/release/nanosb-runtime" \
  cargo test -p nanosb-desktop --test e2e_vm -- --ignored --nocapture

# Desktop installers: stage the runtime bundle (tarball or a $NANOSB_HOME-like
# dir) as sidecars/resources, then build with the bundle config. macOS signs
# with APPLE_SIGNING_IDENTITY ("-" = ad-hoc + hypervisor entitlement).
scripts/desktop/bundle-sidecars.sh dist/nanosandbox-runtime-darwin-arm64.tar.gz
APPLE_SIGNING_IDENTITY=- npm --prefix desktop run tauri -- build \
  --config src-tauri/tauri.bundle.conf.json --bundles app,dmg \
  -- --profile desktop-release   # Linux: --bundles deb,appimage; profile: fat LTO + opt-level z (exe <= 25 MB; Windows 22 MB)
# Windows (Git Bash; Rust 1.100.1): stage nanosandbox-runtime-windows-amd64.zip or
# "$USERPROFILE/.nanosandbox" the same way, then --bundles nsis -- --profile
# desktop-release (unsigned, per-user)
# Windows desktop installer scripts (scripts/desktop/*-desktop.ps1): Pester 5
# unit tests (any pwsh), then a real install/uninstall of a built setup.exe
# (Windows only, a profile without the app installed; CI desktop-windows)
pwsh -NoProfile -Command "Invoke-Pester -Path test/desktop-installer.Tests.ps1 -Output Detailed"
pwsh -NoProfile -File test/test_desktop_installer.ps1 -Setup <built -setup.exe>
# In-guest exec-agent tests (aarch64 musl build; runs in an alpine container on
# macOS). Needs: rustup target add aarch64-unknown-linux-musl; installs the
# eBPF toolchain unless KSENSOR_EBPF_TOOLCHAIN / KSENSOR_EBPF_OBJECT is set
scripts/guest-test.sh

# Terminal latency / throughput harness (VM-free; numbers go to docs/reports/)
cargo test -p nanosb-cli --lib tui::latency_test -- --nocapture --test-threads=1
```

The desktop UI must look like `desktop/design/sketches/index.html` (the
binding visual spec). A UI change re-captures the affected pairs in
`desktop/design/parity/` and keeps that folder's list of remaining
differences current.

### Desktop UI

Rules for any work in `desktop/src`, `ui/` or `desktop/design/` live in the
project skill `.claude/skills/nanosandbox-desktop-ui/SKILL.md` (human version:
[`docs/desktop-ui.md`](docs/desktop-ui.md)); read it first.

- Sketch first: `desktop/design/sketches/{index,ui-kit}.html` are binding.
- Build with the shared kit `ui/` (`@nanosandbox/ui`, per-component imports);
  a missing control is added to the kit, not hand-rolled in the app.
- Row rule: in every Settings section and form, the label (and its help) sits
  on the left and the control at the right end of an `nsb-row`.
- Notifications: report through `notify()` / `notifyError()`
  (`desktop/src/{notices,errors}.ts`), never a page toast or inline
  "saved" / action-error strip.

## Tests are written in the language of the code they test (MANDATORY)

A test uses the language its subject is developed in: Rust for the runtime,
CLI, TUI, desktop core and guest agent; TypeScript for the desktop UI and the UI
kit; each SDK's own language for that SDK. This holds for unit, integration and
end-to-end (live) tests alike.

- **Scripts only start things.** A shell or PowerShell script (and a workflow
  step) may set up a machine, build, set environment variables, and start one or
  several processes or test programs. It holds no test cases: no assertions on
  output, no parsing of `state.json`, no pass/fail counting. It passes on the
  exit code of what it started.
- **Operating system differences live in the test**, as `cfg!(windows)` or a
  helper, not in a `.sh` and a `.ps1` copy of the same test.
- **The one exception: the script is the product.** What users run as a script
  (`install.sh`, `install-desktop.ps1`, …) is tested in that script's language,
  and Python tooling under `scripts/` with `unittest`.
- **A new live suite** is a Rust `#[ignore]`d test listed in
  `scripts/ci/live-suites.tsv` ([`docs/ci.md`](docs/ci.md)).
- **Never add to an old test script.** Those that remain (`test/*.sh`,
  `scripts/tui-smoke.sh`, …) are being moved to Rust:
  `docs/superpowers/plans/2026-12-26-e2e-fixes-and-rust-tests.md`. Changing
  behaviour one of them covers means moving that case to Rust in the same change.

## Tests change with the code (MANDATORY)

Every change to behaviour (a new feature, a changed one, a removed one, a fix)
updates its tests in the same change, both the unit tests and the end-to-end
(live) suites. No test may describe a product that no longer exists.

- **Before you finish, look for the tests of what you changed.** Search every
  test of the repository for the command, flag, field, message, status value,
  path or function you touched, including the `#[ignore]`d live suites, the
  desktop's Vitest and Playwright tests and the SDK conformance scenarios.
  Pull request checks do not run the live suites, so green checks do not show
  that they are still right.
- **New behaviour:** add a unit test, and an end-to-end test when it can be seen
  through the CLI, TUI, desktop, SDK or a running sandbox.
- **Changed behaviour:** change the test to the new behaviour. Do not keep the
  old expectation beside it.
- **Removed behaviour:** remove its tests, helpers, fixtures, CI steps and
  `scripts/ci/live-suites.tsv` row with it.
- **Only a change of the product justifies changing or removing a test.** Name
  that change in the commit message. A test that fails while its feature still
  exists is a bug to fix, never a test to delete, skip or weaken (see
  "Definition of done").
- **Run what you changed.** A live suite you could not run on a platform it lists
  is reported as not run there, never as passing.

A quick search before finishing:

```bash
git grep -nE '<the command/flag/field/message you changed>' -- \
  '*test*' '*spec*' '*e2e*' sdk/conformance crates/conformance scripts/ci/live-suites.tsv
git grep -nE '<the same>' -- '*.rs' | grep -v runtime/deps   # unit tests live inside the sources
```

## TUI is tested in Rust (MANDATORY)

The TUI is Rust, so its behavior MUST be covered by the Rust test harness under
`src/tui/` — not only by the shell scripts. `scripts/tui-smoke.sh` is a PTY
launch smoke check, never the primary TUI coverage.

- **Frames, layout, styling** — render with `ratatui::backend::TestBackend` and
  assert on the buffer text and per-cell styles. Helpers live in
  [`src/tui/tests.rs`](src/tui/tests.rs) (`render_screen` / `render_backend`).
  No TTY, no VM.
- **Commands, keybindings, events** — drive `handle_command` / `handle_event`
  from `#[tokio::test]`, plus the synthetic event loop, in the same file.
- **End-to-end lifecycle** (create → connect → send → reconnect → stop → restart → kill over the
  real supervisor + in-guest exec channel) — [`src/tui/vm_test.rs`](src/tui/vm_test.rs).
  `NANOSB_BINARY_PATH` MUST point at a codesigned `nanosb` binary (the supervisor
  is spawned from it; an unset/wrong path makes the panel never connect):
  ```bash
  NANOSB_BINARY_PATH="$PWD/target/release/nanosb" \
    cargo test -p nanosb-cli tui::vm_test -- --ignored --nocapture
  ```

Every TUI change — a new slash command, keybinding, layout/grid, panel state, or
theme — MUST add or update Rust tests under `src/tui/tests.rs` (or
`vm_test.rs`) in the same change, and they MUST pass. Shell harnesses are
additive only.

## Conventions

- **Rust edition 2021.** Match the existing style in the file you are editing.
- **Single version source of truth.** The canonical version lives in the root
  `VERSION` file. `scripts/set-version.sh <semver>` writes it there and rewrites
  every component manifest that carries a version (root `Cargo.toml`
  `[workspace.package] version`, the workspace-member entries in `Cargo.lock`,
  `sdk/python/pyproject.toml`, `sdk/typescript/package.json`, `sdk/java/pom.xml`,
  `guest/crates/exec-agent/Cargo.toml` and its `Cargo.lock`, the desktop app's
  `desktop/package.json`, `desktop/package-lock.json` and
  `desktop/src-tauri/tauri.conf.json`, and the UI kit's `ui/package.json` and
  `ui/package-lock.json`, plus the linked `../ui` entry in
  `desktop/package-lock.json`). Member crates use
  `version.workspace = true`. Exception: `guest/crates/exec-agent` is excluded
  from the workspace (linux-only, cross-compiled) and carries its own version.
- **Never suppress type errors** (`as any`, `@ts-ignore`, `unwrap_or_default`
  used to hide a real error, etc.). Fix the cause.
- **Keep changes minimal and focused.** Do not refactor unrelated code in the
  same change. Fix bugs minimally; never refactor while fixing.
- **Atomic commits.** One logical change per commit, with a conventional-commit
  subject (`feat:`, `fix:`, `chore:`, `docs:`, `ci:`) matching existing history.
- Never commit unless the user asked for it.
- **Resolve every merge conflict (MANDATORY).** All conflicts in a PR or branch
  MUST be resolved before merge — never merge with conflict markers, and never
  resolve by dropping a side. Resolve by combining both sides so **no new or
  existing feature is broken**; after resolving, re-run the affected builds,
  tests, and linters (and regenerate generated files such as `Cargo.lock`) to
  prove nothing regressed.

## Versioning and releases (MANDATORY)

The canonical version is the root `VERSION` file; `scripts/set-version.sh <semver>`
propagates it to every manifest (see "Single version source of truth" above).
The release pipeline (`.github/workflows/release.yml`) is **tag-driven**: pushing
a `v*` tag runs `scripts/set-version.sh` with the tag's version and publishes all
artifacts under that version. Never hand-edit a single manifest.

### Choose the bump from the largest change in the release

We follow SemVer, applied pre-1.0 (`0.y.z`). Pick the highest level that **any
single change** in the release warrants. It is decided by the *furthest-reaching*
change, not by the number of changes and not by an average.

| Bump | When any single change qualifies | Examples |
|------|----------------------------------|----------|
| **MAJOR** `X.0.0` | Breaking change to a **stable public contract** | `SandboxSpec` / wire-protocol break; removing or renaming a CLI command/flag; removing a `sandbox.yml` field or changing its type incompatibly; an install-layout change that breaks existing installs; dropping a supported platform |
| **MINOR** `0.Y.0` | **Backward-compatible** new surface, or a notable behavior / milestone change | new CLI command/flag; new `sandbox.yml` field; new platform, SDK, or agent; a security-model or release-pipeline overhaul |
| **PATCH** `0.0.Z` | **Backward-compatible** fix with no new surface | bug fix; documentation-accuracy correction; dependency bump; internal refactor |

Rules:

- **Furthest-reaching wins.** One breaking change in an otherwise fix-only release
  is still a MAJOR-class release.
- **Pre-1.0 exception.** While the version is `0.y.z`, breaking changes take a
  **MINOR** bump. Reserve `v1.0.0` for when you deliberately declare the public
  surface stable. Call out every breaking change in the release notes.
- **1.0 gate.** Promote `0.x` → `1.0.0` only once the wire `SandboxSpec`, the
  `nanosb` CLI surface, and the `sandbox.yml` schema are frozen and
  version-compatible across all three front doors (local, cloud node agent,
  containerd shim).
- **Docs move with the version.** Update every doc that states the current
  version (install examples, component READMEs) in the same change. Leave purely
  historical references (e.g. "in v0.2.0 we changed X") intact.

### Cutting a release

1. `scripts/set-version.sh <X.Y.Z>` — writes `VERSION` and every manifest, including
   intra-workspace `{ version, path }` pins; then `scripts/test-set-version.sh` must pass.
   Also run `scripts/set-sdk-version.sh <X.Y.Z>` for the Ruby/Dotnet/Kotlin SDK manifests
   and confirm `scripts/set-sdk-version.sh --check` reports no drift (the `version-drift` gate in `ci.yml`).
2. Commit `VERSION` + all manifests together (`chore(release): vX.Y.Z`).
   Before tagging, the upgrade suite (`crates/client/tests/upgrade_live.rs`,
   `docs/ci.md`) has passed on all three systems. Then dry-run the pipeline from the branch:
   `gh workflow run release.yml --ref <branch> -f dry_run=true -f version=X.Y.Z`
   runs every build job, the desktop ones included, and publishes nothing
   (`docs/release-verification.md` §7).
3. `git tag vX.Y.Z && git push origin vX.Y.Z` — the tag triggers
   `release.yml`, which builds and publishes the release (assets, checksums,
   install scripts). A stable tag also moves the desktop update manifest
   (`latest.json` on the `desktop-stable` release) when the updater key
   secret is set; see `docs/desktop.md` (Release).
4. Verify the published assets and write release notes that summarize the changes
   and call out any breaking change. The desktop installers (`.dmg`, `.deb`,
   `.AppImage`) are attached afterwards by the `publish-desktop` job and are
   **best-effort until a release dry run has exercised the desktop jobs**: a
   desktop build failure leaves the CLI/SDK/runtime release intact but without
   installers — say so in the release notes when they are missing.

## Documentation is part of the change (MANDATORY)

**Any change or refactor MUST update the documentation it affects, in the same
change.** Documentation is not a follow-up task.

Before you consider a change complete, search for and update every affected
first-party document:

1. **Root** [`README.md`](README.md) — repository layout, install, CLI surface,
   `sandbox.yml`, platform support.
2. **Component READMEs** — [`runtime/README.md`](runtime/README.md),
   [`sandbox/README.md`](sandbox/README.md),
   [`registries/README.md`](registries/README.md),
   [`install-deps/README.md`](install-deps/README.md).
3. **SDK docs** — [`sdk/README.md`](sdk/README.md) and `sdk/<lang>/README.md`.
4. **Docs** — everything under `docs/**/*.md` (protocol spec, ADRs,
   live-verification reports).
5. **This file** — `AGENTS.md`, if conventions, layout, or commands change.

The rule, concretely:

- If you add/remove/rename a **CLI command or flag**, update the README CLI/flag
  lists — the surface is defined in `src/main.rs`.
- If you add/remove a **`sandbox.yml` field**, update the README config example —
  the schema is defined in `sandbox/crates/sandbox/src/config/file.rs`.
- If you change a **config field, env var, file path, default, or platform
  support statement**, update every doc that mentions it.
- Remove or correct any doc that describes behavior the code no longer has
  (stale docs are treated as bugs).
- Mark superseded design/plan docs with a clear **superseded** note rather than
  leaving them misleading.

A quick self-audit before finishing:

```bash
git diff --name-only            # what changed
grep -rn "<the symbol/command/field you changed>" --include='*.md' . \
  | grep -v runtime/deps
```

Vendored content under `runtime/deps/**` is out of scope.

### Web documentation sync (MANDATORY)

The public documentation site (`https://nanosandboxai.github.io`) is a separate
repository: `nanosandboxai/nanosandboxai.github.io`, with its Markdown sources
under `content/docs/**/*.md`. **Every change that alters the CLI surface,
`sandbox.yml` schema, environment variables, defaults, or user-visible behavior
MUST also update the corresponding page(s) there** — repo docs and web docs move
together, never as a follow-up.

Minimum web-doc touch-points for a new/renamed surface:

- New/changed **CLI command or flag** → `content/docs/cli/commands.md` and, for
  global flags, `content/docs/cli/global-flags.md`.
- New/changed **`sandbox.yml` field** → `content/docs/cli/configuration.md`.
- New/changed **env var or admission/resource behavior** →
  `content/docs/cli/tui-mode.md` and `content/docs/architecture/resource-management.md`.
- New **concept or subsystem** → a page under `content/docs/architecture/`,
  registered in that folder's `_meta.json`.

Do not merge a feature whose web docs are missing. When a feature spans both
repositories, open the web-docs change in the same PR series and link it from the
primary issue/PR.

## libkrun fork — check for new changes on every runtime change (MANDATORY)

The runtime boots via a **fork** of libkrun — `nanosandboxai/libkrun`, branch
`nanosandbox` — whose revision is pinned by `LIBKRUN_SHA` in
[`runtime/scripts/build-libkrun.sh`](runtime/scripts/build-libkrun.sh) and built
into `libkrun.a` (linked by `runtime/crates/libkrun-sys`). The fork carries
nanosandbox commits on top of a pinned upstream tag: the guest-init hooks
(`KRUN_NEXT_MODE`, `KRUN_EXTRA_MOUNTS`, `KRUN_NET_CONFIG`, `KRUN_EXEC_AGENT`,
`NANOSB_ENV_FILE`, `KRUN_SCRUB_ENV`, `KRUN_MONITOR`, `KRUN_MONITOR_CGROUPS`: the
cgroup controllers init enables for a monitored workload next to `cpu`,
`cpuset,pids` without Docker, unset (all) with it) and
macOS virtiofs hardening. The macOS/Linux build stays on the fork's
`nanosandbox` branch (v1.19.5); never move it to the fork's `main`
(libkrun 2.0, which no build uses), and never put `nanosandbox` commits there.

Windows does not use the fork. `krun.dll` is built in `nanosanbox-win`
(`deps/build-libkrun.ps1`) from upstream `containers/libkrun` at a pinned
commit plus the patch files in `deps/libkrun-patches/`; this repository
pins `nanosanbox-win` by `rev` (`runtime/crates/runtime/Cargo.toml`,
`desktop/src-tauri/Cargo.toml`, the same commit in both).

**Every change to libkrun MUST live in the fork (`nanosandboxai/libkrun`), never
as a build-time patch of a vendored checkout and never only on a local machine.**
We own the fork, so a libkrun change is a commit on it: develop on a fork feature
branch off `nanosandbox`, push it, and (once verified on Linux/KVM and reviewed)
merge to `nanosandbox` and bump `LIBKRUN_SHA` here. Record the branch/commit in
[`runtime/scripts/patches/README.md`](runtime/scripts/patches/README.md). Do not
add `.patch` files under `runtime/scripts/patches/` that re-implement a fork
change, and do not edit `runtime/deps/**`. The only build-time edits allowed are
the idempotent, regenerable overlays already documented (musl statx, libkrunfw
netfilter) — new behavior goes in the fork.

Before you touch the VM boot path, the guest init, vsock/console/networking FFI,
or any pinned-libkrun feature, you MUST:

1. **Check the fork for newer work** — compare the pinned SHA against the fork's
   `nanosandbox` branch and upstream:
   ```bash
   gh api "repos/nanosandboxai/libkrun/commits?sha=nanosandbox&per_page=20" \
     --jq '.[] | "\(.sha[0:8]) \(.commit.message | split("\n")[0])"'
   ```
   to see whether the feature you need already exists, or a change you depend on
   moved. Validate the new feature against our changes before adopting it.
2. **Keep the init-hook contract in sync.** Our runtime sets the init env vars in
   `runtime/crates/runtime/src/runtime/libkrun.rs`; the fork's init reads them in
   `src/init_blob/init/init.c` on the `nanosandbox` branch. A rename or format
   change on either side must move both sides together.
3. **Bump deliberately.** When you bump `LIBKRUN_SHA`, commit on the fork's
   `nanosandbox` branch, rebuild with `runtime/scripts/build-libkrun.sh`, record
   the new commit in
   [`runtime/scripts/patches/README.md`](runtime/scripts/patches/README.md), and
   re-verify boot/exec on the Linux/KVM host.
4. **Before a PR, every pin is pushed and on its branch.** A PR that changes or
   depends on a pin opens only once each pinned commit is on GitHub, on the
   branch it belongs to: `LIBKRUN_SHA` on the fork's `nanosandbox`, and the
   `nanosanbox-win` `rev` on that repository's `main`. A pin that exists only
   on someone's machine, or only on a side branch, blocks the PR. Check both:
   ```bash
   sha=$(sed -n 's/^LIBKRUN_SHA=.*:-\([0-9a-f]*\)}"/\1/p' runtime/scripts/build-libkrun.sh)
   gh api "repos/nanosandboxai/libkrun/compare/nanosandbox...$sha" --jq .status
   rev=$(sed -n 's/.*nanosanbox-win", rev = "\([0-9a-f]*\)".*/\1/p' desktop/src-tauri/Cargo.toml)
   gh api "repos/nanosandboxai/nanosanbox-win/compare/main...$rev" --jq .status
   # "identical" or "behind": on the branch. "ahead" / "diverged", or 404
   # (not on GitHub): push or merge it to that branch first.
   ```

### libkrunfw (guest kernel firmware) — upstream submodule + Docker overlay

`runtime/deps/libkrunfw` is the **upstream** `containers/libkrunfw` submodule
(gitlink-pinned; not a fork). Docker Tier-2 bridge networking needs netfilter/
bridge/NAT options that upstream disables, so the build carries an idempotent
config overlay instead of a fork:

- `runtime/scripts/ci/enable-docker-netfilter.py --all` rewrites the five
  `config-libkrunfw_*` files in the submodule (flips `not set`/`=m` to `=y`,
  appends absent options).
- `runtime/scripts/ci/check-docker-netfilter-config.py` proves the overlay took
  effect: `--configs` checks the five source configs before `make`, and
  `--built <path>` checks the resolved kernel `.config` after `make`. It fails
  when any Docker "Generally Necessary" or Epic 8 §5 option is missing or `=m`.
- Both run in `runtime/scripts/build-all.sh` (`build_libkrunfw`) and in the
  kernel-bundle steps of `.github/workflows/{deps-build,release}.yml`, around
  `make kernel.c`.
- `runtime/scripts/ci/fetch-kernel-tarball.sh` pre-downloads and sha256-verifies
  the pinned `linux-6.12.76.tar.xz` (the libkrunfw Makefile skips its own
  download when the tarball already exists), making the build deterministic and
  offline-capable after the first fetch.
- `runtime/scripts/ci/write-netfilter-marker.sh <built .config> <marker>` runs
  right after `--built` passes (in `build-all.sh` and the kernel-bundle steps of
  the workflows) and writes the `libkrunfw.docker-netfilter` marker (content: the
  kernel version from the `.config` header). The bundle and `install-deps` copy
  it next to `libkrunfw*`; `runtime::firmware` (`NETFILTER_MARKER`,
  `docker_netfilter_supported()`) gates the `docker_bridge` capability, the
  bridge create-time check, and the guest pre-check on it. Keep the marker name
  in sync across the script, workflows, installer and `firmware.rs`.
- The activity-monitoring (eBPF kernel sensor) overlay works the same way:
  `runtime/scripts/ci/enable-activity-ebpf.py` (on: `SECURITY`, `BPF_LSM` with
  `bpf` appended to `CONFIG_LSM`, `BPF_JIT` + `BPF_JIT_ALWAYS_ON`, uprobe/BPF
  events, tracepoints, ftrace with direct calls (arm64 via call ops), DWARF
  `DEBUG_INFO` + `DEBUG_INFO_BTF`; off: `AUDIT`, `AUDITSYSCALL`; kept off:
  `MODULES`, `KEXEC` + `KEXEC_FILE`, `DEVMEM`, `DEVPORT`, `PROC_KCORE`, `MAGIC_SYSRQ`,
  `DEBUG_FS`, `KPROBES`, aarch64 `COMPAT`, and `RT_GROUP_SCHED`, on in x86_64
  upstream, which sets the relay's realtime tick thread against the cgroup v2
  `cpu` controller), `check-activity-ebpf-config.py`
  (`--configs` / `--built`; `--built` catches an option `olddefconfig` dropped
  for a missing dependency), its tests `test_activity_ebpf.py`
  (`python3 -m unittest discover -s runtime/scripts/ci -p 'test_activity_ebpf.py'`;
  run by the `rust` job of `checks-runtime.yml`; they fail without the libkrunfw submodule
  unless `NANOSB_ALLOW_NO_SUBMODULE=1`),
  and the `libkrunfw.activity-ebpf` marker (written by `write-netfilter-marker.sh`
  after `--built` passes: the kernel version, then `overlay-revision=<N>`, from
  `OVERLAY_REVISION` in `enable-activity-ebpf.py`; raise it together with
  `runtime::firmware::EBPF_OVERLAY_REVISION` when the runtime starts to depend
  on an overlay change, so that a firmware from an earlier overlay refuses the
  `proc` layer at create). BTF needs `pahole` (the `dwarves` package) in every
  kernel build: the `install-deps-*.sh` scripts, both workflows and the macOS
  builder install it. It runs next to the netfilter overlay in `build-all.sh`
  and the kernel-bundle steps of both workflows. The installers and the runtime
  bundle ship the marker, and `runtime::firmware::kernel_sensor_supported()`
  gates the `kernel_sensor` capability and the `proc` layer on it and on its
  overlay revision. It replaced
  the audit overlay; the old `libkrunfw.activity-audit` marker enables nothing
  and the installers remove it.
- The CI cache key includes the submodule tree and the enable/check/marker scripts, so a
  script change invalidates cached kernels.
- Windows: `libkrunfw.dll` is built in `nanosanbox-win` (`deps/libkrunfw/build-dll.sh`)
  with copies of the same three scripts (plus the `*_LEGACY` xtables switches its
  Linux 7.3 kernel needs); the deps zip ships the marker next to the DLL, where
  `runtime::firmware` looks on Windows (the WHP support files directory). A change
  to the scripts here must be copied there.
- The submodule working tree is expected to be dirty after a build; never commit
  those config edits upstream. Re-run `git submodule update` to reset, then
  rebuild (the script re-applies them).

## Runtime compatibility: local + cloud MUST always stay compatible (MANDATORY)

The `nanosb` runtime is one engine behind three front doors, and they must
**always** stay mutually compatible and version-compatible:

- **Local (personal machine):** the `nanosb` CLI (`nanosb run`, `nanosb
  supervise`, `nanosb apply` + `sandbox.yml`) driving libkrun directly.
- **Cloud — node agent:** the cloud API's node agent (`nanosandboxai/cloud`)
  shells out to `nanosb supervise --spec -` with a runtime `SandboxSpec`.
- **Cloud — containerd shim:** `nanosandboxai/nanosandbox-shim` maps an
  OCI bundle / Kubernetes Pod into a `SandboxSpec` and spawns `nanosb supervise`.

Every runtime change — config fields, defaults, the protocol `SandboxSpec`
contract, the VM-boot path, guest-init hooks — MUST satisfy all three:

1. **Never break local usage.** Local inputs (`sandbox.yml`, CLI flags) and the
   `SandboxConfig` defaults must keep working on a personal machine; never
   require a cloud-only input for a local path. Any change to local-visible
   behavior must be intentional and documented.
2. **Never break the cloud paths.** The node agent and the shim build a
   `SandboxSpec` and hand it to `nanosb supervise`; the runtime must honor that
   contract (e.g. `workdir`, `mounts`, `network`, `command`) exactly as the
   local CLI does.
3. **Stay version-compatible across front doors.** A single runtime build must
   be usable by both local and cloud consumers of the same contract — do not
   add a field or behavior only one front door can supply. Prefer additive,
   backward-compatible changes; when the `SandboxSpec` schema changes, update
   `docs/protocol/sandbox-spec.md` + `sandbox-spec.schema.json` and the cloud /
   shim consumers in the same change.

Before finishing any runtime change, exercise it through the **local CLI**
(`nanosb run` / `nanosb supervise`) and state the cloud / shim impact.

## Sources of truth (for keeping docs accurate)

| Concern | Source of truth |
|---------|-----------------|
| CLI commands, flags, subcommands | `src/main.rs` (clap definitions) |
| Activity monitoring (event schema, redaction, log) | `crates/monitor` + `docs/plans/2026-12-13-microvm-activity-monitoring-design.md` |
| Activity detection rules (signature, consistency, sequence) and baselines | `crates/monitor/src/{detect,profile}.rs` + design §9; CLI `nanosb activity status/detect/learn` (`src/activity_cmd.rs`) |
| Activity export (`export.yml`, OCSF mapping, archive layout) | `crates/monitor-export/src/{config,ocsf,segment}.rs` + design §10A |
| Activity export sinks (Prometheus, OCSF file, OTLP) | `crates/monitor-export/src/sinks.rs` + design §10A.4–6 |
| TUI slash-commands | `crates/commands/src/lib.rs` (`HELP_ENTRIES`, parser; re-exported by `src/tui/commands.rs`) |
| Desktop IPC contract (DTOs → TS types) | `desktop/src-tauri/src/{repos,review,folder_first,pushed,file_view,edit_file,commit,save_out,dto,error,runtime_mgr,runtime_sup,preflight,launch,updater,store,agents,new_agent,recent,startup,env_vars,entry_store,skill_store,sandbox_skills,mcp_store,mcp_catalog,mcp_broker,sandbox_mcp,settings_store,sessions,project_setup,branch_changes,pull_request}.rs` + `commands/{pty,workspace,agents,palette,env,skills,mcp,mcp_auth,branch,logs,update}.rs` (ts-rs; generated `desktop/src/ipc/bindings/*.ts`, regenerated by `cargo test -p nanosb-desktop`) |
| Desktop runtime discovery and lifecycle (own socket `$NANOSB_HOME/desktop/helper.sock` (a named pipe on Windows) + `desktop/helper.spawn.lock`, `NANOSB_RUNTIME_DIR` set at launch to the app's version folder, helper reuse/spawn with a 20 s wait, pre-flight checks incl. Linux `/dev/kvm` and the Windows machine checks, runtime files check `runtime_files` (banner, New sandbox waits; Windows: the WHP support files beside the helper), older-helper replacement at launch even with sandboxes running (D3), later only while no sandbox runs (R2), never by `--self-check` (`with_replace_running(false)`), health check + restart with backoff, `RuntimeState` `app://runtime-state`, `runtime_restart` / `runtime_repair` / `runtime_info` / `runtime_log_open`, quit policy R1: stop only the app's own idle helper with no other client; never stops a helper to free files; status chip + Settings controls) | `desktop/src-tauri/src/{runtime_mgr,runtime_sup,preflight,helper_stop}.rs`, `desktop/src-tauri/src/commands/runtime.rs`, `desktop/src/runtime-actions.ts`, `docs/desktop.md` (Runtime) |
| Desktop startup screen (the launch steps in the open: Check this computer · Install the runtime (byte progress from `bundled::install`) · Check runtime files · Start the runtime · Check your data; run on the runtime supervisor thread by `RuntimeMonitor::check` until they pass, `LaunchChecks` `app://startup`, `startup_get` / `startup_retry`; shown at once for a first launch / update / failure, else when not ready 1 s after launch; Ready then fade; failed step → later steps "Waiting for the step above", fix + command with Copy, Check again / Repair / Quit, Show details log; quiet background re-runs send only a changed outcome) | `desktop/src-tauri/src/launch.rs`, `desktop/src-tauri/src/runtime_sup.rs` (`launch_steps`, `LaunchRun`, `retry_startup`), `desktop/src-tauri/src/runtime_mgr.rs` (`real_host_checks` (+ `preflight::machine_checks` on Windows), `real_file_checks`), `desktop/src-tauri/src/commands/runtime.rs`, `desktop/src/components/nsb-startup.ts`, `desktop/src/startup-screen.ts`, `desktop/src/components/nsb-shell.ts` (`applyStartup`), kit `ui/src/step.ts` (`nsb-step`), sketch `desktop/design/sketches/index.html` 6b–6d, Playwright `desktop/e2e/startup.spec.ts`, `docs/desktop.md` (Runtime → Startup screen) |
| Host prerequisite checks shared by `nanosb doctor`, the TUI's pre-launch check and the desktop (platform/arch, Hypervisor.framework `kern.hv_support`, `/dev/kvm` present + read/write with the `usermod` command, `libkrunfw`, `gvproxy`, guest exec agent, hypervisor entitlement; `Check {id, name, status ok/warn/fail, message, fix, command}`, `Probe` seam, `Search` honouring `NANOSB_RUNTIME_DIR` (Windows: `NANOSB_DEPS_DIR`, the helper's folder); no FFI. Windows: the runtime's checks (`nanosb-win-setup` machine checks, WHP support files, guest init, disk) mapped to the same `Check`s) | `crates/host/src/doctor.rs` (tests `doctor_tests.rs`), `cli_checks` = the `nanosb` command's set (exec agent and entitlement as warnings, `CLI_INSTALL_COMMAND` on a failed check without a fix), `src/doctor.rs` (`cli_checks` per OS, `checks_from_validation` for Windows), used by `src/main.rs` (`cmd_doctor`, `doctor_results_to_json`: `--format json` adds `checks`) and the TUI's pre-launch check (`src/tui/run.rs` `prelaunch_report`, tests `src/tui/tests.rs` `prelaunch`) and `desktop/src-tauri/src/preflight.rs` (re-exports `Search`, `Kvm`, the firmware-folder rules; `windows_file_checks`, `machine_checks`) |
| Desktop bundled runtime (sidecars `nanosb-runtime`/`gvproxy`, resources `runtime/{libs,guest-bin,entitlements.plist}` incl. `libs/libkrunfw.docker-netfilter` and `libs/libkrunfw.activity-ebpf` when present (Windows: `nanosb-runtime.exe`/`gvproxy.exe` sidecars and `runtime/bin/{krun.dll,libkrunfw.dll,krun-init,exec-agent}` + the marker, allow-list `WINDOWS_REQUIRED` / `WINDOWS_OPTIONAL`, all into the version folder's `bin\`, the helper run from there; NSIS per-user installer, unsigned, `bundle.windows`, into `%LOCALAPPDATA%\Nanosandbox` with its HKCU uninstall entry, the one `install-desktop.ps1` / `uninstall-desktop.ps1` read), installed into the app's own `$NANOSB_HOME/desktop/runtime/<version>/` — staging folder (copies made owner-writable, quarantine cleared, synced), `installed.json` completion record with each file's size and sha256 (the set stamp: `bundled::set_problem` reports a mixed set), rename; a complete folder is left alone; one install at a time `desktop/runtime-install.lock`; Windows refills an existing folder file by file under `desktop/helper.spawn.lock` and the runtime swap lock `<version>\bin\runtime.swap.lock` (`nanosb_protocol::RUNTIME_SWAP_LOCK_FILE`, held shared by every supervisor from its start, `hold_support_files` in `runtime/crates/runtime/src/runtime/whp.rs`), a file in use renamed aside and removed later; other versions removed once a helper the app started after the install answers with the app's version, except the folders running sandboxes' supervisors run from (`runtime_mgr::versions_in_use`, their program path); never writes the CLI's `$NANOSB_HOME/{bin,libs,guest-bin}`; never stops a helper to free files; `nanosb-desktop --self-check [<report file>]` runs the launch's runtime steps without a window, exit 0/1/2/3/4; macOS: `nanosb-runtime internal-check-firmware` = can the helper, as signed, load `libkrunfw` (startup step 3, self-check, `install-desktop.sh` before the swap, release job)) | `scripts/desktop/bundle-sidecars.sh`, `desktop/src-tauri/tauri.bundle.conf.json`, `desktop/src-tauri/entitlements.plist`, `desktop/src-tauri/src/{bundled,self_check}.rs`, `desktop/src-tauri/src/runtime_sup.rs` |
| Desktop release (installers, signing/notarization secrets, size gates (`desktop-release` profile; app binary ≤ 25 MB macOS/Linux, ≤ 22 MB Windows; installers 40 MB warning); the `curl \| bash` desktop installer `install-desktop.sh` / `uninstall-desktop.sh` and its Windows counterpart `install-desktop.ps1` / `uninstall-desktop.ps1` (`irm \| iex`: verified setup.exe run silently with `/S`, per user, app found through `HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nanosandbox`, no Mark-of-the-Web so no SmartScreen prompt; uninstall in place `/S _?=<dir>`) + `nanosandbox-desktop-icon.png`, all in `checksums-desktop.sha256` with the Windows `-setup.exe`; macOS signed with `APPLE_CERTIFICATE` (Developer ID, or the project's self-signed certificate); `workflow_dispatch` `dry_run` = every build job, no publish) | `.github/workflows/release.yml` (`build-desktop-macos`, `build-desktop-linux`, `build-desktop-windows`, `publish-desktop`, input `dry_run`), `scripts/desktop/{install,uninstall}-desktop.{sh,ps1}`, `test/test_desktop_installer.sh`, `test/{desktop-installer.Tests.ps1,test_desktop_installer.ps1}` (Pester + a real install/uninstall of the built setup.exe in `desktop-windows` and `build-desktop-windows`), `.github/workflows/checks-desktop.yml` (`desktop-frontend`, `desktop-windows`, `desktop-installer`, called by `ci.yml`), `docs/desktop.md` (Install, Packaging), `docs/release-verification.md` §7–8 |
| Desktop in-app updates (`updater.rs` state machine over a `Source` seam: `InstallKind` in_app/notice/unsupported (Windows: unsupported for now, no update bundle), `UpdatePhase`, `UpdateInfo` `app://update`; checks after the startup screen and every 12 h with `settings.json` `updates.auto_check` (default on), download + signature check against `updater::PUBKEY` (from `desktop/src-tauri/updater.pub` via `build.rs`; none = updates off), Restart to update `update_restart` (install, runtime quit policy, restart), `updates.install_on_quit` (default off); manifest URL override `NANOSB_UPDATE_URL`) | `desktop/src-tauri/src/{updater,updater_tests}.rs`, `desktop/src-tauri/src/commands/update.rs`, `desktop/src-tauri/build.rs`, `desktop/src-tauri/src/settings_store.rs` (`UpdateSettings`); WebView `desktop/src/updates.ts` (state, once-per-version notification, Check now, Restart to update), `desktop/src/components/nsb-settings-about.ts` (Updates card), `desktop/src/settings-search.ts`, sketch `desktop/design/sketches/index.html` 7d / 7e, Vitest `desktop/tests/updates.test.ts`, Playwright `desktop/e2e/updates.spec.ts` + `e2e/support/stub-updates.ts`, `docs/desktop.md` (Runtime → Updates) |
| Desktop update bundles + manifest (secret `TAURI_SIGNING_PRIVATE_KEY` [+ `_PASSWORD`] → `.app.tar.gz` / `.AppImage` `.sig`; none for the Windows installer yet; `latest.json` on the fixed `desktop-stable` release, signatures verified against the committed public key, stable and higher versions only; SDK releases `--latest=false`) | `.github/workflows/release.yml` (`publish-update-manifest`), `desktop/src-tauri/tauri.updater.conf.json`, `desktop/src-tauri/updater.pub`, `scripts/desktop/update-manifest.py` (+ `test_update_manifest.py`), `.github/workflows/sdk-release.yml`, `docs/desktop.md` (Release), `docs/plans/2026-12-16-desktop-and-runtime-updates.md` |
| Desktop persistence + launch reconcile (`$NANOSB_HOME/desktop/workspace.json` v1, restore, orphan-clone teardown rules) | `desktop/src-tauri/src/{persist,reconcile}.rs`, `docs/desktop.md` |
| A sandbox's writable root disk (`rw.ext4`, built by `nanosb-ext4` with a journal `ImageOptions.journal` so a kill or crash of its VM leaves it sound; of a disk that a guest wrote the host reads only fixed fields of its superblock (its size, up to 1 TiB unless `disk` or `rw.json` says more, and its UUID); a disk the guest finds damaged fails the start with `DISK_DAMAGED`, and only then does Recreate or `nanosb restart --new-disk` replace it (`supervisor::disk_swap`: kept aside until the new one runs, else put back; `state/` stays); a disk over a `disk_image` root carries a mark of that image's content as its UUID (`root_mark`), another image fails the start with `ROOT_IMAGE_CHANGED`, and `--new-disk` keeps that disk for good (`rw-other-image.ext4`); its size is noted beside it in `rw.json` before the VM boots (`OwnDisk`, with the id and age of the file it is of), and the end of the disk is the sandbox's limit: a guest's discard shortens the file, which gets its length back, and a superblock that says more than the note was changed in the sandbox, so the start is refused (`OwnDisk::size`, `NOT_BELIEVED`) until a larger `disk` or `--new-disk`, which keeps that disk for good (`rw-size-not-believed.ext4`); a disk without a note (rc1 to rc5, or put there by hand) gets its file system's size once, up to 1 TiB, and that is told (`size_taken`); no start makes it anew for another size, a larger `disk` grows it (the guest's `grow.rs`), a smaller one is a notice and `restart --new-disk` (`disk_swap::set_aside_asked`), `NANOSB_SANDBOX_DISK_MB` counts for a new sandbox only (`disk_quota_of`), and one from before `fresh_rootfs` was turned on is kept once (`before_boot`); where a sound disk was set aside is noted in `rw-set-aside` until a run has told the user (`told`), whatever was killed meanwhile; every stop, kill, restart and snapshot has the guest agent write its disks first (exec channel `FLUSH`, the image's `sync` program for an older agent; a stop holds them, `FIFREEZE`), a stop waits 15 s for it, a kill 1 s in all, else a notice; a snapshot suspends the VM where the host can't clone, holds `snapshot.lock` for the whole copy and is discarded when the sandbox changes meanwhile) | `crates/ext4/src/{journal,writer}.rs`, `runtime/crates/runtime-config/src/own_disk.rs`, `guest/crates/exec-agent/src/grow.rs`, `runtime/crates/runtime/src/disk_image.rs`, `runtime/crates/runtime/src/runtime/disk_boot.rs` (`prepare_writable_disk`), `runtime/crates/runtime/src/exec.rs` (`ExecClient::within`, `flush_guest`, `FLUSH_WITHIN`), `guest/crates/exec-agent/src/flush.rs`, `src/supervisor/mod.rs` (`flush_guest_before_kill`, `left_undone`, `KillWatch`), `src/supervisor/boot_control.rs` (`serve_stopping`), `src/supervisor/vm_log.rs` (`disk_damaged`), `src/supervisor/snapshots.rs` (`hold`, `Frozen`), live test `crates/client/tests/kill_durability_live.rs`, `README.md` (Disk mode) |
| Desktop sandbox states (the one state every control follows: `SandboxRow.state` incl. `pausing`/`resuming`/`stopping`/`restarting`/`removing`, `overdue` = past 30 s, Kill again; actions recorded before they are sent and laid over the runtime's list, per run (`started_at`); `paused` from the protocol's additive `SandboxInfo.paused`; guest calls refused while paused `refuse_paused`) | `desktop/src-tauri/src/activity.rs` (tests `activity_tests.rs`), `desktop/src-tauri/src/acting.rs` (`with_activity`, `with_stop`, `Acting`; tests `acting_tests.rs`), `desktop/src-tauri/src/watchers.rs` (`publish`, `BUSY_INTERVAL`, `SandboxList` revision), `desktop/src-tauri/src/commands/sandboxes.rs` (`refuse_paused`), `desktop/src/sandboxes.ts` (`blocked`, `busyReason`, `RowFeed`), the rules both sides check `desktop/tests/control-cases.json`, `nsb-sandbox-drawer.ts` (`rowActions`), `desktop/src/sandbox-drawer.ts` (`headerPlan`), `desktop/src/panes.ts` (`showsPaused`), a stop that saves its work (Windows) `SandboxRow.saving_bytes`, never overdue meanwhile, from `<sandbox>/save-progress.json` written by the supervisor (`SaveReport`) and read by every wait for a stop (`StopWait` in `crates/host/src/supervisor/save_progress.rs`: `nanosb stop`, `nanosb apply`, the desktop's Stop, Remove, Recreate), Vitest `desktop/tests/sandbox-states.test.ts`, Playwright `desktop/e2e/sandbox-states.spec.ts`, sketch `desktop/design/sketches/index.html` 1e / 2a / 2c‴, `docs/desktop.md` (Sandbox states) |
| Desktop Sandboxes drawer (`nsb-sandbox-drawer`, sketch 2c–2c‴: header line 1 = status dot + name (ellipsis, full name as tooltip) then the state's actions (`headerPlan`: Running Open terminal + Restart/Stop icons; Stopped Start = restart; Error Start + Show log; Starting Open terminal + Stop (the row's Kill path; the table row offers Open terminal + Kill); Paused Resume + Stop; while the app acts on it all off; Kill only once that is overdue, else on the row and the palette), ••• and × (Esc); line 2 the status line (`statusLine`; a starting sandbox's boot phase from `sandbox_boot_phase`, `state.json` `boot`, read every second); ••• `drawerMenu` Snapshot · Fork · Recreate (`can_recreate`, danger confirm, `sandbox_recreate`) · Copy name · Reveal folder (`sandbox_reveal_project`, the `nanosb.project` label from `config.json`, no runtime) · Remove (the page's safe remove confirm, `sandbox_stop_and_remove`), ⌘. opens it; kit `nsb-tabs compact`, Skills/MCP counts and dots (`skillsTab`/`mcpTab`: pending changes, `needsAction` Connect/token), hidden for an agent that can't use them; Overview `nsb-sandbox-overview`: usage sparklines from the page's 2-min `pushUsage` history, Last run card, details (`sandbox_details` → `SandboxDetails` from `config.json`: cpus, memory_mb, timeout_secs, workdir, ports, home), Labels folded, Recent logs (20 lines, 5 s refresh while running, no time column for `timestamp_ms` 0, file lines without the source column, muted "Couldn't read the log." + Try again); width: kit `nsb-splitter` on its left edge, saved debounced. Data: Last run `sandbox_last_run` → `LastRun` `{started_ms, stopped_ms, exit_code, failed, reason}` from `state.json` (`stopped_ms` = `exited_at_ms`, else the file's mtime for a terminal state only; `failed`/`reason` read as a stopped pane's); Recent logs `logs_recent` → `RecentLogs` `{lines, source: "live" \| "file"}`, live while the supervisor answers, else the tail of `logs/supervisor.log` (`boot_log_tail`); width `sandboxes_drawer_width_get` / `_set` → `workspace.json` `sandboxes_drawer_width`, 420–720, default 440; Open terminal on a starting sandbox: `pane_attach` → `start::follow` (`Workspace::begin_follow_start`), the pane shows the boot's steps as a Start and attaches once it runs, a failed start leaves it Stopped with its reason) | `desktop/src/components/{nsb-sandbox-drawer,sandbox-drawer-header,sandbox-drawer-overview,nsb-sandboxes}.ts`, `desktop/src/sandbox-drawer.ts` (pure helpers), `desktop/src-tauri/src/commands/start.rs` (`follows_start`, `follow`), `desktop/src-tauri/src/{stopped,persist}.rs` (`last_run`, `clamp_sandboxes_drawer_width`), `desktop/src-tauri/src/commands/{logs,sandboxes,workspace}.rs` (`recent_logs`, `sandbox_last_run`, `details`/`sandbox_details`, `project_dir`/`sandbox_reveal_project`, `boot_phase`/`sandbox_boot_phase`), the locked ⌘. key `desktop/src/keymap.ts` (`lockedKeys`), kit `ui/src/{tabs,sparkline,splitter}.ts`, Vitest `desktop/tests/nsb-sandbox-drawer.test.ts`, Playwright `desktop/e2e/{sandbox-drawer,drawer}.spec.ts`, sketch `desktop/design/sketches/index.html` 2c–2c‴, `docs/desktop.md` (Sandboxes drawer) |
| Desktop docs (architecture, keymap, budgets, limitations) and pending web-docs pages | `docs/desktop.md`, `docs/web-docs-pending/desktop/` |
| Desktop terminal fast path (exec-pty → coalescing bridge → xterm.js; pane command `<sandbox_dir>/desktop-pane.json` (written by the app's create before its supervisor starts, `create_agent` `before_spawn`, and copied by a Fork), else for an interactive sandbox the agent from its `nanosb.agent` label or the pane's agent (written back unless one appeared meanwhile), else `/bin/sh -l` (TUI/CLI sandboxes carry no agent label); every open starts it anew, `PtyHandle.agent` names the agent, and the pane shows "Starting <agent>" over the terminal until it is ready: alternate screen, quiet after meaningful output, or 90 s); headless panes follow `logs_follow` read-only instead | `desktop/src-tauri/src/{pty_bridge.rs,commands/pty.rs}` (`session_agent`, `pane_command`, `derived_pane_command`), `desktop/src-tauri/src/new_agent.rs` (`pane_command_hook`), `crates/host/src/agent/mod.rs` (`BeforeSpawnFn`), `desktop/src-tauri/src/commands/snapshots.rs` (`copy_pane_command`), `desktop/src/agent-ready.ts`, `desktop/src/components/{nsb-terminal,nsb-pane,nsb-log-view}.ts`, `docs/desktop.md` (Agent ready), bench `desktop/bench/pty.md` |
| Desktop New sandbox sheet + ⌘K palette (`NewAgentReq` ⇄ `/add` line, credential check, labels `nanosb.{agent,model,project,branch}`, `desktop-pane.json`, recent projects `$NANOSB_HOME/desktop/recent.json` = `[{path, last_used_ms}]`, max 20) | `desktop/src-tauri/src/{new_agent,recent}.rs`, `desktop/src-tauri/src/commands/{agents,palette}.rs`, `desktop/src/components/{nsb-new-agent,nsb-palette}.ts` (titled groups Agent · Project · Run · Resources · Credentials · Secrets & variables; the Secrets & variables group is the sandbox picker: `NewAgentReq.picks`, entry ids; no `--use-env` field: `NewAgentReq.use_env` comes only from a prefilled request, the palette's `/add --use-env` or Retry, and its blockers show above the buttons); the checks before Create (project folder, name and branch in use, env file, picks, free vCPUs / memory: `agent_check` → `new_agent::create_check`, the Credentials row and missing credentials: `new_agent::credential_status` (`CreateCheck.credentials`), enforced again in `commands::agents::prepare_create`; `docs/desktop.md` Checks before Create); conversation resume (`pty_open` adds the agent's continue flag when the session readers list a conversation of the workdir, `PtyHandle.resumed`, `Pane.resumable` via `Workspace::ui_snapshot`; New conversation `pane_new_conversation`, the stopped pane's Start menu `pane_start` `freshConversation` / `sessionId`; the one-time fallback to a new conversation in `nsb-terminal.ts`, never for a chosen conversation, `PtyHandle.resumed_by_id`) `desktop/src-tauri/src/resume.rs` (`resume_by_id_command`, `resume_by_id`, `Conversation`), `desktop/src-tauri/src/commands/pty.rs`; the conversation picker (each agent's saved conversations read from its own store, SQLite read-only: `AgentSession`, `SessionList`, `pane_sessions`, `pane_resume_session`) `desktop/src-tauri/src/sessions.rs`, `desktop/src/components/nsb-conversations.ts`, `desktop/src/conversations.ts`, Playwright `desktop/e2e/conversations.spec.ts`; the sandbox panel's Sessions section (sketch 3f / 3h / 3k, above Skills, `panel.sessions`: Attach = the pane's `switchConversation` via `nsb-panel-conversation`, Delete = `pane_session_delete` → `sessions::delete_session`, only per-file stores (`SessionList.can_delete`: Claude Code, Codex, Gemini), only a file the readers list, canonically inside `state/`, no link, removed with `fsio::remove_beneath` (`openat`/`O_NOFOLLOW` walk + `unlinkat`), never the running pane's current one nor one written since its session opened (`SessionList.in_use`, `PtyPanes::open_session`); refreshed by `app://pane-sessions` and `nsb-pane-conversation-changed`) `desktop/src/components/nsb-sandbox-sessions.ts`, the conversation the agent really has open (`SessionList.current` / `unsaved`: written last since the session opened, else resumed, else the newest continued, else the *New conversation* row) `desktop/src-tauri/src/commands/pty.rs` (`open_conversation`, `OpenSession`, `start_agent`, `HANDOVER_MS`), read once per change through the per-pane cache `sessions.rs` (`ListCache`, `LIST_BUDGET`; never for a delete), live updates of the panel and the sheet (`app://pane-sessions` from a per-agent store watcher, at most every 2 s, 5 s for database stores; one read at a time, only while shown) `desktop/src-tauri/src/sessions_watch.rs` (+ `sessions_watch_tests.rs`), `desktop/src/sessions-reader.ts`; Vitest `desktop/tests/nsb-sandbox-sessions.test.ts`, Playwright `desktop/e2e/sandbox-sessions.spec.ts`; the new pane's start-up steps (`Pane.startup`, listed as they run, centred) and Show log (`pane_boot_log`) `desktop/src-tauri/src/startup.rs`, `desktop/src-tauri/src/commands/logs.rs`, `desktop/src/components/nsb-pane.ts`; a pane whose sandbox is not running (`PaneStatus::Stopped`, its reason from `state.json` `failure` / the log tail), a stop the app asked for (`PaneStatus::Stopping`, `stopped::requested_stop`; its steps `Pane.stopping` from `desktop/src-tauri/src/stopping.rs`, also a restart's; the session's end then is never an error, `pty::session_end`), a restart (`Restarting` then reattach, `desktop/src-tauri/src/restart.rs`) and its Start (`pane_start`) `desktop/src-tauri/src/{stopped.rs,commands/start.rs}`, `desktop/src/{new-agent,palette}.ts`, Playwright `desktop/e2e/` |
| Desktop keyboard shortcuts (actions + per-platform defaults, overrides from `settings.json` `shortcuts`, locked / refused keys; binding syntax checked by Rust) | `desktop/src/keymap.ts`, `desktop/src/key-hints.ts`, `desktop/src/components/nsb-settings-shortcuts.ts`, `desktop/src-tauri/src/settings_store.rs` (`valid_binding`), kit control `ui/src/shortcut-field.ts`, `docs/desktop.md` (Keymap) |
| Desktop secret store (`$NANOSB_HOME/desktop/secrets.vault` XChaCha20-Poly1305 + `secrets.key`, 0600 / dir 0700, atomic + `flock`ed writes, never an empty store on a bad file, Reset; provider keys and the Secrets store's values as `secret:<id>`) | `desktop/src-tauri/src/{vault.rs,commands/secret_store.rs}`, `desktop/src/components/nsb-settings-keys.ts`, `docs/desktop.md` (Secret store) |
| Desktop Secrets and Environment stores (entries `settings.json` `env.entries` / `secrets.entries` with Name, Variable, Default; a secret's value in the encrypted secret store as `secret:<id>`; one default per variable, one entry per variable per sandbox; per sandbox `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json` v2 `picks` `{picked, excluded}`, only for sandboxes created in the app (`SandboxEnv.managed`); `.env` import; merge order defaults → provider keys → env file → picks → `--use-env`; Apply and recreate; the one-time move of v1 variables, journal `store.migrating`, marker `store.migrated`) | `desktop/src-tauri/src/{entry_store.rs,entry_migrate.rs,env_vars.rs,commands/env.rs}`, `desktop/src-tauri/src/new_agent.rs` (`agent_env`, `recreate_request`), the store pages `desktop/src/components/{nsb-store-page,nsb-store-dialog}.ts` (`nsb-secrets`, `nsb-environment` are the page with `kind` set; `nsb-env-editor.ts` is the `.env` import preview), the sandbox picker `desktop/src/components/{nsb-entry-picker,nsb-panel-env,nsb-drawer-env}.ts` (New sandbox sheet, panel Env sheet, drawer Env tab), `desktop/src/entry-picks.ts` (TS mirror of `entry_store::{effective,tick}`), `desktop/src/env-vars.ts`, `docs/desktop.md` (Environment variables, Moving to the stores) |
| Desktop Skills store (entries `settings.json` `skills.entries` `{id, name, description, source: catalog/custom{from}/imported, default, content_hash, changed_ms}`; content `$NANOSB_HOME/desktop/skills/<id>/SKILL.md`, sha256 `content_hash`; name `^[a-z0-9][a-z0-9-]{0,63}$` unique, SKILL.md ≤ 252 KiB; editing a catalog skill makes it custom with its url as `from`; IPC commands and the per-source catalog cache `$NANOSB_HOME/desktop/skills-catalog.json` `{sources: {<id>: {fetched_ms, failed_ms, error, items}}, updates}`, stale after 24 h, 10 min retry backoff after a failed fetch; catalog sources `skills.catalogs` (built-in `public` switch or `removed` mark, re-listed by adding its URL; the runtime's `nanosandbox` not offered; custom `{id, name, url, base_url, enabled}`, URL https:// or http://localhost, list ≤ 5 MiB); New skill's From a file `skill_read_file`) | `desktop/src-tauri/src/skill_store.rs`, `commands/skills.rs`, `validation.rs` (`skill_name`, `catalog_name`, `catalog_url`) + `desktop/src/validation.ts` (`RULES.skillName`, `RULES.catalogName`, `RULES.catalogUrl`) + `desktop/tests/validation-cases.json`, `docs/desktop.md` (Skills store) |
| Desktop field validation (one rule per kind of field, the kit `kind`s, Rust mirror with the same messages) | `desktop/src/validation.ts`, `ui/src/internal/field.ts`, `desktop/src-tauri/src/validation.rs`, shared cases `desktop/tests/validation-cases.json` |
| UI kit (`@nanosandbox/ui`: tokens, `nsb-*` components, gallery, size gate) | `ui/src/tokens.css`, `ui/src/*.ts` (one file per component, shared helpers in `ui/src/internal/`), `ui/gallery.{html,ts}`, `ui/scripts/size.mjs`, `ui/README.md`; visual reference `desktop/design/sketches/ui-kit.html` |
| Desktop notifications (`notify()`, the shell's one toaster, the bell's history, plain-language errors) | `desktop/src/{notices,errors}.ts`, `desktop/src/components/{nsb-app-toaster,nsb-notifications}.ts`, `docs/desktop.md` (Notifications) |
| Desktop visual spec, parity screenshots, bundled fonts | `desktop/design/sketches/index.html`, `desktop/design/parity/README.md`, `desktop/src/styles/{tokens,fonts}.css`, `desktop/src/assets/fonts/README.md` |
| Desktop bulk delete (Sandboxes, Images, Volumes, Secrets, Environment: selection, skip reasons, sequential single-item removes, one result notification) | `desktop/src/bulk.ts`, `desktop/src/components/bulk-select.ts`, safe sandbox remove (stop → wait → save project work → remove; also the row's Remove) `desktop/src-tauri/src/remove.rs` + `commands/sandboxes.rs` (`sandbox_stop_and_remove`), a sandbox whose socket refuses Stop / Kill / Remove / Recreate stopped by force (only the verified pids `state.json` records) `desktop/src-tauri/src/force_stop.rs`, the pages `desktop/src/components/nsb-{sandboxes,images,volumes}.ts` and `nsb-store-page.ts` (Secrets, Environment), Playwright `desktop/e2e/bulk.spec.ts` |
| Desktop Workspace (pane store + TUI grid parity `grid_dims`, slash command → desktop handler map `plan()`, `/kill` = protocol kill + `ProjectMount::teardown`, drawer git via `nanosb_host::gitcmd`; live Outputs and Changes: the clone watcher `app://pane-files`; the project's own guest folder `/home/developer/<project>` = the sandbox's `workdir`, trusted for Claude / Codex) | `desktop/src-tauri/src/{store.rs,agents.rs,commands/workspace.rs,files_watch.rs,folder_changes.rs}` (a Folder pane's changes since its sandbox started: `$NANOSB_HOME/desktop/folder-baseline/<sandbox>.json`), `desktop/src-tauri/src/new_agent.rs` (`project_mount_point`), `sandbox/crates/sandbox/src/deploy/config_gen.rs` (`generate_all_for`), the Changes screen and Create PR of a Git repository `desktop/src-tauri/src/{branch_changes,pull_request}.rs` + `commands/branch.rs` (`pane_branch_changes`, `pane_earlier_files`, `pane_file_view`, `pane_branch_open`, `pane_pr_info`, `pane_pr_create`; `gh` or the compare page) and `desktop/src/components/{nsb-branch-changes,nsb-pr-dialog}.ts` (sketch 3i / 3j / 3j′), a file beside the panel in the editor drawer `desktop/src-tauri/src/edit_file.rs` (`pane_file_open` → `OpenedFile`, `pane_file_save` → `SavedFile`; a sandbox with no project saves through `guest_files::write` over `Sandbox::exec_stream_with_input_until`, live check `e2e_vm` `an_edit_the_agent_raced_is_not_lost`) + `desktop/src/components/nsb-editor-view.ts` + `desktop/src/editor/` + its unsaved edits asked about before a remove, closing the window and ⌘Q `desktop/src/quit-guard.ts`, `desktop/src/components/unsaved-dialog.ts`, `desktop/src-tauri/src/quit.rs` (`MENU_QUIT`, `quit_guard_set`, `app_quit`) (CodeMirror 6 loaded by `import()`, theme from the tokens; sketch 3s / 3t / 3u; a Markdown file's Preview \| Edit, `marked` in its own chunk, nothing in the file runs or loads: `desktop/src/editor/{preview,markdown}.ts`, sketch 3v), Undo a block (`desktop/src/editor/core.ts` `undoControl`) and Commit of a clone's ticked files `desktop/src-tauri/src/commit.rs` (`pane_commit` → `Committed`, `RepoChanges.commit` `CommitBar`; `sandbox::project::commit_files`, `CloneGit::commit_only`) + `desktop/src/components/{nsb-commit-bar,share-control}.ts`, a picture's bytes `desktop/src-tauri/src/file_view.rs` (`pane_file_view` → `FileView`), the groups' helpers `desktop/src/changed-files.ts`, a sandbox with no project: its files asked from the guest `desktop/src-tauri/src/guest_files.rs` and Save to a folder `desktop/src-tauri/src/save_out.rs` (`pane_save_files`, `pane_save_cancel`, `pane_saved_reveal`, `desktop/saved-files/<sandbox>.json`), a folder's earlier copies `folder-baseline/<sandbox>.files/` and their diff `desktop/src-tauri/src/line_diff.rs`, one group of changes for each Git repository `desktop/src-tauri/src/repos.rs` (`pane_repos`, `pane_push_branch`; a clone's starts per repository in `workspace.json` `bases`), a Folder pane's repositories as noted before its sandbox starts `desktop/src-tauri/src/folder_git.rs` + `sandbox/crates/sandbox/src/folder_repo.rs` (`desktop/folder-git/<sandbox>.json`, pushes from `desktop/folder-git-repos/`), an `origin` in a sandbox's folder is refused `desktop/src-tauri/src/local_origin.rs`, what a push would hold `desktop/src-tauri/src/review.rs`, the first record of each folder's repositories `desktop/src-tauri/src/folder_first.rs` (`desktop/folder-first.json`), the branches the app pushed and their open pull request `desktop/src-tauri/src/pushed.rs` (`desktop/pushed/<sandbox>.json`), a project's saved setup `$NANOSB_HOME/desktop/project-setup.json` `desktop/src-tauri/src/project_setup.rs` (`project_setup_get`, `remember_setup`), `desktop/src/components/{nsb-workspace,nsb-pane,nsb-ws-drawer,nsb-panel-env}.ts` (sandbox panel: summary, Outputs and one Changes row per repository (`panelSections` in `desktop/src/changed-files.ts`), actions bar, Env sheet = the sandbox picker), `desktop/src/grid.ts`, theme `desktop/src/theme.ts` + `desktop/src/styles/tokens.css` |
| `nanosb apply` orchestration (plan/action/apply, registry resolution; CLI + desktop import) | `crates/host/src/apply.rs` (called by `src/main.rs` `cmd_apply`); desktop Import sandbox.yml `desktop/src-tauri/src/{import.rs,commands/import.rs}` (registry agents only, `resolve_registry`; `skills:` names → the Skills store, fetched from the enabled catalogs when missing: `commands/skills.rs` `map_names`, `sandbox_skills.rs` `prepare_import` (only the file's skills: other store defaults excluded; `agent_name`/`prompt` kept for Apply; a Goose/Aider registry agent with its own skills gets no record, read-only) and `record_failed`, the sandbox's sandbox-skills file; names that map to none in `ImportResult.skill_problems`, never failing the import), `desktop/src/components/nsb-import-sheet.ts`, `desktop/src/import.ts` (`skillsNotice`), `docs/desktop.md` (Skills from sandbox.yml) |
| Host git on sandbox clones (never on the clone's own `.git`: a git directory of the host's, its settings written by the host, refs / index / objects read by handle and checked; content that is saved is read by handle; every host git on a clone, libgit2 or the command, goes through it; saves run in a process of their own with limits, `internal-clone-worker`; whatever saves and removes a clone does it through `agent::end_clone`, which asks whether another sandbox, also a stopped one, or its own one, started again, works in it: before the save, before the clone is moved aside (`.aside-…`), and after that, when it still gets its name back; every start makes itself visible first and looks for its clone then (`agent/spawn.rs` `clone_is_there`); what comes from a clone is checked in a folder of its own, `bring::Side`, before any of it is in the user's repository; the user's own repository only as `UserRepo`; every place that runs git is listed in `tests/git_places.rs`) | `sandbox/crates/sandbox/src/clone_git.rs` (`CloneGit`; tests `clone_git_tests.rs`), `sandbox/crates/sandbox/src/{clone_worker,bring,big_blob,user_repo}.rs`, `sandbox/crates/sandbox/src/looks.rs` (looks that come by themselves: one at a time for each clone, a pause after one that hit a limit; `CloneGit::look`), `desktop/src-tauri/src/looks.rs`, `crates/platform/src/limited.rs`, `tests/{clone_worker,git_places}.rs`, `runtime/crates/runtime/src/runtime/workspace_fetch.rs` (the Windows workspace's bundle), `crates/platform/src/beneath.rs` (`Dir`), `crates/host/src/gitcmd.rs` (`At::Clone`, `host_git`; re-exported as `nanosb_cli::gitcmd`) |
| Where a sandbox with a project works (the host's clone, shared at the project's mount point, on every OS for the desktop and the TUI; on Windows `workspace_mode: shared` is set for it; what the guest's git needs of a new clone: LF line ends, on Windows links, executable files, case-sensitive folders and writable git objects; links and modes the host's git can't see, on Windows and macOS, `clone_git::settle`; a Kill checks `unsaved_work` before the clone goes; sandboxes of 0.4.0-rc1 to rc5 on Windows, which work on their own disk: start without their unused clone, notice, saved ref; `nanosb -r` starts them so too, each time, `project_on_its_disk`; `nanosb apply` / Import sandbox.yml work in the project folder itself on every OS (`place_workspace`); only with `workspace.mode: isolated` written in the file (`AgentSandboxConfig.own_disk`), or in a sandbox that has one already, is it Windows' `isolated` workspace on the guest's disk, for a git repository; its branch is named once, `workspace-branch` in the sandbox's folder (`keep_workspace_branch`), and the guest of an older one is asked; and an apply that would hide unsaved work on the disk is refused (`work_left_behind`); nothing deletes one on the word of its record (`kept_work`, `starting::Held::{remove,remove_anyway}`)) | `crates/host/src/agent/{plan,project,spawn}.rs` (`deploy_plan_with_clone`, `save_and_remove_clone`, `refuse_unsaved_disk`, `check_restart_mounts`), `crates/host/src/deploy.rs` (`unsaved_work`, `saved_work`, `older_workspace_notice`), `crates/host/src/apply.rs`, `sandbox/crates/sandbox/src/project.rs` (`clone_for_guest`; test `sandbox/crates/sandbox/tests/clone_line_ends.rs`), `sandbox/crates/sandbox/src/clone_git.rs` (`settle`, `fit_for_guest`), `crates/platform/src/lx.rs` (the formats), `crates/platform/src/beneath.rs`, `runtime/crates/runtime/src/runtime/{whp/workspace,workspace_fetch}.rs` (`sandbox_branch`), live `crates/client/tests/{windows_tui_live,windows_workspace_live}.rs`, `docs/windows.md` (Project workspaces) |
| Clone git workflow + `/disk`/`/gc` (TUI and desktop) | `crates/host/src/{clone_ops,disk}.rs`; desktop handlers `desktop/src-tauri/src/commands/{workflow,inspect,projects_cmd}.rs` |
| Desktop per-sandbox skills (`NewAgentReq.skills` picks resolved from the store at create, no network; Import sandbox.yml picks from its `skills:` names (`prepare_import`); `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json` v1 `{version, picks, written (skill files relative to state/), applied_hashes, restart_pending, applied_ms, agent_name?, prompt?, agent_type?}` (`agent_name`/`prompt` set by an import; `agent_type` the plan's agent type, saved at create/import/recreate/Apply: Apply and the view use it, else the saved request, else the `nanosb.agent` label, and refuse when none is known); `skill_paths` keeps `*/skills/<name>/SKILL.md`, `cursor/rules/nanosb-*.mdc`, `goose/.goosehints`, `aider/CONVENTIONS.md`; `skill_delete` drops the id from every file (unreadable files skipped and named), `skill_usage`; Apply `sandbox_skills_apply` writes into `state/` and deletes only `written` paths no longer produced, paths kept inside `state/`, `restart_pending` until a restart/Start asked for after `applied_ms`; `sandbox_skills_get` view with `pending_changes` and `can_recreate`; recreate removes un-picked files `finish_recreate`) | `desktop/src-tauri/src/sandbox_skills.rs`, `commands/agents.rs` (`prepare_create`), `commands/env.rs` (recreate, forget), `commands/skills.rs` (`sandbox_skills_get`, `sandbox_skills_apply`, `sandbox_skills_save_picks`), `commands/sandboxes.rs` (`run_action` Restart → `mark_started`), `crates/host/src/agent/plan.rs` (`resolved_or_default`), `docs/desktop.md` (Skills at create, Applying skills to a sandbox) |
| Desktop sandbox skills UI (the skill picker shared by the sandbox panel's Skills section above Outputs and Changes, the Sandboxes drawer's Skills tab and the New sandbox sheet's Skills group; the panel (`variant="panel"`) lists only the sandbox's skills with a remove button each ("Remove from <sandbox>") and "No skills in this sandbox.", re-adding through the Add skills sheet (opens on Installed, "In this sandbox" rows); the drawer tab and the New sandbox sheet are checklists; staged ticks and removes, "N changes not applied" Discard / Apply, the restart dialog `Restart <name> to load N skill changes?` Later / Restart now, "Restart to load changes", apply error → Recreate after `sandbox_skills_save_picks` saves the staged picks; dialogs bound to the sandbox they were opened for; copies kept in step by the window event `nsb-sandbox-skills-changed` (`desktop/src/skills-sync.ts`); the bar counts distinct staged + `pending_ids`; a sandbox the app did not create is adopted (`sandbox_skills::adopt`, `sandbox_mcp::adopt`): its own files / sandbox.yml servers as `sandbox.yml` rows, store items added beside them; Goose / Aider from outside the app read-only; oh-my agents "This agent can't use skills yet"; the Add skills sheet's `sandbox` mode; `agent_check` names an unreadable skill `sandbox_skills::check_picks`) | `desktop/src/components/{nsb-skill-picker,nsb-sandbox-skills}.ts`, `desktop/src/skill-picks.ts` (TS mirror of `skill_store::effective`), `desktop/src/components/{nsb-ws-drawer,nsb-sandbox-drawer,nsb-new-agent,nsb-skill-add-sheet}.ts`, `desktop/src-tauri/src/commands/agents.rs` (`agent_check`), sketch `desktop/design/sketches/index.html` 3f / 3g, Playwright `desktop/e2e/sandbox-skills.spec.ts`, `docs/desktop.md` (Skills in the sandbox panel) |
| Desktop Skills page (store, Add skills sheet, editor, catalog sources sheet; a delete of skills or MCP servers sandboxes use names them and offers Delete and restart (apply each, restart the running ones: `desktop/src/store-restart.ts`) or Delete) | `desktop/src/store-restart.ts`, `desktop/src/components/{nsb-skills,nsb-skill-add-sheet,nsb-skill-dialog,nsb-skill-catalogs}.ts`, `desktop/src/skills.ts`, `desktop/src/ipc/skills.ts`, `desktop/src-tauri/src/commands/skills.rs`, sketch `desktop/design/sketches/index.html` 5i–5l |
| Desktop MCP store (entries `settings.json` `mcp.entries` `{id, name, description, source: catalog{catalog, server, version}/custom{from}/imported{from}, transport: stdio{command, args, env}/http{url, headers}/sse{url, headers}, auth: none/oauth{client_id, client_secret_id, scopes} (see the sign-in broker row), check, sign_in_ignored, default, changed_ms}`; env/header items `{key, value, secret_id}`, a secret's value in the vault account `mcp:<secret_id>`, never in settings; name `^[A-Za-z0-9][A-Za-z0-9_-]{0,63}$` unique; `settings_set` refuses `mcp.*`; catalogs `mcp.catalogs` (built-in `official` = `https://registry.modelcontextprotocol.io`, `NANOSB_MCP_REGISTRY_URL` overrides; custom registry URLs serving `GET /v0.1/servers?version=latest`), cache `$NANOSB_HOME/desktop/mcp-catalog.json` 24 h / 10 min retry; import of `.mcp.json`, `claude_desktop_config.json`, Cursor `mcp.json`, Codex `config.toml`; `mcp_test` = MCP `initialize` + `tools/list` to a remote server, 8 s, never a local one; a remote server's saved `check` `{result: none/oauth/key/unknown, checked_ms, detail}` and `sign_in_ignored` (cleared by an edit of the URL, headers or sign-in, never in `config_hash`) set by `mcp_check` (the same probe, one per server at a time; an `oauth` result switches a server with no sign-in, no secret header and no `Authorization` header to OAuth; a check that ran across an edit is not saved) and `mcp_ignore`) | `desktop/src-tauri/src/{mcp_store,mcp_catalog}.rs`, `commands/mcp.rs`, `validation.rs` (`mcp_name`, `mcp_url`, `mcp_header`) + `desktop/src/validation.ts` (`RULES.mcpName`, `RULES.mcpUrl`, `RULES.mcpHeader`) + `desktop/tests/validation-cases.json`, `docs/desktop.md` (MCP store) |
| Desktop per-sandbox MCP servers (`NewAgentReq.mcp` picks resolved at create into `resolved_agent.mcp_servers`, vault values written, the agent's MCP file chmod 0600; `$NANOSB_HOME/desktop/sandbox-mcp/<sandbox>.json` v1 `{version, picks, written (server names the app wrote), file (relative to state/), applied_hashes, restart_pending, applied_ms, agent_type?, yml (sandbox.yml servers, read-only)}`; Apply `sandbox_mcp_apply` merges only the MCP section — `mcpServers` (Claude, Cursor, Gemini), `mcp` (OpenCode, Crush), `[mcp_servers.*]` (Codex, toml_edit), `extensions` (Goose) — removing only names in `written`, refusing a name the file has with other settings, a store server named like a sandbox.yml one, links and non-regular files; Codex/Goose/OpenCode skip `sse`; Aider and the oh-my agents have no MCP; an OAuth server (`auth` `oauth`) resolves per sandbox to the sign-in proxy's guest URL `http://192.168.127.254:<port>/r/<token><path>` with no headers (`mcp_store::BrokerRoute`, `Broker::route`; refused while the proxy isn't running; `agent_check` only checks), a sandbox keeps routes only to the OAuth servers its agent's file names (`sandbox_mcp::routed`/`prune_routes` after Apply, create, recreate and import, done, refused or failed), all revoked when it is forgotten; import excludes store defaults; forget on delete, `mark_started` on restart) | `desktop/src-tauri/src/sandbox_mcp.rs`, `commands/agents.rs` (`prepare_create`, `record_mcp`, `agent_check`), `commands/env.rs` (recreate, forget), `import.rs` (`record_mcp`), `commands/sandboxes.rs`, `docs/desktop.md` (MCP store) |
| Desktop MCP UI (rail `mcp` + `ICONS.plug`; page `nsb-mcp`, Add servers sheet, New/Edit dialog with Local/Remote and Test connection, Catalogs sheet; the MCP picker `nsb-mcp-picker` shared by the sandbox panel's MCP section `nsb-sandbox-mcp` (only the sandbox's servers, a remove button each), the Sandboxes drawer's MCP tab and the New sandbox sheet's MCP servers group (checklists); restart dialog `Restart <name> to load N MCP changes?`; copies kept in step by `nsb-sandbox-mcp-changed`; Connect rows: each remote server checked (`mcp_check`) when ticked or added, after a save on the page, and when a list shows it with a check missing or over 24 h old, one in flight per server, never awaited by Apply/Create (`ensureChecked`); its row ends in one plain action, the kit button's `text` variant (`rowAction`: Checking / Connect / Connecting + Cancel (`mcp_sign_in_cancel`) / Reconnect / Add token → Edit on its Headers, also for a secret header missing from the store (`missingSecretKey`, wording shared with `mcp_store::resolve` through `desktop/tests/mcp-missing-secret.json`); page also Connected + Disconnect, Couldn't check + Check again, in its own Connection column, sized to fit at 900 px), **Ignore** (`mcp_ignore`) in a sandbox list's row menu, the warning icon only for real problems; one notice after Apply/Create naming servers that still need connecting or a token) | `desktop/src/components/{nsb-mcp,nsb-mcp-add-sheet,nsb-mcp-dialog,nsb-mcp-catalogs,nsb-mcp-picker,nsb-sandbox-mcp,mcp-row-action}.ts`, `desktop/src/{mcp,mcp-picks,mcp-sync,mcp-check,mcp-auth}.ts`, `desktop/src/ipc/mcp.ts`, Vitest `desktop/tests/mcp-check.test.ts`, Playwright `desktop/e2e/{mcp,sandbox-mcp,new-agent}.spec.ts` + `e2e/support/stub-mcp.ts`, sketch `desktop/design/sketches/index.html` 3f–3h′ / 5m–5p |
| Desktop MCP sign-in broker (OAuth sign-in on the host for store entries with `McpEntry.auth` = `McpAuth::OAuth` (Http/Sse only; own client's secret in the vault as `mcp:<client_secret_id>`); grants in the vault as `mcp-oauth:<id>`; the proxy on `127.0.0.1`, port `settings.json` `mcp.broker.port` (OS-chosen on first start; a taken port moves it and re-applies MCP to sandboxes with routes, a `routes.json` set aside re-applies it to sandboxes whose record has a signed-in server, `mcp_broker::reapply_after_start`; until the start ends every OAuth server reads `starting`, and `app://mcp-broker` goes out when it ends either way; revokes asked for meanwhile wait for it, `McpBroker::install`); routes `$NANOSB_HOME/desktop/mcp-broker/routes.json` v1 `{version, port, routes: {<token>: {sandbox, entry_id}}}` (0600, dir 0700); guest URL `http://192.168.127.254:<port>/r/<token><upstream path>`; IPC `mcp_auth_status`, `mcp_sign_in` (every Connect and Reconnect registers the app again, unless the entry names the user's own OAuth app), `mcp_auth_retry` (Try again after `refresh_failed`: the kept sign-in refreshed now), `mcp_sign_in_cancel` (stops a sign-in under way: its listener closes, the sign-out ticket moves on so nothing it brings is kept), `mcp_sign_out`, `mcp_broker_notes` (`BrokerNotes`, also the `app://mcp-broker` payload: a port move, a `routes.json` moved aside to `routes.json.bad-<ms>` or left unreadable and never overwritten), event `app://mcp-auth` `McpAuthStatus`; a bearer goes only to the grant's `resource` origin (`Keeper::bearer_for`); the keeper caches each grant per sign-in generation (one store read, not one per request); discovered authorization/token/registration endpoints must be https or loopback http; deleting a server, switching it off OAuth or moving its URL to another origin deletes the grant and revokes its routes (`mcp_broker::drops_sign_in`, `commands::mcp::{save_entry,delete}`); `McpInput.auth` absent keeps the stored sign-in; the proxy answers 404 to unknown routes and `/.well-known/*`, 401 without `WWW-Authenticate` when there is no usable sign-in; limits: the app must be open, no proxy on the TSI fallback, no DCR → own OAuth app or a token) | `crates/mcp-broker/src/*` (live discovery check `tests/live_discovery.rs`, `#[ignore]`), `desktop/src-tauri/src/mcp_broker.rs`, `desktop/src-tauri/src/commands/mcp_auth.rs`, `desktop/src-tauri/src/mcp_store.rs` (`McpAuth`, `McpAuthInput`), `desktop/src-tauri/src/dto.rs` (`McpAuthStatus`), `docs/desktop.md` (Signing in to MCP servers), `docs/reports/2026-12-16-mcp-sign-in-live-check.md` |
| TUI tests (frames/handlers/E2E) | `src/tui/tests.rs` (ratatui `TestBackend`) + `src/tui/vm_test.rs` |
| `sandbox.yml` schema / defaults | `sandbox/crates/sandbox/src/config/file.rs` + `config/mod.rs` |
| Runtime `SandboxConfig` defaults | `runtime/crates/runtime/src/config/mod.rs` |
| Wire protocol | `docs/protocol/protocol.md` + `crates/protocol` |
| Guest sensor relay channel (vsock 1025, hello v1/v2, kernel-sensor records) | `docs/protocol/activity-relay.md` + `crates/protocol/src/activity_relay.rs` + `guest/crates/ksensor-common` + host parser `crates/monitor/src/ksensor.rs` |
| Guest sensor relay (loads/attaches the eBPF sensor, watched dirs, start-up tags, disk-mode root handoff) | `guest/crates/exec-agent/src/monitor.rs` (`exec-agent monitor`; aya 0.14) + design §4.1–4.4 |
| Names in a command that a message gives the user to copy (`nanosb_platform::shell`: `word_or` quotes a path, a sandbox's name, an id or a variable's name as one word for the system's shell, else `<what>`; a git ref goes in only if `is_plain`, else it is shown `cleaned` without a command; nothing else quotes; the desktop UI has the same `shellWordOr`, with shared cases) | `crates/platform/src/shell.rs`, `desktop/src/shell.ts`, `desktop/tests/shell-word-cases.json` |
| What may name a sandbox, snapshot or volume (one normal path component; `is_plain_name`, `check_sandbox_name` = `bad_request`), and the only way from a name to its folder (`dir_of`, `supervisor::sandbox_dir`; never `sandboxes_root().join(name)`: text that is no name gives a path no file system can hold; `folder_named` finds an older sandbox whose name is refused now, for `ps`, the helper's `list`, `nanosb stop` and `rm`); `Held::remove` deletes only a direct child of the sandboxes folder | `crates/protocol/src/name.rs`, `crates/host/src/{supervisor/mod.rs,starting.rs}`, `src/main.rs` (`cli::SandboxName`), `src/bin/nanosb_runtime.rs` (`require_name`), `tests/names_cli.rs` |
| Host ↔ guest exec channel (v1/v2 framing, sessions; the guest's clock: `src/supervisor/clock.rs`, `guest/crates/exec-agent/src/clock.rs`) | `docs/protocol/exec-channel.md` + `crates/protocol/src/exec_v2.rs` + `guest/crates/exec-agent/src/serve.rs` + `runtime/crates/runtime/src/exec.rs` + recording proxy `src/supervisor/{exec_proxy,exec_tap}.rs` |
| Who runs in the guest, and what its boot may touch (never a share's files; `state.json` `notices`, `workload_ended`) (exec, terminals and file verbs per sandbox; the wire `ExecRequest.workload_user`; owners of mount directories in the home) and the guest agent each boot gets | `guest/crates/exec-agent/src/{identity,fs_ids,workload_user,home,tree,patches,boot}.rs`, `src/supervisor/proto.rs` (`exec_identity`), `crates/host/src/deploy.rs` (`refresh_exec_agent`, `mark_state_shares`, called by `src/supervisor/mod.rs` `boot_existing`), live `crates/client/tests/unix_disk_live.rs`, `docs/runtime-capability-contract.md` §3.3 |
| Terminal transport threat model | `docs/architecture/terminal-transport-security.md` |
| Environment variables | `src/deploy.rs`, `crates/host/src/agent/spawn.rs` (`NANOSB_BINARY_PATH`), `runtime/crates/runtime-config/src/firmware.rs` (`NANOSB_HOME` → the `libkrunfw` folder; `NANOSB_RUNTIME_DIR` → one installation's own `bin/gvproxy`, `libs/`, `guest-bin/`, also read by `runtime/crates/runtime/src/{firmware.rs,runtime/gvproxy.rs,runtime/libkrun.rs}` and `crates/host/src/deploy.rs`; resolved for the checks by `crates/host/src/doctor.rs` (`Search::from_env`), which `desktop/src-tauri/src/preflight.rs` and `nanosb doctor` share), `crates/host/src/installations.rs` (CLI + desktop installations sharing `$NANOSB_HOME`, `SHARED_DATA_MIN_VERSION`, reported by `nanosb doctor`), `src/supervisor/mod.rs` (`NANOSB_GUEST_WAIT_SECS`), `src/bin/nanosb_runtime.rs` (`NANOSB_HELPER_LOG`), `src/tui/run.rs`, `src/tui/terminal.rs` (`NANOSB_SESSION_IDLE_SECS`), `runtime/crates/runtime/src/exec.rs` (`NANOSB_EXEC_PROTOCOL`), `desktop/src-tauri/src/updater.rs` (`NANOSB_UPDATE_URL`), `sandbox/crates/sandbox/src/agents_registry.rs`, `scripts/install.sh`, `crates/monitor/src/policy.rs` (`NANOSB_MONITOR_POLICY`), `crates/monitor-export/src/config.rs` (`NANOSB_MONITOR_EXPORT`) |
| Agent model catalog + per-agent providers | `registries/models/models.json` (schema `models.schema.json`, provider map `providers.yaml`, sync `scripts/models/`, adapters `scripts/models/sources/`) |
| Install paths / bundles | `scripts/install.sh`, `install-deps/install.sh`, `scripts/package-sdk.sh`, `scripts/sdk/build-runtime-bundle.sh` |
| A gvproxy whose supervisor died (macOS and Linux: ended by a helper process that waits for that; `nanosb gc` ends a left one it can prove is a sandbox's), and a bundle folder nobody uses (`in-use.lock`, held by the sandbox's process; `nanosb cache prune`) | `crates/platform/src/limited.rs` (`Heir`), `runtime/crates/runtime/src/runtime/gvproxy.rs`, `crates/host/src/left_gvproxy.rs`, `runtime/crates/runtime/src/{oci,image}.rs` (`IN_USE_FILE`, `orphaned_bundles`), live `crates/client/tests/cli_state_live.rs` |
| What v0.3.0 left: a fork that says it is its source (made a sandbox of its own under its start claim, by the first command or helper start and by each start, `forks::settle`, `settle_claimed`; one that runs is not restarted in place), sessions, projects and settings in `~/.nanosandbox` in spite of a `NANOSB_HOME`, which is only ever read (`other_home`, `in_other_home`; a resume goes on in a copy, `Session::import`, which nothing removes before the session names it: `being_imported`), a TUI session whose sandbox worked in the project's folder, a supervisor on Linux whose program was replaced (`agent::check_restart`, before anything is stopped), a sandbox's root that ends with its run (`ends_with_run`, one text everywhere, names it with a `cp`; who ends the run is asked first: `src/main.rs` `may_end`, `src/tui/run.rs` `asks_first`, the desktop's confirms `SandboxRow.ends_with_run`, `nsb-ends-note`), a VM that hangs (`apply.rs` `old_vm`: made again only when it is sure) | `crates/host/src/forks.rs`, `crates/host/src/agent/spawn.rs`, `crates/host/src/clone_ops.rs` (`clones_elsewhere`), `sandbox/crates/sandbox/src/{session,project}.rs` (`worked_in_the_folder`, `file_to_read`), `src/tui/run.rs` (`work_in_folder_message`), tests `tests/forks_cli.rs`, live `crates/client/tests/upgrade_live.rs` |
| A VM whose supervisor died (`vm.lock` held by the VM process for its life, pid + creation stamp in it; the VM ends itself once its supervisor is gone, `NANOSB_VM_OWNER`; `end_orphan` ends one that is left, never an unproven process) used by every stop, start, remove, failed create, `gc`, `cleanup` and the desktop's force stop | `crates/host/src/supervisor/vm.rs`, `runtime/crates/runtime/src/runtime/libkrun.rs` (`bind_to_owner`), `crates/host/src/supervisor/client.rs` (`wait_down`, `stop`), `desktop/src-tauri/src/force_stop.rs` (`without_supervisor`) |
| The environment of a sandbox that is started again (values in no file, names and sources in `origin.json`: `Origin`; looked up by every front door, a name without a value refuses the start; `restart -e` / `--env-file` / `--allow-no-env`; protocol `start` / `restart` `env`, capability `start_env`) | `crates/host/src/boot_env.rs`, `crates/host/src/deploy.rs` (`Origin`), `src/deploy.rs` (`StartEnv`, `start_for`), `sandbox/crates/sandbox/src/config/file.rs` (`manifest_sandbox`), `desktop/src-tauri/src/start_env.rs`, tests `tests/start_env_cli.rs` |
| Supervisor boot phases (`state.json` `boot` while `starting`: ids, labels, throttled writer; runtime SDK `create_with_boot_progress`) and a failed start (`state.json` `failure`; the guest wait ends when the VM exits; host waits end on a terminal state or a dead supervisor, and never read the last run's state: `Spawned`; one start at a time, `start.lock`, claimed with `StartClaim`, which names the project clone it makes in `start-clone.json`; a supervisor on its way out says so, `state.json` `ending`, and a start waits for it: `SupervisorClient::life`) | `crates/host/src/supervisor/{mod,boot}.rs`, `crates/host/src/deploy.rs` (`start_ended`, `Spawned`, `StartWatch`), `crates/host/src/starting.rs`, `runtime/crates/runtime/src/boot_progress.rs`, `src/supervisor/mod.rs` (`boot_recorder`, `wait_for_guest_exec`: the agent must answer the exec channel handshake (`ExecClient::probe`) within 90 s or `NANOSB_GUEST_WAIT_SECS`, else the start fails; `exec_ready` in `state.json`), `src/supervisor/vm_log.rs` (the boot's last lines: the guest agent's from the console until it says that the boot is over, `VmDriver::boot_output`, `BOOT_END_ENV`, and the kernel's from this process's log, on Windows from the VM process's; live test `cli_state_live` `a_boot_that_the_guest_ends_says_why`), the control socket served while the sandbox starts (status, stop/kill) and while it stops (`serve_stopping`: also `wait`, the rest `invalid_state`) `src/supervisor/boot_control.rs`, `docs/runtime-capability-contract.md` §3.1 |
| What a client is told when its sandbox ends (`wait`, followed logs, streams, status; the supervisor answers what it took before it exits, `End`, `owed.rs`; the helper has the last word when the supervisor goes without one: `proxy_with`, `how_it_ended`, `keep_end`; 255 = not known; how long a request or a frame may be, `MAX_REQUEST_LINE`; and a client that leaves: `client_left`, `LocalStream::hung_up`, a command that takes nothing killed by its id, `ExecClient::end`) | `src/supervisor/mod.rs` (`End`), `src/supervisor/owed.rs`, `src/supervisor/transport.rs`, `src/bin/nanosb_runtime.rs`, `crates/host/src/supervisor/client.rs` (`settled_state`, `is_end_of`), `tests/helper_requests.rs`, live `crates/client/tests/{sandbox_end_live,helper_requests_live}.rs`, `docs/protocol/protocol.md` (When the sandbox ends) |
| Host/shim supervisor entrypoint (`nanosb supervise`) | `src/main.rs` (`cmd_supervise`), `crates/host/src/deploy.rs`, `crates/host/src/agent/spawn.rs`, `docs/runtime-capability-contract.md` |
| libkrun fork (pin, commits, init-hook env) | `runtime/scripts/build-libkrun.sh` (`LIBKRUN_SHA`), `runtime/scripts/patches/README.md`, `nanosandboxai/libkrun`@`nanosandbox` |
| libkrunfw carry (submodule pin + Docker netfilter overlay + kernel tarball) | `runtime/deps/libkrunfw` gitlink, `runtime/scripts/ci/enable-docker-netfilter.py`, `runtime/scripts/ci/check-docker-netfilter-config.py`, `runtime/scripts/ci/fetch-kernel-tarball.sh`, `runtime/scripts/ci/write-netfilter-marker.sh`, `runtime/crates/runtime/src/firmware.rs`, `.github/workflows/{deps-build,release}.yml` |
| SDK version (single source of truth) | `VERSION` + `scripts/set-sdk-version.sh` (`--check` = drift gate) |
| SDK publish pipeline | `.github/workflows/sdk-{ci,release,smoke}.yml` + `scripts/sdk/{check-published,publish,install-smoke}.sh` |
| SDK runtime provisioner | `scripts/sdk/ensure-runtime.sh` (embedded in each SDK) |
| Per-platform runtime bundle | `nanosandbox-runtime-<os>-<arch>.tar.gz` under the `v<VERSION>` release (layout below) |

## SDK runtime provisioning (MANDATORY)

The nanosandbox runtime is **auto-provisioned by each SDK** — installing the SDK
is the only step a user needs. `ManagedRuntime` resolves the `nanosb-runtime`
helper (`NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin/nanosb-runtime` → `PATH` → the
repo `target/debug/nanosb-runtime`) and, if it is absent, runs the shared
provisioner to download, verify, and install it. Rules:

1. **No separate runtime install step.** Each SDK's `ManagedRuntime` provisions
   the runtime itself on first use. The package-manager install of the SDK is the
   only step.
2. **The provisioner is a single source of truth, embedded in every SDK.**
   [`scripts/sdk/ensure-runtime.sh`](scripts/sdk/ensure-runtime.sh) is the
   canonical provisioner. Its content is **embedded byte-identical** in every
   SDK so auto-provisioning works from an installed package with no repo present.
   Any change to it MUST be re-synced into every embed (see "7 embed locations"
   below).
3. **Version is pinned to the SDK release.** The runtime version is the SDK's
   release version (root [`VERSION`](VERSION)); the provisioner downloads
   `v${NANOSB_VERSION}/nanosandbox-runtime-<os>-<arch>.tar.gz` and installs it
   only if it matches the `<bundle>.sha256` published beside it, or
   `NANOSB_RUNTIME_SHA256` when that is set.
4. **The release MUST publish per-platform runtime bundles.** Every release must
   attach `nanosandbox-runtime-<os>-<arch>.tar.gz` for each supported platform,
   each with its `.sha256` beside it.
   Bundle layout: `bin/nanosb-runtime`, `bin/gvproxy`, `libs/libkrunfw*.dylib`,
   `libs/libkrunfw.docker-netfilter` (when the firmware carries the Docker
   netfilter overlay), `libs/libkrunfw.activity-ebpf` (when it carries the
   eBPF kernel-sensor overlay), `guest-bin/exec-agent`, and
   `entitlements.plist`.
5. **macOS: re-sign with the hypervisor entitlement.** After unpacking, the
   provisioner ad-hoc re-signs `nanosb-runtime` with the
   `com.apple.security.hypervisor` entitlement (from `entitlements.plist`) so
   Hypervisor.framework works.

Config comes from the environment: `NANOSB_HOME` (install root), `NANOSB_VERSION`
(version to download), `NANOSB_RUNTIME_URL` (release base URL), `NANOSB_OFFLINE=1`
(never download), `NANOSB_RUNTIME_SHA256` (expected sha256), `NANOSB_PROVISIONER`
(explicit provisioner path).

### The 7 embed locations

The provisioner is embedded in these files, one per SDK. Keep them in sync with
`scripts/sdk/ensure-runtime.sh`:

| SDK | Embed location |
|-----|----------------|
| Rust | `sdk/rust/src/ensure_runtime.sh` (included by `sdk/rust/src/managed_runtime.rs`) |
| Python | `sdk/python/nanosandbox/runtime.py` |
| TypeScript/Node | `sdk/typescript/nanosandbox/runtime.mjs` |
| Go | `sdk/go/nanosandbox/runtime.go` |
| Ruby | `sdk/ruby/lib/nanosandbox/runtime.rb` |
| Java | `sdk/java/src/main/java/nanosandbox/ManagedRuntime.java` |
| C#/.NET | `sdk/dotnet/nanosandbox/ManagedRuntime.cs` |

(Kotlin reuses the Java SDK's `ManagedRuntime`, so it has no separate embed.)

## SDK versioning & publishing

The eight language SDKs share one version, held in the root [`VERSION`](VERSION)
file. `scripts/set-sdk-version.sh <semver>` propagates it to every manifest
(root `Cargo.toml`, `Cargo.lock` workspace members, Python, TypeScript, Java,
Ruby gemspec, .NET csproj, Kotlin Gradle); `--check` fails on drift and runs as
the `version-drift` gate in CI. Never hand-edit a single manifest.

Publishing is tag-driven and independent of the product `v*` release:

- `.github/workflows/checks-sdk.yml` — the SDK group of the PR checks, called by
  `ci.yml` after the runtime group (`docs/ci.md`): the conformance harness
  artifact and one job per language (unit + conformance + dry-run package);
  the `version-drift` gate is a job of `ci.yml`.
- `.github/workflows/sdk-release.yml` — `sdk-v*` tag (or `workflow_dispatch`
  with `dry_run`) publishes every SDK behind the `sdk-release` environment using
  registry token secrets: `CARGO_REGISTRY_TOKEN` (crates.io), `PYPI_API_TOKEN`
  (PyPI), `NPM_TOKEN` (npm), `RUBYGEMS_API_KEY` (RubyGems), `NUGET_API_KEY`
  (NuGet), Go via a `sdk/go/v*` tag, and Java + Kotlin to Maven Central
  (`MAVEN_TOKEN` plus a mandatory GPG key via `MAVEN_GPG_PRIVATE_KEY` /
  `MAVEN_GPG_PASSPHRASE`).
  `scripts/sdk/publish.sh` skips already-published versions (idempotent).
- `.github/workflows/sdk-smoke.yml` — installs each published SDK from its real
  package manager in a scratch environment (`scripts/sdk/install-smoke.sh`).

Each SDK **auto-provisions the runtime** on first use (see "SDK runtime
provisioning" above), so publishing an SDK is the only delivery step — no
separate runtime install is shipped or expected. The runtime version is pinned
to the SDK release version (`VERSION`); the release pipeline must therefore also
publish the per-platform `nanosandbox-runtime-<os>-<arch>.tar.gz` bundle at
`v${NANOSB_VERSION}` for that version to be resolvable.

Registry targets: Rust/Python/npm/Ruby as `nanosandbox-sdk`; .NET as
`Nanosandbox.Sdk`; Go module path unchanged; Java
`ai.nanosandbox:nanosandbox-sdk`, Kotlin `ai.nanosandbox:nanosandbox-sdk-kotlin`.
| CI layout (the checks layer: `ci.yml` → `checks-{runtime,tui,desktop,sdk}.yml`, runtime first, "All checks" `ci-ok`; the Linux libkrun setup `.github/actions/rust-libkrun`; the Mac mini clean-up every `nanosb-mac` job runs before and after itself `.github/actions/clean-runner` + `scripts/ci/clean-runner.py`, checked by `scripts/ci/check-clean-runner.py`; the live suites and their groups `scripts/ci/live-suites.tsv`, checked by `scripts/ci/check-live-suites.py`) | `docs/ci.md`, `.github/workflows/ci.yml`, `.github/workflows/checks-*.yml`, `.github/actions/clean-runner/action.yml`, `scripts/ci/live-suites.tsv`, `docs/superpowers/specs/2026-12-25-ci-test-layers-design.md` |
| Current version + release policy | `VERSION`, `scripts/set-version.sh`, this file ("Versioning and releases") |

## Models registry is CI-managed (MANDATORY)

`registries/models/models.json` (schema **v2**) is the source of truth for the per-agent
model lists and the **credential providers** each agent can be configured with. The
per-agent resolution rules (mode single/collapse/derived, overrides, OAuth) live in
`registries/models/providers.yaml` and are compiled by `scripts/models/sync.py` into
`registries/models/provider-catalog.json`. Every consumer reads that artifact:

- runtime — `sandbox/crates/sandbox/src/providers.rs` (embedded, compressed by its `build.rs`)
- configurator — `nanosandbox-ai/src/app/lib/agentKeys.ts` (reads the copied artifact)
- validator — `scripts/models/validate.py` (collapse-aware)

- **Never hand-edit any of these.** Regenerate with `python3 scripts/models/sync.py` (or
  `scripts/models/update-models.py`): `--offline` derives from the committed snapshot,
  `--check` verifies `models.json` + `provider-catalog.json` are in sync. Adapters live in
  `scripts/models/sources/`; the schema is `registries/models/models.schema.json`.
- **Never rewrite model strings.** A model's provider is derived from its `/`-prefix; the
  rules normalize provider *keys* (e.g. `vertex` → `vertex_ai`; goose collapses every
  non-first-party provider to `openrouter`) and never touch the model string.
- **Keep it validated.** `python3 scripts/models/validate.py` must pass; the `models` job in
  `.github/workflows/ci.yml` enforces it on every push and
  `.github/workflows/update-models.yml` refreshes the catalog weekly via PR. Any change to an
  agent's models/providers MUST keep the Rust `sandbox::providers` tests and the
  `nanosandbox-ai` `verify-resolver` gate green.

## License

Apache-2.0 (see [`LICENSE`](LICENSE)).
