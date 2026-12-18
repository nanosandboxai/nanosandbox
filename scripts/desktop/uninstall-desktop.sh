#!/bin/bash
#
# Nanosandbox Desktop Uninstaller
#
# Removes what install-desktop.sh installed:
#   macOS: Nanosandbox.app from /Applications and ~/Applications
#          (only from NANOSB_DESKTOP_APPS_DIR when that is set)
#   Linux: the AppImage, ~/.local/bin/nanosandbox-desktop, the menu entry and
#          the icon; a .deb install is removed with apt (the command is printed)
#
# It stops nothing: quit the app first. Running sandboxes keep running.
#
# The app's own data, $NANOSB_HOME/desktop (its runtime copy, settings,
# secret store), is kept unless PURGE_DESKTOP_DATA=1 (or you answer yes at the
# prompt). The shared data (sandboxes, images, volumes) and the CLI's files
# ($NANOSB_HOME/bin, libs, guest-bin) are never removed.
#
# Usage:
#   curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.sh | bash
#
# Environment variables:
#   PURGE_DESKTOP_DATA=1|0    - remove / keep $NANOSB_HOME/desktop without asking
#   NANOSB_HOME               - default ~/.nanosandbox (NANOSANDBOX_HOME accepted)
#   NANOSB_DESKTOP_APPS_DIR   - macOS: remove Nanosandbox.app from this folder only
#                               (the folder install-desktop.sh was given)
#   NANOSB_DESKTOP_OS         - TEST-ONLY platform override (uname -s value)
#

set -euo pipefail

APP_NAME="Nanosandbox.app"
APP_ID="ai.nanosandbox.desktop"
NANOSB_HOME="${NANOSB_HOME:-${NANOSANDBOX_HOME:-$HOME/.nanosandbox}}"
DESKTOP_DATA="$NANOSB_HOME/desktop"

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

OS="${NANOSB_DESKTOP_OS:-$(uname -s)}"
case "$OS" in
    darwin|Darwin) OS="Darwin" ;;
    linux|Linux)   OS="Linux" ;;
esac

echo "Nanosandbox Desktop Uninstaller"
echo "==============================="

REMOVED=0

# ─── macOS ───────────────────────────────────────────────────────────────────

uninstall_macos() {
    header "Removing ${APP_NAME}"
    local dirs=(/Applications "$HOME/Applications")
    if [[ -n "${NANOSB_DESKTOP_APPS_DIR:-}" ]]; then
        dirs=("$NANOSB_DESKTOP_APPS_DIR")
    fi
    local d app exe
    for d in "${dirs[@]}"; do
        app="$d/$APP_NAME"
        [[ -d "$app" ]] || continue
        exe="$(/usr/libexec/PlistBuddy -c "Print :CFBundleExecutable" "$app/Contents/Info.plist" 2>/dev/null || true)"
        if [[ -n "$exe" ]] && pgrep -f "$app/Contents/MacOS/$exe" >/dev/null 2>&1; then
            error "Nanosandbox is running from ${app}. Quit it (Nanosandbox → Quit), then run this again."
        fi
        if [[ ! -w "$d" ]]; then
            warn "No permission to remove ${app}; move it to the Trash in Finder."
            continue
        fi
        rm -rf "$app"
        success "Removed ${app}"
        REMOVED=$((REMOVED + 1))
    done
}

# ─── Linux ───────────────────────────────────────────────────────────────────

uninstall_linux() {
    local data="${XDG_DATA_HOME:-$HOME/.local/share}"
    local app_dir="$data/nanosandbox-desktop"
    local appimage="$app_dir/Nanosandbox.AppImage"
    local link="$HOME/.local/bin/nanosandbox-desktop"
    local desktop_file="$data/applications/${APP_ID}.desktop"
    local icon_file="$data/icons/hicolor/256x256/apps/${APP_ID}.png"

    header "Removing the AppImage install"
    # The symlink only when it is ours (points at our AppImage).
    if [[ -L "$link" && "$(readlink "$link")" == "$appimage" ]]; then
        rm -f "$link"
        success "Removed ${link}"
        REMOVED=$((REMOVED + 1))
    fi
    local f
    for f in "$appimage" "$desktop_file" "$icon_file"; do
        if [[ -e "$f" ]]; then
            rm -f "$f"
            success "Removed ${f}"
            REMOVED=$((REMOVED + 1))
        fi
    done
    rmdir "$app_dir" 2>/dev/null || true
    if command -v update-desktop-database >/dev/null 2>&1; then
        update-desktop-database "$data/applications" >/dev/null 2>&1 || true
    fi

    # A .deb install (Tauri names the package after the product: nanosandbox).
    # shellcheck disable=SC2016 # ${Status} is a dpkg-query format field
    if command -v dpkg-query >/dev/null 2>&1 \
        && dpkg-query -W -f='${Status}' nanosandbox 2>/dev/null | grep -q 'install ok installed'; then
        warn "The .deb package is installed. Remove it with:"
        info "  sudo apt-get remove nanosandbox"
    fi
}

# ─── App data ($NANOSB_HOME/desktop) ─────────────────────────────────────────

purge_data() {
    [[ -d "$DESKTOP_DATA" ]] || return 0
    local answer="${PURGE_DESKTOP_DATA:-}"
    if [[ -z "$answer" ]]; then
        if (exec </dev/tty) 2>/dev/null; then
            printf '\n  Also remove the app data in %s (its runtime copy, settings and secret store)? [y/N] ' "$DESKTOP_DATA"
            read -r answer </dev/tty || answer=""
        else
            answer="0"
        fi
    fi
    case "$answer" in
        1|y|Y|yes|YES) ;;
        *)
            info "Kept the app data in ${DESKTOP_DATA} (PURGE_DESKTOP_DATA=1 removes it)."
            return 0 ;;
    esac
    # Its helper runs from the runtime copy in there: leave it while it runs.
    if pgrep -f "$DESKTOP_DATA/runtime/" >/dev/null 2>&1; then
        warn "The app's runtime is still running from ${DESKTOP_DATA}; kept the app data."
        info "Stop its sandboxes and run this again with PURGE_DESKTOP_DATA=1."
        return 0
    fi
    rm -rf "$DESKTOP_DATA"
    success "Removed ${DESKTOP_DATA}"
}

case "$OS" in
    Darwin) uninstall_macos ;;
    Linux)  uninstall_linux ;;
    *)      error "Unsupported platform: ${OS}" ;;
esac

if [[ "$REMOVED" -eq 0 ]]; then
    info "No desktop app install found."
fi

purge_data

echo ""
echo "${GREEN}Nanosandbox Desktop uninstalled.${NC}"
echo "  Shared data in ${NANOSB_HOME} (sandboxes, images, volumes) and the CLI are kept."
echo ""
