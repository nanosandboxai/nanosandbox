import { describe, expect, it, vi } from "vitest";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";

const ipc = vi.hoisted(() => ({
  actions: [] as [string, string][],
  pruned: 0
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    sandboxAction: async (name: string, action: string) => {
      ipc.actions.push([name, action]);
    },
    sandboxesPruneStopped: async () => {
      ipc.pruned += 1;
      return { removed: ["old"], failed: [] };
    }
  };
});

const { NsbSandboxes } = await import("../src/components/nsb-sandboxes");
const { applyPatch, filterRows, runningCount } = await import("../src/sandboxes");

function row(name: string, state: SandboxRow["state"], over: Partial<SandboxRow> = {}): SandboxRow {
  return {
    name,
    image: "node:22-alpine",
    agent: null,
    model: null,
    state,
    exit_code: null,
    ports: [],
    project: null,
    branch: null,
    started_at_ms: null,
    labels: {},
    ...over
  };
}

async function mount(rows: SandboxRow[], capabilities: string[] = ["lifecycle"]) {
  const el = document.createElement("nsb-sandboxes") as InstanceType<typeof NsbSandboxes>;
  el.rows = rows;
  el.capabilities = capabilities;
  document.body.append(el);
  await el.updateComplete;
  return el;
}

function names(el: HTMLElement): string[] {
  return [...(el.shadowRoot?.querySelectorAll("tbody tr td:first-child b") ?? [])].map((b) => b.textContent ?? "");
}

function click(el: HTMLElement, selector: string, text?: string): void {
  const nodes = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(selector) ?? [])];
  const node = text ? nodes.find((n) => n.textContent?.trim() === text) : nodes[0];
  if (!node) throw new Error(`no ${selector} ${text ?? ""}`);
  node.click();
}

describe("nsb-sandboxes", () => {
  it("applies_patch_and_filters", async () => {
    const el = await mount([
      row("claude-a", "running", { agent: "claude", model: "opus-4" }),
      row("web", "running"),
      row("old", "stopped", { exit_code: 0 })
    ]);
    expect(names(el)).toEqual(["claude-a", "web", "old"]); // backend order

    // Patch: web stops, a new agent appears, old disappears.
    el.applyPatch({
      upserted: [row("web", "stopped", { exit_code: 1 }), row("goose-b", "starting", { agent: "goose" })],
      removed: ["old"]
    });
    await el.updateComplete;
    expect(names(el)).toEqual(["claude-a", "goose-b", "web"]);

    el.filter = "running";
    await el.updateComplete;
    expect(names(el)).toEqual(["claude-a"]);

    el.filter = "stopped";
    await el.updateComplete;
    expect(names(el)).toEqual(["web"]);

    el.filter = "agents";
    await el.updateComplete;
    expect(names(el)).toEqual(["claude-a", "goose-b"]);

    el.filter = "all";
    el.query = "GOOSE";
    await el.updateComplete;
    expect(names(el)).toEqual(["goose-b"]);
    expect(el.shadowRoot?.textContent).toContain("3 total · 1 running");
    el.remove();
  });

  it("pure_helpers_match_the_component", () => {
    const a = [row("b", "running"), row("a", "error")];
    const next = applyPatch(a, { upserted: [row("c", "paused")], removed: ["b"] });
    expect(next.map((r) => r.name)).toEqual(["a", "c"]);
    expect(runningCount(a)).toBe(1);
    expect(filterRows(a, "stopped", "").map((r) => r.name)).toEqual(["a"]);
    const labelled = [row("x", "running", { labels: { team: "sdk" } })];
    expect(filterRows(labelled, "all", "team=sdk")).toHaveLength(1);
  });

  it("emits_visible_running_names_for_metrics", async () => {
    const el = document.createElement("nsb-sandboxes") as InstanceType<typeof NsbSandboxes>;
    const seen: string[][] = [];
    el.addEventListener("nsb-visible-names", (e) => seen.push((e as CustomEvent<string[]>).detail));
    el.rows = [row("a", "running"), row("b", "stopped"), row("c", "running")];
    document.body.append(el);
    await el.updateComplete;
    expect(seen.at(-1)).toEqual(["a", "c"]);
    el.filter = "stopped";
    await el.updateComplete;
    expect(seen.at(-1)).toEqual([]);
    el.remove();
  });

  it("confirms_before_kill_and_hides_unsupported_actions", async () => {
    ipc.actions.length = 0;
    const el = await mount([row("a", "running")], ["lifecycle"]);
    const labels = [...(el.shadowRoot?.querySelectorAll(".rowact button") ?? [])].map((b) => b.textContent?.trim());
    expect(labels).toEqual(["Stop", "Kill"]);

    click(el, ".rowact button", "Kill");
    await el.updateComplete;
    expect(el.shadowRoot?.textContent).toContain("Kill a?");
    expect(ipc.actions).toEqual([]);
    click(el, ".dialog .btn.danger");
    await vi.waitFor(() => expect(ipc.actions).toEqual([["a", "kill"]]));

    // Stop needs no confirmation.
    click(el, ".rowact button", "Stop");
    await vi.waitFor(() => expect(ipc.actions).toContainEqual(["a", "stop"]));
    el.remove();

    const full = await mount([row("a", "running")], ["lifecycle", "pause"]);
    const withPause = [...(full.shadowRoot?.querySelectorAll(".rowact button") ?? [])].map((b) => b.textContent?.trim());
    expect(withPause).toEqual(["Stop", "Pause", "Kill"]);
    full.remove();
  });

  it("prunes_after_confirmation", async () => {
    ipc.pruned = 0;
    const el = await mount([row("a", "running"), row("old", "stopped")]);
    click(el, ".pagehead .btn", "Prune stopped");
    await el.updateComplete;
    expect(el.shadowRoot?.textContent).toContain("1 stopped sandbox is removed");
    expect(ipc.pruned).toBe(0);
    click(el, ".dialog .btn.danger");
    await vi.waitFor(() => expect(ipc.pruned).toBe(1));
    el.remove();
  });

  it("opens_the_overview_drawer_for_the_selected_row", async () => {
    const el = await mount([row("claude-a", "running", { agent: "claude", model: "opus-4", branch: "nanosb/a3f9c1" })]);
    el.metrics = { "claude-a": { name: "claude-a", cpu_pct: 12.4, mem_bytes: 812 * 1024 ** 2, disk_bytes: 2 * 1024 ** 3 } };
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await (drawer as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    const t = (drawer?.shadowRoot?.textContent ?? "").replace(/\s+/g, " ");
    expect(t).toContain("claude-a");
    expect(t).toContain("claude · opus-4 · nanosb/a3f9c1");
    expect(t).toContain("12%");
    expect(t).toContain("812 MB");
    expect(t).toContain("2.0 GB");
    const open = drawer?.shadowRoot?.querySelector<HTMLButtonElement>("button.primary");
    expect(open?.disabled).toBe(false);
    const opened: string[] = [];
    el.addEventListener("nsb-open-terminal", (e) => opened.push((e as CustomEvent<{ name: string }>).detail.name));
    open?.click();
    expect(opened).toEqual(["claude-a"]);
    el.remove();
  });

  it("disables_open_terminal_for_a_stopped_sandbox", async () => {
    const el = await mount([row("old", "stopped")]);
    click(el, "tbody tr");
    await el.updateComplete;
    const drawer = el.shadowRoot?.querySelector("nsb-sandbox-drawer");
    await (drawer as unknown as { updateComplete: Promise<boolean> }).updateComplete;
    expect(drawer?.shadowRoot?.querySelector<HTMLButtonElement>("button.primary")?.disabled).toBe(true);
    el.remove();
  });
});
