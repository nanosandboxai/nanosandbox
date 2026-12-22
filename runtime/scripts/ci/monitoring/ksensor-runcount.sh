#!/usr/bin/env bash
# Live check that every syscall-exit program of the eBPF kernel sensor runs
# (design 2026-12-21 §4.2 "Results"): an fexit can attach and still never
# run when the kernel resolves its target to another ftrace record (seen on
# the 6.12 aarch64 guest for __arm64_sys_bpf, __arm64_sys_finit_module and
# __arm64_sys_delete_module; see the Task 5 report).
#
# Builds the sensor object for the guest arch and the static helper
# ksensor-runcount/, boots a sandbox with the proc monitoring layer off (no
# relay, whose tamper rules would refuse this second loader), loads and
# attaches every program as the relay does, makes every recorded syscall
# once, and fails when any sys_exit_* program (or sys_bpf_exit) has
# run_cnt 0.
#
# Usage: ksensor-runcount.sh <nanosb binary>
# Needs: the eBPF toolchain (scripts/ci/install-ksensor-ebpf-toolchain.sh),
#        rustup with the <arch>-unknown-linux-musl target for the helper
#        (Rust >= 1.98, env KSENSOR_RUNCOUNT_TOOLCHAIN, default stable),
#        firmware with the libkrunfw.activity-ebpf marker.
set -euo pipefail
BIN="${1:?usage: ksensor-runcount.sh <nanosb binary>}"
ROOT="$(cd "$(dirname "$0")/../../../.." && pwd)"
HERE="$ROOT/runtime/scripts/ci/monitoring"
NAME="ksrc-$$"
HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
case "$(uname -m)" in
  arm64 | aarch64) ARCH=aarch64 ;;
  x86_64 | amd64) ARCH=x86_64 ;;
  *) echo "unsupported host arch $(uname -m)" >&2; exit 1 ;;
esac
WORK="$(mktemp -d)"
cleanup() { "$BIN" rm -f "$NAME" >/dev/null 2>&1 || true; rm -rf "$WORK"; }
trap cleanup EXIT

TC="${KSENSOR_EBPF_TOOLCHAIN:-$(sed -n 's/^channel = "\(.*\)"/\1/p' "$ROOT/guest/crates/ksensor-ebpf/rust-toolchain.toml")}"
# Each toolchain's own rustc: a rustc earlier on PATH (Homebrew) or the
# repository's pin would be used otherwise.
(cd "$ROOT/guest/crates/ksensor-ebpf" &&
  RUSTC="$(rustup which rustc --toolchain "$TC")" RUSTFLAGS="--cfg bpf_target_arch=\"$ARCH\" -C debuginfo=2 -C link-arg=--btf" \
    rustup run "$TC" cargo build --locked --release --target bpfel-unknown-none -Z build-std=core \
    --target-dir "$WORK/ebpf")
HTC="${KSENSOR_RUNCOUNT_TOOLCHAIN:-stable}"
(cd "$HERE/ksensor-runcount" &&
  RUSTC="$(rustup which rustc --toolchain "$HTC")" RUSTFLAGS="-C linker=rust-lld" rustup run "$HTC" cargo build --release \
    --target "$ARCH-unknown-linux-musl" --target-dir "$WORK/helper")

printf 'layers:\n  proc: false\n' >"$WORK/policy.yml"
NANOSB_MONITOR_POLICY="$WORK/policy.yml" "$BIN" run --name "$NAME" --exec --detach --run-as-root \
  --timeout 900 docker.io/library/alpine:latest sleep 850
for _ in $(seq 1 90); do grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$NAME/state.json" 2>/dev/null && break; sleep 2; done
grep -q '"exec_ready": *true' "$HOME_DIR/sandboxes/$NAME/state.json" || { echo "FAIL: exec channel never ready"; exit 1; }

# The sandbox's agent directory is shared with the guest at /agent.
AGENT="$HOME_DIR/sandboxes/$NAME/agent"
cp "$WORK/ebpf/bpfel-unknown-none/release/ksensor-ebpf" "$AGENT/ks.o"
cp "$WORK/helper/$ARCH-unknown-linux-musl/release/ksensor-runcount" "$AGENT/"
"$BIN" exec "$NAME" --shell -- '/agent/ksensor-runcount /agent/ks.o' | tee "$WORK/out.txt"
grep -q '^PASS:' "$WORK/out.txt"
