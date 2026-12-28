# Windows dependency builds

Reproducible builds of the native dependencies the Windows backend ships.
Run on Windows 11 x64 as a normal user (no admin). Outputs go to `deps/out/`
(ignored) unless `-OutDir` is given.

## libkrun 2.0 (`krun.dll`, `krun-init`) — `build-libkrun.ps1` (WIN-18)

| Input | Value |
|---|---|
| Source | `https://github.com/containers/libkrun` (default) or the fork `https://github.com/nanosandboxai/libkrun`, commit `f6f5811a91bb44015a4c46b02e529f06e55dc166` (fetched by SHA) |
| Patches | `libkrun-patches/0001…0027` (applied in order; their SHA-256 is written to `BUILDINFO.txt`) |
| Features | `blk,net,ffi` (krun.dll); `timesync` (krun-init) |
| Outputs | `krun.dll`, `krun.dll.lib`, `libkrun.h`; `krun-init`: the patched guest init (static x86_64 musl ELF, no extension), shipped as `bin\krun-init` next to `krun.dll`. `nanosb-win-vmm` boots every guest with it instead of the init embedded by `krun-init-blob`, because patches 0004 (guest exit code with a block-device root), 0005 (console reopened on the final /dev, so `tty`/ttyname() work) and 0026 (waits for the console and its ports) live in it; a missing `krun-init` is a typed spec error, never a silent fallback. |
| Toolchain | Rust 1.100.1 + `x86_64-unknown-linux-musl` target, LLVM 23.1.7 (`C:\llvm`), VS 2022 Build Tools |
| C runtime | static (`-C target-feature=+crt-static`): `krun.dll` must not import `vcruntime140.dll`, which a clean Windows 11 lacks; `check-pe-imports.ps1` checks it here and in `package-deps.ps1` |

Reproducible (`/Brepro`, remapped paths) for a given build environment: the
MSVC linker and Windows SDK versions are part of the input. `krun-init` is
built from a generated workspace root holding `init/common` and
`init/init-binary` (otherwise cargo hashes the absolute path of the `../common`
path dependency into the symbol names), with `-strip-debug` and
`--build-id=none`.

Expected output on the Windows 11 test VM (VS 2022 Build Tools; identical
across build directories and from either source URL, verified 2026-12-11 as
the normal user; `krun-init` identical across two build directories,
verified 2026-12-12 as the normal user). GitHub's `windows-latest` image has a
different MSVC toolset and so gives a different, equally reproducible hash; the release notes record the
hashes of the files actually shipped.

The `krun.dll` hash below is of a build with patches 0001–0006. Patches 0007
to 0027 change it: OPEN until a build with the pinned LLVM gives the new one.
The `krun-init` hash is of a build without patch 0026, the only one of them that
changes it: OPEN too.

```
4d26daf584a70590b182a25b2708d02b4ce23a863ad043dafdb898710cf8513f  krun.dll
cdd7b73ea38ebdc2e8a1f8d1548af4fd88b2e4b7fad04e6901c3dd3d15cd59fe  krun.dll.lib
1049e598e3e578e21a80c15c0d662988306b6f1aad6b4ea685a71040dad741bb  libkrun.h
0cad2c1b976f1fb2f0ce8e47ec139b1534c1a6773d93ee8cf8136a5b37666ed3  krun-init
```

```bat
powershell -ExecutionPolicy Bypass -File deps\build-libkrun.ps1 -OutDir C:\dev\out\libkrun
```

**Owner of shared files (patch 0007).** The virtio-fs server keeps the Linux
owner of a file in its NTFS extended attributes (`$LXUID`, `$LXGID`), which
only a guest writes. A file without them, such as one a Windows program adds
or replaces while a sandbox runs, has the owner of the shared folder:

- The server reads the folder's owner when it starts. After that only a
  `chown` of the folder by its own guest changes it, so sandboxes that share a
  folder keep their own default. On a volume without extended attributes
  the owner lasts for the run (run on FAT32 and exFAT, see below).
- An owner stored on a file always wins, `0:0` included, and every sandbox
  that shares the folder sees it. A sandbox started later also takes the owner
  the last `chown` stored on the folder.
- Behind a live mount, which is a junction the guest gives to its user, a file
  Windows adds has the owner stored on the junction (patch 0022). An entry
  the guest moves across a mount point keeps the owner it was shown with, as
  Linux keeps owners across `mv`: before the rename it is stored on the entry,
  and on a folder also the owner that what is in it without one of its own is
  shown with. Everything in a moved folder keeps its owner that way, at any
  depth and also what the guest never looked up, with one write for the whole
  folder. While the folder is out of the live mount, a later `chown` of the
  junction changes nothing in it, and what Windows adds in it takes the owner
  it was moved with, not the junction's. Moved to any place that shows that
  same owner anyway (back, or into another live mount of the same owner), it
  follows the junction there again. Moved into a live mount whose owner is
  another one by then, it keeps the owner it was moved with. A copy of such a
  folder made on Windows (Explorer, `robocopy`, `CopyFile`) carries that owner
  too, also inside a live mount, as extended attributes are copied with it. A
  hard link made across a junction keeps the owner as a move does. A set-id
  bit that was not shown stays hidden. If the owner cannot be stored, the
  rename fails with that error and nothing moves; if Windows then refuses the
  rename, the folder is left as it was, unless storing that fails too: then
  what is on disk counts from the next lookup in the folder. A mark another
  sandbox makes is seen at the first lookup in the folder after its attributes
  are read again, once the mark is at least a second old; a rename into it
  reads it again then too. A rename within one folder reads no extended
  attributes; between folders, a mark that cannot be read counts as none. A
  move to another volume
  stores nothing: Windows refuses it (`EXDEV`) and `mv` copies.
- FAT32 and exFAT have no extended attributes. A share there keeps the
  folder's owner for the run. `chmod` and `chown` succeed and change nothing,
  as on Linux's FAT with `quiet`, so git works there; `mknod` of a FIFO,
  socket or device is `EPERM`, and so are hard links and symlinks (patch
  0023). Names that differ only in case reach the same file, as on Windows: a
  repository with two such names keeps only one of them there.
  ReFS on a Dev Drive has extended attributes and case-sensitive folders, and
  behaves as NTFS there.
- Default modes stay `0755` and `0644`.
- A setuid or setgid file never takes the folder's owner: a `chmod` that sets
  such a bit stores the owner too, and a stored bit without one is not shown.
- **Ship this `krun.dll` only with a guest agent that gives the shared folder
  itself to the sandbox's user at every boot.** An agent that skips a folder
  another uid owns leaves every file without a stored owner with that uid.

**Appends (patch 0008).** A guest's append goes to the end of the file on
Windows, not to the size the guest remembers (for up to 5 s), so it no longer
overwrites what a Windows program just saved or leaves a hole. A backport of
upstream `6046d5c6aae23f77da3b3c8ed484d372ed1995db`: drop it when the pinned
commit contains that one.

**Files Windows just changed (patch 0009).** The guest remembers names and
sizes for 5 s. When it opens a file that a Windows program saved, replaced,
renamed to a backup or deleted meanwhile, the server sends it back once to
look the name up again (`ESTALE`; the guest's kernel repeats the call, so the
program does not see it, except as listed below). Without it a program that
edits a file right after a save on Windows cuts off what was added, so
**0007 must not ship without 0009**: before 0007 a normal user could not write
to such files at all.

- A program that is killed at the wrong moment can, very rarely, let the next
  open of another one through unchecked. After a replace by rename that one gets
  the old file.
- Not covered, up to 5 s old: a file that is already open, `stat` without an
  open, and `mkdir`, `unlink` or `rename` in a folder that Windows replaced;
  the names of a file that has more than eight; and a file that Windows saved
  with the same size at the moment the sandbox was writing to it.
- A program can see "Stale file handle" from `fstat`, `fchmod` or an xattr call
  on a *folder* it has open and Windows has removed: the kernel does not repeat
  those. For open files the server uses the open file instead.
- Without patch 0024, not covered at all: a file or folder of the share that is
  mounted again inside the sandbox (`docker run -v`) and that Windows
  *replaces*. It is "No such file or directory" until it is mounted again. The
  same for the shared folder itself when it is deleted and made again. With
  0024 they follow their path, except what a program in the sandbox has open,
  and what a program there deletes and makes again. If Windows keeps the old
  file as a backup and a program in the sandbox has listed the folder since, the
  mount stays with the backup.
- For up to 5 s after a save, `stat` and programs that read exactly the size
  they get from it (Node) can see the old size of such a mounted file. Reading
  to the end gets everything.
- A file shared on its own that Windows *replaces* stays the old one until the
  sandbox restarts. A save in place is covered.
- `stale.rs` and the `inode_error` hook in `server.rs` are the same files as for
  Linux and macOS in the fork: keep them in step.

**Windows results.** Run on the Windows 11 test VM as the normal user, with
`krun.dll` and the tests built from patches 0001–0024: libkrun `virtio::fs` 281
of 281 (each moved-folder and owner test also with its tree older than a
second) and `nanosb-win-vmm` `share` 8 of 8. Each check was also run with its
code changed back, and fails then, except two: the parent walk of
`known_below` matters only while a rename and a lookup of the same folder run
at once, and clearing the cached attributes after an owner is stored is a
second guard behind the rename's own state. Also run: a git repository moved
out of a live mount and committed to as the user; NTFS, FAT32, exFAT and a ReFS
Dev Drive with `git` and `cp -p`; a live mount on FAT32 and on a second NTFS
volume, with `mv` of files and folders out of it.

**Output for a slow reader (patch 0025).** Upstream's `4c2a67c4`: what the guest
writes to a vsock connection is kept while the host socket is full, and the guest
waits for its credit. Before, those bytes were thrown away, so any large output
could lose a part of it, or never end. The other direction never lost any: the
host side reads only what the guest has credit for. OPEN: not run on Windows yet
(`vsock_bridge_round_trip_with_the_exec_agent` has the case).

**The first output of a guest (patch 0026).** The guest adds the console and its
ports while it boots. When the host was busy, `krun-init` was there first and gave
the workload `/dev/null` for its output: all of it was lost, with the right exit
code. `krun.dll` now says on the kernel command line how many ports have a name
(`KRUN_CONSOLE_PORTS`), and `krun-init` waits for them and for the console, ten
seconds at most. The two halves belong together: with an older `krun.dll` the init
waits for nothing, and an older init takes no notice of the variable. The fork's
`nanosandbox` branch has the same for macOS and Linux: keep the name in step.

- Shown on macOS (arm64), where this libkrun runs too: with a console that comes
  60 ms to 1 s late, 0 of 30 runs had their output with the old init, 30 of 30 with
  the new one; the same for a terminal.
- On Windows with a console a second late: 8 of 8 sandboxes lost their output without
  the patch, 0 of 8 with it (nanosandbox's `the_first_output_is_there_on_a_busy_host`).
- OPEN: this repository's own live test of that name has not run yet.

**A reset of the rng device (patch 0027).** The guest's kernel resets every virtio device
when it shuts down. When the event loop had not seen the rng device's activation by
then, `krun.dll` aborted ("queues should exist") and the exit code of the sandbox was
lost. Seen once on Windows, with the event loop held up on purpose; the same panic is
reproduced on macOS and gone with the patch. OPEN: not run on Windows yet.

**What the server accepts (patches 0010–0020).**

- **Handles (0010).** The guest gets numbers of a table, not Windows handle
  values. A request with a number the server did not give, or for another file,
  kind or access, gets `EBADF`.
- **Types and links (0011).** Only a folder can be a parent, only regular files
  are opened, and what is opened must be the entry the guest looked up. Names
  are resolved relative to the open folder. Links are left to the guest;
  junctions and mount points made on Windows are followed.

  | Reparse point | To the guest |
  |---|---|
  | Symlink, WSL symlink | a link |
  | Junction, volume mount point | a folder, followed |
  | Any other kind, such as deduplicated or compressed (WOF) files | the file or folder itself |
  | WSL socket, FIFO, device | a regular file; Windows refuses to open it |
- **Lengths (0012).** A name over 255 UTF-16 units, or a path over about 32,700
  characters, gives `ENAMETOOLONG`.
- **Ranges (0013).** Offsets, lengths and times are checked before they are
  used: `EINVAL` or `EFBIG`, and the nearest time Windows can hold.
- **Opens (0014).** A test asks Windows for each kind of open the server
  makes, on a folder and on a file, and checks that it is taken.
- **Place (0016).** Only what is in the shared folder now is opened, or behind a
  junction in it. A file or folder that is moved elsewhere on Windows is "No such
  file or directory" in the sandbox from then on. A file that a program in the
  sandbox has open stays usable until it is closed, and until then can be opened
  again through a mount or `/proc/self/fd`, but not by its name. No symlink on
  the way is followed, except behind a junction. 0015: an open of a file that was looked up never creates
  one. A file with several names (hard links) is not gone with one of them.
  A change by a path (`truncate`, `chmod`, `chown`, `touch`, xattrs, `ln`) to a
  file that Windows has replaced goes to the new file, not to the backup or
  another name of the old one. Two limits, for up to 5 s: if a program in the
  sandbox still has the old file open, a change by path other than `truncate`
  and `ln` goes to that one, and three names of one file in one command can
  confuse the second try. `stale.rs` and `budget.rs` are the fork's
  (`d219f169`), apart from one function of patch 0024.
- **Symlinks (0017).** A link made in the sandbox is one that all Windows
  programs follow only if its target has no `..` (and with Developer Mode or
  elevated). All others are WSL links: they work in the sandbox, and WSL, Cygwin
  and Git Bash follow them; ordinary Windows programs do not.
- **Rename and link (0018)** work in the open folders. Making a Windows symlink
  takes a path, and its folder is kept in place meanwhile.
- **Errors (0019).** `fallocate` only makes files longer; punching a hole or
  keeping the size is `EOPNOTSUPP`. Making a name that is not UTF-8 is `EILSEQ`,
  and looking one up finds nothing. Names
  such as `CON` or `x.` can be made, as WSL does, and are awkward for Windows
  programs.
- **Requests and names (0020).** A request that makes no sense gets an error and
  the next one its turn. On a read-only share an open changes nothing. As in the
  fork for Linux and macOS.
- **Memory (0021).** All shares of a sandbox together use at most as much of the
  host's memory for files that it knows, open files and listings as the sandbox
  has RAM, 512 MB at least. A known file counts as about 0.9 KB, its path and
  twice its name. Beyond that a request is refused (`ENOMEM`, one line in the
  log), nothing is left half made, and the rest goes on. A listing that a program
  has begun to read is kept. At most 65,536 files can be open in all shares
  together (`ENFILE`), as Windows itself has no limit for a process.

## libkrunfw (`libkrunfw.dll`, production `-windows` kernel) — `build-libkrunfw.ps1` (WIN-19)

| Input | Value |
|---|---|
| libkrunfw | tag `v6.0.0` (`0197bbc420fdeed30831065ee83bc7450e23db03`), ABI 6 |
| Kernel | `libkrun/linux` branch `libkrunfw-linux-7.3.x` @ `546a7ae2603ff0771c3f0f1cfc88d2c0beebf4fb` (Linux 7.3.6), config `config-libkrunfw-windows_x86_64` |
| Patches | `libkrunfw/patches/0001` — no PE link timestamp (reproducible DLL) |
| Docker overlay | `libkrunfw/enable-docker-netfilter.py` on the config, plus `NETFILTER_XTABLES_LEGACY`, `IP_NF_IPTABLES_LEGACY`, `IP6_NF_IPTABLES_LEGACY` (Linux 6.17+ gates the xtables tables behind them); `check-docker-netfilter-config.py --built` on the resolved `.config`; `write-netfilter-marker.sh` writes `libkrunfw.docker-netfilter` |
| Build host | Alpine v3.25 chroot inside a libkrun (WHP) guest on Windows: `libkrunfw/build-in-guest.sh`, `make OS=Windows` (MinGW) |

No Linux host and no admin: the script boots a throwaway guest with the
runner (`spike/boot` `boot.exe` today, `nanosb-win-vmm` from W6), a sparse
12 GiB scratch disk and gvproxy networking. ~13.5 min on 4 vCPUs.

Expected output (two builds identical, 2026-12-11, Windows 11 VM, normal user):

```
7f14a1bed8f3e53b95735b136db05b9b3b931573a84a09aa593b64e613410857  libkrunfw.dll
083489e75c8948caf19fd0881a0e9b91265d4c48cc7c86ddda63ba7e1896de64  kernel.config
```

Docker build (2026-12-12, Windows 11 VM, normal user, 4 vCPUs):

```
0fc6f5d575334648ca750c1d5f13f5877e935c74eebea8c34aa611d4632edb52  libkrunfw.dll
1b85922db95265b7b3fa3e90ed66229b6fb9d537a928aeba14aa316c704ad30b  libkrunfw.docker-netfilter
b4238bb0ff66e7d58ebb6a5a18e0bd1d7ed20cb82a5015491ddfc84a5b5887e0  kernel.config
```

**Docker in the sandbox.** The kernel carries the same netfilter/bridge/NAT
overlay as nanosandbox's macOS/Linux firmware (the three scripts in
`libkrunfw/` are copied unchanged from nanosandbox `runtime/scripts/ci/`;
keep them in sync). The build fails unless every option ends up built in,
then writes `libkrunfw.docker-netfilter` (content: the kernel version). The
deps zip ships it next to `libkrunfw.dll` in `bin\`; the runtime advertises
`docker_bridge` only when it sits beside the DLL it loads.

**LGPL boundary.** libkrun loads the kernel at run time with
`LoadLibrary("libkrunfw.dll")` (basename, standard DLL search order: the
executable's directory first) and calls `krunfw_get_kernel`. Nothing links
against it: ship it as a separate, replaceable file next to the VMM
executable.

```bat
powershell -ExecutionPolicy Bypass -File deps\build-libkrunfw.ps1 -Runner <boot.exe> -RootImage <alpine rootfs.ext4> -Gvproxy <gvproxy.exe> -OutDir C:\dev\out\libkrunfw
```

## gvproxy (`gvproxy.exe`) — `build-gvproxy.ps1` (WIN-20)

| Input | Value |
|---|---|
| gvisor-tap-vsock | tag `v0.9.1` @ `e161590892af8049457a588201bead5788f604fc` |
| Go | `go1.26.12` windows/amd64 zip from go.dev, SHA-256 `9c7ccefaccc9865cc5493fb02f6eddc053d45acbc6e86f30ab6c400613d7fcf4` (unpacked into the work dir) |
| Patches | `deps/gvproxy-patches/0001…`, applied in name order (SHA-256 of each in `BUILDINFO.txt`) |
| Flags | upstream `gvproxy-windows` target: `-s -w -X …gitVersion=v0.9.1 -H=windowsgui`, plus `-trimpath -buildid=`, `CGO_ENABLED=0` |

Patch `0001` adds an outbound policy for network scopes: `-outbound-allow` and
`-outbound-deny` (CIDR prefixes, repeatable, matched after NAT, deny wins) and
`-no-upstream-dns` (DNS answers only from zones). Without these flags gvproxy
behaves as upstream does.

Expected output: two builds give the same `gvproxy.exe`; its SHA-256 is in
`SHA256SUMS` and the release-deps run log.

```bat
powershell -ExecutionPolicy Bypass -File deps\build-gvproxy.ps1 -OutDir C:\dev\out\gvproxy
```
