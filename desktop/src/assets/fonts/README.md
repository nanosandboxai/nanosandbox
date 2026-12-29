# Bundled fonts

The desktop app ships its fonts locally (no Google Fonts or other network
fetch at runtime): Space Grotesk for the UI, one variable file per script, and
JetBrains Mono 400/500 for terminals and monospace text. Heavier mono weights
(xterm bold) resolve to the nearest bundled face.

Both families are licensed under the SIL Open Font License 1.1; the licence
texts are committed next to the files.

| Files | Family | Version | Source | Licence |
|-------|--------|---------|--------|---------|
| `SpaceGrotesk-{latin,latin-ext,vietnamese}.woff2` (`files/space-grotesk-*-wght-normal.woff2` in the package) | Space Grotesk (variable, 300 to 700) | `@fontsource-variable/space-grotesk` 5.3.1 | <https://registry.npmjs.org/@fontsource-variable/space-grotesk/-/space-grotesk-5.3.1.tgz> | `SpaceGrotesk-OFL.txt` (package `LICENSE`, OFL-1.1) |
| `JetBrainsMono-Regular.woff2`, `JetBrainsMono-Medium.woff2` (from `fonts/webfonts/` in the archive) | JetBrains Mono | 2.304 | <https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip> | `JetBrainsMono-OFL.txt` (archive `OFL.txt`, OFL-1.1) |

The JetBrains Mono release publishes no checksum, so the SHA-256 of the
archive as downloaded (2026-12-07) is recorded here for re-verification:

```text
6f6376c6ed2960ea8a963cd7387ec9d76e3f629125bc33d1fdcd7eb7012f7bbf  JetBrainsMono-2.304.zip
```

And of the committed files:

```text
0640890476fc1198ab4de571fb658de443c4d85b66466ec09534a8737ab1ce9d  SpaceGrotesk-latin.woff2
952dddb45d2f96f71cbf3b7f510b24379afc3c89ea02fcf89d377b45d62c0166  SpaceGrotesk-latin-ext.woff2
8895e3d49825128bfa5238e4c96e9b432d7a3dadbe5c17c6081267398305dc71  SpaceGrotesk-vietnamese.woff2
a9cb1cd82332b23a47e3a1239d25d13c86d16c4220695e34b243effa999f45f2  JetBrainsMono-Regular.woff2
086c48dfbea9ddaff1320f7e09399b8e2924e88ce67453721255db3bdbb5a353  JetBrainsMono-Medium.woff2
```

The `@font-face` rules live in `desktop/src/styles/fonts.css`. Space Grotesk's
rules carry the `unicode-range` of each file, so letters it lacks (Cyrillic,
Greek) fall back to the system font; JetBrains Mono keeps full coverage for
terminal output.
