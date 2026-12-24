/**
 * Static checks for two UI rules (docs/desktop-ui.md, "Icons" and "No … on
 * actions"), shared by `ui/tests/ui-rules.test.ts` (the kit) and
 * `desktop/tests/ui-rules.test.ts` (the app). They read component sources as
 * text, never the DOM.
 *
 * 1. Glyph icons. After comments are blanked and css`` templates skipped,
 *    any character from the symbol blocks below (arrows, math operators,
 *    technical, geometric shapes, dingbats, …, plus × and ＋) fails, unless it
 *    is in {@link GLYPH_ALLOW} (genuine text: branch marker, keyboard
 *    glyphs, middle dot, arrow in prose, dash). Icons are SVG.
 * 2. "…" on actions. The text of every `<button>`, `<nsb-button>` and
 *    `role="menuitem…"` element (its template text and the string literals
 *    in its `${}` parts, split at tags, quotes and `${ }`), every
 *    `label:` / `title:` / `text:` field, every `label=` attribute and each
 *    action's literal `aria-label=` / `title=` must not end in "…". In-
 *    progress text ("Applying…", "Creating…": last word ends in "ing") is
 *    allowed, as are placeholders (attributes are not scanned; a search
 *    trigger's `<span class="ph">` text is skipped).
 *
 * Each violation names `file:line`.
 */

/** Symbol blocks that are icons when typed as text. */
const GLYPH = /[\u00d7\u2190-\u21ff\u2200-\u22ff\u2300-\u23ff\u2460-\u27bf\u27f0-\u27ff\u2900-\u29ff\u2b00-\u2bff\uff0b]/gu;

/**
 * Genuine text: `⎇` branch, `⌘ ⇧ ⌃ ⌥ ↵ ⏎ ⌫ ↑ ↓ ← →` keys and prose arrows,
 * `− ≤ ≥` in prose, `↪` the symlink marker after a file name (like `ls -F`'s `@`).
 */
export const GLYPH_ALLOW = new Set(["⎇", "⌘", "⇧", "⌃", "⌥", "↵", "⏎", "⌫", "↑", "↓", "←", "→", "−", "≤", "≥", "↪"]);

export interface Violation {
  file: string;
  line: number;
  text: string;
}

/** Blanks `//` and `/* *\/` comments (newlines kept, so offsets and lines survive). */
export function stripComments(src: string): string {
  const out = src.split("");
  const blank = (from: number, to: number) => {
    for (let k = from; k < to; k++) if (out[k] !== "\n") out[k] = " ";
  };
  // A stack of modes: "c" code (with its brace depth) or "t" template text.
  const stack: { mode: "c" | "t"; depth: number }[] = [{ mode: "c", depth: 0 }];
  let i = 0;
  while (i < src.length) {
    const top = stack[stack.length - 1];
    const ch = src[i];
    if (top.mode === "t") {
      if (ch === "\\") i += 2;
      else if (ch === "`") {
        stack.pop();
        i++;
      } else if (ch === "$" && src[i + 1] === "{") {
        stack.push({ mode: "c", depth: 0 });
        i += 2;
      } else i++;
      continue;
    }
    if (ch === "/" && src[i + 1] === "/") {
      const end = src.indexOf("\n", i);
      const stop = end < 0 ? src.length : end;
      blank(i, stop);
      i = stop;
    } else if (ch === "/" && src[i + 1] === "*") {
      const end = src.indexOf("*/", i + 2);
      const stop = end < 0 ? src.length : end + 2;
      blank(i, stop);
      i = stop;
    } else if (ch === '"' || ch === "'") {
      i = skipString(src, i);
    } else if (ch === "`") {
      stack.push({ mode: "t", depth: 0 });
      i++;
    } else if (ch === "{") {
      top.depth++;
      i++;
    } else if (ch === "}") {
      if (top.depth === 0 && stack.length > 1) stack.pop();
      else top.depth--;
      i++;
    } else i++;
  }
  return out.join("");
}

/** Index just past the quoted string starting at `i`. */
function skipString(src: string, i: number): number {
  const q = src[i];
  let k = i + 1;
  while (k < src.length && src[k] !== q && src[k] !== "\n") k += src[k] === "\\" ? 2 : 1;
  return k + 1;
}

/** Ranges (start, end) of css`` templates, whose content is not scanned for glyphs. */
function cssRanges(src: string): [number, number][] {
  const ranges: [number, number][] = [];
  const re = /\bcss`/g;
  for (let m = re.exec(src); m; m = re.exec(src)) {
    const start = m.index + m[0].length;
    let k = start;
    while (k < src.length && src[k] !== "`") k += src[k] === "\\" ? 2 : 1;
    ranges.push([start, k]);
    re.lastIndex = k + 1;
  }
  return ranges;
}

function lineAt(src: string, index: number): number {
  let n = 1;
  for (let k = 0; k < index; k++) if (src[k] === "\n") n++;
  return n;
}

/** Glyph characters used as icons (rule 1). */
export function glyphViolations(file: string, raw: string): Violation[] {
  const src = stripComments(raw);
  const skip = cssRanges(src);
  const found: Violation[] = [];
  for (const m of src.matchAll(GLYPH)) {
    const at = m.index ?? 0;
    if (GLYPH_ALLOW.has(m[0]) || skip.some(([a, b]) => at >= a && at < b)) continue;
    found.push({ file, line: lineAt(src, at), text: m[0] });
  }
  return found;
}

/** Index just past the `>` that closes the tag opened at `i` (skips `${…}` and quotes). */
function openTagEnd(src: string, i: number): number {
  let k = i;
  while (k < src.length) {
    const ch = src[k];
    if (ch === "$" && src[k + 1] === "{") {
      let depth = 1;
      k += 2;
      while (k < src.length && depth > 0) {
        if (src[k] === "{") depth++;
        else if (src[k] === "}") depth--;
        k++;
      }
    } else if (ch === '"' || ch === "'") k = skipString(src, k);
    else if (ch === ">") return k + 1;
    else k++;
  }
  return k;
}

/** "…" at the end of an action's text, unless it reports work in progress. */
function endsInEllipsis(text: string): boolean {
  const t = text.trim();
  return t.endsWith("…") && !/ing…$/.test(t);
}

/** Action labels that end in "…" (rule 2). */
export function ellipsisViolations(file: string, raw: string): Violation[] {
  const src = stripComments(raw);
  const found: Violation[] = [];
  const add = (at: number, text: string) => found.push({ file, line: lineAt(src, at), text: text.trim() });
  // Buttons and menu items: their content up to the closing tag.
  const open = /<(button|nsb-button|[a-z][\w-]*)\b/g;
  for (let m = open.exec(src); m; m = open.exec(src)) {
    const end = openTagEnd(src, m.index + m[0].length);
    const tag = m[1];
    const isAction = tag === "button" || tag === "nsb-button" || /role="menuitem/.test(src.slice(m.index, end));
    if (!isAction) continue;
    // The action's tooltip: a literal `title="…"` (its `aria-label=` is a `label=` below).
    for (const a of src.slice(m.index, end).matchAll(/\stitle=(["'])([^"']*)\1/g)) {
      if (endsInEllipsis(a[2])) add(m.index + (a.index ?? 0), a[2]);
    }
    // The closing tag may wrap before its `>` (Prettier's `</button\n>`).
    const closing = new RegExp(`</${tag}\\s*>`, "g");
    closing.lastIndex = end;
    const close = closing.exec(src)?.index ?? -1;
    if (close < 0) continue;
    // A search trigger's placeholder (`<span class="ph">…</span>`) is not its label.
    const content = src.slice(end, close).replace(/<(\w+)[^>]*class="ph"[^>]*>[^<]*<\/\1>/g, "");
    for (const part of content.split(/\$\{|\}|<[^>]*>|["'`]/)) {
      if (endsInEllipsis(part)) add(end + content.indexOf(part), part);
    }
  }
  // Menu / split / palette items and kit labels: `label:` / `title:` / `text:`
  // fields and `label="…"` attributes (aria-label included).
  for (const m of src.matchAll(/\b(?:label(?::\s*|=)|title:\s*|text:\s*)(["'`])([^"'`]*)\1/g)) {
    if (endsInEllipsis(m[2])) add(m.index ?? 0, m[2]);
  }
  return found;
}

/** Both rules over `{ path: source }`, as "file:line text" strings (empty = clean). */
export function uiRuleViolations(sources: Record<string, string>): string[] {
  return Object.entries(sources).flatMap(([file, src]) =>
    [...glyphViolations(file, src), ...ellipsisViolations(file, src)].map((v) => `${v.file}:${v.line} ${v.text}`)
  );
}
