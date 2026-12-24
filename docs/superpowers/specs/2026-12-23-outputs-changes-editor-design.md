# Sandbox panel: Outputs, Changes and the editor drawer

Status: design, waiting for approval (2026-12-23). Epic #274 (DSK-16, #398).

## Why

The sandbox panel's changed files grow long: every Git repository opens into its whole
file list. The user wants the panel to read like Claude's: a short **Outputs** list of
files the agent produced, and a **Changes** section with one compact row per Git
repository (name, +/− counts, Create PR ▾). A file opens in a right drawer: a classic
text editor for an output, an editor with the diff and Git actions for a file in a
repository.

## Goals

- The panel decides from the project what goes where (below), without asking the user.
- Outputs: a short list, clicking a file opens it in the editor drawer, editable.
- Changes: one row per Git repository or worktree; clicking it opens the repository's
  changes; Create PR ▾ stays on the row.
- The editor drawer: CodeMirror 6, styled only with the app's tokens (`--bg-*`,
  `--text*`, `--accent`, `--ok`, `--err`, `--mono`), dark and light.
- In a repository: the diff inline in the editor, keep or undo one block, commit
  chosen files with a message, then Push / Create PR as today.

## Non-goals

- No staging area. The agent in the sandbox owns the repository's index; the app
  commits the files the user picks (`CloneGit::commit_paths`) and never touches the
  index the agent uses.
- No branch switching, merge, rebase, stash or conflict resolution in the drawer.
- No multi-file editor tabs: one file at a time, the drawer replaces its file.
- No language servers, completion or formatting.

## Anti-goals (would be a failure even if it works)

- The user's save silently overwrites what the agent wrote meanwhile.
- The app runs plain `git` in a sandbox's clone or in the user's repository outside
  the existing safe paths (`CloneGit`, `UserRepo`, `bring`, the worker).
- The editor looks like a stock CodeMirror theme instead of the app.
- App start-up gets slower: the editor loads only when a file is first opened.

## Where each file goes

| The sandbox works in | Changes | Outputs |
|---|---|---|
| A Git repository (a clone the app made) | one row per repository | — |
| A Git worktree | one row for it | — |
| A folder holding Git repositories | one row per repository | files outside every repository |
| A folder without Git | — | its new and changed files |
| No project | — | the guest's files, with Save to a folder |

Files the agent creates inside a repository belong to that repository's row, because
they are part of its branch. Outputs shows 5 files, newest first, then "Show more (N)"; a list the core cut at its
limit keeps the newest and says "Showing the newest N files."
A file of Outputs shows a file-type icon, its name, and its folder when two share a
name. A deleted file is not an output.

## The panel

```
Outputs
  📄 report.md
  📄 chart.png
  📄 notes.txt
  Show more (12)

Changes
  ± nanosandbox   +210,402 −6,466   [Create PR ▾]
  ± libkrun         +6,067 −1,224   [Create PR ▾]
```

- A Changes row: fork icon, name (ellipsis, full name as tooltip), +/− in `--ok` /
  `--err`, the existing Create PR split button (Open PR #n when one is open). Clicking
  the row opens the existing Changes screen (`nsb-branch-changes`) with its file list;
  the row's note (why Create PR is off) stays under it.
- An empty Outputs or Changes section is not shown. With neither: "No changes yet."
- A no-project sandbox keeps Save to a folder on its Outputs heading.

## The editor drawer

Replaces today's read-only file view (`nsb-file-view`, sketch 3q) on the same right
edge, with the same splitter and saved width.

```
Output file                                Repository file
┌ report.md ─────────────── Save  ✕ ┐     ┌ src/app.ts · nanosandbox ─────────── ✕ ┐
│  1  # Results                      │     │ [Changes | Whole file]         Save   │
│  2  Throughput went up…            │     │  12  - old line            ↶ undo    │
│                                    │     │  12  + new line                       │
└────────────────────────────────────┘     │ ─────────────────────────────────── │
                                           │ ☑ src/app.ts  ☐ README.md  (2 files) │
                                           │ Commit message…   [Commit] [PR ▾]    │
                                           └──────────────────────────────────────┘
```

- **CodeMirror 6, trimmed**: line numbers, undo/redo, search and replace, the
  language's colours (loaded per file type), `@codemirror/merge` unified view for the
  diff with per-block undo. Measured about 109 KB gz; a separate chunk loaded by a
  dynamic import the first time a file opens.
- **Theme**: a CodeMirror theme and highlight style written from the app's tokens,
  switching with the app's dark/light theme; font `--mono`, the terminal's size.
  Added lines `--ok` tint, removed `--err` tint, selection and cursor `--accent`.
- **Save** (⌘S): writes the file where it was read. Before writing, the app checks
  the file still has the content it opened; if the agent changed it, a dialog says so
  and offers Reload or Overwrite. Saved and failed saves report through `notify()`.
- **Read-only cases**: a binary file, a file over the editor's limit (show the
  existing "too large" note), a file in Git LFS, a file that mixes line endings
  (the editor keeps one kind), a no-project sandbox that is not running or is paused,
  or any sandbox being removed (a clone's or folder's files on the host
  stay editable while the sandbox is stopped). The drawer says why and offers nothing it can't do.
- **Repository file**: Changes / Whole file switch (as today). Undo a block edits the
  buffer only (the block goes back as it is in the base; the file is then unsaved);
  Save writes it, with Save's check. The commit bar lists the
  repository's uncommitted files with check boxes (this file ticked; names only, no
  +/− counts), a message field and
  Commit; after a commit, Push / Create PR as on the row. Commit is off with a reason
  when nothing is ticked, the message is empty, or the repository is in the middle of
  a merge or rebase (`CloneGit::in_the_middle_of`).
- Closing with unsaved edits asks Save / Discard / Cancel, also before the app removes
  its sandbox, closes the window or quits. Esc closes when clean.

## Writing a file

The write goes to the same place the file view reads from today:

- a clone the app made: the clone on the host, through the beneath-only file helpers
  (`crates/platform` `Dir`), never following a link;
- a folder project: the user's folder, the same way;
- no project: into the guest through the guest agent's file calls;
- Windows: where its workspace lives today for that pane (as the file view reads it).

## Decisions (calls made after the builder review)

Each is a call, not something the user decided; the user can change any of them.

1. **Guest writes need no protocol change.** A no-project file is written over the
   existing exec channel: its bytes go on stdin to a small script that writes a temp
   file beside it and renames it. Nothing new on the wire, so local, cloud and shim
   stay compatible. Binary files are read-only anyway.
2. **"Changed since opened" is a content hash.** Opening a file returns its sha256;
   Save sends it back. The write goes to a temp file beside the
   target, the target's hash is checked again, then the temp file is renamed over
   it. A different hash → the Reload / Overwrite dialog. The short window between
   the last check and the rename is accepted.
3. **Grouping.** Untracked files inside a repository count in that repository's row
   (they are on its branch). Files Git ignores are never shown, neither as changes
   nor as outputs. A folder without Git shows every new or changed file.
4. **Commit** commits the working-tree content of the ticked files
   (`CloneGit::commit_paths`), with the author `commit_paths` uses today. It is
   offered **only for repositories the app cloned**. In a folder the sandbox works in
   directly, the repository is the user's own: the drawer edits and undoes blocks
   there but makes no commits; commits stay the agent's and Push / Create PR work as
   today. If the agent commits at the same moment and `commit_paths` fails, the
   drawer says so and lists the files again. After a commit the row's counts and
   Create PR pick it up through the existing watcher.
5. **The diff base is the one the Changes screen uses**: the branch's start for a
   clone, the folder's earlier copy for a folder. When the agent changes the open
   file, the drawer reloads it if there are no unsaved edits; with unsaved edits it
   shows "Changed by the agent" with Reload / Keep mine.
6. **Editable up to 1 MiB and 20,000 lines.** Above that the file opens read-only in
   the editor (no diff); above the file view's 5 MiB limit the "too large" note shows
   as today.
7. **One PR, three steps in order:** the panel's Outputs and Changes, then the
   editor drawer with Save, then Undo a block and Commit.
8. **Ruling: Undo a block edits the buffer; Save writes it** — keeps one write path
   with the hash check.

## Approaches considered

1. **CodeMirror 6, trimmed and lazy (chosen by the user).** Real editor, inline diff
   with per-block undo, colours per language; ~109 KB gz loaded on first open.
2. Our own editor on a `<textarea>` (~5 KB). Native undo and input, but no colours, no
   search and replace, no editing inside the diff, slow on big files. Rejected: does
   not feel like a classic editor.
3. Monaco (the VS Code editor). Best diff editor, but several MB plus web workers;
   rejected for the app's size budgets.

## Constraints

- Sketch first: `desktop/design/sketches/index.html` gets the new panel and both
  drawer states before code; parity pairs in `desktop/design/parity/` are re-captured.
- Kit first: any new control (the file row of Outputs, the commit bar) goes into
  `ui/` if it is generic; the kit stays under its 32 KB gz gate, so CodeMirror lives in
  `desktop/`, not in the kit.
- Every Git action through the existing safe paths; every write beneath the project.
- Docs in the same change: `docs/desktop.md` (Sandbox panel, file view), AGENTS.md
  sources-of-truth row, web docs pending page.
- Tests: Vitest for the grouping and the drawer's states, Rust tests for the
  write/commit commands (temp HOME), Playwright for open → edit → save → commit, and a
  live `e2e_vm` case for a save the agent raced.

## Left to the builder

- The exact IPC names and DTOs for write and commit.
- The editor's size limit (start from the file view's current limit).
- The file-type icon set (reuse the kit's icons where they exist).
