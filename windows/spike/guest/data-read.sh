mount -t ext4 -o ro /dev/vdb /mnt || echo MOUNT_FAILED
echo "READ $(cat /mnt/marker)"
umount /mnt
echo SPIKE_OK
