#!/usr/bin/env bash
# Fail if a Windows backend crate depends on a workspace crate outside
# windows/crates/, or if Cargo.lock takes one from another place (a git or registry source).
# Usage: scripts/check-win-layering.sh [crate...]   (default: the three crates)
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd -P)"
cd "$root"
crates=("$@")
[ ${#crates[@]} -eq 0 ] && crates=(nanosb-win-vmm nanosb-win-net nanosb-win-setup)

fail=0
if grep -A2 '^name = "nanosb-win-' Cargo.lock | grep '^source = ' >&2; then
  echo "ERROR: Cargo.lock takes a nanosb-win-* crate from outside this repository; use windows/crates/" >&2
  fail=1
fi

for crate in "${crates[@]}"; do
  if ! tree="$(cargo tree -p "$crate" -e normal,build,dev --target x86_64-pc-windows-msvc --prefix none 2>&1)"; then
    echo "ERROR: cannot resolve crate '$crate':" >&2
    echo "$tree" >&2
    fail=1
    continue
  fi
  # A crate of the workspace is listed with its folder: `name v1.2.3 (/path)`.
  outside=()
  while IFS= read -r line; do
    dir="${line#*(}"; dir="${dir%%)*}"
    case "${dir//\\//}" in
      "$root"/windows/crates/*) ;;
      *) outside+=("${line%% *}") ;;
    esac
  done < <(grep -E '^[^ ]+ v[^ ]+ (\(proc-macro\) )?\((/|[A-Za-z]:)' <<<"$tree" | sed 's/ (proc-macro)//' | sort -u)
  if [ ${#outside[@]} -gt 0 ]; then
    echo "ERROR: '$crate' depends on workspace crates outside windows/crates/: ${outside[*]}" >&2
    fail=1
  else
    echo "ok: '$crate' depends on nothing outside windows/crates/"
  fi
done
exit "$fail"
