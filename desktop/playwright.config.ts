import { defineConfig } from "@playwright/test";

// Browser tests of the WebView UI against `vite`, with the test-only IPC stub
// (e2e/support/ipc-stub.ts, bundled by global-setup.ts and injected by
// `openScreen`): no Tauri, no runtime, and no stub in the app itself.
// Its own port: `tauri dev` serves the app on 1420 (vite.config.ts), and a
// run must never attach to that dev server. Reuse is only ever of an e2e
// server on this port.
const PORT = 1431;

export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/support/global-setup.ts",
  fullyParallel: true,
  reporter: [["list"]],
  outputDir: "node_modules/.cache/playwright-results",
  use: {
    baseURL: `http://localhost:${PORT}`,
    viewport: { width: 1180, height: 720 }
  },
  projects: [
    // The default: every spec, parity captures included.
    { name: "chromium", use: { browserName: "chromium" } },
    // The macOS app runs in WKWebView: the field behaviour (filtering, undo,
    // drop, validation kinds), overlay focus, toasts over dialogs and the
    // combobox popover also run in WebKit. `npx playwright test --project=webkit`.
    {
      name: "webkit",
      use: { browserName: "webkit" },
      testMatch: ["kit-undo.spec.ts", "kit-form.spec.ts", "overlay-focus.spec.ts", "confirms.spec.ts", "notify.spec.ts", "new-agent.spec.ts", "secrets.spec.ts", "env.spec.ts", "skills.spec.ts", "sandbox-skills.spec.ts", "mcp.spec.ts", "sandbox-mcp.spec.ts", "pane-centre.spec.ts", "sheet-align.spec.ts", "conversations.spec.ts", "sandbox-drawer.spec.ts", "sandbox-sessions.spec.ts", "panel-sections.spec.ts", "sandbox-states.spec.ts", "editor.spec.ts", "branch-changes.spec.ts"]
    }
  ],
  webServer: {
    command: `npx vite --port ${PORT} --strictPort`,
    url: `http://localhost:${PORT}`,
    reuseExistingServer: true,
    timeout: 60_000
  }
});
