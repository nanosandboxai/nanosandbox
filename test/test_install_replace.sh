#!/usr/bin/env bash
# test/test_install_replace.sh - Installers replace files via a NEW inode
#
# Both scripts/package-install.sh and install-deps/install.sh use `replace_file`
# (rm, then cp) so macOS never overwrites a signed Mach-O in place (which kills
# the next process mapping it with "Code Signature Invalid"). This drives both
# installers end to end against a local fake bundle and a temp install root
# (mocked curl/uname/sysctl/sudo/codesign; no network, no sudo, no signing) and
# asserts that every pre-existing target gets a new inode and the new content,
# and that a bundle without the optional netfilter marker removes a stale one
# (otherwise `docker_bridge` stays advertised for firmware without the
# overlay). scripts/sdk/ensure-runtime.sh and scripts/install.sh (its runtime
# bundle step, with install-deps failing soft) are driven the same way for the
# marker.
#
# lib.sh is intentionally NOT sourced: it requires a real nanosb binary in PATH.

set -u

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
PKG_INSTALLER="$ROOT/scripts/package-install.sh"
DEPS_INSTALLER="$ROOT/install-deps/install.sh"

TESTS_RUN=0
TESTS_FAILED=0
CURRENT=""
begin() { CURRENT="$1"; TESTS_RUN=$((TESTS_RUN + 1)); printf '  RUN  %s\n' "$CURRENT"; }
ok()    { printf '  PASS %s\n' "$CURRENT"; }
fail()  { printf '  FAIL %s\n        %s\n' "$CURRENT" "$1"; TESTS_FAILED=$((TESTS_FAILED + 1)); }

GREEN='\033[0;32m'; RED='\033[0;31m'; BOLD='\033[1m'; RESET='\033[0m'

SANDBOX="$(mktemp -d)"
cleanup() { [ -n "${SANDBOX:-}" ] && [ -d "$SANDBOX" ] && rm -rf "$SANDBOX"; }
trap cleanup EXIT

# inode of a path, as a bare integer. GNU stat: -c %i ("-f" there means
# filesystem status and prints junk); BSD/macOS stat: -f %i. Pick by platform,
# captured before the uname mock goes on PATH.
case "$(uname -s)" in
  Darwin) inode() { stat -f %i "$1"; } ;;
  *)      inode() { stat -c %i "$1"; } ;;
esac

# Inode of a path, pinned: a hard link keeps the old inode allocated so the
# filesystem cannot hand the same number to the replacement (ext4/tmpfs on
# Linux reuse a freed inode number at once, which made rm-then-cp look like an
# in-place overwrite).
PINS="$SANDBOX/pins"
mkdir -p "$PINS"
pin_inode() { ln "$1" "$(mktemp -u "$PINS/pin.XXXXXX")" && inode "$1"; }

printf '\n%b━━━ Installer file replacement (new inode) ━━━%b\n' "$BOLD" "$RESET"

# ── Mocks on a PATH prefix ───────────────────────────────────────────
MOCKBIN="$SANDBOX/mockbin"
mkdir -p "$MOCKBIN"
cat > "$MOCKBIN/uname" << 'EOF2'
#!/bin/bash
for a in "$@"; do
  [ "$a" = "-s" ] && printf 'Darwin\n'
  [ "$a" = "-m" ] && printf 'arm64\n'
done
exit 0
EOF2
cat > "$MOCKBIN/sysctl" << 'EOF2'
#!/bin/bash
echo 1
EOF2
cat > "$MOCKBIN/sudo" << 'EOF2'
#!/bin/bash
exit 0
EOF2
cat > "$MOCKBIN/codesign" << 'EOF2'
#!/bin/bash
exit 0
EOF2
# curl: serve $MOCK_TARBALL for any -o download.
cat > "$MOCKBIN/curl" << 'EOF2'
#!/bin/bash
out=""
while [ $# -gt 0 ]; do
  case "$1" in
    -o) out="$2"; shift 2 ;;
    *) shift ;;
  esac
done
[ -n "$out" ] && cp "$MOCK_TARBALL" "$out"
exit 0
EOF2
chmod +x "$MOCKBIN"/*

# Assert: each listed target changed inode vs $BEFORE_<n> and holds "$2" content.
# $1 = file, $2 = old inode, $3 = expected content
check_replaced() {
  local f="$1" old="$2" want="$3" new
  [ -f "$f" ] || { fail "missing after install: $f"; return 1; }
  new="$(inode "$f")"
  if [ "$new" = "$old" ]; then
    fail "inode unchanged (overwritten in place): $f"; return 1
  fi
  if [ "$(cat "$f")" != "$want" ]; then
    fail "wrong content in $f: $(cat "$f")"; return 1
  fi
  return 0
}

# ═════════════════════════════════════════════════════════════════════
# 1. scripts/package-install.sh
# ═════════════════════════════════════════════════════════════════════
begin "package-install.sh: replaces every target with a new inode"
P="$SANDBOX/pkg"
HOME_P="$P/home"; NSB_P="$P/nanosandbox"
mkdir -p "$P/bundle/bin" "$P/bundle/libs" "$P/bundle/guest-bin" "$HOME_P" \
         "$NSB_P/bin" "$NSB_P/libs" "$NSB_P/guest-bin"
cp "$PKG_INSTALLER" "$P/bundle/install.sh"
printf 'new-runtime\n'  > "$P/bundle/bin/nanosb-runtime"
printf 'new-gvproxy\n'  > "$P/bundle/bin/gvproxy"
printf 'new-dylib\n'    > "$P/bundle/libs/libkrunfw.5.dylib"
printf 'new-marker\n'   > "$P/bundle/libs/libkrunfw.docker-netfilter"
printf 'new-agent\n'    > "$P/bundle/guest-bin/exec-agent"
printf 'old\n' > "$NSB_P/bin/nanosb-runtime"
printf 'old\n' > "$NSB_P/bin/gvproxy"
printf 'old\n' > "$NSB_P/libs/libkrunfw.5.dylib"
printf 'old-marker\n' > "$NSB_P/libs/libkrunfw.docker-netfilter"
printf 'old\n' > "$NSB_P/guest-bin/exec-agent"

B_RT="$(pin_inode "$NSB_P/bin/nanosb-runtime")"
B_GV="$(pin_inode "$NSB_P/bin/gvproxy")"
B_LB="$(pin_inode "$NSB_P/libs/libkrunfw.5.dylib")"
B_AG="$(pin_inode "$NSB_P/guest-bin/exec-agent")"

if ! HOME="$HOME_P" NANOSB_HOME="$NSB_P" PATH="$MOCKBIN:$PATH" \
     bash "$P/bundle/install.sh" > "$P/out1" 2>&1; then
  fail "first install failed: $(tail -5 "$P/out1")"
elif check_replaced "$NSB_P/bin/nanosb-runtime"     "$B_RT" "new-runtime" \
  && check_replaced "$NSB_P/bin/gvproxy"            "$B_GV" "new-gvproxy" \
  && check_replaced "$NSB_P/libs/libkrunfw.5.dylib" "$B_LB" "new-dylib" \
  && check_replaced "$NSB_P/guest-bin/exec-agent"   "$B_AG" "new-agent"; then
  if [ "$(cat "$NSB_P/libs/libkrunfw.docker-netfilter")" != "new-marker" ]; then
    fail "netfilter marker was not installed"
  else
    ok
  fi
fi

begin "package-install.sh: re-run without marker exits 0, removes stale marker, still replaces"
rm -f "$P/bundle/libs/libkrunfw.docker-netfilter"
printf 'newer-runtime\n' > "$P/bundle/bin/nanosb-runtime"
B_RT="$(pin_inode "$NSB_P/bin/nanosb-runtime")"
if ! HOME="$HOME_P" NANOSB_HOME="$NSB_P" PATH="$MOCKBIN:$PATH" \
     bash "$P/bundle/install.sh" > "$P/out2" 2>&1; then
  fail "second install exited non-zero: $(tail -5 "$P/out2")"
elif [ -e "$NSB_P/libs/libkrunfw.docker-netfilter" ]; then
  fail "stale netfilter marker survived a bundle without one"
elif ! check_replaced "$NSB_P/bin/nanosb-runtime" "$B_RT" "newer-runtime"; then
  :
else
  ok
fi

# ═════════════════════════════════════════════════════════════════════
# 2. install-deps/install.sh (driven with a mocked curl serving a tarball)
# ═════════════════════════════════════════════════════════════════════
make_deps_tarball() { # $1 = tarball path, $2 = "marker" | "nomarker", $3 = tag
  local stage="$SANDBOX/stage-$3"
  mkdir -p "$stage/lib" "$stage/bin"
  printf 'deps-dylib-%s\n' "$3" > "$stage/lib/libkrunfw.5.dylib"
  printf 'deps-gvproxy-%s\n' "$3" > "$stage/bin/gvproxy"
  [ "$2" = "marker" ] && printf 'deps-marker\n' > "$stage/lib/libkrunfw.docker-netfilter"
  tar czf "$1" -C "$stage" lib bin
}

D="$SANDBOX/deps"
HOME_D="$D/home"; NSB_D="$D/nanosandbox"
mkdir -p "$HOME_D" "$NSB_D/libs" "$NSB_D/bin"
printf 'old\n' > "$NSB_D/libs/libkrunfw.5.dylib"
printf 'old\n' > "$NSB_D/bin/gvproxy"
printf 'old-marker\n' > "$NSB_D/libs/libkrunfw.docker-netfilter"

run_deps() { # $1 = tarball
  # The old name, NANOSANDBOX_HOME, is still accepted (NANOSB_HOME unset).
  env -u NANOSB_HOME HOME="$HOME_D" NANOSANDBOX_HOME="$NSB_D" DEPS_VERSION="v0.0.0-test" \
    MOCK_TARBALL="$1" PATH="$MOCKBIN:$PATH" bash "$DEPS_INSTALLER" > "$D/out" 2>&1
}

begin "install-deps/install.sh: replaces libkrunfw + gvproxy with new inodes, installs marker"
make_deps_tarball "$SANDBOX/deps1.tar.gz" marker one
B_LB="$(pin_inode "$NSB_D/libs/libkrunfw.5.dylib")"
B_GV="$(pin_inode "$NSB_D/bin/gvproxy")"
if ! run_deps "$SANDBOX/deps1.tar.gz"; then
  fail "install failed: $(tail -5 "$D/out")"
elif check_replaced "$NSB_D/libs/libkrunfw.5.dylib" "$B_LB" "deps-dylib-one" \
  && check_replaced "$NSB_D/bin/gvproxy"            "$B_GV" "deps-gvproxy-one"; then
  if [ "$(cat "$NSB_D/libs/libkrunfw.docker-netfilter")" != "deps-marker" ]; then
    fail "netfilter marker was not installed"
  else
    ok
  fi
fi

begin "install-deps/install.sh: re-run without marker exits 0, removes stale marker, still replaces"
make_deps_tarball "$SANDBOX/deps2.tar.gz" nomarker two
B_LB="$(pin_inode "$NSB_D/libs/libkrunfw.5.dylib")"
B_GV="$(pin_inode "$NSB_D/bin/gvproxy")"
if ! run_deps "$SANDBOX/deps2.tar.gz"; then
  fail "second install exited non-zero: $(tail -5 "$D/out")"
elif [ -e "$NSB_D/libs/libkrunfw.docker-netfilter" ]; then
  fail "stale netfilter marker survived a bundle without one"
elif check_replaced "$NSB_D/libs/libkrunfw.5.dylib" "$B_LB" "deps-dylib-two" \
  && check_replaced "$NSB_D/bin/gvproxy"            "$B_GV" "deps-gvproxy-two"; then
  ok
fi

# ═════════════════════════════════════════════════════════════════════
# 3. scripts/sdk/ensure-runtime.sh (the SDK provisioner; mocked curl)
# ═════════════════════════════════════════════════════════════════════
ENSURE="$ROOT/scripts/sdk/ensure-runtime.sh"
make_runtime_tarball() { # $1 = tarball path, $2 = "marker" | "nomarker", $3 = tag
  local stage="$SANDBOX/rt-stage-$3"
  mkdir -p "$stage/bin" "$stage/libs"
  printf '#!/bin/sh\n' > "$stage/bin/nanosb-runtime"
  chmod +x "$stage/bin/nanosb-runtime"
  printf 'rt-dylib-%s\n' "$3" > "$stage/libs/libkrunfw.5.dylib"
  [ "$2" = "marker" ] && printf 'rt-marker\n' > "$stage/libs/libkrunfw.docker-netfilter"
  tar czf "$1" -C "$stage" bin libs
}
run_ensure() { # $1 = install root, $2 = tarball
  HOME="$SANDBOX/rt-home" NANOSB_HOME="$1" NANOSB_VERSION="0.0.0-test" \
    MOCK_TARBALL="$2" PATH="$MOCKBIN:$PATH" bash "$ENSURE" > "$SANDBOX/rt-out" 2>&1
}
mkdir -p "$SANDBOX/rt-home"

begin "ensure-runtime.sh: bundle with marker installs it"
R1="$SANDBOX/rt1"
make_runtime_tarball "$SANDBOX/rt1.tar.gz" marker one
if ! run_ensure "$R1" "$SANDBOX/rt1.tar.gz"; then
  fail "provisioning failed: $(tail -5 "$SANDBOX/rt-out")"
elif [ "$(cat "$R1/libs/libkrunfw.docker-netfilter" 2>/dev/null)" != "rt-marker" ]; then
  fail "netfilter marker was not installed"
else
  ok
fi

begin "ensure-runtime.sh: bundle without marker removes a stale marker"
R2="$SANDBOX/rt2"
mkdir -p "$R2/libs"
printf 'stale-marker\n' > "$R2/libs/libkrunfw.docker-netfilter"
make_runtime_tarball "$SANDBOX/rt2.tar.gz" nomarker two
if ! run_ensure "$R2" "$SANDBOX/rt2.tar.gz"; then
  fail "provisioning failed: $(tail -5 "$SANDBOX/rt-out")"
elif [ ! -x "$R2/bin/nanosb-runtime" ] \
  || [ "$(cat "$R2/libs/libkrunfw.5.dylib")" != "rt-dylib-two" ]; then
  fail "runtime was not installed"
elif [ -e "$R2/libs/libkrunfw.docker-netfilter" ]; then
  fail "stale netfilter marker survived a bundle without one"
else
  ok
fi

# ═════════════════════════════════════════════════════════════════════
# 4. scripts/install.sh install_runtime_bundle (the curl | bash installer)
#
# The mocked curl serves the runtime tarball for every download, so the
# install-deps step gets a gzip as its "script" and fails soft: exactly the
# case where only install_runtime_bundle can drop a stale marker.
# ═════════════════════════════════════════════════════════════════════
CLI_INSTALLER="$ROOT/scripts/install.sh"
I="$SANDBOX/cli"
mkdir -p "$I/home"
printf '#!/bin/sh\n' > "$I/local-nanosb"
run_cli_install() { # $1 = install root, $2 = tarball
  HOME="$I/home" NANOSB_HOME="$1" NANOSB_VERSION="0.0.0-test" \
    DEPS_VERSION="v0.0.0-test" NANOSB_BINARY="$I/local-nanosb" \
    MOCK_TARBALL="$2" PATH="$MOCKBIN:$PATH" bash "$CLI_INSTALLER" > "$I/out" 2>&1
}

begin "install.sh: runtime bundle with marker installs it"
C1="$I/nsb1"
make_runtime_tarball "$SANDBOX/cli1.tar.gz" marker cli-one
if ! run_cli_install "$C1" "$SANDBOX/cli1.tar.gz"; then
  fail "install failed: $(tail -5 "$I/out")"
elif [ "$(cat "$C1/libs/libkrunfw.docker-netfilter" 2>/dev/null)" != "rt-marker" ]; then
  fail "netfilter marker was not installed"
else
  ok
fi

begin "install.sh: reinstall with a bundle without marker removes a stale marker (install-deps failed)"
C2="$I/nsb2"
mkdir -p "$C2/libs"
printf 'stale-marker\n' > "$C2/libs/libkrunfw.docker-netfilter"
make_runtime_tarball "$SANDBOX/cli2.tar.gz" nomarker cli-two
if ! run_cli_install "$C2" "$SANDBOX/cli2.tar.gz"; then
  fail "install failed: $(tail -5 "$I/out")"
elif ! grep -q 'dependency installer exited with an error' "$I/out"; then
  fail "install-deps step did not fail soft as this case needs: $(tail -5 "$I/out")"
elif [ "$(cat "$C2/libs/libkrunfw.5.dylib")" != "rt-dylib-cli-two" ]; then
  fail "runtime bundle was not installed"
elif [ -e "$C2/libs/libkrunfw.docker-netfilter" ]; then
  fail "stale netfilter marker survived a bundle without one"
else
  ok
fi

# ── Summary ──────────────────────────────────────────────────────────
printf '\n  Total:  %s\n' "$TESTS_RUN"
if [ "$TESTS_FAILED" -gt 0 ]; then
  printf '  %bFailed: %s%b\n' "$RED" "$TESTS_FAILED" "$RESET"
  exit 1
fi
printf '  %bAll installer replacement tests passed%b\n' "$GREEN" "$RESET"
