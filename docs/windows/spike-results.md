# W1 WHP spike results

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](README.md).

Spike for WIN-5 … WIN-9 (plan: `docs/superpowers/plans/2026-12-10-windows-spike-and-platform-seam.md`,
Part A). Question: can libkrun's Windows Hypervisor Platform backend on
upstream `main` carry nanosandbox on Windows 11 x64? Exact build steps, inputs
and hashes: [`spike/README.md`](../../windows/spike/README.md). Run date: 2026-12-11.

**Status: DONE.** All eight checks PASS on the patched build (libkrun `f6f5811` + `deps/libkrun-patches/0001–0003`) with the production `libkrunfw.dll`, run as the normal user — see "Full matrix re-run" below. Items 6–8 were OPEN after the first run and were fixed under WIN-70, WIN-71, WIN-72.

## Machine

| | |
|---|---|
| Host | Azure `Standard_D4s_v6` (nested virtualization), VM `nanosb-dev-win11-1` |
| OS | Windows 11 Pro 25H2, build 10.0.26200.10251 |
| CPU / RAM | Intel Xeon Platinum 8573C, 4 logical processors, 16 GB |
| WHP | `HypervisorPlatform` optional feature: Enabled |
| Run context | every guest run: `--as user` → `CONTEXT=nanosbwin11\nanosbadmin Medium Mandatory` (UAC-limited token, Administrators deny-only, no privileges). Builds ran as SYSTEM. |
| libkrun | `main` @ `f6f5811a91bb44015a4c46b02e529f06e55dc166` (2026-12-11), unpatched |
| Kernel | libkrunfw v6.0.0 (Linux 7.3.6, ABI 6, TSIv4), **Linux x86_64 config** wrapped in `libkrunfw.dll` (see WIN-6) |
| Guest | Alpine 3.25.0 minirootfs on an ext4 raw image (64 MiB) + exec-agent |
| Toolchain | Rust stable 1.100.1, MSVC (VS 2022 Build Tools), LLVM 23.1.7 |

Timings are wall clock on this nested-virtualization VM; bare metal will differ.

## WIN-5: libkrun `main` builds for `x86_64-pc-windows-msvc`

**PASS.** `cargo +stable build --locked --release -p libkrun --features blk,net,ffi`
produces `krun.dll` (3.7 MB) + `krun.dll.lib` in 1 min 16 s. No patches.

- Needs Rust ≥ the current stable: **1.94.0 fails** (`if let` guards in
  `virtio/fs/windows/passthrough.rs:1916`, `atomic_try_update` in
  `virtio/vsock/tsi_stream/mod.rs:80`, both E0658). nanosandbox's pinned 1.94
  toolchain must move forward for the libkrun 2.0 migration (W4).
- Needs LLVM on the Windows host: the build cross-compiles the guest init
  (`init/init-binary`) for `x86_64-unknown-linux-musl` with clang + ld.lld,
  and `libclang` for bindgen in optional crates.
- The libkrun Makefile is not used on Windows; cargo directly.
- libkrun 2.0 is a Rust crate with a native Rust API; the C header is
  generated from it by `ffier`. `spike/boot` links libkrun statically through
  the Rust API (as upstream's Windows test runner does) instead of loading
  `krun.dll` through `include/libkrun.h`; the call names below are the Rust
  ones (`krun::VmmBuilder::vcpus` ↔ `krun_vmm_builder_vcpus`, etc.).

## WIN-6: guest kernel

**PASS.** libkrun calls `LoadLibrary("libkrunfw.dll")`
by basename, requires `krunfw_get_version() == 6` and calls
`krunfw_get_kernel`. It is **located through the standard DLL search order**,
so placing it next to the executable is enough (that is what the spike does).

Upstream produces `libkrunfw.dll` only by cross-compiling on Linux
(`make OS=Windows`, `config-libkrunfw-windows_x86_64`, MinGW); the v6.0.0
release has **no Windows artifact**. The first run wrapped the kernel bundle of
the official Linux release in a Rust cdylib (`spike/krunfw-shim`); it booted
but used `refined-jiffies` as its only clocksource. The final run uses the
production `-windows` config DLL, built on the VM inside a libkrun guest
(`deps/libkrunfw/build-in-guest.sh`); the guest reports
`CLOCKSOURCE: hyperv_clocksource_tsc_page` (see item 8). Building that DLL in
CI on every release is W3 work (WIN-17–21), not a spike item.

## WIN-7: boot Alpine and print `SPIKE_OK`

**PASS**, as the normal user (Medium integrity, no admin).

```
CONTEXT=nanosbwin11\nanosbadmin Medium Mandatory
[host] vmm built after 1473 ms
Linux localhost 7.3.6 #1 SMP PREEMPT_DYNAMIC Wed Nov 25 03:57:23 PM CET 2026 x86_64 Linux
2
SPIKE_OK
[host] SPIKE_OK after 2350 ms
```

Boot path: NullFs virtio-fs `/dev/root` with the `krun-init` overlay →
`krun-init` remounts `/dev/vda` (virtio-blk, ext4) as root and execs
`/bin/sh -c "uname -a; nproc; echo SPIKE_OK"`. API: `Payload::load_krunfw`,
`FsDevice::new_null` + `FsOverlay` + `krun_init::Config::set_root_disk_remount("/dev/vda", "ext4")`,
`BlockDevice::new(.., DiskFormat::Raw)`, `ConsoleDevice::builder().add_default_console`,
`BalloonDevice`, `RngDevice`, `VmmBuilder::vcpus(2).ram_mib(1024).build().run()`.

**Boot time** (process start → `SPIKE_OK` read from the console pipe, 2 vCPU,
1024 MiB, `boot bench 5`, warm file cache):

| run | 1 | 2 | 3 | 4 | 5 | **median** |
|---|---|---|---|---|---|---|
| ms to `SPIKE_OK` | 963 | 937 | 962 | 942 | 939 | **942** |
| ms to process exit (guest poweroff) | 1039 | 1009 | 1026 | 1012 | 1010 | |

The very first boot after building was 2350 ms, of which 1.4 s was building
the VMM (cold read of the 24 MB kernel DLL); later boots build the VMM in ~55 ms.

## WIN-8: device matrix

All runs `--as user` (Medium integrity). First run (unpatched, shim kernel):
`spike/vm/matrix1*.cmd`, `matrix2.cmd`, `matrix3*.cmd`. Final run:
`spike/vm/full-matrix.cmd`. Guest scripts in `spike/guest/`.

| # | Check | Req. | Result |
|---|---|---|---|
| 1 | virtio-blk root (ro) + data disk | yes | **PASS** |
| 2 | 1 / 2 / 4 vCPU (8, 16 tried) | yes | **PASS** |
| 3 | console on pipe handles | yes | **PASS** |
| 4 | vsock bridge + exec-agent round trip | yes | **PASS** |
| 5 | virtio-net to gvproxy.exe + port forward | yes | **PASS** |
| 6 | TSI | no | **PASS** (WIN-70, patch 0001) |
| 7 | virtio-fs from NTFS | no | **PASS** (WIN-71, patch 0002 + share setup) |
| 8 | pause by thread suspend | no | **PASS** (WIN-72, production kernel + patch 0003) |

### 1. virtio-blk root + data disk — PASS

Root `BlockDevice::new("vda", rootfs.ext4, Raw)` + `set_read_only(true)`,
remounted by init with options `ro,noload`; data disk
`BlockDevice::new("vdb", data.ext4, Raw)` read-write. Boot 1 writes a UUID,
boot 2 reads it back:

```
root mount: /dev/vda / ext4 ro,relatime,norecovery 0 0
touch: /root-ro-probe: Read-only file system
WROTE spike-data-36b67c10-397d-4a92-a06a-cac05b572d5d
--- second boot
READ spike-data-36b67c10-397d-4a92-a06a-cac05b572d5d
```

Notes: with plain `ro` the mount failed (`EXT4-fs (vda): write access unavailable, cannot proceed (try mounting with noload)`)
because earlier read-write boots left the journal dirty — a read-only base
image must be mounted `ro,noload` (or be built clean and never mounted rw).
libkrun logs `ERROR krun_devices::virtio::block::device] Failed to sync block data on drop.`
at exit for the read-only disk; cosmetic.

### 2. Multi-vCPU — PASS

`VmmBuilder::vcpus(n)`; guest `nproc`: 1→1, 2→2, 4→4, 8→8 (host has 4
logical CPUs), and 16 vCPU + 4096 MiB → `NPROC=16`, `MemTotal: 4031060 kB`.
16 is the kernel's `NR_CPUS`. Time to `SPIKE_OK`: 869 / 942 / 1037 / 2970 /
4567 ms (overcommitted counts boot slower).

### 3. Console on pipe handles — PASS

`ConsoleBuilder::add_default_console(Some(stdin_pipe), Some(stdout_pipe), Some(stderr_pipe))`
with `std::io::pipe()` anonymous pipes (non-TTY handles → libkrun creates the
`krun-stdin` / `krun-stdout` / `krun-stderr` ports; `hvc0` goes to the log).
The host writes `hello-from-host-pipe\n` to the stdin pipe and closes it; the
guest runs `cat; echo SPIKE_OK`:

```
hello-from-host-pipe
SPIKE_OK
```

Both the line and the EOF crossed. All other checks also read the guest
through these pipes.

### 4. vsock bridge + exec-agent — PASS

`VsockDevice::new(3, TsiFlags::empty())` + `add_unix_port(1024, path, listen=true)`:
libkrun listens on a host **AF_UNIX** path and forwards each connection to
guest vsock port 1024, where the nanosandbox exec-agent listens. The host
(`uds_windows::UnixStream`) sends one length-prefixed `ExecRequest`
(`/bin/uname -a`) and reads `started`/`stdout`/`exit` events:

```
[guest-stderr] exec-agent: listening on vsock port 1024
[guest-stderr] exec-agent: host connected
[host] AGENT_OK exit=0 rtt_ms=3 stdout=Linux localhost 7.3.6 #1 SMP PREEMPT_DYNAMIC ... x86_64 Linux
```

Host endpoint types: the API offers **AF_UNIX paths only** (`add_unix_port`,
both directions). No named pipe and no TCP endpoint for vsock ports
(`add_port_forward` is the TSI port map). AF_UNIX paths are limited to 107
bytes on Windows. Named-pipe transport for the nanosandbox client therefore
stays on the host side (WIN seam), with AF_UNIX between VMM and runtime.

### 5. virtio-net to gvproxy + port forward — PASS

gvproxy v0.9.1 (`gvproxy-windows.exe`), started by the user:

```
gvproxy -listen-qemu unix:///dev/spike/run/net/gvq.sock -listen unix:///dev/spike/run/net/gva.sock -ssh-port -1 -debug
```

(Go wants drive-relative `unix:///dev/...` URLs; libkrun gets the same socket as
`C:\dev\spike\run\net\gvq.sock`.) libkrun:
`NetDevice::new_unixstream_path("eth0", path, 5a:94:ef:e4:0c:ee, CSUM|GUEST_CSUM|GUEST_TSO4|GUEST_UFO|HOST_TSO4|HOST_UFO, NetFlags::empty())`
and `krun_init::Config::dhcp(true)`.

```
eth0:     inet 192.168.127.2/24 scope global eth0
route: default via 192.168.127.1 dev eth0  metric 1 ;...
resolv: nameserver 192.168.127.1
WGET_EXIT=0
PAGE: <title>Example Domain</title>
READY8080
[host] expose -> HTTP/1.0 200 OK
[host] HOST_FETCH 3 ms: HTTP/1.0 200 OK | Content-Type: text/plain |  | GUEST8080
```

Port forward: `POST /services/forwarder/expose {"local":"127.0.0.1:18080","remote":"192.168.127.2:8080"}`
on gvproxy's AF_UNIX API socket, then a host TCP connect to `127.0.0.1:18080`
reached a busybox `nc -l -p 8080` in the guest.
Link types on Windows: **unixstream (AF_UNIX, qemu length framing) only** —
`new_unixstream_path` or `new_unixstream_handle`; the unixgram/vfkit
constructors are not compiled on Windows. Not tried: TCP (`-listen-qemu tcp://`),
since libkrun has no TCP backend.

### 6. TSI — PASS (WIN-70, with patch 0001)

`VsockDevice::new(3, TsiFlags::HIJACK_INET)`, no virtio-net.

**Original failure (unpatched `f6f5811`)**: the first TCP connect after a UDP
DNS lookup in the same process failed with `EIO`
(`could not watch connect completion: ... err=handle already registered`),
so `wget http://example.com` failed every time.

**Root cause**: the Windows epoll emulation (`src/utils/src/windows/epoll.rs`)
keys watches by SOCKET value and has no close hook; `TsiDgramProxy::release`
closed the DNS socket without deleting its watch; Winsock reused the SOCKET
value for the next TCP socket and `do_connect`'s `ctl_socket(Add)` hit the
stale entry.

**Fix**: [`deps/libkrun-patches/0001-utils-epoll-windows-survive-SOCKET-value-reuse-tsi_d.patch`](../../windows/deps/libkrun-patches/)
(Add over a stale watch retires it; dgram release deregisters). Patches are
applied on the VM by `spike/vm/apply-patches.cmd` (reset to `f6f5811`, `git
apply` in name order), called from `spike/vm/build.cmd`.

Evidence (VM, `--as user`, Medium integrity):

| Check | Result |
|---|---|
| `cargo test -p krun-utils --lib -- windows::epoll` (`spike/vm/unit-tests.cmd`) | 16 passed, 0 failed, incl. `test_add_replaces_watch_of_closed_reused_socket`, `test_add_reports_reset_after_close_notification_was_consumed` |
| `spike/guest/tsi-stress.sh` sequential: 20 × (`nslookup example.com` then `wget http://example.com/` by name) | **20/20** (`SEQ_RESULT nslookup+wget ok=20/20`) |
| same script, 6 parallel workers × 10 × (3 lookups + `wget` + `nc` by name), in parallel | **6 × 50/50**; no `WARN`/`ERROR` in the libkrun log (`--log warn`); 230 s total |

First stress run: 40/50 per worker; every miss was the `nc` step, where busybox
`nc` exits at stdin EOF before the reply arrives (by IP too, unrelated to TSI).
Script fixed (`(printf ...; sleep 3) | nc`); the rerun above is the result.

Side finding, not a libkrun bug: a musl lookup sending A and AAAA back to back
from one socket sometimes takes 2.5 s (one reply lost, musl retries). Debug
logging showed both datagrams sent by the host and only one reply received.
The same happens on the Windows host itself without any VM
(`spike/vm/dns-host.ps1`: 10/20 and 11/20 replies from 1.1.1.1 / 8.8.8.8 for
back-to-back A+AAAA pairs), so it is the Azure network path.

### 7. virtio-fs from NTFS — PASS (WIN-71, with patch 0002 + `spike/boot/src/share.rs`)

`FsDevice::new("work", C:\dev\spike\run\share)` (default
`PermissionSemantics::LinuxComplete`), guest `mount -t virtiofs work /mnt`.
Script `spike/vm/win71.cmd` (guest `spike/guest/fs.sh`, then a fresh VM on the
same share runs `spike/guest/fs2.sh`), `--as user`. The token has no
`SeCreateSymbolicLinkPrivilege` and Developer Mode is off
(`spike/vm/env-check.cmd`: `NO_SeCreateSymbolicLinkPrivilege`,
`DEVMODE_KEY_ABSENT`).

Before (unpatched): `ln -s` → `Operation not permitted`; `case.txt` and
`CASE.txt` collided into one file.

Fixes:
- **Symlinks** — [`deps/libkrun-patches/0002-virtio-fs-windows-make-guest-symlinks-LX_SYMLINK-rep.patch`](../../windows/deps/libkrun-patches/):
  guest `symlink` creates a WSL-style `IO_REPARSE_TAG_LX_SYMLINK`
  (`0xa000001d`) reparse point, which needs no privilege; `readlink`/`stat`
  read it back. Unit tests `lx_symlink_payload_round_trips`,
  `lx_symlink_is_created_without_privilege_and_reads_back` pass as the user.
- **Case sensitivity** — `spike/boot/src/share.rs` sets NTFS per-directory case
  sensitivity on the share tree before exposing it. NTFS requires
  delete-child on the directory; a folder the user creates outside the profile
  inherits only *Modify*, so the first attempt fails with ACCESS_DENIED. The
  code then grants the current user (the owner) `FILE_DELETE_CHILD`
  (container-inherit) on the share root and retries — no admin, no manual
  step. (Diagnosis: `spike/vm/cs-probe.cmd`; under `%LOCALAPPDATA%` it works
  without the grant.)

Results (boot 1, then boot 2 = remount in a new VM):

| Requirement | Result |
|---|---|
| `ln -s` creates a symlink that reads back | PASS: relative, absolute (`/etc/alpine-release`), `../../`, directory; `ls -l` shows `lrwxrwxrwx`; host sees reparse tag `0xa000001d` |
| survives remount | PASS: all three targets and contents read back in boot 2; `rm` of a symlink works |
| names differing only in case are distinct | PASS: `case.txt`=lower, `CASE.txt`=upper, 2 entries (also in a new subdirectory, and after `mv case.txt Case.txt`); host lists `CASE.txt` and `Case.txt` |
| `chmod +x` persists | PASS: mode 755 and executes, in boot 1 and boot 2 |
| `git status`, 10,000-file repo, warm < 2 s | PASS: boot 1 0.36 s / 0.26 s, boot 2 0.40 s / 0.23 s (cold 10.1 s / 13.4 s; host-native Git 0.07 s) |
| host-side setup by our code | PASS: `[host] case sensitivity denied ...; granting current user delete-child` → `case-sensitive dirs 114 (114 changed) in 837 ms`; boot 2: `117 (0 changed) in 7 ms` |

### 8. Pause by thread suspend — PASS (WIN-72: production kernel + patch 0003)

`boot pause` runs the VM in a child process and calls `NtSuspendProcess` /
`NtResumeProcess` on it (libkrun's `VmmHandle::pause` is macOS/Linux only).

**Before**: with the spike kernel (official Linux libkrunfw bundle,
clocksource `refined-jiffies`) the guest clock stopped while suspended:
guest − host ≈ −11 s after an ~11 s pause, constant afterwards.

**Mechanism (our code)**:
1. **Production kernel config.** `libkrunfw.dll` built with `make OS=Windows`
   (`config-libkrunfw-windows_x86_64`: `CONFIG_HYPERV=y`,
   `CONFIG_HYPERV_TIMER=y`) → clocksource `hyperv_clocksource_tsc_page`,
   which keeps counting while the VMM process is suspended. Built on the
   VM inside a libkrun guest: `deps/libkrunfw/build-in-guest.sh` via
   `spike/vm/build-krunfw.cmd` (libkrunfw v6.0.0, kernel
   `libkrun/linux@546a7ae2603ff0771c3f0f1cfc88d2c0beebf4fb`, Alpine v3.25
   chroot, 728 s on 4 vCPUs). Two build-host fixes in the script: the kernel
   tarball is made from a shallow `git clone` (codeload.github.com answered
   HTTP 429), and objtool gets a 1 MiB alternate signal stack (musl's fixed
   8 KiB `SIGSTKSZ` makes `sigaltstack` fail with ENOMEM on this CPU).
   `libkrunfw.dll` SHA-256 `74cda7fc1ce545633a80015df373e38637e5e7e9511b2b05c314cd593733310d`,
   `.config` SHA-256 `083489e75c8948caf19fd0881a0e9b91265d4c48cc7c86ddda63ba7e1896de64`.
2. **Host time resync.** [`deps/libkrun-patches/0003-vsock-run-the-timesync-thread-on-Windows-follow-up-s.patch`](../../windows/deps/libkrun-patches/):
   runs libkrun's vsock timesync thread on Windows (was macOS only) and adds
   follow-up sends after start and after a long nap. krun-init is built with
   `timesync` (`spike/boot/Cargo.toml`); `boot --vsock` adds the vsock device.
   Without the follow-ups the only boot-time packet was dropped (`TSYNC
   dropped ...: no RX buffer`, guest not ready), leaving the guest on its
   whole-second RTC time.

**Measurement**: `spike/vm/win72.cmd`, `--as user`, 10 × 10 s pauses. The
host sends a line on the console, the guest (`spike/guest/probe.sh`) answers
with its wall clock read through the `adjtimex` syscall; skew = guest −
midpoint of send/receive, uncertainty ±RTT/2. PASS needs |skew| + RTT/2 < 1 s
right after resume and 3 s later, every cycle. (This busybox `date` has no
`%N` — it prints `1797022103.` — so `date`-based ticks are only good to 1 s;
an earlier attempt measured with them was discarded.)

```
[guest] CLOCKSOURCE: hyperv_clocksource_tsc_page
PAUSE_START skew=-0.097 rtt/2=0.242
PAUSE_CYCLE 1 before=-0.097 first=-0.002(rtt/2 0.005) after_3s=+0.004(rtt/2 0.006)
PAUSE_CYCLE 2 before=+0.004 first=+0.004(rtt/2 0.006) after_3s=+0.001(rtt/2 0.004)
...
PAUSE_CYCLE 10 before=+0.002 first=+0.000(rtt/2 0.001) after_3s=+0.000(rtt/2 0.001)
PAUSE_SUMMARY cycles_ok=10/10 pause_s=10 max(|skew|+rtt/2) first=0.011 after_3s=0.010 -> PASS
```

Control, same kernel without the vsock device (no timesync): the pause adds
no lag, but the guest stays at its boot RTC offset (−0.61 s on that boot,
up to 1 s in general):
`PAUSE_CYCLE 1..3 first=-0.615/-0.610/-0.610 after_3s=-0.611/-0.611/-0.613`.
Both parts are needed.

## WIN-9: verdict

| # | Check | Required | Result |
|---|---|---|---|
| 1 | virtio-blk root + data disk | yes | PASS |
| 2 | multi-vCPU (1/2/4, also 8 and 16) | yes | PASS |
| 3 | console on pipe handles | yes | PASS |
| 4 | vsock bridge, exec-agent round trip | yes | PASS |
| 5 | virtio-net to gvproxy + port forward | yes | PASS |
| 6 | TSI | no | PASS (WIN-70, patch 0001) — 20/20 sequential, 300/300 parallel |
| 7 | virtio-fs from NTFS | no | PASS (WIN-71) — symlinks, case-distinct names, chmod, `git status` warm 0.23–0.40 s |
| 8 | pause by thread suspend | no | PASS (WIN-72) — guest within 11 ms of host after each of 10 pauses |

### Architecture: GO — spike: DONE

The five required checks passed on libkrun `main` @ `f6f5811` unpatched (first
run, ~0.94 s median boot); items 6–8 needed patches 0001–0003, the
production kernel and the share setup in `boot`. All eight pass together on
that build, as a non-admin user at Medium integrity. The WHP driver (W3/W4
plans) can be planned on this basis.

### Full matrix re-run (patched build, production kernel)

`spike/vm/full-matrix.cmd`, one run, `--as user` (`Mandatory Label\Medium
Mandatory Level`), `C:\dev\spike\bin-prod` = `boot.exe` built on libkrun
`f6f5811` + patches 0001–0003 and `libkrunfw.dll` SHA-256 `74cda7fc…310d`
(production config, kernel 7.3.6):

| # | Check | Result |
|---|---|---|
| 1 | virtio-blk ro root + rw data disk | PASS: `ROOT_IS_READ_ONLY`, `WROTE`/`READ spike-data-3b85b44f-…` across two boots; boot median 867 ms over 5 runs |
| 2 | 1 / 2 / 4 / 8 vCPU | PASS: `NPROC=1/2/4/8` |
| 3 | console on pipe handles | PASS: `hello-from-host-pipe` echoed |
| 4 | vsock + exec-agent | PASS: `AGENT_OK exit=0 rtt_ms=4` |
| 5 | virtio-net + gvproxy + forward | PASS: `WGET_EXIT=0`, `HOST_FETCH 3 ms: HTTP/1.0 200 OK ... GUEST8080` |
| 6 | TSI | PASS: `SEQ_RESULT nslookup+wget ok=20/20`, workers 6 × `50/50`, no WARN/ERROR |
| 7 | virtio-fs from NTFS | PASS: symlinks (rel/abs/`..`/dir) + remount, case-distinct names, `chmod` 755, `git status` warm 0.34 / 0.28 s |
| 8 | pause 10 × 10 s | PASS: `PAUSE_SUMMARY cycles_ok=10/10 ... first=0.004 after_3s=0.011` |

The `Failed to sync block data on drop.` error noted under item 1 still
appears at exit (read-only root disk); data written in boot 1 is read back
in boot 2.

Items the next plans must carry:

1. **Toolchain**: libkrun `main` needs current stable Rust (1.100.1 used);
   1.94.0 does not compile it. Bump nanosandbox's toolchain in W4.
2. **Kernel DLL**: build `libkrunfw.dll` from the `-windows` config with
   `make OS=Windows` in CI (W3); the spike builds it on the VM inside a
   libkrun guest (`deps/libkrunfw/build-in-guest.sh`, with the musl
   objtool `SIGSTKSZ` and codeload 429 workarounds). The guest must use
   `hyperv_clocksource_tsc_page` (WIN-72 depends on it). Load it from the
   application directory only.
3. **libkrun is unreleased**: pin a commit; the C API is generated and
   changes with it. Consuming libkrun as a Rust crate (static link) is the
   simplest route for the Rust runtime. Carry `deps/libkrun-patches/`
   0001–0003 until merged upstream.
4. **Read-only base images** must be mounted `ro,noload` (or kept clean).
5. **Pause/resume**: no `VmmHandle::pause` on Windows yet; process suspend
   works; guest time needs the vsock device + krun-init `timesync`
   (patch 0003) and the production kernel.
6. **virtio-fs shares**: the runtime must prepare the share like
   `spike/boot/src/share.rs` (per-directory case sensitivity, delete-child
   self-grant when needed) before exposing it.
7. vsock host endpoints are AF_UNIX only (≤107-byte paths); named pipes stay
   on the client side of the runtime.
