# Visual parity with the sketches

`../sketches/index.html` is the binding visual spec for the desktop app. Each
pair here is the sketch screen next to the built app, both at 1180×720:

| Screen | Sketch | App |
|--------|--------|-----|
| 1 · Workspace (`#ws`) | `ws-sketch.png` | `ws-app.png` (`?mock=ws`) |
| 2 · Sandboxes (`#sb`) | `sb-sketch.png` | `sb-app.png` (`?mock=sb`) |
| 3 · New agent (`#new`) | `new-sketch.png` | `new-app.png` (`?mock=new`) |
| 4 · ⌘K palette (`#pal`) | `pal-sketch.png` | `pal-app.png` (`?mock=pal`) |
| 6 · First run (`#first`) | `first-sketch.png` | `first-app.png` (`?mock=first`) |

Screen 5 (Images & Volumes) is built in Tasks 10–11 and gets its pair then.

## Reproducing

```bash
npm --prefix desktop run dev
# app:    http://localhost:1420/?mock=ws   (or sb, first, new, pal)
# sketch: http://localhost:1420/design/sketches/index.html (keys 1–7 switch screens)
```

`?mock=` swaps the Tauri IPC for `src/ipc/mock.ts`, which serves the sketch's
own sample data (claude a3f9c1, codex 7be210, goose c41d08 loading, opencode
91aa4e headless, the six Sandboxes rows). It exists only under `vite dev`;
`npm run build` fails if it reaches `dist/` (`scripts/assert-no-mock.mjs`).
The PNGs were captured with headless Chrome (Playwright, `channel: "chrome"`) at device scale 1, the sketch with
its nav/note hidden and the window frame's border and radius removed. In the
app the mock draws the macOS traffic lights; the real window gets native ones
(overlay title bar, `tauri.conf.json`).

## Remaining differences

Every difference left is data the runtime does not provide yet, or an
inconsistency inside the sketch. No value is invented to close a gap.

| Where | Sketch | App | Why |
|-------|--------|-----|-----|
| Title bar | `nanosandbox · main` | `nanosandbox` | The project's checked-out branch is not exposed over IPC (`project_branches` lists `nanosb/*` review branches only). The name is the focused pane's project, else the most recent project, else "No project". |
| Title bar | — | search box at the sketch's x (464 px) | The left group reserves the sketch's switcher width (lights + "◇ nanosandbox · main ▾" = 226.66 px), so the box no longer drifts left with a shorter project name. The project switcher stays inert (projects are chosen per agent in New agent). |
| Rail badge, status bar, Sandboxes subtitle | 5 running | 4 running | The sketch's rows have 4 running, 1 starting, 1 exited; its "5 running" counts the starting one. The app counts `running` rows only and shows "· 1 starting" separately. |
| Status bar | `CPU 38%` with meter, `admits 3 more` | `CPU —` (empty meter), `admits —` | No runtime verb reports host CPU usage or admission headroom; `app_bootstrap` has core count and memory only. Tooltips say so. RAM is real. |
| Workspace drawer | `resources 2 vCPU · 2 GB` | `model opus-4` | `Pane`/`SandboxRow` carry no cpus/memory. |
| Workspace drawer | MCP `running` | MCP `enabled` | `pane_mcp` reads `sandbox.yml` (enabled flag); there is no MCP process status. |
| Workspace drawer | — | `↻` after "Changed files · N" | Refresh for the git status (existing behaviour, kept). |
| Panes | terminal text as HTML, no wrap | xterm.js | Real terminals wrap at the pane width (codex's long `Read …` line wraps); box-drawing glyphs are drawn by xterm; the cursor is xterm's (hidden when the pane is not focused). |
| Footer input | blinking block after `/zoom` | text caret | It is a real `<input>`. |
| Sandboxes table | `opencode · headless` | `opencode` | A row's agent column is `agent · model`; the headless flag is not a model. |
| Sandboxes rows | `▸ ⏸ ✕` | `▸ ⏸ ✕`, ⏸ dimmed | Pause needs the runtime's `pause` capability, which the sketch's own capability list (screen 6) does not include; the tooltip says why. Stop moved to the drawer's ⋯ menu. |
| Sandbox drawer | id, resources, permissions, mounts, network | image, state, started, uptime, project, branch, ports, labels | Only `SandboxRow` fields exist; inspect data arrives with Task 10. |
| Sandbox drawer | Recent logs lines | "Log streaming arrives with the Logs tab (Task 10)." | No logs IPC yet. Logs/Files/Snapshots/Env tabs and Snapshot/Fork are inert until Task 10 (tooltips). |
| Sandbox drawer | Pause enabled | Pause dimmed | Same capability reason as the rows. |
| Sandboxes head | Import sandbox.yml | same look, inert | No task in the desktop plan builds import yet (tooltip says so). |
| First run | recent projects listed | listed from `recent.json` | Written on every successful create (`[{path, last_used_ms}]`, max 20); "2 branches" is the project's `nanosb/*` branch count (`project_branches`). Hidden when empty. A row opens New agent in that project. |
| New agent | `anthropic · oauth ✓` | `anthropic · key ✓` | The card says `oauth ✓` only when an OAuth token (e.g. `CLAUDE_CODE_OAUTH_TOKEN`) is configured; the mock configures `ANTHROPIC_API_KEY` so the Secrets chips match the sketch. |
| New agent | `--project ~/devdone-labs/nanosandbox` | `--project /Users/me/devdone-labs/nanosandbox` | `~` is expanded: the shared `/add` parser needs an existing absolute `--project` and does not expand `~` (the mock's home is `/Users/me`). A form value with spaces has no `/add` line (the parser has no quoting): the preview then shows "Can't be expressed as a single /add line: <field> contains spaces" with copy disabled. |
| New agent | Permissions `workspace-write` | `default` | The runtime's levels are `default`, `accept-edits`, `allow-all` (`/add --permissions`). |
| New agent | — | "All agents (N) ▾" in the stepper row | Shown only when the catalog has more than the four featured agents (the real catalog has 11; the mock has 4). |
| New agent | four cards only | four cards, Resources has no `/add` flag | cpus/memory change the sandbox but are not in the `/add` preview (the parser has no flags for them). |
| Palette | `/keys` row | none | There is no `/keys` command (controller ruling 1); only real `HELP_ENTRIES` are listed. |
| Palette | Go to: `Sandboxes ⌘2`, `pg-test` for `/k` | Go to: `Workspace ⌘1` | Go to matches the query (minus `/`) against view titles, sandbox names and images; for `/k` only "Workspace" contains "k". |
| Palette, New agent | empty main area behind the scrim | the Workspace behind the scrim | The overlay covers the live view; the sketch draws an empty one. |
| Palette | sign-in toast at the window's bottom right, above the scrim | in the claude pane, under the scrim | The toast stays the existing per-pane `nsb-toast` (heading now `Sign-in link detected · <agent>`), shown in the pane whose terminal printed the link. |
| Symbol glyphs (◇ ⊖ ⤢ ⌕ ▾ ＋) | system fallback font | system fallback where unicode-range is honoured | The sketch loads Google's subsets of Inter; the app bundles the full Inter 4.1 with the same subset `unicode-range` (`src/styles/fonts.css`). Headless Chrome honours it (PNGs match); some embedded Chromium builds render these glyphs with Inter's own shapes instead. Subsetting the woff2 files would make it engine-independent. |
