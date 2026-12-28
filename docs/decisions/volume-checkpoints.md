# Decision — Volume checkpoints

Status: accepted (2026-12-26). [Volume sharing](volume-sharing.md) saves volumes to
the cloud with it (nanosandboxai/cloud#120).
Related: nanosandboxai/cloud#118 and #117 (design:
`docs/superpowers/specs/2026-12-26-persistent-volumes-design.md` in that repository).

## Context

A volume must outlive its sandbox and move between a user's device and the
cloud. A checkpoint is one saved version of it. The same bytes must be readable
by this runtime on macOS, Linux and Windows, and by the node agent of the cloud,
which is written in Go.

## Decision

A checkpoint is **the disk image, cut into blocks**, not a tree of files. The host
never opens the file system on it, so names that differ only in case, owners,
links and extended attributes need no code and cannot be lost. The crate
`crates/volume` (`nanosb-volume`) saves and restores a disk. It has no VM, network
or CLI code.

## Format, version 1

Integers are little-endian. UUIDs in keys and associated data are their 16 bytes
in the usual (big-endian) order. The **set** is the UUID that a volume shares with
its copies; they also share the volume key.

| Item | Definition |
|---|---|
| Disk | A multiple of 1 MiB, from 1 MiB to 1 TiB. Blocks of 1 MiB at fixed positions; a block of zeros is not stored |
| Keys | HKDF-SHA256 of the 32-byte volume key, salt = set. Info `nanosandbox volume v1 block`, `nanosandbox volume v1 id` and `nanosandbox volume v1 list` give three 32-byte keys |
| Key of an object | HMAC-SHA256(block key, block id) for a block, HMAC-SHA256(list key, checkpoint id) for a list, 32 bytes |
| Block id | HMAC-SHA256(id key, content of the block), 32 bytes. The object name is its lower-case hex |
| Block object | `NSBB`, u16 version, 12-byte nonce, AES-256-GCM(key of the object, zstd(block)) with its 16-byte tag. Associated data: the 6 header bytes, set, block id |
| List object | `NSBL`, u16 version, 12-byte nonce, AES-256-GCM(key of the object, zstd(body)) with its tag. Associated data: the 6 header bytes, set, checkpoint id |
| List body | u32 length and JSON of the metadata, u32 count, then count times (u32 position in blocks, 32-byte block id), positions rising |
| Metadata | `checkpoint`, `volume`, `previous` (or `null`), `disk_bytes`, `arch` (`aarch64`, `x86_64`), `uid`, `gid`, `created_at_ms`, `reason` (`stop`, `delete`, `expiry`, `timer`, `handover`, `copy`, `manual`) |

- Compression is zstd level 3. A reader takes any zstd data, so the level can change.
- Nonces are random, and each object has a key of its own. A key with random nonces is
  safe for about 2^32 messages; here it encrypts one object, so a volume never reaches that
  limit (decision V16 of nanosandboxai/cloud#117).
- **Any difference is an error.** A reader refuses an unknown version, a wrong tag,
  content that is not exactly one block or does not match its id, a list with a
  position past the disk, positions out of order or twice, a wrong count, bytes at the end, another
  checkpoint id than the one asked for, and metadata with a missing or unknown
  field. So a new field needs a new version.
- The largest disk bounds the memory for a list (1,048,576 entries, 36 MiB). It can
  be raised without changing the bytes.
- `crates/volume/tests/golden` holds a key, a block and a list with fixed nonces, and
  `vectors.json` that describes them. Another implementation must read them. They never change.

## Store

`BlockStore` is the interface; `DirStore` keeps objects in a folder, one per set:
`blocks/<first 2 hex>/<64 hex>` and `lists/<checkpoint>`.

- Objects never change. A file is written under a temporary name (`.tmp…`), synced and
  renamed without replacing. So two savers can use one folder, and an interrupted
  write leaves nothing under a final name. Storing a block twice does nothing; a
  second list with the same id is refused.
- The list is stored last. Blocks without a list are waste, not damage.
- `has` asks only for the name. A block that was damaged in the store is found when it is
  read, not when it is saved again.

## Rules for callers

- **Nobody may write to the disk while it is saved.** Pass a clone, or the disk of
  a stopped sandbox. The crate cannot see a write in between.
- `Scope::Changed` trusts the ranges it is given, and that the previous checkpoint
  still has all its blocks. A clean-up must not run in between.
- `restore` writes `<dst>.partial` and gives it the name `dst` when every block was
  checked and synced. It never replaces a file. A process that is killed leaves the partial
  file, and the next restore reports `PartialExists`: the caller, who holds the volume,
  deletes it. The crate does not, because the file could belong to a running restore.
- A process that is killed while saving can leave a `.tmp…` file in a `DirStore`. The clean-up of the
  store (#119) deletes old ones.

- `restore` can be given an earlier disk of the volume. A block that has the right content there, at the
  same place, is not read from the store.
- `restore` takes the largest disk the caller allows, and refuses a larger one before it makes a file.
  The size in a list comes from whoever saved it.

## Consequences

- Many rewritten files cost more upload than a folder format would. In return there is
  one format, no freeze where the host can clone, and no code for file metadata.
- `zstd` builds C code, on every platform that uses the crate.
