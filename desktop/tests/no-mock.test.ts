import { afterEach, describe, expect, it } from "vitest";
import pkg from "../package.json";
import assertNoMock from "../scripts/assert-no-mock.mjs?raw";
import { STUB_MARKER } from "../e2e/support/ipc-stub";
import { appBootstrap } from "../src/ipc/client";
import { bootstrapFixture } from "./fixtures";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";

// Every source file of the app, as text.
const SOURCES = import.meta.glob<string>("../src/**/*.ts", { query: "?raw", import: "default", eager: true });

afterEach(() => clearIpc());

// The app has no dev mock: every screen runs on the real IPC, and the
// Playwright stub (e2e/support) and this one (tests/support) live outside src/.
describe("no dev mock", () => {
  it("no_source_file_has_a_mock_path", () => {
    const files = Object.keys(SOURCES);
    expect(files.length).toBeGreaterThan(20);
    expect(files.filter((f) => /\/mock[^/]*\.ts$/.test(f))).toEqual([]);
    const offenders = files.filter((f) => {
      const src = SOURCES[f];
      return src.includes("?mock") || /get\("mock"\)/.test(src) || src.includes("@tauri-apps/api/mocks") || src.includes(STUB_MARKER) || src.includes("e2e/support");
    });
    expect(offenders).toEqual([]);
  });

  it("main_mounts_the_shell_directly", () => {
    const main = SOURCES["../src/main.ts"];
    expect(main).toContain('await import("./components/nsb-shell");');
    expect(main).not.toMatch(/mock/i);
  });

  it("the_build_guards_against_the_stub", () => {
    expect(pkg.scripts.build).toContain("node scripts/assert-no-mock.mjs");
    expect(assertNoMock).toContain(STUB_MARKER);
  });

  it("the_client_goes_through_the_tauri_bridge", async () => {
    const boot = bootstrapFixture();
    stubIpc({ app_bootstrap: () => boot });
    await expect(appBootstrap()).resolves.toEqual(boot);
    expect(ipcCalls).toEqual(["app_bootstrap"]);
  });
});
