echo "root mount: $(grep ' / ' /proc/mounts | head -1)"
touch /root-ro-probe 2>&1 || echo "ROOT_IS_READ_ONLY"
mount -t ext4 /dev/vdb /mnt || echo MOUNT_FAILED
echo "spike-data-$(cat /proc/sys/kernel/random/uuid)" > /mnt/marker
echo "WROTE $(cat /mnt/marker)"
sync; umount /mnt
echo SPIKE_OK
