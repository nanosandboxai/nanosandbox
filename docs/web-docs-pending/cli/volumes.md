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
| `nanosb volume hold <name> --reason <text> [--only remove]` | Keeps sandboxes from writing to the volume until it is released, or only keeps it from being removed |
| `nanosb volume release <name> [--only write\|remove]` | Ends a hold |
| `nanosb volume export <name> <file> [--version <id>]` | Writes the disk of the volume to a new file |
| `nanosb volume rm <name>` | Removes a volume with its versions |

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

## Hold a volume

`nanosb volume hold home --reason "backup until Friday"` keeps the volume as it is. A sandbox that wants to write to it does not start, and shows your reason. You cannot restore, grow or remove the volume either. You can still attach it with `:ro`, save it and copy it. The hold stays after a restart of your device.

You cannot hold a volume while a sandbox writes to it. Stop the sandbox first.

With `--only remove` the volume is only kept from being removed. Sandboxes use it as before, and you can set this at any time.

`nanosb volume ls` shows which volumes are held, and why. `nanosb volume release home` ends the hold, whoever set it. The one who set it relies on nothing changing in the volume, so read the reason first.

## Export a volume

`nanosb volume export home home.raw` writes the disk of the volume to a new file, an ext4 disk image that only you can read. What was deleted in the volume is not in the file. The command lists the files in it that look like secrets, as `nanosb volume secrets` does: they are in the file. With `--version <id>` you get a saved version. The volume stays as it is, and a file that exists is not replaced.

## Saved versions

Each time a sandbox that writes to the volume stops, a version is saved. On a Mac, and on Linux with Btrfs or XFS, a version takes only the space of what changed, and the 10 newest are
kept. Elsewhere a version is a whole copy, and only the newest is kept. Versions you save yourself stay until you remove the volume.

On those other systems you must stop the sandbox before you can save or copy its volume.
