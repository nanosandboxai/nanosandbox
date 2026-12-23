// The editor drawer's way to CodeMirror: the editor itself (`./core`) and
// each language are separate chunks, fetched by `import()` the first time a
// file needs them, so the app's start-up never loads them. The view
// (`nsb-editor-view`) only sees the small handle below; its tests mock this
// module.
import type { Extension } from "@codemirror/state";

/** What one file shows: its text, what it is compared with, and whether it may be edited. */
export interface FileSetup {
  text: string;
  /** The base's text (Changes mode is offered only with one). */
  base: string | null;
  /** Show the diff against `base` now (Changes), else the whole file. */
  changes: boolean;
  readOnly: boolean;
}

export interface EditorSetup extends FileSetup {
  /** File-type key from the core (`OpenedFile.language`): "ts", "rs", "md", … */
  language: string;
  /** The text changed (typing, undo, paste). */
  onChange: () => void;
}

/** A running editor. */
export interface EditorHandle {
  /** The text as it would be saved (its own line breaks kept). */
  text(): string;
  /** Show another version of the same file (a reload), keeping the scroll. */
  reset(next: FileSetup): void;
  /** Changes (the diff) or the whole file. */
  setChanges(on: boolean): void;
  /** Read-only now (the sandbox is being removed), or editable again; the text stays. */
  setReadOnly(on: boolean): void;
  /** The diff's blocks and lines added / removed; zeros when not in Changes mode. */
  stats(): { chunks: number; added: number; removed: number };
  /** Move to the next (`1`) or previous (`-1`) block of the diff, in Changes mode. */
  go(step: 1 | -1): void;
  /** The search panel is open (Esc is its own then). */
  searchOpen(): boolean;
  focus(): void;
  destroy(): void;
}

type Core = typeof import("./core");
let core: Promise<Core> | null = null;

/** The editor, in its own chunk; fetched once. */
function loadCore(): Promise<Core> {
  core ??= import("./core").catch((err: unknown) => {
    core = null;
    throw err;
  });
  return core;
}

/** Each file-type key and the language it loads (its own chunk). */
const LANGUAGES: Record<string, () => Promise<Extension>> = {
  js: () => import("@codemirror/lang-javascript").then((m) => m.javascript()),
  mjs: () => import("@codemirror/lang-javascript").then((m) => m.javascript()),
  cjs: () => import("@codemirror/lang-javascript").then((m) => m.javascript()),
  jsx: () => import("@codemirror/lang-javascript").then((m) => m.javascript({ jsx: true })),
  ts: () => import("@codemirror/lang-javascript").then((m) => m.javascript({ typescript: true })),
  mts: () => import("@codemirror/lang-javascript").then((m) => m.javascript({ typescript: true })),
  cts: () => import("@codemirror/lang-javascript").then((m) => m.javascript({ typescript: true })),
  tsx: () => import("@codemirror/lang-javascript").then((m) => m.javascript({ typescript: true, jsx: true })),
  rs: () => import("@codemirror/lang-rust").then((m) => m.rust()),
  py: () => import("@codemirror/lang-python").then((m) => m.python()),
  md: () => import("@codemirror/lang-markdown").then((m) => m.markdown()),
  markdown: () => import("@codemirror/lang-markdown").then((m) => m.markdown()),
  json: () => import("@codemirror/lang-json").then((m) => m.json()),
  jsonc: () => import("@codemirror/lang-json").then((m) => m.json()),
  css: () => import("@codemirror/lang-css").then((m) => m.css()),
  scss: () => import("@codemirror/lang-css").then((m) => m.css()),
  html: () => import("@codemirror/lang-html").then((m) => m.html()),
  htm: () => import("@codemirror/lang-html").then((m) => m.html()),
  yaml: () => import("@codemirror/lang-yaml").then((m) => m.yaml()),
  yml: () => import("@codemirror/lang-yaml").then((m) => m.yaml()),
  go: () => import("@codemirror/lang-go").then((m) => m.go()),
  java: () => import("@codemirror/lang-java").then((m) => m.java()),
  c: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  h: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  cc: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  cpp: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  cxx: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  hpp: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  hh: () => import("@codemirror/lang-cpp").then((m) => m.cpp()),
  sql: () => import("@codemirror/lang-sql").then((m) => m.sql())
};

/** The language for a file-type key, or null (unknown, or its chunk could not be fetched: plain text then). */
export async function languageFor(key: string): Promise<Extension | null> {
  const load = Object.hasOwn(LANGUAGES, key) ? LANGUAGES[key] : undefined;
  if (!load) return null;
  try {
    return await load();
  } catch (err) {
    console.warn(`nanosb: the editor shows ${key} files without colours: ${String(err)}`);
    return null;
  }
}

/** An editor in `parent` (inside a shadow root or the document) for one file. */
export async function createEditor(parent: HTMLElement, setup: EditorSetup): Promise<EditorHandle> {
  const [c, language] = await Promise.all([loadCore(), languageFor(setup.language)]);
  return c.create(parent, setup, language);
}
