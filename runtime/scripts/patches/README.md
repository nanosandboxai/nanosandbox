# libkrun init patch series — next-mode (zero-image-customization)

**Status: archived.** These changes now live as commits on the fork
[`nanosandboxai/libkrun`](https://github.com/nanosandboxai/libkrun) branch
`nanosandbox` (base `v1.19.5`):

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

Fail-closed relay init, from fork branch `feat/init-wait-relay` (off
`nanosandbox@318bec16`; fast-forwarded into `nanosandbox` and pinned as
`ac1c9923` on 2026-12-23):

- `2570970f` — init fails closed on the kernel-sensor relay. With
  `KRUN_MONITOR` set (the host's `proc` layer is on; no new env var), the
  relay gets one end of a unix socket pair as `<ctl-fd>` (was a pipe).
  Init waits at most 30 s (the host's own deadline) for the ready byte and
  starts nothing if the relay exits first or the byte does not come; the
  relay is PID 1's child, and its end while the VM runs stops the VM at
  once; at the workload's end init kills every other process, sends `E`
  and waits at most 5 s for the relay's `D` (ring drained, last heartbeat
  sent) before it powers off. Each such stop is exit code **122**
  (`MONITOR_STOP_EXIT`; host: `runtime::MONITOR_STOP_EXIT`), which the
  supervisor reads as a `proc` monitoring failure. `KRUN_INIT_PID1` is
  ignored while the relay runs. Without `KRUN_MONITOR` nothing changes.
- `00aebabc` — while the relay runs, PID 1 polls the control socket with a
  signalfd for SIGCHLD and stops the VM when the socket ends: a dying relay
  is unreapable for seconds (its ~120 eBPF link detaches each wait for an
  RCU grace period). The relay keeps the socket as its highest fd, so an
  exiting relay releases it first, an uncatchable SIGKILL included, and it
  shuts the socket down itself on every exit path it can catch
  (`exec-agent monitor`, `move_high`, `end_ctl`).
- `bc8ecd2e` — at the workload's end init kills and reaps every other
  process (from the `/proc` it opened when it started the relay: in disk
  mode boot moves init's `/proc` mount), repeating until none is left (3 s
  bound, else 122), drops stale bytes on the socket, and sends `E` with a
  nonce that the relay's `D` must repeat. The relay sends its final
  heartbeat (`"final": true`) and waits for the host's Ack before it
  answers. Init also checks the relay once more just before it forks the
  workload.
- `de44cc45` — a watchdog: the relay ticks init (`T`) every 100 ms; with
  no byte for about 2.5 s (25 checks at least 100 ms apart) init stops the
  VM (122). (This commit counted 5 checks, about 500 ms; `dbc99606` made
  it 25.) The relay's `S` (the host's `Stop` frame, a graceful stop)
  makes init SIGTERM the workload and SIGKILL it 3 s later before its own
  drain. The drain skips ticks; a process that does not end within 3 s is
  named; the TIMESYNC worker closes init's control socket and /proc fd.
- `dbc99606` — with the relay running, init puts the workload and the exec
  agent under `/sys/fs/cgroup/nanosb-workload` (processes in its `/init`),
  each in a cgroup namespace rooted there with its own cgroup2 view;
  init stays in the root cgroup. The sensor refuses writes to the root's
  `cgroup.procs` / `cgroup.threads` to all but init and the relay, so
  neither can be moved; Docker and runc nest inside the namespace. The
  watchdog bound is about 2.5 s.
- `38ee9840` — init writes `+cpu` to the root's `cgroup.subtree_control`
  first and stops the VM (122, before the exec agent and the workload) when
  the kernel refuses it, printing the kernel's error; every other
  controller that cannot be enabled is named on the console. The relay
  makes its tick thread `SCHED_FIFO` before the ready byte and fails its
  start when that is refused. A guest kernel with `RT_GROUP_SCHED` (the
  x86_64 config upstream) allows only one of the two, so the firmware's
  activity overlay keeps it off (`enable-activity-ebpf.py`); a firmware
  built before that overlay change refuses every monitored start on x86_64
  with this init (`cgroup controller cpu not enabled: Invalid argument`).
- `ac1c9923` — `KRUN_MONITOR_CGROUPS=<a,b,…>`: the controllers init
  enables for the workload's cgroups next to `cpu` (always enabled); unset,
  every controller the kernel lists. The runtime sets `cpuset,pids` for a
  monitored sandbox without the Docker daemon and leaves it unset with it
  (`monitor_cgroups_env` in `runtime/crates/runtime/src/runtime/libkrun.rs`):
  `memory` and `io` account for every process and cost about a point of
  run time on a disk root. Init unsets the variable before the exec agent
  and the workload start.

The relay side (`guest/crates/exec-agent/src/monitor.rs`) and init must
match: an init from this branch with an older exec agent (which closes the
ready pipe after the byte) stops every monitored sandbox at its end
(exit 122, no `D`); an older init with this exec agent behaves as before
(the relay sees a pipe, closes it, and announces no drain in its hello, so
the host keeps the old end-of-run rule).

Linux virtiofs ownership, from fork branch `feat/linux-virtiofs-override-stat`
(off `nanosandbox@be5ecd82`; user decision 2026-12-23: "Fork change"),
**merged into `nanosandbox` as `e506c631` on 2026-12-24** (fast-forward,
user decision "Yes, merge it"):

- `9b03eb93` — a Linux virtiofs server without `CAP_SETUID` (an
  unprivileged host user) keeps the guest's owner, group and mode in the
  `user.containers.override_stat` xattr, in the macOS server's format
  (`uid:gid:mode`, `x` = not kept), for regular files and folders: lookups,
  getattr and access report it; chown writes it instead of `fchownat`
  (which failed with EPERM); chmod keeps a stored mode in step; create,
  mkdir and mknod record the caller as the owner; the guest cannot read,
  set, remove or list the attribute. Symlinks keep no `user.*` xattr on
  Linux, so their owner stays the host's. Privileged servers and the macOS
  server are unchanged. The runtime writes the same xattr for image files
  when it extracts as an unprivileged Linux user (`finish_entry`,
  `runtime/crates/runtime/src/image.rs`) and keeps it on rootfs copies.
- `e207d8bec` — chown of a symlink (and of a fifo, socket or device node)
  succeeds as well: Linux keeps no `user.*` xattr on them, so their guest
  owner is kept in the server's memory by (device, inode), set by their
  creation and by chown; it lasts one VM run (after a restart such a file
  shows its host owner until chowned again). Without it apk warned for
  every symlink and exited non-zero.
- `81b90379` — `trusted.*` attributes, which an unprivileged host user
  cannot set, are kept as `user.virtiofs.trusted.*` (as virtiofsd's
  `--xattrmap`); the guest cannot use `user.virtiofs.*` names itself.
  overlayfs in the guest (Docker's storage driver on a directory root)
  needs them.
- `666bdf6c` — the guest's mode goes into the override too where it
  differs from the host's: the server creates and chmods files and folders
  with its own owner access added on the host (rw, and x for folders, as
  the macOS server does); the guest's kernel checks the guest's mode
  (virtiofs mounts with `default_permissions`). overlayfs makes its work
  folder with mode 0. The runtime likewise gives extracted image files
  owner access on the host when it keeps their mode in the xattr.
- `31e6e523` — review fixes. The root share (`/dev/root`, the root in
  directory mode and the boot dir in disk mode) is root's where no owner is
  kept: an entry without an override (or with `x` parts) shows `0:0`, so a
  workload with the host user's uid cannot write what the host user owns;
  there the host mode is exactly the server's own access (0600 / 0700, no
  setuid/setgid/sticky on the host) and every mode lives in the override;
  setuid/setgid are cleared as the guest expects (`HANDLE_KILLPRIV_V2`).
  A host file system without `user.*` xattrs is refused as a writable root share
  (e.g. tmpfs before Linux 6.6, many NFS mounts); other shares are then
  served with host owners. Other shares (project mounts) keep the host
  user's owner where none is kept and the guest's rwx bits plus owner
  access on the host. Any guest user creates files as itself; the owners of
  symlinks, fifos and sockets are kept for one VM run, budgeted, and after
  a restart show as root's on the root share. Each lookup or getattr of a
  regular file or folder costs about 1.1 µs more (an open, `fgetxattr` and
  close on the host), and on a project mount each stat thus opens and
  closes the file on the host, so host file watchers see one event per
  stat. The runtime gives what it makes for the workload its owner
  (`set_guest_owner` in `runtime/crates/runtime/src/runtime/guest_owner.rs`: the
  home and working folders it creates `uid:gid:755`, `/.nanosb_user.json`
  `0:0:444`, the `agent` share `0:0:700`, or `0:0:755` for a sandbox of an
  earlier version whose agent program is still in it, and its boot env file
  `0:0:600`),
  and image files whose ownership it keeps in the xattr get host mode
  exactly 0600 / 0700 (`image.rs`).
- `e506c631` — creating a name that already exists answers ESTALE (the
  guest kernel looks it up again) instead of taking the file over, and a
  read-only root share on a host file system without xattrs is served.
  Between `ac1c9923` and `be5ecd82` the `nanosandbox` branch carries the
  virtiofs commits listed by
  `git log --oneline ac1c9923..be5ecd82` in the fork.

Not in the pin: the cgroup `cpu` controller only with Docker (user decision
2026-12-24: "cpu only with Docker"), fork branch `feat/init-cpu-docker-only`
(off `nanosandbox@e506c631`). **OPEN: `nanosandbox` went on without it**, so
the commit has to be put on top of the branch's tip and the pin raised:

- `ed09d7a8` — init enables `cpu` for the workload's cgroups only when
  `KRUN_MONITOR_CGROUPS` lists it or is unset (every controller, as an
  older runtime gets); the runtime lists `cpuset,pids` without Docker and
  leaves the variable unset with it, so `cpu` comes on in Docker mode
  only. Until it is in the pin, `cpu` is on for every monitored sandbox (see
  `ac1c9923` above), and the relay gives itself a `cpu.weight` there. On
  x86_64 the controller alone cost 7 % (disk root) to 17 % (directory root)
  of exec output throughput.

`runtime/scripts/build-libkrun.sh` fetches that branch's pinned commit by SHA
(`fb19f561`, the tip of `nanosandbox` on 2026-12-28; it contains `78c8c5b7`,
the fail-closed relay init and the Linux virtiofs ownership commits above)
and no longer applies patches at build time. The patch file below
is kept only as a historical record of the original next-mode change.

## The Windows patches (`nanosanbox-win`, `deps/libkrun-patches`)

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
| An init that starts before its console's ports | `3c96d268` | none | **OPEN**: not looked at on Windows, where output may be lost, too |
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

## Network activity tap (`krun_set_net_audit_fd`)

Not a build-time patch — it lives on the fork, like every other libkrun change.

- Commit `be8be87`, developed on `feat/net-audit-tap` from the `nanosandbox`
  tip `9fbc842` and fast-forwarded into `nanosandbox` on 2026-12-21.
- Adds `krun_set_net_audit_fd(ctx, fd)` and an off-path virtio-net frame tap
  (`src/devices/src/virtio/net/audit.rs`); see the commit message.
- **Status: merged and pinned.** Verified on macOS and on Linux/KVM x86_64 in
  CI (`.github/workflows/monitoring-linux.yml`: network tap, exec, evasion,
  hardening live checks); `LIBKRUN_SHA` points at it. Without an audit fd set,
  libkrun behaves as before.
- The host side records network activity on every Unix build; the `net-audit`
  feature is a no-op kept for existing build commands.
