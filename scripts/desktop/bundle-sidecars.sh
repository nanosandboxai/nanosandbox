#!/usr/bin/env bash
#
# bundle-sidecars.sh — stage the nanosandbox runtime into the desktop app bundle.
#
# Takes the SDK runtime bundle (scripts/sdk/build-runtime-bundle.sh output, or
# any directory with the same layout such as an installed $NANOSB_HOME):
#
#   bin/nanosb-runtime     -> desktop/src-tauri/binaries/nanosb-runtime-<triple>  (Tauri externalBin)
#   bin/gvproxy            -> desktop/src-tauri/binaries/gvproxy-<triple>         (Tauri externalBin)
#   libs/libkrunfw.<N>.*   -> desktop/src-tauri/runtime/libs/                     (resource)
#   libs/libkrunfw.docker-netfilter -> desktop/src-tauri/runtime/libs/            (resource, when present)
#   libs/libkrunfw.activity-ebpf    -> desktop/src-tauri/runtime/libs/            (resource, when present)
#   guest-bin/exec-agent   -> desktop/src-tauri/runtime/guest-bin/exec-agent      (resource)
#   entitlements.plist     -> desktop/src-tauri/runtime/entitlements.plist        (resource)
#
# `tauri build --config src-tauri/tauri.bundle.conf.json` then places the
# sidecars next to the app executable (where runtime_mgr::bundled_runtime_path
# looks) and the resources under <resource dir>/runtime/. At launch
# bundled::install copies them, with the sidecars, into the app's own
# version folder $NANOSB_HOME/desktop/runtime/<version>/ (never into the
# CLI's $NANOSB_HOME/bin, libs or guest-bin).
#
# Only the versioned firmware (libkrunfw.5.dylib / libkrunfw.so.5) is copied,
# never an unversioned alias, so the installer does not carry it twice, plus
# the libkrunfw.docker-netfilter marker when the source has it (the runtime
# offers Docker bridge networking only with it next to the firmware) and the
# libkrunfw.activity-ebpf marker (without it no sandbox starts with the `proc`
# monitoring layer, which is on by default). The source is only read, never
# modified.
#
# macOS signing (the copies, never the source), with the app's entitlements
# (desktop/src-tauri/entitlements.plist: hypervisor + disable-library-validation):
#   identity "-" (default)  ad-hoc
#   any other identity     hardened runtime + secure timestamp (the project's
#                          self-signed certificate, or a Developer ID)
# Set it with --sign or APPLE_SIGNING_IDENTITY. Tauri re-signs the sidecars
# with the same entitlements when it signs the .app; libkrunfw sits in
# Resources, which Tauri does not sign, so it must be signed here for
# notarization.
#
# Windows (target *-pc-windows-msvc; run from Git Bash) takes the Windows
# runtime bundle instead (scripts/sdk/build-runtime-bundle.ps1 output
# nanosandbox-runtime-windows-amd64.zip, or a $NANOSB_HOME-like dir such as an
# installed %USERPROFILE%\.nanosandbox), whose files all sit in bin\ because
# the helper loads krun.dll / libkrunfw.dll from its own directory:
#
#   bin/nanosb-runtime.exe -> desktop/src-tauri/binaries/nanosb-runtime-<triple>.exe (Tauri externalBin)
#   bin/gvproxy.exe        -> desktop/src-tauri/binaries/gvproxy-<triple>.exe        (Tauri externalBin)
#   bin/krun.dll, bin/libkrunfw.dll, bin/krun-init, bin/exec-agent,
#   bin/libkrunfw.docker-netfilter (when present)
#                          -> desktop/src-tauri/runtime/bin/                          (resource)
#
# The installer puts the sidecars next to nanosb-desktop.exe and the rest under
# <install dir>\runtime\bin\; the app installs all of them together into
# its version folder's bin\ ($NANOSB_HOME\desktop\runtime\<version>\bin) and
# runs the helper from there, never the sidecar copy (it has no DLLs beside
# it). No signing on Windows (the installer is
# unsigned for now).
#
# Usage:
#   scripts/desktop/bundle-sidecars.sh <runtime-bundle.tar.gz | runtime-bundle.zip | dir> [--target TRIPLE] [--sign IDENTITY]
#   scripts/desktop/bundle-sidecars.sh --clean
set -euo pipefail

repo_root="$(cd "$(dirname "$0")/../.." && pwd)"
tauri_dir="$repo_root/desktop/src-tauri"
bin_out="$tauri_dir/binaries"
res_out="$tauri_dir/runtime"

if [ "${1:-}" = "--clean" ]; then
  rm -rf "$bin_out" "$res_out"
  echo "==> removed $bin_out and $res_out"
  exit 0
fi

src="${1:-}"
[ -n "$src" ] || { echo "usage: $0 <runtime-bundle.tar.gz | dir> [--target TRIPLE] [--sign IDENTITY]" >&2; exit 1; }
shift

target=""
identity="${APPLE_SIGNING_IDENTITY:--}"
while [ "$#" -gt 0 ]; do
  case "$1" in
    --target) target="${2:?--target requires a TRIPLE}"; shift 2 ;;
    --sign) identity="${2:?--sign requires an IDENTITY}"; shift 2 ;;
    *) echo "unknown argument: $1" >&2; exit 1 ;;
  esac
done

if [ -z "$target" ]; then
  target="$(rustc -vV | sed -n 's/^host: //p' | tr -d '\r')"
fi
[ -n "$target" ] || { echo "bundle-sidecars: cannot determine the target triple (pass --target)" >&2; exit 1; }

# ─── Source: tarball, zip or directory ───────────────────────────────────────
staging=""
cleanup() { if [ -n "$staging" ]; then rm -rf "$staging"; fi; }
trap cleanup EXIT
if [ -f "$src" ]; then
  staging="$(mktemp -d "${TMPDIR:-/tmp}/nanosb-ci-bundle.XXXXXX")"
  case "$src" in
    *.zip)
      # Windows first: Windows PowerShell's Compress-Archive (build-runtime-bundle.ps1)
      # writes backslash separators, on which unzip exits 1.
      if command -v powershell.exe >/dev/null 2>&1 && command -v cygpath >/dev/null 2>&1; then
        powershell.exe -NoProfile -NonInteractive -Command \
          "\$ErrorActionPreference = 'Stop'; Expand-Archive -LiteralPath '$(cygpath -w "$src")' -DestinationPath '$(cygpath -w "$staging")'"
      elif command -v unzip >/dev/null 2>&1; then
        unzip -q "$src" -d "$staging"
      else
        python3 -m zipfile -e "$src" "$staging"
      fi
      ;;
    *) tar xzf "$src" -C "$staging" ;;
  esac
  root="$staging"
elif [ -d "$src" ]; then
  root="$(cd "$src" && pwd)"
else
  echo "bundle-sidecars: $src is neither a runtime bundle (.tar.gz / .zip) nor a directory" >&2
  exit 1
fi

# ─── Windows: everything from bin\ (no signing) ──────────────────────────────
case "$target" in
  *-pc-windows-msvc)
    win_bin="$root/bin"
    missing=0
    # Plain -f, not -x: Git Bash does not mark the ELF exec-agent or krun-init executable.
    for f in nanosb-runtime.exe gvproxy.exe krun.dll libkrunfw.dll krun-init exec-agent; do
      [ -f "$win_bin/$f" ] || { echo "bundle-sidecars: missing $win_bin/$f" >&2; missing=1; }
    done
    [ "$missing" -eq 0 ] || exit 1

    rm -rf "$bin_out" "$res_out"
    mkdir -p "$bin_out" "$res_out/bin"
    cp "$win_bin/nanosb-runtime.exe" "$bin_out/nanosb-runtime-$target.exe"
    cp "$win_bin/gvproxy.exe" "$bin_out/gvproxy-$target.exe"
    for f in krun.dll libkrunfw.dll krun-init exec-agent libkrunfw.docker-netfilter; do
      if [ -f "$win_bin/$f" ]; then cp "$win_bin/$f" "$res_out/bin/$f"; fi
    done

    echo "==> staged runtime for $target from $src"
    ls -l "$bin_out" "$res_out/bin"
    exit 0
    ;;
esac

helper="$root/bin/nanosb-runtime"
gvproxy="$root/bin/gvproxy"
exec_agent="$root/guest-bin/exec-agent"
entitlements="$root/entitlements.plist"
[ -f "$entitlements" ] || entitlements="$repo_root/entitlements.plist"

# Only the versioned soname the runtime loads (libkrunfw.5.dylib /
# libkrunfw.so.5), and only real files: an unversioned alias would ship the
# ~22 MB firmware twice.
libs=()
for f in "$root"/libs/libkrunfw.[0-9]*.dylib "$root"/libs/libkrunfw.so.[0-9]*; do
  [ -f "$f" ] && [ ! -L "$f" ] || continue
  case "$(basename "$f")" in *.bak*) continue ;; esac
  libs+=("$f")
done

# The firmware's markers (runtime::firmware NETFILTER_MARKER, EBPF_MARKER), if any.
markers=()
for f in "$root/libs/libkrunfw.docker-netfilter" "$root/libs/libkrunfw.activity-ebpf"; do
  if [ -f "$f" ]; then markers+=("$f"); fi
done

missing=0
for f in "$helper" "$gvproxy" "$exec_agent"; do
  [ -x "$f" ] || { echo "bundle-sidecars: missing executable $f" >&2; missing=1; }
done
[ "${#libs[@]}" -gt 0 ] || { echo "bundle-sidecars: no libkrunfw under $root/libs/" >&2; missing=1; }
[ -f "$entitlements" ] || { echo "bundle-sidecars: missing entitlements.plist" >&2; missing=1; }
[ "$missing" -eq 0 ] || exit 1

# ─── Stage ───────────────────────────────────────────────────────────────────
rm -rf "$bin_out" "$res_out"
mkdir -p "$bin_out" "$res_out/libs" "$res_out/guest-bin"
cp "$helper" "$bin_out/nanosb-runtime-$target"
cp "$gvproxy" "$bin_out/gvproxy-$target"
cp "${libs[@]}" "$res_out/libs/"
[ "${#markers[@]}" -eq 0 ] || cp "${markers[@]}" "$res_out/libs/"
cp "$exec_agent" "$res_out/guest-bin/exec-agent"
cp "$entitlements" "$res_out/entitlements.plist"
chmod +x "$bin_out/nanosb-runtime-$target" "$bin_out/gvproxy-$target" "$res_out/guest-bin/exec-agent"

# ─── Sign (macOS) ────────────────────────────────────────────────────────────
case "$target" in
  *-apple-darwin)
    if ! command -v codesign >/dev/null 2>&1; then
      echo "bundle-sidecars: codesign not found; cannot sign a macOS bundle" >&2
      exit 1
    fi
    opts=(--force --sign "$identity")
    if [ "$identity" = "-" ]; then
      echo "==> ad-hoc signing sidecars with the hypervisor entitlement (no Developer ID identity)"
    else
      echo "==> signing sidecars with identity $identity (hardened runtime)"
      opts+=(--options runtime --timestamp)
    fi
    for exe in "$bin_out/nanosb-runtime-$target" "$bin_out/gvproxy-$target"; do
      codesign "${opts[@]}" --entitlements "$tauri_dir/entitlements.plist" "$exe"
      codesign --verify --strict "$exe"
    done
    for lib in "${libs[@]}"; do
      lib="$res_out/libs/$(basename "$lib")"
      codesign "${opts[@]}" "$lib"
      codesign --verify --strict "$lib"
    done
    ;;
esac

echo "==> staged runtime for $target from $src"
ls -l "$bin_out" "$res_out" "$res_out/libs" "$res_out/guest-bin"
