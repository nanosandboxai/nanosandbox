# Release Verification Runbook (Epic 6 · R10)

How to verify that a real `v*` release cut produces a working, signed install on a
clean machine. This is an **acceptance gate**: run it after tagging, attach the
transcript to the release issue.

> Status: the procedure below is documented and scriptable, but an actual tag cut
> and notarized release can only be produced by a maintainer with the Apple
> Developer ID certificate + notarization secrets configured in CI (see R3). Until
> then this runbook is unexecuted.

## 0. Preconditions

- A tag `vX.Y.Z` pushed to `main` (triggers `.github/workflows/release.yml`).
- Apple secrets present for a signed+notarized macOS build:
  `MACOS_CERT_P12`, `MACOS_CERT_PASSWORD`, `APPLE_ID`, `APPLE_TEAM_ID`,
  `APPLE_APP_PASSWORD`. Without them the macOS binary is ad-hoc signed only.
- The macOS jobs (runtime deps, CLI, SDK bundles, desktop app) run on the
  project's own Mac ("The macOS runner" below) and only when the repository
  variable `MACOS_RELEASE_JOBS` is `on`. With any other value the release
  publishes without any macOS files (no `nanosb` macOS CLI, no `darwin-arm64`
  bundles, no `.dmg`) and §2, §5 and the macOS half of §8 cannot be
  checked: use that only while the Mac is down. The macOS installer check of
  pull requests has a variable of its own, `MACOS_CHECKS_ON_GITHUB`
  ([CI](ci.md), "Which code the Mac mini runs").

### The macOS runner

`mac-mini-1` (Apple silicon) is a self-hosted runner of the organization, in
the runner group `nanosb-mac` (this repository only) with the label
`nanosb-mac`. It runs one job at a time.

- The repository is public, so a fork's pull request could ask for this
  label. Settings → Actions → General must require approval for **all**
  external contributors; never approve a run without reading its changes.
- The runner is a service of a standard (non-admin) user who is logged in
  automatically. Jobs have no `sudo` and cannot change Homebrew: an admin
  installs the Xcode command line tools and `brew install lld llvm`.
- The desktop app's self-signed certificate is trusted once, for that user
  only (the public part, taken from any installed release build of the app).
  Run it in Terminal on that user's own desktop: over SSH, `su` or `sudo`
  macOS cannot show its password window and refuses.

  ```bash
  codesign -d --extract-certificates=cert_ /Applications/Nanosandbox.app
  openssl x509 -inform DER -in cert_0 -out desktop-cert.pem
  security add-trusted-cert -r trustRoot -p codeSign \
    -k ~/Library/Keychains/login.keychain-db desktop-cert.pem
  security verify-cert -c desktop-cert.pem -p codeSign
  ```
- Each job that signs uses its own temporary keychain and removes it at the
  end.
- Every job cleans the Mac before and after itself and fails at its start when
  too little space is free ([CI](ci.md), "The runner stays clean").

## 1. Verify the release contains every asset

```bash
gh release view vX.Y.Z --json assets --jq '.assets[].name' | sort
```

Expect:

- `nanosb` (macOS arm64, signed + notarized)
- `nanosb-linux-amd64`
- `deps-darwin-arm64.tar.gz`, `deps-linux-amd64.tar.gz`, `deps-linux-arm64.tar.gz`
- `exec-agent-aarch64`, `exec-agent-x86_64`
- `install.sh`, `uninstall.sh`, `install-deps.sh`, `uninstall-deps.sh`
- `agent_defaults.yaml`, `LICENSE`
- `checksums.sha256` (every file above and the Windows ones; `install.sh` and
  `install-deps.sh` refuse a download without a line in it), plus
  `nanosandbox-sdk-<lang>.tar.gz` bundles
- `checksums-*.sha256` per platform
- Windows: `nanosb-windows-amd64.zip`, `nanosandbox-runtime-windows-amd64.zip` (each with a
  `.sha256`), `install.ps1`, `uninstall.ps1` (see [`windows.md`](windows.md); the
  `release-windows.yml` install test runs before publish)
- desktop (attached by `publish-desktop`, best-effort):
  `nanosandbox-desktop-darwin-arm64.dmg`, `nanosandbox-desktop-linux-amd64.deb`,
  `nanosandbox-desktop-linux-amd64.AppImage`,
  `nanosandbox-desktop-windows-amd64-setup.exe`, `install-desktop.sh`,
  `uninstall-desktop.sh`, `nanosandbox-desktop-icon.png` and
  `checksums-desktop.sha256` listing all seven (see §7)
- desktop update bundles (only when `TAURI_SIGNING_PRIVATE_KEY` is set):
  `nanosandbox-desktop-darwin-arm64.app.tar.gz` + `.sig` and
  `nanosandbox-desktop-linux-amd64.AppImage.sig` (none for Windows: the
  app's updater does not cover it yet); and on the separate
  `desktop-stable` release, `latest.json` naming this version (stable tags
  only, see §8)

## 2. Fresh install on a clean macOS arm64 machine

```bash
# Use a throwaway HOME to prove there are no manual steps.
export NANOSB_HOME="$HOME/.nanosandbox"
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/download/vX.Y.Z/install.sh | bash
```

Expect the installer to lay out:

```
~/.nanosandbox/bin/nanosb
~/.nanosandbox/bin/gvproxy
~/.nanosandbox/libs/libkrunfw.5.dylib
~/.nanosandbox/guest-bin/exec-agent
~/.nanosandbox/LICENSE
```

Assert:

```bash
test -x ~/.nanosandbox/bin/nanosb
test -x ~/.nanosandbox/guest-bin/exec-agent
```

## 3. `nanosb doctor` → 4 checks passed

```bash
nanosb doctor
```

Expect (macOS arm64):

```
  [✓] Architecture: Apple Silicon (aarch64)
  [✓] libkrunfw Kernel Firmware: found (libkrunfw.5.dylib)
  [✓] Hypervisor.framework: available
  [✓] gvproxy: available (full outbound networking)

4 checks passed, 0 errors, 0 warnings
```

## 4. Boot and run a sandbox end-to-end

```bash
nanosb pull ghcr.io/nanosandboxai/nanosandbox/claude:latest
nanosb run ghcr.io/nanosandboxai/nanosandbox/claude:latest -- echo "hello from the VM"
```

Expect a running microVM that executes the command and a clean teardown.

## 5. Gatekeeper (ties to R3)

```bash
spctl -a -vv "$(command -v nanosb)"
codesign --verify --verbose=2 "$(command -v nanosb)"
```

Expect: `accepted`, and a Developer ID signature (not `adhoc`) when the Apple
secrets were configured.

## 6. Record evidence

Attach the full transcript of steps 1–5 (and 7–8 for the desktop app) to the
release verification issue, and mark this runbook's status as executed with
the tag and date.

## 7. Dry-run the release first (desktop jobs included)

First, the upgrade suite has passed on macOS, Linux and Windows with this commit's
programs ([ci.md](ci.md), "The upgrade suite"): a user who installs it over the last
releases loses nothing.

Before tagging, run the whole pipeline from the release branch without
publishing. `dry_run` skips `publish` and `publish-desktop`; every build job
runs, and its files stay as the run's artifacts for 7 days:

```bash
gh workflow run release.yml --ref <branch> -f dry_run=true -f version=X.Y.Z
gh run list --workflow release.yml --limit 1          # note the run id
gh run watch <run-id>
gh run download <run-id> -n desktop-darwin-arm64 -D dry/mac
gh run download <run-id> -n desktop-linux-amd64 -D dry/linux
```

Expect every job green, including `build-desktop-macos` and
`build-desktop-linux` (the desktop installers are best-effort until such a run
has passed), and `Publish release` / `Attach desktop installers` **skipped**.
`Desktop update manifest` runs: with the updater key it prints the
`latest.json` it would publish (every signature verified against
`desktop/src-tauri/updater.pub`); without the key it warns and builds none.
Without `version`, a branch run builds the version in the `VERSION` file.

Install the dry-run artifacts with the real installer script on the clean
machines of §8 (no release exists yet, so skip the checksum on purpose; the
script warns):

```bash
NANOSB_DESKTOP_ASSET=dry/mac/nanosandbox-desktop-darwin-arm64.dmg \
  NANOSB_DESKTOP_SKIP_VERIFY=1 bash scripts/desktop/install-desktop.sh
NANOSB_DESKTOP_ASSET=dry/linux/nanosandbox-desktop-linux-amd64.AppImage \
  NANOSB_DESKTOP_SKIP_VERIFY=1 bash scripts/desktop/install-desktop.sh
```

## 8. Desktop app on a clean Mac and a clean Linux VM

After the tag's release has its desktop assets, check the checksums file:

```bash
mkdir rel && cd rel
gh release download vX.Y.Z -p 'nanosandbox-desktop-*' -p '*-desktop.sh' -p checksums-desktop.sha256
sha256sum -c checksums-desktop.sha256      # macOS: shasum -a 256 -c checksums-desktop.sha256
```

With the updater key set, check the update manifest moved to this version and
points at this release's bundles (a pre-release tag leaves it as is):

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/download/desktop-stable/latest.json \
  | python3 -c 'import json,sys; m=json.load(sys.stdin); print(m["version"]); [print(k, v["url"]) for k, v in m["platforms"].items()]'
gh release view --json tagName -q .tagName   # GitHub's "latest" is still vX.Y.Z, never desktop-stable or sdk-v*
```

**macOS arm64** (a user account that never had Nanosandbox installed):

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/download/vX.Y.Z/install-desktop.sh \
  | NANOSB_VERSION=X.Y.Z bash
xattr -lr /Applications/Nanosandbox.app | grep quarantine   # expect nothing
codesign --verify --deep --strict /Applications/Nanosandbox.app
codesign -d --entitlements - --xml /Applications/Nanosandbox.app | grep -c hypervisor
open -a Nanosandbox
```

Expect the app to open with no Gatekeeper prompt, the startup screen to pass
every step, and a new sandbox to start. Also download the `.dmg` in Safari,
drag the app to Applications and confirm the *Open Anyway* path in System
Settings → Privacy & Security works. Re-run the installer while the app runs
(expect a refusal asking to quit it), then after quitting (expect a swap).
Finally `curl -fsSL …/uninstall-desktop.sh | bash` removes the app and keeps
`~/.nanosandbox` (sandboxes, images).

**Linux x86_64** (a VM with nested KVM, user in the `kvm` group):

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/download/vX.Y.Z/install-desktop.sh \
  | NANOSB_VERSION=X.Y.Z bash
ls -l ~/.local/share/nanosandbox-desktop/Nanosandbox.AppImage ~/.local/bin/nanosandbox-desktop
cat ~/.local/share/applications/ai.nanosandbox.desktop.desktop
nanosandbox-desktop
```

Expect the menu entry with its icon, the startup screen to pass, and a
sandbox to start. Then remove it with `uninstall-desktop.sh` and repeat with
`NANOSB_DESKTOP_FORMAT=deb` (it prints the `sudo apt-get install` it runs;
`dpkg -s nanosandbox` afterwards). On a VM without `libfuse2` the installer
warns with the `apt` command; without `/dev/kvm` access it prints the
`usermod` fix.

**Windows 11 x64** (a user account without Nanosandbox, Windows Hypervisor
Platform on): check `nanosandbox-desktop-windows-amd64-setup.exe` against
`checksums-desktop.sha256`, then install it silently as that user and run the
headless self-check with a scratch home (see [`desktop.md`](desktop.md),
Self-check without a window):

```powershell
Start-Process -Wait .\nanosandbox-desktop-windows-amd64-setup.exe -ArgumentList /S
$env:NANOSB_HOME = "$env:TEMP\nsb-check"
Start-Process -Wait "$env:LOCALAPPDATA\Nanosandbox\nanosb-desktop.exe" -ArgumentList '--self-check', "$env:TEMP\self-check.json"
Get-Content "$env:TEMP\self-check.json"   # "ok": true; runtime_dir = ...\desktop\runtime\X.Y.Z
```

Expect `ok: true`, every runtime file under
`%NANOSB_HOME%\desktop\runtime\X.Y.Z\bin`, and the app's GUI to open with
the startup screen passing. There is no in-app update on Windows yet;
installing the next version's `-setup.exe` over this one keeps the
sandboxes and adds the new version folder.

## Failure handling

- Missing `exec-agent`/`deps-*` asset → the corresponding `release.yml` job failed
  or `publish.needs` was not satisfied; check the workflow run.
- `nanosb doctor` < 4 checks → the deps bundle did not install; inspect the
  `install-deps` step output.
- Gatekeeper rejection → signing/notarization secrets missing or the cert is not
  a Developer ID; re-run with secrets present.
