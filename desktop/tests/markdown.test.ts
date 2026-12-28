// The editor drawer's Markdown preview (sketch 3v): the file drawn as a page,
// with nothing in it that runs or loads.
import { describe, expect, it } from "vitest";
import { renderMarkdown } from "../src/editor/markdown";
import { MARKDOWN_RE, isMarkdown, markdownHtml } from "../src/editor/preview";

describe("markdown preview", () => {
  it("draws_headings_lists_tables_tasks_quotes_and_code", () => {
    const html = renderMarkdown(
      "# Title\n\nSome **bold** and `code`.\n\n- one\n- two\n\nTasks:\n\n- [x] done\n- [ ] todo\n\n> quoted\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n```ts\nconst x = 1 < 2;\n```\n"
    );
    expect(html).toContain("<h1>Title</h1>");
    expect(html).toContain("<strong>bold</strong>");
    expect(html).toContain("<code>code</code>");
    expect(html).toContain("<li>one</li>");
    expect(html).toMatch(/<input [^>]*checked[^>]*disabled|<input [^>]*disabled[^>]*checked/);
    expect(html).toContain("<blockquote>");
    expect(html).toContain("<table>");
    expect(html).toContain("const x = 1 &lt; 2;");
  });

  it("shows_raw_html_as_text_and_runs_nothing", () => {
    const html = renderMarkdown('<script>alert(1)</script>\n\nhi <img src=x onerror="alert(2)"> <b onclick="x()">b</b>\n');
    // Only escaped: no tag of the file's own is left.
    expect(html).not.toMatch(/<(script|img|b)[\s>]/i);
    expect(html).toContain("&lt;script&gt;");
    expect(html).toContain("&lt;img");
  });

  it("links_only_to_web_and_mail_and_never_loads_a_picture", () => {
    const html = renderMarkdown(
      "[web](https://example.com/a?b=1&c=2) [mail](mailto:me@example.com) [js](javascript:alert(1)) [file](file:///etc/passwd) [rel](docs/x.md)\n\n![a chart](chart.png) ![](https://example.com/t.png)\n"
    );
    expect(html).toContain('<a href="https://example.com/a?b=1&amp;c=2">web</a>');
    expect(html).toContain('<a href="mailto:me@example.com">mail</a>');
    expect(html).not.toMatch(/javascript:|file:|href="docs/);
    // The text of a link that is not kept stays, as text.
    expect(html).toMatch(/ js\b/);
    expect(html).toMatch(/ rel\b/);
    expect(html).not.toContain("<img");
    expect(html).toContain('<span class="img">Picture: a chart</span>');
    expect(html).toContain('<span class="img">Picture</span>');
  });

  it("knows_a_markdown_file_by_its_name_or_language", () => {
    expect([isMarkdown("README.md", "md"), isMarkdown("notes.markdown", ""), isMarkdown("a.MD", ""), isMarkdown("a.ts", "ts"), isMarkdown("x", "md")]).toEqual([
      true,
      true,
      true,
      false,
      true
    ]);
    expect(MARKDOWN_RE.test("a.mdx")).toBe(false);
  });

  it("loads_the_renderer_when_asked", async () => {
    expect(await markdownHtml("# Hi")).toBe("<h1>Hi</h1>\n");
  });
});
