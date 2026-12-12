#!/usr/bin/env bash
# test/test_apply_docker_live.sh - `nanosb apply` of a Docker-enabled sandbox.yml
#
# Docs covered:
#   - cli/commands.md      (apply, apply --dry-run, describe, exec, stop, rm)
#   - cli/configuration.md (docker: {enabled: true})
#
# Live (boots a real microVM). Opt-in: skipped unless NANOSB_LIVE=1.
# Needs a codesigned nanosb and a cached Docker-enabled image:
#
#   NANOSB_LIVE=1 NANOSB="$PWD/target/debug/nanosb" \
#   NANOSB_TEST_DOCKER_IMAGE=localhost:5050/nanosandbox/claude-docker:dev \
#     bash test/test_apply_docker_live.sh

source "$(dirname "$0")/lib.sh"

print_suite_header "Docker apply (live)"

if [[ "${NANOSB_LIVE:-0}" != "1" ]]; then
  begin_test "nanosb apply of a Docker sandbox.yml"
  skip_test "set NANOSB_LIVE=1 to boot a real microVM"
  print_summary
  exit $?
fi

IMAGE="${NANOSB_TEST_DOCKER_IMAGE:-ghcr.io/nanosandboxai/nanosandbox/claude-docker:latest}"
SB="apply-docker-$$"
MANIFEST="$TEST_TMPDIR/sandbox.yml"

cleanup_live() {
  $NANOSB stop "$SB" &>/dev/null || true
  $NANOSB rm -f "$SB" &>/dev/null || true
  cleanup_tmpdir
}
trap cleanup_live EXIT

cat >"$MANIFEST" <<EOF
sandboxes:
  $SB:
    image: $IMAGE
    cpus: 2
    memory: 3072
    docker:
      enabled: true
      data_size_bytes: 4294967296
EOF

# Poll `nanosb describe` (bounded) until it shows `docker: ready`.
wait_docker_ready() {
  local out
  for ((i = 0; i < 90; i++)); do
    out=$($NANOSB describe "$SB" 2>&1) || true
    if grep -qF "docker: ready" <<<"$out"; then
      return 0
    fi
    sleep 1
  done
  echo "$out"
  return 1
}

# ═══════════════════════════════════════════════════════════════════
# 1. apply creates the sandbox; describe reports docker: ready
# ═══════════════════════════════════════════════════════════════════
begin_test "nanosb apply creates a Docker sandbox (describe: docker: ready)"
output=$($NANOSB apply -f "$MANIFEST" 2>&1) && rc=0 || rc=$?
if [[ $rc -ne 0 ]]; then
  fail_test "apply failed (rc=$rc): $output"
elif out=$(wait_docker_ready); then
  pass_test
else
  fail_test "describe never showed 'docker: ready' within 90s: $out"
fi

# ═══════════════════════════════════════════════════════════════════
# 2. apply --dry-run on the running sandbox is a no-op
# ═══════════════════════════════════════════════════════════════════
begin_test "nanosb apply --dry-run prints unchanged"
output=$($NANOSB apply --dry-run -f "$MANIFEST" 2>&1) && rc=0 || rc=$?
if [[ $rc -eq 0 ]] && assert_contains "$output" "unchanged"; then
  pass_test
elif [[ $rc -ne 0 ]]; then
  fail_test "apply --dry-run failed (rc=$rc): $output"
fi

# ═══════════════════════════════════════════════════════════════════
# 3. A second apply is unchanged and keeps the exec socket working
# ═══════════════════════════════════════════════════════════════════
begin_test "second nanosb apply prints unchanged"
output=$($NANOSB apply -f "$MANIFEST" 2>&1) && rc=0 || rc=$?
if [[ $rc -eq 0 ]] && assert_contains "$output" "unchanged"; then
  pass_test
elif [[ $rc -ne 0 ]]; then
  fail_test "second apply failed (rc=$rc): $output"
fi

begin_test "nanosb exec -- docker info still works after re-apply"
output=$($NANOSB exec "$SB" -- docker info 2>&1) && rc=0 || rc=$?
if [[ $rc -eq 0 ]] && assert_contains "$output" "Server Version"; then
  pass_test
elif [[ $rc -ne 0 ]]; then
  fail_test "docker info failed (rc=$rc): $output"
fi

# ═══════════════════════════════════════════════════════════════════
# 4. Graceful stop (drains dockerd) finishes within 10 s
# ═══════════════════════════════════════════════════════════════════
begin_test "a docker volume is created on the data disk"
output=$($NANOSB exec "$SB" -- docker volume create nsb-persist 2>&1) && rc=0 || rc=$?
if [[ $rc -eq 0 ]] && assert_contains "$output" "nsb-persist"; then
  pass_test
elif [[ $rc -ne 0 ]]; then
  fail_test "docker volume create failed (rc=$rc): $output"
fi

begin_test "nanosb stop finishes within 10s"
start=$(date +%s)
output=$($NANOSB stop "$SB" 2>&1) && rc=0 || rc=$?
elapsed=$(($(date +%s) - start))
if [[ $rc -ne 0 ]]; then
  fail_test "stop failed (rc=$rc): $output"
elif [[ $elapsed -gt 10 ]]; then
  fail_test "stop took ${elapsed}s (> 10s)"
else
  echo "       stop took ${elapsed}s"
  pass_test
fi

# A stopped sandbox is respawned from deploy.json. libkrun may have truncated
# the data disk tail on discard, so the supervisor must regrow it or ext4
# fails to mount with "bad geometry".
begin_test "nanosb restart after stop brings Docker back with its data"
output=$($NANOSB restart "$SB" 2>&1) && rc=0 || rc=$?
if [[ $rc -ne 0 ]]; then
  fail_test "restart failed (rc=$rc): $output"
elif ! out=$(wait_docker_ready); then
  fail_test "describe never showed 'docker: ready' after restart: $out"
else
  output=$($NANOSB exec "$SB" -- docker volume ls -q 2>&1) && rc=0 || rc=$?
  if [[ $rc -eq 0 ]] && assert_contains "$output" "nsb-persist"; then
    pass_test
  elif [[ $rc -ne 0 ]]; then
    fail_test "docker volume ls failed (rc=$rc): $output"
  fi
fi

begin_test "nanosb rm removes the sandbox"
output=$($NANOSB rm -f "$SB" 2>&1) && rc=0 || rc=$?
if [[ $rc -eq 0 ]]; then
  pass_test
else
  fail_test "rm failed (rc=$rc): $output"
fi

print_summary
