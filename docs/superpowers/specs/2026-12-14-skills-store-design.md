# Skills store for Nanosandbox Desktop — design

Status: approved direction (2026-12-14), built on the desktop branch for 0.4.0
(`skill_store.rs`, the Skills page and the per-sandbox picker). Builds on the desktop
branch `claude/desktop-ui-tauri-design-8b02b8` (the Secrets and Environment
stores, the sandbox side panel, restart steps and conversation resume).

## Intent

Skills are reusable instructions (`SKILL.md`) an agent loads. Today a desktop
user can only get them by importing a `sandbox.yml`; the New sandbox sheet
always sends none. The goal is to manage skills in the app the way Secrets and
Environment are managed: one store, defaults for every sandbox, picks per
sandbox, and changes applied to a running sandbox without recreating it.

## Goals

- A **Skills** page in the rail (after Environment): installed skills, add from
  the catalogs, write a new one, import from files or folders, Default switch,
  edit, delete, bulk delete, update available.
- Add **several skills at once** (one sheet, checkboxes across Installed,
  Catalog and Import, one result notification).
- A **Skills section in the sandbox side panel** (`nsb-ws-drawer`), below
  Changed files: the sandbox's effective skills, staged changes, Apply.
- The same picker in the New sandbox sheet (group "Skills") and the sandbox
  drawer (tab "Skills").
- **Apply = update files, then restart only after the user confirms** in the
  app's confirm dialog. "Later" keeps the files; the next start loads them.
- Creating a sandbox needs no network for skills: content comes from the store.

## Non-goals

- Skills for oh-my-openagent / oh-my-codex / oh-my-claude (the generator
  writes nothing for them; the section says "This agent can't use skills yet").
  Follow-up.
- Supporting files next to `SKILL.md` (scripts, references): `SkillDef`
  carries one markdown body. Import says "Only SKILL.md is used".
- New CLI commands or TUI changes (only the shared catalog API is added).
- MCP server management (similar shape, separate work).

## Anti-goals

- Never update a skill's content silently: catalog content is pinned when
  added; updates are offered, previewed and taken by the user.
- Never touch skill files the app did not write (an agent's own or the
  user's skills in its state folder).
- Never restart an agent without the user's confirmation.

## How skills work today (facts the design relies on)

- `sandbox.yml` `skills: [names]`, resolved at create by
  `AgentsRegistryClient::resolve_skill` (local `index.json` → nanosandbox
  `skills-local.json` → public `openskills.space`), downloaded every create.
- `SkillsGenerator::generate_all(skills, agent_type, agent_name, prompt)`
  returns `ConfigFile`s. `nanosb_host::agent::plan::materialize_plan` writes
  every path that `merged_config_path` maps (`claude/`, `agents/`, `goose/`,
  `cursor/`, `opencode/`, `aider/`, `gemini/`, `crush/`) into
  `<sandbox>/state/<dot dir>/…`. `state/` is a read-write host folder mounted
  into the guest, so a file written there on the host is visible in the VM at
  once. This is what makes "update and restart" possible without recreate.
- Per agent: Claude, Codex (`.agents/skills`), opencode, gemini, crush get one
  `skills/<name>/SKILL.md` each; Cursor gets `rules/nanosb-<name>.mdc`; Goose
  gets one `.goosehints` (preamble + prompt + all skills); Aider gets one
  `CONVENTIONS.md` (same, concatenated).
- `deploy_plan_for` builds a default `ResolvedAgentConfig` with
  `skills: Vec::new()` when `config.resolved_agent` is unset (desktop path).

## Approaches considered

1. **Live file update + confirmed restart (chosen).** Write the generated
   skill files into `state/`, delete the ones the app wrote before and no
   longer wants, then offer a restart. Fast, keeps the sandbox, its clone and
   its conversation (resume continues it). Cost: a manifest of written files.
2. **Recreate on every change.** Simple and certain, but slow, tears down the
   clone and loses running processes. Kept only as the fallback when a live
   write fails.
3. **Names only, resolved at create (like `sandbox.yml`).** No store, but
   network on every create and no pinning. Rejected.

## Design

### Store

- Entries in `settings.json` `skills.entries`:
  `SkillEntry { id, name, description, source, default, content_hash, changed_ms }`.
  `source` = `Catalog { catalog: "public" | "nanosandbox", url }` | `Custom` |
  `Imported { from }`. `content_hash` = sha256 of the stored `SKILL.md`.
- Content in `$NANOSB_HOME/desktop/skills/<id>/SKILL.md` (atomic write).
- Name rule: lowercase letters, digits and `-`, 1–64 chars, unique in the
  store (it becomes a folder name in the guest). Body ≤ 256 KiB
  (`MAX_AGENT_CONFIG_FILE_BYTES`). Frontmatter parsed with the sandbox
  crate's skill parser (made public).
- Editing a catalog skill turns it into `Custom` (keeps the url as `from`)
  and stops update checks — the dialog says so before saving.
- Delete: a skill used by sandboxes asks first, naming how many; it is
  dropped from their picks; running sandboxes keep the files until Apply.

### Catalog

- Shared in the sandbox crate: `AgentsRegistryClient::list_catalog()` returns
  every catalog entry (name, description, tags, source, url) — the merged
  list `load_remote_skill_catalog` already builds — and
  `fetch_catalog_skill(&CatalogSkill) -> SkillDef` downloads one.
- The desktop caches the list in `$NANOSB_HOME/desktop/skills-catalog.json`
  with `fetched_ms`; refreshed when older than 24 h or on Refresh. Offline:
  the cached list with "Catalog from <date>".
- Update available: on refresh, for each catalog skill whose fetched content
  hash differs from `content_hash`. Update shows the new content and replaces
  on confirm; sandboxes using it then show "1 change not applied".

### Catalog sources (added 2026-12-14)

The user can add their own skill registries next to the built-in ones.

- `settings.json` `skills.catalogs`: `[{ id, name, url, base_url, enabled,
  builtin }]`. Two built-ins are always listed and can be switched off but not
  removed or edited: **Nanosandbox** (`skills-local.json` in
  `nanosandbox-ai`) and **Public** (`openskills.space`). The
  `NANOSB_SKILLS_*` env overrides still replace the built-in URLs.
- A custom source is a name (unique, 1–64 chars) and an `https://` URL
  (`http://` only for `localhost` / `127.0.0.1`) returning a JSON list in
  either format the built-ins use: the Nanosandbox shape
  `[{name, description, tags, path}]` (`path` relative to `base_url`, which
  defaults to the URL's folder) or the public shape
  `[{name, description, tags, sourceUrl}]` (also wrapped as
  `{skills: [...]}`). No auth headers in this version.
- Adding or changing a source fetches it once and shows "N skills found" or
  the error; a source that fails that check is not saved.
- Order: built-ins first, then custom sources in the order added. The same
  name in two sources shows as two rows, each with its source chip; the store
  name stays unique ("Already installed: <name>").
- `SkillSource::Catalog.catalog` holds the source id; removing a source
  keeps installed skills (they show "Source removed" and get no updates).
- The cache keeps items, `fetched_ms` and `failed_ms` per source; one
  failing source never hides the others. A failed Refresh is retried on the
  next Refresh even when the cache is fresh.
- UI: Skills page toolbar **Catalogs…** opens a sheet: rows (name, URL,
  skill count or last error, switch, Remove for custom), **Add catalog**
  (name + URL, checked before save). The Add skills sheet's Catalog tab has a
  source filter.
- The CLI/TUI keep using the built-ins only (unchanged).
- **Changed 2026-12-15 (after trying the app):** the app no longer offers
  the `nanosandbox` built-in (its hosted list 404s); `public` can be
  removed like any catalog (a `removed` mark; adding its URL lists it
  again); *Add catalog* moved to the sheet's heading line (kit `nsb-sheet`
  `actions` slot); New skill gained *From a file* (`skill_read_file`).

### Per sandbox

- `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json` v1:
  `{ version, picks: EntryPicks, written: [path], applied_hashes: {id: hash},
  restart_pending: bool, applied_ms }`. `EntryPicks` is the existing
  `{picked, excluded}` shape. Effective skills = defaults not excluded +
  picked (no per-variable conflicts here).
- Only sandboxes created or imported in the app are editable (same rule as
  `SandboxEnv.managed`). Others show their skill files read-only with
  "Set by sandbox.yml".
- `NewAgentReq.skills: EntryPicks` (ids only). `prepare_create` resolves them
  to `SkillDef`s from the store and puts them into the resolved agent config,
  so `materialize_plan` writes them at create. The sandbox file is written
  with `written` = the skill paths created.

### Apply (running or stopped sandbox)

1. Generate with `SkillsGenerator::generate_all` for the sandbox's agent with
   the effective skills and the sandbox's prompt (from its saved request).
2. Keep only skill-bearing files: `*/skills/*/SKILL.md`, `cursor/rules/nanosb-*.mdc`,
   and the whole-file cases `goose/.goosehints`, `aider/CONVENTIONS.md`.
   Prompt files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, …) are not rewritten.
3. Write each through `merged_config_path` into `state/` (temp + rename);
   delete every path in `written` that is no longer produced; never delete
   anything not in `written`. Save the new `written` and `applied_hashes`.
4. Running sandbox → confirm dialog:
   "Restart <name> to load N skill changes? The agent restarts and continues
   your last conversation. Text typed in the terminal and not sent is lost."
   [Later] [Restart now]. Restart now runs the existing restart (steps view,
   resume). Later sets `restart_pending`; the section shows
   "Restart to load changes" until the sandbox next starts.
   Stopped sandbox → no dialog; notice "Loads on next start".
5. Any write error → nothing half-applied is left as current: the dialog
   offers Recreate (existing recreate path) and names the error.

### UI

- **Rail:** "Skills" after Environment (`ViewKey` `skills`).
- **Skills page** `nsb-skills`: rows (name, description, source chip,
  Default switch, Update chip, Edit, Delete), bulk select via `bulk.ts`,
  toolbar: Add skills, New skill, Refresh catalog.
- **Add skills sheet** `nsb-skill-add-sheet`: search; tabs Installed /
  Catalog / Import; checkboxes keep across tabs; footer "Add N skills".
  From the page it adds to the store; from a sandbox it adds to the store
  (if needed) and picks for that sandbox. Each failure is named in the one
  result notification; the rest are added.
- **Skill editor** `nsb-skill-dialog`: name, description, when to use,
  allowed tools, paths, body; `allowed_tools` shown with a caution note.
- **Side panel section** in `nsb-ws-drawer` below Changed files:
  "Skills · N", "+ Add skills", rows with checkbox, staged-change bar
  "N changes not applied  [Discard] [Apply…]", "Restart to load changes".
  The drawer tab and New sandbox group reuse one picker
  `nsb-skill-picker`.
- Kit controls only, `nsb-row` rule, `notify()` for results; sketches first
  in `desktop/design/sketches/index.html`.

### Interop

- Import sandbox.yml: each `skills:` name → existing store entry by name, or
  fetched from the catalog and added; picked for the sandbox. Unknown names
  are listed in the import result.
- Export to `sandbox.yml` is out of scope until the app has an export.

## Left to the builder

Exact copy beyond the strings above, layout details within the sketches,
catalog fetch concurrency, the debounce of the search box.
