import { describe, expect, it, vi } from "vitest";
import { bootstrapFixture } from "./fixtures";
import type { ApiError } from "../src/ipc/bindings/ApiError";
import type { AppBootstrap } from "../src/ipc/bindings/AppBootstrap";

const boot = vi.hoisted(() => ({
  next: null as AppBootstrap | null,
  error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } as ApiError
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    appBootstrap: async () => {
      if (!boot.next) throw boot.error;
      return boot.next;
    },
    onRuntime: async () => () => {}
  };
});

const { NsbShell } = await import("../src/components/nsb-shell");

async function mount(): Promise<InstanceType<typeof NsbShell>> {
  const el = document.createElement("nsb-shell") as InstanceType<typeof NsbShell>;
  document.body.append(el);
  await el.load();
  await el.updateComplete;
  return el;
}

function text(el: HTMLElement): string {
  return (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
}

describe("nsb-shell", () => {
  it("shows_incompatible_banner", async () => {
    boot.next = bootstrapFixture({ runtime_version: "2.1.4", protocol_version: "2.1.0", compatible: false });
    const el = await mount();
    expect(text(el)).toContain(
      "Runtime 2.1 is incompatible with this app (needs protocol 1.x). Update Nanosandbox."
    );
    el.remove();
  });

  it("shows_incompatible_banner_when_helper_refuses_hello", async () => {
    boot.next = null;
    boot.error = { code: "RuntimeIncompatible", message: "refused" };
    const el = await mount();
    expect(text(el)).toContain("The running runtime is incompatible with this app (needs protocol 1.x).");
    el.remove();
  });

  it("shows_unavailable_banner_with_retry", async () => {
    boot.next = null;
    boot.error = { code: "RuntimeUnavailable", message: "no helper on helper.sock" };
    const el = await mount();
    expect(text(el)).toContain("Runtime unavailable: no helper on helper.sock");
    boot.next = bootstrapFixture();
    el.shadowRoot?.querySelector<HTMLButtonElement>(".banner button")?.click();
    await vi.waitFor(() => expect(el.error).toBeNull());
    await el.updateComplete;
    expect(text(el)).not.toContain("Runtime unavailable");
    el.remove();
  });

  it("navigates_via_the_rail", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    const rail = el.shadowRoot?.querySelector("nsb-rail");
    rail?.shadowRoot?.querySelector<HTMLButtonElement>('button[title="Sandboxes"]')?.click();
    await el.updateComplete;
    expect(el.view).toBe("sandboxes");
    el.remove();
  });
});
