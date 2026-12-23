// The editor itself (CodeMirror 6, trimmed): line numbers, undo / redo,
// search and replace, bracket matching, the language's colours, and the
// unified diff against the base in Changes mode, each block with Undo. Loaded only through
// `load.ts` (`import()`), never statically: it is its own chunk.
import { Compartment, EditorState, type Extension, type Text } from "@codemirror/state";
import { EditorView, drawSelection, highlightActiveLine, highlightActiveLineGutter, highlightSpecialChars, keymap, lineNumbers } from "@codemirror/view";
import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
import { highlightSelectionMatches, search, searchKeymap, searchPanelOpen } from "@codemirror/search";
import { bracketMatching, indentOnInput } from "@codemirror/language";
import { getChunks, getOriginalDoc, goToNextChunk, goToPreviousChunk, unifiedMergeView } from "@codemirror/merge";
import { html, render } from "lit";
import { editorTheme } from "./theme";
import { kitIcon } from "../components/icons";
import { THEME_EVENT } from "../theme";
import { onSettings } from "../settings";
import type { EditorHandle, EditorSetup, FileSetup } from "./load";

/** Lines of `doc` from `from` to `to` (a chunk's range, its last line break included). */
function lines(doc: Text, from: number, to: number): number {
  if (to <= from) return 0;
  return doc.lineAt(Math.max(from, to - 1)).number - doc.lineAt(from).number + 1;
}

/**
 * The merge view's control on a block of the diff: only its reject, as
 * Undo with its arrow (sketch 3t `.undo`), which puts the block back as it was in the
 * base. It edits the text only; Save writes it.
 */
export function undoControl(type: "reject" | "accept", action: (e: MouseEvent) => void): HTMLElement {
  if (type === "accept") {
    const none = document.createElement("span");
    none.hidden = true;
    return none;
  }
  const b = document.createElement("button");
  b.type = "button";
  b.name = "reject";
  b.className = "cm-undo";
  render(html`${kitIcon("undo")}<span>Undo</span>`, b);
  b.title = "Put this block back as it was";
  b.setAttribute("aria-label", "Undo this change");
  b.onmousedown = action;
  // A key (Enter, Space) clicks with no mouse down before it.
  b.onclick = (e) => {
    if (e.detail === 0) action(e);
  };
  return b;
}

export function create(parent: HTMLElement, setup: EditorSetup, language: Extension | null): EditorHandle {
  const look = new Compartment();
  const diff = new Compartment();
  const lock = new Compartment();
  let file: FileSetup = setup;
  const diffOf = (f: FileSetup): Extension =>
    f.changes && f.base !== null
      ? unifiedMergeView({ original: f.base, mergeControls: f.readOnly ? false : undoControl, highlightChanges: false, gutter: true, syntaxHighlightDeletions: true, collapseUnchanged: { margin: 3, minSize: 4 } })
      : [];
  const stateOf = (f: FileSetup) =>
    EditorState.create({
      doc: f.text,
      extensions: [
        // A file's own line breaks are kept: CRLF stays CRLF.
        EditorState.lineSeparator.of(f.text.includes("\r\n") ? "\r\n" : "\n"),
        lock.of(EditorState.readOnly.of(f.readOnly)),
        lineNumbers(),
        highlightActiveLineGutter(),
        highlightSpecialChars(),
        history(),
        drawSelection(),
        indentOnInput(),
        bracketMatching(),
        highlightActiveLine(),
        highlightSelectionMatches(),
        search({ top: true }),
        keymap.of([...defaultKeymap, ...historyKeymap, ...searchKeymap, indentWithTab]),
        language ?? [],
        look.of(editorTheme()),
        diff.of(diffOf(f)),
        EditorView.contentAttributes.of({ "aria-label": "File text" }),
        EditorView.updateListener.of((u) => {
          if (u.docChanged) setup.onChange();
        })
      ]
    });
  const view = new EditorView({ parent, state: stateOf(file), root: parent.getRootNode() as Document | ShadowRoot });
  // The app's theme and the terminal's font size, live.
  const restyle = () => view.dispatch({ effects: look.reconfigure(editorTheme()) });
  window.addEventListener(THEME_EVENT, restyle);
  const unsettle = onSettings(restyle);
  return {
    text: () => view.state.sliceDoc(),
    reset(next) {
      file = next;
      const top = view.scrollDOM.scrollTop;
      view.setState(stateOf(next));
      view.requestMeasure({ read: () => null, write: () => (view.scrollDOM.scrollTop = top) });
    },
    setChanges(on) {
      // The diff is against the base and the text as it is now.
      file = { ...file, text: view.state.sliceDoc(), changes: on };
      view.dispatch({ effects: diff.reconfigure(diffOf(file)) });
    },
    setReadOnly(on) {
      // The diff's Undo controls go with it.
      file = { ...file, text: view.state.sliceDoc(), readOnly: on };
      view.dispatch({ effects: [lock.reconfigure(EditorState.readOnly.of(on)), diff.reconfigure(diffOf(file))] });
    },
    stats() {
      const c = getChunks(view.state);
      if (!c) return { chunks: 0, added: 0, removed: 0 };
      const original = getOriginalDoc(view.state);
      let added = 0;
      let removed = 0;
      for (const ch of c.chunks) {
        added += lines(view.state.doc, ch.fromB, ch.toB);
        removed += lines(original, ch.fromA, ch.toA);
      }
      return { chunks: c.chunks.length, added, removed };
    },
    go(step) {
      (step === 1 ? goToNextChunk : goToPreviousChunk)(view);
      view.focus();
    },
    searchOpen: () => searchPanelOpen(view.state),
    focus: () => view.focus(),
    destroy() {
      window.removeEventListener(THEME_EVENT, restyle);
      unsettle();
      view.destroy();
    }
  };
}
