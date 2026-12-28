<!-- target: content/docs/cli/environment.md (new row in "Installer (install.sh)"; replaces the NANOSB_RUNTIME_SHA256 and NANOSB_RUNTIME_URL rows in "SDK runtime provisioning") -->
## Installer (`install.sh`)

| Variable | Default | Description |
|---|---|---|
| `NANOSB_CHECKSUMS` | the release's `checksums.sha256` | Local file with `<sha256>  <name>` lines that the downloads are checked against. |

## SDK runtime provisioning

| Variable | Default | Description |
|---|---|---|
| `NANOSB_RUNTIME_URL` | GitHub release base URL | Override the release base URL (internal mirror). The mirror needs the bundle's `.sha256` file too, or set `NANOSB_RUNTIME_SHA256`. |
| `NANOSB_RUNTIME_SHA256` | the published `<bundle>.sha256` | Expected bundle sha256; a mismatch aborts the install. |
