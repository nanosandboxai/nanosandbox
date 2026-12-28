# PR: libkrun fork — Windows (WHP) fixes on libkrun 2.0

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](../README.md).

- Repository: `nanosandboxai/libkrun`
- Branch: `nanosandbox-windows`, prepared locally and **not pushed yet**
- Base of the branch: upstream `containers/libkrun` `main` @ `f6f5811`. This is
  the commit `deps/build-libkrun.ps1` pins and the one verified on Windows.
- Target: `main` of the fork. The fork's `main` (`713866b8`) is behind
  `f6f5811`, so the PR also brings the fork's `main` up to that upstream
  commit.
- Commits: six, one for each file in `deps/libkrun-patches/0001–0006`. Each
  has the same content as its patch and is signed off (DCO). Patches 0007
  (the default owner of shared files), 0008 (a backport of upstream
  `6046d5c6`, appends), 0009 (files the host changed or moved) and 0010–0024
  (what the server accepts from the guest) are not on the branch yet.

Once this branch is merged, `deps/build-libkrun.ps1 -NoPatches` can build
from the fork commit instead of patching upstream at build time.

## Title

Windows (WHP): fixes for nanosandbox on libkrun 2.0

## Description

These six fixes are what nanosandbox needs to run Linux microVMs on Windows
11 through WHP as a normal, non-elevated user. Each one is carried today as a
patch in `nanosanbox-win/deps/libkrun-patches` and was verified on a Windows
11 VM as the normal user.

1. **utils/epoll (windows): survive SOCKET value reuse; tsi_dgram: deregister
   on release.**
   - Symptom: the first TCP connect after a UDP DNS lookup failed with
     "handle already registered".
   - Cause: Winsock reuses the closed SOCKET value, and the dead watch was
     still registered under it.
   - Fix: an `Add` now replaces that dead watch.
2. **virtio/fs (windows): guest symlinks without privilege.**
   - Symlinks are created as WSL-style `IO_REPARSE_TAG_LX_SYMLINK` reparse
     points when an NT symlink is not allowed.
   - Fixes LX symlink reads (the version prefix, `readlink` verbatim,
     `DT_LNK` in `readdir`).
3. **vsock: run the timesync thread on Windows; follow-up syncs.**
   - Fixes the guest clock drifting after a pause.
   - Also covers the first sync packet being dropped before the guest posts
     its receive buffers.
4. **init: report the exit code when the root is a block device.**
5. **init: reopen the console after /dev is mounted**, so `ttyname()` and
   `tty` work.
6. **whp: populate both ends of guest RAM before boot.**
   - Fixes slow boots that came from faulting in every page on first touch.

Tests:
- New unit tests: `test_add_replaces_watch_of_closed_reused_socket`,
  `lx_symlink_payload_round_trips`, and
  `lx_symlink_is_created_without_privilege_and_reads_back`.
- The nanosandbox Windows live verification (WIN-68) and the WHP spike
  matrix (`docs/spike-results.md`) both pass with these changes.

Upstream: fixes 1, 2, 4 and 5 are general and should also go to
`containers/libkrun` (WIN-25). Nothing has been submitted upstream yet.
