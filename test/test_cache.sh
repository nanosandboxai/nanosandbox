#!/usr/bin/env bash
# test/test_cache.sh - Verify the "nanosb cache" command
#
# Docs covered:
#   - cli/commands.md (cache section — "nanosb cache prune [--all]")
#
# `cache prune` deletes cache content, so the whole suite runs against a
# scratch HOME/NANOSB_HOME (see use_scratch_home in lib.sh). It never prunes the
# developer's real ~/.nanosandbox.

source "$(dirname "$0")/lib.sh"

use_scratch_home

print_suite_header "Cache Command"

# Read-only listing of the real cache, compared at the end to prove the suite
# never touched it.
real_cache_listing() {
  local d
  for d in manifests blobs extracted bundles; do
    [[ -d "$REAL_HOME/.nanosandbox/$d" ]] && find "$REAL_HOME/.nanosandbox/$d" -maxdepth 3 2>/dev/null
  done | sort
}
REAL_BEFORE="$(real_cache_listing)"

# Preflight: a read-only `images` creates the cache layout; it must appear in
# the scratch home before any prune runs, or the prune tests are skipped.
$NANOSB images >/dev/null 2>&1 || true
CACHE_IN_SCRATCH=0
[[ -d "$NANOSB_HOME/manifests" ]] && CACHE_IN_SCRATCH=1
SKIP_REASON="the image cache did not appear under the scratch NANOSB_HOME; refusing to prune"

# ═══════════════════════════════════════════════════════════════════
# 1. cache help
# ═══════════════════════════════════════════════════════════════════

begin_test "nanosb cache --help lists prune subcommand"
output=$(assert_success "$NANOSB cache --help") && \
  assert_contains "$output" "prune" && \
  pass_test || true

begin_test "nanosb cache prune --help shows --all flag"
output=$(assert_success "$NANOSB cache prune --help") && \
  assert_contains "$output" "--all" && \
  pass_test || true

begin_test "image cache resolves under the scratch NANOSB_HOME"
if [[ $CACHE_IN_SCRATCH -eq 1 ]]; then
  pass_test
else
  fail_test "$SKIP_REASON"
fi

# ═══════════════════════════════════════════════════════════════════
# 2. cache prune (default — prune unused)
# ═══════════════════════════════════════════════════════════════════

begin_test "nanosb cache prune runs successfully"
if [[ $CACHE_IN_SCRATCH -eq 1 ]]; then
  require_scratch_home
  output=$(assert_success "$NANOSB cache prune") && \
    pass_test || true
else
  skip_test "$SKIP_REASON"
fi

begin_test "nanosb cache prune produces output"
if [[ $CACHE_IN_SCRATCH -eq 1 ]]; then
  require_scratch_home
  output=$($NANOSB cache prune 2>&1)
  assert_not_empty "$output" && \
    pass_test || true
else
  skip_test "$SKIP_REASON"
fi

# ═══════════════════════════════════════════════════════════════════
# 3. cache prune --all (removes everything)
#    (Docs: commands.md — "--all removes everything")
# ═══════════════════════════════════════════════════════════════════

begin_test "nanosb cache prune --all removes the scratch cache content"
if [[ $CACHE_IN_SCRATCH -eq 1 ]]; then
  require_scratch_home
  mkdir -p "$NANOSB_HOME/manifests/sentinel.example" "$NANOSB_HOME/blobs/sha256"
  printf '{}' > "$NANOSB_HOME/manifests/sentinel.example/latest.json"
  printf 'x' > "$NANOSB_HOME/blobs/sha256/deadbeef"
  if output=$(assert_success "$NANOSB cache prune --all"); then
    if [[ -e "$NANOSB_HOME/manifests/sentinel.example/latest.json" ]]; then
      fail_test "sentinel manifest survived prune --all"
    elif [[ -e "$NANOSB_HOME/blobs/sha256/deadbeef" ]]; then
      fail_test "sentinel blob survived prune --all"
    else
      pass_test
    fi
  fi
else
  skip_test "$SKIP_REASON"
fi

begin_test "the real ~/.nanosandbox cache is untouched"
if [[ "$(real_cache_listing)" == "$REAL_BEFORE" ]]; then
  pass_test
else
  fail_test "the real cache under $REAL_HOME/.nanosandbox changed during the suite"
fi

print_summary
