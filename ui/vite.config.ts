import { defineConfig } from "vitest/config";

// `vite` serves the gallery (gallery.html). `vite build` is a library build of
// the whole kit (Lit external) used only by the size gate (scripts/size.mjs):
// consumers import the TypeScript sources directly.
export default defineConfig({
  clearScreen: false,
  build: {
    target: "es2022",
    outDir: "dist",
    emptyOutDir: true,
    lib: {
      entry: "src/index.ts",
      formats: ["es"],
      fileName: "nanosandbox-ui"
    },
    rollupOptions: {
      external: [/^lit($|\/)/, /^@lit\//]
    }
  },
  test: {
    environment: "happy-dom",
    // Let `?raw` CSS imports (tokens test) see the real file.
    css: true,
    include: ["tests/**/*.test.ts"]
  }
});
