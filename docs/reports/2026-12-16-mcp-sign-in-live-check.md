# MCP sign-in broker: live check (2026-12-16)

What could be checked live **without signing in to any account** and without
creating sandboxes, against the built app and real public MCP servers. The
design is in `docs/superpowers/plans/2026-12-16-mcp-sign-in-broker.md`; the
behaviour is described in `docs/desktop.md` (Signing in to MCP servers).

## Setup

- App: the bundled build, `target/release/bundle/macos/Nanosandbox.app`
  (built from the branch's working tree after the panel change), running
  with `NANOSB_HOME=~/.nanosandbox-mcp`. It was not stopped, restarted or
  changed; no sandbox was created or deleted.
- Proxy port: 61615 (read from `~/.nanosandbox-mcp/desktop/mcp-broker/routes.json`,
  version 1, one route; the route token was not read out or used).
- Host: macOS arm64 (Darwin 25.6).

## 1. The proxy, from the host

`curl` against `http://127.0.0.1:61615`:

| Request | Expected | Result |
|---|---|---|
| `GET /r/<64 zeros>/mcp` (well-formed, unknown route) | 404, no `WWW-Authenticate` | 404 `Not found`, no `WWW-Authenticate` — **pass** |
| `POST /r/<64 zeros>/mcp` (JSON body) | 404 | 404 — **pass** |
| `GET /.well-known/oauth-protected-resource` | 404 | 404, no `WWW-Authenticate` — **pass** |
| `GET /.well-known/oauth-authorization-server` | 404 | 404 — **pass** |
| `GET /.well-known/openid-configuration` | 404 | 404 — **pass** |
| `GET /.well-known/oauth-protected-resource/r/abc/mcp` | 404 | 404 — **pass** |
| `GET /r/` (no token) | 404 | 404 — **pass** |
| `GET /r/not-hex/mcp` (malformed token) | 404 | 404 — **pass** |
| `GET /r/%2e%2e/x` (encoded dot segments) | 404 | 404 — **pass** |
| `GET /`, `GET //etc` | 404 | 404 — **pass** |
| Listening sockets on the port (`lsof`) | `127.0.0.1` only | `nanosb-desktop 127.0.0.1:61615` only — **pass** |

No answer carried `WWW-Authenticate`, so an agent can't be led into its own
OAuth flow against the proxy.

## 2. Discovery against real OAuth MCP servers (read-only)

`cargo test -p nanosb-mcp-broker --test live_discovery -- --ignored --nocapture`
(`crates/mcp-broker/tests/live_discovery.rs`, every test `#[ignore]`, so CI
never runs it). It runs the broker's `discover` only: the unauthenticated
`initialize` probe, RFC 9728 and RFC 8414 metadata. **No client was
registered and no sign-in was started.**

| Server | Issuer | Authorize / token | Registration endpoint (DCR) | S256 | Scopes found | Result |
|---|---|---|---|---|---|---|
| `https://mcp.linear.app/mcp` | `https://mcp.linear.app/` | `/authorize`, `/token` | `https://mcp.linear.app/register` | yes | `read`, `write` | **pass** |
| `https://mcp.sentry.dev/mcp` | `https://mcp.sentry.dev/` | `/oauth/authorize`, `/oauth/token` | `https://mcp.sentry.dev/oauth/register` | yes | `org:read`, `project:write`, `team:write`, `event:write`, `alerts:write`, `dashboard:read`, `dashboard:write`, `saved_query:read`, `saved_query:write` | **pass** |
| `https://mcp.notion.com/mcp` | `https://mcp.notion.com/` | `/authorize`, `/token` | `https://mcp.notion.com/register` | yes | `default` | **pass** |

For all three the canonical resource equals the server URL, the endpoints
are `https://`, and the app can register itself (no own OAuth app needed).

## 3. Not checked here

- **Guest → host reachability of `192.168.127.254:<port>`.** Needs a
  sandbox; creating one in the user's app was out of scope. The address is
  gvproxy's NAT alias for the host's loopback, used the same way by
  `crates/client/tests/registry_auth_live.rs` and the guest egress
  benchmark (`docs/reports/2026-12-guest-egress-benchmark.md`).
- **A real sign-in, refresh and proxied tool call.** Needs the user's
  account.
- **Whether each agent accepts an `http://` remote URL** for the proxy.

## What remains for you (a real sign-in)

With the built app open (`NANOSB_HOME=~/.nanosandbox-mcp`):

1. **MCP servers** page → **Add servers** → *Catalog* → add Linear (or
   Sentry), or **New server** → *Remote* → `https://mcp.linear.app/mcp`.
   Its row is checked and ends in **Connect** (no headers needed).
2. Click **Connect**. The browser opens on Linear's page; approve. Expect
   the tab to say "Signed in. You can close this tab.", the row *Connected*
   and a notification "Connected to linear".
3. **New sandbox** with agent **Claude**, tick linear under *MCP servers*,
   Create. In the pane ask: "List the tools of the linear MCP server."
   Expect the tools listed and no sign-in prompt inside the VM.
4. Same with agent **Codex** (its config is `config.toml`
   `[mcp_servers.linear]` with an `http://192.168.127.254:<port>/r/…/mcp`
   URL). Expect the tools listed. If Codex refuses the `http://` URL, note
   it: that agent keeps its own sign-in for now (follow-up, not a blocker).
5. Quit the app, check the agents now fail for linear ("connection
   refused"), relaunch it, and ask again in both panes without restarting
   them: the tools are listed again (same port, same routes).
6. **Disconnect** on the MCP page (point at *Connected*). The next call in
   either pane fails ("Not signed in"); the rows show **Connect**. Connect
   again: the panes work with no restart.
7. Optional: **Connect**, then **Cancel** while the browser is open: the
   row goes back to Connect, no notification; a late approval in the
   browser is not kept.

Record the outcome (agents, servers, pass/fail) in this file.
