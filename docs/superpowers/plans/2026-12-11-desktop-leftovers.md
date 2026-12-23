# Desktop leftovers — plan (2026-12-11)

> **Status:** a record of the leftovers as of 2026-12-11. The P3 items have not been checked off.

Source: user request "add plan for fix the leftovers", plus the image-pull
crash in their screenshot (`Pull 'ghcr.io/nanosandboxai/nanosandbox/claude:latest'
failed: pull task: task 8 panicked with message "Attempted to create a NULL
object."`). Everything below was parked during review or found since.

## P0 — Image pulls crash in the runtime (user-visible, blocks sandboxes)

**Found:** the helper log (`$NANOSB_HOME/logs/helper.log`) shows
`thread 'tokio-rt-worker' panicked at security-framework-3.7.0/src/policy.rs:17:1:
Attempted to create a NULL object.` The pull uses `oci-client` 0.18 → `reqwest`
0.13 → `rustls-platform-verifier` → macOS `SecPolicyCreateSSL`, which returns
NULL in the detached (`setsid`) helper, and the crate panics instead of
returning an error. So every TLS pull from the desktop-started helper fails.

1. Reproduce outside the app: start `nanosb-runtime serve` the way the desktop
   does (detached, own session, scratch `NANOSB_HOME`) and pull an image;
   compare with a foreground `nanosb pull`. Confirm the trigger (session /
   Security framework context).
2. Fix in the runtime (additive, same behaviour for every front door): give
   the OCI client an explicit TLS root store instead of the platform
   verifier — the OS trust store via `rustls-native-certs` (keeps corporate
   CAs) with `webpki-roots` as fallback — through `oci-client`'s
   `ClientConfig` (extra root certificates / its TLS feature flags), or pin
   `reqwest` features accordingly. Never let a TLS setup failure panic:
   map it to a pull error.
3. Test: a unit test that building the pull client never panics; a live
   pull from a detached helper (scratch home) on macOS; Linux unchanged.
   Per AGENTS.md: check the cloud node agent / shim pull path uses the same
   code and state the impact; `cargo test -p runtime --lib`.

## P1 — Runtime lifecycle details (desktop)

- Disk-full install failure: Restart falls back to the bundle-path helper
  against the old files in `$NANOSB_HOME` → start the installed helper
  instead when the install fails (files match).
- Interrupted-install marker: finish only when the bundle version equals
  the marker's version; otherwise roll back to `.prev`.
- `runtime_info` runs `lsof` on every call (~1 s with a connected client):
  cache the client count for a few seconds; compute it only for confirms
  and quit.
- `askRuntime`: guard against double clicks while `runtime_info` loads.
- Linux Restart: when the client count is unknown, show the confirm with
  "Other tools connected to the runtime may be disconnected."

## P2 — UI and kit

- Toasts: long titles/details now wrap and clamp (done 2026-12-11); add a
  "Copy details" action on error toasts so the raw message can be copied.
- Kit card `heading`/`hint` slots ("Find a setting" highlights the whole
  heading today).
- The old `confirm.ts` scrim dialog (Sandboxes, Secrets, Workspace) → kit
  `nsb-dialog`.
- Interactive kit chip (the panel's Env / MCP / Snapshots counts are
  hand-rolled buttons around `nsb-chip`).
- Kit warning tone for toasts (warnings show the info icon today).
- Native undo after a filtered paste / refused insert.
- Kit budget: 30 KB gz gate with little left — trim or re-budget before
  the items above.

## P3 — Workspace, projects, env

- Multi-repo: skipped top-level files are only logged in the desktop
  (show a notification); the TUI's skip reason is always "symlink or > 50 MB";
  add a total size cap for copied top-level files.
- TUI: no "Not a git repository" note for `sandbox.yml` panels that end up
  in Folder mode.
- Splitter: first paint uses 340 px, then jumps to the saved width; on a
  narrow window End saves the half-width limit as the preference.
- Settings broadcast vs response ordering can briefly show stale values
  (two quick saves).
- Recreate for multi-repo projects (refused today).
- `nanosb apply` / Import sandbox.yml: decide whether `project:` should
  get a clone like `/add --project` (today it mounts the folder).

## P4 — Checks that need a real machine / release

- WKWebView check of dialogs, popovers and sheets in the real Mac window.
- A packaged `.dmg`: first-launch install, quarantine cleared, quit policy
  (⌘Q / last window) against the real helper.
- A real microVM: start-up progress phases, Apply and recreate (branch
  resumed), sandboxes surviving a runtime restart.
- CI: exec-agent job (build for musl); a release dry run of the desktop
  jobs; web-docs PR (needs the user's OK).
- Flaky tests under heavy load: `runtime_mgr` 500 ms timings, the kit
  overlays test in parallel — raise budgets or isolate.

## Order

P0 first (it blocks using the app), then P1, P2 (copy-details + kit items
together, one kit budget decision), P3, and P4 as the user can run them.

## Decisions needed

- **L1 — TLS trust for image pulls:** OS trust store via
  `rustls-native-certs` with `webpki-roots` fallback (recommended: keeps
  corporate CAs and works in a detached process), or `webpki-roots` only
  (simplest, ignores locally added CAs).
- **L2 — kit budget:** raise the gate 30 → 32 KB gz for P2's kit items
  (recommended), or trim first.
- **L3 — sandbox.yml projects:** keep mounting the folder (today), or clone
  like `/add --project`.

## Decisions (user, 2026-12-11: "Approve as recommended")

- **L1:** OS trust store via `rustls-native-certs`, `webpki-roots` fallback.
- **L2:** kit gate 30 → 32 KB gz.
- **L3:** `sandbox.yml` projects keep mounting the folder (document it; no change).
