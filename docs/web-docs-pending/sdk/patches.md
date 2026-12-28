<!-- target: content/docs/sdk/sandboxes.md, new section "Patches and scripts" (or the page that lists the fields of a sandbox's spec) -->
## Patches and scripts

`patches` change a sandbox's root before its command starts, and `scripts` puts programs
at `/.nanosb/scripts/<name>`. Both work the same on macOS, Linux and Windows.

- All `patches` together, and all `scripts` together, can have 127 KiB. Put a longer text
  into a file, and use `copy_file`.
- They run in order, as root, on **every** start, over what the sandbox's disk has by then.
- What they make below the user's home belongs to the sandbox's user.
- `copy_file` and `copy_dir` read their source on your computer anew on each start. When
  it is gone the start fails and names it.
- Windows has no mark for programs: a copied file is executable only if a sandbox marked
  it so in a shared folder. Give `mode` for a single file, or use `scripts`.
