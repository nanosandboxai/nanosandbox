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
| Windows 11 x64 | Supported — per-user `-setup.exe` (unsigned) |

## Install

Download from the [latest release](https://github.com/nanosandboxai/nanosandbox/releases/latest):

- **macOS:** `nanosandbox-desktop-darwin-arm64.dmg`. Open it, drag
  **Nanosandbox** to Applications, and start it from Applications (not from the
  mounted disk image).
- **Linux:** `nanosandbox-desktop-linux-amd64.deb`
  (`sudo apt install ./nanosandbox-desktop-linux-amd64.deb`) or
  `nanosandbox-desktop-linux-amd64.AppImage` (`chmod +x` it and run it). Your
  user needs access to `/dev/kvm`, as for the CLI.
- **Windows 11 x64:** `nanosandbox-desktop-windows-amd64-setup.exe`,
  a per-user installer (no administrator rights). It is not signed yet, so
  SmartScreen shows "Windows protected your PC": choose *More info → Run
  anyway* after checking the file against `checksums-desktop.sha256`. Windows
  Hypervisor Platform must be on, as for the CLI.

The runtime (`nanosb-runtime`, gvproxy, libkrunfw and the guest exec agent) is
**bundled**, and the app manages it — no separate install step. On every
launch it installs the bundled runtime into `~/.nanosandbox` (or
`$NANOSB_HOME`), or updates an older one there; an update waits while
sandboxes are running, and the app tells you so. If the CLI or an SDK
installed a **newer** runtime, the app uses that one. The app starts the
runtime, checks it every few seconds and restarts it if it stops; your
sandboxes keep running while it restarts.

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
paths) with **Restart runtime**, **Repair installation** (puts the bundled
runtime files back, then restarts; asks first) and **Open helper log**. The
helper's own messages go to `~/.nanosandbox/logs/helper.log`.

If a file sandboxes need is missing — the guest exec agent
(`~/.nanosandbox/guest-bin/exec-agent`) or `libkrunfw` — the
runtime still runs but no sandbox can start (a missing `gvproxy` is only a
warning: sandboxes start with simpler networking and may clash on ports): a banner says which file is
missing and where ("Sandboxes cannot start: The runtime files are
incomplete: exec-agent is missing from …"), with **Repair installation**,
and New sandbox keeps Create disabled with the same reason. A create that
fails anyway says why on its pane and in one notification. Keep
`NANOSB_HOME` short: the runtime's socket, `$NANOSB_HOME/helper.sock`, must fit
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
