# Outputs, Changes and the editor drawer — Implementation Plan

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0. The checkboxes below were not ticked as the work went.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** The sandbox panel shows a short Outputs list and one compact Changes row per Git repository, and a file opens in a right-hand CodeMirror editor drawer (Save; in a cloned repository also undo a block and Commit).

**Architecture:** The Rust core keeps deciding the groups (`repos.rs`, `guest_files.rs`); the panel splits them into Outputs (groups of kind `Files` / `Guest`) and Changes (kinds `Repo` / `Worktree`). Two new IPC commands open and save a file with a sha256 guard; a third commits ticked files through `CloneGit::commit_paths`. The editor is CodeMirror 6 loaded by a dynamic import, themed from `desktop/src/styles/tokens.css`.

**Tech Stack:** Tauri 2, Rust (ts-rs bindings), Lit 3, CodeMirror 6 (`@codemirror/{state,view,commands,search,language,merge}` + per-language packages), Vitest + happy-dom, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-23-outputs-changes-editor-design.md`

## Global Constraints

- AGENTS.md applies: sketch first (`desktop/design/sketches/index.html` is binding), build with the kit `ui/` (a missing generic control goes into the kit), notifications only via `notify()` / `notifyError()`, docs in the same change, tests never write the real `$HOME` (`cargo test -p nanosb-desktop` runs with `HOME` = a fresh temp dir).
- Colours and fonts only from tokens: `--bg-surface`, `--bg-elevated`, `--bg-term`, `--text`, `--text-subtle`, `--text-muted`, `--accent`, `--accent-rgb`, `--ok`, `--err`, `--border`, `--border-subtle`, `--border-focus`, `--mono`. Dark and light (`:root[data-theme=light]` values in `tokens.css`).
- CodeMirror lives in `desktop/` only, loaded by `import()` the first time a file opens; the kit stays under its 32 KB gz gate.
- Limits: editable ≤ 1 MiB (1,048,576 bytes) and ≤ 20,000 lines; above that read-only; above 5 MiB the existing "too large" note.
- Outputs shows 5 files, then `Show more (N)` where N is the rest.
- No new protocol or exec-agent verb: a guest write goes over the existing exec channel with the bytes on stdin.
- Every write: temp file in the same folder (`.nsb-save-<random>`), re-check the target's sha256, rename over it; through `crates/platform` `Dir` (never follows a link). A mismatch is `ApiErrorCode::Conflict` with message `"changed since you opened it"`.
- Commit only for `Of::Clone` repositories; refused for `Of::Folder` with `"Commits in your own repository are made by the agent."`.
- Git on a clone only through `CloneGit`; never plain `git` on a clone or the user's repository outside `nanosb_host::gitcmd`.
- Wording neutral; no item explains how anything could be misused.

## Review Focus

1. **The agent writes the file while the user edits it.** Expected: no silent overwrite; clean buffer reloads, dirty buffer shows "Changed by the agent" with Reload / Keep mine; Save after Keep mine asks Overwrite. Test in Task 4 (Vitest) and Task 6 (`e2e_vm`).
2. **A file path that is a link, or a folder replaced by a link between open and save.** Expected: save refused, nothing written outside the project. Test in Task 3.
3. **Non-UTF-8 or binary file, Git LFS pointer, file over 1 MiB.** Expected: read-only with the reason, no Save. Test in Task 3 (`OpenedFile.editable` / `why`) and Task 4.
4. **Commit while the clone is mid-merge/rebase, or the agent committed meanwhile.** Expected: Commit off with the reason / a failed commit says so and the list reloads. Test in Task 5.
5. **A sandbox with no project that is stopped or paused.** Expected: its outputs open read-only with "Start the sandbox to edit its files."; host-side files stay editable when stopped. Test in Task 3.

---

### Task 1: Sketch the panel and the editor drawer

**Files:**
- Modify: `desktop/design/sketches/index.html` (new sections `3r` panel Outputs + Changes, `3s` editor drawer on an output, `3t` editor drawer on a repository file with the commit bar, `3u` the conflict dialog; dark and light)
- Modify: `desktop/design/parity/README.md` (list the new pairs as remaining until Task 6 captures them)

- [ ] **Step 1:** Add `3r`: panel with `Outputs` (5 rows: file-type icon, name, muted folder when names collide; `Show more (12)`) and `Changes` (two rows: fork icon, name with ellipsis, `+210,402` in `--ok`, `−6,466` in `--err`, the existing Create PR split button). Reuse the sketch's existing `.side` classes.
- [ ] **Step 2:** Add `3s`: right drawer, header `report.md` + `Save` + ✕, mono text with line numbers, cursor and selection in `--accent`.
- [ ] **Step 3:** Add `3t`: header `src/app.ts · nanosandbox`, `Changes | Whole file` segmented, Save; unified diff with removed line tinted `rgba(--err,.12)`, added `rgba(--ok,.12)`, a `↶ Undo` chip on a block; commit bar: file checklist (2 files, this one ticked), message field, `Commit`, `Create PR ▾`.
- [ ] **Step 4:** Add `3u`: dialog "report.md changed since you opened it" with Reload / Overwrite; and the in-drawer banner "Changed by the agent" Reload / Keep mine.
- [ ] **Step 5:** Open the sketch in the browser pane, screenshot 3r–3u dark and light, send them to the user (controller does this), and keep going.
- [ ] **Step 6:** Commit: `docs(desktop): sketch Outputs, Changes and the editor drawer`.

### Task 2: Outputs and Changes in the panel

**Files:**
- Modify: `desktop/src-tauri/src/branch_changes.rs` (`ChangedFile` gains `changed_ms: Option<u64>`, `#[ts(type = "number | null")]`)
- Modify: `desktop/src-tauri/src/folder_changes.rs` (fill `changed_ms` from the file's mtime in `changed_files`), `desktop/src-tauri/src/guest_files.rs` (fill it from the listing's mtime when the script reports one; else `None`)
- Modify: `desktop/src/changed-files.ts` (new pure helper), `desktop/src/components/nsb-ws-drawer.ts` (render)
- Test: `desktop/src-tauri/src/folder_changes_tests.rs` (or the module's existing tests), `desktop/tests/changed-files.test.ts`, `desktop/tests/nsb-ws-drawer.test.ts`, `desktop/e2e/support/ipc-stub.ts`, `desktop/e2e/changed-files.spec.ts` (existing spec, updated)

**Interfaces:**
- Produces: `export interface OutputFile { repo: string; path: string; status: string; changed_ms: number | null }` and `export function panelSections(groups: RepoChanges[]): { outputs: OutputFile[]; changes: RepoChanges[] }` in `desktop/src/changed-files.ts`.
- Produces: `export const OUTPUTS_SHOWN = 5`.

- [ ] **Step 1: Failing tests** in `desktop/tests/changed-files.test.ts`:

```ts
it("puts files of Files/Guest groups in outputs and repositories in changes", () => {
  const s = panelSections([repo("nanosandbox"), files(".", [f("a.md", "A", 2), f("b.md", "M", 9), f("gone", "D", 5)])]);
  expect(s.changes.map((g) => g.name)).toEqual(["nanosandbox"]);
  expect(s.outputs.map((o) => o.path)).toEqual(["b.md", "a.md"]); // newest first, deleted left out
});
it("keeps the backend order when no time is known", () => {
  const s = panelSections([files("", [f("x", "A", null), f("y", "A", null)])]);
  expect(s.outputs.map((o) => o.path)).toEqual(["x", "y"]);
});
```
  (`repo`, `files`, `f` are local builders of `RepoChanges` / `ChangedFile`.)
- [ ] **Step 2:** Run `npm --prefix desktop test -- changed-files` → FAIL (`panelSections` not defined).
- [ ] **Step 3:** Implement `panelSections`: kinds `Repo`/`Worktree` → `changes` (order kept); kinds `Files`/`Guest` → each non-`D` file → `outputs`, stable-sorted by `changed_ms` descending, `null` after known times in original order.
- [ ] **Step 4:** Rust: add `changed_ms`; failing test in folder changes' tests that a written file's `changed_ms` is within 5 s of now; implement; `cargo test -p nanosb-desktop folder_changes` → PASS. Regenerate bindings (`cargo test -p nanosb-desktop` exports them).
- [ ] **Step 5:** Render in `nsb-ws-drawer.ts`: replace `renderFiles` group rendering with two sections. `Outputs` heading (+ Save to a folder for a Guest group, as today) then `OUTPUTS_SHOWN` rows (icon by extension, name, folder when two names collide) and a `Show more (N)` text button that shows all; a row click opens the editor drawer (`fileView` target with the row's `repo` and `path`). `Changes` heading then one row per group: the existing `bmain` button (fork icon, name, `On <branch>` tag, totals) opening `this.screen = { repo }`, `renderShare(r)`, `rowNote(r)` under it; no inline file list. An empty section is not rendered; neither → `No changes yet.`
- [ ] **Step 6:** Vitest in `nsb-ws-drawer.test.ts`: 7 outputs show 5 rows + `Show more (2)`; clicking it shows 7; a repository row has no file list and clicking it sets the Changes screen; a folder without Git shows only Outputs; a no-project sandbox shows Outputs with Save to a folder. Run → PASS.
- [ ] **Step 7:** Update the IPC stub and `e2e/changed-files.spec.ts` (or the spec that covers the panel's changed files) to the new sections; `npm --prefix desktop run test:e2e -- changed-files` → PASS.
- [ ] **Step 8:** Commit: `feat(desktop): the panel shows Outputs and one Changes row per repository`.

### Task 3: Open and save a file (Rust)

**Files:**
- Create: `desktop/src-tauri/src/edit_file.rs` (+ `edit_file_tests.rs`)
- Modify: `desktop/src-tauri/src/commands/branch.rs` (two commands), `desktop/src-tauri/src/lib.rs` (register), `desktop/src-tauri/src/guest_files.rs` (guest read whole / write)
- Test: `desktop/src-tauri/src/edit_file_tests.rs`

**Interfaces:**
- Produces (ts-rs exported):

```rust
pub struct OpenedFile {
    pub path: String,
    /// The text, when it is UTF-8 and within the view's 5 MiB limit.
    pub text: Option<String>,
    /// sha256 hex of the bytes read; Save sends it back.
    pub sha256: String,
    pub editable: bool,
    /// Why it is read-only (binary, Git LFS, too large to edit, sandbox not running, earlier branch).
    pub why: Option<String>,
    /// What it is compared with in Changes mode: the base's text, `None` when new or none.
    pub base: Option<String>,
    /// File-type key for the editor's colours, from the extension: "ts", "rs", "md", … or "".
    pub language: String,
}
pub struct SavedFile { pub sha256: String }
```
- Produces commands: `pane_file_open(id: u32, repo: String, path: String, reference: Option<String>) -> Result<OpenedFile, ApiError>` and `pane_file_save(id: u32, repo: String, path: String, text: String, sha256: String, force: bool) -> Result<SavedFile, ApiError>`.
- Produces in `edit_file.rs`: `pub const MAX_EDIT: u64 = 1_048_576; pub const MAX_EDIT_LINES: usize = 20_000;` and `pub fn write_guarded(root: &Path, rel: &str, bytes: &[u8], expect: Option<&str>) -> Result<String, ApiError>` (returns the new sha256; `expect = None` means force).

- [ ] **Step 1: Failing tests** in `edit_file_tests.rs` (temp dirs only):
  - `a_saved_file_has_the_new_text_and_hash`: write `a.txt` "one", `write_guarded(root,"a.txt","two",Some(sha("one")))` → returns `sha("two")`, file reads "two", no `.nsb-save-*` left.
  - `a_file_changed_since_open_is_refused`: expect `sha("old")` while the file holds "new" → `Err` with `code == Conflict` and message `"changed since you opened it"`, file still "new".
  - `force_overwrites`: `expect = None` → written.
  - `a_link_is_never_followed`: `a.txt` a symlink to a file outside root → `Err`, outside file unchanged; same with a parent folder that is a link.
  - `opened_states`: binary bytes → `editable=false`, `why` "binary"; 1 MiB + 1 bytes of text → `editable=false`, `why` contains "too large to edit"; 20,001 lines → same; a Git LFS pointer → `editable=false`.
  - `language_from_extension`: `"x.ts"→"ts"`, `"Makefile"→""`.
- [ ] **Step 2:** `cargo test -p nanosb-desktop edit_file` → FAIL (module missing).
- [ ] **Step 3:** Implement `edit_file.rs`: `write_guarded` opens the parent with `Dir::open` walking `rel` beneath `root`, `create(".nsb-save-<16 hex>")`, re-hashes the target (missing target + `expect` of a missing file = `""` hash) and `rename`s; on mismatch removes the temp file and returns the Conflict. `opened(bytes, size, base, language, why_off)` builds `OpenedFile` with the limits above.
- [ ] **Step 4:** Commands: resolve like `pane_file_view` (`work_of`, `repos::group`). Clone repository: root = `t.place.tree`, base text = the file at the clone's base commit read through `CloneGit` (`None` when added); Folder repository: root = the folder, base = HEAD's version via `UserRepo` (read only); `Files` group: root = folder, base = the folder baseline's earlier copy (`folder-baseline/<sandbox>.files/`); `reference` given → read-only `why` "an earlier branch". No-project sandbox: `refuse_paused` → read-only `why` "Start the sandbox to edit its files." when not running; read via a new `guest_files::read_whole(client, sandbox, path, max)` (exact size, as Save to a folder does) and write via `guest_files::write(client, sandbox, path, bytes, expect)` — bytes on exec stdin to `sh -c` that writes `<dir>/.nsb-save-<rand>`, compares `sha256sum` of the target with `expect`, prints `changed` and exits 3 on mismatch, else `mv`; exit 3 → the Conflict.
- [ ] **Step 5:** Tests for the commands' pure parts (group → root/base choice) with the existing `Case` helpers in `repos_tests.rs`; a guest script test runs the generated script with `sh` in a temp dir (mismatch → exit 3, match → replaced). `cargo test -p nanosb-desktop` → PASS; `cargo clippy -p nanosb-desktop --all-targets --no-deps -- -D warnings` → clean.
- [ ] **Step 6:** Commit: `feat(desktop): open and save a sandbox's file with a check that it did not change`.

### Task 4: The editor drawer

**Files:**
- Modify: `desktop/package.json` + lockfile (add `@codemirror/state`, `@codemirror/view`, `@codemirror/commands`, `@codemirror/search`, `@codemirror/language`, `@codemirror/merge`, `@lezer/highlight`, and language packages `@codemirror/lang-{javascript,rust,python,markdown,json,css,html,yaml,go,java,cpp,sql}`; each loaded by its own `import()`)
- Create: `desktop/src/editor/theme.ts` (theme + highlight style from CSS variables), `desktop/src/editor/load.ts` (dynamic import, language map), `desktop/src/components/nsb-editor-view.ts`
- Create: `desktop/src/ipc/edit.ts` (wrappers for the two commands)
- Modify: `desktop/src/components/nsb-workspace.ts` (mount `nsb-editor-view` where `nsb-file-view` is mounted today; keep width key and splitter), `desktop/src/components/nsb-file-view.ts` (kept only if still used by the Changes screen; otherwise removed with its tests)
- Test: `desktop/tests/nsb-editor-view.test.ts`, `desktop/e2e/editor.spec.ts`, `desktop/e2e/support/ipc-stub.ts`

**Interfaces:**
- Consumes: `OpenedFile`, `SavedFile`, `pane_file_open`, `pane_file_save` (Task 3); `FileTarget` from `nsb-file-view.ts`.
- Produces: `<nsb-editor-view .target=${FileTarget} .width=${number}>` firing `nsb-editor-close`; `export function editorTheme(): Extension` and `export async function languageFor(key: string): Promise<Extension | null>`.

- [ ] **Step 1: Failing Vitest** (`nsb-editor-view.test.ts`, CodeMirror mocked behind `load.ts`):
  - opens a target → calls `pane_file_open` and shows the path in the header;
  - `editable=false` → no Save, the `why` text shown;
  - Save sends the opened `sha256`; on success the new hash is kept and `notify()` "Saved report.md";
  - a Conflict reply opens the dialog "report.md changed since you opened it" with Reload / Overwrite; Overwrite calls save with `force: true`;
  - a `onPaneFiles` event for the open path: clean buffer → reopened; dirty → banner "Changed by the agent" with Reload / Keep mine;
  - closing with unsaved edits asks Save / Discard / Cancel; Esc closes when clean.
- [ ] **Step 2:** `npm --prefix desktop test -- nsb-editor-view` → FAIL.
- [ ] **Step 3:** `theme.ts`: `EditorView.theme({...}, { dark })` using `var(--bg-term)` background, `var(--term-fg)` text, gutters `var(--bg-surface)` / `var(--text-muted)`, active line `rgba(var(--accent-rgb), .06)`, selection `rgba(var(--accent-rgb), .25)`, cursor `var(--accent)`, search match `rgba(var(--accent-rgb), .35)`, font `var(--mono)` at the terminal's font size; merge view added/removed `color-mix(in srgb, var(--ok) 14%, transparent)` / `var(--err)`; `HighlightStyle.define` with tags mapped to `--accent-2` (keywords), `--ok` (strings), `--warn` (numbers), `--text-muted` (comments), `--accent` (functions). Theme switches by re-reading on the app's `nsb-theme-changed` (or the event `theme.ts` emits).
- [ ] **Step 4:** `load.ts`: one `import()` of the core packages; `languageFor` maps keys to their package's `import()`; unknown → `null`.
- [ ] **Step 5:** `nsb-editor-view.ts`: header (path · repo name, `Changes | Whole file` kit `nsb-segmented` when `base` is non-null, Save `nsb-button`, ✕ `nsb-icon-button`), body hosts the `EditorView` (Changes mode = `unifiedMergeView({ original: base })`), ⌘S / Ctrl+S saves, dialogs via kit `nsb-dialog`, results via `notify()` / `notifyError()`.
- [ ] **Step 6:** Mount in `nsb-workspace.ts` for panel file clicks and for the Changes screen's file clicks; earlier-branch targets (`reference` set) open read-only.
- [ ] **Step 7:** Playwright `editor.spec.ts` (stub IPC): click an output → editor shows text → type → ⌘S → stub receives the hash → toast; conflict path → dialog. Run both `chromium` and `webkit` projects → PASS.
- [ ] **Step 8:** `npm --prefix desktop run build` and record the new chunk's gz size in the task report (expect ≈ 109 KB gz, separate from `nsb-shell`).
- [ ] **Step 9:** Commit: `feat(desktop): the editor drawer opens and saves a sandbox's file`.

### Task 5: Undo a block and Commit

**Files:**
- Create: `desktop/src-tauri/src/commit.rs` (+ tests in `commit_tests.rs`)
- Modify: `desktop/src-tauri/src/commands/branch.rs` (command), `desktop/src-tauri/src/lib.rs`, `desktop/src/ipc/edit.ts`, `desktop/src/components/nsb-editor-view.ts` (commit bar), kit if a generic checklist row is missing (`ui/src/`)
- Test: `desktop/src-tauri/src/commit_tests.rs`, `desktop/tests/nsb-editor-view.test.ts`, `desktop/e2e/editor.spec.ts`

**Interfaces:**
- Produces: `pane_commit(id: u32, repo: String, paths: Vec<String>, message: String) -> Result<Committed, ApiError>` with `pub struct Committed { pub commit: String }` (ts-rs).

- [ ] **Step 1: Failing Rust tests** (temp clone through the existing `Case` helpers):
  - `commits_only_the_ticked_files`: change `a` and `b`, commit `["a"]` → HEAD has `a`'s new content, `b` still uncommitted.
  - `an_empty_message_or_no_file_is_refused` → `InvalidInput`.
  - `a_clone_in_the_middle_of_a_merge_is_refused` → message from `CloneGit::in_the_middle_of`.
  - `the_users_own_repository_is_refused` (`Of::Folder`) → `"Commits in your own repository are made by the agent."`.
  - `a_path_outside_the_repository_is_refused` (`../x`, absolute) → `InvalidInput`.
- [ ] **Step 2:** `cargo test -p nanosb-desktop commit` → FAIL.
- [ ] **Step 3:** Implement with `CloneGit::open_to_save(place.tree, source)` and `commit_paths(paths_as_bytes, message, name, email)`, name/email as the app's sync commit uses in `crates/host/src/clone_ops.rs`; `None` (nothing to commit) → `InvalidInput` "Nothing to commit in the ticked files."; then trigger the pane's look (`sandbox::looks::no_wait`) so the row updates.
- [ ] **Step 4:** Frontend: in Changes mode each merge block shows the merge view's reject control labelled `↶ Undo` (it edits the buffer; Save writes it). Commit bar under the editor for `Repo` targets of a clone: the repository's changed files (from `pane_repos` / `pane_branch_changes`) as a checklist with this file ticked, message `nsb-input`, `Commit` off with reason (nothing ticked, empty message, unsaved edits in this file: "Save first"), then the row's Create PR split button. Success → `notify("Committed 2 files to <branch>")`, list reloads.
- [ ] **Step 5:** Vitest + Playwright for: undo a block then Save sends the text without it; Commit sends the ticked paths and message; a refused commit shows `notifyError` and reloads the list; Folder repository shows no commit bar.
- [ ] **Step 6:** `cargo test -p nanosb-desktop`, clippy, `npm --prefix desktop test`, e2e → PASS.
- [ ] **Step 7:** Commit: `feat(desktop): undo a block and commit chosen files from the editor`.

### Task 6: Docs, parity and the live check

**Files:**
- Modify: `docs/desktop.md` (Sandbox panel: Outputs and Changes; The editor drawer: limits, Save check, Undo, Commit, read-only cases), `AGENTS.md` (sources-of-truth: Desktop Workspace row gains `edit_file.rs`, `commit.rs`, `nsb-editor-view.ts`, `desktop/src/editor/`; the IPC contract row's file list gains `edit_file`, `commit`), `docs/web-docs-pending/desktop/` (panel and editor page), `desktop/design/parity/` (capture 3r–3u pairs, update its README list), epic issue text unchanged.
- Modify: `desktop/src-tauri/tests/e2e_vm.rs` (new case)

- [ ] **Step 1:** Live case `an_edit_the_agent_raced_is_not_lost` in `e2e_vm.rs` (`#[ignore]`, real runtime): create a folder sandbox, open `notes.md`, have the guest append a line via exec, save with the opened hash → Conflict; force → file holds the user's text; then a no-project sandbox: open a guest file, save → guest file changed.
- [ ] **Step 2:** Run it per AGENTS.md (`NANOSB_BINARY_PATH=… cargo test -p nanosb-desktop --test e2e_vm -- --ignored --nocapture an_edit`) on macOS → PASS.
- [ ] **Step 3:** Write the docs; self-audit `grep -rn "file view\|nsb-file-view\|Changed files" --include='*.md' . | grep -v runtime/deps` and fix stale text.
- [ ] **Step 4:** Full checks: `cargo test -p nanosb-desktop`, clippy, `npm --prefix desktop test`, `npm --prefix desktop run build`, `npm --prefix ui test && npm --prefix ui run build` (size gate), `npm --prefix desktop run test:e2e`, `scripts/check-no-ffi.sh sandbox nanosb-host nanosb-commands nanosb-desktop nanosb-mcp-broker` → all PASS.
- [ ] **Step 5:** Commit: `docs(desktop): Outputs, Changes and the editor drawer`.
