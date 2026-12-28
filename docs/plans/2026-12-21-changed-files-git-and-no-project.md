# Changed files per Git repository and without a project

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0, partly superseded (below).

> **Partly superseded (2026-12-23):** the panel's Changed files section and
> the read-only file view (`nsb-file-view`, sketch 3q) were replaced by
> Outputs, Changes and the editor drawer
> (`docs/superpowers/specs/2026-12-23-outputs-changes-editor-design.md`;
> current behaviour in `docs/desktop.md`, Sandbox panel).

**Goal:** the sandbox panel's Changed files shows, for every kind of sandbox,
what the agent changed, with a way to bring it out: a pull request for a Git
repository, *Save to a folder* for a sandbox with no project.

**Spec:** sketches 3l, 3m, 3n, 3o and 3p in `desktop/design/sketches/index.html`
(their `data-note` is binding), `docs/desktop.md` (Branch row, Create PR,
Folder panes). Approved by the user on 2026-12-21, for 0.4.0.

**Approach:** the panel asks for one list of groups. A group is a Git
repository, a folder without Git, or a top folder of a sandbox with no project.

| Sandbox | Groups |
|---|---|
| Git repo, one repository or a worktree | one, as today |
| Git repo, several repositories | one per repository with changes; other top-level files last |
| Folder that is a Git repository or worktree | one, against the branch it left |
| Folder without Git | one without Create PR, as today |
| No project | one per top folder of the agent's home, then *Other files* |

## Global constraints

- Everything a sandbox can write is untrusted: its clone, a Folder pane's
  `.git`, and every answer from the guest. Git reads go through `CloneGit`
  (`look` for the panel), what is kept goes through the checks in `bring.rs`,
  and git with the user's settings or credentials runs only on a `UserRepo`
  that no sandbox can write. `tests/git_places.rs` stays green.
- Looking never piles up: one look per repository at a time, as today.
- Nothing is deleted or overwritten on the user's computer without asking.
- Rules of `.claude/skills/nanosandbox-desktop-ui/SKILL.md`: the kit, the row
  and alignment rules, `notify()`, no "…" on actions, icons from `icons.ts`.
- macOS, Linux and Windows. No change to `SandboxSpec` or the wire protocol;
  use the guest's existing exec and `Fs*` calls.
- Neutral wording in commits, comments and test names. The repo is public.

## Task 1: one target per repository

**Files:** `commands/workspace.rs` (`branch_target`), `commands/branch.rs`,
`branch_changes.rs`, `pull_request.rs`, `persist.rs`; tests beside them.

- `branch_targets(ws, id) -> Vec<BranchTarget>`, each with a `repo: String`
  key (its path in the project, `""` for a single repository). A start commit
  is kept per repository (`base` in `workspace.json` still loads).
- `pane_repos(id) -> Vec<RepoChanges>`: `{ repo, name, branch, base_name,
  commits, uncommitted, added, removed, large, files, truncated, error, pr }`.
  One unreadable repository reports its `error` and hides no other.
- `pane_branch_changes`, `pane_branch_file_diff`, `pane_branch_open`,
  `pane_pr_info` and `pane_pr_create` take `repo`. An unknown key is refused.
- `pane_push_branch(id, repo)`: the push of Create PR without the PR.
- `pr` is `{ number, url }` of the open pull request, only for a branch this
  app pushed, asked from `gh` at most once a minute while the panel is shown,
  never waited for by the list, and none without `gh`.
- **Tests:** two repositories, one changed, one with a broken `.git`; a file in
  each with the same name; a PR for the second repository pushes only that
  one; an old `workspace.json` with one `base`.

## Task 2: a folder that is a Git repository or worktree

**Files:** new `desktop/src-tauri/src/folder_git.rs`; `folder_changes.rs`,
`new_agent.rs`, `commands/env.rs` (forget), `pull_request.rs`.

- Before the sandbox first starts, record per repository in the folder:
  its `origin` address, the default branch, the checked-out branch and the
  commit where it left the default branch.
  `$NANOSB_HOME/desktop/folder-git/<sandbox>.json`, 0600, removed with the
  sandbox. A sandbox without this record lists files as today, with no
  Create PR and no note.
- Reading uses `CloneGit`, also for a worktree whose `.git` is a file. The
  repository it points to is looked up once, at record time.
- Create PR and Push take the commits into a repository of the app's own
  through `bring.rs`, push from there to the **recorded** address, and run
  `gh` with `--repo`. Hooks and settings of the folder's `.git` never run.
  The dialog shows the address. If the folder's `origin` differs from the
  record, the dialog says so and still uses the recorded one.
- On the default branch the dialog asks for a branch name (rule: `git-ref`);
  only the pushed branch gets that name.
- **Tests:** a folder, a worktree, a folder with two repositories; hooks,
  `core.sshCommand`, `credential.helper`, `url.*.insteadOf` and `pushurl` in
  the folder's config have no effect; the default branch; no remote.

## Task 3: the panel

**Files:** `nsb-ws-drawer.ts`, `nsb-branch-changes.ts`, `nsb-pr-dialog.ts`,
`desktop/src/ipc/`; split button in `ui/` only if the kit has none.

- Groups as in 3o and 3p, folding remembered per repository; the row opens the
  Changes screen for that repository; the split button and its menu; Open PR.
- Off with a reason in the tooltip: no remote, not GitHub, no commits or
  changes. With one repository nothing else moves in the panel.
- **Tests:** Vitest per state; Playwright for the menu, two repositories, the
  narrow width (260 px, nothing overlaps) and keyboard; parity pairs.

## Task 3b: a file in a drawer (sketch 3q)

**Files:** new `desktop/src/components/nsb-file-view.ts`, `nsb-workspace.ts`,
`nsb-ws-drawer.ts`, `nsb-branch-changes.ts`, `commands/workspace.rs`.

- A click on a changed file, in the panel's list and on the Changes screen,
  opens it beside the panel, over the terminal, which keeps its size. The
  preview under the row goes away, and its code with it.
- `pane_file_view(id, group, path, whole) -> FileView`: lines with old and new
  numbers, or a picture (PNG, JPEG, GIF, WebP; 10 MB), or why there is nothing
  to show. 5 MB and 20,000 lines at most, else changes only.
- Only a path that is in the list, read by handle, never through a link. The
  text is drawn as text; a picture never as markup.
- It follows the file live and keeps its place; 20,000 lines scroll smoothly.
- Width and *Whole file* / *Changes only* are remembered. Esc, Close and a
  second click close it, and the focus goes back to the row.
- **Tests:** Vitest per kind of answer; Playwright for the next file, Esc, the
  drag, a narrow window, keyboard, and the terminal's size staying the same.

## Task 4: a sandbox with no project

**Files:** new `desktop/src-tauri/src/guest_files.rs`, `commands/workspace.rs`,
`nsb-ws-drawer.ts`.

- `guest_files::list`: files new or changed in the workload user's home since
  the sandbox was created, asked from the running guest as that user. Without
  hidden names, `SKIP_DIRS` and links. At most 5,000 files, 20,000 names seen
  and 10 s; past that the list says it is partial. Works on every agent image.
- Read when the panel is shown, on Refresh, and at most every 5 s while the
  agent writes output. Not while paused or stopped ("Start the sandbox to see
  its files.").
- Preview: the first 1 MiB, as `FolderChanges` does.
- **Tests:** odd names (new lines, not UTF-8, `..`), an answer that is too
  long, a guest that never answers, two folders and loose files.

## Task 4b: a folder without Git keeps its earlier files

- When the baseline is recorded, text files are copied into the app's folder:
  1 MiB per file, 200 MB and 20,000 files in all, without `SKIP_DIRS`, 0600.
- Changed files then have both counts and a real diff, deleted ones their old
  lines. A file not kept says "No earlier copy to compare with."

## Task 5: Save to a folder

**Files:** new `desktop/src-tauri/src/save_out.rs`, `commands/`.

- `pane_save_files(id, group, dest) -> SaveResult { saved, skipped, dest }`,
  read through `FsRead`, written through `beneath::Dir`. Regular files only,
  the executable bit kept, never through a link. Names the host can't hold, or
  two names that are one there, are skipped and named. Generated folders are
  left out, and `.git` too, which the result says.
- Written into a folder beside the destination first, then moved in place, so
  a stop halfway leaves nothing half done. A destination with files answers
  `Conflict` with what differs; *Replace the files that differ* or *Choose
  another*. Limits: 2 GB, 50,000 files, enough free disk; progress and Cancel.
- The last destination per group is remembered with the sandbox: *Save again*.
- **Tests:** existing folder, a link planted at the destination, a file that
  changes or grows while it is read, disk full, cancel, Windows names.

## Task 6: Remove asks first

**Files:** `nsb-sandboxes.ts`, `nsb-sandbox-drawer.ts`, `remove.rs`, `bulk.ts`.

- As 3n: *Save and remove* removes only after every file is saved. If the guest
  can't be asked within 5 s, the general sentence is shown and nothing waits.
  Removing several at once names the sandboxes with unsaved files.
- **Tests:** a failed save removes nothing; saved and unchanged asks nothing
  extra; changed after saving asks again.

## Task 7: on a real sandbox, and the docs

- `e2e_vm`: no project (write, list, save, compare, remove); two repositories
  (a pull request branch pushed to a local bare remote); a folder worktree.
- `docs/desktop.md`, `AGENTS.md` (sources of truth), parity pairs, and
  `docs/web-docs-pending/desktop/`.

## Review focus

1. A Folder pane's `.git` reaching the user's credentials or running a program.
2. A file the user edits in the folder while a pull request is made.
3. A repository of the project that the agent deleted, moved or replaced.
4. Saving over an older copy that the user has edited since.
5. A home folder with a hundred thousand files, or a guest that lies.
