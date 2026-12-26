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
| `nanosb volume ls` | Lists the volumes of this computer |
| `nanosb volume save <name>` | Saves the content as a version that is kept |
| `nanosb volume versions <name>` | Lists the saved versions, newest first |
| `nanosb volume restore <name> <version>` | Goes back to a version. The present content is saved first |
| `nanosb volume copy <name> <new-name>` | Makes a new volume with the same content |
| `nanosb volume rm <name>` | Removes a volume with its versions |

`nanosb run --volume <name>:/path` attaches a volume. Add `:ro` to only read it. The option can be given more than once.

## One sandbox writes at a time

A second sandbox that wants to write to the volume does not start, and says so. It can attach the volume with `:ro`, or use a copy. With `:ro` it sees the content as it was when
the sandbox was created: the volume itself when nobody writes to it, else the newest saved version.

## Saved versions

Each time a sandbox that writes to the volume stops, a version is saved. On a Mac, and on Linux with Btrfs or XFS, a version takes only the space of what changed, and the 10 newest are
kept. Elsewhere a version is a whole copy, and only the newest is kept. Versions you save yourself stay until you remove the volume.

On those other systems you must stop the sandbox before you can save or copy its volume.
