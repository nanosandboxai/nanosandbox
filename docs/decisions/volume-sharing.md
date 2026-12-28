# Decision — Volume sharing

Status: accepted (2026-12-28), nanosandboxai/cloud#120 and the device's part of
nanosandboxai/cloud#297.
Related: nanosandboxai/cloud#117 (decisions V1 to V17), [shared volumes](shared-volumes.md),
[volume checkpoints](volume-checkpoints.md).

## Context

A user starts on one device and goes on in the cloud, or on another device, with the same files.
Volumes hold private files, so nothing may leave a device that its user did not send. Two
places must never write to one volume, and no work may be lost.

## Decision

A shared volume can be **linked** to one volume in the cloud. A linked volume is saved there at
each stop, one way. One place has the right to write.

### Three switches, all off after an install

| Switch | Where it is | Who checks it |
|---|---|---|
| Signed in | `cloud/sharing.json` names the device; its credential is in the key store of the system | `Cloud::open` |
| Sharing for this device | `cloud/sharing.json`, `nanosb cloud sharing on` | Before every request (`Net::send`) |
| Link of one volume | `volumes/<name>/link.json`, `nanosb volume link` | Before the API is asked for that volume |

All connections are made in one function, `Net::send`. Signing in is the only call that does not need the second switch.
A file that cannot be read never counts as "on". `sandbox.yml` has no field for a link.

### A process of its own

`nanosb __volume-sync` (or `nanosb-runtime __volume-sync`) is the only process that reads the credential. It talks to the
cloud, and never to a sandbox. Supervisors, the helper and the commands ask it through `$NANOSB_HOME/sync.sock`.

- It starts when there is something to do and sharing is on: at a stop, when the helper starts, or for a command. There is one for each `$NANOSB_HOME` (`cloud/sync.lock`).
- It looks at the switch every 200 ms and ends when that is off. `nanosb cloud sharing off` returns when it is gone.
- It ends after 10 seconds without work. While the cloud cannot be reached it stays, and tries again after 5 seconds up to 5 minutes.
- Its log is `cloud/sync.log`. A credential, a key or an access is of a type that prints as `[redacted]`, and errors never name the query of an address.

### Push

1. A stop saves a version, as for every shared volume, and notes in `link.json` that it waits. The stop does not wait for more.
2. The process asks the API for an access: the key of the volume and a short-lived SAS. Both are only in memory, and wiped after the transfer.
3. It makes a private copy of the version (`cloud/outgoing/`) and has it **cleaned** by the [helper VM](shared-volumes.md#the-helper-vm): the journal is
   replayed, and what was deleted goes out of the free blocks. After an error nothing is sent. Only this copy is ever read for an upload.
4. It lists the blocks that are in the storage, reads the copy, and uploads the blocks that are missing. Then it uploads the list.
5. It asks the API to accept the checkpoint, and names the one that the disk was made from.

The id of the checkpoint is written down before the upload. So a save that was cut short goes on, and one that was accepted but whose answer was lost is
not taken for somebody else's. An object is never replaced or deleted.

### Files that look like secrets

`nanosb volume link` lists them in its question (V14), by their names. The list is kept in `link.json`. A later save looks again, and tells only of files that
came since: in `nanosb cloud status`, in the answer of `nanosb volume push` and in the log. It sends them all the same. After a `pull` the device has no list yet, so its first save tells of all.

### Who may see the disk

The helper VM mounts a file system that a sandbox wrote. So it is started and heard by one more process, `__volume-sync clean <disk>`, which has no
credential, key or access. It ends with the sync process, and the VM ends with it. That also keeps the VM engine out of `crates/volume-sync`.

### Several blocks at once

Eight blocks pass at a time, in both directions (`AT_ONCE` in `blobs.rs`). Each is in memory, so a transfer holds about 10 MiB. The list is uploaded when all
blocks are there. Measured on a Mac (2026-12-28), 100 MiB that do not compress, each request to
the local storage 50 ms longer, without the cleaning:

| At once | Push | Pull |
|---|---|---|
| 1 | 7.1 to 7.7 s | 8.9 to 9.3 s |
| 4 | 1.8 to 2.2 s | 2.8 to 3.0 s |
| **8** | 1.1 s | 2.1 s |
| 16 | 1.0 to 1.1 s | 1.8 s |

### When the right to write is gone

The API answers `stale-writer` or `not-current` when somebody else continued the volume, or when this device exists twice (a restored
backup). Then:

- the link says "in the cloud" at once, and no sandbox starts with the volume;
- what is not saved becomes a volume of its own, `shop-api (from laptop, 26 Dec)`, with a clone of the disk;
- while a sandbox still runs with the volume, that waits for its stop;
- the user is told in `nanosb cloud status`, in the notices of the sandbox, and when a start is refused.

`link.json` counts what may have changed the disk (a start, a stop, a restore), so unsaved work is known also after a crash. No decision uses
the clock of the device.

### Pull

The blocks of the current checkpoint are downloaded to `cloud/incoming/<id>/`, still encrypted, so that a download goes on where it was cut
short. Blocks that the present disk has are taken from there. A new disk file is made of them, and every block is checked. Only when all is there, and no sandbox uses
the volume, the file takes the place of the disk. Then the device takes the right to write, with the generation that it
downloaded. If that has moved on, the user pulls again.

### Two volumes are never joined

`link` makes a new volume in the cloud. `pull <id>` makes a new volume on the device. A name that is taken is refused, with both ways out: `--as` for one or
the other.

## Consequences

- **Not possible yet: signing in.** The API registers a device for a user with a browser session, and how the command line and the desktop app get one is
  nanosandboxai/cloud#187. `client::register` does the call and stores the credential. Nothing calls it but the test.
- **Sign-ins are not removed from the copy (V8, first half).** The agents' own sign-ins are not in the volume, because their folders are mounted over the
  home. One that lies in the volume all the same is listed with the files that look like secrets.
- A linked volume does not grow (`nanosb volume grow` refuses it): the cloud holds it to the size that it was linked with, and a device may not change that.
- The key store asks the user on macOS when another program than the one that stored the credential reads it: `nanosb` and `nanosb-runtime` are two, and a
  program without a Developer ID is another one after each update.
- On Linux a Secret Service must run (GNOME Keyring, KWallet). A server without one cannot share, and says so.
- The whole version is read at each save to find what changed, at low priority. Cleaning adds the start of two small VMs, and changes a few blocks of what
  describes the files; all others keep their names and are not sent again.
- The checkpoint names 1000 as the owner of the home, the user of the agents' images. The host cannot see another one.
- A volume that `pull` brings is not the home of a project yet. Attach it with `--volume`.
- `nanosb volume push` saves a version that is kept, as `nanosb volume save` does.
