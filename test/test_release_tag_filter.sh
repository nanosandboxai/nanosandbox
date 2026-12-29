#!/usr/bin/env bash
# "latest" is always a product release: every installer takes only tags that are
# `v` and a digit. This repository also has releases that are no product, such as
# `sdk-v*`, `windows-deps-v*` and `desktop-stable`.
# No network: a stub `curl` answers for GitHub.
set -uo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
WORK="$(mktemp -d)"
trap 'rm -r "${WORK:?}"' EXIT
mkdir -p "$WORK/bin" "$WORK/home"
export URL_LOG="$WORK/urls.log"

cat > "$WORK/bin/curl" <<'EOF'
#!/bin/bash
url=""
for a in "$@"; do case "$a" in http*) url="$a" ;; esac; done
echo "$url" >> "$URL_LOG"
case "$url" in
  */releases/latest) printf '{\n  "tag_name": "%s",\n}\n' "$LATEST" ;;
  */releases|*/releases\?*)
    for t in windows-deps-v1 desktop-stable sdk-v9.9.9 v0.7.1 v0.7.0; do printf '  "tag_name": "%s",\n' "$t"; done ;;
  *) exit 22 ;;
esac
EOF
chmod +x "$WORK/bin/curl"
export PATH="$WORK/bin:$PATH"

fail=0
check() {  # <name> <got> <expected>
  if [ "$2" = "$3" ]; then echo "PASS: $1"; else echo "FAIL: $1: got '$2', expected '$3'"; fail=1; fi
}

resolved() {  # <script> <function>: what the script's own function prints
  local code
  code="$(sed -n "/^$2() {/,/^}/p" "$ROOT/$1")"
  [ -n "$code" ] || { echo "no $2 in $1"; return; }
  RELEASE_REPO=nanosandboxai/nanosandbox bash -c "$code"$'\n'"$2"
}

deps_tag() {  # the release that install-deps/install.sh downloads from
  : > "$URL_LOG"
  HOME="$WORK/home" NANOSB_HOME="$WORK/home/.nanosandbox" bash "$ROOT/install-deps/install.sh" >/dev/null 2>&1
  sed -nE 's|.*/releases/download/([^/]+)/.*|\1|p' "$URL_LOG" | head -n 1
}

for LATEST in windows-deps-v1 desktop-stable sdk-v9.9.9 v0.7.1; do
  export LATEST
  check "install.sh, latest is $LATEST" "$(resolved scripts/install.sh resolve_latest_tag)" v0.7.1
  check "install-desktop.sh, latest is $LATEST" "$(resolved scripts/desktop/install-desktop.sh resolve_latest_tag)" v0.7.1
  check "install-deps, latest is $LATEST" "$(deps_tag)" v0.7.1
done
check "uninstall.sh" "$(resolved scripts/uninstall.sh resolve_deps_version)" v0.7.1

exit "$fail"
