<!-- target: content/docs/cli/tui-mode.md (add as a section; the rest of the page is unchanged) -->
## Start-up progress

While a new panel's sandbox starts, the panel's loading line names the boot
phase it is in, so a slow start (a large image pull, a cold root filesystem)
shows where the time goes instead of a fixed "Booting microVM...". The line
reads `Booting microVM: <phase>` or `Booting microVM: <phase> (<detail>)` and
moves through the phases in order:

| Loading line | What is happening |
|---|---|
| `Booting microVM: Checking resources...` | The host checks it has room for the sandbox (CPU / memory admission) and starts its supervisor |
| `Booting microVM: Image (cached)...` | The agent image is already in the local image cache |
| `Booting microVM: Image (pulling <ref> 45/120 MB)...` | The image is being pulled; the megabytes update a few times a second |
| `Booting microVM: Root filesystem...` | The sandbox's root filesystem is prepared from the image |
| `Booting microVM: Network...` | The VM configuration, mounts and network sidecar are set up |
| `Booting microVM: Starting microVM...` | The VM process starts and the guest kernel boots |
| `Booting microVM: Guest boot...` | Waiting for the agent inside the guest to answer |

When the guest answers, the panel switches to the agent's terminal as before.
If the sandbox fails to start, the panel shows the error in place of the
loading line, as soon as it happens: when the VM exits during boot (for
example because it cannot load `libkrunfw`), the supervisor stops waiting for
the guest at once and records why in `state.json` (`failure`: the phase and
the VM's last log lines), and the panel shows that reason instead of waiting
out the guest's limit (90 seconds; set `NANOSB_GUEST_WAIT_SECS` to change
it). A VM that runs but whose guest agent never answers fails after that
limit with "the guest agent did not answer within 90 s" and the VM's last
lines, instead of showing as running. While a sandbox
starts, `nanosb stop` already works: the start ends at once (or as
soon as the image pull or boot step under way returns) and the sandbox is
stopped. Phases that finish instantly may not appear; a sandbox started
by an older runtime shows `Booting microVM: Checking resources...` until it is
running.

The phase comes from the sandbox's `state.json` (`boot`: the phase id, its
detail and, while pulling, the bytes), which the supervisor writes while the
sandbox is `starting`; the Nanosandbox desktop app shows the same phases in its
start-up checklist. No command, flag, `sandbox.yml` field or environment
variable changed.

<!-- target: content/docs/cli/tui-mode.md (add as a section) -->
## Project clones

`/add <agent> --project <path>` gives the sandbox its own clone of the
project (`git clone --local`, on a `nanosb/<id>` branch), and that clone is
what the sandbox has at `/home/developer/<project>`. The agent's edits stay in the
clone: your folder changes only when you bring them over with `/sync` (fetches
the agent's commits to `refs/nanosb/<id>`) or `/apply`. `/diff`, `/status`
and `/discard` work on the clone. A folder that is not a git repository is
mounted directly instead (`/add` says "Not a git repository — the agent works
in the folder directly."), so nothing the agent does there is lost at `/kill`.
A panel from `sandbox.yml` whose `project:` is such a folder says the same; one
with `workspace.mode: shared` says "Shared workspace — the agent works in the
folder directly.". Note that `nanosb apply` (and the desktop's Import
sandbox.yml) is different: it mounts a `project:` folder directly, with no
clone, whatever `workspace.mode` says.
For a folder holding several repositories, the top-level files are copied into
the clone: changes to them are not carried back. A symlink, a file over 50 MB,
one that is not a regular file, or one past 200 MB of top-level files in all is
left out; a line names each with the reason ("Not copied into the sandbox:
big.bin (over 50 MB), link.txt (a symlink)"). `/restart` of a sandbox whose
clone was removed says "This sandbox's project clone was removed; recreate the
sandbox." 

`/stop` leaves the project clone with its panel: `/restart` (and `/reconnect`) goes on
in it, `/kill` saves it. The same goes for a restart that failed; the panel says where
the clone is. A sandbox that ends by itself keeps its panel and its clone too, so
`/restart` goes on there; its work is saved to the project as `refs/nanosb/<id>` meanwhile,
and a later start of that name says so. A panel that joined a sandbox which another program
started (the desktop app, another TUI) leaves that sandbox's clone as it is at `/quit` and
`/destroy`, and names it; only `/kill` saves and removes it,
and asks first if git ignores files there: those are not saved, and go with the clone. A start never saves or removes a clone it finds: if an
earlier sandbox of the same name worked in another clone, that
one stays as it is, and the TUI names it and the command that saves it
(`nanosb cleanup --clone <path>`). On Windows a sandbox made by
0.4.0-rc1 to rc5 works on its own disk: `/restart` of a stopped one says what is only
there, and `/restart --discard-unsaved` makes it again without that, keeping the
agent's conversations and sign-ins. `/restart` of a running sandbox keeps
its clone.

A project's symbolic links and executable files are the same in the sandbox and
in the saved work on macOS, Linux and Windows.

At teardown (`/kill`, `/destroy`) each clone is
auto-committed and its branch fetched back to `refs/nanosb/<id>`. If the agent
left a clone on another branch or a detached HEAD with commits the branch
lacks, that HEAD is saved too, under a new `refs/nanosb/<id>-moved-<n>` (never
an existing ref), and the kill message says so. So is the HEAD of a clone whose
branch the agent renamed or deleted, and every other branch and stash with
commits of its own. A clone whose work could not be saved is kept with its
panel (the message names its path and why). The other repositories of a
multi-repo project are still saved; the clone goes as a whole, once all of them
are. `/kill` tries again;
`/kill --keep-clone` removes the panel and leaves the clone, which nothing but
`nanosb cleanup` removes then (`nanosb cleanup --clone <path>` for that one,
also after the project was moved: run it in the project folder or add
`--project`; `--no-limits` also saves one that is too large for a normal save,
or takes too long). While a `/kill` waits for its sandbox, Ctrl+C quits. The
save runs in the background: while it does, Esc stops it, and the panel goes
with its clone kept as it is (what was saved stays saved). `/diff` and
`/status` also run in the background. `/branches` and `nanosb cleanup` list
the saved work under `refs/nanosb/` too.
Files in Git LFS are saved with their content. Merge such work, or give it a
branch (`git branch <name> refs/nanosb/<id>`), before you run `git lfs prune`,
which later removes content that only `refs/nanosb/*` points to.
`nanosb cleanup` and `nanosb gc` save leftover clones the same way: the
sandbox's branch (its `nanosb.branch` label, else `nanosb/<id>`) to
`refs/nanosb/<branch>` when that ref is new or moves forward, otherwise (and
for a moved HEAD) a new `-moved-<n>` ref, never a ref named after the clone's
HEAD; a clone they cannot fully save is kept and listed, and so is one that
several sandboxes work in (a fork), also stopped ones: remove one first
(`nanosb rm` leaves the clone). `nanosb cleanup` says when a stopped sandbox can't
be started any more because its clone is gone. `nanosb gc` skips
clones the desktop app's panes hold.
Clones live in `$NANOSB_HOME/clones` (default `~/.nanosandbox/clones`);
with a custom `NANOSB_HOME`, the clones and sessions that v0.3.0 left in
`~/.nanosandbox` are only read: `nanosb -r` goes on in a copy of them, and
`nanosb cleanup` / `nanosb gc` name them with the command that handles them there
(`env -u NANOSB_HOME nanosb gc`; for a clone that a saved session goes on in,
`env -u NANOSB_HOME nanosb --session <id>`, then `/destroy`). The TUI says when a
session goes on in a copy.
A sandbox that v0.3.0 started has its disk only while it runs. Before `/stop`,
`/kill`, `/quit` and `/destroy` end such a run the TUI names the command that copies
its files, and asks (y/n). `nanosb stop` and `nanosb apply` ask the same in a terminal;
`--yes` skips the question. Without a terminal nothing is asked; a script that has one
(`ssh -t`) needs `--yes`.
A deferred `/sync` (single or multi-repo) fetches the clone's own branch name;
a clone the agent moved off it is not synced, and `/sync` says where it is.

Behaviour change: earlier builds mounted the project folder itself (the clone
was created but not used), so agents edited your folder directly. Sandboxes
created by those builds keep their old mount until they are recreated.

<!-- target: content/docs/cli/tui-mode.md, section "Prerequisite validation" (update in place) -->
## Prerequisite validation

`/add` checks the agent's credentials before it creates the sandbox. A missing
key is **advisory** (a hint; the panel still starts) for the agents that can
sign in or set up keys inside the agent: `claude`, `codex`, `cursor`, `goose`,
`opencode`, `crush`, `aider` (browser sign-in, the TUI opens the sign-in URL)
and `oh-my-openagent` (OpenCode-based: set a key per provider in its own UI).
It is **blocking** for `oh-my-codex` and `oh-my-claude`, which cannot start
without their API key, and for `gemini`: Google ended Gemini CLI sign-in for
personal Google accounts on 2026-06-18, so it needs `GEMINI_API_KEY` (Gemini
API), or `GOOGLE_API_KEY` with `GOOGLE_CLOUD_PROJECT` or
`GOOGLE_GENAI_USE_VERTEXAI=true` (Vertex AI). Then the sandbox's
`~/.gemini/settings.json` gets `security.auth.selectedType` (`vertex-ai` for
that Vertex setup, else `gemini-api-key`; a `GOOGLE_API_KEY` alone selects
nothing), so Gemini CLI starts without its auth menu. A type the user picked
is kept; one of these two follows the keys when they change. A headless start always needs a key.
An interactive `goose` panel with no provider set (`GOOSE_PROVIDER`) or saved
in the sandbox's goose config opens `goose configure` first, then the session;
headless Goose never runs `goose configure`.

<!-- target: content/docs/cli/tui-mode.md (add as a section) -->
## Saved sessions and variables

A session that `/quit` saves holds the names of the variables its sandboxes had, never
their values (nor an MCP server's `env`, `headers` and `url` values). `nanosb --resume`
and `--session <id>` look the values up again: in `sandbox.yml`, then the startup env
(`.env`, `--env-file`, `--env`). The host's environment is asked only for the agent's
API keys and for names whose value came from there before (a session saved by
0.4.0-rc5 or older does not say: for any name). The TUI says which names are not set,
and which have a value from another place than before.

A resumed panel goes on in its project clone, and its work goes to the project the clone
was made of, also if that is not the session's. If that project is not known or not
there, the panel is not resumed: the TUI names the clone, which stays, as does its entry
in the session. `nanosb cleanup --clone <path> --project <the project's folder>` saves the
work, removes the clone and takes the panel out of the session. A clone that a session
can go on in is never cleaned up: `nanosb cleanup --clone <path>` names the session.

A session that nanosb v0.3.0 saved has a clone too, but its agent worked in the project's own
folder. The panel goes on in the clone, and the TUI names the folder with the earlier work:
commit it there, then `/kill` the panel and `/add` the agent again.
While a sandbox of v0.3.0 still runs there, `/discard` is refused: it would reset your
own folder.

Sessions are files in `$NANOSB_HOME/sessions/<project hash>/` (default
`~/.nanosandbox/sessions`), which only you can read. Files that 0.4.0-rc5 or older saved
can hold values. They are removed when that session is resumed and saved again. Delete
the files of sessions you no longer resume (`/destroy` deletes all of the project's),
and change a key that others could have read there.

<!-- target: content/docs/cli/tui-mode.md (add as a section) -->
## Variables of a running sandbox

`/env KEY=VALUE` sets a variable of the focused panel's sandbox. A sandbox gets its
variables when it starts, so the TUI asks "Restart it now? (y/n)": `y` stops the sandbox
and starts it with the value, in the same project clone; `n` leaves that to a later
`/restart`. A headless panel's agent then runs its task again from the start, also one
that had ended; the question says so. The value is kept for this run of the TUI only (a saved session holds its
name). Spaces in a value are kept as they are typed. A panel that joined a sandbox which
was running already works the same way, if that sandbox's records say in which project
clone it runs. If they don't, it needs `/stop` and then `/restart`, which makes a new
clone; the TUI says how to save the one it had. `/env` alone lists the variables as `KEY=****`; no part of a value is shown.

If the browser can't be opened for a sign-in page, or there is no desktop (over SSH),
the TUI shows its address. Only `http`
and `https` addresses are opened, on macOS, Linux and Windows alike. At most five are
opened for a panel in ten minutes. After that the TUI shows the address of the last one:
open it yourself, or `/reconnect`, which allows more.
