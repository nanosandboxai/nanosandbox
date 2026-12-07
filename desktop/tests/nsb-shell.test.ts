import { describe, expect, it, vi } from "vitest";
import { bootstrapFixture } from "./fixtures";
import type { ApiError } from "../src/ipc/bindings/ApiError";
import type { AppBootstrap } from "../src/ipc/bindings/AppBootstrap";

const boot = vi.hoisted(() => ({
  next: null as AppBootstrap | null,
  error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } as ApiError,
  listError: null as ApiError | null,
  visibilityError: null as ApiError | null
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    appBootstrap: async () => {
      if (!boot.next) throw boot.error;
      return boot.next;
    },
    onRuntime: async () => () => {},
    sandboxesList: async () => {
      if (boot.listError) throw boot.listError;
      return [];
    },
    viewVisibility: async () => {
      if (boot.visibilityError) throw boot.visibilityError;
    }
  };
});

// The terminal pane has its own tests (nsb-terminal.test.ts); here it is a
// placeholder so the shell's Workspace wiring can be checked without xterm.
vi.mock("../src/components/nsb-pane", () => {
  class FakePane extends HTMLElement {
    sandbox = "";
  }
  customElements.define("nsb-pane", FakePane);
  return { NsbPane: FakePane };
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

  it("shows_a_banner_when_loading_sandboxes_fails_and_retries", async () => {
    boot.next = bootstrapFixture();
    boot.listError = { code: "Internal", message: "list exploded" };
    const el = await mount();
    await vi.waitFor(() => expect(el.sandboxesError?.message).toBe("list exploded"));
    await el.updateComplete;
    expect(text(el)).toContain("Could not load sandboxes: list exploded");
    boot.listError = null;
    el.shadowRoot?.querySelector<HTMLButtonElement>(".banner button")?.click();
    await vi.waitFor(() => expect(el.sandboxesError).toBeNull());
    await el.updateComplete;
    expect(text(el)).not.toContain("Could not load sandboxes");
    el.remove();
  });

  it("warns_when_the_visibility_report_fails", async () => {
    boot.next = bootstrapFixture();
    boot.visibilityError = { code: "Internal", message: "no backend" };
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const el = await mount();
    await vi.waitFor(() => expect(warn).toHaveBeenCalledWith(expect.stringContaining("view_visibility(workspace, true) failed: no backend")));
    warn.mockRestore();
    boot.visibilityError = null;
    el.remove();
  });

  it("opens_a_full_size_terminal_in_the_workspace_and_closes_it", async () => {
    boot.next = bootstrapFixture();
    const el = await mount();
    el.view = "sandboxes";
    await el.updateComplete;
    el.shadowRoot
      ?.querySelector("nsb-sandboxes")
      ?.dispatchEvent(new CustomEvent("nsb-open-terminal", { detail: { name: "claude-a" }, bubbles: true, composed: true }));
    await el.updateComplete;
    expect(el.view).toBe("workspace");
    const pane = el.shadowRoot?.querySelector("nsb-pane") as (HTMLElement & { sandbox: string }) | null;
    expect(pane?.sandbox).toBe("claude-a");
    expect(el.shadowRoot?.querySelector("main")?.classList.contains("fill")).toBe(true);
    pane?.dispatchEvent(new CustomEvent("nsb-close", { bubbles: true, composed: true }));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-pane")).toBeNull();
    expect(text(el)).toContain("No agents yet");
    el.remove();
  });
});
