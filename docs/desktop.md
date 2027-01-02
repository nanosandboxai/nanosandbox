# Nanosandbox Desktop

Nanosandbox Desktop is a native app (Tauri 2 + Lit + xterm.js) for running
and watching AI coding agents in nanosandbox microVMs: agent panes as tabs
(the default, like the TUI) or an auto-tiling grid, with the TUI's slash
commands, a Sandboxes table with a detail drawer, Images,
Volumes, Secrets, Settings, a top strip with its own window controls and project switcher, a New sandbox sheet
and a ⌘K command palette. It is a **protocol
client only**: it never links libkrun (`scripts/check-no-ffi.sh
nanosb-desktop`) and talks to the same `nanosb-runtime` helper and sandbox
supervisors as the TUI and the SDKs.

Design spec (the source of these rules):
[`docs/superpowers/specs/2026-12-07-desktop-app-design.md`](superpowers/specs/2026-12-07-desktop-app-design.md).
Binding visual spec: `desktop/design/sketches/`; parity screenshots:
[`desktop/design/parity/`](../desktop/design/parity/README.md).

> **Superseded design.** The earlier prototype's design document,
> `desktop/DESIGN.md` on the `feature/project-session-launcher-72` branch
> (Tauri + Lit + xterm.js over SSH, built on the never-merged
> `command-core`/`pane-core`/`terminal-core`/`upload-core` crates), is
> **superseded** by the spec above and this page. Its visual tokens and keymap
> were carried over; its backend was not. That branch is left unchanged.

## Platforms

| Platform | Status |
|---|---|
| macOS Apple Silicon (arm64) | Supported. Release artifact: `.dmg` |
| Linux x86_64 | Supported (WebKitGTK 4.1). Release artifacts: `.deb`, `.AppImage` |
| Linux arm64, macOS x86_64 | Not built by the release pipeline |
| Windows 11 x64 | Supported ([Windows](#windows)). Release artifact: `nanosandbox-desktop-windows-amd64-setup.exe` (NSIS, per-user, unsigned). Verified on a Windows 11 x64 test machine: the installer, the bundled runtime's install and update in `$NANOSB_HOME\bin` (`nanosb-desktop --self-check`), microVM sandboxes end to end through the desktop core (create, terminal, skills/MCP Apply, MCP proxy from the guest, kill, remove) and the installed app's GUI, checked interactively (2026-12-18). Since then the runtime moved into the version folder `$NANOSB_HOME\desktop\runtime\<version>\bin` (as on macOS and Linux); that layout is to be re-verified on the test machine. No in-app updates on Windows yet |

## Install

The main channel is the desktop installer script, published with every
release as `install-desktop.sh`
([`scripts/desktop/install-desktop.sh`](../scripts/desktop/install-desktop.sh)):

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | bash
```

It resolves the release (`NANOSB_VERSION`, with or without a leading `v`,
else the newest product release, skipping `sdk-*` tags; `RELEASE_REPO`
overrides the repository), downloads into a private temp folder, and checks the
asset's sha256 against the release's `checksums-desktop.sha256`: a mismatch
or a missing entry stops it before anything is installed. A release without
the desktop files (any before 0.4.0) is named as such. It never uses
`sudo` (except the `.deb` path below), never writes under `$NANOSB_HOME`
(the app installs its runtime on first launch) and never touches the CLI's
files.

- **macOS (Apple Silicon only):** mounts the `.dmg` read-only, copies
  `Nanosandbox.app` with `ditto` to a staging folder beside the destination
  and swaps it in with two renames (the old copy is removed after). The
  destination is `NANOSB_DESKTOP_APPS_DIR`, else `/Applications` when you can
  write to it, else `~/Applications`. A download with `curl` carries no
  quarantine flag; the script removes one if present, so the ad-hoc signed
  app opens without a Gatekeeper prompt. It checks `codesign --verify --deep
  --strict` (failure stops the install, the old app stays) and warns when the
  hypervisor entitlement is missing. While the installed app runs, it refuses
  and asks you to quit it. Open with `open -a Nanosandbox`.
- **Linux (x86_64 only):** the AppImage goes to
  `${XDG_DATA_HOME:-~/.local/share}/nanosandbox-desktop/Nanosandbox.AppImage`
  (mode 0755, written beside and renamed over), with a symlink
  `~/.local/bin/nanosandbox-desktop`, a menu entry
  `…/applications/ai.nanosandbox.desktop.desktop` and the icon
  `…/icons/hicolor/256x256/apps/ai.nanosandbox.desktop.png` (the release asset
  `nanosandbox-desktop-icon.png`, verified like the app). It warns when FUSE 2
  (`libfuse2`) seems missing. `NANOSB_DESKTOP_FORMAT=deb` installs the
  `.deb` instead with `sudo apt-get install -y ./…deb`, printed before it
  runs. In both cases it checks `/dev/kvm` and, when it is missing or not
  readable and writable, prints the app's fix (`sudo usermod -aG kvm $USER`,
  then log out and back in) as a note.

- **Windows 11 x64:** the same channel is `install-desktop.ps1`
  ([`scripts/desktop/install-desktop.ps1`](../scripts/desktop/install-desktop.ps1)),
  in PowerShell as your normal user (no admin):

  ```powershell
  powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.ps1 | iex"
  ```

  If that URL answers 404 (GitHub's "latest" release can be an `sdk-v*` one),
  use the versioned form, e.g.
  `irm https://github.com/nanosandboxai/nanosandbox/releases/download/v0.4.0/install-desktop.ps1 | iex`.

  It takes the same `NANOSB_VERSION`, `RELEASE_REPO`, `NANOSB_DESKTOP_ASSET`,
  `NANOSB_DESKTOP_CHECKSUMS` and `NANOSB_DESKTOP_SKIP_VERIFY` (also as
  `-Version`, `-Repo`, `-Asset`, `-Checksums`, `-SkipVerify` when run as a
  file), refuses anything but Windows 11 (build 22000 or later) on x64 (Arm64
  is refused with a plain message), downloads
  `nanosandbox-desktop-windows-amd64-setup.exe` and checks it against
  `checksums-desktop.sha256` like the shell script (first reading the
  release's asset list from the GitHub API, so a release without the Windows
  installer is named as such; when the API can't be read it goes on to the
  download, and a dropped connection is retried once), then runs the NSIS
  installer silently (`/S`, per user, no admin) and waits for it. It finds
  the installed app through its uninstall entry
  (`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nanosandbox`:
  `DisplayIcon`, else `InstallLocation`) and fails if the exe is not there.
  `Invoke-WebRequest` writes no Mark-of-the-Web, so the unsigned installer
  runs **without the SmartScreen prompt** a browser download gets (a local
  `NANOSB_DESKTOP_ASSET` is unblocked after its checksum passed). While the
  installed app runs, it refuses and asks you to quit it (the silent NSIS
  installer would close it). When the Windows Hypervisor Platform feature is
  off (`Win32_OptionalFeature`, no admin needed) it prints
  `Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All`
  and, as `install.ps1` does, asks whether to run it in a separate elevated
  window, only when a person is at an interactive console
  (`-EnableHypervisorPlatform No`, or `NANOSB_DESKTOP_ENABLE_WHP=No` under
  `iex`, skips the question; there is no `Yes`); it never elevates on its own, and a declined or failed administrator
  prompt only warns (the app stays installed). Failures throw, so
  `powershell -File` / `-c` exit with 1. Under `iex` the script runs in your
  session's scope, so it sets `$ErrorActionPreference`, `$ProgressPreference`
  and strict mode only inside its main function: your session keeps its own.
  It runs on Windows PowerShell 5.1 (TLS 1.2 turned on for the download) and
  PowerShell 7.
  `NANOSB_DESKTOP_ARCH` / `NANOSB_DESKTOP_WINBUILD` are test-only overrides.

Local builds and tests use `NANOSB_DESKTOP_ASSET` (a local file instead of the
download) with `NANOSB_DESKTOP_CHECKSUMS` (a local checksums file), or
`NANOSB_DESKTOP_SKIP_VERIFY=1` (only with `NANOSB_DESKTOP_ASSET`; it warns).
`NANOSB_DESKTOP_OS` / `NANOSB_DESKTOP_ARCH` are test-only platform overrides.
The tests are [`test/test_desktop_installer.sh`](../test/test_desktop_installer.sh)
(CI job `desktop-installer`, Ubuntu and macOS). On Windows,
[`test/desktop-installer.Tests.ps1`](../test/desktop-installer.Tests.ps1)
(Pester 5: checksum lines, release tags and URLs, the platform check, the
uninstall entry) and
[`test/test_desktop_installer.ps1`](../test/test_desktop_installer.ps1) (a
real install and uninstall of a freshly built `-setup.exe`: a checksum
mismatch and Arm64 refused, the exe and the HKCU entry present and then gone,
nothing written into `$NANOSB_HOME`, the app data kept unless `-RemoveData`,
the CLI's `bin\` untouched; one more cycle the documented way, Windows
PowerShell 5.1 with the script piped into `iex`, checking that the caller's
session keeps its preferences and strict mode) run in CI's `desktop-windows`
(`checks-desktop.yml`, stub runtime) and
release's `build-desktop-windows` (the release installer).

`uninstall-desktop.sh` removes `Nanosandbox.app` from `/Applications` and
`~/Applications` (only from `NANOSB_DESKTOP_APPS_DIR` when set), or the
AppImage, symlink, menu entry and icon; for a `.deb` it prints
`sudo apt-get remove nanosandbox` (Tauri names the package after the
product). It stops nothing: it refuses while the app runs, and running
sandboxes keep running. `PURGE_DESKTOP_DATA=1` (or *yes* at its prompt)
also removes `$NANOSB_HOME/desktop` (the app's runtime copy, settings and
secret store), not while the app's runtime still runs from there; the shared
data (sandboxes, images, volumes) and the CLI's files are never removed.

On Windows, `uninstall-desktop.ps1` (`powershell -ExecutionPolicy Bypass -c
"irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.ps1 | iex"`)
runs the app's NSIS uninstaller silently, found through the same HKCU entry
(`UninstallString`), in place (`/S _?=<install folder>`, so it is waited
for), then removes the uninstaller and the empty folder and checks the entry
and the exe are gone. It refuses while the app runs. The app data follows the
shell script: kept unless `-RemoveData` or `PURGE_DESKTOP_DATA=1` (or *yes*
at its prompt), then only `$NANOSB_HOME\desktop`, not while the app's
runtime still runs from there.

Or download an installer from the GitHub release (`v<VERSION>`):

- macOS: `nanosandbox-desktop-darwin-arm64.dmg` — drag **Nanosandbox** to
  Applications and run it from there (a helper started from a mounted `.dmg`
  keeps that image busy until it exits). A `.dmg` downloaded in a browser is
  quarantined, and the app is not notarized (it is signed with the project's
  self-signed certificate, not an Apple Developer ID), so the first
  launch is blocked: open *System Settings → Privacy & Security* and click
  **Open Anyway**.
- Linux: `nanosandbox-desktop-linux-amd64.deb` (`sudo apt install ./…deb`) or
  `nanosandbox-desktop-linux-amd64.AppImage` (`chmod +x`, run). `/dev/kvm`
  must exist and be readable and writable, as for the CLI; the app checks it
  before it starts the runtime and gives the fix (`sudo usermod -aG kvm
  $USER`, then log out and back in).
- Windows 11 x64: `nanosandbox-desktop-windows-amd64-setup.exe` — a per-user
  installer (no administrator rights; it installs into
  `%LOCALAPPDATA%\Nanosandbox` and registers under `HKCU`). It downloads and
  runs Microsoft's WebView2 bootstrapper when WebView2 is missing (Windows 11
  ships it). The machine needs what the CLI needs: virtualization on in the
  firmware and the Windows Hypervisor Platform feature (see
  [`windows.md`](windows.md)); the startup screen runs the same machine
  checks as `nanosb doctor`.

The app **bundles the runtime** (`nanosb-runtime`, `gvproxy`, `libkrunfw`,
`exec-agent`) and manages it: it copies it into its own folder,
`$NANOSB_HOME/desktop/runtime/<version>/`, starts it, and restarts it if it
stops; no separate install is needed. It is a separate installation from the
CLI's (`scripts/install.sh`): the app never writes or uses the CLI's runtime
files (`$NANOSB_HOME/bin`, `libs`, `guest-bin`, `entitlements.plist`), and
its helper listens on its own socket. Sandboxes and images are shared (see
[Runtime](#runtime)).

The macOS release is signed with the project's **self-signed code-signing
certificate** (`APPLE_CERTIFICATE`, see Packaging → Release), with the
hypervisor entitlement and the hardened runtime, and is **not notarized**
(that needs a paid Apple Developer ID). Gatekeeper therefore blocks the first
launch of a `.dmg` downloaded in a browser until it is allowed in *System
Settings → Privacy & Security* (or the quarantine attribute is removed with
`xattr -dr com.apple.quarantine /Applications/Nanosandbox.app`);
`install-desktop.sh` and in-app updates set no quarantine flag. Unlike an
ad-hoc signature, the certificate gives every release the same identity, so
macOS keeps the app's keychain access and permissions across updates. Without
the secrets the release is ad-hoc signed.

The Windows installer is **not signed** yet (no Authenticode certificate):
Microsoft Defender SmartScreen shows "Windows protected your PC" for a file
downloaded in a browser; choose *More info → Run anyway*. Check the file
against `checksums-desktop.sha256` from the same release first.
`install-desktop.ps1` downloads with `Invoke-WebRequest`, which marks
nothing as from the internet, so SmartScreen does not ask.

## Build and run from source

Requirements: Rust 1.101.0, Node 22, and on Linux the WebKitGTK stack
(`libwebkit2gtk-4.1-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev
librsvg2-dev libayatana-appindicator3-dev`). On Windows: the MSVC build
tools, WebView2 (part of Windows 11) and Git for Windows (Git Bash runs
`bundle-sidecars.sh`).

```bash
npm --prefix ui ci                        # the linked UI kit (file:../ui) first
npm --prefix desktop ci
npm --prefix desktop run tauri dev        # app + vite dev server (hot reload)

# Tests
cargo test -p nanosb-desktop              # Rust core (no VM)
npm --prefix desktop test                 # Vitest (components)
npm --prefix desktop run test:e2e         # Playwright, vite + test-only IPC stub (no Tauri, no VM); Chromium + WebKit (field/overlay specs)
npm --prefix desktop run build            # type-check + production frontend build
```

A dev build has no bundled runtime (and sets no `NANOSB_RUNTIME_DIR`): it
uses an installed one (`NANOSB_RUNTIME_BIN`, `$NANOSB_HOME/bin`, `PATH`) or,
with none, shows
"Runtime needs attention" with the reason. It installs no runtime files
either: a scratch `NANOSB_HOME` (e.g. `~/.nanosandbox-dev`) needs them
beside the helper — `guest-bin/exec-agent`, `libs/libkrunfw.5.dylib`
(`libkrunfw.so.5` on Linux) and `bin/gvproxy`, copied from an installed
runtime (`~/.nanosandbox`) or put there by `scripts/install.sh` — or the app
shows "Sandboxes cannot start: The runtime files are incomplete: …" and New
sandbox refuses to create.

### UI kit

The app's controls are moving onto **`@nanosandbox/ui`** (`ui/` at the repo
root): the shared design tokens (`ui/src/tokens.css`) and small `nsb-*` Lit
components (buttons, fields, select, switch, checkbox, segmented control,
slider, card, section, divider and `nsb-row`, which encodes the
label-left / control-right rule). `desktop/package.json` depends on it as
`file:../ui`; Vite dedupes Lit so the app keeps a single Lit, and CI and the
release jobs install `ui/` before `desktop/`. As screens migrate they import
the kit's TypeScript sources through Vite, one component entry at a time
(`@nanosandbox/ui/button`, …), because the app still defines a few `nsb-*`
tags of its own. The kit has its own tests, gallery (`npm --prefix ui run
dev`, then `/gallery.html`) and a 32 KB gz size gate; see
[`ui/README.md`](../ui/README.md). Its visual reference is
`desktop/design/sketches/ui-kit.html`. The UI rules (row rule, icons, tokens,
motion, copy) are in [`desktop-ui.md`](desktop-ui.md).

### Packaging

The bundle config is a separate Tauri config merged at build time
(`desktop/src-tauri/tauri.bundle.conf.json`), so plain `cargo build` /
`cargo test` never need the sidecar files.

The app icon set in `desktop/src-tauri/icons/` (PNG sizes, `icon.icns`,
`icon.ico`; the window and dock icon) is generated from the brand logo
`desktop/src/assets/logo.svg`, which the empty Workspace, Settings → About and
the WebView favicon also show. After changing the logo, regenerate it from
`desktop/` with `npx tauri icon src/assets/logo.svg -o <tmp>` and copy the
desktop files (`icon.png`, `32x32.png`, `64x64.png`, `128x128.png`,
`128x128@2x.png`, `icon.icns`, `icon.ico`) into `src-tauri/icons/`.

```bash
# 1. Stage the runtime: an SDK runtime bundle tarball (scripts/sdk/build-runtime-bundle.sh)
#    or a directory with the same layout (e.g. an installed $NANOSB_HOME).
scripts/desktop/bundle-sidecars.sh dist/nanosandbox-runtime-darwin-arm64.tar.gz

# 2. Build the installers (macOS: app,dmg; Linux: deb,appimage).
APPLE_SIGNING_IDENTITY=- npm --prefix desktop run tauri -- build \
  --config src-tauri/tauri.bundle.conf.json --bundles app,dmg -- --profile desktop-release
```

On Windows (from Git Bash), the input is the Windows runtime bundle
`nanosandbox-runtime-windows-amd64.zip` (`scripts/sdk/build-runtime-bundle.ps1`)
or an installed `%USERPROFILE%\.nanosandbox`, and the installer is NSIS:

```bash
scripts/desktop/bundle-sidecars.sh dist/nanosandbox-runtime-windows-amd64.zip   # or "$USERPROFILE/.nanosandbox"
npm --prefix desktop run tauri -- build \
  --config src-tauri/tauri.bundle.conf.json --bundles nsis -- --profile desktop-release
# -> target/desktop-release/bundle/nsis/Nanosandbox_<version>_x64-setup.exe
```

Installer builds use the Cargo profile `desktop-release` (root
`Cargo.toml`: `release` plus fat LTO and `opt-level = "z"`), passed to cargo
after `--`; the app binary is then under `target/desktop-release/` (or
`target/<triple>/desktop-release/`). nanosb-desktop links no libkrun, so it can
take LTO, which `release` cannot (the CLI links `libkrun.a`). `tauri build`
also leaves out the Tauri commands the window may not call (`removeUnusedCommands`,
from `capabilities/default.json`). What the UI may use of the Tauri API, and the
commands that sends, is listed in `desktop/tests/tauri-api.json`: a Vitest test holds
it against the UI's sources, a Rust test against the grants. Plain
`release` builds it about 70 % larger (the 25 MB macOS / Linux limit holds
either way; it was raised from 15 MB). The same
profile serves all three platforms, panics unwind everywhere. The Windows
exe has its own **22 MB** budget (decided 2026-12-17): on x86_64 MSVC the
unwind cleanup code and tables cost about 7.8 MB in this binary (19.5 MiB with
unwinding, 12.1 MiB with `panic = "abort"`), and aborting the whole app on a
panic was not wanted.

`scripts/desktop/bundle-sidecars.sh --clean` removes the staged files of
every platform (`desktop/src-tauri/binaries/`, `desktop/src-tauri/runtime/`).

`bundle-sidecars.sh` maps the runtime bundle layout into the app:

| Runtime bundle | In the app | Tauri mechanism |
|---|---|---|
| `bin/nanosb-runtime` | next to the app executable (`Contents/MacOS/` on macOS) | `externalBin` |
| `bin/gvproxy` | next to the app executable | `externalBin` |
| `libs/libkrunfw.<N>.*` | `<resources>/runtime/libs/` | `resources` |
| `libs/libkrunfw.docker-netfilter` (when the bundle has it) | `<resources>/runtime/libs/` | `resources` |
| `guest-bin/exec-agent` | `<resources>/runtime/guest-bin/exec-agent` | `resources` |
| `entitlements.plist` | `<resources>/runtime/entitlements.plist` | `resources` |

On Windows the runtime keeps its install layout, everything in `bin\`,
because the helper loads `krun.dll` and `libkrunfw.dll` from its own folder:

| Windows runtime bundle | In the app | Tauri mechanism |
|---|---|---|
| `bin\nanosb-runtime.exe` | next to `nanosb-desktop.exe` in `%LOCALAPPDATA%\Nanosandbox` (`nanosb-runtime.exe`) | `externalBin` |
| `bin\gvproxy.exe` | next to `nanosb-desktop.exe` in `%LOCALAPPDATA%\Nanosandbox` (`gvproxy.exe`) | `externalBin` |
| `bin\krun.dll`, `bin\libkrunfw.dll`, `bin\krun-init`, `bin\exec-agent`, `bin\libkrunfw.docker-netfilter` (when present) | `<install dir>\runtime\bin\` | `resources` |

The app installs all of them together into its version folder's `bin\`
(`$NANOSB_HOME\desktop\runtime\<version>\bin`, the same flat layout
`install.ps1` and the SDKs produce in `$NANOSB_HOME\bin`) and always runs the
helper from there, never the sidecar copy, which has no DLLs beside it. The bundle config
maps the whole staged `runtime/` folder (`"resources": {"runtime":
"runtime/"}`), so one config serves every platform: macOS and Linux get
`runtime/libs/`, `runtime/guest-bin/` and `runtime/entitlements.plist` as
before, Windows `runtime/bin/`. Its `bundle.windows` section sets the NSIS
installer: `installMode: currentUser` (no administrator rights),
`webviewInstallMode: downloadBootstrapper` (silent), the `icons/icon.ico`
installer icon. There is no Windows signing step: the installer and the app
are unsigned (a signing identity can be added later through Tauri's
`bundle.windows.signCommand` / `certificateThumbprint`).

**Signing (macOS).** `desktop/src-tauri/entitlements.plist` (hypervisor +
`cs.disable-library-validation`, so the hardened-runtime helper can load a
`libkrunfw` installed by the CLI/SDK) is applied by Tauri to the app
executable and both sidecars; `bundle-sidecars.sh` signs the copies first
(including `libkrunfw`, which Tauri does not sign because it sits in
Resources). The identity comes from `APPLE_SIGNING_IDENTITY`: `-` is ad-hoc
(dev builds and releases without secrets); anything else (the self-signed
certificate or a Developer ID) signs with the hardened runtime and a secure
timestamp.

**Release** (`.github/workflows/release.yml`, jobs `build-desktop-macos`,
`build-desktop-linux` and `build-desktop-windows`, on every `v*` tag):
consumes the runtime bundles built by the same workflow (Windows: the
`nanosandbox-runtime-windows-amd64.zip` in `build-windows`'
`release-windows-amd64` artifact), stages them, builds the installers with
the `desktop-release` profile, gates the app binary at 25 MB (Windows: 22 MB,
see above; installer over 40 MB: a warning), and attaches
`nanosandbox-desktop-darwin-arm64.dmg`,
`nanosandbox-desktop-linux-amd64.deb`,
`nanosandbox-desktop-linux-amd64.AppImage` and
`nanosandbox-desktop-windows-amd64-setup.exe` to the release (with their own
`checksums-desktop.sha256`). CI's `desktop-windows` job (`checks-desktop.yml`, called by `ci.yml`) runs the
desktop core tests and clippy on Windows (with `HOME`, `USERPROFILE` and
`NANOSB_HOME` pointed at a temp dir, failing if the real
`%USERPROFILE%\.nanosandbox` changes), the UI kit and frontend tests, the
Playwright Chromium project, and an NSIS build with a stub runtime. The installers are attached by a separate
`publish-desktop` job that runs only after `publish` succeeded, so a failing
desktop build never blocks the CLI, SDK and runtime release. It needs the
macOS and Linux builds; a failed Windows build only leaves the
`-setup.exe` out (with a warning), so it never holds back the other
installers or the update manifest. They are
**best-effort until a release dry run has exercised these jobs**: a release
without them is still complete for everything else. `publish-desktop` also
attaches `install-desktop.sh`, `uninstall-desktop.sh`,
`install-desktop.ps1`, `uninstall-desktop.ps1` and
`nanosandbox-desktop-icon.png` (from `desktop/src-tauri/icons/128x128@2x.png`,
256×256, the Linux menu icon), all listed in `checksums-desktop.sha256`.

**Update bundles and manifest** (plan:
[`docs/plans/2026-12-16-desktop-and-runtime-updates.md`](plans/2026-12-16-desktop-and-runtime-updates.md)).
When the repository secret `TAURI_SIGNING_PRIVATE_KEY` is set, both desktop
jobs add `src-tauri/tauri.updater.conf.json` (`createUpdaterArtifacts`) to the
build, with `plugins.updater.pubkey` set from the committed `updater.pub` (the
bundler checks the key pair against it), and `publish-desktop` also attaches the Tauri updater bundles with their
minisign signatures: `nanosandbox-desktop-darwin-arm64.app.tar.gz` (+ `.sig`)
and `nanosandbox-desktop-linux-amd64.AppImage.sig` (the AppImage is its own
update bundle; the `.deb` has none). Then `publish-update-manifest` builds
`latest.json` with `scripts/desktop/update-manifest.py`, which verifies every
bundle's signature against `desktop/src-tauri/updater.pub`, refuses
pre-release versions and skips a version not higher than the one published,
checks that each bundle URL downloads, and uploads it to the fixed
`desktop-stable` release (created with `--latest=false`; installed apps poll
`https://github.com/nanosandboxai/nanosandbox/releases/download/desktop-stable/latest.json`).
Without the secret the release has no update bundles and the manifest is left
as is (a warning says so). The app does not read the manifest yet (step U2 of
the plan).

One-time key setup. The updater key is its own minisign key, not the one that
signs the release checksums (decision D1); keep an offline backup of it and
its password: a lost key means installed apps can never update in-app again.

```bash
npm --prefix desktop run tauri -- signer generate -w ~/.tauri/nanosandbox-updater.key
gh secret set TAURI_SIGNING_PRIVATE_KEY < ~/.tauri/nanosandbox-updater.key
gh secret set TAURI_SIGNING_PRIVATE_KEY_PASSWORD      # the password chosen above
cp ~/.tauri/nanosandbox-updater.key.pub desktop/src-tauri/updater.pub   # commit it
```

To pull a bad release, upload the previous version's `latest.json` to
`desktop-stable` (`gh release upload desktop-stable latest.json --clobber`):
apps not yet updated stay where they are; apps already on the bad version
only move on to a higher one, so the fix ships as a new patch release.

**Dry run.** `workflow_dispatch` with `dry_run: true` runs every build job,
the desktop ones included, from any branch, and skips `publish` and
`publish-desktop`; the `.dmg`, `.deb` and `.AppImage` (and, with the
updater key, the update bundles and signatures) stay as the run's
artifacts (`desktop-darwin-arm64`, `desktop-linux-amd64`, 7 days).
`publish-update-manifest` still builds and checks `latest.json` and
publishes nothing. A
`version` input sets the version (`scripts/set-version.sh`) as a tag would;
without it a branch run builds the `VERSION` file's version:

```bash
gh workflow run release.yml --ref <branch> -f dry_run=true -f version=0.4.0
gh run download <run-id> -n desktop-darwin-arm64 -D /tmp/desktop-dry-run
```

The artifacts can then be installed with the real script:
`NANOSB_DESKTOP_ASSET=… NANOSB_DESKTOP_SKIP_VERIFY=1 scripts/desktop/install-desktop.sh`
(see [`release-verification.md`](release-verification.md)).
macOS signing and notarization are driven by repository secrets:

| Secret | Used for |
|---|---|
| `APPLE_CERTIFICATE` (base64 `.p12`), `APPLE_CERTIFICATE_PASSWORD` | Signing of the app, sidecars and `libkrunfw`: today the project's self-signed code-signing certificate (CN *Nanosandbox Code Signing (self-signed)*, RSA-3072, valid to 2036), later a Developer ID |
| `APPLE_ID`, `APPLE_TEAM_ID`, `APPLE_APP_PASSWORD` | `notarytool` notarization + stapling of the `.dmg` (only together with a Developer ID certificate) |

A self-signed certificate (subject = issuer) is trusted for code signing on
the macOS release runner only (`security add-trusted-cert`, run there once by
hand, see `docs/release-verification.md`, "The macOS runner", so `codesign`
accepts it) and never notarized. Without the certificate secrets the job ad-hoc signs
and emits a workflow warning; without the notary secrets it skips
notarization with a warning. No certificate or secret is stored in the
repository. Switching to a Developer ID later is a change of these two
secrets (plus the notary ones); users then get one more identity change.

One-time setup of the self-signed certificate (done 2026-12-17; keep the
`.p12` and its password backed up with the updater key):

```bash
openssl req -x509 -newkey rsa:3072 -nodes -days 3650 -keyout key.pem -out cert.pem \
  -subj "/CN=Nanosandbox Code Signing (self-signed)/O=Nanosandbox" \
  -addext "basicConstraints=critical,CA:false" -addext "keyUsage=critical,digitalSignature" \
  -addext "extendedKeyUsage=critical,codeSigning"
openssl pkcs12 -export -inkey key.pem -in cert.pem -out codesign.p12 \
  -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1   # macOS `security import` reads this format
openssl base64 -A -in codesign.p12 | gh secret set APPLE_CERTIFICATE
gh secret set APPLE_CERTIFICATE_PASSWORD
```

**Versioning.** `desktop/package.json` and `desktop/src-tauri/tauri.conf.json`
carry the product version; `scripts/set-version.sh` rewrites both with every
other manifest (the release job runs it from the tag, or from the dispatch
`version` input).

## Architecture

One app process; no daemon of its own (spec §4.1).

```
WebView (Lit, xterm.js)  ── invoke (JSON) / Channel<bytes> ──  Rust core (desktop/src-tauri)
                                                                 │ NDJSON over Unix sockets
                 $NANOSB_HOME/desktop/helper.sock  ◄─────────────┤  console verbs (list, volumes, images…)
                         $NANOSB_HOME/sandboxes/<name>/control.sock ◄─ exec_pty, logs, metrics, fs
```

| Rust module | Role |
|---|---|
| `runtime_mgr` | Choose the app's runtime folder at launch (`NANOSB_RUNTIME_DIR`), find / probe / spawn the `nanosb-runtime` helper on the app's own socket (20 s to answer); protocol range `>=1.0.0, <2.0.0`; capabilities gate UI |
| `runtime_sup`, `commands::runtime` | The runtime's lifecycle while the app is open: install into the version folder at launch, start, replace an older idle helper, remove unused version folders, health check every 5 s and on focus, restart with backoff, `RuntimeState` (`app://runtime-state`), `runtime_state` / `runtime_restart` / `runtime_repair` / `runtime_info` / `runtime_log_open`; the quit policy (`RuntimeMonitor::quit`, run on `RunEvent::Exit`) |
| `preflight` | Checks before a start, each with a plain fix: `/dev/kvm` (Linux), hypervisor entitlement (added ad hoc only to a helper in the app's runtime folder that lacks it), `gvproxy` there gets its `x` bits back, free disk; and the runtime files sandboxes need (`runtime_files`: exec agent, `libkrunfw`, `gvproxy`, present and usable where the runtime looks) |
| `helper_stop` | Stop the helper serving this app's socket (its peer pid: `SIGTERM`, then `SIGKILL` after 5 s; 1 s when the app quits) and count its other clients (`lsof`, macOS) for the quit policy |
| `helper_diag` | Helper start-up diagnostics: the `sun_path` limit check, `$NANOSB_HOME/logs/helper.log` and its last line in start-up errors |
| `backoff` | Exponential retry (1 s → 30 s) with one log line per state change, for the launch-time restore |
| `bundled` | Install / repair of the bundled runtime into `$NANOSB_HOME/desktop/runtime/<version>/` (staging folder, completion record, rename) and removal of unused version folders |
| `new_agent`, `agents` | New sandbox (`/add` as a form) over the shared FFI-free create path (`nanosb_host::agent::create_agent`); `/kill` + project-clone teardown |
| `import`, `commands::import` | Import sandbox.yml (`import_preview`, `import_apply`): the `nanosb apply` path shared with the CLI (`nanosb_host::apply`) |
| `pty_bridge`, `commands::pty` | Terminal fast path: supervisor `exec_pty` → coalesced bytes → `tauri::ipc::Channel` → `xterm.write` (see `desktop/bench/pty.md`) |
| `store`, `commands::workspace` | Pane state and layout (Tabs / Grid, TUI layout parity), slash commands via `crates/commands` |
| `watchers` | Sandbox list poll (1 s while visible, 5 s hidden, 300 ms while an action is under way), per-row metrics (none while a sandbox is paused or stopping) |
| `activity` | What the app is doing to each sandbox, laid over that list: the one place a row's state is decided (*Sandbox states*) |
| `repos`, `folder_git`, `pushed`, `commands::branch` | A pane's changes as one group for each Git repository (`pane_repos`; the other files of a project with several come last, compared with `folder-baseline`), Create PR and *Push branch only* for each; a Folder pane's repositories as noted before its sandbox started; the branches the app pushed (`desktop/pushed/<sandbox>.json`) and their open pull request, asked from `gh` at most once a minute |
| `persist`, `recent`, `reconcile` | `workspace.json`, `recent.json`, launch-time restore and orphan-clone reconcile |
| `commands::settings` | Settings page (`settings_snapshot`, `settings_reveal` of a named directory only) |
| `vault`, `commands::secret_store` | The app's [encrypted secret store](#secret-store) (`secret_store_status`, `secret_store_reset`) — paths, counts and names only cross IPC |
| `keys`, `commands::keys` | Provider keys: the resolver agent creation and the sheet's key status use (app env → login-shell import → the encrypted secret store, behind the `SecretStore` trait), the opt-in login-shell import, and Settings → Provider keys (`provider_keys`, `provider_key_set`, `provider_key_save`, `provider_key_remove`, `key_add`, `key_delete`; added keys in `settings.json` `keys.custom`) — key names and sources only cross IPC toward the WebView |
| `entry_store`, `env_vars`, `commands::env` | The Secrets and Environment [stores](#environment-variables): entries (`settings.json` `env.entries` / `secrets.entries`, a secret's value in the secret store as `secret:<id>`), the one-entry-per-variable rules (`effective`, `tick`), each sandbox's picks (`$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json`), the `.env` parser and import, the merge order agent creation uses, and *Apply and recreate* (`sandbox_recreate`) — names, Variables and plain values only cross IPC toward the WebView; the drawer Env tab and `/env` read the same list (`sandbox_env_get`, and `/env` through `command_run`) |
| `sandbox_skills` | A sandbox's [skills at create](#skills-at-create): `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json` (picks, `written`, `applied_hashes`), resolving picks from the store into the agent config (`prepare_create`), `skill_paths`, and dropping a deleted skill from every sandbox (`drop_skill`, `usage`) |
| `skill_store`, `commands::skills` | The Skills [store](#skills-store): entries (`settings.json` `skills.entries`), content in `$NANOSB_HOME/desktop/skills/<id>/SKILL.md` with its sha256 `content_hash`, the name rule (`validation::skill_name`), catalog → custom on edit, a sandbox's skills (`effective`), and its commands (`skills_list`, `skill_get`, `skill_save`, `skill_delete`, `skill_usage`, `skill_set_default`, `skills_catalog` with the per-source catalog cache `$NANOSB_HOME/desktop/skills-catalog.json`, `skills_add`, `skills_import_scan`, `skill_read_file`, `skill_update`, the catalog sources `skills.catalogs` with `skill_catalogs`, `skill_catalog_save`, `skill_catalog_set_enabled`, `skill_catalog_delete`) |
| `entry_migrate` | The one-time move of earlier versions' variables into the stores (journal `store.migrating`, marker `store.migrated`; see [Moving to the stores](#moving-to-the-stores)) |
| `settings_store`, `commands::prefs` | `settings.json` (`settings_get`, `settings_set` with a JSON merge patch, answered and broadcast on `app://settings` as `SavedSettings { revision, settings }`): Rust owns the file, validates every value and writes it atomically; the WebView never writes it |
| `artifact_store`, `sandbox_artifacts`, `commands::artifacts` | The [Artifacts](#artifacts) library and the files each sandbox was given |
| `commands::project` | Projects page and menu (`projects_list`, `project_add`, `project_save`, `project_folder_look`, `project_copy`, `project_copy_cancel`, `project_forget`, `project_reveal`, `project_repositories`) and the Workspace's project menu (`project_current`, `project_select`, `project_pills` for the recent projects' branches; branch via hardened `git rev-parse --abbrev-ref HEAD`) |
| `addon`, `addon_run`, `addon_form`, `addon_look`, `addon_project`, `addon_terminal`, `commands::addon` | The [add-on](desktop-addons.md), if there is one: its signature and files are checked, its program is started, and what it sends is shown (`addon_view`, `addon_choose`, `addon_act`, `addon_look`, `addon_form`, `addon_create`, `addon_focus`; `app://addon`, `app://addon-notice`, `app://addon-progress`) |
| `dto` | IPC types; TypeScript bindings generated by `ts-rs` into `desktop/src/ipc/bindings` |

### Runtime

The desktop owns the runtime's lifecycle while it is open
(`runtime_sup`): it installs the bundled runtime into its own folder, starts
the helper, and supervises it. The app is an installation of its own, next
to the CLI's (`scripts/install.sh`), and neither writes the other's files:

- **Runtime files.** The app's are in
  `$NANOSB_HOME/desktop/runtime/<version>/` (`bin/nanosb-runtime`,
  `bin/gvproxy`, `libs/libkrunfw*` with `libs/libkrunfw.docker-netfilter`
  when the bundle has it, `guest-bin/exec-agent`, `entitlements.plist`);
  `<version>` is the app's own (the app and its runtime are built from the
  same `VERSION`). On Windows every file is in the version folder's `bin\`
  (`nanosb-runtime.exe`, `gvproxy.exe`, `krun.dll`, `libkrunfw.dll`,
  `krun-init`, `exec-agent`, the netfilter marker), because the runtime
  loads its support files from its own folder. The CLI's stay in
  `$NANOSB_HOME/{bin,libs,guest-bin}` and `$NANOSB_HOME/entitlements.plist`;
  the app never writes them and, with a bundle, never uses them.
- **`NANOSB_RUNTIME_DIR`.** At launch, before anything starts, a packaged app
  creates its version folder and sets `NANOSB_RUNTIME_DIR` to it for its own
  process. The helper, every supervisor the app starts and the app's own
  lookups (the exec agent, the checks below) inherit it, and the runtime then
  takes `gvproxy`, `libkrunfw` (and the macOS Seatbelt allow-list, the Linux
  `LD_LIBRARY_PATH`, the netfilter marker) and the exec agent only from that
  folder (Windows: its WHP support files from `<folder>\bin`, unless
  `NANOSB_DEPS_DIR` is set). A `NANOSB_RUNTIME_DIR` you set yourself to an existing absolute
  folder is used as is (the app installs nothing into it and Repair
  installation is off). A dev build without a bundle sets nothing.
- **The guest agent follows the runtime.** Each sandbox has a copy of
  `exec-agent` in its folder (`agent/`). Every start, restart, Recreate, Fork
  and restore replaces it with the starting runtime's own before the VM boots
  (`nanosb_host::deploy::refresh_exec_agent`), so sandboxes made by an earlier
  version of the app start after an update.
- **Own socket and lock.** The app's helper listens on
  `$NANOSB_HOME/desktop/helper.sock` (on Windows the named pipe for that
  path) and spawns under
  `$NANOSB_HOME/desktop/helper.spawn.lock`, so a helper of another
  installation (an SDK's, the CLI's) is never mistaken for the app's. A
  helper an older app version started on `$NANOSB_HOME/helper.sock` is left
  running and is not adopted; it stops when nothing uses it, or you stop it.
- **Data** (`$NANOSB_HOME/sandboxes`, `images`, `volumes`, …) is shared:
  sandboxes created in the TUI show in the app and the other way round. Each
  sandbox keeps running under the runtime that created it (its supervisor is
  that installation's program).

**Install (every launch).** The app copies every bundled file into a staging
folder `desktop/runtime/.staging-<version>-<pid>`, removes the macOS
quarantine flag (`com.apple.quarantine`) from each copy so Gatekeeper does
not refuse a helper or `libkrunfw` copied out of a downloaded app, makes each
copy owner-writable (some packagers ship read-only files) and flushes it to
disk, writes the completion record `installed.json` (each file with its size
and sha256) last, and then renames the staging folder to `<version>`. One
install runs at a time per `$NANOSB_HOME` (`desktop/runtime-install.lock`;
when another app instance or a self-check holds it for over 2 s, the launch
tries again at the next check, without a notification). A complete `<version>` (its
record reads and every file it lists is there with its size) is left as it
is, so a launch copies nothing. An incomplete one (a copy cut short, a file
gone) is moved aside, replaced and removed. On Windows a folder holding a
running program or a loaded DLL cannot be renamed, so an existing version
folder is refilled file by file instead: holding `desktop/helper.spawn.lock`
(no helper starts meanwhile) and the folder's runtime swap lock
(`<version>\bin\runtime.swap.lock`, which every supervisor holds shared from
its start until its VM has read the support files, so a start waits for the
refill and then reads one whole set; each lock is waited for up to 30 s,
then the install gives way and is tried again at the next check), each file
in place is renamed aside
(a running image or a loaded DLL can be renamed, never overwritten), the new
one moves in by `nanosb_platform::fs::replace_file`, the helper last and the
record after it; files set aside are removed once nothing holds them (at the
next install or prune). The app never stops a helper to free files. There must be room on the disk
for the files plus 64 MB. When an install fails (a full disk, a copy error),
the staging folder is removed, a notification says why, the startup screen's
*Install the runtime* step fails with the reason ("Could not copy the runtime
to ~/.nanosandbox/desktop/runtime/<version>: not enough disk space …"), the
runtime needs attention with the same reason, and the install is tried again
at the next check (or at once with Check again); the app never falls back to
the CLI's runtime. **Repair installation** copies the
whole version folder again the same way, then restarts the helper.

The completion record is also the **set stamp**: while the helper in the
version folder is the one recorded, any other recorded file with other
contents (the same size, another sha256: a file replaced by hand) is a mixed
set, a blocking runtime-file problem with **Repair installation** as its fix
(`bundled::set_problem`).

Versions sit side by side: a new app version adds its own folder, and the
running helper and sandboxes of the previous version keep their files. Once
the helper answering is the app's version — after an install, a helper this
app started after it (one found running predates the install, whatever
version it reports) — the other version folders are
removed, with any `.staging-*` / `.old-*` folder whose process is gone —
except the folders running sandboxes use. A sandbox's supervisor runs the
helper's own program (`<version>/bin/nanosb-runtime`), so the app reads each
running supervisor's program path (`proc_pidpath` on macOS,
`/proc/<pid>/exe` on Linux, `QueryFullProcessImageNameW` on Windows;
`runtime_mgr::versions_in_use`; both paths canonicalized, and on Windows
compared without case and the `\\?\` prefix) and keeps those folders, removing them later once their sandboxes stop. When a running
supervisor's program cannot be read, nothing is removed. The folder the
answering helper runs from is never removed. On Windows a folder that still
holds a file in use is left for the next prune.

The bundle itself is never touched.

**Startup screen.** The steps above run in the open: a centred screen in
place of the window's body (the top strip and its window
controls stay), `nsb-startup` (sketch 6b–6d). The runtime supervisor thread
runs them (`RuntimeMonitor::check`, model `launch.rs`), never the UI thread,
and sends each change as `app://startup` (`LaunchChecks`; `startup_get` reads
the current one, `startup_retry` is Check again). The five steps, each a kit
`nsb-step` row (to do, running, done, warning, failed, waiting) with one line
of detail:

| Step | What it checks | Detail when done |
|------|----------------|------------------|
| Check this computer | OS, architecture and virtualization: macOS on Apple silicon with Hypervisor.framework (`kern.hv_support`), Linux with `/dev/kvm` present and readable and writable, or Windows 11 x64 with the machine checks of `nanosb doctor` (firmware virtualization, Windows Hypervisor Platform, a WHP partition as this user; `preflight::machine_checks`) — `nanosb_host::doctor::host_checks`, the same checks as `nanosb doctor` | "macOS 15.2 · arm64 · Hypervisor.framework available" / "Linux 6.8 · x86_64 · /dev/kvm ready" |
| Install the runtime | copies the bundle into the version folder (above), with a bar and "Copying files · X MB of Y MB" | "Copied Y MB to ~/.nanosandbox/desktop/runtime/<version>", or "Already installed" (a dev build: "Not needed: this build has no bundled runtime") |
| Check runtime files | the firmware (`libkrunfw`), the network helper (`gvproxy`; missing is a warning) and the guest agent where the runtime looks for them (`nanosb_host::doctor::file_checks`), and the helper's hypervisor entitlement (re-signed first when it is the app's own, `preflight::signature_check`) and that it can load the firmware (`preflight::firmware_load_check`); on Windows the WHP support files and `gvproxy.exe` beside the helper (`preflight::windows_file_checks`; a missing `gvproxy.exe` fails) | "Firmware, network helper, guest agent and signature are in place" |
| Start the runtime | a helper answers on `desktop/helper.sock` (Start, below) | "Answering on desktop/helper.sock", or "Already running · …" |
| Check your data | the sandboxes and cached images in `$NANOSB_HOME`, and the CLI installation's version (`$NANOSB_HOME/bin/nanosb --version`, 2 s at most; skipped when unknown) against the app's (`nanosb_host::installations::sharing_warnings`) | "2 sandboxes · 5 images · shared with the nanosb command 0.4.0"; a CLI too old to share the data is an amber **warning**, never a failure |

When it shows:

- at once when this version's runtime folder is not installed yet: a first
  launch ("Setting up Nanosandbox", "Runtime 0.4.0 · first launch") or an app
  update, when another version's folder exists ("Updating Nanosandbox",
  "Runtime 0.3.2 → 0.4.0 · 2 sandboxes keep running");
- when the steps are still running 1 s after the window opened ("Starting
  Nanosandbox");
- at once when a step failed ("Nanosandbox can't start yet", "Runtime 0.4.0 ·
  <OS>").

A normal launch that is ready within 1 s never shows it. When every step
passes the title says *Ready* for a moment (0.9 s) and the screen fades to
the workspace (the workspace loads underneath meanwhile).

A failed step says why in plain words, what to do, and — when there is one —
the exact command in a mono box with **Copy** (e.g. `sudo usermod -aG kvm
$USER`, then log out and back in). The steps after it say "Waiting for the
step above": a failed host check or runtime-file check starts nothing, and
the runtime needs attention with the same reason (the banner and the status
chip agree with the screen). The actions on a failure: **Check again**
(re-runs every step in the open), **Repair installation** when the runtime
files are broken and the app has a bundle (the same confirm as the banner;
the steps run again after it), and **Quit**. While the steps run there is no
blocking button. **Show details** opens a read-only log of what was done
(one line per step, with the time since the run began). In the background the
supervisor keeps retrying with its backoff and re-runs the steps quietly: the
screen changes only when the outcome does (the helper came up after all), so
it never flickers.

**Pre-flight checks** run before a helper is started, each with a plain fix
(the `/dev/kvm` check and the entitlement check are `nanosb_host::doctor`'s,
shared with `nanosb doctor`):

- Linux: `/dev/kvm` must exist ("This computer has no /dev/kvm, so sandboxes
  cannot start." — turn on hardware virtualization, then restart the
  runtime) and be readable and writable by you ("You cannot read and write
  /dev/kvm, so sandboxes cannot start. Add yourself to the kvm group with
  this command, then log out and back in. Command: sudo usermod -aG kvm
  $USER"). Either stops the start.
- macOS: the helper must carry the hypervisor entitlement. A helper that
  carries it (as the release job signs it) is never re-signed. Only a helper
  in the app's runtime folder that lacks it is signed ad hoc with that
  folder's `entitlements.plist`; any other one (a dev build's) is reported
  with the `codesign` command.
- `gvproxy` in the app's runtime folder without its `x` bits gets them back.
- Windows: no entitlement and no exec bits. The machine checks run once per
  app run with the runtime files: a failed one is a problem that stops New
  sandbox, with its own fix.
- The disk needs free space (under 1 GB: a warning; under 50 MB: the start
  stops with "Free up disk space, then restart the runtime.").

Warnings are shown once as notifications; the helper still starts.

**Self-check without a window.** `nanosb-desktop --self-check [<report
file>]` (the flag anywhere; `--self-check=<x>` is refused) runs the
launch's runtime steps and exits: the startup steps (install into the
version folder, pre-flight, start the helper there), then checks that the
app carries a complete bundle (every required file), that every bundled
file is in the version folder and identical, that a helper answers a new
`hello`, that a helper it started runs from the version folder's `bin/`,
that no runtime file, mixed set or machine check blocks a sandbox, and
(macOS) that the installed helper can load the VM firmware (below). It
never stops a helper it did not start (no older-helper replacement either):
the app's runtime, installed beside an older helper still serving, waits for
that helper's restart. At the end the helper it started is stopped only by
the quit rule (R1); where other clients cannot be counted (Windows, Linux)
it is left running and its pid is in the report. It prints a JSON report
(also written to `<report file>`: a Windows release build has no console,
so run it with `start /wait` or `Start-Process -Wait` to get the exit
status) and exits 0 when every check passes, 1 when one fails, 2 for bad
arguments, 3 when the report file cannot be written, 4 when the app's
runtime is installed but an older helper still serves, 101 on a crash.
Installers and test machines use it with a scratch `NANOSB_HOME`
(`desktop/src-tauri/src/self_check.rs`).

**Can the helper load the VM firmware? (macOS).** A helper signed with the
hardened runtime may not load a library by a bare name from its working
folder, so a complete, correctly signed app can still be unable to start any
sandbox. The VM process therefore loads `libkrunfw` by its full path first
(`preload_libkrunfw`), and `nanosb-runtime internal-check-firmware` (hidden;
boots nothing, exits 0 or 1 with dyld's reason) tries exactly that load. It
runs in the startup screen's "Check runtime files" step
(`preflight::firmware_load_check`), in `--self-check`, in
`install-desktop.sh` before the new app replaces the installed one, and in
the release job on the signed app.

**Runtime files.** The files a sandbox needs are checked whether the app
started the helper or reuses one (`runtime_files`, `preflight::runtime_files`):
at launch, whenever the runtime answers again, after Restart / Repair and
when the window gets focus. Each is looked for where the runtime and the
host look for it:

| File | Where | Needed by |
|------|-------|-----------|
| exec agent | `<runtime folder>/guest-bin/exec-agent` (a dev build: `$NANOSB_HOME/guest-bin`; `NANOSB_GUEST_BIN_DIR` wins over both); Windows: else `exec-agent` beside the helper, in `<runtime folder>in` where the app installs it (the host looks there too when it creates a sandbox); must be an ELF executable | interactive sandboxes only |
| runtime program | the `nanosb-runtime` the helper runs from (the host also runs it as each sandbox's supervisor; a bare name on `PATH` is not checked); must be an executable file — a dev build whose `target/` was cleaned under a running helper loses it | every sandbox: "The runtime program is missing (<path>)." |
| `libkrunfw` | `libkrunfw.5.dylib` on macOS, `libkrunfw.so.5` on Linux, in the runtime's firmware folder — `<runtime folder>/libs` only; a dev build: `$NANOSB_HOME/libs`, or `~/.nanosandbox/libs` when only that one holds it (or `NANOSB_HOME` is not an existing absolute folder); the one folder the VM's macOS Seatbelt profile may read — then the system library folders; must start like a Mach-O/ELF library | every sandbox |
| `gvproxy` | `<runtime folder>/bin/gvproxy` only; a dev build: in the runtime's order, an executable one on `PATH`, else the first that exists in `$NANOSB_HOME/bin`, `~/.nanosandbox/bin`, `~/.local/bin` and the system folders; the one found must be executable | optional: without it sandboxes start with simpler (TSI) networking and may clash on ports — a **warning** |

A missing or unusable one does not stop the helper — it serves without
them; only sandboxes can't start. A missing `gvproxy` is only a warning
(an amber banner, "gvproxy is missing from <runtime folder>/bin — sandboxes
use simpler networking and may clash on ports."; Create stays enabled), but
a `gvproxy` the runtime would use that is not executable blocks, since
every start would fail. The shell shows a red banner, "Sandboxes
cannot start: The runtime files are incomplete: exec-agent is missing from
<runtime folder>/guest-bin.", with the fix under *Details* and **Repair
installation** when the app has a bundled runtime, else **Open runtime
settings** (a dev build: "Copy it from an installed runtime (~/.nanosandbox)
or run scripts/install.sh."). New sandbox disables Create with the same
reason above its buttons (the exec agent only for Interactive), and
`agent_create` and Apply and recreate refuse with it (`Conflict`) before
anything starts.

**Start.** An explicit `NANOSB_RUNTIME_BIN` wins (development). Otherwise a
packaged app starts only `<runtime folder>/bin/nanosb-runtime`, never the
CLI's `$NANOSB_HOME/bin/nanosb-runtime` or one on `PATH`; a dev build without
a bundle looks in `$NANOSB_HOME/bin`, then `PATH`. A helper already answering
`hello` on `$NANOSB_HOME/desktop/helper.sock` is reused. Only when nothing is
listening does the app take `$NANOSB_HOME/desktop/helper.spawn.lock` and spawn `nanosb-runtime serve` detached (it
outlives the app), giving it **20 s** to answer. The window opens at once:
after 0.5 s the foot of the menu says "Starting the runtime…", and pages wait
(loading, not an error) until it answers.

A running helper **older** than the app's is replaced **at launch** — the
first start after an app update, before the workspace shows — even while
sandboxes run (decision D3 of the update plan): their supervisors are
separate processes that keep running from their own version folder, and the
new helper lists and drives them. Later in a session (decision R2) it is
replaced automatically only while **no sandbox runs** (`$NANOSB_HOME/sandboxes/*` with
a live supervisor): the app takes `helper.spawn.lock` (so no other front end
starts a helper meanwhile), counts the sandboxes again, stops the old helper
gracefully and starts the new one. A create already in flight through the old
helper between that last count and the signal can still slip through: its
sandbox starts (its supervisor runs in its own session), only the create's
reply is lost. With
sandboxes running it keeps using it: a banner (and Settings → Runtime &
storage) says "An older runtime (vX) is running. Restart it to use vY —
running sandboxes keep running." with **Restart runtime** (`runtime_restart`),
which starts the helper from the app's version folder (installing it first
if it is incomplete). The app
stops only the helper serving its own socket: the process is the socket's
peer (`LOCAL_PEERPID` / `SO_PEERCRED`), sent `SIGTERM` (then `SIGKILL` after
5 s), never a process found by name. An incompatible helper (protocol outside
1.x) is reported, not replaced.

**Sandboxes survive a helper restart.** Each sandbox's supervisor calls
`setsid` when it starts and is a separate process the helper only spawned
(it keeps no handle and no in-memory state; `list` reads
`$NANOSB_HOME/sandboxes`), so stopping the helper signals only its own pid
and the next helper lists the same sandboxes. Streams proxied through the old
helper (terminals, log follows) end; the app's panes reopen them when the
runtime answers again. An explicit **Restart runtime** or **Repair
installation** (and an automatic replacement) also drops every open CLI, TUI
or SDK stream through that helper — `nanosb` attach sessions, log follows —
while their sandboxes keep running; reconnect them.
(`runtime_sup_tests::supervisors_survive_a_helper_restart` checks the
survival with a fake helper whose "supervisor" is in its own session.)

Only a failure on the **helper's** socket means the runtime is unavailable
(`RuntimeUnavailable`, "The runtime could not be reached…"). Terminals and
log follows dial the **sandbox's own** control socket, which answers only
while the sandbox starts or runs (while it starts: status and stop only): a connect or transport failure there is a
`Conflict` — "claude-4ed436ca is not running: its terminal opens only while
it runs." (`ApiError::from_sandbox`) — and a runtime restart does not
reopen it.

**A sandbox that stopped answering.** Stop, Kill (`/kill`, `/destroy`),
Delete (the row's, bulk delete, Prune stopped) and Recreate (the pane's and
the sandbox panel's Apply and recreate) go through the helper, which
forwards them to the sandbox's own control socket. A supervisor from this
version answers there while the sandbox starts too. When the socket refuses
(an older supervisor still starting, or one that died and left a stale
socket and a `running` state), the helper answers `invalid_state` "sandbox
'…' is not running (Connection refused …)"; when the supervisor accepts but
never answers, the request times out (30 s). Either way the app stops it
by force instead of giving up (`desktop/src-tauri/src/force_stop.rs`): it
reads `state.json` and signals only the processes it records, after checking
they are this sandbox's — the supervisor only when its command line is
`… __supervise <sandbox> …`, its VM (`internal-boot-vm`) and `gvproxy` only
as that supervisor's children. The supervisor gets `SIGTERM` (its own clean
shutdown) and 5 s; then the process table is read again and only what
still passes those checks (a child still under that supervisor, or the same
pid with the same command line; the supervisor still `__supervise
<sandbox>`) gets `SIGKILL`. A state that still says the sandbox runs (same
supervisor, same start, checked again right before the write) is then
recorded `stopped` (exit code 137), and the socket removed if nothing
answers on it. Where the supervisor was gone already, nothing is signalled
and nobody saw how the run ended: exit code 255 ("not known"), and the pane
says so (see [A pane whose sandbox is not running](#a-pane-whose-sandbox-is-not-running)).
(Windows has no command lines: the supervisor must be proven
by a held connection to its own control pipe instead; see
[Windows](#windows).) A helper that can't be reached never leads to this. The request then goes on as usual (Recreate saves
the project work and creates the sandbox again; Delete saves and removes),
with one notification: "claude-2cc52af2 stopped answering, so it was stopped
by force." When no live process is the sandbox's, nothing is signalled and
it is treated as stopped. Any other refusal reads "… is not running or
stopped answering. Try again in a moment."; the raw text stays in the
notification's details.

**Supervise.** A health check pings the helper every 5 s and when the window
gets focus. If it stops answering or exits, the app starts it again with
backoff — 1 s, 2 s, 5 s, 10 s, then every 30 s — and the state goes
`Running` → `Restarting {attempt}` → `Running` with a calm "Runtime
restarted" notification; the watchers resume and the panes whose stream was
cut reconnect. After 3 failed attempts the state is `NeedsAttention {reason,
log_line}`: a banner with the reason, the helper's own last log line under
*Details*, **Restart runtime** and **Repair installation** (`runtime_repair`:
copy the bundled runtime into its version folder again, then restart; a dev
build says it has no bundle) — never "restart the app". The
app keeps retrying every 30 s meanwhile. A cause only the user can fix (no
helper found, a socket path that is too long, a full disk, an incompatible
helper) needs attention at once. A helper that accepts connections but never
answers `hello` is not restarted automatically (it may be another client's,
busy): after 3 attempts it needs attention, and **Restart runtime** stops it.

**Quit and `/discard`.** A `/discard` that runs is waited for first, up to 30 s
(`commands::workflow::discards_end`, on `RunEvent::ExitRequested`, `RunEvent::Exit` and
before the updater's restart): one that is cut off leaves half of the files reset, and
git's lock in a sandbox that goes on. The window stays meanwhile and says what the app
waits for (`discards_hold`; closing it asks `discards_run` first); when macOS itself
ends the app (the Dock's Quit, logging out), it is hidden.
`$NANOSB_HOME/desktop/discard-cut-off.json` names the panes from before the wait until
all have ended, so a forced quit leaves it too: the next launch says what was cut off,
and one while the app still waits says that. Kill (and `/destroy`, a remove on the
Sandboxes page and a recreate) of a pane cuts its reset in the guest off as well: the host finishes it
once the sandbox is down, before the kill saves the clone.

**Quit (decision R1).** When the app exits (⌘Q, closing the window, any
exit that ends Tauri's event loop: `RunEvent::Exit`) supervision ends and the
helper is stopped only if **all** of these hold; otherwise it keeps running
for the CLI, TUI and SDKs:

- this app started it — the socket's peer is still the pid of the child the
  app spawned (a helper another front end started, or one that replaced the
  app's own, is never stopped). After the app restarts a helper someone else
  started (Restart runtime, or a restart after it died), the new helper is
  the app's own; the sandbox and client checks below still apply;
- no sandbox runs on this `$NANOSB_HOME` (the same disk scan as R2);
- no other client is connected. The protocol has no client count, so the app
  reads the sockets (`helper_stop::other_clients`): on macOS `lsof` lists the
  helper's sockets bound to `desktop/helper.sock` (one per connection plus the
  listening one) and the app's own client sockets, which name the helper end
  they are connected to; whatever is left belongs to another process (the
  CLI, TUI, an SDK, another app instance). `lsof` runs with `-b` and the
  whole check gets 1 s; a slower `lsof` is killed. On Linux, or when `lsof`
  shows nothing or runs out of time, this is **unknown** and the helper is
  left running.

The stop is the same peer-pid `SIGTERM` as Restart runtime with a 1 s grace
(then `SIGKILL`). A check, restart or repair still in progress gets 2 s;
after that the app quits and leaves the helper alone. The outcome is one
line on stderr ("leaving the runtime helper running: 2 sandbox(es)
running"). A process killed outright (`SIGKILL`, a crash) skips this, and
the helper keeps running, as before.

Commands made while the runtime starts or restarts **wait** for it (up to
10 s; `app_bootstrap` up to 25 s) instead of failing at once; a call that
finds the helper gone asks for a check and waits the same way. Only when the
wait runs out does it fail, worded by the state: "The runtime is restarting —
this takes a moment." (or *starting*, or the reason it needs attention).

| `RuntimeState` (`app://runtime-state`, `runtime_state`) | Status bar chip | Banner |
|---|---|---|
| `Starting` | grey dot · Starting | — |
| `Running` | green dot · Running (then runtime x.y.z · protocol 1.0) | outdated / incompatible warnings only |
| `Restarting { attempt }` | amber dot · Restarting | — |
| `NeedsAttention { reason, log_line }` | red dot · Needs attention | reason, *Details* (log line), Restart runtime, Repair installation, Open helper log |

The chip is a button: it opens Settings → Runtime & storage. Without a state
yet it follows the connection (Unavailable in red, Incompatible in amber).
**Restart runtime** asks first while sandboxes run or another program (CLI,
TUI, SDK) is connected (the bounded `lsof` check of the quit policy, macOS
only): they keep running; "Open terminal sessions through the runtime will
disconnect." Where the other clients cannot be counted (Linux, or an `lsof`
that gave no answer) it always asks, saying "Other tools connected to the
runtime may be disconnected."; when no helper serves, there is nobody to
disconnect. The confirm reads `runtime_info { fresh: true }`, which counts
the clients again; Settings' own refreshes reuse a count up to 5 s old
(`CLIENTS_CACHE`), since `lsof` takes up to a second, and quitting always
counts afresh. Restart runtime and Repair installation are busy from the
click on, so a double click while the facts load opens one confirm and
restarts once. **Repair installation** always asks ("Copies the runtime
bundled with this app into its own runtime folder again, then restarts the
runtime."); the banner's buttons are the kit's `nsb-button` (ghost, small); **Open helper log**
opens `$NANOSB_HOME/logs/helper.log` in the system's viewer
(`runtime_log_open`). The banner and Settings share these actions
(`desktop/src/runtime-actions.ts`).

**Start-up errors.** Before probing or spawning, the app checks that
`$NANOSB_HOME/desktop/helper.sock` fits a Unix socket address (`sun_path`: 104 bytes on
macOS, 108 on Linux, including the terminating NUL); if not, it spawns nothing
and reports "NANOSB_HOME path is too long for a Unix socket (*n* bytes, limit
*m*). Use a shorter NANOSB_HOME." A spawned helper's stderr is appended to
`$NANOSB_HOME/logs/helper.log` (created private: `logs/` 0700, the log 0600; a file, not a pipe, so the detached helper can
never get `SIGPIPE` once the app quits; the file is truncated before a spawn
once it passes 1 MiB). When the helper exits before answering, the error says
so at once with the last line it wrote since the spawn (e.g. "Runtime helper
exited: … path must be shorter than SUN_LEN."); when it keeps running but does
not answer within 20 s, the error quotes that line too. Errors carry a one-line
summary, then the helper, socket and log paths on further lines. While the
runtime is unavailable at launch, the workspace restore retries with
exponential backoff (1 s, doubling to 30 s) and logs one line per state
change, not one per attempt.

When the helper in use is older than the app (a compatible protocol but an
older `nanosb-runtime` version, e.g. a 0.3.0 install), a banner and the
Settings → Runtime & storage say "An older runtime (vX) is running. Restart it
to use vY — running sandboxes keep running." with **Restart runtime**. Upload (the Files tab and
the Workspace drawer) needs the helper's `fs_write_relay` capability (a 0.3.0
helper drops the upload's data frames, so every upload through it would hang):
without it the Upload buttons are disabled with that reason as their tooltip,
and the commands refuse with `Unsupported`.

### Windows

The Rust core runs on Windows 11 x64 with the same behaviour; only the OS
calls differ, all through `nanosb-platform` (no `libc` or `std::os::unix`
outside `#[cfg(unix)]`):

- **Project clones** lie on NTFS and are shared into the sandbox. The price is
  speed with many small files, and watchers in the sandbox that do not see
  changes made on Windows ([`windows.md`](windows.md), Project workspaces). A
  new clone is made for the guest's git (`sandbox::project::clone_for_guest`, on
  every OS): LF line ends whatever the user's `core.autocrlf` says; on Windows
  also case-sensitive folders, git's object files not read-only, and links and
  executable files as the guest has them (`clone_git::fit_for_guest`).
- **What git on the host can't see**: the share keeps a link as a WSL reparse
  point on Windows, and a mode in an extended attribute on Windows and macOS
  (`nanosb_platform::lx`, `beneath::Dir::{read_link, executable}`). `CloneGit`
  puts both into the host's private index (`clone_git::settle`), so status,
  diffs and commits of the app and the TUI show them; the clone's own index is
  written back without that.

- **Helper and supervisors** are reached over named pipes
  (`nanosb_platform::local`; the `helper.sock` / `control.sock` paths are
  marker files). There is no Unix-socket path limit. "The socket exists" is a
  connect: a marker with no pipe behind it is stale. The helper's pid comes
  from `GetNamedPipeServerProcessId` (the pipe server's user is checked
  first); other clients cannot be counted, so on quit the helper is left
  running.
- **Process control**: the helper is started detached (no console, out of
  the app's job); Stop ends it with `TerminateProcess` (it has no stop
  event); the connection that named its pid is held until the stop is over,
  and the kill is sent only while the helper still holds its end. A wedged
  sandbox is stopped through its supervisor's stop event, then
  `TerminateProcess`, only on a process handle
  (`nanosb_platform::process::ProcessHandle`; while held, the pid cannot be
  reused) opened on a proven supervisor. It is proven either by a held
  connection to that sandbox's own control pipe whose server pid is the one
  `state.json` records, or by its creation stamp being **equal** to the
  `supervisor_created` the supervisor recorded from its own process (the
  kernel's creation record, so clock changes cannot matter). A different
  stamp, or a creation time after the run's `started_at`, means the pid was
  reused: the stop is recorded and nothing signalled, so a crashed sandbox
  stays removable. A creation time *before* `started_at` proves nothing (the
  clock may have stepped back), so a sandbox whose supervisor recorded no
  stamp (an older runtime) relies on the pipe alone. Only "no such process"
  counts as exited; a runtime process the app may not open (one started from
  an administrator window) is refused with a message saying so. The exit is
  confirmed on the handle before `stopped` is recorded; a closed connection
  is not an exit. The process table's image name is never proof. The VM and
  `gvproxy.exe` are never signalled by pid: they sit in the supervisor's
  kill-on-close jobs and end with it. When nothing decides, a process
  running the runtime's image is refused ("could not make sure which
  process runs it") and any other is a reused pid. Probes of a pipe wait at most 250 ms (a busy pipe is a
  served one), never the platform connect's 5 s.
- **Files**: no modes; files and folders the stores create are restricted to
  the user (`restrict_to_user`, a no-op inside the profile, whose ACL already
  does that). Atomic writes replace with `MoveFileExW` (retried while a reader
  holds the target) and skip the directory fsync. The vault's folder is
  restricted at every open, and refused when it is a link (as every store
  refuses a linked `desktop` folder, see [Secret store](#secret-store); the
  check is repeated after restricting, so a junction planted in between is
  still refused); every folder the helper log creates is
  restricted. Files the app reads from a guest-writable folder (upload, the
  untracked-file preview) are opened with `open_nofollow`, which refuses
  links, junctions and other name surrogates. The vault's lock is
  `LockFileEx`. A sandbox folder's fingerprint uses the folder's file id
  (`FileIdInfo`, through `nanosb_platform::fs::path_file_id`) in place of the
  inode, with its birth time and `started_at`.
- **Home and paths**: the home folder is the profile (`USERPROFILE`); project
  paths are `C:\…`, `C:/…`, `\\server\share…`, `~`, `~\…` or `~/…` ("Use a
  full path (starting with a drive letter, \\ or ~)"); on macOS and Linux
  they stay `/…`, `~` or `~/…`.
- **Pre-flight**: no entitlement or exec bits. The machine checks of
  `nanosb doctor` run once per app run with the runtime files (Windows 11,
  x64, firmware virtualization, Windows Hypervisor Platform, a WHP
  partition as this user); a failure stops New sandbox, with its own fix.
  The startup screen's *Check this computer* shows the same machine checks.
  The runtime files are `krun.dll`, `libkrunfw.dll`, `krun-init` and
  `gvproxy.exe` beside the helper that runs (`NANOSB_DEPS_DIR` when set;
  the version folder's `bin\` while no helper is known) and the exec agent
  there or in the guest-bin folder; a missing `gvproxy.exe` blocks (every
  networked sandbox needs it). The helper version check runs without a
  console window.
- **Bundled runtime**: sidecars `nanosb-runtime.exe` and `gvproxy.exe`, the
  other files under the resources' `runtime\bin\`, all installed into the
  version folder's `bin\` (`$NANOSB_HOME\desktop\runtime\<version>\bin`) by
  the same rules as on macOS and Linux (staging folder, completion record,
  rename; a complete folder left alone; other versions pruned once nothing
  uses them). The bundled helper is never started from the app's folder
  (its support files are not beside it there): the app always starts the one
  in its version folder, so an app update (the NSIS installer replacing
  `%LOCALAPPDATA%\Nanosandbox`) never touches a running helper, and a new
  version goes into a new folder beside the old one. Only the support files
  of the allow-list are installed (`krun.dll`, `libkrunfw.dll`, `krun-init`,
  `exec-agent`, the netfilter marker when present). A running program's
  image or a loaded DLL can be renamed but not overwritten or deleted, and a
  folder holding one cannot be renamed: an existing version folder (a
  repair, a folder gone incomplete) is refilled file by file — each file in
  place renamed aside, the new one landing by
  `nanosb_platform::fs::replace_file` (`MoveFileExW`, write-through,
  retried for about a second while a reader holds it), the helper last;
  processes using the old files keep working, and the files set aside are
  removed once nothing holds them. The app never stops a helper to free
  files. **Runtime swap lock:** a sandbox start holds
  `<version>\bin\runtime.swap.lock` shared
  (`nanosb_platform::sys::lock_shared`, in the runtime's WHP driver
  `whp.rs`, whose support folder is `NANOSB_DEPS_DIR`, else
  `<NANOSB_RUNTIME_DIR>\bin`, else the executable's folder) from before it
  reads the support files until its boot process is ready and gvproxy runs;
  a refill holds it exclusive. A start during a refill waits for it and gets
  the new set; a refill waits for a start in progress. A supervisor takes
  the same lock shared as soon as it starts
  (`runtime::runtime::hold_support_files`, before it binds its control
  socket) and keeps it until its first VM start has read the files, so a
  refill also waits for a supervisor that exists but does not yet show up
  as running. The completion record (size and sha256 of every file) reports
  a mixed set left on disk. The `--version` probe gets 15 s on Windows (a
  first run is often held up by an anti-malware scan) and a run cut off by
  the timeout is not cached.
- **API keys from the shell**: there is no login shell to ask; a GUI app gets
  the user's full environment, so the import reads the app's own. A command
  run with a time limit sits in a kill-on-close Job Object, so whatever it
  started ends with it.
- **MCP import**: Claude Desktop's config is
  `%APPDATA%\Claude\claude_desktop_config.json`; Cursor and Codex sit under
  the profile as on macOS.
- **git / gh** run without a console window; `gh.exe` is looked up on `PATH`.

The Windows test runs set `HOME`, `USERPROFILE` and `NANOSB_HOME` to a
scratch folder (the tests themselves do not enforce it; `%APPDATA%` is only
read, for the MCP import list). Unix-only tests (modes, FIFOs, shell
scripts, `lsof`) are `#[cfg(unix)]`; the link-refusal tests have Windows
variants with junctions (no privilege needed) and file symlinks where the
user may create them, and the helper spawn has Windows variants with `.cmd`
stand-ins.

### Updates

Plan: [`docs/plans/2026-12-16-desktop-and-runtime-updates.md`](plans/2026-12-16-desktop-and-runtime-updates.md)
(U2; the release side is under Packaging → Release). The app updates itself
with the Tauri updater plugin (`desktop/src-tauri/src/updater.rs`, glue in
`commands/update.rs`):

- **Where it looks.** `latest.json` on the fixed `desktop-stable` release
  (`https://github.com/nanosandboxai/nanosandbox/releases/download/desktop-stable/latest.json`);
  `NANOSB_UPDATE_URL` replaces it (a test manifest; release builds take
  `https://` only). Every download is checked against the public key built
  into the app: `build.rs` embeds `desktop/src-tauri/updater.pub` when the
  file exists. A build without it (a dev build, or a release before the key
  was set up) has updates **off** and says so.
- **When.** Once the startup screen is through, then every 12 hours while
  the app is open, if `settings.json` `updates.auto_check` is on (default
  on). Check now runs one at once (`update_check`).
- **What it does** depends on how the app was installed (`InstallKind`):
  the macOS `.app` in a folder the user can write and the Linux AppImage
  (`$APPIMAGE`) download the new version in the background and keep it
  until **Restart to update** (`update_restart`: install, the runtime quit
  policy R1, then `AppHandle::restart`). With `updates.install_on_quit`
  (default off) a downloaded update is also installed when the app quits.
  Nothing restarts on its own. The Linux `.deb` (and an `.app` the user
  cannot replace) only learns that a version exists and gets the command
  that installs it (`install-desktop.sh`). A development build has updates
  off. Windows has no update bundle yet: there the updates are off
  (`InstallKind::Unsupported`) and About says "Updates for Windows aren't
  available yet; install the new setup.exe over this one."
  (`updater::WINDOWS_OFF`); install the new
  `nanosandbox-desktop-windows-amd64-setup.exe` over the old one.
- **Sandboxes keep running.** Their supervisors are separate processes; the
  updated app installs its own runtime into a new version folder at its
  first launch (the startup screen's "Updating Nanosandbox") and leaves the
  old folder to the sandboxes still using it.
- **In the app** (sketch 7d / 7e; `desktop/src/updates.ts`,
  `nsb-settings-about.ts`): Settings → About → **Updates** shows the state
  in its first row (up to date with Check now · Checking… · Downloading X
  with its bytes and bar · *Nanosandbox X is ready* with **Restart to
  update** and What's new · *X is available* with the install command and
  Copy · *Could not check for updates* with the reason · *Updates are off*
  with why), then **Check for updates automatically**, **Install when I
  quit** (in-app installs only) and **Last checked** with Check now when the
  first row has none. A ready (or, for a notice install, available) version
  is announced once per version with a notification (info, stays until
  dismissed) carrying **Restart to update** (or **Open About**). The status
  bar shows nothing for updates.
- **State.** `update_get` returns `UpdateInfo` (`phase`: `off`, `idle`,
  `checking`, `up_to_date`, `available`, `downloading` with bytes, `ready`,
  `failed`; the install kind, the last check, the two settings and, for a
  notice install, the command); every change is broadcast as `app://update`.
### Data paths

| Path | Mechanism |
|---|---|
| Commands (create, kill, list…) | `invoke` → Rust → `SandboxClient` |
| Terminal output | supervisor `exec_pty` → bytes in Rust → `Channel<Vec<u8>>` → `xterm.write(Uint8Array)`, flow-controlled by cumulative acks |
| Terminal input / resize | xterm `onData` → `pty_input`; `ResizeObserver` → `pty_resize` |
| Lists / status | Rust watcher polls `list` and diffs → `app://sandboxes` event |
| Metrics | `metrics` per visible sandbox row |
| Logs | `logs_follow` → Channel |
| Recent logs, Last run, details, boot phase, Reveal folder (Sandboxes drawer) | `logs_recent` → `RecentLogs` (live, else the log file); `sandbox_last_run` → `LastRun` (`state.json`); `sandbox_details` → `SandboxDetails` (`config.json`); `sandbox_boot_phase` (`state.json` `boot`); `sandbox_reveal_project` (`config.json` labels); see [Sandboxes drawer](#sandboxes-drawer) |

### Persistence

All under `$NANOSB_HOME/desktop/` (default `~/.nanosandbox/desktop/`):

| File | Contents |
|---|---|
| `workspace.json` | `version: 1`; `{ panes: [{ id, sandbox, agent, display_name, mode, model, project, branch, project_clone, created }], focused, zoomed, hidden, project?, created_sandboxes?, layout?, drawer_width?, sandboxes_drawer_width? }` (`layout`: `"tabs"` (default) or `"grid"`, the Workspace layout — a file without it opens in Tabs; `drawer_width`: the side drawer's width in px set with the [panel splitter](#workspace-layouts), clamped to 260–560 on load and on save, absent (written only once the splitter is used) = 340; `sandboxes_drawer_width`: the [Sandboxes drawer](#sandboxes-drawer)'s width in px, its own field (a separate panel), clamped to 420–720 on load and on save, absent until its splitter is used = 440; `project`: the toolbar's selected project, absent for "All projects"; `created_sandboxes`: `[{ name, ino, born_secs, born_nanos, started_at }]`, the sandboxes the app created with the fingerprint of their dir taken when they were created (inode, birth time — the inode change time where the platform has none — and `state.json`'s `started_at`), kept after their panes close and dropped once the dir is absent (checked on load and on every `/gc` scan) or the runtime says the sandbox is gone — the only sandboxes the app's `/gc` may remove, and only while every field still matches. All optional, so older files load unchanged; for a file without `created_sandboxes`, panes it marked `created` are fingerprinted from their current dir on load, when it exists and is readable). Written atomically (tmp + fsync + rename), debounced 250 ms, flushed on exit. A corrupt or unknown-version file is moved to `workspace.json.bak` and the app starts empty |
| `sandbox-env/<sandbox>.json` | Version 2: the store entries a sandbox picks and the defaults it excludes, its env file and creation request (see [Environment variables](#environment-variables)); no values; deleted with the sandbox. Only sandboxes created in the app have one |
| `sandbox-skills/<sandbox>.json` | Version 1: the store skills a sandbox picks and the defaults it excludes, the skill files the app wrote under its `state/` (`written`), each skill's applied hash, `restart_pending`, `applied_ms`, and for an imported sandbox `agent_name` and `prompt` (see [Skills at create](#skills-at-create), [Skills from sandbox.yml](#skills-from-sandboxyml)); deleted with the sandbox. Only sandboxes created or imported in the app have one |
| `sandbox-mcp/<sandbox>.json` | Version 1: the store MCP servers a sandbox picks and the defaults it excludes, the server names the app wrote into its agent's file, applied hashes and `restart_pending` (see [MCP servers per sandbox](#mcp-servers-per-sandbox)); deleted with the sandbox |
| `mcp-broker/routes.json` | Version 1: the MCP sign-in proxy's routes, `{version, port, routes: {<token>: {sandbox, entry_id}}}`, 0600 in a 0700 folder (each route token is a capability: keep the file private); no OAuth tokens (sign-ins are in the secret store as `mcp-oauth:<id>`). A bad file is moved to `routes.json.bad-<ms>`; an unreadable one is left alone (see [Signing in to MCP servers](#signing-in-to-mcp-servers)) |
| `store.migrating`, `store.migrated` | The [move into the stores](#moving-to-the-stores): its journal while it runs (ids and account names only) and the marker written once it is done |
| `secrets.vault`, `secrets.key`, `secrets.lock` | The [encrypted secret store](#secret-store): provider key values and the Secrets store's values (XChaCha20-Poly1305), its 32-byte key, and the lock file that serializes writers; all 0600, the `desktop/` directory 0700 |
| `recent.json` | Recent projects, `[{ path, last_used_ms }]`, most recent first, at most 20; written on every successful create |
| `settings.json` | The Settings page's choices, owned by the Rust core (`settings_get` / `settings_set(patch)`, a JSON merge patch where `null` resets a value): `{ version: 1, defaults: { agent, models: { <agent>: <model> }, cpus, memory_mb, timeout_secs, permissions, project: "last_used" \| "ask" }, keys: { import_login_shell, custom: [{ name, agents }] }, env: { entries: [{ id, name, variable, value, default, changed_ms }] }, secrets: { entries: [{ id, name, variable, default, changed_ms }] }, terminal: { font_size, scrollback, cursor_style, cursor_blink }, appearance: { theme, default_layout, theme_migrated }, shortcuts: { <action id>: <binding> \| null } }` (`keys.custom`: the provider keys added in Settings → Provider keys, names and agents only (empty `agents` = every agent), the value lives in the encrypted secret store; `shortcuts`: custom keyboard shortcuts, action id (`new-sandbox`, `focus-1`, …) → canonical binding such as `"Meta+Shift+KeyK"` or `null` (unbound); an action not listed keeps its default, unknown ids are kept and ignored, and a patch's `shortcuts` replaces the whole map; `env.entries` / `secrets.entries`: the [Environment and Secrets stores](#environment-variables) — a Secret entry has no value here (it lives in the encrypted secret store as `secret:<id>`; one found here is dropped with a notice), changed only through the store commands, a `settings_set` patch that would change them is `Conflict`; earlier versions' `env.vars` is moved into them once and removed). Never holds a secret. Written atomically (tmp + fsync + rename, mode 0600). Missing → built-in defaults; unreadable or corrupt → moved to `settings.json.bak` and the defaults are used; a newer `version` (written by a newer app) → the values this app knows are used, the file is never set aside or rewritten, Settings says "Settings were saved by a newer Nanosandbox — changes can't be saved here" and `settings_set` returns `Conflict`; unknown fields (top level or in a section) are kept and written back unchanged; a value of the wrong type or out of range (an unknown agent, a permission level `/add` does not take, …) falls back to its built-in value — each fallback is a notification (toast + bell) and a note on Settings → Sandboxes. `settings_set` rejects an invalid value (`Conflict`) and changes nothing |

The logins for private [registries](#registries) are beside it, in
`$NANOSB_HOME/registry-logins/`, because pulls without the app use them too.

Closing the app never kills sandboxes. On launch every saved pane waits
("Waiting for runtime") until the runtime answers; then a running sandbox
reattaches, a stopped one shows as exited, and one that is gone is dropped.

### Reconcile safety rules

Removing an orphaned project clone (after committing its work and fetching it
back to the source repo as `refs/nanosb/<id>`) is the one destructive action
that runs unprompted at launch, so it acts only on **positive evidence that the
clone's sandbox is gone**. A sandbox counts as gone only when its directory
`$NANOSB_HOME/sandboxes/<name>` no longer exists: the runtime also answers
`NotFound` for a directory with no readable `state.json` yet (a create in
progress, a redeploy, an admission rejection), which is not proof.

1. **Dropped pane** — a saved pane whose sandbox the runtime answered
   `NotFound` for during restore and whose sandbox directory is gone; or
2. **Proven-missing owner** — at least one sandbox dir under
   `$NANOSB_HOME/sandboxes` names the clone in its saved config, every such
   sandbox is `NotFound` and its directory has since disappeared, and every
   input was read without error. A `NotFound` owner whose directory still
   exists leaves the clone listed as unattributed.

It always skips clones a current pane or a saved TUI session references (a
TUI session file that cannot be read or parsed blocks the teardown),
clones younger than 10 minutes (or of unreadable age — an agent may still be
being created), owners the runtime cannot answer for, and multi-repo clones
whose branches cannot all be read. Only projects the app knows (saved panes,
`recent.json`) are scanned. Anything it cannot attribute is left in place and
listed in a notice; `nanosb cleanup` stays the manual fallback.

## Views

The views are the items of the menu (`nsb-rail`), a floating panel beside the
page. It starts slim (64 px, icons with tooltips), so a terminal keeps its
width; its last button makes it wide (248 px: a search, the pages, the projects
with their sandboxes, the library), and the choice is kept. The search finds
pages, projects and sandboxes; in the slim menu its icon widens the menu until
the next start. The foot shows the runtime's state and the host's memory, then
the account button, the [notifications](#notifications) and the button that
widens or shrinks the menu. The account button opens a menu above it:
*Settings*, *Keyboard shortcuts*, *Command palette* (⌘K) and *About
Nanosandbox*. Every page starts with a
title line: its name, a count and its actions.

| View | What it does |
|---|---|
| Overview | The [state of this computer's sandboxes](#overview): what needs you, what your agents are doing and the latest notices |
| Workspace (⌘1) | The panes, as [tabs or a grid](#workspace-layouts) (interactive panes run the agent in a terminal; **headless** panes — agents started headless from New sandbox and imported sandboxes, which have no exec PTY — show the sandbox's log stream read-only, following it while the pane is shown and stopping the stream when it is hidden, killed or closed; `/reconnect` resumes, `/copy` copies the lines, typed text is not sent), the output of the slash commands run from the [palette](#slash-commands) and the [sandbox panel](#sandbox-panel) (summary card; folding [Skills](#skills-in-the-sandbox-panel), MCP servers and changed files, one group for each repository, a click on a file opening it beside the panel; one changes bar; actions bar: Diff, **Upload**, Env). Upload sends host files into the focused pane's sandbox at `/home/developer/.uploads` (the TUI's uploads folder; for a sandbox whose project has its own folder it is beside the project, not in the clone; created first with `fs_mkdir`, and a failure to create it is shown and nothing is sent) through the same upload rules as the Files tab: 100 MB per file, at most 10,000 files, symlinks refused (top level) or skipped (inside a folder), progress in the panel, the result as a [notification](#notifications) |
| Sandboxes (⌘2) | Every sandbox the runtime owns, lifecycle actions that follow the sandbox's real state (*Sandbox states*), [bulk delete](#bulk-delete), the detail drawer (Overview, Logs, Files, Snapshots, Env, Skills — the [Skills section](#skills-in-the-sandbox-panel) of the sandbox panel — and MCP, the sandbox's [MCP servers](#mcp-servers-per-sandbox)), and [Import sandbox.yml](#import-sandboxyml) |
| Images | The shared image cache (Image / Tag / Size / Used by / Pulled). **Pull image** opens a dialog: an image reference (`ghcr.io/org/image:tag`; Docker Hub names like `alpine:3.20` work too), checked as you type (not empty, no spaces), then layers, bytes and a progress bar while it pulls; closing the dialog keeps the pull running; errors stay in the dialog. Pulls trust the OS certificate store (corporate CAs added to the macOS keychain, the Linux CA bundle or the Windows certificate store work), falling back to the bundled Mozilla roots, which Windows also adds unless `SSL_CERT_FILE` or `SSL_CERT_DIR` replaces its store (`runtime/README.md`, "Registry TLS trust"). A running pull shows in its image's row (matched by the normalised reference, `alpine:3.19` ≡ `docker.io/library/alpine:3.19`): Pulled and the row actions give way to a short status (Resolving, Pulling 45 / 120 MB, Extracting), a progress bar and a Cancel pull icon button; a reference not yet listed gets a temporary row at the top that becomes the real row on success and goes away on failure or cancel (a notification says which). Row icon buttons pull again and remove; Remove and **Prune unused** ask in a danger dialog, which also shows the runtime's refusal; [bulk delete](#bulk-delete) skips images a sandbox uses. Needs the `images` capability |
| Volumes | The host's volumes (`$NANOSB_HOME/volumes`; no sandbox needs to run): Name / Kind / Size·quota / Mounted in / Last saved, with Remove, and Browse (reveal the backing folder) or, for a shared volume, a ••• menu ([shared volumes](#shared-volumes)). Kind says where the volume is, *On this device*, and what it is: shared, a disk image or a folder. The head shows "N volumes · size" after a successful read; a first read over 300 ms shows skeleton rows; nothing yet shows the empty state with **Create volume**; a failed read is an error banner with Retry (a [too-old runtime helper](#known-limitations) a warning banner). **Create volume** opens a dialog: Name (letters, digits, `. _ -`; a listed name is caught before sending), Backing *Shared* (chosen first; Size in GB, 16 by default, 1 to 1024), *Managed* (the runtime owns the folder) or *My folder* (*Existing folder* without shared volumes; Choose folder; removing the volume leaves that folder in place), Quota (folders; disabled: not supported in this build); errors stay in the dialog, success closes it with a "Volume … created" notification. Remove asks in a danger dialog; a volume a running sandbox mounts is refused there ([bulk delete](#bulk-delete) skips it). "Mounted in" reloads when a sandbox starts or stops |
| Secrets | The store of secret values (see [Environment variables](#environment-variables)): Name / Variable / the mask (*Value missing* when the secret store lacks it) / **Default** switch / **Used by** (a count, the sandboxes in its tooltip) / *Edit* and *Delete* icon buttons; **Import .env file**, **Add secret** and [bulk delete](#bulk-delete). The head says "N secrets · M default". Values are write-only. Provider keys stay in [Settings → Provider keys](#settings) |
| Environment | The store of plain variables: the same table with the value shown, **Import .env file**, **Add variable** and [bulk delete](#bulk-delete). The head says "N variables · M default" |
| Skills | The [skill store](#skills-page): Name / Description / Source chip / **Default** switch / *Update* (when a Refresh found a newer catalog version) / *Edit* and *Delete*; **Refresh**, **Catalogs**, **New skill**, **Add skills** and [bulk delete](#bulk-delete). The head says "N skills · M default" |
| MCP servers | The [MCP store](#mcp-store): Name / Description / Transport chip (Local, Remote) / Source chip / **Default** switch / *Edit* and *Delete*; **Refresh**, **Catalogs…**, **New server**, **Add servers** and [bulk delete](#bulk-delete) |
| Artifacts | The [library of files](#artifacts) sandboxes start with: Name / Size / Given to / Used by / Changed, *Download*, *Edit* and *Delete*; **Upload** (or drop files on the page) and [bulk delete](#bulk-delete). The head says "N files, size" |
| Projects | The [projects](#projects): Name / Folders / Git repositories / Sandboxes / Last launch, and an icon that opens the project in the Workspace; a row opens the project beside the list (*Open in Workspace*, *Launch agent*, *Edit project*, *Delete project*; tabs Setup and Sandboxes); **Uncategorized**, the sandboxes without one; **New project** |
| Settings (account button) | [Settings](#settings): Sandboxes, Provider keys, Runtime & storage, Terminal & appearance, Keyboard shortcuts, About — the sections in a list on the left under *Find a setting*, one section at a time |

### Overview

`nsb-overview` answers "is there something for me to do?". The app still starts
in the Workspace. Three numbers lead to their pages: the sandboxes that are up,
the vCPUs and memory they have, and the projects. *Needs you* is there only when
something does: a sandbox that failed (*Restart*, or its details when a restart
would lose files), one that takes too long to stop, and the notices that ask for
something (`needsUser`). *What your agents are doing* lists the sandboxes that
are up, those with an agent first, with their project, branch, use and a button
to their terminal. *Latest* has the newest other notices. What it shows is worked
out in `overview.ts`, from what the other pages have already read; only the use
of the listed sandboxes is asked for, while the page is shown.

### Registries

*Registries* on the Images page (`nsb-registries`) has the logins for private
image registries: *Add registry* takes the registry (`ghcr.io`,
`registry.example.com:5000`; Docker Hub is `docker.io`), a user name and a
password or token. A changed login keeps its password when the field stays empty.
*Try it* opens *Pull image* with the registry filled in.

`crates/registry-logins` keeps them, encrypted with the cipher of the
[secret store](#secret-store) (XChaCha20-Poly1305) and a key of their own, in
`$NANOSB_HOME/registry-logins/`: `logins.vault`, `logins.key` and `logins.lock`,
each 0600 in a 0700 folder. The system's keychain is not used. They are not in the
app's own store because a pull also runs without the app: the runtime reads them
for each pull, from the app, `nanosb` or a sandbox's start, before Docker's logins.
As with that store, a copied vault is of no use without its key, but a program that
runs as you can read both. A password goes in and never comes back to the page
(`registry_logins`, `registry_login_save`, `registry_login_remove`). A damaged vault
is an error that names its folder, and is never replaced.

### Projects

A project is a name that keeps sandboxes together. It can also have a list of folders on this computer and a
list of [Git repositories](#git-repositories), up to 10 of each: what a new sandbox of it is offered. Only the
name is needed. What a sandbox really works with is chosen when it is launched ([the launch form](#the-launch-form)) and
belongs to the sandbox: a choice made there never changes the project, and a change to the project never changes a
sandbox that is there.

`project_list.rs` keeps them in `$NANOSB_HOME/desktop/project-list.json` (id, name, folders, repositories, last
launch). A folder the CLI knows (`~/.nanosandbox/projects.json`), one from `recent.json` and one that only a
sandbox names is a project too: it is named like the folder, its path is its id, and it gets a record with that id
when it is changed. The CLI doesn't read the app's file. A new sandbox says its project itself (the label
`nanosb.project-id`, empty for none); one from before belongs to the project of its folder. Names are unique
(up to 64 characters).

The Projects page (`nsb-projects`) has the columns of the web app's, and a row opens `nsb-project-drawer`. *New project* (the
page, the plus on the menu's Projects line, or the launch form's picker) and *Edit project* are the dialog
`nsb-project-dialog`, saved in one step (`project_save`). A folder is pasted, taken from the known ones or from the
system's picker (`project_folder_look` checks it). ⌘O makes a project of a folder at once.
*Delete project* takes only the project out: folders, repositories and the app's copies are never touched. Its
sandboxes go on under **Uncategorized**; only a folder that is a project by its path can't be deleted while
sandboxes work in it. A folder that is gone says *Folder not found*. The
last row, **Uncategorized**, counts the sandboxes without a project.

The menu lists every project with a sandbox, the one the Workspace shows, and
the three last used others; *Show all N* opens the page. A project's name opens
it in the Workspace, the arrow folds its sandboxes, and the plus that shows on
hover opens New sandbox with the project filled in.

#### Git repositories

*Add repository*, in a project and in the launch form (`nsb-source-list`), takes an https or ssh address, or the
folder of a repository on this computer. An address with a password or token in it is refused. The field also
offers your repositories on GitHub, newest work first, when GitHub's `gh` is signed in on this computer
(`repo_list.rs`, `project_repositories`: at most 500), each with a chip: **Public**, **Private** or **On this
Mac** (*On this computer* elsewhere). The app only asks `gh`, and never sees its token. Without `gh` the address is typed.

The app also asks each listed repository's server whether this computer can use it (`repo_look.rs`,
`project_repository_look`: `git ls-remote`, at most 20 seconds): first without any sign-in, then with the user's own. The chip
is **Public**, **Private** or **No access**, and *Checking* until then; a repository on this computer has only *On this Mac*. An answer
holds for 5 minutes (`src/repository-looks.ts`). In the launch form a ticked repository that can't be used, and that the app has no copy of,
keeps Launch off: the reason stands under the list, with *Check again*.

Nothing is copied when a repository joins a project. The first launch with it copies it (`project_copy`,
`git_project.rs`) to `$NANOSB_HOME/projects/<name>` with the user's own git, so the computer's credential helper or
SSH key signs in; the form shows how far it is, and Cancel stops it. The app asks for no password and never prompts. The copy
is made under a draft name and renamed when it is complete: Cancel or an error leaves nothing. The same
repository again, over https or ssh, uses the copy that is there; a name another repository has gets a number. Submodules are not copied.

The copy is an ordinary clone. Before each new sandbox the app fetches its branch and moves the copy forward
(fast-forward only). When that isn't possible (no network, commits only this copy has) the sandbox starts from the
copy as it is, and a notice says so with the age of its last commit. A copy is only the start of clones: the agent
never works in it, and the app never deletes it.

### Shared volumes

A [shared volume](decisions/shared-volumes.md) is a disk that the runtime makes and keeps saved versions of. Its row says whose
home it is (*Home of shop*, the folder in the tooltip), which running sandbox writes to it (*web writes to it*) and when it was last saved.
`commands/volumes.rs` answers from the helper's `volume_*` verbs and each sandbox's `config.json`; a sandbox is matched by the
volume's name, because one that only reads has a copy of the disk.

| Action | What it does |
|---|---|
| Save a version (`volume_save`) | Saves now, also while a sandbox writes; the version stays until the volume is removed |
| Versions (`volume_versions`, `volume_restore`) | A side sheet, newest first. **Restore** asks first and is off while a sandbox writes to the volume; the runtime saves the present content before it goes back |
| Copy (`volume_copy`) | Asks for the name of the new volume (`<name>-copy`) |
| Remove (`volume_remove`) | Says that the saved versions go too, which sandboxes cannot start without it, and for a home that the next sandbox of the project starts with an empty one |

The actions need the helper's `shared_volumes` capability. With an older helper the page lists the other volumes and a warning
banner says that shared volumes are missing (the calls answer `Unsupported`).

### Bulk delete

Sandboxes, Images, Volumes, Secrets, Environment and Skills share one pattern (sketch `#sb-bulk`;
`desktop/src/bulk.ts` for the rules, `desktop/src/components/bulk-select.ts`
for the controls):

- A kit `nsb-checkbox` in a narrow first column, per row and in the header
  (checked when every shown row is, mixed for some). Space on a focused row
  toggles it; ⌘A / Ctrl+A in the table selects every shown row. A row that
  goes away, or that the Sandboxes filter hides, leaves the selection, so
  nothing is deleted unseen.
- While anything is selected the page head shows **N selected · Delete ·
  Clear**. Delete asks once in the kit's danger dialog (focus on Cancel),
  naming the first five rows that go ("… and 3 more"; the result
  notification lists every one). On Sandboxes the dialog stays open and busy
  ("Removing web (2 of 5)…") until every row was tried. Running sandboxes in the selection are stopped
  first and the dialog says so (its button reads **Stop and delete**).
- Rows in use are left alone and named with the reason: an image any sandbox
  (running or stopped) uses, a volume a running sandbox mounts. When every
  selected row is in use nothing is asked; an info notification says why.
  The dialog says when saved versions of shared volumes go too.
- The rows go one after another through single-item commands
  (`sandbox_stop_and_remove`, `image_remove` without force, `volume_remove`,
  `store_delete` with one id): no protocol verb of its own, and a failure never stops
  the rest.
- A sandbox is never removed while its VM may still run: the runtime's
  `stop` only asks for a shutdown and its `remove` deletes the sandbox
  folder (socket, state) at once. `sandbox_stop_and_remove` (and the row's
  Remove, `sandbox_action remove`, and **Prune stopped**,
  `sandboxes_prune_stopped`, which take the same path, so a pruned
  sandbox's clones are saved under its `nanosb.branch` label before its
  config goes;
  `desktop/src-tauri/src/remove.rs`) stops a sandbox that is not stopped
  (running, starting, paused), waits until the runtime reports it stopped
  (at most 75 s, as long as `nanosb apply` gives a stop with the guest's flush,
  and beyond it while a save of its work moves on (Windows, `save-progress.json`,
  see `docs/windows.md`); past that it removes nothing and says "… is still stopping,
  so it was not removed. Try again in a moment."), confirms with a fresh
  state query that it stopped (the client's wait takes a dropped connection
  as "stopped"; if the runtime cannot be reached or still reports it
  running, nothing is saved or removed: "Couldn't confirm that … stopped"),
  then saves its project
  work with the `/kill` teardown (auto-commit, fetch back to the source
  repo's `refs/nanosb/<id>`, remove the clone): a pane's clone, or the clones
  its saved `config.json` / `deploy.json` names (the orphan scan's evidence;
  a clone a TUI session has open refuses). Only then is it removed and its
  panes closed. A failed save keeps the sandbox and its clone. A sandbox the
  runtime no longer knows is already gone: its work is still saved, its
  panes closed and its env forgotten, and it counts as removed. The confirm
  says "Project work is saved to its branch first." when a selected sandbox
  has a clone (a pane's, or one its config names; `sandboxes_project_work`).
  The row's Delete stays open and busy too ("Stopping…" for a sandbox that
  is not stopped) and keeps a refusal in the dialog. One [notification](#notifications) reports
  the result, e.g. "2 sandboxes removed, 1 failed" with each failure's plain
  reason and each skipped row (success when nothing failed, a warning when
  some did, an error when none went; Copy details has the raw errors).
  Secret values never appear: rows and messages name the key and its sandbox.

### Window chrome

The app draws one 34 px strip itself, the same in full screen, with our own
window controls at its left end. Per platform:

- **Linux** (`tauri.conf.json`): no native title bar — `decorations: false`,
  `resizable`, minimum 900×600, native shadow.
- **macOS** (`tauri.macos.conf.json`, merged over it; `app.windows` is
  repeated whole because a merge patch replaces arrays): the native frame
  stays — rounded corners, shadow, native full screen — with
  `titleBarStyle: "Overlay"` (transparent title bar, content from y = 0) and
  `hiddenTitle`, dark `theme` and `backgroundColor` (the area behind the
  WebView and the full-screen reveal stay dark), minimum 900×600. The
  window keeps **macOS's own traffic lights** (close, minimise, zoom with
  the system's Fill, tiling and full-screen menu on hover), placed in the
  title bar where the app's dots would be (`trafficLightPosition` x 14) and
  centred in the 34 px bar: AppKit's button size and offset change with macOS,
  so `window_menu::create_window` reads them and makes the window itself
  (`create: false`, y 19 is macOS 26's); the WebView draws no dots there and
  keeps their 60 px empty (`window_native_controls` → `nsb-window-controls`
  `native`).

On **Windows** (sketch 1g) the window has no system title bar either
(`decorations: false`), and the app draws Windows caption buttons at the
bar's **right** end instead of the dots at its left (the separator goes with
them): Minimize, Maximize and Close, each 46 px wide and as tall as the bar,
with 10 px glyphs of 1 px stroke (`nsb-window-controls` `win`, chosen by
`isWindows()` in `keymap.ts`; the bar `nsb-titlebar` places them). Hover
lightens the button (`rgba(255,255,255,.08)`) and its glyph; Close hovers
`#c42b1c` with a white glyph; pressed is a little darker; an unfocused window
dims the glyphs. While the window is maximised Maximize is **Restore down**
(its glyph and title): the state is read with `isMaximized` and kept current
by `onResized` (`watchMaximized` in `window.ts`; both are covered by
`core:window:default`, no extra permission). Maximize / Restore is `window_zoom`
(toggle maximised), Minimize and Close are the window API's. Empty bar space
drags the window and a double-click there maximises / restores. There is no
Snap Layouts flyout over Maximize (that needs the system's own caption);
Win+Arrow and edge snapping work as usual.

On Linux the controls are the WebView's three 12 px dots in macOS order: close, minimise, zoom. They
are grey while the window is focused, take the traffic-light colours and their
glyphs (×, −, ⤢) when the group is hovered, and dim while the window is
unfocused. Close closes the window (the app quits; sandboxes keep running),
minimise minimises, zoom fills the screen; ⌥-click or a long press on zoom
toggles full screen. Zoom (the Linux dot, Window → Zoom and a double-click
on the bar) is the core's `window_zoom` (`window_menu.rs`): on macOS it
works like the system's **Fill**: the window takes the screen's visible
frame (above the Dock; up to the top edge when the menu bar hides itself,
`NSMenu.menuBarVisible`, as the system's own windows do; else below the
menu bar) and a second zoom puts back its earlier frame; on Linux it
toggles maximised. Empty bar space and the separators drag the
window and a double-click there follows the macOS setting "Double-click a
window's title bar to" (`AppleActionOnDoubleClick`: Fill, the default;
Minimize; or nothing); the controls never drag. The other calls
go through the Tauri window API with only the permissions they need
(`capabilities/default.json`: `core:window:allow-start-dragging`,
`-close`, `-minimize`, `-toggle-maximize`, `-set-fullscreen`). Keys have one
owner each: on macOS the app menu's own Window → Minimize (⌘M), Zoom and
View → Toggle Full Screen (⌃⌘F) items act on the window (the page never
handles ⌘M / ⌃⌘F); on Linux the page handles Ctrl+Shift+M / Ctrl+Shift+F.
⌘Q quits as before.

The rest of the strip is empty and drags the window. The search, the account
button and the notifications bell are in the [menu](#views); the project and
**New sandbox** (its chevron: *New sandbox* and *Import sandbox.yml*, which
opens the [import sheet](#import-sandboxyml) over the current view) are on the
title line of the pages they belong to. The bell lists this session's
notifications as cards above it (see [Notifications](#notifications)), with a
dot while any is unread; nothing is persisted. The runtime banners show below
the strip.

### Notifications

One place for them (variant A of `desktop/design/sketches/toast-variants.html`,
sketch screen 5d). Every page reports through `notify({ tone, title, detail?,
action?, source?, raw?, subject?, link? })` (`desktop/src/notices.ts`;
`subject` is the sandbox or agent it is about, `link` a URL it carries); the shell's one toaster shows
it bottom right, 12 px from the right edge,
newest at the bottom, at most three at a time (older ones collapse into
"+N more", which opens the bell). Success and info hide after 4 s (paused
while hovered or focused); warnings, errors and any toast with an action
(Open storage, Open in browser) stay until dismissed. Each is a live region
(status, alert for errors); reduced motion fades only. Every notification is
also kept in the bell, including the core's background notices (`app://notice`
and the ones raised before the page loaded: leftover-clone cleanup, reconcile
results, settings fallbacks, commit-poller messages), which arrive as info.
Every error toast also has **Copy details**: it copies the raw error the bell
keeps (`code: message`, else the title and detail) with
`navigator.clipboard` and says "Copied" for a moment; the toast stays. A
toast's heading is the title then its subject ("Sign-in link detected ·
gemini"), and a link with no detail is its message.

The bell (option B of `desktop/design/sketches/notifications-variants.html`)
shows each notification as a card: tone dot, title, the subject as a mono
chip, how long ago, one line of detail, a link as one truncated mono line (the
full URL in its tooltip), the raw error under an error's words, and its action
plus **Copy link** for a link. Cards that wait on the user (warnings, errors,
any with an action) carry an accent rail in their tone and come first; the
rest follow newest first. Hovering a card shows × to dismiss it; **Clear
all** in the head empties the list. Tab cycles through the popover's buttons,
Esc or an outside click closes it, and opening it marks everything read. A
kill is worded by the app from the teardown result ("Killed" with the sandbox
as its chip: work committed and fetched back, no clone on record so teardown
was skipped, "Killed, its clone stays" when another sandbox works in it, or an
error card when the teardown failed).

Errors are worded plainly (`desktop/src/errors.ts`): the title says what
failed ("Could not remove pgdata"), the detail one sentence for the class of
failure (the runtime is starting or restarting — "this takes a moment" — or
the reason it needs attention, never "restart the app"; it did not answer
in time; permission denied; not found; the runtime's own reason for a
conflict). Runtime admission refusals get their own title: disk full →
*Not enough disk space to start a sandbox*, "785 MB free, 2 GB needed.", with
**Open storage** (Settings → Runtime & storage); too many sandboxes running;
not enough memory or CPUs. A create that misses a runtime file says which
file and where ("The runtime files are incomplete: exec-agent is missing
from …"), with **Repair installation** (the banner's confirm) when the app
has a bundled runtime, else **Open runtime settings**. The raw `Code: message` stays in the bell entry;
no `snake_case:` code reaches a toast. A notification never carries a secret
or provider key value.

The stack is a manual popover in the top layer; while a dialog or sheet is
open it moves into it (a modal makes the rest of the page inert), so a toast
raised then is drawn above it and its action can be clicked. Settings
controls that apply instantly show no "saved" toast; only a failure is
notified.

Inline messages stay only where they belong to a place: validation next to
its field, errors inside an open dialog or sheet, progress lines, and page
states (a failed load with Retry, empty, unsupported, read-only Settings, the
runtime banner). They use the same plain words (`errorText`): a disk-full
refusal in New sandbox reads "Not enough disk space to start a sandbox.
785 MB free, 2 GB needed." in the sheet, and a failed start-up step shows
its plain sentence with the raw text in its tooltip.

### Settings

The sections (Sandboxes, Provider keys, Runtime & storage, Terminal &
appearance, Keyboard shortcuts, About) are a list at the page's left, under
*Find a setting* (narrows the list, jumps to the first matching setting and highlights it). One section shows at a
time, as cards of rows. Every row puts the label, with its help text under it,
on the left and the control (select, field, switch, segmented buttons, slider,
buttons or value) at the right end of the row; the keys table keeps its table
layout. The page is built from the `@nanosandbox/ui` kit
(`nsb-segmented`, `nsb-section`, `nsb-card`, `nsb-row` and the kit's controls;
confirms are `nsb-dialog`). The selected section is remembered per viewer (`localStorage`).
Every choice is saved by the Rust core to `settings.json` (see
[Persistence](#persistence)).

- **Sandboxes** (the defaults; formerly *Sandbox defaults*) — what the New sandbox sheet starts with: default agent,
  default model per agent (from the provider catalog), size, timeout,
  permissions (`default` / `accept-edits` / `allow-all`, the levels
  `/add --permissions` takes) and the project (*Last used*: the title line's
  selection, else the focused pane's or the most recent project; *Ask*: none
  unless the title line has one selected). A [size](#sandbox-sizes)
  saves its two numbers; the timeout follows the [field
  validation](desktop-ui.md#field-validation) rules: an invalid value shows its
  reason under the field and is not saved. The sheet can override every value per sandbox, and doing
  so never changes the saved defaults. *Reset defaults* clears
  them. The app has no other create knobs (network policy, …) because `/add`
  has none.
- **Provider keys** — a short list (Key 34 % / Used by 26 % / Source 16 % /
  actions 24 %, fixed columns, actions right-aligned): the common keys
  (`COMMON_KEYS` in `keys.rs`: ANTHROPIC_API_KEY, CLAUDE_CODE_OAUTH_TOKEN,
  OPENAI_API_KEY, CODEX_API_KEY, CURSOR_API_KEY, GEMINI_API_KEY,
  GOOGLE_API_KEY, OPENROUTER_API_KEY, OPENCODE_API_KEY, AWS_ACCESS_KEY_ID,
  AWS_SECRET_ACCESS_KEY, AZURE_OPENAI_API_KEY, GROQ_API_KEY,
  DEEPSEEK_API_KEY, XAI_API_KEY, MISTRAL_API_KEY), every other catalog key
  that has a value from any source, and the keys you added. The rest of the
  catalog (BAKERYHUB_API_KEY, …) is not listed but agents still get it, and
  *Add key* suggests it (the Name field is a combobox listing those keys
  with the agents that read them). *Add key* opens a dialog: a name (a catalog key, or
  your own: `^[A-Z_][A-Z0-9_]{1,63}$`, not PATH, HOME, USER, SHELL, TERM,
  LANG, PWD, TMPDIR, LD_*, DYLD_*, NANOSB_* or KRUN_*; validated as typed), an
  optional value (password field) and who gets it — a catalog key goes to
  the agents that accept it, your own key to *All agents* or the agents you
  tick. The name and agents are saved in `settings.json` (`keys.custom`, names
  only); new sandboxes of those agents get the key when the resolver finds a
  value. The source is where agent creation would find it —
  *Environment* (the app's own environment), *Login shell* (the opt-in
  import), *Stored* (the app's [encrypted secret store](#secret-store),
  account = the key name) or *Missing*. *Set key* /
  *Edit* open a dialog that takes a new value (the stored one is never shown)
  in a password field cleared once sent; errors stay in the dialog.
  *Save* copies the value the app already sees into the secret store
  (it never reaches the WebView; its tooltip says to unset the variable in
  your shell to remove it); *Remove* deletes the stored value and an added
  row's *Delete* removes its value and the row — both ask first (danger
  dialog). A key's value is looked up in the app's environment, then the
  login-shell import, then the secret store (a sandbox's `--use-env` keys resolve
  the same way). The New sandbox sheet's key status
  (`agents_catalog`, `env_keys`) uses the same resolver plus the app-wide
  variables (the [Environment](#environment-variables) page; a secret only when the secret store has
  its value), which every new sandbox gets, so it shows what creation will
  actually find. Creation refuses an agent none of whose keys is found,
  except an interactive start of an agent that can sign in or set up keys
  inside the agent (`INTERACTIVE_SIGN_IN_AGENTS` in `new_agent.rs`, the
  catalog's `interactive_sign_in`, mirroring the TUI's advisory validation:
  claude, codex, cursor, goose, opencode, crush, aider and oh-my-openagent,
  which takes a provider key in its own UI); a headless start always needs a
  key. Gemini always needs one: Google ended Gemini CLI sign-in for personal
  Google accounts on 2026-06-18, and the refusal says so (`GEMINI_API_KEY`
  for the Gemini API; `GOOGLE_API_KEY` with `GOOGLE_CLOUD_PROJECT` or
  `GOOGLE_GENAI_USE_VERTEXAI=true` for Vertex AI). Then creation sets
  `security.auth.selectedType` in the sandbox's `~/.gemini/settings.json`
  (`vertex-ai` for that Vertex setup, else `gemini-api-key`; a
  `GOOGLE_API_KEY` alone selects nothing) so Gemini CLI starts without its
  auth menu — other settings kept, a type the user picked (anything but
  these two) never changed, and one of these two updated when the keys
  change (atomic write). An interactive Goose pane
  with no provider set or saved opens `goose configure` first, then the
  session. Names only cross IPC, never values. Below the keys, the
  **Secret store** card: where the store is and how many values it holds,
  **Reset secret store** (danger confirm; deletes the vault and its key file,
  so every stored key and secret then shows *Missing*). A store that
  cannot be read shows a notice with the reason above the keys. The last
  card, **From your login shell**, holds *Import from login shell* (off by
  default; see [Provider keys: security](#provider-keys-security) for what it runs) with its last
  result under the label ("Imported at launch: …", or why it failed).
- **Runtime & storage** — the runtime's **State** (dot + Starting / Running /
  Restarting / Needs attention, with the reason), runtime and protocol
  version, **Source** (started by the app, its own runtime or an installed
  one, while the helper the app started still serves; otherwise shared),
  **Runtime folder** (`$NANOSB_HOME/desktop/runtime/<version>` and the
  version its helper reports; none in a dev build), **Last restart**
  (when the runtime last came back, this launch), its socket and
  capabilities, and **Controls**: Restart runtime (asks first while sandboxes
  run or another client is, or may be, connected), Repair installation (asks first; disabled in a build without a
  bundle) and Open helper log (`runtime_info`, `runtime_restart`,
  `runtime_repair`, `runtime_log_open`). The card says what quitting does
  (decision R1). Then the outdated-runtime warning, and the data folders
  (`$NANOSB_HOME`, `$NANOSB_HOME/desktop` with `workspace.json`, `recent.json`
  and `settings.json`, `$NANOSB_HOME/sandboxes`) with *Reveal* / *Copy*;
  **Disk usage** under `$NANOSB_HOME` as a bar by directory (`/disk`'s
  `clones`, `sandboxes`, `sessions`, `bundles`, `images` via
  `storage_summary`, plus the free space on that disk); the **Image cache**
  size (the sum of `image_list`, only with the runtime's `images` capability);
  and **Cleanup**: *Preview cleanup* runs `/gc --dry-run` and *Clean up* runs
  `/gc` with its existing confirm — both only ever touch stopped sandboxes the
  app created (no new destructive path).
- **Terminal & appearance** — the theme (Dark / Light / System, also `/theme`;
  saved in `settings.json` — the value earlier versions kept in the WebView's
  `localStorage` is moved there once, `appearance.theme_migrated`), the
  default Workspace layout (Tabs / Grid: the layout of a workspace that starts
  with no panes; the Workspace's own toggle still switches), the terminal
  font size (10–20 px), scrollback (1,000–100,000 lines), cursor style (block /
  bar / underline) and cursor blink (its own row) — applied live to every open terminal and to new
  ones.
- **Keyboard shortcuts** — every app shortcut as a row with an
  `nsb-shortcut-field` (key caps in this platform's notation), rebindable,
  with the locked keys shown with a lock; see [Custom shortcuts](#custom-shortcuts).
- **About** — the logo, app and runtime versions, licence and links (opened in
  the browser).

#### Environment variables

The **Secrets** and **Environment** pages are two **stores** of reusable
entries (`desktop/src-tauri/src/entry_store.rs`). An entry has a **Name**
(unique in its store, at most 128 characters), the **Variable** it sets
(`^[A-Za-z_][A-Za-z0-9_]{0,127}$`, not PATH, HOME, USER, SHELL, TERM, LANG,
PWD, TMPDIR, LD_*, DYLD_*, NANOSB_* or KRUN_*; it copies the Name while the
Name is a valid variable name), a **Value** (≤ 32 KiB, no NUL; Environment:
plain and shown; Secrets: write-only, in the encrypted secret store) and
**Default for all sandboxes**. A default reaches every sandbox the app
creates or recreates; any other entry is only stored until a sandbox picks
it. Two entries for the same Variable can both be stored (a work and a
personal `OPENAI_API_KEY`), and the rules keep one per sandbox: two defaults
never set the same Variable (switching the second on is refused, naming the
first), ticking an entry for a sandbox unticks every other entry for its
Variable there, and editing an entry's Variable so that a sandbox would pick
two entries for one Variable is refused, naming the sandboxes. Turning an
entry into a default while a sandbox picks another entry for that Variable
is allowed: the pick wins for that sandbox, whose picker shows the default
unticked.

Where a new sandbox's environment comes from, later wins
(`new_agent::agent_env`, layers by how an entry reaches the sandbox):

1. **Default entries** the sandbox uses (both stores).
2. **Provider keys** the agent accepts, and the keys you added for it (the
   resolver: app environment → login-shell import → secret store).
3. **The sandbox's env file** (`--env-file`, *Load .env file* in the sheet;
   see *Env file format* below).
4. **Picked entries** (both stores): how a sandbox uses the work
   `OPENAI_API_KEY` over a provider key.
5. **`--use-env` picks** (explicit, highest).

The store pages (`nsb-store-page`; `nsb-secrets` and `nsb-environment` are it
with `kind` set) list the entries: a checkbox, Name, Variable, Value
(Environment: the value; Secrets: a lock and `••••••••`, or *Value missing*
when the secret store lacks it — never a value), **Default** (a switch that
saves at once; a refusal is a notification and the switch goes back),
**Used by** (how many sandboxes use it, their names in the tooltip; `—` for
none) and the *Edit* and *Delete* icon buttons. The head says "N secrets ·
M default" (or "N variables · …") and holds **Import .env file** and **Add
secret** / **Add variable** (and the [bulk delete](#bulk-delete) bar while
rows are ticked). *Add* and *Edit* open the store dialog
(`nsb-store-dialog`): Name, Variable, Value (Secrets: a password field;
blank on *Edit* keeps the value) and *Default for all sandboxes*; it saves
through `store_save`, closes and notifies "<name> added" / "<name> saved",
and keeps a refusal inside. *Import .env file* opens a file picker, then a
preview (`nsb-env-editor`): every variable found (see *Env file format*
below; files over 256 KiB are refused) with **Secret** — on for names
containing KEY, TOKEN, SECRET, PASS, PWD, CREDENTIAL, AUTH or PRIVATE: the
row goes to Secrets and its value stays in Rust (the file is read again on
save); off, it goes to Environment — and *Add*, or *Keep* | *Replace* for a
Name the chosen store has, and the lines it skips with the reason. Imported
entries are not defaults. *Delete* and bulk delete ask first in the kit's
danger dialog; when sandboxes use what goes, it names them and says they
lose it at their next recreate (they are marked pending). Every result is a
[notification](#notifications). With no entries the page says "No secrets
yet. Add one here and choose it for a sandbox, or make it a default for
all." (or "No variables yet. …").

**Choosing per sandbox.** The launch form chooses entries in [What it gets](#what-it-gets). The sandbox panel's Env sheet has a picker (`nsb-entry-picker`) with
two groups, **Secrets** and **Environment**, each table under a heading row
(Name · Variable · Value): every entry as a row with a checkbox, Name,
Variable and the value (Variable and value in mono, a secret masked),
defaults ticked and tagged `default`. The checkbox column, the group title
and the table share one left edge; *New secret* / *New variable* end on the
table's right edge. Ticking an entry unticks the other entries for its
Variable and says "Replaces <name> for this sandbox" under it; unticking a
default excludes it for this sandbox. *New secret* / *New variable* open the
store dialog and tick the new entry. The **Env file** row under the groups
(label and help on the left, *Load .env file* / *Remove* at its right end)
sets the sandbox's env file (read when it starts). The launch form sends the
picks (`NewAgentReq.picks`, entry ids). The sheet has no field for
`--use-env` key names (its *From this computer's environment* group was
removed); `NewAgentReq.use_env` is unchanged. Names reach a create without
the sheet: the palette's `/add … --use-env KEY` creates directly, and Retry
of a failed create sends its request again (see *`--use-env` names*
below). The picker's instant feedback
mirrors `entry_store::{effective, tick}` in `desktop/src/entry-picks.ts`;
Rust stays authoritative.

**Which sandboxes.** Defaults and picks apply to sandboxes created or
recreated from the app: they have a `sandbox-env/<sandbox>.json` (or their
create is running in the app). A TUI, CLI or Import sandbox.yml sandbox gets
none of them: its panel Env sheet, its drawer Env tab and `/env` say "This
sandbox wasn't created in the app. Its variables come from where it was
started." (`SandboxEnv.managed` is `false`, with no entries), and
`/env KEY=VALUE` refuses with "This sandbox wasn't created in the app, so
its variables can't be changed here." and creates nothing. *Used by* and the
delete confirm count only sandboxes with a file.

**Env file format.** A sandbox's env file and an imported `.env` file are
read by one parser (`env_vars::parse_dotenv`). A sandbox's env file keeps the
TUI's `--env-file` guards — not a symlink, a regular file, at most 1 MiB
(`read_env_file`); an import follows a symlink and takes at most 256 KiB
(`read_dotenv`). Compared with the earlier desktop reader (the TUI's
`KEY=value` split):

- quotes are removed: `'…'` is literal, `"…"` takes the escapes `\n`, `\r`,
  `\t`, `\"` and `\\`; text after the closing quote other than a comment is
  an error;
- an unquoted value ends at ` #` (an inline comment);
- `export KEY=…` is read as `KEY=…`;
- a name must follow the variable-name rule and not be reserved;
- no interpolation (`$HOME` stays as written);
- a name set again: the later line wins.

A line that cannot be read (no `=`, a bad or reserved name, an unclosed
quote, a value over 32 KiB) is no longer skipped silently: creating or
recreating the sandbox, and setting the file, are refused with the line
numbers and reasons (never the values).

Storage. Environment entries are `settings.json` `env.entries`
(`[{ id, name, variable, value, default, changed_ms }]`); Secret entries are
`secrets.entries` (`[{ id, name, variable, default, changed_ms }]`, no
value): the value lives only in the [encrypted secret store](#secret-store)
under account `secret:<id>`. `id` is a stable random id (16 hex
characters), so renaming an entry keeps every sandbox's reference;
`changed_ms` rises when the value, Variable or default changes. A sandbox's
choices are `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json`
(`{ version: 2, picks: { picked: [id], excluded: [id] }, env_file?, pending,
changed_ms, picks_changed_ms, applied_ms, request }`): it uses every default
whose id is not in `excluded` plus every entry in `picked` (a default added
later reaches it at its next recreate); `request` is the New sandbox request
it was created from, without picks, so it can be recreated; `pending` =
changed since; `changed_ms` = when the panel last changed it;
`picks_changed_ms` = when its picks last changed; `applied_ms` = when the
create or recreate it runs from started. The file is written atomically with
mode 0600 when the sandbox is created. Picks saved in a sandbox's panel
while it is still starting (or being recreated) are kept and stay pending,
since the sandbox did not get them; anything older in the file was left by
an earlier sandbox of the same name and is replaced. The file is deleted
with the sandbox (Remove, *Remove stopped*, `/gc`); `/kill` and
`/destroy` only stop it, so it keeps its file and starts again as before;
the entries stay in their stores. An older app refuses a version 2 file
(it says it was saved by a newer Nanosandbox).

Commands: `store_list(kind)` (the entries, each with its *Used by*, and the
secret store's name), `store_save(kind, input)` (add with `id: null`, or
edit; a Secret's `value: null` keeps it), `store_delete(kind, ids)`,
`store_import_preview(path)`, `store_import_apply(path, picks)`; per
sandbox `sandbox_env_get(name)` (every entry with `ticked`, its saved
`picks` — ids only; the panel applies a tick to them, never rebuilds them
from the rows, so a pick of an entry that became a default later stays a
pick — its env file, `pending`, `changed_since_start`, `managed`),
`sandbox_picks_set(name, picks)`, `sandbox_env_file_set(name, path?)` and
`sandbox_recreate(name)`.
`SandboxEnv.recreate_blocked` is why Apply and recreate would be refused up
front (below), or `null`; the panel disables the button with it as the
tooltip. The panel says **Changed since start** when an entry the sandbox
uses was edited after it started (`changed_ms` > `applied_ms`).

#### Moving to the stores

Earlier versions kept app-wide variables (`settings.json` `env.vars`, a
secret's value under `env:<NAME>`) and each sandbox's own variables
(`sandbox-env/<sandbox>.json` version 1 `vars`, a secret's value under
`sandbox:<sandbox>:<NAME>`), and pushed Secrets into running sandboxes
through the runtime. The first launch of this version moves them once
(`entry_migrate.rs`, when the secret store can be read; a value an earlier
version kept only in the OS keychain moves without it and shows as *Value
missing*: set it again on the Secrets page): an app-wide
variable becomes an entry of the matching store named after it, default on
(its secret value moved to `secret:<id>`); a sandbox's own variable becomes
an entry, default off, picked by that sandbox — sandboxes with the same
Variable and value share one entry, different values get `<VARIABLE>
(<sandbox>)`. Every sandbox keeps exactly the variables it had. Writes go in
order: a journal `store.migrating` (ids and account names only), the secret
values, `settings.json` (entries added, `env.vars` removed; it stays
`version: 1`), each sandbox file as version 2, the old accounts deleted, and
last the marker `store.migrated`. A failure puts the old data back and is a
notification ("Could not move your environment variables into Secrets and
Environment: … Nothing was changed; the app tries again next launch"); after
a crash the next launch finishes or undoes it from the journal. A moved
secret whose value the secret store did not have is still an entry and the
notice says "N moved secrets had no stored value; set them again on the
Secrets page". A moved entry whose name an entry added by hand already has
gets a number, and a moved app-wide variable that such an entry is already
the default for is not a default; the notice says so for both. Until the move
has run (no `store.migrated`), a sandbox whose version 1 file still holds
its own variables can't be changed, created again under its name or
recreated: the app says "Your variables haven't been moved to the new
Secrets and Environment pages yet. Restart the app to move them." (a write
would drop them). A sandbox file deleted since a crashed move is not made
again when the move finishes. **Downgrading the app after the move is
not supported**: an older app sees no app-wide variables and refuses the
version 2 sandbox files.

Starting a stopped sandbox (`start_env.rs`). Its values are in none of its files,
so a Start or Restart looks them up as its create did: the picks and the env file
saved for it, the provider keys, `--use-env`. It has the names it had, with the
values of now; a changed set of picks waits for the recreate. A fork is looked up
as the sandbox it was made from, and one made by the CLI, the TUI or a
`sandbox.yml` where its records say (`nanosb_host::boot_env`). When a name is left
without a value nothing is started, and the pane or the notification names it. A
sandbox imported from a `sandbox.yml` (label `nanosb.imported`) gets what that file
says with the values of now, looked up as at its import (the app's process, then the
file's `env_file`); the login shell and the provider keys fill in what neither has. For a
sandbox made outside the app a value may also have changed since its last run, and the
app can't tell whose it is: it says so, with the `nanosb restart` command that takes
the values of now.

Changing a running sandbox's variables. The runtime's `restart` re-boots the
sandbox's stored config, which cannot take a new environment, so a change is
saved (pending: "Saved. Applies when you recreate the sandbox.") and applied
by **Apply and recreate** (`sandbox_recreate`), after a confirm. This one, the
pane's and the drawer's Recreate say the same (`recreateBody`, `env-vars.ts`),
from what the core knows of this sandbox (`SandboxEnv.recreate_keeps`):

- its work: a clone is committed to its branch first and made anew, so files
  git ignores (`.env`, `node_modules`) and, with several repositories, loose
  files outside them are not kept; a project folder worked in directly stays;
- its disk (`rw.ext4`): kept, with installed packages and other files; made
  anew when the sandbox has none (`NANOSB_OCI_ROOTFS=dir`); with another `disk` limit it
  grows, or keeps its size; replaced when its last start failed because the guest found it
  damaged (`supervisor::disk_swap`: the damaged one is kept as
  `rw-damaged.ext4` until the sandbox runs, and put back if it does not; one a swap that was cut short
  left is taken over, or left beside a healthy disk); also replaced when it is sound but refused, as
  it was made over another disk image or says that it is larger than it was made: that one is kept
  for good (`RecreateDisk::SetAside`). Its `state/`
  (conversations, sign-ins) stays in every case. The pane of a sandbox with a
  damaged disk offers Recreate, not Start.

It checks the
saved request, credentials and variables first, then kills the sandbox, waits
until it is down (30 s at most, else the pane and its clone stay; the same for
a pane's Kill and `/destroy`, `agents::kill_and_teardown`) and tears its
project clone down (renamed aside first, so an app that quits meanwhile never
leaves half a clone; the pane names it until it is saved) (uncommitted changes are auto-committed and the
branch is fetched back to the source repo's `refs/nanosb/<branch>`), waits up
to 15 s for the old supervisor to exit, and creates it again with the **same
name**, agent, model, resources, project and branch in the **same pane** (a
new pane when none shows it). The new clone's branch **resumes** at that saved
ref (`sandbox::BranchStrategy::Resume`, `CreateAgent.resume_branch`; HEAD when
there is none), so the earlier commits are in it and its next fetch-back only
moves the ref forward. A multi-repo project resumes **each sub-repo on its own
branch**: before the teardown the recreate reads the clone's branch per
sub-repo (`new_agent::recorded_repo_branches`: the names it was created with,
a `-2` suffix included, as saved with the pane's clone in `workspace.json`, or
the one deferred name every sub-repo uses), and the new clone resumes each
from its own `refs/nanosb/<name>` (`sandbox::BranchStrategy::ResumeEach`,
`CreateAgent.resume_repo_branches`), so it never starts from, or writes back
to, another sandbox's ref. The record is used only when every sub-clone under
the clone base is checked out on its recorded name (a deferred `/sync`
fetches and records the deferred name in every sub-repo, never a `-2` name
made up in the source and never the name a sub-clone's HEAD is on: the agent
controls that. A sub-clone moved off the deferred name, or on a detached HEAD,
is not synced, nothing is recorded, and `/sync` says which and why);
otherwise the recreate is refused, before anything stops. Once the old
sandbox has stopped (its work fetched back), the project is checked again
(`commands::env::recheck_after_stop`): if its repositories changed meanwhile,
nothing is created and the pane says so ("… The old sandbox was stopped and
its work saved; nothing was created."). A change in the short window after
that check only fails the create: the host setup itself refuses a sub-repo
with no recorded branch or a project that is no longer multi-repo, so no
branch is ever guessed.

Two sandboxes given the same branch name by hand (New sandbox's Branch,
`/add --branch`) share `refs/nanosb/<name>` in the source, for single and
multi-repo projects alike: the later fetch-back moves that ref, and a
recreate of either resumes from it. Automatic names (`nanosb/<id>`) are
unique per sandbox. This predates recreate. Only one recreate of a sandbox runs at a time (a
second is refused). A headless sandbox is created again with its saved
prompt, so the agent runs that prompt again on the resumed branch. Refused up
front, before anything is stopped:

- a sandbox with no saved creation request (one created before requests
  were saved): "There's no record of how this sandbox was created, so it
  can't be recreated with the same settings." — recreating it from its pane
  alone would reset its image, resources, permissions, `--use-env` and
  run-as-root to the defaults;
- a Git repo sandbox on a project that is not a git repository (the project
  folder detects as no git, or the pane's clone is its own repository; a
  [Folder](#the-launch-form) sandbox is never refused for
  this): "This sandbox's project
  folder isn't a git repository, so its work can't be carried over.
  Recreating would discard it." — a plain folder is copied into the clone,
  which is the only copy of the sandbox's work and is deleted at teardown;
- a sandbox with a project whose clone no pane holds — no pane, or a pane
  still starting or only attached ("This sandbox's project clone isn't open
  in a pane, so its work can't be saved before it is recreated."): its clone
  is torn down, and its work saved, only through that pane;
- a multi-repo project (a folder holding several git repositories) whose
  clone has no recorded branch for every sub-repo it holds now (a sub-repo
  added since, or an incomplete record): "This project holds several git
  repositories; recreating it could overwrite saved work in one of them, so
  it isn't offered yet." — guessing would resume, and later write back to,
  the base name's `refs/nanosb/<name>`, which may be another sandbox's saved
  work; a recorded branch that is its sub-repo's checked-out branch is
  refused too;
- a project whose repositories changed from several to one since the
  sandbox was created: "This project's git repositories changed since the
  sandbox was created, so its saved work can't be matched to them.";
- a project but no recorded branch ("This sandbox has no recorded project
  branch, so its work can't be carried over.") and a branch that is the
  project's checked-out branch.

The teardown (`ProjectMount::teardown_with_notes`; every teardown path) also
saves a clone the agent moved off its branch: when a clone's HEAD is on
another branch or detached with commits the branch lacks, that HEAD
(uncommitted changes auto-committed onto it) is fetched to a new
`refs/nanosb/<branch>-moved-<n>`, the first `n` with no ref (an existing ref
is never written; a `-moved-` ref already holding that commit is reused), and
the kill message ends with the note ("repo-b: the clone was on feature, not
nanosb/<id>; its work was saved as refs/nanosb/<id>-moved-1",
`Teardown::Done.notes`). A recreate, a remove (bulk delete included) and the
launch clean-up say it too, once per event, as a
[notification](#notifications): "Recreating <name>: <note>. The new sandbox
resumes from its own branch.", "Removing <name>: <note>." and a "Work the
agents had left on another branch was saved too:" section of the launch
notice. A clone no pane holds (the remove's config-named clones, the launch
clean-up's orphans) has no pane record of its branch, so it is saved as a
leftover (`sandbox::project::save_leftover_clone`, as `nanosb cleanup` and
`nanosb gc` do): the branch its sandbox's config labels (`nanosb.branch`, read
before the sandbox is removed), else `nanosb/<id>`, to `refs/nanosb/<branch>`
(where a recreate resumes it) when that ref is new or moves forward, otherwise
under a new `refs/nanosb/<branch>-moved-<n>` with a note; a moved HEAD under a
new `-moved-<n>` ref; never a ref named after the clone's HEAD; each sub-clone
of a multi-repo clone on its own. A remove's notes include those of the panes
saved before one failed. A branch the agent renamed or deleted is saved by the
clone's HEAD the same way, and so are its other branches, tags and stashes
with commits no ref of the project reaches. A clone whose
save failed is kept (its path and the reason are in the error, `SaveFailed`)
and the mount keeps its state for a retry. The app then asks in the same
confirm dialog (sketch 2c⁗): *Close pane* (`pane_kill`
`keepClone`, `Teardown::Left`; also `/kill --keep-clone`) and *Remove, keep
the clone* (`sandbox_stop_and_remove` `keepClones`) go on without saving and
mark the clone (`sandbox::project::keep_clone`, a `.kept-<id>` file beside
it): the launch clean-up, a later Remove and `nanosb gc` leave it, only
`nanosb cleanup` (`--clone <path>` for one, `--no-limits` for a very large one)
saves and removes it. *Close pane* while a Kill still saves
stops that save first (`Workspace::stop_saving`); what it saved stays.

A clone another sandbox's saved config names too (a fork, a restored snapshot,
running or not: `clone_ops::other_user_of`) is not saved or removed at the end of
the first one: a Kill answers `Teardown::Shared`, a Remove leaves a note, a
Recreate is refused, and `/gc` and the launch clean-up pass it over. This is asked
before the save and again right before the clone goes, after every wait, by the
one function that every removal of a clone goes through (`agent::end_clone`). The
ended sandbox counts as well once somebody starts it again (`nanosb restart`
beside a Kill): that is an error, *the sandbox … was started again*, and its pane
and clone stay. The last question comes when the clone has already lost its name
(`.aside-<id>-…` beside it, `project::remove_clone`), and every start looks for
its clone only once its claim and records are there
(`agent::spawn::clone_is_there`): so either the removal sees the start and the
clone gets its name back, for which the start waits, or the start finds no clone
and is refused. A clone that can't get its name back (Windows, a file in it is
open) is never deleted: the message says where it is, and the next removal,
`nanosb cleanup`, `nanosb gc` or launch of the app puts it back
(`project::sweep_removed`). A sandbox that is being made says which clone it makes
before it copies the project (`StartClaim::works_in`, `start-clone.json`), so an
unrelated one does not count. One that does not say (a fork, for a moment) is
waited for up to 10 s; then the end is an error, *still being made … try again*,
and the pane and the clone stay. One whose records can't be read counts, and the
message says that this is why. A Remove of
the last one saves it, or `nanosb cleanup` after an `nanosb rm`, which leaves clones. The TUI's `/kill` and `/destroy` do the same.

On Windows the project clone is the workspace too, as on macOS and Linux
(`nanosb_host::agent::deploy_plan_with_clone` writes `workspace_mode: shared` with
the clone as the mount; the TUI plans there as well). Only imported sandboxes
(*Import sandbox.yml*, as `nanosb apply`) and those 0.4.0-rc1 to rc5 made keep
their work on their own disk ([`windows.md`](windows.md), Project workspaces). A
Kill of one whose work is not all in its project says why and keeps
the clone (`nanosb_host::agent::save_and_remove_clone`, over
`deploy::unsaved_work`). Nothing is created over such a disk, saved or not
(`deploy::kept_work`, `refuse_unsaved_disk`). A Recreate's confirm says what the new
sandbox won't have (`RecreateKeeps.loses`, sketch 2c⁗‴) and offers *Recreate anyway*
(`sandbox_recreate` with `discard`, the text the user was shown; without it, or when
it is another one by now, refused before anything stops). It has
to be stopped first (`deploy::stop_before_giving_up`, in `recreate_blocked`): only then
is it known what its save brought. What was given up is kept in `given-up.json`
(`deploy::give_up_disk_work`) until the new sandbox runs, so after a failed create a
Remove (with no offer to save: its records are gone), `nanosb gc` and `--prune` still
ask, unless that create made the disk anew. It counts only in the process that was
told so: a `nanosb run` under the name that would delete the disk is refused. The disk
and `state/` stay. Once a Stop, Kill or Delete saved it, the app names the
ref (`deploy::saved_work`, `ref` in `work.json`). One of rc1 to rc5 says at its start
where it works (`deploy::older_workspace_notice`), and starts also when its unused
clone is gone (`check_restart_mounts`). A Remove of one whose
work is not all in its project answers `UnsavedWork` (sketch 2c⁗′): *Save and
remove* (`sandbox_save_work`: a start without its workload that waits for the
guest, and a stop that saves; then Remove; the dialog comes again while the save
is not complete), or *Delete without saving* (`keepClones`);
`UnsavedWorkStuck` (what saving again does not change) offers only the latter.
`SavedWork` (its last save was complete) says what was saved and what a save never
brings, and offers *Delete anyway*. The folder itself goes only through
`starting::Held::remove`, which refuses all of these, or `remove_anyway` on the
user's word. A new clone
never takes the folder of one that is there (`<id>-2`); the other sub-repos of a multi-repo project are
still saved, and the clone goes as a whole once all of them are. A single-repo deferred `/sync` fetches and records
the clone's own deferred name, like a multi-repo one (it used to pick a `-2`
name the clone lacked and fail); a clone moved off that name is not synced
("not synced: the clone is on main instead of nanosb/<id>").

A kill or teardown failure is returned (the clone is kept
and nothing is recreated); an old supervisor still running after 30 s (50 s on Windows, where a kill saves
the workspace first) gives
"The old sandbox is still stopping. Try Apply and recreate again in a
moment." (the pane shows it; the saved variables stay pending); the create's
progress and failure show on the pane and in the notifications.
`/env KEY=VALUE` saves a secret for the pane's sandbox the same way: it never
edits a shared entry, but adds a Secret entry (not a default) for `KEY`,
named `KEY` or `KEY (<sandbox>)` when that Name is taken, picks it for the
sandbox (unticking any other entry for `KEY` there) and says "Saved. Applies
when you recreate the sandbox."; typed again it updates that entry while
only this sandbox uses it.

Security: no DTO toward the WebView carries a secret's value (`EntryInput`,
the only type with one, travels the other way, drops it when serialized and
never prints it); nothing logs one; no file holds one (`settings.json` drops
a Secret entry's value it finds, with a notice).
An import's preview withholds the values of secret-looking rows (their
names contain KEY, TOKEN, SECRET, PASS, PWD, CREDENTIAL, AUTH or PRIVATE) and
reads the file again in Rust on save; **the values of the other rows are sent
to the WebView** so the preview can show them — a secret under an ordinary
name is shown there until its *Add to Secrets* box is ticked. Tests use the
in-memory store and temp dirs only.

#### Skills store

Reusable agent skills, kept like the Secrets and Environment entries
(`desktop/src-tauri/src/skill_store.rs`; the [Skills page](#skills-page)
manages them; a new sandbox gets its [skills at create](#skills-at-create),
a running or stopped one changes them in [the sandbox panel](#skills-in-the-sandbox-panel)
and [Apply](#applying-skills-to-a-sandbox), and
[Import sandbox.yml](#skills-from-sandboxyml) maps a manifest's `skills:`
names to it). Each skill is a `settings.json` `skills.entries` item
`{id, name, description, source, default, content_hash, changed_ms}`:

- **id** — 16 lowercase hex characters from the same generator as the
  other stores, never changed.
- **name** — lowercase letters, digits and `-`, 1–64 characters, starting
  with a letter or digit, unique in the store (it becomes a folder name in
  the guest). The UI's rule is `RULES.skillName` (`desktop/src/validation.ts`),
  checked again by `validation::skill_name` with the same messages (shared
  cases in `desktop/tests/validation-cases.json`, field `skill_name`).
- **source** — `{"kind": "catalog", "catalog": "public" | "nanosandbox", "url"}`,
  `{"kind": "custom", "from"}` or `{"kind": "imported", "from"}`. Editing a
  catalog skill turns it into `custom` with its catalog url as `from` (no
  more update offers; an older `{"kind": "custom"}` without `from` still
  loads); an imported or custom skill keeps its source.
- **content_hash** — lowercase hex sha256 of the stored `SKILL.md`;
  **changed_ms** rises when the content or the default changes.

The content lives in `$NANOSB_HOME/desktop/skills/<id>/SKILL.md` (temp file
+ rename), never in `settings.json`: YAML frontmatter (`name`,
`description`, and `version`, `tags`, `when_to_use`, `allowed_tools`,
`user_invocable`, `paths` when set) and the markdown body; the whole file is
at most 252 KiB ("Skill is too large: at most 252 KiB"), the runtime's
256 KiB per-file limit minus 4 KiB for per-agent wrapping such as Cursor's
`.mdc` header. It is read back with the sandbox crate's
`parse_skill_markdown`, the parser the runtime uses. Deleting a skill
removes its entry, then its folder. A sandbox uses every default skill it
does not exclude plus every skill it picks (`skill_store::effective`, the
same `{picked, excluded}` shape as the Env picks). A damaged or hand-edited
`skills.entries` item (not a skill, bad id or name, an id or a name listed
twice) is dropped with a settings notice; `settings_set` can't change
`skills.entries`.

**Commands** (`desktop/src-tauri/src/commands/skills.rs`; each runs off the
async runtime, as catalog calls are blocking network I/O):

- `skills_list`, `skill_get` (`SkillDetail`: the entry plus `body`,
  `when_to_use`, `allowed_tools`, `paths`), `skill_save` (a `SkillInput`),
  `skill_set_default`, `skill_delete` (`SkillDeleteResult`: its
  `sandboxes_updated` names the sandboxes whose picks or excludes dropped
  it; their files in `state/` stay until their skills are applied),
  `skill_usage(id)` (the sandboxes that use it: picked, or a default they
  don't exclude; the Skills page's delete confirm, and its bulk delete
  confirm for the ticked skills together, names them: "Used by a and b.").
- `skills_catalog(refresh)` → `CatalogList { items, fetched_ms, offline }`,
  each `CatalogItem { name, description, tags, source_id, source_name,
  installed_id, update_available }`. The list holds the switched-on
  [catalog sources](#skill-catalog-sources), source by source (the
  nanosandbox source starts with the local registry index); the same name
  in two sources is two rows. Each source's list is cached in
  `$NANOSB_HOME/desktop/skills-catalog.json`
  `{sources: {<id>: {fetched_ms, failed_ms, error, items}}, updates}`
  (an older file of another shape reads as empty and is fetched again). A
  source is fetched again when its list is older than 24 h, or when its
  last fetch failed and 10 minutes have passed (even if its list is
  fresh); Refresh fetches every source. A source that can't be fetched or
  parsed keeps its cached items and marks the list `offline`; one failing
  source never hides the others. `fetched_ms` is the oldest good fetch of
  a listed source (0: never). A catalog add while a source was never
  fetched says "Catalog unavailable — try again when online". Writes to
  the cache are serialized. `installed_id` is the store's skill of that
  name. Only a Refresh downloads each installed catalog skill whose source
  answered: `updates` keeps the hash its catalog content had then, and
  `update_available` holds while that differs from the skill's
  `content_hash`. A skill whose source was removed gets no updates.
- `skills_add(items)` adds each item on its own (one failure never stops
  the others) and answers one `AddSkillResult { key, ok, error, added }`
  per item (`added`: this call added it; the settings broadcast is sent
  only when one was), `key` being `catalog:<name>`
  (`catalog:<source>/<name>` with a source), `installed:<id>` or
  `file:<path>`: `{"kind": "catalog", "name", "source"}` downloads it from
  that source (`null`: the first listing it; "Not in the catalog:
  <name>"; a name the store has is "Already installed: <name>" unless it
  is that same catalog skill, which is returned as is) and stores the
  source id as `source.catalog`; `{"kind": "installed", "id"}` returns
  that entry; `{"kind": "file", "path"}` imports a `SKILL.md` as
  `imported`.
- `skills_import_scan(path)` → `ImportCandidate { path, name, error }` for
  a skill file, or for a folder: its own `SKILL.md` and each direct
  subfolder holding one (by name). The name is the frontmatter `name`, else
  the folder's; other files next to it are ignored. `error` names a file
  that can't be read or parsed, is over 252 KiB, has an invalid name, or is
  already installed.
- `skill_update_preview(id)` → `SkillUpdatePreview { body, content_hash }`:
  the catalog skill's current `SKILL.md` as an Update would store it,
  fetched with the same source lookup, URL rules and cache as
  `skill_update`, with the same refusals, but never stored.
- `skill_update(id)` downloads a catalog skill again and replaces its
  content, keeping its id and default ("<name> is not from a catalog" for
  any other; "The catalog of <name> was removed" / "… is switched off"
  when its source is gone or off).
- `skill_catalogs()`, `skill_catalog_save(input)`,
  `skill_catalog_set_enabled(id, on)`, `skill_catalog_delete(id)`: the
  [catalog sources](#skill-catalog-sources).

#### Skills page

The **Skills** rail view (after Environment, book icon; sketch 5i–5l;
`desktop/src/components/nsb-skills.ts`, rules in `desktop/src/skills.ts`,
IPC wrappers in `desktop/src/ipc/skills.ts`):

- **Table**: checkbox, Name, Description, **Source** (a chip: the catalog
  source's name, *Custom*, *Imported*, or *Source removed* when the skill's
  catalog source is no longer listed by `skill_catalogs` — it gets no
  updates), **Default** (a switch that saves at once through
  `skill_set_default`; a refusal is notified and the switch goes back),
  then *Update*, *Edit* and *Delete*. [Bulk delete](#bulk-delete) deletes
  through `skill_delete`, one skill at a time, with one result notification.
  Delete asks first in the danger dialog. When `skill_usage` names any
  sandbox (the bulk delete's confirm: any of the ticked skills, each
  sandbox once) it names them ("Used by claude-a3f9c1 and codex-7be210.",
  a short list), says deleting removes it from them and that running ones
  restart to drop it, and offers two actions (sketch 5i′):
  **Delete and restart** (deletes, then applies each of those sandboxes
  with its saved picks, `sandbox_skills_apply` as the panel's Apply, and
  restarts the running ones, `sandbox_action restart` as its Restart now;
  a stopped one is only applied; the dialog stays open and busy meanwhile
  ("Deleting <name>", "Applying to <sandbox>", "Restarting <sandbox>"), and a
  failed delete stays in it; then one notification: "<name> deleted" with
  "Restarted a. Applied to b (stopped: loads on next start).", or an error
  naming the sandboxes whose apply failed ("could not apply to b") or whose
  restart failed after a good apply ("b was updated but could not
  restart"); a bulk delete puts its own failures in the same notification
  and applies only the sandboxes that used a skill actually removed;
  `desktop/src/store-restart.ts`) and **Delete** (the store's delete
  only: each of those sandboxes then shows the change as "1 change not
  applied" in its panel, as the deleted skill is still in its
  `applied_hashes` (`pending_ids`), until its next Apply). A skill no
  sandbox uses keeps the one **Delete**; when its usage can't be read the
  confirm adds "The app couldn't tell which sandboxes use it." and keeps the
  one **Delete**.
- **Refresh** runs `skills_catalog(refresh: true)` (every enabled source is
  fetched and installed catalog skills are checked; it can take a while, the
  button spins meanwhile) and notifies "Catalogs refreshed" (with the number
  of updates), or a warning when a source could not be reached. The page
  reads the cached catalog on open, so *Update* chips from the last Refresh
  show without fetching.
- **Update** (an interactive chip) opens a dialog that fetches the new
  version with `skill_update_preview` (not installed) and shows its whole
  `SKILL.md` (monospace, scrolling); **Update** there calls `skill_update`
  and replaces the skill (same id and default). A source that was removed,
  is off or can't be reached is notified and the dialog closes.
- **New skill** / *Edit* open the skill editor (`nsb-skill-dialog`): Name
  (`RULES.skillName`), Description, When to use, Allowed tools (comma
  separated; caution "Tools listed here run without asking in Claude."),
  Paths (comma separated globs), Body (the Markdown, several lines) and
  *Default for all sandboxes*. New skill starts with a **From a file** row:
  *Choose file* reads a `SKILL.md` (`skill_read_file`, ≤ 252 KiB; nothing
  is stored) into the fields, the name from its frontmatter or else its
  folder's, to check before *Add skill*. Editing a catalog skill says "Saving turns
  this into your own skill; it will no longer get catalog updates." first;
  an edit that changes nothing calls nothing and one that changes only the
  default calls `skill_set_default` (either way it stays a catalog skill);
  any other change saves through `skill_save`. `skill_save`'s refusal (a taken name, a file over 252 KiB) stays in
  the dialog.
- **Add skills** opens the Add skills sheet (`nsb-skill-add-sheet`): a
  search box over tabs **Installed** (the store; already there, so no
  tick), **Catalog** (the enabled sources' skills with a *Source* filter,
  All sources or one; each row has its source chip, the same name in two
  sources is two rows; a row the store has says *Installed* and has no
  tick; when a source could not be fetched, "Catalog from <date> — offline"
  above the cached rows) and **Import** (*Choose file* / *Choose folder* on
  the tabs' line (the kit tabs' `actions` slot), then `skills_import_scan`: each `SKILL.md` found, one that can't be
  imported shows why and has no tick; only `SKILL.md` is used). Ticks are
  kept across tabs and searches; the footer button says *Add skill*,
  *Add N skills*, and is off at 0. Add sends one `skills_add` call and shows
  one notification: "Added N skills", or a warning naming each skill that
  failed with its reason (an error when none was added). The sheet closes
  only when every skill was added; the failed ones stay ticked.
- **Catalogs** opens the catalog sources sheet (`nsb-skill-catalogs`): one
  row per source (name, URL, "N skills" or its last error), an enabled
  switch (`skill_catalog_set_enabled`, instant) and *Remove* on every row
  (asks first; `skill_catalog_delete`). **Add catalog**, on the sheet's
  heading line (the kit sheet's `actions` slot), opens Name
  (`RULES.catalogName`) and URL (`RULES.catalogUrl`: `http://example.com` is
  refused by the field and Save stays off); Save calls
  `skill_catalog_save`, which fetches the list once — "Catalog <name> added —
  N skills", or its reason under the URL field and nothing saved.

#### Skills at create

`NewAgentReq.skills` (`EntryPicks`, ids only; no `/add` flag, like
`picks`) chooses the store skills a new sandbox gets, on top of the
defaults it does not exclude (`skill_store::effective`). Before the pane
appears, `prepare_create` reads each one's stored `SKILL.md` (no network:
the catalog is never fetched at create) and puts them into the agent
config the deploy plan uses (`nanosb_host::agent::resolved_or_default`
plus the skills; `desktop/src-tauri/src/sandbox_skills.rs`). A skill that
can't be read refuses the create: "Skill <name> can't be read, so the
sandbox can't get it: … Edit or delete it on the Skills page." The create
then writes the agent's skill files into `<sandbox>/state/` with the rest
of its generated config (Claude `.claude/skills/<name>/SKILL.md`, Codex
`.agents/skills/…`, opencode, Gemini and Crush likewise, Cursor
`.cursor/rules/nanosb-<name>.mdc`, Goose `.goosehints` and Aider
`CONVENTIONS.md` with every skill in one file). The oh-my agents get no
skill files: their create goes on and the picks are still recorded.

Once created, `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json`
(version 1, temp file + rename) records `{version, picks, written,
applied_hashes, restart_pending, applied_ms, agent_type}`: `agent_type` is
the agent type the deploy plan made the files for (`config.agent_type`,
else Claude; saved at create, import and recreate, and by an Apply);
`written` lists only the
skill files (`sandbox_skills::skill_paths`: `*/skills/<name>/SKILL.md`,
`cursor/rules/nanosb-*.mdc`, and the whole files `goose/.goosehints`,
`aider/CONVENTIONS.md`; never a prompt file such as `CLAUDE.md`),
relative to `state/`, and `applied_hashes` each skill's `content_hash`.
Goose's and Aider's whole file is listed even with no skills (Apply
rewrites it). A Retry saves the same; a recreate of a sandbox with a file
uses its saved picks with the store's current content (refused, before
and again after the old sandbox stops, when a skill file would land on a
link or on a skill the sandbox has of its own: the create writes through
links; `sandbox_skills::check_recreate`), and then deletes
the files of the previous `written` it no longer produces from the kept
`state/` folder (`sandbox_skills::finish_recreate`), so skills that were
un-picked don't linger; a path it can't delete stays listed and is named in
a notification. A damaged file refuses the recreate and an Apply
(`sandbox_skills::load_for_recreate`): "… can't be read: …. Delete it,
then pick the sandbox's skills again and Apply them (an imported sandbox:
import its sandbox.yml again)." The file is deleted with the sandbox's saved environment.
Deleting a store skill drops its id from every file's picks; a file that
can't be read is skipped and the delete's notification names its sandbox
(`SkillDeleteResult.sandboxes_unreadable`).

#### Applying skills to a sandbox

`sandbox_skills_get(sandbox)` → `SandboxSkillsView { sandbox, managed,
supported, effective, picks, pending_changes, pending_ids, restart_pending,
readonly_files, can_recreate }` (`pending_ids`: the pending skills' ids,
sorted; `can_recreate`: it has a saved request, so the app can recreate
it — an imported sandbox has none): `managed` follows `SandboxEnv.managed` (created or
imported in the app, or a sandbox-skills file); `supported` is false for
an agent that gets no skill files (the oh-my agents) and for one the app
can't tell (below); `pending_changes`
counts the skills whose pick or `content_hash` differs from
`applied_hashes` (a store edit or catalog update counts); an unmanaged
sandbox gets only `readonly_files`, the skill names found in its agent's
skills folder under `state/` (Goose and Aider: their whole file,
`.goosehints` or `CONVENTIONS.md`, when it exists), each shown with a
`sandbox.yml` chip.

`sandbox_skills_apply(sandbox, picks)` → `ApplyResult { written, removed,
running }` updates a running or stopped sandbox in place
(`sandbox_skills::apply`): the skills are read from the store (no
network), generated with `SkillsGenerator` for the sandbox's agent — the
record's `agent_type`, else its saved request's agent, else its
`nanosb.agent` label (its `config.json`, else its pane's); never guessed:
when none names a known agent (an older record of a custom image or a
registry agent's own name) the Apply is refused, "The app can't tell which
agent <name> runs, so its skills were not changed. Recreate it in the app,
or import its sandbox.yml again." — so a sandbox with no pane (the
Sandboxes drawer) still gets its own agent's files — and its prompt (the
saved request's; an import's record keeps its own), and only the skill
files are kept (prompt files are never rewritten). Each is written into
`state/` through `merged_config_path` (temp file + rename), then every
path of the previous `written` that is no longer produced is deleted
(with its skill folder when empty). Nothing `written` does not list is
ever deleted, so an agent's or the user's own skills there stay; Goose's
`.goosehints` and Aider's `CONVENTIONS.md` are rewritten without skills
too and never deleted. Every path must stay inside `state/`: a `..` path
or a link among its folders or at the file (the guest can write `state/`)
refuses the Apply before anything changes, and each write goes through a
temp file with a random name opened `O_CREAT|O_EXCL|O_NOFOLLOW`, the path
checked again after its folders are created. A skill file that already
exists but is not in `written` is refused up front ("Skill <name>: <path>
already exists in the sandbox and was not added by the app. …") unless it
already has exactly the bytes Apply would write (then it is taken back);
Goose's and Aider's whole files are the app's. A write or delete error stops it and names
the path; the file then keeps its old record plus the paths already
written, so nothing the app wrote is left unlisted (the panel offers
Recreate). A file that can't be read is refused, as by a recreate (the
agent, prompt and paths it kept can't be known). A sandbox still being created, or one the app does not
manage, is refused.

Applied while the sandbox runs, the file is `restart_pending` (the panel
asks before restarting); a stopped sandbox just loads the files on its
next start. The pending restart is cleared once a restart or Start (a
pane's Start runs the same restart) requested at or after `applied_ms`
brings it back (`sandbox_skills::mark_started`, in
`commands/sandboxes.rs` `run_action`), and by `sandbox_skills_get` when
the sandbox's `state.json` `started_at` is at or after `applied_ms` (a
start in the TUI, the CLI or while the app was closed).

#### Project setup

A sandbox's own records (its skills, MCP servers and Secrets /
Environment picks) stay through Kill (it only stops the sandbox) and go
when it is removed; a new sandbox has none, so the **project** keeps a copy:
`$NANOSB_HOME/desktop/project-setup.json` (0600, `project_setup.rs`,
`{version: 1, projects: {<project path>: {sandbox, skills, mcp, picks,
sources, saved_ms}}}`, ids only, at most 200 projects, the oldest saved dropped
first; an unreadable file reads as empty). It is saved when a sandbox of
the project is created (`commands/agents.rs` `created`), and one part at
a time on every skills or MCP Apply (and the picks saved before a
Recreate) and every Env sheet tick (`remember_setup`; the project is the
pane's, else the sandbox's saved request). Kill never removes it. The New
sandbox sheet reads it when a project is chosen (`project_setup_get`):
the folders or repositories (`sources`; one that is gone from the project is
left out) and the Skills, MCP servers and Secrets & variables pickers start ticked as
the project's last sandbox had them, with the line "Skills, MCP servers,
secrets and variables start as in your last sandbox in <project>." under
Project; a project with none goes back to the store defaults. A picker
ticked by hand, or a prefilled request (Retry, Recent), is never
replaced.

#### Skills in the sandbox panel

The sandbox panel's **Skills** section (below Sessions, above MCP servers,
Outputs and Changes) and the Sandboxes drawer's **Skills** tab are one component
(`desktop/src/components/nsb-sandbox-skills.ts`, sketch 3f / 3g) around the
skill picker (`nsb-skill-picker.ts`), which the New sandbox sheet's Skills
group uses too. It reads `sandbox_skills_get` and the store
(`skills_list`):

- **In the sandbox panel** the section lists only the skills the sandbox
  has (a default it does not exclude, or one it picks, staged changes
  included): the name (its description as the name's tooltip), a
  `default` chip, and a remove button (an x icon, *Remove from <sandbox>*)
  at the row's right end. No checkboxes. Remove stages the same un-pick
  as unticking (a default goes into `excluded`, a pick out of `picked`):
  the row goes, focus moves to the next row's remove button (else the
  previous one's, else Add skills), the changes bar counts it and
  **Discard** brings it back. The head counts the skills it really uses (a
  store skill named like one of its own files is listed with its warning
  but not counted, and the Add sheet says "Name set by sandbox.yml" for it). An empty section says "No skills in this
  sandbox." with Add skills still on its header line.
- **In the drawer tab and the New sandbox sheet** every store skill is a
  row: a checkbox (ticked = the sandbox uses it), the name, a `default`
  chip, and the description under the name. The head counts the ticked
  ones ("Skills 2 of 4"). Unticking a default records it in `excluded`;
  ticking a skill that is no default records it in `picked`
  (`desktop/src/skill-picks.ts`, the TS mirror of
  `skill_store::effective`; Rust stays authoritative).
- **Add skills** opens the Add skills sheet in sandbox mode: a skill the
  store has can be ticked (Installed tab, or its catalog row) unless the
  sandbox has it ("In this sandbox", no tick); the others are added to the
  store first; every skill it answers is picked here (staged). From the
  panel it opens on Installed when the store has a skill the sandbox does
  not, so a removed skill (or a default it leaves out) is added back
  there. Its one notification says "Picked N skills".
- Ticks and removes are staged, never saved by themselves. In the panel they go to
  its shared [changes bar](#sandbox-panel) with the MCP servers' ticks
  (one Apply, one restart dialog); the drawer's tab has its own bar, the
  one described here: "N changes not applied" with **Discard** (back to the sandbox's picks; off when only the
  store changed) and **Apply**. The bar also shows when a skill it uses
  changed in the store since it was applied, or its picks were saved but
  not applied (`pending_ids`); the count is the distinct skills staged or
  pending.
- **Apply** calls `sandbox_skills_apply` with the staged picks. A running
  sandbox then asks (kit `nsb-dialog`): "Restart <name> to load N skill
  changes?" — "The agent restarts and continues your last conversation.
  Text typed in the terminal and not sent is lost." **Restart now** runs
  the sandbox's restart (`sandbox_action restart`, as the panel's More →
  Restart: the pane shows its steps and the agent resumes); **Later**
  leaves "Restart to load changes" with **Restart** until it next starts.
  A stopped sandbox gets no dialog, only the notification "Skills saved —
  loads on next start". A failed Apply opens a dialog naming the error
  ("Could not apply the skills of <name>"; the skills it had stay in force)
  with **Recreate** and Cancel; the ticks stay staged. A sandbox the app
  can't recreate (`can_recreate` false: an imported one, which has no saved
  request) gets only **Close** and the hint to import its sandbox.yml
  again. Recreate first saves
  the staged picks without writing any file
  (`sandbox_skills_save_picks` → `sandbox_skills::save_picks`: the record's
  `written`, `applied_hashes` and `applied_ms` stay, so they count as
  pending), then runs `sandbox_recreate`, which creates the sandbox with
  them. The restart and error dialogs act on the sandbox the Apply ran for
  and close when the panel follows another pane; an Apply that ends after
  the panel moved on only notifies.
- A sandbox the app did not create or import (TUI, CLI, `nanosb apply`)
  is managed too (`sandbox_skills::adopt`): its own skill files are rows
  with a `sandbox.yml` chip (a ticked, disabled box in the drawer tab; no
  remove button in the panel), never written or
  removed by the app (the record's `yml`); a store skill whose files it
  already has byte for byte counts as picked and applied; a store skill
  named like one of its own files can't be ticked; the store's defaults it
  lacks are excluded, so nothing is staged until a box is ticked. The
  record is written on the first Apply (or saved picks); the view writes
  nothing. A Goose or Aider sandbox from outside the app stays read-only
  (its skills share one whole file with other text). An agent with no skill files (the oh-my agents) says
  "This agent can't use skills yet" and its boxes, remove buttons and Add skills are off.
- The section reads the view again when the pane's status changes (a
  restart clears "Restart to load changes") or the Workspace is shown
  again; staged ticks are kept then.
- Copies stay in step (`desktop/src/skills-sync.ts`, window event
  `nsb-sandbox-skills-changed`): after an Apply or a picks save, every other
  copy of that sandbox's skills (the panel stays mounted while Sandboxes
  shows its drawer tab) reads it again and drops its staged ticks with the
  notification "Skills changed elsewhere — review again"; a change to the
  store (`skill_save`, `skill_delete`, `skill_set_default`, `skill_update`,
  `skills_add` adding one) makes every copy read again, keeping its ticks.

The New sandbox sheet's **Skills** group (after Secrets & variables; its
one title is the picker's heading, with Add skills on the same line) is
the same picker on `NewAgentReq.skills` (Create sends its picks; the `/add`
line note names "skills picked here"); for an oh-my agent it says "This
agent can't use skills yet" and its boxes are off. The sheet's check
before Create (`agent_check`) lists a skill it would get that can't be
read, in Create's own words (`sandbox_skills::check_picks`).

#### Skill catalog sources

The catalogs the Add skills sheet lists. `skill_catalogs()` →
`CatalogSourceEntry { id, name, url, base_url, enabled, builtin, count,
last_error, fetched_ms }` (count and error from the cache), built-ins
first, then custom sources in the order added.

- **Built-in** `public` ("Public", `openskills.space`): its URL comes from
  the runtime (the `NANOSB_SKILLS_PUBLIC_CATALOG_URL` override applies; skill
  files are read only from `https://`, or `http://` on `localhost` /
  `127.0.0.1`). It can be switched off or removed, never edited;
  `settings.json` `skills.catalogs` stores only its switch
  (`{id, enabled, builtin: true}`) and, once removed, `removed: true`
  (not listed; its name is free). Adding a catalog whose URL is the
  removed built-in's lists it again instead of adding a custom source.
  The runtime's `nanosandbox` source (the repo's own skills list) is not
  offered in the app; a stored switch for it is dropped quietly.
- **Custom sources** (`skills.catalogs` `{id, name, url, base_url?,
  enabled}`, `id` random like store ids): a Name unique among all catalogs
  in any case, 1–64 characters (`RULES.catalogName`,
  `validation::catalog_name`), and a URL that is `https://` (any host) or
  `http://` only to `localhost` / `127.0.0.1` (`RULES.catalogUrl`,
  `validation::catalog_url`: "Use an https:// address (http:// only for
  localhost)"; shared cases `catalog_name` / `catalog_url` in
  `desktop/tests/validation-cases.json`). The list must be one of the
  formats in [`registries/README.md`](../registries/README.md#custom-skill-catalogs)
  (at most 5 MiB; entries without a name are ignored). No auth headers.
  Each skill file it lists is fetched under the same URL rule (the
  sandbox crate refuses any other `sourceUrl`, base URL or resolved
  `path`; a `path` stays on its base's host, and a `sourceUrl` ending in
  `.md` is fetched directly on any host but `github.com`, whose pages are
  rewritten to raw files).
- `skill_catalog_save(CatalogSourceInput { id, name, url, base_url })`
  adds (`id: null`) or edits a custom source: the fields are checked, then
  the list is fetched once; a fetch or parse error is returned and nothing
  is saved. Saved, its list is cached at once and `count` is the number of
  skills found.
- `skill_catalog_set_enabled(id, on)`: a switched-off source is not listed
  and its skills can't be added or updated.
- `skill_catalog_delete(id)` removes a custom source (a built-in: marks
  it removed) and its cached list; skills added from it stay in the store (their
  `source.catalog` names a source that no longer exists: "Source removed",
  no updates).
- `settings_set` can't change `skills.catalogs`; a damaged row is dropped
  with a settings notice.
- The CLI/TUI keep resolving `sandbox.yml` skills through the runtime's
  built-ins (`nanosandbox` and `public`) only.

#### Skills from sandbox.yml

[Import sandbox.yml](#import-sandboxyml) resolves registry agents as
`nanosb apply` does but not an entry's `skills:` names: those map to the
Skills store (`desktop/src-tauri/src/import.rs` `resolve_registry`,
`prepare_skills`; `commands/skills.rs` `map_names`), so a name the
registry does not know never refuses the file (the preview still counts
the names). At Apply, for every selected entry (all names mapped once):

- a store skill of that name is used, whatever its source;
- else the switched-on [catalog sources](#skill-catalog-sources) are
  searched (the cached lists under the usual 24 h / 10 min rules; when no
  source lists the name, the lists are fetched again once for the whole
  import) and the first source listing it is downloaded and added to the
  store, as *Add skills* adds a catalog skill;
- a name no source lists is "Unknown skill: <name>"; one that can't be
  downloaded or stored is "<name>: <reason>" ("Catalog unavailable — try
  again when online" when a source was never fetched).

The mapped skills are the sandbox's picks, and only they: every store
default the file does not name is recorded in `excluded` (a sandbox.yml
says which skills it wants). Their stored `SKILL.md` goes into the agent
config the deploy plan uses (`sandbox_skills::prepare_import`: a registry
agent's own skills stay, a store skill of the same name replaces one), so
the files the import writes into `state/` are the store's. The sandbox
gets a sandbox-skills file, so the app manages its skills from then on:
*created* → `written` lists the store skills' files (never a registry
agent's own: an Apply never deletes them) and `applied_hashes` their
hashes; *recreated* → the same, after deleting the previous record's files
it no longer writes (`finish_recreate`); a recreated entry that already
has a record is checked first, as the app's recreate is: a skill file
that would land on a link, or a store skill's file on one the app did not
write, fails the entry before it is stopped
(`sandbox_skills::check_import_recreate`; a registry agent's own skill
files are checked for links only); *started* or *skipped* writes no
file, so only the picks are saved (they show as changes not applied until
Apply). A *created* or *recreated* entry whose start then failed may
already have written its files: its record lists the previous `written`
plus the new files, and `applied_hashes` keeps only the skills whose hash
did not change (the others show as not applied;
`sandbox_skills::record_failed`). The record also keeps `agent_type` (the
entry's type, else Claude, as the deploy plan's: Apply makes the files for
that agent even with no pane), `agent_name` and
`prompt` (the resolved agent's name and the entry's `prompt`, else the
agent's), which Apply then generates with instead of `default` and the
saved request's prompt, so Goose's `.goosehints` and Aider's
`CONVENTIONS.md` come out the same; the app's recreate generates with them
too and carries them into the new record (`sandbox_skills::prepare_recreate`;
the request's own prompt, when it has one, wins, as in the deploy plan). A Goose or Aider **registry agent
with skills of its own** gets no record: those skills share the whole file
with the store's and Apply could not rebuild them, so its skills are
read-only in the app (each file with a `sandbox.yml` chip; an import that creates or
recreates it, whether or not it then starts, drops an earlier record).

None of this fails the import. Each entry's result row lists what it did
not get (`ImportResult.skill_problems`, also "The list of its skills was
not saved: …" when the file can't be written), shown in the sheet as
"Skills not added: …". When the sheet closes, one warning notification
names them all ("N skills were not added", `desktop/src/import.ts`
`skillsNotice`), so it never sits over the sheet's Done button. The
Skills page is told when the import added a skill.

#### MCP store

MCP servers are managed like skills (plan
`docs/superpowers/plans/2026-12-15-mcp-store.md`): their own rail entry
(**MCP servers**, the plug icon) and page, a store with **Default for all
sandboxes**, catalogs, picks per sandbox with Apply and a restart, and an
**MCP servers** group in the New sandbox sheet.

**Store** (`desktop/src-tauri/src/mcp_store.rs`). Each server is a
`settings.json` `mcp.entries` item `{id, name, description, source,
transport, auth, check, sign_in_ignored, default, changed_ms}`;
`settings_set` refuses any change under `mcp` (only the page's commands
change it).

- **name** — letters, digits, `-` and `_`, 1–64 characters, starting with a
  letter or digit, unique in the store: it becomes the server's key in the
  agent's config (a bare TOML key in Codex's `[mcp_servers.<name>]`). Rule
  `RULES.mcpName` / `validation::mcp_name` (shared cases `mcp_name`).
- **transport** — `{"kind": "stdio", "command", "args", "env"}` (Local: a
  command the agent starts **inside the sandbox**, e.g. `npx`/`uvx` in the
  guest), `{"kind": "http", "url", "headers"}` (Remote, Streamable HTTP) or
  `{"kind": "sse", "url", "headers"}` (the older HTTP + SSE transport).
  A URL is `http://` or `https://` with any host (`mcp_url`); header names
  are letters, digits and `-` (`mcp_header`); env names follow the
  `--use-env` rule.
- **env / header items** — `{key, value, secret_id}`. A row ticked
  **Secret** keeps no value in `settings.json`: the value is in the app's
  encrypted store (account `mcp:<secret_id>`, see [Secret store](#secret-store))
  and is read back only when a sandbox's config is written. Editing a
  server shows a stored secret empty; leaving it empty keeps the value.
- **source** — `{"kind": "catalog", "catalog", "server", "version"}`,
  `{"kind": "custom", "from"}` or `{"kind": "imported", "from"}`. Editing a
  catalog server makes it custom (the dialog says so).
- **auth** — `{"kind": "none"}` or `{"kind": "oauth", "client_id",
  "client_secret_id", "scopes"}` (Remote only; see
  [Signing in to MCP servers](#signing-in-to-mcp-servers)). An edit whose
  input leaves `auth` out keeps the stored sign-in.
- **check**, **sign_in_ignored** — the saved check and the Ignore flag
  ([Connect rows](#mcp-store)).
- **changed_ms** rises when anything the agent's config gets from it
  changes (transport, items, a secret's value) or its default: a sandbox
  using it then shows the change as not applied.

**Secret values in the sandbox.** At create and Apply the vault value is
written **in plain text** into the agent's config file under the sandbox's
`state/` folder (that is the only way every agent can read it). That file
is made owner-only (0600; the guest user has the host user's uid, so the
agent still reads it). Anything that can read your files can read it, as
with the agent's own login tokens there. The sandbox crate's "inline
secret" log warning does not reach the app's log.

**Page** (`nsb-mcp`). Toolbar Refresh, Catalogs…, New server, Add servers;
rows with the Transport chip (Local / Remote / Remote · SSE), the Source
chip, the Default switch, a **Connection** column holding the row's
[Connect action](#mcp-store) (left-aligned so the rows line up; empty for a
local server or one that needs nothing), then Edit and Delete; bulk delete. Delete (and bulk
delete) asks in the danger dialog; when sandboxes use the server(s)
(`mcp_usage`) it names them, says deleting removes it and its secrets from
them and that running ones restart to drop it, and offers **Delete and
restart** (deletes, then `sandbox_mcp_apply` on each with its saved picks
and `sandbox_action restart` on the running ones, the panel's Apply and
Restart now, with the dialog open and busy meanwhile; one notification, an
error naming any sandbox whose apply or restart failed;
`desktop/src/store-restart.ts`; `mcp_delete` deletes all ticked servers or
none, so a bulk delete applies only after it succeeded) or **Delete** (they drop it
from their picks; their config keeps it, and their panel shows "1 change
not applied" (`pending_ids`), until their next Apply). Sketch 5m′. A server
no sandbox uses keeps the one **Delete** (with "The app couldn't tell which
sandboxes use it." when its usage can't be read). **New / Edit** (`nsb-mcp-dialog`): Name, Description,
Local/Remote, command and args or URL, env or header rows each with a
Secret toggle, Default for all sandboxes. **Test connection** (Remote only,
`mcp_test`): the app sends MCP `initialize` (then `tools/list`) to the URL
with the headers, secrets resolved from the store, within 8 s, and shows
the server's name, version and tool count, or the error (unreachable,
HTTP 401/403 "refused the credentials", "not an MCP endpoint"). Nothing is
stored, and a Local server is never started on the host.

**Saved check** (`mcp_check`, Remote only): the same probe, for a stored
server (one check per server at a time; a second caller gets the first's
result), saved on it as `check` `{result, checked_ms, detail}`: `none`
(it answered `initialize`), `oauth` (a 401 with `WWW-Authenticate: Bearer`,
or OAuth metadata at its origin; when a token was sent and refused, the
Bearer challenge must carry `resource_metadata`), `key` (401/403 without
those) or `unknown` (timeout,
network error, 5xx; `detail` says why). An `oauth` result on a server with
no sign-in, no secret header and no `Authorization` header switches it to
OAuth, a change sandboxes
that applied it show as not applied; nothing else a check saves is.
`mcp_ignore` sets `sign_in_ignored`. An edit of the URL, the headers or the
sign-in clears both, and a check that ran across any edit is not saved.

**Connect rows** (`desktop/src/mcp-check.ts`, `components/mcp-row-action.ts`).
The UI calls `mcp_check` when a remote server is ticked or added (the
panel's and the drawer's Add servers sheet, the New sandbox sheet's MCP
group), once after a server is saved on the MCP page (New, catalog add,
import), and when a sandbox's list or the MCP page shows a server whose
`check` is missing or older than 24 h: each server on its own, at most one
check in flight per server (`ensureChecked`), started at most once per
settings in 24 h, and never awaited by Apply or Create (a slow server shows
"Checking" until the core's 8 s limit answers `unknown`). A check the core
refuses (a local server, a secret header whose value is missing from the
secret store) is kept for the session for those settings: the page shows
*Couldn't check* with the reason as its tooltip, and **Check again** tries
it anew. Each row then ends in one plain accent action (the kit button's
`text` variant in the accent ink, which passes WCAG AA in both themes where
the light theme's `--accent` does not; `rowAction`, a pure mapping). The New
sandbox sheet also checks what is ticked when it opens (defaults, a
project's last picks):

| State | Sandbox list (panel, drawer, New sandbox) | MCP page |
|---|---|---|
| `mcp_check` in flight | "Checking" + spinner | same |
| OAuth, not signed in (no usable sign-in: none stored, it can't be read, or a sign-in that ended in an error) | **Connect** → `mcp_sign_in` | same |
| Signing in | "Connecting" + spinner + **Cancel** → `mcp_sign_in_cancel` | same |
| Signed in | nothing | "Connected" + **Disconnect** (on hover or focus) |
| Sign-in expired | **Reconnect** | same |
| Signed in, but its refresh failed (the server or the network: `refresh_failed`; the sign-in is kept) | "Couldn't refresh" (the reason as its tooltip) + **Try again** → `mcp_auth_retry` (refreshes now; a second failure is notified) | same |
| The sign-in proxy still starting (launch: `starting`) | nothing yet (read again on `app://mcp-broker`, which goes out once the start ended) | same |
| `key` (or `oauth` kept because the server has secret headers: the token was refused) | **Add token** → Edit with its Headers focused (an `Authorization` secret row added when it has none) | same |
| A secret header's value missing from the secret store (the check is refused) | **Add token** on that header, tooltip "The value of <key> is missing" | same |
| `unknown`, or another refused check | nothing | "Couldn't check" + **Check again** |
| Sign-in proxy not running | **Connect** off, the proxy text as its tooltip | same |
| `sign_in_ignored` | nothing | the action stays |

A row that needs action (Connect, Reconnect, Add token) gets **Ignore** in
its More menu in a sandbox's list (`mcp_ignore`; every sandbox's list
drops the action; an edit of the URL, headers or sign-in brings it back).
The warning icon stays only for real problems (an SSE server the agent
skips, a name sandbox.yml uses). After an Apply (panel, drawer) or a
Create, one notification names the servers that sandbox uses that still
need the user and aren't ignored: "sentry needs you to connect" / "context7
needs you to add a token" (both clauses when both), with the sandbox's name
in its detail; a server still being checked is not named. Connect's
notifications are "Connected to <name>" / "Disconnected from <name>". What
Connect, Cancel and Disconnect do is in
[Signing in to MCP servers](#signing-in-to-mcp-servers).

**Add servers** (`nsb-mcp-add-sheet`): tabs Installed / Catalog / Import,
ticks kept across tabs, one result notification naming any failure.

- **Catalog** — the [catalogs](#mcp-catalogs)' servers, searched by name.
  A server can have several ways to run it (Remote, Remote (SSE), npm →
  `npx -y <id>@<version>`, PyPI → `uvx <id>==<version>`, OCI →
  `docker run -i --rm <id>:<version>`, else the package's `runtimeHint`);
  one whose required env variable or header has no value (an API key) opens
  the dialog filled in, with those rows empty.
- **Import** — reads another tool's config: `mcpServers` in a project's
  `.mcp.json`, Claude Desktop's `claude_desktop_config.json`, Cursor's
  `~/.cursor/mcp.json` (also VS Code's `servers`), or `[mcp_servers.*]` in
  Codex's `~/.codex/config.toml` (the ones found are offered as buttons;
  any file can be chosen). Values of keys that look like secrets
  (`TOKEN`, `KEY`, `SECRET`, `PASSWORD`, `AUTH`, an `Authorization`
  header) come in ticked Secret.

##### MCP authentication

One model covers every server, whatever the catalog gives:

- **No credentials** — sent as is.
- **OAuth** — most hosted servers (Linear, Sentry, Notion, …) take no
  header: the app signs in once on the host (the row shows **Connect**)
  and agents reach the server through the app's sign-in proxy, which adds
  the token ([Signing in to MCP servers](#signing-in-to-mcp-servers)).
  **Test connection** and the saved check recognise them (a 401 with
  `WWW-Authenticate: Bearer …`, or OAuth protected-resource or
  authorization-server metadata at the server's origin) and say "Signs in
  with OAuth: connect it once in the app." instead of an error.
- **API key or token** — an env variable (local) or header (remote), each
  item `{key, value | secret_id, required, format}`:
  - `required` (from the catalog's `isRequired`, or a value template that
    needs it): saving it empty is refused ("Type a value for …"), and a
    catalog server with one opens the dialog instead of being added at once;
  - not required and left empty: the item is **left out** of the server
    (context7's optional key: it is added without it, and works without
    it; Edit adds the key later);
  - `format`: how the value is sent, `{}` standing for it. A catalog value
    template with one placeholder (`Bearer {smithery_api_key}`, with its
    `variables`) becomes `format: "Bearer {}"`: you type the key only, and a
    placeholder named like a key/token/secret/password is a secret.
    Placeholders that have a value or default (also in a remote URL) are
    filled in; a URL placeholder with neither makes the dialog open.

##### Signing in to MCP servers

Plan `docs/superpowers/plans/2026-12-16-mcp-sign-in-broker.md`; code
`crates/mcp-broker` (no Tauri, no FFI), `desktop/src-tauri/src/mcp_broker.rs`
and `commands/mcp_auth.rs`. A server that signs in with OAuth is signed in
**once, on the Mac, in the app**; every sandbox's agent then uses it with no
sign-in in the VM and no token in the VM.

- **Which servers.** A Remote server (HTTP or SSE) whose **Sign-in** is
  *OAuth* (`McpEntry.auth` = `McpAuth::OAuth`). The
  saved check switches a server to it on its own when the server asks for
  OAuth and has no secret header and no `Authorization` header; the dialog
  can set it by hand. Its other, non-secret headers are still sent.
- **Signing in** (`mcp_sign_in`, the row's **Connect** / **Reconnect**).
  The app finds the server's authorization server (RFC 9728 protected-resource
  metadata from the `WWW-Authenticate` header, else the well-known paths;
  then RFC 8414 or OpenID metadata; the authorization, token and
  registration endpoints must be https, or http only on this Mac's
  loopback, else the sign-in is refused), registers itself as a client
  (dynamic client registration, RFC 7591, client name "Nanosandbox") on
  every Connect and every Reconnect (each sign-in has a new loopback port,
  so a client registered earlier would not match its redirect URI) unless
  the server has its own client ID (**Use my own**: Client ID and
  an optional Client secret, kept in the secret store as `mcp:<id>`), and opens
  the system browser on the authorization page with PKCE S256, `state` and
  `resource` (RFC 8707, the server's canonical URL). The answer comes to a
  one-off listener on `http://127.0.0.1:<free port>/callback`, which takes
  one request with the right `state`, says "Signed in. You can close this
  tab." and closes; it waits 5 minutes at most. A server without S256 is
  refused. Scopes come from the challenge's `scope`, else the server's
  `scopes_supported`.
- **Tokens** belong to the store entry, not to a sandbox: one sign-in
  serves every sandbox. They are kept in the app's encrypted secret store as
  `mcp-oauth:<entry id>` (issuer, token endpoint, client, refresh token,
  access token and its expiry, scope, resource), never in `settings.json`
  and never in a sandbox. The access token is refreshed when less than 60 s
  is left, one refresh at a time per server (a server that rotates refresh
  tokens gets one request), and once more after the server answers 401. A
  refresh the server refuses marks the sign-in expired: the row shows
  **Reconnect**, the grant stays until you sign in again or disconnect. A
  refresh that fails otherwise (the network is down, the server answers
  5xx) keeps the sign-in: the row shows "Couldn't refresh" with **Try
  again**. The grant is read from the secret store once and kept in memory
  (a refresh, a sign-in and a sign-out keep that copy current), so a proxied
  request does not lock and decrypt the store.
- **The proxy.** The app runs a small HTTP proxy on `127.0.0.1` only. A
  sandbox reaches it at `http://192.168.127.254:<port>`, gvproxy's address
  for the Mac's loopback. For an OAuth server the agent's config gets
  `http://192.168.127.254:<port>/r/<route token><the server's path>` and no
  headers (`mcp_broker::guest_url`). The proxy adds a fresh
  `Authorization: Bearer`, the entry's non-secret headers and the upstream
  `Host`; it drops the agent's own `Authorization`, `Cookie` and hop-by-hop
  headers, never follows a redirect (502 "The server redirected to another
  address"), passes `Mcp-Session-Id` both ways and streams replies (SSE
  included) as they arrive. Request bodies up to 16 MiB are held so a
  `POST` can be sent again after a 401 refresh (a larger one gets 413). An
  SSE `endpoint` event on the server's origin is rewritten to the route; one
  on another origin ends the stream. A bearer goes only to the origin of
  the `resource` it was issued for (`Keeper::bearer_for`).
- **Routes.** Each (sandbox, server) pair gets its own route: a 256-bit
  random token in the URL path, compared in constant time and never logged;
  it is the only access check, so a sandbox reaches only its own servers.
  Routes are kept in `$NANOSB_HOME/desktop/mcp-broker/routes.json` (version
  1, `{version, port, routes: {<token>: {sandbox, entry_id}}}`, 0600 in a
  0700 folder, atomic writes). A route reads the entry's origin and headers
  on every request, so an edit of its headers, or of its URL within the same
  origin, takes effect at once for the requests the agent sends; a change
  of the URL's path needs **Apply** (the agent's file carries the path, and
  the agent requests that path). The bearer goes to any path on the
  server's origin, not only the entry's path (accepted: legacy SSE servers
  post to other paths, see the limitations below). A sandbox keeps routes
  only to the OAuth servers its agent's file names (pruned after Apply,
  create, recreate and import); deleting a sandbox revokes its routes (one
  deleted at launch, before the proxy has started, once it has).
  Deleting a server, switching it off OAuth or moving its URL to another
  origin deletes its sign-in and revokes its routes everywhere.
- **Answers the agent sees.** An unknown route, and every `/.well-known/*`
  path, is 404. A server with no usable sign-in is 401 with a plain body
  ("Not signed in", "Sign-in expired") and **no** `WWW-Authenticate`, so the
  agent never starts its own OAuth flow against the proxy; it reports an
  error, and the row shows Connect or Reconnect.
- **No restart after signing in.** The agent's config always points at the
  proxy, so Connect, a refresh, Reconnect and Disconnect never change the
  sandbox: the next request uses the new state.
- **Disconnect** (`mcp_sign_out`) deletes the server's sign-in; its routes
  stay, so connecting again needs nothing in the sandboxes. Without a
  running proxy the sign-in is deleted from the secret store directly.
- **Ignore** (`mcp_ignore`) only hides the row's action in sandbox lists;
  it changes nothing in the sign-in.
- **Cancel** (`mcp_sign_in_cancel`), beside "Connecting" in every view
  that shows it, stops the sign-in: its loopback listener closes and its
  port is freed, the server's sign-out ticket moves on so a result the flow
  still brings is never kept, and `app://mcp-auth` carries the server's real
  state: signed out, or the sign-in it already had (a cancelled
  **Reconnect** keeps its grant and stays signed in or expired).
  `mcp_sign_in` then returns that state and sends it once more
  (`finish_sign_in`, so a cancel that came before its first "signing in"
  event never leaves that event the last), and no error is notified. With
  nothing under way it only returns the status. Removing a row in a
  sandbox's list (panel or drawer) cancels the sign-in that row's Connect
  started; a sign-in started on the MCP page or another sandbox's list goes
  on (`mcp-auth.ts` records the view that started each one,
  `signInOrigin`). "Signing in" comes only from the core's set of sign-ins
  under way: `mcp_auth_status` never reports one the core no longer runs,
  and every view reads it when it loads.
- **The port** is chosen by the OS on the first start and kept in
  `settings.json` `mcp.broker.port` (which `settings_set` refuses, like the
  rest of `mcp`), so agent configs stay valid across launches: the proxy
  comes back on the same port with the same routes. When that port is taken
  at a later start, the proxy takes a new one, saves it, re-applies MCP to
  every sandbox with routes (each then shows "Restart to load changes") and
  one notification says "MCP sign-in moved to port <port>: restart sandboxes
  that use signed-in servers". Any other start failure leaves the proxy
  down: OAuth rows show Connect off with "The app's MCP sign-in proxy isn't
  running", and creating or applying a sandbox with an OAuth server is
  refused. Until the start ends, OAuth rows read `starting` (no action;
  Connect is refused with "The app's MCP sign-in proxy is starting"); when
  it ends, started or not, `app://mcp-broker` goes out (with what there is
  to tell, maybe nothing) and every view reads the sign-ins again.
- **A bad `routes.json`.** A file that can't be parsed, or that a newer app
  wrote, is moved aside to `routes.json.bad-<ms>` before anything writes.
  Its routes went with it (and a server's config hash doesn't carry the
  route, so no sandbox would show changes to apply), so the app re-applies
  MCP, as after a port move, to every sandbox whose saved record has a
  signed-in server (`mcp_broker::reapply_after_start`): each gets new
  routes, a running one shows "Restart to load changes", and a notification
  says the MCP servers were applied again and sandboxes that use signed-in
  servers need a restart. A file that can't be read at all is left alone and
  never overwritten: no route is written until the next launch, and a
  notification says new sandboxes can't use signed-in servers until it is
  fixed. Either way the notes are also kept for a window that loaded later
  (`mcp_broker_notes`).

**Limitations of signing in:**

- **The app must be open.** The proxy runs inside the app: while it is
  closed, agents get "connection refused" for OAuth servers. Reopening the
  app brings the proxy back on the same port with the same routes; no
  sandbox needs a restart.
- **Sandboxes on the TSI fallback can't reach the proxy.** Without
  `gvproxy` there is no `192.168.127.254`; the agent gets a connection
  error. The row shows no warning for this yet.
- **Servers without dynamic client registration** (GitHub, for example)
  need your own OAuth app: register one with the callback
  `http://127.0.0.1/callback`. The app listens on a random loopback port
  each time (`http://127.0.0.1:<port>/callback`), so the provider must
  accept any port on a loopback redirect, as RFC 8252 (section 7.3) asks; a
  provider that pins the exact port registered won't work with the app.
  Then **Use my own** in the dialog. Otherwise use a token in a
  header. Each sign-in (Connect or Reconnect) registers the app again,
  unless you use your own OAuth app.
- **The bearer is scoped to the server's origin, not its path.** Legacy SSE
  servers post to other paths on the same origin (`/messages`), so a token
  for `https://host/a` is also sent to `https://host/b` through the same
  route. Accepted: the route still goes only to its own server's origin.
- **A same-name sandbox can inherit routes.** Routes are keyed by sandbox
  name. A sandbox deleted while the proxy was down keeps its routes in
  `routes.json`; a new sandbox created later with the same name then uses
  them (they lead only to the servers the old one had, with your own
  sign-ins).

##### MCP catalogs

The official MCP registry (`https://registry.modelcontextprotocol.io`) is
the only built-in catalog; `NANOSB_MCP_REGISTRY_URL` replaces its URL. The
**Catalogs…** sheet switches it off or removes it (adding its URL lists it
again) and adds other registries by name and URL (`https://`, or `http://`
to localhost), which must serve the same registry API; a new catalog is
fetched once and refused when that fails. The app reads
`GET <url>/v0.1/servers?version=latest&limit=100` (a search adds
`search=<text>`), whose items are `{server: {name, description, title,
version, websiteUrl, packages[], remotes[]}, _meta}`. Each catalog's first
page is cached in `$NANOSB_HOME/desktop/mcp-catalog.json` for 24 h (a
failed fetch is tried again after 10 min or on Refresh, the cached page is
used meanwhile and the sheet says it is offline); a search asks the
registries and filters the cached pages when one can't be reached
(`desktop/src-tauri/src/mcp_catalog.rs`).

##### MCP servers per sandbox

`desktop/src-tauri/src/sandbox_mcp.rs`; the record is
`$NANOSB_HOME/desktop/sandbox-mcp/<sandbox>.json` (version 1) `{picks,
written, file, applied_hashes, restart_pending, applied_ms, agent_type,
yml}` for every sandbox created or imported in the app. A sandbox uses
its picked servers plus every default it does not exclude.

- **Create / recreate** — the New sandbox sheet's MCP servers group sends
  its picks (`NewAgentReq.mcp`); `prepare_create` resolves them (secret
  values from the store; a value that can't be read refuses the create,
  and `agent_check` says so first) into the agent config the deploy plan
  writes, next to the skills. A recreate does the same with the saved
  picks and the store's current settings.
- **Apply** (`sandbox_mcp_apply`, running or stopped) never rewrites the
  agent's file: Claude's `.claude/.claude.json` also holds the agent's own
  state. It reads the file under `state/` and changes only the MCP section
  — `mcpServers` (Claude, Cursor, Gemini), `mcp` (OpenCode, Crush),
  `[mcp_servers.<name>]` in Codex's `config.toml` (formatting and comments
  kept) or `extensions` in Goose's `config.yaml` — removing only the server
  names the app wrote before (`written`) and adding the picked ones. A
  server the app did not write (from `sandbox.yml`, or one the agent or
  you added) is never changed; a store server whose name the file already
  uses with other settings is refused ("…already has a server named X that
  the app did not add"). The file is written through a temp file and a
  rename, mode 0600, with the skills' path guards (no `..`, no links). A
  running sandbox then gets "Restart <name> to load N MCP changes?"
  (Later / Restart now); a stopped one "MCP servers saved — loads on next
  start". A failed Apply offers Recreate with the ticked servers.
- **Agents** — Aider and the oh-my agents read no MCP servers ("This agent
  can't use MCP servers."). Codex, Goose and OpenCode have no SSE
  transport: an `sse` server is left out of their config and its row shows
  a warning icon after its chips; the icon's tooltip says why (hover or
  keyboard focus). A row whose name sandbox.yml already uses gets the same
  icon, in the MCP and the Skills pickers; the reason is never a cut-off
  line beside the name.
- **sandbox.yml** — an imported sandbox keeps its `sandbox.yml` servers as
  read-only rows ("sandbox.yml" chip) and the store's defaults excluded; a
  store server with the same name as one of them can't be ticked and is
  refused. A sandbox not created in the app is managed too
  (`sandbox_mcp::adopt`): its sandbox.yml servers are read-only rows, the
  store's defaults are excluded, and its record is written on the first
  Apply; Apply still changes only the servers the app writes.
- **Empty sections** — a section with nothing to list (no store servers or
  skills yet, none set by sandbox.yml) shows only its header, its count 0
  and its list button (*Add servers*, *Add skills*): no empty-state line.
- Deleting a sandbox deletes its record; a restart or start after an Apply
  clears "Restart to load changes".

The panel: the sandbox panel lists the sandbox's MCP servers in its own
folding **MCP servers** section below Skills (`nsb-sandbox-mcp`): only the
servers the sandbox has (staged changes included), each with its chips,
the warning icon for a real problem, then at the row's right end its
Connect action (**Connect**, **Reconnect**, **Add token**, or "Checking"),
the More menu with **Ignore** for a row that needs action, and a remove
button (*Remove from <sandbox>*);
then its sandbox.yml's servers, read-only, without one (an `off` chip for
one its sandbox.yml turns off). Remove stages the un-pick (a default is
excluded, a pick dropped); **Add servers** adds one back (the sheet opens
on Installed; servers the sandbox has say "In this sandbox"). An empty
section says "No MCP servers in this sandbox.". Apply and the restart
dialog ("Restart <name> to load N MCP changes?", for a removal as for an
addition; a stopped sandbox only gets "MCP servers saved — loads on next
start") go through the panel's shared [changes bar](#sandbox-panel),
together with Skills. There is no MCP sheet or count chip. The Sandboxes drawer has an **MCP** tab (a checklist of every store server)
with its own bar; both and the New sandbox group use the same picker (`nsb-mcp-picker`) and
stay in step through the `nsb-sandbox-mcp-changed` window event.

#### Secret store

Provider key values and the Secrets store's values (account `secret:<id>`;
earlier versions' `env:<NAME>` / `sandbox:<sandbox>:<NAME>` are moved there
once, see [Moving to the stores](#moving-to-the-stores)) live in the app's own encrypted store
(`desktop/src-tauri/src/vault.rs`), never in the OS keychain and never in a
plain file. The app never asks for a password or shows a system prompt for it.

- **Files** (`$NANOSB_HOME/desktop/`, directory 0700): `secrets.key` holds 32
  random bytes from the OS RNG (0600, created on the first write, never
  replaced while a vault exists); `secrets.vault` (0600) is
  `"NSBVAULT" | version 1 | 24-byte nonce | ciphertext + 16-byte tag`,
  XChaCha20-Poly1305 (RustCrypto `chacha20poly1305`) with a fresh random
  nonce per write and the magic + version as associated data; the plaintext
  is the account → value map (length-prefixed). Every write is atomic (tmp
  file 0600, fsync, rename, fsync of the directory) and runs under a process
  mutex plus an `flock` on `secrets.lock`, so two app processes never lose an
  update. Looser modes found on the files (a restore from a backup) are
  narrowed to 0600 / 0700 on the next use. Tmp files are created
  `O_EXCL | O_NOFOLLOW` (a stale one is removed first). A damaged key file is
  reported (with Reset) even before the first vault exists. Decrypted buffers and the map's
  strings are wiped (`zeroize`) when dropped.
- **The data folder must be a real folder.** `$NANOSB_HOME/desktop` (the
  vault, `settings.json`, `workspace.json`, `recent.json` and every other
  store under it) is refused when it is a link (a symlink; on Windows also a
  junction), on every platform. Every store checks the folder by its path
  (`persist::refuse_linked_desktop`, `check_desktop_dir`) before it reads or
  writes, so nothing is read, created, restricted or written through it: at
  launch the settings and the workspace start empty, settings are read-only,
  and the reason is shown once. The message says what to do: "… is a link.
  The app keeps its data only in a real folder: replace the link with the
  folder it points to (move that folder to …), or point NANOSB_HOME at a
  folder whose `desktop` folder is a real folder." Only `desktop` itself is
  checked: a `$NANOSB_HOME` that is a link is fine. This is new on macOS and
  Linux too, where earlier versions followed such a link (a `desktop` folder
  kept in a dotfiles or synced folder through a symlink must be moved back
  into place).
- **Failures are never an empty store.** A truncated or changed vault, a vault
  written by a newer app, or a missing or wrong key file makes every read and
  write fail with the reason (no value in it): Settings → Provider keys shows
  it above the keys, saved keys show *Missing*, and nothing can be saved until
  the key file is put back or the store is reset — so a later save can never
  replace your keys with an empty store. A missing vault (with or without a
  key file) is an empty store.
- **Reset secret store** (Settings → Provider keys, danger confirm) deletes
  the vault and its key; every stored provider key and secret is gone and
  shows *Missing* (values from the environment or the login shell stay).
- **What it protects against:** accidental exposure — the vault alone (in a
  backup, a sync folder, a copied file) is unreadable without the key file.
  **Not** against software running as your user, which can read both files.
  Deleting the key file makes the vault unreadable (use Reset to start over).
- **No OS keychain.** The app never reads or writes the macOS Keychain or
  the Linux Secret Service. Values earlier versions kept there are not
  imported: set them again (Settings → Provider keys, the Secrets page);
  until then they show *Missing* / *Value missing*. The old Keychain entries
  (service `ai.nanosandbox.desktop`) can be removed with Keychain Access.

#### Provider keys: security

- Key **values** never cross IPC toward the WebView: every DTO carries names
  and sources only (a serde test checks a value is absent). A value travels
  only the other way, once, from the *Set key* password field to Rust, which
  writes it straight into the [encrypted secret store](#secret-store).
- The app never logs a value and never writes one to a plain file
  (`settings.json` holds no secret). It reads them from the store only when
  it resolves a key, and passes them only into the sandbox being created.
- The store sits behind a `SecretStore` trait; tests use the in-memory fake
  or a vault in a temp dir, so no test touches the real secret store or
  `~/.nanosandbox`.
- Only provider key names the catalog knows, or that the user added (Add
  key), can be saved or removed. `settings.json` keeps an added
  key's name and agents only; its value lives in the secret store. `key_add`
  takes an optional value once (never logged or returned) and `key_delete`
  removes the added entry first (so a read-only `settings.json` fails
  before the value is touched), then the stored value. Both change
  `keys.custom` atomically under the settings lock and broadcast
  `app://settings` (every save does; the WebView's settings copy,
  `desktop/src/settings.ts` `followSavedSettings`, takes each broadcast and
  announces it, so the New sandbox sheet and the other readers see the new
  `keys.custom` at once). The broadcast and the `settings_set` response
  are `SavedSettings { revision, settings }`: the store counts its saves
  from 0 at launch (`settings_get`'s `SettingsView.revision` too), and the
  WebView keeps the highest revision it has seen, so two quick saves never
  briefly show the older one whatever order the responses and broadcasts
  arrive in; a generic `settings_set` patch that would change
  `keys.custom` is refused (`Conflict`).
- The secret store is read once per request for the Provider keys page,
  `agents_catalog` and `env_keys` (one decryption, one snapshot of which
  known keys it holds), and agent creation memoizes its lookups; unknown
  names never reach it. Read failures are logged once per request, by key name only.
- *Import from login shell* is **off by default**. When on, the app runs
  `$SHELL -l -c` once at launch (and when the switch is turned on) with a
  script that prints a marker and then `env -0`, so whatever the profile
  prints first is ignored. The shell runs with stdin closed in its own process
  group; the 3 s timeout covers both the shell and its output closing (a
  background job the profile started may keep stdout open), at most 1 MiB of
  output is read, and the whole group is killed afterwards (or on timeout).
  It keeps **only** the provider key names the catalog knows and the added
  ones — not the rest of the environment.
  A failure (timeout, oversized output, non-zero exit, no marker, an `env` without `-0`) is shown as a
  notice and on the page. Turning it off forgets what it imported.

### Workspace layouts

The Workspace's title line (`nsb-ws-bar`) has its name and the project on the
left. On the right are **Show hidden (n)** (a menu of the hidden panes, only
while there are any), a **Tabs | Grid** segmented control, New sandbox and one
icon that shows or hides the [sandbox panel](#sandbox-panel) (same as `/mcp`).
Zoom is on each pane's header (and ⌘⏎); while a pane is zoomed the bar keeps
its layout lit, and picking Tabs or Grid ends the zoom. Tabs | Grid
picks how the visible panes show; the choice is kept in the Rust store with
the focus and zoom, sent in every workspace snapshot, set with `layout_set`
and saved in `workspace.json` (`layout`). A workspace that starts with no
panes opens in Settings → Terminal & appearance → *Default workspace layout*.

- **Tabs** (the default; the TUI's `render_tabs_and_panel`) — a tab
  strip at the top of the terminal's panel with one tab per *visible* pane (status dot, bold
  name, mono short id; hidden panes have no tab) and the active pane full
  size below it. The active tab is the focused pane when visible, else the
  first visible one, and is underlined in the focus coral. When two visible
  panes share a name every tab shows its pane index (`[n]`, as `/kill n`).
  The x icon on a tab's hover hides the pane (same as ⌘W). The strip scrolls
  sideways (fading at the edges) and never wraps; it stays while a pane is
  zoomed. A new agent, an import or *Open terminal* adds a tab and
  activates it; hiding or killing the active tab activates its neighbour
  (TUI order). The side drawer and the keys follow the active tab, and the
  project switcher filters the tabs.
- **Grid** — the TUI's auto-tiling grid (1, 1×2, 2×2 with a full-width last
  row, 2×3, then ⌈√n⌉ columns).
- **Zoom** — the focused pane alone, in either layout (the pane header's
  Zoom icon or ⌘⏎).

Between the panes and the side drawer an 8 px splitter (the kit's
`nsb-splitter`, `role="separator"`) resizes the drawer in Tabs, Grid and
Zoom: drag it (cursor `col-resize`; left widens the drawer), or focus it and
press ←/→ (16 px a step; ← widens) or Home/End (narrowest / widest).
Double-click resets to 340 px. The drawer stays within 260–560 px and never
takes more than half the Workspace (a saved width wider than that shows
clamped and comes back when the window grows; reaching that half limit with
End or a drag keeps the wider saved width, so the limit is never saved as the
preference). While dragging the layout follows once per frame; the width is
saved on drag end or a key (`drawer_width_set` → `workspace.json`
`drawer_width`, debounced with the rest of the file) and read back at start
(`drawer_width_get`) before the panes are first laid out, so the first paint
already has it (no jump from 340). If that read takes longer than 300 ms
(`DRAWER_WAIT_MS`) the panes are laid out at 340 and the saved width is
applied when it arrives (unless the splitter was moved meanwhile). The terminals
refit through their own `ResizeObserver` (debounced 50 ms, so at most once
per frame during a drag and once after it). Hiding the drawer (the
bar's sandbox panel icon, `/mcp`) hides the splitter too.

Every pane stays mounted whatever the layout: a tab that is not active keeps
its terminal and PTY session open and its output keeps arriving (so the
scrollback is complete); the terminal is resized when its tab shows again.
Switching tabs or layouts never closes or reopens a session — only a kill
does.

**Project switcher.** The project button on the title line (project name, `⎇
<branch>`, chevron) opens
the project menu: a *Filter projects…* field, *All projects* with the total
sandbox count, the *Recent* projects (`recent.json`; each with its current
branch and sandbox count, `⎇ main · 3`, or `—`; the branches are read with
`project_pills` when the menu opens) and *Open folder*. ↑/↓ (Tab stays in
the menu), Enter and Esc work; an outside click closes it.
Selecting a project shows only its panes (the others
keep running, just not placed; ⌘1–9 and the tabs count the shown ones) and makes it New
agent's default project; *All projects* clears it. The branch is the one
checked out in the project's folder, when it has one folder and that is a git repo. The
selection is saved in `workspace.json`.

### Views of a panel

The bar of each panel (`nsb-pane`; in Tabs at the end of the tabs' line) has
the views of its sandbox (`src/pane-views.ts`), as icons with tooltips at every
width. Beside the sandbox's name, there and in its tab, an icon says where it
runs (`whereMark`, `icons.ts`): a laptop for this computer, a cloud for a place
of an add-on. The tab's own tooltip says it too, so the icon is no tab stop. A panel under 340 px (420 px while the bar says a
state) has them in its More menu, so its name stays readable:

- **Agent** — its agent's terminal, or a headless pane's output.
- **Shell** (`exec_pty`) — a login shell in the project's folder beside the
  agent. It is a session of its own: `pty_open` with the pane's id plus
  `SHELL_BIT` (`SHELL_KEY` in the WebView), so keystrokes, sizes and the exit
  go by that key and the pane's status stays its agent's. It opens when the
  view is first chosen, goes on while another view shows, and ends with
  `exit` (the Agent view shows again), the pane or the sandbox's run.
- **Files** (`fs`) and **Logs** (`logs`) — the Sandboxes drawer's
  `nsb-drawer-files` and `nsb-drawer-logs`. Files dropped on the Files view go
  into the folder it shows. A headless pane has no Logs view: its Agent view is
  the log.

The agent's terminal stays mounted under the other views, at its size. While
the sandbox does not run, Shell and Files show the pane's state view (Start,
Resume, the start-up steps). A new or continued conversation and a path typed
into the prompt go back to Agent; Copy output copies the view that shows.

### Sandbox panel

The panel beside the panes (`nsb-ws-drawer`; variant C of
`desktop/design/sketches/panel-variants.html`, the binding sketch for it)
follows the focused pane (in Tabs, the active tab) and works across the
splitter's 260–560 px:

- **Summary card** — status dot (the sandbox's state, else the pane's
  connection), name, the actions as icons with tooltips
  (`titleActions`, off with the reason of `blocked()` as the tooltip):
  *Pause* or *Resume* (needs the `pause` capability), *Restart* and *Stop*
  (both confirmed in an `nsb-dialog`) and *Delete* (`delete-sandbox.ts`, the
  same dialogs as on the Sandboxes page); a stopped sandbox has *Start* (the
  pane's own) and *Delete*, a failed create none. Then **More** (the kit's
  `nsb-menu`: *Kill* — the Workspace's kill
  confirm, i.e. `pane_kill` with the clone teardown; *Snapshots* — only
  with the runtime's `snapshots` capability, the Sandboxes drawer's
  Snapshots tab in an `nsb-sheet` (its Restore and delete confirm in the
  panel; "Loading…" until the sandbox's row, and so its state, is known);
  *Open in Sandboxes* —
  the Sandboxes view with the sandbox selected; *Copy name*). Then the
  project, the branch and model chips (and what it does instead of running,
  such as *Paused*), and the **CPU** and **RAM** meters
  (`nsb-progress`) from the live metrics feed (CPU in percent of all the
  sandbox's vCPUs together, 0 to 100, over the time since the last sample;
  RAM what the programs in the sandbox use, of its memory size, with what it
  takes on this computer in the tooltip): the Workspace reports the
  panel's sandbox (`nsb-panel-sandbox`) and the shell subscribes it with
  `metrics_subscribe` while the Workspace shows (the Sandboxes view's rows
  otherwise). `MetricsEvent.mem_total_bytes` is the protocol's
  `memory_total_bytes` (0 when the runtime does not say: RAM shows the used
  size alone). The meters are hidden when the runtime lacks the `metrics`
  capability; they show the metrics as they arrive even before the sandbox's
  Sandboxes row is loaded. There are no count chips: Env is in the actions
  bar, MCP servers is its own section, Snapshots is in More.
- Eight sections, each folding (the kit's `nsb-disclosure`: a header button
  with a chevron, the title, the count and a dot while it holds changes not
  applied; its list button — Refresh, *Add skills*, *Add servers*, Refresh —
  stays on the header line; the open state is remembered per section in
  `localStorage`, `nsb-disclosure:panel.sessions` / `panel.skills` /
  `panel.mcp` / `panel.artifacts` / `panel.outputs` / `panel.changes` /
  `panel.details`), sketch 3f–3h, 3k and 3r, top to bottom:
- **Details** (`nsb-panel-details`) — where it runs (an icon), then what it is
  made of.
- **Sessions** — the pane's [saved conversations](#sessions-in-the-sandbox-panel)
  (not for a shell, a headless pane or a create that failed).
- **Skills** — the [Skills section](#skills-in-the-sandbox-panel) (not for a
  create that failed).
- **MCP servers** — the sandbox's [MCP servers](#mcp-servers-per-sandbox)
  (the MCP picker on its store servers and its sandbox.yml's).
- **Artifacts** — the files the sandbox was given ([Artifacts](#artifacts);
  not for a create that failed).
- **Outputs** (sketch 3r; only when there are some): the files the agent
  produced outside Git — the files of a folder without Git, the files
  beside the repositories of a project (`Files` groups of `pane_repos`) and
  everything a sandbox with no project made (`Guest` groups) — newest first
  by the file's last change (`ChangedFile.changed_ms`: a folder's scan time,
  the guest listing's mtime; a file with no time keeps the backend order
  after the dated ones; a deleted file is left out; `panelSections`,
  `changed-files.ts`). The core lists them newest first too, and only then
  cuts a list at 500 files (`branch_changes::capped_newest`, for `Files`
  and `Guest` groups; a repository's files stay in Git's order), so the
  newest are the ones kept; a cut list says "Showing the newest N files."
  under the section (`outputsNote`). Each row is a file icon and the name; the folder
  shows muted only when two outputs share a name. Five rows show
  (`OUTPUTS_SHOWN`), then **Show more (N)** lists the rest. A click shows
  the file in the editor drawer beside the panel (`nsb-open-file`,
  `nsb-editor-view`, sketch 3s).
  A sandbox with no project keeps one row for each top folder with *Save to
  a folder* / *Save again* and where it was copied (sketches 3l / 3m).
- **Changes, one row for each Git repository** (`pane_repos` →
  `RepoChanges`, `repos.rs`; sketches 3o / 3p / 3r): a row for each Git
  repository or worktree of the project (its name, `+N −M` of its branch
  against the commit it started from, commits and uncommitted work
  together, new files counted) and no file list under it: the files are on
  its Changes screen. A project that is one repository looks the same with
  one row; a Folder pane on a Git repository or worktree gets the same row
  (on the default branch it says *On main*). A click on the row opens that
  repository's **Changes screen; its tooltip names the branch, where it
  goes and its commits. At the row's right end: **Create PR** (the dialog
  below), or **Open PR #n** once one is open, and a menu: *Create draft
  PR*, *Push branch only* (`pane_push_branch`, with the commit the panel
  showed), *Open on GitHub*, *Copy branch name*; with a pull
  request open, *Push new changes*, and a note under the row when the
  branch has commits the pull request doesn't have yet (`unpushed`). A push
  works for any remote (GitLab and others); only a pull request needs
  GitHub, so a repository not on GitHub keeps *Push branch only*. Why
  Create PR or a push is off is a note under the row with what to do ("Add
  one with `git remote add origin <url>`", `pr_off` / `push_off`), and a
  menu item that is off says why in its own text. On a narrow panel the
  actions move to a line of their own. With several repositories the
  summary says "<project> · N repositories"; a Folder pane on Git shows
  `folder` or `worktree` and its branch.
  Every file row on the Changes screen shows its added lines in green and
  removed ones in red (`+18 −2`; a changed file both numbers whenever they
  are known), and its status letter is named in its tooltip and for a
  screen reader (Added, Changed, Deleted, Renamed). The **Changes
  screen** (`nsb-branch-changes`, sketch 3i, `pane_branch_changes(id,
  repo)`) hides the panel's sections (not removed, so staged ticks stay)
  under the summary card; the back arrow or Esc returns. It shows
  project · base → branch, commits / uncommitted / files and `+/−`, a
  *Large diff* chip past 100 files or 5,000 changed lines (the list stops
  at 500 files with a note), the files (on hover *Open in editor* opens
  the file with the system's default app and *More* has *Copy path* and
  *Show in Finder*, `pane_branch_open`, both refusing a path that leaves
  the repository), and **Earlier work**: the project's branches kept from
  killed sandboxes (`refs/nanosb/*` in the project repo, newest first, at
  most 20, not the pane's own), each with its age and `+/−` against where
  it left the base branch; a click lists its files the same way, read-only
  (`pane_earlier_files`). The screen follows the clone live
  (`app://pane-files`). Every git command is the hardened `host_git`.
- **Editor drawer** (`nsb-editor-view`, sketches 3s / 3t / 3u;
  `edit_file.rs`, `pane_file_open(id, repo, path, reference)` →
  `OpenedFile`, `pane_file_save(id, repo, path, text, sha256, force)` →
  `SavedFile`; wrappers `desktop/src/ipc/edit.ts`) — a click on a file in
  the panel's Outputs or on the Changes screen opens it in a text editor
  beside the panel, over the terminal, which keeps its size; the row is
  marked, and a second click, Close or Esc closes it and the focus goes
  back to the row. The editor is CodeMirror 6, trimmed (line numbers,
  undo / redo, search and replace, bracket matching, the language's
  colours for JavaScript / TypeScript, Rust, Python, Markdown, JSON, CSS,
  HTML, YAML, Go, Java, C / C++ and SQL), in a chunk of its own fetched by
  `import()` the first time a file opens (`desktop/src/editor/load.ts`;
  each language is its own chunk too), so start-up never loads it. Its
  theme is written only from the app's tokens (`desktop/src/editor/theme.ts`:
  `--bg-term` / `--term-fg`, gutters `--bg-surface` / `--text-muted`,
  cursor and selection `--accent`, keywords `--accent-2`, strings `--ok`,
  numbers `--warn`, comments `--text-muted`, functions `--accent`; font
  `--mono` at the terminal's size from Settings → Terminal) and follows the
  app's dark / light theme and the font size live. The head shows the path
  (· the repository's name), a dot while there are unsaved edits, in
  Changes mode Previous / Next change, **Save** (⌘S / Ctrl+S), Open in
  editor (the system's app for the file), More (Copy path, Show in Finder /
  Show in Explorer / Open folder; neither Open nor Show for an earlier
  branch's file) and Close. A file with a base (the branch's start for a
  clone, the folder's earlier copy for a folder: the Changes screen's) has
  **Changes | Whole file** (remembered, `editor.changes`): Changes is the
  unified diff in the editor (removed lines in an `--err` tint as their own
  block, added lines in an `--ok` tint, unchanged runs folded to a row that
  names them) with "N changes +A −R" above it; Whole file is the text
  alone. **Save** sends the text and the sha256 the file was opened with;
  the core writes a temp file beside it, checks the hash again and renames
  it over (`edit_file::save_in`, through the `beneath` `Dir`, never a
  link; the temp file is `.nsb-save-<16 hex>` and a failed save leaves none).
  A sandbox with no project saves in the guest, as its workload user
  (`guest_files::write`): one POSIX `sh` script (`write_script`: `head -c`,
  `mktemp`, `sha256sum` or `shasum -a 256`, `stat`) reads the text from its
  stdin, sent over the exec channel's input frames
  (`Sandbox::exec_stream_with_input_until`, no protocol change), checks its
  sha256, then the target's, and renames the temp file over it with the
  file's mode; at most 30 s. It runs on BusyBox (Alpine) and dash with GNU
  tools (Debian), checked live by `e2e_vm`'s
  `an_edit_the_agent_raced_is_not_lost`. The edit limits (1 MiB, 20,000
  lines) and what can be edited are checked again at Save, `force` or not.
  A file that changed meanwhile is a `Conflict` "changed since you opened
  it": the dialog "<name> changed since you opened it" offers **Reload**
  (takes the new version, drops the edits) or **Overwrite** (saves with
  `force`). Saved and failed saves report through `notify()` ("Saved
  report.md"). The drawer follows the file (`app://pane-files`): with
  nothing unsaved a newer version is shown in place (the scroll kept);
  with unsaved edits the banner "Changed by the agent" offers **Reload** /
  **Keep mine** (Keep mine leaves the next Save to the dialog). A read
  that a save or a newer change overtook is dropped, never shown. Closing
  with unsaved edits (Close, a second click on the row, another file, the
  app's Kill of that pane, the app's Delete or bulk Delete of its sandbox,
  closing the window, ⌘Q) asks Save / Discard / Cancel (Cancel keeps the
  pane, the sandbox or the app; Discard puts the text back). Asked from
  another view (a remove on Sandboxes) the shell draws the same dialog
  there (`unsaved-dialog.ts`), so that view stays; a Save there that does
  not go (the file changed since it opened, or an error) stops the remove
  or quit and shows the Workspace with the drawer's Reload / Overwrite in
  view (`nsb-workspace.settleUnsaved`). Closing the window goes
  through the window's `onCloseRequested`; ⌘Q is the app's own menu item
  (`quit::MENU_QUIT`: the stock one ends the process before anything can
  ask), which asks only when the drawer told the core of unsaved edits
  (`quit_guard_set`) and quits after Save or Discard (`app_quit`;
  `desktop/src/quit-guard.ts`, `desktop/src-tauri/src/quit.rs`). A quit
  macOS asks for (the Dock's Quit, logging out, a script) asks the same
  way: `quit::watch_terminate` adds `applicationShouldTerminate:` to the
  app delegate, which cancels that quit while edits are unsaved (a
  logout then stops and macOS says the app cancelled it). A pane that goes another way says "Unsaved
  changes to <name> were discarded". Esc closes only when nothing is unsaved (with edits it
  stays the editor's), and only when it comes from inside the drawer, from
  its file's row or with nothing focused (an Esc in a terminal stays the
  agent's; the search panel's Esc is its own). While another pane is
  focused the drawer is hidden, not closed: its edits stay. **Read-only**,
  with the reason above the text and no Save (Changes | Whole file still
  offered when it has a base): a
  file of an earlier branch, a Git LFS pointer, a file over 1 MiB or
  20,000 lines (shown, not editable), a file whose line breaks are not
  all one kind (a lone CR, or CRLF beside LF: "This file mixes line
  endings; edit it in another editor.", since the editor keeps one kind,
  LF or CRLF throughout), a file in a sandbox with no project that is
  not running ("Start the sandbox to edit its files.") or paused ("Resume
  the sandbox to edit its files."), and any file while the app removes its
  sandbox ("This sandbox is being deleted.": from the remove's start, its
  stop included, `quit-guard.ts` `whileRemoving`, else the row's
  `removing` state;
  `pane_file_save` and `pane_commit` refuse then too, from the remove's
  stop on, `Activities::removing`). A binary file says so; a PNG, JPEG, GIF, WebP, BMP
  or ICO is drawn as a picture from its bytes (`pane_file_view`, never SVG
  as markup); a file over 5 MB says it is too large to show. The width is
  remembered (`fileView.width`; its left edge drags, 320 px up to the
  terminal's width). A path keeps the file's name whole and shortens its
  folders from the left (the full path is the tooltip), in the drawer, the
  panel, the Changes screen and the dialog. On a window too narrow for
  both, it covers the panel and has a back arrow. The list no longer
  unfolds a preview under a row.
  **Markdown preview** (sketch 3v): a `.md` / `.markdown` file opens in
  **Preview**, the file drawn as a page in the app's fonts and colours
  (`desktop/src/editor/markdown.ts`, `marked` with GFM: headings, lists,
  task lists, quotes, tables, code), its own chunk fetched by `import()`
  the first time a preview shows (`desktop/src/editor/preview.ts`).
  **Preview | Edit** sits in the head (⌘E / Ctrl+E switches, the focus
  going with it); the choice is kept while the drawer is open. The editor
  stays under the preview, so its edits, undo and the unsaved dot are
  kept, and Preview draws the edited text; ⌘S saves from either. Nothing
  in the file runs or loads: raw HTML is shown as text, only `http(s)` and
  `mailto` links are kept and open in the browser (others stay as their
  text), and a picture shows its description instead of loading. A Git
  file keeps Changes | Whole file beside it; Preview shows the file as it
  is now.
  **Undo a block** (sketch 3t): in Changes mode each block of the diff
  has **Undo** (the merge view's reject control, `undoControl` in
  `desktop/src/editor/core.ts`, drawn from the app's tokens; none on a
  read-only file): it puts that block back as it is in the base, in the
  text only; the file is then unsaved and **Save** writes it as above.
  **Commit** (sketch 3t, `nsb-commit-bar`; `commit.rs`,
  `pane_commit(id, repo, paths, message)` → `Committed { commit }`) — only
  for a repository the app cloned: `RepoChanges.commit` (`CommitBar
  { files, off }`, each `CommitFile { path, from }`, from `pane_repos`)
  lists its files with changes that are not committed (`git status`; a
  folder of new files as its files; a staged rename is one row "old →
  new" with one tick, and committing it commits the old path's removal
  too, so it never becomes a copy; a copy keeps its source),
  and is `null` for a folder the sandbox works in directly (that
  repository is the user's own: its commits stay the agent's, and
  `pane_commit` refuses with "Commits in your own repository are made by
  the agent."), for files with no repository and for a sandbox with no
  project. Under the editor the bar shows them as a checklist (the open
  file ticked; names only, no +/− counts: the row's counts are against the
  branch's start, not what is left to commit), the message field and **Commit** (⌘Enter / Ctrl+Enter in
  the field), then the row's Create PR split button (`shareControl`,
  `desktop/src/components/share-control.ts`, the same as the panel's; it
  asks the panel, which opens Create PR or acts on the menu item). Commit
  is off with its reason: nothing ticked, no message, unsaved edits in the
  open file while it is ticked ("Save first: this file has unsaved
  edits."), git in the middle of a merge, rebase, cherry-pick or revert
  (`CommitBar.off`), or the clone not on its branch. The commit holds the
  ticked files as they are in the working tree on top of HEAD, nothing
  else: what the agent staged and did not get ticked stays staged
  (`CloneGit::commit_only`), the content of a new file in Git LFS goes
  into the project's LFS store and the clone's, with a save's limits and
  all or none (`project::give_committed_lfs` → `bring::take_lfs`; one
  that changed since it was read: "<path> changed while it was committed
  (Git LFS). Commit it again"), and the
  clone is told of the commit (`write_back`; refused, changing nothing,
  when the agent moved its branch meanwhile). It runs in the clone worker like a push's commit
  (`sandbox::project::commit_files`, job `Commit`), by the user's own git
  name and e-mail (`user.name` / `user.email` of the project's repository,
  global ones included; when unset the app's own, `nanosandbox` /
  `nanosb@local`, `commit::STAND_IN`). Nothing new to commit in the ticked files
  is refused ("Nothing to commit in the ticked files."); a path that is
  absolute, has `..` or names `.git` is refused. A commit reports "Committed
  N files to <branch>"; one that fails (the agent committed or changed the
  index at the same moment) reports why; either way the panel's row and
  the bar's list are read again (`sandbox::looks::no_wait`,
  `app://pane-files`).
- **Create PR** (`nsb-pr-dialog`, sketch 3j / 3j′; `pull_request.rs`) — a kit
  dialog for one repository. The line under the heading says where it
  goes (not naming an address that changed: the ticks show it) and that
  git pushes with the user's own credentials and `gh` opens the pull
  request as its account (`PrInfo.gh_account`, from `gh auth status`).
  What the app has to be sure of comes first, each with a tick and its
  old and new value side by side, "Tick each to go on." while one is
  missing (`PrInfo.confirm`:
  another address than when the first sandbox had the folder, another
  server for files in Git LFS, another default branch, a folder that had a
  sandbox before the app noted anything, a branch of that name on GitHub
  that the app did not push, a clone of a repository in such a folder);
  Create stays off until each is ticked. The LFS server is named when it is
  not the remote's own (`lfs_server`; once: in its tick when it changed),
  and a remote that moved since the
  sandbox was created is said (`other_remote`). On the default branch of a
  folder the dialog asks for the new branch's name (rule `git-ref`; only
  the pushed branch gets it, the folder stays on its branch). Then Title
  (the branch's first commit subject, else the branch name; required,
  ≤ 256), Description (the commit subjects as a list), Base branch (the
  project repo's branches but `nanosb/*`, the start branch first), Draft
  (only with `gh`; on when opened as *Create draft PR*), **What is pushed**
  (folded past 12 lines: the commits with their short ids, the files with
  their `+/−`, how many commits are from before the sandbox and not on the
  base yet, files only the history has, and a change to `.lfsconfig`), and
  *Commit N uncommitted files first* (on for a clone, off in a folder of
  yours; its help names whose commit it is, `commit_as`, and the files; off
  leaves them out).
  What a push would hold is read from a copy taken over to a repository of the
  app's own (`review.rs`: the commits, their files, files that only the history
  has, the uncommitted files, how many commits are from before the sandbox).
  Only that commit is pushed and only those files are committed; if either is
  another one by then: "The branch has new commits. Look again." Before that the
  remote is asked for its default branch and for this one (`git ls-remote`):
  nothing goes to its default branch, and a branch that is there but was not
  pushed by the app has to be confirmed. `pane_pr_create` commits them if asked (the
  title as message, the project repo's `user.name` / `user.email`, hooks
  and signing off), moves the branch into the project repo (`git fetch
  <clone> +refs/heads/<branch>:refs/heads/<branch>`, as Sync), pushes it
  to `origin` with the user's own git and credentials (never a prompt:
  `GIT_TERMINAL_PROMPT=0`) and runs `gh pr create --base --head --title
  --body [--draft]` in the project repo. A notification says "Pull request
  created for <branch>" with **Open**. Without `gh` (looked up on `PATH`,
  `/opt/homebrew/bin`, `/usr/local/bin`) or not signed in
  (`gh auth status`), the button is **Push and open**: it pushes
  and opens the remote's compare page in the browser. A project with no
  `origin`, or one not on GitHub, says so in the dialog and Create stays
  off; git's or gh's own error stays in the dialog.
- **Changes without a repository group** — `pane_changed_files`
  (shown when `pane_repos` has no group): `git status --porcelain -z` (raw,
  unquoted paths, so non-ASCII and quoted names get counts) of the
  pane's project clone with +/− line counts from `git diff --numstat -z
  --no-renames HEAD` (an untracked text file counts its lines; a binary or
  unreadable file shows none; the counts never fail the list), all through
  the hardened `nanosb_host::gitcmd::host_git` with `--no-ext-diff
  --no-textconv` and literal pathspecs. A
  pane with no project clone says so. A [Folder](#the-launch-form)
  pane, which has no clone and maybe no git history, lists what changed in
  the folder **since its sandbox started** (`folder_changes.rs`): when the
  app first sees the sandbox it records every file's size and modification
  time, `$NANOSB_HOME/desktop/folder-baseline/<sandbox>.json` (0600). It
  lasts the sandbox's whole life: a restart, Stop / Start or an app
  restart keep it, and so does Kill (it only stops the sandbox), so
  earlier changes stay listed; the sandbox's removal deletes it. It leaves out `.git`, `node_modules`,
  `target`, `.venv`, `venv`, `__pycache__`, `.next`, `.cache`, `.gradle`
  and `.terraform`, at most 50,000 files (past that, new files are not
  told apart). The list is `A` new, `M` changed, `D` deleted since then.
  A sandbox the app creates records this before it starts, and also keeps
  an earlier copy of each text file (1 MiB each, 200 MB and 20,000 files
  in all, the Git repositories in the folder left out) in
  `folder-baseline/<sandbox>.files/` (0700, files 0600, a clone where the
  file system can), read by handle and never through a link, copied beside
  the start: the start waits only for the list (about 0.13 s for 20,000
  files on a Mac; the copies take about 3.5 s beside it). A changed file
  then has both counts and a real diff in the editor drawer (`line_diff.rs`),
  a deleted one its old lines in red; a new text file shows its line
  count; a file with no copy is shown as it is now ("No earlier copy to
  compare with.", also for sandboxes from before), a deleted one "Deleted
  since the sandbox started."; symlinks are never followed. With nothing changed it
  says "No changes since the sandbox started." Its summary shows a `folder`
  chip instead of a branch, and **Diff** (the whole clone diff) is off.
  The list follows the agent live: one thread watches every pane's clone
  and every Folder pane's folder
  (`files_watch.rs`, the `notify` crate: FSEvents on macOS, inotify on
  Linux; the VM writes the clone through its host mount, so the host sees
  each change). A change that can alter `git status` (any file but git's
  own internals, of which the index, `HEAD` and refs count) is reported
  once the pane's changes settle (0.4 s quiet, at most every 2 s in a
  burst) as `app://pane-files` with the pane id; the panel then reads the
  list again in place (`refreshFiles`; a failed read keeps the list), and
  an open editor drawer reads its file again (see Editor drawer). The watched clones follow the workspace's panes every 3 s.
  Refresh stays for a host without a file watcher. One read of a clone runs
  at a time, and one more after it if something changed meanwhile
  (`looks.rs`). A read that hits a limit (10 s and 300,000 names and refs for
  the clone's `.git`, 60 s and 2 GB for each git command) is followed by none
  for a minute, and after the next one by none for 5 minutes
  (`sandbox::looks`, shared with the TUI's sidebar and the commit poller): the
  list says why, and is read again by itself when that is over, or at once
  with Refresh.
- **A sandbox with no project** (sketches 3l / 3m; `guest_files.rs`,
  `save_out.rs`) — its files are only on the sandbox's own disk, so the
  panel asks the running guest, as the workload user, what is new or
  changed in that user's home since the sandbox was created (`pane_repos`:
  one `RepoKind::Guest` group per top folder, then *Other files*). One
  POSIX `sh` script with `find`, `xargs`, `od`, `stat` and `grep` (GNU or
  BusyBox): hidden names and the generated folders above left out, other
  file systems and links never entered, names sent back as hex so any byte
  of a name survives; a name that is not UTF-8, leaves the home or has an
  empty part is left out. At most 5,000 files, about 20,000 names walked
  (2 MB of names) and 10 s; past that the group says the list is partial.
  Files up to 1 MiB get their line count (all added). It is asked when the
  panel shows it, on Refresh, and every 5 s while the panel shows a running
  sandbox; a stopped or paused one says "Start the sandbox to see its
  files.", one with nothing yet "No files yet. What the agent creates here
  stays only in this sandbox." A click on a file opens it in the editor drawer
  (read with `FsStat` and `FsRead`, a link refused, only a listed path).
  Each group's row has **Save** (`pane_save_files(id, group,
  dest, replace)` → `SaveResult`): the system's folder dialog, then the group
  is copied there as a folder of its name (the loose files as
  "<sandbox> files"). Each file is read whole through `FsRead` after an
  `FsStat` that refuses a link or a folder, and stat'ed again: one that
  changed meanwhile is left out and named. Each file is asked for by its
  exact size (a guest agent from before 0.4.0, which a sandbox keeps until
  it restarts, answers nothing to a longer range); one that still doesn't
  come whole is not saved, and the notification names it and says to
  restart the sandbox. A save with files missing is never reported as
  saved. Files are written with the
  `beneath` `Dir` (no link followed) into a folder
  beside the destination that is moved into place at the end (never
  executable: the user decides that), so a stop
  halfway leaves nothing; *Cancel* (`pane_save_cancel`) keeps nothing.
  It writes only into a new folder, or into the folder the app made at
  the group's last save (recorded with its file id and birth time): a folder of
  that name of any other origin gets `<name> 2` (`<name> 3` …), and the
  notification says so. In the app's own folder new files are added, and
  files that differ only after *Replace files* (only those
  listed then; else *Choose another*); nothing there is ever deleted, and a
  link there is replaced, never written through. Hidden names (`.git`,
  `.config` …) are never listed or saved, whatever the guest answers, and
  the group must be one plain name of the listing. Names this computer can't hold (Windows), and two names
  that are one here, are skipped and named. Limits: 2 GB, 50,000 files,
  256 MB a file, and enough free disk. The notification says what was
  copied, what was left out (`node_modules`, `.git` …) and has *Show in
  Finder* (`pane_saved_reveal`, the remembered folder only); the group's
  line then says where the copy is, and the button is **Save again**
  (*Choose another folder* in its menu). Where each group was saved, with
  each file's size and change time, is kept in
  `$NANOSB_HOME/desktop/saved-files/<sandbox>.json` (0600) until the
  sandbox is removed, so the panel can tell what changed since.
  Removing such a sandbox asks first (sketch 3n, `sandboxes_unsaved_files`:
  a running sandbox is asked for at most 5 s): when some of its files were
  never saved, or changed since, the confirm names its folders and offers
  **Save and remove** (the folder dialog, every group saved with
  `sandbox_save_files`, then the removal, which never runs unless every file
  was saved) or *Delete without saving*. One that can't be asked (stopped,
  or no answer in time) gets "Files the agent created outside a project are
  deleted with it." Removing several at once (3n′) names each sandbox with
  such files in the one confirm.
- **Changes bar** (above the actions, only when there is something to
  say) — Skills and MCP servers stage their ticks and report them
  (`shared-bar`, event `nsb-pending`, `desktop/src/panel-changes.ts`). It
  reads "N changes not applied" with what they are under it ("2 skills,
  1 MCP server"), **Discard** (both sections back to what the sandbox has;
  off when only the store changed) and **Apply**: the skills, then the MCP
  servers. A failure stops there (that section's error dialog says why;
  what applied stays applied). A running sandbox then gets one dialog,
  "Restart <name> to load N changes?" (it names the section when only one
  applied: "… N skill changes?", "… N MCP changes?"), Later / Restart now;
  a stopped one the notification "Skills and MCP servers saved — loads on
  next start" (or the one section's). Applied but not restarted: "Restart
  to load changes" with **Restart**.
- **Actions bar** (fixed at the bottom) — **Diff** (`pane_diff`, into the
  Workspace's output area), and **Env** (the Env sheet).
  There is no Shell action: the pane's terminal beside the panel is the
  sandbox's exec PTY. Under 300 px the bar shows icons only, each with an
  `nsb-tooltip` and an accessible name.

The **Env sheet** (`nsb-panel-env`) is the [sandbox picker](#environment-variables)
(`nsb-entry-picker`) on what the sandbox uses: a tick is saved at once
(`sandbox_picks_set`) and applies when the sandbox is recreated — the sheet
says "Saved. Applies when you recreate the sandbox." with **Apply and
recreate** (`sandbox_recreate`, confirmed first; the Workspace then focuses
the new pane; off with the reason under it when it can't run), and
**Changed since start** when an entry it uses was edited after it started.
*Load .env file* / *Remove* set or clear its env file
(`sandbox_env_file_set`). A failed save is a [notification](#notifications)
and the ticks go back. A sandbox the app did not create shows a note
instead of the picker.

### Sandbox sizes

A sandbox's size says how much of this computer it may use. There are three,
in New sandbox (*Resources*) and in Settings → Sandboxes, where the one New
sandbox starts with is saved:

| Size | vCPUs | Memory | For |
|---|---|---|---|
| **Small** | 1 | 2 GB | Quick fixes and scripts. New sandbox starts with it. |
| **Standard** | 2 | 4 GB | Most projects. |
| **Large** | 4 | 8 GB | Big builds and test runs. |

- The app shows a size's name and what it is for, not its numbers. They are
  here (in code: `src/sizes.ts`).
- A size bigger than this computer (its CPUs or its memory) can't be picked.
- Sandboxes and settings with other numbers keep them: ones saved before there
  were only three sizes, or a sandbox made with the CLI. In New sandbox and in
  Settings none of the three is then marked, and the line under them says that
  the saved size is a custom one. Picking one of the three overwrites it. When
  only one number is saved, the other is the agent's own.
- Saved numbers above what this computer has are refused at Launch until a smaller
  size is picked. Saved memory is first rounded to 0.5 GB steps and lowered to
  this computer's memory, with a note under Size.
- A sandbox keeps its size for its whole life. Its Overview shows the name with
  the numbers it really has, or *Custom (8 vCPU, 16 GB)* when no size has them.

### The launch form

New sandbox opens **Launch an agent** (`nsb-new-agent`): the fields of the web app's launch form, in its order and words, a label above
each, and what only this computer has beside them. Top to bottom, as Tab goes: **Project**, **Name**, **Works with** (folders or Git
repositories; with a repository also the name of the sandbox's branch), **Agent**, **Model**, **Mode**, **Task** (*Non-interactive*) or
**Permissions** (*Interactive*), **Keep the files?**, **Extra volumes**, **Size**, **Lands after**, **What it gets** and **Only for this sandbox**. The fields scroll
inside the sheet; the header, the error box and the buttons stay in view, and never get shorter than 160 px: on a window too short for that, the
window behind the sheet scrolls. ⌘↵ launches, Esc closes. The button says "Launch with a copy" while the volume with the kept files is in use. A click on Launch while a field is wrong launches nothing: each field says what is wrong with it, the first one has the cursor, and its reason stands beside the buttons until it is right. A click right after a change waits for the core's check of it. Launch is off only for what the form says already: a repository that can't be used, a missing runtime file or key, a place that can't take it, and while a check runs. The lines are checked by `e2e/sheet-align.spec.ts` at 1180 and 560 px. The text fields that commit on `change` (Branch, Task) bind their value without `live()`, so a render while one is typed in (an `agent_check` answer) never puts the last committed
value back.

**Project** is one choice (`projectOptions`): *No project*, which is always there, the projects by name, and *New project*, which opens the
[dialog](#projects) over the form; the new one is the form's project then.

**Works with** (`nsb-source-list`, `src/launch-sources.ts`) switches between **Folders** and **Git repositories**; a sandbox never gets both.
The project's own are listed with a checkbox each. *Add folder* or *Add repository* adds one only for this sandbox. The only one of a
project starts ticked; of several, those of the project's last sandbox do. The request has them as `NewAgentReq.sources` (`{project, folders,
repositories}`), and `sources.rs` (`settle`) turns them into the project folder and the mode below:

| Ticked | What the sandbox works in |
|---|---|
| Nothing | A folder of its own, empty |
| One folder | That folder itself |
| Several folders | A folder of its own, where each is mounted under its name (a second *web* is *web-2*); they stay where they are |
| One repository | A clone of it, or of the app's copy |
| Several repositories | A clone of each, beside each other under their names (a second *web* is *web-2*) |

A folder that is gone, is inside another ticked one, or has the app's own files keeps Launch off (`sources::check`), and so does a repository that is ticked twice. With several folders, *Changes* shows each Git repository among them, and a folder without Git as a group of files.

**Several repositories.** They can be anywhere on this computer, so `settle` lists them in a folder of the sandbox,
`$NANOSB_HOME/gathered/<sandbox name>/repositories.json` (`sandbox::gathered`), and `ProjectMount::detect` reads that as a project with
several repositories. Everything after it is the same as for a folder that holds them: the sandbox's branch in each, *Changes*, *Create PR* and
*Sync* for each, and the work saved to `refs/nanosb/<branch>` of the repository it is from. The list counts only directly in that folder
(an agent could write one in its project), no sandbox has the folder, and it stays when its sandbox is deleted, so a clone that was kept still finds its
repositories. One that is gone from its place is an error, never left out: its clone may have the only copy of the work.

**The start branch.** Each ticked repository starts from its default branch (a folder's: the one that is checked out), or from the one
chosen in its row (*From main*) (`RepositoryPick.branch`, `BranchStrategy::From`). *Changes* compares with that branch and a pull request goes to it.
A recreated sandbox goes on from its saved work, not from the start branch. Two sandboxes can't be on one branch of one
repository, also when one of them has it beside others (`check_branch`).

**A folder of its own.** With nothing ticked, or several folders, the agent works in `$NANOSB_HOME/uncategorized/<sandbox name>` (`uncategorized.rs`), mounted like
any folder. The name is settled first, since the folder has it. The folder is made when the create starts, and is removed again
when the create is refused and it is empty. It is not a recent project, and **stays when its sandbox is deleted**: it can
hold the only copy of the work. Such a sandbox gets no home volume. The Workspace menu, the project switcher and Overview list
it under **Uncategorized**, the last group (`projectOf` in `src/projects.ts`).

**Folder or clone** (`NewAgentReq.project_mode`, `"git"` | `"folder"`; serde default `"git"`, so older callers and saved requests are Git; saved
with the creation request, so a recreate keeps it):

- **Folder** — the agent works directly in the folder: no clone, no branch. `prepare` keeps the
  project (path, mount point: its project folder, below) and sets the
  runtime config's existing `workspace_mode: shared`;
  `nanosb_host::agent::create_agent` skips the project mount for a shared
  workspace (`create_project_mount`: no clone, no branch; the host writes
  nothing into the folder), so the deploy plan mounts the folder itself
  read-write there. **Two sandboxes that use one folder change the same files.** The form says so when a running one already works
  there (`workingIn`, `folderHelp`).
- **Git repository** — the project is cloned (`git clone --local`) and the clone,
  on its `nanosb/<id>` branch, is what the sandbox mounts at its project
  folder (below) (`nanosb_host::agent::deploy_plan_with_clone`: the
  workspace mount is `ProjectMount::worktree_base`, also for a multi-repo
  clone base or a plain folder's copy), so the folder changes only through
  `/sync` / `/apply`; review, `/discard` and teardown work on that clone.

**The project's folder.** A new sandbox mounts its project
(clone or folder) in a folder of its own under the guest home, named after
the project, `/home/developer/<project>` (`runtime_config::project_mount_point`, the same in the CLI, the TUI and `sandbox.yml`:
letters, digits, `.`, `_` and `-`, anything else becomes `-`, never a
leading `.` or `-`, `project` when nothing is left), and makes it the
sandbox's `workdir`; the terminal session starts there
(`commands::pty::pane_request` sends it as the exec `cwd`, and asks for the
sandbox's workload user, `developer`: an agent never runs as the guest's
root, and its data lands in the home folders that the sandbox's `state/` is
mounted into). Claude never
keeps workspace trust for the home folder itself ("Yes lasts for this
session only"), so with the project in its own folder the trust the sandbox
is created with is kept: the agents' config (`config_gen`
`generate_all_for`) trusts the home and the project folder (Claude
`projects.<path>.hasTrustDialogAccepted`, Codex `[projects."<path>"]
trust_level = "trusted"`), and Claude starts without the "Accessing
workspace" prompt. The agent-state mounts (`.claude`, `.nanosandbox`, …)
stay in the home, beside the project, no longer inside it. `/discard`
resets the clone in the guest at that folder and `/mounts` shows it
(`clone_ops::discard_guest_args_at`, `mounts_at`; the sandbox's `workdir`,
`commands::workflow::guest_workspace`). Sandboxes created before keep
`/home/developer`; `nanosb apply` keeps it for them too
(`nanosb_host::agent::keep_place`).

A folder that is not a git repository is always worked on in
place, also from `/add` in the palette and in the TUI
(`nanosb_host::agent::works_in_folder`: an isolated plain folder is shared):
a copy would be the only copy of the agent's work, deleted at teardown. A
Git repo request from the sheet (or a Retry) for such a folder is refused
before any pane appears ("Project: This folder isn't a git repository —
choose Folder", `new_agent::check_new`). The one exception is the palette's
`/add`, which has no way to say Folder: like the TUI it works in the folder
(`new_agent::add_line_mode`), and says so with an info notification "No git
repository in <folder> — the sandbox works in the folder directly".

#### Fields

- **Name** (optional, `NewAgentReq.name`, `/add --name`): blank names the
  sandbox `<agent>-<8 hex>` (the placeholder says "optional, like api-refactor");
  a typed name follows the name rule (`RULES.name` / `validation::name`) and
  one in use shows "A sandbox named <name> already exists" under the field
  (from `agent_check`).
- **Size** starts at Settings → Sandboxes, else *Small*, for every agent. A size
  picked in this sheet stays when the agent changes.
- **Model**: *The agent's default* (the request has none), *Another model* (its name is typed, `RULES.model`), or one that is known for the
  agent (`modelOptions`). A default saved in Settings is chosen when the form opens.
- **Lands after** (the timeout, `timeout_secs`): *No limit*, one of five times, or *Own time* in hours and minutes (`landsOptions`, `ownTime`),
  which starts from the time that was chosen. A saved default that is none of the times shows as an own one.
- **Keep the files?** says whether the next sandbox goes on with this one's tools and conversations ([the project's home](#the-projects-home)):
  *Yes* sends `home_volume` `copy`, *No* sends `off`. It is asked with a project, or with one folder or repository; nothing else has a next sandbox.
  With *Yes*, the line below says which volume it goes on with, or asks for the **Name of the volume** when a new one is made.
- **Extra volumes** (`nsb-launch-volumes`, `src/launch-volumes.ts`): any [volume](#shared-volumes) of this computer except a disk image and the home of a
  project, each with its folder in the sandbox and *Read only* ([more](#extra-volumes)). Without a volume that can be added, the form has no such part.
- **Custom image**, the last choice of *Agent*: the sandbox runs the image that is typed under **Image** (`RULES.imageRef`), and its pane has a login shell.
  The request has the agent `custom` and `image`. There is no agent, so the form has no Model, Mode, Permissions or *Keep the files?*. What it gets
  is put where Claude Code looks for it.
- **Permissions** in plain words, with one line of help for the selected
  level: *Ask first* (`default`), *Accept edits* (`accept-edits`), *Allow
  everything* (`allow-all`). A non-interactive run always allows everything (`Permissions::effective(auto_mode)`; `prepare` also sets
  `AllowAll` when none is picked), so the field is not shown, the request sends no level, and the
  choice comes back with *Interactive*.
- **Mode → Non-interactive** (`--prompt`) says under it that nobody is asked and that it needs a provider key. Its output shows in the pane
  as a read-only log.
- **Name of the new branch** (Git repositories), one name for all of them; without one it is named after the sandbox.
- **Project** starts empty when Settings → Sandboxes → Project is *Ask*
  (the shell passes no project, and the sheet's own fallback to the most
  recent project honours it too).
- **Provider keys** have no field. `agent_check` still says what the core resolved for the agent, its model and the mode
  (`new_agent::credential_status`: OpenCode with `openai/…` needs `OPENAI_API_KEY`, Goose's bare model collapses to `OPENROUTER_API_KEY`,
  an OAuth-only model needs none). Only a launch that would be refused says something: Create's own message above the buttons, with
  **Open Provider keys** beside them. That shows Settings (which replaces the sheet) and keeps the form (`nsb-keep-sheet`, with the Interactive
  permission choice): the next plain New sandbox in this app session starts from it; one opened with a prefill starts fresh and drops
  it. An agent that signs in in its terminal starts without a key, and nothing is said. After the agent, model or mode changes, and on
  opening, Launch and ⌘↵ wait for the answer; one that takes over 10 s is given up on (Launch checks again).
- **`--use-env` names** (`req.use_env`, unchanged): the sheet has no field
  for them (the *From this computer's environment* group was removed), and
  nothing in the app opens it with names. The palette's `/add …
  --use-env KEY` creates directly: a name the app can't find refuses the
  create ("environment key(s) not found in the app's environment, login
  shell or secret store: KEY"). **Retry** of a failed create sends the
  same request, names included, so it is refused the same way until the
  app finds the key (set it in Settings → Provider keys); otherwise close
  the pane and create the sandbox again without the name. Retry's refusal
  says so (`commands::agents::retry_refusal`). A request handed to the
  sheet with names would still send them, its unfound names listed above
  the buttons.

#### What it gets

`nsb-gets` draws a box for each kind: Skills, MCP servers, Secrets & variables and Artifacts, with how many of them are chosen, the chosen ones
(a click edits one, the cross leaves it out) and **Choose**. That opens a drawer with all of them, where nothing counts before **Use these**. It only draws
(`src/gets.ts` has its types and rules) and tells what the user did with `nsb-gets`. `nsb-launch-library` fills it from the stores of this
computer, and has the dialogs to make, import and edit an entry. What is made from the form is chosen at once.

- One entry for each variable: ticking another one replaces it, and the drawer says which.
- A secret without a value can't be chosen; its value is never shown.
- A chosen remote server is checked, and its tag has *Connect*, *Reconnect*, *Add token* or *Try again* while it needs that. Launch doesn't wait
  for it: afterwards one notification names the servers that still need something.
- *Upload* takes files only for this sandbox (*only here*). One that can't be put into a sandbox keeps Launch off until it is left out.
- An agent that takes no skills or MCP servers says so in the box.
- With a project, all of it starts as in the project's last sandbox (`project_setup_get`), until something is changed by hand.
- The project's form has the same groups (`project_gets`, `project_give`; `project_gets.rs`): what is ticked there is given to the project, so each new sandbox of it starts with it, also when the last one went without. Each entry in `settings.json` names its projects (`projects`; `given` of a file). What all sandboxes get can't be left out there. Of the entries that set one variable a project has one. What is taken from a project also leaves the setup of its last sandbox, and a deleted project leaves every entry. Sandboxes that are there keep what they have.

#### Only for this sandbox

Variables that are in no store: a name and a value in each row; lines of a `.env` file can be pasted at once (`src/own-vars.ts`). The request has
only the names (`NewAgentReq.own_env`), so no file and no log has a value. The values travel beside it (`agent_create`'s `own`), stay in memory until the
sandbox is there, and are then in the encrypted secret store as `sandbox:<sandbox>:<NAME>` (`env_vars::record_created`). Start, Restart,
Recreate and Retry use them; deleting the sandbox deletes them. They go before every other variable but the ones that the app itself sets for the agent, and count when Launch checks for a
provider key. The Env sheet names them, without their values. *Load .env file* keeps a file's path instead, which is read each time the sandbox starts.

#### The project's home

A new sandbox of a project gets the project's [home volume](decisions/shared-volumes.md#home-volumes), which only one sandbox can
write to. *Keep the files?* in the form decides: *Yes* sends `NewAgentReq.home_volume` `copy`, which is the home itself while it is free, and a copy
of it while another sandbox uses it; *No* sends `off`, an empty home that ends with the sandbox. A request saved without the field reads as `auto`, which
asks. `agent_check` says what a create would get (`home_volume::check`; nothing is made): `CreateCheck.home` is the volume that is there already,
`CreateCheck.new_home` the name of a new one. That is the project's, with a number when another volume has it, or the one that was typed
(`NewAgentReq.home_name`); a typed name that another volume has is refused. A folder or repository without a project has a home in the same way.

**Volume**, under *Keep the files?*, is there when there is a choice (`homeChoices` in `src/launch-volumes.ts`): the project's own volume, *A new volume*,
and every other shared volume that is not an extra one of the sandbox. Another one than the project's goes as `NewAgentReq.home_other`: `{volume}`, or `new` for
one that belongs to no project. It is only for this sandbox: the project keeps its own (`CreateCheck.own_home`), and its next sandbox starts with that again. One in use is copied, as above.
A new one goes when its sandbox did not start.

The home also has the conversations of the project's agents ([which](decisions/shared-volumes.md#conversations-in-sign-ins-out)). A copy starts with those of its source.

A create that meets a home in use without an answer (`auto`: a request of an earlier version, a recreate) stops before
anything is made, with the error code `HomeInUse`. Its pane then asks the same (`Pane.startup.home_in_use`), under the heading
*The home of shop is in use*, and one notification points to it. The buttons call `pane_retry` with the answer, which later Retries keep.

A recreated sandbox keeps the home it had. If another sandbox writes to that one by now, its pane asks too
(`home_volume::create`): with a copy or an empty home, the sandbox's `config.json` is changed to it before it is made again.

#### Extra volumes

`NewAgentReq.extra_volumes` lists them (`{name, path, readonly}`), and `extra_volumes.rs` mounts them (`mounts`). A shared volume is mounted
[as everywhere](decisions/shared-volumes.md): one sandbox writes to it, and a sandbox that only reads it gets the content of its creation, or the last
saved version while another one writes. So *Read only* is fixed for one that is in use. A folder volume is the folder itself.

`agent_check` answers with the field `volumes`, and each message starts with the name of its volume (`problems`): a path that is not a full one, that
two of them have, that is the project's folder or a folder that the sandbox itself needs, a volume that is gone, and one that another
sandbox writes to and that has no saved version. The same is checked when the sandbox is made.

#### Checks before Create

Everything the sheet can know is checked before **Create** (which stays off
with the reason shown), and checked again in Rust before any pane appears
(`commands::agents::prepare_create`; the palette's `/add` and a Retry go
through it too) with the same words:

- **Project** (`project_status` → `validation::project_dir`, also in
  `check_fields`): no folder, or a file: "No folder at this path"
  (`NotFound`); the home folder itself: "Choose a project folder inside your
  home folder, not the home folder itself"; a sandbox's own clone (under
  `sandbox::project::clones_roots()` or an older `.nanosb/worktrees`):
  "This folder is a sandbox's working copy — choose the original project";
  a folder the app can't list: "Can't read this folder" (`Conflict`). Said
  where a folder is added, and above the buttons for one that is ticked.
- **Name** (`/add --name`; generated names are drawn again on a clash): "A
  sandbox named <name> already exists" when a sandbox folder with state
  (`$NANOSB_HOME/sandboxes/<name>/state.json`, running or stopped) or another
  pane (one being created too) has it (`new_agent::name_taken`). The new
  pane claims the name under the Workspace lock
  (`Workspace::add_creating_unique`), so two quick creates can't both get
  it. A Retry keeps its own name and leftover folder.
- **Branch** (Git repo): when the branch exists in the repository the new
  clone gets the resolver's next name (`sandbox::project::unique_branch_name`,
  `-2`, `-3`, …), and a note under Branch says so ("Exists — the sandbox will
  use feat/x-2"; Create stays on). When the name stays and another sandbox is
  on it (a pane on the same project and branch, or a clone of the project on
  that branch), Create is refused: "Branch <b> is used by sandbox <s>"
  (`new_agent::check_branch`; a Retry's own pane is not a clash). A clone
  found only on disk (no pane) is named by its folder, a short id. Git
  behaviour is unchanged.
- **Credentials**: an agent with no provider key the app finds, run
  headless or without a sign-in of its own, is refused with
  `new_agent::missing_credentials`'s words (`agent_check` →
  `CheckField::Credentials`, from `new_agent::credential_status`: the
  environment `agent_env` would build, values kept in Rust; `--use-env`
  keys not found and an unreadable env file are left out there, they have
  their own messages).
- **Environment names** (`--use-env`) the app can't find, the
  **env file** (missing, unreadable, lines that can't be read), a used
  **secret with no stored value** ("Value missing" in the picker) and
  **picks** naming an entry that no longer exists or two entries for one
  variable ("Secrets & variables: …", `entry_store::check_picks`; Rust used
  to drop them quietly): listed above the buttons, word for word what Create
  answers. A Retry, which has no picker, is told to close the pane and create
  the sandbox again. The sheet reads both stores each time it opens and
  removes a prefilled pick of a deleted entry, with a note under the picker
  ("1 picked entry no longer exists and was removed").
- **Skills**: a skill the sandbox would get (picked, or a default it does
  not exclude) whose stored `SKILL.md` can't be read: "Skill <name> can't be
  read, so the sandbox can't get it: … Edit or delete it on the Skills
  page." (`agent_check` → `sandbox_skills::check_picks`, the same words as
  `prepare_create`), listed above the buttons.
- **Permissions**: "Permissions: Use default, accept-edits or allow-all".
- **Size** over what running sandboxes leave of the admission
  budget (`nanosb_host::capacity`: budget minus live usage): a note under the
  field ("Running sandboxes leave 2 vCPUs free — it may not start until one
  stops"); Create stays on (admission decides at start).

The dynamic parts come from one IPC call, `agent_check(req)` →
`CreateCheck { errors, notes }` (each `{ field, message }`,
`new_agent::create_check`), run 300 ms after the form stops changing
(newer answers win).

A multi-repo project (a folder holding several git repositories) is cloned
repo by repo into a clone base; its top-level files are **copied** into the
base (real files, readable in the guest). A symlink, a file over 50 MB
(`LOOSE_ITEM_MAX_BYTES`), one that is not a regular file, one that fails to
copy, and the files past 200 MB of top-level files in all
(`LOOSE_ITEMS_TOTAL_MAX_BYTES`) are left out; once per create the app shows a
notice naming each with its reason ("<sandbox>: Not copied into the sandbox:
big.bin (over 50 MB), link.txt (a symlink)"), and the TUI shows the same line.
Background notices are shown once per text per session (`NoticeStore`
de-duplicates the live event against the startup list), so recreating the
same sandbox with the same skipped files shows the notice only the first
time; it stays in the bell.
Changes to files outside the repositories (top-level files) are not carried
back.

Restarting a stopped sandbox re-uses its saved mounts (`deploy.json`): when
its project clone is gone, Restart is refused with "This sandbox's project
clone was removed; recreate the sandbox." (`check_restart_mounts`, also in
the TUI's `/restart` and `nanosb restart`). A sandbox of which `nanosb apply` of an
earlier version saved relative paths can't be started before the user says which
folder they start at: its pane has no Start, and says the command that does it,
`nanosb restart --from <folder> <name>` (`refuse_relative_paths`).

`/add` has no flag to choose Folder mode for a git repository (a git
repository always gets a clone; a non-git folder is always used in place),
so for a git repository in Folder mode the sheet shows no command line.

A Folder pane (`Pane.folder`, saved in `workspace.json` as `folder`) has no
clone: `/kill` and a recreate stop the sandbox and never touch the folder;
`/sync`, `/apply` and `/discard` answer "… doesn't apply: <pane> works
directly in <folder>, so there is no clone or branch. Its changes are already
in the folder."; `/mounts` lists the folder's `RW` mount. *Apply and
recreate* is allowed (`check_recreate` accepts Folder with no pane clone or
branch: the work is the folder itself) while the Git cases keep their
refusals. The folder is recorded as a recent project like a clone's source.

**Git in a Folder pane** (`folder_git.rs`, `sandbox::folder_repo`). The agent can
write the folder's own `.git`, so it is read like a clone's (`CloneGit`: none of
its settings, hooks or filters run on the host). Before the sandbox first starts
the app notes, for each repository in the folder (itself, or its direct
subfolders), its `origin`, its default branch, the checked-out branch and the
commit where that left the default one, and for a git worktree where its git
directory is: `$NANOSB_HOME/desktop/folder-git/<sandbox>.json` (0600). It is kept
over a recreate and removed with the sandbox. The first record of each
repository is kept for good (`desktop/folder-first.json`): Create PR asks when
the address, the server for Git LFS or the default branch is another one, or when
the folder had a sandbox before that record. A sandbox without it (from an
earlier version, a fork) lists its files without Create PR. A push takes the
commits to a bare repository of the app's own first
(`desktop/folder-git-repos/<sandbox>/<n>.git`, a copy of the branch's history, made
when Create PR is first opened) and goes from there with your own git and
credentials to the noted address, also when the folder's `origin` is another one
by then. An `origin` that is a relative path (`../app.git`) is meant from the
repository. For a clone as for a folder, an `origin` (or a server for files in Git
LFS) that a sandbox can write to is refused, and the message names the folder. In a
folder that a sandbox had, a push goes ahead when the repository there has no hook
that a push runs and only settings that the app knows to run nothing: those that
git and tools like git-lfs and GitHub's write, and common ones (`KNOWN`). Else the
message names the hook, or the setting with its file, for you to look at. With
`receive.denyCurrentBranch=updateInstead`, there or in your own settings, it is
refused too. The same
goes for the settings of a project of which a sandbox has one folder. When the folders of a sandbox can't be read, nothing is pushed to an
`origin` on this computer (`local_origin.rs`). *Create PR* and *Push branch only*
never push submodules. On the default branch the pushed branch needs a name that GitHub does
not have yet; the folder stays on its branch. With *Commit … first* the commit is
made in the folder too, unless it is in the middle of a merge or a rebase, git is
at work there, or a file goes through a git filter. A shallow clone needs
`git fetch --unshallow` first.

A push from a folder goes from the app's own copy of its commits, so settings
that your git chooses by the folder a repository is in (`includeIf "gitdir:"`,
such as an SSH key or a name for work) don't apply to it; when such a push
fails, the message says so. Choose them by the remote's address instead
(`includeIf "hasconfig:remote.*.url:…"`), or push from the folder yourself. A
clone of a repository that is in a folder a sandbox worked in directly is asked
about before its push too: that folder's git settings and hooks may be the
agent's. *Push branch only* is refused when a pushed file is otherwise on disk
than committed; the dialog shows it.

**Files in Git LFS** (both kinds of sandbox): when the branch has some that its
start has not, Create PR and *Push branch only* run `git lfs push` before the
`git push` (after it git-lfs sends nothing), and stop with its message, or when
git-lfs is not installed. Their content goes to the server of your own settings:
those of your repository and account, else the `.lfsconfig` of what you have
checked out (of a folder: as committed before its sandbox started), else the
remote's. A `.lfsconfig` the sandbox changed is not read, and the dialog says so.

### Start-up progress

A pane created by New sandbox (or `/add`) lists its start-up steps while the
agent is created: **Cloning project** (with a project, Git repo only) · **Preparing
sandbox** · **Checking resources** · **Image** · **Root filesystem** ·
**Network** · **Starting microVM** · **Guest boot** · **Starting agent**
(interactive agents) · **Attaching terminal**. Over them stand the agent's
robot (the plain one for a sandbox without an agent), **Starting <agent>**
and the sandbox's name; in a low pane the robot is small and beside the
words, and in a very low one, or beside an open log, the steps to come are left
out and the running one stays in sight. Every step is listed from the start, in the core's order, those to
come muted; after a failure only the steps it reached. A place's sandbox
starts on the same page (`step-list.ts`). Each step has a 16 px state icon
(check = done, the kit spinner = running, a ring = to come, a red x =
failed) and its time right-aligned (`1.2 s`; the running step's time ticks).
A screen reader hears the heading and the step when it changes, from a
status line of its own, never the time.
The running step shows its detail on a muted line under it — `cached`, or
`pulling <image> 45/120 MB` with a determinate bar while the pull's size is
known; a finished image keeps `cached` / `pulled … MB`. A step the create
skips (e.g. Image for a local rootfs) is checked without a time. The terminal
opens at Attaching terminal; once it connects, the list stays until the
agent is ready (*Agent ready*, below). The block
of steps sits in the middle row of a three-row grid (the same space above
and below it), so it stays centred in the pane whether its log is shown or
not; the log opens in the row below it (scrolling there) and never moves the
steps. The header chip says only **Starting** (the step in its tooltip).

#### Agent ready

Every open of a terminal pane's session runs its pane command
(`desktop-pane.json`) anew: there is no session that outlives the pane's
terminal, so a new sandbox, Start, Restart, Recreate, Retry of a failed
create, Apply and recreate, a reconnect after the runtime restarted or a
terminal dropped, `/reconnect` and a pane restored after a relaunch
(*Reattaching terminal*) each start a new agent process; the agent
continues its last conversation ([Conversation resume](#conversation-resume)),
not its process. So every open waits the same way: `pty_open` answers `PtyHandle.agent` (the
agent's display name, `commands::pty::session_agent`; `null` for a shell —
`sh`, `bash`, `zsh`, `fish` or `dash` with any arguments, such as the
default `/bin/sh -l` — which shows its terminal as soon as the open
answers). The core reports the pane Connected (`report_open_status`)
before `pty_open` answers, so until the open answers a pane whose
`Pane.agent` is set keeps its view as it was (no bare terminal, and an
earlier wait's time and detail are dropped as each open starts); a pane
with no agent shows its terminal. Then the pane keeps its start-up view over the terminal: the steps
of that open, all done, then a last step **Starting <agent>** (spinner,
its time, and the agent's latest output line as its detail, so it visibly
moves) with **Show terminal**, which reveals the terminal at once. A click
on the view focuses the pane and its terminal. This step is the WebView's
(`desktop/src/agent-ready.ts`, wired in `nsb-terminal.ts` →
`nsb-agent-state` → `nsb-pane.ts`), not a `Pane.startup` step: the core's
list ends at Attaching terminal. When the open continues the agent's last
conversation (`PtyHandle.resumed`) the step's detail starts with
"Continuing the last conversation" (alone until the agent prints a line,
then "Continuing the last conversation · <its latest line>").

The pane command (`commands::pty::pane_command`) is the sandbox's
`desktop-pane.json`. A create in the app writes it right after planning,
before the supervisor starts (`new_agent::pane_command_hook`, passed as the
`before_spawn` hook of `nanosb_host::agent::create_agent`, which only the
desktop calls), and again when it finishes, so a create cut off while the
VM boots (the app quit or restarted, as `tauri dev` does on a Rust edit)
still leaves it. A Fork copies its source's file
(`commands::snapshots::copy_pane_command`). When the file is missing anyway
(a sandbox whose create was cut off by an older version of the app) and the
sandbox is interactive (its `config.json` `command` is the exec agent), the
open builds the agent's interactive command from the sandbox's
`nanosb.agent` label (with `nanosb.model`; else the pane's agent) as a
create would (`AgentCommandBuilder`, default permissions) and writes it back
unless a file appeared meanwhile, so every later open and Reconnect runs the
agent and its pane can continue conversations. A sandbox from the TUI or CLI
carries no `nanosb.agent` label, so with no pane agent it still opens the
login shell `/bin/sh -l`, as does any sandbox that is not interactive;
nothing is written for them.

#### Conversation resume

A pane's command is saved once (`desktop-pane.json`), but every open
continues the agent's last conversation when one is saved
(`desktop/src-tauri/src/resume.rs`): at `pty_open` the core asks the
conversation readers (`desktop/src-tauri/src/sessions.rs`, the same ones the
[conversation picker](#conversations) lists) whether the workdir has a
conversation with a user message, and when it has, inserts the agent's own
continue-latest flag where that agent takes it (`resume::resume_args`):

| Agent | Continue flag | Resume-by-id flag |
|---|---|---|
| Claude Code | `claude --continue …` | `claude --resume <id> …` |
| Codex | `sh -c <wrapper> sh codex resume --last …` (the subcommand after `codex`; the wrapper still appends `--no-daemon` last) | `… sh codex resume <id> …` |
| Gemini CLI | `gemini --resume latest …` | `gemini --resume <id> …` |
| OpenCode | `opencode --continue …` | `opencode --session <id> …` |
| Goose | `sh -c '<check> <configure script>' sh goose session`: the check runs `goose session list --format json` in the guest and adds `--resume` only when it lists a `"session_type": "user"` session (any spacing) | `sh -c '<configure script>' sh goose session --resume --session-id <id>` (no check: the id is known) |
| Cursor | `cursor-agent --continue …` | `cursor-agent --resume <id> …` |
| Crush | `crush --continue …` (Git-repo panes only) | `crush --session <id> …` (Git-repo panes only) |
| Oh My OpenAgent | `omo -c …` | `omo --session <id> …` |
| Oh My Codex | `omx --direct resume <id of the newest conversation> …` (omx drops `--direct` and passes the rest to codex; since 0.31 it refuses `--last` without its own log of the conversation, which its hooks write). Only when the conversations can't be read: `resume --last` | `omx --direct resume <id> …` |
| Oh My Claude | `omc launch --continue …` | `omc launch --resume <id> …` |
| Aider | none: it keeps no session (only a chat history file) | none |

Where each agent keeps its conversations (`sessions.rs`; "verified" means
checked against a live store of the pinned image, the others are read
defensively and give an empty list rather than an error):

| Agent | Store (in the sandbox folder unless noted) | Id · title | Verified |
|---|---|---|---|
| Claude Code, Oh My Claude | `state/.claude/projects/<cwd key>/<id>.jsonl` (cwd key: the workdir with every non-alphanumeric character as `-`) | file stem · `custom-title`, else `ai-title`, else `summary`, else the first prompt | yes |
| Gemini CLI | `state/.gemini/tmp/<slug>/chats/session-*.jsonl` for the slug whose `.project_root` is the workdir (older `.json` best effort) | `sessionId` · `summary`, else the first prompt (a `<session_context>` block is not one) | yes |
| Oh My OpenAgent | `state/.omo/agent/sessions/--<workdir, leading / dropped, / \ : as ->--/<ts>_<id>.jsonl` | first line's `id` · `session_info` name, else the first prompt | store yes, user lines best effort |
| OpenCode | `state/.local_share_opencode/opencode.db`, table `session_v2` (`directory` = workdir, no `parent_id`, not archived) with a `user` row in `session_message` | `id` · `title` | yes |
| Goose | `state/.local_share_goose/sessions/sessions.db`, table `sessions` (`working_dir` = workdir, `session_type` user) with a user row in `messages` | `id` · `name` (not the default "New session"), else `description`, else the first prompt | yes |
| Codex, Oh My Codex | `state/.codex/sessions/**/rollout-*.jsonl` whose session meta (first line) has the workdir as `cwd`; prompts from `event_msg` `user_message` (else user `response_item`s that are not context) | meta `payload.id` · `session_index.jsonl` thread name, else the first prompt | no |
| Cursor | `state/.cursor/chats/<md5(workdir)>/<chat id>/store.db` | folder name · `meta` table `name` (hex JSON) | no |
| Crush | `<project clone>/.crush/crush.db`, table `sessions` (top level, `message_count` > 0) | `id` · `title` | no |

**In the home volume.** A sandbox that was made with the project's
[home volume](decisions/shared-volumes.md#conversations-in-sign-ins-out) has these stores there and not in `state/`
(not OpenCode and Crush). The host cannot read that disk, so the core asks the running sandbox and reads a private copy with the same
layout (`home_talks.rs`, `nanosb_host::conversations`): only files that changed are copied, the newest first. For the continue
flag only the newest 40 files are. The project's sandboxes share the store, so:

- a **new** sandbox starts its agent on a new conversation, and the earlier ones of the project are in its list;
- every later open continues the latest conversation of the project's folder, whichever sandbox had it;
- while the sandbox does not run, nothing can be listed: "The conversations are in the project's home volume. Start the sandbox to see them." (`SessionList.why`);
- if a running sandbox does not give them, the agent starts on a new conversation (the reason is in the app's log), and a chosen one can be tried again.

SQLite stores are opened read-only (never written) with a 200 ms busy
timeout. Conversations without a user message (an agent started and left)
count for neither the picker nor the continue flag, so an OpenCode database
alone, or a Gemini chat holding only its `<session_context>`, no longer
continues anything. Goose keeps its may-continue rule: its database file is
enough on the host, and its wrapper asks goose in the guest.

The workdir is `config.json`'s `workdir` (the project's folder for a
sandbox the app created, else `/home/developer`). The
flag is added only with a conversation found: Claude Code, Goose, Cursor
and Oh My Claude exit when there is none to continue. Codex and Goose run
through `sh -c <script> sh <agent> …`; that is their agent, not a shell
(`commands::pty::wrapped_program`: only when `<agent>` is one of the
agents' programs — claude, codex, goose, cursor-agent, opencode, aider,
gemini, crush, omo, omx, omc; `bash -c … bash node` stays a shell pane),
so they resume and their pane waits for them (*Starting Codex*). A custom pane command (`sandbox.command`), a
shell, or a command that already resumes runs as it is. Crush in a
Folder-mode pane never continues: its store would be in your own folder,
not one this sandbox made. `PtyHandle.resumed` says the open continues;
`PtyHandle.resume_uncertain` that it only may (Goose, whose wrapper asks
goose): its step then reads "Continuing the last conversation if there is
one". `PtyHandle.resumed_by_id` says it opens a conversation chosen in the
picker: the step reads "Opening the chosen conversation".

A continued conversation the agent cannot open falls back once: when a
`resumed` session exits with an error within 10 s, before its agent was
ready, the terminal asks for a new conversation and reopens fresh, and a
notification says "<agent> exited (code N) while continuing the last
conversation" ("Started a new one."). That open does not continue, so it
never loops. Not for Goose (it only may continue), not on exit 130
(Ctrl-C), not once you typed into the session (the terminal's own
escape-sequence reports do not count), and never for a conversation chosen
in the picker: that one is shown as a warning, "<agent> exited (code N)
while opening the chosen conversation", with a **Start new conversation**
action. A continued agent that exits with an error otherwise is notified
with the same title and action (`nsb-terminal.ts`).

What continues: **Start**, **Restart**, a reconnect (`/reconnect`, after a
runtime restart or a dropped terminal), a pane restored after a relaunch and
**Recreate** / *Apply and recreate* (the sandbox folder and its `state/`
are kept) continue the last conversation. Crush keeps its conversations in
the project clone, so a Recreate, which tears the clone down, starts Crush
on a new one; Aider never continues one. **Delete** deletes the sandbox
folder and the conversations in its `state/`; those in the project's home
volume stay; Crush's, in the project
clone, go with the clone (a Folder-mode pane's folder is never touched).

Another conversation instead, once: the pane menu's **New conversation**
(a pane whose sandbox runs; `pane_new_conversation`, then the terminal
reopens on an empty screen), a conversation chosen in the pane's
**Conversations** (`pane_resume_session`), and the stopped view's Start
menu (**New conversation**: `pane_start` with `freshConversation`;
**Choose conversation**: `pane_start` with `sessionId`). They are offered
only where the core can continue a conversation: `Pane.resumable`
(`resume::can_continue`: the pane command is its agent's own with a
continue flag; not Aider, a shell, a custom command, or Crush in Folder
mode), read once per sandbox for the snapshot the WebView gets
(`Workspace::ui_snapshot`). The request (`resume::Conversation`: Continue,
Fresh or Resume(id)) is kept per pane (`PtyPanes`) and used up by the open
that reaches the agent (`commands::pty::with_request`); an open that fails
keeps it, so an automatic reconnect (a lost terminal, a runtime restart)
still opens what was asked for. A failed start and closing the pane's
terminal (`pty_close`) drop it. A chosen id is checked when the terminal
opens (`resume::resume_by_id`: it matches `^[A-Za-z0-9_.-]{1,128}$` and the
readers still list it, else the open fails with "That conversation is no
longer saved in this sandbox." and the request is dropped, never replaced
by another conversation); `pane_start` checks it before the sandbox
starts, unless the conversations are in the home volume. The next open continues the latest again. The old conversation
stays on disk, so the agent's own resume picker still lists it.

#### Conversations

The pane menu's **Conversations** (an agent pane that can resume one by
id, `resume::can_resume_by_id`) and the stopped view's **Choose
conversation** open a kit sheet (`nsb-conversations.ts`, sketch 1f):
*Conversations* with **New conversation** at the top right, the note
"Switching restarts the agent in this pane. Your current conversation stays
saved." ("Resume starts the sandbox on that conversation." for a stopped
pane), then one row per conversation from `pane_sessions` (`SessionList`:
`sessions` newest first, at most 200; `current`; `unsaved`; `supported`): its title
(one line, at most 80 characters; *Untitled* without one), a *Current* chip
on the one the pane's agent has open
([which one](#when-a-conversation-shows-in-sessions)), the
time ("3 min ago", "yesterday", "Dec 3") and the message count when the
store keeps one, and **Resume** at the row's right end (off on the current
one). It loads with skeleton rows and says "No saved conversations in this
sandbox yet." when there are none, or "Couldn't read the agent's saved
conversations. Try again." when its store could not be read (`SessionList.readable`
false), or `SessionList.why` where more is known. A conversation the agent has open and not saved yet is the first row
("New conversation", *Current*, "Saved after your first message", no
Resume), and while the sheet is open its list follows the agent, as the
panel's does. Resume closes the sheet and reopens the
terminal on that conversation (a stopped pane: starts its sandbox on it).
Titles are your own text: the app shows them and never logs them.

#### Sessions in the sandbox panel

The sandbox panel's second section, **Sessions** (`nsb-sandbox-sessions.ts`,
sketch 3f, 3h, 3k), lists the same conversations as the sheet
(`pane_sessions`), newest first, with **Refresh** on its header line: each
row's title (one line, the full title as its tooltip), a *Current* chip on
the one the pane's agent has open (none for a stopped pane), the time and
message count, and two icon buttons at the row's right end:

- **Attach** ("Switch <pane> to <title>") switches this pane to that
  conversation, the same path as the sheet's Resume
  (`pane_resume_session`, then the terminal reopens and the agent restarts
  on it; a stopped pane starts its sandbox on it). The current
  conversation stays saved. Off on the *Current* row.
- **Delete** ("Delete <title>") asks first (the kit danger dialog *Delete
  this conversation?*: "“<title>”. It is removed from <agent>'s saved
  conversations and can't be restored.", Cancel / Delete), then
  `pane_session_delete` removes it from the agent's own store and a
  notification says *Conversation deleted*; for Claude Code the body adds
  "Its sub-agent transcripts and to-dos are not removed.". Off on the
  *Current* row of a running pane (the tooltip says to switch first), and
  on a row *In use* (`SessionList.in_use`: its file changed since the
  pane's session opened, so the agent may be writing to it after a
  `/clear` or `/resume` inside it; tooltip "<agent> is writing to this
  conversation"; Attach stays); hidden when `SessionList.can_delete` is
  false.

`pane_session_delete` (`sessions::delete_session`) deletes only from a store
that keeps one file per conversation, and only the file(s) the readers'
own full listing returns for that id:

| agent | file deleted |
|---|---|
| claude, oh-my-claude | `state/.claude/projects/<cwd key>/<id>.jsonl` |
| codex, oh-my-codex | the rollout `state/.codex/sessions/**/rollout-*.jsonl` whose meta `payload.id` is the id (its `session_index.jsonl` name line stays) |
| gemini | the chat file(s) `state/.gemini/tmp/<slug>/chats/session-*.jsonl` (`.json`) whose `sessionId` is the id |

Every file must be a regular file whose canonical path is the same path
under the sandbox's canonical `state/` folder (inside it, no link on the
way); every file is checked before any is removed. Each remove then walks from
`state/` again without following a link (`fsio::remove_beneath`: `openat`
with `O_DIRECTORY | O_NOFOLLOW` per folder, `fstatat(AT_SYMLINK_NOFOLLOW)`
then `unlinkat` on the last folder), because the guest shares `state/` and
could swap a folder for a link between the check and the remove. On
Windows each folder and the file are checked with `symlink_metadata` and
the file is removed by path: a folder swapped for a junction in between
would still be followed (the guest's file share can't create one). A
conversation in the home volume is deleted by the sandbox itself, only a file that it listed. The
delete looks for every file of the id, past the listing's caps (a Codex id
with more than one rollout). The conversation a running pane has open
(`Connected` or loading; `SessionList.current`) is refused (`Conflict`), and
so is any conversation whose file changed since that pane's session opened
(`PtyPanes::open_session`, its `opened_ms`; the newest file while no session
is open, e.g. the sandbox starts), and the one the pane is about to open (a
conversation chosen for a stopped pane, while its sandbox boots) or was
opened on, also after a `/clear` inside the agent.
"Running" means the app's own pane: a TUI or CLI attached to the same
sandbox is not seen by this check.
OpenCode, Crush and Goose (SQLite stores), Cursor (a database per chat) and
Oh My OpenAgent are never written: `can_delete` is false and the button is
hidden. Claude Code's other per-conversation data (a `<id>/` folder of
sub-agent transcripts beside the file, `todos/`) is left as it is. The answer
is the pane's list again.

The newest 10 show, then **Show all** / **Show fewer**. Empty with no agent
running: "No saved conversations yet."; an agent pane that can't open a saved conversation:
"This agent can't open a saved conversation."; a store or read that failed:
"Couldn't read the conversations." (or `SessionList.why`) with **Try again**.

##### When a conversation shows in Sessions

Agents save a conversation only after its first message, so a new one has no
file yet: the app shows it as a row of its own. Times are from the agent's
write to the list, with the Workspace in view.

| Situation | What the list shows | *Current* | Updates |
|---|---|---|---|
| Sandbox starting | the saved conversations, or the loading skeleton with none (the newest, and one you chose to open, are *In use* until the agent opens; the newest not for OpenCode, Crush and Goose) | none | when the pane's status changes |
| Agent open, nothing sent | first row *New conversation*, "Saved after your first message", no Attach or Delete, not in the count; then the saved ones | that row | at once |
| Agent open, continued its last conversation, nothing sent | the saved conversations | the newest | at once |
| First message sent | the saved conversation replaces the *New conversation* row | it | about 0.5 s; up to 3 s for the first conversation of a sandbox (its folder appears then) |
| Later messages | its time, title and count move on | it | 0.5 s after the agent goes quiet; while it writes, every 2 s (files) or 5 s (OpenCode, Crush, Goose, Cursor: a read copies the database) |
| *New conversation* (pane menu, sheet) | *New conversation* row first, the one you left stays | that row | at once |
| `/clear` or `/resume` in the agent | no change until the agent writes to the other conversation (usually your next message) | the one left, then the one written | as a message |
| Switched from the panel or the sheet | the same list | the chosen one | at once |
| Agent restarted (Restart, Reconnect, Recreate) | the same list | the one it continues, else the *New conversation* row | when its terminal opens again |
| Sandbox stopped, agent exited | the saved conversations, or "No saved conversations yet."; with the conversations in the home volume, that the sandbox has to run | none | at once |
| Agent that can't list (Aider, Crush in a folder pane) | "This agent can't open a saved conversation." (a shell or headless pane has no section) | none | |

Which conversation is open is decided in Rust
(`commands::pty::open_conversation`) for a pane with an open session:

1. the one written last since the session opened (a file's modification
   time, a database row's update time), so it follows the agent;
2. else the one the pane resumed by id, if it is listed;
3. else, when the pane continued the latest one, the newest listed;
4. else none: `SessionList.unsaved`, the *New conversation* row.

The open time is taken right before the agent is started, so a file it
creates at once counts. A conversation created before the open (a file's
creation time, a row's `time_created` / `created_at`), or of an unknown age,
that is written within 2 s of the open (`HANDOVER_MS`) does not: the pane's
previous agent may still be saving it as it ends. Two overlapping opens of
one pane each have their own record (`OpenSession::token`): one that fails
late never removes the other's. The time is this computer's clock;
a database row's is the sandbox's, so a sandbox clock that runs behind marks
its new conversation late (the next message corrects it once past the open).
Another program writing in the same sandbox (a second pane, the TUI or CLI)
moves *Current* too: the store doesn't say who wrote. Codex and Oh My
OpenAgent sessions with only their first line count as not saved yet.

**Live updates** (`sessions_watch.rs`, its own `notify` watcher, as Changed
files): each agent pane's store folders are watched, only for the files its
reader uses (the [table above](#conversation-resume); never
`-shm`, caches, logs, sub-agent transcripts), also when a folder appears
later (checked every 2 s) and never through a link: a store folder behind
one is not watched, and links inside it are not followed (the guest writes
these folders; on Linux a followed link would walk the host's files). A
folder that can't be watched is tried again after 4 s, then up to 2 min
apart. The watch of Codex's, Gemini's and Cursor's folders covers every
real subfolder: `notify` has no depth limit. The Outputs and Changes watcher
(`files_watch.rs`) doesn't follow links either; a project opened through a
link works (its folder is resolved first). A change sends `app://pane-sessions` with the pane id, after
400 ms of quiet and at most every 2 s (files) or 5 s (databases) per pane,
always once more after the last write; opening a pane's session sends it at
once. The panel and an open sheet (`sessions-reader.ts`) then read
`pane_sessions`: one read at a time, one more when an event came meanwhile,
none while the view is hidden (it catches up when it shows). A read nobody
asked for that fails keeps the last good list and is tried again after 1 s;
the error shows at the third in a row, or at once on Refresh. The rows, Show
all, an open Delete dialog and the focused button stay. The list is also
read on **Refresh**, when the pane starts or stops, and when the pane
switches conversation (the window event `nsb-pane-conversation-changed`).

No write to a home volume reaches the host. A second thread asks each running sandbox that has its conversations there every
5 s for the names, sizes and times of its store's files, and sends the same event when they differ. So its list follows
after up to 5 s. A conversation there has no known creation time.

**What a read costs** (`sessions::ListCache`, one per pane, shared by the
panel and the sheet, dropped with the pane): only files whose inode, size,
modification or (macOS, Linux) change time differs are read again (at most 8 MiB of each); a database
is copied again only when it or its `-wal` changed (Cursor: only the chat
that changed). One listing looks at the newest 400 files, lists at most 200
conversations and reads at most 512 MiB (`LIST_BUDGET`), newest first: a
larger store shows its newest conversations first (`SessionList.partial`)
and the app reads on every 250 ms until none is left out; when nothing can be told within the budget it says "Couldn't
read the conversations.", never that there are none. A delete never uses the
cache to decide: it lists from disk.

The steps of that open: a create, Start, Retry or Recreate lists its
start-up list with times. `pty_open` itself first sets the pane back to
*Attaching terminal* and `Workspace::set_status` drops `Pane.startup` for
any status but `Error` (`reset_for_open`); the WebView keeps the list it
had (its attach step running) through that attach — over any number of
snapshots while it attaches — and lists it done under *Starting <agent>*. The core is unchanged (keeping `startup` across
the attach in Rust would change `set_status` for every caller). Any other
open (Restart's reattach, a reconnect, a restored pane) lists its loading
steps by label, e.g. *Restarting* · *Attaching terminal*. The Playwright
stub's `pty_open` does the same reset.

The agent is ready, and the terminal shows, when:

1. its output enters the alternate screen (`\e[?1049h`, `1047h` or `47h`,
   read whole across chunks), or xterm's `buffer.active.type` is
   `alternate` once this session printed something — the usual sign that a
   full-screen UI is up;
2. else, after meaningful output — at least 3 different visible lines (a
   leading spinner frame or bullet ignored, so a redrawn spinner stays one
   line), or a last line that ends like a prompt (`>` `$` `#` `%` `:` `?`,
   an angle quote, or a yes / no choice such as `(y/N)` / `[Y/n]`) —
   nothing visible for 1.5 s; or after any visible line that is not
   progress, nothing visible for 3 s (an agent that waits for input after
   a line or two). A progress line — ending in `...`, `…`, a percentage
   (`45%`, never a `%` prompt) or a spinner frame (braille, `|` `/` `-`
   `\`) — keeps it waiting however quiet (Codex's static "Starting
   background server..."), until the alternate screen, a prompt, more
   lines and 1.5 s of quiet, or the cap;
3. else after 90 s, with the terminal as it is.

Lines and escapes split across output chunks are read whole (an
unfinished line is kept up to 4 KiB, cut at an escape). A spinner that
keeps redrawing never counts as quiet. The quiet rules can still reveal
an agent mid-start: three lines of banner and then 1.5 s of silence, or
one line that is not progress and then 3 s of silence, show the terminal
(the session is attached, so the rest of the start draws there).

An agent ready within 300 ms never shows the step (no flash): until then
the view shows the finished steps only. The session is attached all
along: output is drawn under the view, keystrokes pass through to the
agent (they are not buffered: the terminal keeps focus if it had it),
and resizes are sent. An exit or a failed open while waiting shows the
terminal (its exit line). Headless panes are unchanged (their log view).
Tests: `tests/agent-ready.test.ts`, `tests/nsb-terminal.test.ts` (create
with the attach reset, Start, Restart, Recreate, reconnect, restore, Show
terminal, no flash, a login shell and its reconnect, a click, an exit),
Playwright `e2e/agent-ready.spec.ts` (stub `window.__NSB_SLOW_AGENT__`: a
spinner, then the alternate screen; `__NSB_STATIC_BANNER__`: a static
banner that keeps the view past 3 s; `__NSB_SLOW_OPEN_ANSWER__`: Connected
long before the open answers, no frame shows a bare terminal; create,
Restart, Start). The stub's `pty_open` reports Connected before it answers,
as the core does.

The steps come from the host's `CreateProgress` (`nanosb_host::agent`): the
create path's own steps, and while booting, the supervisor's boot phase, which
the host polls from the sandbox's `state.json` (`boot`, see
`docs/runtime-capability-contract.md` §3.1); Checking resources is the time
from the spawn until the supervisor records its first phase. The list is
`Pane.startup` (`desktop/src-tauri/src/startup.rs`), sent in every workspace
snapshot.

**Show log** (a text button under the list) expands the last 40 lines of the
sandbox's boot log, `<sandbox dir>/logs/supervisor.log` (`pane_boot_log`: the
pane's sandbox and the path are resolved in Rust, colour codes removed;
refreshed about once a second while the pane starts); **Hide log** collapses
it. A start never waits on a sandbox that has stopped: the host's waits
(`nanosb_host::deploy` `wait_for_running*`, `wait_for_exec_channel*`) end as
soon as this run's `state.json` is terminal or a `starting` state's
supervisor process is gone, and the supervisor fails the start the moment
its VM exits during boot (`state.json` `failure`: the phase and the VM's
last log lines, see `docs/runtime-capability-contract.md` §3.1) — a VM that
cannot load `libkrunfw` fails Guest boot in about two seconds, not after 30 s
plus a spinning "Starting agent". If the create fails, the failing step turns red with its time, the error
shows under the list in plain words (the raw text in its tooltip) and the log
opens. One notification says so — "Could not start claude-4ed436ca" with the
cause — and stays until dismissed. A missing runtime file is named with its
folder ("The runtime files are incomplete: exec-agent is missing from
<NANOSB_HOME>/guest-bin."; likewise a missing `libkrunfw` or `gvproxy`, and
libkrun's own "Couldn't find or load libkrunfw…" / "krun_start_enter failed
with code -2"), with **Repair installation** when the app has a bundled
runtime, else **Open runtime settings**. A supervisor that could not be spawned because the runtime program is gone
reads "The runtime program is missing (<path>). Repair the installation or
restart the app." (the host's "Failed to spawn supervisor: No such file or
directory" stays in the details). Any failed create — before or after its
supervisor came up — is a failed create (`Error` with its steps, never
`Stopped`): after the spawn the host already stopped the supervisor and
tore the project clone down (`agent::abort`), so a Start (a restart from
`deploy.json` with the clone mount) could not work.
A failed create's sandbox was never created, so nothing dials it afterwards: the pane opens no terminal or log follow (its menu has
no Reconnect; `pty_open` refuses it with "… was not created, so it has no
terminal"), the panel's meters subscribe to nothing and the panel reads
neither changed files nor snapshots. The pane's state view heads it
**Could not start** and offers **Retry** (always, the primary action;
`pane_retry`, `commands/agents.rs` `retry_create`; a [home in use](#the-projects-home) is asked about instead), **Show log** and
**Close pane** (the Kill confirm). Retry removes what the failed create
left — its own stopped sandbox folder, only when it got as far as its
supervisor (nothing to save: its clone is already torn down and its work
fetched back; a folder of that name from before is never touched) — and
creates again in the same pane from the request the pane was created
from (kept in memory until the create succeeds), under the same sandbox
name and branch: a git project resumes `refs/nanosb/<branch>` when the
failed create saved any, as a recreate does; a folder is simply used
again. After a relaunch the request is no longer known and Retry says to
create it again from New sandbox. Its
log, empty, says "The sandbox didn't start, so there is no boot log.". The
state view is centred in the pane. With steps listed, the heading (the state
word — *Could not start*, *Failed* in the error colour, or *Stopped* — not a
step, so no step icon), the steps with their icons, the reason and the
actions share one column as wide as its content (at most 560 px; a running
step's changing detail never widens it), the steps left-aligned in it. With
no steps (a stopped sandbox, a start that failed before any step) the
heading, the reason and the actions are centred on the line. Text wraps
inside the column; the log scrolls in its own centred box below (at most
560 px), without moving the rest. A VM
failure reads "The VM could not start: libkrunfw.5.dylib could not be
loaded." (or "The VM stopped before the sandbox was ready.").

### A pane whose sandbox is not running

A pane whose sandbox has stopped, failed or is gone is `Stopped { code,
failed, reason, startable }` (`desktop/src-tauri/src/stopped.rs`): when a restore finds
the sandbox stopped, when opening its terminal finds it not running (instead
of a terminal error line), and when a session's stream ends and the sandbox
stops within 5 s. The reason comes from `state.json` (the supervisor's
recorded start failure) or, for a sandbox an older supervisor stopped with a
non-zero exit and no recorded failure, the VM's last two lines in its
`supervisor.log`. When the supervisor went without a word, the reason is "It
ended without a word: the computer restarted, or its process was killed.",
with no exit code (the runtime's 255 means "not known") and no log lines; that
is a plain stop, a failure only while the sandbox was starting. The pane shows the same centred view as a failed start: a
headline (**Failed** with a red x, or **Stopped**), the reason in plain words
(raw text in its tooltip) or "The sandbox is not running.", and **Start**,
for an agent pane that can continue one, a menu beside Start with
**Continue last conversation**, **New conversation** and **Choose
conversation** (see [Conversation resume](#conversation-resume) and
[Conversations](#conversations)), **Recreate** (when the *Apply and recreate* rules allow it; asks first),
**Show log** and **Close pane**. **Start** is offered only when the sandbox
can be started again (`startable`, `stopped::startable`): it once ran (its
supervisor wrote `deploy.json`) and every mount in it still exists
(`nanosb_host::agent::check_restart_mounts`, which also makes the restart
itself refuse a torn-down clone: "This sandbox's project clone was removed;
recreate the sandbox."); otherwise Recreate is the primary action and
`pane_start` refuses. Its menu has **Start** (when offered) instead of
**Reconnect**; `/reconnect` on it says the sandbox is not running, with a
Start action when Start is offered. Reconnect stays for a running sandbox whose terminal dropped.
When the sandbox runs again (Start, Restart, Recreate) the pane's terminal
is cleared before the new session opens, so the new agent starts on an empty
screen (a full reset, queued after any output still being drawn; sign-in
links seen in the earlier run are offered again); a plain Reconnect keeps the
scrollback but first leaves the old agent's modes (the alternate screen when
it is active, mouse and focus reporting, then a soft reset: cursor, colours,
cursor keys, paste mode) and prints "[reconnecting…]".
A restored pane on a stopped sandbox never opens its terminal, so nothing
reconnects in a loop.

**Stopping.** A stop the app asks for — Stop (the sandbox panel's menu, the
Sandboxes page, `/stop`), Kill (`/kill`, the pane's Kill), Remove and
*Apply and recreate* — first sets the sandbox's panes with a live session
(Live, or attaching their terminal) to `Stopping` (`stopped::requested_stop`;
a pane still being created or waiting for the runtime is left alone, and one
whose session already ended — Exited, Disconnected, a dropped terminal —
keeps its status and changes only once the stop was sent and the sandbox
stopped): the chip says **Stopping** (no error colour), and over the
terminal the pane shows the start-up's centred view (never a black body):
**Stopping <agent>** with the stop's steps (see *Stop and restart steps*)
and Show log. Once the request was sent (or failed but the sandbox stopped
anyway) it is recorded in the sandbox's folder (`desktop-stop-requested`,
the `started_at` of the run it stopped), so after a relaunch the restored
pane still reads that run's exit as a plain stop; a refused stop of a
sandbox that keeps running is not recorded. The session's stream then ends while the
supervisor still tears the VM down (its network and disk take a few
seconds); a pane that is `Stopping` is never set to `Error` or `Exited` by
that end (`pty::session_end`), and its terminal's last line is a plain
"[sandbox stopped]". Once the sandbox has stopped (waited for up to 30 s, 50 s on
Windows: a normal stop's longest time and a margin, `REQUESTED_STOP_GRACE`) the pane is `Stopped` — **Stopped**, or **Failed**
only when `state.json` records a start failure: the exit a requested stop
causes (137 / 143 when it ends in a kill, an `error` state) is not a failure
and quotes no VM lines (`stopped::status` with `requested`; an unrequested
exit keeps the rule above); a sandbox still stopping after that says so.
A stop request that fails gives the panes their status back (Live for
one whose terminal finished attaching meanwhile; or `Stopped`, when the
sandbox did stop) and the error is reported as before — except a pane whose session already ended (the VM began
to exit) or whose sandbox another stop is still stopping: it stays
**Stopping** and is settled once the sandbox has stopped. A stream end
handled after the stop settled the pane (`Stopped`, or the "still
stopping" status) changes nothing; any other `Error` pane whose session ends
is handled as below. Any other stream end without an exit status (the
sandbox stopped from the TUI or CLI, or crashed) waits up to 5 s
(`STOP_GRACE`) for the sandbox before it sets the pane's status (the
terminal shows its "[process disconnected]" line at once): a sandbox that
stopped shows **Stopped** directly, and only one still running after that
is a dropped terminal (**Failed** / **Disconnected**, with Reconnect).

**Restarting.** Restart (`/restart`, the sandbox panel's menu, the
Sandboxes page) sets the sandbox's panes that show a session, or its end,
to `Loading { step: "Restarting" }` (`desktop/src-tauri/src/restart.rs`): the
chip says **Restarting**, never Failed, and the session's end the reboot
causes is not reported (`pty::session_end`). Once a new run is running
(its `state.json` `started_at` changed and its supervisor answers; waited
for up to 120 s, `RESTART_WAIT`) the panes go to *Attaching terminal* and
the WebView reopens their terminal by itself, as after a recreate (a pane
that was still attaching too). The restart call waits up to `RESTART_WAIT`
for its reply (the reply comes after the reboot and the guest wait, longer
than a call's 30 s). A stopped or failed sandbox after the request ends the
restart whatever run its state names, and the pane shows `Stopped` (or its
start failure); no new run in time shows it stopped or says it did not come
back. A failed request gives the panes their status back only when it was
truly refused (the old run, same `started_at`, still runs); one that failed
after it began (a failed boot, a reply that timed out, a stop meanwhile) is
watched like a sent one, never shown Live over a dead terminal. A Stop or
Kill during the restart takes its panes over (Stopping, then Stopped as a
requested stop); the app offers one only once the restart takes longer than
30 s (*Sandbox states*). While a pane restarts or stops it offers no Reconnect and
the open of its terminal does not change it.

**Stop and restart steps** (`Pane.stopping`, `desktop/src-tauri/src/stopping.rs`;
the same `StartupProgress` shape as a start-up, sent only while the pane is
`Stopping` or `Restarting`). The steps come from what the app reads, never
a timer: a poll every 150 ms (`commands::sandboxes::watch_stop_steps` /
`watch_restart_steps`, up to 150 s) while the panes stop or restart reads
the sandbox's `state.json`, whether its VM process (`state.json` `pid`) is
alive and whether its supervisor still answers — a non-blocking connect to
its control socket (`stopping::supervisor_answers`; a busy socket counts as
answering, never a stall), else a live supervisor pid in a starting or
running `state.json`. A stop: **Stopping the VM** (the VM process is alive,
or a run is still booting: a stop during a restart) · **Cleaning up** (the
VM is gone, the supervisor still tears down the network and the disk) ·
**Saving project work** (the supervisor is gone and the request still runs,
only when it saves a git clone: `/kill` or the pane's Kill, Delete, and
Recreate / Apply and recreate of a sandbox whose pane has a clone — or, for
Remove, whose saved config names one; never a plain Stop, a Kill from the
Sandboxes page, a folder-mode pane or one with no project). What the agent
itself does as it stops is not visible to the app, so it has no step. A
restart: the old run's Stopping the VM and Cleaning up (none when the
sandbox was not running: its list starts at the boot), the new run's boot
phases (`state.json` `boot`: Checking resources, Image, …), then
**Attaching terminal** (only once the old run is known to be gone); the
WebView keeps the list (attach running) and the heading **Restarting
<agent>** through the attach and the agent's start (*Agent ready*) until
the terminal shows. Steps never move back. One watcher owns a sandbox's
stop steps and one its restart steps (`Workspace::claim_steps`: a newer
stop's watcher takes over, the older one's writes are refused); a stop
watcher writes only `Stopping` panes and a restart watcher only
`Restarting` ones, so a Stop during a restart shows the stop's steps, and
if that Stop is refused the pane is `Restarting` again with the restart's
own steps (kept aside meanwhile), which its watcher moves on. Each step has
its time; Show log opens the supervisor log below the list, as for a failed
start. The heading names the agent by its product name once its terminal
said it (`PtyHandle.agent`), else as the pane's header does; it goes when
the pane is Live again (a refused stop or restart) or its agent is ready.
Tests: `stopping.rs` (Rust: steps, never back, the refused stop, the
owners, the socket probe), `tests/nsb-terminal.test.ts`,
`tests/nsb-pane-startup.test.ts`, Playwright `e2e/pane-stop.spec.ts` (Stop,
Restart, Kill of a clone with Saving project work and of a folder pane
without it, with a frame sampler: never a blank pane; stub
`__NSB_SLOW_STOP__`, `__NSB_FOLDER_PANE__`).

**Start** (`pane_start`, `desktop/src-tauri/src/commands/start.rs`) starts
the sandbox again through the existing restart path (the helper starts a
stopped sandbox from its `deploy.json`; `Restart` with its mount check). The
pane shows the start's steps as they run — Checking resources · Image · Root
filesystem · Network · Starting microVM · Guest boot · Starting agent
(interactive) · Attaching terminal — read from the new supervisor's
`state.json` boot phases (the old state is ignored until the new supervisor
writes its own), then its terminal opens. A start that fails marks its step,
keeps the pane `Stopped` (failed, the reason) with Start still offered, and
sends one "Could not start <sandbox>" notification.

**Open terminal on a starting sandbox** (the Sandboxes row's chevron or the
drawer's Open terminal while the sandbox starts, `pane_attach`): the pane
can't open a terminal yet, so it follows the start already under way
(`start::follow`, `Workspace::begin_follow_start`; `state.json` says
`starting` and its supervisor answers). A new pane, or one that showed the
sandbox stopped, exited or dropped, shows the same steps as a Start, read
from the boot phases, and its terminal opens once the sandbox runs; a start
that fails leaves it `Stopped` with its reason (no notification: the page
already reports the action it ran). A pane already restarting, stopping or
live is only focused.

The header chip always has short state words — **Starting**, **Live**,
**Exited 3**, **Disconnected**, **Failed**, **Stopping**, **Stopped** — and never shrinks;
the detail is in the body and the chip's tooltip, never a cut-off message.

### Sandbox states

Every control of a sandbox — the table row, the drawer's header, the
Workspace's pane (chip, menu) and sandbox panel, the ⌘K palette's lifecycle
commands, bulk delete, the running counts — is drawn from one state, decided
in the Rust core and sent in the row (`SandboxRow.state`, `overdue`). No view
keeps a guess of its own beyond the moment between a click and the core's
answer, when the pressed button shows its spinner and the others are off.

| State | Table row | Drawer header |
|---|---|---|
| Starting | Open terminal, Kill | Open terminal, Stop |
| Running | Open terminal, Pause, Kill | Open terminal, Restart, Stop |
| Pausing | Open terminal, Pause (spinner), Kill: all off | Open terminal, Restart, Stop: all off |
| Paused | Resume, Kill | Resume, Stop |
| Resuming | Resume (spinner), Kill: all off | Resume (spinner), Stop: all off |
| Snapshotting (a Snapshot or Fork, also one from elsewhere) | Open terminal, Kill; Pause: off (Open terminal too while its VM is on hold) | Open terminal (off while on hold), Restart, Stop |
| Stopping (after Stop, Kill, Delete or Recreate) | "Stopping" with the spinner, no buttons | Open terminal, Restart, Stop (spinner): all off |
| Restarting (after Restart, or a Recreate's create) | "Restarting" with the spinner, no buttons | Open terminal, Restart (spinner), Stop: all off |
| Stopping or Restarting for over 30 s (50 s on Windows) | Kill | the same, and Kill; the status line adds "taking longer than usual" |
| Stopping or Restarting while a save of its work moves on (Windows) | "Saving its work · 12 MB" as the cell's tooltip, no buttons | the status line adds "Saving its work · 12 MB"; no Kill |
| Removing (stopped; its work is saved, then it goes) | "Removing" with the spinner, no buttons | Start: off |
| Stopped, Failed | Restart, Remove | Start (and Show log when failed) |

••• is off with the header's buttons. A button that is off because of the
state says why in its tooltip ("web is stopping", "web is paused. Resume it
first"); `desktop/src/sandboxes.ts` `blocked()` is the one rule the pane's
and panel's menus, the palette and the Files tab share. The palette's
`/resume` is also taken on a Running row: a pause from the CLI since the
last list, or one an older runtime does not report, still reads Running.

**How the state is decided** (`desktop/src-tauri/src/activity.rs`, owned by
`Watchers`). The runtime acknowledges a stop or kill at once, while the
sandbox still runs, and its `list` says `running` until it has stopped. So
`with_activity` (`desktop/src-tauri/src/acting.rs`) records every action before it is
sent, wherever it was asked for (the row, the drawer, a pane's Kill, the
palette's `/stop` and `/kill`, bulk delete, Recreate, `/destroy`), and the
row goes out at once, without waiting for a list:

- A stop's row reads `stopping` until a list **begun after** the stop was
  taken says stopped, failed or gone, however long that takes. Past 30 s, 50 s
  on Windows (`OVERDUE`, the panes' `REQUESTED_STOP_GRACE`: a normal stop's
  longest time and a margin) it stays `stopping` with
  `overdue` set, and Kill is offered again. Not while a save of its work moves
  on (Windows, `save-progress.json`): then the row carries `saving_bytes`, says
  "Saving its work · N MB" (no size below 1 MB, as while only git works), and the pane's Stopping the VM step says so too;
  only once the save stalls (20 s without progress) or after 2 h is it late.
  What the end of a stop has to say (`state.json` `notices` that the run did not
  have before) comes as a notification.
- A refused or failed request is forgotten at once: the row shows the real
  state again and the error is a notification. A Remove whose stop was taken
  but timed out stays `stopping` (overdue), because it is.
- A Remove that succeeded takes its row away when it returns; a list begun
  before that does not bring it back.
- Lists are answered in any order: one asked for before the newest one taken
  is ignored, in the core (`Watchers::begin_list`) and in the window
  (`RowFeed`).
- A stop is recorded in the sandbox (`desktop-stop-requested`) as soon as the
  sandbox took it (`StopTaken`), before its work is saved.
- A Kill (*Close pane*) of a sandbox that has already stopped shows nothing,
  unless its work is being saved: then `stopping`, so nothing starts it.
- Quit and opened again during a stop, the app goes on showing it: the first
  list looks for `desktop-stop-requested` (`stopped::asked_to_stop`); when it
  names the listed run, the stop is taken up, as old as the file
  (`Activities::seed`).
- A Pause or Resume whose supervisor does not answer within 5 s
  (`PAUSE_OVERDUE`) offers Kill too.
- The record names the run it acts on (`started_at`), so a sandbox started
  again under the same name (TUI, CLI) never inherits it. A sandbox stopped
  outside the app, or that crashed or exited, just changes state as the list
  says.
- An action the state does not allow is refused in the core too
  (`Watchers::begin`: "web is stopping. Try again in a moment.", "web is
  already paused."): a typed palette command meets the same rules as a
  button. Both sides are checked against one table,
  `desktop/tests/control-cases.json`. A Start the user kills before it
  ran is not reported as a failure.
- While an action is under way the list is read every 300 ms
  (`BUSY_INTERVAL`), and at once when a request returns. With the runtime
  down nothing is listed, but what is under way still turns overdue.
- `sandboxes_list`'s answer and the `app://sandboxes` patches may overtake
  each other on their way to the WebView: both carry a revision, and
  `RowFeed` (`sandboxes.ts`) ignores what is older than it has.
- A pane's own status can be a moment behind its row (or ahead of it): while
  either says stopping or being removed, the pane offers no Reconnect, New
  conversation, Start, Recreate or Close pane. A stopped pane whose row says
  Starting or Restarting offers none of these either (only Close pane, while
  it starts). Restart now and Recreate in
  the Skills, MCP servers and Env panels are off meanwhile too.

**Snapshotting.** The app records its own snapshot (`Activity::Snapshot`) until
it returned, which can take minutes (the client waits up to 30); one from
elsewhere shows from `SandboxInfo.snapshotting`. Pause, Resume and another
snapshot are refused with that reason; Stop, Kill, Restart and Remove go
ahead, their confirms say that the snapshot is discarded, and the runtime
discards it. The sandbox runs meanwhile and its pane only has the
*Snapshotting* chip. Where the host can't clone files its VM is suspended for
the copy (`SandboxInfo.held`, row state `held`, shown as *snapshotting* too):
only then the pane says *Taking a snapshot* over its terminal, which takes no
input until the copy is done, and what the guest answers is refused.

**Files that end with the run.** nanosb v0.3.0 has the disk of a sandbox only
while it runs. For one that it started and that still runs, the row carries
`SandboxRow.ends_with_run`: the text of `nanosb_host::agent::ends_with_run`, the
same as the CLI's and the TUI's, with the `cp` command that copies the files
(looked for once in each run, `watchers.rs` `with_ends`). Every confirm that ends
the run has it as a note with *Copy command* (`nsb-ends-note`, `Confirm.ends`,
sketch 2c⁗⁗): Stop, Kill, Delete, Recreate, Apply and recreate, and the bulk
delete, one note for each such sandbox. Stop asks only for such a sandbox (the
Workspace's Stop always asks). Restart asks too: it goes on in the same run and
keeps the files, but they are lost if it can't start again, and the confirm says
just that; so do *Restart now* and *Delete and restart*. The palette's `/stop` and
`/restart` answer `CommandOutcome::EndsWithRun` instead of running, and the
Workspace asks. Any sandbox this version started has a disk of its own, and no
note.

**Paused.** `pause` suspends the VM process; the protocol reports it as the
additive `SandboxInfo.paused` (the state stays `running`,
`docs/protocol/protocol.md`). A helper that does not send the field shows a
paused sandbox as running, as before; the row waits 3 s (`CONFIRM`) for it,
then shows what the runtime says. A suspended guest answers nothing, so what
needs it is off until Resume, and refused in the core before it is sent
(`refuse_paused`): opening a terminal, the Files tab and uploads, Snapshot
and Fork (the guest could not write out what it holds in memory first).
A pane of a paused sandbox reads **Paused** over its terminal, takes no keys
(they would all run at once on the resume) and offers **Resume**; its live
session goes on where it was, and one that could not open meanwhile opens
then. `/discard` resets the clone from the host. Logs, Env, Skills and MCP
(including Apply: host files), Stop, Kill, Delete, Recreate and Restart work
on a paused sandbox: the runtime resumes it to stop it.

**Counts and lists.** "N running" (page head, menu) counts
running and pausing ones. The Running filter keeps every sandbox whose VM is
up, so one being killed does not vanish from it. Prune stopped and bulk
delete leave out a sandbox that is being stopped, restarted or removed (its
checkbox is off).

**Focus.** When the focused row button goes away or off, its row takes the
focus (Open terminal, Pause, Kill are then one Tab away); in the drawer, the
×. The same after a confirm whose opener is gone; after a Remove, the row now
in its place.

Tests: `activity_tests.rs`, `acting_tests.rs` (an action is recorded and
published before its request runs), `watchers.rs` (Rust),
`desktop/tests/sandbox-states.test.ts` (the table, for the row and the
header), `desktop/e2e/sandbox-states.spec.ts` (Chromium and WebKit; its stub
acknowledges first and stops later), and a real VM in
`desktop/src-tauri/tests/e2e_vm.rs` `a_rows_state_follows_the_sandbox`.

### Artifacts

Files the user keeps for sandboxes: a style guide, test data, a logo. Nothing
leaves this computer. (`artifact_store.rs`, `sandbox_artifacts.rs`; the UI in
`nsb-artifacts`, `nsb-artifact-dialog` and `nsb-sandbox-artifacts`.)

- **Library** (the Artifacts page): `settings.json` `artifacts.entries` and the
  content in `$NANOSB_HOME/desktop/artifacts/<id>/content`, at most 100 MB a
  file. A name is unique. **Given to** is *All sandboxes*, *Chosen projects* or
  *Only when picked*: new sandboxes start with the files given to them.
- **In a sandbox** the files are in the agent user's uploads folder (the one of
  the TUI's `/upload`). `$NANOSB_HOME/desktop/sandbox-artifacts/<sandbox>.json`
  keeps what was put there, so the panel can say *newer in the library*,
  *changed here* or *no longer in the sandbox*. A name that is taken gets a
  number; a copy the agent changed is replaced only after a confirm. Changing or
  deleting a library file never touches a sandbox.
- **Panel section**: *Choose* takes files of the library, *Upload* files only for
  this sandbox. A file can be opened, typed into the prompt as its path, updated,
  kept in the library or removed. An output has *Keep in library* too.
- **Dropping files** on a pane puts them into its sandbox and types their paths
  at the prompt, quoted where a shell needs it and without Enter. Dropped on the
  Artifacts page they go to the library.
- **New sandbox** has an Artifacts group: the library with the files the sandbox
  starts with ticked, and files only for it. A file that can't be used keeps
  Create off until it is left out.

Files are put in once the sandbox runs, and need the runtime's
`fs_write_relay`. A headless agent starts at once, so it may begin before its
files are there (the sheet says so). An imported `sandbox.yml` does not get the
library's files.

### Sandboxes drawer

A row click opens the Sandboxes page's detail drawer (`nsb-sandbox-drawer`,
sketch 2c–2c‴) over the right side of the page; × , Esc or a click
beside it closes it. Everything it can do is in its header;
there is no action bar.

The table keeps the sketch's column widths (2, and 2c with the drawer open:
`COLUMN_WIDTHS`, `COLUMN_WIDTHS_DRAWER` in `nsb-sandboxes.ts`) until a name
is longer than its column: Linux draws text a little wider than macOS, and
a generated name has 8 hex digits. Then Name widens to the longest shown
name as drawn (measured after each render), and the room comes from Agent /
image only, which cuts its value with "…", never below 72 px (`fitName`).

- **Header, line 1:** the status dot and the name (one line; a long name is
  cut with "…" and its full name is the tooltip; the buttons never shrink or
  move), then at the right end the state's actions, **•••** and **×**
  (Close details, Esc). The actions follow the live state:
  - Running: **Open terminal** (sends the sandbox to the Workspace), then
    the Restart and Stop icon buttons.
  - Stopped: **Start** (the restart action, as the row's).
  - Error: **Start** and **Show log** (opens the Logs tab at the end).
  - Starting: **Open terminal** (its pane shows the boot and attaches once
    the sandbox runs, see *Open terminal on a starting sandbox*), and
    **Stop** (the row's Kill path for a starting sandbox, behind its
    confirm); the status line says Starting.
  - Paused: **Resume** and the Stop icon button.
  - While the app acts on it (pausing, resuming, stopping, restarting,
    removing) the buttons stay in place, all off, the one under way with the
    kit spinner and its in-flight name ("Stopping claude-a3f9c1"): see
    *Sandbox states*. A failure is a notification.
  - Kill is in the drawer only once a stop or restart takes too long, in the
    place of Restart and Stop;
    otherwise the table row and the ⌘K palette have it.
- **Header, line 2:** only the status line: "Running · up 14 min" (tooltip
  "Started today 12:01"), "Stopped · exit 0 · 2 h ago", "Failed · exit 1 ·
  3 min ago" (Failed in red), "Starting · Starting microVM · 12 s" (the boot
  phase from `state.json` `boot`, `sandbox_boot_phase`, read every second
  while it starts), "Paused" (`state.json` has no paused time); the exact time is
  the tooltip. Once the last run is read, **Failed** is what its card says too
  (a stop the app asked for is no failure, whatever the list's state is). An
  exit code 255 means "not known": neither this line nor the table's State
  cell shows it ("stopped", "error"). No agent · project subtitle: the agent is in the table, the
  project in the details.
- **••• menu** (⌘., or Ctrl+Shift+. on Linux, from anywhere in the drawer;
  Esc closes the menu first, the drawer on a second Esc): Snapshot, Fork
  (both with the `snapshots` capability), Recreate (only for a sandbox the
  app created: its saved request, after the danger confirm; project work is
  saved to its branch first; ••• spins while it runs), Copy name, Reveal
  folder (only with a project: `sandbox_reveal_project`, the `nanosb.project`
  folder in Finder / the file manager), a separator, then **Delete**. An item that does not apply is left
  out. Remove keeps the safe flow (stop → wait → save project work → remove,
  `sandbox_stop_and_remove`) behind the danger confirm "Remove
  <name>?" · "It is removed with its state. [It is stopped first.] [Project
  work is saved to its branch first.] This cannot be undone." whose button
  reads **Stop and remove** for a running sandbox. The same confirm guards
  the table row's Remove.
- **Tabs** (the kit's `nsb-tabs`, `compact`): Overview · Logs · Files ·
  Snapshots · Env · Skills · MCP. Logs, Files and Snapshots need their
  runtime capability; MCP is hidden for an agent with no MCP (Aider, the
  oh-my agents), Skills for one with no skills; a hidden tab is never shown
  greyed. Skills and MCP carry their count (the sandbox's skills / servers)
  and a dot whose tooltip says why: "2 changes not applied", "1 server needs
  Connect", "1 server needs a token" (from `sandbox_skills_get` /
  `sandbox_mcp_get` and the saved checks and sign-ins, refreshed by
  `nsb-sandbox-skills-changed`, `nsb-sandbox-mcp-changed`, a sign-in change
  and a check).
- **Overview** (`nsb-sandbox-overview`):
  - Running: one card of live usage (CPU "12% of 2 vCPU", Memory "812 MB /
    2 GB", Disk) with the kit's `nsb-sparkline` of the last 2 minutes of the
    metrics the page already gets (an in-memory history, no extra polling).
  - Stopped or failed: a **Last run** card (Ran for, Stopped, Exit code; a
    failed run adds its reason).
  - The details: Image; Project (the folder with `~`; a click copies the
    full path and notifies "Path copied"; the branch and "mounted at" the
    guest workdir under it); Resources ("Standard · 2 vCPU · 4 GB · no timeout", or "Custom (8 vCPU, 16 GB) · no timeout");
    Ports; Labels folded (remembered as `sandboxes.labels`) with their count.
  - **Recent logs:** the last 20 lines, re-read every 5 s while a running
    sandbox's Overview shows, from the log file when no supervisor answers
    (a file line without a time of its own has no time column). A first read
    slower than 300 ms shows the kit skeleton; no lines is "No output yet"; a
    read that fails is a muted "Couldn't read the log." with its reason as
    the tooltip and **Try again**, never a notification. **Open Logs tab**
    under the box.
- **Width:** the drawer's left edge is the kit `nsb-splitter`: drag, ← / →,
  Home / End; double-click resets to 440 px. 420–720 px and at most half the
  page; the width is saved (one write per burst) and restored on the next
  launch. At the default 440 px in the default window the table beside it
  keeps every row action in view.
- **Keys** (scoped to the drawer): Esc closes the drawer and puts focus
  back on its table row (Esc on the selected row closes it too; an open
  menu, dialog, sheet or a showing tooltip takes its Esc first); ⌘. (Ctrl+Shift+.
  on Linux) opens •••, and is a locked key in Settings → Keyboard shortcuts so
  no other action can take it; ← / → move between tabs (kit). The ••• and ×
  buttons are named "More actions" and "Close details"; the key is only in
  their tooltips.

It reads these from the core beyond the sandbox's table row:

- **Last run** (`sandbox_last_run` → `LastRun`, `stopped::last_run`): for a
  sandbox that is not running, read from its `state.json` with no runtime
  call — `started_ms` (`started_at`), `stopped_ms` (`exited_at_ms`; a
  terminal state written by an older supervisor has none, so the file's
  modification time, the moment that state was written, stands in; a state
  that still reads starting or running, its supervisor gone, ended at the last
  word in its files, as the helper says), `exit_code`, and
  `failed` / `reason` read exactly as a [stopped pane](#a-pane-whose-sandbox-is-not-running)
  reads them (the recorded `failure`, else the VM's last log lines for an
  exit the app did not ask for; a plain stop has no reason). `null` while
  the sandbox runs or starts, or when it has no `state.json`.
- **Recent logs** (`logs_recent(sandbox, n ≤ 50)` → `RecentLogs`
  `{lines, source}`): while the sandbox's supervisor runs and answers, the
  runtime's last lines (`source: "live"`); otherwise — a stopped sandbox, or
  a supervisor that did not answer — the tail of
  `<sandbox dir>/logs/supervisor.log` (the file Show log reads, colour codes
  removed, each line's leading time as `timestamp_ms`, `source: "file"`).
  No file yet gives no lines ("No output yet"); a file that can't be read is
  an `ApiError` "Couldn't read the log of <sandbox>: <reason>", which the
  drawer shows muted with Try again.
- **Details** (`sandbox_details` → `SandboxDetails`): `cpus`, `memory_mb`,
  `timeout_secs` (0 = no timeout), the guest `workdir` and the published
  ports (`network.port_mappings`, "3000 → 3000") from the sandbox's saved
  `config.json` (never its environment), plus the host home so the project
  reads `~/…`. Fields the file lacks are `null`; no runtime call.
- **Reveal folder** (`sandbox_reveal_project`): the `nanosb.project` label's
  folder, read from the saved `config.json` with no runtime call (an existing
  absolute folder; never a path the UI sends), shown in Finder / the file
  manager.
- **Boot phase** (`sandbox_boot_phase` → the label or `null`): a starting
  sandbox's `state.json` `boot` phase as `boot::phase_label` names it
  ("Image", "Starting microVM", …); `null` once it runs.
- **Width** (`sandboxes_drawer_width_get` / `sandboxes_drawer_width_set`):
  its own `workspace.json` field `sandboxes_drawer_width`, separate from the
  Workspace panel's `drawer_width`; 420–720 px (clamped on set and on load),
  440 until its splitter is used, and not written before.

## Import sandbox.yml

*Import sandbox.yml* in the chevron menu of New sandbox (title line) or the ⌘K palette (an *Actions* row; the Sandboxes page has no button for it), or a `.yml`/`.yaml` file dropped
on the page while no sandbox drawer is open — the drawer's Files tab takes
drops) deploys a manifest exactly like `nanosb apply -f <file>`. An
entry's `project:` folder is **mounted directly**, unlike *New sandbox*'s Git
repo mode and `/add --project` (like Folder mode: `nanosb apply` sets up no
clone and no branch, whatever `workspace.mode` says; decision L3 keeps it so),
so its agent edits that folder and `/sync`, `/apply` and `/discard` don't
apply. The same on every system; only on Windows an entry with `workspace.mode:
isolated` written in the file has a Git project on the sandbox's own disk, and a
sandbox that has one keeps it. Its row in the preview says where it works when that
is not what the file says (`ImportEntry.notice`; [`windows.md`](windows.md),
Project workspaces):

- **Preview first.** The sheet lists every entry (sorted by name): agent and
  model or image, interactive / auto mode, project, vCPUs and memory, MCP and
  skill counts, env key **names** (from `env:` and `env_file` — values never
  reach the page), and mounts. Relative `project`, `env_file` and mount paths
  resolve against the file's directory, as in the CLI (the sheet says which
  directory), and are saved as whole paths. Each entry shows its own validation error; like `nanosb apply`,
  one invalid entry blocks Apply for the whole file.
  `env_file` values feed `${VAR}` expansion as in the CLI, but the app reads
  them with `sandbox::load_sandbox_files_isolated`: unlike the CLI loader it
  never exports them into the app's own (long-lived, multi-threaded) process
  environment, so they do not reach other agents or child processes.
- **Conflicts follow `nanosb apply`.** A name with no saved state is
  *created*; an existing sandbox whose config changed is *recreated* (stopped
  first if it runs); a stopped one with the same config is *started*; a
  running one with the same config is *skipped*. *Recreate unchanged
  sandboxes too* is `--force` (off by default). `--prune` is not offered: it
  would delete sandboxes that are not in the file.
- **A recreate is never pre-selected.** Entries that would be *recreated*
  start unticked and say "recreate — stops the running sandbox" when one is
  running; tick them to include them. Everything else valid starts ticked.
- **The `nanosb apply` line is exact.** The sheet shows the command line that
  does what Apply will do: `nanosb apply -f <file>` when every entry is ticked
  (`--force` when checked; `--sandbox <name>` for a single one). When the
  selection has no single CLI line (several but not all entries — e.g. a
  recreate left unticked) the sheet says so instead of showing a line that
  would do more.
- **Apply** plans every selected entry before applying any, then applies them
  one by one through `nanosb_host::apply` (the code `nanosb apply` runs), with
  a row per entry: created / recreated / started / skipped / failed with the
  reason. A failure does not stop the other entries; a sandbox whose start
  failed after its supervisor was spawned is stopped again, so nothing is
  left half-made. Each started sandbox gets a Workspace pane (an existing
  pane for that sandbox is reused). The app owns it — `/destroy` may remove
  it and `/gc` may later collect it — only when the import *created* or
  *recreated* the sandbox; one it merely *started* (an existing stopped
  sandbox, e.g. from `nanosb apply`) stays the CLI's.
  The pane is *headless* — `nanosb apply` boots the agent as the VM's command
  with no exec PTY — so it follows the sandbox's logs read-only (see
  [Views](#views)); the projects they mount become recent projects.
- **Skills come from the Skills store.** Each entry's `skills:` names map
  to store skills (fetched from a catalog source and added when missing);
  the sandbox gets only those (store defaults it does not name are
  excluded). A name that maps to none is listed in its row and, once the
  sheet closes, in one notification, never failing the import. See [Skills from sandbox.yml](#skills-from-sandboxyml).
- The app adds the New sandbox labels (`nanosb.agent`, `nanosb.model`,
  `nanosb.project`) so the Sandboxes view shows them. `nanosb.*` labels and
  the env are not part of the config hash (one shared function,
  `nanosb_host::apply::config_hash`, used by the supervisor and by apply), so
  applying the same file from the CLI and from the app keeps a running,
  unchanged sandbox *unchanged* either way. An env change is still detected
  (the recorded hash adds an HMAC of the env keyed by the sandbox's
  `env.salt`; values never reach `state.json`) and recreates it; a sandbox
  with no salt yet treats its env as unknown. Upgrading recreates nothing: apply also accepts a pre-upgrade
  supervisor's hash of the same config (`legacy_config_hash`). Only a sandbox
  this app created before the change (its legacy hash included the `nanosb.*`
  labels) is recreated once by a CLI `nanosb apply` of the same file.

## Slash commands

The command palette runs every TUI slash command (parsed by the shared
`crates/commands` parser, the TUI's `HELP_ENTRIES`), with the TUI's own code
behind it (`nanosb_host::clone_ops` for the git workflow, `nanosb_host::disk`
for `/disk` and `/gc`, `sandbox::AgentsRegistryClient::load_default` for the
registry). Press `/` anywhere outside a terminal or text field to open the
palette pre-filled with `/` (inside a terminal `/` is typed into the shell:
use ⌘K / Ctrl+Shift+P, or click the top strip's search field); type the
command and press ↵. The Workspace has no command line of its own — type
into a pane's terminal directly. Results show in the output area under the
panes — text, a table or key/value details; a failure, a refused or
unsupported command and short confirmations (`/copy`, `/theme`, a kill's
teardown report) are [notifications](#notifications) instead. Destructive
commands open a confirm that lists exactly what they touch and run only on
*yes*. Every destructive confirm in the app (these commands, the Workspace's
kill, Sandboxes' kill / remove / prune, Secrets' remove, Images, Volumes,
Settings, the panel) is the kit's `nsb-dialog` with `tone="danger"`: an
alertdialog, focus on **Cancel**, Esc or the scrim cancels, the solid danger
button confirms (`desktop/src/components/confirm-dialog.ts`
`renderConfirmDialog` for the views that share one).

| Command | Desktop |
|---|---|
| `/help` | Lists every command |
| `/add <agent> …` | Creates the agent into a new pane, like New sandbox (⌘N). With `--image` and a name that is not a supported agent (`/add shell --image alpine:latest`), the pane runs a login shell (`/bin/sh -l`) |
| `/sandboxes`, `/mcp` | Toggle the side drawer |
| `/mcp list`, `/skills` | The focused pane's `sandbox.yml` MCP servers / skills |
| `/skills show <name>` | The skill's description, version, tags and content (agents registry) |
| `/agent` | The focused pane's agent, sandbox, model, project, branch |
| `/agent list`, `/agent show <name>` | Registry agents (table) / one agent's facts, skills, MCPs and prompt (first 300 characters) |
| `/focus`, `/close`, `/open`, `/zoom`, `/copy`, `/reconnect` | Pane layout and terminal, as in the TUI |
| `/kill [n]` | Confirm, then kill the sandbox and tear down its project clone |
| `/env [KEY=VALUE]` | List (masked) the variables the pane's sandbox uses from the stores / add a Secret entry for `KEY` picked by this sandbox: "Saved. Applies when you recreate the sandbox." A sandbox the app did not create is refused ([Environment variables](#environment-variables)) |
| `/theme [name]` | `dark` / `light` / `system` (the TUI's `nanosandbox`, `nanosandbox-light` map to dark / light) |
| `/branches`, `/diff [--stat]`, `/status` | The project's `nanosb/*` branches and review refs, the agent's diff, the clone's changed files |
| `/sync` | Auto-sync state, notify-on-commit and the clone branch. Default from `[gitsync]` in `~/.nanosandbox/config.toml` |
| `/sync on` · `/sync off` | Per pane: a commit poller (every 3 s) fetches each new agent commit to the project's `refs/nanosb/<id>` (never your branch), or only announces it; its notices are [notifications](#notifications) (toast + bell) |
| `/sync now` · `/sync --dry-run` | Fetch the clone now (each sub-repo of a multi-repo project to its own `refs/nanosb/<id>`, reported per repo: "2 of 3 synced." then a line each) / say what would be fetched |
| `/apply` | Fast-forward your project's current branch to `refs/nanosb/<id>` |
| `/apply --force` | **Confirm**, then merge (a merge commit when it cannot fast-forward) |
| `/discard` | **Confirm** (clone path, base commit), then reset the clone to its base: in the guest over the protocol `exec` verb when the runtime has it, else a hardened host `git reset --hard`, only while the sandbox is stopped. Both are refused while a fork runs or starts in the clone, and a start that begins meanwhile waits for the end |
| `/mounts` | The clone's mount (`RW host → <the project's folder>`, `/home/developer` for an older sandbox) and its source repos |
| `/logs [n]` | Opens the Sandboxes view on the focused pane's sandbox, Logs tab, starting with its last *n* lines (default 50, at most 2000) |
| `/stop`, `/restart`, `/pause`, `/resume` | Lifecycle of the targeted pane's sandbox |
| `/disk` | Sizes of `$NANOSB_HOME/{clones,sandboxes,sessions,bundles,images}` |
| `/gc --dry-run` | The stopped sandboxes **the app created** (New sandbox, `/add`, an import that created or recreated it — including ones whose panes were since killed, closed or hidden, and only while the sandbox dir is still the one the app created: same inode, birth time and `state.json` `started_at` as when it was created) whose state directory `/gc` would remove: sandbox, directory, size. Same scan as the TUI's `/gc` and `nanosb gc` under `$NANOSB_HOME/sandboxes` with its fail-safe liveness (only dirs proven dead: stopped, crashed or never started), filtered to the app's created set. A line says how many other stopped sandboxes, not created by the app, are left alone (`nanosb gc` is the host-wide cleanup). Nothing is removed |
| `/gc` | **Confirm** listing every sandbox and directory it will remove (and any pane still open on one), then scans again and removes only those still created by the app (fingerprint matching) and still proven stopped, with a per-sandbox result row. A sandbox opened in a pane after the confirm is kept ("opened in a pane after confirm"). A pane the confirm named that is open on a removed sandbox closes and its project clone is torn down (work fetched back first). Sandboxes the app did not create are never listed or touched, even when stopped; clone trees are never removed |
| `/projects` | The TUI's registered projects (`~/.nanosandbox/projects.json`) and the app's `recent.json`, as one list |
| `/projects forget <path>` | Removes the project from both lists; the project menu refreshes |
| `/project` · `/project <n\|path>` | The active project and the list / register the project (like the TUI) and select it in the title line's project menu |
| `/destroy` | **Confirm** listing every agent the app created (sandbox + clone), then kill each and tear down its clone, with a per-agent result. Panes attached to sandboxes the app did not create (Sandboxes → Open terminal) are kept and named in the confirm. The app stays open |
| `/clearhistory` | Nothing to forget: the app keeps no command history (says so) |
| `/exec …` | Not available: type the command in the pane's terminal |
| `/quit` | Not available: close the window (agents keep running) |

## Keymap

| macOS | Linux | Action |
|---|---|---|
| ⌘N | Ctrl+Shift+N | New sandbox sheet |
| ⌘K | Ctrl+Shift+P | Command palette (every TUI slash command + navigation) |
| `/` | `/` | Command palette pre-filled with `/` — outside a terminal or text field only (there `/` is typed normally) |
| ⌘1 – ⌘9 | Ctrl+Shift+1 – Ctrl+Shift+9 | Select tab 1–9 / focus pane 1–9 (Workspace) |
| ⌘⇧] · Ctrl+Tab | Ctrl+Tab · Ctrl+Shift+PageDown | Next tab (focus the next visible pane, wrapping) |
| ⌘⇧[ · Ctrl+Shift+Tab | Ctrl+Shift+Tab · Ctrl+Shift+PageUp | Previous tab |
| ⌘⏎ | Ctrl+Shift+Enter | Zoom / unzoom the focused pane |
| ⌘W | Ctrl+Shift+W | Hide the focused pane (TUI `/close`; the window is closed with its close control, ⌘Q quits) |
| ⌘⇧K | Ctrl+Shift+K | Kill the focused pane's sandbox (with project teardown) |
| ⌘O | Ctrl+Shift+O | Open a project folder (selects it in the project menu) |
| ⌘M | Ctrl+Shift+M | Minimise the window |
| ⌃⌘F | Ctrl+Shift+F | Full screen on / off |

On **Windows** the defaults are Linux's (Ctrl+Shift, shown as `Ctrl+Shift+…`) except
**F11** for full screen and no default for minimise (the system's Win+Down
minimises; a key can still be set in Settings → Keyboard shortcuts): an action's
optional `windows` column in `keymap.ts` falls back to its Linux one.

On macOS Ctrl stays with the terminal, and ⌘M / ⌃⌘F are the app menu's
items, not page keys. On Linux every plain Ctrl key
(Ctrl+W, Ctrl+K, Ctrl+N, …) reaches the terminal pane, which is why the app's
shortcuts there are Ctrl+Shift. Plain Tab always reaches the terminal; only
Ctrl+Tab is the app's. The palette also offers *Import sandbox.yml*, *Next tab*, *Previous tab*,
*Layout: Tabs* and *Layout: Grid*. The app shows the platform's keys (or
yours, once changed) in tooltips, the palette and Settings → Keyboard
shortcuts. These are the defaults: see below.

### Custom shortcuts

Every action above but `/` can be rebound in **Settings → Keyboard
shortcuts** (System group): click a shortcut, press the keys (they are taken by
the field, so the app does not act on them), Esc cancels, Backspace / Delete
leaves the action unbound. *Select tab 1–9* takes the modifiers only (the
digits stay 1–9). A changed row gets a *Reset* icon button; *Reset all* (card
head) asks first. A custom binding replaces **all** of that action's default
combinations (rebinding *Next tab* drops both ⌘⇧] and Ctrl+Tab); *Reset*
restores every one of them. Reset goes through the same conflict check as a
new binding: if another action now holds a default combination, it asks
(*Use here* / *Cancel*). *Reset all* cannot collide (the defaults are
distinct, checked by a test). A combination another action already uses shows "Already
used by <action>" with *Use here* (which unbinds the other) or *Cancel* — never
two actions on one combination. Changes apply at once (no restart): the shell,
the Workspace, tooltips and menus read the effective map.

Bindings are stored in `settings.json` under `shortcuts`: action id
(`focus-1` … `focus-9`, `next-tab`, `prev-tab`, `zoom`, `hide`, `kill`,
`palette`, `new-sandbox`, `open-folder`, `minimize`, `fullscreen`) → a
canonical binding — modifiers `Meta`, `Ctrl`, `Alt`, `Shift` in that order,
then the key's `KeyboardEvent.code` name (`KeyK`, `Digit1`, `Enter`,
`BracketRight`, `PageDown`, `Tab`, `F5`), e.g. `"Meta+Shift+KeyN"` — or `null`
(unbound). Letters follow the keyboard layout, like the macOS menu: `KeyW` is
the key that types "w" (on AZERTY or Dvorak too; a key that types no ASCII
letter, e.g. in another script or with ⌥ on macOS, falls back to its
physical position). Digits and punctuation are physical (`Digit1`,
`BracketRight`), so ⌘1 and ⌘⇧] stay put across layouts. The recorder, the
macOS menu-key refusal and the locked keys compare the same way. An action that is not listed keeps its defaults (an override
replaces all of them, e.g. both ⌘⇧] and Ctrl+Tab); unknown ids are kept and
ignored. The Rust core checks the syntax on `settings_set` (a bad binding is a
`Conflict`; a bad one in the file falls back to the default with a notice), and
`shortcuts` in a patch replaces the whole map (`shortcuts: null` resets all).
The WebView checks what may be bound:

- **Locked** (shown with a lock and why, never rebindable): ⌘Q / Ctrl+Q
  (quit), on macOS ⌘M and ⌃⌘F (owned by the macOS menu: Window → Minimize,
  View → Toggle Full Screen; this release does not rebuild the menu), `/`
  (palette outside a terminal) and ⌘. / Ctrl+Shift+. (the Sandboxes drawer's
  ••• menu).
- **Refused** (the recorder says why): a key without Meta or Ctrl (F1–F12
  aside), Ctrl+C / Ctrl+D / Ctrl+Z / Ctrl+L / Ctrl+R on any platform (the
  terminal needs them), on Linux any Ctrl+<letter> without Shift or Alt
  ("Ctrl+letter is the terminal's; add Shift or Alt": readline's Ctrl+W, Ctrl+A,
  Ctrl+E, Ctrl+U, Ctrl+K … belong to the shell; the defaults use Ctrl+Shift),
  Tab without Ctrl, any locked combination (with its
  reason) and, on macOS, every key the app menu installs (`lib.rs`), "Used by
  the macOS menu (<item>)": ⌘H Hide, ⌥⌘H Hide Others, ⌘Q Quit, ⌘Z Undo,
  ⇧⌘Z Redo, ⌘X Cut, ⌘C Copy, ⌘V Paste, ⌘A Select All, ⌘M Minimize, ⌃⌘F
  Toggle Full Screen. That list is `MAC_MENU_KEYS` in `desktop/src/keymap.ts`;
  a test checks it against `lib.rs` and this page. A refused binding in a
  hand-edited file is ignored (the default applies). While a change is being
  saved the fields wait, so a second change never saves over a stale map.

## Performance budgets

Spec §6, measured 2026-12-08 on an Apple M3 Pro (macOS, arm64) unless noted.
A budget is only marked met when it was measured.

| Metric | Budget | Measured | Status |
|---|---|---|---|
| App binary `nanosb-desktop` (profile `desktop-release`, frontend embedded, stripped) | ≤ 25 MB | macOS arm64, 2026-12-27: **14,340,112 B (13.7 MiB)** as `tauri build` builds it (15,552,864 B before the catalogs were compressed and SQLite and the Tauri commands trimmed). 2026-12-17: 13,857,552 B (13.2 MiB) with `desktop-release` (`cargo build --profile desktop-release -p nanosb-desktop --features tauri/custom-protocol`, as `tauri build` builds it); the plain `release` profile gives 23,648,016 B (22.6 MiB); the 0.4.0 release dry run (2026-12-16, `release` profile, before `desktop-release`) gave 20,423,440 B (19.5 MiB). (2026-12-08: 12,887,520 B with `release`, before the app grew) | **Met** (macOS). Raised from 15 MB: the app grew with the stores, MCP and the startup screen |
| App binary `nanosb-desktop`, Linux x86_64 (stripped) | ≤ 25 MB | 22,813,808 B (21.8 MiB) with the `release` profile, release dry run 2026-12-16; `desktop-release` not measured on Linux yet | **Met**. Raised from 15 MB after the first Linux build; reducing it (dependencies such as SQLite, the HTTP/TLS stack, the vault crypto) is open |
| Installer, macOS arm64 `.dmg` incl. runtime sidecars | ≤ 40 MB | 27,318,752 B (26.1 MiB); the `.app` is 58.0 MiB unpacked | **Met** — sidecars taken from a locally installed 0.3.0 runtime (`scripts/desktop/bundle-sidecars.sh ~/.nanosandbox`), ad-hoc signed |
| Linux `.deb` / `.AppImage` | — | not built locally | Not measured |
| App binary `nanosb-desktop.exe`, Windows x64 (profile `desktop-release`, frontend embedded) | ≤ 22 MB (Windows budget: MSVC unwind code) | **20,933,632 B (20.0 MiB)**, 2026-12-27 on `windows-latest` (23,260,160 B before the same savings). 20,492,288 B (19.5 MiB), 2026-12-17 on the Windows 11 test VM (`tauri build --bundles nsis -- --profile desktop-release`); `release`: 25,669,632 B | **Met** |
| Installer, Windows x64 NSIS `-setup.exe` incl. runtime | ≤ 40 MB | 22,709,518 B (21.7 MiB), 2026-12-17, runtime from a 0.3.0 Windows install zip; 6.74 MiB with the CI job's stub runtime, 2026-12-27 | **Met** |
| Idle RSS, 4 panes (excl. VMs) | ≤ 150 MB | 4 live panes on 4 `alpine:latest` sandboxes, 30 s idle, release binary with the frontend embedded: app process **96.3 MB** RSS. WebKit's helper processes for the window add WebContent 77.9 MB, GPU 30.6 MB, Networking 9.5 MB (214 MB in all) | **Met for the app process**; not met if the WebKit processes are counted |
| Cold start to interactive shell (runtime up) | ≤ 400 ms | launch → first output of a restored pane: **557–714 ms** warm (5 runs; all 4 panes 593–739 ms), 2151 ms on the very first launch of a fresh binary. Launch → first `app_bootstrap` IPC alone: 414–497 ms warm. Release binary, helper already running, 4 panes restored from `workspace.json` (`NANOSB_DESKTOP_TIMING=1`) | **Not met** |
| Keystroke echo p95 | ≤ 5 ms | live, keystroke → its echo at the end of the app's Rust path (`exec_pty` → `PtyReader` → `Bridge`), 200 keys: p50 0.70 ms, **p95 1.28 ms**, p99 3.63 ms (p95 was 11.0 ms before the bridge flushed quiet output at once). The WebView's render is not included | **Met** for the core path; WebView half not measured |
| PTY throughput | ≥ 20 MB/s | live, `yes \| head -c 200M` in a pane's PTY, bytes received at the end of the Rust path: **1.5–5.8 MB/s** (4 runs; bridge alone > 4 GB/s, non-TTY `exec` of the same output ~53 MB/s), see [`desktop/bench/pty.md`](../desktop/bench/pty.md) | **Not met** (guest PTY path) |

## End-to-end test (opt-in)

`desktop/src-tauri/tests/e2e_vm.rs` (`#[ignore]`) drives the desktop core
through a real runtime and VM: start the helper → New sandbox (plain
`alpine:latest` shell; the pane's start-up steps must advance in order,
Checking resources, Image and Attaching terminal among them) → type `echo` in the pane terminal and see the output →
save `workspace.json` and drop the state ("quit") → load it and restore against
the runtime ("relaunch": the pane reattaches) → type again → `/kill` → the
sandbox is gone. Like `src/tui/vm_test.rs`, it needs a codesigned runtime:

```bash
NANOSB_BINARY_PATH="$PWD/target/release/nanosb-runtime" \
  cargo test -p nanosb-desktop --test e2e_vm -- --ignored --nocapture --test-threads=1
```

The tests end the helper they started (never one that was running before).
`a_recreate_replaces_a_damaged_disk_and_keeps_the_rest` needs `NANOSB_E2FSCK`, the
path of `e2fsck` with `debugfs` beside it (macOS: `brew install e2fsprogs`; Windows:
Cygwin's `e2fsprogs`), and `a_shallow_lfs_project_is_saved_whole` needs `git-lfs`.
On Windows most tests give the app its projects by their `\\?\` paths, as
`canonicalize` returns them; git's own arguments are plain paths.

Two more tests in the file use sandboxes of their own:
`a_pane_runs_as_the_workload_user_and_starts_bring_the_agent` (the pane is
`developer` with its home, can create folders beside the mounted ones, and
its state file is on the host; a start and a restart replace an older guest
agent, given with `NANOSB_OLD_AGENT`), and
`opencode_keeps_its_database_in_the_sandboxs_state` (pulls the OpenCode
image; no credentials).

It does not drive the WebView: Tauri's WebDriver has no macOS (WKWebView)
driver, so the screen flows are covered by Playwright against a test-only IPC
stub (`desktop/e2e/support/`, injected with `page.addInitScript`; the app
itself has no mock and every screen runs on the real IPC).

`desktop/src-tauri/tests/live_vm.rs` (`#[ignore]`) runs against an already
running sandbox (`NANOSB_LIVE_SANDBOX`, started with `--exec`): the Rust
functions behind Sandboxes, Logs, Files (upload + preview), Snapshots,
Volumes, Secrets, Images (list + pull), `/disk` and `/gc --dry-run` through the
helper, and the terminal bench (echo latency, 200 MiB throughput, UTF-8):

```bash
NANOSB_LIVE_SANDBOX=<name> \
  cargo test -p nanosb-desktop --release --test live_vm -- --ignored --nocapture --test-threads=1
```

`NANOSB_DESKTOP_TIMING=1` makes the app print startup marks (`main`, first
`app_bootstrap`, each pane's first output) and per-keystroke echo latency to
stderr; the cold-start figures above come from it.

### Live verification (2026-12-08)

On an Apple M3 Pro (macOS 26.6), with a fresh `NANOSB_HOME`, a release
`nanosb`/`nanosb-runtime` signed with the hypervisor entitlement, and
`alpine:latest` sandboxes:

- `src/tui/vm_test.rs` (all three tests) and `e2e_vm` pass.
- `npm --prefix desktop run tauri dev`: the app started against the helper
  and reattached 4 panes restored from `workspace.json`; every rebuild
  restarted it and the panes reattached again (quit + relaunch), and the
  sandboxes kept running after the app exited. The release binary was
  relaunched six more times the same way.
- `live_vm` passes against a live sandbox.
- **Not exercised in the window itself:** the WebView could not be driven
  (no WKWebView WebDriver, and no screen-control permission on the test
  machine), so clicks, typing into xterm.js, the drawer tabs, palette
  commands, Settings and the New agent sheet (now New sandbox) were checked only through the
  Rust functions above, the e2e test and Playwright on the test-only stub. `/kill`
  of a pane with a project clone (clone teardown) was not run live.

## Known limitations

- **MCP sign-in needs the app open.** OAuth MCP servers work only while
  the app runs (its proxy adds the token), only from sandboxes with
  `gvproxy` networking, and a server without dynamic client registration
  needs your own OAuth app or a token. The full list is under
  [Signing in to MCP servers](#signing-in-to-mcp-servers).

- **Conversation resume not run against real agents.** The store paths, the
  continue flags and the no-session behaviour were read from the agents'
  sources (goose 1.57 `session list`, gemini-cli 0.70's project registry,
  omo's session manager) and docs. Oh My Codex 0.31.7 with Codex 0.180 was run
  against a stand-in model: it resumes by id and refuses `--last`. OpenCode is
  detected by its database file only (it starts fresh when there is none to
  continue); a Goose pane only says it may continue (goose's own check
  decides). A resume that fails at start falls back to a new conversation
  once.

- **No downgrade after the move to the stores.** Once a launch has moved
  earlier variables into Secrets and Environment
  ([Moving to the stores](#moving-to-the-stores)), an older app sees no
  app-wide variables and refuses the version 2 `sandbox-env` files. Say so in
  the release notes of the version that ships the stores.
- **`/gc` saves leftover clones without their branch name.** The desktop's
  `/gc` removes sandbox state folders; their project clones are then saved by
  the next launch's reconcile, which no longer knows the sandbox's
  `nanosb.branch` label. The work is kept, under a fresh
  `refs/nanosb/<id>-moved-<n>`, and a notification says where — but a later
  recreate on that branch does not resume it. Remove, Prune and bulk delete
  save the clone (with its branch) before removing the sandbox.
- **`/kill` (and TUI exit) tear the clone down before the VM has fully
  stopped.** The protocol kill returns once the stop is requested; the
  clone's work is committed and fetched back right away, so a write the
  agent makes in its last moment can be missed. Remove, Prune and bulk delete
  wait for the stop first; making `/kill` wait the same way is a follow-up.
- **Window flows not driven live.** See [Live verification](#live-verification-2026-12-08):
  the core, the terminals and the runtime were exercised against real
  microVMs, the WebView only against the Playwright IPC stub; the packaged `.app` was not
  run against a VM.
- **Window chrome not checked in a running app.** The own window controls,
  drag regions, the hidden native buttons on macOS, ⌘M / ⌃⌘F through the
  menu and Linux's undecorated window were verified in Vitest/Playwright
  (window API stubbed) and by building only.
- **Slow bulk terminal output.** A pane's PTY delivers 1.5–5.8 MB/s (budget
  20 MB/s); the app's bridge is not the limit, the guest PTY path is
  (follow-up in `guest/crates/exec-agent`).
- **Non-TTY exec output can lose its tail (all front doors).** The guest
  exec agent's waiter threads (`guest/crates/exec-agent/src/main.rs`, the
  `child.wait()` → `ExecEvent::Exit` threads in the exec session setup) send
  `Exit` as soon as the process exits, without waiting for the stdout/stderr
  reader threads to drain, and the host stops reading at `Exit`. Live:
  `nanosb exec <sb> -- sh -c 'yes | head -c 1048576' | wc -c` returned
  995,378 of 1,048,576 bytes (52,381,929 of 52,428,800 for 50 MiB). Affects
  non-TTY exec on every front door: `nanosb exec`, the SDKs' exec, and the
  desktop's in-guest commands (`/discard` uses only the exit code). PTY
  sessions (desktop panes, `exec_pty`) were complete in the live bench.
  Fixing it needs a guest exec-agent release.
- **Cold start over budget.** A restored pane shows its first output
  557–714 ms after launch (budget 400 ms); most of it is the WebView loading
  before the first `app_bootstrap`.
- **Lossy UTF-8 in terminals.** The guest exec agent decodes each PTY read
  with `from_utf8_lossy`, so a multi-byte character split across two reads is
  mangled before it reaches the app: live, 128–147 of 40000 `─` came back as
  U+FFFD (follow-up in `guest/crates/exec-agent`; the app's own bridge carries
  partial sequences correctly).
- **Volumes need a current runtime helper.** The app reuses a helper that is
  already running, and never restarts it. A helper from before the
  `host_volumes` capability cannot serve volumes without a sandbox, so the
  Volumes view says "The running runtime helper is older than this app…":
  restart the runtime helper to update it. One without `shared_volumes` has
  only the volumes on this device, and the view says so.
- **Provider keys from the shell are not visible on macOS.** An app started
  from Finder/Dock does not inherit the login shell's environment, so
  "pass from environment" in the New sandbox sheet does not see keys exported in
  `~/.zshrc`. Use an env file or secrets, or start the app from a terminal.
- **Image usage can be unknown.** While a directory under
  `$NANOSB_HOME/sandboxes` has no readable `config.json` (a create in
  progress, or a stray dir), the Images view still lists the cache but shows
  Used by as "unknown" (or "N sandboxes + unknown"), never offers those images
  to Prune unused, and the runtime refuses Remove / Prune instead of guessing
  which images are in use; once the create finishes (or the stray directory is
  removed) usage is known again.
- **`/gc` only reclaims the app's own sandboxes.** It removes stopped
  sandboxes the app created and nothing else; stopped sandboxes from the CLI,
  the TUI or other front ends are counted, never removed — use `nanosb gc`
  (or the TUI's `/gc`) for those. An import that only *started* an existing
  sandbox does not make it the app's. A sandbox whose dir no longer matches
  its creation fingerprint is left alone too: one re-made under the same name
  after the app's dir was removed, and also the app's own sandbox once its
  supervisor restarted (a new `started_at`) — remove those with `nanosb gc`
  or `nanosb rm <name>`. All three gc front ends share the fail-safe liveness
  rule (README, "Housekeeping"): a dir is collected only when its supervisor
  is provably gone — stopped (and not being started again), crashed (non-terminal state, unchanged for 10
  minutes, and started before the last boot or its PID no longer exists), or
  never started (no `state.json`, no socket, no fresh admission marker, unchanged
  for 10 minutes); an unparseable `state.json` or a young dir is kept. A dir
  kept that way but known dead is removed explicitly with `nanosb rm <name>`.
- **`/destroy` and older panes.** Panes restored from a `workspace.json`
  written before the app recorded which agents it created count as attached,
  so `/destroy` keeps them (use `/kill`).
- **An import cannot be cancelled** once Apply starts (each entry waits for
  its sandbox to run, until the start gets no further for 5 minutes).
- **Not notarized.** The macOS build is signed with a self-signed
  certificate (ad-hoc without the secrets) and not notarized: a `.dmg`
  downloaded in a browser needs *Open Anyway* once (see [Install](#install)).
- **The helper often outlives the app.** The app starts it detached from
  its version folder `$NANOSB_HOME/desktop/runtime/<version>/` (a copy, so
  it keeps running when the app is updated, moved or deleted, or an
  AppImage's mount goes away) and stops it on quit only when the app started
  it, no sandbox runs and no other client is connected ([Quit](#runtime)).
  On Linux other clients cannot be counted yet (no client count in the
  protocol; `lsof` does not show Unix socket peers there), so the helper is
  always left running there.
- **An older app's helper.** Versions before the app had its own socket
  started their helper on `$NANOSB_HOME/helper.sock`. The app neither adopts
  nor stops it; it exits when you stop it (or with the session, as any
  process).
