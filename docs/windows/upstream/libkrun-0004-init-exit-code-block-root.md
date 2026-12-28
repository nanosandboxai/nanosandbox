# Draft upstream PR: init: report the exit code when the root is a block device

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](../README.md).

Patch: [`deps/libkrun-patches/0004-init-report-the-exit-code-when-the-root-is-a-block-d.patch`](../../../windows/deps/libkrun-patches/0004-init-report-the-exit-code-when-the-root-is-a-block-d.patch)
(on `containers/libkrun` `main` @ `f6f5811`). Not submitted yet; nobody
pushes without the user's go-ahead.

---

**Title:** init: report the exit code when the root is a block device

**Body:**

When the guest root is a block device (`KRUN_BLOCK_ROOT_DEVICE`, set by
`krun_init::Builder::set_root_disk_remount`), the VMM always exits with 0,
whatever the workload's exit code.

krun-init reports the exit code with `ioctl(0x7602)` on `/` in
`exec::set_exit_code`, and only when `statfs("/")` says virtio-fs. With a
block root, `fs::mount_block_root_device` moves the block filesystem over `/`
(`MS_MOVE` + `chroot`) before the workload starts, so at exit `/` is ext4,
the check fails and nothing is reported.

The fix opens the virtio-fs root (`O_RDONLY | O_CLOEXEC`) right before the
pivot and keeps the descriptor for init's lifetime; `set_exit_code` uses it
when present. The VMM's exit-code slot (`Vmm::exit_code`) is shared by every
virtio-fs device, so the ioctl on the old root is enough. Without a block
root nothing changes (no descriptor is kept; the old path is used).

Reproducer (any host OS): boot a guest with a NullFs root carrying the init
overlay, `set_root_disk_remount("/dev/vda", Some("ext4"), None)`, workload
`/bin/sh -c 'exit 7'`. Before: VMM exit code 0. After: 7.

Tested on Windows 11 (WHP backend) with an Alpine ext4 root: `exit 0/1/7/255`
and `kill -9 $$` (137) reach the VMM's exit code; see nanosanbox-win
`crates/nanosb-win-vmm/tests/live.rs` (`guest_exit_code_is_the_vm_exit_code`).
