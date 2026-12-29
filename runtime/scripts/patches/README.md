# libkrun init patch series — next-mode (zero-image-customization)

**Status: archived.** These changes now live as commits on the fork
[`nanosandboxai/libkrun`](https://github.com/nanosandboxai/libkrun) branch
`nanosandbox` (base `v1.19.8`, merged on 2026-12-29; `v1.19.5` before):

- `dbdc12a3` — next-mode init (extra virtiofs mounts + static network)
- `a148cff4` — macOS virtiofs raw-FUSE traversal hardening
- `0a2cfd46` — background workload exec agent (`KRUN_EXEC_AGENT`)
- `78c8c5b7` — fix CRI app-container VM boot (IRQs, cmdline, GSIs); load the workload env from `NANOSB_ENV_FILE`
- `e43537c1` — fix extra-virtiofs parser so every `KRUN_EXTRA_MOUNTS` entry mounts
- `a35080e9` — `mkdir -p` extra mount targets (nested agent-state dirs)
- `9fbc8426` — unlink the `NANOSB_ENV_FILE` boot env file once loaded (truncate
  on failure) and unset the `KRUN_SCRUB_ENV` names (plus `NANOSB_ENV_FILE` /
  `KRUN_SCRUB_ENV`) in the PID-1 workload before exec; the exec agent, spawned
  first, keeps them
- `be8be873`, `45d236e3`, `4fb8691a`, `318bec16` — activity records: a tap of
  virtio-net (`krun_set_net_audit_fd`) and of virtiofs (`krun_set_fs_audit_fd`),
  their relay started from init (`KRUN_MONITOR`), and the workload-user file made
  root-owned before the workload runs
- `2570970f`..`ac1c9923` — the activity relay fails closed and ends the workload
  on a graceful stop, the workload in a cgroup of its own with the controllers
  the runtime lists (`KRUN_MONITOR_CGROUPS`); without `KRUN_MONITOR` nothing
  changes
- `1dba2194`, `0590ad9b`, `4f62a586` — virtiofs: a guest's append goes to the
  host's end of the file, not to the guest's offset (backports of upstream
  `5588fae1`, `c65ef3e1`, `34885dec`)
- `5494922d` — virtiofs: a file the host replaced by rename is looked up again
  (ESTALE) instead of failing, or on Linux opening the old file, for up to 5 s
- `f0a08f48` — virtiofs: an open sees the size a file has on the host now, so an
  edit in the guest does not cut off what was just added there
- `6ffb9f03` — virtiofs: an open checks that the name still leads to the file (an
  editor's backup, a replaced folder)
- `1ff908e9`..`78382466` — virtiofs: at most one ESTALE for an open, how that fits
  the guest kernel's lookups, files without a name, sizes that another thread was
  told, and a clock that leaves pauses out
- `84152422`..`be5ecd82` — virtiofs: plain names only, only regular files and folders are
  opened, checked mapping ranges, errors for malformed requests, read-only shares,
  entries moved out of the share, a memory limit for each VM, and changes by name
  that reach only the file of that name

  Cost of the name checks of the last commit (`check_change` before a change by
  name, the check before `readlink`), measured on macOS with a pnpm workspace of
  2,206 links and 1.2 GB in a share: about 27 µs per `check_change` (about 18
  host lookups each), about 43,000 of them per `pnpm install --offline`, 1.16 s
  in all, at most about 4 % of the 26.5 s install; about 8 µs per `readlink`
  check, 1.37 s for five `find -L` walks of the workspace (about 4 %). A later
  improvement: when every level up to the share's root has one name the guest
  may still go by, check its whole path with one `fstatat` (no symlink
  followed) instead of one lookup per level; prototyped at about 3 µs per
  `readlink` check and 21 µs per `check_change`, with the same answers.

- `9b03eb93`..`e506c631` — virtiofs on Linux when the server is not root (it
  cannot chown); a root server and the macOS server are unchanged:
  - the guest's owner, group and mode are kept in the
    `user.containers.override_stat` xattr, as on macOS, and `trusted.*`
    attributes as `user.virtiofs.trusted.*`; owners of symlinks, fifos and
    sockets last for one VM run
  - on the root share an entry without a record is root's, not the host user's,
    and host modes are only the server's own access (0600 / 0700); a host file
    system without `user.*` xattrs is refused as a writable root
  - a create of a name that already exists is ESTALE, so the guest's kernel
    looks it up and checks the caller first

  **The runtime must match**: it records the owner of image files
  (`finish_entry` in `crates/runtime/src/image.rs`) and of what it makes itself
  (`set_guest_owner` in `crates/runtime/src/runtime/guest_owner.rs`). With an older
  runtime all of these are root's in the guest.

- `d1188046`, `f3f66ed4` — virtiofs on Linux: `stat` of a file that the host
  replaced by rename describes the new file, for the up to 5 s in which the
  guest's kernel still asks by the old one; not while the old one is open, or
  when the guest knows it by a name that leads elsewhere. (macOS answers ESTALE,
  and the guest looks the name up again.)
- `22e30922` — the init says that it executed the workload's program: ioctl
  `0x7603` over the virtiofs root, on which libkrun creates the host file named
  with `krun_set_workload_ran_file` (`1`; only ever created, `O_EXCL`, once for
  each start). No sign with a block-device root or `KRUN_INIT_PID1`. An init that
  cannot set up the root reports exit code 125; it reported none, and the VM
  ended with 0

  **The runtime must match**: it links that function, passes
  `<sandbox_dir>/workload-ran` for a folder root, and removes the file before each
  boot (`folder_ran_sign` in `crates/runtime/src/runtime/libkrun.rs`).
- `ed0f9f8d` — the same 125 when the init cannot switch to a block-device root
  (`krun_set_root_disk_remount`, which the runtime does not use)
- `a9441569`, `5db82f73`, `fdc0ae20`, `2a39b316`, `776a3ade`,
  `6b3dad72`, `7f414694`,
  `dfc987c6` — a host client of a vsock
  port (`exec.sock`) that reads nothing holds up nobody else, and nothing is lost at
  the end of a connection:
  - The host's socket never blocks. What it does not take waits, for one connection at
    most its window (8 MB; a Linux guest sends 256 KB ahead unless it is told
    otherwise), for a VM 256 MB. Beyond that a connection whose reader is stuck
    (nothing taken for 3 s) is reset, the one that holds most, not the one that comes
    next.
  - What a host wrote before it closed is read to its end before the guest is told.
    Before, on Linux, the hang-up was taken first: bytes written right before a close
    were lost. A guest may read them much later. Only one that
    goes on sending to the host, and was seen 45 times, a second apart, not to have
    read, is reset.
  - When the VM ends, what waits goes on to the hosts that read, up to 2 s without
    progress and 10 s in all.
- `3c96d268` — an init that starts before the VM's console, on a busy host, has descriptors
  0-2 and waits up to 10 s for the console's ports, whose number libkrun says on the
  kernel command line (`KRUN_CONSOLE_PORTS`). Before, a `1` could stand in front of the
  workload's output, or all of it was lost.
- `fb19f561` — a guest that resets its rng device before the VMM's loop has seen that it
  was activated, as a shutdown can, no longer aborts the VM.

- `d2a20ba1` — upstream `v1.19.8` merged (see the next section)
- `546d0ebc`, `bcfe8bf0` — vsock: a request for credit is not overtaken by a newer credit
  update, also not while it waits for a buffer of the guest. A command with much input and
  output hung on Linux

## What upstream solves of ours, and what not (v1.19.8, 2026-12-29)

All 74 commits of the fork were compared with v1.19.8, with the 7 commits after it on
`stable-1.19.x`, and with `main` (`04d1f052`, the 2.0 line). "Later" is what goes when the
fork moves to 2.0.

| Ours | In v1.19.8 | Kept? | Later (2.0) |
|---|---|---|---|
| Next-mode init: mounts, network, exec agent, env file (`dbdc12a3`..`9fbc8426`) | no | yes, the runtime uses all of it | port to the Rust init; its control server may replace parts |
| IRQs up to 23 and all IOAPIC pins (`78c8c5b7`) | no | yes: a sandbox has more than 11 devices | drop: `f5fc9f25`, `c6a01c5d` |
| Append at the host's end (`1dba2194`, `0590ad9b`, `4f62a586`) | no, only on `main` | yes | drop: `5588fae1`, `c65ef3e1`, `34885dec` |
| Files the host replaced, sizes, ESTALE (`5494922d`..`78382466`, `d1188046`, `f3f66ed4`) | no | yes | no counterpart on macOS and Linux |
| Hardening of the file server, memory limit (`b6518526`..`be5ecd82`) | no | yes | no counterpart for most |
| Owners on Linux without root (`9b03eb93`..`e506c631`) | no | yes | compare with the permission semantics (`d84f9118`, `f8162594`, `e039c77e`) |
| READDIRPLUS on macOS: ours had the reply but did not offer it | **yes** (`6bd20aec`, `05e3bd49`) | our reply, upstream's switch. Ours also gives back what did not fit when a name is gone | compare with `81d8477e` |
| `no_entry()`, two copies | **yes**, `Entry::without_attributes()` | **removed** | |
| What a host wrote before it closed (`2a39b316`) | **yes, in part** (`f00509b1`) | ours: it also tells a guest that goes on sending, and has limits | compare with `6e667bb0`, `0fe2a583` |
| A host that reads nothing (`a9441569`..`dfc987c6`) | no | yes | mostly `e88e3841`; ours also reads on, and waits at the VM's end |
| Polling set under the proxy's lock | **yes** (`f00509b1`) | the same; ours is kept for its helper | |
| Console ports and descriptors 0-2 (`3c96d268`) | no; `5ca6a24b`, after v1.19.8, has one part | ours: it covers that part, and waits for the ports | compare with the Rust init |
| Reset of the rng device (`fb19f561`) | no, nor on `main` | yes | still needed |
| The sign that the workload ran (`22e30922`), exit code 125 (`ed0f9f8d`) | no | yes | port |
| Activity records (`be8be873`..`ac1c9923`, about 1,700 lines) | no | yes, but **nothing on `main` uses them yet**: only the monitoring work (#371). They do nothing unless they are switched on | |

Taken as they are, with an effect on us: a guest's discard at the end of a disk no longer
shortens its file (imago 0.2.6, `05898284`; the runtime still gives the length back at a start,
as disks from before may be short), the guest's clock after the host slept
(`4709e93f`; the exec channel sets it too), SME hidden on every vCPU (`06ce8e7f`), the VMM's
worker thread on every Mac (`7519abbc`), gvproxy's full socket on Linux (`3967bd65`), newer
AMD CPU leaves (`b8f21e04`). Off unless called, and we do not: the balloon's "replace" mode,
the reset exit code.

**Listings on macOS**, old and new, two runs each on an M3 Pro, 20,000 small files in a shared
folder that the guest has not read for 7 s: `ls -lR` 2.2-2.5 s, now 1.4-1.5 s; `find -size`
1.3 s, now 1.0-1.1 s; `du -s` 1.1-1.5 s, now 0.9-1.0 s; the first `find` for names alone
0.17 s, now 0.4-0.6 s, as it brings the attributes along.

**Wrong upstream, corrected in our merge:** `drain_rxq` (`a754795b`) puts the first waiting
packet back at the end of the queue when the guest has no buffer, so packets change places
(test `what_waited_for_a_buffer_goes_in_its_order`). `main` had it too (`dc1a18ad`), until
`3af16739` corrected it the same way.

**Wrong upstream too, also on `main`:** a request for credit was sent after the proxy was
unlocked (`push_credit_req`), so a newer credit update could come first. The guest then took
back what it had been told, and a command with much input and output hung on Linux. It is sent
under the lock now (`a_request_for_credit_keeps_its_place`), and no packet overtakes one that
waits for a buffer (`what_waits_is_not_overtaken`). Live:
`much_input_and_output_at_once_does_not_hang` in `helper_requests_live`. Look for both at every
move to a newer upstream.

**Not taken from upstream's `recv_pkt`:** it closes on every read error. On Linux a host that
leaves without reading all gives ECONNRESET before what it wrote itself; that would be lost
(tests `end_tests`, `Host::Written`).

**On `main` only, worth a look before 2.0:** a process in the guest that is not root can set
the VM's exit code, and our sign that the workload ran, through the ioctls of the root share
(`3ef518a0`).

`runtime/scripts/build-libkrun.sh` fetches that branch's pinned commit by SHA
(`bcfe8bf0` since 2026-12-29: `fb19f561`, upstream's `v1.19.8` and two fixes)
and no longer applies patches at build time. The patch file below
is kept only as a historical record of the original next-mode change.

## The Windows patches (`windows/deps/libkrun-patches`)

Windows builds `krun.dll` from upstream libkrun 2.0 (`f6f5811a`) plus patches
0001–0027, not from this fork. Checked on 2026-12-25 (0025: 2026-12-27, 0026 and 0027: 2026-12-28) against the fork
(`e506c631`), the fork's `main` (`be45d4cc`) and upstream `main` (`04d1f052`).
The two never meet in one build. When one side changes, look at the other:

| Subject | Fork (macOS, Linux) | Windows patch | Relation |
|---|---|---|---|
| Append at the host's end of file | `1dba2194`..`4f62a586` | 0008 | both backports of upstream; 0008 is upstream `6046d5c6` |
| ESTALE for a file the host changed | `5494922d`..`78382466` | 0009, 0024 | `clock.rs` is the same file; `stale.rs` too, but for `is_nameless` (Windows only, 0024) |
| Memory limit for each VM | `548ac8f4`, `f6460c15` | 0021 | `budget.rs` is the same file |
| Malformed requests, plain names, read-only opens | `b6518526`, `e98b92bf`, `316f0304` | 0020 | same rules in `server.rs` / `read_only.rs`, ported to 2.0 |
| Entries moved out of the share, changes by name | `fab3e2db`, `be5ecd82` | 0016 | same rule, own code |
| Who owns an entry without a record | `31e6e523`: root on the root share, else the host user | 0007, 0022: the owner of the share, or of the mount point | different on purpose: on Windows the root is always a disk image, never a share |
| Where owners are kept | `override_stat` xattr | `$LXUID` / `$LXGID` / `$LXMOD` attributes | different on purpose: the format WSL uses |
| Create of a name that already exists | `e506c631`, Linux only | none | **OPEN**: `create` in `windows/passthrough.rs` and in the fork's `macos/passthrough.rs` still opens (and truncates) the existing file without the guest's permission check; macOS also gives it to the caller |
| `stat` of a file the host replaced | `d1188046`, `f3f66ed4`, Linux only | not compared | `getattr` in `windows/passthrough.rs` was not looked at for this |
| A host program that reads slowly | `a9441569`..`dfc987c6` | 0025 | own code on both sides: what the host does not take yet waits; 0025 is upstream `4c2a67c4` |
| An init that starts before its console's ports | `3c96d268` | 0026 | the same rule, ported to 2.0: the init waits for the ports libkrun names in `KRUN_CONSOLE_PORTS` |
| A guest that resets its rng device early | `fb19f561` | 0027 | the same rule, ported to 2.0 |
| The sign that the workload's program ran | `22e30922` | none | not needed: the guest agent writes it into a share (`NANOSB_WORKLOAD_RAN_FILE`) |

0001–0006 are also in the fork's `main`, squashed into `be45d4cc`. No build
uses that copy; the patch files are the source.

What upstream has done since `f6f5811a`, for the next move of the Windows pin
(21 of 0001–0024 do not apply to `04d1f052` as they are):

- `6046d5c6` is 0008 and `4c2a67c4` is 0025: drop these patches.
- `5f315080`, `04d1f052` (metadata through the inode's own file) and `37dd1669`
  (rename over an open file) solve what 0009, 0010 and 0018 solve another way:
  keep one of the two, not both.
- `aa533d26` (a removed name goes at once although the file is open) has no
  counterpart: 0001–0024 still delete with `FileDispositionInformation`.
- `df895edb` (stored modes) touches the code of 0007 and 0023; the init rewrite
  that of 0004 and 0005; per-CPU queues (`7b4f1ec3`) that of 0020 and 0021.

## Purpose

The patches add two capabilities to libkrun's built-in init blob (`/init.krun`)
for the "next" runtime mode, where vanilla OCI images boot with zero nanosb
customization:

1. **Extra virtiofs mounts** — mount additional virtiofs tags at arbitrary
   guest paths (RW or RO), driven by the `KRUN_EXTRA_MOUNTS` env var.
2. **Static network bring-up** — configure `eth0` with a static IP, gateway,
   and DNS (resolv.conf) without any in-image tools, driven by the
   `KRUN_NET_CONFIG` env var.

Both features are gated behind `KRUN_NEXT_MODE=1`. When that env var is absent
(legacy mode), the init behavior is completely unchanged.

## Patch

A single canonical patch is maintained:

| File | What it adds |
|------|-------------|
| `0003-combined-next-mode-init-changes.patch` | `mount_extra_virtiofs()` (parses `KRUN_EXTRA_MOUNTS`, mounts virtiofs with the tag as source, respects readonly) and `configure_static_network()` (parses `KRUN_NET_CONFIG`, sets IP/netmask/gateway via `ioctl`, writes `/etc/resolv.conf`) |

## Integration with `runtime/scripts/build-libkrun.sh`

The build script clones the fork branch `nanosandbox` at the pinned SHA and
builds it directly; no patch is applied. It builds with
`CARGO_PROFILE_RELEASE_PANIC=abort` (upstream leaves `panic = "abort"`
commented out): a panic on a vCPU or device thread then ends the
`internal-boot-vm` process instead of leaving a wedged VMM that keeps the
sandbox "running". To build from a local fork checkout:

```bash
LIBKRUN_CACHE_DIR=/path/to/libkrun ./runtime/scripts/build-libkrun.sh
```

To inspect a change without rebuilding, build the fork checkout directly:

```bash
cd /path/to/libkrun && cargo build --release -p krun
```

To build with the patches to a custom output directory:

```bash
LIBKRUN_OUTPUT_DIR=/tmp/nanosb-libkrun-patched ./runtime/scripts/build-libkrun.sh
```

The init is built without `TIMESYNC`: libkrun sends the time only on macOS. The
guest's clock is set through the exec channel on every system
([docs/protocol/exec-channel.md](../../../docs/protocol/exec-channel.md)).

## Env var reference (next mode only)

Set these in the VM's kernel cmdline (via `krun_set_exec` → `KRUN_INIT` env):

| Env var | Format | Example |
|---------|--------|---------|
| `KRUN_NEXT_MODE` | `"1"` to enable | `KRUN_NEXT_MODE=1` |
| `KRUN_EXTRA_MOUNTS` | JSON array of `{tag, target, readonly}` | `'[{"tag":"config","target":"/mnt/config","readonly":true},{"tag":"state","target":"/mnt/state","readonly":false}]'` |
| `KRUN_NET_CONFIG` | JSON object with `ip`, `gateway`, `dns` | `'{"ip":"192.168.127.2/24","gateway":"192.168.127.1","dns":["8.8.8.8","1.1.1.1"]}'` |

## Design decisions

- **Env vars over config file**: The existing init already reads `KRUN_CONFIG`
  (JSON file) for OCI-style config. Adding new env vars keeps the next-mode
  config alongside the existing `KRUN_INIT`, `KRUN_DHCP`, etc. pattern and
  avoids writing a config file into the rootfs.
- **Gated behind `KRUN_NEXT_MODE=1`**: Ensures zero regression for legacy
  gateway-based images. The new code paths are only reached when explicitly
  opted in.
- **Static IP over DHCP**: The init already has `do_dhcp()` for DHCP. For
  next mode we use static IP because gvproxy assigns a fixed lease
  (192.168.127.2) and we don't need a DHCP exchange. This also works when
  gvproxy is not running (TSI fallback).
- **virtiofs mount via `mount -t virtiofs`**: Requires the kernel to have
  virtiofs support (CONFIG_FUSE_VIRTIO_FS). libkrunfw kernels include this.
  The mount syscall passes the tag as the source and `virtiofs` as the
  filesystem type: `mount(tag, target, "virtiofs", flags, NULL)`.

## What cannot be done via patch

1. **Console TTY resize propagation**: The init's `setup_redirects()` already
   handles virtio-ports for krun-stdin/stdout/stderr. TTY resize (SIGWINCH)
   is handled by the host-side `krun_add_console_port_tty` — the init does
   not need changes for this.
2. **Entrypoint resolution from OCI image config**: The init already reads
   `/.krun_config.json` (written by the host from the OCI image config) for
   `Entrypoint`, `Cmd`, `Env`, `WorkingDir`. No patch needed.
3. **Exit code propagation**: Already handled by `set_exit_code()` via the
   virtiofs ioctl. No patch needed.
4. **DHCP**: Already implemented via `KRUN_DHCP=1` + `do_dhcp()`. No patch
   needed for DHCP, but we add static IP as an alternative.
