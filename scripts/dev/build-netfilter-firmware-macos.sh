#!/usr/bin/env bash
# Build the Docker-netfilter guest firmware (libkrunfw.5.dylib) on macOS, with
# the eBPF kernel-sensor overlay, and install it, with its
# `libkrunfw.docker-netfilter` and `libkrunfw.activity-ebpf` markers, into
# $NANOSB_HOME/libs. An old `libkrunfw.activity-audit` marker there is
# removed: it no longer enables anything.
#
# The upstream macOS path (build_on_krunvm.sh) needs krunvm and a
# case-sensitive filesystem; this script uses nanosb itself instead:
#   1. Host: apply the Docker netfilter and eBPF sensor overlays to the
#      runtime/deps/libkrunfw configs, check them (--configs), fetch + verify
#      the pinned kernel tarball.
#   2. Boot a Docker-enabled `docker:dind` builder sandbox whose data disk is
#      pre-formatted ext4 on the host (`mke2fs -t ext4`), and build `kernel.c`
#      in a `debian:bookworm-slim` container there (the container filesystem
#      lives on that case-sensitive ext4 disk; `--network host`, Tier 1).
#   3. Host: check the built kernel .config (--built), write the markers
#      (write-netfilter-marker.sh), `make` -> libkrunfw.5.dylib.
#   4. Install both into $NANOSB_HOME/libs with `rm` then `cp` (never
#      overwrite a signed dylib in place).
#
# The libkrunfw submodule is left dirty (overlay configs, kernel.c,
# built.config, libkrunfw.5.dylib). That is expected; never commit it.
# `git submodule update` resets it, and this script re-applies the overlay.

set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/dev/build-netfilter-firmware-macos.sh [options]

Build libkrunfw.5.dylib with the Docker netfilter overlay inside a nanosb
builder microVM and install it, plus libkrunfw.docker-netfilter, into
$NANOSB_HOME/libs (default: $HOME/.nanosandbox/libs). The kernel carries the
eBPF sensor overlay too (marker libkrunfw.activity-ebpf); it is built with
BTF, so the builder installs pahole (dwarves).

Options:
  -h, --help        Show this help.

Environment:
  NANOSB_BIN        nanosb binary (default: `nanosb` on PATH)
  NANOSB_HOME       nanosb home used by the builder and as the install root
                    (default: $HOME/.nanosandbox)
  INSTALL_DIR       where to install the firmware + marker
                    (default: $NANOSB_HOME/libs)
  BUILDER_NAME      builder sandbox name (default: nanosb-fwbuild-<pid>)
  BUILDER_CPUS      builder vCPUs (default: min(8, host CPUs))
  BUILDER_MEMORY    builder memory in MB (default: 8192)
  DATA_SIZE_BYTES   builder Docker data disk size (default: 17179869184 = 16 GiB, sparse)
  BUILD_TIMEOUT     max seconds for the kernel build (default: 5400)
  POLL_INTERVAL     seconds between build status checks (default: 30)
  MAX_INSPECT_FAILURES  consecutive failed status checks before giving up
                    (default: 3); a stopped builder fails at once
EOF
}

while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        *) echo "ERROR: unknown argument: $1" >&2; usage >&2; exit 2 ;;
    esac
done

[ "$(uname -s)" = "Darwin" ] || { echo "ERROR: macOS only (use runtime/scripts/build-all.sh libkrunfw on Linux)" >&2; exit 1; }

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
LIBKRUNFW_DIR="$REPO_ROOT/runtime/deps/libkrunfw"
CI_DIR="$REPO_ROOT/runtime/scripts/ci"

HOST_CPUS="$(sysctl -n hw.ncpu 2>/dev/null || echo 4)"
DEFAULT_CPUS=$(( HOST_CPUS < 8 ? HOST_CPUS : 8 ))
BUILDER_NAME="${BUILDER_NAME:-nanosb-fwbuild-$$}"
BUILDER_CPUS="${BUILDER_CPUS:-$DEFAULT_CPUS}"
BUILDER_MEMORY="${BUILDER_MEMORY:-8192}"
DATA_SIZE_BYTES="${DATA_SIZE_BYTES:-17179869184}"
BUILD_TIMEOUT="${BUILD_TIMEOUT:-5400}"
POLL_INTERVAL="${POLL_INTERVAL:-30}"
MAX_INSPECT_FAILURES="${MAX_INSPECT_FAILURES:-3}"
NANOSB_HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
INSTALL_DIR="${INSTALL_DIR:-$NANOSB_HOME_DIR/libs}"
FIRMWARE="libkrunfw.5.dylib"
MARKER="libkrunfw.docker-netfilter"
EBPF_MARKER="libkrunfw.activity-ebpf"
# Marker of the replaced audit overlay: removed on install, never written.
OLD_AUDIT_MARKER="libkrunfw.activity-audit"
CONTAINER="nanosb-fw-build"

log() { echo "==> $*" >&2; }
die() { echo "ERROR: $*" >&2; exit 1; }

find_nanosb() {
    if [ -n "${NANOSB_BIN:-}" ]; then
        [ -x "$NANOSB_BIN" ] || die "NANOSB_BIN=$NANOSB_BIN is not executable"
        echo "$NANOSB_BIN"
    elif command -v nanosb >/dev/null 2>&1; then
        command -v nanosb
    else
        die "nanosb not found; set NANOSB_BIN or put nanosb on PATH"
    fi
}

find_mke2fs() {
    local cand
    if command -v mke2fs >/dev/null 2>&1; then
        command -v mke2fs
        return
    fi
    for cand in /opt/homebrew/opt/e2fsprogs/sbin/mke2fs /usr/local/opt/e2fsprogs/sbin/mke2fs; do
        if [ -x "$cand" ]; then
            echo "$cand"
            return
        fi
    done
    die "mke2fs not found; install it with: brew install e2fsprogs"
}

NANOSB="$(find_nanosb)"
MKE2FS="$(find_mke2fs)"
command -v python3 >/dev/null 2>&1 || die "python3 not found"
command -v make >/dev/null 2>&1 || die "make not found (xcode-select --install)"
[ -f "$LIBKRUNFW_DIR/Makefile" ] || die "libkrunfw submodule not initialized; run: git submodule update --init runtime/deps/libkrunfw"

KERNEL_VERSION="$(sed -n 's/^KERNEL_VERSION = //p' "$LIBKRUNFW_DIR/Makefile")"
[ -n "$KERNEL_VERSION" ] || die "cannot read KERNEL_VERSION from $LIBKRUNFW_DIR/Makefile"

SANDBOX_DIR="$NANOSB_HOME_DIR/sandboxes/$BUILDER_NAME"
WORK_DIR=""
BUILDER_CREATED=0

stop_builder() {
    if [ "$BUILDER_CREATED" = 1 ]; then
        log "stopping builder $BUILDER_NAME"
        "$NANOSB" stop "$BUILDER_NAME" >/dev/null 2>&1 || true
        "$NANOSB" rm -f "$BUILDER_NAME" >/dev/null 2>&1 || true
        BUILDER_CREATED=0
    fi
}

cleanup() {
    local rc=$?
    stop_builder
    # Only remove the directory this script created with mktemp.
    if [ -n "$WORK_DIR" ] && [ -d "$WORK_DIR" ]; then
        case "$(basename "$WORK_DIR")" in
            nanosb-fwbuild.??????) rm -rf "$WORK_DIR" ;;
        esac
    fi
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# --- 1. host: overlay, config check, pinned kernel tarball -----------------
log "applying the Docker netfilter overlay to the libkrunfw configs"
python3 "$CI_DIR/enable-docker-netfilter.py" --all >&2
python3 "$CI_DIR/check-docker-netfilter-config.py" --configs "$LIBKRUNFW_DIR" >&2
# The eBPF kernel-sensor overlay, as in the release kernel.
python3 "$CI_DIR/enable-activity-ebpf.py" --all >&2
python3 "$CI_DIR/check-activity-ebpf-config.py" --configs "$LIBKRUNFW_DIR" >&2
bash "$CI_DIR/fetch-kernel-tarball.sh" "$LIBKRUNFW_DIR" >&2

# Outputs of an earlier build must not survive a failed one.
rm -f "$LIBKRUNFW_DIR/kernel.c" "$LIBKRUNFW_DIR/built.config" "$LIBKRUNFW_DIR/$FIRMWARE"

# --- 2. builder sandbox + Debian container builds kernel.c -----------------
if "$NANOSB" describe "$BUILDER_NAME" >/dev/null 2>&1; then
    die "a sandbox named $BUILDER_NAME already exists; set BUILDER_NAME"
fi
[ -e "$SANDBOX_DIR" ] && die "$SANDBOX_DIR already exists; set BUILDER_NAME"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/nanosb-fwbuild.XXXXXX")"
mkdir -p "$WORK_DIR/out"

cat >"$WORK_DIR/build-kernel.sh" <<EOF
#!/bin/bash
# Runs in debian:bookworm-slim inside the builder; /src is libkrunfw (ro).
# dwarves = pahole: DEBUG_INFO_BTF is dropped by olddefconfig without it.
set -euxo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update
apt-get install -y --no-install-recommends build-essential make patch \\
    python3 python3-pyelftools bc kmod cpio flex bison libncurses-dev \\
    libelf-dev libssl-dev dwarves xz-utils ca-certificates
mkdir -p /build
tar -C /src --exclude='./${KERNEL_VERSION}' --exclude=./kernel.c \\
    --exclude=./built.config --exclude='./libkrunfw*' -cf - . | tar -C /build -xf -
cd /build
pahole --version
make -j"\$(nproc)" kernel.c
cp kernel.c /work/out/kernel.c
cp '${KERNEL_VERSION}/.config' /work/out/built.config
EOF

cat >"$WORK_DIR/sandbox.yml" <<EOF
sandboxes:
  ${BUILDER_NAME}:
    image: docker:dind
    cpus: ${BUILDER_CPUS}
    memory: ${BUILDER_MEMORY}
    run_as_root: true
    mounts:
      - host: ${LIBKRUNFW_DIR}
        container: /libkrunfw
        readonly: true
      - host: ${WORK_DIR}
        container: /work
    docker:
      enabled: true
      data_size_bytes: ${DATA_SIZE_BYTES}
    # The firmware being replaced may lack the eBPF sensor (no
    # libkrunfw.activity-ebpf): with the kernel layer on, the builder would
    # refuse to start. The other layers still record the build.
    monitor:
      layers:
        proc: false
EOF

log "pre-formatting the builder data disk ($DATA_SIZE_BYTES bytes, sparse)"
mkdir -p "$SANDBOX_DIR"
BUILDER_CREATED=1
truncate -s "$DATA_SIZE_BYTES" "$SANDBOX_DIR/docker-data.img"
"$MKE2FS" -q -F -t ext4 -E nodiscard -L docker-data "$SANDBOX_DIR/docker-data.img"

log "booting builder $BUILDER_NAME (docker:dind, ${BUILDER_CPUS} vCPUs, ${BUILDER_MEMORY} MB)"
"$NANOSB" apply -f "$WORK_DIR/sandbox.yml" >&2

ready=0
for _ in $(seq 1 120); do
    # Capture first: `grep -q` closing the pipe early would SIGPIPE nanosb.
    status="$("$NANOSB" describe "$BUILDER_NAME" 2>/dev/null || true)"
    if grep -qF "docker: ready" <<<"$status"; then
        ready=1
        break
    fi
    sleep 1
done
[ "$ready" = 1 ] || die "builder never reported 'docker: ready' within 120s"

bexec() { "$NANOSB" exec "$BUILDER_NAME" --shell -- "$*"; }

log "building kernel.c ($KERNEL_VERSION) in debian:bookworm-slim (detached)"
bexec "docker run -d --name $CONTAINER --network host \
    -v /libkrunfw:/src:ro -v /work:/work debian:bookworm-slim \
    bash /work/build-kernel.sh >/dev/null" >&2

# Dump what is known about a dead or unreachable builder, then fail. The EXIT
# trap stops and removes the builder afterwards.
builder_gone() {
    echo "ERROR: $*" >&2
    if [ -f "$SANDBOX_DIR/logs/supervisor.log" ]; then
        echo "--- last lines of $SANDBOX_DIR/logs/supervisor.log:" >&2
        tail -n 20 "$SANDBOX_DIR/logs/supervisor.log" >&2 || true
    fi
    bexec "docker logs --tail 20 $CONTAINER 2>&1" >&2 2>/dev/null || true
    exit 1
}

# Poll the detached build container until it exits. Fail fast when the
# builder sandbox stops or `docker inspect` keeps failing, instead of
# waiting out BUILD_TIMEOUT. Sets `state` to "exited <code>".
wait_for_build() {
    local start elapsed failures=0 last status
    start="$(date +%s)"
    while :; do
        status="$("$NANOSB" describe "$BUILDER_NAME" 2>/dev/null || true)"
        if ! grep -qE '^State:[[:space:]]+Running' <<<"$status"; then
            builder_gone "builder $BUILDER_NAME is no longer running ($(grep -m1 '^State:' <<<"$status" || echo 'no state'))"
        fi
        if state="$(bexec "docker inspect -f '{{.State.Status}} {{.State.ExitCode}}' $CONTAINER")"; then
            failures=0
        else
            failures=$((failures + 1))
            state="unknown"
            if [ "$failures" -ge "$MAX_INSPECT_FAILURES" ]; then
                builder_gone "docker inspect $CONTAINER failed $failures times in a row"
            fi
        fi
        case "$state" in
            exited\ *) return 0 ;;
        esac
        elapsed=$(( $(date +%s) - start ))
        if [ "$elapsed" -gt "$BUILD_TIMEOUT" ]; then
            bexec "docker logs --tail 40 $CONTAINER" >&2 || true
            die "kernel build exceeded BUILD_TIMEOUT=${BUILD_TIMEOUT}s"
        fi
        last="$(bexec "docker logs --tail 1 $CONTAINER 2>&1" | tail -n 1 | cut -c1-120)" || last=""
        log "[${elapsed}s] $last"
        sleep "$POLL_INTERVAL"
    done
}

start="$(date +%s)"
wait_for_build
code="${state#exited }"
if [ "$code" != 0 ]; then
    bexec "docker logs --tail 60 $CONTAINER 2>&1" >&2 || true
    die "kernel build failed in the builder (exit $code)"
fi
log "kernel.c built in $(( $(date +%s) - start ))s"
stop_builder

[ -s "$WORK_DIR/out/kernel.c" ] || die "builder produced no kernel.c"
[ -s "$WORK_DIR/out/built.config" ] || die "builder produced no kernel .config"
cp "$WORK_DIR/out/kernel.c" "$LIBKRUNFW_DIR/kernel.c"
cp "$WORK_DIR/out/built.config" "$LIBKRUNFW_DIR/built.config"

# --- 3. host: built-config check, marker, dylib -----------------------------
python3 "$CI_DIR/check-docker-netfilter-config.py" --built "$LIBKRUNFW_DIR/built.config" >&2
bash "$CI_DIR/write-netfilter-marker.sh" "$LIBKRUNFW_DIR/built.config" "$WORK_DIR/$MARKER" >&2
python3 "$CI_DIR/check-activity-ebpf-config.py" --built "$LIBKRUNFW_DIR/built.config" >&2
bash "$CI_DIR/write-netfilter-marker.sh" "$LIBKRUNFW_DIR/built.config" "$WORK_DIR/$EBPF_MARKER" >&2
log "linking $FIRMWARE"
make -C "$LIBKRUNFW_DIR" >&2
[ -s "$LIBKRUNFW_DIR/$FIRMWARE" ] || die "make produced no $FIRMWARE"

# --- 4. install: rm then cp (never overwrite a signed dylib in place) -------
mkdir -p "$INSTALL_DIR"
rm -f "$INSTALL_DIR/$MARKER" "$INSTALL_DIR/$EBPF_MARKER" "$INSTALL_DIR/$OLD_AUDIT_MARKER"
rm -f "$INSTALL_DIR/$FIRMWARE"
cp "$LIBKRUNFW_DIR/$FIRMWARE" "$INSTALL_DIR/$FIRMWARE"
cp "$WORK_DIR/$MARKER" "$INSTALL_DIR/$MARKER"
cp "$WORK_DIR/$EBPF_MARKER" "$INSTALL_DIR/$EBPF_MARKER"

log "installed $INSTALL_DIR/$FIRMWARE ($(shasum -a 256 "$INSTALL_DIR/$FIRMWARE" | cut -d' ' -f1))"
log "installed $INSTALL_DIR/$MARKER (kernel $(cat "$INSTALL_DIR/$MARKER"))"
log "installed $INSTALL_DIR/$EBPF_MARKER (kernel $(head -n1 "$INSTALL_DIR/$EBPF_MARKER"), $(sed -n 2p "$INSTALL_DIR/$EBPF_MARKER"))"
echo "$INSTALL_DIR/$FIRMWARE"
