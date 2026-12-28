#!/bin/bash
# Build libkrunfw.dll (`make OS=Windows`: production -windows kernel config +
# MinGW DLL) on an x86_64 Alpine build host whose packages are $PKGS from
# pins.env. Runs inside the libkrun guest chroot (build-in-guest.sh, used by
# build-libkrunfw.ps1 on Windows) and in the alpine container of the release
# workflow, so both produce the same DLL.
#
# Usage: build-dll.sh <out-dir>   (patches: <out-dir>/patches/*.patch)
# Env:   NETFILTER_SCRIPTS  folder of the Docker netfilter overlay scripts,
#        runtime/scripts/ci of this repository (default: beside this script)
# Writes: libkrunfw.dll, libkrunfw.docker-netfilter, kernel.config,
#         SHA256SUMS, make.log, libkrunfw.commit, kernel.commit,
#         kernel-tarball.sha256, linux-<branch>.tar.gz (the exact kernel
#         source built, for GPL)
#
# Docker in the sandbox (Tier 1 dockerd, Tier 2 bridge networking) needs the
# netfilter/bridge/NAT options upstream's -windows config leaves out. The
# kernel config carries the same overlay as the macOS/Linux firmware build
# (enable-docker-netfilter.py, check-docker-netfilter-config.py and
# write-netfilter-marker.sh in runtime/scripts/ci), plus the *_LEGACY switches this kernel needs for the xtables tables (Linux
# 6.17+ gates them behind NETFILTER_XTABLES_LEGACY; the macOS/Linux 6.12 kernel
# has no such options). The marker tells the runtime the firmware supports
# Docker bridge networking (runtime::firmware::NETFILTER_MARKER).
set -eux
OUT=$(cd "$1" && pwd)
HERE=$(cd "$(dirname "$0")" && pwd)
NF=${NETFILTER_SCRIPTS:-$HERE}
. "$HERE/pins.env"
W=${WORK:-/root}
mkdir -p "$W" && cd "$W"
rm -rf src "linux" "linux-$KERNEL_BRANCH"
git init -q src
git -C src fetch -q --depth 1 https://github.com/containers/libkrunfw "refs/tags/$LIBKRUNFW_TAG:refs/tags/$LIBKRUNFW_TAG"
git -C src -c advice.detachedHead=false checkout -q "$LIBKRUNFW_TAG"
[ "$(git -C src rev-parse HEAD)" = "$LIBKRUNFW_COMMIT" ] || { echo "libkrunfw tag moved"; exit 1; }
cd src
for p in "$OUT"/patches/*.patch; do [ -e "$p" ] && git apply "$p"; done
KCONFIG=config-libkrunfw-windows_x86_64
python3 "$NF/enable-docker-netfilter.py" "$KCONFIG"
for o in NETFILTER_XTABLES_LEGACY IP_NF_IPTABLES_LEGACY IP6_NF_IPTABLES_LEGACY; do
  sed -i "/^# CONFIG_$o is not set\$/d; /^CONFIG_$o=/d" "$KCONFIG"
  echo "CONFIG_$o=y" >> "$KCONFIG"
done
# The Makefile fetches the branch tarball from codeload.github.com, which
# rate-limits (HTTP 429). Build the same tarball from a shallow git clone of
# the pinned kernel commit instead.
git clone -q --depth 1 --branch "$KERNEL_BRANCH" https://github.com/libkrun/linux "$W/linux"
[ "$(git -C "$W/linux" rev-parse HEAD)" = "$KERNEL_COMMIT" ] || { echo "kernel branch moved: $(git -C "$W/linux" rev-parse HEAD) != $KERNEL_COMMIT"; exit 1; }
# objtool allocates its alternate signal stack with SIGSTKSZ. musl defines it
# as a fixed 8 KiB; on CPUs with large xsave state (AVX-512/AMX) the kernel's
# minimum is larger and sigaltstack fails with ENOMEM ("init_signal_handler:
# sigaltstack failed: Out of memory"). glibc sizes it at run time. Build-host
# tool only; the kernel image is unaffected.
grep -q SIGSTKSZ "$W/linux/tools/objtool/signal.c"
sed -i 's/SIGSTKSZ/(1 << 20)/g' "$W/linux/tools/objtool/signal.c"
echo "$KERNEL_COMMIT" > "$OUT/kernel.commit"
# Tar the patched working tree (git archive would pack the committed tree).
rm -rf "$W/linux/.git"
mv "$W/linux" "$W/linux-$KERNEL_BRANCH"
mkdir -p tarballs
tar -C "$W" --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner \
  -czf "tarballs/$KERNEL_BRANCH.tar.gz" "linux-$KERNEL_BRANCH"
rm -rf "$W/linux-$KERNEL_BRANCH"
sha256sum "tarballs/$KERNEL_BRANCH.tar.gz" > "$OUT/kernel-tarball.sha256"
cp "tarballs/$KERNEL_BRANCH.tar.gz" "$OUT/linux-$KERNEL_BRANCH.tar.gz"
start=$(date +%s)
make OS=Windows -j"$(nproc)" > "$OUT/make.log" 2>&1 || { tail -40 "$OUT/make.log"; exit 1; }
echo "KERNEL_BUILD_SECONDS=$(( $(date +%s) - start ))"
git rev-parse HEAD > "$OUT/libkrunfw.commit"
cp libkrunfw.dll "$OUT/libkrunfw.dll"
cp "linux-$KERNEL_BRANCH/.config" "$OUT/kernel.config"
# olddefconfig must have kept every Docker option built in; then the marker.
python3 "$NF/check-docker-netfilter-config.py" --built "$OUT/kernel.config"
bash "$NF/write-netfilter-marker.sh" "$OUT/kernel.config" "$OUT/libkrunfw.docker-netfilter"
cp LICENSE-LGPL-2.1-only "$OUT/LICENSE-libkrunfw-LGPL-2.1.txt"
cp LICENSE-GPL-2.0-only "$OUT/LICENSE-linux-GPL-2.0.txt"
cd "$OUT" && sha256sum libkrunfw.dll libkrunfw.docker-netfilter kernel.config | tee SHA256SUMS
grep -E 'CONFIG_HYPERV(_TIMER)?=|CONFIG_TSI=|CONFIG_VIRTIO_FS=|CONFIG_BRIDGE_NETFILTER=|CONFIG_NFT_COMPAT=' kernel.config
