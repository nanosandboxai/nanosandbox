import { describe, expect, it } from "vitest";
import "../src/nav-list";
import type { NsbNavItem } from "../src/nav-list";
import "../src/tabs";
import type { TabItem } from "../src/tabs";
import type { ValueDetail } from "../src/text-field";
import { key, mount, part, parts, record, settle } from "./helpers";

const TABS: TabItem[] = [
  { value: "overview", label: "Overview" },
  { value: "logs", label: "Logs", count: 128 },
  { value: "files", label: "Files", count: 3 },
  { value: "env", label: "Env", disabled: true },
  { value: "snapshots", label: "Snapshots" }
];

describe("nsb-tabs", () => {
  it("tab_dot_renders_with_its_label", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = [
        { value: "skills", label: "Skills", count: 3 },
        { value: "mcp", label: "MCP", count: 2, dot: true, dotLabel: "1 server needs Connect" }
      ];
      t.value = "skills";
    });
    const tabs = parts(el, '[role="tab"]');
    expect(tabs[0].querySelector(".dot")).toBeNull();
    const dot = tabs[1].querySelector(".dot")!;
    expect(dot).toBeTruthy();
    const tip = dot.closest("nsb-tooltip")!;
    expect(tip.getAttribute("text") ?? (tip as unknown as { text: string }).text).toBe("1 server needs Connect");
    expect(tip.hasAttribute("wrap")).toBe(true);
    expect(dot.getAttribute("aria-label")).toBe("1 server needs Connect");
    expect(dot.hasAttribute("title")).toBe(false);
    expect(tabs[1].querySelector(".count")!.nextElementSibling).toBe(tip);
    // the dot is inside the tab button, so its aria-label is read as part of the tab's name from content
    expect(tabs[1].contains(dot)).toBe(true);
    expect(dot.getAttribute("role")).toBe("img");
  });

  it("compact_reflects_and_tightens_the_tabs", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = TABS;
      t.value = "overview";
      t.compact = true;
    });
    expect(el.hasAttribute("compact")).toBe(true);
    const css = (customElements.get("nsb-tabs") as unknown as { styles: { cssText: string }[] }).styles.map((x) => x.cssText).join(" ").replace(/\s+/g, " ");
    expect(css).toContain(':host([compact]) [role="tab"] { padding: 10px 6px 11px;');
    expect(css).toContain(':host([compact]) [role="tablist"] { gap: 2px; }');
  });

  it("renders a labelled tablist with one selected tab in the tab order", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = TABS;
      t.value = "logs";
      t.label = "Sandbox";
    });
    expect(part(el, '[role="tablist"]').getAttribute("aria-label")).toBe("Sandbox");
    const tabs = parts(el, '[role="tab"]');
    expect(tabs.map((t) => t.getAttribute("aria-selected"))).toEqual(["false", "true", "false", "false", "false"]);
    expect(tabs.map((t) => t.getAttribute("tabindex"))).toEqual(["-1", "0", "-1", "-1", "-1"]);
    expect(tabs[1].querySelector(".count")?.textContent).toBe("128");
    expect(tabs[3].getAttribute("aria-disabled")).toBe("true");
    expect(tabs[0].hasAttribute("aria-controls")).toBe(false);
  });

  it("puts actions on the tabs' line, after the tab list, not as a panel", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = TABS;
      t.value = "logs";
      t.innerHTML = `<button slot="actions" id="go">Choose file</button>`;
    });
    const bar = part(el, ".bar");
    expect(bar.firstElementChild?.getAttribute("role")).toBe("tablist");
    expect(part<HTMLSlotElement>(el, ".bar .actions slot[name=actions]").assignedElements()[0]?.id).toBe("go");
    expect(parts(el, '[role="tabpanel"]')).toHaveLength(0);
  });

  it("← → move and select (wrapping, skipping disabled), Home/End; change carries the value", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = TABS;
      t.value = "files";
    });
    const changes = record<ValueDetail>(el, "change");
    const tab = (i: number) => parts(el, '[role="tab"]')[i];
    expect(key(tab(2), "ArrowRight")).toBe(true);
    await settle(el);
    expect(el.value).toBe("snapshots");
    expect(el.shadowRoot?.activeElement).toBe(tab(4));
    key(tab(4), "ArrowRight");
    await settle(el);
    expect(el.value).toBe("overview");
    key(tab(0), "ArrowLeft");
    await settle(el);
    expect(el.value).toBe("snapshots");
    key(tab(4), "Home");
    await settle(el);
    expect(el.value).toBe("overview");
    key(tab(0), "End");
    await settle(el);
    expect(el.value).toBe("snapshots");
    expect(changes.map((c) => c.value)).toEqual(["snapshots", "overview", "snapshots", "overview", "snapshots"]);
    expect(key(tab(4), "a")).toBe(false);
  });

  it("click selects; disabled tabs do not", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = TABS;
      t.value = "overview";
    });
    parts(el, '[role="tab"]')[3].click();
    await settle(el);
    expect(el.value).toBe("overview");
    parts(el, '[role="tab"]')[1].click();
    await settle(el);
    expect(el.value).toBe("logs");
  });

  it("slotted panels become tabpanels wired with aria-controls / aria-labelledby", async () => {
    const el = await mount("nsb-tabs", (t) => {
      t.tabs = TABS.slice(0, 2);
      t.value = "overview";
      t.innerHTML = `<div slot="overview">Overview body</div><div slot="logs">Logs body</div>`;
    });
    const tabs = parts(el, '[role="tab"]');
    const panels = parts(el, '[role="tabpanel"]');
    expect(panels.length).toBe(2);
    expect(tabs[1].getAttribute("aria-controls")).toBe(panels[1].id);
    expect(panels[1].getAttribute("aria-labelledby")).toBe(tabs[1].id);
    expect(panels.map((p) => p.hidden)).toEqual([false, true]);
    tabs[1].click();
    await settle(el);
    expect(panels.map((p) => p.hidden)).toEqual([true, false]);
  });

  it("a tab's state is drawn on it (gallery cells)", async () => {
    const el = await mount("nsb-tabs", (t) => (t.tabs = [{ value: "a", label: "A", state: "hover" }, { value: "b", label: "B", state: "focus" }]));
    expect(parts(el, '[role="tab"]').map((t) => t.getAttribute("data-state"))).toEqual(["hover", "focus"]);
  });
});

function navItem(value: string, text: string, set: (i: NsbNavItem) => void = () => undefined): NsbNavItem {
  const i = document.createElement("nsb-nav-item");
  i.value = value;
  i.textContent = text;
  set(i);
  return i;
}

describe("nsb-nav-list / nsb-nav-item", () => {
  it("is a labelled nav; value marks the current item (aria-current) and clicks move it", async () => {
    const el = await mount("nsb-nav-list", (n) => {
      n.label = "Settings";
      n.value = "keys";
      const g = document.createElement("div");
      g.dataset.group = "";
      g.textContent = "Sandboxes";
      n.append(g, navItem("sandboxes", "Sandboxes"), navItem("keys", "Provider keys", (i) => (i.count = 4)));
    });
    const items = [...el.querySelectorAll("nsb-nav-item")];
    await Promise.all(items.map(settle));
    expect(part(el, "nav").getAttribute("aria-label")).toBe("Settings");
    expect(items.map((i) => i.current)).toEqual([false, true]);
    expect(part(items[1], "button").getAttribute("aria-current")).toBe("page");
    expect(part(items[0], "button").hasAttribute("aria-current")).toBe(false);
    expect(part(items[1], ".count").textContent).toBe("4");
    const changes = record<ValueDetail>(el, "change");
    part(items[0], "button").click();
    await settle(el);
    await Promise.all(items.map(settle));
    expect(el.value).toBe("sandboxes");
    expect(items.map((i) => i.current)).toEqual([true, false]);
    expect(changes).toEqual([{ value: "sandboxes" }]);
  });

  it("the rail variant reaches its items: square, named by label, count as a badge", async () => {
    const el = await mount("nsb-nav-list", (n) => {
      n.variant = "rail";
      n.label = "Main";
      n.append(navItem("sandboxes", "", (i) => ((i.label = "Sandboxes"), (i.count = 5))));
    });
    const item = el.querySelector("nsb-nav-item");
    if (!item) throw new Error("no item");
    await settle(item);
    expect(item.getAttribute("variant")).toBe("rail");
    const b = part(item, "button");
    expect(b.getAttribute("aria-label")).toBe("Sandboxes");
    expect(b.getAttribute("title")).toBe("Sandboxes");
    expect(part(item, "nsb-badge").getAttribute("count")).toBe("5");
  });

  it("an item with href is a link; current is settable without a list value", async () => {
    const el = await mount("nsb-nav-item", (i) => {
      i.href = "#about";
      i.current = true;
      i.textContent = "About";
    });
    const a = part(el, "a");
    expect(a.getAttribute("href")).toBe("#about");
    expect(a.getAttribute("aria-current")).toBe("page");
    expect(el.hasAttribute("current")).toBe(true);
  });
});
