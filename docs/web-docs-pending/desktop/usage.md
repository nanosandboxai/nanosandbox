<!-- target: content/docs/desktop/usage.md -->
# Using the app

## Runtime status

The status bar shows the runtime and protocol version with a connection dot,
running/starting counts and host CPU/RAM. On launch the app reuses a runtime
helper that is already running (started by the TUI, an SDK or an earlier app
run); if none is running, it starts one in the background. A helper with an
incompatible protocol version is reported, never replaced. Views whose
protocol capability the runtime lacks show a notice instead of failing.

## Workspace

Each pane is one sandbox's terminal. Panes tile automatically (1, 2, 2×2,
3×2…), exactly like the TUI grid. A pane header shows the agent, name, sandbox
id, branch and a status dot.

The command input at the bottom accepts the TUI's slash commands (`/add`,
`/kill`, `/focus`, `/zoom`, `/close`, `/open`, `/diff`, `/restart`, …). Typing
`/` in the empty input opens the palette pre-filled.

**Killing** a pane (`/kill` or ⌘⇧K) stops its sandbox and tears down its
project clone: the agent's work is committed and fetched back into your
project as `refs/nanosb/<id>`, then the clone is removed. **Closing** the app
does neither — sandboxes keep running and their panes come back on the next
launch.

### Keyboard shortcuts

| Keys | Action |
|---|---|
| ⌘N | New agent |
| ⌘K | Command palette |
| ⌘1 – ⌘9 | Focus pane 1–9 |
| ⌘⏎ | Zoom / unzoom the focused pane |
| ⌘W | Hide the focused pane (like `/close`) |
| ⌘⇧K | Kill the focused pane's sandbox |
| ↑ / ↓ (command input) | Command history |

On Linux, ⌘ is the Super key.

## New agent

The sheet covers everything `/add` does: agent, model (from the provider
catalog), project and branch, CPUs/memory, timeout, permissions, environment
(key names passed from the app's environment, or an env file) and a custom
image. It shows the equivalent `/add` command line, so you can copy it into the
TUI. Missing provider credentials are reported before anything is created.

## Sandboxes

The table lists every sandbox the runtime knows, with lifecycle actions
(stop, kill, pause, resume, restart, remove) and "prune stopped". Selecting a
row opens the drawer:

- **Overview** — metric cards, facts about the sandbox and its recent logs;
- **Logs** — live, followable;
- **Files** — browse and preview (up to 1 MiB); drag and drop or *Upload…* to
  copy host files in (symlinks are skipped, 100 MB per file);
- **Snapshots** — create, restore, fork, remove;
- **Env / Secrets** — names only; values only ever go into the runtime.

Tabs the runtime does not support are hidden. *Open terminal* sends the
sandbox to the Workspace.

## Images and Volumes

**Images** lists the shared image cache with the sandboxes using each image,
pulls with per-layer progress (cancellable), removes and prunes. Removal is
refused for an image a running sandbox uses. See
[Image cache](https://nanosandboxai.github.io/docs/architecture/images) for the rules.

**Volumes** lists, creates, removes and browses volumes. The runtime serves
volume operations through a running sandbox, so the view needs one.

## After a restart

On launch every saved pane waits for the runtime, then a running sandbox
reattaches, a stopped one shows as exited, and one that no longer exists is
dropped. Project clones whose sandbox is **provably** gone (the runtime
answered "not found") are torn down — work committed and fetched back first —
and the app shows a notice. Clones younger than 10 minutes, clones a pane or a
saved TUI session still references, and anything the app cannot attribute
are left alone; `nanosb cleanup` remains the manual fallback.
