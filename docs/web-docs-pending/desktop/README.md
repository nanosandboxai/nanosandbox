# Pending web-docs pages: desktop app + `images` capability

These pages belong to the documentation site repository
`nanosandboxai/nanosandboxai.github.io` (Markdown under `content/docs/**`). They
were written alongside the desktop app (DSK-12) but **not** applied there: the
maintainer copies them over. Each `.md` file starts with an HTML comment naming
its target path; drop that comment line when copying.

| File here | Target in the web-docs repo |
|---|---|
| `_meta.json` | `content/docs/desktop/_meta.json` (new folder) |
| `index.md` | `content/docs/desktop/index.md` |
| `usage.md` | `content/docs/desktop/usage.md` |
| `building.md` | `content/docs/desktop/building.md` |
| `architecture-images.md` | `content/docs/architecture/images.md` |

`_meta.json` entries to add to existing files there:

- `content/docs/_meta.json`: `"desktop": "Desktop app"` (next to the CLI section).
- `content/docs/architecture/_meta.json`: `"images": "Image cache (images capability)"`.

No CLI command, flag, `sandbox.yml` field or environment variable changed with
the desktop app, so `content/docs/cli/*` needs no update. Source of truth for
all of this: [`docs/desktop.md`](../../desktop.md) and
[`docs/protocol/protocol.md`](../../protocol/protocol.md) (`images`).
