import { describe, expect, it } from "vitest";
import "../src/components/nsb-statusbar";
import type { NsbStatusbar } from "../src/components/nsb-statusbar";
import { bootstrapFixture } from "./fixtures";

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
    expect(t).toContain("runtime 0.3.0 · protocol 1.0.0");
    expect(t).toContain("CPU 10 cores");
    expect(t).toContain("RAM 8.0/16.0 GB");
    expect(t).toContain("connected");
    el.remove();
  });

  it("shows_unavailable_when_bootstrap_failed", async () => {
    const el = await mount();
    el.error = { code: "RuntimeUnavailable", message: "no helper" };
    await el.updateComplete;
    expect(text(el)).toContain("runtime unavailable");
    el.remove();
  });

  it("flags_an_incompatible_runtime", async () => {
    const el = await mount();
    el.bootstrap = bootstrapFixture({ protocol_version: "2.1.0", compatible: false });
    await el.updateComplete;
    expect(text(el)).toContain("incompatible");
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
    el.remove();
  });
});
