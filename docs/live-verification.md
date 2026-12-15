# Live-VM verification — Epic 1 Multi-language Sandbox SDK

> Newer measured reports (terminal latency, egress, terminal transport
> verification) live in [`reports/`](reports/README.md).

**Date:** 2026-10-12
**Branch:** `feat/epic-1-sdk`
**Test:** `crates/client/tests/live_conformance.rs` (Rust reference, `#[ignore]`-gated) + the per-SDK live E2E below + `scripts/test-packaged-boot.sh`
**Result:** ✅ **PASS** — all 8 bindings boot a real microVM; volumes, disk-only snapshots, and the packaged install are served through the installed helper.

This run is the AC5 / AC6 / AC9 evidence for Epic 1 that requires a **real
microVM** (libkrun + gvproxy + a cached image). It builds/spawns the real
`nanosb-runtime` helper (`serve`), connects `nanosb-client`, and drives the
operations that cannot be faked by the CI conformance harness.

## Prerequisites

| Requirement | Checked | Notes |
|---|---|---|
| macOS Apple Silicon (arm64) | ✅ | `uname -m` → `arm64` |
| `nanosb-runtime` binary | ✅ | `target/debug/nanosb-runtime` (built via `cargo build -p nanosb-cli --bin nanosb-runtime`) |
| libkrun | ✅ | `~/.nanosandbox/lib/libkrun.a` |
| libkrunfw | ✅ | `~/.nanosandbox/libs/libkrunfw.5.dylib` |
| gvproxy | ✅ | `~/.nanosandbox/bin/gvproxy` |
| Hypervisor.framework | ✅ | `nanosb doctor` → 4/4 checks passed |
| Cached image | ✅ | `library/alpine:latest` (4.0 MB, pulled 16 h before run) |

`nanosb doctor` output before the run:

```
[✓] Architecture: Apple Silicon (aarch64)
[✓] libkrunfw Kernel Firmware: found (libkrunfw.5.dylib)
[✓] Hypervisor.framework: available
[✓] gvproxy: available (full outbound networking)
4 checks passed, 0 errors, 0 warnings
```

## Exact command

```bash
cargo build -p nanosb-cli --bin nanosb-runtime --no-default-features --features runtime-host
cargo test -p nanosb-client --test live_conformance -- --ignored --nocapture
```

Optional overrides:

```bash
NANOSB_RUNTIME_BIN=/path/to/nanosb-runtime \
NANOSB_TEST_IMAGE=library/alpine:latest \
  cargo test -p nanosb-client --test live_conformance -- --ignored --nocapture
```

## Result

```
running 1 test
nanosb-runtime: listening on /var/folders/.../nsb-live-51401/helper.sock
live_conformance: exec ok; snapshots create/list/restore/remove ok
test live_conformance_smoke ... ok

test result: ok. 1 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 5.41s
```

A real microVM booted (create returned `Running`, `exec` returned
`hello-from-live`, `metrics.disk_used_bytes > 0`). Cleanup verified: no leftover
sandbox dirs under `~/.nanosandbox/sandboxes/`, no leftover temp dirs, no
leftover volumes.

## What passed (verified against a live VM)

| Area | Verbs exercised | Outcome |
|---|---|---|
| Lifecycle | `create` (boots VM) → `get` → `exec` → `stop` → `remove` → `list` | ✅ |
| Filesystem | `fs_write` / `fs_read_to_string` / `fs_exists` / `fs_mkdir` / `fs_stat` | ✅ |
| Observability | `logs` (non-empty), `metrics` (disk used > 0) | ✅ |
| Secrets (AC7) | `secret_set` / `secret_list` / `secret_remove`; values never returned (`value: None`) | ✅ |
| Pause / resume (AC6) | `pause` (SIGSTOP) → state still `Running` → `resume` (SIGCONT) → `exec` succeeds | ✅ |
| Volumes (AC5) | `volume_create` / `volume_list` / `volume_get` / `volume_remove` **via the sandbox control socket** | ✅ |

## Per-SDK live E2E

Every language SDK ships a `ManagedRuntime` (locate + spawn `nanosb-runtime
serve` on a private socket) and an opt-in live test that drives a **real
microVM** — the same operations as the Rust reference above. Requires macOS
arm64 + libkrun/gvproxy + a cached image; each test is skipped with a clear
reason otherwise.

| SDK | Command | Result |
|---|---|---|
| Rust (reference) | `cargo test -p nanosb-client --test live_conformance -- --ignored` | ✅ PASS |
| Python | `NANOSB_E2E=1 python3 sdk/python/tests/test_e2e.py` | ✅ PASS |
| TypeScript/Node | `NANOSB_E2E=1 node --test sdk/typescript/tests/e2e.test.mjs` | ✅ PASS |
| Go | `NANOSB_E2E=1 go test ./sdk/go/e2e -run TestLiveMicroVMSmoke` | ✅ PASS |
| Ruby | `NANOSB_E2E=1 ruby -I sdk/ruby/lib sdk/ruby/test/test_e2e.rb` | ✅ PASS |
| Java | `NANOSB_E2E=1 mvn -f sdk/java/pom.xml test -Dtest=E2ETest` | ✅ PASS |
| Kotlin | `NANOSB_E2E=1 java -cp sdk/kotlin/nanosandbox-sdk-kotlin.jar nanosandbox.kt.E2EKt` | ✅ PASS |
| C#/.NET | `NANOSB_E2E=1 dotnet test sdk/dotnet --filter E2ETest` | ✅ PASS |

Each test boots a real microVM and asserts: create→running, get, exec stdout,
`exec_stream` (streamed stdout + exit code), `shell` (buffered script),
`attach` (open the console session), fs write/read/exists/mkdir/stat, logs
non-empty, metrics disk>0, list contains, secret set/list (value
redacted)/remove, pause→running→resume→exec, volume create/list/remove, snapshot
create/list/restore/remove, stop, remove. See
`docs/plans/2026-10-11-sdk-live-e2e-plan.md`.

All eight were re-run and recorded **PASS** on macOS arm64 against a real
microVM on 2026-10-12 (Rust reference 5.47 s; Python 4.94 s; TS 5.10 s; Go
5.03 s; Ruby `1 runs, 29 assertions, 0 failures`; Java `Tests run: 1, Failures:
0, Errors: 0`; Kotlin `PASS kotlin live microVM smoke`; C# `Passed! - Failed: 0,
Passed: 1`). The Rust reference test also tears down the `*-restored` sandbox it
creates, so a run leaves no sandbox dir or VM process behind.

## Packaged install (AC9)

`scripts/test-packaged-boot.sh` proves the WS9 bundle is self-contained:

```bash
scripts/test-packaged-boot.sh
```

It runs `package-sdk.sh` → the bundle's `install.sh` into a **fresh**
`NANOSB_HOME` → verifies the installed helper is code-signed → boots a real
microVM through the **installed** helper (`NANOSB_RUNTIME_BIN` unset, so
`ManagedRuntime` resolves `$NANOSB_HOME/bin/nanosb-runtime`). The bundle ships
the helper, `gvproxy`, `libkrunfw.5.dylib`, **and** the guest `exec-agent`
(`$NANOSB_HOME/guest-bin/exec-agent`); the supervisor and client resolve the
sandbox dir and guest bin from `NANOSB_HOME`.

```
==> 3/5 verify the installed helper is code-signed
/tmp/nsb9.XXXXXX/nanosandbox-home/bin/nanosb-runtime: satisfies its Designated Requirement
==> 5/5 boot a real microVM through the INSTALLED helper
Ran 1 test in 5.322s
OK
PASS: packaged install boots a microVM with zero extra setup (AC9)
```

## Blockers (precise)

### 1. Volumes — FIXED

The helper daemon now proxies `VolumeCreate`/`VolumeList`/`VolumeGet`/
`VolumeRemove`/`MountAdd` to the supervisor (mirroring the secret verbs) and
advertises `Capability::Volumes`. `volume_create` → `volume_list` →
`volume_get` → `volume_remove` round-trips cleanly through the helper socket.
(Fixed in `src/bin/nanosb_runtime.rs`; the supervisor already implemented the
registry.)

### 2. Snapshots — disk-only (AC6)

The helper daemon now serves the snapshot verbs from a disk-only store
(`src/supervisor/snapshots.rs`; see `docs/decisions/snapshots.md`) and
advertises `Capability::Snapshots`: `snapshot_create` → `snapshot_list` →
`snapshot_restore` (materialises a new, independent sandbox directory) →
`snapshot_remove` round-trips through the helper socket. Memory/process capture
and booting a VM on the restored writable layer are out of scope (epic R3).

## AC mapping

| AC | Evidence |
|---|---|
| AC5 (exec/exec_stream/shell/attach/fs/logs/metrics/volumes in every binding) | ✅ live in all 8 bindings on a next-mode vanilla image: exec/exec_stream/shell/attach + fs/logs/metrics/volumes all pass |
| AC6 (snapshot + restore, pause + resume) | pause/resume ✅ live in all 8; disk-only snapshot create/list/restore/remove ✅ live in all 8 (memory capture deferred under R3) |
| AC9 (bundled macOS arm64, `NANOSB_HOME`) | ✅ `scripts/test-packaged-boot.sh` — bundle install into a fresh `NANOSB_HOME` boots a real microVM; helper + `gvproxy` + `libkrunfw` + guest `exec-agent` all resolved from `NANOSB_HOME` |

## Re-running

All live tests are opt-in / `#[ignore]`-gated so CI stays green without a VM.
Re-run any of them with the exact command in the matrix above, and re-run the
packaged-install check with `scripts/test-packaged-boot.sh`.

## Epic 7 — Docker-in-VM (Tier 1)

> Which test proves which Docker behavior (unit vs live, and the open gaps):
> [docker-in-microvm-test-matrix.md](docker-in-microvm-test-matrix.md).

Verified on macOS arm64 (next mode) on 2026-10-19 with a Docker-enabled agent
image (`claude-docker`) cached from a local registry.

```bash
NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
NANOSB_TEST_DOCKER_IMAGE=localhost:5050/claude-docker:latest \
  cargo test -p nanosb-client --test epic7_docker_live -- --ignored --nocapture
```

Observed inside the microVM:

- `/dev/vda` (virtio-blk serial `disk0`) formatted ext4 and mounted at
  `/var/lib/docker`; `df` shows the 4 GiB data disk.
- `docker info`: `Storage Driver: overlay2`, `Cgroup Version: 2`,
  `Docker Root Dir: /var/lib/docker`.
- `docker run --rm --network host hello-world` → exit 0, "Hello from Docker!".
- As the non-root agent user: `su -s /bin/sh developer -c 'docker info'` and
  `... 'docker run --rm --network host hello-world'` both succeed;
  `claude --version` → `2.1.303 (Claude Code)`.
  (Note, 2026-12-09: this run predates the pure, user-less base images; the
  `developer` user now exists only when the workload user is `developer`, so
  the live test sets `user: "developer"` in its spec.)

Tier 1 has no default bridge; use `--network host` for containers that need
outbound networking. Tier 2 bridge/NAT networking is implemented (Epic 8);
gate it on the `docker_bridge` capability (advertised only on a protocol `1.1.0`
hello) and set `docker.network: bridge`.
A live bridge-mode VM test remains opt-in:

```bash
NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
NANOSB_TEST_DOCKER_IMAGE=localhost:5050/claude-docker:latest \
  cargo test -p nanosb-client --test epic8_bridge_live -- --ignored --nocapture
```

### Bridge mode needs a netfilter-enabled guest firmware

`dockerd`'s default bridge creates an nftables `nat` chain, so the deps-bundle
`libkrunfw` must be built with the Docker netfilter/bridge/NAT overlay
(`runtime/scripts/ci/enable-docker-netfilter.py`, applied by
`runtime/scripts/build-all.sh` and the deps pipeline). A firmware that predates
the overlay boots Tier 1 fine but fails bridge mode with:

```
failed to create NAT chain DOCKER: iptables --wait -t nat -N DOCKER:
iptables v1.8.9 (nf_tables): TABLE_ADD failed (Operation not supported): table nat
```

**Status (2026-10-28):** the locally installed deps firmware predates the
overlay, so the bridge live test fails with the NAT-chain error above until the
deps bundle is rebuilt (`runtime/scripts/build-all.sh libkrunfw`; on macOS,
`scripts/dev/build-netfilter-firmware-macos.sh`). Tier 1
(`epic7_docker_live`) passes against the same firmware. Rebuild the firmware
before treating the bridge test as evidence.

## Docker status / restart / resize / bridge-MTU tests (2026-12-10)

**Host:** macOS 26 (Darwin 25.6), arm64, next mode. **libkrun:** fork pin
`9fbc8426`, built with `panic=abort`. **Firmware:** libkrunfw built from the
pinned submodule with the Docker netfilter overlay (including `NFT_COMPAT`),
kernel 6.12.76, marker `libkrunfw.docker-netfilter` installed next to it.
**Image:** `localhost:5050/nanosandbox/claude-docker:dev`, built from
`registries/docker/Dockerfile.docker-base` + `Dockerfile.claude` inside a
Docker-enabled sandbox (`docker build --network host`) and pushed to a
registry published from that sandbox. Both the image and the firmware are now
reproduced by `scripts/dev/build-docker-test-image.sh` and
`scripts/dev/build-netfilter-firmware-macos.sh` (see
[runtime-setup.md](runtime-setup.md#building-docker-test-images-and-netfilter-firmware-locally)).

```bash
NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev \
  cargo test -p nanosb-client --test epic7_docker_live --test epic8_bridge_live \
  -- --ignored --nocapture --test-threads=1
```

| Test | Result |
|------|--------|
| `epic7_docker_live` (developer user, overlay2 on ext4, `hello-world`, `claude --version` as developer) | pass |
| `docker_reaches_ready_status` (blank disk formatted by the guest) | pass |
| `stale_socket_is_not_running` (graceful stop drains dockerd; images persist) | pass |
| `status_failed_when_dockerd_missing` (plain `claude` image) | pass |
| `grown_disk_is_resized` (2 GiB → 4 GiB, `resize2fs` on boot) | pass |
| `epic8_bridge_live` (default `docker0` bridge, NAT, published port) | pass |
| `bridge_mtu_from_daemon_json` (MTU 1400 from `daemon_json` only) | pass |

The same run also passed `boot_env_live`, `epic5_live`, `helper_e2e` and the
TUI `tui::vm_test` (3 tests). A graceful stop of a Docker sandbox took about
3 s (drain about 2 s), and the next boot mounted the data disk with no ext4
journal recovery. Linux/KVM was not part of this run.

## Docker lifecycle, registry auth, TUI and apply live tests (2026-12-11)

**Host:** macOS 26.6.2 (Darwin 25.6), arm64, next mode. **libkrun:** fork pin
`9fbc8426`. **Firmware:** `libkrunfw.5.dylib` (sha256 `52814e9d…3359d`) with the
Docker netfilter overlay, kernel 6.12.76 (marker
`libkrunfw.docker-netfilter`). **Image:**
`localhost:5050/nanosandbox/claude-docker:dev`, manifest digest
`sha256:70da65f23f2ecad9b22552b8866de0d20172f44186d0ac1a76fe46c513d61b76`
(cached 2026-12-10; the `localhost:5050` registry was not running, so every
boot used the cached-image fallback).

```bash
export NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
  NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
  NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev
cargo test -p nanosb-client --test docker_lifecycle_live --test registry_auth_live \
  -- --ignored --nocapture --test-threads=1
cargo test -p nanosb-cli --lib tui::vm_test::docker_interactive_session_runs_as_developer \
  -- --ignored --nocapture
NANOSB_LIVE=1 NANOSB="$PWD/target/debug/nanosb" bash test/test_apply_docker_live.sh
```

| Test | Result |
|------|--------|
| `paused_stop_drains_live` (pause, graceful stop in 4.5–6.0 s, next boot has no ext4 journal recovery on `/dev/vda`) | pass |
| `in_place_restart_keeps_images_live` (`hello-world` survives `restart`; one `internal-boot-vm` child of the same supervisor) | pass (after the fix below; failed before it) |
| `vmm_crash_reports_exit_code_live` (`kill -ABRT <state.pid>` → `stopped`, `exit_code` 134, no VM process left, `died from signal 6` logged) | pass |
| `offline_cached_image_live` (registry unreachable, `pull_policy: never` → starts; `Registry unavailable … using the cached image` logged) | pass |
| `docker_build_needs_host_network_live` (`--network host` builds; without it `network bridge not found`) | pass |
| `user_share_is_confined_and_usable_live` (RW `/work` share, 5 boots, host reads each file, no `BadActivate`; stops 5.7–6.9 s) | pass |
| `authenticated_pull_from_private_registry` (credentialed pull as root and `developer`; anonymous pull refused; password absent from `config.json`, `deploy.json`, `/proc/cmdline`, workload env; `/agent/env` gone) | pass |
| `tui::vm_test::docker_interactive_session_runs_as_developer` (PTY session `id -un` → `developer`; `docker info` succeeds) | pass |
| `test/test_apply_docker_live.sh` (apply → `docker: ready`; `--dry-run` and re-apply `unchanged`; `exec -- docker info`; stop in 4–6 s; `rm`) | pass (6/6) |

**Bug found and fixed in this run:** an in-place `restart` of a Docker sandbox
failed to mount `/var/lib/docker` (ext4 "bad geometry", `EINVAL`). libkrun's
raw block backend (imago) applies a guest discard that reaches the end of the
disk as a host `truncate`, and the first boot's `mkfs.ext4` discards the whole
device, leaving `docker-data.img` 64 KiB short. A fresh supervisor regrew it
(`create_docker_data_image`), the in-place restart did not; it now does
(`restore_docker_data_disk` in `src/supervisor/mod.rs`).

**Notes:**
- From a guest, the host-published registry port is reached through the
  gvproxy host alias `192.168.127.254`; `192.168.127.1` (the gateway) and
  `host.containers.internal` did not answer.
- Inside the guest, dockerd does not resolve `localhost` (it asks the guest
  DNS), and `docker login` to `127.0.0.1:<port>` needs that address in
  `insecure-registries`.
- `SandboxClient::create` reads its ack with the default 30 s request timeout
  while the helper keeps booting for up to 300 s; on a loaded host one Docker
  create exceeded 30 s. The tests then wait (bounded) for `running`.
- Without credentials `docker pull` from the htpasswd registry fails with
  `no basic auth credentials` (dockerd's wording for a credential-less 401).
- `offline_cached_image_live` does not touch the user's registry: it clones the
  cached manifest record under `127.0.0.1:9` (nothing listens there) and
  removes the clone afterwards.

**Linux/KVM:** pending — no Linux/KVM host was available; these tests have
not run there.

## Docker-in-microVM full verification (2026-12-11, finishing pass)

Every Docker live suite re-run in one pass, one VM at a time, after the local
gates. Behavior → test mapping:
[docker-in-microvm-test-matrix.md](docker-in-microvm-test-matrix.md).

**Host:** macOS 26.6.2 (Darwin 25.6, build 25G83), arm64, next mode.
**libkrun:** fork pin `9fbc8426`. **Firmware:** `libkrunfw.5.dylib` sha256
`52814e9d60a1caa48eecc94c6cfbfb0132e9183042b01627a0389d708fe3359d`, Docker
netfilter overlay, kernel 6.12.76 (marker `libkrunfw.docker-netfilter` =
`6.12.76`), reproduced today by `scripts/dev/build-netfilter-firmware-macos.sh`.
**Image:** `localhost:5050/nanosandbox/claude-docker:dev`, manifest digest
`sha256:2f4a0fdcb5a7e4a56748659a82e902ba705559c5c5ccc42c5a817180206514d9`,
rebuilt for this run by `scripts/dev/build-docker-test-image.sh` (11 layers,
432.7 MB) because `test/run_all.sh` had pruned the cache (see note below).
**Binaries:** debug `target/debug/nanosb` and `target/debug/nanosb-runtime`,
ad-hoc signed with the hypervisor entitlement.

```bash
export NANOSB_BINARY_PATH="$PWD/target/debug/nanosb" \
  NANOSB_RUNTIME_BIN="$PWD/target/debug/nanosb-runtime" \
  NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev
for t in epic7_docker_live epic8_bridge_live docker_lifecycle_live registry_auth_live \
         boot_env_live epic5_live helper_e2e; do
  cargo test -p nanosb-client --test "$t" -- --ignored --nocapture --test-threads=1
done
cargo test -p nanosb-cli --lib tui::vm_test -- --ignored --nocapture --test-threads=1
NANOSB_LIVE=1 NANOSB="$PWD/target/debug/nanosb" bash test/test_apply_docker_live.sh
```

| Suite | Result | Wall time |
|-------|--------|-----------|
| `epic7_docker_live` | 5 passed | 69 s |
| `epic8_bridge_live` | 2 passed | 32 s |
| `docker_lifecycle_live` | 6 passed (paused graceful stop 2.8 s; user-share stops 2.0–3.3 s over 5 boots) | 102 s |
| `registry_auth_live` | 1 passed | 38 s |
| `boot_env_live` | 1 passed | 5 s |
| `epic5_live` | 1 passed | 11 s |
| `helper_e2e` | 1 passed | 8 s |
| `tui::vm_test` | 4 passed, including `docker_interactive_session_runs_as_developer`; `test_interactive_launches_agent_command` returns early without `NANOSB_TEST_AGENT_IMAGE` | 23 s |
| `test/test_apply_docker_live.sh` | 6/6 passed | 11 s |

**Note — `test/run_all.sh` pruned the real image cache (fixed).** At the time of
this pass its `cache` suite ran `nanosb cache prune --all` against the user's
`$NANOSB_HOME`, so running the full shell suite before the live suites removed
the cached Docker test image (the first live attempt in this pass failed with
`image … is not cached and pull_policy is 'never'`). The `cache` and `cleanup`
suites now run against a scratch `HOME`/`NANOSB_HOME` under a `mktemp -d`
directory (`use_scratch_home` in `test/lib.sh`), refuse to prune anywhere else,
and assert that the real `~/.nanosandbox` cache listing is unchanged.

**Linux/KVM:** pending — no Linux/KVM host (x86_64 or aarch64 with `/dev/kvm`)
was available. Running the same table there needs libkrun built by
`runtime/scripts/build-libkrun.sh` and the netfilter libkrunfw from CI. Not
run; not evidence.

## Docker-in-microVM — sample app run (2026-12-12, macOS arm64)

A real app workflow on the branch's debug build: the `examples/todo-app`
(Express) mounted read-only, `docker build --network host` of a
`node:22-alpine` image inside the guest (6 s), `docker run --network host`, the
API answering in the guest and on the host through `network.ports`
(`18080:3000`), and the UI usable from a host browser.

**Bug found and fixed in this run:** `nanosb stop` followed by `nanosb restart`
left Docker `failed (data disk unavailable: … Invalid argument)`: the guest
logged `EXT4-fs (vda): bad geometry: block count 1048576 exceeds size of device
(1048560 blocks)`. `nanosb restart` of a stopped sandbox respawns the supervisor
from `deploy.json` and never ran `create_docker_data_image`, so the tail
libkrun truncated on discard (64 KiB on a 4 GiB disk) was not regrown. The
supervisor now regrows the disk on every boot (`restore_docker_data_disk` in
`run_supervisor`). After the fix the same sandbox restarted to `docker: ready`
in 6 s with the disk back at 4294967296 bytes, a clean ext4 mount, and both
images kept.

| Check | Result |
|---|---|
| `test/test_apply_docker_live.sh`, with the new "nanosb restart after stop brings Docker back with its data" case (a docker volume survives stop → restart) | pass (8/8) |
| `cargo test -p nanosb-cli --lib supervisor` | 90 passed |
