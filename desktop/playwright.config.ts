import { defineConfig } from "@playwright/test";

// Browser tests of the WebView UI against `vite`, with the test-only IPC stub
// (e2e/support/ipc-stub.ts, bundled by global-setup.ts and injected by
// `openScreen`): no Tauri, no runtime, and no stub in the app itself.
export default defineConfig({
  testDir: "e2e",
  globalSetup: "./e2e/support/global-setup.ts",
  fullyParallel: true,
  reporter: [["list"]],
  outputDir: "node_modules/.cache/playwright-results",
  use: {
    baseURL: "http://localhost:1420",
    viewport: { width: 1180, height: 720 }
  },
  webServer: {
    command: "npx vite --port 1420 --strictPort",
    url: "http://localhost:1420",
    reuseExistingServer: true,
    timeout: 60_000
  }
});
