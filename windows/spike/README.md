# W1 WHP spike (throwaway)

Feasibility spike for WIN-5 … WIN-9: can libkrun's Windows Hypervisor Platform
backend on upstream `main` (libkrun 2.0, unreleased) carry nanosandbox on
Windows 11 x64? Results and verdict: [`docs/windows/spike-results.md`](../../docs/windows/spike-results.md).

Nothing here is production code.

## Layout

| Path | What |
|---|---|
| `boot/` | `boot.exe`: boots an Alpine ext4 root disk through the libkrun 2.0 **Rust API** and drives each matrix check (`run`, `bench`, `pause`). Depends on libkrun by path (`../libkrun`, the checkout below). |
| `krunfw-shim/` | Builds `libkrunfw.dll` (libkrunfw ABI 6 exports) around the kernel bundle of the official x86_64 Linux libkrunfw release. See "Guest kernel". |
| `guest/` | Guest shell scripts passed with `--script-file`. |
| `vm/` | What ran on the VM: `01-setup.ps1` (prep), `env.cmd`, `build.cmd`, `matrix*.cmd`, `mkrepo.ps1`, `tsi-debug.cmd`. |

## Pinned inputs

All downloads come from the official upstream locations.

| Input | Version / commit | Source | SHA-256 |
|---|---|---|---|
| libkrun | `main` @ `f6f5811a91bb44015a4c46b02e529f06e55dc166` (2026-12-11, "virtio/console: drain SIGWINCH while the device is not activated") | `https://github.com/containers/libkrun` | — |
| libkrunfw | v6.0.0 (ABI 6, kernel 7.3.6, TSIv4), `libkrunfw-x86_64.tgz` | `https://github.com/containers/libkrunfw/releases/download/v6.0.0/libkrunfw-x86_64.tgz` | `fdc1ff9ea506d20f1334af4fe64ba20f5a8dedeccbfacaf5fc8b030cb0465fe0` |
| gvproxy | v0.9.1, `gvproxy-windows.exe` | `https://github.com/containers/gvisor-tap-vsock/releases/download/v0.9.1/gvproxy-windows.exe` | `67d39fd25bb883814c4d0e6d914d717e3795719a08818c516391f032a2d171dc` |
| Alpine | minirootfs 3.25.0 x86_64 | `https://dl-cdn.alpinelinux.org/alpine/v3.25/releases/x86_64/alpine-minirootfs-3.25.0-x86_64.tar.gz` | `2ca566adec81d9e0002c2a50366c3a139236bfc9b5763165fd02809613bab568` |
| LLVM | 23.1.7 (`clang`, `ld.lld`, `libclang.dll`) | `https://github.com/llvm/llvm-project/releases/download/llvmorg-23.1.7/clang+llvm-23.1.7-x86_64-pc-windows-msvc.tar.xz` | — |
| Rust (VM) | stable 1.100.1 (`rustup toolchain install stable --profile minimal --target x86_64-unknown-linux-musl`) | rustup / static.rust-lang.org | — |
| exec-agent | nanosandbox-win-seam @ `c30b48ffbda7179c67b6bf608fd8a56a3fe67e54`, `guest/crates/exec-agent` | local | `c5f7bdb1b0133562c8db4963ab86d45a3ff0d00ef11459336ea7d0247f7010f6` |

## WIN-5: building libkrun `main` for `x86_64-pc-windows-msvc`

On the VM (VS 2022 Build Tools environment from `vcvars64.bat`, as
`scripts/vm/vm-exec.sh` sets up), as SYSTEM:

```bat
:: one-time (spike/vm/01-setup.ps1): LLVM to C:\llvm, musl target, clone + checkout
git clone https://github.com/containers/libkrun C:\dev\spike\libkrun
git -C C:\dev\spike\libkrun checkout f6f5811a91bb44015a4c46b02e529f06e55dc166
rustup toolchain install stable --profile minimal --target x86_64-unknown-linux-musl

:: spike/vm/env.cmd
set PATH=C:\llvm\bin;%PATH%
set LIBCLANG_PATH=C:\llvm\bin
set CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=clang
set CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_RUSTFLAGS=-C link-arg=-target -C link-arg=x86_64-linux-gnu -C link-arg=-fuse-ld=lld

cd C:\dev\spike\libkrun
cargo +stable build --locked --release -p libkrun --features blk,net,ffi
```

Artifacts: `target\release\krun.dll` (3.7 MB, C API through the `ffi`
feature) and `krun.dll.lib`. Build time: 1 min 16 s on the 4-vCPU VM.

- **No patches to libkrun were needed** for the required checks (1–5). Items
  6–8 use our patches in `deps/libkrun-patches/`, applied on the VM by
  `spike/vm/apply-patches.cmd` (called from `spike/vm/build.cmd`).
- **Rust 1.94.0 (the pinned nanosandbox toolchain) does not build it**:
  `if let` guards (`src/devices/src/virtio/fs/windows/passthrough.rs:1916`)
  and `AtomicXxx::try_update` (`src/devices/src/virtio/vsock/tsi_stream/mod.rs:80`)
  are unstable there. Stable 1.100.1 builds it cleanly.
- The build cross-compiles the guest init (`init/init-binary`, embedded by
  `krun-init-blob`) for `x86_64-unknown-linux-musl`, which is why the musl
  target and clang + ld.lld are required on the Windows host.
- The libkrun Makefile is not used on Windows; plain cargo is (that is also
  what upstream's Windows CI and `tests/run.ps1` do).

`spike/boot` does not use `krun.dll`: libkrun 2.0 is a Rust crate, so
`boot.exe` links it statically (as upstream's Windows test runner does). The
C header `include/libkrun.h` is generated from the same API (`krun_vmm_builder_*`,
`krun_block_device_*`, …); the Rust names are used below.

## WIN-6: guest kernel

libkrun on Windows loads the kernel from **`libkrunfw.dll`** with
`LoadLibrary("libkrunfw.dll")` (basename only, `src/libkrun/src/api/payload.rs`),
checks `krunfw_get_version() == 6`, then calls `krunfw_get_kernel(&load, &entry, &size)`.
The DLL is therefore found by the standard DLL search order: **the directory of
the executable first**, then System32/Windows, the current directory and `PATH`.
`spike/vm/build.cmd` copies it next to `boot.exe` in `C:\dev\spike\bin`.
(Production: ship it next to the nanosandbox binary; consider
`SetDefaultDllDirectories`/`LOAD_LIBRARY_SEARCH_APPLICATION_DIR` so a DLL on
`PATH` or in the CWD cannot be planted.)

Upstream builds `libkrunfw.dll` only by cross-compiling on Linux
(`make OS=Windows`: kernel with `config-libkrunfw-windows_x86_64`, bundle
aligned to 4 KiB, MinGW). The v6.0.0 release ships **no** Windows DLL. For
the spike, `krunfw-shim` instead wraps the kernel bundle of the official
x86_64 **Linux** release:

```bat
set KRUNFW_SO=C:\dev\spike\krunfw-linux\lib\x86_64-linux-gnu\libkrunfw.so.6.0.0
cd C:\dev\spike\krunfw-shim && cargo +stable build --release   :: -> libkrunfw.dll
```

`build.rs` reads `KERNEL_BUNDLE` (0x16e0000 bytes) and the three constants in
`krunfw_get_kernel` (load 0x1000000, entry 0x24c9b70, size) from the ELF;
the DLL hands libkrun a 4 KiB-aligned copy. Consequence: the guest kernel
uses the Linux config (no `CONFIG_HYPERV*` enlightenments). It booted fine;
the production plan should still build the `-windows` config with
`make OS=Windows` in CI (Linux runner, ~20–30 min) and ship that DLL.

## Root filesystem

`spike/boot` boots with a NullFs virtio-fs `/dev/root` carrying the init
overlay and lets `krun-init` pivot to `/dev/vda` (ext4) — the
`set_root_disk_remount` path from upstream's `test_root_disk_remount`.

Images were built on the Mac in Docker (`alpine:3.22` + `e2fsprogs`), then
copied to the VM with `scripts/vm/vm-put.sh`:

```sh
tar xzf alpine-minirootfs-3.25.0-x86_64.tar.gz -C /r
install -m 755 exec-agent /r/usr/local/bin/exec-agent
mke2fs -q -F -t ext4 -L root -E root_owner=0:0 -d /r rootfs.ext4 64M   # sha256 2e6c0e91…42eaf
mke2fs -q -F -t ext4 -L data data.ext4 16M                             # sha256 3ff57290…faa5
```

exec-agent was cross-built on the Mac:
`RUSTFLAGS="-C target-feature=+crt-static" CARGO_TARGET_X86_64_UNKNOWN_LINUX_MUSL_LINKER=rust-lld cargo build --release --target x86_64-unknown-linux-musl`
in `guest/crates/exec-agent` (RUSTFLAGS overrides the workspace's
`-Wl,--allow-multiple-definition`, which `rust-lld` rejects). Alpine's
busybox has no `mke2fs`, so building the image inside a guest was not an option.

## Running

```bat
:: build (as SYSTEM): shim DLL + boot.exe -> C:\dev\spike\bin
call C:\dev\spike\build.cmd
:: run (as the normal user: scripts/vm/vm-exec.sh --as user)
C:\dev\spike\bin\boot.exe run --vcpus 2 --ram 1024 -- "uname -a; nproc; echo SPIKE_OK"
cmd /c C:\dev\spike\full-matrix.cmd     :: checks 1-8, production kernel (bin-prod)
:: individual items: win70.cmd (TSI stress), win71.cmd (virtio-fs), win72.cmd (pause)
```

`build.cmd` first resets `C:\dev\spike\libkrun` to the pinned commit and
applies `deps/libkrun-patches/*.patch` (`apply-patches.cmd`). The production
`libkrunfw.dll` (-windows config) is built once with `build-krunfw.cmd`
(kernel compiled in a libkrun guest, `deps/libkrunfw/build-in-guest.sh`) into
`C:\dev\spike\krunfw-win`; `full-matrix.cmd` and `win72.cmd` copy it with
`boot.exe` into `C:\dev\spike\bin-prod`. `matrix1*.cmd`, `matrix2.cmd` and
`matrix3*.cmd` are the first, unpatched run (shim kernel); `matrix3.cmd`'s
pause step predates the probe-based `boot pause` and no longer runs.

Images and the run directory need `BUILTIN\Users` modify rights
(`icacls C:\dev\spike\img /grant *S-1-5-32-545:(OI)(CI)M /T`), as the user
opens the root disk read-write.

## Getting files onto the VM

`nanosanbox-win` has no commits on its remote, so `sync-to-vm.sh` cannot be
used. `scripts/vm/vm-put.sh` (added for this spike) sends files through
run-command, gzip + base64, in chunks of ~2.5 MB of base64 per call (2.9 MB
tested), with a SHA-256 check. The 64 MiB root image (4.1 MB gzipped) took
two calls.
