#!/usr/bin/env bash
# Build and run the in-guest exec-agent unit tests (linux/aarch64 musl).
#
# The exec agent is Linux-only and excluded from the workspace, so `cargo test`
# on a macOS host cannot run it. This script:
#   1. mirrors guest/crates/exec-agent + crates/protocol into a temp dir with a
#      stub workspace root (so it also works from git worktrees nested inside
#      another checkout, where cargo would pick up the outer workspace),
#   2. builds the test binary for aarch64-unknown-linux-musl (static, rust-lld),
#   3. runs it in an alpine container (on Linux/aarch64 hosts it runs directly).
#
# Usage: scripts/guest-test.sh [extra test-binary args, e.g. a test name filter]
# Needs: rustup target aarch64-unknown-linux-musl; docker on non-Linux hosts.
# Env:   GUEST_TEST_IMAGE (default alpine:latest), GUEST_TEST_KEEP=1 keeps the mirror.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TARGET=aarch64-unknown-linux-musl
IMAGE="${GUEST_TEST_IMAGE:-alpine:latest}"
WORK="$(mktemp -d "${TMPDIR:-/tmp}/guest-test.XXXXXX")"
if [ "${GUEST_TEST_KEEP:-0}" != "1" ]; then
  trap 'rm -rf "$WORK"' EXIT
fi

mkdir -p "$WORK/crates" "$WORK/guest/crates"
# Copy sources only (no target dirs).
rsync -a --exclude target "$ROOT/crates/protocol" "$WORK/crates/"
rsync -a --exclude target "$ROOT/guest/crates/exec-agent" "$WORK/guest/crates/"
[ -f "$ROOT/rust-toolchain.toml" ] && cp "$ROOT/rust-toolchain.toml" "$WORK/"

# Stub workspace root providing the `*.workspace = true` keys the protocol
# crate inherits; values come from the real root manifest.
version="$(cat "$ROOT/VERSION")"
cat >"$WORK/Cargo.toml" <<EOF
[workspace]
members = ["crates/protocol"]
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
export RUSTFLAGS="${RUSTFLAGS:-} -C linker=rust-lld"
cargo build --release --target "$TARGET" >&2
# Compile first so errors are shown, then ask cargo for the binary path.
cargo test --no-run --target "$TARGET" >&2
bin="$(cargo test --no-run --target "$TARGET" --message-format=json 2>/dev/null \
  | sed -n 's/.*"executable":"\([^"]*\)".*/\1/p' | tail -1 || true)"
if [ -z "$bin" ]; then
  echo "guest-test: could not locate the test binary" >&2
  exit 1
fi

if [ "$(uname -s)" = "Linux" ] && [ "$(uname -m)" = "aarch64" ]; then
  exec "$bin" "$@"
fi
docker run --rm --platform linux/arm64 -v "$(dirname "$bin")":/t:ro "$IMAGE" \
  "/t/$(basename "$bin")" "$@"
