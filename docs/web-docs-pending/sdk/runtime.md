<!-- target: content/docs/sdk/runtime.md (replaces the last sentence of "Bundled and auto-installed", the NANOSB_RUNTIME_SHA256 row of "Configuration", where the NANOSB_HELPER_LOG row is new, and the last sentence of "Offline / air-gapped usage"; the rest of the page is unchanged) -->
## Bundled and auto-installed

The bundle is installed only if its sha256 matches the one published beside it
in the release (`<bundle>.sha256`), or `NANOSB_RUNTIME_SHA256` when that is set.
On a mismatch nothing is installed. The published checksum comes from the same
place as the file, so it catches a damaged or mixed-up download, not a changed
release.

## Configuration

| Variable                | Description                                                                 |
| ----------------------- | --------------------------------------------------------------------------- |
| `NANOSB_RUNTIME_SHA256` | Expected sha256 of the bundle, used instead of the published `<bundle>.sha256` |
| `NANOSB_HELPER_LOG`     | File the helper appends its log to (for your user alone). It grows without a limit: set it to look for a fault. Without it most SDKs discard the log |

## Offline / air-gapped usage

To use an internal mirror instead, point `NANOSB_RUNTIME_URL` at it. Copy the
bundle's `.sha256` file there too, or set `NANOSB_RUNTIME_SHA256`: without
either, the SDK refuses to install the bundle.
