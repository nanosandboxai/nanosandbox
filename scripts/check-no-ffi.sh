#!/usr/bin/env bash
# Fail if libkrun-sys is reachable from any given crate with default features
# off. Usage: scripts/check-no-ffi.sh [crate...]   (default: sandbox)
set -euo pipefail

crates=("$@")
[ ${#crates[@]} -eq 0 ] && crates=(sandbox)

fail=0
for crate in "${crates[@]}"; do
  # The package must resolve at all (catches typos / nonexistent crates).
  if ! out="$(cargo tree -p "$crate" --no-default-features -e normal 2>&1)"; then
    echo "ERROR: cannot resolve crate '$crate':" >&2
    echo "$out" >&2
    fail=1
    continue
  fi
  if out="$(cargo tree -p "$crate" --no-default-features -e normal -i libkrun-sys 2>&1)"; then
    echo "ERROR: '$crate' (--no-default-features) still depends on libkrun-sys:" >&2
    echo "$out" >&2
    fail=1
  elif grep -q "did not match any packages" <<<"$out"; then
    echo "ok: '$crate' is libkrun-sys-free"
  else
    echo "ERROR: unexpected cargo tree failure for '$crate':" >&2
    echo "$out" >&2
    fail=1
  fi
done
exit "$fail"
