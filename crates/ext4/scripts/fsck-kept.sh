# Guest script: e2fsck -fn every image kept by the tests (NANOSB_EXT4_KEEP_DIR),
# shared into the guest as virtio-fs tag `kept`. Used on Windows, where
# e2fsprogs is not available on the host: run as the --script-file of a
# libkrun Alpine guest with network (apk). Prints FSCK_ALL_CLEAN on success.
set -u
grep -q nameserver /etc/resolv.conf || echo nameserver 1.1.1.1 > /etc/resolv.conf
apk add -q e2fsprogs || { echo "apk failed"; exit 1; }
mkdir -p /kept && mount -t virtiofs kept /kept || exit 1
n=0; bad=0
for img in /kept/*.ext4; do
  [ -e "$img" ] || continue
  n=$((n + 1))
  if out=$(e2fsck -fn "$img" 2>&1); then
    echo "CLEAN $(basename "$img")"
  else
    bad=$((bad + 1)); echo "NOT CLEAN $(basename "$img")"; echo "$out" | tail -20
  fi
done
echo "fsck_images=$n fsck_bad=$bad"
[ "$n" -gt 0 ] && [ "$bad" -eq 0 ] && echo FSCK_ALL_CLEAN
echo SPIKE_OK
