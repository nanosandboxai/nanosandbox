#!/usr/bin/env bash
#
# test-set-version.sh — verify set-version.sh aligns every component.
#
# Copies the version-bearing manifests into a temp dir, runs set-version.sh
# 9.9.9 against that copy, and asserts every file now reads 9.9.9. Reports
# pass/fail and exits non-zero on any failure.

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

# --- build a minimal repo skeleton in $TMP ----------------------------------
mkdir -p "$TMP/scripts" \
         "$TMP/sdk/python" "$TMP/sdk/typescript" "$TMP/sdk/java" "$TMP/sdk/rust" \
         "$TMP/guest/crates/exec-agent" "$TMP/crates/client" \
         "$TMP/desktop/src-tauri" "$TMP/ui"

cp "$REPO_ROOT/scripts/set-version.sh" "$TMP/scripts/set-version.sh"
cp "$REPO_ROOT/Cargo.toml"              "$TMP/Cargo.toml"
cp "$REPO_ROOT/Cargo.lock"              "$TMP/Cargo.lock"
cp "$REPO_ROOT/sdk/python/pyproject.toml"          "$TMP/sdk/python/pyproject.toml"
cp "$REPO_ROOT/sdk/typescript/package.json"        "$TMP/sdk/typescript/package.json"
cp "$REPO_ROOT/sdk/java/pom.xml"                   "$TMP/sdk/java/pom.xml"
cp "$REPO_ROOT/sdk/rust/Cargo.toml"                "$TMP/sdk/rust/Cargo.toml"
cp "$REPO_ROOT/guest/crates/exec-agent/Cargo.toml" "$TMP/guest/crates/exec-agent/Cargo.toml"
cp "$REPO_ROOT/guest/crates/exec-agent/Cargo.lock" "$TMP/guest/crates/exec-agent/Cargo.lock"
mkdir -p "$TMP/fuzz"
cp "$REPO_ROOT/fuzz/Cargo.lock"                    "$TMP/fuzz/Cargo.lock"
cp "$REPO_ROOT/crates/client/Cargo.toml"          "$TMP/crates/client/Cargo.toml"
cp "$REPO_ROOT/desktop/package.json"               "$TMP/desktop/package.json"
cp "$REPO_ROOT/desktop/package-lock.json"          "$TMP/desktop/package-lock.json"
cp "$REPO_ROOT/desktop/src-tauri/tauri.conf.json"  "$TMP/desktop/src-tauri/tauri.conf.json"
cp "$REPO_ROOT/ui/package.json"                    "$TMP/ui/package.json"
cp "$REPO_ROOT/ui/package-lock.json"               "$TMP/ui/package-lock.json"

# --- run set-version.sh against the temp copy -------------------------------
"$TMP/scripts/set-version.sh" 9.9.9

# --- assert every file reads 9.9.9 ------------------------------------------
# Every workspace member that carries the workspace version (the root
# package plus each `members` manifest with `version.workspace = true`), read
# from the real tree so a new crate missing from the bump list fails here.
workspace_version_crates() {
  echo nanosb-cli
  local m
  for m in $(awk '/^members = \[/{f=1; next} f && /^\]/{exit} f' "$1/Cargo.toml" \
             | grep -o '"[^"]*"' | tr -d '"'); do
    if grep -q '^version\.workspace = true' "$1/$m/Cargo.toml"; then
      awk -F'"' '/^name = /{print $2; exit}' "$1/$m/Cargo.toml"
    fi
  done
}

# The version of `[[package]] name = "$2"` in the lockfile $1.
lock_version() {
  awk -v n="$2" '$0 == "name = \"" n "\"" {f=1; next} f && /^version = /{split($0, a, "\""); print a[2]; exit}' "$1"
}

fail=0
check() {
  local desc="$1"; shift
  if "$@"; then
    echo "PASS: $desc"
  else
    echo "FAIL: $desc"
    fail=1
  fi
}

check "VERSION is 9.9.9" \
  grep -qx '9.9.9' "$TMP/VERSION"

check "Cargo.toml [workspace.package] version is 9.9.9" \
  awk '/^\[workspace\.package\]/{inws=1} inws && /^version = /{found=1; exit !($0 ~ /"9.9.9"/)} END{exit !found}' "$TMP/Cargo.toml"

for crate in $(workspace_version_crates "$REPO_ROOT"); do
  check "Cargo.lock $crate is 9.9.9" \
    test "$(lock_version "$TMP/Cargo.lock" "$crate")" = "9.9.9"
done

check "sdk/python/pyproject.toml version is 9.9.9" \
  awk '/^\[project\]/{inp=1} inp && /^version = /{found=1; exit !($0 ~ /"9.9.9"/)} END{exit !found}' "$TMP/sdk/python/pyproject.toml"

check "sdk/typescript/package.json version is 9.9.9" \
  grep -q '"version": "9.9.9"' "$TMP/sdk/typescript/package.json"

check "sdk/java/pom.xml version is 9.9.9" \
  awk '/<artifactId>nanosandbox-sdk<\/artifactId>/{found=1; getline; exit !($0 ~ /<version>9.9.9<\/version>/)} END{exit !found}' "$TMP/sdk/java/pom.xml"

check "crates/client path-dependency pin is 9.9.9" \
  grep -q 'version = "9.9.9", path = "\.\./protocol"' "$TMP/crates/client/Cargo.toml"

check "sdk/rust path-dependency pin is 9.9.9" \
  grep -q 'version = "9.9.9", path = "\.\./\.\./crates/client"' "$TMP/sdk/rust/Cargo.toml"

check "guest/crates/exec-agent/Cargo.toml version is 9.9.9" \
  awk '/^\[package\]/{inp=1} inp && /^version = /{found=1; exit !($0 ~ /"9.9.9"/)} END{exit !found}' "$TMP/guest/crates/exec-agent/Cargo.toml"

# Every package of ours in these locks: those that come from no registry, but for
# the ones that carry no release version (0.0.0: ksensor-common, nanosb-fuzz).
for lock in guest/crates/exec-agent/Cargo.lock fuzz/Cargo.lock; do
  for name in $(awk 'BEGIN{RS=""} /name = / && !/\nsource = / && !/\nversion = "0.0.0"/' "$REPO_ROOT/$lock" \
                | awk -F'"' '/^name = /{print $2}'); do
    check "$lock $name is 9.9.9" test "$(lock_version "$TMP/$lock" "$name")" = 9.9.9
  done
done

check "sdk/rust/Cargo.toml still uses version.workspace = true" \
  grep -q '^version\.workspace = true' "$TMP/sdk/rust/Cargo.toml"

check "desktop/package.json version is 9.9.9" \
  grep -q '^  "version": "9.9.9"' "$TMP/desktop/package.json"

check "desktop/src-tauri/tauri.conf.json version is 9.9.9" \
  grep -q '^  "version": "9.9.9"' "$TMP/desktop/src-tauri/tauri.conf.json"

check "desktop/package-lock.json root + linked ../ui versions are 9.9.9 (deps untouched)" \
  awk '
    /^  "version": / && !t { t=1; top = ($0 ~ /"9.9.9"/) }
    /^    "": \{/ { inr=1 }
    inr && /^      "version": / { root = ($0 ~ /"9.9.9"/); inr=0 }
    /^    "\.\.\/ui": \{/ { inu=1 }
    inu && /^      "version": / { ui = ($0 ~ /"9.9.9"/); inu=0 }
    /"version": "9.9.9"/ { n++ }
    END { exit !(top && root && ui && n == 3) }
  ' "$TMP/desktop/package-lock.json"

check "ui/package.json version is 9.9.9" \
  grep -q '^  "version": "9.9.9"' "$TMP/ui/package.json"

check "ui/package-lock.json root versions are 9.9.9 (deps untouched)" \
  awk '
    /^  "version": / && !t { t=1; top = ($0 ~ /"9.9.9"/) }
    /^    "": \{/ { inr=1 }
    inr && /^      "version": / { root = ($0 ~ /"9.9.9"/); inr=0 }
    /"version": "9.9.9"/ { n++ }
    END { exit !(top && root && n == 2) }
  ' "$TMP/ui/package-lock.json"

# --- prerelease versions must be accepted (release candidates) --------------
"$TMP/scripts/set-version.sh" 9.9.9-rc1

check "prerelease VERSION is 9.9.9-rc1" \
  grep -qx '9.9.9-rc1' "$TMP/VERSION"

check "prerelease Cargo.toml version is 9.9.9-rc1" \
  awk '/^\[workspace\.package\]/{inws=1} inws && /^version = /{found=1; exit !($0 ~ /"9.9.9-rc1"/)} END{exit !found}' "$TMP/Cargo.toml"

if [ "$fail" -eq 0 ]; then
  echo "==> PASS: all set-version checks passed"
  exit 0
else
  echo "==> FAIL: one or more components not aligned" >&2
  exit 1
fi