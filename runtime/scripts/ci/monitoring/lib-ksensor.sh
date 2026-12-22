# shellcheck shell=bash
# Shared pieces of the eBPF kernel sensor's live checks (sourced, not run).

# The guest architecture (= the host's; the guest runs natively).
ks_arch() {
  case "$(uname -m)" in
    arm64 | aarch64) echo aarch64 ;;
    x86_64 | amd64) echo x86_64 ;;
    *) echo "unsupported host arch $(uname -m)" >&2; return 1 ;;
  esac
}

# Build the static in-guest driver ksensor-checks/ into $1 and print its
# path. Toolchain: KSENSOR_CHECKS_TOOLCHAIN (default: the repository's
# pinned one, which also builds the musl exec agent) with the
# <arch>-unknown-linux-musl target installed.
ks_build_checks() {
  local work="$1" arch tc rustc here
  arch="$(ks_arch)"
  here="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
  tc="${KSENSOR_CHECKS_TOOLCHAIN:-$(sed -n 's/^channel = "\(.*\)"/\1/p' "$here/../../../../rust-toolchain.toml")}"
  # The toolchain's own rustc: a rustc earlier on PATH (Homebrew) has no
  # musl target.
  rustc="$(rustup which rustc --toolchain "$tc")"
  (cd "$here/ksensor-checks" &&
    RUSTC="$rustc" RUSTFLAGS="-C linker=rust-lld" rustup run "$tc" cargo build --quiet --release \
      --target "$arch-unknown-linux-musl" --target-dir "$work/checks") >&2
  echo "$work/checks/$arch-unknown-linux-musl/release/ksensor-checks"
}

# Wait until sandbox $2's exec channel is ready ($1: nanosb binary).
ks_wait_exec() {
  local state="${NANOSB_HOME:-$HOME/.nanosandbox}/sandboxes/$2/state.json"
  for _ in $(seq 1 90); do grep -q '"exec_ready": *true' "$state" 2>/dev/null && return 0; sleep 1; done
  echo "FAIL: $2: exec channel never ready" >&2
  return 1
}

# Stop sandbox $2 and wait until it has stopped.
ks_stop() {
  local state="${NANOSB_HOME:-$HOME/.nanosandbox}/sandboxes/$2/state.json"
  "$1" stop "$2" >/dev/null 2>&1 || true
  for _ in $(seq 1 60); do grep -q '"state": *"stopped"' "$state" 2>/dev/null && return 0; sleep 1; done
}

# The rootfs mode the sandboxes run in (NANOSB_OCI_ROOTFS=dir: directory).
ks_mode() {
  if [ "${NANOSB_OCI_ROOTFS:-}" = dir ]; then echo directory; else echo disk; fi
}
