# Epics and issues — `nanosanbox-win`

> **Historical.** Written when the Windows backend was a repository of its own
> (`nanosanbox-win`). Paths without `windows/`, such as `deps/` and `scripts/vm/`,
> are now below `windows/`; `docs/…` is `docs/windows/…`. See [README.md](README.md).

Roadmap: [roadmap.md](roadmap.md). Issues for the product repo are in
`docs/epics/epic-windows-support.md` in `nanosandbox`.

Conventions: title `WIN-<n> — <title>`; labels `windows`, one of `P1`/`P2`/`P3`,
plus the epic label (`epic:W0` …). "Done when" is the acceptance test.

## W0 — Windows test infrastructure

Everything else is tested through this. VM: `nanosb-dev-win11-1` in
`rg-softbake-nanosandbox-dev` (subscription Bakeries).

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-1 | Run tests as a normal user, not SYSTEM | A script registers two S4U scheduled tasks for `nanosbadmin` (limited = medium integrity, highest = elevated); `vm-cargo.sh --as user\|admin\|system` runs cargo in that context and returns exit code and log; `whoami /groups` output proves the integrity level of each | P1 |
| WIN-2 | VM lifecycle scripts | `vm-up.sh`, `vm-down.sh`, `vm-status.sh`, `vm-ps.sh <file.ps1>` exist and are used by the skill; `vm-up.sh` waits until run-command answers | P1 |
| WIN-3 | VM-backed CI job for WHP tests | A workflow (manual + nightly) starts the VM, syncs a ref, runs the WHP end-to-end suite as user, uploads logs, deallocates the VM even on failure | P2 |
| WIN-4 | Testing skills kept current | `.claude/skills/windows-vm-testing` and `windows-porting-rules` reflect WIN-1 – 3; a fresh agent can run a Windows test from the skill alone | P1 |

## W1 — WHP spike (go/no-go gate)

Throwaway code under `spike/`. Result in `docs/spike-results.md`. Detailed
steps: Part A of `docs/superpowers/plans/2026-12-10-windows-spike-and-platform-seam.md`.

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-5 | Build libkrun `main` for `x86_64-pc-windows-msvc` | Build steps, patches and pinned commit recorded in `spike/README.md` | P1 |
| WIN-6 | Guest kernel for WHP | A libkrunfw kernel artifact loads on Windows; how it is located at run time is recorded | P1 |
| WIN-7 | Boot to `SPIKE_OK` as a non-admin user | `spike/boot` prints `SPIKE_OK` and `uname`; median boot time of 5 runs recorded | P1 |
| WIN-8 | Device matrix | PASS/FAIL recorded for: virtio-blk root + data disk, 1/2/4 vCPU, console on pipe handles, vsock bridge to the exec-agent, virtio-net to `gvproxy.exe` with port forward (all required); TSI, virtio-fs from NTFS, pause by thread suspend (optional) | P1 |
| WIN-9 | Verdict | `docs/spike-results.md` ends with GO, GO WITH FIXES (each with an upstream fix estimate) or NO-GO; roadmap updated | P1 |

## W3 — Windows dependency builds

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-17 | Cargo workspace scaffold and CI | Workspace with the four crates as empty libs; CI on `windows-latest` and `ubuntu-latest` runs fmt, clippy `-D warnings`, tests | P1 |
| WIN-18 | Reproducible libkrun 2.0 Windows build | `deps/build-libkrun.ps1` builds the pinned nanosandbox-fork commit; SHA-256 of the output recorded | P1 |
| WIN-19 | libkrunfw kernel DLL | `deps/build-libkrunfw` produces the x86_64 kernel DLL from the pinned libkrunfw tag; loaded dynamically (LGPL boundary kept) | P1 |
| WIN-20 | `gvproxy.exe` build | Pinned gvisor-tap-vsock tag built for windows/amd64 | P1 |
| WIN-21 | `deps-windows-amd64.zip` release workflow | Tag push publishes the zip with checksums; contents listed in the release notes | P2 |

## W5 — ext4 disk-image rootfs (crate part)

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-26 | `nanosb-ext4` image writer | Writes regular files, directories, symlinks, hard links, device nodes, uid/gid/mode, xattrs, timestamps into a sparse raw ext4 image of a given size; `e2fsck -fn` clean in a Linux CI job | P1 |
| WIN-27 | OCI layers to image | Applies ordered layer tarballs (gzip and zstd), honours whiteouts and opaque directories; output for `alpine`, `node:22-slim` and one agent image matches a reference extraction file-for-file (path, mode, owner, link target, content hash) | P1 |
| WIN-28 | Windows correctness | Same tests pass on `windows-latest` with no admin rights: case-distinct names, names illegal on NTFS, paths over 260 chars, symlinks | P1 |

## W6 — WHP VM and network crates

API sketch (final names fixed in WIN-32):

```rust
// nanosb-win-vmm
pub struct VmSpec { cpus: u32, memory_mb: u32, root_disk: Disk, disks: Vec<Disk>,
    shares: Vec<Share>, console: ConsolePipes, vsock: Vec<VsockBridge>,
    net: Option<NetLink>, command: Vec<String>, env: BTreeMap<String,String>, workdir: Option<String> }
pub struct VmHandle;                    // owns the boot subprocess in a kill-on-close job
impl VmHandle { pub fn spawn(spec: &VmSpec) -> io::Result<Self>; pub fn pid(&self) -> u32;
    pub fn pause(&self) -> io::Result<()>; pub fn resume(&self) -> io::Result<()>;
    pub fn stop(&self, graceful: bool) -> io::Result<()>; pub fn wait(&mut self) -> io::Result<i32>; }
pub fn boot_subprocess_main() -> !;     // entry for the `internal-boot-vm` re-exec
```

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-32 | `nanosb-win-vmm`: spec, boot subprocess, wait | A test boots Alpine from an ext4 image and reads `ok` from the console; exit code propagated | P1 |
| WIN-33 | Console on pipes | stdin/stdout/stderr pipes and a tty mode; stdin close reaches the guest | P1 |
| WIN-34 | vsock bridge | Guest vsock port bridged to a host endpoint usable through `nanosb-platform` `LocalStream`; round trip with the exec-agent | P1 |
| WIN-35 | Pause, resume, stop, exit codes | Pause freezes the guest clock source without killing it; graceful stop exits 143, kill 137; child tree dies with the owner | P1 |
| WIN-36 | `nanosb-win-net`: gvproxy sidecar | Start/stop `gvproxy.exe`, link to the VM, guest reaches the internet, `expose(port)` and `unexpose(port)` work on 127.0.0.1 only | P1 |
| WIN-37 | Limits | vCPU cap from the backend, memory cap, clear typed errors when exceeded | P2 |

## W10 — Installer and release (this repo's part)

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-63 | `install.ps1` / `uninstall.ps1` | Per-user install into `%USERPROFILE%\.nanosandbox`; checks prerequisites via `nanosb-win-setup`; offers to enable `HypervisorPlatform` with an elevation prompt; uninstall removes everything it added | P1 |
| WIN-64 | winget manifest | `winget install` works from a local manifest; submission checklist written | P2 |
| WIN-65 | Authenticode signing | Signing step in the release workflow for every `.exe` and `.dll`; unsigned build fails the release job | P1 |

`nanosb-win-setup` itself (the prerequisite-check crate) is built in WIN-50's
companion issue in `nanosandbox`; the crate lives here and is created by WIN-17.

## W11 — WSL bridge (contingency, parked)

Activated only by a NO-GO in WIN-9. Scope in the design document, section 5.4.

## W1 follow-ups — every spike item to PASS

Added 2026-12-11 under the no-partial rule (AGENTS.md). W1 is not done until
these pass.

| ID | Title | Done when | P |
|---|---|---|---|
| WIN-70 | TSI: TCP connect after a UDP DNS lookup works | Root cause of "could not watch connect completion: handle already registered" in libkrun's Windows TSI fixed (fork patch + upstream PR); in the guest `nslookup example.com` followed by `wget http://example.com` succeeds 20/20 times, plus mixed UDP/TCP stress; run as the normal user | P1 |
| WIN-71 | virtio-fs from NTFS: POSIX semantics | In the guest on a share from an NTFS directory, as the normal user without Developer Mode or symlink privilege: `ln -s` creates a symlink that reads back and survives a remount, two names differing only in case are distinct files, `chmod +x` persists, `git status` on a 10,000-file repo completes in under 2 s warm; any host-side setup (e.g. per-directory case sensitivity) is applied by our code, not by hand | P1 |
| WIN-72 | Pause/resume keeps guest time correct | After a 10 s pause and resume, guest wall clock is within 1 s of the host (measured 10 times), with the production kernel config; mechanism (clocksource, time resync on resume) implemented in our code | P1 |
