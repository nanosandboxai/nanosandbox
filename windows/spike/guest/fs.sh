# WIN-71, boot 1: POSIX semantics on a virtio-fs share from NTFS.
el() { awk -v a="$1" -v b="$(cut -d' ' -f1 /proc/uptime)" 'BEGIN{printf "%.2f s", b-a}'; }
mount -t virtiofs work /mnt || echo MOUNT_FAILED
cd /mnt
echo hello > new.txt && echo appended >> new.txt && echo "RW: $(tr '\n' '|' < new.txt)"
printf '#!/bin/sh\necho EXEC_OK\n' > run.sh; chmod +x run.sh; echo "CHMOD: mode=$(stat -c %a run.sh) $(./run.sh)"
ln -s new.txt link.txt; echo "SYMLINK_REL: rc=$? type=$(stat -c %F link.txt) -> $(readlink link.txt): $(head -1 link.txt) size=$(stat -c %s link.txt)"
ln -s /etc/alpine-release abs.lnk; echo "SYMLINK_ABS: rc=$? -> $(readlink abs.lnk): $(cat abs.lnk)"
mkdir -p d1/d2 && ln -s ../../new.txt d1/d2/up.lnk; echo "SYMLINK_UP: rc=$? -> $(readlink d1/d2/up.lnk): $(head -1 d1/d2/up.lnk)"
ln -s d1 dirlink; echo "SYMLINK_DIR: rc=$? $(ls dirlink)"
echo "LS_L: $(ls -l link.txt abs.lnk | awk '{print $1, $9, $10, $11}' | tr '\n' ';')"
echo lower > case.txt; echo upper > CASE.txt; echo "CASE: entries=$(ls | grep -ic '^case.txt$') case.txt=$(cat case.txt) CASE.txt=$(cat CASE.txt)"
mkdir -p newdir && echo a > newdir/x && echo B > newdir/X; echo "CASE_NEWDIR: entries=$(ls newdir | wc -l) x=$(cat newdir/x) X=$(cat newdir/X)"
mv case.txt Case.txt; echo "CASE_RENAME: $(ls | grep -i '^case.txt$' | tr '\n' ' ')"
echo "OWNER: $(stat -c '%u:%g %a' new.txt)"
apk add -q git >/dev/null 2>&1; echo "APK_GIT_EXIT=$?"
git config --global --add safe.directory '*'
cd /mnt/repo && echo "REPO_FILES=$(find . -type f -not -path './.git/*' | wc -l)"
for k in 1 2 3; do t=$(cut -d' ' -f1 /proc/uptime); n=$(git status --porcelain | wc -l); echo "GIT_STATUS_$k: $(el $t) dirty=$n"; done
echo SPIKE_OK
