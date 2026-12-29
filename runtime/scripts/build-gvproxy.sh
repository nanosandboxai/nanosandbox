#!/usr/bin/env bash
# Builds gvproxy from runtime/deps/gvproxy with the patches in
# runtime/scripts/patches/gvproxy, which let it limit where a sandbox's traffic may
# go (docs/network-scope.md). The submodule itself stays as it is.
#
# Usage: build-gvproxy.sh <output file>
# GOOS, GOARCH and CGO_ENABLED are passed on to go.
set -euo pipefail

out="${1:?usage: build-gvproxy.sh <output file>}"
runtime="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
source="$runtime/deps/gvproxy"
[ -f "$source/go.mod" ] || { echo "error: $source is empty; run: git submodule update --init runtime/deps/gvproxy" >&2; exit 1; }

mkdir -p "$(dirname "$out")"
out="$(cd "$(dirname "$out")" && pwd)/$(basename "$out")"
build="$(mktemp -d)"
trap 'rm -r "${build:?}"' EXIT

git -C "$source" archive HEAD | tar -x -C "$build"
cd "$build"
for patch in "$runtime"/scripts/patches/gvproxy/*.patch; do
  git apply --whitespace=nowarn "$patch"
done
GOWORK=off CGO_ENABLED="${CGO_ENABLED:-0}" go build -trimpath -buildvcs=false -ldflags="-s -w" -o "$out" ./cmd/gvproxy
echo "gvproxy built: $out"
