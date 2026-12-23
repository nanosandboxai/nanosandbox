# Code-agent icons

Icons used to identify each supported code agent. Profiles (display name,
colour, terminal glyph, icon paths) live in [`agents.yaml`](agents.yaml);
this file records where every icon came from.

## Trademark notice

All product names, logos and brands are property of their respective owners. They are used in Nanosandbox only to identify which code agent a sandbox runs. Their use does not imply endorsement by, or affiliation with, their owners. To request removal or a change, open an issue at github.com/nanosandboxai/nanosandbox.

## Rules

- Icons are downloaded **by hand, once**, from the owner's own brand page or
  repository, and committed here. Nanosandbox never fetches icons at build
  or run time (no CDN, no hotlinking: that would reveal which agents a user
  runs and break offline use).
- Marks are **not modified**: no recolouring, effects or compositing. The only
  permitted changes are removing comments/metadata, padding the canvas to a
  square, and cropping a symbol out of an official lockup where the owner's
  guidelines allow the symbol to stand alone (OpenAI Blossom).
- SVGs may only use plain drawing elements (`svg`, `g`, `path`, `rect`,
  `circle`, `ellipse`, `line`, `polyline`, `polygon`, `defs`, `clipPath`,
  `mask`, `linearGradient`, `radialGradient`, `stop`, `style`, `title`), and
  must not contain processing instructions, `<!DOCTYPE>`/`<!ENTITY>`, `on*=`
  handlers, `@import`, CSS escape sequences, or any non-`#fragment`
  `href`/`url(...)`. Enforced in CI by
  [`scripts/agents/check_icons.py`](../../scripts/agents/check_icons.py).
- Every icon ships with `-64.png` and `-256.png` rasters.
- An agent that wraps another agent and has no mark of its own shares that
  agent's icon (oh-my-codex → codex, oh-my-claude → claude). Other agents
  without a usable official mark get a nanosandbox monogram badge.

## Provenance

Retrieved 2026-12-23.

| Agent | Files | Owner | Source | Kind | Terms |
|---|---|---|---|---|---|
| claude | `claude.svg` | Anthropic | anthropic.com/news → Media assets press kit, `Claude logos/3 Claude Spark/SVG/Claude Spark - Clay.svg` | official | https://www.anthropic.com/legal/trademark-guidelines |
| codex | `codex.png` | OpenAI | https://openai.com/brand/ Codex logo (`OAI_Public_Guidelines_041.png`); the Blossom cropped from the lockup, pixels unaltered. OpenAI publishes no SVG. | official | https://openai.com/brand/#usage-terms |
| goose | `goose.svg` | Block / AAIF | https://github.com/aaif-goose/goose `ui/desktop/src/images/icon.svg` | official | Apache-2.0 (repo) |
| cursor | `cursor.svg`, `cursor-dark.svg` | Anysphere | https://cursor.com/en-US/brand `cursor-brand-assets.zip` → `General Logos/Cube/SVG/CUBE_2D_LIGHT.svg`, `CUBE_2D_DARK.svg` | official | https://cursor.com/en-US/brand |
| opencode | `opencode.svg`, `opencode-dark.svg` | Anomaly (SST) | https://opencode.ai/brand `opencode-logo-light.svg`, `opencode-logo-dark.svg` (light on light backgrounds, dark on dark) | official | https://opencode.ai/brand |
| aider | `aider.png` | Aider | https://github.com/Aider-AI/aider `aider/website/assets/icons/apple-touch-icon.png` (the only SVG is a wordmark) | official | Apache-2.0 (repo) |
| gemini | `gemini.svg` | Google | https://geminicli.com/brand-kit/ `gemini-cli-icon_full-color.svg` | official | https://geminicli.com/brandassets/gemini_cli_logo_icon_guidelines.pdf |
| crush | `crush.png` | Charm | https://github.com/charmbracelet/crush `internal/ui/notification/crush-icon-solo.png` | official | FSL-1.1-MIT (repo) |
| oh-my-openagent | `oh-my-openagent.svg` | nanosandbox | Monogram badge. The project's own mark is under the Sustainable Use License, which restricts commercial use. | nanosandbox-badge | Apache-2.0 (this repo) |
| oh-my-codex | `codex.png` (shared) | OpenAI | The codex icon above: oh-my-codex runs Codex and publishes no logo of its own. | official | https://openai.com/brand/#usage-terms |
| oh-my-claude | `claude.svg` (shared) | Anthropic | The claude icon above: oh-my-claudecode runs Claude Code and publishes no logo of its own. | official | https://www.anthropic.com/legal/trademark-guidelines |
