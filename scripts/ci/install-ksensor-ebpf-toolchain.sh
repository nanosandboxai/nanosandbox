#!/usr/bin/env bash
# Install what building the eBPF kernel sensor (guest/crates/ksensor-ebpf)
# needs, for exec-agent's build.rs: the pinned nightly toolchain with
# rust-src (`-Z build-std=core` for bpfel-unknown-none) and bpf-linker.
#
# bpf-linker comes from its release as a static binary, checked against the
# sha256 pinned here. Its LLVM major must match the nightly's (bpf-linker
# 0.13.0 and nightly-2026-12-21 are both LLVM 23); bump them together.
#
# Usage: scripts/ci/install-ksensor-ebpf-toolchain.sh
# Env:   BPF_LINKER_DIR (default ~/.cargo/bin)
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
TOOLCHAIN="$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/guest/crates/ksensor-ebpf/rust-toolchain.toml")"
BPF_LINKER_VERSION=0.13.0
DEST="${BPF_LINKER_DIR:-$HOME/.cargo/bin}"

echo "ksensor-ebpf toolchain: $TOOLCHAIN + rust-src"
rustup toolchain install "$TOOLCHAIN" --profile minimal --component rust-src

if command -v bpf-linker >/dev/null 2>&1 &&
  [ "$(bpf-linker --version 2>/dev/null | awk '{print $2}')" = "$BPF_LINKER_VERSION" ]; then
  echo "bpf-linker $BPF_LINKER_VERSION already installed: $(command -v bpf-linker)"
  exit 0
fi

case "$(uname -s)-$(uname -m)" in
  Linux-x86_64) triple=x86_64-unknown-linux-musl
    sha=0e9b2b30f68898177f1cb6f0ecbfa909a82479473a49a0ef66529fd088e3e410 ;;
  Linux-aarch64 | Linux-arm64) triple=aarch64-unknown-linux-musl
    sha=248e25f5c6a7242b054bd8f705470abb7a5a79b2b7c07df347c5d7049b783452 ;;
  Darwin-arm64) triple=aarch64-apple-darwin
    sha=a4882533f5d423f8397ba431256d1cef45a3e13dbfc359decafee3800ee90e55 ;;
  Darwin-x86_64) triple=x86_64-apple-darwin
    sha=4f33e0aac922606522fe5e4a3a23a5ed8083c3af50a05108301315e50b995502 ;;
  *) echo "install-ksensor-ebpf-toolchain: no bpf-linker build for $(uname -s)-$(uname -m)" >&2
    exit 1 ;;
esac

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT
asset="bpf-linker-$triple.tar.zst"
curl -fsSL -o "$tmp/$asset" \
  "https://github.com/aya-rs/bpf-linker/releases/download/v$BPF_LINKER_VERSION/$asset"
got="$( (sha256sum "$tmp/$asset" 2>/dev/null || shasum -a 256 "$tmp/$asset") | awk '{print $1}')"
if [ "$got" != "$sha" ]; then
  echo "install-ksensor-ebpf-toolchain: $asset sha256 $got, expected $sha" >&2
  exit 1
fi
mkdir -p "$tmp/x" "$DEST"
zstd -dc "$tmp/$asset" | tar -x -C "$tmp/x"
bin="$(find "$tmp/x" -type f -name bpf-linker | head -1)"
[ -n "$bin" ] || { echo "install-ksensor-ebpf-toolchain: no bpf-linker in $asset" >&2; exit 1; }
install -m 0755 "$bin" "$DEST/bpf-linker"
"$DEST/bpf-linker" --version
