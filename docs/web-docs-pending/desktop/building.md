<!-- target: content/docs/desktop/building.md -->
# Building & packaging

## From source

Requirements: Rust 1.94, Node 22; on Linux the WebKitGTK stack:

```bash
sudo apt-get install -y libwebkit2gtk-4.1-dev libsoup-3.0-dev \
  libjavascriptcoregtk-4.1-dev librsvg2-dev libayatana-appindicator3-dev
```

```bash
git clone https://github.com/nanosandboxai/nanosandbox.git
cd nanosandbox
npm --prefix desktop ci
npm --prefix desktop run tauri dev
```

A development build has no bundled runtime; install the CLI (or point
`NANOSB_RUNTIME_BIN` at a `nanosb-runtime`) so the app can find one.

Tests:

```bash
cargo test -p nanosb-desktop           # Rust core
npm --prefix desktop test              # component tests (Vitest)
npm --prefix desktop run test:e2e      # screen flows (Playwright, test-only IPC stub)
```

## Installers

The installers embed the SDK runtime bundle
(`nanosandbox-runtime-<os>-<arch>.tar.gz`): `nanosb-runtime` and `gvproxy` as
sidecars next to the app executable, `libkrunfw`, the guest `exec-agent` and
`entitlements.plist` as resources.

```bash
# Stage the runtime (a bundle tarball, or an installed ~/.nanosandbox)
scripts/desktop/bundle-sidecars.sh dist/nanosandbox-runtime-darwin-arm64.tar.gz

# macOS: .app + .dmg (ad-hoc signed with the hypervisor entitlement)
APPLE_SIGNING_IDENTITY=- npm --prefix desktop run tauri -- build \
  --config src-tauri/tauri.bundle.conf.json --bundles app,dmg -- --profile desktop-release

# Linux: .deb + .AppImage
npm --prefix desktop run tauri -- build \
  --config src-tauri/tauri.bundle.conf.json --bundles deb,appimage -- --profile desktop-release
```

On Windows (Git Bash, Rust 1.100.1) the input is
`nanosandbox-runtime-windows-amd64.zip` or an installed
`%USERPROFILE%\.nanosandbox`. All runtime files stay together, as in the
Windows install layout: `nanosb-runtime.exe` and `gvproxy.exe` as sidecars,
`krun.dll`, `libkrunfw.dll`, `krun-init` and `exec-agent` under the
resources' `runtime\bin\`; the app installs them all into
`%USERPROFILE%\.nanosandbox\desktop\runtime\<version>\bin` and runs the
runtime from there (never `%USERPROFILE%\.nanosandbox\bin`, which is the CLI's).

```bash
scripts/desktop/bundle-sidecars.sh dist/nanosandbox-runtime-windows-amd64.zip
# Windows: per-user NSIS setup .exe (unsigned)
npm --prefix desktop run tauri -- build \
  --config src-tauri/tauri.bundle.conf.json --bundles nsis -- --profile desktop-release
```

## Release signing

Every `v*` release builds the macOS `.dmg`, the Linux `.deb` / `.AppImage` and
the Windows `nanosandbox-desktop-windows-amd64-setup.exe` (per-user NSIS
installer; it fetches the WebView2 bootstrapper only when WebView2 is
missing). The Windows installer is not signed yet. macOS signing is driven by
repository secrets:

| Secret | Purpose |
|---|---|
| `APPLE_CERTIFICATE`, `APPLE_CERTIFICATE_PASSWORD` | Developer ID signing (hardened runtime) of the app, its sidecars and libkrunfw |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | Notarization and stapling of the `.dmg` |

Without them the release is ad-hoc signed and not notarized, and the workflow
says so.

The release also carries the desktop installer scripts `install-desktop.sh`
and `uninstall-desktop.sh` (Windows: `install-desktop.ps1` and
`uninstall-desktop.ps1`) and the Linux menu icon
`nanosandbox-desktop-icon.png`, all listed in `checksums-desktop.sha256`.

A maintainer can exercise every build job, the desktop ones included, without
publishing: run the Release workflow by hand with `dry_run` set
(`gh workflow run release.yml --ref <branch> -f dry_run=true`, optionally
`-f version=X.Y.Z`); the installers stay as the run's artifacts.

## Size budgets

| Artifact | Budget | Measured (0.3.0) |
|---|---|---|
| App binary | ≤ 25 MB (Windows ≤ 22 MB) | 13.2 MiB macOS arm64 (`desktop-release`; 19.5 MiB with `release`), Linux 21.8 MiB (`release`), 19.5 MiB Windows x64 |
| `.dmg` incl. runtime | ≤ 40 MB | 26.1 MiB |
| Windows `-setup.exe` incl. runtime | ≤ 40 MB | 21.7 MiB |
