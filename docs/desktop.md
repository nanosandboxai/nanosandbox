# Nanosandbox Desktop

Nanosandbox Desktop is a native app (Tauri 2 + Lit + xterm.js) for running
and watching AI coding agents in nanosandbox microVMs: agent panes as tabs
(the default, like the TUI) or an auto-tiling grid, with the TUI's slash
commands, a Sandboxes table with a detail drawer, Images,
Volumes, Secrets, Settings, a toolbar with its own window controls and project switcher, a New sandbox sheet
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
| Windows | Not supported |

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
or a missing entry stops it before anything is installed. It never uses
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

Local builds and tests use `NANOSB_DESKTOP_ASSET` (a local file instead of the
download) with `NANOSB_DESKTOP_CHECKSUMS` (a local checksums file), or
`NANOSB_DESKTOP_SKIP_VERIFY=1` (only with `NANOSB_DESKTOP_ASSET`; it warns).
`NANOSB_DESKTOP_OS` / `NANOSB_DESKTOP_ARCH` are test-only platform overrides.
The tests are [`test/test_desktop_installer.sh`](../test/test_desktop_installer.sh)
(CI job `desktop-installer`, Ubuntu and macOS).

`uninstall-desktop.sh` removes `Nanosandbox.app` from `/Applications` and
`~/Applications` (only from `NANOSB_DESKTOP_APPS_DIR` when set), or the
AppImage, symlink, menu entry and icon; for a `.deb` it prints
`sudo apt-get remove nanosandbox` (Tauri names the package after the
product). It stops nothing: it refuses while the app runs, and running
sandboxes keep running. `PURGE_DESKTOP_DATA=1` (or *yes* at its prompt)
also removes `$NANOSB_HOME/desktop` (the app's runtime copy, settings and
secret store), not while the app's runtime still runs from there; the shared
data (sandboxes, images, volumes) and the CLI's files are never removed.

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

## Build and run from source

Requirements: Rust 1.94, Node 22, and on Linux the WebKitGTK stack
(`libwebkit2gtk-4.1-dev libsoup-3.0-dev libjavascriptcoregtk-4.1-dev
librsvg2-dev libayatana-appindicator3-dev`).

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
  --config src-tauri/tauri.bundle.conf.json --bundles app,dmg
```

`bundle-sidecars.sh` maps the runtime bundle layout into the app:

| Runtime bundle | In the app | Tauri mechanism |
|---|---|---|
| `bin/nanosb-runtime` | next to the app executable (`Contents/MacOS/` on macOS) | `externalBin` |
| `bin/gvproxy` | next to the app executable | `externalBin` |
| `libs/libkrunfw.<N>.*` | `<resources>/runtime/libs/` | `resources` |
| `libs/libkrunfw.docker-netfilter` (when the bundle has it) | `<resources>/runtime/libs/` | `resources` |
| `guest-bin/exec-agent` | `<resources>/runtime/guest-bin/exec-agent` | `resources` |
| `entitlements.plist` | `<resources>/runtime/entitlements.plist` | `resources` |

**Signing (macOS).** `desktop/src-tauri/entitlements.plist` (hypervisor +
`cs.disable-library-validation`, so the hardened-runtime helper can load a
`libkrunfw` installed by the CLI/SDK) is applied by Tauri to the app
executable and both sidecars; `bundle-sidecars.sh` signs the copies first
(including `libkrunfw`, which Tauri does not sign because it sits in
Resources). The identity comes from `APPLE_SIGNING_IDENTITY`: `-` is ad-hoc
(dev builds and releases without secrets); anything else (the self-signed
certificate or a Developer ID) signs with the hardened runtime and a secure
timestamp.

**Release** (`.github/workflows/release.yml`, jobs `build-desktop-macos` and
`build-desktop-linux`, on every `v*` tag): consumes the runtime bundles built
by the same workflow, stages them, builds the installers, gates the app binary
at 25 MB, and attaches `nanosandbox-desktop-darwin-arm64.dmg`,
`nanosandbox-desktop-linux-amd64.deb` and
`nanosandbox-desktop-linux-amd64.AppImage` to the release (with their own
`checksums-desktop.sha256`). The installers are attached by a separate
`publish-desktop` job that runs only after `publish` succeeded, so a failing
desktop build never blocks the CLI, SDK and runtime release. They are
**best-effort until a release dry run has exercised these jobs**: a release
without them is still complete for everything else. `publish-desktop` also
attaches `install-desktop.sh`, `uninstall-desktop.sh` and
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
the CI runner only (`security add-trusted-cert`, so `codesign` accepts it)
and never notarized. Without the certificate secrets the job ad-hoc signs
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
| `watchers` | Sandbox list poll (1 s while visible, 5 s hidden), per-row metrics |
| `persist`, `recent`, `reconcile` | `workspace.json`, `recent.json`, launch-time restore and orphan-clone reconcile |
| `commands::settings` | Settings page (`settings_snapshot`, `settings_reveal` of a named directory only) |
| `vault`, `keychain_migrate`, `commands::secret_store` | The app's [encrypted secret store](#secret-store) (`secret_store_status`, `secret_store_reset`, `secret_store_import_keychain`) and the one-time import from the OS keychain — paths, counts and names only cross IPC |
| `keys`, `commands::keys` | Provider keys: the resolver agent creation and the sheet's key status use (app env → login-shell import → the encrypted secret store, behind the `SecretStore` trait), the opt-in login-shell import, and Settings → Provider keys (`provider_keys`, `provider_key_set`, `provider_key_save`, `provider_key_remove`, `key_add`, `key_delete`; added keys in `settings.json` `keys.custom`) — key names and sources only cross IPC toward the WebView |
| `entry_store`, `env_vars`, `commands::env` | The Secrets and Environment [stores](#environment-variables): entries (`settings.json` `env.entries` / `secrets.entries`, a secret's value in the secret store as `secret:<id>`), the one-entry-per-variable rules (`effective`, `tick`), each sandbox's picks (`$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json`), the `.env` parser and import, the merge order agent creation uses, and *Apply and recreate* (`sandbox_recreate`) — names, Variables and plain values only cross IPC toward the WebView; the drawer Env tab and `/env` read the same list (`sandbox_env_get`, `pane_env_list`) |
| `sandbox_skills` | A sandbox's [skills at create](#skills-at-create): `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json` (picks, `written`, `applied_hashes`), resolving picks from the store into the agent config (`prepare_create`), `skill_paths`, and dropping a deleted skill from every sandbox (`drop_skill`, `usage`) |
| `skill_store`, `commands::skills` | The Skills [store](#skills-store): entries (`settings.json` `skills.entries`), content in `$NANOSB_HOME/desktop/skills/<id>/SKILL.md` with its sha256 `content_hash`, the name rule (`validation::skill_name`), catalog → custom on edit, a sandbox's skills (`effective`), and its commands (`skills_list`, `skill_get`, `skill_save`, `skill_delete`, `skill_usage`, `skill_set_default`, `skills_catalog` with the per-source catalog cache `$NANOSB_HOME/desktop/skills-catalog.json`, `skills_add`, `skills_import_scan`, `skill_read_file`, `skill_update`, the catalog sources `skills.catalogs` with `skill_catalogs`, `skill_catalog_save`, `skill_catalog_set_enabled`, `skill_catalog_delete`) |
| `entry_migrate` | The one-time move of earlier versions' variables into the stores (journal `store.migrating`, marker `store.migrated`; see [Moving to the stores](#moving-to-the-stores)) |
| `settings_store`, `commands::prefs` | `settings.json` (`settings_get`, `settings_set` with a JSON merge patch, answered and broadcast on `app://settings` as `SavedSettings { revision, settings }`): Rust owns the file, validates every value and writes it atomically; the WebView never writes it |
| `commands::ws_upload` | Workspace drawer Upload (`fs_upload_workspace`): create `/home/developer/.uploads` (the TUI's `UPLOAD_DIR`), then the Files tab's checked upload |
| `commands::project` | Toolbar project menu (`project_current`, `project_select`, `project_pills` for the recent projects' branches; branch via hardened `git rev-parse --abbrev-ref HEAD`) |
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
  same `VERSION`). The CLI's stay in `$NANOSB_HOME/{bin,libs,guest-bin}` and
  `$NANOSB_HOME/entitlements.plist`; the app never writes them and, with a
  bundle, never uses them.
- **`NANOSB_RUNTIME_DIR`.** At launch, before anything starts, a packaged app
  creates its version folder and sets `NANOSB_RUNTIME_DIR` to it for its own
  process. The helper, every supervisor the app starts and the app's own
  lookups (the exec agent, the checks below) inherit it, and the runtime then
  takes `gvproxy`, `libkrunfw` (and the macOS Seatbelt allow-list, the Linux
  `LD_LIBRARY_PATH`, the netfilter marker) and the exec agent only from that
  folder. A `NANOSB_RUNTIME_DIR` you set yourself to an existing absolute
  folder is used as is (the app installs nothing into it and Repair
  installation is off). A dev build without a bundle sets nothing.
- **Own socket and lock.** The app's helper listens on
  `$NANOSB_HOME/desktop/helper.sock` and spawns under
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
not refuse a helper or `libkrunfw` copied out of a downloaded app, writes the
completion record `installed.json` (each file and its size) last, and then
renames the staging folder to `<version>`. A complete `<version>` (its
record reads and every file it lists is there with its size) is left as it
is, so a launch copies nothing. An incomplete one (a copy cut short, a file
gone) is moved aside, replaced and removed. There must be room on the disk
for the files plus 64 MB. When an install fails (a full disk, a copy error),
the staging folder is removed, a notification says why, the startup screen's
*Install the runtime* step fails with the reason ("Could not copy the runtime
to ~/.nanosandbox/desktop/runtime/<version>: not enough disk space …"), the
runtime needs attention with the same reason, and the install is tried again
at the next check (or at once with Check again); the app never falls back to
the CLI's runtime. **Repair installation** copies the
whole version folder again the same way, then restarts the helper.

Versions sit side by side: a new app version adds its own folder, and the
running helper and sandboxes of the previous version keep their files. Once
the helper answering is the app's version, the other version folders are
removed, with any `.staging-*` / `.old-*` folder whose process is gone —
except the folders running sandboxes use. A sandbox's supervisor runs the
helper's own program (`<version>/bin/nanosb-runtime`), so the app reads each
running supervisor's program path (`proc_pidpath` on macOS,
`/proc/<pid>/exe` on Linux; `runtime_mgr::versions_in_use`) and keeps those
folders, removing them later once their sandboxes stop. When a running
supervisor's program cannot be read, nothing is removed. The folder the
answering helper runs from is never removed.

The bundle itself is never touched.

**Startup screen.** The steps above run in the open: a centred screen in
place of the window's body and status bar (the toolbar and its window
controls stay), `nsb-startup` (sketch 6b–6d). The runtime supervisor thread
runs them (`RuntimeMonitor::check`, model `launch.rs`), never the UI thread,
and sends each change as `app://startup` (`LaunchChecks`; `startup_get` reads
the current one, `startup_retry` is Check again). The five steps, each a kit
`nsb-step` row (to do, running, done, warning, failed, waiting) with one line
of detail:

| Step | What it checks | Detail when done |
|------|----------------|------------------|
| Check this computer | OS, architecture and virtualization: macOS on Apple silicon with Hypervisor.framework (`kern.hv_support`), or Linux with `/dev/kvm` present and readable and writable — `nanosb_host::doctor::host_checks`, the same checks as `nanosb doctor` | "macOS 15.2 · arm64 · Hypervisor.framework available" / "Linux 6.8 · x86_64 · /dev/kvm ready" |
| Install the runtime | copies the bundle into the version folder (above), with a bar and "Copying files · X MB of Y MB" | "Copied Y MB to ~/.nanosandbox/desktop/runtime/<version>", or "Already installed" (a dev build: "Not needed: this build has no bundled runtime") |
| Check runtime files | the firmware (`libkrunfw`), the network helper (`gvproxy`; missing is a warning) and the guest agent where the runtime looks for them (`nanosb_host::doctor::file_checks`), and the helper's hypervisor entitlement (re-signed first when it is the app's own, `preflight::signature_check`) | "Firmware, network helper, guest agent and signature are in place" |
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
- The disk needs free space (under 1 GB: a warning; under 50 MB: the start
  stops with "Free up disk space, then restart the runtime.").

Warnings are shown once as notifications; the helper still starts.

**Runtime files.** The files a sandbox needs are checked whether the app
started the helper or reuses one (`runtime_files`, `preflight::runtime_files`):
at launch, whenever the runtime answers again, after Restart / Repair and
when the window gets focus. Each is looked for where the runtime and the
host look for it:

| File | Where | Needed by |
|------|-------|-----------|
| exec agent | `<runtime folder>/guest-bin/exec-agent` (a dev build: `$NANOSB_HOME/guest-bin`; `NANOSB_GUEST_BIN_DIR` wins over both); must be an ELF executable | interactive sandboxes only |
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
after 0.5 s the status bar says "Starting the runtime…", and pages wait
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
Remove (the row's, bulk delete, Prune stopped) and Recreate (the pane's and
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
answers on it. A helper that can't be reached never leads to this. The request then goes on as usual (Recreate saves
the project work and creates the sandbox again; Remove saves and removes),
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
  off.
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

### Persistence

All under `$NANOSB_HOME/desktop/` (default `~/.nanosandbox/desktop/`):

| File | Contents |
|---|---|
| `workspace.json` | `version: 1`; `{ panes: [{ id, sandbox, agent, display_name, mode, model, project, branch, project_clone, created }], focused, zoomed, hidden, project?, created_sandboxes?, layout?, drawer_width? }` (`layout`: `"tabs"` (default) or `"grid"`, the Workspace layout — a file without it opens in Tabs; `drawer_width`: the side drawer's width in px set with the [panel splitter](#workspace-layouts), clamped to 260–560 on load and on save, absent (written only once the splitter is used) = 340; `project`: the toolbar's selected project, absent for "All projects"; `created_sandboxes`: `[{ name, ino, born_secs, born_nanos, started_at }]`, the sandboxes the app created with the fingerprint of their dir taken when they were created (inode, birth time — the inode change time where the platform has none — and `state.json`'s `started_at`), kept after their panes close and dropped once the dir is absent (checked on load and on every `/gc` scan) or the runtime says the sandbox is gone — the only sandboxes the app's `/gc` may remove, and only while every field still matches. All optional, so older files load unchanged; for a file without `created_sandboxes`, panes it marked `created` are fingerprinted from their current dir on load, when it exists and is readable). Written atomically (tmp + fsync + rename), debounced 250 ms, flushed on exit. A corrupt or unknown-version file is moved to `workspace.json.bak` and the app starts empty |
| `sandbox-env/<sandbox>.json` | Version 2: the store entries a sandbox picks and the defaults it excludes, its env file and creation request (see [Environment variables](#environment-variables)); no values; deleted with the sandbox. Only sandboxes created in the app have one |
| `sandbox-skills/<sandbox>.json` | Version 1: the store skills a sandbox picks and the defaults it excludes, the skill files the app wrote under its `state/` (`written`), each skill's applied hash, `restart_pending`, `applied_ms`, and for an imported sandbox `agent_name` and `prompt` (see [Skills at create](#skills-at-create), [Skills from sandbox.yml](#skills-from-sandboxyml)); deleted with the sandbox. Only sandboxes created or imported in the app have one |
| `store.migrating`, `store.migrated` | The [move into the stores](#moving-to-the-stores): its journal while it runs (ids and account names only) and the marker written once it is done |
| `secrets.vault`, `secrets.key`, `secrets.lock` | The [encrypted secret store](#secret-store): provider key values and the Secrets store's values (XChaCha20-Poly1305), its 32-byte key, and the lock file that serializes writers; all 0600, the `desktop/` directory 0700 |
| `secrets.migrated` | The one-time Keychain import's outcome (names imported and names that could not be read, never a value), 0600 |
| `recent.json` | Recent projects, `[{ path, last_used_ms }]`, most recent first, at most 20; written on every successful create |
| `settings.json` | The Settings page's choices, owned by the Rust core (`settings_get` / `settings_set(patch)`, a JSON merge patch where `null` resets a value): `{ version: 1, defaults: { agent, models: { <agent>: <model> }, cpus, memory_mb, timeout_secs, permissions, project: "last_used" \| "ask" }, keys: { import_login_shell, custom: [{ name, agents }] }, env: { entries: [{ id, name, variable, value, default, changed_ms }] }, secrets: { entries: [{ id, name, variable, default, changed_ms }] }, terminal: { font_size, scrollback, cursor_style, cursor_blink }, appearance: { theme, default_layout, theme_migrated }, shortcuts: { <action id>: <binding> \| null } }` (`keys.custom`: the provider keys added in Settings → Provider keys, names and agents only (empty `agents` = every agent), the value lives in the encrypted secret store; `shortcuts`: custom keyboard shortcuts, action id (`new-sandbox`, `focus-1`, …) → canonical binding such as `"Meta+Shift+KeyK"` or `null` (unbound); an action not listed keeps its default, unknown ids are kept and ignored, and a patch's `shortcuts` replaces the whole map; `env.entries` / `secrets.entries`: the [Environment and Secrets stores](#environment-variables) — a Secret entry has no value here (it lives in the encrypted secret store as `secret:<id>`; one found here is dropped with a notice), changed only through the store commands, a `settings_set` patch that would change them is `Conflict`; earlier versions' `env.vars` is moved into them once and removed). Never holds a secret. Written atomically (tmp + fsync + rename, mode 0600). Missing → built-in defaults; unreadable or corrupt → moved to `settings.json.bak` and the defaults are used; a newer `version` (written by a newer app) → the values this app knows are used, the file is never set aside or rewritten, Settings says "Settings were saved by a newer Nanosandbox — changes can't be saved here" and `settings_set` returns `Conflict`; unknown fields (top level or in a section) are kept and written back unchanged; a value of the wrong type or out of range (an unknown agent, a permission level `/add` does not take, …) falls back to its built-in value — each fallback is a notification (toast + bell) and a note on Settings → Sandboxes. `settings_set` rejects an invalid value (`Conflict`) and changes nothing |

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

The views are the items of the 52 px left rail (no logo: Settings → About
and the empty Workspace show it); Settings sits at its bottom.

| View | What it does |
|---|---|
| Workspace (⌘1) | The panes, as [tabs or a grid](#workspace-layouts) (interactive panes run the agent in a terminal; **headless** panes — agents started headless from New sandbox and imported sandboxes, which have no exec PTY — show the sandbox's log stream read-only, following it while the pane is shown and stopping the stream when it is hidden, killed or closed; `/reconnect` resumes, `/copy` copies the lines, typed text is not sent), the output of the slash commands run from the [palette](#slash-commands) and the [sandbox panel](#sandbox-panel) (summary card, changed files with an inline diff preview, [skills](#skills-in-the-sandbox-panel), actions bar: Diff, **Upload**, Env, Shell). Upload sends host files into the focused pane's sandbox at `/home/developer/.uploads` (the TUI's uploads folder, inside the agent's project mount; created first with `fs_mkdir`, and a failure to create it is shown and nothing is sent) through the same upload rules as the Files tab: 100 MB per file, at most 10,000 files, symlinks refused (top level) or skipped (inside a folder), progress in the panel, the result as a [notification](#notifications) |
| Sandboxes (⌘2) | Every sandbox the runtime owns, lifecycle actions, [bulk delete](#bulk-delete), the detail drawer (Overview, Logs, Files, Snapshots, Env, Skills — the [Skills section](#skills-in-the-sandbox-panel) of the sandbox panel — and MCP, the sandbox's [MCP servers](#mcp-servers-per-sandbox)), and [Import sandbox.yml](#import-sandboxyml) |
| Images | The shared image cache (Image / Tag / Size / Used by / Pulled). **Pull image** opens a dialog: an image reference (`ghcr.io/org/image:tag`; Docker Hub names like `alpine:3.20` work too), checked as you type (not empty, no spaces), then layers, bytes and a progress bar while it pulls; closing the dialog keeps the pull running; errors stay in the dialog. Pulls trust the OS certificate store (corporate CAs added to the macOS keychain or the Linux CA bundle work), falling back to the bundled Mozilla roots (`runtime/README.md`, "Registry TLS trust"). A running pull shows in its image's row (matched by the normalised reference, `alpine:3.19` ≡ `docker.io/library/alpine:3.19`): Pulled and the row actions give way to a short status (Resolving, Pulling 45 / 120 MB, Extracting), a progress bar and a Cancel pull icon button; a reference not yet listed gets a temporary row at the top that becomes the real row on success and goes away on failure or cancel (a notification says which). Row icon buttons pull again and remove; Remove and **Prune unused** ask in a danger dialog, which also shows the runtime's refusal; [bulk delete](#bulk-delete) skips images a sandbox uses. Needs the `images` capability |
| Volumes | The host's volumes (`$NANOSB_HOME/volumes`; no sandbox needs to run): Name / Backing / Size·quota / Mounted in, with Browse (reveal the backing folder) and Remove icon buttons. The head shows "N volumes · size" after a successful read; a first read over 300 ms shows skeleton rows; nothing yet shows the empty state with **Create volume**; a failed read is an error banner with Retry (a [too-old runtime helper](#known-limitations) a warning banner). **Create volume** opens a dialog: Name (letters, digits, `. _ -`; a listed name is caught before sending), Backing *Managed* (the runtime owns the folder) or *Existing folder* (Choose folder; removing the volume leaves that folder in place), Quota (disabled: not supported in this build); errors stay in the dialog, success closes it with a "Volume … created" notification. Remove asks in a danger dialog; a volume a running sandbox mounts is refused there ([bulk delete](#bulk-delete) skips it). "Mounted in" reloads when a sandbox starts or stops |
| Secrets | The store of secret values (see [Environment variables](#environment-variables)): Name / Variable / the mask (*Value missing* when the secret store lacks it) / **Default** switch / **Used by** (a count, the sandboxes in its tooltip) / *Edit* and *Delete* icon buttons; **Import .env file**, **Add secret** and [bulk delete](#bulk-delete). The head says "N secrets · M default". Values are write-only. Provider keys stay in [Settings → Provider keys](#settings) |
| Environment | The store of plain variables: the same table with the value shown, **Import .env file**, **Add variable** and [bulk delete](#bulk-delete). The head says "N variables · M default" |
| Skills | The [skill store](#skills-page): Name / Description / Source chip / **Default** switch / *Update* (when a Refresh found a newer catalog version) / *Edit* and *Delete*; **Refresh**, **Catalogs**, **New skill**, **Add skills** and [bulk delete](#bulk-delete). The head says "N skills · M default" |
| MCP servers | The [MCP store](#mcp-store): Name / Description / Transport chip (Local, Remote) / Source chip / **Default** switch / *Edit* and *Delete*; **Refresh**, **Catalogs…**, **New server**, **Add servers** and [bulk delete](#bulk-delete) |
| Settings (gear) | [Settings](#settings): Sandboxes, Provider keys, Runtime & storage, Terminal & appearance, Keyboard shortcuts, About — a sub-navigation with *Find a setting* and one section at a time |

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
  (at most 30 s; past that it removes nothing and says "… is still stopping,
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
  The row's Remove stays open and busy too ("Stopping…" for a sandbox that
  is not stopped) and keeps a refusal in the dialog. One [notification](#notifications) reports
  the result, e.g. "2 sandboxes removed, 1 failed" with each failure's plain
  reason and each skipped row (success when nothing failed, a warning when
  some did, an error when none went; Copy details has the raw errors).
  Secret values never appear: rows and messages name the key and its sandbox.

### Window chrome

The app draws one 42 px bar itself (Variant A of
`desktop/design/sketches/toolbar-variants.html`), the same in full screen,
with our own window controls at its left end. Per platform:

- **Linux** (`tauri.conf.json`): no native title bar — `decorations: false`,
  `resizable`, minimum 900×600, native shadow.
- **macOS** (`tauri.macos.conf.json`, merged over it; `app.windows` is
  repeated whole because a merge patch replaces arrays): the native frame
  stays — rounded corners, shadow, native full screen — with
  `titleBarStyle: "Overlay"` (transparent title bar, content from y = 0) and
  `hiddenTitle`, dark `theme` and `backgroundColor` (the area behind the
  WebView and the full-screen reveal stay dark), minimum 900×600. AppKit's
  close / minimise / zoom buttons are hidden from Rust
  (`window_menu::hide_native_buttons`: `standardWindowButton(…).setHidden(true)`
  on the main thread through `objc2-app-kit`), at startup and again on every
  resize, since AppKit shows them again after full-screen transitions.

The controls are three 12 px dots in macOS order: close, minimise, zoom. They
are grey while the window is focused, take the traffic-light colours and their
glyphs (×, −, ⤢) when the group is hovered, and dim while the window is
unfocused. Close closes the window (the app quits; sandboxes keep running),
minimise minimises, zoom toggles maximised; ⌥-click or a long press on zoom
toggles full screen. Empty bar space and the separators drag the window and
a double-click there toggles maximised; the controls never drag. The calls
go through the Tauri window API with only the permissions they need
(`capabilities/default.json`: `core:window:allow-start-dragging`,
`-close`, `-minimize`, `-toggle-maximize`, `-set-fullscreen`). Keys have one
owner each: on macOS the app menu's own Window → Minimize (⌘M), Zoom and
View → Toggle Full Screen (⌃⌘F) items act on the window (the page never
handles ⌘M / ⌃⌘F); on Linux the page handles Ctrl+Shift+M / Ctrl+Shift+F.
⌘Q quits as before.

The rest of the bar, left to right: a separator, empty space, one centred
command group (≈680 px) that joins three controls — the project segment (see
[Workspace layouts](#workspace-layouts) → *Project switcher*) │ the search
segment (*Search sandboxes, files, /commands…*, ⌘K — it opens the command
palette) │ the icon-only split primary button (plus icon | chevron) at its
right end (plus: New sandbox, ⌘N, named by its tooltip and aria-label)
(chevron: *New sandbox ⌘N* and *Import sandbox.yml*, which opens the
[import sheet](#import-sandboxyml) over the current view) — then empty space
and the notifications bell. The bell lists this session's notifications as
cards (see [Notifications](#notifications)), with a dot while any is
unread; nothing is persisted. The runtime banners show below the bar.

### Notifications

One place for them (variant A of `desktop/design/sketches/toast-variants.html`,
sketch screen 5d). Every page reports through `notify({ tone, title, detail?,
action?, source?, raw?, subject?, link? })` (`desktop/src/notices.ts`;
`subject` is the sandbox or agent it is about, `link` a URL it carries); the shell's one toaster shows
it bottom right, 12 px from the right edge and just above the status bar,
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
was skipped, or an error card when the teardown failed).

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

The page follows Variant A ("Sidebar sections") of
`desktop/design/sketches/settings-variants.html` (sketch screen 7): a 220 px
sub-navigation on the left — *Find a setting* (filters the list, jumps to the
first matching setting and highlights it), the groups Sandboxes / System / App
with the rail's monochrome stroke icon per section (muted; the active one gets
the accent tint and indicator, like the rail) — and one section on the right
as cards of rows. Every row puts the label, with its help text under it, on
the left and the control (select, field, switch, segmented buttons, slider,
buttons or value) at the right end of the row; the keys table keeps its table
layout. The page is built from the `@nanosandbox/ui` kit
(`nsb-nav-list`, `nsb-section`, `nsb-card`, `nsb-row` and the kit's controls;
confirms are `nsb-dialog`). The selected section is remembered per viewer (`localStorage`).
Every choice is saved by the Rust core to `settings.json` (see
[Persistence](#persistence)).

- **Sandboxes** (the defaults; formerly *Sandbox defaults*) — what the New sandbox sheet starts with: default agent,
  default model per agent (from the provider catalog), vCPUs, memory, timeout,
  permissions (`default` / `accept-edits` / `allow-all`, the levels
  `/add --permissions` takes) and the project (*Last used*: the toolbar's
  selection, else the focused pane's or the most recent project; *Ask*: none
  unless the toolbar has one selected). Blank resources use each agent's
  built-in values. vCPUs, memory and timeout follow the [field
  validation](desktop-ui.md#field-validation) rules (vCPUs up to the host's
  CPUs, memory up to its RAM in 0.5 GB steps): an invalid value shows its
  reason under the field and is not saved. The sheet can override every value per sandbox, and doing
  so never changes the saved defaults. *Reset to built-in defaults* clears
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
  so every stored key and secret then shows *Missing*) and **Import from
  Keychain** (the one-time import's result and its retry). A store that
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

**Choosing per sandbox.** The New sandbox sheet's **Secrets & variables** row
and the sandbox panel's Env sheet are one picker (`nsb-entry-picker`) with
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
sets the sandbox's env file (read when it starts). The sheet's fields
scroll inside it; its header, the `/add` line, any error (a long one
scrolls in its own box) and Cancel / Create stay in view. The fields never
get shorter than 160 px: on a window too short for that, the sheet stops
shrinking and the window behind it scrolls instead. The sheet's Create sends the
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
with the sandbox (`/kill`, `/destroy`, Remove, *Remove stopped*, `/gc`);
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
(`entry_migrate.rs`), right after the one-time Keychain import, whatever its
outcome (a value a partial import left only in the Keychain moves without it
and shows as *Value missing*): an app-wide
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
again when the move finishes. After the move the Keychain import no longer looks for
`env:*` / `sandbox:*:*` accounts. **Downgrading the app after the move is
not supported**: an older app sees no app-wide variables and refuses the
version 2 sandbox files.

Changing a running sandbox's variables. The runtime's `restart` re-boots the
sandbox's stored config, which cannot take a new environment, so a change is
saved (pending: "Saved. Applies when you recreate the sandbox.") and applied
by **Apply and recreate** (`sandbox_recreate`), after a confirm ("The sandbox
stops and is created again with these variables. Its terminal session
restarts; its project branch and committed work are kept. A headless sandbox
runs its saved prompt again on that branch."). It checks the
saved request, credentials and variables first, then kills the sandbox and
tears its project clone down (uncommitted changes are auto-committed and the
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
  [Folder](#project-as-git-repo-or-folder) sandbox is never refused for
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
saved before one failed. A clone whose branch the agent deleted, or whose
fetch failed, is kept (its path and the reason are in the error) and the mount
keeps its state for a retry; the other sub-repos of a multi-repo project are
still saved and removed. A single-repo deferred `/sync` fetches and records
the clone's own deferred name, like a multi-repo one (it used to pick a `-2`
name the clone lacked and fail); a clone moved off that name is not synced
("not synced: the clone is on main instead of nanosb/<id>").

A kill or teardown failure is returned (the clone is kept
and nothing is recreated); an old supervisor still running after 15 s gives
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
  confirm for the ticked skills together, says "Used by N sandboxes").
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
  Delete asks first in the danger dialog, which starts "Used by N
  sandboxes." when `skill_usage` names any (left out when none does or it
  can't be read); the bulk delete's confirm does the same for the ticked
  skills, each sandbox counted once.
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
`.goosehints` or `CONVENTIONS.md`, when it exists) ("Set by sandbox.yml").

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

#### Skills in the sandbox panel

The sandbox panel's **Skills** section, below Changed files, and the
Sandboxes drawer's **Skills** tab are one component
(`desktop/src/components/nsb-sandbox-skills.ts`, sketch 3f / 3g) around the
skill picker (`nsb-skill-picker.ts`), which the New sandbox sheet's Skills
group uses too. It reads `sandbox_skills_get` and the store
(`skills_list`):

- Every store skill is a row: a checkbox (ticked = the sandbox uses it: a
  default it does not exclude, or one it picks), the name, a `default`
  chip, the description. The head counts the ticked ones ("Skills 2").
  Unticking a default records it in `excluded`; ticking a skill that is no
  default records it in `picked` (`desktop/src/skill-picks.ts`, the TS
  mirror of `skill_store::effective`; Rust stays authoritative).
- **Add skills** opens the Add skills sheet in sandbox mode: a skill the
  store has can be ticked (Installed tab, or its catalog row), the others
  are added to the store first; every skill it answers is ticked here
  (staged). Its one notification says "Picked N skills".
- Ticks are staged, never saved by themselves: the bar "N changes not
  applied" with **Discard** (back to the sandbox's picks; off when only the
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
  lists its skill files read-only, "Set by sandbox.yml". An agent with no skill files (the oh-my agents) says
  "This agent can't use skills yet" and its boxes and Add skills are off.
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

The New sandbox sheet's **Skills** group (after Secrets & variables) is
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
read-only in the app ("Set by sandbox.yml"; an import that creates or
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
transport, default, changed_ms}`; `settings_set` refuses any change under
`mcp` (only the page's commands change it).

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
chip, the Default switch, Edit and Delete (the confirm names the sandboxes
using it; they drop it from their picks, their config keeps it until
Apply); bulk delete. **New / Edit** (`nsb-mcp-dialog`): Name, Description,
Local/Remote, command and args or URL, env or header rows each with a
Secret toggle, Default for all sandboxes. **Test connection** (Remote only,
`mcp_test`): the app sends MCP `initialize` (then `tools/list`) to the URL
with the headers, secrets resolved from the store, within 8 s, and shows
the server's name, version and tool count, or the error (unreachable,
HTTP 401/403 "refused the credentials", "not an MCP endpoint"). Nothing is
stored, and a Local server is never started on the host.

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
  header: on first use the agent gets a 401 asking for a Bearer token,
  finds the server's OAuth metadata and prints a sign-in link, which the
  app opens on the host. **Test connection** recognises them (a 401 with
  `WWW-Authenticate: Bearer …`, or `/.well-known/oauth-protected-resource`
  at the server's origin, when no `Authorization` header is set) and says
  "Reachable. Signs in with OAuth…" instead of an error.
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
  transport: an `sse` server is left out of their config and its row says
  so.
- **sandbox.yml** — an imported sandbox keeps its `sandbox.yml` servers as
  read-only rows ("sandbox.yml" chip) and the store's defaults excluded; a
  store server with the same name as one of them can't be ticked and is
  refused. A sandbox not created in the app shows only its sandbox.yml
  servers.
- Deleting a sandbox deletes its record; a restart or start after an Apply
  clears "Restart to load changes".

The panel: the sandbox panel lists the sandbox's MCP servers in its own
**MCP servers** section below Skills (`nsb-sandbox-mcp`, the same staged
ticks, Apply and restart dialog), and its **MCP N** chip opens the same
section in a sheet (replacing the earlier read-only "from sandbox.yml"
list); the Sandboxes drawer has an **MCP** tab; both and the New sandbox
group use the same picker (`nsb-mcp-picker`) and stay in step through the
`nsb-sandbox-mcp-changed` window event.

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
- **One-time Keychain import** (`keychain_migrate.rs`, the only user of the
  `keyring` crate). Earlier versions kept these values in the macOS Keychain
  / Linux Secret Service (service `ai.nanosandbox.desktop`). On the first
  launch with the new store the app reads, in the background, every account
  it knows about — the catalog's and the added provider key names, and,
  before the [move to the stores](#moving-to-the-stores), every secret
  app-wide variable in `settings.json` and every secret in version 1
  `sandbox-env/*.json` — and copies the ones the store does not hold yet
  (macOS may ask one last time for each entry). The keychain is read with no
  store lock held, so the app keeps reading and saving secrets while a prompt
  waits; one short write then adds only the accounts still absent (a value
  saved meanwhile wins). While it runs, Settings → Provider keys and the New
  sandbox sheet say "Importing your saved keys…" and refresh when it ends,
  and a sandbox create waits for it (up to 10 s) so keys still being
  imported count as found. No keychain at all (Linux without a Secret Service
  or D-Bus) is a quiet "nothing to import", not a failure. The outcome (names
  only) goes to `secrets.migrated`, so it is not retried on every launch; the
  app never reads the keychain again unless you press **Import from
  Keychain** in Settings (the retry after a failure, which is also reported
  once as a notification). The keychain entries are not deleted; remove them
  with Keychain Access if you like. An unreadable store stops the import
  before anything is read (no marker is written, so it runs after a Reset).

#### Provider keys: security

- Key **values** never cross IPC toward the WebView: every DTO carries names
  and sources only (a serde test checks a value is absent). A value travels
  only the other way, once, from the *Set key* password field to Rust, which
  writes it straight into the [encrypted secret store](#secret-store).
- The app never logs a value and never writes one to a plain file
  (`settings.json` holds no secret). It reads them from the store only when
  it resolves a key, and passes them only into the sandbox being created.
- The store sits behind a `SecretStore` trait; tests use the in-memory fake
  or a vault in a temp dir, and building the real keychain reader (the
  one-time import) in a test build panics, so no test can touch the real
  Keychain / Secret Service or `~/.nanosandbox`.
- Only provider key names the catalog knows, or that the user added (Add
  key), can be saved, removed or imported. `settings.json` keeps an added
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

The Workspace bar (`nsb-ws-bar`, `desktop/design/sketches/ws-bar-variants.html`)
has, on the left, a **Tabs | Grid** segmented control and **Show hidden (n)** (eye-off icon)
(a menu of the hidden panes; off when none is hidden), and on the right one
icon that shows or hides the [sandbox panel](#sandbox-panel) (same as `/mcp`).
Zoom is on each pane's header (and ⌘⏎); while a pane is zoomed the bar keeps
its layout lit, and picking Tabs or Grid ends the zoom. Tabs | Grid
picks how the visible panes show; the choice is kept in the Rust store with
the focus and zoom, sent in every workspace snapshot, set with `layout_set`
and saved in `workspace.json` (`layout`). A workspace that starts with no
panes opens in Settings → Terminal & appearance → *Default workspace layout*.

- **Tabs** (the default; the TUI's `render_tabs_and_panel`) — a 28 px tab
  strip under the toolbar with one tab per *visible* pane (status dot, bold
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

**Project switcher.** The toolbar's project pill (folder icon, bold project
name, violet `⎇ <branch>`, chevron), right after the window controls, opens
the project menu: a *Filter projects…* field, *All projects* with the total
sandbox count, the *Recent* projects (`recent.json`; each with its current
branch and sandbox count, `⎇ main · 3`, or `—`; the branches are read with
`project_pills` when the menu opens) and *Open folder ⌘O*. ↑/↓ (Tab stays in
the menu), Enter and Esc work; an outside click closes it.
Selecting a project shows only panes whose project is that folder (the others
keep running, just not placed; ⌘1–9 and the tabs count the shown ones) and makes it New
agent's default project; *All projects* clears it. The branch is the folder's
own checked-out branch (omitted when the folder is not itself a git repo). The
selection is saved in `workspace.json`.

### Sandbox panel

The panel beside the panes (`nsb-ws-drawer`; variant C of
`desktop/design/sketches/panel-variants.html`, the binding sketch for it)
follows the focused pane (in Tabs, the active tab) and works across the
splitter's 260–560 px:

- **Summary card** — status dot (the sandbox's state, else the pane's
  connection), name, model chip, uptime and **More** (the kit's `nsb-menu`:
  *Restart* — `sandbox_action restart`; *Stop* — confirmed in an
  `nsb-dialog`, then `sandbox_action stop`; *Kill* — the Workspace's kill
  confirm, i.e. `pane_kill` with the clone teardown; *Open in Sandboxes* —
  the Sandboxes view with the sandbox selected; *Copy name*). Then the
  project and the branch chip, and the **CPU** and **RAM** meters
  (`nsb-progress`) from the live metrics feed: the Workspace reports the
  panel's sandbox (`nsb-panel-sandbox`) and the shell subscribes it with
  `metrics_subscribe` while the Workspace shows (the Sandboxes view's rows
  otherwise). `MetricsEvent.mem_total_bytes` is the protocol's
  `memory_total_bytes` (0 when the runtime does not say: RAM shows the used
  size alone). The meters are hidden when the runtime lacks the `metrics`
  capability; they show the metrics as they arrive even before the sandbox's
  Sandboxes row is loaded. Last, the counts **Env N** (the sandbox's own and inherited
  variables, each name once; `sandbox_env_get`), **MCP N** (the store servers it uses plus its
  `sandbox.yml`'s, `sandbox_mcp_get`) and **Snapshots N** (`snapshot_list`; only with the
  `snapshots` capability), each the kit's interactive chip
  (`nsb-chip interactive`, a button) opening an `nsb-sheet`: Env (below), the
  sandbox's [MCP servers](#mcp-servers-per-sandbox) (the MCP picker with
  Apply), and the Sandboxes drawer's Snapshots tab
  (its Restore and delete confirm in the panel; "Loading…" until the
  sandbox's row, and so its state, is known).
- **Changed files** — `pane_changed_files`: `git status --porcelain -z` (raw,
  unquoted paths, so non-ASCII and quoted names get counts and previews) of the
  pane's project clone with +/− line counts from `git diff --numstat -z
  --no-renames HEAD` (an untracked text file counts its lines; a binary or
  unreadable file shows none; the counts never fail the list), all through
  the hardened `nanosb_host::gitcmd::host_git` with `--no-ext-diff
  --no-textconv` and literal pathspecs. A click on a file shows its first 40
  diff lines inline (`pane_file_diff` → `FileDiff { lines, truncated,
  binary, folder }`; git's output is streamed and git is stopped once the
  preview has its lines or after 256 KiB, so a huge diff is never buffered: the hunks from the first `@@` on, `+` green, `−` red; an
  untracked file as `+` lines, read without following symlinks and at most
  1 MiB; an untracked folder says "Folder: no preview"); a second click hides
  it, and an answer that arrives after a refresh is dropped. Only a path `git status` lists is read. A
  pane with no project clone says so; a [Folder](#project-as-git-repo-or-folder) pane says "Works
  directly in the folder: nothing to review." (no list, no refresh; its
  summary shows a `folder` chip instead of a branch, and **Diff** is off).
- **Skills** — below Changed files: the [Skills section](#skills-in-the-sandbox-panel)
  (not for a create that failed).
- **Actions bar** (fixed at the bottom) — **Diff** (`pane_diff`, into the
  Workspace's output area), **Upload** (above), **Env** (the Env sheet) and
  **Shell** (focuses the pane's terminal: the desktop has no separate shell
  session; the pane's terminal is the sandbox's exec PTY; disabled on a
  headless pane, "Headless sandboxes have no shell"). Under 300 px the
  bar shows icons only, each with an `nsb-tooltip` and an accessible name.

The **Env sheet** (`nsb-panel-env`) is the [sandbox picker](#environment-variables)
(`nsb-entry-picker`) on what the sandbox uses: a tick is saved at once
(`sandbox_picks_set`) and applies when the sandbox is recreated — the sheet
says "Saved. Applies when you recreate the sandbox." with **Apply and
recreate** (`sandbox_recreate`, confirmed first; the Workspace then focuses
the new pane; off with the reason under it when it can't run), and
**Changed since start** when an entry it uses was edited after it started.
*Load .env file* / *Remove* set or clear its env file
(`sandbox_env_file_set`). A failed save is a [notification](#notifications)
and the ticks go back. The **Env N** count is the number of variables it
uses. A sandbox the app did not create shows a note instead of the picker.

### Project as: Git repo or Folder

The sheet has no step labels: its fields are in titled groups, top to
bottom (the Tab order follows): **Agent** (the cards, Model) · **Project**
(the folder, Project as, Branch) · **Run** (Mode, the Prompt in Headless,
Name, Permissions) · **Resources** (vCPUs, Memory, Timeout, each with its own
label) · **Credentials** · **Secrets & variables**. The groups scroll inside
the sheet; the header, the `/add` line, the error box and the buttons stay
in view, and ⌘↵ creates, Esc closes. Every line is aligned (the skill's
§3a, checked by `e2e/sheet-align.spec.ts` at 1180 and 560 px, also for the
panel's Env sheet): Project and *Choose folder*, Timeout and its unit share
one height and centre; *Edit*, *Open Provider keys* (on its message's line),
*New secret* / *New variable* and *Load .env file* are centred on their line
and end on the section's right edge; titles, labels, the picker's tables and
the Credentials box start on one left edge. **Resources** is one line ("2 vCPU ·
2 GB · no timeout") with **Edit** (which opens the fields and focuses vCPUs)
until it is opened, and opens by itself when a value breaks its rule, has a
note (an adjusted saved memory, less free than asked) or differs from the
defaults (Settings → Sandboxes, else the agent's own); once open (by Edit,
by itself, or by typing in it) it stays open for this sheet, so a field
never hides while it is typed in; closed, its fields stay in the page,
hidden and out of the Tab order. The text fields that commit on `change`
(Model, Project, Branch, Prompt, Name) bind their value without `live()`, so
a render while one is typed in (an `agent_check` answer) never puts the last
committed value back. **Project** is
an `nsb-combobox` (recent projects as suggestions) with **Choose folder** next
to it: the system folder picker (`@tauri-apps/plugin-dialog`
`open({ directory: true })`, starting at the current project); the chosen path
fills the field and gets the same `project_status` check as a typed one, so
Project as follows it as below. A cancelled pick changes nothing.

Once the New sandbox sheet has a project, **Project as** (`nsb-segmented`)
picks how the sandbox works on it (`NewAgentReq.project_mode`, `"git"` |
`"folder"`; serde default `"git"`, so older callers and saved requests are
Git; saved with the creation request, so a recreate keeps it):

- **Git repo** — the project is cloned (`git clone --local`) and the clone,
  on its `nanosb/<id>` branch, is what the sandbox mounts at
  `/home/developer` (`nanosb_host::agent::deploy_plan_with_clone`: the
  workspace mount is `ProjectMount::worktree_base`, also for a multi-repo
  clone base or a plain folder's copy), so the folder changes only through
  `/sync` / `/apply`; review, `/discard` and teardown work on that clone
  (Branch shown). Disabled, with
  the tooltip "Not a git repository", when the project's status
  (`project_status`) is `no git`.
- **Folder** — the agent works directly in the folder: no clone, no branch
  (Branch hidden; help: "The agent edits files in this folder directly.
  Nothing is copied, and there is no branch to review."). `prepare` keeps the
  project (path, mount point `/home/developer`) and sets the runtime config's
  existing `workspace_mode: shared`; `nanosb_host::agent::create_agent` skips
  the project mount for a shared workspace (`create_project_mount`: no clone,
  no branch; the host writes nothing into the folder), so the deploy plan
  mounts the folder itself read-write at `/home/developer`. The agent-state
  mounts nested under the home (`.claude`, `.nanosandbox`, …) need mount
  points, so the guest may create those empty directories in the folder. No runtime or protocol
  change; the TUI's own create path (`setup_project_mount`) is unchanged.

The default follows the folder: Git repo for a git repository (one or several
repos), Folder otherwise, until Project as is picked by hand; a new project
picks again. A folder that is not a git repository is always worked on in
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
  sandbox `<agent>-<8 hex>` (the placeholder says "automatic (claude-…)");
  a typed name follows the name rule (`RULES.name` / `validation::name`) and
  one in use shows "A sandbox named <name> already exists" under the field
  (from `agent_check`).
- **vCPUs / Memory** start at Settings → Sandboxes, else the agent's own.
  Switching the agent moves only the fields not typed in this sheet: a value
  typed here (valid or not) stays as typed.
- **Timeout**: a number with a unit (*seconds* / *minutes* / *hours*;
  placeholder "No timeout" = none). The request still sends seconds
  (`timeout_secs`); a saved default shows in the largest unit it is a whole
  number of (7200 → 2 hours, 90 → 90 seconds). Another unit keeps the same
  time when it converts exactly (90 seconds → 1.5 minutes, `convertTimeout`),
  else the number stays and the unit is what changes. Seconds take the
  timeout's rule (integer ≥ 1); minutes and hours take a decimal that comes
  to whole seconds, at least 1 second, the maximum in that unit
  (`RULES.timeoutIn`, `wholeSecondsError`; Rust checks the seconds).
- **Permissions** in plain words, with one line of help for the selected
  level: *Ask first* (`default`), *Accept edits* (`accept-edits`), *Allow
  everything* (`allow-all`). In Headless the runtime always allows everything
  (`Permissions::effective(auto_mode)`; `prepare` also sets `AllowAll` when
  none is picked), so the select is off and shows *Allow everything*, its
  help says "Headless runs always allow everything: no one is there to
  answer.", the request sends no level (the `/add` line has no
  `--permissions`), and the Interactive choice comes back with Interactive.
- **Mode → Headless** says under it that the run needs a provider key (there
  is no sign-in) and that its output shows in the pane as a read-only log.
- **Branch** (Git repo) placeholder: "new branch, named automatically".
- **Project** starts empty when Settings → Sandboxes → Project is *Ask*
  (the shell passes no project, and the sheet's own fallback to the most
  recent project honours it too).
- **Credentials** (it replaces the *Provider keys* row): what the core
  resolved for the agent, its model and the mode — `agent_check`'s
  `CreateCheck.credentials` (`new_agent::credential_status`:
  `credential_keys(agent, model)`, so OpenCode with `openai/…` needs
  `OPENAI_API_KEY`, Goose's bare model collapses to `OPENROUTER_API_KEY`, an
  OAuth-only model needs none; each key with where it is found, names only;
  whether the agent signs in in an interactive terminal; Create's refusal;
  why the secret store can't be read). The row renders only that
  (`credentialState` in `desktop/src/new-agent.ts`), in this order:
  "Checking…" right after the agent, model or mode changes (also when the
  catalog changes the model) and on opening (the last answer is dropped;
  Create and ⌘↵ wait; an answer that takes over 10 s is given up on and the
  row says "Checked again when you create the sandbox."); Create would
  refuse → an error box "Needs one of: <the model's keys>" (plus "The secret
  store can't be read: <why>." when it can't) with **Open Provider keys** and
  Create blocked with Create's own message; no key applies → "This agent
  needs no provider key with this model."; keys found → "Uses <KEY>" and its
  source: "from this computer's environment", "from your login shell",
  "saved in the app (Settings → Provider keys)", "from this sandbox's
  variables or env file" (an entry it picks, its env file), "from a default
  on the Secrets / Environment page"; none found and the store can't be read
  → "The secret store can't be read: <why>. Saved keys show as missing until
  it is fixed or reset." (also when the sandbox's entries can't be resolved:
  `credential_status_unresolved`); none found, an agent that signs in → "No
  key set. You sign in, or set a key, inside the terminal.". **Open Provider
  keys** shows Settings (which replaces the sheet) and keeps the form
  (`nsb-keep-sheet`, in Headless with the Interactive permission choice): the
  next plain New sandbox in this app session starts from it; a New sandbox
  opened with a prefill (a recent project, a pane's project) starts fresh and
  drops it.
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
- **The `/add` line** stays copyable when the form holds something `/add` has
  no flag for, and a line under it names what is left out: vCPUs or memory
  other than the agent's own, and secrets & variables picked (or left out)
  here ("Not in the /add line (no flag for it): vCPUs, memory"). A form with
  no `/add` line at all (Folder, a value with spaces) still shows only its
  note, with Copy off.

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
  a folder the app can't list: "Can't read this folder" (`Conflict`). Shown
  under Project.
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
- **vCPUs / Memory** over what running sandboxes leave of the admission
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
the TUI's `/restart` and `nanosb restart`).

`/add` has no flag to choose Folder mode for a git repository (a git
repository always gets a clone; a non-git folder is always used in place),
so for a git repository in Folder mode the sheet's command line shows "Can't
be expressed as a single /add line: /add always works in a git clone of the
project".

A Folder pane (`Pane.folder`, saved in `workspace.json` as `folder`) has no
clone: `/kill` and a recreate stop the sandbox and never touch the folder;
`/sync`, `/apply` and `/discard` answer "… doesn't apply: <pane> works
directly in <folder>, so there is no clone or branch. Its changes are already
in the folder."; `/mounts` lists the folder's `RW` mount. *Apply and
recreate* is allowed (`check_recreate` accepts Folder with no pane clone or
branch: the work is the folder itself) while the Git cases keep their
refusals. The folder is recorded as a recent project like a clone's source.

### Start-up progress

A pane created by New sandbox (or `/add`) lists its start-up steps while the
agent is created: **Cloning project** (with a project, Git repo only) · **Preparing
sandbox** · **Checking resources** · **Image** · **Root filesystem** ·
**Network** · **Starting microVM** · **Guest boot** · **Starting agent**
(interactive agents) · **Attaching terminal**. The steps appear one by one
as they run: the steps done and the one running are listed; steps still to
come are not. Each step has a 16 px state icon (check = done, the kit
spinner = running, a red x = failed) and its time right-aligned (`1.2 s`;
the running step's time ticks).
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
| Oh My Codex | `omx --direct resume --last …` (omx drops `--direct` and passes the rest to codex) | `omx --direct resume <id> …` |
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

SQLite stores are opened read-only (never written) with a 200 ms busy
timeout. Conversations without a user message (an agent started and left)
count for neither the picker nor the continue flag, so an OpenCode database
alone, or a Gemini chat holding only its `<session_context>`, no longer
continues anything. Goose keeps its may-continue rule: its database file is
enough on the host, and its wrapper asks goose in the guest.

The workdir is `config.json`'s `workdir` (default `/home/developer`). The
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
on a new one; Aider never continues one. **Remove** deletes the sandbox
folder and the conversations in its `state/`; Crush's, in the project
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
starts. The next open continues the latest again. The old conversation
stays on disk, so the agent's own resume picker still lists it.

#### Conversations

The pane menu's **Conversations** (an agent pane that can resume one by
id, `resume::can_resume_by_id`) and the stopped view's **Choose
conversation** open a kit sheet (`nsb-conversations.ts`, sketch 1f):
*Conversations* with **New conversation** at the top right, the note
"Switching restarts the agent in this pane. Your current conversation stays
saved." ("Resume starts the sandbox on that conversation." for a stopped
pane), then one row per conversation from `pane_sessions` (`SessionList`:
`sessions` newest first, at most 200; `current`; `supported`): its title
(one line, at most 80 characters; *Untitled* without one), a *Current* chip
on the one the pane runs (best effort: the id it resumed, else the newest
in the store's order; the app never compares its clock with the store's), the
time ("3 min ago", "yesterday", "Dec 3") and the message count when the
store keeps one, and **Resume** at the row's right end (off on the current
one). It loads with skeleton rows and says "No saved conversations in this
sandbox yet." when there are none, or "Couldn't read the agent's saved
conversations. Try again." when its store could not be read (`SessionList.readable`
false). Resume closes the sheet and reopens the
terminal on that conversation (a stopped pane: starts its sandbox on it).
Titles are your own text: the app shows them and never logs them.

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
soon as the sandbox's `state.json` is terminal or a `starting` state's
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
`pane_retry`, `commands/agents.rs` `retry_create`), **Show log** and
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
`supervisor.log`. The pane shows the same centred view as a failed start: a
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
"[sandbox stopped]". Once the sandbox has stopped (waited for up to 30 s,
`REQUESTED_STOP_GRACE`) the pane is `Stopped` — **Stopped**, or **Failed**
only when `state.json` records a start failure: the exit a requested stop
causes (137 / 143 when it ends in a kill, an `error` state) is not a failure
and quotes no VM lines (`stopped::status` with `requested`; an unrequested
exit keeps the rule above); a sandbox still stopping after 30 s says so.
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
requested stop). While a pane restarts or stops it offers no Reconnect and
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
only when it saves a git clone: `/kill` or the pane's Kill, Remove, and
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

The header chip always has short state words — **Starting**, **Live**,
**Exited 3**, **Disconnected**, **Failed**, **Stopping**, **Stopped** — and never shrinks;
the detail is in the body and the chip's tooltip, never a cut-off message.

## Import sandbox.yml

*Import sandbox.yml* in the toolbar's New sandbox chevron menu or the ⌘K palette (an *Actions* row; the Sandboxes page has no button for it), or a `.yml`/`.yaml` file dropped
on the page while no sandbox drawer is open — the drawer's Files tab takes
drops) deploys a manifest exactly like `nanosb apply -f <file>`. An
entry's `project:` folder is **mounted directly**, unlike *New sandbox*'s Git
repo mode and `/add --project` (like Folder mode: `nanosb apply` sets up no
clone and no branch, whatever `workspace.mode` says; decision L3 keeps it so),
so its agent edits that folder and `/sync`, `/apply` and `/discard` don't
apply:

- **Preview first.** The sheet lists every entry (sorted by name): agent and
  model or image, interactive / auto mode, project, vCPUs and memory, MCP and
  skill counts, env key **names** (from `env:` and `env_file` — values never
  reach the page), and mounts. Relative `project`, `env_file` and mount paths
  resolve against the file's directory, as in the CLI (the sheet says which
  directory). Each entry shows its own validation error; like `nanosb apply`,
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
use ⌘K / Ctrl+Shift+P, or click the toolbar's search field); type the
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
| `/discard` | **Confirm** (clone path, base commit), then reset the clone to its base: in the guest over the protocol `exec` verb when the runtime has it, else a hardened host `git reset --hard` |
| `/mounts` | The clone's mount (`RW host → /home/developer`) and its source repos |
| `/logs [n]` | Opens the Sandboxes view on the focused pane's sandbox, Logs tab, starting with its last *n* lines (default 50, at most 2000) |
| `/stop`, `/restart`, `/pause`, `/resume` | Lifecycle of the targeted pane's sandbox |
| `/disk` | Sizes of `$NANOSB_HOME/{clones,sandboxes,sessions,bundles,images}` |
| `/gc --dry-run` | The stopped sandboxes **the app created** (New sandbox, `/add`, an import that created or recreated it — including ones whose panes were since killed, closed or hidden, and only while the sandbox dir is still the one the app created: same inode, birth time and `state.json` `started_at` as when it was created) whose state directory `/gc` would remove: sandbox, directory, size. Same scan as the TUI's `/gc` and `nanosb gc` under `$NANOSB_HOME/sandboxes` with its fail-safe liveness (only dirs proven dead: stopped, crashed or never started), filtered to the app's created set. A line says how many other stopped sandboxes, not created by the app, are left alone (`nanosb gc` is the host-wide cleanup). Nothing is removed |
| `/gc` | **Confirm** listing every sandbox and directory it will remove (and any pane still open on one), then scans again and removes only those still created by the app (fingerprint matching) and still proven stopped, with a per-sandbox result row. A sandbox opened in a pane after the confirm is kept ("opened in a pane after confirm"). A pane the confirm named that is open on a removed sandbox closes and its project clone is torn down (work fetched back first). Sandboxes the app did not create are never listed or touched, even when stopped; clone trees are never removed |
| `/projects` | The TUI's registered projects (`~/.nanosandbox/projects.json`) and the app's `recent.json`, as one list |
| `/projects forget <path>` | Removes the project from both lists; the toolbar's project menu refreshes |
| `/project` · `/project <n\|path>` | The active project and the list / register the project (like the TUI) and select it in the toolbar's project menu |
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
  View → Toggle Full Screen; this release does not rebuild the menu), and `/`
  (palette outside a terminal).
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
| App binary `nanosb-desktop` (release, frontend embedded, stripped) | ≤ 25 MB | 20,423,440 B (19.5 MiB), macOS arm64, release dry run 2026-12-16; earlier 12,887,520 B (12.3 MiB), macOS arm64 (`--features tauri/custom-protocol`, as `tauri build` builds it; 12,826,240 B as signed in the `.app`) | **Met** (macOS). Raised from 15 MB: the app grew with the stores, MCP and the startup screen |
| App binary `nanosb-desktop`, Linux x86_64 (release, stripped) | ≤ 25 MB | 22,813,808 B (21.8 MiB), release dry run 2026-12-16 | **Met**. Raised from 15 MB after the first Linux build; reducing it (dependencies such as SQLite, the HTTP/TLS stack, the vault crypto) is open |
| Installer, macOS arm64 `.dmg` incl. runtime sidecars | ≤ 40 MB | 27,318,752 B (26.1 MiB); the `.app` is 58.0 MiB unpacked | **Met** — sidecars taken from a locally installed 0.3.0 runtime (`scripts/desktop/bundle-sidecars.sh ~/.nanosandbox`), ad-hoc signed |
| Linux `.deb` / `.AppImage` | — | not built locally | Not measured |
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
  cargo test -p nanosb-desktop --test e2e_vm -- --ignored --nocapture
```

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
  Rust functions above, the e2e test and Playwright on the mock IPC. `/kill`
  of a pane with a project clone (clone teardown) was not run live.

## Known limitations

- **Conversation resume not run against real agents.** The store paths, the
  continue flags and the no-session behaviour were read from the agents'
  sources (goose 1.57 `session list`, gemini-cli 0.70's project registry,
  omo's session manager, omx 0.22.15) and docs. OpenCode is detected by its
  database file only (it starts fresh when there is none to continue); a
  Goose pane only says it may continue (goose's own check decides). A
  resume that fails at start falls back to a new conversation once.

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
  restart the runtime helper to update it.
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
  is provably gone — stopped, crashed (non-terminal state, unchanged for 10
  minutes, and started before the last boot or its PID no longer exists), or
  never started (no `state.json`, no socket, no fresh admission marker, unchanged
  for 10 minutes); an unparseable `state.json` or a young dir is kept. A dir
  kept that way but known dead is removed explicitly with `nanosb rm <name>`.
- **`/destroy` and older panes.** Panes restored from a `workspace.json`
  written before the app recorded which agents it created count as attached,
  so `/destroy` keeps them (use `/kill`).
- **An import cannot be cancelled** once Apply starts (each entry waits up
  to 5 minutes for its sandbox to run).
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
