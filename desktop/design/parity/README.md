# Visual parity with the sketches

**The app pictures (`*-app.png`) show the app in its present look; the sketch
pictures are older.** `../sketches/index.html` says what a screen holds and
does; its colours, type, shapes, toolbar, rail and status bar are superseded
(`docs/desktop-ui.md`, *The look*), and so are the notes below about them. Each
pair here is the sketch screen next to the built app, both at 1180×720. The
Artifacts screens have no sketch: `artifacts-app.png`,
`artifacts-light-app.png` and `panel-artifacts-app.png`
(`-g artifacts` in `e2e/parity.spec.ts`).

| Screen | Sketch | App |
|--------|--------|-----|
| 1 · Workspace · Tabs (`#tabs`, the default layout) | `ws-tabs-sketch.png` | `ws-tabs-app.png` (stub screen `ws`; this pair and `settings-sketch.png` come from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts`) |
| 1b · Workspace · Grid (`#ws`) | `ws-sketch.png` | `ws-app.png` (stub screen `ws-grid`) |
| 1b · Workspace pane starting (`#ws`, the goose pane) | `pane-loading-sketch.png` (the pane only) | `pane-loading-app.png` (stub screen `ws-grid`, the goose pane at 1180×720; `parity_pane_loading_*` in `e2e/parity.spec.ts`) |
| 1c · Start-up states (`#ws-start`): starting (log hidden / shown: the steps stay where they are), a create that failed before its sandbox existed (failed step, reason, Retry · Hide log · Close pane, "The sandbox didn't start, so there is no boot log."), a stopped sandbox (Failed, reason, Start (a split button: its menu offers Continue last conversation, New conversation, Choose conversation) · Recreate · Show log · Close pane; in the app's narrow codex pane Close pane wraps onto a second centred line); steps listed as they run, centred; short chip words (Task 54); the heading is the state word (no step icon) and heading, steps, reason, actions and log share one centred column ≤ 560 px (Task 53 follow-up, checked by `e2e/workspace.spec.ts` `the_state_view_is_one_column_with_its_log`); the centring pass: with steps the column is as wide as its content (≤ 560 px, steps left-aligned in it), without steps (a stopped sandbox) heading, reason and actions are centred on the line (`e2e/pane-centre.spec.ts`, Chromium and WebKit, a wide and a narrow pane); `pane-states-sketch.png` and all three app captures were re-taken for it; `pane-states-sketch.png` and `pane-stopped-app.png` again for *Start new conversation* (conversation resume), and again for the Start split button (conversation picker) | `pane-states-sketch.png` (the four panes) | `pane-loading-app.png` (log hidden), `pane-log-app.png` (the same pane, Show log clicked), `pane-stopped-app.png` (stub `window.__NSB_STOPPED_PANE__`: the codex pane restored on a sandbox whose VM could not load libkrunfw); `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g pane_`. `ws-sketch.png` and `ws-app.png` were re-captured for the progressive list and the *Starting* chip |
| 1d · Agent starting (`#ws-agent`): the terminal attached, the agent not ready yet: the open's steps done, then *Starting Codex* (spinner, time, its detail "Continuing the last conversation · Starting background server...": the agent continues its saved conversation, resume.rs) and *Show terminal*; both captures re-taken for the resume detail | `pane-agent-sketch.png` (the pane only) | `pane-agent-app.png` (stub screen `ws-grid` with `__NSB_STOPPED_PANE__` and `__NSB_SLOW_AGENT__`: the codex pane after Start; `parity_pane_agent_*` in `e2e/parity.spec.ts`) |
| 1e · Stopping, restarting, paused (`#ws-stop`): a stop (Stopping the VM done, Cleaning up running, Show log) and a restart (the stop's steps, then the boot phases) under the headings *Stopping <agent>* / *Restarting <agent>* | `pane-stopping-sketch.png` (the three panes; the paused one in the app: `pane-paused-app.png`, stub screen `ws`, `-g pane_paused`) | `pane-stopping-app.png` (stub screen `ws` with `__NSB_SLOW_STOP__`: the claude pane after the panel's Stop, at Stopping the VM; the restart is checked by `e2e/pane-stop.spec.ts`) |
| 1f · Conversations (`#ws-conv`): the pane menu's *Conversations* sheet (heading, *New conversation* top right, the note, one row per saved conversation: title, *Current* chip, time and message count, *Resume* at the row's right end) and the stopped pane's Start menu | `conversations-sketch.png` (the window with the sheet; the sketch also draws the menus under it) | `conversations-app.png` (stub screen `ws-grid`, the claude pane's More → Conversations, reduced motion; both from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g conversations`; the Start menu is in `pane-stopped-app.png`) |
| 1h · Ended without a word (`#ws-unseen`): a stopped sandbox whose end nobody saw: Stopped, the sentence in the plain text colour, the actions of 1c | `pane-unseen-sketch.png` (the pane only) | `pane-unseen-app.png` (stub screen `ws-grid`, `__NSB_STOPPED_PANE__ = "unseen"`, the codex pane; both, and the drawer's below, from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g unseen`) |
| 2 · Sandboxes (`#sb`) | `sb-sketch.png` (its drawer is superseded by 2c–2c‴) | `sb-app.png` (stub screen `sb`; the redesigned drawer on claude-a3f9c1). The `sb-*-app.png`, `unsaved-work-app.png` and `runtime-*-app.png` captures were re-taken for the Name column rule (a longer name widens Name and takes the room from Agent / image, `fitName`): on macOS the stub's names fit the sketch's widths, so their columns are the sketch's; Linux, which draws Inter wider, gets a wider Name and a narrower Agent / image (`NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g "parity_sb|parity_app_sb|parity_unsaved_work_app|parity_runtime_(attention|outdated)_app"`) |
| 2c · Sandboxes drawer, stopped (`#sb-dr-stop`): Start, the status line, Last run, details, Recent logs from the log file | `sb-dr-stop-sketch.png` | `sb-dr-stop-app.png` (stub screen `sb`, opencode-91aa4e selected: `sandbox_last_run` ran 1 h 12 min, `logs_recent` `source: "file"` with one line without a time; `-g sb_dr_stop`) |
| 2c′ · Sandboxes drawer, running (`#sb-dr-run`): Open terminal, Restart, Stop, usage sparklines, MCP tab dot, the splitter's grip hovered | `sb-dr-run-sketch.png` | `sb-dr-run-app.png` (stub screen `sb`, claude-a3f9c1 with sentry picked (`__NSB_MCP_SANDBOX_PICKS__`) so its MCP tab has the "1 server needs Connect" dot, 4 s of metrics; `-g sb_dr_run`) |
| 2c″ · The ••• menu (`#sb-dr-menu`) | `sb-dr-menu-sketch.png` | `sb-dr-menu-app.png` (stub screen `sb`, ••• clicked; `-g sb_dr_menu`) |
| 2c‴ · Header variants and Recent logs states at 420 px (`#sb-dr-states`) | `sb-dr-states-sketch.png` (the strip) | `sb-dr-starting-app.png` (goose-c41d08 starting) and `sb-dr-long-app.png` (claude-a3f9c1 renamed `opencode-91aa4e-feature-branch`), `sb-dr-stopping-app.png` (codex-7be210 stopping past 30 s: Kill), `sb-dr-unseen-app.png` (opencode-91aa4e ended without a word: the info icon in its Last run card), the drawer element at 420 px; the other cells (Error, Paused, Restarting, Stopping, Stopping while its work is saved, No output yet, read failed) are checked by Vitest `tests/nsb-sandbox-drawer.test.ts`, `tests/sandbox-states.test.ts` and `e2e/sandbox-drawer.spec.ts` (Chromium and WebKit); `-g sb_dr_states` |
| 2a · The row's states (`#sb-busy`): running, Stopping, Starting, Restart just pressed on `opencode-91aa4e` (held), paused, pausing | `sb-busy-sketch.png` | `sb-busy-app.png` (stub screen `sb`, drawer closed, the states set as the core sends them, `__NSB_HOLD_ACTIONS__` held; `-g sb_busy`) |
| 2b · Bulk delete (`#sb-bulk`): three rows ticked, the header box mixed, the selection bar and the danger confirm | `sb-bulk-sketch.png` | `sb-bulk-app.png` (stub screen `sb`, drawer closed, `opencode-91aa4e`, `web-preview`, `pg-test` ticked, Delete pressed; both from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g sb_bulk`) |
| 2c⁗ · Work that can't be saved (`#save-failed`): the confirm after a Kill (the sketch leaves the Workspace behind it empty) | `save-failed-sketch.png` | `save-failed-app.png` (stub screen `ws`, `__NSB_UNSAVED__` set, Kill confirmed; both from `-g save.failed`) |
| 2c⁗′ · Work only on a sandbox's disk (Windows, `#unsaved-work`): the confirm after a Remove answers UnsavedWork; Start or Remove without saving. | `unsaved-work-sketch.png` | `unsaved-work-app.png` (stub screen `sb`, `__NSB_DISK_ONLY__` set, Remove confirmed; both from `-g unsaved`) |
| 2c⁗″ · A sandbox on its own disk whose last save was complete (Windows, `#saved-work`): Remove still asks, with what was saved and what no save brings | `saved-work-sketch.png` | `saved-work-app.png` (stub screen `sb`, `__NSB_DISK_SAVED__`; `-g saved_work`) |
| 2c⁗‴ · Recreate of such a sandbox (`#recreate-own-disk`): what the new one won't have, *Recreate anyway* | `recreate-own-disk-sketch.png` | `recreate-own-disk-app.png` (the same capture; the drawer is open beside it) |
| 2c⁗⁗ · Files that end with the run (`#ends-with-run`): Stop of a sandbox that v0.3.0 started, the note with the `cp` command and *Copy command* | `ends-with-run-sketch.png` | `ends-with-run-app.png` (stub screen `sb`, `__NSB_ENDS__` = web-preview, its Stop pressed; both from `-g ends.with.run`) |
| 2 · Sandboxes, drawer Logs tab | `sb-logs-sketch.png` (the sketch draws Overview only) | `sb-logs-app.png` (stub screen `sb`, the Logs tab clicked; `-g sb_logs`) |
| 5 · Images & Volumes (`#vol`), Volumes half | `vol-sketch.png` | `vol-app.png` (stub screen `vol`) |
| Pages with no sketch: Overview; Images, Registries; Projects; a file's commits | — | `overview-app.png`, `overview-narrow-app.png` (820 px wide), `img-registries-app.png`, `img-registry-add-app.png`, `projects-app.png`, `project-drawer-app.png`, `project-edit-app.png`, `project-pick-app.png` (the list to add a repository from), `project-new-app.png`, `new-folders-app.png` and `new-git-app.png` (the launch form with several folders, and with a repository), `new-volumes-app.png` and `new-custom-app.png` (its volumes, and a *Custom image*; `parity`), `file-history-app.png`, `file-history-commit-app.png` and `new-empty-app.png` (New sandbox, *No project*): each captured by its own spec with `NSB_PARITY=1` (`overview`, `images`, `projects`, `editor`, `new-agent`) |
| 5 · Images & Volumes (`#vol`), Images half | `img-sketch.png` | `img-app.png` (stub screen `img`, runtime advertises `images`) and `img-nocap-app.png` (stub screen `img-nocap`, it does not) |
| 5b · Create volume (`#vol-new`): the empty state behind the dialog | `vol-new-sketch.png` | `vol-new-app.png` (stub screen `vol-new`: no volumes, the dialog open with *My folder* chosen) |
| 5b′ · Versions of a shared volume (`#vol-versions`) | `vol-versions-sketch.png` | `vol-versions-app.png` (stub screen `vol`, ••• → Versions) |
| 3e′ · The project's home is in use (`#new-home`): only the pane's question; the launch form only asks *Keep the files?* | `new-home-sketch.png` | `pane-home-app.png` (stub screen `ws-grid`, `__NSB_HOME__`) |
| 5c · Pull image (`#img-pull`): the dialog while pulling | `img-pull-sketch.png` | `img-pull-app.png` (stub screen `img-pull`: a pull that stalls at 1/3 layers) |
| 3 · New sandbox (`#new`; 3, 3c, 3e and 3e′ draw the earlier sheet: since it has the web app's launch form, its fields, order and words are those of `docs/desktop.md`, *The launch form*) | `new-sketch.png` | `new-app.png` (stub screen `new`) and `new-model-open-app.png` (the Model suggestions open: the kit's `nsb-combobox`; drawn open in `../sketches/ui-kit.html`, *Combobox*) |
| 4 · ⌘K palette (`#pal`) | `pal-sketch.png` | `pal-app.png` (stub screen `pal`) |
| 5d · Notifications (`#notify`): the app's one toaster over Volumes | `notify-sketch.png` | `notify-app.png` (stub screen `vol`; the four notifications go in through the app's `notify()` / `notifyError()`; both from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g notify`; re-captured for the error toasts' **Copy details**, Task 45) |
| 6 · First run (`#first`) | `first-sketch.png` | `first-app.png` (stub screen `first`) |
| 6d · Startup screen, can't start (`#start-fail`): step 1 failed (no access to `/dev/kvm`), its fix and the command box with Copy, the later steps waiting, Check again · Quit, Show details open | `startup-fail-sketch.png` | `startup-fail-app.png` (stub screen `first` with `window.__NSB_STARTUP__ = "fail"`; both from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g startup`) |
| 6b · Startup screen, first launch (`#start-first`): step 1 done, the install copying with its bar (40 MB of 92 MB), the rest to do | `startup-first-sketch.png` | `startup-first-app.png` (stub screen `first` with `window.__NSB_STARTUP__ = "first"`; the stub holds the copy at 40 MB until `__NSB_STARTUP_GO__`) |
| 6c · Startup screen, update (`#start-update`, light): installed and checked, the runtime starting, the subtitle naming both versions and the sandboxes that keep running | `startup-update-sketch.png` | `startup-update-app.png` (stub screen `first` with `__NSB_STARTUP__ = "update"`, light theme; the stub holds at Start the runtime; the 6b–6d pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g startup`) |
| 7d · Update ready (`#upd`): Settings → About → Updates with Restart to update, the two switches, Last checked + Check now, and the "Nanosandbox 0.4.1 is ready" notification | `update-ready-sketch.png` | `update-ready-app.png` (stub screen `settings`, section About, `window.__NSB_UPDATE__ = "ready"`) |
| 7e · Update notice (`#upd-deb`, light): a `.deb` install learns a version exists and gets the install command with Copy | `update-deb-sketch.png` | `update-deb-app.png` (`__NSB_UPDATE__ = "available"`, light theme, the notification dismissed; the 7d / 7e pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g parity_update`) |
| 5f · Secrets (`#sec`): the store of secret values (Name, Variable, mask or *Value missing*, Default, Used by) | `secrets-sketch.png` | `secrets-app.png` (stub screen `secrets`) |
| 5g · Add secret (`#sec-add`): the store dialog (Name, Variable, Value, Default for all sandboxes) | `secrets-add-sketch.png` | `secrets-add-app.png` (stub screen `secrets`, Add secret with `work-openai-2` / `OPENAI_API_KEY` / a value typed) |
| 5h · Delete in use (`#sec-del`): the danger confirm naming the sandboxes that use the entry | `secrets-delete-sketch.png` | `secrets-delete-app.png` (stub screen `secrets`, Delete GITHUB_TOKEN; the 5f–5h pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g secrets`) |
| 5e · Environment (`#env`): the store of plain variables (rail, after Secrets), same table as Secrets with the values shown | `env-sketch.png` (`e2e/parity.spec.ts -g parity_env_sketch`) | `env-app.png` (stub screen `env`, dark; `e2e/env.spec.ts -g parity`) |
| 5i · Skills (`#sk`): the skill store (Name, Description, Source chip with *Source removed*, Default, Update, Edit, Delete) | `skills-sketch.png` | `skills-app.png` (stub screen `skills`, the Update chip shown) |
| 5i′ · Delete a used skill (`#sk-del`): the danger confirm over 5i naming the sandboxes that use it (*Used by claude-a3f9c1 and codex-7be210.*), saying running ones restart to drop it, with Cancel, **Delete** (danger outline) and **Delete and restart** (solid) | `skills-delete-sketch.png` | `skills-delete-app.png` (stub screen `skills`, `__NSB_SKILL_USAGE__` code-review → claude-a3f9c1, codex-7be210, its Delete clicked; `-g skills_delete`) |
| 5j · Add skills (`#sk-add`): search, Installed / Catalog / Import tabs, source filter, ticks, *Add N skills* | `skills-add-sketch.png` | `skills-add-app.png` (stub screen `skills`, Add skills with brainstorming and docx ticked) |
| 5k · Edit skill (`#sk-edit`): the editor on a catalog skill (its warning, Allowed tools caution) | `skills-edit-sketch.png` | `skills-edit-app.png` (stub screen `skills`, Edit code-review) |
| 5l · Catalogs (`#sk-cat`): sources with count or error, switch, Remove, Add catalog | `skills-catalogs-sketch.png` | `skills-catalogs-app.png` (stub screen `skills`, Catalogs; the 5i–5l pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g skills`) |
| 5m · MCP servers (`#mcp`): the store table; a **Connection** column before Edit and Delete holds each remote server's status and one plain accent action (the kit button's `text` variant, Connect rows), left-aligned: sentry signing in, *Connecting* (spinner) with **Cancel**; legacy-docs, whose check could not tell, *Couldn't check* with **Check again**; empty for the local servers; no status chip in the description (Name 15 %, Description 17 %, Connection 24 %, actions 9.5 %: the widest states, *Couldn't check* + **Check again** and *Connecting* + **Cancel**, fit at the window's 900 px minimum, `e2e/mcp.spec.ts` `connection_actions_fit_their_cell_at_the_minimum_width`) | `mcp-sketch.png` | `mcp-app.png` (stub screen `mcp`, `__NSB_MCP_CHECK__` legacy-docs → unknown, `__NSB_MCP_AUTH__` sentry → signing_in; the 5m–5p pairs and 3h from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g mcp`) |
| 5m′ · Delete a used MCP server (`#mcp-del`): as 5i′ for sentry, used by claude-a3f9c1 | `mcp-delete-sketch.png` | `mcp-delete-app.png` (stub screen `mcp`, `__NSB_MCP_USAGE__` sentry → claude-a3f9c1; `-g mcp_delete`) |
| 5n · Add servers (`#mcp-add`): the Add servers sheet over the MCP page (search, Installed / Catalog / Import, footer Add N servers) | `mcp-add-sketch.png` | no app capture yet (the sheet is checked by `e2e/mcp.spec.ts`) |
| 5o · Edit server (`#mcp-edit`): Edit sentry with the Remote rows, **Sign-in** "OAuth, signed in in the app", *OAuth app* with **Use my own OAuth app**, and Test connection's "This server signs in with OAuth. Connect it from the MCP page after saving." | `mcp-edit-sketch.png` | `mcp-edit-app.png` (stub screen `mcp`, Edit sentry, Test connection pressed; `-g "mcp_edit"`) |
| 5p · Catalogs (`#mcp-cat`): the MCP catalogs sheet, the official registry first, then custom ones, Add catalog on the heading line | `mcp-catalogs-sketch.png` | no app capture yet (the sheet is checked by `e2e/mcp.spec.ts`) |
| 7 · Settings (`#set`, Variant A of `settings-variants.html`) | `settings-sketch.png` (Provider keys, its last card *From your login shell* below the fold) | `settings-keys-app.png`, `settings-defaults-app.png`, `settings-storage-app.png`, `settings-terminal-app.png`, `settings-about-app.png` (stub screen `settings`, one per section, dark) and `settings-keys-light-app.png` (Provider keys in the light theme, keyboard focus on the first nav item); `NSB_PARITY=1 npx playwright test e2e/settings.spec.ts -g parity`. Built from the `@nanosandbox/ui` kit since Task 26. |
| 3e · New sandbox, Resources opened and Credentials missing (`#new-res`, the fields scrolled to Run): Headless with its help, Permissions off with the headless note, vCPUs out of range, a 2 hour timeout, "Needs one of …" with *Open Provider keys* | `new-res-sketch.png` | `new-res-app.png` (stub screen `first`: Goose, Headless, Name, Standard, 2 h; `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g parity_new_res_app`) |
| 3c · New sandbox, Environment picker (`#new-env`, the sheet scrolled to its last rows): Secrets and Environment entries with a checkbox each, defaults ticked and tagged, the "Replaces personal-openai for this sandbox" hint | `new-env-sketch.png` | `new-choose-app.png` (the drawer that took its place: *Choose* in the Secrets & variables box; `NSB_PARITY=1 npx playwright test e2e/new-agent.spec.ts -g picking_a_stored_secret`) |
| 3d · Sandbox panel, Env sheet (`#panel-env`): the same picker, "Saved. Applies when you recreate the sandbox." + Apply and recreate, *Changed since start* | `panel-env-sketch.png` | `panel-env-app.png` (stub screen `ws`, Env sheet, personal-openai then work-openai ticked; `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g panel_env`) |
| 3f · Sandbox panel, sections and changes (`#panel-skills`): Sessions (the pane's four saved conversations, *Current* on the newest, Attach and Delete icons at each row's end, both off on the Current row), Skills, MCP servers, then Changed files (now Outputs and Changes, see 3r), each a folding `nsb-disclosure` header (chevron, cap, count, dot for changes not applied, list button on the line); each section lists only the sandbox's items, a remove button (x, *Remove from claude-a3f9c1*) at each row's end, the sandbox.yml row without one; two skills and one MCP server staged: the shared changes bar "3 changes not applied · 2 skills, 1 MCP server" with Discard / Apply above Diff, Upload, Env (no count chips, no Shell) | `panel-skills-sketch.png` | `panel-skills-app.png` (stub screen `ws`, `__NSB_MCP_SANDBOX_PICKS__` sentry; release-notes removed, sql-conventions and postgres added through Add skills / Add servers) |
| 3g · Restart to load changes (`#panel-skills-restart`, with the Sessions section of 3f): Apply on the running sandbox, one dialog for both sections, "Restart claude-a3f9c1 to load 3 changes?" with Later / Restart now over the bar's "Restart to load changes" | `panel-skills-restart-sketch.png` | `panel-skills-restart-app.png` (the same, Apply clicked; both pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g "panel.skills"`) |
| 3h · Folded sections (`#panel-mcp`): Sessions of a new sandbox (the open conversation not saved yet: *New conversation*, *Current*, *Saved after your first message*, no buttons, count 0, Refresh on its line; 3h′ and 3h″ too; the three pairs re-captured for it, the app at 1180 × 720 as the sketch), Changed files (now Outputs and Changes, see 3r) folded (rows hidden, its list button on the line), Skills open and empty (*No skills in this sandbox.*, Add skills on its line), MCP servers open with one server staged (each row ending in its remove button), "1 change not applied · 1 MCP server", the SSE row's warning icon with its tooltip open (agent Codex; the warning icon is only for real problems); sentry, an OAuth server not signed in, ending in **Connect** (plain accent text) and a More button whose menu has Ignore, before its remove button | `panel-mcp-sketch.png` | `panel-mcp-app.png` (Changed files folded by its header, `__NSB_SKILL_SANDBOX_PICKS__` leaving out both default skills, `__NSB_MCP_SANDBOX_PICKS__` sentry and legacy-docs, postgres added through Add servers, `__NSB_MCP_AGENT__` codex, the warning icon hovered; sentry not signed in in the stub, its check answered oauth; `__NSB_NO_SESSIONS__` (also for 3h′, 3h″); `-g "panel_mcp"`) |
| 3h′ · Connecting (`#panel-mcp-connecting`): 3h after Connect on sentry, the browser not back yet: its row says *Connecting* (spinner) and ends in **Cancel** (plain accent text) before its remove button, no More menu; the warning's tooltip closed | `panel-mcp-connecting-sketch.png` | `panel-mcp-connecting-app.png` (as 3h, `__NSB_MCP_SIGN_IN_WAITS__`, Connect sentry clicked; `-g "panel_mcp_connecting"`) |
| 3h″ · Couldn't refresh (`#panel-mcp-refresh`): 3h with sentry signed in earlier but its sign-in not refreshed (the server or the network failed; the sign-in is kept): its row says *Couldn't refresh* (muted, the reason in its tooltip) and ends in **Try again** (plain accent text) before its remove button, no More menu | `panel-mcp-refresh-sketch.png` | `panel-mcp-refresh-app.png` (as 3h, `__NSB_MCP_AUTH__` sentry `refresh_failed`; `-g "panel_mcp_refresh"`) |
| 3k · Sessions, many conversations and Delete (`#panel-sessions`): the newest 10 of 12 conversations then *Show all*, Skills, MCP servers and Changed files (now Outputs and Changes, see 3r) folded, Delete on *Fix the flaky upload test* asking first (the kit danger dialog *Delete this conversation?*, "“Fix the flaky upload test”. It is removed from Claude's saved conversations and can't be restored.", Cancel / Delete) | `panel-sessions-sketch.png` | `panel-sessions-app.png` (stub screen `ws`, `__NSB_MANY_SESSIONS__` 12, the three other sections folded by their headers, Delete clicked; `-g "panel_sessions"`) |
| 3i · Changes screen (`#panel-changes`): the branch row opened, project · main → nanosb/a3f9c1, counts and `+/−`, five files (client.rs's row marked: it is open beside the panel, 3q), Earlier work with two kept branches | `panel-changes-sketch.png` | `panel-changes-app.png` (the branch row clicked, client.rs opened; `-g "panel_changes"`) |
| 3r–3v · Outputs, Changes and the editor drawer (`#panel-outputs`, `#panel-editor-output`, `#panel-editor-repo`, `#panel-editor-conflict`, `#panel-editor-md`; each sketch draws a dark window above a light one): 3r the panel with Outputs (five rows, Show more, folder only on a name collision) and one Changes row per repository; 3s an output open in the editor with an edit not saved (the dot, Save primary); 3t a repository file in Changes mode with Undo on each block and the commit bar (one file ticked, a message; the files' names only, no +/− counts); 3u the conflict dialog over the drawer, the *Changed by the agent* banner behind it; 3v a Markdown file in Preview (dark) and in Edit with an edit not saved (light) | `panel-outputs-sketch.png`, `panel-editor-output-sketch.png`, `panel-editor-repo-sketch.png`, `panel-editor-conflict-sketch.png`, `panel-editor-md-sketch.png` and each `-light-sketch.png` (the two windows of the screen) | `panel-outputs-app.png`, `panel-editor-output-app.png`, `panel-editor-repo-app.png`, `panel-editor-conflict-app.png`, `panel-editor-md-app.png` and each `-light-app.png` (stub screen `ws`, Sessions, Skills and MCP servers folded; report.md opens in Preview, so 3s and 3u switch to Edit; 3s report.md clicked and a space typed; 3v dark report.md as it opens, light Edit and a space typed; 3t the Changes row, then client.rs, and the commit message filled; 3u report.md edited, the agent's write `__NSB_AGENT_WRITES__`, then Save; all from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g "panel_outputs\|panel_editor"`) |
| 3j · Create PR (`#panel-pr`): Title, Description, Base branch, Draft, What is pushed, Commit 3 uncommitted files first with whose commit and which files | `panel-pr-sketch.png` | `panel-pr-app.png` (Create PR on the Changes screen; `-g "panel_pr"`) |
| 3j′ · Create PR of a folder (`#panel-pr-folder`): two ticks with old and new, the LFS server, Branch name, a commit from before the sandbox, a file only the history has, Create off until ticked | `panel-pr-folder-sketch.png` | `panel-pr-folder-app.png` (`__NSB_PR_DOUBTS__`; `-g "panel_pr_folder"`) |
| 7 · Settings → Keyboard shortcuts (`#set`, section *Keyboard shortcuts*) | `settings-shortcuts-sketch.png` (`e2e/parity.spec.ts`) | `settings-shortcuts-app.png` (stub screen `settings`, section `shortcuts`, dark; `e2e/settings.spec.ts -g parity`) |
| 7b · Runtime needs attention (`#rt-attn`): the red banner (reason, *Details* with the helper's last log line, Restart runtime / Repair installation / Open helper log as kit `nsb-button` ghost sm) and the Repair confirm saying it replaces a newer installed runtime | `runtime-attention-sketch.png` | `runtime-attention-app.png` (stub screen `sb`: `__NSB_RUNTIME__.setInstalled("0.5.0")`, `fail()`, Details open, Repair clicked) |
| 7c · Older runtime (`#rt-old`, decision R2): the amber banner with Restart runtime and the Restart confirm (sandboxes running, another client connected) | `runtime-outdated-sketch.png` | `runtime-outdated-app.png` (stub screen `sb`: `setRunning(3)`, `setClients(1)`, `outdated("0.2.9")`, Restart clicked); both pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g runtime` |
| Import sandbox.yml sheet | — (not drawn; New sandbox's sheet style) | `import-app.png` (stub screen `import`) |
| Toolbar (Variant A of `toolbar-variants.html`: project │ search │ New sandbox joined in one group), default window | `toolbar-default-sketch.png` | `toolbar-default-app.png` (stub screen `ws`, 1180×300) |
| Toolbar, hover on the window controls + project menu open | `toolbar-menu-sketch.png` | `toolbar-menu-app.png` (stub screen `ws`, 1180×330; both pairs from `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts`) |
| Windows title bar (1g `#win-title`): caption buttons (Minimize, Maximize, Close, 46 px) at the bar's right end, no dots or separator at the left | `win-title-sketch.png` (the window's top 42 px) | `win-title-app.png` (stub screen `ws`, platform forced to Windows by `forceWindows` in `e2e/support/app.ts`, 1180×42; `-g parity_win_title` with `NSB_PARITY=1`) |
| Sandbox panel (variant C of `../sketches/panel-variants.html`: summary card + actions bar; `index.html` screens 1 and 1b draw it as their `.side`, and `ws-tabs-sketch.png` / `ws-sketch.png` were re-captured with it) | `panel-sketch.png` (`#C .win`, 1180×640) | `panel-app.png` (stub screen `ws` at 1180×640, the Workspace area, the first changed file's preview open), `panel-narrow-app.png` (the panel at 260 px: icons-only actions bar) and `panel-env-app.png` (the Env sheet: the sandbox picker, see 3d); `NSB_PARITY=1 npx playwright test e2e/parity.spec.ts -g panel`. The panel pass (Task 38) also re-captured `ws-tabs-app.png`, `ws-app.png`, `toolbar-default-app.png` and `toolbar-menu-app.png`, which show the panel |

The sketch draws no Logs,
Files, Snapshots or Env tab, so those reuse its visual language: the `.logs`
block (log stream, file preview), `.kv`, the `table`/`th`/`td`/`.rowact`
styles and `.btn` (`src/components/drawer.styles.ts`). The stub's `sb` screen
takes a drawer tab: `logs`, `files`, `snapshots` or `env`.

The Secrets and Environment pages (sketch 5e–5h) are one store page
(`nsb-store-page`): the page head (`h2` + `.sub`, buttons right) and `table`
of the Volumes page, and the store dialog (`nsb-store-dialog`, a kit
`nsb-dialog`) for Add and Edit. The stores pass replaced the runtime Secrets
page and its Set secret dialog (the `secrets-set-*` pair is gone). Settings is sketch
screen 7, the chosen Variant A of `settings-variants.html` (kept as the
decision record): the 220 px sub-navigation with *Find a setting*, and one
section of `.card`s of `.row`s at a time — label and help on the left, the
control at the right end (the row rule every Settings section follows). The
app draws it with the `@nanosandbox/ui` kit: `nsb-nav-list` / `nsb-nav-item`,
`nsb-section`, `nsb-card`, `nsb-row` and the kit's controls, chips, buttons
and `nsb-dialog`; the Keys and Keyboard shortcuts tables and the disk-usage bar
keep the sketch's markup. Its
sub-navigation uses the rail's monochrome stroke icons (muted; accent tint and
indicator when active) instead of the variant's coloured tiles, and the first
section is named *Sandboxes* (was *Sandbox defaults*).

## Reproducing

The app has no mock: every screen runs on the real IPC. New screenshots come
from either

- **the real app** — `npm --prefix desktop run tauri dev` against an isolated
  runtime home (`NANOSB_HOME=$(mktemp -d)`, so it never touches
  `~/.nanosandbox`), with the sandboxes the screen needs; or
- **the Playwright IPC stub** — `desktop/e2e/support/ipc-stub.ts` serves the
  sketch's own sample data (claude a3f9c1, codex 7be210, goose c41d08 loading,
  opencode 91aa4e headless, the six Sandboxes rows) on the screens named in the
  table above. It is test-only: `global-setup.ts` bundles it and
  `openScreen(page, screen, tab)` (`e2e/support/app.ts`) injects it with
  `page.addInitScript` before the app boots. `npm run build` fails if it ever
  reaches `dist/` (`scripts/assert-no-mock.mjs`).

`NSB_PARITY=1 npx playwright test e2e/parity.spec.ts` (run from `desktop/`)
re-captures `ws-tabs`, `ws`, `sb`, `vol`, `vol-new`, `img`, `img-pull`, `img-nocap`, `new`, `first`,
`secrets`, `import` and the toolbar and Settings sketch pairs; the Settings
sections come from `e2e/settings.spec.ts -g parity` (all re-captured for the
SVG-icon and plain-label pass, Task 27). The one-control-width pass (Task 28)
re-captured `settings-defaults-app.png`, `settings-terminal-app.png`,
`new-sketch.png`, `new-app.png` and `sb-app.png`; `import-app.png` has no form
fields and did not change. The provider-keys pass (Task 29: short list, *Add key*,
*Delete*, fixed columns) re-captured `settings-sketch.png`,
`settings-keys-app.png` and `settings-keys-light-app.png`; the stub lists an
added key (`MY_PROXY_TOKEN`, all agents) like the sketch. The custom-shortcuts
pass (Task 30: a *Keyboard shortcuts* section in the System group, its card
moved out of *Terminal & appearance*) added the `settings-shortcuts-*` pair and
re-captured `settings-sketch.png` and every `settings-*-app.png` (the new
sidebar item). The dialogs pass (Task 32: Create volume and Pull image open
kit dialogs, the Volumes page states, icon-button row actions) added the
`vol-new-*` and `img-pull-*` pairs and re-captured `vol-sketch.png`,
`img-sketch.png`, `vol-app.png`, `img-app.png` and `img-nocap-app.png`. The
every-control-from-the-kit pass (Task 34: `nsb-combobox` for Model, Project
and Add key's name, kit number fields, select, segmented and checkboxes, kit
filter fields in the Sandboxes page and the project menu) re-captured
`new-sketch.png`, `new-app.png`, `import-app.png`, `sb-app.png` and
`toolbar-menu-app.png`, and added `new-model-open-app.png`. The removals pass
(Task 47: no rail logo, no Import sandbox.yml button on the Sandboxes page, no
Secrets info line, no step labels in the New sandbox sheet) changed the rail
on every screen, so every pair was re-captured (`parity.spec.ts`, plus
`settings.spec.ts` and `env.spec.ts` with `-g parity`); the folder picker
(*Choose folder* next to the sheet's Project field) re-captured `new-sketch.png`,
`new-app.png`, `new-model-open-app.png` and `new-env-app.png`. The bulk-delete
pass (Task 48: a checkbox per row and in the header, in a narrow first
column of the Sandboxes, Images, Volumes and Secrets tables) added the `sb-bulk-*`
pair and re-captured `sb-sketch.png`, `sb-app.png`, `vol-sketch.png`,
`vol-app.png`, `img-sketch.png`, `img-app.png`, `img-pull-sketch.png`,
`img-pull-app.png`, `notify-sketch.png`, `notify-app.png`, `secrets-app.png`,
`runtime-attention-app.png` and `runtime-outdated-app.png` (`sb-logs-app.png`
has no capture test and was not re-taken; `img-nocap-app.png`, `vol-new-*`
show no table and did not change). Its review fixes (the checkbox moved out of
the Name cell into its own 28 px column, sketch and `COLUMN_WIDTHS` together;
the confirm's "Project work is saved to its branch first.") re-captured the same
pairs. The Environment page (Task 52: app-wide variables move out of Settings
into their own rail page, the login-shell import into Settings → Provider keys)
adds the rail's Environment item to every screen, so every pair was
re-captured (`parity.spec.ts`, plus `settings.spec.ts` and `env.spec.ts` with
`-g parity`); it adds the `env-*` pair and drops `settings-env-*`. The stores
pass (Secrets and Environment become stores of entries with a Default
switch and Used by) re-captured `env-sketch.png`, `env-app.png`,
`secrets-app.png`, added the `secrets-sketch.png`, `secrets-add-*` and
`secrets-delete-*` pairs and dropped `secrets-set-*`. The sandbox picker pass
(the New sandbox sheet's Environment row and the panel's Env sheet become
`nsb-entry-picker`; the sheet's *Secrets* row is now *Provider keys*) added
the `new-env-sketch.png` and `panel-env-sketch.png` sketches (screens 3c, 3d)
and re-captured `new-sketch.png`, `new-app.png`, `new-model-open-app.png`,
`new-env-app.png` and `panel-env-app.png`. The Workspace bar of the
notification and pane bar pass (Tabs | Grid, Show hidden (n) and the sandbox
panel icon replace the pane count and the Layout menu) and the stores' Env
count (Env 3) re-captured, with the whole `parity.spec.ts` run,
`ws-tabs-app.png`, `ws-app.png`, `toolbar-default-app.png`,
`toolbar-menu-app.png`, `panel-app.png`, `panel-narrow-app.png`,
`pane-loading-app.png`, `pane-log-app.png`, `pane-stopped-app.png`,
`sb-app.png`, `runtime-attention-app.png`, `runtime-outdated-app.png` and the
sketches `ws-tabs-sketch.png`, `ws-sketch.png`, `pal-sketch.png`,
`env-sketch.png` (`panel-env-app.png` came out unchanged). The picker
layout pass (a heading row Name · Variable · Value per group, the checkbox
column on the group title's left edge, Name in the body font, the sheet's
row renamed *Secrets & variables*, *Env file* its own row with its help, the
sheet's fields scrolling under a pinned header, `/add` line and buttons;
checked by `e2e/new-agent.spec.ts` `the_picker_has_column_headings_and_one_left_edge`)
re-captured `new-sketch.png`, `new-app.png`, `new-model-open-app.png`,
`new-env-sketch.png`, `new-env-app.png`, `panel-env-sketch.png` and
`panel-env-app.png`; the Sandboxes drawer's Env tab follows the same
columns (Name · Variable · Value; `sb-logs-app.png` shows the Logs tab and
was not re-taken). Its review fixes (a stopped pane's short message
centred as text, not only its box; the sheet's fields with a 160 px floor
and room for a focus ring, a long error in a capped box) re-captured
`new-app.png`, `new-env-app.png`, `new-model-open-app.png`,
`panel-env-app.png` and the three `pane-*-app.png`.

The New sandbox review (titled groups Agent · Project · Run · Resources ·
Credentials · Secrets & variables; an optional Name; Timeout with a unit;
Permissions in plain words; Resources as a one-line summary with *Edit*; the
Credentials row; the picker's *From this computer's environment* group,
since removed)
redrew sketch 3 and added 3e, and re-captured `new-sketch.png`,
`new-app.png`, `new-model-open-app.png`, `new-env-sketch.png`,
`new-env-app.png` and added `new-res-sketch.png` / `new-res-app.png`. Its
review fixes (Credentials resolved by the core for the agent, its model and
the mode, with each key's real source; Headless Permissions showing *Allow
everything*) re-captured `new-sketch.png`, `new-env-sketch.png`,
`new-env-app.png`, `new-res-sketch.png` and `new-res-app.png`.

Removing the New sandbox sheet's *From this computer's environment* group
(the `--use-env` field; a prefilled request keeps its names) re-captured
`new-sketch.png` and `new-env-app.png`.

The alignment audit of the New sandbox sheet and its picker (skill §3a:
*Open Provider keys* now stays on its message's line, centred on it, at the
box's right end; *New secret* / *New variable* end on the table's right
edge, no longer hanging 8 px past it, in the sketch too) re-captured
`new-env-sketch.png`, `new-env-app.png`, `panel-env-sketch.png` and
`panel-env-app.png`. `e2e/sheet-align.spec.ts` compares the boxes (field vs
button top / bottom / height and centre, one left and one right edge) at
1180 and 560 px, for the sheet and the panel's Env sheet.

The New sandbox sheet's Skills and MCP servers groups have one title each,
on the line of their Add button (the group title above it is gone, in the
sketch too): re-captured `new-env-sketch.png` and `new-env-app.png`.

Sketch 3q (a changed file in a drawer beside the panel, instead of the
preview that unfolded under its row) was drawn as `panel-file-sketch.png`;
the app's side is `panel-file-app.png` at 1180 px and
`panel-file-narrow-app.png` at 640 px, where it covers the panel and the
path gets a line of its own.
3q is superseded by 3s–3u: the drawer is now the editor (`nsb-editor-view`),
and the panel lists no repository files, so `panel-file-*-app.png` and
`panel-app.png` / `panel-narrow-app.png` open client.rs from the Changes
screen. The Outputs section's *Show more* is in the accent ink and a
Changes row's name in mono, as 3r: `panel-repos-*-app.png`,
`panel-folder-git-app.png` and `panel-nofolder-*-app.png` were re-captured
for it.

Sketches 3l to 3p (Changed files, now Outputs and Changes (see 3r), of a sandbox with no project, saved, and
its Remove confirm; a row per Git repository; a folder with Git) were drawn
as `panel-nofolder-sketch.png`, `panel-nofolder-saved-sketch.png`,
`panel-nofolder-remove-sketch.png`, `panel-repos-sketch.png` and
`panel-folder-git-sketch.png`. The app's side of 3o and 3p is
`panel-repos-app.png`, `panel-repos-narrow-app.png` (the panel at 260 px) and
`panel-folder-git-app.png`. The app's side of 3l and 3m is
`panel-nofolder-app.png` and `panel-nofolder-saved-app.png` (the stub's
claude pane with no project, under All projects; the save goes to the
stub's folder `~/code/new-project`, the sketch's to `~/Projects`). 3n′,
removing several sandboxes with files only in them, was drawn as
`sb-remove-unsaved-sketch.png`; 3n and 3n′ follow with the Remove
confirm.

Sketch 3j (Create PR) now lists what is pushed, and 3j′ (a folder on its
default branch: the ticks with old and new side by side, the LFS server,
the branch name, a commit from before the sandbox, a file only the history
has) was added: `panel-pr-sketch.png`, `panel-pr-app.png`,
`panel-pr-folder-sketch.png` and `panel-pr-folder-app.png`.

The agent-ready step (sketch 1d, a pane's last step "Starting <agent>"
until the agent's UI is up) added `pane-agent-sketch.png` /
`pane-agent-app.png`. The sketch's pane is a single Grid pane, as tall as
the window; the app's capture is the codex pane of the four-pane grid
after Start, so its list starts at Checking resources (a Start has no
clone or prepare step). The stub's `pty_open` drops `Pane.startup` as the
core's `reset_for_open` does; the pane keeps the list with its times
(re-captured `pane-agent-app.png` for it). The app's detail line starts
with the stub agent's spinner frame.

The sketch is served by `npm --prefix desktop run dev` at
http://localhost:1420/design/sketches/index.html (keys 1–9 switch screens, in
the nav's order). The Playwright run starts its own vite on port 1431, so it
never attaches to a `tauri dev` server.

The PNGs here are kept as historical evidence: they were captured with
headless Chrome (Playwright, `channel: "chrome"`) at device scale 1 from the
former dev-only mock screens (now the stub's screens of the same names),
the sketch with its nav/note hidden and the window frame's border and radius
removed. The older app captures draw the macOS traffic lights in the former
38 px title bar; the app now draws its own window controls in a 42 px toolbar
(Linux: no native title bar, `decorations: false`; macOS: the native frame
with a transparent overlay title bar and its buttons hidden,
`tauri.macos.conf.json`),
as `toolbar-*-app.png` and the re-captured `ws-tabs-app.png` show.

The panel remove pass (only the sandbox's skills and MCP servers in the
sandbox panel, a remove button per row, the empty line; delete confirms that
name the sandboxes and offer Delete and restart) re-captured
`panel-skills-*`, `panel-skills-restart-*`, `panel-mcp-*` and added
`skills-delete-*` and `mcp-delete-*` (`-g "panel_skills|panel_mcp|delete"`);
`panel-app.png`, `panel-narrow-app.png`, `panel-env-app.png`, `ws-tabs-app.png`,
the toolbar and `pane-*` app captures, which show the panel, were re-captured
with them.

The Connect rows pass (each remote MCP server checked when added or shown,
its row ending in Connect / Add token instead of the *Not signed in* warning,
the page's status chip gone) re-captured `mcp-*`, `panel-mcp-*`,
`panel-skills-*` and `panel-skills-restart-*` (`-g "mcp|panel_skills"`),
and the app captures that show the sandbox panel's MCP rows. Connect, Add
token and Check again are drawn in the accent ink (`--accent-ink`, added to
`index.html`'s tokens), not `--accent`: the kit's `text` variant must pass
WCAG AA as small text, and the light theme's `--accent` (#e85555) is only
3.6:1 on the white panel while its accent ink (#c43c3c) is 5.2:1 (dark:
`--accent` 6.8:1, accent ink #ff8f8f higher). Sketch and app match; the
pairs were re-captured for it.

The Connection column and Cancel pass (the MCP page's row status and action
in their own **Connection** column, left-aligned, the actions column only
Edit and Delete; *Connecting* with **Cancel** in every view) re-captured
the `mcp-*` and `panel-mcp-*` pairs (`-g mcp`); 5m now draws sentry
signing in. Sketch and app match.

The docs and live-check pass (MCP sign-in broker, Task 8) widened the MCP
page's Connection column to 24 % (Description 17 %) so its widest states fit
at the 900 px minimum width (a narrower window, or larger text, wraps the
action under its status instead of clipping it), and drew the panel's
*Connecting* + **Cancel** row as 3h′. It re-captured the `mcp-*` pairs and
added `panel-mcp-connecting-*` (`-g mcp`). Sketch and app match.

The final review pass of the MCP sign-in broker added the *Couldn't
refresh* + **Try again** row state (a kept sign-in whose refresh failed,
`McpAuthState::RefreshFailed`; Connect stays for a server with no usable
sign-in) as 3h″ and its pair `panel-mcp-refresh-*`
(`-g "panel_mcp_refresh"`); the MCP page shows the same in its Connection
column (`e2e/mcp.spec.ts` `a_failed_refresh_offers_try_again_not_connect`).
Sketch and app match. A server whose sign-in proxy is still starting shows
no action yet (not drawn: it lasts until the proxy has started).

The Sandboxes drawer redesign (sketches 2c–2c‴: the one-line header with the
state's actions, ••• and ×, the status line, Last run, usage sparklines,
Recent logs from the log file, the compact kit tabs and the width splitter)
added the `sb-dr-*` pairs and a capture test for `sb-logs-app.png`
(`-g "sb_dr|sb_logs"`), and re-captured `sb-app.png`,
`runtime-attention-app.png` and `runtime-outdated-app.png` (the Sandboxes
screen with its drawer behind the banner). The table's columns with the
drawer open fit beside its 440 px default (`TABLE_MIN_WIDTH_DRAWER` 672, cells
padded 6 px, the actions' room taken from Uptime) with Name and Agent / image
whole (`e2e/drawer.spec.ts` `row_actions_stay_visible_with_the_drawer_open`
checks no cell is cut); `sb-busy-*` and `sb-bulk-*` show the drawer closed and
did not change. Its fix round (whole names, the boot phase in the status line,
"More actions" / "Close details" with the key in the tooltip) re-captured the
`sb-dr-*` app pairs, `sb-app.png`, `sb-logs-app.png` and the two runtime pairs.
Open terminal on a starting sandbox (the `goose-c41d08` row's chevron before
its Kill, and the 2c‴ Starting header's Open terminal + Stop in place of the
"Starting" spinner text) re-captured `sb-sketch.png`, `sb-app.png`, the
`sb-busy-*` and `sb-bulk-*` pairs, `sb-dr-states-sketch.png` and the `sb-dr-*`
app captures (`-g "parity_(sketch|app)_sb|parity_sb"`). Open terminal stays
enabled while an action is in flight (a Start answers only once the sandbox
runs): `sb-dr-states-sketch.png` (the in-flight cell's Open terminal no longer
dimmed) and the `sb-busy-*` pair were re-captured for it. Controls that follow
the sandbox's real state replaced that rule (2a, 2c‴ and 1e redrawn:
Stopping, Restarting, Paused; the stub's runtime now has `pause`, so Pause is
on as in the sketch): the `sb-busy-*` pair, `sb-dr-states-sketch.png`,
`pane-stopping-sketch.png`, `sb-app.png`, `sb-bulk-app.png`, `sb-logs-app.png`,
the `sb-dr-*` app captures and the two runtime app captures were re-taken,
`sb-dr-stopping-app.png` and `pane-paused-app.png` are new.

## Remaining differences

Every difference left is data the runtime does not provide yet, an
inconsistency inside the sketch, or a rule of the UI kit
(`../sketches/ui-kit.html`, rows marked "kit"). No value is invented to close a gap.

| Where | Sketch | App | Why |
|-------|--------|-----|-----|
| Outputs and Changes (3r) | Outputs `17`, *Show more (12)*; two Changes rows (`nanosandbox` +210,402 −6,466 and a long name cut with "…"); only the two sections drawn under the summary | the stub's 7 outputs, *Show more (2)*; one Changes row (`nanosandbox` +65 −5); Sessions, Skills and MCP servers folded above them; the summary's CPU / RAM meters | Sample data: the stub's project has one repository and seven outputs; the sketch leaves the other sections and the meters out. |
| Editor drawer (3s, 3t) | the path only, Save and Close in the head; a word selected on line 4; 3t's file `src/app.ts`, 1 change | the head also has Open in editor and More (and Previous / Next change in Changes mode), Save shows its key `⌘S`; no selection; 3t's file client.rs with 2 changes, the first run of unchanged lines folded to a row, Commit message filled | The actions kept from the file view (3q) are the app's; the stub's file is the Changes screen's client.rs. |
| Editor drawer (3t), the panel beside it | the panel's sections (Outputs, Changes) | the Changes screen, since the file was opened from it | A repository's files are only on its Changes screen. |
| Markdown preview (3v) | the sketch's page has more content (task list, quote, table, code, a picture); Preview \| Edit narrow | the stub's report.md has headings, a paragraph and a list; the kit's `nsb-segmented` at its own width | The content is the stub file's; the switch is the kit's (`ui-kit.html`, Segmented). |
| Conflict dialog (3u) | the dialog 560 px wide, no focus ring | the kit's `nsb-dialog` at its own width, Reload focused | The kit sets the dialog's width and the first button's focus (`ui-kit.html`, Dialog). |
| Light theme (3r–3v) | the terminal light | the terminal stays dark | The terminal keeps the theme it started with in the capture (the theme is switched after it opened), as for 3o / 3q. |
| Sandboxes drawer (2c–2c‴) | claude-e4b7a2 stopped 2 h ago; Labels 6; 5 log lines; Starting · Booting the VM · 12 s; MCP 2 | opencode-91aa4e (the stub's stopped sandbox, no branch chip; the hours ago at capture time); claude-a3f9c1's 4 stub labels; the stub's 12 live lines; Starting · Starting microVM · 2 s (the core's own phase label, `boot::phase_label`); MCP 3 | Sample data, except two facts the runtime does not record: a sandbox id apart from its name (the Labels list has no id row: the name is the id) and the image's digest (neither the row nor `config.json` carries it, so Image has no short digest). File lines (a stopped sandbox) have no source column (their source is always "system"; the text names the part). The tabs are the kit's `nsb-tabs compact` (6 px sides, 2 px apart, as the sketch's `.dr .tb`) so seven tabs with counts and a dot fit at 420 px (`e2e/sandbox-drawer.spec.ts` `seven_tabs_with_counts_fit_on_one_line_at_420`). |
| Windows title bar (1g) | the bar has no bell; the command bar is drawn about 40 px right of centre with a mac `⌘K` hint and `· main` | the shared toolbar: the bell sits before the caption buttons, the group is centred between two drag spaces, the hint reads `Ctrl+Shift+P`, branch is `⎇ main` | The sketch draws the bar as a sample; the app's bar is the one toolbar (Variant A) on every platform, and its shortcut labels are the platform's. The caption buttons themselves (order, 46 px, glyphs, colours) match. |
| The spinners (2a, 2c‴) | the spinner rings are static CSS | the kit's `nsb-progress` circular spinner turns | A sketch has no animation; the size, place and wording match. |
| Updates (7d, 7e) | Version 0.4.0, Runtime `0.4.0 · protocol 1.1.0`; Last checked "2 minutes ago"; the About card with three rows | the stub's 0.3.0; "2m ago" (`format.ts` `ago`, as everywhere in the app); the About card keeps Repository and Docs | Sample data, and the sketch shortened the About card. The Updates card, its rows (kit `nsb-row`, `nsb-switch`, `nsb-button`), the command box with Copy and the notification are the same. |
| Startup screen (6b–6d) | `Runtime 0.4.0` (6c: `0.3.2 → 0.4.0`); 6d's log's first line "Checking this computer" | `Runtime 0.3.0` (the stub's app version; 6c: `0.2.9 → 0.3.0`); the stub's 6d log has only the failure line | Sample data; the layout, the step rows (kit `nsb-step`), the command box and the actions are the same. The app's buttons are the kit's `nsb-button` (filled / outline / ghost). |
| Workspace pane, start-up view | the steps' own times and details (`5.1 s`, `cached`) | the stub's times (`0.6 s`, `0.3 s` …) and the running step's ticking time | Sample data; the layout (steps in the middle row, the log below, the actions row) is the same. The app's buttons are the kit's `nsb-button` (filled / outline / ghost, sm). |
| Conversations sheet (1f) | the pane's More menu and the stopped pane's Start menu drawn open under the sheet; New conversation, a 4th row *Untitled* `Dec 3` and a skeleton row | the sheet over the Workspace (menus closed); *Untitled* reads `5 days ago`; no skeleton row (loaded) | A capture shows one state: the Start menu is checked by `e2e/conversations.spec.ts`, the skeleton by its `__NSB_SLOW_SESSIONS__` test; the stub's titles and times are synthetic. The Current chip is the kit's `nsb-chip tone="info"` (the brief asked for a badge; the kit's `nsb-badge` is a count or dot only). |
| Stopped pane, Start menu (1c, 1f) | chevron joined to Start with a dark hairline | the kit's filled icon-only `nsb-button` 1 px apart | The app joins the two kit buttons with `::part(control)` radii and a 1 px gap (no hard-coded colour). |
| Workspace pane, stopped sandbox | Failed pane drawn without branch and model chips | the codex pane keeps its branch and model chips (they shrink; the state chip never does) | The stub's pane has a branch and a model. |
| Runtime banners (7b, 7c) | a static page behind the dialog (3 rows), "▾ Details" open | the stub's Sandboxes screen with its drawer; the kit `<details>` disclosure | The page behind the banner is whatever view is open; the banner, its actions and the confirm are the same. The app's version (v0.3.0 in the stub) differs from the sketch's v0.3.1. |
| New sandbox, invalid field (3b) | vCPUs `0` with "Use a value from 1 to 10" under it, Create dimmed | not captured | A state reached by typing, not a stub screen: `e2e/new-agent.spec.ts` (`resources_fields_block_letters_and_show_the_range`) checks the message, `aria-invalid` and the disabled Create instead. The default New sandbox pair is unchanged. |
| Toolbar | `nanosandbox ⎇ main` | `nanosandbox ⎇ main` | The project pill works: its menu lists All projects, `recent.json` and Open folder; the pill is the selected project (saved in `workspace.json`) and its own checked-out branch (`project_current`, `git rev-parse --abbrev-ref HEAD`; omitted when the folder is not a git repo), or "All projects". The stub selects `~/devdone-labs/nanosandbox` on `main`. |
| Toolbar menu | All projects 4 sandboxes; nanosandbox `⎇ main · 3`; webshop `⎇ dev · 1` | 6 sandboxes; `⎇ main · 4`; `⎇ dev` | The counts are the stub's six sandboxes (four in nanosandbox, none in webshop); the branches come from `project_pills`. |
| Toolbar dots (hover) | colours only | colours with close / minimise / zoom marks (SVG) | The task asks for the glyphs on hover, like macOS. |
| Toolbar | joined group centred between the flexible spaces | same | The project │ search │ New sandbox group sits between two equal drag spaces and narrows with the window (the search segment shrinks first). |
| Workspace tabs | no close control | an x icon over the tab's end on hover | Hides the pane (same as ⌘W, the TUI's `/close`); it overlays the tab so tabs keep the sketch's width. |
| Workspace tabs | — | `[n]` after the short id when two tabs share a name | The TUI's `show_index`: then every tab shows its pane index (the stub's names are unique, so the captures have none). |
| Sandbox panel, Sessions (3f, 3g, 3k) | the *Current* chip in the accent ink, as the Conversations sheet's (1f) | the kit's `nsb-chip tone="info"`, as the Conversations sheet in the app | One chip for *Current* in both places (see the 1f row). |
| Sandbox panel, Sessions (screens 1, 1b, 3d, the panel variant C) | the older panel without the Sessions section (`ws-sketch.png`, `ws-tabs-sketch.png`, `panel-sketch.png`, `panel-env-sketch.png`) | the claude pane's panel starts with Sessions (four stub conversations) above Skills (`ws-tabs-app.png`, `panel-app.png`, `panel-narrow-app.png`, `panel-env-app.png`, `toolbar-*-app.png` re-captured) | Sketches 3f–3k are the binding drawing of the panel's sections; the overview screens were not redrawn for it. |
| Sandbox panel | Upload in the actions bar | the Artifacts section has *Upload* and *Choose* | The files a sandbox was given are listed there (`docs/desktop.md`, *Artifacts*). |
| Rail badge, status bar, Sandboxes subtitle | 5 running | 4 running | The sketch's rows have 4 running, 1 starting, 1 exited; its "5 running" counts the starting one. The app counts `running` rows only and shows "· 1 starting" separately. |
| Status bar | RAM with meter | same | Host CPU usage and admission headroom are left out of both (no runtime verb reports them; `app_bootstrap` has core count and memory only) until the runtime does. RAM is real. |
| Status bar runtime chip | `● Running` (static) | `● Running` as the kit's ghost `nsb-button` (sm) | Same look; in the app the chip (dot + Starting / Running / Restarting / Needs attention) is the kit button (its hover layer, focus ring and states), in the bar's mono type and text colour, and opens Settings → Runtime & storage. All captures were re-taken for it (Task 42 and its fix). |
| Settings → Runtime & storage → Runtime | Last restart `14:02 · 2h ago` | `Not since the app started` | The stub runtime has not restarted when the capture is taken; after a restart the row reads like the sketch. |
| Sandbox panel | `opus-4`, `examples`, `CPU 38 %`, `RAM 1.2 / 4 GB`, 3 files | `opus-4`, `nanosandbox`, `CPU 12 %`, `RAM 812 MB / 4.0 GB`, 3 files with the stub's longer paths | The stub's sample data (Env: the variables claude-a3f9c1 uses from the stores, GITHUB_TOKEN, NODE_ENV and RUST_LOG; the Sandboxes screen's metrics for claude-a3f9c1, the sketch screen 1 project and files); every value is read from IPC. RAM's total is the runtime's `memory_total_bytes` (`MetricsEvent.mem_total_bytes`); without it RAM shows the used size alone. |
| Sandbox panel, MCP servers (3f, 3h) | the sandbox's sample servers and the sandbox.yml's `fs` | the stub sandbox's servers (github, sentry and postgres in 3f; also legacy-docs in 3h) and `fs` | Sample data; the rows, chips, remove buttons and read-only sandbox.yml row are the same. Rows follow the store's order. There is no MCP sheet or MCP chip any more. |
| Sandbox panel, empty section (3h) | *No skills in this sandbox.* | the same line | The kit has no empty-state control for a panel section: a muted line in the picker (`.empty`), left-aligned with the rows. |
| Delete confirm (5i′, 5m′) | the store page behind the scrim in the sketch's sample rows | the stub's store rows | Sample data; the dialog's copy and its three buttons are the same. |
| Sandbox panel, MCP servers (3f, 3g, 3h) | sentry's More menu closed | the same, closed | The menu's one item, Ignore, and Connect itself are checked by `e2e/sandbox-mcp.spec.ts` (`connect_from_the_panel_row`, `ignore_hides_the_rows_action`); *Checking* and **Add token** are not drawn in a capture (*Connecting* with **Cancel** is, on the MCP page 5m; the panel's Cancel is checked by `tests/nsb-sandbox-mcp.test.ts` `connecting_shows_cancel_in_panel_and_page`) (`e2e/mcp.spec.ts` `a_server_that_wants_a_token_opens_edit_on_its_headers`, `slow_check_never_delays_apply`). |
| MCP servers (5m, 5o, 5p) | Catalogs… with "…" | Catalogs (no "…" on actions); the columns as the sketch, 15 / 23 / 11 / 13 / 8 / 18 / 9.5 % (`MCP_COLUMNS`, Connection before the actions) | The kit rule on action labels. *Connected* with Disconnect (on hover or focus) is not drawn in a capture (`e2e/mcp.spec.ts` `connect_then_disconnect_on_the_page`). The Source chip *Official MCP registry* runs up to the Default switch at the 1180 px capture width in both (its column is 13 %). |
| Edit server (5o) | no Transport row; Test connection's line in the muted help colour | the Transport segmented (Streamable HTTP / SSE) under Runs; the line in the success colour | The sketch folds the transport into the URL's help; the app marks a good test result like every other "ok" line. |
| Workspace splitter | the grip always drawn, `.side` 340 px | the grip only on hover, focus or drag (the kit's `nsb-splitter`); the drawer 340 px by default, 260–560 px by dragging | The sketch draws the grip to show where the handle is; the kit shows it when it can be used. The captures use the default width. |
| Changes screen, files | `+18 −2` | `+18 −2`, a long path ends in "…" (full path in its tooltip) | Counts from `git diff --numstat HEAD` in the clone; the sketch's paths are short. |
| Editor drawer, Changes mode (3q, 3t) | opens on line 38, the first lines of the window | opens with its first change in the middle | The sketch draws the part around the change; the app scrolls to the first change of the whole file. |
| Create PR (3j, 3j′), What is pushed | "What is pushed" in sentence case, its counts at the right | the kit disclosure's caps heading with the counts in it ("WHAT IS PUSHED · 2 COMMITS · 3 FILES") | The kit's `nsb-disclosure` takes a heading and one number; the dialog keeps the kit control. A dialog taller than the window scrolls its body, the heading and the buttons stay (kit `nsb-dialog`). |
| Create PR (3j′) | no Description and no Draft rows; the ticks' headings "Push to another address than at first" | Description and Draft as in 3j (the folder has `gh`); the headings say what changed: "The push address changed since the first sandbox"; "Tick each to go on." under the list while a tick is missing; the lead names the `gh` account | The sketch leaves out rows that are the same as 3j; the wording follows the UI review. |
| Changes, a narrow panel (260 px) | not drawn | the row's actions on a line of their own under the name and totals (`panel-repos-narrow-app.png`) | Nothing is cut: the totals stay whole. |
| Light theme | not drawn for 3o / 3q | `panel-repos-light-app.png`, `panel-file-light-app.png`; the terminal keeps the theme it started with in the capture (the theme is switched after it opened) | One check of the tokens in light. |
| Create PR (3j′) | the folder's repository is `notes` | the stub's claude pane, `nanosandbox` in the panel behind | The stub has one project; the dialog's contents are the sketch's. |
| Sandbox panel, Env sheet (3d) | *Changed since start* with "An entry it uses was edited after it started."; Apply and recreate a neutral `.btn` | not shown in `panel-env-app.png`; Apply and recreate the kit's tonal `nsb-button` (sm) | The stub never edits an entry after a sandbox started (`changed_since_start` false); `tests/nsb-panel-env.test.ts` checks the chip. The tonal button is the one action of the strip. |
| Sandbox panel, Env sheet (3d) | Env file row with the path `~/devdone-labs/nanosandbox/.env` + Remove | Env file row with its help + *Load .env file* | The stub's claude-a3f9c1 has no env file; Load .env file sets one (`sandbox_env_file_set`). |
| Sandbox panel, actions bar | Diff, Upload, Env with labels | same; under 300 px icons only with tooltips (`panel-narrow-app.png`) | The sketch draws the 340 px default only. There is no Shell action: the pane's terminal beside the panel is the sandbox's exec PTY. |
| Sandbox panel, meters | `--accent-2` bars | same (`nsb-progress` coloured `--accent-2`) | The kit's linear progress, tinted like the sketch. |
| Panes | terminal text as HTML, no wrap | xterm.js | Real terminals wrap at the pane width (codex's long `Read …` line wraps); box-drawing glyphs are drawn by xterm; the cursor is xterm's (hidden when the pane is not focused). |
| Workspace, starting pane | Image `2.4 s` | Image `3.6 s` (or so) | The running step's time ticks from its start (`started_ms`); the capture is taken about a second after the stub sets the sketch's 2.4 s. The failure state (failed step red with an x icon, the error under the list, the log open) and the open boot log are not drawn in the sketch; its note describes them and Vitest (`tests/nsb-pane-startup.test.ts`) covers them. |
| Workspace, headless pane | `[headless] -p …` terminal text, `→ Review diff  Keep sandbox  Kill` | the sandbox's log lines (`time source text`, `ws-app.png` re-captured), no action row | A headless agent has no exec PTY, so the pane follows `logs_follow` read-only (`nsb-log-view`); the stub streams the sketch's text as log lines. Review diff / Keep / Kill stay in the header More menu and slash commands. |
| Sandboxes table | `opencode · headless` | `opencode` | A row's agent column is `agent · model`; the headless flag is not a model. |
| Sandboxes rows | open, pause, kill icons | same icons (28 px targets), pause dimmed | Pause needs the runtime's `pause` capability, which the sketch's own capability list (screen 6) does not include; the tooltip says why. Stop moved to the drawer's More menu. |
| Skills (5i) | five rows (with `pdf`), Name in the sans face, the Update chip in the accent colour | the stub's four rows, Name in mono (like the Secrets / Environment names), Update the kit's `nsb-chip tone="info"` (interactive) | Sample data; the kit's chip has no accent tone, and Update opens a dialog (a button chip). |
| Skills, Update (5i) | — (not drawn) | a dialog with the new `SKILL.md` from `skill_update_preview` (monospace, scrolling) and **Update** | The sketch does not draw it; `e2e/skills.spec.ts` checks it. |
| Add skills (5j) | Catalog 48 / Import 1 counts, a `docx` row from *Team skills*, three ticks, rows the store has dimmed | the stub's counts (5 / 0), the stub's Public and Acme sources, two ticks, an installed row's checkbox disabled (its text not dimmed) | Sample data (a custom source appears after Add catalog); the kit's disabled checkbox marks the row. |
| Add skills, Edit skill, Catalogs (5j–5l) | the toolbar Catalogs button | **Catalogs** (no "…") | Action labels never end in "…" (`docs/desktop-ui.md`, guarded by `desktop/tests/ui-rules.test.ts`). |
| Catalogs (5l) | a custom *Team skills* row with its error; Public with 80 skills | the stub's *Acme* row (2 skills, no error); Public with 3 skills | Sample data (`e2e/skills.spec.ts` adds a catalog, removes Public and checks Remove on every row). |
| Sandbox panel, sections (3f) | a sample terminal over a 340 px panel; Skills `2` with code-review and pdf; Changed files (now Outputs and Changes, see 3r) visible below MCP servers | the stub's Workspace (tabs, the claude pane) and the stub's skills (code-review and sql-conventions); Outputs and Changes below the fold (the panel body scrolls) | Sample data: the stub has more MCP rows, so the third section starts lower. The headers (chevron, cap, count, dot, list button), one line per row and the shared bar (two lines, Discard / Apply the kit's `nsb-button` sm ghost / filled) are the same. |
| Restart to load changes (3g) | the dialog 560 px wide; "to load 3 changes" | the kit's `nsb-dialog` at its own width; "to load 3 changes" | The kit sets the dialog's width (`ui-kit.html`, Dialog); the title, body and Later / Restart now are the same. Behind it, the shared bar says "Restart to load changes" in both (the sections re-read the sandbox after Apply). |
| New sandbox, Skills group (3c) | the group's label on the left of the picker, its description beside the name | the app's groups stacked (title above, as every group of the sheet) | The sheet's layout is the app's titled groups (phase 3); the picker's rows are the same. |
| Sandboxes table | columns sized to their content | same x positions (`COLUMN_WIDTHS`, `table-layout: fixed`) | The sketch's widths are fixed as percentages of the table, so the bulk-delete checkbox column (28 px), Name, Agent / image, State, CPU, Mem, Ports, Uptime start where the sketch's do. The row actions are three 28 px icon buttons (100 px column, Task 27), so the table is 788 px with the drawer closed. With the drawer open (`sb-app.png`) the table is 700 px (`TABLE_MIN_WIDTH_DRAWER`), the cells pad 8 px instead of 12, the actions pack 2 px apart and Name takes 1.7 % from Agent / image (`COLUMN_WIDTHS_DRAWER`), so at 1180×720 it fits beside the drawer without scrolling, names stay whole and every row action is in view (Task 28, Task 48; the sketch's own row actions run under its drawer). |
| Sandbox drawer | id, resources, permissions, mounts, network | image, state, started, uptime, project, branch, ports, labels | Only `SandboxRow` fields exist; the protocol's `SandboxInfo` has no resources, permissions, mounts or network. |
| Sandbox drawer | Recent logs `12:01:02 supervisor  state …` | `12:01:02 system  state …` (last 4 lines, `logs_recent`) | The source column is the protocol's `LogSource` (`stdout` / `stderr` / `pty` / `system`); the runtime has no per-component name. Lines with no timestamp show `--:--:--`. |
| Sandbox drawer | — | Snapshot / Fork hidden without `snapshots`; each tab hidden without its capability (`logs`, `fs`, `snapshots`; Env is the app's own list and always shown) | Capability gating (spec §4.1). Fork = snapshot now + fork into `<name>-fork-<4 hex>` (stopped). Results and errors are notifications (the app's toaster, screen 5d). |
| Logs tab (not drawn) | — | toolbar "Following · N lines" + Resume / Clear, then the `.logs` block filling the drawer | Follows `logs_follow` (newest 500 lines, then live); leaving the tab, picking another sandbox or closing the drawer stops the stream (`logs_stop`); Resume continues after the last line's cursor. |
| Files tab (not drawn) | — | breadcrumb path + Upload, Name / Size table, preview in a `.logs` block | Preview reads at most 1 MiB. Upload (file picker) or dropping files on the window uploads into the current directory with a progress line (the outcome is a notification); limits as the TUI (100 MB per file, no symlinks). |
| Snapshots / Env tabs (not drawn) | — | Snapshots: `table` + `.rowact` (Restore · Fork · remove icon), Snapshot now. Env: read-only Variable / Value / From table of what the sandbox uses (`sandbox_env_get`, the `/env` list), its env file and "Saved changes apply when the sandbox is recreated." | Restore needs the sandbox stopped; Restore and delete ask first. Secret values are never shown (`••••••••`); the panel's Env sheet and the Secrets / Environment pages change the list. |
| Volumes | under the Images table, head at x 72 | its own page (Volumes rail item), head at x 68 | Images and Volumes are separate rail items; the Volumes page lines up with the other page heads. Columns use the sketch's measured widths (`VOLUME_COLUMNS`), in percent. |
| Volumes | 5 volumes · 6.1 GB, `pg-data On this device · disk image · ext4` | same (stub data) | The helper serves the volume verbs itself, so the page lists with no sandbox running; the count shows only after a successful read. "Mounted in" comes from each sandbox's `config.json` mounts and reloads when a sandbox starts or stops. Browse (folder icon) reveals the backing directory in Finder; Remove (x) asks in a danger dialog that also shows the helper's refusal for a volume a running sandbox mounts. A first read over 300 ms shows skeleton rows (not drawn); a failed read is an error banner with Retry, an older runtime helper a warning banner (not drawn). |
| Versions of a shared volume (5b′) | a dialog frame | the kit's `nsb-sheet` from the right | The sketch page has no side sheet for a page; same content and order. |
| New sandbox, home in use (3e′) | the pane's question behind the sheet, in the empty Workspace | the pane in the grid | The launch form no longer asks. |
| Create volume, Pull image dialogs | `.btn` buttons, sketch fields | the kit's `nsb-dialog`, `nsb-row`, `nsb-text-field`, `nsb-segmented`, `nsb-button`, `nsb-progress` | Same layout and copy; the kit's look (focus ring on the focused field, the Quota field's − / + stepper, the progress bar's track). On success Create volume closes and the app's toaster says "Volume … created" (screen 5d). |
| Add secret dialog (5g), delete confirm (5h) | `.btn` buttons, sketch fields; the scrim stops at the title and status bars | the kit's `nsb-dialog`, `nsb-row`, `nsb-text-field` (the focused field's ring, the password field's reveal button), `nsb-switch`, `nsb-button`; the modal scrim covers the whole window | Same layout and copy (heading, description, four rows, Cancel / Add secret); the kit's look, as in Create volume and Pull image. |
| Sandbox drawer | Pause enabled | Pause dimmed | Same capability reason as the rows. |
| Import sandbox.yml | in the toolbar's New sandbox ▾ menu and the ⌘K palette (not in the Sandboxes head) | same, works | Opens a file picker (`*.yml`, `*.yaml`); a file dropped on the Sandboxes page works too. The sketch has no import sheet: `import-app.png` (stub screen `import`) shows it in New sandbox's sheet style (720 px wide for the entry list) over the Sandboxes page — every entry of the repo's `examples/sandboxes/sandbox.yml` (cut to four) with key names, mounts, conflicts (`running` + `recreate` / `skip · unchanged`), `--force` and the equivalent `nanosb apply` line. |
| First run | recent projects listed | listed from `recent.json` | Written on every successful create (`[{path, last_used_ms}]`, max 20); "2 branches" is the project's `nanosb/*` branch count (`project_branches`). Hidden when empty. A row opens New sandbox in that project. The runtime version, socket and capability lines and the palette hint are gone from both (runtime facts live in Settings → Runtime & storage). |
| Settings → Provider keys (dialogs not drawn) | — | *Add key*, *Set key* and *Edit* open a kit `nsb-dialog` (560 px): `nsb-row`s for Name (an `nsb-combobox` suggesting the catalog keys not yet listed, with the agents that read them; validated as typed), Value (password) and Pass to (*All agents* / agent checkboxes; read-only for a catalog key) | Create and edit flows open a dialog, never an inline form; the sketch draws only the table and the *Add key* button. |
| Secrets and Environment pages | Name and Variable in the sketch's table font (its `td.mono` rule does not match its CSS) | Name, Variable and a plain value in mono (as Settings → Provider keys draws key names) | Names and values are code. |
| Secrets and Environment pages, Import .env file (not drawn) | — | a file picker, then a kit `nsb-dialog` preview: Name / Value / Secret (ticked for a name that looks secret: it goes to Secrets and its value shows as the mask) / Save (*Add* checkbox, or *Keep* \| *Replace* for a name the chosen store has) and the skipped lines | The sketch's note describes it; `e2e/env.spec.ts` (`import_routes_secret_names_to_secrets`) drives it. |
| Secrets and Environment pages, Used by | the count, its tooltip the sandboxes | same (`title`) | `—` for an entry no sandbox uses. |
| New sandbox, Secrets & variables (3c) | the picker below the fold of `new-sketch.png` (Secrets, Environment, the Env file row); 3c draws the sheet's last rows without the rows above them, and still in the earlier single grid (Permissions, Credentials as rows) | the fields scroll inside the sheet in their titled groups (header, `/add` line and buttons stay in view); `new-app.png` ends inside Run, `new-env-app.png` shows the fields scrolled to the Env file row | The sketch is static; at 720 px the app's sheet is as tall as the window allows and its fields scroll. Name in the body font, Variable and Value mono in both. |
| New sandbox | `anthropic · oauth set` | `anthropic · key set` | The card says `oauth set` only when an OAuth token (e.g. `CLAUDE_CODE_OAUTH_TOKEN`) is configured; the stub configures `ANTHROPIC_API_KEY` (shown in Credentials as "saved in the app") so the card matches the sketch's key set. |
| New sandbox | `--project ~/devdone-labs/nanosandbox` | `--project /Users/me/devdone-labs/nanosandbox` | `~` is expanded: the shared `/add` parser needs an existing absolute `--project` and does not expand `~` (the stub's home is `/Users/me`). A form value with spaces has no `/add` line (the parser has no quoting): the preview then shows "Can't be expressed as a single /add line: <field> contains spaces" with copy disabled. |
| New sandbox | Permissions `workspace-write` | `default` | The runtime's levels are `default`, `accept-edits`, `allow-all` (`/add --permissions`). |
| New sandbox, groups (3, 3e) | the sheet as tall as its content (the sketch frame clips it) | the groups scroll inside a sheet as tall as the window allows; in `new-res-app.png` the long missing-credentials message (above the buttons) takes the room the sketch gives to Resources and Credentials, so they are below the fold there | Static sketch vs a height-capped sheet; the Resources and Credentials states are checked by `tests/new-agent-defaults.test.ts` and `e2e/new-agent.spec.ts` (`the_form_is_in_titled_groups_and_resources_open_with_edit`, `credentials_row_and_no_environment_group`). The Timeout unit select is 120 px wide beside its number in the field column (a hand-rolled pair, like Project + *Choose folder*). |
| New sandbox | — | — | No difference left in widths: every form control (Model, Project, Project as, Branch, Mode, Name, Permissions, vCPUs, Memory, Timeout with its unit) fills the one field column, so they share a left and right edge; the Mode options share it equally (sketch and app, Task 28; `e2e/new-agent.spec.ts` checks it). Since Task 34 they are the kit's controls (`nsb-combobox`, `nsb-text-field` number fields with units, `nsb-segmented`, `nsb-select`), stretched to the sheet's field column, which is wider than `--nsb-control-width`. |
| New sandbox, Project as | Git repo \| Folder, Git repo on | same (`new-app.png`) | Folder mode (Branch hidden, the help line in the field column under the control, as the sheet's hand-rolled grid has no room under its 120 px labels; no `/add` line) and the disabled Git repo with its "Not a git repository" tooltip are described in the sketch's note, not drawn; `tests/new-agent-defaults.test.ts` and `e2e/new-agent.spec.ts` cover them. |
| New sandbox | — | "All agents (N)" with a chevron in the header, before `esc` | Shown only when the catalog has more than the four featured agents (the real catalog has 11; the stub has 4). |
| New sandbox | four cards only | four cards | vCPUs / memory other than the agent's own have no `/add` flag: a line under the `/add` preview names them (drawn in 3e), and Copy still works. |
| Palette | `/keys` row | none | There is no `/keys` command (controller ruling 1); only real `HELP_ENTRIES` are listed. |
| Palette | Go to: `Sandboxes ⌘2`, `pg-test` for `/k` | Go to: `Workspace` (no key) | Go to matches the query (minus `/`) against view titles, sandbox names and images; for `/k` only "Workspace" contains "k". Since Task 30 Go to shows no key: ⌘1–9 select Workspace tabs (rebindable in Settings → Keyboard shortcuts), they do not switch views. |
| Palette, New sandbox | empty main area behind the scrim | the Workspace behind the scrim | The overlay covers the live view; the sketch draws an empty one. |
| Palette | sign-in toast at the window's bottom right, above the scrim | the app's toaster at the bottom right, under the scrim (none in the stub) | Since Task 36 the sign-in link is a `notify()` (`Sign-in link detected · <agent>`, the link as its detail, **Open in browser**; a failed open offers **Copy link**) in the shell's one toaster, not a per-pane toast; the sketch draws it in the toaster's style. Overlays (scrim z 30) sit under the toaster (z 60). |
| Notifications (5d) | success glyph + ok bar, error glyph + red bar, warning bar amber | same, the kit's `nsb-toast`; a warning shows the kit's info glyph with the amber bar | The kit toast has no warning tone (and the kit is at its size gate), so the toaster draws a warning as `tone="info"` with `--_bar` set to `--warn`. Pages draw no toasts or inline "saved" / action-error notes any more; inline messages stay only for validation, errors inside a dialog or sheet, progress and page states. |
| Icons | — | — | No difference left: since Task 27 the sketch and the app draw every icon as a 16 px stroke SVG (sketch `<symbol id="b-…">`, app `BAR_ICONS` in `src/components/icons.ts`) in a 28 px hit target (24 px in the 28 px pane header and tab strip), never a text glyph; `desktop/tests/ui-rules.test.ts` guards it. Kept as text: the terminal output's `●` / `✓` (agent output, not app chrome), and the credential-source chips' `●` / `○` (`nsb-chip source`). The New sandbox agent cards say `oauth set` / `key set` in words (sketch and app). |
| Images | banner and rows together ("Data below is illustrative") | `img-app.png`: rows, no banner; `img-nocap-app.png`: banner, no rows | The sketch draws the no-capability banner over sample data. The app never shows invented data: with the `images` capability it lists the real cache and hides the banner, without it it shows the banner ("Preview — needs the `images` protocol capability …", the sketch's amber box) and lists nothing, with Pull image / Prune unused disabled. So the app's table starts 45 px higher (y 89) than the sketch's (y 134); head, buttons and every column x match (68 / 134 / 1000 / 1062; columns 56 / 476 / 638 / 780 / 948 / 1084 via `IMAGE_COLUMNS`). |
| Images | `7 cached · 6.4 GB` over six rows (3.9 GB) | `7 cached · 6.4 GB` over seven rows | The subtitle is computed from the rows. The stub adds `ghcr.io/nanosandboxai/opencode:latest` (2.5 GB, used by the stub's `opencode-91aa4e`), the seventh image the sketch's own head counts; the six sketch rows keep their order (sorted by the Image column). |
| Images | Tag in sans (the sketch's `td.mono` rule does not match its `td .mono` CSS) | Tag in mono | The sketch's markup marks the Tag cell `mono` and the task asks for it; unlike Volumes' Backing, Tag keeps the monospace face. |
| Settings (kit) | rows `padding: 8px 0` (about 37 px) | `nsb-row`, at least 44 px | The kit's row rule (≥ 44 px targets, `ui-kit.html`); cards with switches or two-line help are taller, so the Sandboxes and Runtime & storage sections scroll a little sooner. |
| Settings (kit) | *Remove* is `.btn.sm.ghost.danger` (neutral border, red text) | the kit's `danger` button (red tint and border) | The kit's one danger look (`ui-kit.html`); the destructive confirm in the dialog is `danger solid`. Every other sketch `.btn.sm` / `.btn.sm.ghost` (Edit, Set key, Save, Reveal, Copy) is the kit's bordered `outline` button. |
| Settings (kit) | — | — | No difference left in control widths: since Task 28 the sketch and the app draw every text, number, select, slider and segmented control of a row at `--nsb-control-width` (280 px), so each card's controls share one left and right edge (`e2e/settings.spec.ts` checks it, dark and light); the Cursor row's blink switch is its own *Cursor blink* row in both. |
| Settings (kit) | *Find a setting* drawn as a search icon + text | `nsb-text-field type="search"` with the kit's search glyph | The kit field; same box, placeholder and place. |
| Settings (kit) | number fields drawn as text (`Agent default  vCPU`, `5 000  lines`), no stepper | `nsb-text-field type="number"`: placeholder and value right-aligned alike (`Agent default`, `No timeout`), unit as a muted suffix 8 px after it, − / + stepper inside the same 280 px | The kit's number field. Values are not clamped (no `min`/`max`), so an out-of-range value still shows the section's error as before. |
| Settings (kit) | a matched card title would show its matched text in a `<mark>` | the whole card heading is marked | `nsb-card`'s `heading` is a string (no slot), so *Find a setting* marks the heading part (`::part(heading)`); row labels still mark the matched text only. |
| Settings → Keyboard shortcuts | *New sandbox* rebound (`⇧⌘N`, Reset icon shown), *Open a project folder* recording ("Press keys"), *Reset all* enabled | the defaults: every field shows its built-in keys, no Reset icon, *Reset all* disabled | The sketch draws the custom and recording states the stub's default `settings.json` does not have; `e2e/settings.spec.ts` (`keyboard_shortcuts_rebind_new_sandbox_and_reset`) drives both. The conflict state ("Already used by …" with Use here / Cancel under the label) is described in the sketch's note, not drawn. |
| Settings | sample rows, a filter box drawn as text | the stub's data; *Find a setting* is a real input | The stub serves the variant's four provider keys (the real catalog lists every key the agents accept, about a dozen) and the sketch's disk usage. Sandboxes list the stub catalog's four agents; the app lists every agent. The sketch's Sandboxes section draws 4 GB memory as an example; the stub starts from the built-in defaults. |
| Images | refresh + x icons | same icons, as kit icon buttons | Pull again (refresh) pulls the image again with the progress in that row (status, bar, Cancel pull in place of Pulled and the row actions; `img-app.png` captures it with the claude image's stalled stub pull); Remove (x) and Prune unused ask in a danger dialog (an image a sandbox uses needs "Remove anyway"; the runtime refuses while one of them runs, and that refusal stays in the dialog). Pull image opens a dialog (screen 5c); closing it while pulling keeps the pull running and the image's row (a temporary row at the top for a reference not yet listed) shows the progress with Cancel pull, then a "Pulled …" notification. |
| Sandbox panel, Changes screen (3i) | the summary card's first line only; Earlier work open | the whole summary card (project, branch and meters) above the Changes head; Earlier work as the user left it (open by default) | The panel keeps its summary card on every screen; the sections' open state is remembered (`nsb-disclosure:changes.*`). The stub's branch has 3 uncommitted files and +65 −5. |
| Create PR (3j) | Description 3 lines tall | the kit's multiline field (3 rows, resizable) | The kit's textarea; the text is the same. |
| New sandbox (3) | "Skills, MCP servers, secrets and variables start as in your last sandbox in nanosandbox." under Project | no such line | The stub's first project has no saved setup; the line shows for a project that has one (`e2e/new-agent.spec.ts`, `a_projects_last_sandbox_ticks_the_pickers_until_one_is_ticked_by_hand`, picks `~/devdone-labs/webshop`). |
