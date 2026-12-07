import { afterEach, describe, expect, it } from "vitest";
import { invoke } from "@tauri-apps/api/core";
import { clearMocks } from "@tauri-apps/api/mocks";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { WorkspaceSnapshot } from "../src/ipc/bindings/WorkspaceSnapshot";
import { MOCK_MARKER, installMock, isMockScreen } from "../src/ipc/mock";
import mainSource from "../src/main.ts?raw";
import packageJson from "../package.json?raw";
import assertNoMock from "../scripts/assert-no-mock.mjs?raw";

afterEach(() => clearMocks());

// The dev-only sketch mock (`?mock=ws|sb|first`) feeds the sketch's own sample data.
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
