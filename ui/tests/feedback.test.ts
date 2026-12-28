import { describe, expect, it } from "vitest";
import "../src/badge";
import "../src/banner";
import "../src/chip";
import "../src/progress";
import "../src/skeleton";
import "../src/status-dot";
import "../src/step";
import { mount, part, settle } from "./helpers";

describe("nsb-chip", () => {
  it("reflects tone and variant, neutral outline by default", async () => {
    const el = await mount("nsb-chip", (c) => (c.textContent = "opus-4"));
    expect(el.getAttribute("tone")).toBe("neutral");
    expect(el.getAttribute("variant")).toBe("outline");
    el.tone = "warn";
    el.variant = "soft";
    await settle(el);
    expect(el.getAttribute("tone")).toBe("warn");
    expect(el.getAttribute("variant")).toBe("soft");
  });

  it("source chips preset the tone, the mark and the label", async () => {
    const cases = [
      ["stored", "ok", "●", "Stored"],
      ["environment", "info", "●", "Environment"],
      ["login-shell", "info", "●", "Login shell"],
      ["missing", "error", "○", "Missing"]
    ] as const;
    for (const [source, tone, mark, label] of cases) {
      const el = await mount("nsb-chip", (c) => (c.source = source));
      expect(el.getAttribute("tone")).toBe(tone);
      expect(part(el, '[aria-hidden="true"]').textContent).toBe(mark);
      expect(part(el, "slot").textContent).toBe(label);
    }
  });

  it("is a plain label by default and one button when interactive", async () => {
    const plain = await mount("nsb-chip", (c) => (c.textContent = "Env 3"));
    expect(plain.shadowRoot?.querySelector("button")).toBeNull();
    let clicks = 0;
    const el = await mount("nsb-chip", (c) => {
      c.interactive = true;
      c.haspopup = "dialog";
      c.textContent = "Env 3";
      c.addEventListener("click", () => clicks++);
    });
    expect(el.hasAttribute("interactive")).toBe(true);
    const b = part<HTMLButtonElement>(el, "button");
    expect(b.type).toBe("button");
    expect(b.getAttribute("aria-haspopup")).toBe("dialog");
    // The focus ring and state layer of the kit.
    expect(b.classList.contains("fr")).toBe(true);
    expect(b.classList.contains("sl")).toBe(true);
    expect(b.querySelector("slot")).not.toBeNull();
    b.click();
    expect(clicks).toBe(1);
  });
});

describe("nsb-badge", () => {
  it("shows the count, caps it at max, and is a hidden dot without one", async () => {
    const el = await mount("nsb-badge", (b) => (b.count = 5));
    expect(part(el, "span").textContent).toBe("5");
    el.count = 120;
    await settle(el);
    expect(part(el, "span").textContent).toBe("99+");
    el.count = undefined;
    await settle(el);
    expect(el.hasAttribute("count")).toBe(false);
    expect(part(el, "span").getAttribute("aria-hidden")).toBe("true");
  });

  it("takes an accessible label", async () => {
    const el = await mount("nsb-badge", (b) => {
      b.count = 3;
      b.label = "3 running";
    });
    const s = part(el, "span");
    expect(s.getAttribute("role")).toBe("img");
    expect(s.getAttribute("aria-label")).toBe("3 running");
  });
});

describe("nsb-status-dot", () => {
  it("reflects tone and pulse, slots the label", async () => {
    const el = await mount("nsb-status-dot", (d) => {
      d.tone = "warn";
      d.pulse = true;
      d.textContent = "starting";
    });
    expect(el.getAttribute("tone")).toBe("warn");
    expect(el.hasAttribute("pulse")).toBe(true);
    expect(part(el, ".dot").hasAttribute("role")).toBe(false);
    expect(el.textContent).toBe("starting");
  });

  it("names a label-less dot", async () => {
    const el = await mount("nsb-status-dot", (d) => {
      d.tone = "error";
      d.label = "error";
    });
    expect(part(el, ".dot").getAttribute("role")).toBe("img");
    expect(part(el, ".dot").getAttribute("aria-label")).toBe("error");
  });
});

describe("nsb-banner", () => {
  it("is an alert for errors and a status otherwise", async () => {
    const el = await mount("nsb-banner", (b) => (b.textContent = "Runtime didn't start"));
    expect(el.getAttribute("role")).toBe("alert");
    el.tone = "warning";
    await settle(el);
    expect(el.getAttribute("role")).toBe("status");
  });

  it("toggles the Details disclosure with aria-expanded / aria-controls", async () => {
    const el = await mount("nsb-banner", (b) => (b.details = "helper exited with status 1"));
    const sum = part(el, "button.sum");
    const pre = part(el, "pre");
    expect(sum.getAttribute("aria-expanded")).toBe("false");
    expect(sum.getAttribute("aria-controls")).toBe(pre.id);
    expect(pre.hidden).toBe(true);
    sum.click();
    await settle(el);
    expect(el.expanded).toBe(true);
    expect(sum.getAttribute("aria-expanded")).toBe("true");
    expect(pre.hidden).toBe(false);
    expect(pre.textContent).toBe("helper exited with status 1");
  });

  it("has no disclosure without details, and an actions slot", async () => {
    const el = await mount("nsb-banner");
    expect(el.shadowRoot?.querySelector("button.sum")).toBeNull();
    expect(part(el, 'slot[name="actions"]')).toBeTruthy();
  });
});

describe("nsb-progress", () => {
  it("determinate linear: role, values and width", async () => {
    const el = await mount("nsb-progress", (p) => {
      p.value = 62;
      p.label = "Pulling";
    });
    const bar = part(el, '[role="progressbar"]');
    expect(bar.getAttribute("aria-valuenow")).toBe("62");
    expect(bar.getAttribute("aria-valuemin")).toBe("0");
    expect(bar.getAttribute("aria-valuemax")).toBe("100");
    expect(bar.getAttribute("aria-label")).toBe("Pulling");
    expect(part(el, ".bar i").getAttribute("style")).toContain("width:62%");
  });

  it("indeterminate linear has no valuenow and sweeps", async () => {
    const el = await mount("nsb-progress");
    expect(part(el, '[role="progressbar"]').hasAttribute("aria-valuenow")).toBe(false);
    expect(part(el, ".bar").classList.contains("indet")).toBe(true);
  });

  it("circular: a ring when determinate, a spinner (with or without track) when not", async () => {
    const ring = await mount("nsb-progress", (p) => {
      p.circular = true;
      p.value = 50;
    });
    const val = part(ring, ".ring .val");
    const c = Number(val.getAttribute("stroke-dasharray"));
    expect(Number(val.getAttribute("stroke-dashoffset"))).toBeCloseTo(c / 2);
    const spin = await mount("nsb-progress", (p) => {
      p.circular = true;
      p.size = 18;
    });
    expect(part(spin, "svg.spinner").getAttribute("style")).toContain("width:18px");
    expect(part(spin, ".spinner .track")).toBeTruthy();
    spin.plain = true;
    await settle(spin);
    expect(spin.shadowRoot?.querySelector(".spinner .track")).toBeNull();
  });

  it("clamps the value", async () => {
    const el = await mount("nsb-progress", (p) => (p.value = 140));
    expect(part(el, '[role="progressbar"]').getAttribute("aria-valuenow")).toBe("100");
  });
});

describe("nsb-skeleton", () => {
  it("is hidden from assistive tech and reflects circle", async () => {
    const el = await mount("nsb-skeleton", (s) => (s.circle = true));
    expect(el.getAttribute("aria-hidden")).toBe("true");
    expect(el.hasAttribute("circle")).toBe(true);
  });
});

describe("nsb-step", () => {
  it("is a list item with its status in words and the detail under the label", async () => {
    const el = await mount("nsb-step", (s) => {
      s.label = "Install the runtime";
      s.detail = "Copying files · 40 MB of 92 MB";
      s.status = "running";
      s.value = 40;
      s.max = 92;
    });
    expect(el.getAttribute("role")).toBe("listitem");
    expect(el.getAttribute("status")).toBe("running");
    expect(part(el, ".label").textContent).toContain("Install the runtime");
    expect(part(el, ".label").textContent).toContain("running");
    expect(part(el, ".detail").textContent).toBe("Copying files · 40 MB of 92 MB");
    const bars = el.shadowRoot!.querySelectorAll("nsb-progress");
    expect(bars.length).toBe(2); // the spinner and the bar
    const bar = el.shadowRoot!.querySelector<HTMLElement & { value: number; max: number }>("nsb-progress.bar")!;
    expect(bar.value).toBe(40);
    expect(bar.max).toBe(92);
  });

  it("draws an icon for each finished state and no bar without a value", async () => {
    for (const status of ["pending", "done", "warning", "failed", "skipped"] as const) {
      const el = await mount("nsb-step", (s) => {
        s.label = "Check runtime files";
        s.status = status;
      });
      expect(el.getAttribute("status")).toBe(status);
      expect(part(el, ".icon").querySelector("svg")).toBeTruthy();
      expect(el.shadowRoot!.querySelector("nsb-progress")).toBeNull();
      expect(el.shadowRoot!.querySelector(".detail")).toBeNull();
    }
  });
});
