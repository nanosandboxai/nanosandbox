import { defineConfig } from "@playwright/test";

// Browser tests of the WebView UI against `vite` with the dev-only mock IPC
// (`?mock=<screen>`, src/ipc/mock.ts): no Tauri, no runtime.
export default defineConfig({
  testDir: "e2e",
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
