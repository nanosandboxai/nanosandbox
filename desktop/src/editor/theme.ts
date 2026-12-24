// The editor drawer's look (sketch 3s / 3t): a CodeMirror theme and highlight
// style written only from the app's tokens (desktop/src/styles/tokens.css),
// so dark and light follow `data-theme` through the CSS variables. The
// `dark` flag (CodeMirror's own `&dark` / `&light` rules) and the font size
// (the terminal's, Settings → Terminal) are read when it is built: the view
// rebuilds it on the app's theme event and on a settings change.
import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
import { EditorView } from "@codemirror/view";
import type { Extension } from "@codemirror/state";
import { tags as t } from "@lezer/highlight";
import { settings } from "../settings";
import { isLight, isTheme } from "../theme";

/** Whether the app draws dark now. */
export function darkNow(): boolean {
  const theme = document.documentElement.dataset.theme ?? "dark";
  return !isLight(isTheme(theme) ? theme : "dark");
}

const tint = (token: string, pct: number) => `color-mix(in srgb, var(${token}) ${pct}%, transparent)`;

/** The editor's colours and font from the app's tokens. */
export function editorTheme(): Extension {
  const dark = darkNow();
  const size = `${settings().terminal.font_size}px`;
  const theme = EditorView.theme(
    {
      "&": { height: "100%", backgroundColor: "var(--bg-term)", color: "var(--term-fg)", fontSize: size },
      "&.cm-focused": { outline: "none" },
      ".cm-scroller": { fontFamily: "var(--mono)", lineHeight: "1.6" },
      ".cm-content": { caretColor: "var(--accent)", padding: "6px 0" },
      ".cm-cursor, .cm-dropCursor": { borderLeftColor: "var(--accent)", borderLeftWidth: "2px" },
      "&.cm-focused > .cm-scroller > .cm-selectionLayer .cm-selectionBackground, .cm-selectionBackground, .cm-content ::selection": {
        backgroundColor: "rgba(var(--accent-rgb), .25)"
      },
      ".cm-activeLine": { backgroundColor: "rgba(var(--accent-rgb), .06)" },
      ".cm-gutters": { backgroundColor: "var(--bg-surface)", color: "var(--text-muted)", border: "none", borderRight: "1px solid var(--border-subtle)" },
      ".cm-activeLineGutter": { backgroundColor: "rgba(var(--accent-rgb), .06)", color: "var(--text)" },
      ".cm-lineNumbers .cm-gutterElement": { padding: "0 12px 0 8px", minWidth: "36px" },
      ".cm-searchMatch": { backgroundColor: "rgba(var(--accent-rgb), .35)", outline: "none" },
      ".cm-searchMatch.cm-searchMatch-selected": { backgroundColor: "rgba(var(--accent-rgb), .55)" },
      ".cm-selectionMatch": { backgroundColor: "rgba(var(--accent-rgb), .15)" },
      "&.cm-focused .cm-matchingBracket": { backgroundColor: "rgba(var(--accent-rgb), .2)", outline: "none" },
      ".cm-panels": { backgroundColor: "var(--bg-surface)", color: "var(--text)" },
      ".cm-panels.cm-panels-top": { borderBottom: "1px solid var(--border-subtle)" },
      ".cm-panels.cm-panels-bottom": { borderTop: "1px solid var(--border-subtle)" },
      ".cm-panel.cm-search": { fontFamily: "var(--sans)", fontSize: "12px", padding: "6px 10px" },
      ".cm-panel.cm-search input, .cm-panel.cm-search button": {
        font: "inherit",
        color: "var(--text)",
        backgroundColor: "var(--bg-elevated)",
        border: "1px solid var(--border)",
        borderRadius: "var(--radius-xs)",
        backgroundImage: "none"
      },
      ".cm-panel.cm-search input:focus": { outline: "none", borderColor: "var(--accent)" },
      ".cm-panel.cm-search label": { color: "var(--text-muted)" },
      ".cm-panel.cm-search [name=close]": { color: "var(--text-muted)", backgroundColor: "transparent", border: "none" },
      ".cm-tooltip": { backgroundColor: "var(--bg-elevated)", color: "var(--text)", border: "1px solid var(--border)" },
      // The diff (unified merge view): added lines `--ok`, removed `--err`.
      "&.cm-merge-b .cm-changedLine, .cm-inlineChangedLine": { backgroundColor: tint("--ok", 14) },
      "&.cm-merge-b .cm-changedText": { background: tint("--ok", 30) },
      ".cm-deletedChunk": { backgroundColor: tint("--err", 14), color: "var(--text-subtle)" },
      ".cm-deletedChunk .cm-deletedText, &.cm-merge-b .cm-deletedText": { background: tint("--err", 30) },
      ".cm-changedLineGutter, .cm-changedLineGutter.cm-changedLineGutter": { background: "var(--ok)" },
      ".cm-deletedLineGutter": { background: "var(--err)" },
      // A block's Undo (sketch 3t `.undo`): the app's small button.
      ".cm-deletedChunk .cm-chunkButtons": { insetInlineEnd: "14px", zIndex: "1" },
      ".cm-deletedChunk button.cm-undo, .cm-deletedChunk button.cm-undo[name=reject]": {
        font: "500 11px var(--sans)",
        color: "var(--text)",
        background: "var(--bg-elevated)",
        border: "1px solid var(--border)",
        borderRadius: "var(--radius-sm)",
        padding: "1px 8px",
        margin: "0",
        cursor: "default",
        display: "inline-flex",
        alignItems: "center",
        gap: "4px"
      },
      ".cm-deletedChunk button.cm-undo svg": { width: "11px", height: "11px" },
      ".cm-deletedChunk button.cm-undo:hover": { borderColor: "var(--accent)", color: "var(--accent)" },
      ".cm-deletedChunk button.cm-undo:focus-visible": { outline: "2px solid var(--accent)", outlineOffset: "1px" },
      ".cm-collapsedLines": { color: "var(--text-muted)", background: "var(--bg-surface)", fontFamily: "var(--sans)", fontSize: "12px" }
    },
    { dark }
  );
  return [theme, syntaxHighlighting(highlight)];
}

/** The language's colours: keywords `--accent-2`, strings `--ok`, numbers `--warn`, comments `--text-muted`, functions `--accent`. */
const highlight = HighlightStyle.define([
  { tag: [t.keyword, t.controlKeyword, t.moduleKeyword, t.operatorKeyword, t.definitionKeyword, t.modifier, t.self, t.null, t.bool], color: "var(--accent-2)" },
  { tag: [t.string, t.special(t.string), t.regexp, t.character, t.inserted], color: "var(--ok)" },
  { tag: [t.number, t.integer, t.float, t.atom, t.unit], color: "var(--warn)" },
  { tag: [t.comment, t.lineComment, t.blockComment, t.docComment, t.meta, t.processingInstruction], color: "var(--text-muted)", fontStyle: "italic" },
  { tag: [t.function(t.variableName), t.function(t.propertyName), t.macroName, t.labelName], color: "var(--accent)" },
  { tag: [t.typeName, t.className, t.namespace, t.tagName], color: "var(--accent-2)" },
  { tag: [t.deleted, t.invalid], color: "var(--err)" },
  { tag: t.heading, color: "var(--accent)", fontWeight: "600" },
  { tag: [t.link, t.url], color: "var(--accent-2)", textDecoration: "underline" },
  { tag: t.emphasis, fontStyle: "italic" },
  { tag: t.strong, fontWeight: "600" },
  { tag: t.strikethrough, textDecoration: "line-through" }
]);
