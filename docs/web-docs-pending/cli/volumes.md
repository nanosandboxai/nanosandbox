<!-- Target: content/docs/cli/volumes.md ("volumes": "Volumes" in content/docs/cli/_meta.json, after "commands") -->
---
title: "Volumes"
description: "Keep files from one sandbox to the next with nanosb volume"
order: 2
---

A sandbox's files go when you remove it. A **shared volume** is a disk of its own that stays: attach it to the next sandbox, and the files are there again.

```bash
nanosb volume create home
nanosb run --name one --exec --detach --user developer --volume home:/home/developer alpine sleep 3600
```

What the sandbox writes to `/home/developer` is now in the volume. The first time, the volume starts with what the image has at that place.

## Commands

| Command | What it does |
|---|---|
| `nanosb volume create <name> [--size 16g]` | Makes a volume. It takes only the space of what is written to it |
| `nanosb volume ls` | Lists the volumes of this device |
| `nanosb volume save <name>` | Saves the content as a version that is kept |
| `nanosb volume versions <name>` | Lists the saved versions, newest first |
| `nanosb volume restore <name> <version>` | Goes back to a version. The present content is saved first |
| `nanosb volume copy <name> <new-name> [--size 16g]` | Makes a new volume with the same content. `--size` is for a volume that is a folder or a disk image |
| `nanosb volume grow <name> <size>` | Makes the volume's disk larger, for example `32g`. The content stays |
| `nanosb volume secrets <name>` | Lists the files that look like secrets |
| `nanosb volume rm <name>` | Removes a volume with its versions |
| `nanosb volume link <name> [--as <cloud-name>] [--yes]` | Links a volume to the cloud. It is saved there now and at each stop |
| `nanosb volume unlink <name>` | Ends the link. The volume stays on this device and in the cloud |
| `nanosb volume push <name> [--hand-over]` | Saves a linked volume to the cloud now, and waits for it |
| `nanosb volume pull <name or id> [--as <name>] [--take-over]` | Continues a volume of the cloud on this device |
| `nanosb cloud status` | Shows whether this device shares, and the volumes that are linked |
| `nanosb cloud sharing on` / `off` | Turns sharing on or off for this device |

`nanosb run --volume <name>:/path` attaches a volume. Add `:ro` to only read it. The option can be given more than once.

## The home of a project

Each project has a home volume. A new sandbox of the project has the files, tools and settings that the last one left in `/home/developer`. Your code is in a folder inside it, `/home/developer/<project>`. You do not have to do anything for this.

When you start a second sandbox while the first one runs, the TUI and the desktop app ask whether it starts with a copy of the home. What changes in a copy stays in the copy. `nanosb apply` cannot ask, so the second sandbox gets an empty home that ends with it. You can say what you want in `sandbox.yml`:

```yaml
sandboxes:
  reviewer:
    image: claude
    project:
      path: .
    home_volume: copy   # true (default): the project's home; copy: a copy when it is in use; false: none
```

A sandbox that you made with an earlier version keeps the home it has.

### Conversations and sign-ins

The conversations of your agents are in the home of the project. The next sandbox of the project can go on with them, for example with `claude --resume` or `codex resume`. They stay when you remove a sandbox.

| Agent | Conversations in the home of the project |
|---|---|
| Claude Code, Oh My Claude, Codex, Oh My Codex, Gemini CLI, Goose, Cursor, Oh My OpenAgent | Yes |
| OpenCode | No. They are in one file with its sign-ins, so they stay with the sandbox |
| Crush | No. They are in the sandbox's copy of your project |
| Aider | It keeps no conversations |

A volume holds what belongs to the project: files, tools, settings and conversations. It holds no sign-ins. Agents and tools such as `gh`, `aws`, `az`, `gcloud`, `docker`, `kubectl`, `ssh` and `gpg` write their sign-in to the sandbox itself. It is there after a restart, and it is gone when you remove the sandbox. So you sign in again in a new sandbox. This is also true for an agent that you start by hand, and for a volume that you attach at `/home/developer` yourself. A volume at another path is yours: nothing in it is changed.

Some programs keep a password in a single file: `.netrc`, `.npmrc`, `.git-credentials`, `.pypirc`, and the ones of Cargo, RubyGems and Maven. These files are still in the home. `nanosb volume secrets` lists them. It also lists a sign-in that an earlier version wrote into the home: the sandbox does not see it any more, but it is still on the disk.

If the start says that a folder in the volume is a link, attach the volume at another path (`nanosb run --volume <name>:/v`), remove the link, and start again.

Codex cannot archive a conversation in such a home. It says so, and the conversation stays.

A sandbox that you made with an earlier version keeps its conversations where they are.

## Make a volume larger

`nanosb volume grow home 32g` gives the volume more space. Stop the sandbox that uses it first. A volume never gets smaller.

An earlier saved version has the size it had then. If you go back to it, grow the volume again.

## Find secrets in a volume

`nanosb volume secrets home` lists files whose names are known for secrets: SSH keys, cloud and registry sign-ins, `.env` files, shell history. It looks only at names. It does not open, change or delete a file, and it cannot find a secret in a file with another name.

## Turn a folder or a disk image into a shared volume

A volume that you made with an SDK can be a folder or a disk image on your device. `nanosb volume copy old new --size 16g` makes a shared volume from it. The old one stays as it is.

The copy keeps owners, permissions, links and times. Only on Linux, the owner of a link in a folder is not kept. A link is copied as a link, so nothing outside the folder gets in. If there is a device, a pipe or a socket, or another disk is mounted inside, the command stops and names it. Stop the sandboxes that use the old volume first.

On Windows, you cannot copy a folder this way yet.

## One sandbox writes at a time

A second sandbox that wants to write to the volume does not start, and says so. It can attach the volume with `:ro`, or use a copy. With `:ro` it sees the content as it was when
the sandbox was created: the volume itself when nobody writes to it, else the newest saved version.

## Saved versions

Each time a sandbox that writes to the volume stops, a version is saved. On a Mac, and on Linux with Btrfs or XFS, a version takes only the space of what changed, and the 10 newest are
kept. Elsewhere a version is a whole copy, and only the newest is kept. Versions you save yourself stay until you remove the volume.

On those other systems you must stop the sandbox before you can save or copy its volume.

## Share a volume with the cloud

> Signing in to Nanosandbox Cloud from a device is not part of this version yet. Until it is, `nanosb cloud status` says that the device is not signed in, and the commands below do not work.

Your volumes stay on your device. Nothing is sent until you do three things: sign in, turn sharing on for the device, and link the volume.

```bash
nanosb cloud sharing on
nanosb volume link home
```

`link` first shows what is sent and asks. **All files in the volume are sent**, also secrets. The question lists the files whose names are known for secrets, such as `.ssh/id_ed25519` or `.env`. Only names are looked at, so think of other files too. What you deleted is not sent. The volume is encrypted, saved now, and saved again each time a sandbox that writes to it stops. The upload runs in the background, and a stop does not wait for it.

When a file that looks like a secret comes later, it is sent as well, and `nanosb cloud status` names it.

A linked volume cannot grow. Make it as large as you need before you link it.

The **CLOUD** column of `nanosb volume ls` shows where each volume stands:

| Cloud | Meaning |
|---|---|
| `off` | Never sent. This is the default |
| `linked, saved` | This device writes, and the cloud has everything |
| `linked, upload waiting` | A version waits to be sent |
| `linked, saved at the next stop` | Something changed since the last save |
| `linked, not saved` | The last save did not get through. `nanosb cloud status` says why |
| `in the cloud` | The cloud or another device writes. Pull the volume before you use it here |
| `paused` | It is linked, but sharing is off |

**One place writes at a time.** To go on somewhere else, hand the volume over, and pull it there:

```bash
nanosb volume push home --hand-over     # on the first device; it says the id
nanosb volume pull <id>                 # on the second one
```

If the first device cannot be reached, `--take-over` continues from its last save. What that device changed since then is not lost and not mixed in: it becomes a volume of its own there, such as `home (from laptop, 28 Dec)`.

`nanosb cloud sharing off` stops every upload at once and deletes nothing.

Programs that were installed on a Mac with Apple silicon do not run on an Intel or AMD processor, and the other way round. `pull` says when that is so: install them again.
