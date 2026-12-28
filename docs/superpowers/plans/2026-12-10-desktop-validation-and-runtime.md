# Field validation + desktop-owned runtime — plan (2026-12-10)

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

Source: user request — "make sure each field validates what kind of values
are written there (in CPU you can't write letters, etc.) — all fields — and
enrich the agent skills", and "the desktop should manage the nanosandbox
runtime by itself when installed and opened … so 'The runtime is not running
or cannot be reached. Retry, or restart the app.' does not happen."

## What I found

| Area | Finding |
|---|---|
| Number fields | The kit's number field renders a text input with `inputmode="decimal"`: letters can be typed. `positiveInt()` / `gbToMb()` (`desktop/src/new-agent.ts`) then return `null`, and the field **silently falls back to the agent default** — no error shown. Same pattern in Settings → Sandboxes and Terminal. |
| Other fields | 26 kit text fields/comboboxes in 13 components. Some have validators (env names/values, key names, volume names, image references, shortcuts), others none (Branch, Model, Prompt, sandbox name, secrets, filters). Rules differ per screen; nothing checks that every field has one. |
| Runtime start | `runtime_mgr::ensure` reuses any helper that answers `hello` (never replaced, even if older or incompatible), otherwise spawns one **detached** (`setsid`, outlives the app) and waits **3 s** (`SPAWN_WAIT`) — first launch after a build or a cold disk often exceeds it (seen today: "did not answer within 3000 ms", then the retry worked). |
| Runtime health | Nothing watches the helper after start. If it crashes or is killed, every call fails with "The runtime is not running or cannot be reached. Retry, or restart the app." until the user clicks Retry or restarts. |
| Install | `bundled.rs` stages bundled runtime files into `$NANOSB_HOME` only when **missing**; an older installed runtime always wins, so an app update can keep running an old helper/libs (the "outdated" banner then only tells the user). No check that the helper is codesigned with the hypervisor entitlement or that `libkrunfw` loads before the first sandbox fails. |

## Part A — Every field validates its values

**A.1 Kit (`ui/`)**
- `nsb-text-field` gets `kind`: `integer`, `decimal`, `name` (`[A-Za-z0-9._-]`), `env-name` (`[A-Za-z_][A-Za-z0-9_]*`), `git-ref`, `path`, `url`, `text` (default). It **blocks disallowed characters as you type** (`beforeinput`; paste is filtered and, if anything was dropped, a short inline note says so) and validates `min` / `max` / `step` / `maxlength` / `required` on blur and submit.
- A `validate(value) => string` hook for field-specific rules; the message shows under the field (`error`), `aria-invalid` set, `setValidity` so forms refuse to submit.
- Same for `nsb-combobox` (free text still validated). Steppers clamp to min/max.
- Kit size: this does not fit the 28 KB gate (≈0.1 KB left). **Decision K2:** raise it to 30 KB gz.

**A.2 Desktop — one rule table**
- `desktop/src/validation.ts`: one entry per field type, used by every screen and mirrored in Rust (the backend never trusts the UI):

| Field | Rule |
|---|---|
| vCPUs | integer 1 … host CPUs |
| Memory (GB) | decimal, step 0.5, 0.5 … host RAM |
| Timeout (s) | integer ≥ 1 (blank = none) |
| Disk quota, scrollback, font size | integers in their ranges |
| Sandbox / volume / secret name | `name`, 1–63 chars, not `.`/`..` |
| Branch | git ref rules (`git check-ref-format` subset), no spaces |
| Model | from the agent's list or `provider/model` form, no spaces |
| Env names / provider key names | `env-name` + reserved list (existing) |
| Env values / key values | ≤ 32 KiB, no NUL (existing) |
| Image reference | existing `referenceError` |
| Paths (project, env file, folder) | absolute, exists, right kind (file / folder) |
| Prompt | required in Headless mode, ≤ 32 KiB |
| Filters / search | free text (explicitly marked) |

- Invalid input is **never** silently replaced by a default: the field shows the error and Create / Save stay disabled until it's fixed.
- Guard test: every `<nsb-text-field>` / `<nsb-combobox>` in `desktop/src/components` declares a `kind` or a validator, or is marked free text with a reason.
- Rust: `new_agent::prepare`, settings, env, volumes, secrets reject the same values with the same plain messages.

**A.3 Agent skill + docs**
- `.claude/skills/nanosandbox-desktop-ui/SKILL.md` and `docs/desktop-ui.md`: a "Field validation" section — every input has a kind; block wrong characters while typing; show the reason under the field; never fall back silently; disable submit while invalid; mirror the rule in Rust; the rule table location; test expectations (one Vitest per rule, one e2e per form).

**Tests:** kit (each kind blocks/accepts, paste filtering, min/max, validity), Vitest per rule, e2e: typing letters in vCPUs does nothing; 0 / 999 show the range error and disable Create.

## Part B — The desktop owns the runtime's lifecycle

**B.1 Install and update (first launch and every launch)**
> **Superseded (2026-12-15):** the desktop no longer installs into `$NANOSB_HOME/{bin,libs,guest-bin}` with `.prev` copies; it installs into its own `$NANOSB_HOME/desktop/runtime/<version>/` (see `docs/desktop.md`, Runtime, and `docs/plans/2026-12-15-install-and-runtime-management.md`, Phase 0).
- The app bundle is the source of truth for the desktop: on launch, `bundled.rs` compares versions and **installs or updates** the runtime files in `$NANOSB_HOME` when the bundled runtime is newer (atomic replace, old files kept as `.prev` until the new helper answers; never while a sandbox is using them — then it waits and says so). An installed runtime that is **newer** than the bundle still wins.
- Pre-flight checks before starting anything, each with a plain fix: helper codesigned with the hypervisor entitlement (re-sign ad hoc, like the SDK provisioner), `libkrunfw` present and loadable, `gvproxy` executable, socket path length (existing), free disk.

**B.2 Start**
- Start the helper with a progressive wait (show "Starting the runtime…" in the status bar after 0.5 s; give up only after **20 s**) instead of 3 s; the window opens immediately and pages show a loading state, not an error.
- A helper already running from an **older** version: replaced automatically when no sandbox is running (graceful stop → start the new one); with sandboxes running, the app keeps using it and offers **Restart runtime** (sandboxes keep running — verify the supervisors survive a helper restart; if they don't, the prompt says so).

**B.3 Supervise (while the app is open)**
- A health watcher pings the helper every 5 s (and on window focus). If it stops answering or exits, the app **restarts it automatically** with backoff (1 s, 2 s, 5 s, 10 s, then every 30 s), reconnects the panes and the watchers, and shows a calm status ("Runtime restarted" toast; a banner only after 3 failed attempts).
- After 3 failed attempts: a banner with the helper's own last log line, **Restart runtime** and **Repair installation** (re-stage the bundled runtime) actions — never "restart the app".
- Calls made while it restarts wait (up to 10 s) instead of failing immediately.

**B.4 Quit**
- **Decision R1:** on quit, leave the helper running (today; the CLI/TUI share it) **or** stop it when the app started it and no sandbox is running. Recommended: stop it when the app started it, nothing runs, and no other client is connected; otherwise leave it.

**B.5 UI**
- Status bar: runtime state (Starting / Running / Restarting / Needs attention) with a click to Settings → Runtime & storage.
- Settings → Runtime & storage: version, source (bundled / installed), state, last restart, **Restart runtime**, **Repair installation**, **Open helper log**.
- Error texts: "The runtime is not running…" is replaced by the state above; calls during a restart say "The runtime is restarting — try again in a moment" only if the wait times out.

**Tests:** Rust (version compare and staging, pre-flight checks with fakes, progressive wait, watcher restarts with a fake helper that dies, backoff, older-helper replacement when idle, refuse while sandboxes run, quit policy), Vitest (status bar states, banner after 3 failures, actions), e2e with the stub (helper dies → toast → back to Running; repeated failure → banner with actions). Live check: kill the helper while the app runs — the app restarts it and panes reconnect.

**Compatibility:** no protocol or SandboxSpec change; the helper stays the shared front door for CLI/TUI/SDK; the desktop only starts/stops/updates the helper it manages and never kills a helper another tool started while that tool's sandboxes run.

## Order

1. Part A (kit kinds + rule table + every form + skill).
2. Part B.1–B.3 (install/update, start, supervise) — the fix for the error you saw.
3. Part B.4–B.5 (quit policy, UI).

## Decisions needed

- **K2:** raise the kit size gate 28 → 30 KB gz for input kinds and validation (recommended), or keep 28 KB and put the rules app-side only.
- **R1:** on quit, stop the helper the app started when nothing runs and no other client uses it (recommended), or always leave it running.
- **R2:** with sandboxes running and an older helper, offer **Restart runtime** (recommended), or replace it automatically anyway.

## Decisions (user, 2026-12-10: "Approve as recommended")

- **K2:** kit gate 28 → 30 KB gz.
- **R1:** on quit, stop the helper only if the app started it, no sandbox is running and no other client is connected; otherwise leave it.
- **R2:** with sandboxes running and an older helper, offer **Restart runtime**; replace automatically only when idle.
