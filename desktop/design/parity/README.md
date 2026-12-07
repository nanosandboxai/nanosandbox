# Visual parity with the sketches

`../sketches/index.html` is the binding visual spec for the desktop app. Each
pair here is the sketch screen next to the built app, both at 1180×720:

| Screen | Sketch | App |
|--------|--------|-----|
| 1 · Workspace (`#ws`) | `ws-sketch.png` | `ws-app.png` (`?mock=ws`) |
| 2 · Sandboxes (`#sb`) | `sb-sketch.png` | `sb-app.png` (`?mock=sb`) |
| 6 · First run (`#first`) | `first-sketch.png` | `first-app.png` (`?mock=first`) |

Screens 3 (New agent), 4 (⌘K palette + sign-in toast) and 5 (Images &
Volumes) are built in Tasks 9–11 and get their pairs then.

## Reproducing

```bash
npm --prefix desktop run dev
# app:    http://localhost:1420/?mock=ws   (or sb, first)
# sketch: http://localhost:1420/design/sketches/index.html (keys 1–7 switch screens)
```

`?mock=` swaps the Tauri IPC for `src/ipc/mock.ts`, which serves the sketch's
own sample data (claude a3f9c1, codex 7be210, goose c41d08 loading, opencode
91aa4e headless, the six Sandboxes rows). It exists only under `vite dev`;
`npm run build` fails if it reaches `dist/` (`scripts/assert-no-mock.mjs`).
The PNGs were captured with headless Chrome at device scale 1, the sketch with
its nav/note hidden and the window frame's border and radius removed. In the
app the mock draws the macOS traffic lights; the real window gets native ones
(overlay title bar, `tauri.conf.json`).

## Remaining differences

Every difference left is data the runtime does not provide yet, or an
inconsistency inside the sketch. No value is invented to close a gap.

| Where | Sketch | App | Why |
|-------|--------|-----|-----|
| Title bar | `nanosandbox · main` | `nanosandbox` | The project's checked-out branch is not exposed over IPC (`project_branches` lists `nanosb/*` review branches only). The name is the focused pane's project, else the most recent project, else "No project". |
| Title bar | search and ＋ New agent active | same look, inert | ⌘K palette and New agent arrive in Task 9 (tooltip says so). The project switcher is inert for the same reason. |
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
| First run | recent projects listed | listed only when known | Nothing writes `recent.json` before Task 9 and no IPC reads it yet; the list is hidden when empty. The mock fills it with the sketch's three projects. |
| Symbol glyphs (◇ ⊖ ⤢ ⌕ ▾ ＋) | system fallback font | system fallback where unicode-range is honoured | The sketch loads Google's subsets of Inter; the app bundles the full Inter 4.1 with the same subset `unicode-range` (`src/styles/fonts.css`). Headless Chrome honours it (PNGs match); some embedded Chromium builds render these glyphs with Inter's own shapes instead. Subsetting the woff2 files would make it engine-independent. |
