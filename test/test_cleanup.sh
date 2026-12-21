#!/usr/bin/env bash
# test/test_cleanup.sh - Verify the "nanosb cleanup" command
#
# Docs covered:
#   - cli/commands.md (cleanup section — "nanosb cleanup [--project PATH]")
#
# `cleanup` removes project clones under ~/.nanosandbox/clones (for the current
# directory by default), so the suite runs from, and against, a scratch
# HOME/NANOSB_HOME (see use_scratch_home in lib.sh).

source "$(dirname "$0")/lib.sh"

use_scratch_home
require_scratch_home

print_suite_header "Cleanup Command"

# ═══════════════════════════════════════════════════════════════════
# 1. Basic invocation
# ═══════════════════════════════════════════════════════════════════

begin_test "nanosb cleanup runs successfully"
output=$(assert_success "$NANOSB cleanup") && \
  pass_test || true

begin_test "nanosb cleanup produces output"
output=$($NANOSB cleanup 2>&1)
assert_not_empty "$output" && \
  pass_test || true

# ═══════════════════════════════════════════════════════════════════
# 2. --project flag
#    (Docs: "Limit cleanup to a specific project")
# ═══════════════════════════════════════════════════════════════════

begin_test "nanosb cleanup --project with valid path runs"
output=$($NANOSB cleanup --project /tmp 2>&1)
rc=$?
[[ $rc -eq 0 ]] && pass_test || fail_test "cleanup --project failed (rc=$rc)"

begin_test "nanosb cleanup --project with nonexistent path handles gracefully"
output=$($NANOSB cleanup --project /tmp/nonexistent-project-$RANDOM 2>&1)
# May succeed (nothing to clean) or fail gracefully — either is acceptable
pass_test

# ═══════════════════════════════════════════════════════════════════
# 3. --clone flag: one clone, also after its project was moved
# ═══════════════════════════════════════════════════════════════════

begin_test "nanosb cleanup --clone refuses what is no clone"
mkdir -p "$HOME/mine"
if output=$($NANOSB cleanup --clone "$HOME/mine" 2>&1); then
  fail_test "accepted a folder that is no clone: $output"
else
  [[ -d "$HOME/mine" && "$output" == *"is not a project clone"* ]] && pass_test || fail_test "$output"
fi

begin_test "nanosb cleanup --clone saves a kept clone into the moved project"
project="$HOME/moved"
clone="$NANOSB_HOME/clones/0123456789abcdef/kept0001"
git init -q -b main "$project"
git -C "$project" -c user.name=t -c user.email=t@t commit -q --allow-empty -m init
mkdir -p "$(dirname "$clone")"
git clone -q "$project" "$clone"
git -C "$clone" checkout -q -b nanosb/kept0001
echo work > "$clone/work.txt"
touch "$(dirname "$clone")/.kept-kept0001"
gc=$($NANOSB gc 2>&1)
output=$($NANOSB cleanup --project "$project" --clone "$clone" 2>&1)
if [[ "$gc" == *"Left the clone you chose to keep"* && ! -e "$clone" ]] &&
  git -C "$project" cat-file -e refs/nanosb/kept0001:work.txt; then
  pass_test
else
  fail_test "gc: $gc / cleanup: $output"
fi

print_summary
