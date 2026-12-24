<!-- target: content/docs/desktop/index.md -->
# Nanosandbox Desktop

Nanosandbox Desktop is a native app for running and watching AI coding agents
in nanosandbox microVMs. It gives you:

- a **Workspace** — one live terminal per agent, as tabs like the TUI (the
  default) or auto-tiled in a grid (1, 2, 2×2, 3×2…), with zoom, hide and the
  TUI's slash commands;
- a **Sandboxes** table (state, CPU, RAM, ports, project, uptime) with a
  detail drawer: logs, files (browse, preview, upload), snapshots and environment;
- **Secrets** and **Environment** stores: define a secret or a variable once,
  make it a default for every sandbox or pick it per sandbox;
- **Images** (list, pull with progress, remove, prune) and **Volumes** views;
- a **New sandbox** sheet — everything `/add` can do, as a form (⌘N);
- a **⌘K command palette** with every TUI slash command.

The app talks to the same `nanosb-runtime` helper and sandbox supervisors as
the `nanosb` TUI and the language SDKs, so sandboxes started from one front end
show up in the others. Closing the app never stops a sandbox: reopening it
rebuilds the grid and reattaches every pane whose sandbox still runs.

## Platforms

| Platform | Status |
|---|---|
| macOS Apple Silicon (arm64) | Supported — `.dmg` |
| Linux x86_64 (KVM) | Supported — `.deb`, `.AppImage` |
| Linux arm64, macOS Intel | No release build |
| Windows 11 x64 | Supported — per-user `-setup.exe` (unsigned); verified end to end (installer, runtime install, sandboxes, terminal, skills and MCP) on a Windows 11 x64 test machine |

## Install

Run the desktop installer:

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.sh | bash
```

It downloads the app for your computer, checks its sha256 against the
release's `checksums-desktop.sha256` (and stops on any mismatch), and installs
it without `sudo`:

- **macOS (Apple Silicon):** `Nanosandbox.app` goes to `/Applications`, or to
  `~/Applications` when you cannot write to `/Applications`. The app is ad-hoc
  signed (there is no Apple Developer ID yet), but a download with `curl` is
  not quarantined, so it opens with no Gatekeeper prompt:
  `open -a Nanosandbox`. To update, quit the app and run the installer again.
- **Linux (x86_64):** the AppImage goes to
  `~/.local/share/nanosandbox-desktop/Nanosandbox.AppImage`, with the command
  `nanosandbox-desktop` in `~/.local/bin` and a **Nanosandbox** entry in your
  applications menu. AppImages need FUSE 2: `sudo apt install libfuse2`
  (`libfuse2t64` on Ubuntu 24.04 and later). To install the `.deb` instead, run
  the installer with `NANOSB_DESKTOP_FORMAT=deb`; it tells you it will run
  `sudo apt-get install` first.

`NANOSB_VERSION=0.4.0` installs a given release instead of the latest. The
installer writes nothing under `~/.nanosandbox`; the app installs its runtime
there on first launch.

On **Windows 11 x64**, run the PowerShell installer as your normal user (no
administrator rights):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.ps1 | iex"
```

If that URL answers 404 (GitHub's "latest" release can be an `sdk-v*` one),
use the versioned form, e.g.
`irm https://github.com/nanosandboxai/nanosandbox/releases/download/v0.4.0/install-desktop.ps1 | iex`.

It checks `nanosandbox-desktop-windows-amd64-setup.exe` against
`checksums-desktop.sha256` the same way and runs it silently. The app goes to
`%LOCALAPPDATA%\Nanosandbox` with a **Nanosandbox** entry in the Start menu.
The installer is not signed yet, but a download made by the script gets no
SmartScreen prompt. Set `$env:NANOSB_VERSION = '0.4.0'` first to install a
given release. Windows on Arm64 and Windows 10 are refused. If the Windows
Hypervisor Platform feature is off, the script shows the command that turns
it on (`Enable-WindowsOptionalFeature -Online -FeatureName
HypervisorPlatform -All`, as administrator, then restart Windows) and asks
whether to run it for you in an administrator window (say no, or decline the
prompt, and the app stays installed). Quit the app before
you run the installer again to update it.

To uninstall (sandboxes, images and the CLI are kept; add
`PURGE_DESKTOP_DATA=1` to also remove the app's own data in
`~/.nanosandbox/desktop`, including its saved keys):

```bash
curl -fsSL https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.sh | bash
```

On Windows (quit the app first; add `-RemoveData` when running the file, or
set `$env:PURGE_DESKTOP_DATA = '1'`, to also remove
`%USERPROFILE%\.nanosandbox\desktop`):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.ps1 | iex"
```

### Download an installer instead

From the [latest release](https://github.com/nanosandboxai/nanosandbox/releases/latest):

- **macOS:** `nanosandbox-desktop-darwin-arm64.dmg`. Open it, drag
  **Nanosandbox** to Applications, and start it from Applications (not from the
  mounted disk image). A `.dmg` downloaded in a browser is quarantined and the
  app has no Developer ID signature, so macOS blocks the first launch: open
  **System Settings → Privacy & Security**, find the message about
  Nanosandbox and click **Open Anyway**.
- **Linux:** `nanosandbox-desktop-linux-amd64.deb`
  (`sudo apt install ./nanosandbox-desktop-linux-amd64.deb`) or
  `nanosandbox-desktop-linux-amd64.AppImage` (`chmod +x` it and run it). Your
  user needs read and write access to `/dev/kvm`, as for the CLI. The app
  checks it before it starts the runtime; if you lack access, run
  `sudo usermod -aG kvm $USER`, then log out and back in.
- **Windows 11 x64:** `nanosandbox-desktop-windows-amd64-setup.exe`,
  a per-user installer (no administrator rights). It is not signed yet, so
  when downloaded in a browser SmartScreen shows "Windows protected your PC": choose *More info → Run
  anyway* after checking the file against `checksums-desktop.sha256`. Windows
  Hypervisor Platform must be on, as for the CLI; the app checks it at
  launch. The app does not update itself on Windows yet: install the next
  version's `-setup.exe` over this one.

The runtime (`nanosb-runtime`, gvproxy, libkrunfw and the guest exec agent) is
**bundled**, and the app manages it — no separate install step. The app
copies it into its own folder, `~/.nanosandbox/desktop/runtime/<version>/`
(under `$NANOSB_HOME` when set), and runs only those files: it never writes or
uses the CLI's runtime (`~/.nanosandbox/bin`, `libs`, `guest-bin`), and its
runtime listens on its own socket, `~/.nanosandbox/desktop/helper.sock`.
Sandboxes and images are shared with the CLI and TUI. A new app version adds
its own folder beside the previous one, so running sandboxes keep their
files; a folder is removed once no running sandbox uses it. The app starts the
runtime, checks it every few seconds and restarts it if it stops; your
sandboxes keep running while it restarts.

On the first launch, and after an update, the app shows what it does in a
startup screen: **Check this computer** (macOS with Hypervisor.framework, or
Linux with `/dev/kvm` you can read and write: the same checks as
`nanosb doctor`), **Install the runtime** (with a progress bar), **Check
runtime files**, **Start the runtime** and **Check your data** (your
sandboxes and images, and whether the `nanosb` command you also have
installed is new enough to share them). It also shows when the runtime is not
ready about a second after launch. When everything passes it closes by itself;
a normal launch never shows it. If a step fails, it says why, gives the exact
command to fix it with a **Copy** button, and offers **Check again**,
**Repair installation** (when the runtime files are broken) and **Quit**;
**Show details** lists what was done.

> If a release was published without Apple notarization, macOS blocks the
> first launch. Allow it under *System Settings → Privacy & Security*, or run
> `xattr -dr com.apple.quarantine /Applications/Nanosandbox.app`.

## Where it keeps its state

| File | Contents |
|---|---|
| `~/.nanosandbox/desktop/workspace.json` | The Workspace: which sandbox each pane shows, focus, zoom, hidden panes, tabs or grid, and each pane's project clone. A corrupt file is set aside as `workspace.json.bak` and the app starts empty. |
| `~/.nanosandbox/desktop/recent.json` | Recently used projects (up to 20). |

Both live under `$NANOSB_HOME/desktop/` when `NANOSB_HOME` is set.

While the runtime starts or restarts, the status bar says so and the app
waits for it. If it cannot be started after three attempts, a banner under the
toolbar says why in one line (*Details* shows the helper's last log line and
paths) with **Restart runtime**, **Repair installation** (copies the bundled
runtime into its folder again, then restarts; asks first) and **Open helper log**. The
helper's own messages go to `~/.nanosandbox/logs/helper.log`.

If a file sandboxes need is missing — the guest exec agent
(`~/.nanosandbox/desktop/runtime/<version>/guest-bin/exec-agent`) or
`libkrunfw` — the
runtime still runs but no sandbox can start (a missing `gvproxy` is only a
warning: sandboxes start with simpler networking and may clash on ports): a banner says which file is
missing and where ("Sandboxes cannot start: The runtime files are
incomplete: exec-agent is missing from …"), with **Repair installation**,
and New sandbox keeps Create disabled with the same reason. A create that
fails anyway says why on its pane and in one notification. Keep
`NANOSB_HOME` short: the runtime's socket, `$NANOSB_HOME/desktop/helper.sock`, must fit
in 104 bytes on macOS (108 on Linux), and the app says so instead of starting
a helper that could not listen there.

## Known limitations

- Terminal output can mangle a multi-byte character split across two reads
  inside the guest (a guest exec-agent fix is planned).
- On macOS, apps started from Finder or the Dock do not see variables exported
  in your shell profile: "pass from environment" in the New sandbox sheet will
  not find API keys set only in `~/.zshrc`. Use an env file or the Secrets page, or
  start the app from a terminal.
- The Volumes view needs at least one running sandbox.
- Image listing fails (rather than guessing) while a directory under
  `~/.nanosandbox/sandboxes` has no readable `config.json`; remove the stray
  directory.
- On Linux the ⌘ shortcuts use the Super key.
- When you quit, the app stops the runtime helper only if it started it, no
  sandbox is running and no other client (the CLI, TUI or an SDK) is
  connected; otherwise the helper keeps running. On Linux the app cannot yet
  tell whether other clients are connected, so it always leaves the helper
  running there.
