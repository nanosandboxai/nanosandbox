#!/usr/bin/env bash
# test/test_installer.sh - Installer unit tests: codesign rule + prerelease latest
#
# Runs scripts/install.sh and scripts/package-install.sh inside a sandbox:
# temp HOME + mocked curl/codesign/uname/sudo on a PATH prefix. No network,
# no real sudo, and no code is actually re-signed.
#
# Proves these installer behaviors:
#   1. a binary already validly signed with the hypervisor entitlement is NOT
#      re-signed (a Developer-ID signed + notarized release binary is left alone)
#   2. an unsigned / un-entitled binary IS ad-hoc signed WITH the entitlement
#      (local/dev builds keep working)
#   3. NANOSB_VERSION=latest resolves to a concrete prerelease tag and downloads
#      from /releases/download/<tag>/ (GitHub's /releases/latest/ 404s when the
#      newest release is a prerelease), incl. the linux-arm64 asset mapping
#   4. every download is checked against the release's checksums.sha256: a
#      mismatch, no entry or no checksums file installs nothing of it, and
#      NANOSB_CHECKSUMS gives the checksums by hand
#
# lib.sh is intentionally NOT sourced: it requires a real nanosb binary in PATH.

set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
INSTALLER="$ROOT/scripts/install.sh"
PKG_INSTALLER="$ROOT/scripts/package-install.sh"

# ── Minimal harness (mirrors test/lib.sh style, standalone) ──────────────────
TESTS_RUN=0
TESTS_FAILED=0
CURRENT=""
begin() { CURRENT="$1"; TESTS_RUN=$((TESTS_RUN + 1)); printf '  RUN  %s\n' "$CURRENT"; }
ok()    { printf '  PASS %s\n' "$CURRENT"; }
fail()  { printf '  FAIL %s\n        %s\n' "$CURRENT" "$1"; TESTS_FAILED=$((TESTS_FAILED + 1)); }

GREEN='\033[0;32m'; RED='\033[0;31m'; BLUE='\033[0;34m'; BOLD='\033[1m'; RESET='\033[0m'

sha_of() { # sha256 of stdin
  if command -v sha256sum >/dev/null 2>&1; then sha256sum; else shasum -a 256; fi | cut -d' ' -f1
}

# ── Per-case sandbox: temp HOME + mock binaries on a PATH prefix ─────────────
new_sandbox() {
  SANDBOX="$(mktemp -d)"
  MOCKBIN="$SANDBOX/mockbin"
  HOME_DIR="$SANDBOX/home"
  NSB_HOME="$SANDBOX/nanosandbox"
  URL_LOG="$SANDBOX/urls.log"
  CODESIGN_LOG="$SANDBOX/codesign.log"
  SUDO_LOG="$SANDBOX/sudo.log"
  OUTLOG="$SANDBOX/install.out"
  mkdir -p "$MOCKBIN" "$HOME_DIR" "$NSB_HOME" "$SANDBOX/cwd"

  # Fake local "binary" used with NANOSB_BINARY=... (skips the binary download)
  printf '#!/bin/bash\nprintf "nanosb 0.0.0-local\n"\n' > "$SANDBOX/local-nanosb"
  chmod +x "$SANDBOX/local-nanosb"

  # uname: platform faked via MOCK_OS / MOCK_ARCH
  cat > "$MOCKBIN/uname" << 'EOF'
#!/bin/bash
for a in "$@"; do
  [ "$a" = "-s" ] && printf '%s\n' "${MOCK_OS:-Darwin}"
  [ "$a" = "-m" ] && printf '%s\n' "${MOCK_ARCH:-arm64}"
done
exit 0
EOF
  chmod +x "$MOCKBIN/uname"

  # curl: logs the URL, serves canned responses (prerelease tag / deps script).
  # The releases API returns a prerelease tag to exercise the prerelease path.
  cat > "$MOCKBIN/curl" << 'EOF'
#!/bin/bash
url=""; out=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    -H) shift 2 ;;                    # skip Accept header + value
    -w) code=1; shift 2 ;;            # the HTTP status, printed at the end
    -f|-fsSL|-fL|--fail|--silent|--show-error|--location|-s|-S|-L)
        shift ;;
    *) url="$1"; shift ;;
  esac
done
printf '%s\n' "$url" >> "$URL_LOG"
# MOCK_DOWN: the releases API does not answer. MOCK_404 / MOCK_BROKEN: this
# asset does not exist / its download breaks off.
case "$url" in
  https://api.github.com*) [ -n "${MOCK_DOWN:-}" ] && exit 6 ;;
  */"${MOCK_404:-none}") [ -n "${code:-}" ] && printf 404; exit 22 ;;
  */"${MOCK_BROKEN:-none}") printf part > "$out"; [ -n "${code:-}" ] && printf 200; exit 18 ;;
esac
case "$url" in
  */nanosandbox-runtime-*.tar.gz) cp "$MOCK_BUNDLE" "$out"; exit 0 ;;
  */checksums.sha256)
    # MOCK_SUMS: good | none (404) | without:<asset> | wrong:<asset>
    [ "$MOCK_SUMS" = "none" ] && exit 22
    cat "$MOCK_SUMS_FILE" > "${out:-/dev/stdout}"; exit 0 ;;
esac
if [ -n "$url" ] && printf '%s' "$url" | grep -q '^https://api.github.com'; then
  body='[{"tag_name": "v0.9.0-rc.1", "prerelease": true}]'
elif [ -n "$url" ] && printf '%s' "$url" | grep -q 'install-deps.sh'; then
  body="$(cat "$MOCK_DEPS_SCRIPT")"
else
  body='mock-binary-content'
fi
if [ -n "$out" ]; then printf '%s' "$body" > "$out"; else printf '%s\n' "$body"; fi
exit 0
EOF
  chmod +x "$MOCKBIN/curl"

  # The dependency installer: the real one with MOCK_DEPS=real, else a script
  # that exits with $MOCK_DEPS (default 0).
  if [ "${MOCK_DEPS:-0}" = real ]; then cp "$ROOT/install-deps/install.sh" "$SANDBOX/deps.sh"
  else printf '#!/bin/bash\nexit %s\n' "${MOCK_DEPS:-0}" > "$SANDBOX/deps.sh"; fi

  # The runtime bundle, and the release's checksums of what the mock serves.
  mkdir -p "$SANDBOX/rt/bin" "$SANDBOX/rt/guest-bin"
  printf 'agent of the bundle' > "$SANDBOX/rt/guest-bin/exec-agent"
  printf '#!/bin/sh\n' > "$SANDBOX/rt/bin/nanosb-runtime"
  tar czf "$SANDBOX/rt.tar.gz" -C "$SANDBOX/rt" bin guest-bin
  local sum name wrong
  wrong="$(printf '0%.0s' $(seq 64))"
  : > "$SANDBOX/sums"
  for name in install-deps.sh agent_defaults.yaml nanosb nanosb-linux-arm64 exec-agent-aarch64 \
              deps-darwin-arm64.tar.gz deps-linux-arm64.tar.gz uninstall-deps.sh \
              nanosandbox-runtime-darwin-arm64.tar.gz nanosandbox-runtime-linux-arm64.tar.gz; do
    case "$name" in
      nanosandbox-runtime-*) sum="$(sha_of < "$SANDBOX/rt.tar.gz")" ;;
      *install-deps.sh) sum="$(printf '%s' "$(cat "$SANDBOX/deps.sh")" | sha_of)" ;;
      *) sum="$(printf 'mock-binary-content' | sha_of)" ;;
    esac
    [ "${MOCK_SUMS:-good}" = "without:$name" ] && continue
    [ "${MOCK_SUMS:-good}" = "wrong:$name" ] && sum="$wrong"
    printf '%s  ./%s\n' "$sum" "$name" >> "$SANDBOX/sums"
  done

  # codesign: MOCK_CODESIGN_MODE=valid  → signed + entitled (verify passes)
  #            MOCK_CODESIGN_MODE=invalid → unsigned / un-entitled (verify fails)
  # Re-sign calls (--force) exit 0 and append the entitlement plist they were
  # asked to apply, so tests can assert the entitlement is included.
  cat > "$MOCKBIN/codesign" << 'EOF'
#!/bin/bash
printf '%s\n' "$*" >> "$CODESIGN_LOG"
case "$*" in
  *--force*)
    entplist="$(printf '%s' "$*" | sed -E 's/.*--entitlements ([^ ]+) .*/\1/')"
    [ -n "$entplist" ] && [ -f "$entplist" ] && cat "$entplist" >> "$CODESIGN_LOG"
    exit 0 ;;
  *"--entitlements :-"*)
    if [ "${MOCK_CODESIGN_MODE:-valid}" = "valid" ]; then
      printf '%s\n' '<?xml version="1.0" encoding="UTF-8"?><plist version="1.0"><dict><key>com.apple.security.hypervisor</key><true/></dict></plist>'
      exit 0
    fi
    exit 1 ;;
  *--verify*)
    [ "${MOCK_CODESIGN_MODE:-valid}" = "valid" ] && exit 0 || exit 1 ;;
esac
exit 0
EOF
  chmod +x "$MOCKBIN/codesign"

  # sudo: no-op so no real sudo prompt / symlink ever happens
  cat > "$MOCKBIN/sudo" << 'EOF'
#!/bin/bash
printf 'sudo %s\n' "$*" >> "$SUDO_LOG"
exit 0
EOF
  chmod +x "$MOCKBIN/sudo"

  # nanosb: guard so a host-installed nanosb is never invoked
  cat > "$MOCKBIN/nanosb" << 'EOF'
#!/bin/bash
printf '%s\n' "nanosb 9.9.9-mock"
exit 0
EOF
  chmod +x "$MOCKBIN/nanosb"
}

run_installer() { # $1 = codesign mock mode, $2 = NANOSB_BINARY ("" = download)
  cd "$SANDBOX/cwd"
  MOCK_CODESIGN_MODE="$1" \
  MOCK_OS="${MOCK_OS:-Darwin}" MOCK_ARCH="${MOCK_ARCH:-arm64}" \
  URL_LOG="$URL_LOG" CODESIGN_LOG="$CODESIGN_LOG" SUDO_LOG="$SUDO_LOG" \
  HOME="$HOME_DIR" NANOSB_HOME="$NSB_HOME" \
  NANOSB_VERSION="latest" DEPS_VERSION="latest" \
  NANOSB_BINARY="$2" NANOSB_CHECKSUMS="${CHECKSUMS:-}" \
  MOCK_DEPS_SCRIPT="$SANDBOX/deps.sh" MOCK_BUNDLE="$SANDBOX/rt.tar.gz" MOCK_SUMS="${MOCK_SUMS:-good}" MOCK_SUMS_FILE="$SANDBOX/sums" \
  PATH="$MOCKBIN:$PATH" bash "$INSTALLER" > "$OUTLOG" 2>&1
  RUN_RC=$?
  cd - >/dev/null 2>&1 || true
  return "$RUN_RC"
}

print_suite_header() {
  echo ""
  echo -e "${BOLD}━━━ $1 ━━━${RESET}"
}

print_summary() {
  echo ""
  echo -e "${BOLD}──────────────────────────────────${RESET}"
  echo -e "  Total:   $TESTS_RUN"
  if [[ $TESTS_FAILED -gt 0 ]]; then
    echo -e "  ${RED}Failed:  $TESTS_FAILED${RESET}"
    echo -e "  ${RED}${BOLD}SOME TESTS FAILED${RESET}"
    return 1
  else
    echo -e "  Failed:  0"
    echo -e "  ${GREEN}${BOLD}ALL TESTS PASSED${RESET}"
    return 0
  fi
}

print_suite_header "Installer scripts (codesign + prerelease latest)"

# ═══════════════════════════════════════════════════════════════════════════
# 1. Already validly signed WITH the hypervisor entitlement → NO re-sign
# ═══════════════════════════════════════════════════════════════════════════
begin "already signed + entitled binary is NOT re-signed"
new_sandbox
run_installer "valid" "$SANDBOX/local-nanosb"
rc=$?
if [ $rc -ne 0 ]; then
  fail "install.sh exited $rc"
elif grep -q -- '--force' "$CODESIGN_LOG"; then
  fail "found an ad-hoc re-sign (--force) over a validly signed binary: $(grep -- '--force' "$CODESIGN_LOG" | head -1)"
elif ! grep -q -- "--verify --deep --strict" "$CODESIGN_LOG"; then
  fail "signature was not even validated (no codesign --verify --deep --strict)"
elif ! grep -q 'skipping re-sign' "$OUTLOG"; then
  fail "expected 'skipping re-sign' message in installer output"
else
  ok
fi

# ═══════════════════════════════════════════════════════════════════════════
# 2. Unsigned / un-entitled binary IS ad-hoc signed WITH the entitlement
# ═══════════════════════════════════════════════════════════════════════════
begin "unsigned binary IS ad-hoc signed with the hypervisor entitlement"
new_sandbox
run_installer "invalid" "$SANDBOX/local-nanosb"
rc=$?
if [ $rc -ne 0 ]; then
  fail "install.sh exited $rc"
elif ! grep -q -- "--force" "$CODESIGN_LOG"; then
  fail "expected an ad-hoc re-sign (--force) for the unsigned binary; codesign log: $(cat "$CODESIGN_LOG")"
elif ! grep -q 'com.apple.security.hypervisor' "$CODESIGN_LOG"; then
  fail "re-sign did not apply the hypervisor entitlement plist; codesign log: $(cat "$CODESIGN_LOG")"
elif ! grep -q 'Signed with com.apple.security.hypervisor' "$OUTLOG"; then
  fail "expected 'Signed with com.apple.security.hypervisor' message in installer output"
else
  ok
fi

# ═══════════════════════════════════════════════════════════════════════════
# 3. latest → tagged (prerelease) URL + linux-arm64 asset mapping
#    (mock codesign mode irrelevant on Linux; force the download path)
# ═══════════════════════════════════════════════════════════════════════════
begin "latest resolves to tagged URL (prerelease) incl. linux-arm64 asset"
new_sandbox
MOCK_OS="Linux" MOCK_ARCH="aarch64" run_installer "invalid" ""
rc=$?
if [ $rc -ne 0 ]; then
  fail "install.sh exited $rc"
elif grep -q 'releases/latest/download' "$URL_LOG"; then
  fail "still using /releases/latest/download (404s on prereleases): $(cat "$URL_LOG")"
elif ! grep -q 'releases/download/v0.9.0-rc.1/nanosb-linux-arm64' "$URL_LOG"; then
  fail "no tagged linux-arm64 URL; urls: $(cat "$URL_LOG")"
elif ! grep -q 'releases/download/v0.9.0-rc.1/agent_defaults.yaml' "$URL_LOG"; then
  fail "no tagged agent_defaults.yaml URL; urls: $(cat "$URL_LOG")"
elif ! grep -q 'releases/download/v0.9.0-rc.1/exec-agent-aarch64' "$URL_LOG"; then
  fail "no tagged exec-agent URL; urls: $(cat "$URL_LOG")"
elif grep -q 'Could not resolve latest release tag' "$OUTLOG"; then
  fail "latest tag did not resolve; output: $(cat "$OUTLOG")"
else
  ok
fi

# ═══════════════════════════════════════════════════════════════════════════
# 4. Downloads are checked against the release's checksums.sha256
# ═══════════════════════════════════════════════════════════════════════════
# $1 = MOCK_SUMS, $2 = the file that must not be installed, $3 = text the
# message must have. An existing file must stay as it was.
refused() {
  MOCK_SUMS="$1" new_sandbox
  mkdir -p "$(dirname "$NSB_HOME/$2")"
  printf 'old' > "$NSB_HOME/$2"
  MOCK_SUMS="$1" MOCK_ARCH="arm64" run_installer "valid" ""; local rc=$?
  if [ $rc -ne 3 ]; then fail "exit $rc: $(tail -3 "$OUTLOG")"
  elif [ "$(cat "$NSB_HOME/$2")" != "old" ]; then fail "$2 was replaced"
  elif [ "$(find "$NSB_HOME" -type f | wc -l)" -ne 1 ]; then
    fail "a part was installed: $(cd "$NSB_HOME" && find . -type f | tr '\n' ' ')"
  elif ! grep -q "$3" "$OUTLOG"; then fail "message: $(tail -3 "$OUTLOG")"
  else ok; fi
}
RT="nanosandbox-runtime-darwin-arm64.tar.gz"
begin "a runtime bundle with a wrong checksum is refused"
refused "wrong:$RT" bin/nanosb-runtime "Checksum mismatch for $RT"
begin "a runtime bundle without a checksum is refused"
refused "without:$RT" bin/nanosb-runtime "NANOSB_CHECKSUMS"
begin "a release without checksums.sha256 is refused"
refused none bin/nanosb-runtime "NANOSB_CHECKSUMS"
begin "a CLI with a wrong checksum is refused"
refused "wrong:nanosb" bin/nanosb "Checksum mismatch for nanosb "
begin "an exec-agent with a wrong checksum is refused"
refused "wrong:exec-agent-aarch64" guest-bin/exec-agent "Checksum mismatch for exec-agent-aarch64"

begin "a dependency installer with a wrong checksum is not run"
MOCK_SUMS="wrong:install-deps.sh" new_sandbox
if MOCK_SUMS="wrong:install-deps.sh" run_installer "valid" ""; then fail "exit 0"
elif grep -q "Running dependency installer" "$OUTLOG"; then fail "it was run"
else ok; fi

begin "a dependency installer with a wrong checksum leaves nothing installed"
refused "wrong:install-deps.sh" bin/gvproxy "Checksum mismatch for install-deps.sh"
begin "a dependency bundle with a wrong checksum leaves nothing installed"
refused "wrong:deps-darwin-arm64.tar.gz" bin/gvproxy "Checksum mismatch for deps-darwin-arm64.tar.gz"

# A refused dependency bundle ends the installation with exit code 3; the
# dependency installer's other errors are warnings.
begin "a refusal of the dependency installer ends the installation"
MOCK_DEPS=3 new_sandbox
run_installer "valid" ""; rc=$?
if [ $rc -ne 3 ]; then fail "exit $rc: $(tail -3 "$OUTLOG")"
elif grep -q "Installation complete" "$OUTLOG"; then fail "it went on"
else ok; fi

begin "the dependency installer gets the checked bundle"
MOCK_DEPS=real new_sandbox
printf '#!/bin/bash\necho 1\n' > "$MOCKBIN/sysctl"; chmod +x "$MOCKBIN/sysctl"
run_installer "valid" ""
if [ "$(grep -c "/deps-darwin-arm64.tar.gz" "$URL_LOG")" -ne 1 ]; then fail "downloaded twice or never"
elif ! grep -q "Checksum verified: deps-darwin-arm64.tar.gz" "$OUTLOG"; then fail "$(tail -3 "$OUTLOG")"
else ok; fi

begin "another error of the dependency installer is a warning"
MOCK_DEPS=1 new_sandbox
if ! run_installer "valid" ""; then fail "exit $?: $(tail -3 "$OUTLOG")"
elif ! grep -q "dependency installer exited with an error" "$OUTLOG"; then fail "no warning"
else ok; fi

begin "without a release nothing is changed, and that is an error"
new_sandbox
mkdir -p "$NSB_HOME/guest-bin"; printf 'old' > "$NSB_HOME/guest-bin/exec-agent"
MOCK_DOWN=1 run_installer "valid" ""; rc=$?
if [ "$(cat "$NSB_HOME/guest-bin/exec-agent" 2>/dev/null)" != "old" ]; then fail "the exec-agent is gone"
elif [ $rc -ne 1 ]; then fail "exit $rc"
elif grep -q "Installation complete" "$OUTLOG"; then fail "it says complete"
elif [ "$(find "$NSB_HOME" "$HOME_DIR" -type f | wc -l)" -ne 1 ]; then fail "something was written"
else ok; fi

begin "without a release a local binary is still installed, the exec-agent stays"
new_sandbox
mkdir -p "$NSB_HOME/guest-bin"; printf 'old' > "$NSB_HOME/guest-bin/exec-agent"
if ! MOCK_DOWN=1 run_installer "valid" "$SANDBOX/local-nanosb"; then fail "exit $?: $(tail -3 "$OUTLOG")"
elif [ ! -x "$NSB_HOME/bin/nanosb" ]; then fail "nanosb is not installed"
elif [ "$(cat "$NSB_HOME/guest-bin/exec-agent" 2>/dev/null)" != "old" ]; then fail "the exec-agent is gone"
else ok; fi

begin "the bundle's exec-agent stays when the release has no other"
new_sandbox
if ! MOCK_404=exec-agent-aarch64 run_installer "valid" ""; then fail "exit $?: $(tail -3 "$OUTLOG")"
elif [ "$(cat "$NSB_HOME/guest-bin/exec-agent" 2>/dev/null)" != "agent of the bundle" ]; then fail "it is gone"
else ok; fi

begin "a download that breaks off ends the installation before anything is installed"
new_sandbox
MOCK_BROKEN=exec-agent-aarch64 run_installer "valid" ""; rc=$?
if [ $rc -ne 1 ]; then fail "exit $rc: $(tail -3 "$OUTLOG")"
elif [ -n "$(find "$NSB_HOME" -type f)" ]; then fail "a part was installed: $(find "$NSB_HOME" -type f)"
else ok; fi

begin "a missing dependency bundle is not tried again"
MOCK_DEPS=real new_sandbox
printf '#!/bin/bash\necho 1\n' > "$MOCKBIN/sysctl"; chmod +x "$MOCKBIN/sysctl"
if ! MOCK_404=deps-darwin-arm64.tar.gz run_installer "valid" ""; then fail "exit $?: $(tail -3 "$OUTLOG")"
elif [ "$(grep -c "/deps-darwin-arm64.tar.gz" "$URL_LOG")" -ne 1 ]; then fail "tried $(grep -c "/deps-darwin-arm64.tar.gz" "$URL_LOG") times"
else ok; fi

begin "matching checksums install everything"
new_sandbox
if ! run_installer "valid" ""; then fail "refused: $(tail -3 "$OUTLOG")"
elif [ "$(cat "$NSB_HOME/bin/nanosb")" != "mock-binary-content" ]; then fail "nanosb is not installed"
elif [ ! -x "$NSB_HOME/bin/nanosb-runtime" ] || [ ! -x "$NSB_HOME/guest-bin/exec-agent" ]; then fail "runtime is not installed"
else ok; fi

begin "NANOSB_CHECKSUMS counts instead of the release's checksums"
new_sandbox
# Upper case and CRLF, as Windows tools write them.
tr 'a-f' 'A-F' < "$SANDBOX/sums" | sed 's/  .*//' > "$SANDBOX/upper"
paste -d' ' "$SANDBOX/upper" <(sed 's/^[0-9a-f]* //' "$SANDBOX/sums") | sed $'s/$/\r/' > "$SANDBOX/own"
if ! MOCK_SUMS=none CHECKSUMS="$SANDBOX/own" run_installer "valid" ""; then fail "refused: $(tail -3 "$OUTLOG")"
elif sed 's/^[0-9a-f]\{4\}/0000/' "$SANDBOX/sums" > "$SANDBOX/own" \
  && CHECKSUMS="$SANDBOX/own" run_installer "valid" ""; then fail "installed against NANOSB_CHECKSUMS"
else ok; fi

run_uninstaller() { # uses MOCK_SUMS
  mkdir -p "$SANDBOX/tmp"
  MOCK_DEPS_SCRIPT="$SANDBOX/deps.sh" MOCK_BUNDLE="$SANDBOX/rt.tar.gz" \
  MOCK_SUMS="${MOCK_SUMS:-good}" MOCK_SUMS_FILE="$SANDBOX/sums" URL_LOG="$URL_LOG" SUDO_LOG="$SUDO_LOG" \
  HOME="$HOME_DIR" NANOSB_HOME="$NSB_HOME" DEPS_VERSION=latest TMPDIR="$SANDBOX/tmp" \
  PATH="$MOCKBIN:$PATH" bash "$ROOT/scripts/uninstall.sh" > "$OUTLOG" 2>&1 < /dev/null
}
begin "uninstall.sh runs the dependency uninstaller only if its checksum matches"
new_sandbox
run_uninstaller; good=$?; grep -q "Running dependency uninstaller" "$OUTLOG"; ran=$?
MOCK_SUMS="wrong:uninstall-deps.sh" new_sandbox
MOCK_SUMS="wrong:uninstall-deps.sh" run_uninstaller; bad=$?
if [ $good -ne 0 ] || [ $ran -ne 0 ]; then fail "good checksum: exit $good, run $ran"
elif [ $bad -ne 3 ]; then fail "wrong checksum: exit $bad"
elif [ -n "$(ls "$SANDBOX/tmp")" ]; then fail "left in the temporary folder: $(ls "$SANDBOX/tmp")"
elif grep -q "Running dependency uninstaller" "$OUTLOG"; then fail "it was run"
elif ! grep -q "Checksum mismatch for uninstall-deps.sh" "$OUTLOG"; then fail "message: $(tail -3 "$OUTLOG")"
else ok; fi

# ═══════════════════════════════════════════════════════════════════════════
# 5. package-install.sh applies the same codesign rule
# ═══════════════════════════════════════════════════════════════════════════
begin "package-install.sh leaves a signed+entitled helper alone"
new_sandbox
BUNDLE="$SANDBOX/bundle"
mkdir -p "$BUNDLE/bin" "$BUNDLE/libs" "$BUNDLE/guest-bin"
printf '#!/bin/bash\nprintf "runtime 0.0.0\n"\n' > "$BUNDLE/bin/nanosb-runtime"
chmod +x "$BUNDLE/bin/nanosb-runtime"
printf 'mock libkrunfw dylib\n' > "$BUNDLE/libs/libkrunfw.5.dylib"
cp "$PKG_INSTALLER" "$BUNDLE/install.sh"
chmod +x "$BUNDLE/install.sh"
(
  cd "$SANDBOX"
  MOCK_CODESIGN_MODE="valid" \
  URL_LOG="$URL_LOG" CODESIGN_LOG="$CODESIGN_LOG" SUDO_LOG="$SUDO_LOG" \
  HOME="$HOME_DIR" NANOSB_HOME="$NSB_HOME" \
  PATH="$MOCKBIN:$PATH" bash "$BUNDLE/install.sh" > "$OUTLOG" 2>&1
)
if grep -q -- "--force" "$CODESIGN_LOG"; then
  fail "package-install re-signed a signed+entitled helper: $(cat "$CODESIGN_LOG")"
else
  ok
fi

begin "package-install.sh ad-hoc re-signs an unsigned helper WITH the entitlement"
new_sandbox
BUNDLE="$SANDBOX/bundle"
mkdir -p "$BUNDLE/bin" "$BUNDLE/libs" "$BUNDLE/guest-bin"
printf '#!/bin/bash\nprintf "runtime 0.0.0\n"\n' > "$BUNDLE/bin/nanosb-runtime"
chmod +x "$BUNDLE/bin/nanosb-runtime"
printf 'mock libkrunfw dylib\n' > "$BUNDLE/libs/libkrunfw.5.dylib"
cp "$PKG_INSTALLER" "$BUNDLE/install.sh"
chmod +x "$BUNDLE/install.sh"
(
  cd "$SANDBOX"
  MOCK_CODESIGN_MODE="invalid" \
  URL_LOG="$URL_LOG" CODESIGN_LOG="$CODESIGN_LOG" SUDO_LOG="$SUDO_LOG" \
  HOME="$HOME_DIR" NANOSB_HOME="$NSB_HOME" \
  PATH="$MOCKBIN:$PATH" bash "$BUNDLE/install.sh" > "$OUTLOG" 2>&1
)
if ! grep -q -- "--force --sign - --entitlements" "$CODESIGN_LOG"; then
  fail "expected an entitled ad-hoc re-sign; codesign log: $(cat "$CODESIGN_LOG")"
elif ! grep -q 'com.apple.security.hypervisor' "$CODESIGN_LOG"; then
  fail "re-sign did not apply the hypervisor entitlement; codesign log: $(cat "$CODESIGN_LOG")"
else
  ok
fi

print_summary
