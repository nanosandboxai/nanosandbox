// A path shown in a narrow place: the name stays whole, the folders before
// it are shortened from the left (the full path is the tooltip).
import { html } from "lit";

/** `a/b/c.rs` → `["a/b/", "c.rs"]`. */
export function splitPath(path: string): [string, string] {
  const cut = path.replace(/\/$/, "").lastIndexOf("/");
  return cut < 0 ? ["", path] : [path.slice(0, cut + 1), path.slice(cut + 1)];
}

/** The path as `.dir` (shortened from the left) and `.name` (whole). Style with {@link pathStyles}. */
export function shortPath(path: string, bold = false) {
  const [dir, name] = splitPath(path);
  return html`<span class="path" title=${path}>${dir ? html`<span class="pdir"><bdi>${dir}</bdi></span>` : ""}<span class="pname">${bold ? html`<b>${name}</b>` : name}</span></span>`;
}
