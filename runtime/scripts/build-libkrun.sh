#!/usr/bin/env bash
# Build upstream libkrun v1.19.5 as a static library for consumption by nanosandbox.
#
# This script:
#   1. Clones upstream libkrun at a pinned tag (v1.19.5)
#   2. Builds it as a staticlib with net+blk features
#   3. Copies the resulting libkrun.a to an overridable output directory
#
# Usage:
#   ./scripts/build-libkrun.sh                          # default: ~/.nanosandbox/lib/libkrun.a
#   LIBKRUN_OUTPUT_DIR=/path/to/lib ./scripts/build-libkrun.sh
#
# The output directory is created if it doesn't exist.
#
# On macOS, this requires:
#   - brew install lld llvm  (for CC_LINUX cross-compiler and libclang.dylib for bindgen)
#   - LIBCLANG_PATH=$(brew --prefix llvm)/lib
#
# On Linux, the host toolchain is used directly.

set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

# ─── Configuration ────────────────────────────────────────────────────────────

# Pinned nanosandbox libkrun revision (fork = source of truth).
# The fork's `nanosandbox` branch carries the customizations as commits:
#   - next-mode init (extra virtiofs mounts + static network)
#   - macOS virtiofs raw-FUSE traversal hardening
#   - background workload exec agent (KRUN_EXEC_AGENT)
#   - workload env from NANOSB_ENV_FILE (unlinked once loaded) + KRUN_SCRUB_ENV
#   - virtiofs: appends at the host's end of file, opens see the host's changes,
#     and checks of what the guest asks for
#   - virtiofs on Linux as an unprivileged user: the guest's owners and modes in
#     the user.containers.override_stat xattr, as on macOS
#   - virtiofs on Linux: `stat` of a file the host replaced describes the new one
#   - the init says on the host that the workload's program was executed
#     (krun_set_workload_ran_file), and reports 125 when it has no root
#   - a host client of a vsock port that reads nothing holds up nobody else, and
#     nothing is lost at the end of a connection
#   - the init waits for the console's ports, which are added while the guest
#     boots (KRUN_CONSOLE_PORTS), and always has descriptors 0-2
#   - a guest that resets its rng device early (a shutdown does) aborts no VM
#   - activity records: virtio-net and virtiofs audit fds, and the init's
#     relay for them (KRUN_MONITOR), failing closed, with the workload's
#     cgroup (KRUN_MONITOR_CGROUPS)
# Base upstream tag: v1.19.5.
# Both can be overridden to build a fork feature branch for verification (CI
# does this for branches not yet merged to `nanosandbox`); release builds use
# the defaults here.
LIBKRUN_TAG="${LIBKRUN_TAG:-nanosandbox}"
LIBKRUN_SHA="${LIBKRUN_SHA:-fb19f56148ab3ab94c88c5d87d7bb6494af9c7b4}"

# Nanosandbox libkrun fork (source of truth)
LIBKRUN_REPO="https://github.com/nanosandboxai/libkrun.git"

# Build features (net + blk are the ones nanosandbox uses)
LIBKRUN_FEATURES="net,blk"

# Output directory (overridable)
LIBKRUN_OUTPUT_DIR="${LIBKRUN_OUTPUT_DIR:-$HOME/.nanosandbox/lib}"

# Cache directory for the upstream checkout (overridable)
LIBKRUN_CACHE_DIR="${LIBKRUN_CACHE_DIR:-$HOME/.cache/nanosandbox/libkrun}"

# Number of parallel jobs
JOBS="${JOBS:-$(nproc 2>/dev/null || echo 4)}"

# ─── Functions ────────────────────────────────────────────────────────────────

info()  { printf "\033[1;34m==>\033[0m %s\n" "$*"; }
ok()    { printf "\033[1;32m  OK\033[0m %s\n" "$*"; }
err()   { printf "\033[1;31mERROR\033[0m %s\n" "$*" >&2; }

# ─── Main ─────────────────────────────────────────────────────────────────────

info "Building upstream libkrun ${LIBKRUN_TAG}..."

# 1. Clone or update the nanosandbox libkrun fork
if [ -d "$LIBKRUN_CACHE_DIR" ]; then
    info "Updating existing checkout in ${LIBKRUN_CACHE_DIR}..."
    cd "$LIBKRUN_CACHE_DIR"
    # Fetch the pinned commit itself: the branch may have moved on.
    git fetch --depth=1 origin "$LIBKRUN_SHA" 2>/dev/null || true
    git -c advice.detachedHead=false checkout "$LIBKRUN_SHA" 2>/dev/null || {
        err "Failed to checkout ${LIBKRUN_SHA:0:8} in existing cache. Removing and re-cloning."
        rm -rf "$LIBKRUN_CACHE_DIR"
    }
fi

if [ ! -d "$LIBKRUN_CACHE_DIR" ]; then
    info "Cloning nanosandbox libkrun (${LIBKRUN_TAG})..."
    # Fetch the pinned commit by SHA, not the branch head: a later push to
    # the branch must not break (or silently change) this build.
    git init -q "$LIBKRUN_CACHE_DIR"
    git -C "$LIBKRUN_CACHE_DIR" remote add origin "$LIBKRUN_REPO"
    git -C "$LIBKRUN_CACHE_DIR" fetch -q --depth=1 origin "$LIBKRUN_SHA"
    git -C "$LIBKRUN_CACHE_DIR" -c advice.detachedHead=false checkout -q FETCH_HEAD
fi

cd "$LIBKRUN_CACHE_DIR"

# Verify the pinned SHA
ACTUAL_SHA=$(git rev-parse HEAD)
if [ "$ACTUAL_SHA" != "$LIBKRUN_SHA" ]; then
    err "SHA mismatch! Expected ${LIBKRUN_SHA}, got ${ACTUAL_SHA}"
    err "Could not check out the pinned commit from ${LIBKRUN_REPO}."
    exit 1
fi
ok "SHA verified: ${ACTUAL_SHA}"

# 2a. The next-mode init changes (extra virtiofs mounts + static network) are
#     committed on the fork's `nanosandbox` branch — no build-time patching.
ok "Customizations are committed in the fork (${LIBKRUN_TAG}@${LIBKRUN_SHA:0:8})"

# 2b. Apply musl statx patch only for musl targets
if [ -n "${MUSL_TARGET:-}" ] || (command -v apk >/dev/null 2>&1); then
    info "Applying musl statx compatibility patch..."
    PASSTHROUGH="$LIBKRUN_CACHE_DIR/src/devices/src/virtio/fs/linux/passthrough.rs"
    if [ -f "$PASSTHROUGH" ]; then
        python3 "$SCRIPT_DIR/ci/patch-libkrun-musl-statx.py" "$PASSTHROUGH"
        ok "musl statx patch applied"
    else
        err "passthrough.rs not found at ${PASSTHROUGH}"
        exit 1
    fi
fi

# 3. Build as staticlib
info "Building libkrun (staticlib) with features: ${LIBKRUN_FEATURES}..."

# Temporarily modify crate-type to staticlib
CARGO_TOML="$LIBKRUN_CACHE_DIR/src/libkrun/Cargo.toml"
sed -i.bak 's/crate-type = \["cdylib", "lib"\]/crate-type = ["staticlib"]/' "$CARGO_TOML"

# Set up environment for cross-compilation.
# clang-sys (used by bindgen for the KVM bindings) needs LIBCLANG_PATH. macOS:
# Homebrew llvm. Linux: the distro's llvm dir — Ubuntu ships libclang-*.so.1
# under /usr/lib/llvm-*/lib, which is off clang-sys's default search path.
if [ -z "${LIBCLANG_PATH:-}" ]; then
    if [ "$(uname)" = "Darwin" ]; then
        export LIBCLANG_PATH="$(brew --prefix 2>/dev/null)/opt/llvm/lib"
    else
        # Prefer the LLVM the toolchain actually reports: runner images often
        # leave stale `/usr/lib/llvm-<old>/lib` directories behind, and picking
        # one of those makes clang-sys fail with "couldn't find any valid
        # shared libraries matching libclang.so".
        llvm_prefix="$(llvm-config --prefix 2>/dev/null || true)"
        if [ -n "$llvm_prefix" ] && [ -f "$llvm_prefix/lib/libclang.so" ]; then
            export LIBCLANG_PATH="$llvm_prefix/lib"
        else
            # Fall back to the newest llvm dir that actually ships libclang.so.
            libclang=$(find /usr/lib/llvm-*/lib /usr/lib /usr/local/lib \
                -name 'libclang.so' -print 2>/dev/null | sort -V | tail -1 || true)
            if [ -n "$libclang" ]; then
                export LIBCLANG_PATH="$(dirname "$libclang")"
            fi
        fi
    fi
fi
# The names clang-sys accepts in LIBCLANG_PATH: newer distros (Ubuntu 26.04,
# LLVM 21) ship only versioned ones such as libclang-21.so.21.
has_libclang() {
    local f
    for f in "$1"/libclang.dylib "$1"/libclang.so "$1"/libclang-*.so "$1"/libclang.so.* "$1"/libclang-*.so.*; do
        [ -e "$f" ] && return 0
    done
    return 1
}
if [ -z "${LIBCLANG_PATH:-}" ] || ! has_libclang "${LIBCLANG_PATH}"; then
    err "libclang not found (LIBCLANG_PATH=${LIBCLANG_PATH:-<unset>}).
  The libkrun build needs libclang for bindgen. Install it and set LIBCLANG_PATH:
    Ubuntu/Debian: sudo apt-get install -y libclang-dev && export LIBCLANG_PATH=\$(llvm-config --prefix)/lib
    macOS:         brew install llvm && export LIBCLANG_PATH=\$(brew --prefix llvm)/lib"
    exit 1
fi
echo "==> LIBCLANG_PATH=${LIBCLANG_PATH:-<unset>}"
# Some build scripts (krun-input) link libclang dynamically, so the loader must
# find it at build-script runtime too.
if [ "$(uname)" != "Darwin" ]; then
    export LD_LIBRARY_PATH="${LIBCLANG_PATH}:${LD_LIBRARY_PATH:-}"
fi
export NET=1
export BLK=1
export INIT_BLOB=1

# On macOS, the Makefile downloads a Debian sysroot for cross-compiling the init blob.
# We use the Makefile's sysroot target to set this up, then build with cargo.
if [ "$(uname)" = "Darwin" ]; then
    info "Preparing Linux sysroot for init_blob cross-compilation..."
    make -j"$JOBS" linux-sysroot/.sysroot_ready 2>&1 | tail -5

    # Source the CC_LINUX from the Makefile
    GCC_TRIPLET="aarch64-linux-gnu"
    # Not `brew --prefix llvm`: looking up a name may write to Homebrew, which
    # the release runner's user cannot.
    CLANG="$(brew --prefix)/opt/llvm/bin/clang"
    SYSROOT_LINUX="$LIBKRUN_CACHE_DIR/linux-sysroot"
    GCC_LIB_DIR="$SYSROOT_LINUX/usr/lib/aarch64-linux-gnu"
    export CC_LINUX="$CLANG -target $GCC_TRIPLET -fuse-ld=lld -Wl,-strip-debug --sysroot $SYSROOT_LINUX -B$GCC_LIB_DIR -L$GCC_LIB_DIR -Wno-c23-extensions"
fi

# Build the staticlib using cargo (with CC_LINUX set for init_blob cross-compilation).
# panic=abort: libkrun's vCPU and device threads run in the `internal-boot-vm`
# process. With unwinding, a panic there (e.g. a virtio device failing to
# activate) kills only that thread and leaves a wedged VMM that never exits,
# so the sandbox stays "running" and keeps its memory reserved. Aborting makes
# the VMM exit, which the supervisor reports and cleans up.
CARGO_PROFILE_RELEASE_PANIC=abort \
    cargo build --release -p libkrun --features "$LIBKRUN_FEATURES" -j "$JOBS" 2>&1

# Restore the original Cargo.toml
mv "$CARGO_TOML.bak" "$CARGO_TOML"

# A Rust staticlib bundles its own std. Linking it into another Rust binary
# duplicates std symbols; GNU ld accepts --allow-multiple-definition for that,
# but zig cc (the glibc-2.28 cross linker) rejects it. Weaken the archive's
# globals instead so the final binary's strong std definitions win.
if [ "$(uname)" != "Darwin" ]; then
    weakdir="$(mktemp -d)"
    lib_abs="$PWD/target/release/libkrun.a"
    ( cd "$weakdir" && ar x "$lib_abs" \
      && for o in *.o; do objcopy --weaken "$o"; done \
      && ar rcs "$lib_abs" *.o )
    rm -rf "$weakdir"
fi

# 4. Copy the static library to the output directory
mkdir -p "$LIBKRUN_OUTPUT_DIR"
cp "target/release/libkrun.a" "$LIBKRUN_OUTPUT_DIR/"
ok "libkrun.a copied to ${LIBKRUN_OUTPUT_DIR}/"

# 5. Report
LIBKRUN_A_SIZE=$(stat -f%z "$LIBKRUN_OUTPUT_DIR/libkrun.a" 2>/dev/null || stat -c%s "$LIBKRUN_OUTPUT_DIR/libkrun.a" 2>/dev/null || echo "?")
info "Build complete:"
echo "  Artifact: ${LIBKRUN_OUTPUT_DIR}/libkrun.a"
echo "  Size:     ${LIBKRUN_A_SIZE} bytes ($(( LIBKRUN_A_SIZE / 1024 )) KB)"
echo "  Tag:      ${LIBKRUN_TAG}"
echo "  SHA:      ${ACTUAL_SHA}"
echo ""
echo "To use in nanosandbox builds, set:"
echo "  export LIBKRUN_LIB_DIR=${LIBKRUN_OUTPUT_DIR}"
