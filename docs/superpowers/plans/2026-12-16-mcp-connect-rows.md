# MCP Connect Rows Implementation Plan

> **Status:** Implemented and committed on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0 (2026-12-16).

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Check every remote MCP server when it is added and show one plain action at the end of its row (**Connect**, **Reconnect**, **Add token**), like Claude's Connectors list. Nothing ever blocks Apply.

**Architecture:** The Rust core gains a saved per-server check (`McpEntry.check`) and an ignore flag. The command `mcp_check(id)` probes the server with the existing `mcp_test` logic, classifies the answer, saves it, and turns OAuth on for a server that needs it and has no secret headers. The UI calls `mcp_check` whenever a remote server is added or ticked, or when its saved check is missing or older than 24 h. Rows show the Connect pattern instead of the "needs sign-in" warning icon.

**Tech Stack:** Rust (Tauri 2 IPC, ts-rs), Lit + the kit `@nanosandbox/ui`, Vitest, Playwright.

**Spec:** this document, section *Design*. It builds on the sign-in broker plan, `docs/superpowers/plans/2026-12-16-mcp-sign-in-broker.md`, which is done through Task 7.

## Design

### Check result

`McpCheck { result: "none" | "oauth" | "key" | "unknown", checked_ms: u64, detail: Option<String> }` is stored on `McpEntry.check` (`#[serde(default)]`, `None` = never checked).

| Probe outcome (same request `mcp_test` sends) | result |
|---|---|
| `initialize` answers OK | `none` |
| OAuth signs: 401 + `WWW-Authenticate` Bearer with `resource_metadata`, or RFC 9728 metadata found | `oauth` |
| 401/403 without OAuth signs | `key` |
| Timeout, network error, 5xx, anything else | `unknown` (`detail` = a short plain reason) |
| stdio server | not checked (`mcp_check` refuses with a plain message) |

**Probing an OAuth entry.** For an entry that is already `auth = OAuth`, the probe is sent without a bearer. The result is `oauth` while the server still asks for it.

**What `mcp_check` does after the probe:**
- **OAuth result:** if the entry is `auth = None` and has no secret headers, `mcp_check` switches it to `auth = OAuth { client_id: None, client_secret_id: None, scopes: [] }`. It saves through the same path as an edit, so `config_hash` changes and sandboxes that already applied it show pending changes. If the entry has secret headers, `mcp_check` does not switch it and returns `oauth` anyway: the token was refused, so the user picks.
- **Any result:** it saves `check`, and it never fails Apply or create.

**Ignore.** `McpEntry.sign_in_ignored: bool` (`#[serde(default)]`) is set by `mcp_ignore(id, ignored)`. An edit that changes the URL, the headers or the auth clears both `check` and `sign_in_ignored`.

### Row action (panel rows and MCP page rows)

| State | Right end of the row |
|---|---|
| Checking (`mcp_check` in flight) | "Checking" + spinner |
| OAuth, not signed in | **Connect** (accent text button) → `mcp_sign_in` |
| Signing in | "Connecting" + spinner |
| Signed in | panel: nothing; MCP page: "Connected" + **Disconnect** (shown on hover or focus) |
| Sign-in expired | **Reconnect** |
| Signed in, refresh failed (`refresh_failed`: network or 5xx; the sign-in is kept) — added in the final review | "Couldn't refresh" + **Try again** → `mcp_auth_retry` |
| Sign-in proxy still starting (`starting`, launch) — added in the final review | nothing yet; read again on `app://mcp-broker` |
| `key` | **Add token** → opens the Edit dialog with its Headers in focus |
| `unknown` | panel: nothing; MCP page: "Couldn't check" + **Check again** |
| Sign-in proxy not running | **Connect** disabled, with the proxy text as its tooltip |
| `sign_in_ignored` | panel: nothing; MCP page: the action stays |

In the panel, a row that needs action also gets **Ignore** in its More menu. The `rowWarning()` icon stays only for real problems: an SSE server the agent skips, or a name clash with `sandbox.yml`.

### When checks run

- **Panel and New sandbox sheet:** when a remote server is ticked or added there (Add servers sheet, panel, New sandbox sheet's MCP group), the check runs immediately. Each server is checked on its own, in parallel, with an 8 s limit. Apply and Create never wait for it.
- **MCP page:** a server added there (catalog add, New, import) is checked once after saving.
- **Re-checks:** a server whose `check` is missing or older than 24 h is re-checked when a panel or the MCP page shows it, at most one check per server at a time.
- **After Apply:** if any server the sandbox now has still needs action (oauth not signed in, or key) and isn't ignored, one `notify()` says "<names> need you to connect" (or "…to add a token") with the sandbox name. No new dialog.

## Global Constraints

- Tests never write into the real `$HOME`. Always run cargo with `HOME=$(mktemp -d) CARGO_HOME=~/.cargo RUSTUP_HOME=~/.rustup CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0`.
- Sketch first (`desktop/design/sketches/index.html`, 3h panel MCP and 5m MCP page). Build with the kit, notify() only, no "…" on action labels, icons from `icons.ts`, parity re-captured, README differences current.
- Docs move in the same change: `docs/desktop.md`, `docs/web-docs-pending/desktop/usage.md`, AGENTS.md rows (MCP store, MCP UI).
- Nothing is committed. Don't stop or start the running desktop app.

## Review Focus

1. **A slow or hanging server** must never delay Apply or Create. The row shows Checking, then `unknown` after 8 s.
2. **A server switched to OAuth by a check** while sandboxes already use it shows "changes not applied" on those sandboxes. It never rewrites their files silently.
3. **Two checks for one server** at the same time (panel + page) must not race the entry save. One wins, and the other reuses its result or is skipped.
4. **A check that switches auth must not drop a user's typed secret headers.** It only switches when there are none.
5. **Ignore** hides the panel action on every sandbox and survives a restart. Editing the URL brings the action back.

---

### Task C1: Saved check + `mcp_check` / `mcp_ignore` (Rust)

**Files:**
- Modify: `desktop/src-tauri/src/mcp_catalog.rs` (classify `key` vs `oauth` vs `unknown`; reuse the `mcp_test` probe), `desktop/src-tauri/src/mcp_store.rs` (`McpCheck`, `McpEntry.check`, `McpEntry.sign_in_ignored`, clearing on edit), `desktop/src-tauri/src/commands/mcp.rs` (`mcp_check`, `mcp_ignore`), `desktop/src-tauri/src/lib.rs` (register), tests beside each (`*_tests.rs`, `commands/mcp_tests.rs`)
- Also: `OAUTH_NOTE` in `mcp_catalog.rs` now describes the old flow; reword it to "Signs in with OAuth: connect it once in the app."

**Interfaces:**
- Produces: `McpCheck` (ts-rs), `McpCheckResult = "none" | "oauth" | "key" | "unknown"`, `mcp_check(id: String) -> McpEntry` (the saved entry, `check` filled, `auth` maybe switched), `mcp_ignore(id: String, ignored: bool) -> McpEntry`; `McpTestResult.needs_key: bool` (401/403 without OAuth signs).

**Tests (names and assertions):**
- `check_ok_server_is_none`
- `check_oauth_server_switches_auth_when_no_secret_headers`: `auth` becomes OAuth and `check.result == "oauth"`.
- `check_oauth_server_keeps_auth_when_secret_headers_present`
- `check_401_without_oauth_is_key`
- `check_timeout_is_unknown_with_detail`: use a short test timeout knob.
- `check_stdio_is_refused`
- `edit_changing_url_clears_check_and_ignored`
- `ignore_is_saved_and_cleared_by_edit`
- `concurrent_checks_for_one_entry_save_once_and_agree`: two `mcp_check` calls in parallel against a gated fake server; one save; both return the same result.
- `check_switch_to_oauth_marks_applied_sandboxes_pending`: through `config_hash`.

### Task C2: Connect rows + check on add (UI)

**Files:**
- Modify: `desktop/design/sketches/index.html` (3h, 5m), `desktop/src/components/{nsb-mcp-picker,nsb-sandbox-mcp,nsb-mcp,nsb-mcp-add-sheet,nsb-new-agent}.ts`, `desktop/src/{mcp-auth,mcp}.ts`, `desktop/src/ipc/mcp.ts`, `desktop/e2e/support/stub-mcp.ts`, tests in `desktop/tests/` and `desktop/e2e/{mcp,sandbox-mcp,new-agent}.spec.ts`, parity pairs `mcp-*`, `panel-mcp-*`, docs.

**Interfaces:**
- Consumes: `mcp_check`, `mcp_ignore`, `McpEntry.check`, `McpEntry.sign_in_ignored` (C1); `mcp_sign_in` / `mcp_sign_out` / `authStatus` (broker Task 5/7).
- Produces: `desktop/src/mcp-check.ts` with `ensureChecked(entries: McpEntry[]): void` (fires checks for remote entries whose check is missing or older than 24 h; one in flight per id; updates the store and emits `nsb-mcp-changed`) and `rowAction(entry, authStatus): RowAction`, a pure function mapping to the Design table, unit-tested row by row.

**Tests (names):**
- Vitest: `row_action_table` (every row of the Design table); `ticking_a_remote_server_starts_its_check_without_blocking_apply`; `connect_calls_sign_in_and_row_updates_on_event`; `add_token_opens_edit_dialog_on_headers`; `ignore_hides_the_panel_action_but_not_the_page_action`; `apply_with_unconnected_servers_sends_one_notice`; `no_warning_icon_for_needs_sign_in_only_for_real_problems`.
- Playwright: `mcp.spec.ts` `connect_then_disconnect_on_the_page`; `sandbox-mcp.spec.ts` `connect_from_the_panel_row`, `slow_check_never_delays_apply`.
