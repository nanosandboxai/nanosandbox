#!/bin/bash
# Install build dependencies on Ubuntu/Debian (apt-get)
#
# Works in both container mode (root by default) and GitHub-hosted runners
# (non-root "runner" user that needs sudo).
set -euo pipefail

export DEBIAN_FRONTEND=noninteractive

# Use sudo when not running as root
if [ "$(id -u)" -eq 0 ]; then
    SUDO=""
else
    SUDO="sudo"
fi

PACKAGES=(
    build-essential
    curl
    ca-certificates
    git
    python3
    python3-pyelftools
    bc
    flex
    bison
    libelf-dev
    pkg-config
    libssl-dev
    cpio
    libclang-dev
    gcc-aarch64-linux-gnu
    libc6-dev-arm64-cross
)

# Only what is missing: a self-hosted runner that has it all needs no sudo.
MISSING=()
for package in "${PACKAGES[@]}"; do
    status="$(dpkg-query -W -f='${db:Status-Status}' "$package" 2>/dev/null || true)"
    [ "$status" = "installed" ] || MISSING+=("$package")
done
if [ "${#MISSING[@]}" -gt 0 ]; then
    echo "Installing: ${MISSING[*]}"
    $SUDO apt-get update
    $SUDO apt-get install -y --no-install-recommends "${MISSING[@]}"
fi

# Install Go from upstream (distro golang-go is too old for deps)
if ! command -v go >/dev/null 2>&1 || ! go version 2>/dev/null | grep -qE 'go1\.(2[4-9]|[3-9])'; then
    curl -fsSL "https://go.dev/dl/go1.24.0.linux-amd64.tar.gz" | $SUDO tar -C /usr/local -xzf -
    export PATH="/usr/local/go/bin:$PATH"
    echo 'export PATH="/usr/local/go/bin:$PATH"' >> "$HOME/.bashrc"
fi

# Install Rust via rustup
if ! command -v rustc &>/dev/null; then
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y --default-toolchain stable
    # shellcheck disable=SC1091
    source "$HOME/.cargo/env"
    # The next steps of a workflow job are other shells.
    if [ -n "${GITHUB_PATH:-}" ]; then
        echo "$HOME/.cargo/bin" >> "$GITHUB_PATH"
    fi
fi

echo "Build dependencies installed (apt)"
