// The editor drawer's Markdown preview (sketch 3v): a Markdown file drawn
// as a page to read. Its own chunk (`./preview` fetches it). Nothing in the file runs or loads: raw HTML is
// shown as text, only http(s) and mailto links are kept (the view opens
// them in the browser), and a picture shows its description instead.
import { Marked } from "marked";
import { SAFE_LINK } from "./preview";

function escape(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
}

const marked = new Marked({
  gfm: true,
  breaks: false,
  renderer: {
    html({ text }) {
      return escape(text);
    },
    link({ href, title, tokens }) {
      const inner = this.parser.parseInline(tokens);
      if (!SAFE_LINK.test(href.trim())) return inner;
      return `<a href="${escape(href.trim())}"${title ? ` title="${escape(title)}"` : ""}>${inner}</a>`;
    },
    image({ text }) {
      return `<span class="img">${text ? `Picture: ${escape(text)}` : "Picture"}</span>`;
    }
  }
});

/** `source` drawn as HTML that holds nothing that runs or loads. */
export function renderMarkdown(source: string): string {
  return marked.parse(source, { async: false });
}
