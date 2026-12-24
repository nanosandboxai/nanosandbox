// Bundle the test-only IPC stub (inject.ts) into one classic script for
// `page.addInitScript` (app.ts). It is built here, outside the app's Vite
// config, so the production bundle never contains it.
import { dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "vite";
import { STUB_BUNDLE } from "./config";

export default async function globalSetup(): Promise<void> {
  await build({
    configFile: false,
    logLevel: "warn",
    build: {
      target: "es2022",
      outDir: dirname(STUB_BUNDLE),
      emptyOutDir: true,
      minify: false,
      lib: {
        entry: fileURLToPath(new URL("./inject.ts", import.meta.url)),
        formats: ["iife"],
        name: "nsbIpcStub",
        fileName: () => "ipc-stub.js"
      }
    }
  });
}
