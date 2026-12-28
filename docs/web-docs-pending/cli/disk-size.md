<!-- target: content/docs/cli/configuration.md (the `disk` and `workspace.fresh_rootfs` fields) and content/docs/architecture/resource-management.md; the variable's row also in content/docs/cli/environment.md -->
## The size of a sandbox's disk

`disk` (MB) is the size of the sandbox's own disk; without it, 16 GB. No start makes that disk
anew because of its size:

- **A larger `disk`**: the disk grows at the next start, with its files.
- **A smaller one**: the disk keeps its size, and the sandbox's notices say so. For a new one of
  that size, run `nanosb stop <name>` and `nanosb restart --new-disk <name>`: the old one stays in
  the sandbox's folder as `rw-other-size.ext4`.
- **`NANOSB_SANDBOX_DISK_MB`** is the default for new sandboxes. It changes none that is there.
- **Nothing in the sandbox raises the size.** When the file system on the disk says that it is larger
  than the disk was made, the sandbox still starts, but it is stopped once it has more on the disk
  than that. Its notices say so; a larger `disk` raises the limit.

With `fresh_rootfs: true` each start has a new disk. When you turn it on for a sandbox that has a
disk, that one stays in its folder, once, as `rw-before-fresh.ext4`.
