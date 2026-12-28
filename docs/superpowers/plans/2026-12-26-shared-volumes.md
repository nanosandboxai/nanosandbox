# Shared volumes on the user's device (nanosandboxai/cloud#119)

**Spec:** nanosandboxai/cloud pull request #274, `2026-12-26-persistent-volumes-design.md`, sections 3, 7 and 8.

## Steps, one pull request each

| | What | Issue tasks |
|---|---|---|
| **A (this one)** | A volume with a managed ext4 disk: create, attach by name, first contents, versions, restore, copy. Protocol, helper, Rust client | verbs, managed kind, attach, first use, checkpoint, single writer, capability, owner check |
| B | The seven other SDKs, and `nanosb volume` in the CLI | SDK methods |
| C | Agent sign-ins and conversations outside or inside the volume; a home volume for each project by default in the CLI, TUI and desktop | sign-ins, default |
| D | Helper VM: list files that look like secrets, clean a clone, grow a disk, copy from an old volume. Open: read a volume's files without a sandbox (with step E), copy from a sandbox | helper VM, grow, copy into |
| E | Desktop reads conversations and changes through the guest | desktop |

B puts the calls on each SDK's client, not on a sandbox: a volume is made before the first sandbox that uses it.

The issue stays open until E is done.

## Decisions for A

- **Layout.** `volumes/<name>/`: `volume.json` (as for a disk volume, plus `"managed": true`, so an older runtime still lists it), `disk.raw`, `disk.lock`,
  `checkpoints/<uuid>.raw` with `<uuid>.json`. The JSON is written last: without it there is no version.
- **A version is a clone of the disk** (APFS; `FICLONE` on Btrfs and XFS). Elsewhere it is a sparse copy, and only of a volume nobody writes to.
- **At each stop** the supervisor saves a version. The 10 newest of these are kept where the host clones, 1 where it copies. Versions a user asked for are never removed by us.
- **One writer.** The VM holds `disk.lock` for its life. If it cannot be locked, the start fails. The lock is not on the disk itself, because a restore replaces that file.
- **Read-only** gives the sandbox a private clone: of the disk when nobody writes, else of the newest version. Its journal can then be replayed, and nothing reads a disk that another VM writes.
- **A shared volume that cannot be mounted fails the start.** Other mounts keep giving a notice.
- **First use.** The guest copies what the image has at the mount point into an empty volume. An attribute on its root that only root can set shows an unfinished copy, which starts again at the next boot.
- **Owner.** A volume whose root belongs to another user id than the workload user fails the start when it is that user's home.
- **Only on a disk root.** On a folder root (`NANOSB_OCI_ROOTFS=dir`, the containerd shim) it is refused until nanosandboxai/cloud#273 (superseded: `exec-agent boot --folder` mounts it there).
