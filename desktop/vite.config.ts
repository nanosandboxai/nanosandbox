import { defineConfig } from "vitest/config";

// Tauri expects a fixed dev port (tauri.conf.json `devUrl`) and serves the
// built assets from `dist/` (`frontendDist`).
export default defineConfig({
  clearScreen: false,
  // @nanosandbox/ui (`file:../ui`) is consumed as TypeScript source from a
  // symlink: resolve Lit from this app so there is only ever one Lit.
  resolve: {
    dedupe: ["lit", "lit-html", "lit-element", "@lit/reactive-element"]
  },
  server: {
    port: 1420,
    strictPort: true,
    watch: { ignored: ["**/src-tauri/**"] }
  },
  build: {
    target: "es2022",
    outDir: "dist",
    emptyOutDir: true
  },
  test: {
    environment: "happy-dom",
    include: ["tests/**/*.test.ts"]
  }
});
