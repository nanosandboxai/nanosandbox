import { describe, expect, it } from "vitest";
import "../src/components/nsb-statusbar";
import { ADMITS_UNKNOWN, CPU_UNKNOWN, type NsbStatusbar } from "../src/components/nsb-statusbar";
import { bootstrapFixture } from "./fixtures";
import { OPEN_SETTINGS_EVENT } from "../src/errors";
import type { RuntimeState } from "../src/ipc/bindings/RuntimeState";

async function mount(): Promise<NsbStatusbar> {
  const el = document.createElement("nsb-statusbar") as NsbStatusbar;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function text(el: NsbStatusbar): string {
  return (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
}

describe("nsb-statusbar", () => {
  it("renders_runtime_version_and_capacity", async () => {
    const el = await mount();
    el.bootstrap = bootstrapFixture();
    await el.updateComplete;
    const t = text(el);
    // Sketch `.status`: runtime + protocol major.minor, RAM used/total with a meter.
    expect(t).toContain("runtime 0.3.0 · protocol 1.0");
    expect(t).not.toContain("protocol 1.0.0");
    expect(t).toContain("RAM 8/16 GB");
    expect(el.shadowRoot?.querySelector(".dot")?.className).toBe("dot ");
    const chip = el.shadowRoot?.querySelector<HTMLElement>("nsb-button.rt");
    expect(chip?.dataset.runtime).toBe("connected");
    expect(chip?.textContent?.trim()).toBe("Running");
    expect(chip?.getAttribute("label")).toBe("Runtime: Running. Open Runtime & storage");
    const meters = [...(el.shadowRoot?.querySelectorAll(".meter i") ?? [])].map((i) => i.getAttribute("style"));
    expect(meters).toEqual(["width:0%", "width:50%"]);
    el.remove();
  });

  // No runtime verb reports host CPU usage or admission headroom yet: shown as
  // "—" with a tooltip, never a made-up number.
  it("marks_cpu_usage_and_admission_as_unknown", async () => {
    const el = await mount();
    el.bootstrap = bootstrapFixture();
    await el.updateComplete;
    const t = text(el);
    expect(t).toContain("CPU —");
    expect(t).toContain("admits —");
    const titles = [...(el.shadowRoot?.querySelectorAll(".r [title]") ?? [])].map((e) => e.getAttribute("title"));
    expect(titles).toEqual([`${CPU_UNKNOWN} (10 cores)`, ADMITS_UNKNOWN]);
    el.remove();
  });

  it("shows_unavailable_when_bootstrap_failed", async () => {
    const el = await mount();
    el.error = { code: "RuntimeUnavailable", message: "no helper" };
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-button.rt")?.textContent?.trim()).toBe("Unavailable");
    expect(el.shadowRoot?.querySelector(".rt .dot")?.className).toBe("dot e");
    el.remove();
  });

  it("flags_an_incompatible_runtime", async () => {
    const el = await mount();
    el.bootstrap = bootstrapFixture({ protocol_version: "2.1.0", compatible: false });
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-button.rt")?.textContent?.trim()).toBe("Incompatible");
    expect(el.shadowRoot?.querySelector(".rt .dot")?.className).toBe("dot w");
    el.remove();
  });

  it("the_chip_follows_the_runtime_state_and_opens_runtime_and_storage", async () => {
    const el = await mount();
    el.bootstrap = bootstrapFixture();
    const chip = () => el.shadowRoot?.querySelector<HTMLElement>("nsb-button.rt");
    const cases: [RuntimeState, string, string][] = [
      [{ kind: "Starting" }, "Starting", "dot i"],
      [{ kind: "Running" }, "Running", "dot "],
      [{ kind: "Restarting", attempt: 2 }, "Restarting", "dot w"],
      [{ kind: "NeedsAttention", reason: "x", log_line: null }, "Needs attention", "dot e"]
    ];
    for (const [state, label, dot] of cases) {
      el.runtimeState = state;
      await el.updateComplete;
      expect(chip()?.textContent?.trim()).toBe(label);
      expect(chip()?.querySelector(".dot")?.className).toBe(dot);
    }
    // The last known version stays next to the chip while it restarts.
    expect(text(el)).toContain("runtime 0.3.0 · protocol 1.0");
    const opened: unknown[] = [];
    const on = (e: Event) => opened.push((e as CustomEvent).detail);
    window.addEventListener(OPEN_SETTINGS_EVENT, on);
    chip()?.click();
    window.removeEventListener(OPEN_SETTINGS_EVENT, on);
    expect(opened).toEqual(["storage"]);
    el.remove();
  });
});

describe("nsb-statusbar running count", () => {
  it("shows_running_sandboxes_once_known", async () => {
    const el = await mount();
    el.bootstrap = bootstrapFixture();
    await el.updateComplete;
    expect(text(el)).not.toContain("running");
    el.running = 3;
    await el.updateComplete;
    expect(text(el)).toContain("3 running");
    expect(text(el)).not.toContain("starting");
    el.starting = 1;
    await el.updateComplete;
    expect(text(el)).toContain("3 running · 1 starting");
    el.remove();
  });
});
