# Skills store Implementation Plan

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0. The checkboxes below were not ticked as the work went.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Manage agent skills in Nanosandbox Desktop like Secrets and Environment: a Skills store page, multi-add from catalogs, per-sandbox picks in the side panel, and Apply that updates files then restarts only after the user confirms.

**Architecture:** The store lives in the desktop Rust core (`skill_store.rs`, content files under `$NANOSB_HOME/desktop/skills/`). The sandbox crate gains a catalog list/fetch API. Skill files are generated with the existing `SkillsGenerator` and written into the sandbox's read-write `state/` folder, so a running VM sees them at once; a manifest records what the app wrote.

**Tech Stack:** Rust (Tauri 2, ts-rs), Lit + `@nanosandbox/ui`, Vitest, Playwright.

**Spec:** `docs/superpowers/specs/2026-12-14-skills-store-design.md`

**Branch:** `claude/skills-store`, cut from `claude/desktop-ui-tauri-design-8b02b8` at 791dbd6.

## Global Constraints

- Skill name: `^[a-z0-9][a-z0-9-]{0,63}$`, unique in the store.
- Skill body ≤ 256 KiB (`MAX_AGENT_CONFIG_FILE_BYTES`).
- Catalog cache `$NANOSB_HOME/desktop/skills-catalog.json`, stale after 24 h.
- Store content `$NANOSB_HOME/desktop/skills/<id>/SKILL.md`; per sandbox `$NANOSB_HOME/desktop/sandbox-skills/<sandbox>.json` v1.
- Never delete a file in `state/` that is not in the sandbox's `written` manifest.
- Never rewrite prompt files (`CLAUDE.md`, `AGENTS.md`, `GEMINI.md`, `CRUSH.md`, `nanosandbox-agent.mdc`); whole-file cases are only `goose/.goosehints` and `aider/CONVENTIONS.md`.
- Restart only after the confirm dialog's "Restart now". Dialog title: `Restart <name> to load <N> skill changes?`
- Tests never write into the real `$HOME/.nanosandbox` (temp HOME).
- Desktop UI rules: `.claude/skills/nanosandbox-desktop-ui/SKILL.md` (sketch first, kit controls, `nsb-row`, `notify()`, §3a alignment).
- Docs move with each task (`docs/desktop.md`, AGENTS.md sources-of-truth row, `docs/web-docs-pending/desktop/`).

## Review Focus

- Agent with its own skills in `state/.claude/skills/<x>` → Apply never deletes them (manifest only).
- Two skills added at once where one catalog download fails → the other is added; one notification names the failure.
- Apply while the sandbox is stopped → files written, no dialog, starts with them.
- Goose/Aider: removing the last skill rewrites `.goosehints` / `CONVENTIONS.md` without skills, not deletes the prompt.
- Catalog offline → cached list shown with its date; create still works (no network needed).

---

### Task 1: Catalog list and fetch in the sandbox crate

**Files:** Modify `sandbox/crates/sandbox/src/agents_registry.rs`, `sandbox/crates/sandbox/src/lib.rs`.

**Interfaces — Produces:**
- `pub struct CatalogSkill { pub name: String, pub description: String, pub tags: Vec<String>, pub source: CatalogSource, pub url: Option<String>, pub local_path: Option<String> }`
- `pub enum CatalogSource { Nanosandbox, Public }`
- `AgentsRegistryClient::list_catalog(&self) -> Vec<CatalogSkill>` (local index + both remote catalogs, local first, deduped by name)
- `AgentsRegistryClient::fetch_catalog_skill(&self, skill: &CatalogSkill) -> Result<SkillDef, String>`
- `pub fn parse_skill_markdown(name: &str, content: &str) -> Result<SkillDef, String>` (make public)

- [ ] Test `list_catalog_merges_and_dedupes`: local index with `tdd`, catalog JSON fixtures (via the existing URL env overrides pointing at a local test server or file) with `tdd` + `git-workflow` → two entries, `tdd` source Nanosandbox.
- [ ] Test `fetch_catalog_skill_reads_local_path`: entry with `local_path` → `SkillDef.content` equals the file body.
- [ ] Implement by extracting the body of `load_remote_skill_catalog` and the two `resolve_*_from_catalog_entry` helpers; `resolve_skill` keeps its behaviour.
- [ ] `cargo test -p sandbox agents_registry` passes; commit `feat(sandbox): list and fetch skill catalog entries`.

### Task 2: Skill store (desktop core)

**Files:** Create `desktop/src-tauri/src/skill_store.rs`, `skill_store_tests.rs`; modify `settings_store.rs` (`skills.entries`), `lib.rs`, `validation.rs` (+ `desktop/src/validation.ts`, `desktop/tests/validation-cases.json` for kind `skill-name`).

**Interfaces — Produces:**
- `SkillEntry { id, name, description, source: SkillSource, default: bool, content_hash: String, changed_ms: u64 }` (ts-rs)
- `SkillSource = Catalog { catalog: String, url: Option<String> } | Custom | Imported { from: String }`
- `SkillInput { id: Option<String>, name, description, when_to_use, allowed_tools: Vec<String>, paths: Vec<String>, body: String, default: bool }`
- `list(&SettingsStore) -> Vec<SkillEntry>`; `save(&SettingsStore, home, SkillInput) -> Result<SkillEntry, ApiError>`; `add_def(&SettingsStore, home, SkillDef, SkillSource) -> Result<SkillEntry, ApiError>`; `content(home, id) -> Result<SkillDef, ApiError>`; `delete(&SettingsStore, home, id) -> Result<(), ApiError>`; `set_default(&SettingsStore, id, bool)`
- `effective(entries: &[SkillEntry], picks: &EntryPicks) -> Vec<&SkillEntry>`

- [ ] Tests: `rejects_bad_name` (`"Bad Name"`, `""`, 65 chars → error with the validation message), `rejects_duplicate_name`, `rejects_body_over_256k`, `save_writes_content_and_hash`, `edit_of_catalog_skill_becomes_custom`, `delete_removes_folder`, `effective_defaults_minus_excluded_plus_picked`.
- [ ] Implement; content written temp+rename; ids from the same generator `entry_store` uses.
- [ ] `cargo test -p nanosb-desktop skill_store` + clippy; commit `feat(desktop): skill store`.

### Task 3: Catalog cache and IPC commands

**Files:** Create `desktop/src-tauri/src/commands/skills.rs`; modify `commands/mod.rs`, `lib.rs` (register).

**Interfaces — Produces (tauri commands):**
- `skills_list() -> Vec<SkillEntry>`; `skill_get(id) -> SkillDetail { entry, body, when_to_use, allowed_tools, paths }`; `skill_save(input) -> SkillEntry`; `skill_delete(id) -> SkillDeleteResult { sandboxes_updated: Vec<String> }`; `skill_set_default(id, on)`
- `skills_catalog(refresh: bool) -> CatalogList { items: Vec<CatalogItem>, fetched_ms: u64, offline: bool }`, `CatalogItem { name, description, tags, source, installed_id: Option<String>, update_available: bool }`
- `skills_add(items: Vec<AddSkill>) -> Vec<AddSkillResult>` where `AddSkill = Catalog { name } | Installed { id } | File { path }`, `AddSkillResult { key, ok: Option<SkillEntry>, error: Option<String> }` — each item independent.
- `skills_import_scan(path) -> Vec<ImportCandidate { path, name, error: Option<String> }>` (a `SKILL.md`, or a folder whose subfolders hold `SKILL.md`)
- `skill_update(id) -> SkillEntry` (refetch, replace, keep id)

- [ ] Tests: `add_many_partial_failure` (one bad catalog name → that result has error, others ok), `catalog_cache_used_when_fresh`, `catalog_offline_returns_cache_flag`, `import_scan_folder_lists_each_skill`, `update_available_when_hash_differs`.
- [ ] Commit `feat(desktop): skill commands and catalog cache`.

### Task 3b: User-managed catalog sources

Spec: "Catalog sources (added 2026-12-14)".

**Files:** Modify `sandbox/crates/sandbox/src/agents_registry.rs` (a list of sources instead of two fixed URLs), `desktop/src-tauri/src/commands/skills.rs`, `skill_store.rs` / `settings_store.rs` (`skills.catalogs`), `validation.rs` + `validation.ts` + `validation-cases.json` (kind `catalog-url`).

**Interfaces — Produces:**
- sandbox: `CatalogSourceConfig { id: String, name: String, url: String, base_url: Option<String> }`; `AgentsRegistryClient::with_sources(Vec<CatalogSourceConfig>) -> Self`; `CatalogSkill.source` becomes the source id (`String`); `list_catalog_with_errors` errors keyed by source id; built-in defaults unchanged for `resolve_skill` / CLI.
- desktop: `CatalogSourceEntry { id, name, url, base_url, enabled, builtin, count: Option<u32>, last_error: Option<String>, fetched_ms }`; commands `skill_catalogs() -> Vec<CatalogSourceEntry>`, `skill_catalog_save(input: CatalogSourceInput { id: Option<String>, name, url, base_url: Option<String> }) -> CatalogSourceEntry` (fetches once; refuses on failure), `skill_catalog_set_enabled(id, on)`, `skill_catalog_delete(id)` (custom only); `CatalogItem` gains `source_id`, `source_name`.

- [ ] Tests: `builtins_always_present_and_not_deletable`, `custom_source_both_formats_parse` (Nanosandbox and public shapes, wrapped `{skills}`), `save_refuses_unreachable_or_bad_json`, `url_rule` (`http://example.com` refused, `http://localhost:8080/x.json` ok, `https://…` ok), `disabled_source_not_listed`, `same_name_two_sources_two_rows`, `removed_source_keeps_installed_skill`, `failed_refresh_retried_on_next_refresh_even_if_fresh` (carried from Task 3 re-review), `cli_resolve_unchanged` (default client still resolves via built-ins).
- [ ] Docs: docs/desktop.md (catalog sources), registries/README.md (catalog formats a custom source must serve).
- [ ] Commit `feat(desktop): user-managed skill catalog sources`.

### Task 4: Skills page and Add skills sheet (UI)

Also: the **Catalogs…** sheet (list, switch, Add catalog with check, Remove custom) and the source filter + source chip in the Add skills sheet's Catalog tab (spec "Catalog sources").

**Files:** Sketch in `desktop/design/sketches/index.html` first (page, sheet, editor); create `desktop/src/components/{nsb-skills,nsb-skill-add-sheet,nsb-skill-dialog}.ts`; modify `nsb-rail.ts` (`ViewKey` `"skills"`, after Environment), `shell-pages.ts`; parity screenshots in `desktop/design/parity/`.

- [ ] Vitest: sheet keeps checked items across tabs and labels the button `Add 3 skills`; editor shows the name rule message; page Default switch calls `skill_set_default`.
- [ ] Playwright (`desktop/e2e/skills.spec.ts`, IPC stub): add 2 catalog + 1 import → 3 rows, one notification; one failure → 2 rows + notification naming the failed one; bulk delete.
- [ ] `npm --prefix desktop test`, `run build`, `test:e2e`; commit `feat(desktop): Skills page and multi-add sheet`.

### Task 5: Per-sandbox picks and create delivery

**Files:** Create `desktop/src-tauri/src/sandbox_skills.rs` (+ tests); modify `new_agent.rs` (`NewAgentReq.skills: EntryPicks`, `#[serde(default)]`), `commands/agents.rs` (`prepare_create`), `crates/host/src/agent/plan.rs` (extract `pub fn resolved_or_default(config) -> ResolvedAgentConfig` from `deploy_plan_with_workspace`, unchanged behaviour).

**Interfaces — Produces:**
- `SandboxSkills { version: u32, picks: EntryPicks, written: Vec<String>, applied_hashes: BTreeMap<String,String>, restart_pending: bool, applied_ms: u64 }`; `load(home, sandbox)`, `save(home, sandbox, &SandboxSkills)`
- `skill_paths(files: &[ConfigFile]) -> Vec<ConfigFile>` — filter per the Global Constraints.

- [ ] Tests: `create_with_picked_skill_writes_skill_file` (temp home, claude → `state/.claude/skills/tdd/SKILL.md` exists, manifest lists it), `create_needs_no_network` (catalog URLs pointed at an unroutable address; create succeeds), `resolved_or_default_matches_previous` (prompt, permissions unchanged), `skill_paths_drops_prompt_files`.
- [ ] Commit `feat(desktop): pick skills when creating a sandbox`.

### Task 6: Apply with confirmed restart

**Files:** Modify `sandbox_skills.rs` (`apply`), `commands/skills.rs` (`sandbox_skills_get`, `sandbox_skills_apply`), `commands/start.rs` / `restart.rs` (clear `restart_pending` when the sandbox starts after `applied_ms`).

**Interfaces — Produces:**
- `sandbox_skills_get(sandbox) -> SandboxSkillsView { managed: bool, supported: bool, effective: Vec<SkillEntry>, picks, pending_changes: u32, restart_pending: bool, readonly_files: Vec<String> }`
- `sandbox_skills_apply(sandbox, picks) -> ApplyResult { written: u32, removed: u32, running: bool }` (errors → `ApiError` naming the path)

- [ ] Tests: `apply_removes_only_manifest_files` (a foreign `state/.claude/skills/mine/SKILL.md` survives), `apply_goose_rewrites_hints_without_skills`, `apply_stopped_sets_no_restart_pending`, `start_clears_restart_pending`, `unsupported_agent_reports_supported_false` (oh-my-claude).
- [ ] Commit `feat(desktop): apply skill changes to a sandbox`.

### Task 7: Side panel section, drawer tab, New sandbox group

**Files:** Sketch first; create `desktop/src/components/nsb-skill-picker.ts`; modify `nsb-ws-drawer.ts` (section below Changed files), `nsb-sandbox-drawer.ts` (tab "Skills"), `nsb-new-agent.ts` (group "Skills" after Secrets & variables).

- [ ] Behaviour: ticks stage changes; bar `N changes not applied [Discard] [Apply…]`; Apply on a running sandbox → `confirm-dialog` with the Global Constraints title and body "The agent restarts and continues your last conversation. Text typed in the terminal and not sent is lost." buttons Later / Restart now → existing restart; Later → "Restart to load changes"; stopped → `notify` "Loads on next start"; apply error → dialog offering Recreate.
- [ ] Vitest for the picker staging; Playwright: Apply → dialog → Restart now calls restart; Later shows the pending line; unsupported agent shows "This agent can't use skills yet".
- [ ] Commit `feat(desktop): skills in the sandbox panel and New sandbox sheet`.

### Task 8: sandbox.yml import mapping and docs

**Files:** Modify `desktop/src-tauri/src/import.rs` (names → store entries, fetched when missing, picked; unknown names in the import result); `docs/desktop.md` (Skills), AGENTS.md sources-of-truth row, `registries/README.md`, `docs/web-docs-pending/desktop/`.

- [ ] Tests: `import_maps_known_and_fetches_missing`, `import_reports_unknown_skill`.
- [ ] Full gate: `cargo test -p nanosb-desktop` (temp HOME), clippy, `npm --prefix desktop test`, build, `test:e2e` (chromium + webkit); commit `feat(desktop): map sandbox.yml skills to the store` and `docs(desktop): skills store`.

### After the plan

Live check on a real VM (Claude and Goose): Apply while running → Restart now → the agent lists the new skill; Later → next Start loads it.

## Follow-ups after the final review (2026-12-14)

All tasks are done (branch `claude/skills-store`). Left open on purpose:

- **Security — Apply race:** writes/deletes under the guest-writable `state/` re-resolve paths by name; a guest swapping a folder for a link during an Apply can redirect a fixed-name file (`SKILL.md`, `nanosb-*.mdc`, `.goosehints`, `CONVENTIONS.md`). Fix: `openat`/`renameat`/`unlinkat` from an `O_DIRECTORY|O_NOFOLLOW` handle (`cap-std` / `rustix`).
- **Security — `materialize_plan` (pre-existing, `crates/host`):** on a recreate that keeps `state/`, non-skill config files (MCP configs, `CLAUDE.md`, `settings.json`) are written through links. Harden in `crates/host` so the CLI, TUI and desktop share the fix; state the CLI impact.
- **Release note:** the CLI now refuses `http://` skill URLs except `localhost`/`127.0.0.1`, and fetches a `.md` `sourceUrl` on any https host directly. Add the `NANOSB_SKILLS_*` env vars to the web docs env page.
- **Minor:** a managed sandbox whose agent can't be determined shows "This agent can't use skills yet" instead of the Apply refusal message.
- **Minor:** `import.rs` `recreate_check` skips the link check when the previous record is damaged; use `load_for_recreate` there.
- **Minor:** an old app-created headless Goose/Aider record whose saved request names no known agent is regenerated with an empty prompt.
- **Not verified live:** Apply + Restart now / Later on a real VM (Claude and Goose); the plan's "After the plan" check.
