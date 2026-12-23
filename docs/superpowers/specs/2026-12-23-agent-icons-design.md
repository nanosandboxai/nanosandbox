# Agent icons and agent profiles — design

Status: draft for review (2026-12-23)

## Intent

Users run several code agents side by side. Today every place that names an
agent (TUI sidebar, tab strip, `/add` list, docs, website configurator) shows a
bare lowercase id such as `oh-my-codex`. We want each agent to be recognisable
at a glance by its icon, everywhere a sandbox/agent is shown, with a user
option to turn icons off.

## Goals

- One **agent profile** per supported agent (all 11: claude, codex, goose,
  cursor, opencode, aider, gemini, crush, oh-my-openagent, oh-my-codex,
  oh-my-claude) holding display name, icon, brand colour, terminal glyph,
  homepage and icon provenance.
- The official icon of every agent, downloaded once and **committed to the
  repo** (SVG master + 64/256 px PNG), with recorded source and licence terms.
- TUI shows the agent's glyph in its brand colour in the sidebar sandbox list,
  the agent tab strip, the panel title and the `/add` agent list.
- A user option to disable icons: `ui.agent_icons = true|false` in settings and
  `/icons on|off` in the TUI.
- Assets usable by the other front ends (docs site, `nanosandbox-ai`
  configurator, future desktop app) from the same registry.

## Non-goals

- Rendering bitmap icons inside the terminal (kitty/iTerm2/sixel graphics
  protocols). Out of scope for now; the glyph is the terminal representation.
- Icons for user-defined `agents:` personas in `sandbox.yml` (they inherit
  the icon of the code agent they run on).
- Building the desktop-app UI.

## Anti-goals (a failure even if it works)

- Fetching icons from a CDN or brand site at runtime (leaks the user's IP and
  which agents they use; breaks `NANOSB_OFFLINE=1`).
- Shipping an SVG that can execute script or pull external resources.
- Altering a brand mark, or presenting it in a way that implies endorsement.
- Breaking TUI layout on narrow terminals or terminals without colour.

## Constraints and findings

- Agent ids are duplicated in `SUPPORTED_AGENTS` (`src/tui/commands.rs`),
  `config/agent_defaults.yaml`, `registries/models/models.json` (CI-generated,
  never hand-edited) and `registries/docker/Dockerfile.<agent>`. There is no
  existing per-agent display metadata. `AgentDefinition` in
  `sandbox/src/config/mod.rs` is a *persona*, not a code agent, so the profile
  is a new concept.
- Brand marks are trademarks of their owners. Icon libraries (Simple Icons
  CC0, Lobe Icons MIT) license only the SVG files, not the mark. We use marks
  nominatively (to identify the agent the user chose), unmodified, per each
  owner's brand page. OpenAI: use the Blossom alone, unmodified colours, no
  implied affiliation. Cursor: brand page at cursor.com/brand ("Cursor", not
  "Cursor AI"; some locales show a "Cursor is now Grok Build" banner — verify
  the current name before shipping).
- The three oh-my-* agents are community projects (oh-my-claudecode,
  oh-my-codex by Yeachan-Heo; oh-my-openagent by code-yeongyu) with no
  confirmed logo. If a repo has an explicit logo asset with a compatible
  licence we use it; otherwise we draw a neutral nanosandbox badge (monogram)
  and say so in the provenance.
  Revised 2026-12-23 (user decision): oh-my-codex and oh-my-claude share the
  Codex and Claude icons; only oh-my-openagent keeps a nanosandbox badge.
- TUI tests are mandatory (`src/tui/tests.rs`); docs and web docs must move in
  the same change (AGENTS.md).

## Approaches considered

1. **Agent profile registry in-repo (chosen).** `registries/agents/agents.yaml`
   plus `registries/agents/icons/<id>.svg|png`, embedded into a new
   `sandbox::agent_profiles` module via `include_str!` (same pattern as
   `providers.rs`). TUI uses glyph + colour; other front ends read the YAML and
   assets. One source of truth, offline, works in every front end.
2. **Depend on Lobe Icons (npm) in web/desktop only.** Fast, but nothing for
   the TUI, a third-party dependency for brand handling, and a runtime/CDN
   temptation.
3. **Neutral generated badges only.** No trademark exposure, but agents are
   less recognisable — the opposite of the goal.

## Design

### Registry layout

```
registries/agents/
  agents.yaml            # profiles (source of truth)
  agents.schema.json     # JSON schema, validated in CI
  icons/<id>.svg         # sanitised master
  icons/<id>-64.png      # raster for front ends that need it
  icons/<id>-256.png
  ICONS.md               # provenance table + trademark notice + takedown
```

`agents.yaml` entry:

```yaml
- id: claude
  display_name: Claude Code
  vendor: Anthropic
  homepage: https://code.claude.com
  color: "#D97757"        # brand colour, used for the glyph in the TUI
  glyph: "✻"              # single-cell terminal glyph
  icon: icons/claude.svg
  icon_source:
    url: <official page the file came from>
    retrieved: 2026-12-xx
    kind: official | community | nanosandbox-badge
    terms: <brand-guidelines URL or licence>
```

### Rust surface

`sandbox/crates/sandbox/src/agent_profiles.rs`:
`AgentProfile { id, display_name, vendor, homepage, color: (u8,u8,u8), glyph,
icon_path }`, `fn profile(id) -> Option<&AgentProfile>`, `fn all()`. Parsed
once (`OnceLock`) from the embedded YAML. A unit test asserts that the set of
ids equals `SUPPORTED_AGENTS`, `agent_defaults.yaml` and the `models.json`
agent keys, so a new agent cannot be added without a profile.

### TUI

- `UiSettings.agent_icons: bool` (default `true`), persisted in settings TOML.
- `/icons [on|off]` command, added to `HELP_ENTRIES`, mirrors `/theme`.
- Shared helper `agent_badge(agent_name, theme, enabled) -> Option<Span>` used
  by the sidebar sandbox list (`renderer.rs` ~L723), the tab strip
  (`render_agent_tabs`; the panel border is intentionally untitled, so the tab
  is the panel's title) and the `/add` agent list. The glyph is drawn in the
  brand colour; `color: null` uses the theme text colour; terminals without
  truecolour approximate it, as they do for the themes. The glyph is omitted
  when `agent_icons = false`.
- Panels whose `display_name` is unset show the profile's `display_name`
  instead of the raw id (the id stays accepted everywhere for commands).

### Safety

- Icons downloaded by hand from the official sources listed in `ICONS.md`,
  never at build or run time.
- `scripts/agents/check_icons.py` (CI): every profile has an icon; SVGs
  contain no `<script>`, `on*=` handlers, `<foreignObject>`, external
  `href`/`xlink:href`, or `@import`; PNG sizes are correct; YAML matches the
  schema.
- `ICONS.md` + README note: marks belong to their owners, used only to
  identify the agent, no endorsement implied, contact for removal.

## Left to the builder

- Exact glyph per agent (must be width 1 under `unicode-width`, visually
  distinct; a test enforces width and uniqueness).
- Truecolor detection approach (reuse whatever the theme code already does).
- PNG rasterisation tool (one-off, not a build dependency).

## Docs to update in the same change

Root `README.md` (agents list with icons, settings), `registries/README.md`,
`docs/` TUI reference, and web docs `content/docs/cli/tui-mode.md`
(`/icons`, `ui.agent_icons`) and `content/docs/cli/configuration.md`.
