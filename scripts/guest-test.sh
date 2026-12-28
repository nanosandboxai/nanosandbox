#!/usr/bin/env bash
# Build and run the in-guest exec-agent unit tests (linux/aarch64 musl).
#
# The exec agent is Linux-only and excluded from the workspace, so `cargo test`
# on a macOS host cannot run it. This script:
#   1. mirrors guest/crates/exec-agent + crates/protocol +
#      runtime/crates/runtime-config into a temp dir with a
#      stub workspace root (so it also works from git worktrees nested inside
#      another checkout, where cargo would pick up the outer workspace),
#   2. builds the test binaries (lib + bin) for aarch64-unknown-linux-musl
#      (static, rust-lld),
#   3. runs each in an alpine container (on Linux/aarch64 hosts it runs directly).
#
# The agent embeds the eBPF kernel sensor (guest/crates/ksensor-ebpf), which
# its build.rs builds for the BPF target; the script installs what that needs
# (scripts/ci/install-ksensor-ebpf-toolchain.sh: the pinned nightly with
# rust-src, and bpf-linker) unless KSENSOR_EBPF_TOOLCHAIN or
# KSENSOR_EBPF_OBJECT says otherwise.
#
# Usage: scripts/guest-test.sh [extra test-binary args, e.g. a test name filter]
# Tests of what root does in the guest need root: the container has it; run the
# script itself as root on a Linux/aarch64 host, else they say SKIPPED.
# Needs: rustup target aarch64-unknown-linux-musl; docker on non-Linux hosts.
# Env:   GUEST_TEST_IMAGE (default alpine/git:latest: the isolated workspace's
#        tests need git), GUEST_TEST_KEEP=1 keeps the mirror,
#        KSENSOR_EBPF_TOOLCHAIN / KSENSOR_EBPF_OBJECT (see exec-agent/build.rs).
# Without Docker the same binaries run in a nanosandbox (any image with git, as
# root): `nanosb run docker.io/alpine/git:latest --exec --run-as-root --detach
# sleep 3000`, then copy each binary in and run it with `nanosb exec`.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET=aarch64-unknown-linux-musl
IMAGE="${GUEST_TEST_IMAGE:-alpine/git:latest}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/guest-test.XXXXXX")"
if [ "${GUEST_TEST_KEEP:-0}" != "1" ]; then
  trap 'rm -rf "$WORK"' EXIT
fi

mkdir -p "$WORK/crates" "$WORK/guest/crates" "$WORK/runtime/crates"
# Copy sources only (no target dirs).
rsync -a --exclude target "$ROOT/crates/protocol" "$WORK/crates/"
rsync -a --exclude target "$ROOT/runtime/crates/runtime-config" "$WORK/runtime/crates/"
rsync -a --exclude target "$ROOT/guest/crates/exec-agent" "$WORK/guest/crates/"
rsync -a --exclude target "$ROOT/guest/crates/ksensor-common" "$WORK/guest/crates/"
rsync -a --exclude target "$ROOT/guest/crates/ksensor-ebpf" "$WORK/guest/crates/"
[ -f "$ROOT/rust-toolchain.toml" ] && cp "$ROOT/rust-toolchain.toml" "$WORK/"

# Stub workspace root providing the `*.workspace = true` keys the protocol
# crate inherits; values come from the real root manifest.
version="$(cat "$ROOT/VERSION")"
cat >"$WORK/Cargo.toml" <<EOF
[workspace]
members = ["crates/protocol", "runtime/crates/runtime-config"]
exclude = ["guest/crates/exec-agent"]
resolver = "2"

[workspace.package]
version = "$version"
edition = "2021"
license = "Apache-2.0"
repository = "https://github.com/nanosandboxai/nanosandbox"
authors = ["DevDone Labs"]
EOF

cd "$WORK/guest/crates/exec-agent"
# Prefer rustup's proxies: a distro/Homebrew cargo earlier on PATH has no
# cross-target std.
if [ -x "$HOME/.cargo/bin/cargo" ]; then
  export PATH="$HOME/.cargo/bin:$PATH"
fi
if [ -z "${KSENSOR_EBPF_TOOLCHAIN:-}" ] && [ -z "${KSENSOR_EBPF_OBJECT:-}" ]; then
  "$ROOT/scripts/ci/install-ksensor-ebpf-toolchain.sh" >&2
fi
export RUSTFLAGS="${RUSTFLAGS:-} -C linker=rust-lld"
cargo build --release --target "$TARGET" >&2
# Compile first so errors are shown, then ask cargo for the binary paths
# (one per target: the lib's unit tests and the bin's connection tests).
cargo test --no-run --target "$TARGET" >&2
bins="$(cargo test --no-run --target "$TARGET" --message-format=json 2>/dev/null \
  | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' || true)"
if [ -z "$bins" ]; then
  echo "guest-test: could not locate the test binaries" >&2
  exit 1
fi

for bin in $bins; do
  echo "guest-test: running $(basename "$bin")" >&2
  if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
    "$bin" "$@"
  else
    # As root, with the right to mount (in namespaces of the tests' own) and to see
    # what the processes of others wait for, as root in the guest can.
    docker run --rm --platform linux/arm64 --cap-add SYS_ADMIN --cap-add SYS_PTRACE \
      --security-opt apparmor=unconfined --security-opt seccomp=unconfined \
      -e NANOSB_REQUIRE_ROOT_TESTS=1 -v "$(dirname "$bin")":/t:ro \
      --entrypoint "/t/$(basename "$bin")" "$IMAGE" "$@"
  fi
done
