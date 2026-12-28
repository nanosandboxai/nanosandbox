#!/usr/bin/env bash
#
# set-version.sh — set every component's version from a single source of truth.
#
# The single source of truth is the VERSION file at the repo root. This script
# takes a semver argument, writes it to VERSION, and atomically rewrites the
# version in every component manifest that carries one:
#
#   - root Cargo.toml            [workspace.package] version
#   - Cargo.lock                 every workspace-member package entry
#   - sdk/python/pyproject.toml
#   - sdk/typescript/package.json
#   - sdk/java/pom.xml
#   - guest/crates/exec-agent/Cargo.toml, and its own Cargo.lock
#   - fuzz/Cargo.lock
#   - desktop/package.json, desktop/package-lock.json (root package entries)
#   - ui/package.json, ui/package-lock.json (@nanosandbox/ui, root entries),
#     and the linked `../ui` entry in desktop/package-lock.json
#   - desktop/src-tauri/tauri.conf.json
#
# desktop/src-tauri/Cargo.toml (nanosb-desktop) uses `version.workspace = true`.
#
# sdk/rust uses `version.workspace = true` (implicit) and is verified, never
# hardcoded. sdk/go has no manifest version; sdk/ruby, sdk/kotlin and sdk/dotnet
# manifests are synced by scripts/set-sdk-version.sh. All four are reported as
# skipped here.
#
# Idempotent: running it twice with the same version is a no-op. Fails loudly
# if a required file or version pattern is missing.
#
# Usage:
#   scripts/set-version.sh <semver>     e.g. scripts/set-version.sh 0.3.0

set -euo pipefail

REPO_ROOT="$(cd "$(dirname "$0")/.." && pwd)"

# --- validate the semver argument -------------------------------------------
if [ "$#" -ne 1 ]; then
  echo "error: usage: set-version.sh <semver>" >&2
  exit 1
fi
NEW_VERSION="$1"
if ! printf '%s' "$NEW_VERSION" | grep -Eq '^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.-]+)?(\+[0-9A-Za-z.-]+)?$'; then
  echo "error: '$NEW_VERSION' is not a valid semver (expected X.Y.Z or X.Y.Z-<prerelease>)" >&2
  exit 1
fi

# --- rewrite a file via awk to a temp file, then atomically move it ---------
# Fails loudly if the file is missing or the marker is absent. The verify
# program re-reads the file and fails if the new version is not present at the
# expected location (which also covers an unexpected version-line format).
rewrite() {
  local file="$1" marker="$2" awkprog="$3" verifyprog="$4"
  [ -f "$file" ] || { echo "error: $file not found" >&2; exit 1; }
  grep -Fq "$marker" "$file" || { echo "error: pattern '$marker' not found in $file" >&2; exit 1; }
  awk -v new="$NEW_VERSION" "$awkprog" "$file" > "$file.tmp"
  mv "$file.tmp" "$file"
  if ! awk -v new="$NEW_VERSION" "$verifyprog" "$file"; then
    echo "error: failed to set $NEW_VERSION in $file" >&2
    exit 1
  fi
  echo "  updated $file"
}

# --- 1. VERSION file (single source of truth) -------------------------------
printf '%s\n' "$NEW_VERSION" > "$REPO_ROOT/VERSION"
echo "  updated $REPO_ROOT/VERSION"

# --- 2. root Cargo.toml [workspace.package] version -------------------------
rewrite "$REPO_ROOT/Cargo.toml" '[workspace.package]' '
  /^\[workspace\.package\]/ { in_ws=1; print; next }
  in_ws && /^\[/ { in_ws=0 }
  in_ws && /^version = / { sub(/^version = ".*"/, "version = \"" new "\""); }
  { print }
' '
  /^\[workspace\.package\]/ { in_ws=1 }
  in_ws && /^version = / { if ($0 !~ "\"" new "\"") bad=1; found=1 }
  END { exit (bad || !found) }
'

# --- 3. Cargo.lock workspace-member entries ---------------------------------
# Every workspace member that carries the workspace version must move together,
# otherwise the lockfile is stale (the exact bug this tooling fixes).
export LOCK_MEMBERS='nanosb-cli nanosandbox-sdk nanosb-protocol nanosb-platform nanosb-client nanosb-host nanosb-commands nanosb-conformance nanosb-desktop nanosb-mcp-broker nanosb-ext4 nanosb-monitor nanosb-monitor-export sandbox gateway runtime runtime-config libkrun-sys'
rewrite "$REPO_ROOT/Cargo.lock" 'name = "nanosb-cli"' '
  BEGIN { n=split(ENVIRON["LOCK_MEMBERS"], a, " "); for (i=1;i<=n;i++) members[a[i]]=1 }
  /^name = "/ {
    name=$0; sub(/^name = "/, "", name); sub(/".*/, "", name)
    want = (name in members) ? 1 : 0
    print; next
  }
  want && /^version = / { sub(/^version = ".*"/, "version = \"" new "\""); want=0 }
  { print }
' '
  BEGIN { n=split(ENVIRON["LOCK_MEMBERS"], a, " "); for (i=1;i<=n;i++) members[a[i]]=1 }
  /^name = "/ {
    name=$0; sub(/^name = "/, "", name); sub(/".*/, "", name)
    want = (name in members) ? 1 : 0
    next
  }
  want && /^version = / { seen=1; if ($0 !~ "\"" new "\"") bad=1; want=0 }
  END { exit (bad || !seen) }
'

# --- 4. sdk/python/pyproject.toml -------------------------------------------
rewrite "$REPO_ROOT/sdk/python/pyproject.toml" '[project]' '
  /^\[project\]/ { in_proj=1; print; next }
  in_proj && /^\[/ { in_proj=0 }
  in_proj && /^version = / { sub(/^version = ".*"/, "version = \"" new "\""); }
  { print }
' '
  /^\[project\]/ { in_proj=1 }
  in_proj && /^version = / { if ($0 !~ "\"" new "\"") bad=1; found=1 }
  END { exit (bad || !found) }
'

# --- 5. sdk/typescript/package.json -----------------------------------------
rewrite "$REPO_ROOT/sdk/typescript/package.json" '"version":' '
  /"version":/ { sub(/"version": ".*"/, "\"version\": \"" new "\""); }
  { print }
' '
  /"version":/ { if ($0 !~ "\"" new "\"") bad=1; found=1 }
  END { exit (bad || !found) }
'

# --- 6. sdk/java/pom.xml ----------------------------------------------------
rewrite "$REPO_ROOT/sdk/java/pom.xml" '<artifactId>nanosandbox-sdk</artifactId>' '
  /<artifactId>nanosandbox-sdk<\/artifactId>/ { found=1; print; next }
  found && /<version>/ { sub(/<version>.*<\/version>/, "<version>" new "</version>"); found=0 }
  { print }
' '
  /<artifactId>nanosandbox-sdk<\/artifactId>/ { found=1 }
  found && /<version>/ { seen=1; if ($0 !~ new) bad=1; found=0 }
  END { exit (bad || !seen) }
'

# --- 7. guest/crates/exec-agent/Cargo.toml ----------------------------------
rewrite "$REPO_ROOT/guest/crates/exec-agent/Cargo.toml" '[package]' '
  /^\[package\]/ { in_pkg=1; print; next }
  in_pkg && /^\[/ { in_pkg=0 }
  in_pkg && /^version = / { sub(/^version = ".*"/, "version = \"" new "\""); }
  { print }
' '
  /^\[package\]/ { in_pkg=1 }
  in_pkg && /^version = / { if ($0 !~ "\"" new "\"") bad=1; found=1 }
  END { exit (bad || !found) }
'

# Its own lock file has the three of these crates that it is built from, and that of
# the fuzz targets three more. A build would write the new version there, and every
# checkout would be changed by it.
for entry in guest/crates/exec-agent:{exec-agent,nanosb-protocol,runtime-config} \
  fuzz:{nanosb-monitor,nanosb-protocol,runtime-config}; do
  name="${entry#*:}"
  rewrite "$REPO_ROOT/${entry%%:*}/Cargo.lock" "name = \"$name\"" "
    /^name = \"/ { want = (\$0 == \"name = \\\"$name\\\"\") }
    want && /^version = / { sub(/^version = \".*\"/, \"version = \\\"\" new \"\\\"\"); want=0 }
    { print }
  " "
    /^name = \"/ { want = (\$0 == \"name = \\\"$name\\\"\") }
    want && /^version = / { found=1; if (\$0 != \"version = \\\"\" new \"\\\"\") bad=1; want=0 }
    END { exit (bad || !found) }
  "
done

# --- 7b. desktop app + UI kit (package.json, package-lock.json, tauri.conf.json)
# Only the top-level `"version"` key (2-space indent) is the package's own
# version; nested `"version"` keys in the lockfiles belong to dependencies.
for f in "$REPO_ROOT/desktop/package.json" "$REPO_ROOT/desktop/src-tauri/tauri.conf.json" "$REPO_ROOT/ui/package.json"; do
  rewrite "$f" '  "version": ' '
    !done && /^  "version": "/ { sub(/"version": "[^"]*"/, "\"version\": \"" new "\""); done=1 }
    { print }
  ' '
    /^  "version": "/ { found=1; if ($0 !~ "\"" new "\"") bad=1; exit }
    END { exit (bad || !found) }
  '
done
# package-lock.json: the top-level version and the root package (`"": {`) entry.
for f in "$REPO_ROOT/desktop/package-lock.json" "$REPO_ROOT/ui/package-lock.json"; do
  rewrite "$f" '    "": {' '
    !top && /^  "version": "/ { sub(/"version": "[^"]*"/, "\"version\": \"" new "\""); top=1 }
    /^    "": \{/ { in_root=1 }
    in_root && /^    \}/ { in_root=0 }
    in_root && /^      "version": "/ { sub(/"version": "[^"]*"/, "\"version\": \"" new "\""); in_root=0 }
    { print }
  ' '
    /^  "version": "/ && !top { top=1; if ($0 !~ "\"" new "\"") bad=1 }
    /^    "": \{/ { in_root=1 }
    in_root && /^      "version": "/ { root=1; if ($0 !~ "\"" new "\"") bad=1; in_root=0 }
    END { exit (bad || !top || !root) }
  '
done

# desktop/package-lock.json also records the linked UI kit (`"../ui": {`,
# from the `file:../ui` dependency); its version is ui/package.json's.
rewrite "$REPO_ROOT/desktop/package-lock.json" '    "../ui": {' '
  /^    "\.\.\/ui": \{/ { in_ui=1 }
  in_ui && /^    \}/ { in_ui=0 }
  in_ui && /^      "version": "/ { sub(/"version": "[^"]*"/, "\"version\": \"" new "\""); in_ui=0 }
  { print }
' '
  /^    "\.\.\/ui": \{/ { in_ui=1 }
  in_ui && /^      "version": "/ { seen=1; if ($0 !~ "\"" new "\"") bad=1; in_ui=0 }
  END { exit (bad || !seen) }
'

# --- 9. intra-workspace path-dependency pins --------------------------------
# Member crates pin each other with `{ version = "X.Y.Z", path = ... }`; those
# pins must move with the workspace version or cargo refuses to resolve.
for f in "$REPO_ROOT/crates/client/Cargo.toml" "$REPO_ROOT/sdk/rust/Cargo.toml"; do
  [ -f "$f" ] || { echo "error: $f not found" >&2; exit 1; }
  grep -Eq 'version = "[0-9]+\.[0-9]+\.[0-9]+", path =' "$f" || {
    echo "error: no path-dependency version pin found in $f" >&2
    exit 1
  }
  sed -i.bak -E "s/version = \"[0-9]+\.[0-9]+\.[0-9]+\", path =/version = \"$NEW_VERSION\", path =/g" "$f"
  rm -f "$f.bak"
  grep -Fq "version = \"$NEW_VERSION\", path =" "$f" || {
    echo "error: failed to pin $f to $NEW_VERSION" >&2
    exit 1
  }
  echo "  updated $f"
done

# --- 8. sdk/rust — implicit via version.workspace = true --------------------
RUST_SDK="$REPO_ROOT/sdk/rust/Cargo.toml"
[ -f "$RUST_SDK" ] || { echo "error: $RUST_SDK not found" >&2; exit 1; }
if grep -q '^version\.workspace = true' "$RUST_SDK"; then
  echo "  $RUST_SDK uses version.workspace = true (implicit, unchanged)"
elif grep -q '^version = ' "$RUST_SDK"; then
  echo "error: $RUST_SDK hardcodes a version; must use version.workspace = true" >&2
  exit 1
else
  echo "error: $RUST_SDK has no version field" >&2
  exit 1
fi

# --- 9. SDKs handled by set-sdk-version.sh (reported, not rewritten) --------
# sdk/go: no manifest version (go.mod); pinned via the sdkVersion constant.
# sdk/ruby, sdk/kotlin, sdk/dotnet: manifests are synced by set-sdk-version.sh.
for sdk in go ruby kotlin dotnet; do
  echo "  sdk/$sdk: handled by set-sdk-version.sh (skipped)"
done

echo "==> all components aligned to $NEW_VERSION"