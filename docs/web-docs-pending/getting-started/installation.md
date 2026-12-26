<!-- target: content/docs/getting-started/installation.md (add as a section after "What Gets Installed"; the rest of the page is unchanged) -->
### Verified downloads

The installer downloads everything first and checks it against the release's
`checksums.sha256`. If a checksum does not match or is missing, it stops with
exit code 3 and changes nothing.

The published checksum comes from the same place as the file, so it catches a
damaged or mixed-up download, not a changed release.

Releases up to v0.4.0-rc5 have no checksum for the `nanosb` binary: to install
one of them, use the `install.sh` of that release, or put the checksums in a
file and name it in `NANOSB_CHECKSUMS`.
