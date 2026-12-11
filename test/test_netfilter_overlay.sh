#!/usr/bin/env bash
# test/test_netfilter_overlay.sh - libkrunfw Docker-netfilter overlay scripts
#
# Starts from the PRISTINE upstream libkrunfw configs (read from the submodule's
# git object store, so a dirty submodule working tree - overlay already applied
# by a build - never matters; nothing under runtime/deps/ is modified), copies
# them into a temp dir and checks:
#   1. the pristine configs FAIL the check (the overlay is really needed)
#   2. enable-docker-netfilter.py is idempotent (2nd run: 0 changes)
#   3. check-docker-netfilter-config.py --configs passes on the overlaid set
#   4. removing CONFIG_NFT_COMPAT=y from one config makes the check exit 1,
#      naming CONFIG_NFT_COMPAT
#
# lib.sh is intentionally NOT sourced: it requires a real nanosb binary in PATH.

set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
CI_DIR="$ROOT/runtime/scripts/ci"
SUB="$ROOT/runtime/deps/libkrunfw"
CONFIGS=(
  config-libkrunfw_aarch64
  config-libkrunfw_riscv64
  config-libkrunfw_x86_64
  config-libkrunfw-sev_x86_64
  config-libkrunfw-tdx_x86_64
)

TESTS_RUN=0
TESTS_FAILED=0
CURRENT=""
begin() { CURRENT="$1"; TESTS_RUN=$((TESTS_RUN + 1)); printf '  RUN  %s\n' "$CURRENT"; }
ok()    { printf '  PASS %s\n' "$CURRENT"; }
fail()  { printf '  FAIL %s\n        %s\n' "$CURRENT" "$1"; TESTS_FAILED=$((TESTS_FAILED + 1)); }

GREEN='\033[0;32m'; RED='\033[0;31m'; BOLD='\033[1m'; RESET='\033[0m'

WORK="$(mktemp -d)"
cleanup() { [ -n "${WORK:-}" ] && [ -d "$WORK" ] && rm -rf "$WORK"; }
trap cleanup EXIT

printf '\n%b━━━ libkrunfw netfilter overlay ━━━%b\n' "$BOLD" "$RESET"

# Pristine configs from the git object store (fall back to the working tree
# only when the submodule is not checked out as a git repo).
CFG="$WORK/cfg"
mkdir -p "$CFG"
for c in "${CONFIGS[@]}"; do
  if ! git -C "$SUB" show "HEAD:$c" > "$CFG/$c" 2>/dev/null; then
    echo "SKIP: cannot read pristine $c from $SUB (submodule not initialised?)"
    exit 0
  fi
done

begin "pristine upstream configs fail the check"
out="$(python3 "$CI_DIR/check-docker-netfilter-config.py" --configs "$CFG" 2>&1)" && rc=0 || rc=$?
if [ "$rc" -ne 1 ]; then
  fail "expected exit 1 on pristine configs, got $rc"
else
  ok
fi

begin "enable-docker-netfilter.py applies the overlay"
paths=()
for c in "${CONFIGS[@]}"; do paths+=("$CFG/$c"); done
out="$(python3 "$CI_DIR/enable-docker-netfilter.py" "${paths[@]}" 2>&1)" && rc=0 || rc=$?
if [ "$rc" -ne 0 ]; then
  fail "enable exited $rc: $out"
else
  ok
fi

begin "enable-docker-netfilter.py is idempotent (second run: 0 changes)"
out="$(python3 "$CI_DIR/enable-docker-netfilter.py" "${paths[@]}" 2>&1)" && rc=0 || rc=$?
total="$(printf '%s\n' "$out" | grep -c ': 0 change(s), 0 appended')"
if [ "$rc" -ne 0 ]; then
  fail "second enable exited $rc: $out"
elif [ "$total" -ne "${#CONFIGS[@]}" ]; then
  fail "expected 0 changes in all ${#CONFIGS[@]} configs: $out"
else
  ok
fi

begin "check-docker-netfilter-config.py --configs passes on the overlaid set"
out="$(python3 "$CI_DIR/check-docker-netfilter-config.py" --configs "$CFG" 2>&1)" && rc=0 || rc=$?
if [ "$rc" -ne 0 ]; then
  fail "expected exit 0, got $rc: $out"
else
  ok
fi

begin "check fails (exit 1, naming CONFIG_NFT_COMPAT) when the option is removed"
if ! grep -q '^CONFIG_NFT_COMPAT=y$' "$CFG/config-libkrunfw_x86_64"; then
  fail "overlaid config lacks CONFIG_NFT_COMPAT=y (test precondition)"
else
  grep -v '^CONFIG_NFT_COMPAT=y$' "$CFG/config-libkrunfw_x86_64" > "$CFG/tmp" \
    && mv "$CFG/tmp" "$CFG/config-libkrunfw_x86_64"
  out="$(python3 "$CI_DIR/check-docker-netfilter-config.py" --configs "$CFG" 2>&1)" && rc=0 || rc=$?
  if [ "$rc" -ne 1 ]; then
    fail "expected exit 1, got $rc: $out"
  elif ! printf '%s\n' "$out" | grep -q 'CONFIG_NFT_COMPAT'; then
    fail "output does not name CONFIG_NFT_COMPAT: $out"
  else
    ok
  fi
fi

printf '\n  Total:  %s\n' "$TESTS_RUN"
if [ "$TESTS_FAILED" -gt 0 ]; then
  printf '  %bFailed: %s%b\n' "$RED" "$TESTS_FAILED" "$RESET"
  exit 1
fi
printf '  %bAll netfilter overlay tests passed%b\n' "$GREEN" "$RESET"
