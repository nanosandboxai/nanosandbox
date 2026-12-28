<!-- target: content/docs/sdk/sandboxes.md, new section "A disk image as the root" (or the page that lists the fields of a sandbox's spec) -->
## A disk image as the root

`rootfs` with `kind: disk_image` starts a sandbox from a disk image on your computer
instead of an image from a registry, on macOS, Linux and Windows.

- `format` is `raw` (the default), `qcow2` or `vmdk`, `fstype` is `ext4` (the default), `ext3`
  or `ext2`. The file system has to begin with the image: one with partitions is refused.
- Give `read_only: true`. Nothing is written into the image: each sandbox has a writable
  disk of its own over it, so several can use one image at the same time.
