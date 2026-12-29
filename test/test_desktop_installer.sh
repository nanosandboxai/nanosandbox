#!/usr/bin/env bash
# test/test_desktop_installer.sh - Desktop app installer + uninstaller tests
#
# Drives scripts/desktop/install-desktop.sh and uninstall-desktop.sh against
# local fake assets in a temp HOME. No network, no real sudo.
#
#   Linux path (runs everywhere; on macOS the platform is forced with the
#   test-only NANOSB_DESKTOP_OS / NANOSB_DESKTOP_ARCH overrides):
#     AppImage + symlink + .desktop + icon, atomic re-install, checksum
#     mismatch / missing entry refused with the old install intact,
#     SKIP_VERIFY rules, download + latest-tag resolution (sdk-* skipped) via a
#     mock curl, the opt-in .deb path via mock sudo/apt-get, unsupported
#     platforms, uninstall (keeps $NANOSB_HOME; PURGE_DESKTOP_DATA=1 removes
#     only $NANOSB_HOME/desktop).
#   macOS path (only on Darwin): a tiny ad-hoc signed Nanosandbox.app in a
#     real .dmg (hdiutil), installed into a temp apps dir: quarantine removed,
#     signature verifies, re-install swaps, mismatch leaves the old app,
#     uninstall removes it.

# ok never fails, so `[ -z "$errs" ] && ok || fail` is safe; cleanup runs from the trap.
# shellcheck disable=SC2015,SC2329

set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INSTALLER="$ROOT/scripts/desktop/install-desktop.sh"
UNINSTALLER="$ROOT/scripts/desktop/uninstall-desktop.sh"

TESTS_RUN=0
TESTS_FAILED=0
CURRENT=""
begin() { CURRENT="$1"; TESTS_RUN=$((TESTS_RUN + 1)); printf '  RUN  %s\n' "$CURRENT"; }
ok()    { printf '  PASS %s\n' "$CURRENT"; }
fail()  { printf '  FAIL %s\n        %s\n' "$CURRENT" "$1"; TESTS_FAILED=$((TESTS_FAILED + 1)); }

GREEN='\033[0;32m'; RED='\033[0;31m'; BOLD='\033[1m'; RESET='\033[0m'

HOST_OS="$(uname -s)"
case "$HOST_OS" in
  Darwin) inode() { stat -f %i "$1"; } ;;
  *)      inode() { stat -c %i "$1"; } ;;
esac
sha() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | awk '{print $1}'
  else shasum -a 256 "$1" | awk '{print $1}'; fi
}

# A name that the clean-up of the Mac mini knows (scripts/ci/clean-runner.py):
# macOS ignores TMPDIR for a bare `mktemp -d`.
SANDBOX="$(mktemp -d "${TMPDIR:-/tmp}/nanosb-desktop.test.XXXXXX")"
cleanup() { [ -n "${SANDBOX:-}" ] && [ -d "$SANDBOX" ] && rm -rf "$SANDBOX"; }
trap cleanup EXIT

OUT="$SANDBOX/out.log"

# Run a script in a clean environment: temp HOME, no XDG_DATA_HOME, the given
# extra env. Output to $OUT; returns the script's exit code.
run_in() {  # <home> <script> [VAR=value ...]
  local home="$1" script="$2"; shift 2
  env -i PATH="${TEST_PATH:-$PATH}" HOME="$home" TMPDIR="$SANDBOX" \
    NANOSB_HOME="$home/.nanosandbox" "$@" bash "$script" > "$OUT" 2>&1
}

new_home() { local h; h="$(mktemp -d "$SANDBOX/home.XXXXXX")"; printf '%s\n' "$h"; }

# ── Fake Linux assets ────────────────────────────────────────────────────────
ASSETS="$SANDBOX/assets"
mkdir -p "$ASSETS"
APPIMAGE_NAME="nanosandbox-desktop-linux-amd64.AppImage"
DEB_NAME="nanosandbox-desktop-linux-amd64.deb"
ICON_NAME="nanosandbox-desktop-icon.png"
printf '#!/bin/sh\necho v1\n' > "$ASSETS/v1.AppImage"
printf '#!/bin/sh\necho v2\n' > "$ASSETS/v2.AppImage"
printf 'fake deb\n' > "$ASSETS/$DEB_NAME"
cp "$ROOT/desktop/src-tauri/icons/128x128@2x.png" "$ASSETS/$ICON_NAME"

checksums_for() {  # <appimage file> <out>
  {
    printf '%s  ./%s\n' "$(sha "$1")" "$APPIMAGE_NAME"
    printf '%s  ./%s\n' "$(sha "$ASSETS/$DEB_NAME")" "$DEB_NAME"
    printf '%s  ./%s\n' "$(sha "$ASSETS/$ICON_NAME")" "$ICON_NAME"
  } > "$2"
}
checksums_for "$ASSETS/v1.AppImage" "$ASSETS/sums-v1"
checksums_for "$ASSETS/v2.AppImage" "$ASSETS/sums-v2"
printf '%s  ./%s\n' "$(sha "$ASSETS/$ICON_NAME")" "$ICON_NAME" > "$ASSETS/sums-noentry"

LINUX=(NANOSB_DESKTOP_OS=linux NANOSB_DESKTOP_ARCH=x86_64)

install_linux() {  # <home> <appimage> <sums> [extra env...]
  local home="$1" asset="$2" sums="$3"; shift 3
  run_in "$home" "$INSTALLER" "${LINUX[@]}" NANOSB_DESKTOP_ASSET="$asset" \
    NANOSB_DESKTOP_CHECKSUMS="$sums" NANOSB_DESKTOP_ICON="$ASSETS/$ICON_NAME" "$@"
}

printf '\n%b━━━ Desktop installer: Linux path ━━━%b\n' "$BOLD" "$RESET"

H="$(new_home)"
DATA="$H/.local/share"
AI="$DATA/nanosandbox-desktop/Nanosandbox.AppImage"
LINK="$H/.local/bin/nanosandbox-desktop"
DESK="$DATA/applications/ai.nanosandbox.desktop.desktop"
ICON="$DATA/icons/hicolor/256x256/apps/ai.nanosandbox.desktop.png"

begin "fresh AppImage install lays out every file"
if install_linux "$H" "$ASSETS/v1.AppImage" "$ASSETS/sums-v1"; then
  errs=""
  [ -x "$AI" ] || errs="$errs AppImage-not-executable"
  cmp -s "$AI" "$ASSETS/v1.AppImage" || errs="$errs AppImage-content"
  [ "$(readlink "$LINK" 2>/dev/null)" = "$AI" ] || errs="$errs symlink"
  cmp -s "$ICON" "$ASSETS/$ICON_NAME" || errs="$errs icon"
  grep -qx 'Name=Nanosandbox' "$DESK" || errs="$errs desktop-name"
  grep -qx "Exec=$AI %U" "$DESK" || errs="$errs desktop-exec"
  grep -qx 'Icon=ai.nanosandbox.desktop' "$DESK" || errs="$errs desktop-icon"
  grep -qx 'Categories=Development;' "$DESK" || errs="$errs desktop-categories"
  grep -q 'Checksum verified' "$OUT" || errs="$errs no-verify-line"
  grep -q 'nanosandbox-desktop' "$OUT" || errs="$errs no-open-hint"
  [ -e "$H/.nanosandbox" ] && errs="$errs wrote-NANOSB_HOME"
  [ -z "$errs" ] && ok || fail "missing:$errs"
else
  fail "installer failed: $(tail -5 "$OUT")"
fi

begin "the /dev/kvm note never fails the install"
if [ -e /dev/kvm ] && [ -r /dev/kvm ] && [ -w /dev/kvm ]; then ok
elif grep -q '/dev/kvm' "$OUT"; then ok
else fail "no /dev/kvm note on a host without usable /dev/kvm"; fi

begin "re-install replaces the AppImage atomically (new inode, no leftovers)"
ln "$AI" "$SANDBOX/pin-ai"   # keep the old inode allocated
old_inode="$(inode "$AI")"
if install_linux "$H" "$ASSETS/v2.AppImage" "$ASSETS/sums-v2"; then
  if ! cmp -s "$AI" "$ASSETS/v2.AppImage"; then fail "content not replaced"
  elif [ "$(inode "$AI")" = "$old_inode" ]; then fail "same inode: overwritten in place"
  elif compgen -G "$DATA/nanosandbox-desktop/.*.new.*" >/dev/null; then fail "staging file left behind"
  else ok; fi
else
  fail "re-install failed: $(tail -5 "$OUT")"
fi

begin "checksum mismatch refuses and leaves the old install intact"
if install_linux "$H" "$ASSETS/v1.AppImage" "$ASSETS/sums-v2"; then
  fail "installer accepted a mismatching asset"
elif ! grep -q 'Checksum mismatch' "$OUT"; then fail "no mismatch message: $(tail -3 "$OUT")"
elif ! cmp -s "$AI" "$ASSETS/v2.AppImage"; then fail "old install changed"
else ok; fi

begin "missing checksum entry refuses"
if install_linux "$H" "$ASSETS/v1.AppImage" "$ASSETS/sums-noentry"; then
  fail "installer accepted an asset with no checksum entry"
elif grep -q 'has no entry' "$OUT" && cmp -s "$AI" "$ASSETS/v2.AppImage"; then ok
else fail "$(tail -3 "$OUT")"; fi

begin "local asset without checksums refuses"
if run_in "$H" "$INSTALLER" "${LINUX[@]}" NANOSB_DESKTOP_ASSET="$ASSETS/v1.AppImage"; then
  fail "installed an unverified local asset"
elif grep -q 'needs NANOSB_DESKTOP_CHECKSUMS' "$OUT"; then ok
else fail "$(tail -3 "$OUT")"; fi

begin "NANOSB_DESKTOP_SKIP_VERIFY=1 without a local asset refuses"
if run_in "$H" "$INSTALLER" "${LINUX[@]}" NANOSB_DESKTOP_SKIP_VERIFY=1 NANOSB_VERSION=0.1.0; then
  fail "skip-verify accepted for a download"
elif grep -q 'only allowed with NANOSB_DESKTOP_ASSET' "$OUT"; then ok
else fail "$(tail -3 "$OUT")"; fi

begin "NANOSB_DESKTOP_SKIP_VERIFY=1 with a local asset warns and installs"
if run_in "$H" "$INSTALLER" "${LINUX[@]}" NANOSB_DESKTOP_ASSET="$ASSETS/v1.AppImage" NANOSB_DESKTOP_SKIP_VERIFY=1 \
   && grep -q 'NOT verified' "$OUT" && cmp -s "$AI" "$ASSETS/v1.AppImage"; then ok
else fail "$(tail -3 "$OUT")"; fi

begin "unsupported platforms exit 1 with a plain message"
errs=""
run_in "$H" "$INSTALLER" NANOSB_DESKTOP_OS=Linux NANOSB_DESKTOP_ARCH=aarch64 && errs="$errs linux-arm64-ok"
grep -q 'x86_64 only' "$OUT" || errs="$errs linux-arm64-msg"
run_in "$H" "$INSTALLER" NANOSB_DESKTOP_OS=Darwin NANOSB_DESKTOP_ARCH=x86_64 && errs="$errs mac-intel-ok"
grep -q 'Intel Macs' "$OUT" || errs="$errs mac-intel-msg"
[ -z "$errs" ] && ok || fail "$errs"

# ── Download path: mock curl serving a fake release ──────────────────────────
MOCKBIN="$SANDBOX/mockbin"
REL="$SANDBOX/release"
mkdir -p "$MOCKBIN" "$REL"
cp "$ASSETS/v1.AppImage" "$REL/$APPIMAGE_NAME"
cp "$ASSETS/$ICON_NAME" "$REL/$ICON_NAME"
cp "$ASSETS/$DEB_NAME" "$REL/$DEB_NAME"
cp "$ASSETS/sums-v1" "$REL/checksums-desktop.sha256"
URL_LOG="$SANDBOX/urls.log"
cat > "$MOCKBIN/curl" << EOF
#!/bin/bash
out=""; url=""; status=""
while [ \$# -gt 0 ]; do
  case "\$1" in
    -o) out="\$2"; shift 2 ;;
    -H) shift 2 ;;
    -w) status=1; shift 2 ;;
    -*) shift ;;
    *)  url="\$1"; shift ;;
  esac
done
echo "\$url" >> "$URL_LOG"
case "\$url" in
  */releases/latest) printf '{\n  "tag_name": "sdk-v9.9.9",\n}\n' ; exit 0 ;;
  */releases)        printf '[{\n  "tag_name": "sdk-v9.9.9",\n},{\n  "tag_name": "v0.7.1",\n}]\n' ; exit 0 ;;
esac
f="$REL/\$(basename "\$url")"
if [ -n "\$status" ]; then   # the status request after a failed download
  if [ -n "\${MOCK_STATUS:-}" ]; then printf '%s' "\$MOCK_STATUS"
  elif [ -f "\$f" ]; then printf 200; else printf 404; fi
  exit 0
fi
[ -f "\$f" ] || exit 22
cp "\$f" "\$out"
EOF
cat > "$MOCKBIN/sudo" << EOF
#!/bin/bash
echo "\$*" >> "$SANDBOX/sudo.log"
EOF
cat > "$MOCKBIN/apt-get" << 'EOF'
#!/bin/bash
exit 0
EOF
chmod +x "$MOCKBIN"/*

begin "latest resolves past sdk-* tags and downloads + verifies from the tag"
H2="$(new_home)"
: > "$URL_LOG"
if TEST_PATH="$MOCKBIN:$PATH" run_in "$H2" "$INSTALLER" "${LINUX[@]}"; then
  errs=""
  grep -q "releases/download/v0.7.1/$APPIMAGE_NAME" "$URL_LOG" || errs="$errs appimage-url"
  grep -q 'releases/download/v0.7.1/checksums-desktop.sha256' "$URL_LOG" || errs="$errs sums-url"
  grep -q "releases/download/v0.7.1/$ICON_NAME" "$URL_LOG" || errs="$errs icon-url"
  grep -q 'sdk-v9.9.9/' "$URL_LOG" && errs="$errs used-sdk-tag"
  cmp -s "$H2/.local/share/nanosandbox-desktop/Nanosandbox.AppImage" "$ASSETS/v1.AppImage" || errs="$errs content"
  [ -f "$H2/.local/share/icons/hicolor/256x256/apps/ai.nanosandbox.desktop.png" ] || errs="$errs icon"
  [ -z "$errs" ] && ok || fail "$errs ($(tail -3 "$OUT"))"
else
  fail "installer failed: $(tail -5 "$OUT")"
fi

begin "NANOSB_VERSION with a leading v downloads that tag"
: > "$URL_LOG"
if TEST_PATH="$MOCKBIN:$PATH" run_in "$H2" "$INSTALLER" "${LINUX[@]}" NANOSB_VERSION=v0.5.0 \
   && grep -q "releases/download/v0.5.0/$APPIMAGE_NAME" "$URL_LOG" \
   && ! grep -q 'api.github.com' "$URL_LOG"; then ok
else fail "$(cat "$URL_LOG"; tail -3 "$OUT")"; fi

begin "NANOSB_DESKTOP_FORMAT=deb says what it runs, then apt-get installs the verified .deb"
: > "$SANDBOX/sudo.log"
if TEST_PATH="$MOCKBIN:$PATH" run_in "$H2" "$INSTALLER" "${LINUX[@]}" NANOSB_VERSION=0.7.1 NANOSB_DESKTOP_FORMAT=deb \
   && grep -q "sudo apt-get install -y ./$DEB_NAME" "$OUT" \
   && grep -qx "apt-get install -y ./$DEB_NAME" "$SANDBOX/sudo.log"; then ok
else fail "$(cat "$SANDBOX/sudo.log" 2>/dev/null; tail -5 "$OUT")"; fi

begin "a release without the desktop app says so, for the app and the checksums"
H3="$(new_home)"
errs=""
mv "$REL/$APPIMAGE_NAME" "$REL/hidden"
TEST_PATH="$MOCKBIN:$PATH" run_in "$H3" "$INSTALLER" "${LINUX[@]}" NANOSB_VERSION=0.3.0 && errs="$errs app-ok"
grep -q "Release v0.3.0 has no $APPIMAGE_NAME; .*without the desktop app.*set NANOSB_VERSION" "$OUT" || errs="$errs app-msg"
mv "$REL/hidden" "$REL/$APPIMAGE_NAME"
mv "$REL/checksums-desktop.sha256" "$REL/hidden"
TEST_PATH="$MOCKBIN:$PATH" run_in "$H3" "$INSTALLER" "${LINUX[@]}" NANOSB_VERSION=0.3.0 && errs="$errs sums-ok"
grep -q 'Release v0.3.0 has no checksums-desktop.sha256' "$OUT" || errs="$errs sums-msg"
mv "$REL/hidden" "$REL/checksums-desktop.sha256"
[ -e "$H3/.local" ] && errs="$errs installed-something"
[ -z "$errs" ] && ok || fail "$errs ($(tail -3 "$OUT"))"

begin "another download failure is not reported as a missing asset"
mv "$REL/$APPIMAGE_NAME" "$REL/hidden"
if TEST_PATH="$MOCKBIN:$PATH" run_in "$H3" "$INSTALLER" "${LINUX[@]}" NANOSB_VERSION=0.7.1 MOCK_STATUS=503; then
  fail "installer succeeded without the asset"
elif grep -q "Could not download $APPIMAGE_NAME from release v0.7.1" "$OUT" && ! grep -q 'has no' "$OUT"; then ok
else fail "$(tail -3 "$OUT")"; fi
mv "$REL/hidden" "$REL/$APPIMAGE_NAME"

# ── Uninstall ────────────────────────────────────────────────────────────────

begin "uninstall removes the AppImage install and keeps \$NANOSB_HOME"
mkdir -p "$H/.nanosandbox/sandboxes/s1" "$H/.nanosandbox/desktop/runtime" "$H/.nanosandbox/bin"
if run_in "$H" "$UNINSTALLER" NANOSB_DESKTOP_OS=Linux PURGE_DESKTOP_DATA=0; then
  errs=""
  for f in "$AI" "$LINK" "$DESK" "$ICON"; do [ -e "$f" ] || [ -L "$f" ] && errs="$errs $f"; done
  [ -d "$DATA/nanosandbox-desktop" ] && errs="$errs app-dir"
  [ -d "$H/.nanosandbox/desktop" ] || errs="$errs purged-desktop-data"
  [ -d "$H/.nanosandbox/sandboxes/s1" ] || errs="$errs removed-shared-data"
  [ -z "$errs" ] && ok || fail "left/removed:$errs"
else
  fail "uninstaller failed: $(tail -5 "$OUT")"
fi

begin "PURGE_DESKTOP_DATA=1 removes only \$NANOSB_HOME/desktop"
if run_in "$H" "$UNINSTALLER" NANOSB_DESKTOP_OS=Linux PURGE_DESKTOP_DATA=1 \
   && [ ! -e "$H/.nanosandbox/desktop" ] && [ -d "$H/.nanosandbox/sandboxes/s1" ] && [ -d "$H/.nanosandbox/bin" ]; then ok
else fail "$(tail -5 "$OUT")"; fi

begin "uninstall leaves a foreign ~/.local/bin/nanosandbox-desktop alone"
mkdir -p "$H/.local/bin"
ln -sfn /usr/bin/true "$H/.local/bin/nanosandbox-desktop"
if run_in "$H" "$UNINSTALLER" NANOSB_DESKTOP_OS=Linux PURGE_DESKTOP_DATA=0 && [ -L "$H/.local/bin/nanosandbox-desktop" ]; then ok
else fail "foreign symlink removed"; fi

# ── macOS path ───────────────────────────────────────────────────────────────

if [ "$HOST_OS" = "Darwin" ]; then
  printf '\n%b━━━ Desktop installer: macOS path ━━━%b\n' "$BOLD" "$RESET"

  make_dmg() {  # <marker> <out.dmg> [<exit status of the helper's firmware check>]
    local src="$SANDBOX/dmgsrc-$1"
    local app="$src/Nanosandbox.app"
    mkdir -p "$app/Contents/MacOS"
    cat > "$app/Contents/Info.plist" << 'EOF'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>nanosb-desktop-testdummy</string>
  <key>CFBundleIdentifier</key><string>ai.nanosandbox.desktop.testdummy</string>
  <key>CFBundleName</key><string>Nanosandbox</string>
  <key>CFBundlePackageType</key><string>APPL</string>
</dict>
</plist>
EOF
    printf '#!/bin/sh\necho %s\n' "$1" > "$app/Contents/MacOS/nanosb-desktop-testdummy"
    chmod +x "$app/Contents/MacOS/nanosb-desktop-testdummy"
    printf '#!/bin/sh\n[ "$1" = internal-check-firmware ] || exit 2\n[ -n "$NANOSB_RUNTIME_DIR" ] || exit 2\n[ %s = 0 ] || echo "firmware refused" >&2\nexit %s\n' \
      "${3:-0}" "${3:-0}" > "$app/Contents/MacOS/nanosb-runtime"
    chmod +x "$app/Contents/MacOS/nanosb-runtime"
    codesign -s - --force "$app/Contents/MacOS/nanosb-runtime" >/dev/null 2>&1
    codesign -s - --force "$app" >/dev/null 2>&1
    xattr -w com.apple.quarantine "0081;00000000;test;" "$app" 2>/dev/null || true
    hdiutil create -quiet -fs HFS+ -volname Nanosandbox -srcfolder "$src" -ov -format UDZO "$2"
  }

  DMG_NAME="nanosandbox-desktop-darwin-arm64.dmg"
  make_dmg one "$ASSETS/one.dmg"
  make_dmg two "$ASSETS/two.dmg"
  printf '%s  ./%s\n' "$(sha "$ASSETS/one.dmg")" "$DMG_NAME" > "$ASSETS/sums-one"
  printf '%s  ./%s\n' "$(sha "$ASSETS/two.dmg")" "$DMG_NAME" > "$ASSETS/sums-two"

  HM="$(new_home)"
  APPS="$SANDBOX/Apps"
  APP="$APPS/Nanosandbox.app"
  MAC=(NANOSB_DESKTOP_OS=Darwin NANOSB_DESKTOP_ARCH=arm64 NANOSB_DESKTOP_APPS_DIR="$APPS")

  begin "dmg install copies the app, removes quarantine, signature verifies"
  if run_in "$HM" "$INSTALLER" "${MAC[@]}" NANOSB_DESKTOP_ASSET="$ASSETS/one.dmg" NANOSB_DESKTOP_CHECKSUMS="$ASSETS/sums-one"; then
    errs=""
    grep -q one "$APP/Contents/MacOS/nanosb-desktop-testdummy" 2>/dev/null || errs="$errs content"
    xattr -r "$APP" 2>/dev/null | grep -q com.apple.quarantine && errs="$errs quarantine"
    codesign --verify --deep --strict "$APP" 2>/dev/null || errs="$errs signature"
    grep -q 'hypervisor entitlement' "$OUT" || errs="$errs no-entitlement-warning"
    hdiutil info | grep -q "$SANDBOX" && errs="$errs still-mounted"
    [ -e "$HM/.nanosandbox" ] && errs="$errs wrote-NANOSB_HOME"
    [ -z "$errs" ] && ok || fail "$errs ($(tail -3 "$OUT"))"
  else
    fail "installer failed: $(tail -5 "$OUT")"
  fi

  begin "dmg re-install swaps the app (no staging or old copies left)"
  if run_in "$HM" "$INSTALLER" "${MAC[@]}" NANOSB_DESKTOP_ASSET="$ASSETS/two.dmg" NANOSB_DESKTOP_CHECKSUMS="$ASSETS/sums-two" \
     && grep -q two "$APP/Contents/MacOS/nanosb-desktop-testdummy" \
     && [ "$(ls -A "$APPS")" = "Nanosandbox.app" ]; then ok
  else fail "$(ls -A "$APPS"; tail -5 "$OUT")"; fi

  begin "dmg checksum mismatch refuses and keeps the installed app"
  if run_in "$HM" "$INSTALLER" "${MAC[@]}" NANOSB_DESKTOP_ASSET="$ASSETS/one.dmg" NANOSB_DESKTOP_CHECKSUMS="$ASSETS/sums-two"; then
    fail "installer accepted a mismatching dmg"
  elif grep -q two "$APP/Contents/MacOS/nanosb-desktop-testdummy"; then ok
  else fail "installed app changed"; fi

  begin "a build whose helper cannot load the firmware is refused, the app kept"
  make_dmg three "$ASSETS/three.dmg" 1
  printf '%s  ./%s\n' "$(sha "$ASSETS/three.dmg")" "$DMG_NAME" > "$ASSETS/sums-three"
  if run_in "$HM" "$INSTALLER" "${MAC[@]}" NANOSB_DESKTOP_ASSET="$ASSETS/three.dmg" NANOSB_DESKTOP_CHECKSUMS="$ASSETS/sums-three"; then
    fail "installer accepted a build that cannot start sandboxes"
  elif grep -q two "$APP/Contents/MacOS/nanosb-desktop-testdummy" \
     && grep -q 'firmware refused' "$OUT" && [ "$(ls -A "$APPS")" = "Nanosandbox.app" ]; then ok
  else fail "$(ls -A "$APPS"; tail -5 "$OUT")"; fi

  begin "uninstall removes the app and keeps \$NANOSB_HOME"
  mkdir -p "$HM/.nanosandbox/sandboxes/s1"
  if run_in "$HM" "$UNINSTALLER" NANOSB_DESKTOP_OS=Darwin NANOSB_DESKTOP_APPS_DIR="$APPS" PURGE_DESKTOP_DATA=0 \
     && [ ! -e "$APP" ] && [ -d "$HM/.nanosandbox/sandboxes/s1" ]; then ok
  else fail "$(tail -5 "$OUT")"; fi
else
  printf '\n  (macOS path skipped: not on Darwin)\n'
fi

# ── Summary ──────────────────────────────────────────────────────────────────
echo ""
if [ "$TESTS_FAILED" -eq 0 ]; then
  printf '%b%d/%d desktop installer tests passed%b\n' "$GREEN" "$TESTS_RUN" "$TESTS_RUN" "$RESET"
  exit 0
fi
printf '%b%d of %d desktop installer tests failed%b\n' "$RED" "$TESTS_FAILED" "$TESTS_RUN" "$RESET"
exit 1
