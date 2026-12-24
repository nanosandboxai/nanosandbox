#!/bin/bash
# Build all runtime components from source.
#
# Usage:
#   ./scripts/build-all.sh              # build everything
#   ./scripts/build-all.sh libkrunfw    # build only libkrunfw
#   ./scripts/build-all.sh libkrun      # build only libkrun (upstream)
#   ./scripts/build-all.sh gvproxy      # build only gvproxy
#   ./scripts/build-all.sh runtime      # build only runtime crate
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
ROOT_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
BUILD_DIR="$ROOT_DIR/build"

mkdir -p "$BUILD_DIR/lib" "$BUILD_DIR/bin"

COMPONENT="${1:-all}"

build_libkrunfw() {
    echo "==> Building libkrunfw..."
    if [ ! -f "$ROOT_DIR/deps/libkrunfw/Makefile" ]; then
        echo "ERROR: libkrunfw submodule not initialized. Run: git submodule update --init --recursive"
        exit 1
    fi
    cd "$ROOT_DIR/deps/libkrunfw"
    # Carry the Docker Tier-2 netfilter/bridge/NAT kernel options into the
    # pinned upstream submodule. The script is idempotent, so re-running it
    # after a `git submodule update` is safe. The verifier proves the overlay
    # took effect (Epic 8 T2 reproducibility check).
    python3 "$ROOT_DIR/scripts/ci/enable-docker-netfilter.py" --all
    python3 "$ROOT_DIR/scripts/ci/check-docker-netfilter-config.py" --configs "$PWD"
    # Activity monitoring: eBPF kernel sensor on (BPF LSM, BTF), audit and
    # attack surface off (eBPF sensor design §4.5). BTF needs pahole (dwarves).
    # (macOS builds the kernel inside a VM: there the builder installs it.)
    if [ "$(uname -s)" = "Linux" ] && ! command -v pahole >/dev/null 2>&1; then
        echo "ERROR: pahole not found (install dwarves): the eBPF overlay needs BTF"
        exit 1
    fi
    python3 "$ROOT_DIR/scripts/ci/enable-activity-ebpf.py" --all
    python3 "$ROOT_DIR/scripts/ci/check-activity-ebpf-config.py" --configs config-libkrunfw_*
    bash "$ROOT_DIR/scripts/ci/fetch-kernel-tarball.sh" "$PWD"
    # A marker from an earlier build must not vouch for this one: it is
    # rewritten below only when this build's kernel config passes the check.
    rm -f "$BUILD_DIR/lib/libkrunfw.docker-netfilter" "$BUILD_DIR/lib/libkrunfw.activity-ebpf" "$BUILD_DIR/lib/libkrunfw.activity-audit"
    make
    if [ -f "linux-6.12.76/.config" ]; then
        python3 "$ROOT_DIR/scripts/ci/check-docker-netfilter-config.py" --built "linux-6.12.76/.config"
        # Only after the check passed: tell the runtime this firmware supports
        # Docker bridge networking (marker ships next to libkrunfw).
        bash "$ROOT_DIR/scripts/ci/write-netfilter-marker.sh" "linux-6.12.76/.config" "$BUILD_DIR/lib/libkrunfw.docker-netfilter"
        python3 "$ROOT_DIR/scripts/ci/check-activity-ebpf-config.py" --built "linux-6.12.76/.config"
        bash "$ROOT_DIR/scripts/ci/write-netfilter-marker.sh" "linux-6.12.76/.config" "$BUILD_DIR/lib/libkrunfw.activity-ebpf"
    fi
    # Copy built library to build/lib/
    find . -name 'libkrunfw*.so*' -o -name 'libkrunfw*.dylib' | head -5 | while read -r f; do
        cp "$f" "$BUILD_DIR/lib/"
    done
    echo "==> libkrunfw built → $BUILD_DIR/lib/"
}

build_libkrun() {
    echo "==> Building libkrun (upstream v1.19.5)..."
    bash "$SCRIPT_DIR/build-libkrun.sh"
    # Copy built library to build/lib/
    LIBKRUN_OUTPUT_DIR="${LIBKRUN_OUTPUT_DIR:-$HOME/.nanosandbox/lib}"
    if [ -f "$LIBKRUN_OUTPUT_DIR/libkrun.a" ]; then
        cp "$LIBKRUN_OUTPUT_DIR/libkrun.a" "$BUILD_DIR/lib/"
        echo "==> libkrun built → $BUILD_DIR/lib/libkrun.a"
    fi
}

build_gvproxy() {
    echo "==> Building gvproxy..."
    if [ ! -f "$ROOT_DIR/deps/gvproxy/go.mod" ]; then
        echo "ERROR: gvproxy submodule not initialized. Run: git submodule update --init --recursive"
        exit 1
    fi
    cd "$ROOT_DIR/deps/gvproxy"
    CGO_ENABLED=0 go build -ldflags="-s -w" -o "$BUILD_DIR/bin/gvproxy" ./cmd/gvproxy
    echo "==> gvproxy built → $BUILD_DIR/bin/gvproxy"
}

build_runtime() {
    echo "==> Building runtime..."
    cd "$ROOT_DIR"
    # Ensure libkrun is built first
    if [ ! -f "${LIBKRUN_LIB_DIR:-$HOME/.nanosandbox/lib}/libkrun.a" ]; then
        echo "WARNING: libkrun.a not found. Run './scripts/build-all.sh libkrun' first."
        echo "         Or set LIBKRUN_LIB_DIR to the directory containing libkrun.a."
    fi
    cargo build --release -p runtime
    echo "==> runtime built"
}

case "$COMPONENT" in
    libkrunfw) build_libkrunfw ;;
    libkrun)   build_libkrun ;;
    gvproxy)   build_gvproxy ;;
    runtime) build_runtime ;;
    all)
        build_libkrunfw
        build_libkrun
        build_gvproxy
        build_runtime
        ;;
    *)
        echo "Unknown component: $COMPONENT"
        echo "Usage: $0 [all|libkrunfw|libkrun|gvproxy|runtime]"
        exit 1
        ;;
esac

echo "==> Build complete. Artifacts in $BUILD_DIR/"
