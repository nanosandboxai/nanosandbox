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
  webServer: {
    command: `npx vite --port ${PORT} --strictPort`,
    url: `http://localhost:${PORT}`,
    reuseExistingServer: true,
    timeout: 60_000
  }
});
