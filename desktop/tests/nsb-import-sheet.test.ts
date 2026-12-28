import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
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
          ? { name, outcome: "failed", detail: "timed out waiting for sandbox to start (the supervisor was stopped)", pane_id: null, skill_problems: [] }
          : { name, outcome: "created", detail: "claude", pane_id: 7, skill_problems: name === "skilled" ? ["Unknown skill: web-research", "broken: Not in the catalog: broken"] : [] }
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
const { noticeStore } = await import("../src/notices");
const { actionLabel, applyCommand, entryExtras, entryResources, isManifestPath } = await import("../src/import");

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
    notice: null,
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
/** Click a kit checkbox (toggles it and fires its change). */
const click = (box: NsbCheckbox) => box.shadowRoot?.querySelector<HTMLElement>('[role="checkbox"]')?.click();
const buttons = (el: HTMLElement) => [...(el.shadowRoot?.querySelectorAll("footer button") ?? [])] as HTMLButtonElement[];

describe("import sheet helpers", () => {
  it("formats_entries_and_the_apply_line", () => {
    expect(isManifestPath("/x/sandbox.YAML")).toBe(true);
    expect(isManifestPath("/x/notes.md")).toBe(false);
    expect(actionLabel("unchanged")).toBe("skip · unchanged");
    expect(entryResources(entry("a", { memory_mb: 2560 }))).toBe("4 vCPU · 2.5 GB");
    expect(entryExtras(entry("a", { mcp: 0, skills: 3 }))).toBe("3 skills");
    expect(entryExtras(entry("a", { mcp: 0, skills: 0 }))).toBeNull();
    expect(applyCommand("/a b/it's.yml", false, ["my box"], ["a", "my box"])).toBe("nanosb apply -f '/a b/it'\\''s.yml' --sandbox 'my box'");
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
    const boxes = [...(el.shadowRoot?.querySelectorAll<NsbCheckbox>(".entry nsb-checkbox") ?? [])];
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

  it("says_where_a_sandbox_will_work_before_apply", async () => {
    const notice = "/p/proj is no git repository, so the sandbox works in the folder itself";
    const el = await mount(() =>
      preview([entry("web", { notice }), entry("same", { notice, existing: "running", action: "unchanged" }), entry("db")])
    );
    const warnings = [...(el.shadowRoot?.querySelectorAll(".entry") ?? [])].map((e) => e.querySelector(".warn")?.textContent ?? null);
    // Also of one that is skipped: it stays where it is.
    expect(warnings).toEqual([notice, notice, null]);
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
    const checked = () => [...(el.shadowRoot?.querySelectorAll<NsbCheckbox>(".entry nsb-checkbox") ?? [])].map((b) => b.checked);
    expect(checked()).toEqual([true, true, false, false]);
    expect(el.selected).toEqual(["new", "live"]);
    const chip = el.shadowRoot?.querySelectorAll(".entry")[2]?.querySelector(".chip.recreate");
    expect(chip?.textContent).toBe("recreate — stops the running sandbox");
    expect(el.shadowRoot?.querySelectorAll(".entry")[3]?.querySelector(".chip.recreate")?.textContent).toBe("recreate");

    // --force turns "live" into a recreate: it is unticked unless the user ticks it.
    const force = el.shadowRoot?.querySelector<NsbCheckbox>(".opts nsb-checkbox");
    click(force!);
    await vi.waitFor(() => expect(el.selected).toEqual(["new"]));
    const changed = el.shadowRoot?.querySelectorAll<NsbCheckbox>(".entry nsb-checkbox")[2];
    click(changed!);
    await el.updateComplete;
    expect(el.selected).toEqual(["new", "changed"]);
    // An explicit tick survives a reload.
    click(force!);
    await vi.waitFor(() => expect(el.selected).toEqual(["new", "live", "changed"]));
    el.remove();
  });

  it("force_reloads_the_preview_and_changes_the_line", async () => {
    const el = await mount((force) => preview([entry("web", { existing: "running", action: force ? "recreate" : "unchanged" })]));
    expect(text(el)).toContain("skip · unchanged");
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toBe("$ nanosb apply -f /p/sandbox.yml");
    const force = el.shadowRoot?.querySelector<NsbCheckbox>(".opts nsb-checkbox");
    expect(force?.checked).toBe(false);
    click(force!);
    await vi.waitFor(() => expect(text(el)).toContain("recreate"));
    expect(ipc.previews.at(-1)).toEqual(["/p", true]);
    // Now a recreate: unticked until the user ticks it.
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toBe("Select a sandbox to apply.");
    const box = el.shadowRoot?.querySelector<NsbCheckbox>(".entry nsb-checkbox");
    click(box!);
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".cmdline")?.textContent).toBe("$ nanosb apply -f /p/sandbox.yml --force");
    el.remove();
  });

  it("applies_the_selection_and_shows_a_row_per_entry", async () => {
    const el = await mount(() => preview([entry("web"), entry("db"), entry("cache")]));
    // Deselect one: only the others are applied.
    const cache = el.shadowRoot?.querySelectorAll<NsbCheckbox>(".entry nsb-checkbox")[2];
    click(cache!);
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

  it("lists_skills_it_did_not_get_in_the_result", async () => {
    noticeStore.reset();
    const el = await mount(() => preview([entry("skilled", { skills: 3 }), entry("web")]));
    buttons(el)[1].click();
    await vi.waitFor(() => expect(el.phase).toBe("done"));
    await el.updateComplete;
    const row = el.shadowRoot?.querySelectorAll(".entry")[0];
    expect(row?.querySelector(".warn")?.textContent).toContain("Unknown skill: web-research");
    expect(row?.textContent).toContain("broken: Not in the catalog: broken");
    expect(el.shadowRoot?.querySelectorAll(".entry")[1]?.querySelector(".warn")).toBeNull();
    // The import itself succeeded; one notification names what is missing,
    // once the sheet closes (never over its Done button).
    expect(text(el)).toContain("2 created");
    expect(noticeStore.items).toHaveLength(0);
    buttons(el)[0].click();
    const notes = noticeStore.items;
    expect(notes).toHaveLength(1);
    expect(notes[0].tone).toBe("warning");
    expect(notes[0].title).toBe("2 skills were not added");
    expect(notes[0].detail).toContain("skilled: Unknown skill: web-research");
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
