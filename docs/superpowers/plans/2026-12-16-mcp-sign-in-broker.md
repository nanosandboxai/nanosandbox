# MCP Sign-in Broker Implementation Plan

> **Status:** Implemented and committed on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0 (`crates/mcp-broker`, 2026-12-16).

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Sign in to an OAuth MCP server once, in the desktop app, and let every sandbox's agent use it with no sign-in inside the VM and no long-lived token in the VM.

**Architecture:** A new FFI-free crate `crates/mcp-broker` does the OAuth 2.1 sign-in on the Mac. It keeps the tokens and runs a local HTTP proxy. The desktop app starts the proxy at launch. For an OAuth server, the agent's config gets the proxy's address instead of the server's, with no headers. The proxy adds a fresh `Authorization: Bearer` to each request, refreshes the token when needed, and streams the reply back.

**Tech Stack:** Rust 2021, tokio, hyper 1 + hyper-util (server), reqwest 0.13 with rustls + `stream` (upstream client), sha2/getrandom/base64 (PKCE, tokens), Tauri 2 IPC with ts-rs DTOs, Lit + the `@nanosandbox/ui` kit, Vitest, Playwright.

**Spec:** this document, section *Design*. It follows the MCP auth analysis of 2026-12-16 (step 2, "sign in once in the app").

---

## Design

### What the user sees

- **MCP page, Remote server dialog:** a **Sign-in** row with the options *None / headers* and *OAuth, signed in in the app*. Test connection picks OAuth on its own when the server asks for it (`McpTestResult.oauth`). An optional **Client ID** field (and a secret field) is for servers that don't let apps register themselves, such as GitHub. It is hidden behind "Use my own OAuth app".
- **MCP page, each OAuth server:** a status (`Signed in`, `Not signed in`, `Sign-in expired`) with **Sign in** or **Sign out**. Sign in opens the system browser. When the browser returns, `notify()` says "Signed in to <name>".
- **Sandbox panel MCP rows, and the MCP picker everywhere:** an OAuth server that is not signed in shows the warning icon (`rowWarning`) with the tooltip "Not signed in: the agent can't use <name> until you sign in." The row's menu has **Sign in**.
- **No restart after signing in.** The agent's config always points at the proxy, so a sign-in, a refresh or a sign-out never touches the sandbox.

### Decisions

| # | Decision | Why |
|---|----------|-----|
| D1 | The proxy runs **inside the desktop app** (v1), in a crate with no Tauri dependency. | It has direct access to the vault, and its lifecycle is simple. Moving it into `nanosb-runtime` later only needs the crate. **Limitation:** while the app is closed, sandboxes get "connection refused" for OAuth servers. |
| D2 | The guest reaches it at **`http://192.168.127.254:<port>`**, gvproxy's NAT alias for the Mac's loopback (verified in `crates/client/tests/registry_auth_live.rs`). The proxy binds **`127.0.0.1` only**. | No new runtime surface, and no change to `SandboxSpec`, so local and cloud stay compatible. A sandbox on the TSI fallback (no gvproxy) can't reach it: that is a limitation, shown as the row warning "This sandbox has no network path to the app". |
| D3 | **One port**, chosen by the OS on first start and kept in `settings.json` `mcp.broker.port`. If that port is taken at a later start, the app takes a new one, saves it, and re-applies MCP to every sandbox that has routes (each then shows "Restart to load changes"). | Agent configs must stay valid across app restarts. |
| D4 | Each (sandbox, store server) pair gets a **route**: a 256-bit random token in the URL path, `http://192.168.127.254:<port>/r/<token><upstream path>`. Routes are stored in `$NANOSB_HOME/desktop/mcp-broker/routes.json` (0600, dir 0700, atomic writes). | The path is the capability: a sandbox can reach only its own servers, and no headers are needed in the agent config. |
| D5 | **Tokens belong to the store entry**, not to the sandbox: one sign-in serves every sandbox. They are kept in the vault as account `mcp-oauth:<entry id>`, holding the client registration, refresh token, access token and its expiry. Nothing is written to `settings.json`. | Sign in once. The tokens survive an app restart. |
| D6 | The OAuth client is **dynamic client registration** (RFC 7591) with a loopback redirect `http://127.0.0.1:<ephemeral>/callback`, or the user's own client ID. A client ID metadata document (CIMD) is not used in v1. | CIMD needs a hosted HTTPS document. DCR covers Sentry, Linear, Notion, Atlassian, Stripe and Cloudflare. |
| D7 | Every sign-in uses **PKCE S256, `state`, and RFC 8707 `resource`** set to the canonical server URL. Scopes come from `WWW-Authenticate` `scope`, else the server's `scopes_supported`, else none. | MCP authorization spec, 2025-06-18 and later. |
| D8 | When the proxy has no usable token, it answers **401 with no `WWW-Authenticate`** and **404 for `/.well-known/*`**. | The agent must not start its own OAuth flow against the proxy. It reports a plain error, and the app shows Not signed in. |
| D9 | The **upstream URL must be `https://`**, or `http://localhost` / `127.0.0.1` for development (the existing `mcp_url` rule). The proxy **does not follow redirects**, and **strips the agent's `Authorization`, `Cookie`, `Host` and hop-by-hop headers**. | The bearer token must go to the resource it was issued for and nowhere else. |
| D10 | SSE transport: the proxy rewrites the `endpoint` event when its URL is on the upstream origin, so it points back to `/r/<token>…`. A URL on another origin ends the stream with an error. Streamable HTTP needs no rewrite. `Mcp-Session-Id` passes through in both directions. | Legacy SSE servers keep working for Claude, Cursor, Gemini and Crush. Codex, Goose and OpenCode still skip SSE, as before. |

### Data

- **`McpEntry.auth`** (new, `#[serde(default)]`): `McpAuth::{None, OAuth { client_id: Option<String>, client_secret_id: Option<String>, scopes: Vec<String> }}`. The client secret is stored in the vault as `mcp:<client_secret_id>`. An entry with `auth = OAuth` must have an `Http` or `Sse` transport, and its own `headers` are still sent (non-secret headers only).
- **Vault `mcp-oauth:<id>`**, as JSON: `{issuer, token_endpoint, client_id, client_secret?, refresh_token?, access_token, expires_ms, scope, resource}`.
- **`routes.json`**, version 1: `{version: 1, port, routes: {<token>: {sandbox, entry_id}}}`.

### Security notes

- Every sandbox can reach the Mac's loopback through `.254`, so the route token is the only access check. Compare it in constant time, never log it, and revoke it when the sandbox is deleted or the server is unpicked.
- Access tokens never enter the VM except as the one header the proxy adds upstream, which the VM never sees. Refresh tokens stay in the vault.
- The loopback callback listener accepts exactly one request with a matching `state`, then closes. It times out after 5 minutes.

---

## Global Constraints

- Tests never write into the real `$HOME`: run `HOME=$(mktemp -d) cargo test …`. CI fails if anything lands in `$HOME/.nanosandbox`.
- `crates/mcp-broker` must be added to `scripts/check-no-ffi.sh` in CI and must pass it (no libkrun, no Tauri).
- Build with `CARGO_INCREMENTAL=0 CARGO_PROFILE_DEV_DEBUG=0` (low disk).
- UI: sketch first in `desktop/design/sketches/index.html` (5m, 5n, 3h), use the kit (a missing control goes into `ui/`), re-capture the parity pairs and update `desktop/design/parity/README.md`.
- User-visible results go only through `notify()` / `notifyError()`. Action labels never end in "…". Icons are SVG from `icons.ts`.
- Row rule: in the dialog, the label and its help sit on the left, the control at the right end of an `nsb-row`.
- Docs move in the same change: `docs/desktop.md` (MCP store), `docs/web-docs-pending/desktop/usage.md`, the `AGENTS.md` sources table (MCP store row and per-sandbox MCP row, plus a new broker row), and the repository layout table for the new crate.
- No commits unless the user asks. Each task ends at a green test run, which is the checkpoint.

## Review Focus

1. **App closed, then reopened:** agents get "connection refused" while it is closed. After relaunch the proxy must come back on the **same port with the same routes**, so no sandbox needs a restart. Test: `broker_restarts_on_saved_port_with_saved_routes` (Task 5).
2. **Refresh token revoked or expired upstream:** the proxy answers 401 without `WWW-Authenticate`, the status becomes `expired`, and the panel row shows the warning. Test: `revoked_refresh_answers_401_and_marks_expired` (Task 3).
3. **Two sandboxes refreshing at once:** with refresh-token rotation, the second refresh would fail if both ran. There must be exactly one refresh request. Test: `concurrent_requests_refresh_once` (Task 3).
4. **Long SSE stream:** not buffered and not cut by a timeout. The token expiring mid-stream does not end it. Test: `sse_chunks_arrive_before_upstream_finishes` (Task 4).
5. **Saved port taken at start:** a new port, re-applied sandboxes and one notification. Test: `taken_port_moves_and_reapplies` (Task 5).

---

### Task 1: Crate skeleton + OAuth discovery

**Files:**
- Create: `crates/mcp-broker/Cargo.toml`, `crates/mcp-broker/src/lib.rs`, `crates/mcp-broker/src/discovery.rs`, `crates/mcp-broker/tests/support/mod.rs` (fake HTTP server helper), `crates/mcp-broker/tests/discovery.rs`
- Modify: root `Cargo.toml` (members), `scripts/check-no-ffi.sh` invocation in `.github/workflows/ci.yml`, `AGENTS.md` (layout table, no-ffi command)

**Interfaces:**
- Produces:
  - `pub struct AuthPlan { pub resource: Url, pub issuer: Url, pub authorization_endpoint: Url, pub token_endpoint: Url, pub registration_endpoint: Option<Url>, pub scopes: Vec<String>, pub code_challenge_s256: bool }`
  - `pub async fn discover(http: &reqwest::Client, server_url: &Url) -> Result<AuthPlan, BrokerError>`
  - `pub enum BrokerError { Discovery(String), Registration(String), SignIn(String), Token(String), Http(String) }`, implementing `Display` with plain-language messages
  - `pub fn canonical_resource(server_url: &Url) -> Url` (lowercase scheme and host, no fragment, no trailing slash unless the path is `/`)
  - `tests/support::FakeServer::start(routes) -> FakeServer { url, hits() }`

- [ ] **Step 1: Write failing tests** in `tests/discovery.rs`:
  - `follows_resource_metadata_from_www_authenticate`: the server returns 401 with `WWW-Authenticate: Bearer resource_metadata="<fake>/.well-known/oauth-protected-resource/mcp", scope="read write"`. The test asserts `plan.issuer`, `plan.token_endpoint`, `plan.scopes == ["read","write"]`.
  - `falls_back_to_well_known_path_then_root`: no header. `/.well-known/oauth-protected-resource/mcp` returns 404, the root one returns 200.
  - `authorization_server_metadata_falls_back_to_openid_configuration`.
  - `refuses_when_s256_not_supported`: `code_challenge_methods_supported: ["plain"]` gives `Err(Discovery)`.
  - `canonical_resource_drops_fragment_and_trailing_slash`.
- [ ] **Step 2:** Run `HOME=$(mktemp -d) cargo test -p nanosb-mcp-broker --test discovery`. Expected: FAIL (crate missing).
- [ ] **Step 3: Implement `discover`.** Order: an unauthenticated `POST` with an MCP `initialize` body reads `WWW-Authenticate`. Then RFC 9728 metadata (header URL, else path-suffixed well-known, else root). Then RFC 8414 `/.well-known/oauth-authorization-server<issuer path>`, else `/.well-known/openid-configuration`. The reqwest client uses `redirect::Policy::none()` and a 10 s timeout.
- [ ] **Step 4:** Run the same command. Expected: PASS. Also run `scripts/check-no-ffi.sh nanosb-mcp-broker`. Expected: OK.

### Task 2: Client registration and the browser sign-in

**Files:**
- Create: `crates/mcp-broker/src/{pkce.rs,register.rs,signin.rs,tokens.rs}`, `crates/mcp-broker/tests/signin.rs`

**Interfaces:**
- Consumes: `AuthPlan`, `BrokerError` (Task 1)
- Produces:
  - `pub struct ClientCreds { pub client_id: String, pub client_secret: Option<String> }`
  - `pub async fn register(http, plan: &AuthPlan, redirect_uri: &Url) -> Result<ClientCreds, BrokerError>`. The client name is `"Nanosandbox"`; it sends `token_endpoint_auth_method: "none"`, `grant_types: ["authorization_code","refresh_token"]`, `redirect_uris: [redirect_uri]`.
  - `pub struct TokenSet { pub access_token: String, pub refresh_token: Option<String>, pub expires_ms: u64, pub scope: String }` (Debug redacts both tokens)
  - `pub async fn sign_in(http, plan: &AuthPlan, client: Option<ClientCreds>, open: impl FnOnce(&Url) -> Result<(), String>, timeout: Duration) -> Result<(ClientCreds, TokenSet), BrokerError>`. It binds `127.0.0.1:0`, builds the redirect URI, registers when `client` is `None`, opens the authorize URL (`response_type=code`, `code_challenge`, `code_challenge_method=S256`, `state`, `resource`, `scope`), waits for one callback, and exchanges the code (with `resource` again).
  - `pub async fn refresh(http, token_endpoint: &Url, client: &ClientCreds, refresh_token: &str, resource: &Url) -> Result<TokenSet, BrokerError>`. A new refresh token replaces the old one; without one, the old one is kept.

- [ ] **Step 1: Write failing tests** in `tests/signin.rs`, using a fake authorization server whose `/authorize` the test "browser" (the `open` closure) follows with reqwest:
  - `full_sign_in_registers_then_exchanges_code`: asserts that the token request carried `code_verifier` whose S256 equals the `code_challenge`, that `resource` was in both requests, and that `TokenSet.refresh_token == Some("r1")`.
  - `uses_given_client_without_registering`: the registration endpoint gets zero hits.
  - `wrong_state_is_refused_and_listener_keeps_waiting`: a callback with a bad `state` returns 400, then the good one succeeds.
  - `times_out_after_timeout`: `Duration::from_millis(200)` gives `Err(SignIn("timed out…"))`.
  - `refresh_keeps_old_refresh_token_when_none_returned`.
  - `token_set_debug_hides_tokens`: `format!("{:?}")` contains neither token.
- [ ] **Step 2:** Run `HOME=$(mktemp -d) cargo test -p nanosb-mcp-broker --test signin`. Expected: FAIL.
- [ ] **Step 3:** Implement the four files. `pkce.rs` makes a 32-byte verifier from `getrandom`, base64url without padding. The callback page served to the browser says "Signed in. You can close this tab." in plain HTML.
- [ ] **Step 4:** Run again. Expected: PASS.

### Task 3: Token keeper (storage, single-flight refresh, status)

**Files:**
- Create: `crates/mcp-broker/src/keeper.rs`, `crates/mcp-broker/tests/keeper.rs`

**Interfaces:**
- Consumes: `TokenSet`, `ClientCreds`, `refresh` (Task 2)
- Produces:
  - `pub struct Grant { pub issuer: Url, pub token_endpoint: Url, pub resource: Url, pub client: ClientCreds, pub tokens: TokenSet }`, with serde so it can be stored as the vault JSON from *Data*.
  - `pub trait GrantStore: Send + Sync { fn load(&self, entry_id: &str) -> Result<Option<Grant>, String>; fn save(&self, entry_id: &str, g: &Grant) -> Result<(), String>; fn delete(&self, entry_id: &str) -> Result<(), String>; }`
  - `pub enum AuthState { SignedOut, SignedIn { expires_ms: u64 }, Expired, Error(String) }`
  - `pub struct Keeper` with `new(store: Arc<dyn GrantStore>, http) -> Self`, `async fn bearer(&self, entry_id: &str) -> Result<String, AuthState>` (refreshes when less than 60 s are left; one refresh at a time per entry, through a per-entry `tokio::sync::Mutex`), `async fn invalidate(&self, entry_id: &str)` (called after an upstream 401, forces the next `bearer` to refresh), `fn state(&self, entry_id: &str) -> AuthState`, and `fn subscribe(&self) -> tokio::sync::broadcast::Receiver<(String, AuthState)>`.

- [ ] **Step 1: Write failing tests:**
  - `fresh_token_is_returned_without_refresh`.
  - `near_expiry_refreshes_and_saves`: the store sees the new tokens.
  - `concurrent_requests_refresh_once`: 10 concurrent `bearer` calls give 1 refresh hit, and all get the same token.
  - `revoked_refresh_answers_401_and_marks_expired`: the token endpoint returns `invalid_grant`, so `bearer` returns `Err(AuthState::Expired)`, the state is `Expired`, the subscriber gets `(id, Expired)`, and the grant stays stored (Sign out deletes it, not a failure).
  - `no_grant_is_signed_out`.
- [ ] **Step 2:** Run `HOME=$(mktemp -d) cargo test -p nanosb-mcp-broker --test keeper`. Expected: FAIL.
- [ ] **Step 3:** Implement `keeper.rs`.
- [ ] **Step 4:** Run. Expected: PASS.

### Task 4: The proxy

**Files:**
- Create: `crates/mcp-broker/src/{proxy.rs,routes.rs,sse.rs}`, `crates/mcp-broker/tests/proxy.rs`

**Interfaces:**
- Consumes: `Keeper` (Task 3)
- Produces:
  - `pub struct Route { pub sandbox: String, pub entry_id: String, pub upstream: Url, pub headers: Vec<(String, String)> }`
  - `pub trait RouteTable: Send + Sync { fn get(&self, token: &str) -> Option<Route>; }`. The lookup compares tokens in constant time (`subtle` or an equivalent loop over the fixed-length hex).
  - `pub struct Proxy` with `async fn bind(addr: SocketAddr, routes: Arc<dyn RouteTable>, keeper: Arc<Keeper>, http: reqwest::Client) -> std::io::Result<Self>`, `fn local_addr(&self) -> SocketAddr`, `async fn shutdown(self)`.
  - `pub fn rewrite_endpoint(data: &str, upstream: &Url, prefix: &str) -> Result<String, ()>` (in `sse.rs`)

- [ ] **Step 1: Write failing tests** (fake upstream records request headers):
  - `adds_bearer_and_strips_agent_auth_cookie`: the agent sends `Authorization: Bearer other` and `Cookie: x`. Upstream sees only `Authorization: Bearer <keeper token>`, no cookie, `Host` = the upstream host, and the route's extra headers.
  - `passes_mcp_session_id_both_ways`.
  - `unknown_token_is_404_and_well_known_is_404`.
  - `no_grant_is_401_without_www_authenticate`.
  - `upstream_401_invalidates_and_retries_once`: the first upstream answer is 401 and the second 200. The agent sees 200, and the token endpoint got 1 hit. This applies only to requests whose body is buffered (≤ 16 MiB, `POST`). A `GET` stream gets the 401 passed on, with `WWW-Authenticate` removed.
  - `redirect_is_not_followed`: upstream 302 to another host is returned to the agent as 502 "The server redirected to another address".
  - `sse_chunks_arrive_before_upstream_finishes`: upstream sends one event, then holds for 2 s. The agent reads the first event in under 500 ms.
  - `sse_endpoint_event_is_rewritten_to_route_path`, plus `sse_endpoint_on_other_origin_ends_stream`.
  - `request_body_over_16_mib_is_413`.
- [ ] **Step 2:** Run `HOME=$(mktemp -d) cargo test -p nanosb-mcp-broker --test proxy`. Expected: FAIL.
- [ ] **Step 3:** Implement. The server is hyper 1 `http1` with `hyper_util::rt::TokioIo`. The upstream URL is `route.upstream` origin + the request path after `/r/<token>` + the query. Bodies stream with `reqwest::Body::wrap_stream` and `Response::bytes_stream`. There is no total timeout on the upstream client, only a 10 s connect timeout.
- [ ] **Step 4:** Run. Expected: PASS. Then run `cargo clippy -p nanosb-mcp-broker --all-targets -- -D warnings`. Expected: clean.

### Task 5: Desktop wiring (vault, routes file, start-up, IPC)

**Files:**
- Create: `desktop/src-tauri/src/mcp_broker.rs`, `desktop/src-tauri/src/mcp_broker_tests.rs`, `desktop/src-tauri/src/commands/mcp_auth.rs`
- Modify: `desktop/src-tauri/Cargo.toml` (dep on `nanosb-mcp-broker`), `desktop/src-tauri/src/lib.rs` (start in `setup`, register commands), `desktop/src-tauri/src/mcp_store.rs` (`McpEntry.auth`, `McpAuth`; validation: OAuth needs Http/Sse), `desktop/src-tauri/src/settings_store.rs` (`mcp.broker.port`, refused by `settings_set` like the rest of `mcp.*`), `desktop/src-tauri/src/dto.rs`

**Interfaces:**
- Consumes: `Proxy`, `Keeper`, `GrantStore`, `RouteTable`, `discover`, `sign_in` (Tasks 1–4); `VaultStore` (`vault.rs`)
- Produces:
  - `pub struct VaultGrants(VaultStore)` implementing `GrantStore` (account `mcp-oauth:<id>`)
  - `pub struct RouteFile` (path `$NANOSB_HOME/desktop/mcp-broker/routes.json`) implementing `RouteTable`, plus `fn route_for(&self, sandbox: &str, entry: &McpEntry) -> Result<String /*token*/, ApiError>` (creates a route or returns the existing one), `fn revoke_sandbox(&self, sandbox: &str)`, `fn revoke_entry(&self, entry_id: &str)`, `fn sandboxes(&self) -> Vec<String>`
  - `pub const GUEST_HOST: &str = "192.168.127.254";`
  - `pub fn guest_url(port: u16, token: &str, upstream: &Url) -> String`, giving `http://192.168.127.254:<port>/r/<token><path>[?query]`
  - `pub struct Broker { port, routes, keeper, proxy }`, with `async fn start(home: &Path, vault: VaultStore) -> Result<(Broker, StartNote), ApiError>`, where `StartNote::{Same, Moved { from: u16, to: u16 }}`
  - IPC (ts-rs DTO `McpAuthStatus { id: String, state: "signed_out"|"signing_in"|"signed_in"|"expired"|"error", expires_ms: Option<u64>, error: Option<String> }`): `mcp_auth_status() -> Vec<McpAuthStatus>`, `mcp_sign_in(id: String) -> McpAuthStatus` (opens the browser with `tauri-plugin-opener`, 5 min timeout), `mcp_sign_out(id: String) -> McpAuthStatus` (deletes the grant). Event `app://mcp-auth` carries `McpAuthStatus` on every change.

- [ ] **Step 1: Write failing tests** in `mcp_broker_tests.rs`:
  - `broker_restarts_on_saved_port_with_saved_routes`: start, add a route, drop it, start again. Same port, and `get(token)` still resolves.
  - `taken_port_moves_and_reapplies`: occupy the saved port with a `TcpListener`. `start` returns `Moved{..}` and saves the new port. The desktop's start-up handler calls `sandbox_mcp::apply` for each of `routes.sandboxes()` (assert through a counting fake) and sends one `notify` message.
  - `routes_file_is_0600_in_0700_dir`.
  - `route_for_is_stable_per_sandbox_and_entry`, `revoke_sandbox_drops_only_its_routes`.
  - `entry_with_oauth_and_stdio_is_refused` (in `mcp_store_tests.rs`).
  - `settings_set_refuses_broker_port`.
- [ ] **Step 2:** Run `HOME=$(mktemp -d) cargo test -p nanosb-desktop mcp_broker`. Expected: FAIL.
- [ ] **Step 3:** Implement. The broker runs on Tauri's async runtime. `StartNote::Moved` gives `notify("MCP sign-in moved to port <to>: restart sandboxes that use signed-in servers")` from the frontend listener. A start failure other than a taken port leaves OAuth servers unusable, and their rows say "The app's MCP sign-in proxy isn't running".
- [ ] **Step 4:** Run `HOME=$(mktemp -d) cargo test -p nanosb-desktop`. Expected: PASS, bindings regenerated (`desktop/src/ipc/bindings/McpAuthStatus.ts`, `McpAuth.ts`). Then run `cargo clippy -p nanosb-desktop --all-targets --no-deps -- -D warnings`. Expected: clean.

### Task 6: Agent configs point at the proxy

**Files:**
- Modify: `desktop/src-tauri/src/mcp_store.rs` (`resolve`), `desktop/src-tauri/src/sandbox_mcp.rs` (`resolve`, `check_picks`, `forget`, unpick in `apply`), `desktop/src-tauri/src/commands/{agents.rs,env.rs,mcp.rs}` (pass the broker; revoke on store delete), tests in `sandbox_mcp_tests.rs`, `mcp_store_tests.rs`

**Interfaces:**
- Consumes: `RouteFile::route_for`, `guest_url`, `Broker.port` (Task 5)
- Produces:
  - `pub fn resolve(entry: &McpEntry, store: &dyn SecretStore, via: Option<&BrokerRoute>) -> Result<McpServerConfig, String>`, where `pub struct BrokerRoute { pub url: String }`. For `auth = OAuth`, `via` is required: url = `via.url`, and the headers are none (the proxy adds them).
  - `sandbox_mcp::resolve(entries, picks, yml, store, sandbox: &str, broker: Option<&Broker>)`

- [ ] **Step 1: Write failing tests:**
  - `oauth_entry_resolves_to_guest_url_without_headers`: the url starts with `http://192.168.127.254:` and the headers are empty.
  - `oauth_entry_without_broker_is_refused_with_plain_message`.
  - `header_entry_is_unchanged` (regression).
  - `forget_revokes_routes`, `unpicking_on_apply_revokes_route`, `deleting_store_entry_revokes_its_routes_and_grant`.
  - Per-agent config check: in the existing `config_gen` test style, every MCP-capable agent's generated file contains the guest URL. For Codex the http entry has no `http_headers`.
- [ ] **Step 2:** Run `HOME=$(mktemp -d) cargo test -p nanosb-desktop sandbox_mcp mcp_store`. Expected: FAIL.
- [ ] **Step 3:** Implement. `config_hash` adds `auth`, so switching a server to OAuth marks sandboxes as having changes to apply.
- [ ] **Step 4:** Run the full `HOME=$(mktemp -d) cargo test -p nanosb-desktop`. Expected: PASS.

### Task 7: UI (sketch, dialog, page, picker rows)

**Files:**
- Modify: `desktop/design/sketches/index.html` (5m page status + Sign in, 5n dialog Sign-in row + own OAuth app, 3h row warning "Not signed in" + menu Sign in), `desktop/src/components/{nsb-mcp-dialog,nsb-mcp,nsb-mcp-picker,nsb-sandbox-mcp}.ts`, `desktop/src/mcp.ts`, `desktop/src/ipc/mcp.ts`, `desktop/e2e/support/stub-mcp.ts`, `desktop/e2e/{mcp,sandbox-mcp,parity}.spec.ts`, `desktop/tests/{nsb-mcp-dialog,nsb-sandbox-mcp}.test.ts`, `desktop/design/parity/*` + its README

**Interfaces:**
- Consumes: IPC `mcp_auth_status`, `mcp_sign_in`, `mcp_sign_out`, event `app://mcp-auth` (Task 5); `rowWarning(reason)` (`desktop/src/components/row-warning.ts`)
- Produces: `desktop/src/mcp-auth.ts` with `authStatus(id): McpAuthStatus | undefined` (a store kept by the event) and `signIn(id): Promise<void>` (notifies "Signed in to <name>" or `notifyError`)

Copy (exact):
- Dialog row label "Sign-in", help "How the app reaches this server". Options: "None or headers", "OAuth, signed in in the app". Link "Use my own OAuth app" reveals "Client ID" and "Client secret".
- Test connection, when the server uses OAuth: it selects OAuth and shows "This server signs in with OAuth. Sign in from the MCP page after saving."
- Page status chips: "Signed in", "Not signed in", "Sign-in expired". Buttons: "Sign in", "Sign out".
- Row warning tooltips: "Not signed in: the agent can't use <name> until you sign in." / "Sign-in expired: sign in again to <name>." / "The app's MCP sign-in proxy isn't running."

- [ ] **Step 1:** Sketch first: add the three states to `index.html` 5m / 5n / 3h, using the existing `b-warn` symbol and tooltip pattern.
- [ ] **Step 2: Write failing tests:**
  - Vitest: `oauth_server_not_signed_in_shows_warning_with_reason`; `sign_in_from_row_menu_calls_ipc_and_notifies`; `dialog_test_with_oauth_selects_oauth`; `auth_event_updates_row_without_reload`.
  - Playwright (stub IPC): `mcp.spec.ts` `sign_in_then_sign_out_updates_chip`; `sandbox-mcp.spec.ts` `not_signed_in_row_has_sign_in_in_menu`.
- [ ] **Step 3:** Run `npm --prefix desktop test` and `npm --prefix desktop run test:e2e -- mcp sandbox-mcp`. Expected: FAIL.
- [ ] **Step 4:** Implement.
- [ ] **Step 5:** Run both again, plus `npm --prefix desktop run build`. Expected: PASS. Then `NSB_PARITY=1 npm --prefix desktop run test:e2e -- parity -g "mcp"` re-captures `mcp-*`, `panel-mcp-*`; update the parity README rows.

### Task 8: Docs and live check

**Files:**
- Modify: `docs/desktop.md` (MCP store: "Signing in to a server"; Limitations: app must be open, TSI fallback), `docs/web-docs-pending/desktop/usage.md`, `AGENTS.md` (sources table: new row "Desktop MCP sign-in broker" naming `crates/mcp-broker/src/*`, `desktop/src-tauri/src/mcp_broker.rs`, `commands/mcp_auth.rs`, `routes.json`, vault `mcp-oauth:<id>`, port `mcp.broker.port`, guest host `192.168.127.254`; extend the MCP store and per-sandbox MCP rows), `.claude/skills/nanosandbox-desktop-ui/SKILL.md` only if a new UI rule came up

- [ ] **Step 1:** Write the docs. Run `grep -rn "agent signs in itself\|OAUTH_NOTE" --include='*.md' --include='*.ts' --include='*.rs' .` and update every place that still says the agent signs in itself.
- [ ] **Step 2: Live check** (real runtime, `npm --prefix desktop run tauri dev`). Add Linear's or Sentry's remote server as OAuth, sign in, and create one Claude sandbox and one Codex sandbox with it. In each, ask the agent to list the server's tools. Expected: tools listed, no sign-in prompt in the VM. Then quit and relaunch the app: the tools are still listed with no restart. Then Sign out: the agent's next call fails, and the row shows the warning. Record the result in `docs/reports/` (date, agents, servers, pass/fail).
- [ ] **Step 3:** Also confirm in the live run that each agent accepts an `http://` remote URL. If one refuses, record which one and keep that agent on its own sign-in for now (the panel's warning names the reason). That is a follow-up, not a blocker.

---

## Later (not in this plan)

- Host the proxy in `nanosb-runtime` so it keeps working while the app is closed (the crate moves as is; only the grant store changes).
- A client ID metadata document hosted on the docs site, for servers that prefer CIMD over DCR.
- Route static secret headers through the proxy too, so no secret reaches the agent's config file.
