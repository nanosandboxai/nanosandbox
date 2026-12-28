# Decision — Volume backings

Status: accepted (2026-10-11), corrected on 2026-12-26: disk-image volumes, first
deferred, are implemented.
Related: `docs/epics/epic-1-multi-language-sdk.md` §4.6, WS4;
[volume checkpoints](volume-checkpoints.md).

## Context

Epic 1's `§4.6 Storage / volumes` inventory lists dir-backed volumes,
disk-image volumes (`raw`/`qcow2`/`vmdk` + `fstype`), `tmpfs` mounts, mount
options, and `quota`. microsandbox supports dir-backed and disk-backed volumes.

The helper/supervisor path attaches guest storage through libkrun's virtio-fs
(host directory) and virtio-blk (block device) devices. APFS provides no
per-directory quota facility.

## Decision

`VolumeCreate` / `VolumeList` / `VolumeGet` / `VolumeRemove` operate on a
registry under `$NANOSB_HOME/volumes/<name>/` (metadata in `volume.json`).

| Backing | Where the data is | `quota_bytes` |
|---|---|---|
| Folder (the default) | `volumes/<name>/data`, or the host folder in `VolumeSpec.dir` | Stored and reported, **not enforced** |
| Disk image, owned (`disk_image: raw`) | `volumes/<name>/disk.raw`, a sparse file | The size of the disk (default 64 MiB), a hard limit |
| Disk image, the user's own (`raw`, `qcow2`, `vmdk`) | The existing file in `VolumeSpec.dir` | Stored and reported; the image has its own size |

- `remove` deletes what lies in the registry, never a folder or file of the user.
- An owned disk with `fstype: ext4` is created formatted on Windows only. On macOS
  and Linux it is blank, and the user formats it in a guest.
- A `qcow2` or `vmdk` volume without an existing file, and an unknown format, return a typed
  `unsupported` error. There is never a half-created volume.
- A volume is not mounted by its name: the caller passes the path of its folder
  or image in the mount.

`MountAdd` and the `MountSpec` surface (bind/virtiofs, and the wire fields
`file`/`tmpfs`/`options`/`uid`/`gid`) are carried through protocol → helper →
runtime; backings the VM cannot attach are rejected with a typed error at the
helper boundary.

## Consequences

- SDK volume methods work end-to-end for folders and disk images.
- No partial resources: a `create` that fails removes what it made.
- One writer per disk image: see "One writer for each disk image" in the
  [runtime capability contract](../runtime-capability-contract.md).
