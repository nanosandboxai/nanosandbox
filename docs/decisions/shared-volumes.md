# Decision — Shared volumes

Status: accepted (2026-12-26), first step of nanosandboxai/cloud#119.
Related: nanosandboxai/cloud#117 (design: pull request #274 there),
[volume backings](volume-backings.md).

## Context

A sandbox's files should outlive it, and later move between a device and the
cloud. Folder volumes cannot do that: a Mac's file system merges names that differ
only in case, and a folder cannot be saved at one moment while a sandbox writes.
Disk-image volumes had no format on macOS and Linux, could not be attached by name,
and were only mounted if it happened to work.

## Decision

A **shared volume** is an ext4 disk that the runtime makes, formats, attaches by
name and keeps saved versions of. `VolumeSpec.managed` creates one, and
`MountSpec.volume` attaches it. Existing volumes do not change.

```text
$NANOSB_HOME/volumes/<name>/
  volume.json             as for a disk volume, with "managed": true
  disk.raw                the disk: sparse, of quota_bytes (whole MiB, 64 MiB to 1 TiB)
  disk.lock               locked by the VM that writes, for its life
  change.lock             locked by the host while it saves, copies, restores or removes
  hold.json               why nobody may write to the volume now, while it is there
  keep.json               why nobody may remove it now, while it is there
  checkpoints/<id>.raw    a version: a clone of the disk
  checkpoints/<id>.json   what it is; written last, so without it there is no version
```

| Rule | How |
|---|---|
| One writer | The VM holds `disk.lock`. If it cannot be locked, the start fails. A `create` that finds it taken answers `invalid_state` |
| By name only | The disk of a shared volume cannot be attached by its path: that VM would not hold `disk.lock` |
| Reading beside a writer | A read-only sandbox gets a private clone when it is created: of the disk when nobody writes, else of the newest version. Create it again to see newer content. Nothing ever reads a disk that another VM writes |
| No sandbox without its volume | A shared volume that cannot be mounted fails the start with the reason. Other mounts give a notice, as before |
| First contents | The guest copies what the sandbox has at the mount point into an empty volume: owners, modes, links, attributes and times. An attribute on the volume's root that only root can set shows an unfinished copy, which starts again at the next boot |
| No extra rights | Mounted `nodev` and `nosuid`: a volume can come from another sandbox or person, so a setuid program on it runs with the rights of whoever starts it, and its device files do not open. The caller cannot turn this off |
| Owner | A volume can come from another computer, where its user has another number (501 on a Mac, 1000 on Linux). It is mounted so that this number, the owner of its root, and the user's change places (an idmapped mount): the user works with the files as with their own, and the disk keeps its numbers. Each volume of a sandbox has its own owner. Root's files stay root's. A home of root, of the system (below 500) or of `nobody` fails the start and names both ids. Any other volume of those, or of a service of the image (below 1000 and in its `/etc/passwd`), is mounted as it is. A volume with files of both numbers shows them in exchanged roles, because two numbers cannot become one |
| Saving | At each stop, and with `volume_checkpoint`. A running sandbox is flushed first and goes on |
| Hold | `nanosb volume hold` writes `hold.json` while it has `disk.lock`, and a VM looks for it after it took that lock, so only one of the two gets the volume. Then no VM writes to the volume, and it is not restored, grown or removed: each is refused with the reason. Reading, saving and copying go on. Refused while a VM writes. A note that cannot be read holds the volume too. `nanosb volume release` ends any hold. With `--only remove` (`keep.json`) only a remove is refused; that can be set beside the other one, and while a VM writes |
| Going back | `volume_restore` needs a free volume. It saves the present content first |

**How many versions stay.** Of those saved at a stop, the 10 newest where the host can clone a file (APFS, Btrfs, XFS with reflinks), and 1 where each
is a whole copy. Versions that someone asked for stay until the volume is removed.

**Where the host cannot clone** (ext4, NTFS), a volume can be saved and copied only while no sandbox writes to it (`invalid_state` otherwise). The save at a
stop is a whole copy there, and the next start with the volume waits for it.

## Home volumes

Each project has a **home volume**: a shared volume that a new sandbox of the project gets as `/home/developer`, with the project's
folder inside it (`/home/developer/<project>`). So the files, tools and settings of the last sandbox are there again
(`nanosb_host::home_volume`).

| Rule | How |
|---|---|
| Which one | `volume.json` has `"home_of": "<project folder>"`. It is made with the first sandbox, named after the project, 16 GiB (sparse) |
| Who gets it | A new sandbox that runs an agent (or names a `user`) for a project in a folder of its own. Not one that runs as root, is ephemeral, or has a folder root or a mount at the home |
| A sandbox that exists | Keeps what it has: its home, or none if an earlier version made it |
| Two at once | One writer. `/add` in the TUI asks: a copy, an empty home, or not at all. The desktop asks in its New sandbox sheet, and on the pane when only the create finds out ([desktop](../desktop.md#the-projects-home)). `nanosb apply` cannot ask: the sandbox gets a home that ends with it, and says so. `home_volume: copy` in `sandbox.yml` starts it with a copy, `false` turns the home off |
| Between plan and start | The start locks `volumes/.homes/<digest of the project folder>` until the VM holds `disk.lock`, so two starts at the same moment do not get one home. Planning writes nothing |
| Another one | The desktop's launch form can give a sandbox another shared volume, or a new one that belongs to no project (`HomeOwner.other`). The project keeps its own. One that is the home of a project is claimed under that project's name, so no two starts get it |
| A copy | A volume of its own, `<name> (copy 1)`. It is kept and never merged back. Where the host cannot clone a disk in use, it is made from the newest saved version |

### Conversations in, sign-ins out

The agents' own folders (`~/.claude`, …) stay mounted over the home from the sandbox's `state/` on the host. On top of them the guest puts the folders with the
conversations once more, from the volume (`Mount.on_top`). So the project's next sandbox can go on with a conversation, and everything else that an agent
writes stays on the device: its sign-in, a renewed one, the settings with keys that the host writes for it.

The other way round, the agent's folder in the volume and only its sign-in outside, was rejected. Agents renew a sign-in by renaming a new file over the old one, which a mount on
a single file does not survive, and a sign-in file that a later version of the agent adds would land in the volume.

One table in the code says it for each agent (`sandbox::deploy::agent_files`). A test fails when an agent of the registry is not in it.

| Agent | In the home volume | Sign-in, never there |
|---|---|---|
| Claude Code, Oh My Claude | `.claude/projects`, `file-history`, `plans`, `tasks` | `.claude/.credentials.json`, `.claude/.claude.json` |
| Codex, Oh My Codex | `.codex/sessions`, `archived_sessions` | `.codex/auth.json`, `.codex/.credentials.json` |
| Gemini CLI | `.gemini/tmp`, `.gemini/history` | `.gemini/oauth_creds.json`, `gemini-credentials.json`, `mcp-oauth-tokens.json`, `a2a-oauth-tokens.json` |
| Goose | `.local/share/goose/sessions` | `.config/goose` |
| Cursor | `.cursor/chats` | `.config/cursor/auth.json` |
| Oh My OpenAgent | `.omo/agent/sessions` | `.omo/agent/auth.json` |
| OpenCode | nothing: its sign-ins are in the same database (table `credential`) | `.local/share/opencode/auth.json`, `opencode.db` |
| Crush | nothing: they are in the project's folder (`.crush`), beside settings that can hold a key | `.local/share/crush/crush.json`, `.config/crush/crush.json` |
| Aider | nothing: it has no conversations to go back to | `.aider/oauth-keys.env` |

| Rule | How |
|---|---|
| Only new sandboxes | `on_top` is written when a sandbox gets its home. One that exists goes on with the conversations in its `state/`; nothing is moved. A copy of a home has the conversations of its source |
| No links | In the volume the guest follows no link to these folders, whoever made it: another sandbox can have left it. The start fails with the reason |
| No sign-in by accident | If one of the folders on the host cannot be mounted in such a home, the start fails: the agent would write its sign-in into the volume |
| Removing a sandbox | Its conversations stay in the home volume. A snapshot does not have them, as nothing of a shared volume |
| Moving a file between two of the folders | Fails, as between two disks. Codex archives a conversation so: that is refused with an error, and the conversation stays |

### No sign-ins of anything else

**The rule (owner, 2026-12-28):** a volume holds what belongs to the project: files, tools, settings and conversations. It holds no sign-ins.

The folders above are only those of the sandbox's own agent. For all others, a volume that is a home has a list of folders that it does not have (`Mount.keep_out`,
`sandbox::deploy::kept_out`). At their places the guest mounts folders of the sandbox's own root, before the program starts. What is written there is on the sandbox's root and lives as long:
it is there after a restart, it ends with the sandbox, and it is never in the volume, a version, a copy or an upload. (An image that is unpacked into a folder, `NANOSB_OCI_ROOTFS=dir`, is a new root at each start.)

| Kept out | |
|---|---|
| Every agent of the table, also one that is started by hand in another one's sandbox | All its folders but `.agents` (skills). Its conversations are in the volume, as above |
| Keys | `.ssh`, `.gnupg` |
| Clouds | `.aws`, `.azure`, `.config/gcloud` |
| Containers and clusters | `.docker`, `.kube`, `.terraform.d` |
| Code hosts | `.config/gh`, `.config/glab-cli` |

| Rule | How |
|---|---|
| Which volumes | Every shared volume and every required disk that is written and lies at the home: `/home/developer`, the sandbox's `home`, or `/root`. The host decides it when the sandbox is made, so a caller sets nothing. A volume at any other place is the user's own and stays as it is |
| Cannot be done | The start fails with the reason: when there is a link or a file at such a place in the volume, or when the root is read-only and does not have the folders. No link is followed |
| First contents | What the sandbox has in these folders is not copied into an empty volume |
| Settings beside a sign-in | They end with the sandbox, too: the hosts in `.ssh/config`, the settings of a hand-started agent |
| Written before | A sign-in that is in a volume already is covered, not removed. It stays on its disk, and `nanosb volume secrets` lists it |

**What is only warned of.** A single file cannot be kept out: programs renew it by renaming a new one over it, which a mount on the file does not survive. `nanosb volume secrets` lists these (V14).

| Stays possible in a home volume | Why |
|---|---|
| `.netrc`, `.git-credentials`, `.pypirc`, `.vault-token`, `.htpasswd` | Files in the home. No variable moves them for all the programs that read them |
| `.npmrc`, `.yarnrc.yml`, `.pgpass`, `.my.cnf` | npm and PostgreSQL have a variable, but these files are also written by hand and by scripts in the home, and then the program would not read them |
| `.config/git/credentials`, `.cargo/credentials.toml`, `.gem/credentials`, `.m2/settings.xml` | Their folders have settings, installed programs or packages that a project needs |
| Shell and database histories, `.env` files, keys with a known name in any folder | They belong to the project's work, or can be anywhere |
| Tools that are not in the table | Nobody told us where they sign in |

Claude Code started by hand would write `.claude.json` into the home. `CLAUDE_CONFIG_DIR` moves it into `.claude`; it is set in such a sandbox unless the caller or the image sets it.

### Reading conversations on the host

The host never reads the disk. The app and the TUI ask the running sandbox, over the channel that commands and files use, and keep a private copy that
goes with the program (`nanosb_host::conversations`). The answer is not trusted: 2 MiB of names at most, only plain names, no links, 400 files of at most 8 MiB, a database of at most 64 MiB, 512 MiB in all.
While the sandbox does not run they are not listed. The helper VM below could read a saved version, but its answer is a short text, and starting the sandbox takes about as long.

## The helper VM

Some work needs the file system of a volume while no sandbox has it. The host never mounts such a file system and never reads one: a guest wrote it. So a VM of its own does the
work (`runtime::runtime::volume_vm`), on a **private copy** of the disk, and ends.

| Rule | How |
|---|---|
| Nothing to download | Its root is a small disk that the host makes for each run, with the guest agent of the same installation as the only program (`exec-agent volume JOB`) |
| No way out | No network device, no vsock (on Windows the device is there, without a port), no shared folder. It has its root disk, the copy, and for a copy from an old disk image a copy of that. What it says comes over its console |
| Small and short | 1 processor, 512 MiB. Ended after 10 minutes, a copy of files after 2 hours, and at once when the command that started it ends |
| Never the volume itself | Every job works on a clone (a whole copy where the host cannot clone) in `volumes/.helper/<id>/`. A disk that grows replaces the volume's only when the job is done. What a killed command left there is removed by the next one |
| Damage is refused | A file system that cannot be mounted, or in which the kernel has found errors, ends the job with the kernel's reason |
| Its answer is not trusted | At most 2 MiB, one line of a fixed shape, at most 200 paths. Control characters are taken out before anything is shown |

| Job | What it does |
|---|---|
| Secrets | Lists files whose names are known for secrets (`guest/crates/exec-agent/src/secret_files.rs` has all the rules). Contents are not read, and nothing is removed: the user is warned. `node_modules` and `site-packages` are skipped |
| Clean | Replays the journal and frees the blocks that no file uses, so that what was deleted is not in a copy that is given away: `nanosb volume export` (`nanosb_cli::volume_helper::export`). The new file has mode 0600 and gets its name only when all is done; it replaces none, and after an error there is none |
| Grow | Makes the file system as large as its disk. Shrinking is refused. A volume in use is refused |
| Copy | Copies the files of a user's disk image into a new shared volume |

**Copying an old volume.** `nanosb volume copy` makes a shared volume from one that is a folder or a disk image, which stays as it is. Owners, modes, links, extended attributes and
times are kept, as a sandbox sees them. On Linux, a shared folder does not keep the owner of a link: Linux allows no `user.*` attribute on one, so only the running sandbox knows it, and a copy has
the owner that a new sandbox sees. A link is copied as a link and never followed. A device, a pipe, a socket or something mounted inside stops the copy, with its path. For a
folder no VM is needed: the host reads the user's folder and writes a new file system (`nanosb_host::folder_disk`), so no folder is ever shared with the helper. A folder
that a running sandbox has mounted is refused, and so is an image that one writes to, or one that needs other files (a qcow2 with a backing file). Not on Windows for a folder:
the owner and mode that a sandbox gave a file are not read there yet.

**The size of a disk** is `quota_bytes` in `volume.json`, and the file can be shorter. libkrun's raw images (imago 0.2.3) cut the file when a guest frees the last blocks of the disk, and
ext4 then refuses the disk. So the end is given back, as zeros, before a VM starts with it and in every copy (`runtime_config::mend_disk`). A saved version has the size of its time, and going back to
it brings that size back.

## Consequences

- An older runtime does not know of a hold and starts a sandbox with the volume all the same.
- An older runtime lists a shared volume as a disk volume and could attach it by its path. It then locks the disk but not `disk.lock`, so do not use one
  volume with an old and a new runtime at the same time.
- Deleted data leaves the disk file, because the disk is mounted with `discard`.
- Snapshots of a sandbox do not include its shared volumes. A fork names the same ones, but its home is a copy of the source's home as it is at the fork: only one of the two could run otherwise.
- They work on a disk root and on a folder root (`NANOSB_OCI_ROOTFS=dir`, the containerd shim). There the guest init starts the agent and the program at once, so with a volume the agent
  boots the root: it mounts first and then becomes the program (`exec-agent boot --folder`).
- A caller with its own disks, such as the containerd shim, uses `MountSpec.required` instead of a name: the same rules in the guest and the same lock, without the registry and the versions
  ([spec](../protocol/sandbox-spec.md#a-required-disk)).
- Every SDK has them on its client, and the CLI as `nanosb volume` and `nanosb run --volume`.
- Not here yet: reading the files of a volume without a sandbox.
