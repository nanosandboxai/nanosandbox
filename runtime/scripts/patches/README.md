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
- `be8be873` — virtio-net activity tap, `krun_set_net_audit_fd` (see "Network
  activity tap" below)
- `45d236e3` — start the activity-monitoring audit relay from init
  (`KRUN_MONITOR="<path>:<port>"`, `<path> monitor <port> <ready-fd>`; init
  waits for the ready byte before the workload)
- `4fb8691a` — make the workload-user file (`KRUN_CONFIG`) root-owned 0444
  before the workload runs
- `318bec16` — virtiofs file activity records, `krun_set_fs_audit_fd`
  (`src/devices/src/virtio/fs/audit.rs`)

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
  when it extracts as an unprivileged Linux user (`set_ownership_xattrs`,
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
  (`set_guest_owner` in `runtime/crates/runtime/src/runtime/libkrun.rs`: the
  home and working folders it creates `uid:gid:755`, `/.nanosb_user.json`
  `0:0:444`, the `agent` share `0:0:700` and its boot env file `0:0:600`),
  and image files whose ownership it keeps in the xattr get host mode
  exactly 0600 / 0700 (`image.rs`).
- `e506c631` — creating a name that already exists answers ESTALE (the
  guest kernel looks it up again) instead of taking the file over, and a
  read-only root share on a host file system without xattrs is served.
  Between `ac1c9923` and `be5ecd82` the `nanosandbox` branch carries the
  virtiofs commits listed by
  `git log --oneline ac1c9923..be5ecd82` in the fork.

Monitoring init: the cgroup `cpu` controller only with Docker, from fork
branch `feat/init-cpu-docker-only` (off `nanosandbox@e506c631`; user
decision 2026-12-24: "cpu only with Docker"). **The merge into
`nanosandbox` is pending** (it needs the user's OK after review); until
then this repository pins the feature-branch tip:

- `ed09d7a8` — init enables `cpu` for the workload's cgroups only when
  `KRUN_MONITOR_CGROUPS` lists it or is unset (every controller, as an
  older runtime gets); the runtime lists `cpuset,pids` without Docker and
  leaves the variable unset with it, so `cpu` comes on in Docker mode
  only. When it is wanted and cannot come on, the start is still refused
  (122). Without it the relay holds no `cpu.weight`; its tick thread stays
  `SCHED_FIFO`. On x86_64 the controller alone cost 7 % (disk root) to
  17 % (directory root) of exec output throughput.

`runtime/scripts/build-libkrun.sh` fetches the pinned commit by SHA
(`ed09d7a8`, feature branch `feat/init-cpu-docker-only`, merge pending; on
top of the `nanosandbox` tip `e506c631`, which contains `78c8c5b7`,
`9fbc8426`, `be8be873`, `318bec16`, the fail-closed relay init above and
the Linux virtiofs ownership commits)
and no longer applies patches at build time. The patch file below
is kept only as a historical record of the original next-mode change.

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
