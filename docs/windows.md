# nanosandbox on Windows

nanosandbox runs on Windows 11 x64. Each sandbox is a small Linux virtual
machine run by the Windows Hypervisor Platform (WHP) through libkrun, one VMM
process per sandbox, started as the normal user. No WSL, no Docker Desktop and
no Hyper-V Manager are involved, and nothing needs administrator rights at run
time. The only admin step is turning on the Windows Hypervisor Platform
feature, once per machine.

Every command and capability exercised on a release install, with evidence:
[`live-verification-windows.md`](live-verification-windows.md).

## Requirements

| Requirement | Why | Check id |
|---|---|---|
| Windows 11, build 22000 or later | WHP features libkrun uses | `windows_build` |
| x64 (AMD64) processor | Arm64 is not supported | `arch` |
| Virtualization (Intel VT-x / AMD-V) enabled in UEFI/BIOS | WHP needs it | `firmware_virtualization` |
| The **Windows Hypervisor Platform** optional feature | runs the microVMs | `hypervisor_platform` |
| This user can create a WHP partition | no admin at run time | `whp_partition` |
| 2 GiB free at the nanosandbox home (10 GiB recommended) | images and sandbox disks | `disk` |

`nanosb-win-setup check` runs these checks (the installer runs it for you);
see [Troubleshooting](#troubleshooting).

Turning on the Windows Hypervisor Platform (admin, then restart Windows):

```powershell
Enable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform -All
```

or Settings > System > Optional features > More Windows features > Windows
Hypervisor Platform. `install.ps1` offers to do this for you in a separate
elevated window.

## Install

Each release (`vX.Y.Z`) carries, next to the macOS and Linux assets:

| Asset | What it is |
|---|---|
| `nanosb-windows-amd64.zip` | The CLI/TUI install zip: `bin\` with `nanosb.exe`, `nanosb-runtime.exe` (SDK helper), `nanosb-win-setup.exe` (machine check), `krun.dll`, `libkrunfw.dll` (guest kernel), `libkrunfw.docker-netfilter`, `gvproxy.exe` (networking), `krun-init` and `exec-agent` (guest side); `install.ps1`, `uninstall.ps1`, `SHA256SUMS`, licenses |
| `nanosandbox-runtime-windows-amd64.zip` | The runtime bundle the language SDKs install on their own (see [SDKs](#sdks)) |
| `install.ps1`, `uninstall.ps1` | The per-user installer, also inside the zip |
| `nanosandbox-desktop-windows-amd64-setup.exe`, `install-desktop.ps1`, `uninstall-desktop.ps1`, `checksums-desktop.sha256` | The desktop app's installer and its scripts (see [Desktop app](#desktop-app)) |
| `*.sha256`, `checksums-windows-amd64.sha256`, `checksums.sha256` | SHA-256 checksums |

### One line

In a terminal, as your normal user (no admin):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install.ps1 | iex"
```

This downloads `nanosb-windows-amd64.zip` from the latest release, checks it
against its published `.sha256`, then installs it as below. Set
`$env:NANOSB_VERSION = 'X.Y.Z'` first to install a given release.

### With install.ps1 and a downloaded zip

In PowerShell, as your normal user:

```powershell
$v = 'X.Y.Z'   # the release to install
$base = "https://github.com/nanosandboxai/nanosandbox/releases/download/v$v"
Invoke-WebRequest "$base/nanosb-windows-amd64.zip" -OutFile nanosb-windows-amd64.zip
Invoke-WebRequest "$base/nanosb-windows-amd64.zip.sha256" -OutFile nanosb-windows-amd64.zip.sha256
Invoke-WebRequest "$base/install.ps1" -OutFile install.ps1
# Compare with the published checksum before installing.
(Get-FileHash -Algorithm SHA256 nanosb-windows-amd64.zip).Hash.ToLower()
Get-Content nanosb-windows-amd64.zip.sha256
powershell -ExecutionPolicy Bypass -File install.ps1 -Source .\nanosb-windows-amd64.zip
```

`install.ps1`:

- without `-Source`, downloads the release zip (the latest, or `-Version` /
  `$env:NANOSB_VERSION`) and refuses it if it does not match its `.sha256`;
- verifies every file against `SHA256SUMS` and refuses a modified zip before
  copying anything;
- copies `bin\` to `%USERPROFILE%\.nanosandbox\bin` (or `$env:NANOSB_HOME\bin`)
  and adds that directory to your **user** `PATH` (open a new terminal to pick
  it up; `-NoPath` skips this);
- runs `nanosb-win-setup check` and prints each check with its fix;
- if the Windows Hypervisor Platform is off, asks whether to turn it on
  (`-EnableHypervisorPlatform Yes|No` answers without asking);
- records what it added in `<home>\install.json` and exits 1 if a check failed.

Then, in a new terminal:

```powershell
nanosb doctor
nanosb
```

### With winget

Once the package `NanosandboxAI.Nanosandbox` is published to the winget
repository:

```powershell
winget install NanosandboxAI.Nanosandbox
nanosb-win-setup check
```

winget runs `nanosb-win-setup install` from the same zip: it installs per
user (no admin) into the same place as `install.ps1`, puts `nanosb` and
`nanosb-win-setup` on the user `PATH` and lists nanosandbox in Apps &
features. `winget uninstall NanosandboxAI.Nanosandbox` removes the files
and the `PATH` entry again and keeps sandboxes and images. It does not turn
on the Windows Hypervisor Platform: do that as shown under
[Requirements](#requirements).

### Uninstall

```powershell
powershell -ExecutionPolicy Bypass -File uninstall.ps1             # keep sandboxes and images
powershell -ExecutionPolicy Bypass -File uninstall.ps1 -RemoveData # also delete the home, if install.ps1 created it
```

`uninstall.ps1` removes exactly what `install.json` records: the installed
files and the `PATH` entry (the user `PATH` is restored byte for byte).
A winget install writes the same record, so `uninstall.ps1` also removes a
winget install (and its Apps & features entry). Stop
running sandboxes first. The Windows Hypervisor Platform feature is left on;
turn it off with
`Disable-WindowsOptionalFeature -Online -FeatureName HypervisorPlatform` (admin)
if nothing else uses it.

### Files and locations

| Path | Contents |
|---|---|
| `%USERPROFILE%\.nanosandbox` | the nanosandbox home (`NANOSB_HOME` moves it) |
| `<home>\bin` | `nanosb.exe` and its support files; `nanosb-runtime.exe` loads `krun.dll`, `libkrunfw.dll` and `krun-init` from its own directory (`NANOSB_DEPS_DIR` overrides) |
| `<home>\bin\exec-agent` | the in-guest exec agent (`NANOSB_GUEST_BIN_DIR` or `<home>\guest-bin` take precedence) |
| `<home>\bundles\<id>\run\net` | a running sandbox's network sockets and `gvproxy.log`. Windows takes socket paths of at most 107 bytes, so with a home of more than 37 bytes they are in `%TEMP%\nsb-<first 12 hex digits of the id>` instead, removed when the sandbox stops (after a killed supervisor it stays until `nanosb cache prune`). If that path is too long as well, the start fails and names it |

## Desktop app

The desktop app (see [`desktop.md`](desktop.md)) is a separate per-user
installation with its own bundled runtime; it shares sandboxes and images
with the CLI and never writes the CLI's `<home>\bin`. Install it in
PowerShell as your normal user (no admin):

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/install-desktop.ps1 | iex"
```

If that URL answers 404 (GitHub's "latest" release can be an `sdk-v*` one),
use the versioned form, e.g.
`irm https://github.com/nanosandboxai/nanosandbox/releases/download/v0.4.0/install-desktop.ps1 | iex`.

`install-desktop.ps1` refuses anything but Windows 11 x64 (Arm64 is not
supported), downloads `nanosandbox-desktop-windows-amd64-setup.exe` and
`checksums-desktop.sha256` from the release (`$env:NANOSB_VERSION` picks one,
default the latest) and refuses a mismatch, then runs the NSIS installer
silently. The app goes to `%LOCALAPPDATA%\Nanosandbox` and registers under
`HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\Nanosandbox`.
`Invoke-WebRequest` marks nothing as downloaded from the internet, so the
unsigned installer starts without the SmartScreen prompt. If the Windows
Hypervisor Platform is off it prints the `Enable-WindowsOptionalFeature`
command above and, like `install.ps1`, asks whether to run it in an
elevated window, only in an interactive console (`-EnableHypervisorPlatform
No`, or `$env:NANOSB_DESKTOP_ENABLE_WHP = 'No'` under `iex`, skips it; it
never elevates on its own); declining that prompt leaves the app installed. A local build installs
with `-Asset <setup.exe> -Checksums <file>` (or `-SkipVerify`).

```powershell
powershell -ExecutionPolicy Bypass -c "irm https://github.com/nanosandboxai/nanosandbox/releases/latest/download/uninstall-desktop.ps1 | iex"
```

`uninstall-desktop.ps1` runs the app's own uninstaller silently and keeps
`<home>\desktop` (the app's runtime copy, settings and secret store) unless
`-RemoveData` or `PURGE_DESKTOP_DATA=1`; sandboxes, images and the CLI are
always kept. Both scripts refuse while the app runs. Details:
[`desktop.md`](desktop.md#install).

## SDKs

Every language SDK's `ManagedRuntime` provisions the runtime on Windows by
itself: when `<home>\bin\nanosb-runtime.exe` is missing it runs its embedded
`ensure-runtime.ps1` (Windows PowerShell, no admin), which downloads
`nanosandbox-runtime-windows-amd64.zip` from
`https://github.com/nanosandboxai/nanosandbox/releases/download/v<version>/`
and unpacks it into the nanosandbox home. Settings:

| Variable | Effect |
|---|---|
| `NANOSB_VERSION` | runtime version to install (the SDK pins its own) |
| `NANOSB_RUNTIME_SHA256` | expected SHA-256 of the bundle (default: the `.sha256` file published beside it); a mismatch installs nothing |
| `NANOSB_RUNTIME_URL` | base URL instead of the GitHub release (a mirror); without the `.sha256` file there, set `NANOSB_RUNTIME_SHA256` |
| `NANOSB_OFFLINE=1` | never download; fail if the runtime is missing |
| `NANOSB_HOME` | install root; `C:/x` and `C:\x` name the same one |

The SDKs talk to the helper over a named pipe (`\\.\pipe\nanosb-<hash>`) and
check that the pipe's server is the same user before sending anything; see
[`protocol/protocol.md`](protocol/protocol.md) section 2.1.

## Differences from macOS and Linux

### Project workspaces

**The desktop app and the TUI** work on Windows as on macOS and Linux: a sandbox
with a git project gets a clone that the host makes under
`%NANOSB_HOME%\clones`, shared into the sandbox at the project's mount point.
Changes, Sync, Discard, Create PR, Kill and Recreate all use that clone, folders
with several repositories work, and the image needs no `git`. A folder that is no
git repository is shared itself. The price is that the files lie on NTFS and
every access from the sandbox crosses into Windows:

- Trees with many small files (`node_modules`, large checkouts) are slower than
  on the sandbox's own disk. Install dependencies outside the project folder
  where that matters.
- File watchers in the sandbox (hot reload, `inotify`) do not see changes made
  on Windows; let them poll. They do see what the sandbox itself changes.

Symbolic links and executable files are what they are on macOS and Linux: links in
the project are links in the sandbox, `chmod +x` lasts, and both are in the
commits that the agent makes and in those that a Kill, a Remove or the app's Commit makes.
They are kept as WSL keeps them, so programs on Windows other than the app may
show such a link as an empty file. A program on Windows that replaces an
executable file in the clone (an editor that saves by renaming) takes the mark
off. On a drive that keeps no such marks (FAT32, exFAT) links arrive as small
text files and modes are not recorded.

The files of the clone have the line ends the project has in git (LF, unless a
`.gitattributes` says otherwise), whatever `core.autocrlf` is on Windows, so
scripts run and `git status` in the sandbox is empty after the create. Your own
folder keeps its line ends.

**Sandboxes the app or the TUI made with 0.4.0-rc1 to rc5** worked on a clone of
their own on the sandbox's disk, which the app did not show. They go on that way
until you remove them, and say so when they start:

- One that runs keeps running. Stop it: its work goes to your repository's
  `refs/nanosb/<id>`, and the app names the ref.
- A stopped one starts also when the app's own clone of it is gone. If its work
  was not saved, start it and stop it again. `nanosb -r` starts a session's sandbox
  that way too: it goes on with what is on its disk.
- A Kill refuses while its work is not all in the project, and keeps its clone;
  its disk stays in any case. Remove and Recreate ask, with what was saved and what
  is only on its disk (see *What a save does not bring* below).
- To work in the shared clone, stop it, copy out what you need, and choose Recreate
  and *Recreate anyway* (in the TUI `/restart --discard-unsaved`). The agent's
  conversations and sign-ins and the installed packages stay. Merge the ref the app
  named to go on with the earlier work.
- For a folder with several repositories those versions could not save: start the
  sandbox and copy out what you need.

**`nanosb apply`** and the desktop's *Import sandbox.yml* work in the project
folder itself, as on macOS and Linux: what the sandbox changes or deletes there is
changed at once, in a git repository on the branch you have checked out, and
repositories inside the folder are worked on where they are. `branch:` and
`auto_sync:` have no effect then. What differs on Windows is under `shared` below.
`workspace.mode` in `sandbox.yml`:

- **Not written (default), or `shared`**: the project folder itself.
- **`isolated`**: only Windows does something else then: the project is cloned to
  the sandbox's own disk. For many small files and for file watchers inside the
  project that is faster and closer to Linux, but the work is not in your folder
  until it is saved, and a save does not bring everything (below). It needs a git
  repository with a commit, and git 2.31 or newer on your computer (an older one is named
  when the sandbox starts: its saves can fail until you update it); any other folder is
  shared anyway, and `apply` says so.

**Changed after 0.4.0-rc5:** up to it `isolated` was the default on Windows. A
sandbox made then keeps its own disk, also after an update: nothing is switched
while work may be there alone. `nanosb apply` starts it as before and says how to
change over: stop it (that saves its commits), copy out what git ignores, `nanosb rm
--discard-unsaved`, and apply again. To keep it that way, write `mode: isolated`.
(For a folder that is no git repository 0.4.0-rc1 to rc5 made a copy that no save can
bring back, with repositories in it as empty folders. Such a sandbox starts as
before with a notice, and always counts as unsaved: copy out what you need.)

In detail:

- **`isolated`**: the sandbox works on its own git clone on the
  guest's disk. Changes move by git, every 2 s with `auto_sync: true`: your
  branches into the guest (`refs/remotes/host/*`), the sandbox's branch into
  your repository's `refs/nanosb/<id>`. No branch of yours is written: `nanosb stop`
  says which ref to merge (`git merge refs/nanosb/<id>`). None of the share limits below apply. Every stop first commits what is not committed yet (in each
  worktree, as the sandbox's user, without hooks) and brings the sandbox's
  branch to `refs/nanosb/<id>`, its other branches, its tags, a detached HEAD, stashes
  and other worktrees with work of their own to `refs/nanosb-more/<own>/…`, and
  its contents in Git LFS to your LFS store, each checked (up to 64 GB at
  once; one that the sandbox has and that can't be brought counts as left there until your
  store has it, also after you merged its commit: `lfs-due.json` in the sandbox's folder.
  Merge the work, or give it a branch, before you run `git lfs prune`: that keeps the
  contents of branches and tags only, and a later save does not notice what it removed).
  That is done twice: first while programs still run, as it takes the longest, then
  they are ended (SIGTERM, 5 s, SIGKILL; an open shell also SIGHUP, once it is alone in its terminal; a kill gives them 1 s, and nothing new
  starts), and what they wrote meanwhile is saved the same way. Only that second
  part makes the save complete: nothing is written after it. A sandbox whose guest
  agent can't do that is of an earlier version, and gets a new one at its next
  start. A stop goes on as long as the host makes progress (20 s without any
  end it); a kill does the same within 30 s, and a second kill ends it at
  once: a large save then usually stays on the sandbox's disk until its next
  Stop. After the save the guest writes its disks and holds them (`FLUSH`, 15 s
  at most, a kill's 1 s), then the VM ends (10 s). While the save runs, the
  supervisor writes how far it got to `save-progress.json` in the sandbox's
  folder (`started_ms`, `moved_bytes`, `moved_ms`), and every wait for a stop
  goes by it the same way (`nanosb_host::supervisor::save_progress`): `nanosb
  stop`, `nanosb apply`, the desktop's Stop, Remove and Recreate wait their
  usual time (75 s; the desktop's "taking longer than usual" after 50 s), and
  beyond it as long as the save moves on (it grew in the last 20 s, for 2 h at
  most), then 30 s for the flush and the VM's end. Meanwhile the desktop says
  "Saving its work · 12 MB" (no size below 1 MB: while git works, `moved_bytes` grows by
  one a second), not that it is late; only a save that stalls is.
  A kill keeps its 30 s. A start that never brings the guest up changes nothing. When a
  headless workload ends by itself, the guest keeps the VM up (2 minutes at
  most if the host does not answer, as long as it saves otherwise) while the
  host saves, then the VM ends with the workload's exit code. A save the host
  can't finish then stays on the disk, and *Save and remove* does it later.
  The desktop's *Save and remove* starts the sandbox without its workload,
  only for its stop to save. A sandbox without a `branch:` gets
  one name at its first start, `nanosb/<id>`, kept for its life in the file
  `workspace-branch` of its folder, so every save goes to the same
  `refs/nanosb/<id>` (one made by an earlier version keeps the branch its own
  first start made). `<own>` is a name that no other sandbox has, also a fork or one with
  the same branch: the branch in lower case and 16 random hex digits, kept in
  `saved-refs.json` of the sandbox's folder. Where `refs/nanosb/<id>` is another
  sandbox's (the same `branch:`, a fork), or can't be there beside one (`fix` and `Fix`,
  `a/b` and `a`), the sandbox's branch goes to `refs/nanosb/<own>` instead, at every save;
  a notice then says so, at the stop (`nanosb stop`, the desktop) and at each later start
  (also in the TUI). `nanosb stop` and the questions before a remove always name the ref. Work that earlier versions saved to
  `refs/nanosb-more/<id>/…` stays there. A branch whose name has other characters than
  letters, digits, `.`, `_`, `-` and `/` goes to `<own>` too: a ref in a command that
  nanosb shows is always a plain name. To list the refs that are merged into the branch
  you are on now, run `git for-each-ref --merged=HEAD refs/nanosb refs/nanosb-more` in the
  project; to delete those (Git Bash): `git for-each-ref --merged=HEAD
  --format='delete %(refname) %(objectname)' refs/nanosb refs/nanosb-more | git
  update-ref --stdin`. Repositories inside the project (a clone, a submodule) with work of
  their own are named, not brought, and so is a folder or a repository there that
  can't be read, and a changed file that git was told not to look at (`git update-index
  --skip-worktree`, `--assume-unchanged`). A commit that only a tag holds in a
  repository inside the project is not noticed: a clone's own release tags look the
  same. Each complete save is recorded for its
  run; without one (a forced stop, a supervisor or a computer that stopped
  meanwhile, or a save that could not bring everything) the sandbox's work
  counts as unsaved: `nanosb rm`, `nanosb gc`, `nanosb apply --prune`, the TUI's
  `/gc` and the desktop's Remove, Prune and clean-up keep it, and `nanosb apply`
  does not make it again with another project, mount point or `mode: shared`. Start it, then stop it, to
  save its work (the desktop's *Save and remove* does both, then removes it);
  `nanosb rm --discard-unsaved` or the desktop's *Remove and lose its work*
  removes it anyway.

  **What a save does not bring.** A save brings what git has: commits, and what it
  can commit. It never brings the files git ignores (`.env`, build output,
  databases): the record names the topmost of them and how many there are, and every
  question before a remove says so. The save is complete all the same. (A save by
  0.4.0-rc5 or earlier did not end programs first: it may lack what they wrote last.)
  A complete save also counts only as long as a ref of the project has its commit:
  delete `refs/nanosb/<id>`, or one under `refs/nanosb-more/<own>/`, without merging it, and the sandbox counts as unsaved
  again. So nothing deletes a sandbox
  with an `isolated` workspace on the word of its record, however complete its last
  save was. `nanosb rm`, `nanosb gc`, `nanosb apply --prune` (its `--dry-run` says
  "kept"), `/gc`, an SDK's or the helper's remove, also with force, and a create
  that replaces the sandbox keep it and name the ref and commit that hold its work;
  the desktop's Remove asks with the same words. The desktop's Recreate
  asks (*Recreate anyway*), and `/restart` in the TUI needs `--discard-unsaved`; both
  want the sandbox stopped first and keep the agent's conversations and sign-ins. `nanosb
  restart --new-disk` and an `apply` with another project refuse too,
  and so does every start that would make the disk anew (`fresh_rootfs: true`), a `nanosb run` or an SDK's create under its name, and a
  snapshot restored over it. Nothing is stopped before such a refusal, and `nanosb
  apply --dry-run` says "refused".
  Copy out what you need, then remove it with `nanosb rm --discard-unsaved` or the
  desktop's *Remove anyway*; a damaged disk is replaced with `nanosb restart
  --new-disk --discard-unsaved`.
- **`shared` (best effort)**: the project directory itself is mounted over
  virtio-fs from NTFS. Guest writes land at once, but: names differing only by
  case are one file, as on Windows itself, POSIX modes
  and symlinks are emulated (see the symbolic links note below), guest
  inotify watchers do not see host edits (use polling), and trees with many
  small files are slow.

**What differs from macOS and Linux when a sandbox works in your own folder:**

- **Line ends.** Git for Windows checks files out with CRLF by default. git in the
  sandbox is told so (`core.autocrlf=input` in `GIT_CONFIG_PARAMETERS`; a setting of your own in the
  sandbox's `env:` counts instead): it
  sees no change in them and commits LF. New files, and files that git in the sandbox
  checks out, have LF; git on Windows takes them as unchanged. A script that was
  checked out with CRLF does not run in the sandbox: give it `eol=lf` in
  `.gitattributes`.
- **Upper and lower case** are as on macOS: your folder is mounted as it is, so
  `Readme.md` and `README.md` are one file in the sandbox too. (0.4.0-rc1 to rc5 made
  every folder that a sandbox could write to case-sensitive, and it stays so. Programs on
  Windows then find a file only by its exact name. `fsutil file setCaseSensitiveInfo
  <folder> disable` undoes it, folder by folder.) If such a start was cut off, some
  files of a folder can be left beside it, in a folder named
  `.nanosb-cs-<folder's name>-0` (or another number up to 7). The next start that
  shares the same folder moves them back. It does not find them once you undid the
  setting or share another folder: then move what is in it back yourself, all but the
  empty file `.nanosb-cs-staging`, and delete the `.nanosb-cs-…` folder.
- **Executable files and links.** Git for Windows records neither in its
  repositories (`core.fileMode` and `core.symlinks` are false), and git in the sandbox
  goes by that: `chmod +x` works there but is not in its commits (`git add --chmod=+x`
  records it), links of the project are small text files, and a link the sandbox makes
  can show as changed or unreadable to git on Windows.
- **Packing.** git in the sandbox does not pack the repository by itself (`gc.auto=0`):
  objects that Git for Windows wrote are read-only and can't be deleted from there. Your git does it.
- **Speed and watchers**, as above.

A clone (the desktop's *Git repo*, the TUI's `/add --project`) has none of the first
three: it belongs to nanosandbox, which makes its folders case-sensitive, as on Linux.

`patches` and `scripts` of a spec (SDKs) are applied as on macOS and Linux. The files
that `copy_file` and `copy_dir` name are put on the small disk that the sandbox boots
from, anew on each start. Links in them stay as they are, so a junction or a link of
Windows' own with an absolute target (`C:\…`), as pnpm makes them in `node_modules`, leads
nowhere in the sandbox. Copy the folder it leads to as well, or install in the sandbox.

Windows stores no Linux owner for its files. In a writable shared folder they
belong to the sandbox's user (or to the `uid` / `gid` set for the mount), also
those that an editor or git on Windows adds or replaces while the sandbox runs.
Limits:

- For up to 5 s after an owner changed, `ls` may show the old one, `chmod` and
  other calls for the owner only can fail with "Operation not permitted", and
  access that was taken away can last. Reading and writing are not refused.
- Files that a sandbox creates are stored as its user's. Another sandbox with a
  different user on the same folder cannot change them.
- A folder added to a running sandbox (`mount_add`) is given to the user with
  what is in it then. **What a program on Windows adds or replaces there later is
  root's**, so the user can read it but not change it. Add the folder when you
  create the sandbox to avoid that; a restart removes live mounts.
  In a folder with many files the change of owner goes on after `mount_add`
  has answered; if it fails, the sandbox's notices say so.
- `uid` and `gid` have no effect on a read-only mount. The sandbox's notices say
  so.
- This needs the `krun.dll` and the guest agent of the same release. Don't mix
  them: with only one of the two updated, files can stay read-only for the user.
  A running sandbox keeps the `krun.dll` it started with, but a restart in place
  (`nanosb restart`, `/restart`) already takes the new guest agent. **So after an
  update of the command line, stop running sandboxes and start them again
  instead of restarting them.**
- A file or folder you move with `mv` inside a shared folder keeps its owner,
  and so does everything in the folder, also when it moves into or out of a
  live mount.

Other limits of shared folders:

- Windows can't store file names that aren't valid UTF-8, so creating one in a
  shared folder fails with "Invalid or incomplete multibyte or wide
  character".
- Symbolic links made in a sandbox always work there. Ordinary Windows
  programs follow them only with Developer Mode on, and only if the link's
  target doesn't contain `..`; Git Bash, Cygwin and WSL follow all of them.
- Punching holes in files (`fallocate --punch-hole`) isn't supported in a
  shared folder.
- If a container in the sandbox uses one of your project files directly
  (`docker run -v`), and your editor keeps a backup copy when it saves, the
  container can stay on the old version. Restart the container to see the new
  one.

Drives other than NTFS:

- On a FAT32 or exFAT drive, file names that differ only in upper and lower
  case are the same file. A project with two such names (`Makefile` and
  `makefile`) keeps only one of them there.
- FAT32 and exFAT drives keep no Linux owners or permissions: `chmod` and
  `chown` succeed but change nothing, and everything belongs to the sandbox's
  user. Hard links, symbolic links and special files such as sockets can't be
  made there.
- A Dev Drive (ReFS) works like an NTFS drive.

Details and the measured behaviour: [`plans/windows-workspaces.md`](plans/windows-workspaces.md).

### Networking

Outbound traffic, DNS zones and DNS overrides, TCP/UDP publish and OAuth
callback forwarding work as on the other platforms through `gvproxy.exe`.
Published ports bind `127.0.0.1` only.

`network.scope` limits where the sandbox's outbound traffic may go. gvproxy
enforces it on the host, so nothing inside the guest can lift it. "Local
networks" are host loopback, private (RFC 1918), shared (RFC 6598) and
link-local addresses.

| `scope` | Host loopback | Local networks | Internet | DNS through the gateway |
|---|---|---|---|---|
| `any` (default) | yes | yes | yes | all names |
| `public` | no | no | yes | all names |
| `private` | yes | yes | no | all names |
| `group` | yes | no | no | the sandbox's DNS zones only |
| `none` | no | no | no | the sandbox's DNS zones only |

The guest reaches the host's loopback at `192.168.127.254`, which includes the
ports other sandboxes publish. A blocked TCP connection is reset; a blocked
UDP datagram or ping is dropped. Published ports and port forwards into the
sandbox work in every scope.

### Docker in the sandbox

`docker.enabled: true` runs `dockerd` inside the sandbox's Linux guest, as on
macOS and Linux; Docker Desktop is not used or needed. The Windows
`libkrunfw.dll` is built with the netfilter overlay Docker's bridge networking
needs, and the release ships the marker `bin\libkrunfw.docker-netfilter` next
to it, so the helper advertises both `docker` and `docker_bridge`: containers
can use the default bridge network and `-p` publishing inside the guest. If the
marker is missing (a hand-assembled install), only `docker` is advertised; use
`docker run --network host`. Configuration and threat model:
[`decisions/docker-in-microvm.md`](decisions/docker-in-microvm.md).

### Images

Images are `linux/amd64`. The image cache builds an ext4 disk per image
digest in user space (no mount, no admin).

## Troubleshooting

Start with the two checks; both run without admin:

```powershell
nanosb-win-setup check
nanosb doctor
```

`nanosb-win-setup check` (`--json` for machine-readable output, `--deps <dir>`
and `--home <dir>` to include the support files and disk checks) prints one
line per check with the fix for anything that is not `PASS`:

| Check | Failure | Fix |
|---|---|---|
| `windows_build` | older than build 22000 | Upgrade to Windows 11. |
| `arch` | not x64 | Windows on Arm is not supported. |
| `firmware_virtualization` | VT-x / AMD-V disabled | Enable "Virtualization Technology" / "SVM Mode" in UEFI/BIOS, restart. |
| `hypervisor_platform` | `WinHvPlatform.dll not found` | Turn on the Windows Hypervisor Platform (see [Requirements](#requirements)), restart. |
| `hypervisor_platform` | feature installed but the hypervisor is not running | Restart; if it persists, `bcdedit /set hypervisorlaunchtype auto` (admin) and restart. |
| `whp_partition` | creating a partition fails | Another hypervisor product or a Device Guard policy blocks WHP for this user; check them, restart. |
| `deps` | `krun.dll`, `libkrunfw.dll` or `gvproxy.exe` missing | Reinstall with `install.ps1`. |
| `disk` | under 2 GiB free (warns under 10 GiB) | Free space, or set `NANOSB_HOME` to another drive. |

`nanosb doctor` reports `WHP support files missing from <dir> (set
NANOSB_DEPS_DIR)` when `krun.dll`, `libkrunfw.dll` or `krun-init` are not next
to the executable: reinstall, or point `NANOSB_DEPS_DIR` at the directory that
has them.

Other errors:

- **`ensure-runtime: sha256 mismatch`** (SDKs): the downloaded bundle does not
  match the published `nanosandbox-runtime-windows-amd64.zip.sha256`, or
  `NANOSB_RUNTIME_SHA256` when that is set. Check that value, or the mirror in
  `NANOSB_RUNTIME_URL`.
- **`ensure-runtime: cannot get the runtime's checksum`** (SDKs): the mirror
  has no `.sha256` file beside the bundle, or it cannot be reached. Publish it
  there or set `NANOSB_RUNTIME_SHA256`.
- **`ensure-runtime: runtime missing and NANOSB_OFFLINE=1`**: install the
  bundle first (unpack `nanosandbox-runtime-windows-amd64.zip` into the
  nanosandbox home) or unset `NANOSB_OFFLINE`.
- **`unsupported architecture`**: the SDK runs in an x86 or Arm64 process;
  use an x64 runtime (Python, Node, JVM, .NET).
- **SmartScreen or "running scripts is disabled"**: run the scripts with
  `powershell -ExecutionPolicy Bypass -File ...` as shown, or
  `Unblock-File .\install.ps1` first.
- **`uninstall.ps1` fails with a file in use**: a sandbox is still running.
  Stop it (`nanosb ps`, then `nanosb stop <name>`) and run it again; the `PATH`
  is only changed after every file is removed.

## Release pins

The Windows assets are built by
[`.github/workflows/release-windows.yml`](../.github/workflows/release-windows.yml),
which `release.yml` calls on a `v*` tag; pull requests touching the Windows
packaging run the same build plus an install test on a clean `windows-latest`
runner without publishing. One input is pinned:

- **`deps-windows-amd64.zip`** (`krun.dll`, `libkrunfw.dll` with the Docker
  netfilter overlay and its marker, `gvproxy.exe`, `krun-init`): built from the
  pinned sources in `windows/deps/` by
  [`windows-deps.yml`](../.github/workflows/windows-deps.yml). The workflow takes
  the zip of the `windows-deps-v*` release named in `WIN_DEPS_RELEASE`, or, while
  there is none, the artifact of the run `WIN_DEPS_RUN_ID`, which expires on
  **2027-03-28**, and checks it against `WIN_DEPS_SHA256`.

Everything else, `nanosb-win-setup.exe` and `install.ps1` / `uninstall.ps1`
included, is built from the commit that is released. A change in `windows/deps/`
needs a new deps release (a maintainer pushes the tag) and a new pin.

## Building an older version

Commits before the Windows code moved into `windows/` (up to 0.4.0) take three
crates from a repository of its own, `nanosanbox-win`. Cargo reads it on every
system. Its commits are part of this repository's history, so when it is not
there any more, git can fetch them from here:

```bash
GIT_CONFIG_COUNT=1 \
GIT_CONFIG_KEY_0=url.https://github.com/nanosandboxai/nanosandbox.insteadOf \
GIT_CONFIG_VALUE_0=https://github.com/nanosandboxai/nanosanbox-win \
CARGO_NET_GIT_FETCH_WITH_CLI=true cargo build -p nanosb-cli
```
