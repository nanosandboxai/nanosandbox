#!/bin/bash
# Nanosandbox Runtime Dependencies Installer
#
# Installs: libkrunfw (kernel firmware) + gvproxy (networking daemon)
#
# All files are installed under ~/.nanosandbox/ (no sudo required):
#   ~/.nanosandbox/libs/  — shared libraries (libkrunfw)
#   ~/.nanosandbox/bin/   — binaries (gvproxy)
#
# Usage:
#   curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-deps.sh | bash
#
# After install, open a new terminal (or run `source ~/.zshrc`) to pick up PATH.
#
# Environment variables:
#   DEPS_VERSION  - Version to install (default: latest)
#   NANOSB_HOME      - Base directory (default: ~/.nanosandbox; NANOSANDBOX_HOME
#                      is still accepted)
#   DEPS_BUNDLE   - A local deps-<os>-<arch>.tar.gz of that version, used
#                      instead of downloading it; checked like a download
#   NANOSB_CHECKSUMS - A local checksums file ("<sha256>  <name>" lines) used
#                      instead of the release's checksums.sha256
#
# The download is checked against the release's checksums.sha256; without a
# matching checksum nothing is installed and the exit code is 3.

set -euo pipefail

# ─── Configuration ───────────────────────────────────────────────────────────

GITHUB_REPO="nanosandboxai/nanosandbox"
# NANOSB_HOME is the name every nanosb component reads; NANOSANDBOX_HOME is
# still accepted (older docs and scripts).
NANOSANDBOX_HOME="${NANOSB_HOME:-${NANOSANDBOX_HOME:-$HOME/.nanosandbox}}"
export NANOSB_HOME="$NANOSANDBOX_HOME"
LIB_DIR="${NANOSANDBOX_HOME}/libs"
BIN_DIR="${NANOSANDBOX_HOME}/bin"

# ─── Helpers ─────────────────────────────────────────────────────────────────

if [ -t 1 ]; then
    GREEN=$'\033[0;32m'; YELLOW=$'\033[1;33m'
    RED=$'\033[0;31m'; BLUE=$'\033[0;34m'; NC=$'\033[0m'
else
    GREEN=""; YELLOW=""; RED=""; BLUE=""; NC=""
fi

info()    { printf '  %s\n' "$1"; }
success() { printf '  %s[OK]%s %s\n' "$GREEN" "$NC" "$1"; }
warn()    { printf '  %s[WARN]%s %s\n' "$YELLOW" "$NC" "$1"; }
error()   { printf '  %s[ERROR]%s %s\n' "$RED" "$NC" "$1" >&2; }
header()  { printf '\n%s==>%s %s\n' "$BLUE" "$NC" "$1"; }

# ─── Platform detection ──────────────────────────────────────────────────────

# Replace a file with a new inode (rm, then cp). Copying over an existing
# Mach-O in place keeps its inode, and macOS kills the next process that maps
# it with "Code Signature Invalid" (signature cached for the old contents).
replace_file() {
    rm -f "$2"
    cp "$1" "$2"
}

detect_platform() {
    local raw_os raw_arch
    raw_os="$(uname -s)"
    raw_arch="$(uname -m)"

    case "$raw_os" in
        Linux)  OS="linux" ;;
        Darwin) OS="darwin" ;;
        *)      error "Unsupported OS: $raw_os"; exit 1 ;;
    esac

    case "$raw_arch" in
        x86_64|amd64)  ARCH="amd64" ;;
        aarch64|arm64) ARCH="arm64" ;;
        *)             error "Unsupported architecture: $raw_arch"; exit 1 ;;
    esac

    PLATFORM="${OS}-${ARCH}"
}

# ─── Prerequisites ───────────────────────────────────────────────────────────

check_prerequisites() {
    header "Checking prerequisites"

    if [ "$OS" = "darwin" ]; then
        if ! sysctl -n kern.hv_support 2>/dev/null | grep -q 1; then
            error "Hypervisor.framework not available (Apple Silicon required)"
            exit 1
        fi
        success "Hypervisor.framework available"
    fi

    if [ "$OS" = "linux" ]; then
        if [ ! -e /dev/kvm ]; then
            error "/dev/kvm not found — KVM support required"
            info "Enable KVM in your kernel or BIOS settings"
            exit 1
        fi
        if [ ! -r /dev/kvm ] || [ ! -w /dev/kvm ]; then
            warn "/dev/kvm exists but is not accessible by current user"
            info "Run: sudo usermod -aG kvm $(whoami)"
        fi
        success "KVM available"
    fi

    command -v curl &>/dev/null || { error "curl is required but not installed"; exit 1; }
}

# ─── Version resolution ──────────────────────────────────────────────────────

# Resolve "latest" to the most recent release tag.
# Uses /releases/latest first (GitHub-sorted, honors "Set as latest release");
# falls back to /releases[0] for repos that only publish prereleases.
resolve_version() {
    if [ -n "${DEPS_VERSION:-}" ]; then
        VERSION="$DEPS_VERSION"
        info "Using specified version: $VERSION"
        return
    fi

    info "Resolving latest release tag..."

    local api="https://api.github.com/repos/${GITHUB_REPO}"
    local hdr="Accept: application/vnd.github+json"
    local resp tag

    # Try /releases/latest (stable + flagged-as-latest)
    resp="$(curl -fsSL -H "$hdr" "${api}/releases/latest" 2>&1)" || resp=""
    tag="$(printf '%s\n' "$resp" | sed -nE 's/.*"tag_name"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | head -n1)"
    # An SDK release marked as latest is not a product release.
    case "$tag" in sdk-*) tag="" ;; esac

    # Fall back to the newest product release in /releases (prerelease-only
    # repos). SDK releases (`sdk-v*`) have no runtime assets: skip them.
    if [ -z "$tag" ]; then
        resp="$(curl -fsSL -H "$hdr" "${api}/releases?per_page=30" 2>&1)" || resp=""
        tag="$(printf '%s\n' "$resp" | sed -nE 's/.*"tag_name"[[:space:]]*:[[:space:]]*"([^"]+)".*/\1/p' | grep -v '^sdk-' | head -n1)"
    fi

    if [ -z "$tag" ]; then
        error "Could not determine latest version from ${api}/releases"
        info "Set DEPS_VERSION=vX.Y.Z to pin a specific version"
        exit 1
    fi

    VERSION="$tag"
    info "Latest: $VERSION"
}

# ─── Download & install ──────────────────────────────────────────────────────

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

# Check a downloaded release asset; exits with 3 when it can't be verified.
verify() {  # <file> <asset> <work dir>
    local sums="${NANOSB_CHECKSUMS:-}" want got
    if [ -z "$sums" ]; then
        sums="$3/checksums.sha256"
        curl -fsSL -o "$sums" "https://github.com/${GITHUB_REPO}/releases/download/${VERSION}/checksums.sha256" || {
            error "Could not download checksums.sha256 of release ${VERSION}; refusing to install $2 unverified. Set NANOSB_CHECKSUMS to a file with its checksum."
            exit 3
        }
    elif [ ! -f "$sums" ]; then
        error "NANOSB_CHECKSUMS not found: $sums"
        exit 3
    fi
    want="$(expected_sha256 "$sums" "$2")"
    if [ -z "$want" ]; then
        error "No checksum for $2 of release ${VERSION}; refusing to install it. Set NANOSB_CHECKSUMS to a file with its checksum."
        exit 3
    fi
    got="$(sha256_of "$1")"
    if [ "$got" != "$want" ]; then
        error "Checksum mismatch for $2 (expected ${want}, got ${got}); refusing to install it."
        exit 3
    fi
    success "Checksum verified: $2"
}

download_and_install() {
    header "Installing dependencies for ${PLATFORM}"

    local bundle="deps-${PLATFORM}.tar.gz"
    local url="https://github.com/${GITHUB_REPO}/releases/download/${VERSION}/${bundle}"
    local tmpdir
    tmpdir="$(mktemp -d)"
    trap 'rm -rf "${tmpdir:-}"' EXIT

    if [ -n "${DEPS_BUNDLE:-}" ]; then
        info "Using ${DEPS_BUNDLE}"
        cp "$DEPS_BUNDLE" "${tmpdir}/${bundle}"
    else
        info "Downloading ${bundle}..."
        if ! curl -fsSL -o "${tmpdir}/${bundle}" "$url"; then
            error "Failed to download ${bundle}"
            info "URL: $url"
            info "Verify ${VERSION} has a ${PLATFORM} build at:"
            info "  https://github.com/${GITHUB_REPO}/releases/tag/${VERSION}"
            exit 1
        fi
    fi

    verify "${tmpdir}/${bundle}" "$bundle" "$tmpdir"

    info "Extracting..."
    tar xzf "${tmpdir}/${bundle}" -C "$tmpdir"

    header "Installing libkrunfw"
    mkdir -p "$LIB_DIR"
    if [ "$OS" = "darwin" ]; then
        for f in "$tmpdir"/lib/libkrunfw*.dylib; do
            replace_file "$f" "$LIB_DIR/$(basename "$f")"
        done
    else
        for f in "$tmpdir"/lib/libkrunfw*.so*; do
            replace_file "$f" "$LIB_DIR/$(basename "$f")"
        done
    fi
    # Marker proving the firmware has the Docker netfilter overlay (bridge
    # networking). Optional: older bundles lack it and bridge mode is then
    # reported as unsupported, so a stale marker from a previous install must
    # go with the firmware it described.
    # The audit overlay's marker (libkrunfw.activity-audit) is replaced by
    # libkrunfw.activity-ebpf and enables nothing: removed, never installed.
    rm -f "$LIB_DIR/libkrunfw.docker-netfilter" "$LIB_DIR/libkrunfw.activity-ebpf" "$LIB_DIR/libkrunfw.activity-audit"
    if [ -f "$tmpdir/lib/libkrunfw.docker-netfilter" ]; then
        cp "$tmpdir/lib/libkrunfw.docker-netfilter" "$LIB_DIR/"
    fi
    # Same for the eBPF kernel-sensor overlay (the `proc` monitoring layer).
    if [ -f "$tmpdir/lib/libkrunfw.activity-ebpf" ]; then
        cp "$tmpdir/lib/libkrunfw.activity-ebpf" "$LIB_DIR/"
    fi
    success "Installed to ${LIB_DIR}/"

    header "Installing gvproxy"
    mkdir -p "$BIN_DIR"
    replace_file "$tmpdir/bin/gvproxy" "$BIN_DIR/gvproxy"
    chmod +x "$BIN_DIR/gvproxy"
    success "Installed to ${BIN_DIR}/gvproxy"
}

# ─── /usr/local/bin symlink ──────────────────────────────────────────────────

# Symlinks ~/.nanosandbox/bin/gvproxy into /usr/local/bin so it's on PATH in
# every new terminal without rc-file edits. /usr/local/bin is on the default
# PATH on both macOS and Linux. Requires sudo; falls back silently if not
# available (PATH edits in check_path() still cover the user's shell).
install_symlink() {
    local target="${BIN_DIR}/gvproxy"
    local link="/usr/local/bin/gvproxy"

    header "Linking gvproxy into /usr/local/bin"

    if [ ! -d /usr/local/bin ]; then
        sudo mkdir -p /usr/local/bin 2>/dev/null || {
            warn "Could not create /usr/local/bin — skipping symlink"
            info "gvproxy still available at ${target}"
            return 0
        }
    fi

    if sudo -n true 2>/dev/null; then
        sudo ln -sf "$target" "$link"
        success "Linked ${link} → ${target}"
    else
        info "sudo password required to link gvproxy into /usr/local/bin"
        if sudo ln -sf "$target" "$link"; then
            success "Linked ${link} → ${target}"
        else
            warn "Skipped /usr/local/bin symlink — gvproxy available at ${target}"
            info "Add ${BIN_DIR} to PATH manually or re-run installer with sudo"
        fi
    fi
}

# ─── PATH check ──────────────────────────────────────────────────────────────

check_path() {
    case ":$PATH:" in
        *":$BIN_DIR:"*) return ;;
    esac

    header "Configuring PATH"

    local line="export PATH=\"${BIN_DIR}:\$PATH\""
    local added=false

    for rc in "$HOME/.zshrc" "$HOME/.bashrc" "$HOME/.bash_profile"; do
        [ -f "$rc" ] || continue
        if ! grep -qF "$BIN_DIR" "$rc" 2>/dev/null; then
            printf '\n# Added by Nanosandbox installer\n%s\n' "$line" >> "$rc"
            success "Added to $(basename "$rc")"
            added=true
        fi
    done

    if [ "$added" = false ]; then
        # No shell profile found — create .zshrc on macOS, .bashrc on Linux
        local default_rc="$HOME/.bashrc"
        [ "$OS" = "darwin" ] && default_rc="$HOME/.zshrc"
        printf '\n# Added by Nanosandbox installer\n%s\n' "$line" >> "$default_rc"
        success "Added to $(basename "$default_rc")"
    fi

    export PATH="${BIN_DIR}:$PATH"
    info "PATH updated for this session"
}

# ─── Summary ─────────────────────────────────────────────────────────────────

print_summary() {
    header "Installation complete"
    cat <<EOF
  libkrunfw  → ${LIB_DIR}/
  gvproxy    → ${BIN_DIR}/gvproxy
  symlink    → /usr/local/bin/gvproxy
  version    → ${VERSION}
  platform   → ${PLATFORM}
EOF

    if [ ! -L /usr/local/bin/gvproxy ]; then
        case ":$PATH:" in
            *":$BIN_DIR:"*) ;;
            *)
                echo ""
                info "Open a new terminal, or run 'source ~/.zshrc' to use ${BIN_DIR} in this one."
                ;;
        esac
    fi
}

# ─── Main ────────────────────────────────────────────────────────────────────

main() {
    echo "Nanosandbox Runtime Dependencies Installer"
    echo "=========================================="

    detect_platform
    info "Platform: ${PLATFORM}"

    check_prerequisites
    resolve_version
    download_and_install
    install_symlink
    check_path
    print_summary
}

main "$@"
