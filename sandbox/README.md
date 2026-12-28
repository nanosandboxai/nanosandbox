# Nanosandbox SDK

**Agent-aware sandbox management and multi-language SDK interface**

## Overview

Wraps the in-repo [`runtime`](../runtime) crate with agent-specific functionality. Language SDKs talk to the `nanosb-runtime` helper over the versioned NDJSON protocol (`nanosb-protocol` / `nanosb-client`) rather than a C ABI. It provides sandbox lifecycle management, `sandbox.yml` configuration, and host-side config delivery (MCP servers, skills, agent commands) via the `deploy` module.

## Architecture

```
Language SDKs (Rust, Python, TypeScript/Node, Go, Ruby, Java, C#/.NET, Kotlin)
       | (NDJSON protocol over a local socket)
   nanosb-runtime helper  (nanosb-protocol + nanosb-client)
       | (Rust dependency)
   Sandbox SDK (this crate)  -- agent-aware planning (MCP/skills/deploy)
       |
   Nanosandbox Runtime
       |
   libkrun (microVM)
       |
   Hardware Virtualization
```

## Key Components

- **`AgentSandbox`** -- Agent-aware wrapper around `nanosandbox::Sandbox`. Provides lifecycle operations (create, destroy) and console-based messaging.
- **`AgentSandboxConfig`** -- Extends the runtime `SandboxConfig` with agent-specific fields: MCP servers, skills, permissions, agent type, model selection, and auto mode.
- **`deploy`** -- Host-side config delivery module. Generates mount plans, MCP config files, skills files, and agent commands at deploy time. Replaces the in-VM Go gateway's config generation.
- **`Session`** -- Session persistence supporting resume, fresh, and destroy workflows.
- **`config::file`** -- `sandbox.yml` parsing, resolution, and CLI override application. It accepts a `docker:` block, resolved and validated at config load (Tier-1 allowlist for `daemon_json`, credential-free `preload_images`; `rootless: true` is rejected; only `runtime: dockerd`, `storage_driver: overlay2|vfs`, `network: host|bridge`, `data_size_bytes` >= 1 GiB, and a `socket` under `/run` or `/var/run` are accepted). The same rules are enforced on the protocol path (`SandboxSpec` -> config in `nanosb-host`), so node-agent and shim specs are rejected identically. It also accepts a `monitor:` block (activity monitoring; per-sandbox replaces `defaults`): `max_size_bytes` must be >= 16 MiB and every `redact.extra_patterns` entry must pass `nanosb_monitor::validate_spec_pattern` (a pattern broad enough to redact everything is rejected); `monitor.layers` (`net`, `fs`, `proc`, `exec`, `pty`, `console`) selects which layers run (all on by default; the old `monitor.pty` is an alias of `layers.pty`, a conflict is an error; `monitor.require` is accepted and ignored); unknown fields, such as an export destination, are rejected. Absent means defaults (monitoring on).
- **`AgentsRegistryClient`** -- Fetches agent definitions and skill content from the OCI-based registries (`ghcr.io/nanosandboxai/nanosandbox`).

## Config Delivery Model (Phase 4+)

All agent configuration is delivered at deploy time via the `deploy` module:

1. **Mount planner** (`deploy::MountPlanner`) -- Computes virtiofs mounts: workspace RW and one merged per-agent RW mount per guest path (generated config files are written into the state dirs so each path has a single mount).
2. **MCP config generation** (`deploy::ConfigGenerator`) -- Generates per-agent MCP server config files (Claude/Cursor/Gemini/Crush JSON, Codex TOML, Goose/Aider YAML, OpenCode JSON).
3. **Skills generation** (`deploy::SkillsGenerator`) -- Generates skill/prompt files per agent format (SKILL.md, .goosehints, CONVENTIONS.md, .mdc rules).
4. **Agent command builder** (`deploy::AgentCommandBuilder`) -- Builds the CLI invocation (binary + args) for each agent type.
5. **Secrets** -- Passed via in-memory boot env (`krun_set_env`); never written to disk.

No in-VM CRUD APIs remain. Config is regenerated host-side on every deploy and merged into the agent state mounts.

### `agent_config` — inline agent config overrides

`agent_config` lets a sandbox supply agent-native config files **inline**, so it
can run with a different model/provider set without editing host state dirs,
baking a custom image, or using an out-of-band script. It is a
`HashMap<String, String>`:

- **Keys** are guest-relative paths under the guest home (`/home/developer`),
  e.g. `.omo/omo.jsonc`, `.codex/config.toml`, `.claude/settings.json`.
- **Values** are the raw file body, written verbatim (JSONC/TOML/YAML as the
  agent expects). Nanosb does not parse or validate the content; the agent
  validates its own format.
- **Precedence:** available on `defaults` and per-sandbox; per-sandbox entries
  override `defaults` per key. An `agent_config` entry for a path that a
  generated config would also write wins (it is written last).
- **Allowed paths:** keys must be relative, non-empty, contain no NUL, `..`,
  `.`, or empty components, and resolve under the guest home and an allowed
  agent state dir (e.g. `.omo`, `.claude`, `.codex`, `.config/goose`,
  `.config/opencode`, `.config/cursor`, `.config/crush`, `.aider`, `.gemini`,
  `.config/claude-omc`). Each key must name a file inside the state dir, not the
  directory itself. Absolute keys, traversal, and symlinked host parents or
  targets are rejected. Limits: ≤ 32 files, ≤ 256 KiB per file, ≤ 1 MiB total.
- **Security:** `agent_config` is for **non-secret** settings. Secrets belong in
  `env:`/`secrets`, which are encrypted and never written to disk. Files are
  written with mode `0644` on Unix so the in-guest agent can read them.
- **Protocol exposure:** the same field is exposed on the wire as
  `SandboxSpec.agent_config`, so cloud/shim/SDK consumers can deliver config
  files through the shared host layer (`prepare_supervisor_spawn`), which
  validates each key and appends file mounts to the guest home.

```yaml
sandboxes:
  reviewer:
    type: oh-my-openagent
    agent_config:
      .omo/omo.jsonc: |
        {
          "categories": { "default": { "model": "anthropic/claude-sonnet-4-5" } }
        }
```

## Protocol SDKs

The C FFI is retired (Epic 1, WS8). Multi-language support is protocol-first:

- **`nanosb-protocol`** (`crates/protocol`) — the versioned NDJSON control
  protocol: wire types, a `hello` version + capability handshake, and the full
  verb set (lifecycle, exec, fs, logs, metrics, volumes, secrets, snapshots).
- **`nanosb-client`** (`crates/client`) — `SandboxClient`, the reference
  protocol client, with a `Local` backend (implemented) and `Cloud` stub.
- **`nanosb-runtime`** — the slim helper binary that serves the protocol on a
  local socket.

## Crate Structure

```
sandbox/
├── Cargo.toml                      # Workspace root
├── crates/
│   └── sandbox/
│       └── src/
│           ├── lib.rs              # Re-exports + public API surface
│           ├── agent_sandbox.rs    # AgentSandbox wrapper (lifecycle only)
│           ├── deploy/             # Host-side config delivery
│           │   ├── mod.rs          # DeployPlanner orchestration
│           │   ├── mount_planner.rs # virtiofs mount planning
│           │   ├── config_gen.rs   # MCP config generation
│           │   ├── skills_gen.rs   # Skills/prompt generation
│           │   └── agent_cmd.rs    # Agent command + env building
│           ├── config/
│           │   ├── mod.rs          # Agent config types (AgentSandboxConfig, Permissions, AgentType)
│           │   ├── file.rs         # sandbox.yml parsing and resolution
│           │   └── models.rs       # Model validation
│           ├── agents_registry.rs  # OCI-based agent registry client
│           ├── session.rs          # Session persistence
│           ├── settings.rs         # User settings
│           └── error.rs            # Error types
└── docs/
```

## Build Instructions

```bash
# Build the Rust SDK
cargo build -p sandbox

# Run tests
cargo test -p sandbox

# Build the slim protocol helper (from the workspace root)
cargo build --release -p nanosb-cli --bin nanosb-runtime
```

### Cargo features

The `sandbox` crate has a default `vm` feature that links the libkrun-backed
`runtime` crate and exposes `AgentSandbox` / `Sandbox`, `validation`,
`handle_boot_vm_subprocess` and the `runtime` re-exports (`ImageManager`,
`Runtime`, ...). FFI-free consumers (e.g. the desktop app via `crates/host`)
use `default-features = false` to get config parsing, `DeployPlanner`,
providers, and `project::setup_project_mount` without libkrun.

## Supported Agent Types

The SDK supports the following agent types, selectable via `sandbox.yml`
(`type:` or `agent_type:`) or CLI flags:

| Agent     | Identifier    |
|-----------|---------------|
| Claude    | `claude`      |
| Codex     | `codex`       |
| Goose     | `goose`       |
| Cursor    | `cursor`      |
| OpenCode  | `opencode`    |
| Aider     | `aider`       |
| Gemini    | `gemini`      |
| Crush     | `crush`       |
| Oh-My-OpenAgent | `oh-my-openagent` |
| Oh-My-Codex | `oh-my-codex` |
| Oh-My-Claude | `oh-my-claude` |

Accepted identifier spellings come from the `AgentType` parser: `claude-code`
for Claude, `cursor-agent` for Cursor, `open-code` for OpenCode, and
`gemini-cli` for Gemini. The three `oh-my-*` agents also accept the short
aliases `omo` (Oh-My-OpenAgent), `omx` (Oh-My-Codex), and `omc`
(Oh-My-Claude) in `type:` and on the CLI.

`sandbox.yml` is validated strictly before any microVM is created. Unknown or
misspelled fields are rejected at every level (`defaults`, each sandbox, `mcp`
servers, `network`, `docker`, `mounts`, `project`, `claude`, `workspace`), unknown
`skills` are rejected when an agents registry is available, and an unknown or
invalid `model` fails fast with a clear error. The model catalog is compiled
into the binary and can be overridden at `~/.nanosandbox/models.json`.

### Per-agent config formats

Each agent type receives its MCP servers and skills/prompt in a different
format, generated by the `deploy` module at deploy time and mounted read-only
into the guest:

| Agent     | MCP config (ConfigGenerator)                       | Skills + prompt (SkillsGenerator)                                   |
|-----------|----------------------------------------------------|---------------------------------------------------------------------|
| Claude    | JSON `~/.claude/.claude.json` (`mcpServers`)        | `~/.claude/skills/<name>/SKILL.md` + `~/.claude/CLAUDE.md`           |
| Codex     | TOML `~/.codex/config.toml` (`[mcp_servers.*]`)     | `~/.agents/skills/<name>/SKILL.md` + `~/.codex/AGENTS.md`            |
| Goose     | YAML `~/.config/goose/config.yaml` (`extensions:`)  | concatenated `~/.config/goose/.goosehints`                           |
| Cursor    | JSON `~/.cursor/mcp.json` (`mcpServers`, `type: stdio`) | `~/.cursor/rules/nanosb-<name>.mdc` + `~/.cursor/rules/nanosandbox-agent.mdc` |
| OpenCode  | JSON `~/.config/opencode/opencode.json` (`mcp`, `type: local`) | `~/.config/opencode/skills/<name>/SKILL.md` + `~/.config/opencode/AGENTS.md` |
| Aider     | — (no native MCP support)                           | concatenated `~/.aider/CONVENTIONS.md` (loaded via `--read`)          |
| Gemini    | JSON `~/.gemini/settings.json` (`mcpServers`)       | `~/.gemini/skills/<name>/SKILL.md` + `~/.gemini/GEMINI.md`           |
| Crush     | JSON `~/.config/crush/crush.json` (`mcp`, `type: stdio`) | `~/.config/crush/skills/<name>/SKILL.md` + `~/.config/crush/CRUSH.md` |
| Oh-My-OpenAgent | — (deferred) | — (deferred) |
| Oh-My-Codex | — (deferred) | — (deferred) |
| Oh-My-Claude | — (deferred) | — (deferred) |

An MCP server is local by default (`type: stdio`: `command`, optional `args`
and `env`, started by the agent inside the guest) or remote (`type: http` for
Streamable HTTP, `type: sse` for the older SSE transport: `url`, optional
`headers`). Mixing the two sets of fields is rejected. Remote servers are
written in each agent's own shape: `type`/`url`/`headers` for Claude, Gemini
and Crush; `url`/`headers` for Cursor; `url` + `http_headers` for Codex;
`type: streamable_http` + `uri` + `headers` for Goose; `type: remote` +
`url` + `headers` for OpenCode. Codex, Goose and OpenCode have no SSE
transport, so an `sse` server is left out for them with a warning. A server
with `enabled: false` is left out for every agent. `${VAR}` in `env`,
`headers` and `url` is filled in from the host environment (including
`env_file`) when the variable is set and left as written otherwise.

MCP and skills delivery is **deferred** for the three `oh-my-*` agents: they
receive no generated MCP config and no generated skills/prompt files. For any
agent, `agent_config` (see above) is the general escape hatch for supplying
config files the generators do not cover; `claude.theme` is a convenience alias
that generates `.claude/settings.json` unless `agent_config` already provides
that path.

Agent session state is kept in per-agent RW mounts under the guest home:
`~/.claude`, `~/.codex` + `~/.agents`, `~/.config/goose` + `~/.local/share/goose`,
`~/.cursor`, `~/.config/opencode`, `~/.aider`, `~/.gemini`, and
`~/.config/crush` respectively (see `deploy::mount_planner`). The `oh-my-*`
agents keep their state in `~/.omo` (Oh-My-OpenAgent), `~/.codex` + `~/.agents`
(Oh-My-Codex), and `~/.claude` + `~/.config/claude-omc` + `~/.omc`
(Oh-My-Claude).

## Related Components (monorepo)

- [Runtime](../runtime) -- VM engine (libkrun FFI, OCI images, containerization)
- [Language SDKs](../sdk) -- Eight protocol clients + conformance harness
- [Registries](../registries) -- Open-source MCP registry sources, agent VM images
- [CLI](../src) -- `nanosb` CLI + TUI

## License

Apache-2.0
