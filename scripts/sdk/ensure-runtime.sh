#!/usr/bin/env bash
#
# ensure-runtime.sh — provision the nanosandbox runtime.
#
# Ensures the slim runtime (nanosb-runtime helper + libkrunfw + gvproxy +
# exec-agent) is present under $NANOSB_HOME, downloading + verifying it from the
# release if necessary. Idempotent: exits 0 silently when the runtime already
# exists. Invoked by each SDK's ManagedRuntime when the helper is not found.
#
# Config (env):
#   NANOSB_HOME              install root (default ~/.nanosandbox)
#   NANOSB_VERSION           runtime version to install (required to download)
#   NANOSB_RUNTIME_URL       release base URL (default the GitHub release)
#   NANOSB_RUNTIME_SHA256    expected sha256 of the bundle (default: the checksum
#                            published beside it, <bundle>.sha256)
#   NANOSB_OFFLINE=1         never download (fail if missing)
#   NANOSB_VERIFY_COSIGN=1   verify the cosign signature when available
set -euo pipefail

home="${NANOSB_HOME:-$HOME/.nanosandbox}"
bin="$home/bin/nanosb-runtime"

# Already installed → done.
[ -x "$bin" ] && exit 0

ver="${NANOSB_VERSION:-}"
if [ -z "$ver" ]; then
  echo "ensure-runtime: runtime missing at $bin and NANOSB_VERSION is not set" >&2
  exit 1
fi
if [ "${NANOSB_OFFLINE:-0}" = "1" ]; then
  echo "ensure-runtime: runtime missing and NANOSB_OFFLINE=1" >&2
  exit 1
fi

os="$(uname -s)"
arch="$(uname -m)"
case "$os" in Darwin) os=darwin ;; Linux) os=linux ;; *) echo "ensure-runtime: unsupported OS $os" >&2; exit 1 ;; esac
case "$arch" in arm64 | aarch64) arch=arm64 ;; x86_64 | amd64) arch=x86_64 ;; *) echo "ensure-runtime: unsupported arch $arch" >&2; exit 1 ;; esac

base="${NANOSB_RUNTIME_URL:-https://github.com/nanosandboxai/nanosandbox/releases/download}"
asset="nanosandbox-runtime-${os}-${arch}.tar.gz"
url="$base/v${ver}/${asset}"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The bundle is installed only if it has the expected sha256: the caller's, else
# the one published beside it.
want="${NANOSB_RUNTIME_SHA256:-}"
if [ -z "$want" ]; then
  curl -fsSL -o "$tmp/$asset.sha256" "$url.sha256" || {
    echo "ensure-runtime: cannot get the runtime's checksum $url.sha256; without it, set NANOSB_RUNTIME_SHA256 to the sha256 of $asset" >&2
    exit 1
  }
  want="$(awk 'NR == 1 { print $1 }' "$tmp/$asset.sha256")"
fi
want="$(printf '%s' "$want" | tr -d '[:space:]' | tr 'A-F' 'a-f')"
case "$want" in *[!0-9a-f]*) want="" ;; esac
[ "${#want}" -eq 64 ] || {
  echo "ensure-runtime: no sha256 in NANOSB_RUNTIME_SHA256 or $url.sha256; set NANOSB_RUNTIME_SHA256 to the sha256 of $asset" >&2
  exit 1
}

echo "ensure-runtime: downloading $url" >&2
curl -fsSL -o "$tmp/$asset" "$url"

if command -v sha256sum >/dev/null 2>&1; then
  got="$(sha256sum "$tmp/$asset" | awk '{print $1}')"
else
  got="$(shasum -a 256 "$tmp/$asset" | awk '{print $1}')"
fi
[ "$got" = "$want" ] || { echo "ensure-runtime: sha256 mismatch for $url (expected $want, got $got)" >&2; exit 1; }

if [ "${NANOSB_VERIFY_COSIGN:-0}" = "1" ] && command -v cosign >/dev/null 2>&1; then
  if curl -fsSL -o "$tmp/$asset.sig" "$url.sig" 2>/dev/null; then
    cosign verify-blob \
      --signature "$tmp/$asset.sig" \
      --certificate-identity-regexp 'https://github.com/nanosandboxai/.*' \
      --certificate-oidc-issuer https://token.actions.githubusercontent.com \
      "$tmp/$asset" >&2
  fi
fi

# Unpacked beside its place and renamed into it, the helper last: a full disk or a
# kill in the middle leaves no half of a runtime that the next call takes for
# installed.
mkdir -p "$home"
find "$home" -maxdepth 1 -name '.ensure-runtime.??????' -mmin +60 -exec rm -rf {} + 2>/dev/null || true
stage="$(mktemp -d "$home/.ensure-runtime.XXXXXX")"
trap 'rm -rf "$tmp" "$stage"' EXIT
tar xzf "$tmp/$asset" -C "$stage"
[ -f "$stage/bin/nanosb-runtime" ] || { echo "ensure-runtime: install failed (no bin/nanosb-runtime in $asset)" >&2; exit 1; }
chmod +x "$stage/bin/nanosb-runtime"
[ -f "$stage/bin/gvproxy" ] && chmod +x "$stage/bin/gvproxy" || true
[ -f "$stage/guest-bin/exec-agent" ] && chmod +x "$stage/guest-bin/exec-agent" || true

if [ "$os" = darwin ] && command -v codesign >/dev/null 2>&1; then
  # Re-sign ad-hoc. macOS requires the com.apple.security.hypervisor entitlement
  # for Hypervisor.framework; pass it when the bundle (or repo) ships a plist so
  # the re-sign does not strip it.
  ent="$stage/entitlements.plist"
  [ -f "$ent" ] || ent="$(cd "$(dirname "$0")/.." && pwd)/../entitlements.plist"
  if [ -f "$ent" ]; then
    codesign --force --sign - --entitlements "$ent" "$stage/bin/nanosb-runtime" 2>/dev/null || true
  else
    codesign --force --sign - "$stage/bin/nanosb-runtime" 2>/dev/null || true
  fi
fi

# One call at a time puts its files in place; one that comes after another has done
# so leaves them, as the helper may run by then. The lock is a folder that every
# system has: a call puts a file with a name of its own into it, and has the lock
# if no other one is there then. It is held for a moment only: a file whose process
# is gone, or that is minutes old, is left from a call that was killed, and removed.
# That can never hit the file of another call, whoever has the lock by then.
# Two can still install at once when the one with the lock looks gone and is not: its
# computer slept, it is another user's, it runs on another computer that shares this
# folder, or a file server's clock is minutes off. Both then put their files in place,
# each by a rename, and the helper last: the same files if both are of one version,
# else a mix of two.
lock="$home/.ensure-runtime.lock"
mine="$lock/$$.${stage##*.}"
holder=""
held_by_another() {
  local file
  for file in "$lock"/*; do
    if [ "$file" = "$mine" ] || [ ! -e "$file" ]; then continue; fi
    holder="${file##*/}"
    holder="${holder%%.*}"
    if kill -0 "$holder" 2>/dev/null && [ -z "$(find "$file" -mmin +1 2>/dev/null)" ]; then return 0; fi
    rm -f "$file"
  done
  return 1
}
trap 'rm -rf "$tmp" "$stage"; rm -f "$mine"; rmdir "$lock" 2>/dev/null || true' EXIT
tries=0
while :; do
  # The one that is waited for has done it.
  [ -x "$bin" ] && exit 0
  if ! held_by_another; then
    if mkdir -p "$lock" 2>/dev/null && { : > "$mine"; } 2>/dev/null && ! held_by_another; then break; fi
    rm -f "$mine"
  fi
  tries=$((tries + 1))
  if [ "$tries" -gt 900 ]; then
    echo "ensure-runtime: cannot take the lock $lock (process ${holder:-unknown})" >&2
    exit 1
  fi
  # Not in step with another call that gave way at the same time.
  sleep "0.$((RANDOM % 20 + 10))"
done
[ -x "$bin" ] && exit 0

mkdir -p "$home/bin" "$home/libs" "$home/guest-bin"
# A stale firmware marker (Docker netfilter, eBPF sensor) would keep a capability
# advertised for firmware without the overlay; the bundle carries the ones that
# apply. The replaced audit overlay's marker enables nothing: removed too.
stale=""
for marker in docker-netfilter activity-ebpf activity-audit; do
  [ -f "$stage/libs/libkrunfw.$marker" ] || stale="$stale $marker"
done
(cd "$stage" && find . ! -type d ! -path ./bin/nanosb-runtime) | while IFS= read -r file; do
  mkdir -p "$home/$(dirname "$file")"
  mv -f "$stage/$file" "$home/$file"
done
for marker in $stale; do rm -f "$home/libs/libkrunfw.$marker"; done
mv -f "$stage/bin/nanosb-runtime" "$bin"

[ -x "$bin" ] || { echo "ensure-runtime: install failed ($bin not executable)" >&2; exit 1; }
echo "ensure-runtime: installed $ver into $home" >&2
exit 0
