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
| `nanosb volume copy <name> <new-name>` | Makes a new volume with the same content |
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

When you start a second sandbox while the first one runs, the TUI asks whether it starts with a copy of the home. What changes in a copy stays in the copy. `nanosb apply` cannot ask, so the second sandbox gets an empty home that ends with it. You can say what you want in `sandbox.yml`:

```yaml
sandboxes:
  reviewer:
    image: claude
    project:
      path: .
    home_volume: copy   # true (default): the project's home; copy: a copy when it is in use; false: none
```

A sandbox that you made with an earlier version keeps the home it has.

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

`link` first shows what is sent and asks. **All files in the volume are sent**, also secrets such as `~/.ssh`, `~/.aws` or `.env`. Look at them before you say yes. The volume is encrypted, saved now, and saved again each time a sandbox that writes to it stops. The upload runs in the background, and a stop does not wait for it.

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
