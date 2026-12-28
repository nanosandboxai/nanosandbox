#!/bin/bash
#
# Nanosandbox CLI Installer
#
# Installs the nanosb CLI binary, the runtime (helper + gvproxy + libkrunfw +
# exec-agent), and its runtime dependencies.
# Everything is installed under ~/.nanosandbox/ (no sudo required):
#
#   ~/.nanosandbox/bin/nanosb        — CLI binary
#   ~/.nanosandbox/bin/nanosb-runtime — slim SDK/helper runtime
#   ~/.nanosandbox/bin/gvproxy       — networking daemon
#   ~/.nanosandbox/libs/             — shared libraries (libkrunfw)
#   ~/.nanosandbox/guest-bin/exec-agent — in-guest exec agent
#
#   1. Installs the SDK runtime bundle (nanosb-runtime + gvproxy + libkrunfw +
#      exec-agent) from nanosandbox-runtime-<os>-<arch>.tar.gz
#   2. Installs runtime dependencies via install-deps (libkrunfw + gvproxy)
#   3. Downloads the nanosb binary
#   4. Codesigns on macOS (Hypervisor.framework entitlement)
#
# Interop with the SDK provisioner (scripts/sdk/ensure-runtime.sh): this
# installer and the SDK provisioner install the SAME runtime into the SAME
# $NANOSB_HOME (default ~/.nanosandbox), in the exact bundle layout
# (bin/nanosb-runtime, bin/gvproxy, libs/, guest-bin/exec-agent,
# entitlements.plist). Running either satisfies the other.
#
# Usage:
#   curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.sh | bash
#
# Environment variables:
#   NANOSB_VERSION   - CLI version to install (default: "latest")
#   DEPS_VERSION     - Dependencies version (default: "latest"). A release up to
#                      v0.4.0-rc5 brings an install-deps.sh that downloads its
#                      bundle again and does not check it
#   NANOSB_HOME      - Base directory (default: ~/.nanosandbox; NANOSANDBOX_HOME
#                      is still accepted)
#   NANOSB_BINARY    - Path to a local binary to install (skips download)
#   NANOSB_CHECKSUMS - A local checksums file ("<sha256>  <name>" lines) used
#                      instead of the release's checksums.sha256
#
# Everything is downloaded and checked against the release's checksums.sha256
# before anything is installed or run. A mismatch or a missing checksum ends the
# installation with exit code 3 and changes nothing.
#

set -eo pipefail

# ─── Configuration ───────────────────────────────────────────────────────────

NANOSB_VERSION="${NANOSB_VERSION:-latest}"
NANOSB_VERSION="${NANOSB_VERSION#v}"   # strip leading "v" — tags use v-prefix internally
DEPS_VERSION="${DEPS_VERSION:-latest}"
RELEASE_REPO="nanosandboxai/nanosandbox"
# NANOSB_HOME is the name every nanosb component reads; NANOSANDBOX_HOME is
# still accepted (older docs and scripts).
NANOSANDBOX_HOME="${NANOSB_HOME:-${NANOSANDBOX_HOME:-$HOME/.nanosandbox}}"
export NANOSB_HOME="$NANOSANDBOX_HOME"
INSTALL_DIR="${NANOSANDBOX_HOME}/bin"

# ─── Helpers ─────────────────────────────────────────────────────────────────

if [ -t 1 ]; then
    BLUE=$'\033[0;34m'; GREEN=$'\033[0;32m'; YELLOW=$'\033[1;33m'
    RED=$'\033[0;31m'; NC=$'\033[0m'
else
    BLUE=""; GREEN=""; YELLOW=""; RED=""; NC=""
fi

info()    { printf '  %s\n' "$1"; }
success() { printf '  %s[OK]%s %s\n' "$GREEN" "$NC" "$1"; }
warn()    { printf '  %s[WARN]%s %s\n' "$YELLOW" "$NC" "$1"; }
error()   { printf '  %s[ERROR]%s %s\n' "$RED" "$NC" "$1" >&2; exit 1; }
# A download that can't be verified ends the installation.
refuse()  { printf '  %s[ERROR]%s %s\n' "$RED" "$NC" "$1" >&2; exit 3; }
header()  { printf '\n%s==>%s %s\n' "$BLUE" "$NC" "$1"; }

# ─── Platform detection ──────────────────────────────────────────────────────

OS="$(uname -s)"
ARCH="$(uname -m)"

echo "Nanosandbox CLI Installer"
echo "========================="
info "Platform: ${OS} ${ARCH}"

# ─── Verified downloads ──────────────────────────────────────────────────────

WORK="$(mktemp -d)"
trap 'rm -rf "$WORK"' EXIT

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# Expected sha256 of <name> in a sha256sum-format file ("<hash>  ./<name>"
# or "<hash>  <name>", also in upper case or with Windows line ends); empty when
# there is no entry.
expected_sha256() {  # <checksums> <name>
    awk -v n="$2" '{ sub(/\r$/, ""); f = $2; sub(/^\*/, "", f); sub(/^\.\//, "", f); if (f == n) { print tolower($1); exit } }' "$1"
}

checksums_file() { printf '%s' "$WORK/checksums-${1//\//_}"; }  # <tag>

# Download a release asset and check it. Returns 1 when the release has no such
# asset (404); ends the installation when the download fails otherwise or can't
# be verified.
download_verified() {  # <tag> <asset> <file>
    local base="https://github.com/${RELEASE_REPO}/releases/download/$1"
    local status rc=0
    status="$(curl -fsSL -w '%{http_code}' "${base}/$2" -o "$3")" || rc=$?
    [[ $rc -eq 0 || "$status" != 404 ]] || return 1
    [[ $rc -eq 0 ]] || error "Could not download $2 of release $1 (curl exit code ${rc}); nothing was installed."

    local sums="${NANOSB_CHECKSUMS:-}"
    if [[ -n "$sums" ]]; then
        [[ -f "$sums" ]] || refuse "NANOSB_CHECKSUMS not found: $sums"
    else
        sums="$(checksums_file "$1")"
        [[ -f "$sums" ]] || curl -fsSL "${base}/checksums.sha256" -o "$sums" \
            || refuse "Could not download checksums.sha256 of release $1; refusing to install $2 unverified. Set NANOSB_CHECKSUMS to a file with its checksum."
    fi
    local want got
    want="$(expected_sha256 "$sums" "$2")"
    [[ -n "$want" ]] || refuse "No checksum for $2 of release $1; refusing to install it. Use the install.sh of that release, or set NANOSB_CHECKSUMS to a file with its checksum."
    got="$(sha256_of "$3")"
    [[ "$got" == "$want" ]] || refuse "Checksum mismatch for $2 (expected ${want}, got ${got}); refusing to install it."
}

# Resolve "latest" to the newest stable product release. SDK releases share
# this repository but are not product installers, so ignore `sdk-*` tags.
# Fall back to the newest non-SDK prerelease when no stable release exists.
resolve_latest_tag() {
    local tag
    tag="$(
        curl -fsSL \
            -H "Accept: application/vnd.github+json" \
            "https://api.github.com/repos/${RELEASE_REPO}/releases/latest" \
            2>/dev/null \
            | grep -m1 '"tag_name":' \
            | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/' \
            || true
    )"
    # An SDK release marked as latest is not a product release: fall back.
    if [[ -n "$tag" && "$tag" != sdk-* ]]; then
        printf '%s\n' "$tag"
        return 0
    fi

    curl -fsSL \
        -H "Accept: application/vnd.github+json" \
        "https://api.github.com/repos/${RELEASE_REPO}/releases" \
        2>/dev/null \
        | grep '"tag_name":' \
        | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/' \
        | grep -v '^sdk-' \
        | head -n 1
}

# ─── Downloads ───────────────────────────────────────────────────────────────

TAG=""       # release of the CLI and the runtime; empty when it is not known
DEPS_TAG=""  # release of the dependencies
RUNTIME_ASSET="" CLI_ASSET="" EXEC_AGENT_ASSET="" DEPS_ASSET=""

resolve_tags() {
    # GitHub's /releases/latest/ 404s when the newest release is a prerelease —
    # resolve a concrete tag (prerelease-aware) and download from the tagged URL.
    local latest=""
    if [[ "$NANOSB_VERSION" == "latest" || "$DEPS_VERSION" == "latest" ]]; then
        latest="$(resolve_latest_tag || true)"
        if [[ -n "$latest" ]]; then
            info "Resolved latest → ${latest}"
        else
            warn "Could not resolve latest release tag"
        fi
    fi
    if [[ "$NANOSB_VERSION" == "latest" ]]; then TAG="$latest"; else TAG="v${NANOSB_VERSION}"; fi
    if [[ "$DEPS_VERSION" == "latest" ]]; then DEPS_TAG="$latest"; else DEPS_TAG="$DEPS_VERSION"; fi
}

# Name this platform's release assets; empty where there is none.
name_assets() {
    case "${ARCH}" in
        arm64|aarch64) EXEC_AGENT_ASSET="exec-agent-aarch64" ;;
        x86_64|amd64)  EXEC_AGENT_ASSET="exec-agent-x86_64" ;;
    esac
    case "${OS}-${ARCH}" in
        Darwin-arm64)
            CLI_ASSET="nanosb"
            RUNTIME_ASSET="nanosandbox-runtime-darwin-arm64.tar.gz"
            DEPS_ASSET="deps-darwin-arm64.tar.gz" ;;
        Linux-x86_64|Linux-amd64)
            CLI_ASSET="nanosb-linux-amd64"
            RUNTIME_ASSET="nanosandbox-runtime-linux-x86_64.tar.gz"
            DEPS_ASSET="deps-linux-amd64.tar.gz" ;;
        Linux-aarch64|Linux-arm64)
            CLI_ASSET="nanosb-linux-arm64"
            RUNTIME_ASSET="nanosandbox-runtime-linux-arm64.tar.gz"
            DEPS_ASSET="deps-linux-arm64.tar.gz" ;;
    esac
}

# Download an asset to $WORK/<asset>, which then exists only if it was checked.
# A missing one is a warning: its step of the installation says what that means.
fetch() {  # <tag> <asset>
    [[ -n "$1" && -n "$2" ]] || return 0
    info "Downloading $2 ($1)..."
    if download_verified "$1" "$2" "$WORK/$2.part"; then
        mv "$WORK/$2.part" "$WORK/$2"
    else
        warn "Release $1 has no $2"
    fi
}

download_all() {
    header "Downloading"
    [[ -z "${NANOSB_BINARY:-}" || -f "$NANOSB_BINARY" ]] || error "NANOSB_BINARY not found: $NANOSB_BINARY"
    resolve_tags
    name_assets
    fetch "$TAG" "$RUNTIME_ASSET"
    fetch "$DEPS_TAG" install-deps.sh
    fetch "$DEPS_TAG" "$DEPS_ASSET"
    [[ -n "${NANOSB_BINARY:-}" ]] || fetch "$TAG" "$CLI_ASSET"
    [[ -f "${NANOSANDBOX_HOME}/agent_defaults.yaml" ]] || fetch "$TAG" agent_defaults.yaml
    [[ -n "${NANOSB_EXEC_AGENT:-}" ]] || fetch "$TAG" "$EXEC_AGENT_ASSET"

    [[ -z "${NANOSB_BINARY:-}" && ! -f "${NANOSB_EXEC_AGENT:-}" ]] || return 0
    local asset
    for asset in "$RUNTIME_ASSET" "$DEPS_ASSET" "$CLI_ASSET" "$EXEC_AGENT_ASSET"; do
        [[ -z "$asset" || ! -f "$WORK/$asset" ]] || return 0
    done
    error "There is nothing to install: no release was found for this computer. See https://github.com/${RELEASE_REPO}/releases"
}

# ─── Step 1: Runtime dependencies (libkrunfw + gvproxy) ──────────────────────

install_deps() {
    header "Installing runtime dependencies"

    if [[ ! -f "$WORK/install-deps.sh" || -z "$DEPS_ASSET" || ! -f "$WORK/$DEPS_ASSET" ]]; then
        warn "No runtime dependencies were downloaded"
        info "Install libkrunfw + gvproxy manually — see:"
        info "  https://github.com/${RELEASE_REPO}/releases"
        return 0
    fi

    # The bundle is here and checked: install-deps.sh need not download it.
    local sums="${NANOSB_CHECKSUMS:-$(checksums_file "$DEPS_TAG")}"

    info "Running dependency installer..."
    local rc=0
    DEPS_VERSION="$DEPS_TAG" DEPS_BUNDLE="$WORK/$DEPS_ASSET" NANOSB_CHECKSUMS="$sums" \
        NANOSANDBOX_HOME="$NANOSANDBOX_HOME" bash "$WORK/install-deps.sh" || rc=$?
    if [[ $rc -eq 0 ]]; then
        success "Runtime dependencies installed"
    elif [[ $rc -eq 3 ]]; then
        exit 3  # it could not verify its download, and said so
    else
        warn "dependency installer exited with an error"
        warn "Install libkrunfw + gvproxy manually if needed"
        warn "See: https://github.com/${RELEASE_REPO}/releases"
    fi
}

# ─── Step 2: Install nanosb binary ──────────────────────────────────────────

install_binary() {
    header "Installing nanosb binary"

    mkdir -p "$INSTALL_DIR"

    # Local-binary override (used by tests / dev installs)
    if [[ -n "${NANOSB_BINARY:-}" ]]; then
        info "Using local binary: $NANOSB_BINARY"
        rm -f "${INSTALL_DIR}/nanosb"  # new inode: see the Code Signature note in install-deps
        cp "$NANOSB_BINARY" "${INSTALL_DIR}/nanosb"
        chmod +x "${INSTALL_DIR}/nanosb"
        success "Installed at ${INSTALL_DIR}/nanosb"
        return 0
    fi

    if [[ -z "$CLI_ASSET" ]]; then
        warn "No pre-built binary for ${OS} ${ARCH}."
        info "Available pre-built targets: macOS arm64, Linux x86_64/arm64."
        info "For other platforms, build from source:"
        info "  git clone https://github.com/nanosandboxai/nanosandbox.git"
        info "  cd nanosandbox && cargo build --release -p nanosb-cli"
        return 0
    fi

    if command -v nanosb &>/dev/null; then
        success "nanosb already installed: $(nanosb --version 2>/dev/null || echo 'unknown')"
        [[ "$NANOSB_VERSION" == "latest" ]] && info "Reinstalling latest..."
    fi

    if [[ -f "$WORK/$CLI_ASSET" ]]; then
        # A new inode: see the Code Signature note in install-deps.
        cp "$WORK/$CLI_ASSET" "${INSTALL_DIR}/nanosb.new"
        mv -f "${INSTALL_DIR}/nanosb.new" "${INSTALL_DIR}/nanosb"
        chmod +x "${INSTALL_DIR}/nanosb"
        success "Installed at ${INSTALL_DIR}/nanosb"
    else
        warn "No nanosb binary was downloaded"
        info "Build from source instead — see project README"
    fi
}

# ─── Step 3: Install default config files ────────────────────────────────────

install_config() {
    header "Installing default configuration"

    local config_dir="${NANOSANDBOX_HOME}"
    mkdir -p "$config_dir"

    local dest="${config_dir}/agent_defaults.yaml"

    # Do not overwrite user-customized config.
    if [[ -f "$dest" ]]; then
        success "agent_defaults.yaml already exists (keeping user config)"
        return 0
    fi

    if [[ -f "$WORK/agent_defaults.yaml" ]]; then
        cp "$WORK/agent_defaults.yaml" "$dest"
        success "Installed at ${dest}"
    else
        warn "Using built-in defaults"
    fi
}

# ─── Step 4: Codesign (macOS only) ───────────────────────────────────────────

codesign_binary() {
    local binary_path="${INSTALL_DIR}/nanosb"

    if [[ ! -f "$binary_path" ]]; then
        for candidate in \
            "$(command -v nanosb 2>/dev/null || true)" \
            "./target/debug/nanosb" \
            "./target/release/nanosb"; do
            if [[ -n "$candidate" && -f "$candidate" ]]; then
                binary_path="$candidate"
                break
            fi
        done
    fi

    if [[ ! -f "$binary_path" ]]; then
        info "nanosb binary not found — skipping codesign"
        return 0
    fi

    # Only re-sign when necessary. Release binaries are Developer-ID signed and
    # notarized in CI with the hypervisor entitlement already applied — re-signing
    # one ad-hoc would STRIP the Developer ID signature and invalidate
    # notarization, so Gatekeeper blocks the primary install. Skip whenever the
    # binary is already validly signed with the hypervisor entitlement (a prior
    # dev re-sign also satisfies this). Only unsigned / ad-hoc / un-entitled
    # binaries (local dev builds) get re-signed ad-hoc with the entitlement.
    if codesign --verify --deep --strict "$binary_path" 2>/dev/null \
        && codesign -d --entitlements :- "$binary_path" 2>/dev/null \
            | grep -q 'com.apple.security.hypervisor'; then
        info "Already validly signed with com.apple.security.hypervisor — skipping re-sign"
        return 0
    fi

    local entitlements
    entitlements="$(mktemp /tmp/nanosb-entitlements.XXXXXX.plist)"
    cat > "$entitlements" << 'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>com.apple.security.hypervisor</key>
    <true/>
</dict>
</plist>
PLIST

    if codesign --entitlements "$entitlements" --force -s - "$binary_path" 2>/dev/null; then
        success "Signed with com.apple.security.hypervisor"
    else
        warn "codesign failed for $binary_path"
        info "Sign manually: codesign --entitlements <plist> --force -s - $binary_path"
    fi

    rm -f "$entitlements"
}

# ─── Step 5: exec-agent (guest binary) ───────────────────────────────────────

install_exec_agent() {
    header "Installing exec-agent"

    local dest_dir="${NANOSANDBOX_HOME}/guest-bin"
    local dest="${dest_dir}/exec-agent"
    mkdir -p "$dest_dir"

    if [[ -n "${NANOSB_EXEC_AGENT:-}" ]]; then
        [[ -f "$NANOSB_EXEC_AGENT" ]] || { warn "NANOSB_EXEC_AGENT not found: $NANOSB_EXEC_AGENT"; return 0; }
        cp -f "$NANOSB_EXEC_AGENT" "$dest"; chmod +x "$dest"
        success "Installed at ${dest}"
        return 0
    fi

    if [[ -z "$EXEC_AGENT_ASSET" ]]; then
        warn "No pre-built exec-agent for arch ${ARCH}"
        return 0
    fi

    if [[ -f "$WORK/$EXEC_AGENT_ASSET" ]]; then
        cp "$WORK/$EXEC_AGENT_ASSET" "${dest}.new"
        mv -f "${dest}.new" "$dest"
        chmod +x "$dest"
        success "Installed at ${dest}"
    else
        warn "No separate exec-agent was downloaded"
        [[ -f "$dest" ]] || info "Sandboxes need it at ${dest} to run."
    fi
}

# ─── Step 5b: SDK runtime bundle (helper + gvproxy + libkrunfw + exec-agent) ──
#
# Downloads the same `nanosandbox-runtime-<os>-<arch>.tar.gz` bundle the SDK
# provisioner (scripts/sdk/ensure-runtime.sh) auto-provisions, and unpacks it
# into $NANOSANDBOX_HOME. This guarantees the exact bundle layout
# (bin/nanosb-runtime, bin/gvproxy, libs/, guest-bin/exec-agent,
# entitlements.plist) so running either this installer or the SDK provisioner
# satisfies the other.

install_runtime_bundle() {
    header "Installing SDK runtime bundle"

    if [[ -z "$RUNTIME_ASSET" ]]; then
        warn "No SDK runtime bundle for ${OS} ${ARCH}."
        return 0
    fi
    if [[ ! -f "$WORK/$RUNTIME_ASSET" ]]; then
        warn "No SDK runtime bundle was downloaded"
        info "The CLI still installs; the helper/gvproxy/libs/exec-agent may be absent."
        return 0
    fi

    mkdir -p "$NANOSANDBOX_HOME"
    # A stale Docker-netfilter marker would keep bridge networking advertised
    # for firmware without the overlay; the bundle carries a fresh one when it
    # applies. Do not rely on install_deps for this: it can fail soft.
    # Same for the eBPF kernel-sensor marker; the replaced audit marker goes too.
    rm -f "$NANOSANDBOX_HOME/libs/libkrunfw.docker-netfilter" "$NANOSANDBOX_HOME/libs/libkrunfw.activity-ebpf" "$NANOSANDBOX_HOME/libs/libkrunfw.activity-audit"
    tar xzf "$WORK/$RUNTIME_ASSET" -C "$NANOSANDBOX_HOME"
    chmod +x "$NANOSANDBOX_HOME/bin/nanosb-runtime" 2>/dev/null || true
    chmod +x "$NANOSANDBOX_HOME/bin/gvproxy" 2>/dev/null || true
    chmod +x "$NANOSANDBOX_HOME/guest-bin/exec-agent" 2>/dev/null || true

    success "Installed SDK runtime bundle under ${NANOSANDBOX_HOME}"
}

# ─── /usr/local/bin symlink ──────────────────────────────────────────────────

# Symlinks ~/.nanosandbox/bin/nanosb into /usr/local/bin so it's on PATH in
# every new terminal without rc-file edits. /usr/local/bin is on the default
# PATH on both macOS and Linux. Requires sudo; falls back silently if not
# available (PATH edits below still cover the user's shell).
install_symlink() {
    local target="${INSTALL_DIR}/nanosb"
    local link="/usr/local/bin/nanosb"

    [ -f "$target" ] || return 0

    header "Linking nanosb into /usr/local/bin"

    if [ ! -d /usr/local/bin ]; then
        sudo mkdir -p /usr/local/bin 2>/dev/null || {
            warn "Could not create /usr/local/bin — skipping symlink"
            info "nanosb still available at ${target}"
            return 0
        }
    fi

    if sudo -n true 2>/dev/null; then
        sudo ln -sf "$target" "$link"
        success "Linked ${link} → ${target}"
    else
        info "sudo password required to link nanosb into /usr/local/bin"
        if sudo ln -sf "$target" "$link"; then
            success "Linked ${link} → ${target}"
        else
            warn "Skipped /usr/local/bin symlink — nanosb available at ${target}"
            info "Add ${INSTALL_DIR} to PATH manually or re-run installer with sudo"
        fi
    fi
}

# ─── Main ────────────────────────────────────────────────────────────────────

download_all
install_runtime_bundle
install_deps
install_binary
install_config
install_exec_agent
[[ "$OS" == "Darwin" ]] && { header "Codesigning nanosb"; codesign_binary; }
install_symlink

# PATH check — auto-configure if missing
if ! printf '%s' ":$PATH:" | grep -q ":${INSTALL_DIR}:"; then
    header "Configuring PATH"

    path_line="export PATH=\"${INSTALL_DIR}:\$PATH\""
    path_added=false

    for rc in "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile"; do
        [ -f "$rc" ] || continue
        if ! grep -qF "$INSTALL_DIR" "$rc" 2>/dev/null; then
            printf '\n# Added by Nanosandbox installer\n%s\n' "$path_line" >> "$rc"
            success "Added to $(basename "$rc")"
            path_added=true
        fi
    done

    if [ "$path_added" = false ]; then
        default_rc="$HOME/.bashrc"
        [ "$OS" = "Darwin" ] && default_rc="$HOME/.zshrc"
        printf '\n# Added by Nanosandbox installer\n%s\n' "$path_line" >> "$default_rc"
        success "Added to $(basename "$default_rc")"
    fi

    export PATH="${INSTALL_DIR}:$PATH"
    info "PATH updated for this session"
fi

# Summary
header "Installation complete"
case "$OS" in
    Darwin) backend="Hypervisor.framework (Apple Silicon)" ;;
    Linux)  backend="KVM" ;;
    *)      backend="$OS" ;;
esac
cat <<EOF
  nanosb        → ${INSTALL_DIR}/nanosb
  nanosb-runtime → ${NANOSANDBOX_HOME}/bin/nanosb-runtime
  symlink       → /usr/local/bin/nanosb
  libkrunfw     → ${NANOSANDBOX_HOME}/libs/
  gvproxy       → ${INSTALL_DIR}/gvproxy
  exec-agent    → ${NANOSANDBOX_HOME}/guest-bin/exec-agent
  backend       → ${backend}

  Run 'nanosb doctor' to verify the installation.
EOF

# If neither the /usr/local/bin symlink nor the current PATH includes nanosb,
# remind the user to reload their shell rc.
if [ ! -L /usr/local/bin/nanosb ] && ! printf '%s' ":$PATH:" | grep -q ":${INSTALL_DIR}:"; then
    echo ""
    info "To start using nanosb in this terminal, run:"
    echo ""
    echo "    source ~/.zshrc"
    echo ""
fi
