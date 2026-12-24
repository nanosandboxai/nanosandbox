# Installing Nanosandbox and managing its runtime (macOS, Linux)

Status: **Phase 0 implemented** for 0.4.0 (separate installations, the
desktop's `desktop/runtime/<version>/`, `NANOSB_RUNTIME_DIR`, its own socket,
`NANOSB_HOME` in the scripts, the shared-data check), and of Phase 2 the
first-run screen and the Tauri updater. **Not implemented:** Phase 1
(`nanosb self update`, signed checksums) and the rest of Phase 2 (Homebrew
cask, `.deb` layout, the SDK provisioner's folder). Date: 2026-12-15.
Revised: the CLI/TUI install and the desktop install are separate and never
overwrite each other (section 3).

Scope: how a user gets Nanosandbox onto a Mac or a Linux machine (CLI,
runtime, desktop app, SDKs), how the runtime is initialised, located,
started, updated and removed, and how the desktop app manages it.

File references point at the desktop branch
(`claude/desktop-ui-tauri-design-8b02b8`), which has the newest install and
runtime code.

---

## 1. Where we are today

### What gets installed

| Piece | Where it lands | Who puts it there |
|---|---|---|
| `nanosb` CLI/TUI | `~/bin/nanosb`, plus `sudo` symlink `/usr/local/bin/nanosb` | `scripts/install.sh` |
| Runtime bundle (`bin/nanosb-runtime`, `bin/gvproxy`, `libs/libkrunfw*`, `guest-bin/exec-agent`, `entitlements.plist`) | extracted over `~/.nanosandbox` | `install.sh`, the SDK provisioner `scripts/sdk/ensure-runtime.sh`, the desktop app (`bundled.rs`) |
| libkrunfw + gvproxy (again) | `~/.nanosandbox/{libs,bin}`, `sudo` symlink `/usr/local/bin/gvproxy` | `install-deps/install.sh` (called by `install.sh`) |
| Desktop app | `.dmg` (macOS arm64), `.deb` / `.AppImage` (Linux x86_64) | GitHub release, best-effort job |

### Who runs the runtime helper (`nanosb-runtime serve`)

- **The desktop** is the only component that starts the shared helper on
  `$NANOSB_HOME/helper.sock`. It reuses or spawns it, health-checks it,
  restarts it with back-off, replaces an older one when no sandbox runs, and
  stops its own idle helper on quit (macOS only, R1).
- **The CLI and TUI** never start the helper. `nanosb` is itself the supervisor
  of the sandboxes it creates (`nanosb __supervise`).
- **Each SDK `ManagedRuntime`** starts a *private* helper on a temp socket and
  kills it when dropped.
- **Nothing starts it at login.** There is no LaunchAgent, systemd unit or login item.

### Gaps found (ranked)

1. **Three writers, three rules, one `~/.nanosandbox`.**
   - `install.sh` always overwrites with "latest", in place, without
     stopping running sandboxes.
   - `ensure-runtime.sh` does nothing when any helper exists, so it never
     upgrades (`ensure-runtime.sh:23`).
   - The desktop replaces only when its bundle is newer, atomically, keeps
     `.prev`, and never does so while sandboxes run.

   Only the desktop is safe.
2. **The env var differs by component.** The shell installers read
   `NANOSANDBOX_HOME`; every Rust component and the SDKs read `NANOSB_HOME`.
   A custom-home install lands where nothing looks.
3. **No integrity checks.**
   - `install.sh` and `install-deps.sh` verify nothing.
   - The SDK sha256 check is opt-in and never set.
   - The cosign check expects `.sig` files the release never produces.
   - `AGENTS.md` says the provisioner verifies; it doesn't.
4. **macOS signing is inconsistent.**
   - The runtime-bundle helper is always ad-hoc signed, even in release.
   - The provisioner re-signs it ad-hoc unconditionally.
   - Desktop preflight re-signs `$NANOSB_HOME/bin/nanosb-runtime` ad-hoc, which
     can strip a Developer ID signature.
   - The CLI/runtime jobs and the desktop job use two different Apple secret sets.
5. **Several helpers, several binaries.**
   - Sandboxes created by `nanosb` (as supervisor), by the desktop's helper and
     by SDK private helpers share `sandboxes/`, possibly from different builds.
   - `serve` has no lock of its own and no shutdown verb.
   - The desktop stops a helper by signalling the socket peer's pid, and cannot
     count other clients on Linux, so on Linux it never stops it.
6. **No update path anywhere.** There is no `nanosb update`, no desktop
   auto-updater, and no package repo. Re-running `install.sh` is the only way.
7. **Linux KVM access** is a warning only. The `.deb` does nothing about it,
   and the desktop has no `/dev/kvm` preflight.
8. **Desktop extras.**
   - The bundle drops the `libkrunfw.docker-netfilter` marker, so a desktop-only
     install never offers Docker bridge networking.
   - The app doesn't install or contain the `nanosb` CLI.
   - The Tauri `.deb` probably puts sidecars in `/usr/bin` (to verify).
9. **Release plumbing.**
   - `uninstall.sh` and the `install-deps.sh` fallback pick `sdk-v*` releases
     as "latest".
   - SDKs pin product runtime assets for a version that a separate tag may
     never have published.
10. **Uninstall leaves things running and behind.**
    - It never stops the helper or sandboxes.
    - It leaves `nanosb-runtime`, `guest-bin/`, logs and `desktop/` unless you
      purge all data.

---

## 2. What comparable tools do

Full notes: Docker Desktop, OrbStack, Podman (Desktop), Rancher Desktop,
Colima/Lima, Finch, Multipass, Apple `container`, Tart/UTM, and the `curl | sh`
installers of rustup, uv, Deno, Bun and Tailscale.

| Tool | Install channel | CLI on PATH | Engine start | Updates | Root? |
|---|---|---|---|---|---|
| Docker Desktop (mac) | dmg, brew cask | `~/.docker/bin` added to PATH; `/usr/local/bin` opt-in with auth | app / login item | in-app | optional helper (removed in 4.97) |
| Docker Desktop (Linux) | .deb / .rpm | package | `systemctl --user` unit | package / in-app | kvm group, documented only |
| OrbStack | dmg, cask | `~/.orbstack/bin` + `/usr/local/bin` links only if free | app / login item | in-app | only for the docker.sock link |
| Podman + Desktop | pkg, brew; distro packages | package | `podman machine start` | brew/pkg + `machine os apply` | opt-in mac helper |
| Rancher Desktop | dmg; deb / rpm / AppImage | `~/.rd/bin` | app | in-app | kvm group (Linux) |
| Colima / Lima | brew, Nix, tarball | brew prefix | manual, `brew services` | brew | no |
| Apple `container` | signed pkg | `/usr/local/bin` | `container system start` → launch agent | `update-container.sh` | admin to install |
| rustup / uv / bun | `curl \| sh` | `~/.cargo/bin`, `~/.local/bin`, `~/.bun/bin` + rc edit (opt-out) | n/a | `self update` | no |

What they agree on:

- **One owner per runtime install, per-user, no root by default.** Root, when
  used, is only for `/var/run` socket links or ports below 1024. We need neither.
- **The CLI goes into a user directory added to PATH.** `/usr/local/bin` is an
  explicit opt-in with an auth prompt. Never overwrite another tool's
  binaries (OrbStack's rule).
- **The engine starts on demand or with the app.** Login start is opt-in:
  `SMAppService.agent` (macOS 13+) with `BundleProgram` inside the app, or a
  `systemd --user` unit with no linger. Docker Desktop's "disable autostart"
  that doesn't disable the unit is the anti-pattern.
- **A version handshake on the socket** (Docker negotiates down, and Podman
  refuses on mismatch), plus a **stop → update → start** upgrade (Apple
  `container`).
- **Linux:** a signed apt/dnf repo for updates (Tailscale's installer just adds
  the repo), AppImage for the app's self-update (the only Linux artifact
  Tauri's updater supports), and **no Flatpak or Snap** for a tool that needs
  `/dev/kvm`, sidecars and host mounts. `/dev/kvm`: everyone checks and
  prints `usermod -aG kvm $USER` plus re-login, and nobody does it silently.
- **macOS:** `curl` never sets the quarantine flag, so Gatekeeper never checks
  what a curl installer or an SDK downloads. The installer must verify its
  own downloads (checksum plus signature). Every Mach-O (helper, gvproxy,
  libkrunfw) is Developer-ID signed, hardened and notarized. Tauri applies
  one entitlements file to every sidecar, so the helper should be signed
  separately with a minimal entitlements file before bundling.
- **Tauri updater:** signatures are mandatory; it supports `.app.tar.gz` and
  AppImage. Tauri does not stop sidecars on update, so the app must drain its
  old helper itself.

---

## 3. Proposed design: two independent installations

**Requirement:** the install scripts are for the CLI/TUI; the desktop app has
its own installation. Neither may overwrite the other's files, and a user
can have either one, or both, on the same machine.

### 3.1 Who owns what

| | CLI/TUI install (`install.sh`) | Desktop install (`.dmg`, `.deb`, `.AppImage`) |
|---|---|---|
| Program | `nanosb` in `~/.local/bin` (or `~/bin`, as today) | the app (`/Applications/Nanosandbox.app`, `/usr/lib/nanosandbox-desktop/…`) |
| Runtime files (`nanosb-runtime`, `gvproxy`, `libkrunfw*`, `exec-agent`, entitlements) | `~/.nanosandbox/{bin,libs,guest-bin}`, `entitlements.plist` (today's layout) | `~/.nanosandbox/desktop/runtime/<version>/{bin,libs,guest-bin}`, copied from the app bundle, one folder per version |
| Who may write them | only `install.sh` / `uninstall.sh` (and `nanosb self update`) | only the app (`bundled.rs`) |
| Who runs them | `nanosb` (it supervises its own sandboxes) | the app's helper (`nanosb-runtime serve`) and the supervisors it starts |
| Updates | re-run the script / `nanosb self update` | the app's updater (or a new `.dmg` / package); the new app adds a new version folder |
| Uninstall | `uninstall.sh` (never touches `desktop/`) | delete the app + its folder `~/.nanosandbox/desktop/runtime` (never touches the script's files) |

Rules that make them independent:

1. **The desktop never writes outside `~/.nanosandbox/desktop/`.** Today's
   `bundled.rs` copies its runtime into `~/.nanosandbox/bin`, `libs` and
   `guest-bin`, the script's files. That stops: the same staging/verify
   code (atomic copy, quarantine removal, free-space check, rollback) now
   targets `desktop/runtime/<version>/`.
2. **The scripts never write inside `~/.nanosandbox/desktop/`**, and
   `uninstall.sh` / `uninstall-deps.sh`'s "delete everything" leave
   `desktop/` alone unless the user asks for it.
3. **Versions side by side for the desktop.** The new version gets its own
   folder; a running helper or sandbox keeps running its own files; the
   desktop switches to the new version when it restarts the helper (today's
   rules: at once when no sandbox runs, else "Restart to update"); folders
   no process uses are removed, keeping the previous one. Copying out of the
   bundle (instead of running from inside it) keeps sandboxes alive when the
   app is updated, moved or deleted, and is required for the AppImage, whose
   files disappear when the app quits.
4. **Each runtime uses only its own files.** The runtime gets one setting,
   `NANOSB_RUNTIME_DIR` (a folder with `bin/`, `libs/`, `guest-bin/`), that
   wins over every other lookup for gvproxy, libkrunfw (and the Seatbelt
   allow-list), the exec-agent and the netfilter marker; without it,
   today's order applies unchanged. (A lookup next to the runtime's own
   executable was considered and dropped: it would change where an
   existing CLI or SDK install finds its files.) The desktop starts its helper with it set to its version folder;
   a supervisor inherits it. Additive, unset for the CLI, the cloud node
   agent and the shim, so no behaviour changes there. Today's lookup
   (`gvproxy` from `PATH` first, firmware from `$NANOSB_HOME/libs`) would
   otherwise mix the two installs.
5. **Separate sockets and locks.** `nanosb` never uses the helper socket; the
   desktop's helper listens on `~/.nanosandbox/desktop/helper.sock` (today
   `~/.nanosandbox/helper.sock`), with its own spawn lock, so a helper from
   another install (an SDK's, an old one) is never mistaken for the app's.
6. **Signing stays with the owner.** The app's runtime is signed in the
   release job (ad-hoc with the hypervisor entitlement for now, 5.2) and
   copied as is (the desktop never re-signs it; it only fixes a missing
   entitlement). The
   script's runtime is signed by its release job; the script never touches
   the app's copy.

### 3.2 Shared data (decided: shared)

The runtime files are separate either way. The open question is the data
(`sandboxes/`, `images/`, `volumes/`, `secrets`):

- **A. Shared (chosen 2026-12-15):** both use `~/.nanosandbox/{sandboxes,images,…}`.
  A sandbox created in the TUI shows in the app and the other way round (the
  app was built for this: it lists and reattaches TUI sandboxes); images are
  downloaded once. Each sandbox keeps running under the runtime that created
  it (its supervisor is that install's binary), so the two can be different
  versions. Requires: `state.json`, `deploy.json` and the control protocol
  stay readable across versions (they already are additive and versioned),
  and the image cache is written with locks: it is (`flock` on the cache
  lock and `.publish.lock`, `runtime/crates/runtime/src/image.rs`), but only
  in runtimes that have that code, so both installations must be at least
  that version; `nanosb doctor` and the desktop warn when the other
  installation's runtime is older than the oldest version that shares data
  safely.
- **B. Separate (not chosen):** the desktop gets its own home (`~/Library/Application
  Support/Nanosandbox` on macOS, `~/.local/share/nanosandbox` on Linux) and
  sees only its own sandboxes, like Docker Desktop's `desktop-linux` context
  next to docker-ce. No cross-version risk, but two image caches and two
  lists.

### 3.3 Install channels

**CLI/TUI**
- `curl | sh` (`install.sh`), as today (program in `~/.nanosandbox/bin`,
  `/usr/local/bin/nanosb` symlink, see 5.3), fixed:
  - honours `NANOSB_HOME`, with `NANOSANDBOX_HOME` accepted as an alias;
  - verifies sha256 against `checksums.sha256` and the release signature;
  - `sudo` only for the one-time `/usr/local/bin` link, with the
    `~/.local/bin` / profile fallback when it is declined (5.3);
  - stops nothing it doesn't own and never extracts over files a running
    sandbox uses (stage, then rename);
  - leaves `~/.nanosandbox/desktop/` alone.
- `nanosb self update` and `nanosb self uninstall [--keep-data]`.
- Later, optionally: a Homebrew formula and an apt/dnf package that install the same files.

**Desktop**
- macOS: a `curl | sh` desktop installer (checksum-verified app into
  `~/Applications` or `/Applications`, no quarantine) and the `.dmg` with
  *Open Anyway* steps (no Developer ID, see 5.2). First launch: host check,
  copy the runtime into `desktop/runtime/<version>/`, start the helper.
- Linux: `.deb` (sidecars under `/usr/lib/nanosandbox-desktop/`, never on
  `PATH` in `/usr/bin`) and AppImage. Same first launch, plus a `/dev/kvm`
  check with the exact fix.
- Updates: the Tauri updater (`.app.tar.gz`, AppImage; the `.deb` through a
  new package or an apt repo later).
- Optional later: "Install the `nanosb` command" points at the CLI install
  (offers to run it), rather than the app placing its own copy on `PATH`.

**SDKs** (a third installation, same rules): the provisioner installs into
its own `~/.nanosandbox/sdk/runtime/<version>/`, verifies the download, and
never touches the script's or the desktop's files. Its private helper keeps
running on a temporary socket.

### 3.4 First run and checks

- `nanosb init` / `nanosb doctor` (CLI): host check (Apple Silicon, macOS 13+,
  `kern.hv_support`; Linux `/dev/kvm` read/write with the fix), the script's
  runtime files, signatures and entitlement. `doctor` also reports a desktop
  installation if present (read-only).
- Desktop first-run screen: the same host checks, its own runtime folder,
  helper start; Settings → Runtime & storage shows the desktop runtime's
  version and, read-only, whether a CLI installation exists.

### 3.5 Integrity, updates, uninstall

- Release: one `checksums.sha256` plus a minisign signature (5.4),
  verified by `install.sh`, `install-deps.sh`, the SDK provisioner and the
  Tauri updater (its own signature).
- macOS: ad-hoc signatures with the hypervisor entitlement on every binary
  (no Developer ID, 5.2); nothing sets the quarantine flag on what we
  install; if a Developer ID comes later, the release jobs sign and notarize
  and nothing re-signs a Developer-ID binary.
- Uninstall: each side removes only its own files and asks before deleting
  shared data (`sandboxes/`, `images/`, … under option A), stopping the
  sandboxes it owns first.

---

## 4. Phased plan

**Phase 0: separate the installations**
- Desktop: install its runtime into `desktop/runtime/<version>/` instead of
  `~/.nanosandbox/{bin,libs,guest-bin}`; prune other versions only once
  the current one answers and no sandbox runs (no rollback copy is needed:
  a new version never touches the folder a running helper uses); never re-sign a Developer-ID runtime; `/dev/kvm` preflight;
  bundle the netfilter marker.
- Runtime: `NANOSB_RUNTIME_DIR` for gvproxy,
  libkrunfw, the Seatbelt allow-list, the exec-agent and the marker;
  supervisors inherit it. Docs: `docs/runtime-capability-contract.md` (cloud
  and shim unaffected: unset).
- Desktop helper socket and spawn lock under `desktop/`.
- Scripts: `NANOSB_HOME` (+ alias), skip `sdk-v*` tags, leave `desktop/`
  alone in uninstall/purge; ask before deleting the shared data.
- Shared data: a minimum runtime version for sharing (the cache locks),
  checked by `doctor` and the desktop.

**Phase 1: safe CLI install and updates**
- `install.sh` / `install-deps.sh`: checksum + signature verification, stage
  and rename, no default `sudo`.
- `nanosb self update`, `nanosb self uninstall`, `nanosb init`, `doctor`
  extended.
- Release: `checksums.sha256` with a minisign signature (5.4); every macOS
  binary ad-hoc signed with the hypervisor entitlement in its own job (5.2).

**Phase 2: desktop installation and updates**
- First-run screen; Tauri updater (macOS + AppImage) switching runtime
  versions when idle; `.deb` layout under `/usr/lib/nanosandbox-desktop/`;
  Homebrew cask.
- SDK provisioner into `sdk/runtime/<version>/` with verification.

---

## 5. Decisions

1. **Shared data:** shared (3.2, decided 2026-12-15).
2. **No Apple Developer ID** (decided 2026-12-15): everything is ad-hoc
   signed (the hypervisor entitlement works ad-hoc, as in dev builds), so
   there is no notarization and Gatekeeper trusts nothing we ship. What
   follows:
   - **CLI/TUI:** unaffected. `curl` sets no quarantine flag, so a `curl | sh`
     install runs without Gatekeeper prompts. The ad-hoc signature must
     carry the hypervisor entitlement (already done by the build), and the
     script must never set the quarantine flag itself.
   - **Desktop:**
     - A `.dmg` downloaded in a browser is quarantined, and an un-notarized
       app is refused. The user must allow it once in System Settings →
       Privacy & Security → *Open Anyway*. (On recent macOS, right-click →
       Open no longer bypasses this.)
     - So the main macOS desktop channel becomes a **`curl | sh` desktop
       installer** that downloads the app, verifies its checksum, and copies
       it to `~/Applications` (no admin) or `/Applications`, with no
       quarantine. It also launches it.
     - The `.dmg` stays for people who prefer it, with the *Open Anyway*
       steps on the download page.
     - The app removes quarantine from what it copies (it already does).
   - **No Homebrew cask** until the app can be notarized. Homebrew is moving
     away from casks that fail Gatekeeper.
   - **Updates:**
     - The desktop updater downloads with the app's own HTTP client (no
       quarantine) and checks its minisign signature, so in-app updates work
       un-notarized.
     - `nanosb self update` works for the same reason.
   - **Self-signed identity (2026-12-17):** the desktop app is signed with
     the project's free self-signed code-signing certificate instead of
     ad-hoc. It changes nothing for Gatekeeper, but every release has the
     same identity, so macOS keeps the app's keychain access and permissions
     across updates (`docs/desktop.md`, Packaging → Release).
   - **Later:** if a Developer ID ($99/year Apple Developer Program) becomes
     available, signing and notarizing is a release-job change only. The
     layout and channels stay.
   - Linux is unaffected.
3. **CLI location** (decided 2026-12-15): works in the current terminal with
   no PATH export:
   - **The program** stays in `~/.nanosandbox/bin/nanosb` (user-owned, so
     updates and uninstall need no `sudo`).
   - **`/usr/local/bin/nanosb` → that file** as a symlink, made once with
     `sudo`. `/usr/local/bin` is on the default `PATH` of macOS (`/etc/paths`)
     and of every Linux distribution, so `nanosb` works right away in the
     same terminal and every new one. This is what `scripts/install.sh` does
     today (`install_symlink`). Because the link points into the user's
     folder, later updates need no `sudo` again.
   - **If `sudo` is declined or unavailable** (CI, no admin):
     - Linux: link into `~/.local/bin`, which Ubuntu, Debian and Fedora add to
       `PATH` by themselves (Debian and Ubuntu only from the next login if the
       folder did not exist yet).
     - macOS: the script adds one PATH line to the shell profile and prints the
       one command to run now (`export PATH=…`), because macOS puts no user
       folder on `PATH`.
   - **Opt-outs:** `NANOSB_NO_SUDO=1` and `NANOSB_NO_MODIFY_PATH=1`.
   - The script never replaces a `/usr/local/bin/nanosb` that is not its own
     link.
4. **Signatures: minisign** (decided 2026-12-15). Both options are free;
   minisign fits:
   - **Tauri's updater already uses minisign keys** (`tauri signer`), so one
     key format serves the app updater and the runtime/CLI downloads.
   - **It verifies inside our Rust code** (`nanosb self update`, the desktop,
     the runtime provisioner) with the small pure-Rust `minisign-verify` crate
     and an embedded public key. Users install nothing.
   - **cosign keyless needs more.** Keyless signing via GitHub OIDC with the
     public Rekor log has no key to keep, but verifying needs the `cosign`
     tool, or the heavy `sigstore` crate plus network access to the
     transparency log. That is a poor fit for a `curl | sh` install and an
     offline SDK.
   - **The cost:** one private key kept as a GitHub Actions secret (plus an
     offline backup); rotating it means shipping the new public key in a
     release first.
   - **`curl | sh` scripts** verify sha256 against the signed
     `checksums.sha256` with `shasum` / `sha256sum` (present everywhere). They
     also check the minisign signature when `minisign` is installed, and
     otherwise rely on HTTPS to GitHub for the checksums file. Our Rust code
     always checks the signature.
   - **Optionally, at no cost:** GitHub artifact attestations
     (`gh attestation verify`) for those who want provenance.
