# Guest side of build-libkrunfw.ps1: runs as the --script-file of a libkrun
# (WHP) x86_64 Alpine guest on Windows, so no separate Linux build host is
# needed. Sets up an Alpine chroot with $PKGS on the scratch disk and runs
# build-dll.sh in it.
#
# Expects: /dev/vdb = empty scratch disk (>= 10 GB); virtio-fs tag `out` with
# pins.env, build-dll.sh and patches/ (copied there by build-libkrunfw.ps1),
# receiving the results. Network (gvproxy) for apk and git.
set -eux
grep -q nameserver /etc/resolv.conf || echo nameserver 1.1.1.1 > /etc/resolv.conf
mkdir -p /out && mount -t virtiofs out /out
. /out/pins.env
apk add -q e2fsprogs
mkfs.ext4 -q -F /dev/vdb
mkdir -p /b && mount /dev/vdb /b
apk -q -U --allow-untrusted --root /b --initdb \
  -X https://dl-cdn.alpinelinux.org/alpine/$ALPINE/main -X https://dl-cdn.alpinelinux.org/alpine/$ALPINE/community \
  add $PKGS
cp /etc/resolv.conf /b/etc/
mount -t proc proc /b/proc; mount -t sysfs sys /b/sys; mount --bind /dev /b/dev
mkdir -p /b/out && mount --bind /out /b/out
chroot /b /bin/bash /out/build-dll.sh /out
echo SPIKE_OK
