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

`runtime/scripts/build-libkrun.sh` fetches that branch's pinned commit by SHA
(`be5ecd82`, the virtiofs work on top of the `nanosandbox` tip `ac1c9923`; it
contains `78c8c5b7`)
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
