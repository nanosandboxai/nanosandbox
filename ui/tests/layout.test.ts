import { describe, expect, it } from "vitest";
import "../src/card";
import "../src/divider";
import "../src/row";
import "../src/section";
import "../src/switch";
import "../src/select";
import "../src/checkbox";
import { mount, part, settle } from "./helpers";
import styles from "../src/row.ts?raw";

describe("nsb-row", () => {
  it("puts label and help on the left and the slotted control in the right-end slot", async () => {
    const row = await mount("nsb-row", (r) => {
      r.label = "Auto-start on launch";
      r.help = "Starts the last sandboxes.";
      r.append(document.createElement("nsb-switch"));
    });
    const container = part(row, ".row");
    const [lab, ctl] = [...container.children] as HTMLElement[];
    expect(lab.classList.contains("lab")).toBe(true);
    expect(ctl.classList.contains("ctl")).toBe(true);
    // The control column is the row's last child: the right end.
    expect(container.lastElementChild).toBe(ctl);
    expect(lab.querySelector(".label")?.textContent?.trim()).toBe("Auto-start on launch");
    // Help is under the label, inside the left column, never in the control column.
    expect(lab.querySelector(".help")?.textContent?.trim()).toBe("Starts the last sandboxes.");
    expect(ctl.querySelector(".help")).toBeNull();
    const slot = ctl.querySelector("slot");
    expect(slot?.name).toBe("");
    const sw = row.querySelector("nsb-switch");
    expect(slot?.assignedElements()).toEqual([sw]);
  });

  it("encodes right-end, ≤ 65 % and wrap in its styles", () => {
    const ctl = /\.ctl \{([^}]*)\}/.exec(styles)?.[1] ?? "";
    expect(ctl).toContain("max-width: 65%");
    expect(ctl).toContain("margin-left: auto");
    expect(ctl).toContain("justify-content: flex-end");
    const row = /\.row \{([^}]*)\}/.exec(styles)?.[1] ?? "";
    expect(row).toContain("flex-wrap: wrap");
    expect(row).toContain("min-height: 44px");
    const lab = /\.lab \{([^}]*)\}/.exec(styles)?.[1] ?? "";
    expect(lab).toContain("flex: 1 1 180px");
    expect(lab).toContain("min-width: 140px");
  });

  it("names an unlabelled kit control with the row label, keeps an explicit one", async () => {
    const row = await mount("nsb-row", (r) => {
      r.label = "Default agent";
      const sel = document.createElement("nsb-select");
      const sw = document.createElement("nsb-switch");
      sw.label = "Own name";
      r.append(sel, sw);
    });
    await settle(row);
    expect(row.querySelector("nsb-select")?.label).toBe("Default agent");
    expect(row.querySelector("nsb-switch")?.label).toBe("Own name");
  });

  it("hides the help line when there is none and accepts rich help", async () => {
    const row = await mount("nsb-row", (r) => (r.label = "Env file"));
    expect(part(row, ".help").hidden).toBe(true);
    const rich = document.createElement("span");
    rich.slot = "help";
    rich.textContent = "Loaded before the app env.";
    row.append(rich);
    await new Promise((r) => setTimeout(r, 0));
    await settle(row);
    expect(part(row, ".help").hidden).toBe(false);
  });

  it("clicking the label focuses the control", async () => {
    const row = await mount("nsb-row", (r) => {
      r.label = "Auto-start";
      r.append(document.createElement("nsb-switch"));
    });
    const sw = row.querySelector("nsb-switch");
    let focused = false;
    if (sw) sw.focus = () => void (focused = true);
    part(row, ".label").click();
    expect(focused).toBe(true);
  });
});

describe("nsb-card", () => {
  it("renders heading, hint and content; reflects the variant", async () => {
    const card = await mount("nsb-card", (c) => {
      c.heading = "New sandbox";
      c.hint = "Pre-filled in the New sandbox sheet.";
      c.append(document.createElement("nsb-row"));
    });
    expect(part(card, "h4").textContent).toBe("New sandbox");
    expect(part(card, ".hint").textContent).toBe("Pre-filled in the New sandbox sheet.");
    expect(card.getAttribute("variant")).toBe("default");
    expect(card.hasAttribute("title")).toBe(false);
    card.variant = "empty";
    await settle(card);
    expect(card.getAttribute("variant")).toBe("empty");
  });

  it("omits the header without heading or hint", async () => {
    const card = await mount("nsb-card", (c) => (c.variant = "stat"));
    expect(card.shadowRoot?.querySelector("header")?.hidden).toBe(true);
  });

  it("takes markup in the heading and hint slots in place of the strings", async () => {
    const card = await mount("nsb-card", (c) => {
      c.heading = "Keyboard shortcuts";
      const h = document.createElement("span");
      h.slot = "heading";
      h.innerHTML = "Keyboard <mark>short</mark>cuts";
      const p = document.createElement("span");
      p.slot = "hint";
      p.textContent = "Rich hint";
      c.append(h, p);
    });
    await settle(card);
    const slot = part(card, 'slot[name="heading"]') as HTMLSlotElement;
    expect(slot.assignedElements()[0]?.querySelector("mark")?.textContent).toBe("short");
    expect(part(card, "header").hidden).toBe(false);
    expect(part(card, ".hint").hidden).toBe(false);
    expect((part(card, 'slot[name="hint"]') as HTMLSlotElement).assignedElements()[0]?.textContent).toBe("Rich hint");
  });

  it("shows the header for a slotted heading alone", async () => {
    const card = await mount("nsb-card", (c) => {
      const h = document.createElement("span");
      h.slot = "heading";
      h.textContent = "Only slotted";
      c.append(h);
    });
    await settle(card);
    await settle(card);
    expect(part(card, "header").hidden).toBe(false);
    expect(part(card, "h4").hidden).toBe(false);
    expect(part(card, ".hint").hidden).toBe(true);
  });
});

describe("nsb-section", () => {
  it("renders overline, heading, sub line and an actions slot", async () => {
    const sec = await mount("nsb-section", (s) => {
      s.overline = "Settings";
      s.heading = "Sandboxes";
      s.sub = "What New sandbox starts with.";
    });
    expect(part(sec, ".overline").textContent).toBe("Settings");
    expect(part(sec, "h2").textContent).toBe("Sandboxes");
    expect(part(sec, ".sub").textContent).toBe("What New sandbox starts with.");
    expect(part(sec, 'slot[name="actions"]')).toBeTruthy();
  });
});

describe("nsb-divider", () => {
  it("is a separator with an orientation and reflects its variants", async () => {
    const d = await mount("nsb-divider");
    expect(d.getAttribute("role")).toBe("separator");
    expect(d.getAttribute("aria-orientation")).toBe("horizontal");
    d.vertical = true;
    d.strong = true;
    d.inset = true;
    await settle(d);
    expect(d.getAttribute("aria-orientation")).toBe("vertical");
    expect(d.hasAttribute("strong")).toBe(true);
    expect(d.hasAttribute("inset")).toBe(true);
  });
});

describe("nsb-row labelling and description", () => {
  it("follows a changed row label on controls it named, never on ones with their own name", async () => {
    const row = await mount("nsb-row", (r) => {
      r.label = "Default agent";
      const sel = document.createElement("nsb-select");
      const sw = document.createElement("nsb-switch");
      sw.label = "Own name";
      const cb = document.createElement("nsb-checkbox");
      cb.textContent = "Mount read-write";
      r.append(sel, sw, cb);
    });
    await settle(row);
    row.label = "Agent";
    await settle(row);
    expect(row.querySelector("nsb-select")?.label).toBe("Agent");
    expect(row.querySelector("nsb-switch")?.label).toBe("Own name");
    expect(row.querySelector("nsb-checkbox")?.label).toBe("");
  });

  it("passes its help to the control as the description (aria-describedby in the control's root)", async () => {
    const row = await mount("nsb-row", (r) => {
      r.label = "Auto-start";
      r.help = "Starts the last sandboxes.";
      r.append(document.createElement("nsb-switch"));
    });
    await settle(row);
    const sw = row.querySelector("nsb-switch");
    if (!sw) throw new Error("no switch");
    await settle(sw);
    expect(sw.description).toBe("Starts the last sandboxes.");
    const ctl = part(sw, '[role="switch"]');
    const id = ctl.getAttribute("aria-describedby") ?? "";
    expect(sw.shadowRoot?.getElementById(id)?.textContent).toBe("Starts the last sandboxes.");

    const rich = document.createElement("span");
    rich.slot = "help";
    rich.innerHTML = "Runs <code>$SHELL -l</code> once";
    row.help = "";
    row.append(rich);
    await new Promise((r) => setTimeout(r, 0));
    await settle(row);
    expect(sw.description).toBe("Runs $SHELL -l once");
  });

  it("never overrides a control's own description and clears only what it set", async () => {
    const own = document.createElement("nsb-switch");
    own.description = "Own description";
    const plain = document.createElement("nsb-switch");
    const row = await mount("nsb-row", (r) => {
      r.label = "Auto-start";
      r.help = "Row help";
      r.append(own, plain);
    });
    await settle(row);
    expect(own.description).toBe("Own description");
    expect(plain.description).toBe("Row help");
    row.help = "";
    await settle(row);
    expect(own.description).toBe("Own description");
    expect(plain.description).toBe("");
  });
});
