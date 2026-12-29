# WIN-71, boot 2 (fresh VM, same share): everything written by boot 1 must still be there.
el() { awk -v a="$1" -v b="$(cut -d' ' -f1 /proc/uptime)" 'BEGIN{printf "%.2f s", b-a}'; }
mount -t virtiofs work /mnt || echo MOUNT_FAILED
cd /mnt
echo "REMOUNT_SYMLINK_REL: type=$(stat -c %F link.txt) -> $(readlink link.txt): $(head -1 link.txt)"
echo "REMOUNT_SYMLINK_ABS: -> $(readlink abs.lnk)"
echo "REMOUNT_SYMLINK_UP: -> $(readlink d1/d2/up.lnk): $(head -1 d1/d2/up.lnk)"
echo "REMOUNT_CASE: Case.txt=$(cat Case.txt) CASE.txt=$(cat CASE.txt) newdir=$(ls newdir | tr '\n' ' ')"
echo "REMOUNT_CHMOD: mode=$(stat -c %a run.sh) $(./run.sh)"
rm link.txt abs.lnk; echo "RM_SYMLINK: rc=$? left=$(ls | grep -c lnk)"
apk add -q git >/dev/null 2>&1; echo "APK_GIT_EXIT=$?"
git config --global --add safe.directory '*'
cd /mnt/repo
for k in 1 2 3; do t=$(cut -d' ' -f1 /proc/uptime); n=$(git status --porcelain | wc -l); echo "GIT_STATUS_$k: $(el $t) dirty=$n"; done
echo SPIKE_OK
