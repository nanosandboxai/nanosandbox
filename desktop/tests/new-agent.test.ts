import { describe, expect, it } from "vitest";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { Pane } from "../src/ipc/bindings/Pane";
import type { PaletteItem } from "../src/ipc/bindings/PaletteItem";
import {
  BRANCH_PLACEHOLDER,
  NON_INTERACTIVE_HELP,
  emptyRequest,
  folderHelp,
  NAME_PLACEHOLDER,
  keepHelp,
  landsAfter,
  landsOptions,
  landsValue,
  modelOptions,
  ownTime,
  permissionHelp,
  permissionOptions,
  projectOptions,
  timeParts,
  workingIn
} from "../src/new-agent";
import { appActions, paletteGroups } from "../src/palette";
import { ago } from "../src/format";

describe("new agent sheet helpers", () => {
  it("converts_fields", () => {
    expect(emptyRequest("claude")).toMatchObject({ agent: "claude", use_env: [], headless_prompt: null });
    expect(ago(0, 1)).toBeNull();
    expect(ago(1_000, 1_000 + 3 * 86_400_000)).toBe("3d ago");
    expect(ago(1_000, 1_000 + 30 * 3_600_000)).toBe("yesterday");
  });
});

describe("new sandbox sheet wording and units", () => {
  it("permissions_have_plain_labels_and_one_line_of_help", () => {
    expect(permissionOptions()).toEqual([
      { value: "default", label: "Ask first" },
      { value: "accept-edits", label: "Accept edits" },
      { value: "allow-all", label: "Allow everything" }
    ]);
    expect(permissionHelp(null)).toBe("The agent asks before it edits files or runs commands.");
    expect(permissionHelp("accept-edits")).toBe("File edits go ahead without asking; commands still ask.");
    expect(permissionHelp("allow-all")).toContain("without asking");
  });

  it("lands_after_offers_no_limit_the_times_and_an_own_one", () => {
    expect(landsOptions().map((o) => o.label)).toEqual(["No limit", "30 min", "1 h", "2 h", "4 h", "8 h", "Own time"]);
    for (const { value } of landsOptions().filter((o) => o.value !== "own")) expect(landsValue(landsAfter(value))).toBe(value);
    expect(landsAfter("1800")).toBe(1800);
    expect(landsAfter("never")).toBeNull();
    expect(landsValue(5400)).toBe("own");
    expect(timeParts(5400)).toEqual({ hours: "1", minutes: "30" });
    expect(timeParts(90)).toEqual({ hours: "0", minutes: "1.5" });
    expect(ownTime({ hours: "1", minutes: "30" })).toBe(5400);
    expect(ownTime({ hours: "", minutes: "5" })).toBe(300);
    for (const none of [{ hours: "", minutes: " " }, { hours: "0", minutes: "0" }, { hours: "x", minutes: "1" }]) expect(ownTime(none)).toBeNull();
  });

  it("the_model_is_the_agents_default_a_known_one_or_another", () => {
    expect(modelOptions(["opus"]).map((o) => o.label)).toEqual(["The agent's default", "Another model", "opus"]);
  });

  it("says_what_is_kept", () => {
    expect(keepHelp(true, "claude")).toContain("The next sandbox can go on");
    expect(keepHelp(true, "opencode")).toContain("The conversations of this agent don't");
    expect(keepHelp(false, "opencode")).toContain("are deleted with the sandbox");
  });

  it("names_branches_and_headless_in_plain_words", () => {
    expect(BRANCH_PLACEHOLDER).toBe("agent/fix-login");
    expect(NAME_PLACEHOLDER).toBe("optional, like api-refactor");
    expect(NON_INTERACTIVE_HELP).toContain("needs a provider key");
  });
});

describe("project choice", () => {
  it("always_offers_none_and_a_new_one", () => {
    expect(projectOptions([])).toEqual([{ value: "", label: "No project" }, { value: "new", label: "New project" }]);
    expect(projectOptions([{ id: "shop", name: "Web shop" }]).map((o) => o.label)).toEqual(["No project", "Web shop", "New project"]);
  });

  it("says_who_else_changes_the_same_files", () => {
    const row = (name: string, over: Partial<SandboxRow> = {}) => ({ name, project: "/a/web", folders: [], branch: null, state: "running", ...over }) as unknown as SandboxRow;
    const rows = [row("one"), row("clone", { branch: "nanosb/1" }), row("ended", { state: "stopped" }), row("other", { project: "/a/api" }), row("several", { project: null, folders: ["/a/api", "/a/web"] })];
    expect(workingIn(rows, "/a/web")).toEqual(["one", "several"]);
    expect(workingIn([row("none", { project: null })], "/a/web")).toEqual([]);
    expect(folderHelp("web", ["one"])).toBe("one works in web too, and they all change the same files.");
    expect(folderHelp("web", ["one", "two"])).toBe("2 sandboxes work in web too, and they all change the same files.");
  });
});

describe("palette groups", () => {
  const pane = (id: number, agentName: string, branch: string, status: Pane["status"]): Pane => ({
    id,
    sandbox: `${agentName}-${id}`,
    agent: agentName,
    display_name: null,
    model: null,
    project: null,
    project_id: null,
    folders: [],
    branch,
    folder: false,
    mode: "Interactive",
    status,
    startup: null,
    stopping: null,
    resumable: false
  });
  const items: PaletteItem[] = [
    { group: "Command", insert: "/kill", label: "/kill [n|name] [--keep-clone]", detail: "Kill sandbox & remove panel", command: null, pane_id: null },
    { group: "Argument", insert: "/kill claude-1", label: "claude-1", detail: "panel 0", command: "/kill", pane_id: 1 },
    { group: "Argument", insert: "/kill goose-2", label: "goose-2", detail: "panel 1", command: "/kill", pane_id: 2 }
  ];
  const panes = [pane(1, "claude", "nanosb/a3f9c1", { kind: "Connected" }), pane(2, "goose", "nanosb/c41d08", { kind: "Loading", step: "Booting microVM" })];
  const now = 1_000_000_000;
  const rows = [{ name: "claude-1", image: "claude", agent: "claude", model: null, state: "running" as const, overdue: false, saving_bytes: null, ends_with_run: null, exit_code: null, ports: [], project: null, project_id: null, folders: [], branch: null, started_at_ms: now - 14 * 60_000, labels: {} }];

  it("groups_commands_arguments_and_go_to", () => {
    const groups = paletteGroups("/k", items, panes, rows, [{ key: "sandboxes", title: "Sandboxes", shortcut: "⌘2" }], now);
    expect(groups.map((g) => g.title)).toEqual(["Commands", "Arguments for /kill"]);
    expect(groups[0].rows[0]).toEqual({ label: "/kill [n|name] [--keep-clone]", detail: "Kill sandbox & remove panel", action: { kind: "run", line: "/kill" } });
    expect(groups[1].rows.map((r) => [r.label, r.detail])).toEqual([
      ["claude · a3f9c1", "panel 0 · running 14m"],
      ["goose · c41d08", "panel 1 · starting"]
    ]);
    const goto = paletteGroups("sand", [], panes, rows, [{ key: "sandboxes", title: "Sandboxes", shortcut: "⌘2" }], now);
    expect(goto).toEqual([{ title: "Go to", rows: [{ label: "Sandboxes", detail: "⌘2", action: { kind: "view", view: "sandboxes" } }] }]);
  });

  it("fills_commands_that_need_an_argument", () => {
    const exec: PaletteItem = { group: "Command", insert: "/exec", label: "/exec <cmd>", detail: "Run", command: null, pane_id: null };
    expect(paletteGroups("/ex", [exec], [], [], [], now)[0].rows[0].action).toEqual({ kind: "fill", line: "/exec " });
  });

  it("offers_tab_and_layout_actions", () => {
    const actions = paletteGroups("tab", [], [], [], [], now, appActions(true));
    expect(actions).toEqual([
      {
        title: "Actions",
        rows: [
          { label: "Next tab", detail: "⌘⇧]", action: { kind: "app", action: "nextTab" } },
          { label: "Previous tab", detail: "⌘⇧[", action: { kind: "app", action: "prevTab" } },
          { label: "Layout: Tabs", detail: "", action: { kind: "app", action: "layoutTabs" } }
        ]
      }
    ]);
    expect(paletteGroups("grid", [], [], [], [], now, appActions(false))[0].rows.map((r) => r.label)).toEqual(["Layout: Grid"]);
    expect(appActions(false).map((a) => a.shortcut)).toEqual(["Ctrl+Shift+N", undefined, "Ctrl+Tab", "Ctrl+Shift+Tab", undefined, undefined]);
    expect(paletteGroups("new", [], [], [], [], now, appActions(true))).toEqual([
      { title: "Actions", rows: [{ label: "New sandbox", detail: "⌘N", action: { kind: "app", action: "newSandbox" } }] }
    ]);
    // Import sandbox.yml is a palette action too (the Sandboxes page has no button).
    expect(paletteGroups("import", [], [], [], [], now, appActions(true))).toEqual([
      { title: "Actions", rows: [{ label: "Import sandbox.yml", detail: "", action: { kind: "app", action: "importSandbox" } }] }
    ]);
    // A /command query lists commands only.
    expect(paletteGroups("/t", [], [], [], [], now, appActions(true))).toEqual([]);
  });
});
