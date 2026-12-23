# Secrets and Environment as stores — Implementation Plan

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0. The checkboxes below were not ticked as the work went.

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Turn the desktop's Secrets and Environment pages into stores of reusable entries (default for all sandboxes, or picked per sandbox), replacing per-sandbox typed variables and runtime in-memory secrets.

**Architecture:** A new Rust module `entry_store` owns both entry lists (`settings.json` `env.entries` / `secrets.entries`, secret values in the encrypted secret store as `secret:<id>`) and the rule that computes a sandbox's effective entries from its picks. The existing `EnvLayers { app, sandbox }` stays the interface into `new_agent::agent_env`: `app` = default entries, `sandbox` = picked entries, so the merge order and `agent_env` itself do not change. Sandbox files move to version 2 (`picks` instead of `vars`); a one-time migration converts existing data. The UI gets two store pages and one picker shared by the New sandbox sheet and the sandbox panel.

**Tech Stack:** Rust (Tauri 2 core, serde, ts-rs), Lit + kit `@nanosandbox/ui`, Vitest + happy-dom, Playwright (chromium + webkit).

**Spec:** `docs/superpowers/specs/2026-12-12-secret-and-env-store-design.md`

## Global Constraints

- Desktop only: TUI, CLI, SDKs, protocol, `sandbox.yml`, Import sandbox.yml, Settings → Provider keys unchanged.
- No secret value in any plain file, DTO toward the WebView, log or notification. Secret values cross IPC only UI → Rust.
- Variable names: `env_vars::check_name` (`^[A-Za-z_][A-Za-z0-9_]{0,127}$`, reserved names refused); values: `env_vars::check_value` (≤ 32 KiB, no NUL).
- Merge order (later wins): default entries → provider keys → env file → picked entries → `--use-env`.
- A sandbox never gets two entries for one variable (across both stores).
- Files written atomically, mode 0600 (`env_vars::write_atomic`); `settings.json` stays `version: 1`.
- Migration marker `$NANOSB_HOME/desktop/store.migrated`, written last.
- UI: sketch first (`desktop/design/sketches/index.html`), kit components only, row rule, `notify()` / `notifyError()`, parity pairs re-captured and `desktop/design/parity/README.md` kept current.
- Tests never write into the real `$HOME/.nanosandbox` (run desktop Rust tests with `HOME` set to a temp dir).
- Docs in the same change: `docs/desktop.md`, `docs/web-docs-pending/desktop/*`, `AGENTS.md` sources-of-truth rows for env vars, secret store and notifications/secrets.

## Review Focus

1. A secret entry whose value is gone from the store (store reset): creating or recreating a sandbox that uses it is refused naming the entry; it never starts without it. → Task 2 test `create_refuses_a_secret_entry_without_a_value`.
2. Renaming an entry (Name or Variable) keeps every sandbox's reference (ids), and a Variable change that would give a sandbox two entries is refused naming it. → Task 1 test `rename_keeps_ids`, Task 2 test `variable_change_refused_when_a_sandbox_would_get_it_twice`.
3. Migration that fails half-way (secret store write error) leaves the old data usable and reruns next launch; no value lost. → Task 3 test `failed_migration_keeps_old_data_and_reruns`.
4. Import .env whose names already exist as entries: *Keep* / *Replace* per row, secret-looking names routed to Secrets. → Task 4 test `import_routes_secret_names_and_respects_keep`.
5. Deleting an entry used by sandboxes: confirm lists them; their next recreate runs without it and their panel says changed. → Task 2 test `delete_marks_users_pending`, Task 5 e2e `delete_in_use_confirm_names_sandboxes`.

---

### Task 1: `entry_store` — entries, rules, effective set

**Files:**
- Create: `desktop/src-tauri/src/entry_store.rs`
- Modify: `desktop/src-tauri/src/settings_store.rs` (add `env.entries`, `secrets.entries` sections; `settings_set` patches touching them → `Conflict`, as `env.vars` today)
- Modify: `desktop/src-tauri/src/lib.rs` (module)

**Interfaces:**
- Produces:
  - `pub enum StoreKind { Env, Secret }` (serde `"env"`/`"secret"`, ts-rs)
  - `pub struct Entry { id: String, name: String, variable: String, value: Option<String> /* Env only; always None for Secret */, default: bool, changed_ms: u64 }` (ts-rs as `StoreEntry` DTO adds `missing: bool`, `used_by: Vec<String>`)
  - `pub struct EntryInput { id: Option<String>, name: String, variable: String, value: Option<String> /* Secret: None on edit = keep */, default: bool }` with redacting `Debug`/`Serialize` like `EnvInput`
  - `#[derive(Default)] pub struct EntryPicks { picked: Vec<String>, excluded: Vec<String> }` (ids, ts-rs)
  - `pub fn secret_account(id: &str) -> String` → `"secret:<id>"`
  - `pub fn list(settings, kind) -> Vec<Entry>`
  - `pub fn save(settings, store: &dyn SecretStore, kind, input: EntryInput, users: &dyn Fn(&str) -> Vec<String>) -> Result<Entry, ApiError>`
  - `pub fn delete(settings, store, kind, ids: &[String]) -> Result<(), ApiError>`
  - `pub fn effective(env: &[Entry], secrets: &[Entry], picks: &EntryPicks) -> Effective { defaults: Vec<&Entry>, picked: Vec<&Entry> }`
  - `pub fn tick(env, secrets, picks: &mut EntryPicks, id: &str, on: bool)`
  - `pub fn layers(settings, store, picks) -> Result<crate::new_agent::EnvLayers, ApiError>`

- [ ] **Step 1: Write failing tests** in `entry_store.rs` `#[cfg(test)]` (in-memory `SecretStore` from `keys.rs` tests, `SettingsStore` on a temp dir):
  - `save_new_secret_puts_value_in_store_not_settings`: after `save(Secret, {name:"work-openai", variable:"OPENAI_API_KEY", value:Some("sk-1"), default:false})`, `settings.json` text has no `sk-1`, `store.get(&secret_account(&id)) == Some("sk-1")`.
  - `name_unique_per_store`: second entry named `work-openai` in Secret → `Conflict` "work-openai exists"; same name in Env → Ok.
  - `variable_checked`: `variable:"PATH"` → `Conflict` with `check_name`'s message.
  - `second_default_for_a_variable_refused`: two Secret/Env entries setting `OPENAI_API_KEY`, both `default:true` → second save `Conflict` naming the first entry.
  - `edit_secret_blank_keeps_value`: edit with `value:None` keeps the stored value and leaves `changed_ms` unchanged; an edit that changes value, variable or default raises `changed_ms`.
  - `rename_keeps_ids`: rename Name and Variable → same `id`.
  - `effective_defaults_minus_excluded_plus_picked`: env default A, secret default B, secret stored C; picks `{picked:[C], excluded:[A]}` → defaults `[B]`, picked `[C]`.
  - `pick_beats_default_for_same_variable`: default D (`OPENAI_API_KEY`), picked P (`OPENAI_API_KEY`) → defaults `[]`, picked `[P]` (D dropped for this sandbox).
  - `tick_unticks_other_entries_for_the_variable`: `tick(P, on)` with default D same variable → `excluded` contains D, `picked` contains P; `tick(D, on)` afterwards → P removed from `picked`, D removed from `excluded`.
  - `unknown_ids_in_picks_are_ignored`.
- [ ] **Step 2:** `cargo test -p nanosb-desktop entry_store` → FAIL (module missing).
- [ ] **Step 3: Implement** the interfaces above. `id`: 16 lowercase hex chars from `rand`/`getrandom` (whichever the crate already uses; else `uuid` simple). Secret value written to the store before `settings.json` (a failed settings write removes the new account).
- [ ] **Step 4:** `cargo test -p nanosb-desktop entry_store` → PASS; `cargo clippy -p nanosb-desktop --all-targets --no-deps -- -D warnings` clean.
- [ ] **Step 5: Commit** `feat(desktop): entry store for secrets and environment variables`

### Task 2: Sandboxes use picks (file v2, create, recreate, used-by)

**Files:**
- Modify: `desktop/src-tauri/src/env_vars.rs` (`SandboxEnvFile`: `version: 2`, `picks: EntryPicks` replaces `vars`; `SANDBOX_ENV_VERSION = 2`; remove `set_var`, `delete_var`, `import`, `layer`, `sandbox_account` users; `view` returns the new `SandboxEnv`; add `set_picks`, `users_of(id) -> Vec<String>`, `mark_users_pending(ids)`)
- Modify: `desktop/src-tauri/src/new_agent.rs` (`NewAgentReq.env: Vec<EnvInput>` → `picks: EntryPicks`; `/add` line unaffected)
- Modify: `desktop/src-tauri/src/commands/agents.rs` (`env_layers(app, picks)` → `entry_store::layers`), `commands/env.rs` (`recreate` reads `saved.picks`)
- Test: same files' test modules

**Interfaces:**
- Consumes: Task 1 (`EntryPicks`, `layers`, `effective`, `tick`, `save`'s `users` callback).
- Produces:
  - `SandboxEnv { sandbox, entries: Vec<PickRow>, env_file, env_file_error, pending, changed_since_start: bool, recreate_blocked }` with `PickRow { id, kind: StoreKind, name, variable, value: Option<String> /* Env only */, default: bool, ticked: bool, missing: bool }` (ts-rs)
  - `SandboxEnvStore::set_picks(&self, sandbox, picks: EntryPicks) -> Result<(), ApiError>` (sets `pending`, `changed_ms`)
  - `SandboxEnvStore::users_of(&self, settings, id) -> Vec<String>` (sandboxes whose effective set contains `id`)

- [ ] **Step 1: Failing tests:**
  - `create_uses_defaults_then_provider_keys_then_picks`: default env `FOO=1`, provider key `OPENAI_API_KEY=host`, picked secret `OPENAI_API_KEY=work` → `agent_env` gives `FOO=1`, `OPENAI_API_KEY=work`.
  - `default_loses_to_provider_key` (default secret `OPENAI_API_KEY=d`, host key `h` → `h`).
  - `create_refuses_a_secret_entry_without_a_value`: picked secret whose account is absent → `Conflict` "work-openai has no value in the secret store — set it again on the Secrets page".
  - `recreate_reads_saved_picks`.
  - `variable_change_refused_when_a_sandbox_would_get_it_twice`: sandbox picks A (`X`) and B (`Y`); editing B's variable to `X` → `Conflict` naming the sandbox.
  - `delete_marks_users_pending`: deleting a picked entry → that sandbox file `pending == true`, other sandboxes unchanged.
  - `edit_marks_users_changed_since_start`: entry `changed_ms` > sandbox applied time → `view().changed_since_start`.
  - `v1_file_loads_with_empty_picks`: `load` of a `version: 1` file returns empty `picks` and keeps `request` / `env_file` (Task 3's migration owns converting `vars`).
- [ ] **Step 2:** run `cargo test -p nanosb-desktop env_vars new_agent commands::` → FAIL.
- [ ] **Step 3: Implement.** `entry_store::save` gets `users` = `SandboxEnvStore::users_of` for the Variable-change check; `delete` calls `mark_users_pending` first.
- [ ] **Step 4:** `cargo test -p nanosb-desktop` (HOME temp) → PASS; clippy clean.
- [ ] **Step 5: Commit** `feat(desktop): sandboxes use entries they pick from the stores`

### Task 3: One-time migration

**Files:**
- Create: `desktop/src-tauri/src/entry_migrate.rs`
- Modify: `desktop/src-tauri/src/lib.rs` (run at startup before the UI loads env, after the secret store opens; failure → one `notify` error toast + bell, app continues on old data where readable)

**Interfaces:**
- Consumes: Tasks 1–2.
- Produces: `pub fn migrate(home: &Path, settings: &SettingsStore, store: &dyn SecretStore, sandboxes: &SandboxEnvStore) -> Result<MigrateReport, String>`; `MigrateReport { env: usize, secrets: usize, sandboxes: usize }`; marker `desktop/store.migrated`.

- [ ] **Step 1: Failing tests** (fixtures: app-wide plain `FOO`, app-wide secret `TOKEN` in `env:TOKEN`; sandbox `a` own plain `BAR=1`, own secret `KEY` in `sandbox:a:KEY`; sandbox `b` own secret `KEY` with a different value; sandbox `c` own plain `BAR=1`):
  - `migration_keeps_every_sandboxs_env`: for `a`, `b`, `c` the `agent_env` result (with fixed host keys incl. `TOKEN` as a provider key) is equal before and after.
  - `app_vars_become_defaults`, `own_vars_become_picked_entries`.
  - `equal_variable_and_value_share_one_entry` (`BAR=1` for `a` and `c` → one Env entry `BAR`).
  - `different_values_get_sandbox_suffixed_names` (`KEY (a)`, `KEY (b)`).
  - `old_accounts_removed_after_success`, `marker_written_last` (inject a failure at the sandbox-file step → no marker, old accounts present).
  - `failed_migration_keeps_old_data_and_reruns` (store `set` fails once → `Err`, old data intact; second run succeeds).
  - `second_run_is_a_no_op` (marker present).
- [ ] **Step 2:** `cargo test -p nanosb-desktop entry_migrate` → FAIL.
- [ ] **Step 3: Implement** in the spec's write order: entries + values → `settings.json` (lists added, `env.vars` removed) → sandbox files v2 → delete `env:*` / `sandbox:*:*` accounts → marker.
- [ ] **Step 4:** PASS + clippy.
- [ ] **Step 5: Commit** `feat(desktop): move existing variables into the stores once`

### Task 4: IPC commands, palette `/env`, removal of runtime secrets

**Files:**
- Modify: `desktop/src-tauri/src/commands/env.rs` (replace `env_vars_get`, `env_var_set`, `env_var_delete`, `env_import_*`, `sandbox_env_set`, `sandbox_env_delete`, `sandbox_env_import_apply`)
- Delete: `desktop/src-tauri/src/commands/secrets.rs` (and its registrations in `lib.rs` / `commands/mod.rs`)
- Modify: `desktop/src-tauri/src/commands/workspace.rs` (`env_list`, `env_set` for `/env`)
- Modify: `desktop/src-tauri/src/env_vars.rs` (import preview gains `kind` per row)
- Regenerate: `desktop/src/ipc/bindings/*` (`cargo test -p nanosb-desktop`), update `desktop/src/ipc/client.ts`, `desktop/e2e/support/ipc-stub.ts`

**Interfaces:**
- Produces (Tauri commands, TS wrappers same names in camelCase):
  - `store_list(kind) -> StoreList { entries: Vec<StoreEntry>, store: String }`
  - `store_save(kind, input: EntryInput) -> StoreList`
  - `store_delete(kind, ids: Vec<String>) -> StoreList`
  - `store_import_preview(path) -> EnvImportPreview` (rows gain `kind: StoreKind`, `looks_secret` → `Secret`)
  - `store_import_apply(path, picks: Vec<EnvImportPick /* + kind */>) -> ImportResult { env: StoreList, secrets: StoreList }`
  - `sandbox_env_get(name) -> SandboxEnv` (Task 2 shape), `sandbox_picks_set(name, picks: EntryPicks) -> SandboxEnv`
  - `pane_env_list(id) -> Vec<EnvVar>` (effective set, secrets masked), `pane_env_set(id, key, value)` per spec `/env` rule.

- [ ] **Step 1: Failing tests:**
  - `import_routes_secret_names_and_respects_keep`: file `API_KEY=x\nHOST=h`, existing Env entry `HOST` with *Keep* → Secrets gains `API_KEY`, Env `HOST` unchanged.
  - `env_set_creates_a_sandbox_entry_and_picks_it`: `/env KEY=v` in pane of `a` with default `KEY` entry → new secret entry `KEY (a)` (name `KEY` taken), picked, default excluded for `a`; second `/env KEY=w` updates `KEY (a)` only.
  - `env_set_never_edits_a_shared_entry`: entry `KEY (a)` also picked by `b` → `/env KEY=w` in `a` creates `KEY (a, 2)`, picks it for `a` only; `b` unchanged.
  - `no_secret_value_in_any_dto`: serialize every new DTO from a fixture with secret `sk-1`; JSON contains no `sk-1`.
- [ ] **Step 2:** FAIL.
- [ ] **Step 3: Implement**; delete runtime secrets commands; `/env` help text updated in `nanosb-commands` only if its description mentions "secret variable" (check `HELP_ENTRIES`; TUI behavior unchanged).
- [ ] **Step 4:** `cargo test -p nanosb-desktop`, clippy, `npm --prefix desktop test` (bindings compile) → PASS.
- [ ] **Step 5: Commit** `feat(desktop): store commands; runtime secrets leave the desktop`

### Task 5: Secrets and Environment pages

**Files:**
- Modify sketch: `desktop/design/sketches/index.html` (Secrets store page + Add/Edit dialog; Environment page without Type column, with Default + Used by; delete-in-use confirm)
- Create: `desktop/src/components/nsb-store-page.ts` (shared table + dialogs, `kind` property)
- Rewrite: `desktop/src/components/nsb-secrets.ts`, `nsb-environment.ts` (thin wrappers over `nsb-store-page`); trim `nsb-env-editor.ts` to the import preview if still used
- Tests: `desktop/tests/nsb-store-page.test.ts` (replaces `nsb-secrets.test.ts`, `nsb-environment.test.ts`), `desktop/e2e/{secrets,env}.spec.ts`, parity captures

**Interfaces:**
- Consumes: Task 4 commands.
- Produces: `<nsb-store-page kind="secret|env">`; columns checkbox / Name / Variable / Value (env only; secrets show `••••••••` or *Value missing*) / Default (`nsb-switch`, saves on toggle) / Used by (count, tooltip lists names) / Edit / Delete. Head: "N secrets · M default" (env: "N variables · M default"), **Import .env file**, **Add secret** / **Add variable**. Empty state copy from spec.

- [ ] **Step 1: Sketch** the screens; capture sketch parity images.
- [ ] **Step 2: Failing Vitest:** dialog fields (Name, Variable defaulting to Name while untouched, Value password for secret / text for env, Default switch); secret value never rendered; toggling Default calls `storeSave` and a refused second default shows `notifyError` and reverts; delete of an in-use entry opens the danger confirm naming the sandboxes; bulk delete one notification.
- [ ] **Step 3:** FAIL → implement → PASS (`npm --prefix desktop test`).
- [ ] **Step 4: e2e** `secrets.spec.ts` (add, edit blank keeps, default toggle, delete in use → `delete_in_use_confirm_names_sandboxes`) and `env.spec.ts` (add, import with routing to Secrets); run `npm --prefix desktop run test:e2e -- --project=chromium` and `--project=webkit` → PASS; parity `NSB_PARITY=1` for secrets/env pairs; README differences list updated.
- [ ] **Step 5: Commit** `feat(desktop): Secrets and Environment pages are stores`

### Task 6: Picker in New sandbox sheet, sandbox panel and drawer

**Files:**
- Modify sketch: New sandbox sheet *Environment* section → picker; sandbox panel Env sheet → picker; drawer Env tab → effective list
- Create: `desktop/src/components/nsb-entry-picker.ts`
- Modify: `nsb-new-agent.ts` (sends `picks`), `nsb-panel-env.ts`, `nsb-drawer-env.ts` (uses `paneEnvList`), `desktop/src/new-agent.ts`/`palette.ts` if they build `env`
- Tests: `desktop/tests/nsb-entry-picker.test.ts`, update `nsb-new-agent*.test.ts`, `desktop/e2e/new-agent.spec.ts`, `workspace.spec.ts` (panel)

**Interfaces:**
- Consumes: Task 1 `tick` semantics (mirrored in TS for instant feedback, Rust is authoritative on save), Task 4 commands.
- Produces: `<nsb-entry-picker .rows=${PickRow[]} .picks=${EntryPicks} @change=${CustomEvent<EntryPicks>}>`: two groups Secrets / Environment; row = checkbox, Name, Variable, value (env), "default" tag; ticking an entry unticks others for the same variable with a short inline hint "Replaces <name> for this sandbox"; links *New secret…* / *New variable…* open the store dialog and tick the result; panel shows "Saved. Applies when you recreate the sandbox." + *Apply and recreate*, and "Changed since start" when `changed_since_start`.

- [ ] **Step 1: Sketch** both states; capture.
- [ ] **Step 2: Failing Vitest:** defaults pre-ticked; tick replaces same-variable entry; New secret… creates and ticks; sheet's create request carries `picks` and no values.
- [ ] **Step 3:** FAIL → implement → PASS.
- [ ] **Step 4: e2e** create a sandbox picking a stored secret (stub asserts `agent_create` gets `picks`), panel change → pending → Apply and recreate; chromium + webkit; parity pairs.
- [ ] **Step 5: Commit** `feat(desktop): choose secrets and variables per sandbox from the stores`

### Task 7: Docs and full verification

**Files:** `docs/desktop.md` (Secrets row, Environment variables section, Storage table, `/env` row, module table rows for `entry_store`, removed `commands::secrets`), `docs/web-docs-pending/desktop/usage.md` (+ any page mentioning Secret switch / Set secret), `AGENTS.md` sources-of-truth rows (env vars, secret store, the new `entry_store.rs`, `entry_migrate.rs`, `nsb-store-page.ts`, `nsb-entry-picker.ts`), release-notes line about downgrade.

- [ ] **Step 1:** `grep -rn "Set secret\|Secret switch\|sandbox:<sandbox>\|env:<NAME>\|secrets_overview\|own variables" --include='*.md' . | grep -v runtime/deps` → update every hit.
- [ ] **Step 2:** full checks: `cargo test -p nanosb-desktop` (HOME temp), `cargo clippy -p nanosb-desktop --all-targets --no-deps -- -D warnings`, `scripts/check-no-ffi.sh nanosb-desktop`, `npm --prefix ui test && npm --prefix ui run build`, `npm --prefix desktop test`, `npm --prefix desktop run build`, `npm --prefix desktop run test:e2e` → all PASS.
- [ ] **Step 3: Commit** `docs(desktop): Secrets and Environment stores`
