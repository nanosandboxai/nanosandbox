# Desktop polish 4 — plan (2026-12-11)

> **Status:** implemented on the desktop branch (`claude/desktop-ui-tauri-design-8b02b8`) for 0.4.0.

Source: user request with two screenshots (Sandboxes head "Import sandbox.yml |
Prune stopped"; the New sandbox sheet's "✓ Agent · Configure · Review" chips).

## Decisions (user, 2026-12-11)

- **Secret store:** the app's own encrypted vault with a key file — never
  prompts (no macOS Keychain).

## 1. Removals

- Secrets page: remove the line "Secrets live in a running sandbox's memory and
  are lost when it stops. New sandboxes read provider keys from the app's
  environment." (`desktop/src/components/nsb-secrets.ts`).
- Main rail: remove the logo (`nsb-rail.ts`; About keeps it).
- Sandboxes page: remove the **Import sandbox.yml** button. Import stays in the
  toolbar's New sandbox ▾ menu and the palette.
- New sandbox sheet: remove the "Agent · Configure · Review" step labels.
- Sketch, parity, docs and tests follow.

## 2. Bulk delete

- Sandboxes, Images, Volumes and Secrets: a checkbox per row and in the header
  (select all / some), a selection bar "N selected · Delete · Clear", one
  confirm listing what will be removed (danger), then one notification with
  the result ("3 removed, 1 failed: …"). Running sandboxes in a selection are
  stopped and removed only after the confirm says so. Keyboard: Space toggles
  the focused row, ⌘A / Ctrl+A selects all in the table.
- Rows in use are skipped with the reason (an image used by a sandbox, a volume
  a running sandbox mounts).

## 3. Project folder picker

- New sandbox → Project: a **Choose folder** button next to the field opens the
  OS's native folder picker (Tauri dialog plugin, already a dependency); the
  chosen path fills the field and goes through the existing project checks
  (git repo → Git repo | Folder default). Recent projects stay as suggestions.

## 4. The app's own secret store (replaces the Keychain)

- Vault `$NANOSB_HOME/desktop/secrets.vault`: one file, XChaCha20-Poly1305
  (exact, ≥ 2-week-old crate versions), a fresh random nonce per write, atomic
  write (tmp + fsync + rename), 0600, versioned header. Key: 32 random bytes in
  `$NANOSB_HOME/desktop/secrets.key`, 0600, created on first use; the
  `desktop/` directory 0700. Values are zeroized in memory after use.
- Same `SecretStore` trait as today, so provider keys, app-wide secret env
  values and per-sandbox secrets move without other changes; values still never
  cross IPC toward the UI, never logged, never in settings.json.
- Migration: on first launch with the new store, import existing entries from
  the Keychain once (macOS may ask one last time), then stop using it; a failed
  import is reported and can be retried from Settings. Remove the `keyring`
  dependency afterwards.
- Settings → Provider keys / Environment say "Stored encrypted by Nanosandbox"
  instead of "macOS Keychain"; a short security note in docs: protects against
  accidental exposure (backups, sync, copying the vault alone), not against
  software running as your user; deleting the key file makes the vault
  unreadable (Reset vault in Settings clears both).
- Tests: round-trip, tamper detection (bad tag → error, never a silent empty
  store), wrong/missing key file, permissions, atomic write under a simulated
  crash, migration with a fake Keychain; never the real Keychain or HOME.

## 5. Open issues

- Deferred teardown fetches only `<base>`: commits the agent made on another
  branch (or a detached HEAD) inside a sub-repo are not carried back, and a
  deleted `<base>` aborts cleanup. Fix: before teardown, if a sub-clone isn't on
  `<base>`, save its HEAD under a unique `refs/nanosb/<base>-moved-<n>` (never an
  existing ref) and say so; a missing `<base>` skips that repo with a note and
  cleanup continues for the rest; the clone dir is kept when anything couldn't
  be saved.
- Single-repo deferred `/sync` with a branch-name clash: record and fetch the
  clone's real deferred name (as multi-repo now does) instead of failing.
- WebKit checks for undo and drag-and-drop: run the kit/desktop field e2e in
  Playwright WebKit. **Needs your OK to download Playwright's WebKit browser
  (~80 MB) into the Playwright cache.**
- Still needs you: a packaged `.dmg` run, a real microVM boot, and the web-docs
  PR (your OK).

## Order

1 → 2 → 3 (UI), then 4 (secret store), then 5.
- **WebKit checks:** Playwright WebKit (user OK to download, 2026-12-11).
