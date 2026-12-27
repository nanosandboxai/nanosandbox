# Runtime setup (macOS arm64)

Nanosandbox runs each agent in a microVM (libkrun). The CLI/TUI and the
protocol helper (`nanosb-runtime`) need three runtime artifacts:

| Artifact | Role | Default location |
|---|---|---|
| `nanosb-runtime` | the slim helper daemon (boots/controls VMs, serves the protocol) | on `PATH`, or `$NANOSB_HOME/bin/` |
| `gvproxy` | user-mode networking sidecar | `$NANOSB_HOME/bin/gvproxy`, `PATH`, or `/usr/local/bin` |
| `libkrunfw.5.dylib` | kernel firmware `dlopen`ed at boot | `$NANOSB_HOME/libs/` (or `~/.nanosandbox/libs/` when only that holds it), then system lib dirs |
| `libkrunfw.docker-netfilter` | optional marker next to the firmware: it was built with the Docker netfilter overlay, enabling `docker.network: bridge` / `docker_bridge` (the capability is advertised only on a protocol `1.1.0` hello). Installers and the SDK provisioner remove a stale marker when the new bundle has none | same directory as `libkrunfw` |

`$NANOSB_HOME` defaults to `~/.nanosandbox` and overrides every lookup above.
On macOS the VM's seatbelt profile allows reading exactly the directory the
firmware is loaded from (the first of `$NANOSB_HOME/libs`, `~/.nanosandbox/libs`,
`/opt/homebrew/lib`, `/usr/local/lib` holding `libkrunfw.5.dylib`), plus the
directory a symlinked firmware resolves to (Homebrew links
`/opt/homebrew/lib/libkrunfw.5.dylib` into `Cellar/`), the guest rootfs, and
each shared directory. `NANOSB_SEATBELT=0` disables this confinement and
`NANOSB_SEATBELT_DEBUG=1` prints the applied profile to the VM log (both read
by the VM-boot process, so set them in the supervisor's environment). The image
cache (`blobs/`, `manifests/`, `extracted/`, `bundles/`) also lives under `$NANOSB_HOME`.
A fully cached image (its `manifests/` record plus every layer blob) starts even
when its registry is unreachable; the runtime logs a warning and uses the cache.

## Toolchain prerequisites

- `cargo check` / `cargo test` for the workspace need **no libclang**: the
  `libkrun-sys` build script links the static library only when
  `$LIBKRUN_LIB_DIR/libkrun.a` (default `~/.nanosandbox/lib/libkrun.a`) exists.
- Building libkrun itself (`runtime/scripts/build-libkrun.sh`) **does** need
  libclang for bindgen: `libclang-dev` on Linux with
  `LIBCLANG_PATH="$(llvm-config --prefix)/lib"`, or `brew install llvm` with
  `LIBCLANG_PATH="$(brew --prefix llvm)/lib"` on macOS. The script resolves
  this automatically but fails loudly if `libclang.so` is absent.

## Install from source

```bash
# 1. Runtime deps (libkrunfw + gvproxy) into ~/.nanosandbox
./install-deps/install.sh

# 2. Build the binary / helper
cargo build --release -p nanosb-cli
cargo build --release -p nanosb-cli --bin nanosb-runtime \
    --no-default-features --features runtime-host

# 3. Verify
./target/release/nanosb doctor     # 4/4 checks
```

## Bundled packages (WS9)

`scripts/package-sdk.sh` produces a self-contained package per SDK under
`dist/nanosandbox-sdk-<lang>/`:

```
dist/nanosandbox-sdk-<lang>/
├── bin/nanosb-runtime          # pre-signed helper
├── bin/gvproxy                 # networking sidecar
├── libs/libkrunfw.5.dylib      # kernel firmware
├── libs/libkrunfw.docker-netfilter  # optional: firmware supports Docker bridge
├── sdk/<lang>/                 # the SDK sources
├── install.sh                  # lays the runtime into $NANOSB_HOME
└── README.md
```

```bash
scripts/package-sdk.sh               # all SDKs
scripts/package-sdk.sh rust python   # a subset
DIST=/tmp/out scripts/package-sdk.sh # custom output dir
```

### Signing

The helper is code-signed **at package build time** (`codesign`, ad-hoc by
default; use a Developer ID identity for distribution). `install.sh` performs a
**lazy re-sign**: if the copied helper's signature is invalid (for example after
a quarantine xattr is attached during download), it strips the quarantine flag
and re-signs so the `com.apple.security.hypervisor` entitlement is present.

### `NANOSB_HOME`

Every path resolves relative to `$NANOSB_HOME` (default `~/.nanosandbox`):

```bash
NANOSB_HOME=/opt/nanosb ./dist/nanosandbox-sdk-rust/install.sh
NANOSB_HOME=/opt/nanosb nanosb doctor
```

This is also how CI/Linux runs use a prebuilt runtime instead of the bundled one.

## SDK runtime bundle

The language SDKs auto-provision the runtime: `ManagedRuntime` runs
`scripts/sdk/ensure-runtime.sh`, which downloads the **SDK runtime bundle**
`nanosandbox-runtime-<os>-<arch>.tar.gz` from
`$NANOSB_RUNTIME_URL/v$NANOSB_VERSION/` and unpacks it into `$NANOSB_HOME`:

```
bin/nanosb-runtime      # the slim protocol helper
bin/gvproxy             # networking sidecar
libs/libkrunfw*.dylib   # kernel firmware (libkrunfw*.so* on Linux)
libs/libkrunfw.docker-netfilter  # marker: Docker bridge netfilter (when built with the overlay)
guest-bin/exec-agent    # in-guest exec agent
entitlements.plist      # macOS hypervisor entitlement
```

The release pipeline builds one bundle per platform (macOS arm64, Linux x86_64,
Linux arm64) from already-built pieces (helper from `target/release/nanosb-runtime`,
gvproxy + libkrunfw + exec-agent from `$NANOSB_SRC_HOME`, `entitlements.plist`
from the repo root) and attaches it to each GitHub release, along with a
`.sha256` sidecar. The provisioner installs a bundle only if it matches that
file, or `NANOSB_RUNTIME_SHA256` when that is set:

```bash
scripts/sdk/build-runtime-bundle.sh 0.4.0 --out dist
# → dist/nanosandbox-runtime-darwin-arm64.tar.gz (+ .sha256)
```

### Interop with `scripts/install.sh`

`scripts/install.sh` and the SDK provisioner install the **same runtime** into
the **same `$NANOSB_HOME`** (default `~/.nanosandbox`) in the exact bundle
layout above. Running `install.sh` installs the helper (`bin/nanosb-runtime`),
`gvproxy`, `libkrunfw`, and `exec-agent`, so the SDK's
`ensure-runtime.sh` finds its runtime already present and exits 0; conversely,
running the SDK provisioner produces the files `install.sh` relies on. Either
installation satisfies the other.
### Interop with the desktop app

The desktop app ships the same bundle inside the app (`nanosb-runtime` and
`gvproxy` as sidecars next to the app executable; `libkrunfw`, `exec-agent`
and `entitlements.plist` as resources, staged by
`scripts/desktop/bundle-sidecars.sh`). On launch it copies the bundled
`gvproxy`, `libkrunfw`, `exec-agent` and `entitlements.plist` into the same
`$NANOSB_HOME` **only where they are missing**, and prefers an installed
`nanosb-runtime` (`NANOSB_RUNTIME_BIN` → `$NANOSB_HOME/bin` → `PATH`) over its
bundled one. An existing install is never overwritten. See
[`docs/desktop.md`](desktop.md#runtime).

## Building Docker test images and netfilter firmware locally

Two dev scripts reproduce, on macOS arm64, the Docker-enabled test image and the
Docker-netfilter guest firmware that the live Docker tests use. Both boot a
`docker:dind` builder sandbox with `nanosb apply` (`docker.enabled: true`) and
pre-format its data disk on the host with `mke2fs -t ext4`
(`brew install e2fsprogs`), which gives the builds a case-sensitive ext4
filesystem. Builds run with `--network host`: Docker Tier 1 has no bridge
network. Both scripts find `nanosb` through `NANOSB_BIN`, then `PATH` (it must be
codesigned with `entitlements.plist`), and stop and remove their builder on
exit, including on failure.

### `claude-docker` test image

```bash
NANOSB_BIN="$PWD/target/debug/nanosb" scripts/dev/build-docker-test-image.sh [tag]
# → localhost:5050/nanosandbox/claude-docker:<tag>   (default tag: dev)
```

The script copies `registries/docker/Dockerfile.{base,docker-base,claude}` into
the builder, builds base → docker-base → claude, pushes the result to a
registry on host port `REGISTRY_PORT` (default `5050`; `5000` or `5001` also
work, as they are the only localhost ports `nanosb pull` reaches over plain
HTTP), runs `nanosb pull` on
it, and prints the image ref. If a registry already answers
`http://localhost:$REGISTRY_PORT/v2/`, the script reuses it. Otherwise it starts
`registry:2` inside the builder and publishes it on that port. That registry
goes away with the builder; the image stays in the nanosb cache. Pass
`--keep-registry` to leave the builder and its registry running. Use the
printed ref as `NANOSB_TEST_DOCKER_IMAGE`.

### Netfilter firmware

```bash
NANOSB_BIN="$PWD/target/debug/nanosb" scripts/dev/build-netfilter-firmware-macos.sh
# → $NANOSB_HOME/libs/libkrunfw.5.dylib + libkrunfw.docker-netfilter (6.12.76)
```

On the host the script applies the overlay
(`runtime/scripts/ci/enable-docker-netfilter.py --all`), checks it
(`check-docker-netfilter-config.py --configs`), and fetches the pinned kernel
tarball (`fetch-kernel-tarball.sh`). It then builds `kernel.c` in a
`debian:bookworm-slim` container inside the builder. Back on the host it runs
`check-docker-netfilter-config.py --built` and `write-netfilter-marker.sh`, and
`make` links `libkrunfw.5.dylib`. The firmware and the marker are installed into
`$NANOSB_HOME/libs` (default `~/.nanosandbox/libs`) with `rm` then `cp`, never
overwriting the signed dylib in place. Set `INSTALL_DIR` to install somewhere
else. The kernel build takes tens of minutes and needs several GiB of free
host disk (the builder's sparse data disk grows as the build writes). Tune it
with `BUILDER_CPUS`, `BUILDER_MEMORY` and `BUILD_TIMEOUT`.

The `runtime/deps/libkrunfw` submodule is left dirty: the overlaid configs,
`kernel.c`, `built.config` and `libkrunfw.5.dylib`. This is expected; never
commit it. `git submodule update` resets the submodule, and the script
re-applies the overlay on its next run.
