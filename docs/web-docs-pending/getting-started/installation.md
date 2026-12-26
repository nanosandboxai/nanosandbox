<!-- target: content/docs/getting-started/installation.md (add as a section after "What Gets Installed"; the rest of the page is unchanged) -->
### Verified downloads

The installer checks every file it downloads against the release's
`checksums.sha256` before it installs it. If a checksum does not match or is
missing, the installation stops. Releases up to v0.4.0-rc5 have no checksum for
the `nanosb` binary: to install one of them, use the `install.sh` of that
release, or put the checksums in a file and name it in `NANOSB_CHECKSUMS`.
