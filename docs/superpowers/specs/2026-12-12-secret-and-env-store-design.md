# Secrets and Environment as stores — design

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

Date: 2026-12-12 · Scope: Nanosandbox Desktop (`desktop/`, kit `ui/` if a
control is missing). The TUI, CLI, SDKs and the wire protocol are unchanged.

## Intent

Define a secret or a variable **once** and reuse it, instead of typing it per
sandbox or pushing it into a running sandbox's memory (today's Secrets page,
lost when the sandbox stops). The Secrets page and the Environment page each
become a **store**. Every entry is either a **default** (every sandbox gets it)
or only **stored**, to be picked for the sandboxes that need it. Secret values
are managed only under Secrets; Environment holds plain values only.

## Goals

- Secrets page = the store of secret values (encrypted secret store), with a
  *Default for all sandboxes* switch per entry.
- Environment page = the store of plain variables, same switch. No *Secret*
  switch any more.
- Per sandbox: the New sandbox sheet and the sandbox panel choose which store
  entries it uses. Defaults come ticked and can be unticked for that sandbox;
  stored entries can be ticked.
- Change a value once; every sandbox using it gets the new value at its next
  create / recreate, and its panel says it changed since start.
- Existing data moves over without losing a value.

## Non-goals

- Settings → Provider keys stays where it is and works as today (user
  decision). Agents keep finding the provider keys they accept on their own.
- No live push into running sandboxes (the runtime `secret_set` / `secret_list`
  verbs stay in the protocol and SDKs; the desktop stops using them).
- No per-project scoping, sharing, sync or export of the store.
- The TUI's `/add` env handling and `sandbox.yml` are not changed.

## Anti-goals (a failure even if it works)

- A secret value in any plain file, DTO toward the WebView, log or
  notification (today's rule, kept).
- Losing or silently changing an existing value or variable during migration.
- A sandbox starting with a different set of variables than its panel shows.

## Approaches considered

- **A. Sandboxes reference store entries (picked).** A sandbox records which
  entries it uses; values are read from the store at create / recreate. One
  copy of every secret; rotate once. Cost: deleting an entry affects the
  sandboxes using it (handled with a confirm).
- **B. Copy values into each sandbox at pick time.** Predictable, but a key is
  stored once per sandbox and rotation means re-picking everywhere — against
  "define once".
- **C. Push into running sandboxes (today's Secrets mechanism).** Agents read
  keys at start and the values are lost on every stop, so the app would have to
  re-push on every start. Dropped.

The user chose **A**.

## Design

### Entries

Both stores hold entries of the same shape:

- **Name** — the entry's unique label in its store (e.g. `work-openai`).
- **Variable** — the environment variable it sets (e.g. `OPENAI_API_KEY`);
  same rules as today (`env_vars::check_name`, reserved names refused).
  Defaults to the Name when the Name is a valid variable name.
- **Value** — Environment: plain, shown. Secrets: write-only (password field,
  never shown; *Edit* with a blank value keeps it).
- **Default for all sandboxes** — on/off.

*Call (mine):* Name and Variable are separate so two different keys for the
same variable (a work and a personal `OPENAI_API_KEY`) can both be stored and
picked per sandbox. The rule that keeps this safe: **one sandbox never gets
two entries that set the same variable** — the picker refuses the second
(across both stores), and two *defaults* setting the same variable are refused
when the second is switched on. A secret and a plain entry may not set the
same variable in one sandbox either.

### Storage

- Environment entries: `settings.json` `env.entries`
  `[{ id, name, variable, value, default, changed_ms }]`.
- Secret entries: `settings.json` `secrets.entries`
  `[{ id, name, variable, default, changed_ms }]` (no value); the value in the
  encrypted secret store under account `secret:<id>`.
- `id` is a stable random id, so renaming an entry keeps every sandbox's
  reference.
- A sandbox's choices: `$NANOSB_HOME/desktop/sandbox-env/<sandbox>.json`
  version 2 replaces `vars` with
  `{ picked: [id], excluded: [id] }` (ids of both stores). A sandbox uses:
  every default entry whose id is not in `excluded`, plus every entry in
  `picked`. A default added later therefore reaches existing sandboxes at their
  next recreate, as app-wide variables do today. `env_file`, `request`,
  `pending`, `changed_ms` keep their meaning.

### Merge order (later wins)

`new_agent::agent_env` becomes (layers by how an entry reaches the sandbox,
not by store — *call (mine)*, so migrated sandboxes keep exactly what they
have today and a picked entry still beats a provider key):

1. **Default** entries the sandbox uses (both stores) — today's app-wide
   variables' place.
2. Provider keys the agent accepts (unchanged resolver).
3. The sandbox's env file.
4. **Picked** entries (both stores) — today's per-sandbox variables' place.
   This is how a user chooses the work `OPENAI_API_KEY` over a provider key.
5. `--use-env` picks.

### One entry per variable in a sandbox (call, mine)

- Ticking an entry in a sandbox's picker unticks any other entry that sets the
  same variable for that sandbox (a default goes into `excluded`, a pick is
  removed). No refusal in the picker.
- Two **defaults** setting the same variable: switching the second one on is
  refused, naming the first.
- A store-page change can't silently give a sandbox two picks for one
  variable: editing an entry's Variable so that a sandbox would pick two
  entries for it is refused, naming the sandboxes. Turning an entry into a
  default while a sandbox picks another entry for that variable is allowed:
  the pick wins for that sandbox (layer 4 over layer 1), and its picker shows
  the default unticked.
- The panel always shows the effective set, computed by the same Rust
  function `agent_env` uses.

### Which sandboxes (call, mine)

As today, defaults and picks apply to sandboxes created or recreated from the
desktop (they have a `sandbox-env/<sandbox>.json` and a stored request).
Import sandbox.yml, TUI and CLI sandboxes are unchanged. *Used by* and the
delete confirm count the sandboxes that have a file and use the entry.

### Secrets page

Replaces today's runtime list. Columns: checkbox, Name, Variable, Default
(switch), Used by (number of sandboxes; tooltip lists them), Edit / Delete
icon buttons. Head: "N secrets · M default", **Import .env file**, **Add
secret**. *Add* / *Edit* open a dialog (Name, Variable, Value password field,
Default switch), the same dialog pattern as today's Set secret. Delete and bulk
delete confirm in the danger dialog; when an entry is used by sandboxes the
confirm names them and says they lose it at their next recreate. Results are
notifications. Empty state: "No secrets yet. Add one here and choose it for a
sandbox, or make it a default for all."

### Environment page

Same table without the lock / Type column: Name, Variable, Value, Default,
Used by, Edit / Delete. No *Secret* switch. **Import .env file** preview: a
row whose name looks secret (`looks_secret`) is offered as **Add to Secrets**
(on by default) instead of Environment; the user can switch it to plain.

### Choosing per sandbox

The New sandbox sheet's *Environment* section and the sandbox panel's Env
sheet become one picker with two groups, **Secrets** and **Environment**:
each store entry as a row with a checkbox (defaults ticked, marked
"default"), Name, Variable (and the value for plain entries). A *New
secret…* / *New variable…* link opens the store's Add dialog and ticks the
new entry for this sandbox. *Load .env file* (the sandbox's env file) stays.
In the panel, a change is saved and marked "Saved. Applies when you recreate
the sandbox." with *Apply and recreate*, as today. The panel also shows
"changed since start" when an entry it uses was edited after the sandbox
started (entry `changed_ms` > the sandbox's applied time).

### Palette and drawer

- `/env` lists the variables the pane's sandbox uses (secrets masked).
- `/env KEY=VALUE` (*call, mine*) never edits a shared entry: it creates a
  new secret entry (not default) setting `KEY`, named `KEY`, or
  `KEY (<sandbox>)` when that Name is taken, picks it for this sandbox (which
  unticks any other entry for `KEY` there), and says it applies at the next
  recreate. Typing it again for the same sandbox updates that sandbox's own
  `KEY (<sandbox>)` / `KEY` entry if only this sandbox uses it.
- The drawer Env tab that read runtime secrets shows the same list as `/env`.

### Removed

- The runtime Secrets page and `commands::secrets` (`secrets_overview`,
  set/remove through the runtime) in the desktop.
- Per-sandbox typed variables (`vars` in the sandbox file) and the app-wide
  *Secret* switch — replaced by store entries and picks.

### Migration (once, on first launch of the new version)

- App-wide plain variable → Environment entry, default on.
- App-wide secret variable (`env:<NAME>`) → Secret entry, default on, value
  moved to `secret:<id>`.
- A sandbox's own variable → an entry in the matching store, default off,
  picked by that sandbox. Equal Variable + equal value across sandboxes → one
  entry. Equal Variable with different values → separate entries named
  `<VARIABLE> (<sandbox>)`.
- Order of writes: create entries and copy values first, write
  `settings.json`, rewrite each sandbox file to version 2, delete old accounts
  last. Any failure leaves the old data in place and is reported in a
  notification; the migration runs again next launch.
- The "done" marker is a separate file, `$NANOSB_HOME/desktop/store.migrated`,
  written **last**, after every sandbox file is rewritten (*call, mine*).
  `settings.json` keeps `version: 1`: the new lists are added fields, so an
  older app still opens Settings (it keeps unknown fields). Downgrade is not
  supported beyond that: an older app sees no app-wide variables and refuses
  version 2 sandbox files (it reports them). Stated in the release notes.
- Sandboxes keep exactly the variables they had (anti-goal check: a test
  compares `agent_env` before and after migration for fixtures).

## Constraints

- All rules in `AGENTS.md` Desktop UI section: sketch first
  (`desktop/design/sketches/index.html`), kit components, row rule,
  `notify()` / `notifyError()`, parity screenshots re-captured.
- Values never cross IPC toward the WebView for secrets; Rust owns all
  reads and writes; atomic file writes, mode 0600, store `flock` as today.
- `docs/desktop.md`, `docs/web-docs-pending/desktop/*` and `AGENTS.md`'s
  sources-of-truth row updated in the same change.

## Left to the builder

- Exact DTO and command names, how the picker is split into components, the
  wording of secondary messages, table column widths.
- Whether `settings.json` or a new `store.json` holds the entry lists, if
  keeping them out of `settings.json` proves simpler (the storage rules above
  still apply).
