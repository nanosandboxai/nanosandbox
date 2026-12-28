// When the editor drawer offers Preview (sketch 3v), and the way to the
// Markdown renderer (`./markdown`, its own chunk, fetched by `import()` the
// first time a preview shows, like the editor).

/** A Markdown file's name. */
export const MARKDOWN_RE = /\.(md|markdown)$/i;

/** Whether the file `path` (with the core's `language` key) is Markdown. */
export function isMarkdown(path: string, language: string): boolean {
  return language === "md" || language === "markdown" || MARKDOWN_RE.test(path);
}

type Renderer = typeof import("./markdown");
let renderer: Promise<Renderer> | null = null;

/** `text` drawn as the preview's HTML (nothing in it runs or loads). */
export async function markdownHtml(text: string): Promise<string> {
  renderer ??= import("./markdown").catch((err: unknown) => {
    renderer = null;
    throw err;
  });
  return (await renderer).renderMarkdown(text);
}

/** Links the preview opens (in the browser): the web and mail. */
export const SAFE_LINK = /^(https?:\/\/|mailto:)/i;
