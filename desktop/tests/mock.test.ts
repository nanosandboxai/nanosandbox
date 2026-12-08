import { afterEach, describe, expect, it } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { clearMocks } from "@tauri-apps/api/mocks";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { WorkspaceSnapshot } from "../src/ipc/bindings/WorkspaceSnapshot";
import type { AgentOption } from "../src/ipc/bindings/AgentOption";
import type { PaletteItem } from "../src/ipc/bindings/PaletteItem";
import type { ProjectPill } from "../src/ipc/bindings/ProjectPill";
import type { SecretsOverview } from "../src/ipc/bindings/SecretsOverview";
import type { SettingsSnapshot } from "../src/ipc/bindings/SettingsSnapshot";
import { emptyRequest } from "../src/new-agent";
import { MOCK_MARKER, installMock, isMockScreen } from "../src/ipc/mock";
import mainSource from "../src/main.ts?raw";
import packageJson from "../package.json?raw";
import assertNoMock from "../scripts/assert-no-mock.mjs?raw";

afterEach(() => clearMocks());

// The dev-only sketch mock (`?mock=ws|sb|first|new|pal`) feeds the sketch's own sample data.
describe("dev mock IPC", () => {
  it("serves_the_sketch_panes_and_sandboxes", async () => {
    expect(installMock("ws")).toBe("ws");
    const snap = await invoke<WorkspaceSnapshot>("workspace_snapshot");
    expect(snap.panes.map((p) => `${p.agent ?? p.sandbox} ${p.sandbox}`)).toEqual([
      "claude claude-a3f9c1",
      "codex codex-7be210",
      "goose goose-c41d08",
      "opencode opencode-91aa4e",
      "web-preview web-preview"
    ]);
    expect(snap.panes[2]?.status.kind).toBe("Loading");
    expect(snap.panes[3]?.mode).toBe("Headless");
    expect(snap.hidden).toEqual([5]);
    const rows = await invoke<SandboxRow[]>("sandboxes_list");
    expect(rows.map((r) => r.name)).toEqual(["claude-a3f9c1", "codex-7be210", "goose-c41d08", "opencode-91aa4e", "web-preview", "pg-test"]);
    await expect(invoke("no_such_command")).rejects.toEqual({ code: "Unsupported", message: "no_such_command is not mocked" });
  });

  it("first_run_has_no_panes_and_unknown_screens_are_refused", async () => {
    expect(installMock("first")).toBe("first");
    expect((await invoke<WorkspaceSnapshot>("workspace_snapshot")).panes).toEqual([]);
    clearMocks();
    expect(isMockScreen("nope")).toBe(false);
    expect(installMock("nope")).toBeNull();
  });

  it("serves_the_new_agent_sheet_and_palette_screens", async () => {
    expect(installMock("new")).toBe("new");
    const catalog = await invoke<AgentOption[]>("agents_catalog");
    expect(catalog.map((a) => a.label)).toEqual(["Claude Code", "Codex", "Goose", "OpenCode"]);
    const line = await invoke<string>("agent_add_command", {
      req: { ...emptyRequest("claude"), model: "claude-opus-4", project: "~/devdone-labs/nanosandbox", use_env: ["GITHUB_TOKEN"] }
    });
    expect(line).toBe("/add claude --model claude-opus-4 --project /Users/me/devdone-labs/nanosandbox --use-env GITHUB_TOKEN");
    await expect(invoke("agent_add_command", { req: { ...emptyRequest("claude"), name: "code review" } })).rejects.toEqual({
      code: "Conflict",
      message: "Can't be expressed as a single /add line: name contains spaces"
    });
    const id = await invoke<number>("agent_create", { req: emptyRequest("codex") });
    const snap = await invoke<WorkspaceSnapshot>("workspace_snapshot");
    expect(snap.panes.find((p) => p.id === id)?.status).toEqual({ kind: "Loading", step: "Cloning project" });
    clearMocks();
    expect(installMock("pal")).toBe("pal");
    const items = await invoke<PaletteItem[]>("palette_complete", { input: "/k" });
    expect(items.map((i) => i.label)).toEqual(["/kill [n|name]", "claude-a3f9c1", "codex-7be210", "goose-c41d08"]);
  });

  it("serves_the_secrets_settings_and_project_switcher_screens", async () => {
    expect(installMock("secrets")).toBe("secrets");
    const o = await invoke<SecretsOverview>("secrets_overview");
    expect(o.sandboxes).toEqual(["claude-a3f9c1", "codex-7be210", "pg-test", "web-preview"]);
    expect(JSON.stringify(o)).not.toContain("value");
    await invoke("secret_set", { sandbox: "pg-test", key: "PGUSER", value: "x" });
    expect((await invoke<SecretsOverview>("secrets_overview")).rows.map((r) => `${r.sandbox}:${r.key}`)).toContain("pg-test:PGUSER");
    expect(await invoke<ProjectPill | null>("project_current")).toEqual({ path: "~/devdone-labs/nanosandbox", name: "nanosandbox", branch: "main" });
    expect(await invoke("project_select", { path: null })).toBeNull();
    expect(await invoke("project_current")).toBeNull();
    clearMocks();
    expect(installMock("settings")).toBe("settings");
    const snap = await invoke<SettingsSnapshot>("settings_snapshot");
    expect([snap.app_version, snap.runtime?.source, snap.desktop_dir]).toEqual(["0.3.0", "SpawnedBundled", "/Users/me/.nanosandbox/desktop"]);
  });

  // The production build drops the mock: main.ts only imports it under
  // import.meta.env.DEV, and `npm run build` runs scripts/assert-no-mock.mjs.
  it("is_only_loaded_in_dev_and_checked_by_the_build", () => {
    expect(mainSource).toMatch(/if \(import\.meta\.env\.DEV && screen !== null\) \{\s+const mock = await import\("\.\/ipc\/mock"\);/);
    expect(mainSource.match(/ipc\/mock/g)).toHaveLength(1);
    const pkg = JSON.parse(packageJson) as { scripts: { build: string } };
    expect(pkg.scripts.build).toContain("node scripts/assert-no-mock.mjs");
    expect(assertNoMock).toContain(MOCK_MARKER);
  });
});
