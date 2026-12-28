# Updating the desktop app and its runtime: analysis

Status: **U1–U3 implemented** for 0.4.0 (section 7; `updater.rs`, the
manifest job); U4 (a real update test on macOS and AppImage) is open, and
Windows has no in-app updates yet. Date: 2026-12-16.
Builds on [the install and runtime plan](2026-12-15-install-and-runtime-management.md)
(Phase 2: "Tauri updater switching runtime versions when idle"). File
references point at branch `claude/install-phase0` (commit `718cc14`).

Out of scope here: `nanosb self update` (CLI, Phase 1), the SDK provisioner,
Linux arm64 / Intel Mac builds.

---

## 1. What exists today

| Piece | State on `claude/install-phase0` |
|---|---|
| App version | `tauri.conf.json` `0.3.0`, rewritten from the `v*` tag in `release.yml`; same `VERSION` as the CLI and runtime |
| Runtime version | Always the app's own (`runtime_mgr::APP_VERSION`); the bundle carries `nanosb-runtime`, `gvproxy` (sidecars), `libs/`, `guest-bin/` (resources) |
| Runtime install | `bundled::install` copies the bundle into `$NANOSB_HOME/desktop/runtime/<version>/` (staging dir → `installed.json` → rename). A complete folder is left alone. Versions sit side by side |
| Helper | Detached (`setsid`) `nanosb-runtime serve` on `desktop/helper.sock`, `NANOSB_RUNTIME_DIR` = the version folder; outlives the app |
| Helper swap | `runtime_sup::check` replaces an **older** helper with the app's version **only while no sandbox runs** (decision R2); otherwise it keeps talking to the old one (protocol range `1.0.0 ≤ v < 2.0.0`) |
| Sandboxes | Each supervisor is a separate `setsid` process started from its version folder; stopping the helper does not stop them (`helper_stop.rs`) |
| Prune | Other version folders are removed once the helper answering is the app's version **and no sandbox runs at all** |
| Startup screen | Already knows `LaunchReason::Update` (the app's folder is missing and another version's exists) and shows the install step with a progress bar |
| Updater | **None.** No `tauri-plugin-updater`, no signing key, no `createUpdaterArtifacts`, no update manifest |
| Release | `v*` tag → `.dmg` (macOS arm64), `.deb` + `.AppImage` (Linux x86_64), `install-desktop.sh`, `checksums-desktop.sha256`. Ad-hoc signed, no notarization (decision 5.2) |
| Desktop installer | `install-desktop.sh`: macOS `.app` → `/Applications` (if writable) else `~/Applications`; Linux AppImage → `~/.local/share/nanosandbox-desktop/` (or `.deb` via apt) |

So the whole "runtime side" of an update already works when a user installs a
newer app by hand: the new app copies its runtime into a new folder, the old
sandboxes keep running on the old folder, and the helper switches once nothing
runs. What is missing is getting the new app onto the machine.

---

## 2. The main decision: one update or two?

### Option A — the runtime follows the app (recommended)

One version for both. An app update **is** a runtime update: the new app
brings its runtime in the bundle and installs it into a new version folder on
its first launch (the code that exists).

- One artifact, one signature, one compatibility pair to test (app N ↔ runtime N),
  plus the cross-version pairs that already exist anyway (new helper ↔ old
  supervisors, new app ↔ old helper still running).
- A runtime-only fix ships as a patch release of the app (`0.4.1`). The app is
  ~15 MB plus the runtime (~90 MB in the bundle), so a patch costs one full
  download. Acceptable at our release rate.

### Option B — the runtime updates on its own

The app downloads `nanosandbox-runtime-<os>-<arch>.tar.gz` (the SDK bundle)
into `desktop/runtime/<v>/` independently of the app version.

- Smaller downloads for runtime fixes, and runtime fixes without an app restart.
- But: an N×M matrix (any app with any runtime), a second signature/verify
  path, a second "which version am I on" UI, and `APP_VERSION` stops naming
  the runtime. The bundle already in the app becomes dead weight or a
  fallback.

**Recommendation: A.** Revisit B only if runtime fixes start shipping much
more often than app changes. The folder-per-version layout keeps B possible
later without migration.

---

## 3. Updating the app

### 3.1 Mechanism: Tauri updater plugin

`tauri-plugin-updater` (v2) with a static JSON manifest.

- **Artifacts:** `bundle.createUpdaterArtifacts: true` → macOS `Nanosandbox.app.tar.gz`
  + `.sig`; Linux: the AppImage itself + `.AppImage.sig`. **The `.deb` gets no
  updater artifact** (Tauri's Linux updater supports the AppImage only).
- **Signature:** mandatory, minisign (`tauri signer generate`). Public key in
  `tauri.conf.json`, private key + password as GitHub secrets
  (`TAURI_SIGNING_PRIVATE_KEY`, `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`). This is
  the same key format the install plan chose for everything (decision 5.4), so
  one key can sign both, though a separate updater key limits damage if one
  leaks. **Decision needed (D1).**
- **No quarantine:** the plugin downloads with the app's HTTP client, so the
  new bundle carries no quarantine flag; an ad-hoc signed, un-notarized app
  updates without Gatekeeper prompts (consistent with decision 5.2).
- **Manifest:** `{version, notes, pub_date, platforms: {darwin-aarch64, linux-x86_64}}`,
  each with `url` and the `.sig` content. Tauri validates every platform entry
  before comparing versions, so a release missing one platform must leave that
  entry out, not half-fill it.

### 3.2 Where the manifest lives

| Option | URL | Pros | Cons |
|---|---|---|---|
| **M1** release asset | `github.com/nanosandboxai/nanosandbox/releases/latest/download/latest.json` | No extra hosting; written by `release.yml` | "latest" is GitHub's "latest release": an `sdk-v*` release marked latest breaks it (the same bug the install plan lists for `uninstall.sh`). No kill switch except deleting/editing the asset. No staged rollout |
| **M2** fixed tag | `…/releases/download/desktop-stable/latest.json` (a release only holding the manifest, updated by CI) | Immune to `sdk-v*`; a bad release is pulled by re-uploading the previous manifest | A moving pseudo-release to maintain |
| **M3** docs site / CDN | `nanosandboxai.github.io/updates/desktop/stable.json` | Channels (`stable`, `beta`), kill switch, staged rollout later | Cross-repo push from `release.yml` (a deploy token), two places to keep in sync |

**Recommendation: M2** now (cheap, robust to `sdk-v*`, gives a kill switch),
and create SDK releases with `make_latest: false` regardless. Move to M3 when
there is a beta channel. **Decision needed (D2).**

The manifest must only be updated **after** the release is published and its
assets verified (a final `publish-update-manifest` job that needs both desktop
jobs; skipped on `dry_run`).

### 3.3 Per channel / platform

| Install channel | Update path |
|---|---|
| macOS `.app` from `install-desktop.sh` or `.dmg` | Tauri updater replaces the bundle in place. Needs write access to the bundle's folder: fine in `~/Applications` and in `/Applications` when the user is admin (the installer already picks `/Applications` only when writable). Otherwise the update fails → show "Download the new version" with the installer command |
| Linux AppImage (default of `install-desktop.sh`) | Tauri updater replaces the AppImage file |
| Linux `.deb` | No in-app update. The app detects it (installed under `/usr/…`, not an AppImage) and shows "A new version is available" with the `install-desktop.sh` / `apt` command. Later: an apt repo (install plan) |
| Dev build / no bundle | Updater disabled |

### 3.4 When to check, download and install

- **Check:** on launch (after the startup screen is through) and every 12 h
  while open; "Check for updates" in Settings → About; an off switch
  (`settings.json`: `updates.auto_check`, default on). No network call when it
  is off.
- **Download:** in the background once found (macOS ~100 MB); progress in
  Settings.
- **Install:** never silently restart. A banner "Nanosandbox 0.4.1 is ready —
  Restart to update", plus "install when I quit". Before restarting, say how
  many sandboxes run and that they **keep running** (supervisors are detached;
  terminals and log views reconnect).
- **Restart:** `app.restart()` after install. The new app's startup screen
  shows `LaunchReason::Update` with the runtime install step (exists).

### 3.5 macOS risk: ad-hoc signatures change identity on every update

Each ad-hoc build has a different code signature, so macOS treats the updated
app as a new program for anything keyed to its signature:

- **Keychain** items created by the old build prompt again ("allow access").
  Phase 0 notes that provider keys moved out of the keychain into encrypted
  files, but the `keyring` crate is still a dependency (migration). Verify
  that nothing still reads the keychain on a normal launch, or each update
  brings a password prompt.
- **TCC** permissions granted to the app (folder access prompts, automation)
  may be asked again.

Must be checked on a real update (0.4.0 → 0.4.1 test build) before shipping
the updater. A Developer ID (later) removes this.

---

## 4. Updating the runtime (after the app updated)

The flow already in the code, with the changes it needs:

1. New app starts → startup screen (`Update`) → copy runtime N into
   `desktop/runtime/N/` (old folder N-1 untouched).
2. The helper on `desktop/helper.sock` is still N-1 (detached, survived the
   app restart).
3. **Today:** switch to helper N only when no sandbox runs; otherwise keep
   talking to N-1 indefinitely.
   **Proposed:** switch the helper **even when sandboxes run**. Stopping the
   helper does not stop sandboxes (`helper_stop.rs`); their supervisors keep
   running from folder N-1, and helper N lists and proxies them from
   `$NANOSB_HOME/sandboxes`. Cost: open terminal streams drop and reconnect
   once. Do it at the moment of the app restart (nothing is open yet), so the
   user sees no extra interruption. Requires helper N to speak to supervisors
   N-1 (see 4.1). Keep "no sandbox runs" as the fallback when the cross-version
   check fails. **Decision needed (D3).**
4. New sandboxes start from folder N. Old sandboxes stay on N-1 until they are
   restarted; the UI can mark them "older runtime — restart to update".
5. **Prune** N-1 when no sandbox **of that version** runs (today: when no
   sandbox runs at all, which a single long-lived sandbox blocks forever).
   Needs each sandbox to record its runtime version/folder in `state.json` or
   `deploy.json` (additive field). Keep the previous version's folder one
   extra cycle only if we want a rollback (4.3).

### 4.1 Compatibility rules this relies on

| Pair | Rule |
|---|---|
| App N ↔ helper N-1 (before the swap, or when the swap is refused) | Protocol range check exists (`1.0.0 ≤ v < 2.0.0`). Features gated by capabilities (e.g. `fs_write_relay`) already degrade with a message |
| Helper N ↔ supervisor N-1 (running sandboxes) | **Must be guaranteed and tested**: control protocol and `state.json` / `deploy.json` stay readable one minor back. Add a test that starts a sandbox with runtime N-1 and drives it with helper N |
| Runtime N ↔ CLI install M (shared data) | Exists: minimum share-safe version checked by `doctor` and the startup screen's data step |
| App N data ↔ app N-1 (downgrade) | `settings.json` already opens read-only when written by a newer app; the SQLite stores need the same rule (check `user_version` before migrating) |

Support policy to write down: **an app N supports helper and supervisors from
N-1 minor** (e.g. 0.5 drives sandboxes started by 0.4). Older ones: shown,
stoppable, not attachable, with "restart this sandbox".

### 4.2 A protocol-major bump (2.0)

App N cannot talk to helper N-1 at all. Today such a helper is "reused as-is,
reported incompatible and never replaced". With the update flow it must be
replaced: stop helper N-1 (sandboxes survive), start N. If supervisors N-1
are also incompatible, the app lists those sandboxes as "needs restart on the
new runtime" and does not attach.

### 4.3 Rollback

The Tauri updater has no rollback. If version N fails at launch:

- Runtime folder N-1 is still there until pruned, so a reinstall of the old app
  (`NANOSB_VERSION=0.4.0 install-desktop.sh`) works without re-downloading the
  runtime.
- Pulling a bad release: point the manifest (M2/M3) back at N-1. Clients
  already on N stay there (Tauri only offers a **higher** version), so a fix
  must ship as N+1.
- Optional: keep folder N-1 until N has run cleanly once (one successful
  startup) instead of pruning right away.

---

## 5. The CLI install while the desktop updates

Separate by design (install plan §3): the desktop never updates the CLI's
files. What the desktop can do:

- Show the CLI's version read-only (exists) and warn when it is older than the
  share-safe minimum (exists).
- Later, after `nanosb self update` exists: "Update the CLI" button that runs
  it in a terminal. Not automatic.

---

## 6. Release pipeline changes

1. `tauri.bundle.conf.json`: `createUpdaterArtifacts: true`, updater `pubkey`,
   `endpoints`.
2. Both desktop jobs: pass the signing key secrets to `tauri build`; upload
   `Nanosandbox.app.tar.gz(.sig)` and `*.AppImage.sig` as release assets.
3. New job `publish-update-manifest` (needs both desktop jobs, not on
   `dry_run`): build `latest.json` from the `.sig` files, verify each `url`
   resolves and the signature verifies against the public key, then publish
   it (M2: upload to the `desktop-stable` release with `--clobber`).
4. `sdk-release.yml`: `make_latest: false`.
5. Dry run: build the artifacts and the manifest, verify, don't publish.
6. A test update path: build 0.0.1-test and 0.0.2-test, serve a local
   manifest, update a real install (macOS + AppImage), check sandboxes survive,
   helper swaps, old folder pruned. Add it to `docs/release-verification.md`.

---

## 7. Phasing

| Step | Content |
|---|---|
| U1 (done, waits for the key) | Signing key, `createUpdaterArtifacts`, release assets, manifest job, `make_latest: false` for SDK releases. No app code yet (nothing reads the manifest) |
| U2 (done) | `tauri-plugin-updater` in the app: check / download / "Restart to update" notification, Settings → About (auto-check toggle, Check now), `.deb` notice. Playwright stub + Rust tests |
| U3 (done) | Prune per version: the folders running sandboxes' supervisors run from are kept (read from their program path, no `state.json` change); the helper is replaced at launch even with sandboxes running. App data downgrades: `settings.json` read-only, the vault and `sandbox-env` refuse a newer format, `workspace.json` moved aside; the app has no SQLite store of its own. The cross-version test (helper N ↔ supervisor N-1) is part of U4 |
| U4 | Real update test on macOS and AppImage; keychain/TCC check (3.5); release-verification doc; web docs |
| Later | Beta channel (M3), apt repo for `.deb`, Option B only if needed |

## 8. Decisions (2026-12-16)

- **D1 Signing key: a separate minisign key for the updater**, not the key
  that signs the release checksums. A leak of one does not compromise the
  other; rotating the updater key means shipping its new public key in an
  app release first.
- **D2 Manifest location: M2**, `latest.json` on a fixed `desktop-stable`
  release, updated by the `publish-update-manifest` job after the release is
  verified. SDK releases are created with `make_latest: false`. M3 (hosted
  channels) when a beta channel is needed.
- **D3 Swap the helper at app restart even when sandboxes run.** Sandboxes
  keep running on their own version folder; terminals and log views
  reconnect once. "Only when nothing runs" stays as the fallback when the
  cross-version check (4.1) fails.
- **D4 Checks on by default, every 12 h** plus at launch, with an off switch
  and "Check now". The download runs in the background; installing needs the
  user's "Restart to update". "Install when I quit" is offered, off by default.
- **D5 Support window: one minor back.** App N drives helpers and sandbox
  supervisors from runtime N-1 minor; older sandboxes are listed and
  stoppable, not attachable ("restart this sandbox").
