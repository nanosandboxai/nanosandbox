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
| `crates/host` | Thin host layer: supervisor client + state (no TUI, no FFI) |
| `runtime/` | MicroVM engine (libkrun FFI), OCI images; `runtime/crates/runtime-config` is the FFI-free config-types crate (re-exported as `runtime::config`) |
| `sandbox/` | Agent-aware sandbox SDK + `deploy` module + `sandbox.yml` parsing |
| `sdk/` | 8 language SDKs (Rust, Python, TypeScript/Node, Go, Ruby, Java, C#/.NET, Kotlin) + `conformance/` |
| `registries/` | Open-source MCP registry sources, agent VM images |
| `examples/` | Runnable sample sandboxes (`sandbox.yml`) across all agent types |
| `install-deps/` | Runtime dependency (libkrunfw + gvproxy) installer |
| `guest/crates/exec-agent` | In-guest exec agent (linux/aarch64, cross-compiled) |
| `guest/crates/ksensor-common` | Kernel-sensor binary record ABI (`#![no_std]`, no deps; shared by the eBPF programs, the relay and `crates/monitor`; own workspace, test from its directory), plus the sensor's pure decisions (tamper rules, argv packing), syscall tables, program/attach list and the BTF relocation resolver |
| `guest/crates/ksensor-ebpf` | eBPF kernel-sensor programs (`aya-ebpf`, target `bpfel-unknown-none`, nightly; own workspace). Built and embedded by `guest/crates/exec-agent/build.rs` |
| `docs/` | Protocol spec, ADRs, epics/plans, live-verification reports |
| `scripts/` | Install, packaging, and smoke-test scripts |
| `test/` | Shell-based CLI/config integration tests |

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
(cd guest/crates/exec-agent && cargo test --lib --bins)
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

# Protocol conformance harness
cargo build -p nanosb-conformance

# Local PTY smoke harness (launch + /help only — NOT the TUI test suite)
scripts/tui-smoke.sh

# In-guest exec-agent tests (aarch64 musl build; runs in an alpine container on
# macOS). Needs: rustup target add aarch64-unknown-linux-musl; installs the
# eBPF toolchain unless KSENSOR_EBPF_TOOLCHAIN / KSENSOR_EBPF_OBJECT is set
scripts/guest-test.sh

# Terminal latency / throughput harness (VM-free; numbers go to docs/reports/)
cargo test -p nanosb-cli --lib tui::latency_test -- --nocapture --test-threads=1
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
- **End-to-end lifecycle** (create → connect → send → reconnect → kill over the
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
  and `guest/crates/exec-agent/Cargo.toml`). Member crates use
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
   and confirm `scripts/set-sdk-version.sh --check` reports no drift (the SDK CI gate).
2. Commit `VERSION` + all manifests together (`chore(release): vX.Y.Z`).
3. `git tag vX.Y.Z && git push origin vX.Y.Z` — the tag triggers
   `release.yml`, which builds and publishes the release (assets, checksums,
   install scripts).
4. Verify the published assets and write release notes that summarize the changes
   and call out any breaking change.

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
cgroup controllers init enables for a monitored workload, `cpuset,pids` without
Docker, unset (all, `cpu` included) with it; `cpu` only when listed or unset) and
macOS virtiofs hardening. The fork's `main` tracks upstream and has diverged from
`nanosandbox` — never build from or push customizations to `main`.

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
  run by the `rust` job of `ci.yml`; they fail without the libkrunfw submodule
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
| TUI slash-commands | `src/tui/commands.rs` (`HELP_ENTRIES`) |
| TUI tests (frames/handlers/E2E) | `src/tui/tests.rs` (ratatui `TestBackend`) + `src/tui/vm_test.rs` |
| `sandbox.yml` schema / defaults | `sandbox/crates/sandbox/src/config/file.rs` + `config/mod.rs` |
| Runtime `SandboxConfig` defaults | `runtime/crates/runtime/src/config/mod.rs` |
| Wire protocol | `docs/protocol/protocol.md` + `crates/protocol` |
| Guest sensor relay channel (vsock 1025, hello v1/v2, kernel-sensor records) | `docs/protocol/activity-relay.md` + `crates/protocol/src/activity_relay.rs` + `guest/crates/ksensor-common` + host parser `crates/monitor/src/ksensor.rs` |
| Guest sensor relay (loads/attaches the eBPF sensor, watched dirs, start-up tags, disk-mode root handoff) | `guest/crates/exec-agent/src/monitor.rs` (`exec-agent monitor`; aya 0.14) + design §4.1–4.4 |
| Host ↔ guest exec channel (v1/v2 framing, sessions) | `docs/protocol/exec-channel.md` + `crates/protocol/src/exec_v2.rs` + `guest/crates/exec-agent/src/serve.rs` + `runtime/crates/runtime/src/exec.rs` + recording proxy `src/supervisor/{exec_proxy,exec_tap}.rs` |
| Terminal transport threat model | `docs/architecture/terminal-transport-security.md` |
| Environment variables | `src/deploy.rs`, `src/supervisor/mod.rs`, `src/tui/run.rs`, `src/tui/terminal.rs` (`NANOSB_SESSION_IDLE_SECS`), `runtime/crates/runtime/src/exec.rs` (`NANOSB_EXEC_PROTOCOL`), `sandbox/crates/sandbox/src/agents_registry.rs`, `scripts/install.sh`, `crates/monitor/src/policy.rs` (`NANOSB_MONITOR_POLICY`), `crates/monitor-export/src/config.rs` (`NANOSB_MONITOR_EXPORT`) |
| Agent model catalog + per-agent providers | `registries/models/models.json` (schema `models.schema.json`, provider map `providers.yaml`, sync `scripts/models/`, adapters `scripts/models/sources/`) |
| Install paths / bundles | `scripts/install.sh`, `install-deps/install.sh`, `scripts/package-sdk.sh`, `scripts/sdk/build-runtime-bundle.sh` |
| Host/shim supervisor entrypoint (`nanosb supervise`) | `src/main.rs` (`cmd_supervise`), `crates/host/src/deploy.rs`, `docs/runtime-capability-contract.md` |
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
   `v${NANOSB_VERSION}/nanosandbox-runtime-<os>-<arch>.tar.gz` and verifies it
   with `NANOSB_RUNTIME_SHA256`.
4. **The release MUST publish per-platform runtime bundles.** Every release must
   attach `nanosandbox-runtime-<os>-<arch>.tar.gz` for each supported platform.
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

- `.github/workflows/sdk-ci.yml` — PR gate: the conformance harness artifact,
  one job per language (unit + conformance + dry-run package), and `version-drift`.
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
| Current version + release policy | `VERSION`, `scripts/set-version.sh`, this file ("Versioning and releases") |

## Models registry is CI-managed (MANDATORY)

`registries/models/models.json` (schema **v2**) is the source of truth for the per-agent
model lists and the **credential providers** each agent can be configured with. The
per-agent resolution rules (mode single/collapse/derived, overrides, OAuth) live in
`registries/models/providers.yaml` and are compiled by `scripts/models/sync.py` into
`registries/models/provider-catalog.json`. Every consumer reads that artifact:

- runtime — `sandbox/crates/sandbox/src/providers.rs` (embedded via `include_str!`)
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
