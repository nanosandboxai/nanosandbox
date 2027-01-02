<!-- target: content/docs/desktop/usage.md -->
# Using the app

## Runtime status

The status bar starts with the runtime's state — a dot and *Starting*,
*Running*, *Restarting* or *Needs attention* — then the runtime and protocol
version, running/starting counts and the host's RAM. Click the state to open
**Settings → Runtime & storage**: it shows the state, version, where the
runtime came from and when it last restarted, with **Restart runtime** (asks
first while sandboxes are running — they keep running and your terminals
reconnect — or while other tools such as the CLI are connected; on Linux,
where the app cannot tell, it always asks), **Repair installation** (asks first) and **Open helper log**. On launch the app reuses a runtime
helper that is already running (started by the TUI, an SDK or an earlier app
run); if none is running, it starts one in the background ("Starting the
runtime…"). An older helper is replaced by the app's runtime when no sandbox
is running; otherwise the app keeps it and offers *Restart runtime*. If the
helper stops, the app restarts it ("Restarting the runtime…", then a
"Runtime restarted" notification) and your terminals reconnect; sandboxes
keep running. A helper with an incompatible protocol version is reported,
never replaced. Views whose protocol capability the runtime lacks show a
notice instead of failing.

## Workspace

Each pane is one sandbox's terminal — or, for a *headless* agent (a headless
New sandbox, or a sandbox started by Import sandbox.yml), its output: the
sandbox's logs, read-only and followed live while the pane is shown. A pane
header shows the agent, name, sandbox id, branch and a status dot.

**Tabs or grid.** By default the Workspace shows panes as **tabs**, like the
TUI: a tab strip with one tab per visible pane (status dot, name, short id)
and the active pane full size below it. Click a tab, press ⌘1–9 or Ctrl+Tab /
Ctrl+Shift+Tab to switch; the x on a tab hides its pane. When two tabs share a
name, each shows its pane number. Switch to **Grid** in the bar above the
panes to tile every pane automatically (1, 2, 2×2, 3×2…), exactly like the
TUI grid; the Zoom icon on a pane's header (or ⌘⏎) shows that pane alone in
either layout. **Show hidden** beside them brings a hidden pane back, and the
icon at the right of the bar shows or hides the sandbox panel. The choice
is remembered. Panes in other tabs keep running and their output keeps
arriving — switching never restarts a terminal.

Press `/` (anywhere outside a terminal or a text field) to open the command
palette pre-filled with `/`; inside a terminal, `/` is typed into the shell —
use ⌘K (Ctrl+Shift+P on Linux) or click the search field in the toolbar
instead. The palette runs every TUI slash command (`/add`, `/kill`, `/focus`,
`/zoom`, `/diff`, `/sync`, `/apply`, `/logs`, `/projects`, `/destroy`, …)
except `/exec` (type it in the pane's terminal) and `/quit` (close the
window). Results appear under the panes as text, a table or key/value
details. To talk to an agent, type straight into its terminal.

- **Git workflow.** `/sync on|off` turns auto-sync on or off for the focused
  pane: new agent commits are fetched into your project as `refs/nanosb/<id>`
  (never your branch). `/sync now` fetches immediately (in a multi-repo
  project, every sub-repo, with a line per repo), `/sync --dry-run` says
  what it would fetch. `/apply` fast-forwards your current branch to the
  agent's commits; `/apply --force` (asks first) merges them.
- **`/discard`** asks first, showing the clone and the base commit, then
  resets the clone to that base — the agent's commits and changes are lost.
- **`/logs [n]`** opens the Sandboxes view on the focused pane's sandbox with
  its Logs tab, starting from the last *n* lines.
- **`/mounts`, `/disk`, `/agent list`, `/agent show <name>`,
  `/skills show <name>`** show what the TUI shows, as tables and details.
- **`/gc`** removes only stopped sandboxes the app created (including ones
  whose panes you killed or closed). It asks first, listing every sandbox and
  directory it will remove, checks each again just before removing it, and
  reports a result per sandbox. `/gc --dry-run` lists the same without
  removing anything. Stopped sandboxes the app did not create are never
  touched (nor one that only reuses the name of a sandbox the app created,
  or that an import merely started); both say how many were left alone — use
  `nanosb gc` for those, or `nanosb rm <name>` for a dir gc keeps as maybe
  live.
- **`/projects`** lists your projects (the TUI's list and the app's recent
  ones); `/projects forget <path>` removes one; `/project <n|path>` selects a
  project in the toolbar.
- **`/destroy`** asks first, listing every agent the app created, then kills
  each one and tears down its project clone (work is fetched back first).
  Sandboxes you only opened a terminal in are left alone, and the app stays
  open.

**Killing** a pane (`/kill` or ⌘⇧K) stops its sandbox and tears down its
project clone: the agent's work is committed and fetched back into your
project as `refs/nanosb/<id>`, then the clone is removed. If the agent left
the clone on another branch or a detached HEAD with new commits, those are
saved too, as `refs/nanosb/<id>-moved-<n>`, and the kill message says so (a
recreate, a remove and the launch clean-up show it as a notification). So is
the work of a branch the agent renamed or deleted, and other branches and
stashes with commits of their own. If the work can't be saved (the project was
moved, the disk is full) the pane and its clone stay, and the app asks whether
to **Close pane**, which shows where the clone is; **Delete**
asks the same. Such a clone stays until you run
`nanosb cleanup --clone <path>` in the project folder, which saves it first
(with `--no-limits` also if it is very large). Files in Git LFS are saved with
their content; merge such work before you run `git lfs prune`.
**Closing** the app does neither — sandboxes keep running and their panes come
back on the next launch.

### Window controls

The app draws its own title bar (on macOS inside the normal rounded window).
On macOS the window keeps the system's own traffic lights at its left end,
so close, minimise, zoom, Fill, tiling and full screen work as in any Mac
app. On Linux the app draws three dots there instead (close, minimise,
zoom); ⌥-click (or hold) the green dot for full screen.
Drag empty space in the bar to move the window; double-click it to fill the
screen (or whatever macOS is set to do on a title-bar double-click), and
again to go back to the earlier size.
Closing the window quits the app — your sandboxes keep running.

### Keyboard shortcuts

| macOS | Linux | Action |
|---|---|---|
| ⌘N | Ctrl+Shift+N | New sandbox |
| ⌘K | Ctrl+Shift+P | Command palette |
| ⌘1 – ⌘9 | Ctrl+Shift+1 – Ctrl+Shift+9 | Select tab 1–9 (focus pane 1–9) |
| ⌘⇧] or Ctrl+Tab | Ctrl+Tab or Ctrl+Shift+PageDown | Next tab |
| ⌘⇧[ or Ctrl+Shift+Tab | Ctrl+Shift+Tab or Ctrl+Shift+PageUp | Previous tab |
| ⌘⏎ | Ctrl+Shift+Enter | Zoom / unzoom the focused pane |
| ⌘W | Ctrl+Shift+W | Hide the focused pane (like `/close`) |
| ⌘⇧K | Ctrl+Shift+K | Kill the focused pane's sandbox |
| ⌘O | Ctrl+Shift+O | Open a project folder |
| ⌘M | Ctrl+Shift+M | Minimise the window |
| ⌃⌘F | Ctrl+Shift+F | Full screen on / off |
| `/` | `/` | Command palette with `/` (outside a terminal or text field) |

On Linux, plain Ctrl keys (Ctrl+W, Ctrl+K, Ctrl+N, …) always go to the
terminal pane, and plain Tab always does on both platforms.

These are the defaults. **Settings → Keyboard shortcuts** lists them for your
platform and lets you change them: click a shortcut and press the keys you
want (Esc cancels, Backspace leaves it unbound); *Select tab 1–9* takes the
modifiers only. A changed shortcut gets a *Reset* button, and *Reset all*
puts every one back. If the keys are already used by another action the app
says so and offers *Use here* (the other action loses them). Changes apply
right away and are saved in `~/.nanosandbox/desktop/settings.json` under
`shortcuts`. A few keys can't be changed and show a lock: ⌘Q / Ctrl+Q, ⌘M
and ⌃⌘F on macOS (they belong to the macOS menu) and `/`. A shortcut needs ⌘
or Ctrl (F1–F12 work alone), and Ctrl+C, Ctrl+D, Ctrl+Z, Ctrl+L, Ctrl+R and
plain Tab stay with the terminal. On Linux every Ctrl+letter without Shift or
Alt does too (the shell's Ctrl+W, Ctrl+A, Ctrl+E, Ctrl+U, Ctrl+K …). On macOS the keys of the app menu (⌘H,
⌥⌘H, ⌘Z, ⇧⌘Z, ⌘X, ⌘C, ⌘V, ⌘A and the ones above) can't be used either. A
custom shortcut replaces all of an action's default keys; *Reset* brings them
back (and asks first if another action has taken one). Letter shortcuts follow
your keyboard layout (⌘W is the key that types "w" on AZERTY or Dvorak too);
digits and punctuation keep their position, so ⌘1–9 and ⌘⇧] work on any layout.

### Project switcher

The toolbar's centred command group starts with the selected project:
folder icon, name and `⎇ <branch>`. Its menu has a filter field, *All projects* (with how many
sandboxes there are), your recent projects (each with its branch and
sandbox count) and *Open folder* (⌘O, Ctrl+Shift+O on Linux). Use the
arrow keys and Enter, or Esc to close it. With a project selected, the
Workspace shows only that project's panes (the others keep running) and
New sandbox starts in it. The choice is remembered.

### Projects

A project keeps the sandboxes of one piece of work together. It has a name and, if you want, a list of folders on this
computer and a list of Git repositories. Only the name is needed: the lists are what the launch form offers you, and
you choose from them for each sandbox.

- **New project** is on the Projects page, the plus next to Projects in the menu, and in the launch form.
- Click a project on the page to see its folders, repositories and sandboxes, to **edit** or **delete** it, or to
  launch an agent in it. Changes apply to new sandboxes only.
- Deleting a project never touches your folders or repositories. Delete its sandboxes first.
- **Uncategorized** is the sandboxes without a project.

To add a Git repository, paste its https or ssh address, or choose from the list: your repositories on GitHub (when
GitHub's `gh` is signed in on this computer) and the ones on this computer. A chip next to the name says **Public**, **Private** or
**On this Mac**. The app uses the Git sign-in you already have: if `git clone` works in a terminal, it works here. The first
sandbox with a repository copies it to this computer, and each later one starts from its newest state.

### Toolbar

The project, the search field (opens the command palette, ⌘K) and
the coral **+** button (New sandbox, ⌘N) are joined into one group in the middle of the toolbar;
the bell sits at the right. The bell lists this session's notifications as
cards — everything the app told you, and background notices such as leftover
clones cleaned up at launch — with a dot while there are unread ones. Each
card names the sandbox it is about and offers its next step (a sign-in link
has **Open in browser** and **Copy link**); the ones that need you come
first. Hover a card and click × to dismiss it, or **Clear all**.
Notifications pop up at the bottom right, above the status bar, at most
three at a time ("+N more" opens the bell): confirmations fade after 4
seconds, errors and warnings stay until you dismiss them. Errors say in
plain words what went wrong and, when there is an obvious next step, offer
it (a full disk offers **Open storage**). The chevron beside the +
offers *New sandbox* and *Import sandbox.yml*.

### Agent, Shell, Files and Logs

The bar of each panel switches what it shows of its sandbox:

- **Agent** — the agent's terminal (a headless agent's output).
- **Shell** — a command line in the project's folder, beside the agent. It
  stays open while you look at another view; `exit` closes it.
- **Files** — the sandbox's files: open a folder or a file, and upload or
  drop files into the folder that shows.
- **Logs** — the sandbox's log as it grows, also of a stopped one.

A narrow panel shows them as icons; point at one for its name.

### Sandbox panel

The panel next to the panes follows the focused pane (in Tabs, the active
tab):

- **Summary** — the sandbox's status and name; its project, branch and
  model; CPU and RAM meters (when the runtime reports metrics). The icons
  beside the name pause, restart, stop and delete the sandbox (all but Pause
  ask first); a stopped one has Start and Delete. Point at an icon for its
  name, or for why it is off.
  **More** (the ⋯ button) offers *Kill* (asks first), *Snapshots*, *Open in Sandboxes* and *Copy name*.
- Eight sections, top to bottom. Click a section's title to fold it or open
  it again; the app remembers it. A folded section that holds changes not
  applied shows a dot.
- **Details** — where the sandbox runs (a laptop icon: this computer), and
  what it is made of.
- **Sessions** — the agent's saved conversations in this sandbox, newest
  first, with a + for a new one and *Current* on the one the agent has open (the newest 10, then
  *Show all*). The list follows the agent by itself: a conversation shows a
  moment after your first message, and *Current* moves when you use
  `/clear` or `/resume` in the agent and send a message. Until that first
  message the open conversation is the row *New conversation*, "Saved after
  your first message". The arrow icon at a row's end switches the pane to that
  conversation: the agent restarts on it, and the conversation you leave
  stays saved. The trash icon deletes a conversation after you confirm; it
  can't be restored (for Claude Code, its sub-agent transcripts and
  to-dos stay). You can't delete the conversation the running pane has
  open, nor one the agent wrote to since the pane started it (marked *In
  use*): switch to another one or stop the pane first. The app only knows
  about its own panes: a TUI or CLI attached to the same sandbox is not
  checked. Deleting works for Claude Code,
  Codex and Gemini, which keep one file per conversation; OpenCode, Crush
  and Cursor keep theirs in a database, so their rows have no trash icon.
  A shell or headless pane has no Sessions section.
- **Skills** — the skills of the Skills page this sandbox uses (see
  *Skills in a sandbox* under Skills).
- **MCP servers** — the MCP servers this sandbox uses (see *MCP servers in
  a sandbox*).
- **Outputs** — the files the agent made outside Git: the files of a
  folder without Git, the files beside the repositories of a project, and
  everything a sandbox with no project made. Newest first, five at a
  time (*Show more* lists the rest); the folder is shown only when two
  files share a name. With more than 500, the newest 500 are listed and
  the section says so. Click one to open it in the editor.
- **Changes** — one row for each Git repository or worktree of the project
  (a project that is one repository has one row). Each row shows its name
  and the lines added (green) and removed (red) by everything on its
  branch, commits and uncommitted work together. Click the row for its
  **Changes** screen: each file, *Open in editor*, *Copy path* and *Show
  in Finder*, and **Earlier work**, the branches kept from this project's
  killed sandboxes. At the row's end:
  - **Create PR** — pushes the branch to the repository's `origin` and
    opens a pull request with the GitHub CLI (`gh`), as your `gh` account;
    without `gh` it pushes and opens GitHub's new pull request page. The
    dialog shows what is pushed (the commits and files), whose commit the
    uncommitted files become if you tick *Commit them first*, and the
    server for files in Git LFS. When something changed since the first
    sandbox on a folder (the push address, the LFS server, the default
    branch …) it is shown old beside new, and you tick each before you can
    go on. On the default branch of a folder it asks for a new branch name.
  - Its menu: *Create draft PR*, *Push branch only* (any remote, also
    GitLab and others), *Open on GitHub*, *Copy branch name*; once a
    pull request is open the button is **Open PR #n** and the menu has
    *Push new changes*.
  When a pull request or a push isn't possible (no `origin`, a remote not
  on GitHub), the reason and what to do are under the row.
  On the Changes screen every file shows its lines added and removed, and
  its letter (A, M, D) is named for screen readers. Click a file to open it in the **editor**
  beside the panel, over the terminal: a text editor in the app's colours
  (line numbers, undo, search and replace, colours for common languages).
  A file of a Git repository shows *Changes* (the diff against where the
  branch started, removed lines red, added green) or the *Whole file*.
  A Markdown file (`.md`) opens in **Preview**, drawn as a page to read
  (headings, lists, tables, code); **Edit** (or ⌘E / Ctrl+E) switches to
  the text. HTML inside the file is shown as text, links open in your
  browser, and pictures show their description.
  Edit and **Save** (⌘S / Ctrl+S): if the agent changed the file since you
  opened it, you choose **Reload** (take the agent's version) or
  **Overwrite** (keep yours). When the agent changes the open file, the
  editor shows the new version, or, with edits of yours not saved yet,
  says *Changed by the agent* with **Reload** / **Keep mine**. Closing
  the file with unsaved edits asks Save / Discard / Cancel, and so do
  killing its pane, removing its sandbox, closing the window, ⌘Q,
  Quit from the Dock and logging out. A file of an earlier
  branch, a Git LFS file, a very large file or a file that mixes line
  endings opens read-only and says why; so does the file of a sandbox
  with no project while it is not running or paused, and every file of a
  sandbox while it is being deleted. A file can be edited up to 1 MiB and 20,000 lines; a larger one
  is shown read-only. Pictures (PNG, JPEG, GIF, WebP) are shown as
  pictures. Esc in the
  editor (with nothing unsaved), *Close* or a second click on the file
  closes it; an Esc in the terminal stays the agent's.
  In *Changes*, each block has **Undo**: it puts that block back as it was
  where the branch started, in the editor only; **Save** writes it.
  A file of a repository the app cloned has the **commit bar** under the
  editor: the names of the repository's files with changes not committed
  yet (the open file ticked), a message, **Commit** and the row's *Create PR*. Commit
  commits the ticked files as they are, nothing else, under your own git
  name (`user.name` / `user.email`). It is off, with the reason, while
  nothing is ticked, the message is empty, the open file has unsaved edits
  ("Save first"), or the repository is in the middle of a merge or rebase.
  In a folder the sandbox works in directly the repository is your own:
  you can edit and undo blocks there, but commits stay the agent's.
  Outputs and Changes update by themselves as the agent edits files.
  A sandbox that works directly in its folder (*Folder*, below) and the
  folder is a Git repository or worktree gets the same row, against the
  branch it left. A folder without Git lists under Outputs what changed since the
  sandbox was created (a restart, Stop / Start or Kill keeps the list;
  removing the sandbox clears it): new and changed files (a deleted
  file is not an output; generated folders such as `node_modules` are
  left out). For a sandbox
  the app created, it keeps an earlier copy of each text file before the
  sandbox starts, so a changed file has a real diff and a deleted one its
  old lines; otherwise a changed file is shown as it is now.
  A sandbox **with no project** keeps its files on its own disk: the panel
  asks it what is new in its home folder (hidden files and generated
  folders left out) and lists it under Outputs, with a row for each top
  folder and the line "These files are
  only in this sandbox". **Save** copies a group to a folder on
  your computer (a new folder, or the one it made the last time; a folder
  of that name of yours gets `<name> 2`; nothing there is ever deleted);
  then the button is **Save again**. Removing such a sandbox asks first,
  with **Save and remove**.
- **Details** — the project, agent, size, start time, published ports,
  volumes, image and ID of the sandbox.
- **Changes bar** — when you add or remove skills or MCP servers, one bar
  above the actions says how many changes are not applied and what they are
  ("2 skills, 1 MCP server"), with *Discard* and *Apply* for both.
- **Actions bar** — *Diff* (the whole diff in the output area), *Upload*
  (copies host files into the sandbox at `/home/developer/.uploads`, the same
  folder as the TUI's uploads, created if missing; 100 MB per file, symlinks
  skipped; progress in the panel) and *Env* (the sandbox's variables, see
  below). When the
  panel is narrower than 300 px the bar shows icons only; hover one for its
  name.

**Env** shows every entry of the Secrets and Environment pages with a
checkbox: the ones this sandbox uses are ticked (defaults come ticked; untick
one to leave it out of this sandbox). Ticking an entry unticks any other
entry that sets the same variable. *New secret* / *New variable* add an
entry and tick it; *Load .env file* (the **Env file** row under the lists)
sets the sandbox's env file. A change is
saved at once and applies when the sandbox is recreated: the sheet says so
and offers *Apply and recreate*. *Changed since start* means an entry it uses
was edited after it started. A sandbox started from the TUI, the CLI or a
`sandbox.yml` isn't managed by the app: its Env sheet says "This sandbox
wasn't created in the app. Its variables come from where it was started."

Drag the line between the panes and the panel to make the panel wider or
narrower (260 to 560 px, at most half the window's Workspace); with the line
focused, ← and → move it 16 px and Home / End go to the narrowest / widest.
Double-click the line to go back to 340 px. The width is remembered across
restarts.

## New sandbox

The form, **Launch an agent**, covers everything `/add` does: agent, model (from the provider
catalog), project and branch, size, timeout, permissions, environment
(key names the app resolves — environment, login shell or secret store — or an env file) and a custom
image. Missing provider credentials are reported before anything is created:
an agent that can sign in or set up keys inside the agent (Claude Code, Codex,
Cursor, Goose, OpenCode, Crush, Aider and Oh My OpenAgent, which takes a
provider key in its own UI) starts without one in a terminal pane; a
headless start, and the other agents, need a key. Gemini CLI always needs
one — Google ended its sign-in for personal Google accounts on 2026-06-18 —
`GEMINI_API_KEY` (Gemini API), or `GOOGLE_API_KEY` with `GOOGLE_CLOUD_PROJECT`
or `GOOGLE_GENAI_USE_VERTEXAI=true` (Vertex AI); with either, Gemini starts
without its auth menu.
When you pick a project, **What it gets**
and the folders or repositories start as the last sandbox of that project had them; this setup is kept after you kill or remove a sandbox.

**Keep the files?** decides about tools and conversations. *Yes, for the next sandbox* starts with the ones that the last sandbox of the project left,
and keeps them for the next; while another sandbox uses them, the new one gets a copy. *No* starts clean, and they are deleted with the sandbox.

Every field checks what you type: a number field takes only digits, a value
out of range (a timeout of 0) shows the reason under the field, and **Launch** stays
disabled until it is fixed; nothing is silently replaced by a default.

The form has the same fields as the web app, in the same order, and what only your computer has. Pick a **Size**:

| Size | vCPUs | Memory | For |
|---|---|---|---|
| **Small** | 1 | 2 GB | Quick fixes and scripts (picked when the form opens) |
| **Standard** | 2 | 4 GB | Most projects |
| **Large** | 4 | 8 GB | Big builds and test runs |

The form shows the names only. A size bigger than your computer can't be
picked. Settings → Sandboxes holds the size the form starts with. If you saved
other numbers there before, they are kept until you pick one of the three.

**Name** is optional: leave it blank and the sandbox is named after the
agent with a short id. The size you pick stays when you switch to
another agent. **Lands after** ends the sandbox after a time: pick one, *Own time* for hours and minutes, or *No limit*. **Mode** is *Interactive* (you talk with the agent in its terminal) or *Non-interactive* (it does one **Task**
by itself, may do everything because no one is there to answer, needs a provider key, and shows its output in the pane as a
read-only log). **Permissions**, for *Interactive*, are *Ask first*, *Accept edits* and *Allow everything*. **Model** is the agent's own default until you pick another one or type its name.

Pick a **Project** by its name, make a **New project**, or take **No project**: the sandbox is then listed under
**Uncategorized**. Under **Works with**, choose **Folders** or **Git repositories** and tick what this sandbox starts with. **Add
folder** and **Add repository** add one only for this sandbox; the project stays as it is. Tick none to start empty: the agent then works
in a new folder, `~/.nanosandbox/uncategorized/<sandbox name>`, which stays when you delete the sandbox. The home folder itself, a
sandbox's own working copy (under `~/.nanosandbox/clones`) and a folder the app can't read each say why and aren't added.

Before **Launch**, the form also tells you what the app would refuse, in the
same words: a sandbox name already in use (also from `/add --name`), a branch
another sandbox is working on ("Branch feat/x is used by sandbox claude-1"),
provider keys the app can't find, an env file it can't read, and a picked
secret whose value is missing. A branch that already exists gets a note
("Exists — the sandbox will use feat/x-2"), and a size above what
the running sandboxes leave free gets a note too; neither stops Launch.
`/add` in the ⌘K palette on a folder that is not a git repository works in
the folder directly, as in the TUI, and a notification says so.

- **Folders** — the agent edits the files in your folders directly, one or more: nothing is
  copied and there is no branch to review. Two sandboxes that use the same folder change the same files; the form says so when one already
  works there. With several folders, the agent starts where it finds each of them by name. Killing or recreating the sandbox
  never touches a folder; `/sync`, `/apply` and `/discard` don't apply.
- **Git repositories** — tick one or more. Each shows whether it is **Public**, **Private** or has **No access** from this
  computer; one without access has to be fixed or unticked before you can launch (*Check again* asks once more).
  **From main** beside a repository is the branch the agent's work starts from. With several, *Changes* has a row for each, with its own pull request.
  The agent works in its own copy (a git clone) of each on its own
  `nanosb/<id>` branch, which you review, sync and apply: your repository changes
  only through `/sync` or `/apply`. Pick this to run several agents on one project.
  The files in the copy have the line ends they have in git (LF, unless
  `.gitattributes` says otherwise), so `git status` in the sandbox starts empty.

On **Windows** both work as on macOS and Linux, and the project's files stay on
your Windows drive. Expect projects with many small files (`node_modules`) to be slower
in the sandbox, and let file watchers there poll: they don't see changes made on
Windows. Symbolic links and executable files work as on macOS and Linux, and are
saved as such.

A sandbox made on Windows with 0.4.0-rc1 to rc5 works on its own disk, so its
changes don't show in the app. It says so when it starts. Stop it: its work goes to
`refs/nanosb/<id>` in your repository, and the app names it. Then recreate the
sandbox. While work is not saved, Kill, Recreate and Delete say so and delete
nothing.

Inside the sandbox the project is in a folder of its own,
`/home/developer/<project>`, and the agent starts there. So agents that ask
whether you trust a folder (Claude Code, Codex) don't ask: the sandbox is
created with that folder trusted. Sandboxes created with an earlier version
keep the project at `/home/developer` until you recreate them.

A folder that is not a git repository is always used as a folder (also from
`/add`), so nothing the agent does there is lost. For a folder holding several
git repositories, each repository is cloned and the top-level files are
copied: changes to files outside the repositories (top-level files) are not
carried back. A symlink, a file over 50 MB, one that is not a regular file, or
one past 200 MB of top-level files in all is left out, and a notification
names each with the reason. If a stopped sandbox's clone was removed, *Restart* says "This
sandbox's project clone was removed; recreate the sandbox." 

**What it gets** has a box for Skills, MCP servers, Secrets & variables and Artifacts, with the chosen ones; the cross leaves one out. **Choose** opens a list of
all of them: tick what this sandbox gets, then press **Use these**. Ticking an entry replaces another one for the same variable. **New** makes an entry in your
library and gives it to this sandbox. **Upload** gives files only to this sandbox. They are in `~/.uploads`.

**Only for this sandbox** takes variables that you don't want in your library: a name and a value in each row, or paste the lines of a `.env` file at once.
The values are kept encrypted until you delete the sandbox. **Load .env file** remembers a file instead, which stays where it is and is read each time the
sandbox starts.

To pass a variable the app already has by name, use the
palette's `/add … --use-env NAME`: it creates the sandbox directly, and a
name the app can't find refuses it. If such a create fails and you choose
*Retry*, it sends the same names again, so it fails the same way until the
app finds the key (set it in Settings → Provider keys); otherwise close the
pane and create the sandbox again without that name.

Provider keys are set in **Settings → Provider keys**. The form says something about them only when the agent can't start without one, with
a button that opens that page (the next New sandbox starts with what you typed).

Changing a running sandbox's variables (its panel, or `/env KEY=VALUE` in the
palette, which adds a secret named `KEY` for this sandbox and never changes a
shared entry) saves them — "Saved. Applies when you recreate the sandbox." —
and *Apply and recreate* applies them: after you confirm, the sandbox stops
and is created again with the same name, agent, model, resources, project
and branch, in the same pane. Its terminal session restarts; its project
branch and committed work are kept (uncommitted changes are committed first),
and the new sandbox continues from them. A headless sandbox runs its saved
prompt again on that branch. If the old sandbox takes long to stop, the app
says so: try again in a moment. A sandbox that stopped answering (Recreate,
Stop, Kill or Delete get no reply from it) is stopped by force — only its own
processes, checked first — and the app says "<sandbox> stopped answering, so
it was stopped by force."; the recreate or remove then goes on as usual. *Apply and recreate* is unavailable (its
tooltip says why) when a Git repo sandbox's project folder isn't a git
repository (the sandbox's work would be discarded; a Folder sandbox can always
be recreated: its work is the folder itself), when the app has no record of how the
sandbox was created, or when no pane holds the sandbox's project clone. For a
folder holding several git repositories, each repository continues on its own
branch (also one that got a `-2` suffix because the name was taken), so no
other sandbox's saved work is touched; a repository added to the folder since
the sandbox was created has no saved branch, so *Apply and recreate* is
unavailable then.

No file of a sandbox has the values of its variables. **Start** looks them up
again, in the app's stores, your provider keys and its env file, for the names it
had. If one has no value any more, nothing is started and the message names it:
set it again, or recreate the sandbox.

While the sandbox starts, its new pane shows the agent's icon, *Starting
<agent>*, the sandbox's name and every step, those still to come in grey:
Cloning project (Git repo only), Preparing sandbox,
Checking resources, Image (`cached`, or the pull's progress in MB with a
bar), Root filesystem, Network, Starting microVM, Guest boot, Starting agent
and Attaching terminal, each with how long it took. The list stays centred
in the pane. Once the terminal is attached, the agent itself still needs a
moment: the list stays with a last step, *Starting <agent>* (for example
*Starting Codex*), showing the agent's latest output line, until the agent's
screen is up, or until it has been quiet for a moment after a few lines or
a prompt (a line that says it is still working, such as "Starting
background server...", keeps it waiting; an agent still starting may
otherwise show mid-start); then the terminal shows. *Show terminal*
shows it at once.
The same happens every time the agent starts again in a pane: Start,
Restart, Recreate, Retry, a reconnect, and a pane restored when you reopen
the app. Each time, the agent continues its last conversation when it has
one (the step then says *Continuing the last conversation*): Claude Code,
Codex, Gemini CLI, OpenCode, Goose, Cursor, Crush, Oh My OpenAgent, Oh My
Codex and Oh My Claude. Aider always starts a new one, and Crush starts a
new one after a Recreate (it keeps its conversations in the project's
clone) and always in a pane that works in your folder (Folder mode). If the
agent can't open its last conversation, the pane starts a new one and
tells you. A new sandbox starts a new conversation; the earlier ones of the project
are in its *Conversations*. Removing a sandbox keeps the conversations in the home
of the project; only OpenCode's and Crush's, and those of a sandbox without such a
home, go with it. To start a new
conversation instead, choose *New conversation* in the pane's menu, or
open the menu beside *Start* on a stopped pane and choose *New
conversation*; the next start continues again.

To go back to an older conversation, choose *Conversations* in the pane's
menu (or *Choose conversation* in the menu beside a stopped pane's
*Start*). It lists the agent's saved conversations in this sandbox, newest
first: the agent's title for it (or your first message), when it last
changed, how many messages it has when the agent records that, and
*Current* on the one the agent has open (*New conversation* while it has
saved nothing yet). *Resume* restarts the agent in the
pane on that conversation (on a stopped pane, it starts the sandbox on
it); *New conversation* at the top starts a fresh one. Your current
conversation stays saved. Conversations you never typed into are not
listed. When the conversations are in the home of the project, start the
sandbox to see them. If the chosen conversation can't be opened (it was deleted, or the
agent exits while opening it), the pane tells you and does not start a new
one by itself. Aider keeps no conversations, so it has no list. A shell pane and a headless pane show at once. *Show log* opens the last 40 lines of the sandbox's boot log
below it. If start-up fails, the failing step is marked in red, the reason
is shown in plain words (for example "The VM could not start:
libkrunfw.5.dylib could not be loaded.") and the log opens, with *Retry*
(creates the sandbox again in the same pane, from the same settings),
*Show log* and *Close pane*.

A pane whose sandbox is not running — it stopped, failed, or the app was
reopened after it stopped — says so (*Stopped*, or *Failed* with the reason,
centred in the pane) and offers *Start* (starts it again; the steps show as above — only when it
can be: a sandbox whose project clone is gone is recreated instead), *Start new
conversation* (the same, with the agent on a new conversation), *Recreate*
(when the sandbox can be recreated; asks first and says what is kept: project
work goes to its branch, files git ignores such as `.env` do not come back,
installed packages stay unless the sandbox's disk is damaged and replaced), *Show log* and *Close
pane*. Its menu offers *Start* instead of *Reconnect*. When you stop,
kill, remove or recreate a sandbox, its pane says *Stopping <agent>* and
lists what the stop is doing, each with its time: *Stopping the VM*,
*Cleaning up*, and *Saving project work* when your project's git clone is
saved (the pane's *Kill* or `/kill`, *Delete*, *Recreate*; not a *Kill*
from the Sandboxes page, nor a folder-mode pane); then *Stopped*. The stop is never shown as
a failure, and *Show log* opens the sandbox's log. When you restart a
sandbox, its pane says *Restarting <agent>* with the stop's steps and then
the start's, and its terminal reconnects by itself once the sandbox and its
agent are running again. After a start,
restart or recreate the terminal starts empty, so nothing from the earlier
run is left on screen. The pane's header
shows short state words only: Starting, Restarting, Live, Exited, Failed,
Stopping, Stopped.

## Sandboxes

The table lists every sandbox the runtime knows, with lifecycle actions
(stop, kill, pause, resume, restart, remove) and "prune stopped". Selecting a
row opens the drawer beside the table. Its header holds every action:

- the name (a long one is cut, its full name in the tooltip), then the
  state's buttons: **Open terminal**, Restart and Stop while it runs;
  **Start** when it is stopped (and **Show log** when it failed); **Open
  terminal** and **Stop** while it starts; **Resume** and Stop when it is
  paused. Kill stays on the
  table row and in the ⌘K palette.
- The buttons follow what the sandbox is really doing. After Stop, Kill or
  Delete it reads *Stopping* until it has stopped, and nothing else can be
  asked of it meanwhile, here, in its pane or in the palette; if that takes
  more than 30 seconds, Kill is offered again. A restart reads *Restarting*
  until the sandbox runs again. A button that is off says why when you point
  at it.
- **Pause** freezes the sandbox: its agent stops where it is and uses no CPU.
  Its pane reads *Paused* and takes no typing; **Resume** (in the pane, the
  row or the drawer) goes on from there. Files, uploads, snapshots and forks
  wait until you resume it.
- A fork works in the same project copy as the sandbox it was made of. Killing
  or removing one of them leaves that copy for the other and says so; removing
  the last one saves its work. A sandbox can't be recreated while a fork of it
  is there: remove the fork first.
- While a snapshot is taken the sandbox reads *snapshotting* and works on. On
  Linux and Windows it stands still while its disk is copied: its pane then
  says so and takes no typing. A Stop, Kill or Restart goes ahead and the
  snapshot is discarded.
- A sandbox that nanosb v0.3.0 started, and that still runs after the update,
  has its disk only as long as it runs. Before you stop, restart, recreate, kill
  or remove it the app says so: installed packages and `/root` go with the run,
  *Copy command* copies the command that saves them (run it in a terminal while
  the sandbox runs). From its next start on it has a disk that stays.
- **•••** (⌘.): Snapshot, Fork, Recreate (sandboxes created in the app),
  Copy name, Reveal folder (with a project) and Delete. Delete asks first;
  a running sandbox is stopped first and its project work is saved to its
  branch before it goes.
- **×** (Esc) closes the drawer.
- Under the name, one status line: "Running · up 14 min", "Stopped · exit 0
  · 2 h ago", "Failed · exit 1 · 3 min ago".

Drag the drawer's left edge to resize it (420–720 px; double-click resets);
the width is kept for the next launch. Its tabs:

- **Overview** — live CPU, memory and disk with a 2-minute sparkline while
  it runs, or the **Last run** (how long it ran, when it stopped, exit code,
  why it failed) when it does not; the image, project (click to copy its
  path), branch, resources, ports and labels; and the last 20 log lines,
  also for a stopped sandbox (read from its log file);
- **Logs** — live, followable;
- **Files** — browse and preview (up to 1 MiB); drag and drop or *Upload* to
  copy host files in (symlinks are skipped, 100 MB per file);
- **Snapshots** — create, restore, fork, remove;
- **Env** — the variables the sandbox uses from the Secrets and Environment
  pages (secret values are never shown), and its env file;
- **Skills** — the same as the Workspace panel's Skills section;
- **MCP** — the sandbox's MCP servers (see *MCP servers in a sandbox*).

Tabs the runtime does not support are hidden, and so are Skills and MCP for
an agent that can't use them. Skills and MCP show their count and a dot when
changes are not applied or a server needs Connect or a token (its tooltip
says which). *Open terminal* sends the sandbox to the Workspace. It is
also on a sandbox that is still starting (the row's chevron, or the
drawer's button): its pane shows the start's steps and opens the terminal
once the sandbox runs, or says why the start failed.

## Import sandbox.yml

*Import sandbox.yml* in the New sandbox chevron menu or the ⌘K palette (or dropping a `.yml` file on the
Sandboxes page) deploys a `sandbox.yml` exactly like `nanosb apply`. A preview lists
each sandbox the file defines — agent, model, project, resources, MCP servers
and skills, environment variable **names** (never values), mounts — with any
validation error and what Apply will do: *create*, *recreate* (the config
changed; a running sandbox is stopped first), *start* (stopped, unchanged) or
*skip* (running, unchanged). A *recreate* is never ticked for you: it stops
and replaces an existing sandbox, so tick it yourself. *Recreate unchanged
sandboxes too* is `nanosb apply --force`. The sheet shows the exact
`nanosb apply` command line for the selection (or says when there is none).
A `project:` folder in the file is mounted directly, unlike *New sandbox*'s
Git repo mode and `/add --project`: there is no clone and no branch, so those
agents edit the folder itself (as with `nanosb apply`).
Environment changes alone do not count as a config change — use *Recreate
unchanged sandboxes too*. Relative paths resolve against the file's directory.
Apply shows a result row per sandbox (failures with the reason) and opens a
Workspace pane for each one it starts. A file with an invalid entry cannot be
applied, as with the CLI.

The file's `skills:` come from your **Skills** page: a skill you already
have of that name is used; otherwise the app looks it up in the catalogs you
have switched on, downloads it and adds it to the page. The sandbox gets
exactly the file's skills (your *Default* skills only when the file names
them), and you can change its skills afterwards in its sandbox panel like
any sandbox made in the app — except a Goose or Aider registry `agent:`
that brings skills of its own, whose skills stay as the file set them. A
name no catalog has ("Unknown skill: web-research"), or one that can't be
downloaded, never stops the import: its row says "Skills not added: …",
and one notification lists them all when you close the sheet.

## Images and Volumes

**Images** lists the shared image cache with the sandboxes using each image,
pulls with per-layer progress (cancellable), removes and prunes. **Pull image**
opens a dialog: type an image reference such as `ghcr.io/org/image:tag`
(Docker Hub names like `alpine:3.20` work too) and press **Pull**. The dialog
shows the layers, bytes and a progress bar; you can close it and the pull keeps
running, with its progress and result shown on the page. Delete and **Prune
unused** ask first. Removal is refused for an image a running sandbox uses. See
[Image cache](https://nanosandboxai.github.io/docs/architecture/images) for the rules.

**Volumes** lists, creates, removes and browses the host's volumes
(`$NANOSB_HOME/volumes`); no sandbox needs to be running. **Create volume**
opens a dialog: a name (letters, digits, `.`, `_`, `-`) and the backing —
*Shared* (a disk with saved versions; you choose its size),
*Managed* (the runtime keeps the folder) or *My folder* (pick a folder
with **Choose folder**; removing the volume leaves that folder in place).
Quotas are not supported yet. Removing a volume a running sandbox mounts is
refused, and the reason shows in the Remove dialog: stop that sandbox first.
If the app reuses an older runtime helper, the page shows a warning asking you
to restart the helper.

A **shared volume** shows whose home it is, which sandbox writes to it and when it was last saved. Its ••• menu has:

- **Save a version**: saves the files as they are now. The sandbox goes on.
- **Versions**: lists the saved versions. **Restore** goes back to one. The present files are saved first. Stop the sandbox that writes to the volume before you restore.
- **Copy**: makes a new volume with the same files.

When you remove a shared volume, its versions are removed too. See [Volumes](https://nanosandboxai.github.io/docs/cli/volumes).

## Secrets

The **Secrets** page is the store of your secret values: API keys, tokens and
passwords you define once and reuse. Each entry has a **Name** (its label,
e.g. `work-openai`), the **Variable** it sets (e.g. `OPENAI_API_KEY`), a value
kept in the app's encrypted secret store and never shown again, and
**Default**: on, every sandbox the app creates gets it; off, it is only
stored until you tick it for a sandbox (in the New sandbox sheet or the
sandbox's Env sheet). *Used by* shows how many sandboxes use it (hover for
their names). *Add secret* and *Edit* open a dialog (Name, Variable, Value,
*Default for all sandboxes*); when you edit, leaving the value blank keeps
it. You can store two entries for the same variable (a work and a personal
key) and choose one per sandbox; only one default may set a variable.
Changing a value changes it for every sandbox that uses it, from its next
recreate. Deleting an entry that sandboxes use asks first and names them.
Provider keys stay in Settings → Provider keys.

The app keeps its data, the encrypted secret store included, in
`$NANOSB_HOME/desktop` (by default `~/.nanosandbox/desktop`). That folder must
be a real folder: if it is a link (a symlink, or a junction on Windows), the
app neither reads nor saves anything there and says so at launch. To fix it,
move the folder the link points to into its place (replacing the link), or
point `NANOSB_HOME` at a folder whose `desktop` folder is a real folder.
`NANOSB_HOME` itself may be a link.

## Environment

The **Environment** page (the braces icon in the rail, after Secrets) is the
same kind of store for plain variables: Name, Variable, the value (shown),
*Default* and *Used by*, with *Edit* and *Delete* on each row. Variable names
are letters, digits and `_` (names such as `PATH`, `HOME` or `NANOSB_*` are
refused) and values up to 32 KiB. *Import .env file* (on both pages) reads a
`.env` file (`KEY=VALUE`, `export KEY=…`, comments, quotes; up to 256 KiB)
and shows what it found first: a variable whose name looks secret (it
contains KEY, TOKEN, SECRET, PASS…) goes to Secrets unless you switch it to
plain; you choose which to add, and for a name you already have, *Keep* or
*Replace*; lines it cannot read are listed with the reason. *Delete* asks
first; tick several rows to delete them at once (see *Bulk delete*). When a
variable is set in several places, the later one wins: default entries,
provider keys, the sandbox's env file, the entries ticked for the sandbox,
`--use-env`.

The first launch of this version moves the variables of earlier versions
into the two pages: app-wide variables become default entries, a sandbox's
own variables entries ticked for that sandbox, so every sandbox keeps what it
had. After that, going back to an older version of the app is not supported.

## Skills

The **Skills** page (the book icon in the rail, after Environment) is the
store of agent skills: `SKILL.md` files an agent reads when a task matches
their description. Each row shows the skill's **Name**, **Description**,
**Source** (the catalog it came from, *Custom* for one you wrote or edited,
*Imported* for one from a file, or *Source removed* when its catalog was
removed — it then gets no updates) and **Default**: on, every sandbox gets
it unless it unticks it. *Edit* and *Delete* are on each row; tick several
rows to delete them at once (see *Bulk delete*).

- **Add skills** opens a sheet with a search box and three tabs:
  *Installed* (what the store has), *Catalog* (the skills of every catalog
  you have switched on, with a *Source* filter; a skill you already have
  says *Installed*) and *Import* (*Choose file* or *Choose folder*; only
  `SKILL.md` files are used, and one that can't be imported says why).
  Ticks are kept while you switch tabs or search; the button says how many
  you add (*Add 3 skills*). One notification gives the result; when some
  fail it names each one with the reason, the others are added, and the
  sheet stays open with the failed ones still ticked. When a catalog can't
  be reached the sheet shows the last list it fetched ("Catalog from
  <date> — offline").
- **New skill** and *Edit* open the skill editor: Name (lowercase letters,
  digits and `-`; it becomes the skill's folder in the sandbox), Description,
  When to use, Allowed tools (comma separated — tools listed here run
  without asking in Claude), Paths and the Markdown body. Saving a skill
  that came from a catalog makes it your own: it no longer gets catalog
  updates (the editor says so first; closing without changes, or changing
  only *Default*, keeps it a catalog skill). New skill can also start from
  a file: *From a file* → *Choose file* fills the fields from a `SKILL.md`,
  to check before you add it.
- **Refresh** fetches every catalog again and checks your catalog skills
  for newer versions; a skill with one shows **Update**, which shows the
  new `SKILL.md` and replaces your copy when you confirm.
- **Catalogs** lists where skills come from: the built-in *Public*
  catalog and your own. Each can be switched off or removed. *Add catalog*
  (at the top, next to the title) takes a name and an `https://` URL (`http://` only for `localhost`) of a
  JSON list of skills; the app fetches it once and says how many skills it
  found ("Catalog Team skills added — 12 skills"), or why it could not use
  it, and saves nothing then. *Remove* keeps the skills you installed from
  it; to get *Public* back after removing it, add a catalog with its
  address (`https://openskills.space/api/skills`).
- *Delete* asks first. When sandboxes use the skill (or, deleting several
  ticked skills at once, any of them) it names them and offers two
  choices: **Delete and restart** removes it from those sandboxes now
  (their skills are applied and the running ones restart; a stopped one
  loads the change when it starts; one notification says how it went) and
  **Delete** only removes it from the store: those sandboxes then show
  "1 change not applied" in their panel until you apply. A skill no sandbox
  uses has a single *Delete*.

### Where catalogs are fetched from

The built-in catalog's address can be changed with environment variables
(set them where the app is started; the CLI and TUI read the same ones; the
*Nanosandbox* list is used by the CLI and TUI only):

| Variable | What it sets |
|---|---|
| `NANOSB_SKILLS_LOCAL_CATALOG_URL` | CLI and TUI only: the *Nanosandbox* catalog's list (default: `skills-local.json` in `nanosandboxai/nanosandbox-ai`; empty: none) |
| `NANOSB_SKILLS_PUBLIC_CATALOG_URL` | The *Public* catalog's list (default: `https://openskills.space/api/skills`; empty: none) |
| `NANOSB_LOCAL_SKILLS_RAW_BASE_URL` | CLI and TUI only: where the *Nanosandbox* catalog's skill files are read from (default: the nanosandbox repository's `registries/` on `raw.githubusercontent.com`) |
| `NANOSB_SKILLS_HTTP_TIMEOUT_SECS` | Timeout of each catalog or skill file request, in seconds (default: 10) |

Catalogs and skill files are only fetched over `https://` (`http://` only
from `localhost` / `127.0.0.1`); a skill under any other address is
refused. Each catalog's list is kept for 24 hours (after a failed fetch the
app waits 10 minutes before trying again, unless you press *Refresh*).

A new sandbox gets every **Default** skill, plus the ones it picks in the
New sandbox sheet's **Skills** group (defaults come ticked; untick one to
leave it out; *Add skills* adds skills to the store and ticks them). The
skills come from the store, so creating a sandbox never downloads them;
a skill whose file can't be read is named above the buttons and Create
stays off. Oh My OpenAgent, Oh My Codex and Oh My Claude get no skill
files: the group says "This agent can't use skills yet".

### Skills in a sandbox

The Workspace's sandbox panel has a **Skills** section, its first. It
lists the skills this sandbox uses, each with a remove button (the x at
the row's end, "Remove from <sandbox>"); a sandbox with none says "No
skills in this sandbox.". To use another skill, or one you removed, click
*Add skills*: it opens on *Installed*, where the skills the sandbox already
has say "In this sandbox". (The Sandboxes drawer's **Skills** tab lists
every skill of the Skills page with a checkbox instead: ticked means the
sandbox uses it.) A remove or a tick changes nothing yet: the panel's
changes bar (the drawer's tab: the section itself) says "N changes not
applied" with *Discard* (which brings a removed skill back) and *Apply*
(it also shows when a skill the sandbox uses was edited, updated or
deleted on the Skills page). In the panel, one *Apply* writes the skills
and the MCP servers you changed, and asks once to restart.

*Apply* writes the skill files into the sandbox at once. When it is
running, the app asks "Restart <name> to load N skill changes?": the agent
restarts and continues your last conversation, and text typed in the
terminal but not sent is lost. *Restart now* restarts it; *Later* keeps it
running and the section says "Restart to load changes" with a *Restart*
button until it next starts. A stopped sandbox loads them when it starts
("Skills saved — loads on next start"). If the files can't be written the
app names the error; the skills it had stay in force, and *Recreate*
creates the sandbox again with the skills ticked there (an imported
sandbox has no *Recreate*: import its sandbox.yml again instead). Apply
writes the files of the sandbox's own agent, with or without a pane; when
the app can't tell which agent it runs, it changes nothing and says so. When the same
sandbox's skills are applied in another place (the Sandboxes drawer while
the Workspace panel has unapplied ticks), the other place shows the new
skills and says "Skills changed elsewhere — review again". A sandbox started from the TUI or the CLI
(`nanosb apply` included) can be managed here too: its own skill files
show with a `sandbox.yml` chip and stay as they are, and you can add store
skills beside them and apply. (A Goose or Aider sandbox from outside the
app stays read-only: its skills share one file.)


## MCP servers

The **MCP servers** page (the plug icon in the rail, after Skills) is the
store of MCP servers your agents can use. Each row shows the server's
**Name** (its key in the agent's config), **Description**, **Transport**
(*Local*: a command the agent starts inside the sandbox, such as `npx` or
`uvx`; *Remote*: a URL, *Remote · SSE* for the older transport), **Source**
(the catalog it came from, *Custom* or *Imported*) and a **Default** switch:
a default server is given to every sandbox that doesn't untick it.

- **Add servers** — tabs *Installed*, *Catalog* and *Import*. *Catalog*
  searches the official MCP registry (and any registry you add under
  **Catalogs…**); a server that needs a value such as an API key opens the
  server dialog with that row empty. *Import* reads the servers of a config
  you already have: a project's `.mcp.json`, Claude Desktop's
  `claude_desktop_config.json`, Cursor's `mcp.json` or Codex's
  `config.toml`.
- **New server** / **Edit** — name, description, *Local* (command,
  arguments, environment variables) or *Remote* (URL, headers). Tick
  **Secret** on a variable or header to keep its value in the app's
  encrypted secret store instead of `settings.json`; editing shows it empty
  (leave it empty to keep it). A Remote server has **Test connection**: the
  app asks the server who it is and how many tools it has, or shows why it
  failed. A Local server is never run on your computer.
- **Connection** — every remote server is checked when you add it (and
  again when a list shows it a day later); its row then ends in one
  action, like a connectors list: **Connect**, **Reconnect**, **Add
  token**, or *Couldn't check* with **Check again** when the server didn't
  answer. See *Signing in to MCP servers* below. An API key the catalog
  marks optional can be left empty (the server is added without it); a
  required one opens the dialog. When the catalog gives a format such as
  `Bearer <key>`, type only the key.
- **Catalogs…** — the official registry is built in; add another registry
  by name and URL (it must serve the MCP registry API).

**MCP servers in a sandbox.** The panel's **MCP servers** section lists
the servers the sandbox uses, each with a remove button; *Add servers*
adds one (also one you removed: it opens on *Installed*). A sandbox with
none says "No MCP servers in this sandbox.". The Sandboxes drawer's **MCP**
tab and the *MCP servers* group of New sandbox list every server with a
checkbox instead. Changes wait until **Apply**, which changes only the MCP
part of the agent's config file (the agent's own settings stay); a running
sandbox then asks "Restart <name> to load N MCP changes?" so the agent
loads them, for a removed server as for an added one (a stopped one loads
them when it starts). *Delete* on the MCP servers page works like the
Skills page's: when sandboxes use the server it names them and offers
**Delete and restart** or **Delete**. Servers set by `sandbox.yml` are shown read-only with a `sandbox.yml`
chip; you can add store servers beside them in any sandbox, also one
started from the TUI or the CLI. Aider
and the oh-my agents can't use MCP servers; Codex, Goose and OpenCode skip
*Remote · SSE* servers. A row with a problem like this shows a warning
icon; hover it (or focus it with the keyboard) to read why.

A secret value is written into the agent's config file inside the sandbox
when it is created or applied; that file is readable only by you.

### Signing in to MCP servers

Most hosted MCP servers (Linear, Sentry, Notion, …) sign in with OAuth.
Nanosandbox signs in **once, in the app on your Mac**, and every sandbox's
agent then uses the server through the app: nothing asks you to sign in
inside a sandbox, and no token is stored in one.

- **Connect** — on the server's row (the MCP servers page's *Connection*
  column, or the server's row in a sandbox's list). Your browser opens on
  the server's sign-in page; approve access there. The browser tab then
  says "Signed in. You can close this tab.", the row says *Connected* and
  a notification says "Connected to <name>". Running sandboxes don't
  restart: their agent uses the server on its next request.
- **Cancel** — while the browser is open the row says *Connecting*, with
  **Cancel** beside it. Cancel stops waiting (after 5 minutes the app stops
  on its own); the row goes back to Connect, or to Reconnect if the server
  was signed in before. Removing the server from a sandbox whose row
  started the sign-in cancels it too.
- **Ignore** — in a sandbox's list, the row's More menu has **Ignore** to
  stop asking about a server you don't want to connect. The action
  disappears from every sandbox's list; the MCP servers page keeps it, and
  editing the server's URL or headers brings it back.
- **Add token** — for a server that wants an API key instead of a sign-in:
  the server's settings open on its headers; type the token there (tick
  **Secret**).
- **Reconnect** — when a sign-in ran out (the server refused to renew it).
  It opens the browser again. Each sign-in registers the app again with
  the server, unless you use your own OAuth app.
- **Try again** — beside *Couldn't refresh*, when the app could not renew a
  sign-in because the server or your network had a problem. Your sign-in
  is kept; Try again renews it now (hover *Couldn't refresh* for the
  reason). Right after the app starts, OAuth rows show no action for a
  moment, until its sign-in proxy is ready.
- **Disconnect** — on the MCP servers page, point at *Connected* to show
  **Disconnect**. It deletes the app's sign-in; agents then get an error
  from that server until you connect again. Sandboxes need no change.

A server that doesn't let apps register themselves (GitHub, for example)
needs your own OAuth app: in the server's settings choose **Use my own OAuth
app** and enter its Client ID (and Client secret, if it has one), with
`http://127.0.0.1/callback` as the app's callback. The app listens on a
random loopback port each time it signs in, so the provider must accept any
port on a loopback callback (RFC 8252 asks providers to); one that only
accepts the exact port you registered won't work. Or use a token header
instead.

**Good to know:**

- Keep the app open: OAuth servers work only while it runs. When you close
  it, agents get "connection refused" for those servers; reopen it and they
  work again, with no sandbox restart.
- A sandbox reaches the app at `192.168.127.254`, through `gvproxy`. A
  sandbox started without `gvproxy` can't use signed-in servers.
- Your sign-ins are kept in the app's encrypted secret store and belong to
  the server, not to a sandbox: one sign-in serves every sandbox.
- Editing a signed-in server's headers takes effect on the agent's next
  request; changing its URL's path needs **Apply** on the sandboxes that
  use it. The app adds your sign-in to every request to the server's
  address (any path on it), as older SSE servers need.

## Bulk delete

Sandboxes, Images, Volumes, Secrets, Environment and Skills have a checkbox in the first column of
each row, and one in the header to select every row. While rows are selected the page
head shows **N selected · Delete · Clear**. Space ticks the focused row and
⌘A (Ctrl+A on Linux) selects every row in the table.

**Delete** asks once and names what will be removed (the first five, then how many more). Running sandboxes in the
selection are stopped first (the dialog says so and its button reads *Stop and
delete*). Rows still in use are left alone and named with the reason: an image
a sandbox uses, or a volume a running sandbox mounts. The rows are removed one
after another; one notification gives the result, for example
"2 sandboxes removed, 1 failed", with the reason for each failure.

## Settings

The gear opens **Settings**. A list of sections sits on the left, with
*Find a setting* at the top: type a word (`font`, `socket`, `timeout`…) and
the list narrows to the sections that have it, the page jumps to the first
matching setting and highlights it. Everything you change is saved at once in
`~/.nanosandbox/desktop/settings.json` (by the app, never with a secret in it).

- **Sandboxes** — the defaults *New sandbox* starts with: the agent, a default
  model for each agent, size, timeout, permissions, and whether it
  starts in the last used project or asks. Leave a resource blank to use the
  agent's own default. You can still change everything in the sheet for one
  sandbox without touching these defaults; *Reset defaults* clears
  them. If a saved value is no longer valid, the app uses the built-in one and
  tells you.
- **Provider keys** — the provider API keys agents use, with the agents that
  use each one and where the app finds it: *Environment*, *Login shell* or
  *Stored* (saved in the app) — or *Missing*. The list shows the common keys
  (`ANTHROPIC_API_KEY`, `CLAUDE_CODE_OAUTH_TOKEN`, `OPENAI_API_KEY`,
  `CODEX_API_KEY`, `CURSOR_API_KEY`, `GEMINI_API_KEY`, `GOOGLE_API_KEY`,
  `OPENROUTER_API_KEY`, `OPENCODE_API_KEY`, the AWS access key pair,
  `AZURE_OPENAI_API_KEY`, `GROQ_API_KEY`, `DEEPSEEK_API_KEY`, `XAI_API_KEY`,
  `MISTRAL_API_KEY`), any other known key that has a value, and the keys you
  added; agents still get every known key whether it is listed or not.
  *Set key* and *Edit* save a key in the app's own encrypted secret store
  (no password or system prompt); the value is typed into a password field,
  never shown again and never written to disk in plain text. *Add key* adds a known key (suggested as
  you type) or your own variable (capital letters, digits and `_`; names such
  as `PATH`, `HOME` or `NANOSB_*` are refused), with an optional value and
  the agents that get it (all agents, or the ones you choose). *Remove*
  deletes a key's stored value; *Delete* removes a key you added and its
  value. *Save* keeps a key the app found in its environment,
  so it is still there when you open the app from the Dock (to remove such a
  key, unset it in your shell). *Import from
  login shell* (off by default) runs your login shell once at launch
  (`$SHELL -l -c 'env -0'`, 3 s timeout) and takes only the provider key names
  the app knows from it, nothing else (the switch is the last card, *From
  your login shell*; its last result shows under it). New sandboxes look for a key in the app's environment, then
  the login shell, then the secret store. The **Secret store** card below
  the keys shows where the store is (`~/.nanosandbox/desktop/secrets.vault`,
  its key in `secrets.key`). It protects against accidental exposure — the
  vault alone, in a backup, a sync folder or a copied file, can't be read
  without the key file — not against other software running as you.
  Deleting the key file makes the vault unreadable; **Reset secret store**
  deletes both, after a confirm, and every saved key then shows *Missing*.
  If the store can't be read (a changed file, a missing key), Settings says
  why and nothing is saved over it until you reset it. The app doesn't use your
  macOS Keychain (or Secret Service on Linux): keys an earlier version kept
  there aren't imported, so set them again here.
- **Runtime & storage** — the runtime the app is connected to (state,
  version, protocol, whether the app started it or it was already running,
  last restart, socket, capabilities; the runtime is shared with the CLI, TUI
  and SDKs, and the app restarts it only when it stops or you ask with
  **Restart runtime** / **Repair installation**; **Open helper log** shows its
  log) and the folders it uses (`~/.nanosandbox`,
  `~/.nanosandbox/desktop` with `workspace.json`, `recent.json` and
  `settings.json`, and `~/.nanosandbox/sandboxes` with each sandbox's logs),
  each with *Reveal* and *Copy*; how much disk Nanosandbox uses, by folder,
  and the size of the image cache; and *Preview cleanup* / *Clean up*, which
  remove only stopped sandboxes the app created (the same as `/gc`, and it
  asks first).
- **Terminal & appearance** — the theme (Dark / Light / System), the layout a
  new workspace opens in (Tabs or Grid), the terminal font size, scrollback
  and cursor (changes apply to open terminals right away).
- **Keyboard shortcuts** — change any app shortcut (see
  [Keyboard shortcuts](#keyboard-shortcuts)).
- **About** — the version, runtime version, licence and links.

## After a restart

On launch every saved pane waits for the runtime, then a running sandbox
reattaches, a stopped one shows as exited, and one that no longer exists is
dropped. Project clones whose sandbox is **provably** gone (the runtime
answered "not found") are torn down — work committed and fetched back first —
and the app shows a notice. Clones younger than 10 minutes, clones a pane or a
saved TUI session still references, and anything the app cannot attribute
are left alone; `nanosb cleanup` remains the manual fallback.
