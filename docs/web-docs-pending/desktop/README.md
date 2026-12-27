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
| `../tui/tui-mode.md` | `content/docs/cli/tui-mode.md` (a new *Start-up progress* section: the TUI's boot-phase loading line) |
| `../sdk/runtime.md` | `content/docs/sdk/runtime.md` (the runtime download is verified by default; mirrors) |
| `../sdk/errors.md` | `content/docs/sdk/errors.md` (a new *Errors in streams* section) |
| `../cli/environment.md` | `content/docs/cli/environment.md` (`NANOSB_CHECKSUMS`, `NANOSB_RUNTIME_URL`, `NANOSB_RUNTIME_SHA256`) |
| `../getting-started/installation.md` | `content/docs/getting-started/installation.md` (a new *Verified downloads* section) |

`_meta.json` entries to add to existing files there:

- `content/docs/_meta.json`: `"desktop": "Desktop app"` (next to the CLI section).
- `content/docs/architecture/_meta.json`: `"images": "Image cache (images capability)"`.

One more CLI behaviour change to copy into `content/docs/cli/commands.md`
(`nanosb exec`): it streams the command's output, so `nanosb exec … > file`
works for any size; a buffered `exec` over the protocol or an SDK answers an
error past 64 MB of output (`exec_stream` has no limit).

Surface that changed with this release, to copy into the CLI pages:

- **Windows: the desktop app and the TUI share the host's clone of the project
  into the sandbox**, as on macOS and Linux; `nanosb apply`
  works in the project folder itself on Windows too (up to 0.4.0-rc5 the default was a
  clone on the sandbox's own disk; now only with `workspace.mode: isolated` written in
  the file, and for sandboxes that have one, which keep it); a sandbox with a project on its
  own disk is never deleted unasked, also when its last save was complete:
  `nanosb rm`, `gc` and `apply --prune` keep it until `nanosb rm
  --discard-unsaved`, `nanosb restart --new-disk` needs `--discard-unsaved` too, and
  the app asks (*Remove anyway*), since a save never brings the files git ignores (`content/docs/cli/tui-mode.md`,
  `content/docs/cli/configuration.md` at `workspace.mode`, wording and limits:
  `docs/windows.md`, "Project workspaces"). The files of a clone have the line
  ends they have in git, on every OS.

- New **environment variable** `NANOSB_RUNTIME_DIR`: a folder holding one
  complete runtime (`bin/gvproxy`, `libs/`, `guest-bin/`); when set, the
  runtime uses only those files. The desktop app sets it for its own runtime;
  leave it unset for the CLI (`content/docs/cli/configuration.md`, wording: the
  environment variable table in the root `README.md`).
- New **`sandbox.yml` fields** for MCP servers: `type` (`stdio`, the default;
  `http` or `sse`), and for a remote server `url` and optional `headers`;
  mixing local and remote fields is rejected, and `${VAR}` in `env`, `headers`
  and `url` is filled in from the host environment
  (`content/docs/cli/configuration.md`, wording: the MCP paragraph in the root
  `README.md`).
- **`nanosb doctor` output** changed: one set of checks shared with the TUI
  and the desktop, each failed check with its fix and command, a new
  *Installations* block (CLI and desktop runtime versions), and `--format json`
  adds `checks` and `installations` (`content/docs/cli/commands.md`, wording:
  "`nanosb doctor`: one set of checks" in
  [`docs/releases/v0.4.0-draft.md`](../../releases/v0.4.0-draft.md)).

One CLI **behaviour** changed (DSK-15): `nanosb apply`'s config
hash no longer includes the env values or `nanosb.*` labels, so a running sandbox whose
entry sets env stays *unchanged*; an env change is still detected through a
salted HMAC of the env (`<sandbox dir>/env.salt`; no values in `state.json`) and
recreates it (a sandbox without a salt yet treats its env as unknown). The
upgrade recreates nothing (the pre-upgrade hash is still accepted), except a
sandbox the desktop app created before it, which a CLI apply recreates once. Add that
to the `nanosb apply` entry in `content/docs/cli/commands.md` (wording: the
"`nanosb apply`" paragraph after the command list in the root `README.md`). A
second CLI **behaviour** changed (DSK-17): `nanosb gc` and the TUI's `/gc` remove
a sandbox dir only when its supervisor is proven gone (stopped; crashed — a
non-terminal state unchanged for 10 minutes whose supervisor started before the
last boot or whose PID no longer exists; or never started — no `state.json`, no
socket, unchanged for 10 minutes), never while `control.sock` answers; an
unparseable state or a young dir is kept; `nanosb gc` reports each dir it
cannot remove and exits non-zero; kept dirs are removed explicitly with
`nanosb rm <name>`). Add
that to the `nanosb gc` entry in `content/docs/cli/commands.md` and the `/gc`
entry in `content/docs/cli/tui-mode.md` (wording: the "fail-safe liveness"
paragraph in the root `README.md`). A new CLI **flag**: `nanosb restart
--new-disk <sandbox>` (`content/docs/cli/commands.md`; wording: the "Disk mode"
paragraph in the root `README.md`), and `nanosb restart --from <folder> <sandbox>`
(same page, and in `content/docs/cli/configuration.md` where relative paths of a
`sandbox.yml` start; wording: "`nanosb apply` compares each entry" in the root
`README.md`). `nanosb restart` of a stopped sandbox has the
new flags `-e KEY[=VALUE]` and `--env-file`, and is refused when a value of its
environment can't be found; `--allow-no-env` starts without those only (wording:
"A stopped sandbox starts with the environment it had" in the root `README.md`).
`nanosb run -p` and the ports of a `sandbox.yml` fail the start when the port is
taken, on every system (`commands.md`, `configuration.md`). `nanosb pull` waits
30 s for Docker's credential helper, then goes on without a sign-in and says so;
`DOCKER_CONFIG` is read (`environment.md`).
`/kill`, `/destroy` and `/quit` in the TUI
wait for the sandbox to stop before its clone is saved
(`content/docs/cli/tui-mode.md`). Source of truth for
all of this: [`docs/desktop.md`](../../desktop.md) and
[`docs/protocol/protocol.md`](../../protocol/protocol.md) (`images`).
