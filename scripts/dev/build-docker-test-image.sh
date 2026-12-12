#!/usr/bin/env bash
# Build the Docker-enabled Claude test image (claude-docker) inside a microVM
# and cache it in nanosb.
#
# Steps:
#   1. Boot a `docker:dind` builder sandbox (`nanosb apply`, `docker.enabled`)
#      whose data disk is pre-formatted on the host with `mke2fs -t ext4`.
#   2. Copy registries/docker/Dockerfile.{base,docker-base,claude} in (a
#      read-only mount) and build base -> docker-base -> claude with
#      `docker build --network host` (Tier 1 has no bridge network).
#   3. Push to a registry on host port $REGISTRY_PORT (default 5050):
#      - something already answers http://localhost:$REGISTRY_PORT/v2/ ->
#        reuse it (the guest pushes through the gvproxy host address);
#      - otherwise start `registry:2` inside the builder, published on host
#        port $REGISTRY_PORT.
#   4. `nanosb pull localhost:$REGISTRY_PORT/nanosandbox/claude-docker:<tag>`,
#      then stop and remove the builder (unless --keep-registry).
#   5. Print the image ref (last line of stdout).
#
# Needs: a codesigned nanosb (NANOSB_BIN, else PATH), mke2fs (Homebrew
# e2fsprogs), curl, and network access from the guest.

set -euo pipefail

usage() {
    cat <<'EOF'
Usage: scripts/dev/build-docker-test-image.sh [options] [tag]

Build localhost:$REGISTRY_PORT/nanosandbox/claude-docker:<tag> (default tag: dev)
inside a docker:dind builder microVM and cache it with `nanosb pull`.

Options:
  --keep-registry   Leave the builder (and the registry:2 it started) running
                    so the image stays pullable; print how to stop it.
                    Ignored when an existing registry is reused.
  -h, --help        Show this help.

Environment:
  NANOSB_BIN        nanosb binary (default: `nanosb` on PATH)
  NANOSB_HOME       nanosb home (default: $HOME/.nanosandbox)
  REGISTRY_PORT     host registry port: 5050 (default), 5000 or 5001, the
                    localhost ports `nanosb pull` speaks plain HTTP to. An
                    existing registry there is reused; otherwise one is
                    started in the builder.
  BUILDER_NAME      builder sandbox name (default: nanosb-imgbuild-<pid>)
  BUILDER_CPUS      builder vCPUs (default: 4)
  BUILDER_MEMORY    builder memory in MB (default: 6144)
  DATA_SIZE_BYTES   builder Docker data disk size (default: 17179869184 = 16 GiB, sparse)
EOF
}

TAG="dev"
KEEP_REGISTRY=0
while [ $# -gt 0 ]; do
    case "$1" in
        -h|--help) usage; exit 0 ;;
        --keep-registry) KEEP_REGISTRY=1 ;;
        -*) echo "ERROR: unknown option: $1" >&2; usage >&2; exit 2 ;;
        *) TAG="$1" ;;
    esac
    shift
done

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"
DOCKERFILES_DIR="$REPO_ROOT/registries/docker"

REGISTRY_PORT="${REGISTRY_PORT:-5050}"
BUILDER_NAME="${BUILDER_NAME:-nanosb-imgbuild-$$}"
BUILDER_CPUS="${BUILDER_CPUS:-4}"
BUILDER_MEMORY="${BUILDER_MEMORY:-6144}"
DATA_SIZE_BYTES="${DATA_SIZE_BYTES:-17179869184}"
NANOSB_HOME_DIR="${NANOSB_HOME:-$HOME/.nanosandbox}"
REPO_PATH="nanosandbox/claude-docker"
IMAGE_REF="localhost:${REGISTRY_PORT}/${REPO_PATH}:${TAG}"
# gvproxy NATs this guest-side address to the host's 127.0.0.1.
GVPROXY_HOST_IP="192.168.127.254"

log() { echo "==> $*" >&2; }
die() { echo "ERROR: $*" >&2; exit 1; }

case "$REGISTRY_PORT" in
    ''|*[!0-9]*) die "REGISTRY_PORT must be a number (got '$REGISTRY_PORT')" ;;
esac
# `nanosb pull` speaks plain HTTP only to localhost:5000, :5050 and :5001
# (runtime/crates/runtime/src/image.rs); any other port would be tried over
# HTTPS and fail after the whole build.
case "$REGISTRY_PORT" in
    5000|5050|5001) ;;
    *) die "REGISTRY_PORT must be 5000, 5050 or 5001 (the localhost ports nanosb pulls over HTTP)" ;;
esac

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
command -v curl >/dev/null 2>&1 || die "curl not found"
for f in Dockerfile.base Dockerfile.docker-base Dockerfile.claude; do
    [ -f "$DOCKERFILES_DIR/$f" ] || die "missing $DOCKERFILES_DIR/$f"
done

SANDBOX_DIR="$NANOSB_HOME_DIR/sandboxes/$BUILDER_NAME"
WORK_DIR=""
BUILDER_CREATED=0
KEEP_BUILDER=0

cleanup() {
    local rc=$?
    if [ "$BUILDER_CREATED" = 1 ] && [ "$KEEP_BUILDER" = 0 ]; then
        log "stopping builder $BUILDER_NAME"
        "$NANOSB" stop "$BUILDER_NAME" >/dev/null 2>&1 || true
        "$NANOSB" rm -f "$BUILDER_NAME" >/dev/null 2>&1 || true
    fi
    # Only remove the directory this script created with mktemp.
    if [ -n "$WORK_DIR" ] && [ -d "$WORK_DIR" ]; then
        case "$(basename "$WORK_DIR")" in
            nanosb-imgbuild.??????) rm -rf "$WORK_DIR" ;;
        esac
    fi
    exit "$rc"
}
trap cleanup EXIT
trap 'exit 130' INT TERM

# --- registry: reuse an existing one, or start registry:2 in the builder ----
REUSE_REGISTRY=0
if curl -s -o /dev/null -m 5 -w '%{http_code}' "http://localhost:${REGISTRY_PORT}/v2/" \
        | grep -Eq '^(200|401)$'; then
    REUSE_REGISTRY=1
    log "reusing the registry already answering on localhost:${REGISTRY_PORT}"
elif lsof -nP -iTCP:"$REGISTRY_PORT" -sTCP:LISTEN >/dev/null 2>&1; then
    die "port $REGISTRY_PORT is in use but does not answer /v2/; set REGISTRY_PORT"
else
    log "no registry on localhost:${REGISTRY_PORT}; starting registry:2 in the builder"
fi

if "$NANOSB" describe "$BUILDER_NAME" >/dev/null 2>&1; then
    die "a sandbox named $BUILDER_NAME already exists; set BUILDER_NAME"
fi
[ -e "$SANDBOX_DIR" ] && die "$SANDBOX_DIR already exists; set BUILDER_NAME"

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/nanosb-imgbuild.XXXXXX")"
mkdir -p "$WORK_DIR/src"
cp "$DOCKERFILES_DIR/Dockerfile.base" "$DOCKERFILES_DIR/Dockerfile.docker-base" \
    "$DOCKERFILES_DIR/Dockerfile.claude" "$WORK_DIR/src/"

if [ "$REUSE_REGISTRY" = 1 ]; then
    PUSH_REF="${GVPROXY_HOST_IP}:${REGISTRY_PORT}/${REPO_PATH}:${TAG}"
    NETWORK_YAML=""
    DAEMON_JSON_YAML="      daemon_json:
        insecure-registries: [\"${GVPROXY_HOST_IP}:${REGISTRY_PORT}\"]"
else
    PUSH_REF="localhost:5000/${REPO_PATH}:${TAG}"
    NETWORK_YAML="    network:
      ports: [\"${REGISTRY_PORT}:5000\"]"
    DAEMON_JSON_YAML=""
fi

cat >"$WORK_DIR/sandbox.yml" <<EOF
sandboxes:
  ${BUILDER_NAME}:
    image: docker:dind
    cpus: ${BUILDER_CPUS}
    memory: ${BUILDER_MEMORY}
    run_as_root: true
${NETWORK_YAML}
    mounts:
      - host: ${WORK_DIR}/src
        container: /src
        readonly: true
    docker:
      enabled: true
      data_size_bytes: ${DATA_SIZE_BYTES}
${DAEMON_JSON_YAML}
EOF

# --- builder data disk: pre-formatted ext4 (case-sensitive, no guest mkfs) --
log "pre-formatting the builder data disk ($DATA_SIZE_BYTES bytes, sparse)"
mkdir -p "$SANDBOX_DIR"
BUILDER_CREATED=1
truncate -s "$DATA_SIZE_BYTES" "$SANDBOX_DIR/docker-data.img"
"$MKE2FS" -q -F -t ext4 -E nodiscard -L docker-data "$SANDBOX_DIR/docker-data.img"

log "booting builder $BUILDER_NAME (docker:dind)"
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

if [ "$REUSE_REGISTRY" = 0 ]; then
    log "starting registry:2 in the builder (host port $REGISTRY_PORT -> guest 5000)"
    bexec "docker run -d --name nanosb-registry --network host registry:2 >/dev/null" >&2
    ok=0
    for _ in $(seq 1 30); do
        if curl -sf -o /dev/null -m 3 "http://localhost:${REGISTRY_PORT}/v2/"; then
            ok=1
            break
        fi
        sleep 1
    done
    [ "$ok" = 1 ] || die "registry:2 in the builder never answered on localhost:${REGISTRY_PORT}"
fi

log "building nanosandbox/base (Dockerfile.base)"
bexec "docker build --network host -f /src/Dockerfile.base -t nanosandbox/base:local /src" >&2
log "building nanosandbox/docker-base (Dockerfile.docker-base)"
bexec "docker build --network host --build-arg BASE_IMAGE=nanosandbox/base:local \
    -f /src/Dockerfile.docker-base -t nanosandbox/docker-base:local /src" >&2
log "building $PUSH_REF (Dockerfile.claude)"
bexec "docker build --network host --build-arg BASE_IMAGE=nanosandbox/docker-base:local \
    -f /src/Dockerfile.claude -t '$PUSH_REF' /src" >&2

log "pushing $PUSH_REF"
bexec "docker push '$PUSH_REF'" >&2

log "pulling $IMAGE_REF into the nanosb cache"
"$NANOSB" pull "$IMAGE_REF" >&2

if [ "$KEEP_REGISTRY" = 1 ] && [ "$REUSE_REGISTRY" = 0 ]; then
    KEEP_BUILDER=1
    log "leaving builder $BUILDER_NAME running (registry on localhost:${REGISTRY_PORT})"
    log "stop it with: $NANOSB stop $BUILDER_NAME && $NANOSB rm -f $BUILDER_NAME"
fi

echo "$IMAGE_REF"
