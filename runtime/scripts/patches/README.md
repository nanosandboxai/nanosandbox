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

`runtime/scripts/build-libkrun.sh` fetches that branch's pinned commit by SHA
(`318bec16`, the `nanosandbox` tip as of 2026-12-21; it contains `78c8c5b7`,
`9fbc8426` and `be8be873`)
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
