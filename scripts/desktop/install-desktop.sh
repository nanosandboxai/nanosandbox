#!/bin/bash
#
# Nanosandbox Desktop Installer
#
# Installs the Nanosandbox desktop app from a GitHub release, checksum-verified.
# No sudo (except the opt-in .deb path on Linux, which says so first).
#
#   macOS arm64:  Nanosandbox.app → /Applications (when writable by you,
#                 else ~/Applications). curl sets no quarantine flag and the
#                 installer removes one if present, so the ad-hoc signed app
#                 opens without the Gatekeeper "Open Anyway" step.
#   Linux x86_64: the AppImage → ${XDG_DATA_HOME:-~/.local/share}/nanosandbox-desktop/
#                 plus ~/.local/bin/nanosandbox-desktop, a menu entry and an icon.
#                 NANOSB_DESKTOP_FORMAT=deb installs the .deb with apt instead.
#
# The app installs its own runtime into $NANOSB_HOME/desktop/runtime/<version>/
# on first launch. This installer never writes into $NANOSB_HOME and never
# touches the CLI's files ($NANOSB_HOME/bin, libs, guest-bin).
#
# Usage:
#   curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | bash
#
# Environment variables:
#   NANOSB_VERSION            - version to install, with or without a leading v
#                               (default: the latest product release)
#   RELEASE_REPO              - GitHub repository (default: nanosandboxai/nanosandbox)
#   NANOSB_DESKTOP_APPS_DIR   - macOS: folder to install Nanosandbox.app into
#   NANOSB_DESKTOP_FORMAT     - Linux: appimage (default) or deb
#   NANOSB_DESKTOP_ASSET      - a local .dmg / .AppImage / .deb used instead of
#                               downloading (local builds, tests)
#   NANOSB_DESKTOP_CHECKSUMS  - a local checksums-desktop.sha256 used instead of
#                               downloading
#   NANOSB_DESKTOP_ICON       - Linux: a local icon PNG (with NANOSB_DESKTOP_ASSET)
#   NANOSB_DESKTOP_SKIP_VERIFY=1 - skip the sha256 check; only together with
#                               NANOSB_DESKTOP_ASSET (a local build)
#   NANOSB_DESKTOP_OS / NANOSB_DESKTOP_ARCH - TEST-ONLY platform override
#                               (uname -s / uname -m values)
#

set -euo pipefail

# ─── Configuration ───────────────────────────────────────────────────────────

NANOSB_VERSION="${NANOSB_VERSION:-latest}"
NANOSB_VERSION="${NANOSB_VERSION#v}"
RELEASE_REPO="${RELEASE_REPO:-nanosandboxai/nanosandbox}"
FORMAT="${NANOSB_DESKTOP_FORMAT:-appimage}"
APP_NAME="Nanosandbox.app"
APP_ID="ai.nanosandbox.desktop"
CHECKSUMS_ASSET="checksums-desktop.sha256"
ICON_ASSET="nanosandbox-desktop-icon.png"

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
header()  { printf '\n%s==>%s %s\n' "$BLUE" "$NC" "$1"; }

# ─── Platform detection ──────────────────────────────────────────────────────

OS="${NANOSB_DESKTOP_OS:-$(uname -s)}"
ARCH="${NANOSB_DESKTOP_ARCH:-$(uname -m)}"
case "$OS" in
    darwin|Darwin) OS="Darwin" ;;
    linux|Linux)   OS="Linux" ;;
esac

echo "Nanosandbox Desktop Installer"
echo "============================="
info "Platform: ${OS} ${ARCH}"

case "${OS}-${ARCH}" in
    Darwin-arm64|Darwin-aarch64)
        PLATFORM="macos"; ASSET="nanosandbox-desktop-darwin-arm64.dmg" ;;
    Darwin-*)
        error "The desktop app is not available for Intel Macs (${ARCH}) yet; it needs Apple Silicon." ;;
    Linux-x86_64|Linux-amd64)
        PLATFORM="linux"
        case "$FORMAT" in
            appimage) ASSET="nanosandbox-desktop-linux-amd64.AppImage" ;;
            deb)      ASSET="nanosandbox-desktop-linux-amd64.deb" ;;
            *)        error "NANOSB_DESKTOP_FORMAT must be appimage or deb (got: ${FORMAT})" ;;
        esac ;;
    Linux-*)
        error "The desktop app is not available for Linux ${ARCH} yet; it is built for x86_64 only." ;;
    *)
        error "The desktop app is not available for ${OS} ${ARCH}." ;;
esac

# ─── Workspace ───────────────────────────────────────────────────────────────

WORK="$(mktemp -d "${TMPDIR:-/tmp}/nanosb-desktop.XXXXXX")"
chmod 700 "$WORK"
MOUNT_POINT=""
STAGED=""
cleanup() {
    if [[ -n "$MOUNT_POINT" ]]; then
        hdiutil detach -quiet "$MOUNT_POINT" 2>/dev/null \
            || hdiutil detach -quiet -force "$MOUNT_POINT" 2>/dev/null || true
    fi
    if [[ -n "$STAGED" && -e "$STAGED" ]]; then
        rm -rf "$STAGED"
    fi
    rm -rf "$WORK"
}
trap cleanup EXIT

# ─── Version + download ──────────────────────────────────────────────────────

# Newest stable product release: a tag of `v` and a digit. Other releases share
# the repository (`sdk-v*`, `windows-deps-v*`, `desktop-stable`). Falls back to
# the newest product prerelease.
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
    if [[ "$tag" =~ ^v[0-9] ]]; then
        printf '%s\n' "$tag"
        return 0
    fi

    curl -fsSL \
        -H "Accept: application/vnd.github+json" \
        "https://api.github.com/repos/${RELEASE_REPO}/releases" \
        2>/dev/null \
        | grep '"tag_name":' \
        | sed -E 's/.*"tag_name": *"([^"]+)".*/\1/' \
        | grep -E '^v[0-9]' \
        | head -n 1 \
        || true
}

TAG=""
resolve_tag() {
    if [[ "$NANOSB_VERSION" == "latest" ]]; then
        TAG="$(resolve_latest_tag)"
        [[ -n "$TAG" ]] || error "Could not resolve the latest release of ${RELEASE_REPO}; set NANOSB_VERSION."
        info "Resolved latest → ${TAG}"
    else
        TAG="v${NANOSB_VERSION}"
        info "Version: ${TAG}"
    fi
}

download() {  # <asset> <dest>
    local url="https://github.com/${RELEASE_REPO}/releases/download/${TAG}/$1"
    curl -fsSL "$url" -o "$2"
}

# A failed download of <asset>: says so plainly when the release doesn't have
# it. Asks for the HTTP status again: curl's exit code for a 404 varies
# (22 or 56, by version and protocol).
download_failed() {  # <asset> <what to say otherwise>
    local status
    status="$(curl -sIL -o /dev/null -w '%{http_code}' \
        "https://github.com/${RELEASE_REPO}/releases/download/${TAG}/$1" 2>/dev/null || true)"
    if [[ "$status" == "404" ]]; then
        error "Release ${TAG} has no $1; this release may come without the desktop app. Pick a release that lists it (https://github.com/${RELEASE_REPO}/releases) and set NANOSB_VERSION."
    fi
    error "$2"
}

sha256_of() {
    if command -v sha256sum >/dev/null 2>&1; then
        sha256sum "$1" | awk '{print $1}'
    else
        shasum -a 256 "$1" | awk '{print $1}'
    fi
}

# Expected sha256 of <name> in a sha256sum-format file ("<hash>  ./<name>"
# or "<hash>  <name>"); empty when there is no entry.
expected_sha256() {  # <checksums> <name>
    awk -v n="$2" '{ f = $2; sub(/^\*/, "", f); sub(/^\.\//, "", f); if (f == n) { print $1; exit } }' "$1"
}

verify() {  # <file> <asset name> <checksums file>
    local want got
    want="$(expected_sha256 "$3" "$2")"
    [[ -n "$want" ]] || error "${CHECKSUMS_ASSET} has no entry for $2; refusing to install it."
    got="$(sha256_of "$1")"
    if [[ "$got" != "$want" ]]; then
        error "Checksum mismatch for $2 (expected ${want}, got ${got}); refusing to install it."
    fi
    success "Checksum verified: $2"
}

fetch_asset() {
    header "Downloading ${ASSET}"
    local skip="${NANOSB_DESKTOP_SKIP_VERIFY:-0}"
    if [[ "$skip" == "1" && -z "${NANOSB_DESKTOP_ASSET:-}" ]]; then
        error "NANOSB_DESKTOP_SKIP_VERIFY=1 is only allowed with NANOSB_DESKTOP_ASSET (a local build)."
    fi

    ASSET_FILE="$WORK/$ASSET"
    if [[ -n "${NANOSB_DESKTOP_ASSET:-}" ]]; then
        [[ -f "$NANOSB_DESKTOP_ASSET" ]] || error "NANOSB_DESKTOP_ASSET not found: $NANOSB_DESKTOP_ASSET"
        info "Using local file: $NANOSB_DESKTOP_ASSET"
        cp "$NANOSB_DESKTOP_ASSET" "$ASSET_FILE"
    else
        resolve_tag
        download "$ASSET" "$ASSET_FILE" || download_failed "$ASSET" "Could not download ${ASSET} from release ${TAG}."
    fi

    CHECKSUMS_FILE="$WORK/$CHECKSUMS_ASSET"
    if [[ "$skip" == "1" ]]; then
        warn "NANOSB_DESKTOP_SKIP_VERIFY=1: the checksum of ${NANOSB_DESKTOP_ASSET} is NOT verified."
        CHECKSUMS_FILE=""
        return 0
    fi
    if [[ -n "${NANOSB_DESKTOP_CHECKSUMS:-}" ]]; then
        [[ -f "$NANOSB_DESKTOP_CHECKSUMS" ]] || error "NANOSB_DESKTOP_CHECKSUMS not found: $NANOSB_DESKTOP_CHECKSUMS"
        cp "$NANOSB_DESKTOP_CHECKSUMS" "$CHECKSUMS_FILE"
    elif [[ -n "${NANOSB_DESKTOP_ASSET:-}" ]]; then
        error "NANOSB_DESKTOP_ASSET needs NANOSB_DESKTOP_CHECKSUMS (or NANOSB_DESKTOP_SKIP_VERIFY=1 for a local build)."
    else
        download "$CHECKSUMS_ASSET" "$CHECKSUMS_FILE" \
            || download_failed "$CHECKSUMS_ASSET" "Could not download ${CHECKSUMS_ASSET} from release ${TAG}; refusing to install unverified files."
    fi
    verify "$ASSET_FILE" "$ASSET" "$CHECKSUMS_FILE"
}

# ─── macOS ───────────────────────────────────────────────────────────────────

pick_apps_dir() {
    if [[ -n "${NANOSB_DESKTOP_APPS_DIR:-}" ]]; then
        mkdir -p "$NANOSB_DESKTOP_APPS_DIR"
        APPS_DIR="$NANOSB_DESKTOP_APPS_DIR"
    elif [[ -w /Applications ]]; then
        APPS_DIR="/Applications"
    else
        APPS_DIR="$HOME/Applications"
        mkdir -p "$APPS_DIR"
    fi
}

plist_value() {  # <Info.plist> <key>
    /usr/libexec/PlistBuddy -c "Print :$2" "$1" 2>/dev/null || true
}

install_macos() {
    pick_apps_dir
    local dest="$APPS_DIR/$APP_NAME"

    header "Installing ${APP_NAME} into ${APPS_DIR}"

    # Refuse while the installed copy runs: replacing a running bundle breaks it.
    if [[ -d "$dest" ]]; then
        local exe
        exe="$(plist_value "$dest/Contents/Info.plist" CFBundleExecutable)"
        if [[ -n "$exe" ]] && pgrep -f "$dest/Contents/MacOS/$exe" >/dev/null 2>&1; then
            error "Nanosandbox is running. Quit it (Nanosandbox → Quit), then run this installer again."
        fi
    fi

    MOUNT_POINT="$WORK/mnt"
    mkdir -p "$MOUNT_POINT"
    hdiutil attach -nobrowse -readonly -noautoopen -quiet -mountpoint "$MOUNT_POINT" "$ASSET_FILE" \
        || { MOUNT_POINT=""; error "Could not open ${ASSET} (hdiutil attach failed)."; }
    [[ -d "$MOUNT_POINT/$APP_NAME" ]] || error "${ASSET} does not contain ${APP_NAME}."

    # Stage next to the destination (same volume) so the swap is two renames.
    STAGED="$APPS_DIR/.${APP_NAME}.new.$$"
    rm -rf "$STAGED"
    ditto "$MOUNT_POINT/$APP_NAME" "$STAGED"
    hdiutil detach -quiet "$MOUNT_POINT" 2>/dev/null || hdiutil detach -quiet -force "$MOUNT_POINT" 2>/dev/null || true
    MOUNT_POINT=""

    xattr -dr com.apple.quarantine "$STAGED" 2>/dev/null || true

    codesign --verify --deep --strict "$STAGED" 2>"$WORK/codesign.err" \
        || error "The app's code signature does not verify: $(tr '\n' ' ' < "$WORK/codesign.err")"
    if ! codesign -d --entitlements - --xml "$STAGED" 2>/dev/null | grep -q com.apple.security.hypervisor; then
        warn "The app is not signed with the hypervisor entitlement (com.apple.security.hypervisor);"
        warn "it cannot start sandboxes. Use an official release build."
    fi

    # Can the app's helper, signed as it is, load the VM firmware? macOS can
    # refuse it with every file in place, and then no sandbox starts. Checked
    # before the swap, so a bad build never replaces a working app.
    local helper="$STAGED/Contents/MacOS/nanosb-runtime"
    if [[ ! -x "$helper" ]]; then
        error "${ASSET} is incomplete: the app has no nanosb-runtime."
    fi
    if ! NANOSB_RUNTIME_DIR="$STAGED/Contents/Resources/runtime" \
            "$helper" internal-check-firmware </dev/null >/dev/null 2>"$WORK/firmware.err"; then
        error "This build cannot start sandboxes on this Mac, so it was not installed: $(tr '\n' ' ' < "$WORK/firmware.err")"
    fi

    local old="$APPS_DIR/.${APP_NAME}.old.$$"
    if [[ -e "$dest" ]]; then
        mv "$dest" "$old"
    fi
    if ! mv "$STAGED" "$dest"; then
        [[ -e "$old" ]] && mv "$old" "$dest"
        error "Could not move the new app into ${dest}."
    fi
    STAGED=""
    rm -rf "$old"
    success "Installed ${dest}"

    local other
    for other in /Applications "$HOME/Applications"; do
        if [[ "$other" != "$APPS_DIR" && -d "$other/$APP_NAME" ]]; then
            warn "Another copy is at ${other}/${APP_NAME}; remove it so the right one opens."
        fi
    done

    INSTALLED_SUMMARY="  App: ${dest}"
    if [[ "$APPS_DIR" == "/Applications" ]]; then
        OPEN_HINT="open -a Nanosandbox    (or Launchpad / Spotlight: Nanosandbox)"
    else
        OPEN_HINT="open \"${dest}\"    (or Spotlight: Nanosandbox)"
    fi
}

# ─── Linux ───────────────────────────────────────────────────────────────────

check_kvm() {
    if [[ ! -e /dev/kvm ]]; then
        warn "/dev/kvm is missing: enable virtualization (KVM) on this machine, or sandboxes cannot start."
    elif [[ ! -r /dev/kvm || ! -w /dev/kvm ]]; then
        warn "/dev/kvm is not readable and writable by you. Fix:"
        info "  sudo usermod -aG kvm \$USER"
        info "  then log out and back in."
    fi
}

has_fuse2() {
    if command -v ldconfig >/dev/null 2>&1 && ldconfig -p 2>/dev/null | grep -q 'libfuse\.so\.2'; then
        return 0
    fi
    local d
    for d in /lib /usr/lib /lib64 /usr/lib64 /lib/x86_64-linux-gnu /usr/lib/x86_64-linux-gnu; do
        compgen -G "$d/libfuse.so.2*" >/dev/null 2>&1 && return 0
    done
    return 1
}

fetch_icon() {  # sets ICON_FILE (empty when there is none)
    ICON_FILE=""
    if [[ -n "${NANOSB_DESKTOP_ASSET:-}" ]]; then
        if [[ -n "${NANOSB_DESKTOP_ICON:-}" ]]; then
            [[ -f "$NANOSB_DESKTOP_ICON" ]] || error "NANOSB_DESKTOP_ICON not found: $NANOSB_DESKTOP_ICON"
            ICON_FILE="$NANOSB_DESKTOP_ICON"
        fi
        return 0
    fi
    # A release older than this installer has no icon asset: go on without it.
    if [[ -z "$(expected_sha256 "$CHECKSUMS_FILE" "$ICON_ASSET")" ]]; then
        warn "This release has no ${ICON_ASSET}; the menu entry gets no icon."
        return 0
    fi
    if ! download "$ICON_ASSET" "$WORK/$ICON_ASSET"; then
        warn "Could not download ${ICON_ASSET}; the menu entry gets no icon."
        return 0
    fi
    verify "$WORK/$ICON_ASSET" "$ICON_ASSET" "$CHECKSUMS_FILE"
    ICON_FILE="$WORK/$ICON_ASSET"
}

place_file() {  # <src> <dest> <mode>: copy beside, then rename over (atomic)
    local tmp
    tmp="$(dirname "$2")/.$(basename "$2").new.$$"
    cp "$1" "$tmp"
    chmod "$3" "$tmp"
    mv -f "$tmp" "$2"
}

install_linux_appimage() {
    local data="${XDG_DATA_HOME:-$HOME/.local/share}"
    local app_dir="$data/nanosandbox-desktop"
    local appimage="$app_dir/Nanosandbox.AppImage"
    local bin_dir="$HOME/.local/bin"
    local link="$bin_dir/nanosandbox-desktop"
    local desktop_file="$data/applications/${APP_ID}.desktop"
    local icon_file="$data/icons/hicolor/256x256/apps/${APP_ID}.png"

    header "Installing the AppImage"
    mkdir -p "$app_dir" "$bin_dir" "$data/applications"
    place_file "$ASSET_FILE" "$appimage" 0755
    success "Installed ${appimage}"

    ln -sfn "$appimage" "$link"
    success "Linked ${link}"

    fetch_icon
    if [[ -n "$ICON_FILE" ]]; then
        mkdir -p "$(dirname "$icon_file")"
        place_file "$ICON_FILE" "$icon_file" 0644
        success "Installed icon ${icon_file}"
    fi

    local entry="$WORK/${APP_ID}.desktop"
    cat > "$entry" <<EOF
[Desktop Entry]
Type=Application
Name=Nanosandbox
Comment=Run AI coding agents in hardware-isolated microVM sandboxes
Exec=${appimage} %U
Icon=${APP_ID}
Terminal=false
Categories=Development;
EOF
    place_file "$entry" "$desktop_file" 0644
    success "Added menu entry ${desktop_file}"
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$data/applications" >/dev/null 2>&1 || true
    fi

    if ! has_fuse2; then
        warn "FUSE 2 (libfuse2) seems missing; AppImages need it to run. Install it with:"
        info "  sudo apt install libfuse2      (Ubuntu 24.04 and later: sudo apt install libfuse2t64)"
    fi
    case ":${PATH}:" in
        *":${bin_dir}:"*) ;;
        *) warn "${bin_dir} is not on your PATH; add it to run nanosandbox-desktop from a shell." ;;
    esac

    INSTALLED_SUMMARY="  AppImage:   ${appimage}
  Command:    ${link}
  Menu entry: ${desktop_file}"
    OPEN_HINT="nanosandbox-desktop    (or Nanosandbox in your applications menu)"
}

install_linux_deb() {
    header "Installing the .deb package"
    command -v apt-get >/dev/null 2>&1 || error "apt-get not found: the .deb needs a Debian/Ubuntu system (use the AppImage instead)."
    local pkg="nanosandbox"
    if command -v dpkg-deb >/dev/null 2>&1; then
        pkg="$(dpkg-deb -f "$ASSET_FILE" Package 2>/dev/null || echo nanosandbox)"
    fi
    info "This runs, with sudo (you may be asked for your password):"
    info "  sudo apt-get install -y ./${ASSET}"
    (cd "$WORK" && sudo apt-get install -y "./${ASSET}") || error "apt-get install failed."
    success "Installed package ${pkg}"
    INSTALLED_SUMMARY="  Package: ${pkg} (remove with: sudo apt-get remove ${pkg})"
    OPEN_HINT="Nanosandbox in your applications menu"
}

# ─── Main ────────────────────────────────────────────────────────────────────

INSTALLED_SUMMARY=""
OPEN_HINT=""
fetch_asset
if [[ "$PLATFORM" == "macos" ]]; then
    install_macos
else
    if [[ "$FORMAT" == "deb" ]]; then
        install_linux_deb
    else
        install_linux_appimage
    fi
    header "Checking KVM"
    check_kvm
fi

echo ""
echo "${GREEN}Nanosandbox Desktop installed.${NC}"
echo ""
echo "$INSTALLED_SUMMARY"
echo ""
echo "  Open it:  ${OPEN_HINT}"
echo ""
echo "  On first launch the app checks this computer and installs its runtime"
echo "  (into \$NANOSB_HOME/desktop, default ~/.nanosandbox/desktop)."
echo "  Uninstall: curl -fsSL https://github.com/${RELEASE_REPO}/releases/latest/download/uninstall-desktop.sh | bash"
echo ""
