#!/usr/bin/env bash
# windows/scripts/vm/_common.sh `resolve_base`: the commit sync-to-vm.sh makes
# the VM check out before it applies the local commits as patches. No VM.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -r "${WORK:?}"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@localhost GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@localhost
. "$ROOT/windows/scripts/vm/_common.sh"

fail=0
check() { if [ "$2" = "$3" ]; then echo "PASS: $1"; else echo "FAIL: $1: got '$2', expected '$3'"; fail=1; fi; }
commit() { git -C "$clone" commit -q --allow-empty -m "$1"; }

git init -q --bare -b main "$WORK/origin.git"
clone="$WORK/clone"
git clone -q "$WORK/origin.git" "$clone" 2>/dev/null
git -C "$clone" checkout -q -B main
commit base
git -C "$clone" push -q origin main

git -C "$clone" checkout -q -b pushed
commit one
git -C "$clone" merge -q --no-ff -m merge main 2>/dev/null
git -C "$clone" push -q origin pushed
check "a pushed HEAD is its own base" "$(resolve_base "$clone")" "$(git -C "$clone" rev-parse HEAD)"

pushed="$(git -C "$clone" rev-parse HEAD)"
commit two
check "local commits on a pushed branch: its last pushed commit" "$(resolve_base "$clone")" "$pushed"

git -C "$clone" checkout -q -b local main
commit three
check "local commits: the commit of main they are on" "$(resolve_base "$clone")" "$(git -C "$clone" rev-parse main)"

git -C "$clone" checkout -q -b side main
commit four
git -C "$clone" checkout -q local
git -C "$clone" merge -q --no-ff -m merge side
out="$(resolve_base "$clone" 2>"$WORK/err")"
check "a local merge is refused" "$?:$out" "1:"
check "and says what to do" "$(grep -c 'push the branch' "$WORK/err")" 1
exit "$fail"
