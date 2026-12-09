import { defineConfig } from "vitest/config";

// `vite` serves the gallery (gallery.html). `vite build` is a library build of
// the whole kit (Lit external) plus tokens.css, minified as an app's
// production build would ship them, used only by the size gate
// (scripts/size.mjs): consumers import the TypeScript sources directly.
export default defineConfig({
  clearScreen: false,
  build: {
    target: "es2022",
    // Full minification (lib mode keeps whitespace otherwise); tokens.css is
    // its own CSS entry.
    minify: true,
    cssCodeSplit: true,
    outDir: "dist",
    emptyOutDir: true,
    lib: {
      entry: { "nanosandbox-ui": "src/index.ts", tokens: "src/tokens.css" },
      formats: ["es"]
    },
    rollupOptions: {
      external: [/^lit($|\/)/, /^@lit\//],
      output: { minify: true }
    }
  },
  test: {
    environment: "happy-dom",
    // Let `?raw` CSS imports (tokens test) see the real file.
    css: true,
    include: ["tests/**/*.test.ts"]
  }
});
