# Linux/KVM live verification (Epic 9 · C1)

Status: **live-verified on Linux x86_64 (KVM)** — see §3 for the captured
evidence. `aarch64` has the same code path but was not exercised (no ARM+KVM
host available); it is tracked by the same suite.

This document records how the nanosandbox runtime is verified on Linux/KVM,
the baseline footprint, and the live suite used by Epic 9's C1 gate and C9 live
matrix. The macOS verification story is in [`live-verification.md`](live-verification.md).

## 1. Requirements

- Linux host with KVM enabled and `/dev/kvm` accessible to the running user
  (add the user to the `kvm` group: `sudo usermod -aG kvm "$USER"`, then
  re-login).
- Runtime dependencies: `libkrunfw` firmware, `libkrun` static lib, `gvproxy`.
  Build them with `runtime/scripts/build-all.sh` (or install the release bundle
  with `install-deps/install.sh`).
- `nanosb` binary built with `LIBKRUN_LIB_DIR` pointing at the directory
  holding `libkrun.a`.

### Build from source (Linux)

```bash
runtime/scripts/ci/install-deps-apt.sh                       # toolchain + libs
LIBKRUN_OUTPUT_DIR="$HOME/.nanosandbox/lib" runtime/scripts/build-libkrun.sh
( cd runtime/deps/libkrunfw && make )
sudo cp runtime/deps/libkrunfw/libkrunfw.so.5.* /usr/local/lib/ && sudo ldconfig
( cd runtime/deps/gvproxy && GOWORK=off go build -o "$HOME/.nanosandbox/bin/gvproxy" ./cmd/gvproxy )
LIBKRUN_LIB_DIR="$HOME/.nanosandbox/lib" cargo build --release -p nanosb-cli
```

`nanosb doctor` must report all checks green:

```
[✓] libkrunfw Kernel Firmware: found
[✓] KVM Device: /dev/kvm accessible
[✓] gvproxy: available (full outbound networking)
```

> Note: `/dev/kvm` being present is not sufficient — the user must be in the
> `kvm` group. Without it, libkrun aborts with
> `Error creating the Kvm object: Error(13)` (EACCES).

## 2. The live suite

[`crates/client/tests/supervise_live.rs`](../crates/client/tests/supervise_live.rs)
boots real microVMs on Linux and macOS and checks what the shim and the `nanosb`
command rely on:

- **`nanosb run`** of an image: its output and its exit code.
- **`nanosb run --exec`** with a workload: `nanosb exec` works beside it.
- **The sandbox's control socket** (Epic 9, C2/C3/C4): the capabilities of
  `hello`, a tty `exec_stream` with live `exec_input` and `exec_resize`, a
  blocking `wait` that returns the exit code, and `kill` (another signal than
  `SIGTERM` or `SIGKILL` is `unsupported`; `SIGTERM` stops the sandbox).
- **A `local_dir` root** (no OCI bundle, Epic 11 · M4) with `nanosb supervise
  --foreground`: the program's own exit code, failed starts, and
  `<sandbox_dir>/supervisor.pid`, which is there only while the supervisor lives.

It **fails** on a machine that can't run a sandbox (no `/dev/kvm` access, no
Hypervisor.framework, no `libkrunfw`) and shows what `nanosb doctor` says; it
never skips. It needs the guest exec agent staged for the host's architecture,
and pulls `library/alpine:latest` (or `NANOSB_TEST_IMAGE`):

```bash
target="$(uname -m)-unknown-linux-musl"
rustup target add "$target"
( cd guest/crates/exec-agent && RUSTFLAGS="-C linker=rust-lld" \
    cargo build --release --target "$target" )
mkdir -p ~/.nanosandbox/guest-bin
cp "guest/crates/exec-agent/target/$target/release/exec-agent" ~/.nanosandbox/guest-bin/

NANOSB_CLI="$PWD/target/release/nanosb" \
  cargo test -p nanosb-client --test supervise_live -- --ignored --nocapture
```

CI: [`.github/workflows/linux-kvm.yml`](../.github/workflows/linux-kvm.yml) runs
the suite on a self-hosted runner labelled `linux-kvm` (GitHub-hosted runners
do not expose `/dev/kvm`). It is manual/scheduled only, so it never queues on
pull requests for repos without such a runner.

The suite replaced two scripts, `linux-kvm-e2e.sh` and `linux-kvm-verbs-e2e.py`.
An earlier result of the first one (Linux x86_64, Ubuntu 24.04, kernel 6.17,
`/dev/kvm`), when it still held the `local_dir` part:

```
-- non-OCI (local_dir) rootfs via 'nanosb supervise --foreground' --
188678
PASS: local_dir rootfs booted (no OCI bundle) and propagated exit 42
PASS: supervisor.pid written (188678)
PASS: exec channel (exec.sock) wired through 'nanosb supervise'
boot+exec wall time: 1817 ms
PASS: live Linux/KVM VM booted, ran the workload, stdout + exit code propagated
HARNESS_EXIT=0
```

## 3. Captured evidence (Linux x86_64, Ubuntu 24.04, kernel 6.17, `/dev/kvm`)

```
$ nanosb doctor
  [✓] libkrunfw Kernel Firmware: found (libkrunfw.so.5)
  [✓] KVM Device: /dev/kvm accessible
  [✓] gvproxy: available (full outbound networking)
  3 checks passed, 0 errors, 0 warnings

$ nanosb run --name c1test docker.io/library/alpine:latest /bin/echo hello-from-linux-kvm
✓ Sandbox c1test started                                       # exit 0

$ cat ~/.nanosandbox/sandboxes/c1test/logs/console.log
hello-from-linux-kvm

$ cat ~/.nanosandbox/sandboxes/c1test/state.json
{"state":"stopped","exit_code":0, ...}
```

A live VM booted, ran the workload, and both stdout and the exit code
propagated. First-attempt failure was `Error creating the Kvm object: Error(13)`
(EACCES) until the user was added to the `kvm` group.

## 4. Baseline footprint (Linux x86_64, **debug** build)

Measured on a 2-vCPU / 7.7 GB Azure VM, 4 GB guest RAM, `alpine` image:

| Metric | Value |
|---|---|
| Boot + exec + teardown (`/bin/echo`) | ~2.4 s |
| Live VM process RSS (`internal-boot-vm`, debug) | ~211 MB |
| Live VM process virtual size | ~5.3 GB (dominant term = 4 GB guest RAM mapping) |
| Supervisor process RSS (`__supervise`) | ~43 MB |
| Host `Mem used` delta while running | ~190 MB |

A release build reduces the process RSS (debug symbols dominate); treat the
above as an upper-bound development baseline, not a production figure.
