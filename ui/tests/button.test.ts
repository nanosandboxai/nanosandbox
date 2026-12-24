import { describe, expect, it } from "vitest";
import "../src/button";
import "../src/icon-button";
import { mount, part, settle } from "./helpers";

describe("nsb-button", () => {
  it("renders a native button with the variant and size reflected", async () => {
    const el = await mount("nsb-button", (b) => {
      b.variant = "filled";
      b.size = "sm";
      b.textContent = "Create";
    });
    expect(el.getAttribute("variant")).toBe("filled");
    expect(el.getAttribute("size")).toBe("sm");
    const btn = part<HTMLButtonElement>(el, "button");
    expect(btn.type).toBe("button");
    expect(btn.classList.contains("fr")).toBe(true);
    expect(el.textContent).toBe("Create");
  });

  it("defaults to outline / md and shows a kbd hint and icon slot", async () => {
    const el = await mount("nsb-button", (b) => (b.kbd = "⌘K"));
    expect(el.getAttribute("variant")).toBe("outline");
    expect(el.getAttribute("size")).toBe("md");
    expect(part(el, ".kbd").textContent).toBe("⌘K");
    expect(part(el, 'slot[name="icon"]')).toBeTruthy();
  });

  it("icon-only uses label as the accessible name", async () => {
    const el = await mount("nsb-button", (b) => {
      b.iconOnly = true;
      b.label = "Refresh";
    });
    expect(el.hasAttribute("icon-only")).toBe(true);
    expect(part(el, "button").getAttribute("aria-label")).toBe("Refresh");
  });

  it("danger + solid reflects for destructive confirms", async () => {
    const el = await mount("nsb-button", (b) => {
      b.variant = "danger";
      b.solid = true;
    });
    expect(el.hasAttribute("solid")).toBe(true);
  });

  it("text is a row's plain accent action and keeps its accessible name", async () => {
    const el = await mount("nsb-button", (b) => {
      b.variant = "text";
      b.size = "sm";
      b.label = "Connect sentry";
      b.textContent = "Connect";
    });
    expect(el.getAttribute("variant")).toBe("text");
    expect(part(el, "button").getAttribute("aria-label")).toBe("Connect sentry");
  });

  it("loading blocks clicks, sets aria-busy, shows progress and keeps its width", async () => {
    const el = await mount("nsb-button", (b) => (b.textContent = "Take snapshot"));
    let clicks = 0;
    el.addEventListener("click", () => clicks++);
    el.click();
    expect(clicks).toBe(1);

    const btn = part<HTMLButtonElement>(el, "button");
    Object.defineProperty(btn, "offsetWidth", { configurable: true, value: 117 });
    el.loading = true;
    await settle(el);
    expect(btn.getAttribute("aria-busy")).toBe("true");
    expect(btn.style.width).toBe("117px");
    expect(part(el, ".spinner")).toBeTruthy();
    el.click();
    btn.click();
    expect(clicks).toBe(1);

    el.loading = false;
    await settle(el);
    expect(btn.hasAttribute("aria-busy")).toBe(false);
    expect(btn.style.width).toBe("");
    el.click();
    expect(clicks).toBe(2);
  });

  it("disabled blocks clicks and disables the native button", async () => {
    const el = await mount("nsb-button", (b) => (b.disabled = true));
    let clicks = 0;
    el.addEventListener("click", () => clicks++);
    el.click();
    expect(clicks).toBe(0);
    expect(part<HTMLButtonElement>(el, "button").disabled).toBe(true);
    expect(el.hasAttribute("disabled")).toBe(true);
  });
});

describe("nsb-icon-button", () => {
  it("kbd_is_in_the_tooltip_not_the_name", async () => {
    const el = await mount("nsb-icon-button", (b) => {
      b.label = "Close details";
      b.kbd = "Esc";
    });
    const btn = part(el, "button");
    expect(btn.getAttribute("aria-label")).toBe("Close details");
    expect(btn.getAttribute("title")).toBe("Close details · Esc");
  });

  it("label is the aria-label and the tooltip", async () => {
    const el = await mount("nsb-icon-button", (b) => (b.label = "Terminal"));
    const btn = part(el, "button");
    expect(btn.getAttribute("aria-label")).toBe("Terminal");
    expect(btn.getAttribute("title")).toBe("Terminal");
    expect(btn.hasAttribute("aria-pressed")).toBe(false);
  });

  it("reflects variant and selected; toggle exposes aria-pressed", async () => {
    const el = await mount("nsb-icon-button", (b) => {
      b.label = "Grid";
      b.variant = "outline";
      b.toggle = true;
    });
    expect(el.getAttribute("variant")).toBe("outline");
    expect(part(el, "button").getAttribute("aria-pressed")).toBe("false");
    el.selected = true;
    await settle(el);
    expect(el.hasAttribute("selected")).toBe(true);
    expect(part(el, "button").getAttribute("aria-pressed")).toBe("true");
  });

  it("disabled blocks clicks", async () => {
    const el = await mount("nsb-icon-button", (b) => {
      b.label = "Stop";
      b.disabled = true;
    });
    let clicks = 0;
    el.addEventListener("click", () => clicks++);
    el.click();
    expect(clicks).toBe(0);
    expect(part<HTMLButtonElement>(el, "button").disabled).toBe(true);
  });
});
