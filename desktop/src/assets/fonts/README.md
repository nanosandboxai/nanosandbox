# Bundled fonts

The desktop app ships its fonts locally (no Google Fonts or other network
fetch at runtime). The faces match the weights the design sketch loads
(`desktop/design/sketches/index.html`): Inter 400/500/600 for the chrome and
JetBrains Mono 400/500 for terminals and monospace text. Heavier weights
(`<b>`, xterm bold) resolve to the nearest bundled face, as in the sketch.

Both families are licensed under the SIL Open Font License 1.1; the licence
texts are committed next to the files.

| Files | Family | Version | Source | Licence |
|-------|--------|---------|--------|---------|
| `Inter-Regular.woff2`, `Inter-Medium.woff2`, `Inter-SemiBold.woff2` (from `web/` in the archive) | Inter | 4.1 | <https://github.com/rsms/inter/releases/download/v4.1/Inter-4.1.zip> | `Inter-LICENSE.txt` (archive `LICENSE.txt`, OFL-1.1) |
| `JetBrainsMono-Regular.woff2`, `JetBrainsMono-Medium.woff2` (from `fonts/webfonts/` in the archive) | JetBrains Mono | 2.304 | <https://github.com/JetBrains/JetBrainsMono/releases/download/v2.304/JetBrainsMono-2.304.zip> | `JetBrainsMono-OFL.txt` (archive `OFL.txt`, OFL-1.1) |

Neither release publishes a checksum, so the SHA-256 of each archive as
downloaded (2026-12-07) is recorded here for re-verification:

```text
9883fdd4a49d4fb66bd8177ba6625ef9a64aa45899767dde3d36aa425756b11e  Inter-4.1.zip
6f6376c6ed2960ea8a963cd7387ec9d76e3f629125bc33d1fdcd7eb7012f7bbf  JetBrainsMono-2.304.zip
```

And of the committed files:

```text
e06f6b1bc553aaea4e4668023ed0ab0a147129c3107f511bc7d03d361b0ae085  Inter-Regular.woff2
0ff3e94614e1493eb556314fd247ae6c4a85a7783b4cc86be539940cf83f2a48  Inter-Medium.woff2
5cb7103e4e605989afebc03d989c79201e54b21b5183db33981f70db9178a301  Inter-SemiBold.woff2
a9cb1cd82332b23a47e3a1239d25d13c86d16c4220695e34b243effa999f45f2  JetBrainsMono-Regular.woff2
086c48dfbea9ddaff1320f7e09399b8e2924e88ce67453721255db3bdbb5a353  JetBrainsMono-Medium.woff2
```

The `@font-face` rules live in `desktop/src/styles/fonts.css`. Inter's rules
carry the `unicode-range` of the subsets Google Fonts serves, so symbols the
sketch renders with the system fallback font (◇ ⊖ ⌕ ▾ …) fall back the same
way here; JetBrains Mono keeps full coverage for terminal output.
