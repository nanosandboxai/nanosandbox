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
3. It lists the blocks that are in the storage, reads the version, and uploads the blocks that are missing. Then it uploads the list.
4. It asks the API to accept the checkpoint, and names the one that the disk was made from.

The id of the checkpoint is written down before the upload. So a save that was cut short goes on, and one that was accepted but whose answer was lost is
not taken for somebody else's. An object is never replaced or deleted.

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
- **Not possible yet: looking into the disk before it is sent.** The host never reads a disk that a guest wrote. The helper VM that lists files that look
  like secrets (V14), and removes sign-ins and trims a clone (V8), is nanosandboxai/cloud#119, step D. Until then the question before a link says that nobody
  looked. The agents' own sign-ins are not in the volume, because their folders are mounted over the home.
- The key store asks the user on macOS when another program than the one that stored the credential reads it: `nanosb` and `nanosb-runtime` are two, and a
  program without a Developer ID is another one after each update.
- On Linux a Secret Service must run (GNOME Keyring, KWallet). A server without one cannot share, and says so.
- The whole version is read at each save to find what changed, at low priority. Objects are sent and fetched one after the other.
- The checkpoint names 1000 as the owner of the home, the user of the agents' images. The host cannot see another one.
- A volume that `pull` brings is not the home of a project yet. Attach it with `--volume`.
- `nanosb volume push` saves a version that is kept, as `nanosb volume save` does.
