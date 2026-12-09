import { describe, expect, it } from "vitest";
import { html } from "lit";
import "../src/table";
import type { NsbTable, SelectionDetail, SortDetail, TableColumn, TableRow } from "../src/table";
import { key, mount, part, parts, record, settle } from "./helpers";

const COLUMNS: TableColumn[] = [
  { key: "name", label: "Name", sortable: true },
  { key: "agent", label: "Agent" },
  { key: "cpu", label: "CPU", align: "end" }
];
const ROWS: TableRow[] = ["api-refactor", "docs-sweep", "flaky-tests", "ui-kit"].map((n, i) => ({
  id: n,
  label: n,
  cells: { name: n, agent: ["claude", "codex", "goose", "opencode"][i], cpu: `${i * 10}%` }
}));

async function table(set: (t: NsbTable) => void = () => undefined): Promise<NsbTable> {
  return mount("nsb-table", (t) => {
    t.columns = COLUMNS;
    t.rows = ROWS;
    t.selectable = true;
    t.label = "Sandboxes";
    t.rowActions = (r) => html`<button class="act" tabindex="-1" aria-label="Open terminal for ${r.id}">Open</button>`;
    set(t);
  });
}
const rows = (el: NsbTable) => parts(el, "tbody tr");
const selected = (el: NsbTable) => rows(el).map((r) => r.getAttribute("aria-selected"));

describe("nsb-table", () => {
  it("renders a labelled multi-select grid with header, cells and one row in the tab order", async () => {
    const el = await table();
    const grid = part(el, '[role="grid"]');
    expect(grid.getAttribute("aria-label")).toBe("Sandboxes");
    expect(grid.getAttribute("aria-multiselectable")).toBe("true");
    expect(parts(el, "th").map((t) => t.textContent?.trim())).toEqual(["", "Name", "Agent", "CPU", "Actions"]);
    expect(part(el, "th button.sort svg")).toBeTruthy();
    expect(rows(el).length).toBe(4);
    expect(rows(el)[1].querySelectorAll("td")[3].classList.contains("num")).toBe(true);
    expect(rows(el).map((r) => r.getAttribute("tabindex"))).toEqual(["0", "-1", "-1", "-1"]);
    expect(selected(el)).toEqual(["false", "false", "false", "false"]);
    expect(rows(el)[0].querySelector("nsb-checkbox")?.getAttribute("label")).toBe("Select api-refactor");
  });

  it("click selects one row; ⌘-click and the row checkbox toggle; selection-change fires", async () => {
    const el = await table();
    const changes = record<SelectionDetail>(el, "selection-change");
    rows(el)[1].click();
    await settle(el);
    expect(selected(el)).toEqual(["false", "true", "false", "false"]);
    rows(el)[2].dispatchEvent(new MouseEvent("click", { bubbles: true, metaKey: true }));
    await settle(el);
    expect(el.selected).toEqual(["docs-sweep", "flaky-tests"]);
    rows(el)[0].querySelector("nsb-checkbox")?.click();
    await settle(el);
    expect(el.selected).toEqual(["api-refactor", "docs-sweep", "flaky-tests"]);
    rows(el)[3].click();
    await settle(el);
    expect(changes.map((c) => c.selected)).toEqual([
      ["docs-sweep"],
      ["docs-sweep", "flaky-tests"],
      ["api-refactor", "docs-sweep", "flaky-tests"],
      ["ui-kit"]
    ]);
  });

  it("↑ ↓ move focus and select; Space toggles; Home/End jump", async () => {
    const el = await table();
    const changes = record<SelectionDetail>(el, "selection-change");
    rows(el)[0].focus();
    expect(key(rows(el)[0], "ArrowDown")).toBe(true);
    await settle(el);
    expect(el.shadowRoot?.activeElement).toBe(rows(el)[1]);
    expect(rows(el)[1].getAttribute("tabindex")).toBe("0");
    expect(el.selected).toEqual(["docs-sweep"]);
    key(rows(el)[1], "ArrowDown");
    await settle(el);
    expect(key(rows(el)[2], " ")).toBe(true);
    await settle(el);
    expect(el.selected).toEqual([]);
    key(rows(el)[2], " ");
    key(rows(el)[2], "ArrowUp");
    await settle(el);
    expect(el.selected).toEqual(["docs-sweep"]);
    key(rows(el)[1], "End");
    await settle(el);
    expect(el.selected).toEqual(["ui-kit"]);
    key(rows(el)[3], "ArrowDown");
    key(rows(el)[3], "Home");
    await settle(el);
    expect(el.selected).toEqual(["api-refactor"]);
    expect(changes.length).toBe(7);
  });

  it("the select-all checkbox is mixed for some and selects all / none", async () => {
    const el = await table();
    const all = () => part(el, "thead nsb-checkbox") as HTMLElementTagNameMap["nsb-checkbox"];
    rows(el)[1].click();
    await settle(el);
    expect(all().indeterminate).toBe(true);
    all().click();
    await settle(el);
    expect(el.selected).toEqual(ROWS.map((r) => r.id));
    expect(all().checked).toBe(true);
    expect(all().indeterminate).toBe(false);
    all().click();
    await settle(el);
    expect(el.selected).toEqual([]);
    expect(all().checked).toBe(false);
  });

  it("row actions do not select; checkbox changes stay inside", async () => {
    const el = await table();
    const outside = record(el, "change");
    part(el, "button.act").click();
    await settle(el);
    expect(el.selected).toEqual([]);
    rows(el)[0].querySelector("nsb-checkbox")?.click();
    expect(outside).toEqual([]);
  });

  it("sortable headers are native buttons (Enter / Space activate them) that sort and set aria-sort", async () => {
    const el = await table();
    const sorts = record<SortDetail>(el, "sort");
    const th = () => parts(el, "th")[1];
    const btn = part<HTMLButtonElement>(el, "th button.sort");
    expect(btn.type).toBe("button");
    expect(btn.textContent?.trim()).toBe("Name");
    expect(th().getAttribute("aria-sort")).toBe("none");
    expect(parts(el, "th")[2].hasAttribute("aria-sort")).toBe(false);
    // happy-dom does not turn Enter / Space into a click; the platform does.
    btn.focus();
    btn.click();
    await settle(el);
    expect(th().getAttribute("aria-sort")).toBe("ascending");
    btn.click();
    await settle(el);
    expect(th().getAttribute("aria-sort")).toBe("descending");
    expect(sorts).toEqual([
      { key: "name", direction: "ascending" },
      { key: "name", direction: "descending" }
    ]);
  });

  it("→ / ← walk from a focused row into its row actions and back", async () => {
    const el = await table();
    const row = rows(el)[1];
    row.focus();
    expect(key(row, "ArrowRight")).toBe(true);
    const act = row.querySelector<HTMLElement>("button.act");
    expect(el.shadowRoot?.activeElement).toBe(act);
    if (act) key(act, "ArrowRight");
    expect(el.shadowRoot?.activeElement).toBe(act);
    if (act) key(act, "ArrowLeft");
    expect(el.shadowRoot?.activeElement).toBe(row);
    expect(el.selected).toEqual([]);
  });

  it("keeps a row in the tab order when the rows shrink", async () => {
    const el = await table();
    rows(el)[3].click();
    el.rows = ROWS.slice(0, 2);
    await settle(el);
    expect(rows(el).map((r) => r.getAttribute("tabindex"))).toEqual(["-1", "0"]);
  });

  it("the header gains its shadow once scrolled", async () => {
    const el = await table();
    const wrap = part(el, ".wrap");
    Object.defineProperty(wrap, "scrollTop", { configurable: true, value: 20 });
    wrap.dispatchEvent(new Event("scroll"));
    await settle(el);
    expect(wrap.classList.contains("scrolled")).toBe(true);
  });
});
