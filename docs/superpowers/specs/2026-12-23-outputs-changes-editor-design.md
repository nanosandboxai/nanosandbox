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
they are part of its branch. Outputs shows 5 files, newest first, then "Show more (N)".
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
  existing "too large" note), a file in Git LFS, a sandbox that is paused, stopping or
  removed. The drawer says why and offers nothing it can't do.
- **Repository file**: Changes / Whole file switch (as today). Undo a block writes the
  file without that block (same check as Save). The commit bar lists the
  repository's changed files with check boxes (this file ticked), a message field and
  Commit; after a commit, Push / Create PR as on the row. Commit is off with a reason
  when nothing is ticked, the message is empty, or the repository is in the middle of
  a merge or rebase (`CloneGit::in_the_middle_of`).
- Closing with unsaved edits asks Save / Discard / Cancel. Esc closes when clean.

## Writing a file

The write goes to the same place the file view reads from today:

- a clone the app made: the clone on the host, through the beneath-only file helpers
  (`crates/platform` `Dir`), never following a link;
- a folder project: the user's folder, the same way;
- no project: into the guest through the guest agent's file calls;
- Windows: where its workspace lives today for that pane (as the file view reads it).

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
