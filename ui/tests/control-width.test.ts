import { describe, expect, it } from "vitest";
import "../src/row";
import "../src/combobox";
import "../src/select";
import "../src/segmented";
import "../src/shortcut-field";
import "../src/slider";
import "../src/switch";
import "../src/text-field";
import { mount, part } from "./helpers";
import tokens from "../src/tokens.css?raw";
import row from "../src/row.ts?raw";
import textField from "../src/text-field.ts?raw";
import fieldCss from "../src/internal/styles.ts?raw";

const INPUTS = ["nsb-text-field", "nsb-select", "nsb-combobox", "nsb-slider", "nsb-segmented", "nsb-shortcut-field"] as const;

describe("one control width", () => {
  it("defines --nsb-control-width once, as 280 px, for both themes", () => {
    expect(tokens.match(/--nsb-control-width:/g)).toHaveLength(1);
    expect(tokens).toContain("--nsb-control-width: 280px;");
  });

  it("gives every input-type control in a row the same width", async () => {
    const widths: string[] = [];
    for (const tag of INPUTS) {
      const r = await mount("nsb-row", (el) => {
        el.label = tag;
        el.append(document.createElement(tag));
      });
      const control = r.querySelector(tag);
      if (!control) throw new Error(`${tag} not slotted`);
      widths.push(getComputedStyle(control).width);
    }
    expect(widths).toEqual(INPUTS.map(() => "280px"));
  });

  it("follows the token when an app sets it", async () => {
    document.documentElement.style.setProperty("--nsb-control-width", "300px");
    try {
      for (const tag of INPUTS) {
        const el = await mount(tag);
        expect(getComputedStyle(el).width).toBe("300px");
      }
    } finally {
      document.documentElement.style.removeProperty("--nsb-control-width");
    }
  });

  it("leaves switches at their own size", async () => {
    const sw = await mount("nsb-switch");
    expect(getComputedStyle(sw).width).not.toBe("280px");
  });

  it("goes full width under the label below the row's wrap point", () => {
    expect(row).toContain("container: nsb-row / inline-size;");
    const narrow = /@container nsb-row \(max-width: 479px\) \{([\s\S]*?)\n {6}\}/.exec(row)?.[1] ?? "";
    expect(narrow).toContain("flex-basis: 100%");
    expect(narrow).toContain("max-width: 100%");
    for (const tag of INPUTS) expect(narrow).toContain(`::slotted(${tag})`);
  });
});

describe("number field: placeholder and unit", () => {
  it("keeps the unit in its own suffix slot, after the input", async () => {
    const field = await mount("nsb-text-field", (f) => {
      f.type = "number";
      f.placeholder = "Agent default";
      const unit = document.createElement("span");
      unit.slot = "suffix";
      unit.textContent = "vCPU";
      f.append(unit);
    });
    const input = part<HTMLInputElement>(field, "input");
    expect(input.placeholder).toBe("Agent default");
    const suffix = part<HTMLSlotElement>(field, 'slot[name="suffix"]');
    // The unit is not part of the placeholder: it is the next box after the input.
    expect(input.nextElementSibling).toBe(suffix);
    expect(suffix.assignedElements()[0]?.textContent).toBe("vCPU");
    // The stepper is inside the same field (the same width).
    expect(part(field, ".field").querySelector(".stepper")).not.toBeNull();
  });

  it("aligns placeholder and value alike (right, next to the unit), the unit 8 px after", () => {
    expect(textField).toMatch(/:host\(\[type="number"\]\) input \{\s*text-align: right;/);
    // No separate placeholder alignment: nothing jumps on the first keystroke or on clearing.
    expect(textField).not.toContain("placeholder-shown");
    // 6 px field gap + 2 px margin = 8 px before the unit.
    expect(fieldCss).toMatch(/\.field \{[^}]*gap: 6px;/);
    expect(textField).toMatch(/::slotted\(\[slot="suffix"\]\) \{\s*margin-left: 2px;/);
  });
});
