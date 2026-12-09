import { describe, expect, it, vi } from "vitest";
import type { ImportEntry } from "../src/ipc/bindings/ImportEntry";
import type { ImportEvent } from "../src/ipc/bindings/ImportEvent";
import type { ImportPreview } from "../src/ipc/bindings/ImportPreview";
import type { ImportResult } from "../src/ipc/bindings/ImportResult";

const ipc = vi.hoisted(() => ({
  previews: [] as [string, boolean][],
  applies: [] as [string, boolean, string[]][],
  preview: null as unknown as (force: boolean) => ImportPreview
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    importPreview: async (path: string, force: boolean) => {
      ipc.previews.push([path, force]);
      return ipc.preview(force);
    },
    importApply: async (path: string, force: boolean, selected: string[], onEvent: (ev: ImportEvent) => void) => {
      ipc.applies.push([path, force, selected]);
      const rows: ImportResult[] = selected.map((name) =>
        name === "db"
          ? { name, outcome: "failed", detail: "timed out waiting for sandbox to start (the supervisor was stopped)", pane_id: null }
          : { name, outcome: "created", detail: "claude", pane_id: 7 }
      );
      for (const r of rows) {
        onEvent({ kind: "Applying", name: r.name });
        onEvent({ kind: "Done", result: r });
      }
      return rows;
    }
  };
});

const { NsbImportSheet } = await import("../src/components/nsb-import-sheet");
const { actionLabel, applyCommand, entryExtras, entryResources, isManifestPath, shellQuote } = await import("../src/import");

function entry(name: string, over: Partial<ImportEntry> = {}): ImportEntry {
  return {
    key: name,
    name,
    agent: "claude",
    image: "claude",
    model: "claude-opus-4",
    interactive: true,
    auto_mode: false,
    project: "/p/proj",
    cpus: 4,
    memory_mb: 8192,
    mcp: 2,
    skills: 1,
    env_keys: ["ANTHROPIC_API_KEY", "GITHUB_TOKEN"],
    mounts: [],
    existing: null,
    action: "create",
    error: null,
    ...over
  };
}

function preview(entries: ImportEntry[]): ImportPreview {
  return { file: "/p/sandbox.yml", dir: "/p", entries, error: null, can_apply: entries.every((e) => e.error === null) };
}

async function mount(p: (force: boolean) => ImportPreview) {
  ipc.preview = p;
  ipc.previews = [];
  ipc.applies = [];
  const el = document.createElement("nsb-import-sheet") as InstanceType<typeof NsbImportSheet>;
  el.path = "/p";
  document.body.append(el);
  await vi.waitFor(() => expect(el.preview).not.toBeNull());
  await el.updateComplete;
  return el;
}

const text = (el: HTMLElement) => el.shadowRoot?.textContent?.replace(/\s+/g, " ") ?? "";
const buttons = (el: HTMLElement) => [...(el.shadowRoot?.querySelectorAll("footer button") ?? [])] as HTMLButtonElement[];

describe("import sheet helpers", () => {
  it("formats_entries_and_the_apply_line", () => {
    expect(isManifestPath("/x/sandbox.YAML")).toBe(true);
    expect(isManifestPath("/x/notes.md")).toBe(false);
    expect(actionLabel("unchanged")).toBe("skip · unchanged");
    expect(entryResources(entry("a", { memory_mb: 2560 }))).toBe("4 vCPU · 2.5 GB");
    expect(entryExtras(entry("a", { mcp: 0, skills: 3 }))).toBe("3 skills");
    expect(entryExtras(entry("a", { mcp: 0, skills: 0 }))).toBeNull();
    expect(shellQuote("/a b/it's.yml")).toBe("'/a b/it'\\''s.yml'");
    expect(applyCommand("/p/sandbox.yml", false, ["a", "b"], ["a", "b"])).toBe("nanosb apply -f /p/sandbox.yml");
    expect(applyCommand("/p/sandbox.yml", true, ["b"], ["a", "b"])).toBe("nanosb apply -f /p/sandbox.yml --force --sandbox b");
    expect(applyCommand("/p/sandbox.yml", false, ["a", "b"], ["a", "b", "c"])).toBeNull();
  });
});

describe("nsb-import-sheet", () => {
  it("previews_entries_with_key_names_conflicts_and_errors", async () => {
    const el = await mount(() =>
      preview([
        entry("web"),
        entry("db", { agent: null, image: "postgres", model: null, existing: "running", action: "recreate", env_keys: [] }),
        entry("broken", { action: null, error: "Sandbox 'broken': 'prompt' is required when 'auto_mode' is true" })
      ])
    );
    expect(ipc.previews).toEqual([["/p", false]]);
    const t = text(el);
    expect(t).toContain("Import sandbox.yml");
    expect(t).toContain("/p/sandbox.yml · 3 sandboxes");
    expect(t).toContain("claude · claude-opus-4");
    expect(t).toContain("4 vCPU · 8 GB");
    expect(t).toContain("2 MCP · 1 skill");
    expect(t).toContain("ANTHROPIC_API_KEY");
    expect(t).toContain("running");
    expect(t).toContain("recreate");
    expect(t).toContain("'prompt' is required");
    // An invalid entry cannot be selected and blocks Apply (nanosb apply refuses the file).
    const boxes = [...(el.shadowRoot?.querySelectorAll<HTMLInputElement>(".entry input") ?? [])];
    expect(boxes.map((b) => [b.checked, b.disabled])).toEqual([
      [true, false],
      [false, false],
      [false, true]
    ]);
    expect(t).toContain("recreate — stops the running sandbox");
    const [, apply] = buttons(el);
    expect(apply.disabled).toBe(true);
    expect(t).toContain("nanosb apply refuses the whole file");
    el.remove();
  });

  it("recreate_entries_are_not_preselected", async () => {
    const el = await mount((force) =>
      preview([
        entry("new"),
        entry("live", { existing: "running", action: force ? "recreate" : "unchanged" }),
        entry("changed", { existing: "running", action: "recreate" }),
        entry("old", { existing: "stopped", action: "recreate" })
      ])
    );
    const checked = () => [...(el.shadowRoot?.querySelectorAll<HTMLInputElement>(".entry input") ?? [])].map((b) => b.checked);
    expect(checked()).toEqual([true, true, false, false]);
    expect(el.selected).toEqual(["new", "live"]);
    const chip = el.shadowRoot?.querySelectorAll(".entry")[2]?.querySelector(".chip.recreate");
    expect(chip?.textContent).toBe("recreate — stops the running sandbox");
    expect(el.shadowRoot?.querySelectorAll(".entry")[3]?.querySelector(".chip.recreate")?.textContent).toBe("recreate");

    // --force turns "live" into a recreate: it is unticked unless the user ticks it.
    const force = el.shadowRoot?.querySelector<HTMLInputElement>(".opts input");
    force!.checked = true;
    force!.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(el.selected).toEqual(["new"]));
    const changed = el.shadowRoot?.querySelectorAll<HTMLInputElement>(".entry input")[2];
    changed!.checked = true;
    changed!.dispatchEvent(new Event("change"));
    await el.updateComplete;
    expect(el.selected).toEqual(["new", "changed"]);
    // An explicit tick survives a reload.
    force!.checked = false;
    force!.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(el.selected).toEqual(["new", "live", "changed"]));
    el.remove();
  });

  it("force_reloads_the_preview_and_changes_the_line", async () => {
    const el = await mount((force) => preview([entry("web", { existing: "running", action: force ? "recreate" : "unchanged" })]));
    expect(text(el)).toContain("skip · unchanged");
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toBe("$ nanosb apply -f /p/sandbox.yml");
    const force = el.shadowRoot?.querySelector<HTMLInputElement>(".opts input");
    expect(force?.checked).toBe(false);
    force!.checked = true;
    force!.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(text(el)).toContain("recreate"));
    expect(ipc.previews.at(-1)).toEqual(["/p", true]);
    // Now a recreate: unticked until the user ticks it.
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toBe("Select a sandbox to apply.");
    const box = el.shadowRoot?.querySelector<HTMLInputElement>(".entry input");
    box!.checked = true;
    box!.dispatchEvent(new Event("change"));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toBe("$ nanosb apply -f /p/sandbox.yml --force");
    el.remove();
  });

  it("applies_the_selection_and_shows_a_row_per_entry", async () => {
    const el = await mount(() => preview([entry("web"), entry("db"), entry("cache")]));
    // Deselect one: only the others are applied.
    const cache = el.shadowRoot?.querySelectorAll<HTMLInputElement>(".entry input")[2];
    cache!.checked = false;
    cache!.dispatchEvent(new Event("change"));
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toContain("No single nanosb apply line");
    const [, apply] = buttons(el);
    expect(apply.textContent?.trim()).toBe("Apply 2 sandboxes");
    apply.click();
    await vi.waitFor(() => expect(el.phase).toBe("done"));
    await el.updateComplete;
    expect(ipc.applies).toEqual([["/p/sandbox.yml", false, ["web", "db"]]]);
    const t = text(el);
    // Outcome chips: a check or x icon (SVG) before the outcome.
    const chips = [...(el.shadowRoot?.querySelectorAll(".side .chip") ?? [])].map((c) => [c.querySelector("svg.i")?.innerHTML.includes("path") ?? false, c.textContent?.trim()]);
    expect(chips).toEqual([
      [true, "created"],
      [true, "failed"],
      [false, "create"]
    ]);
    expect(t).toContain("timed out waiting for sandbox to start (the supervisor was stopped)");
    expect(t).toContain("1 created · 1 failed");
    expect(buttons(el).map((b) => b.textContent?.trim())).toEqual(["Done"]);
    const closed = vi.fn();
    el.addEventListener("nsb-close", closed);
    buttons(el)[0].click();
    expect(closed).toHaveBeenCalledOnce();
    el.remove();
  });

  it("shows_a_file_level_error", async () => {
    const el = await mount(() => ({ file: "/p/sandbox.yml", dir: "/p", entries: [], error: "Failed to parse sandbox.yml: unknown field `imagee`", can_apply: false }));
    expect(text(el)).toContain("unknown field `imagee`");
    expect(el.shadowRoot?.querySelector(".list")).toBeNull();
    expect(buttons(el)[1].disabled).toBe(true);
    el.remove();
  });
});
