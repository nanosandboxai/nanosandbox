# Agent Icons and Agent Profiles Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Give each of the 11 supported code agents a profile (display name, official icon, brand colour, terminal glyph, provenance) and show the agent's coloured glyph in the TUI sidebar, tab strip and `/add` list, with a user option to turn icons off.

**Architecture:** A new registry `registries/agents/` (YAML profiles + committed, sanitised SVG/PNG icons + provenance doc) is validated in CI by a Python checker and embedded into a new `sandbox::agent_profiles` module with `include_str!` + `OnceLock` (same pattern as `sandbox/crates/sandbox/src/providers.rs`). The TUI reads profiles through one badge helper; `UiSettings.agent_icons` and `/icons on|off` control it.

**Tech Stack:** Rust 2021 (ratatui 0.30, `serde_yaml` = `yaml_serde` 0.10, `unicode-width` 0.2), Python 3.12 + PyYAML (CI checker), `rsvg-convert` (one-off PNG rasterisation, not a build dependency).

**Spec:** `docs/superpowers/specs/2026-12-23-agent-icons-design.md`

## Global Constraints

- Agent ids (exact, all 11): `claude, codex, goose, cursor, opencode, aider, gemini, crush, oh-my-openagent, oh-my-codex, oh-my-claude`.
- Icons are downloaded by hand once and committed. No runtime or build-time network fetch of icons, ever.
- SVGs must contain no `<script>`, no `on*=` attribute, no `<foreignObject>`, no `href`/`xlink:href` that is not a local `#fragment`, no `@import`, no `url(http`.
- Brand marks unmodified (no recolouring, no compositing). OpenAI Codex: use the Blossom symbol alone, no added colour. Cursor: name is "Cursor" (not "Cursor AI"); confirm current product name on cursor.com/brand before download (some locales show "Cursor is now Grok Build").
- oh-my-* agents: use an official repo logo only if the repo explicitly ships one under a compatible licence; otherwise a nanosandbox monogram badge, `kind: nanosandbox-badge`.
- `registries/models/models.json` and `provider-catalog.json` are never hand-edited.
- Every TUI change has Rust tests in `src/tui/tests.rs` (ratatui `TestBackend`).
- Docs and web docs (`nanosandboxai/nanosandbox.github.io` `content/docs/**`) are updated in the same change series.
- Conventional-commit subjects; commit only when the user has asked for it (they will approve execution of this plan, which includes its commit steps).

## Review Focus

- **Terminal width of glyphs:** a glyph rendered as 2 cells in CJK locales or some fonts shifts every tab. Expect: all glyphs have `UnicodeWidthStr::width == 1` and East-Asian-width `N` (not `A`/`W`). Test in Task 3.
- **Unknown or custom agent / `--image` panels:** `/add --image foo/bar` creates a panel whose `agent_name` has no profile. Expect: no glyph, raw name shown, no panic. Test in Task 5.
- **Narrow terminal with many tabs:** longer display names ("Oh My OpenAgent") plus glyphs overflow the tab strip. Expect: the strip still renders without panic at width 40 with 6 panels and the active tab remains visible. Test in Task 5.
- **Icons off:** `ui.agent_icons = false` must remove every glyph, including from the `/add` help text, and survive a restart. Tests in Tasks 4 and 6.
- **Settings file from an older version** (no `agent_icons` key) must load with icons on. Test in Task 4.

---

### Task 1: Download, sanitise and rasterise the official icons

**Files:**
- Create: `registries/agents/icons/<id>.svg` (11 files), `registries/agents/icons/<id>-64.png`, `registries/agents/icons/<id>-256.png`
- Create: `registries/agents/ICONS.md`

**Interfaces:**
- Produces: icon files at exactly `registries/agents/icons/{id}.svg`, `{id}-64.png`, `{id}-256.png` for every id in Global Constraints.

Candidate official sources (confirm each is the owner's own page or repo before downloading; record the exact file URL actually used):

| id | owner | where to look first |
|---|---|---|
| claude | Anthropic | anthropic.com newsroom media assets / press kit; code.claude.com |
| codex | OpenAI | openai.com/brand (Blossom symbol) |
| goose | Block | github.com/block/goose repo assets / docs site |
| cursor | Anysphere | cursor.com/brand (2D app icon / logo) |
| opencode | SST | github.com/sst/opencode repo / opencode.ai |
| aider | Aider | github.com/Aider-AI/aider repo (`aider/website/assets`) |
| gemini | Google | github.com/google-gemini/gemini-cli repo / Gemini brand resources |
| crush | Charm | github.com/charmbracelet/crush repo assets |
| oh-my-openagent | code-yeongyu | github.com/code-yeongyu/oh-my-openagent `.github/assets` |
| oh-my-codex | Yeachan-Heo | github.com/Yeachan-Heo/oh-my-codex |
| oh-my-claude | Yeachan-Heo | github.com/Yeachan-Heo/oh-my-claudecode |

- [ ] **Step 1: List the files to download** — for each id write the exact source URL, file name and size into a scratch table and show it to the user for confirmation before downloading (safety rule: downloads are confirmed with name, source, size).
- [ ] **Step 2: Download into an empty scratch directory** (not the repo), one file per id. Where only a PNG exists, keep the PNG as the master and skip SVG for that id (record `format: png` in Task 2).
- [ ] **Step 3: Sanitise SVGs** — remove metadata, comments, `<script>`, event attributes, external refs; keep geometry and colours unchanged. Square `viewBox` only by padding, never by cropping or scaling the mark unevenly.
- [ ] **Step 4: Draw monogram badges** for any oh-my-* id without a usable official logo: 64×64 `viewBox`, rounded square `rx=12`, fill `#FF6B6B` (nanosandbox brand red), white text: `OA` (oh-my-openagent), `OX` (oh-my-codex), `OC` (oh-my-claude), system sans font converted to paths.
- [ ] **Step 5: Rasterise** each SVG: `rsvg-convert -w 64 -h 64 icons/<id>.svg -o icons/<id>-64.png` and `-w 256 -h 256` for `-256.png`.
- [ ] **Step 6: Write `ICONS.md`** — table `id | file | owner | source URL | retrieved (date) | kind (official/community/nanosandbox-badge) | terms URL`, then this notice verbatim:

  > All product names, logos and brands are property of their respective owners. They are used in Nanosandbox only to identify which code agent a sandbox runs. Their use does not imply endorsement by, or affiliation with, their owners. To request removal or a change, open an issue at github.com/nanosandboxai/nanosandbox.

- [ ] **Step 7: Copy into the repo and commit**

```bash
git add registries/agents/icons registries/agents/ICONS.md
git commit -m "feat(registries): add official code-agent icons with provenance"
```

### Task 2: Agent profile registry, schema and CI checker

**Files:**
- Create: `registries/agents/agents.yaml`, `registries/agents/agents.schema.json`
- Create: `scripts/agents/check_icons.py`, `scripts/agents/test_check_icons.py`
- Modify: `.github/workflows/ci.yml` (new `agents` job next to `models`, ~L346)

**Interfaces:**
- Consumes: Task 1 icon paths.
- Produces: `agents.yaml` with top-level `version: 1` and `agents:` list; each entry has keys `id` (str), `display_name` (str), `vendor` (str), `homepage` (https URL), `color` (`"#RRGGBB"` or `null` = use theme text colour), `glyph` (str, one char), `icon` (path relative to `registries/agents/`), `icon_source: {url, retrieved (YYYY-MM-DD), kind: official|community|nanosandbox-badge, terms}`.

Values (display names and glyphs are fixed here; `color` from the owner's brand page, `null` where the brand is monochrome or forbids colouring):

| id | display_name | vendor | glyph | color |
|---|---|---|---|---|
| claude | Claude Code | Anthropic | ✻ U+273B | `#D97757` |
| codex | Codex | OpenAI | ❂ U+2742 | `null` |
| goose | Goose | Block | ⟁ U+27C1 | `null` |
| cursor | Cursor | Anysphere | ⬢ U+2B22 | `null` |
| opencode | OpenCode | SST | ⎔ U+2394 | `null` |
| aider | Aider | Aider | ⊛ U+229B | brand green from aider.chat |
| gemini | Gemini CLI | Google | ✦ U+2726 | `#4796E3` (confirm) |
| crush | Crush | Charm | ⬟ U+2B1F | Charm purple (confirm) |
| oh-my-openagent | Oh My OpenAgent | code-yeongyu | ⏣ U+23E3 | `#FF6B6B` |
| oh-my-codex | Oh My Codex | Yeachan-Heo | ✧ U+2727 | `#FF6B6B` |
| oh-my-claude | Oh My ClaudeCode | Yeachan-Heo | ✶ U+2736 | `#FF6B6B` |

- [ ] **Step 1: Write failing tests** in `scripts/agents/test_check_icons.py` (pytest), each building a temp registry dir:
  - `test_repo_registry_passes` — `check(Path("registries/agents")) == []`.
  - `test_rejects_script_tag` — an SVG with `<script>` → errors contains `"script"`.
  - `test_rejects_event_handler` — `<path onload="x"/>` → error.
  - `test_rejects_external_href` — `<use href="https://x/y.svg#a"/>` → error; `href="#a"` → no error.
  - `test_rejects_foreign_object` and `test_rejects_css_import`.
  - `test_ids_match_agent_defaults` — missing id vs `config/agent_defaults.yaml` → error naming the id.
  - `test_ids_match_models_json` — same against `registries/models/models.json` `agents` keys.
  - `test_png_sizes` — a 63×64 `-64.png` → error.
  - `test_duplicate_glyph` — two entries with the same glyph → error.
- [ ] **Step 2: Run** `python3 -m pytest scripts/agents -q` — expected FAIL (module missing).
- [ ] **Step 3: Implement `check(registry: Path, repo_root: Path) -> list[str]`** and a `main()` CLI (`python3 scripts/agents/check_icons.py` exits 1 and prints errors). Validate YAML against `agents.schema.json` with `jsonschema` if installed, else structural checks; parse SVG with `xml.etree.ElementTree`; read PNG size from the IHDR header (no Pillow dependency).
- [ ] **Step 4: Write `agents.yaml` and `agents.schema.json`** with the values above.
- [ ] **Step 5: Run** `python3 -m pytest scripts/agents -q && python3 scripts/agents/check_icons.py` — expected PASS, exit 0.
- [ ] **Step 6: Add CI job `agents`** (ubuntu, Python 3.12, `pip install pyyaml pytest jsonschema`, run both commands from Step 5).
- [ ] **Step 7: Commit** — `feat(registries): add code-agent profiles and icon safety check`.

### Task 3: `sandbox::agent_profiles` Rust module

**Files:**
- Create: `sandbox/crates/sandbox/src/agent_profiles.rs`
- Modify: `sandbox/crates/sandbox/src/lib.rs` (`pub mod agent_profiles;`)

**Interfaces:**
- Consumes: `registries/agents/agents.yaml` via `include_str!("../../../../registries/agents/agents.yaml")`.
- Produces:
  ```rust
  pub struct AgentProfile {
      pub id: String,
      pub display_name: String,
      pub vendor: String,
      pub homepage: String,
      pub color: Option<(u8, u8, u8)>,
      pub glyph: String,
      pub icon: String, // path relative to registries/agents/
  }
  pub fn all() -> &'static [AgentProfile];
  pub fn profile(id: &str) -> Option<&'static AgentProfile>; // exact, case-sensitive id match
  ```
  Parsed once behind `OnceLock`; `color` parsed from `"#RRGGBB"`. A malformed embedded file is a programming error: `expect` with a message naming the file (it is covered by tests, so it cannot ship broken).

- [ ] **Step 1: Write failing tests** (in-module `#[cfg(test)]`):
  - `profiles_cover_all_agents` — ids equal the 11 ids in Global Constraints, in that order.
  - `claude_profile` — `profile("claude")` has `display_name == "Claude Code"`, `glyph == "✻"`, `color == Some((0xD9, 0x77, 0x57))`.
  - `codex_has_no_color` — `profile("codex").unwrap().color == None`.
  - `unknown_is_none` — `profile("foo/bar").is_none()`, `profile("Claude").is_none()`.
  - `glyphs_single_cell_and_unique` — each glyph has `unicode_width::UnicodeWidthStr::width == 1`, is one `char`, and all are distinct (add `unicode-width` as a dev-dependency of `sandbox` if absent).
  - `ids_match_agent_defaults` — keys of `include_str!` of `config/agent_defaults.yaml` equal `all()` ids as a set.
- [ ] **Step 2: Run** `cargo test -p sandbox agent_profiles` — expected FAIL (module missing).
- [ ] **Step 3: Implement** the module.
- [ ] **Step 4: Run** `cargo test -p sandbox agent_profiles` — expected PASS; `cargo clippy -p sandbox -- -D warnings` clean.
- [ ] **Step 5: Commit** — `feat(sandbox): expose code-agent profiles`.

### Task 4: `ui.agent_icons` setting

**Files:**
- Modify: `sandbox/crates/sandbox/src/settings.rs:79-92` (`UiSettings`)

**Interfaces:**
- Produces: `UiSettings.agent_icons: bool`, `#[serde(default = "default_true")]`, `Default` = `true`. TOML key `[ui] agent_icons`.

- [ ] **Step 1: Write failing tests** in `settings.rs` tests:
  - `agent_icons_defaults_on` — `UserSettings::default().ui.agent_icons == true`.
  - `old_config_without_key_loads_icons_on` — `load_from` a file containing only `[ui]\ntheme = "dracula"` → `agent_icons == true`, `theme == "dracula"`.
  - `agent_icons_round_trips` — set false, `save_to` temp path, `load_from` → false.
- [ ] **Step 2: Run** `cargo test -p sandbox settings` — FAIL.
- [ ] **Step 3: Add the field** (reuse an existing `default_true` helper if the file has one).
- [ ] **Step 4: Run** `cargo test -p sandbox settings` — PASS.
- [ ] **Step 5: Commit** — `feat(settings): add ui.agent_icons toggle`.

### Task 5: Agent badge in sidebar, tab strip and `/add` help

**Files:**
- Modify: `src/tui/renderer.rs` (sidebar sandbox list ~L723, `render_agent_tabs` ~L1001, zoom-mode title ~L917 if it shows the agent name)
- Modify: `src/tui/commands.rs` (`/add` usage/error text at ~L588 and ~L836)
- Test: `src/tui/tests.rs`

**Interfaces:**
- Consumes: `sandbox::agent_profiles::profile`, `UiSettings.agent_icons`.
- Produces (in `renderer.rs`, `pub(crate)`):
  ```rust
  fn agent_badge(agent_name: &str, theme: &Theme, enabled: bool) -> Option<Span<'static>>;
  // Some(glyph + " ") styled fg = Color::Rgb(color) or theme.text when color is None;
  // None when !enabled or no profile.
  fn agent_label<'a>(panel: &'a Panel) -> &'a str;
  // panel.display_name, else profile display_name, else panel.agent_name.
  ```
  In `commands.rs`: `fn format_supported_agents(icons: bool) -> String` — `"✻ claude, ❂ codex, …"` when on, `"claude, codex, …"` when off (ids, not display names, because they are what `/add` accepts). Callers pass `app.settings.ui.agent_icons`; where the parser has no `App`, change the signature minimally to take the flag.
- Note: the panel border is intentionally untitled (renderer.rs ~L1066 comment), so the tab strip is the panel's identity — do not add a border title.

- [ ] **Step 1: Write failing tests** in `src/tui/tests.rs` using `render_screen` / `render_backend`:
  - `sidebar_shows_agent_glyph` — app with a `claude` panel, 120×40: screen contains `"✻ Claude Code"`.
  - `sidebar_glyph_uses_brand_color` — cell under `✻` has `fg == Color::Rgb(0xD9,0x77,0x57)`.
  - `codex_glyph_uses_theme_text` — cell under `❂` has `fg == app.theme.text`.
  - `tab_strip_shows_glyph_and_display_name` — two panels (claude, gemini): tab row contains `"✻ Claude Code"` and `"✦ Gemini CLI"`.
  - `icons_off_hides_glyphs` — `app.settings.ui.agent_icons = false`: screen contains `"Claude Code"` and no `"✻"`.
  - `custom_display_name_wins` — `display_name = Some("reviewer")`: shows `"✻ reviewer"`.
  - `image_panel_without_profile` — panel `agent_name = "foo/bar"`: shows `"foo/bar"`, no glyph, no panic.
  - `narrow_many_tabs_renders` — 6 panels at 40×20: renders without panic and the active tab's label is in the tab row.
  - `add_help_lists_glyphs` / `add_help_without_glyphs` — `format_supported_agents(true)` starts with `"✻ claude"`; `(false)` starts with `"claude, "`.
- [ ] **Step 2: Update existing assertions** in `src/tui/tests.rs` / `commands.rs` tests that expect raw ids in the sidebar/tab row (e.g. `"claude"`) to the new labels; run `cargo test -p nanosb-cli` once to find them — the failures must be only these label changes and the new tests.
- [ ] **Step 3: Implement** `agent_badge`, `agent_label`, `format_supported_agents`, and use them at the three render sites and two message sites.
- [ ] **Step 4: Run** `cargo test -p nanosb-cli` — PASS; `cargo clippy --workspace -- -D warnings` clean.
- [ ] **Step 5: Commit** — `feat(tui): show code-agent icons in sidebar, tabs and /add help`.

### Task 6: `/icons [on|off]` command

**Files:**
- Modify: `src/tui/commands.rs` (`Command` enum near `Theme` ~L149, parser next to `parse_theme` ~L1021, `HELP_ENTRIES`, autocomplete list near ~L426)
- Modify: `src/tui/run.rs` (`handle_command_inner`, next to `Command::Theme` ~L3163)
- Test: `src/tui/tests.rs`, `src/tui/commands.rs` tests

**Interfaces:**
- Produces: `Command::Icons { enabled: Option<bool> }`. `/icons` → `None` (report current state), `/icons on` → `Some(true)`, `/icons off` → `Some(false)`, anything else → `ParseResult::Err("Usage: /icons [on|off]")`.
- Handler: sets `app.settings.ui.agent_icons`, persists with `#[cfg(not(test))] let _ = app.settings.save();` (same as `/theme`), status message `"Agent icons on."` / `"Agent icons off."`; `None` → status `"Agent icons are on."` / `"…off."`.

- [ ] **Step 1: Write failing tests:**
  - parser: `/icons` → `Icons{enabled: None}`; `/icons on` → `Some(true)`; `/icons off` → `Some(false)`; `/icons maybe` → `Err` containing `"/icons [on|off]"`.
  - `help_lists_icons` — `HELP_ENTRIES` contains pattern `"/icons [on|off]"` (the existing HELP_ENTRIES-vs-parser assertion must stay green).
  - handler (`#[tokio::test]`): `/icons off` then `render_screen` has no `"✻"`; `/icons on` restores it; status message text as specified.
- [ ] **Step 2: Run** `cargo test -p nanosb-cli icons` — FAIL.
- [ ] **Step 3: Implement** parser, enum variant, help entry, autocomplete entries (`/icons`, `/icons on`, `/icons off`), handler.
- [ ] **Step 4: Run** `cargo test -p nanosb-cli` — PASS.
- [ ] **Step 5: Commit** — `feat(tui): add /icons command to toggle agent icons`.

### Task 7: Documentation (repo + web docs)

**Files:**
- Modify: `README.md` (supported-agents list with icon + display name; `ui.agent_icons` in settings; `/icons` in TUI command list)
- Modify: `registries/README.md` (new `agents/` section: layout, how to add an agent profile, icon rules, link to `ICONS.md`)
- Modify: `AGENTS.md` (layout table: `registries/agents`; sources-of-truth row "Agent profiles + icons → `registries/agents/agents.yaml`, `sandbox/crates/sandbox/src/agent_profiles.rs`"; rule "adding an agent requires a profile + icon")
- Modify: any `docs/**/*.md` listing TUI commands or settings (find with the grep below)
- Web docs repo `nanosandboxai/nanosandboxai.github.io`: `content/docs/cli/tui-mode.md` (`/icons`, glyphs), `content/docs/cli/configuration.md` (`[ui] agent_icons`)

- [ ] **Step 1: Find every affected doc**

```bash
grep -rn "/theme\|SUPPORTED_AGENTS\|\[ui\]\|oh-my-openagent" --include='*.md' . | grep -v runtime/deps
```

- [ ] **Step 2: Update each hit**; copy `/icons` wording from `HELP_ENTRIES` so docs and `/help` match.
- [ ] **Step 3: Open the web-docs change** as a PR in `nanosandboxai/nanosandboxai.github.io` and link it from this branch's PR.
- [ ] **Step 4: Commit** — `docs: document code-agent profiles, icons and /icons`.

### Task 8: Full verification

- [ ] **Step 1:** `cargo fmt --all -- --check` — no diff.
- [ ] **Step 2:** `cargo clippy --workspace -- -D warnings` — clean.
- [ ] **Step 3:** `cargo test -p nanosb-cli && cargo test -p sandbox -p gateway && cargo test -p runtime --lib` — all PASS.
- [ ] **Step 4:** `python3 -m pytest scripts/agents -q && python3 scripts/agents/check_icons.py && python3 scripts/models/validate.py` — PASS.
- [ ] **Step 5:** Launch the TUI (`cargo build -p nanosb-cli && scripts/tui-smoke.sh`), then run it interactively with two agents and confirm glyphs, colours and `/icons off|on` on macOS Terminal and one truecolor terminal (iTerm2/Ghostty). Record result as PASS or OPEN per AGENTS.md.
- [ ] **Step 6:** Cloud/shim impact statement in the PR: none — no `SandboxSpec`, runtime or `sandbox.yml` change.
