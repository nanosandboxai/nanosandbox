# Volume checkpoint format: implementation plan

**Goal:** A crate that saves an ext4 disk image as encrypted blocks and restores it exactly (nanosandboxai/cloud#118).

**Architecture:** `crates/volume` (`nanosb-volume`): pure format and storage logic. No VM, network or CLI. It uses `nanosb-platform::sparse`. #119 attaches it to local volumes; #120 adds a remote store.

**Spec:** nanosandboxai/cloud pull request #274, `docs/superpowers/specs/2026-12-26-persistent-volumes-design.md`, sections 4 and 6.

## Global constraints

- Block 1 MiB (`1 << 20`) at fixed positions. Zero blocks are not stored. Disk size is a multiple of 1 MiB, else a typed error.
- zstd level 3, then AES-256-GCM with a random 96-bit nonce. Decompression never yields more than expected.
- A wrong byte anywhere is a typed error. Never a partial restore. An unknown version is refused.
- Rust edition and lints as in `crates/ext4`; builds on macOS, Linux (glibc, musl) and Windows. Errors with `thiserror`. No dead code.
- Key bytes never appear in `Debug`, errors or logs.

## Format, version 1

All integers little-endian. `set` is the UUID that a volume shares with its copies.

| Item | Definition |
|---|---|
| Keys | HKDF-SHA256 of the 32-byte volume key, salt = set id, info `nanosandbox volume v1 block`, `… id`, `… list` |
| Block id | HMAC-SHA256(id key, plain 1 MiB block), 32 bytes; its lower-case hex is the object name |
| Block object | `NSBB`, u16 version, 12-byte nonce, ciphertext and tag of zstd(block). Associated data: the 6 header bytes, set id, block id |
| List object | `NSBL`, u16 version, 12-byte nonce, ciphertext and tag of zstd(body). Associated data: the 6 header bytes, set id, checkpoint id |
| List body | u32 length and JSON of the metadata, u32 count, then count times (u32 position, 32-byte block id), positions rising |
| Metadata | `checkpoint`, `volume`, `previous` (or null), `disk_bytes`, `arch` (`aarch64`, `x86_64`), `uid`, `gid`, `created_at_ms`, `reason` (`stop`, `delete`, `expiry`, `timer`, `handover`, `copy`, `manual`) |

After decrypting, a block is checked again against its id. A list with a position past the disk, positions out of order, trailing bytes, or a checkpoint id
other than the one asked for is refused.

## Tasks

1. **Keys, block and list codec** (`keys.rs`, `block.rs`, `list.rs`, `error.rs`). Tests: round trip; every single flipped byte of a small block object and of a list fails;
   wrong key, set, block id or checkpoint id fails; unknown version gives `UnknownVersion`; an object that decompresses to more than 1 MiB fails; malformed lists fail.
2. **Store** (`store.rs`): `trait BlockStore { has, put, get, put_list, get_list }` and `DirStore` (`blocks/<2 hex>/<64 hex>`, `lists/<uuid>`), written to a temporary name,
   synced and renamed. Tests: a put twice is harmless; an interrupted put leaves nothing under the final name; a missing object is `Missing`.
3. **Save and restore** (`save.rs`, `restore.rs`). `save` reads the data ranges, or only given changed ranges on top of the previous checkpoint, stores missing blocks, then the list last.
   `restore` writes `<dst>.partial`, sparse, checks everything, syncs and renames; it refuses an existing `dst` and removes the partial file on error.
   Tests: byte-identical and sparse; a small change stores only the changed blocks; a block that became zero leaves the list; saving with changed ranges equals a full save; a missing or
   damaged block leaves no `dst`; a full pass with an image from `nanosb-ext4` that `nanosb_ext4` reads afterwards, holding `README` and `readme`.
4. **Golden files** (`tests/golden/`): a fixed key, set, block object and list with fixed nonces, so another implementation (the node agent is Go) and other systems can be checked against the same bytes.
5. **Records:** `docs/decisions/volume-checkpoints.md`; correct `docs/decisions/volume-backings.md` and the header of `src/supervisor/volumes.rs`; repository layout in `AGENTS.md`; the crate in the CI test and clippy lines beside `nanosb-ext4`.

## Review focus

- A disk that is written while it is saved (caller must pass a clone; say so in the docs).
- A full disk during restore: an error, no `dst`.
- Two savers writing the same block to one `DirStore` at once.
- An empty disk: a list with no blocks restores to a sparse file.
- A 16 GiB disk: memory stays bounded (stream block by block).
