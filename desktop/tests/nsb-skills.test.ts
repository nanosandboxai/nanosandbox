// The Skills page (nsb-skills), its Add skills sheet (nsb-skill-add-sheet)
// and its editor (nsb-skill-dialog), on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { CatalogItem } from "../src/ipc/bindings/CatalogItem";
import type { CatalogSourceEntry } from "../src/ipc/bindings/CatalogSourceEntry";
import type { SkillDetail } from "../src/ipc/bindings/SkillDetail";
import type { SkillEntry } from "../src/ipc/bindings/SkillEntry";
import type { SkillInput } from "../src/ipc/bindings/SkillInput";
import { clearIpc, stubIpc } from "./support/ipc";

const { noticeStore } = await import("../src/notices");
const { addLabel } = await import("../src/skills");
await import("../src/components/nsb-skills");
await import("../src/components/nsb-skill-add-sheet");
await import("../src/components/nsb-skill-dialog");

function skill(p: Partial<SkillEntry> & { id: string; name: string }): SkillEntry {
  return { description: `${p.name} skill`, source: { kind: "custom", from: null }, default: false, content_hash: "h", changed_ms: 0, ...p };
}

const SKILLS: SkillEntry[] = [
  skill({ id: "s1", name: "code-review", source: { kind: "catalog", catalog: "nanosandbox", url: null }, default: true }),
  skill({ id: "s2", name: "k8s-debug", source: { kind: "catalog", catalog: "gone-team", url: null } }),
  skill({ id: "s3", name: "release-notes" })
];

function source(id: string, name: string, builtin = true): CatalogSourceEntry {
  return { id, name, url: `https://${id}.example/skills.json`, base_url: null, enabled: true, builtin, count: 2, last_error: null, fetched_ms: 1 };
}
const CATALOGS: CatalogSourceEntry[] = [source("nanosandbox", "Nanosandbox"), source("public", "Public")];

function item(name: string, src: CatalogSourceEntry, installed: string | null = null): CatalogItem {
  return { name, description: `${name} from ${src.name}`, tags: [], source_id: src.id, source_name: src.name, installed_id: installed, update_available: false };
}
const ITEMS: CatalogItem[] = [item("code-review", CATALOGS[0], "s1"), item("brainstorming", CATALOGS[0]), item("docx", CATALOGS[1]), item("pdf", CATALOGS[1])];

/** The stubbed commands, recording each call's args. */
function stub(extra: Record<string, (args: Record<string, unknown>) => unknown> = {}) {
  const calls: [string, Record<string, unknown>][] = [];
  const handlers: Record<string, (args: Record<string, unknown>) => unknown> = {
    skills_list: () => SKILLS,
    skill_catalogs: () => CATALOGS,
    skills_catalog: () => ({ items: ITEMS, fetched_ms: 1, offline: false }),
    skill_set_default: (a) => ({ ...SKILLS.find((s) => s.id === a.id)!, default: a.on as boolean }),
    skills_import_scan: () => [{ path: "/x/sql-style/SKILL.md", name: "sql-style", error: null }, { path: "/x/bad/SKILL.md", name: "bad", error: "No frontmatter" }],
    "plugin:dialog|open": () => "/x",
    ...extra
  };
  const wrapped = Object.fromEntries(
    Object.entries(handlers).map(([cmd, h]) => [
      cmd,
      (a: Record<string, unknown>) => {
        calls.push([cmd, a]);
        return h(a);
      }
    ])
  );
  stubIpc(wrapped);
  return calls;
}

async function settle(el: HTMLElement & { updateComplete: Promise<unknown> }): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

const q = <T extends Element>(el: Element, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
const qa = <T extends Element>(el: Element, sel: string) => [...(el.shadowRoot?.querySelectorAll<T>(sel) ?? [])];
const text = (el: Element | null | undefined) => (el?.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
});

describe("addLabel", () => {
  it("says how many skills the sheet adds", () => {
    expect(addLabel(0)).toBe("Add skills");
    expect(addLabel(1)).toBe("Add skill");
    expect(addLabel(3)).toBe("Add 3 skills");
  });
});

describe("nsb-skill-add-sheet", () => {
  async function openSheet() {
    const el = document.createElement("nsb-skill-add-sheet");
    document.body.append(el);
    await el.show();
    await settle(el);
    return el;
  }

  async function tab(el: HTMLElement & { updateComplete: Promise<unknown> }, value: string) {
    q(el, "nsb-tabs")!.dispatchEvent(new CustomEvent("change", { detail: { value } }));
    await settle(el);
  }

  async function tick(el: HTMLElement & { updateComplete: Promise<unknown> }, key: string) {
    const box = q(el, `.item[data-key="${key}"] nsb-checkbox`);
    if (!box) throw new Error(`no row ${key}`);
    // As the kit does: `change` bubbles and is composed (it reaches nsb-tabs).
    box.dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
    await settle(el);
  }

  const addButton = (el: Element) => q<HTMLElement>(el, "nsb-button.add")!;

  it("keeps_ticks_across_tabs_and_labels_the_button_add_3_skills", async () => {
    stub();
    const el = await openSheet();
    expect(addButton(el).hasAttribute("disabled")).toBe(true);
    await tab(el, "catalog");
    await tick(el, "catalog:nanosandbox/brainstorming");
    await tick(el, "catalog:public/docx");
    expect(addButton(el).textContent?.trim()).toBe("Add 2 skills");
    await tab(el, "import");
    await q<HTMLElement>(el, "nsb-button.choose-folder")!.click();
    await settle(el);
    await tick(el, "file:/x/sql-style/SKILL.md");
    // Back on Catalog the two ticks are still there.
    await tab(el, "catalog");
    expect(q<HTMLElement & { checked: boolean }>(el, '.item[data-key="catalog:public/docx"] nsb-checkbox')!.checked).toBe(true);
    expect(addButton(el).textContent?.trim()).toBe("Add 3 skills");
    expect(addButton(el).hasAttribute("disabled")).toBe(false);
    // A search hides rows but keeps the ticks.
    el.query = "pdf";
    await settle(el);
    expect(addButton(el).textContent?.trim()).toBe("Add 3 skills");
  });

  it("installed_rows_and_failed_import_candidates_are_not_checkable", async () => {
    stub();
    const el = await openSheet();
    await tab(el, "catalog");
    const row = q(el, '.item[data-key="catalog:nanosandbox/code-review"]')!;
    expect(row.textContent).toContain("Installed");
    expect(row.querySelector("nsb-checkbox")!.hasAttribute("disabled")).toBe(true);
    await tab(el, "import");
    await q<HTMLElement>(el, "nsb-button.choose-folder")!.click();
    await settle(el);
    const bad = q(el, '.item[data-key="file:/x/bad/SKILL.md"]')!;
    expect(bad.textContent).toContain("No frontmatter");
    expect(bad.querySelector("nsb-checkbox")!.hasAttribute("disabled")).toBe(true);
    // One label only: the empty-state help is gone once files are listed.
    expect(text(el)).not.toContain("Only SKILL.md is imported");
    expect(el.shadowRoot!.querySelector("nsb-tabs > nsb-button.choose-file[slot=actions]")).not.toBeNull();
  });

  it("filters_the_catalog_by_source_and_shows_each_rows_source", async () => {
    stub();
    const el = await openSheet();
    await tab(el, "catalog");
    expect(qa(el, ".item").length).toBe(4);
    expect(q(el, '.item[data-key="catalog:public/docx"]')!.textContent).toContain("Public");
    el.sourceFilter = "public";
    await settle(el);
    expect(qa(el, ".item").map((r) => r.getAttribute("data-key"))).toEqual(["catalog:public/docx", "catalog:public/pdf"]);
  });

  it("shows_an_offline_catalogs_date_without_blocking", async () => {
    stub({ skills_catalog: () => ({ items: ITEMS, fetched_ms: Date.UTC(2026, 11, 1), offline: true }) });
    const el = await openSheet();
    await tab(el, "catalog");
    expect(text(el)).toMatch(/Catalog from .+ — offline/);
    expect(qa(el, ".item").length).toBe(4);
  });

  it("adds_in_one_call_and_keeps_failed_ones_ticked_with_one_warning", async () => {
    const calls = stub({
      skills_add: (a) =>
        (a.items as { kind: string; name?: string; source?: string; path?: string }[]).map((i) =>
          i.kind === "catalog" && i.name === "docx"
            ? { key: `catalog:${i.source}/${i.name}`, ok: null, error: "Could not download docx", added: false }
            : { key: i.kind === "file" ? `file:${i.path}` : `catalog:${i.source}/${i.name}`, ok: skill({ id: `n-${i.name ?? "f"}`, name: i.name ?? "sql-style" }), error: null, added: true }
        )
    });
    const el = await openSheet();
    await tab(el, "catalog");
    await tick(el, "catalog:nanosandbox/brainstorming");
    await tick(el, "catalog:public/docx");
    addButton(el).click();
    await settle(el);
    expect(calls.filter(([c]) => c === "skills_add")).toHaveLength(1);
    expect(calls.find(([c]) => c === "skills_add")![1].items).toEqual([
      { kind: "catalog", name: "brainstorming", source: "nanosandbox" },
      { kind: "catalog", name: "docx", source: "public" }
    ]);
    const notes = noticeStore.items;
    expect(notes).toHaveLength(1);
    expect(notes[0].tone).toBe("warning");
    expect(`${notes[0].title} ${notes[0].detail ?? ""}`).toContain("docx");
    expect(`${notes[0].detail ?? ""}`).toContain("Could not download docx");
    expect(el.open).toBe(true);
    expect(el.checkedKeys()).toEqual(["catalog:public/docx"]);
  });
});

describe("nsb-skill-dialog", () => {
  const DETAIL: SkillDetail = { entry: SKILLS[0], body: "# Review\n", when_to_use: "", allowed_tools: ["Read"], paths: [] };

  async function mountDialog() {
    const el = document.createElement("nsb-skill-dialog");
    document.body.append(el);
    await settle(el);
    return el;
  }

  it("shows_the_name_rule_message_and_keeps_save_off", async () => {
    stub();
    const el = await mountDialog();
    el.openNew();
    await settle(el);
    const name = q<NsbTextField>(el, "nsb-text-field.name")!;
    name.value = "Bad Name";
    name.dispatchEvent(new CustomEvent("input", { detail: { value: "Bad Name" } }));
    name.shadowRoot!.querySelector("input")!.dispatchEvent(new Event("blur"));
    await settle(el);
    await name.updateComplete;
    expect(text(name)).toContain("Lowercase letters, digits and - only");
    expect(q(el, "nsb-button.save")!.hasAttribute("disabled")).toBe(true);
  });

  it("warns_on_a_catalog_skill_and_saves_nothing_when_unchanged", async () => {
    const calls = stub({ skill_get: () => DETAIL, skill_save: (a) => ({ ...SKILLS[0], name: (a.input as SkillInput).name }) });
    const el = await mountDialog();
    await el.openEdit("s1");
    await settle(el);
    expect(text(el)).toContain("Saving turns this into your own skill; it will no longer get catalog updates.");
    expect(text(el)).toContain("Tools listed here run without asking in Claude.");
    await el.submit();
    await settle(el);
    expect(calls.some(([c]) => c === "skill_save")).toBe(false);
    expect(el.open).toBe(false);
    // A real change saves.
    await el.openEdit("s1");
    await settle(el);
    const body = q<NsbTextField>(el, "nsb-text-field.body")!;
    body.dispatchEvent(new CustomEvent("input", { detail: { value: "# Review v2\n" } }));
    await settle(el);
    await el.submit();
    await settle(el);
    const save = calls.find(([c]) => c === "skill_save");
    expect((save?.[1].input as SkillInput).body).toBe("# Review v2\n");
    expect((save?.[1].input as SkillInput).allowed_tools).toEqual(["Read"]);
  });

  it("a_default_only_change_calls_skill_set_default_and_keeps_the_catalog_source", async () => {
    const calls = stub({ skill_get: () => DETAIL, skill_save: () => SKILLS[0] });
    const el = await mountDialog();
    await el.openEdit("s1");
    await settle(el);
    const sw = q<HTMLElement & { checked: boolean }>(el, "nsb-switch")!;
    sw.checked = false;
    sw.dispatchEvent(new Event("change"));
    await settle(el);
    await el.submit();
    await settle(el);
    expect(calls.some(([c]) => c === "skill_save")).toBe(false);
    expect(calls.find(([c]) => c === "skill_set_default")?.[1]).toEqual({ id: "s1", on: false });
    expect(el.open).toBe(false);
  });
});

describe("nsb-skills", () => {
  async function mountPage() {
    const el = document.createElement("nsb-skills");
    document.body.append(el);
    await settle(el);
    return el;
  }

  const row = (el: Element, name: string) => qa(el, "tbody tr").find((r) => r.querySelector("td.name")?.textContent?.trim() === name)!;

  it("lists_skills_with_their_source_chip_and_source_removed", async () => {
    stub();
    const el = await mountPage();
    expect(qa(el, "tbody tr")).toHaveLength(3);
    expect(row(el, "code-review").textContent).toContain("Nanosandbox");
    expect(row(el, "k8s-debug").textContent).toContain("Source removed");
    expect(row(el, "release-notes").textContent).toContain("Custom");
  });

  it("the_default_switch_calls_skill_set_default", async () => {
    const calls = stub();
    const el = await mountPage();
    const sw = row(el, "release-notes").querySelector<HTMLElement & { checked: boolean }>("nsb-switch")!;
    sw.checked = true;
    sw.dispatchEvent(new Event("change"));
    await settle(el);
    expect(calls.find(([c]) => c === "skill_set_default")?.[1]).toEqual({ id: "s3", on: true });
  });

  it("update_previews_the_new_content_and_replaces_on_confirm", async () => {
    const calls = stub({
      skills_catalog: () => ({ items: ITEMS.map((i) => (i.name === "code-review" ? { ...i, update_available: true } : i)), fetched_ms: 1, offline: false }),
      skill_update_preview: () => ({ body: "---\nname: code-review\n---\n# Review v2\n", content_hash: "h2" }),
      skill_update: () => ({ ...SKILLS[0], content_hash: "h2" })
    });
    const el = await mountPage();
    const chip = row(el, "code-review").querySelector<HTMLElement>("nsb-chip.update")!;
    chip.click();
    await settle(el);
    expect(calls.find(([c]) => c === "skill_update_preview")?.[1]).toEqual({ id: "s1" });
    expect(calls.some(([c]) => c === "skill_update")).toBe(false);
    expect(q(el, "nsb-dialog.update pre.body")?.textContent).toContain("# Review v2");
    q<HTMLElement>(el, "nsb-dialog.update nsb-button.confirm-update")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "skill_update")?.[1]).toEqual({ id: "s1" });
  });

  it("the_delete_confirm_says_how_many_sandboxes_use_the_skill", async () => {
    const calls = stub({ skill_usage: (a) => (a.id === "s1" ? ["sb-a", "sb-b"] : []), skill_delete: () => ({ sandboxes_updated: ["sb-a"], sandboxes_unreadable: [] }) });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "skill_usage")?.[1]).toEqual({ id: "s1" });
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("Used by sb-a and sb-b.");
    // One nobody uses: no count.
    (el as HTMLElement & { confirm: unknown }).confirm = null;
    await settle(el);
    row(el, "release-notes").querySelector<HTMLElement>('nsb-icon-button[label="Delete release-notes"]')!.click();
    await settle(el);
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("Removes release-notes");
    expect(q(el, "nsb-dialog.confirm")?.textContent).not.toContain("Used by");
  });

  it("a_delete_names_the_sandboxes_whose_skills_file_cant_be_read", async () => {
    stub({ skill_usage: () => ["sb-a", "sb-b"], skill_delete: () => ({ sandboxes_updated: ["sb-a"], sandboxes_unreadable: ["sb-b"] }) });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    // Delete (no restart): the store's delete only.
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "alt" } }));
    await settle(el);
    const notes = noticeStore.items;
    expect(notes).toHaveLength(1);
    expect(notes[0].tone).toBe("warning");
    expect(notes[0].title).toBe("code-review deleted");
    expect(notes[0].detail).toContain("sb-b");
  });

  it("the_bulk_delete_confirm_says_how_many_sandboxes_use_the_skills", async () => {
    const used: Record<string, string[]> = { s1: ["sb-a", "sb-b"], s2: ["sb-b", "sb-c"] };
    const calls = stub({ skill_usage: (a) => used[a.id as string] ?? [] });
    const el = (await mountPage()) as Awaited<ReturnType<typeof mountPage>> & { picked: string[]; requestBulkDelete(): Promise<void> | void };
    el.picked = ["s1", "s2"];
    await el.requestBulkDelete();
    await settle(el);
    expect(calls.filter(([c]) => c === "skill_usage").map(([, a]) => a.id)).toEqual(["s1", "s2"]);
    // Each sandbox once: sb-b uses both.
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("Used by sb-a, sb-b and sb-c.");
    // None used, or the usage can't be read: no count.
    (el as HTMLElement & { confirm: unknown }).confirm = null;
    stub({ skill_usage: () => { throw { code: "Internal", message: "boom" }; } });
    await el.requestBulkDelete();
    await settle(el);
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("Removes code-review and k8s-debug");
    expect(q(el, "nsb-dialog.confirm")?.textContent).not.toContain("Used by");
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("The app couldn't tell which sandboxes use it.");
  });

  /** The confirm's buttons, in order. */
  const confirmButtons = (el: Element) => [...(q(el, "nsb-dialog.confirm")?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim());
  /** `sandbox_skills_*` and `sandbox_action` for sandboxes `running` (the others stopped). */
  const sandboxHandlers = (running: string[]) => ({
    sandbox_skills_get: (a: Record<string, unknown>) => ({ sandbox: a.sandbox, picks: { picked: ["s2"], excluded: [] } }),
    sandbox_skills_apply: (a: Record<string, unknown>) => ({ written: 0, removed: 1, running: running.includes(a.sandbox as string) }),
    sandbox_action: () => null
  });

  it("delete_used_skill_asks_and_restarts_running_sandboxes", async () => {
    const calls = stub({ sandboxes_list: () => ({ revision: 1, rows: [{ name: "sb-a", ends_with_run: "its files end with its run" }, { name: "sb-c", ends_with_run: "not restarted" }] }), skill_usage: (a) => (a.id === "s1" ? ["sb-a", "sb-b"] : []), skill_delete: () => ({ sandboxes_updated: ["sb-a", "sb-b"], sandboxes_unreadable: [] }), ...sandboxHandlers(["sb-a"]) });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    const body = q(el, "nsb-dialog.confirm")!.textContent!;
    expect(body).toContain("Used by sb-a and sb-b.");
    expect(body).toContain("running ones restart to drop it");
    expect(body).toContain("if it can't start again, its run ends");
    expect((q(el, "nsb-dialog.confirm")!.querySelector("nsb-ends-note") as unknown as { ends: string[] }).ends).toEqual(["its files end with its run"]);
    expect(confirmButtons(el)).toEqual(["Cancel", "Delete", "Delete and restart"]);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    // Delete, then each sandbox applied with its saved picks; only the running one restarts.
    const steps = calls
      .filter(([c]) => c === "skill_delete" || c.startsWith("sandbox_"))
      .map(([c, a]) => [c, String(a.sandbox ?? a.name ?? a.id), a.action ?? ""].filter(Boolean).join(" "));
    expect(steps).toEqual([
      "skill_delete s1",
      "sandbox_skills_get sb-a",
      "sandbox_skills_apply sb-a",
      "sandbox_action sb-a restart",
      "sandbox_skills_get sb-b",
      "sandbox_skills_apply sb-b"
    ]);
    expect(calls.find(([c, a]) => c === "sandbox_skills_apply" && a.sandbox === "sb-b")?.[1]).toEqual({ sandbox: "sb-b", picks: { picked: ["s2"], excluded: [] } });
    expect(calls.filter(([c]) => c === "sandbox_action").map(([, a]) => a)).toEqual([{ name: "sb-a", action: "restart" }]);
    expect(noticeStore.items.map((n) => [n.tone, n.title, n.detail])).toEqual([["success", "code-review deleted", "Restarted sb-a. Applied to sb-b (stopped: loads on next start)."]]);
  });

  it("delete_and_restart_names_a_sandbox_whose_apply_failed", async () => {
    stub({
      skill_usage: () => ["sb-a", "sb-b"],
      skill_delete: () => ({ sandboxes_updated: [], sandboxes_unreadable: [] }),
      ...sandboxHandlers(["sb-a"]),
      sandbox_skills_apply: (a) => {
        if (a.sandbox === "sb-b") throw { code: "Conflict", message: "disk full" };
        return { written: 0, removed: 1, running: true };
      }
    });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    expect(noticeStore.items).toHaveLength(1);
    expect(noticeStore.items[0].tone).toBe("error");
    expect(noticeStore.items[0].title).toBe("code-review deleted; could not apply to sb-b");
    expect(noticeStore.items[0].detail).toContain("Restarted sb-a.");
    expect(noticeStore.items[0].detail).toContain("sb-b: Disk full");
    expect(noticeStore.items[0].raw).toContain("sb-b: Conflict: disk full");
  });

  it("delete_and_restart_keeps_the_dialog_busy_until_done", async () => {
    let release: () => void = () => undefined;
    const calls = stub({
      skill_usage: () => ["sb-a"],
      skill_delete: () => ({ sandboxes_updated: ["sb-a"], sandboxes_unreadable: [] }),
      ...sandboxHandlers(["sb-a"]),
      sandbox_skills_apply: () => new Promise((r) => (release = () => r({ written: 0, removed: 1, running: true })))
    });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean; persistent: boolean }>(el, "nsb-dialog.confirm")!;
    // The solid button runs it in place (no data-close): the dialog stays open, busy.
    [...dialog.querySelectorAll<HTMLElement>("nsb-button")].find((b) => b.textContent?.trim() === "Delete and restart")!.click();
    await settle(el);
    expect(dialog.open).toBe(true);
    expect(dialog.persistent).toBe(true);
    expect(dialog.querySelector(".confirm-status")?.textContent).toBe("Applying to sb-a");
    // Cancel and Delete are off while it runs; nothing restarted yet.
    expect([...dialog.querySelectorAll<HTMLElement & { disabled: boolean }>("nsb-button")].filter((b) => b.disabled).map((b) => b.textContent?.trim())).toEqual(["Cancel", "Delete"]);
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
    release();
    await settle(el);
    expect(calls.filter(([c]) => c === "sandbox_action")).toHaveLength(1);
    expect(dialog.open).toBe(false);
    expect(noticeStore.items.map((n) => n.title)).toEqual(["code-review deleted"]);
  });

  it("delete_and_restart_shows_a_failed_delete_in_the_dialog", async () => {
    const calls = stub({
      skill_usage: () => ["sb-a"],
      skill_delete: () => {
        throw { code: "Conflict", message: "settings.json is locked" };
      },
      ...sandboxHandlers(["sb-a"])
    });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.confirm")!;
    expect(dialog.open).toBe(true);
    expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("locked");
    expect(calls.map(([c]) => c).filter((c) => c.startsWith("sandbox_"))).toEqual([]);
    expect(noticeStore.items).toEqual([]);
  });

  it("bulk_delete_with_a_failure_sends_one_notice_and_restarts_only_affected", async () => {
    const used: Record<string, string[]> = { s1: ["sb-a"], s2: ["sb-b"] };
    const calls = stub({
      skill_usage: (a) => used[a.id as string] ?? [],
      skill_delete: (a) => {
        if (a.id === "s2") throw { code: "Conflict", message: "k8s-debug is busy" };
        return { sandboxes_updated: [], sandboxes_unreadable: [] };
      },
      ...sandboxHandlers(["sb-a", "sb-b"])
    });
    const el = (await mountPage()) as Awaited<ReturnType<typeof mountPage>> & { picked: string[]; requestBulkDelete(): Promise<void> };
    el.picked = ["s1", "s2"];
    await el.requestBulkDelete();
    await settle(el);
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("Used by sb-a and sb-b.");
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    // Only sb-a used a skill that is gone now.
    expect(calls.filter(([c]) => c.startsWith("sandbox_")).map(([c, a]) => `${c} ${String(a.sandbox ?? a.name)}`)).toEqual([
      "sandbox_skills_get sb-a",
      "sandbox_skills_apply sb-a",
      "sandbox_action sb-a"
    ]);
    expect(noticeStore.items).toHaveLength(1);
    const n = noticeStore.items[0];
    expect([n.tone, n.title]).toEqual(["warning", "1 skill removed, 1 failed"]);
    expect(n.detail).toContain("k8s-debug: ");
    expect(n.detail).toContain("Restarted sb-a.");
  });

  it("delete_then_restart_later_marks_sandboxes_pending", async () => {
    const calls = stub({ skill_usage: () => ["sb-a"], skill_delete: () => ({ sandboxes_updated: ["sb-a"], sandboxes_unreadable: [] }), ...sandboxHandlers(["sb-a"]) });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "alt" } }));
    await settle(el);
    // Delete only: nothing applied, nothing restarted.
    expect(calls.map(([c]) => c)).toContain("skill_delete");
    expect(calls.map(([c]) => c).filter((c) => c.startsWith("sandbox_"))).toEqual([]);
    expect(noticeStore.items.map((n) => n.title)).toEqual(["code-review deleted"]);
    // Its panel then shows the change as not applied: `sandbox_skills_get` lists the
    // deleted skill in `pending_ids` (applied, no longer in the store; sandbox_skills.rs `view`).
    noticeStore.reset();
    clearIpc();
    await import("../src/components/nsb-sandbox-skills");
    stubIpc({
      sandbox_skills_get: () => ({ sandbox: "sb-a", managed: true, supported: true, effective: [], picks: { picked: [], excluded: [] }, pending_changes: 1, pending_ids: ["s1"], restart_pending: false, readonly_files: [], can_recreate: true }),
      skills_list: () => SKILLS.filter((x) => x.id !== "s1")
    });
    const panel = document.createElement("nsb-sandbox-skills") as HTMLElement & { sandbox: string; updateComplete: Promise<unknown> };
    panel.sandbox = "sb-a";
    document.body.append(panel);
    await settle(panel);
    expect(panel.shadowRoot!.querySelector(".unapplied")?.textContent).toContain("1 change not applied");
  });

  it("an_unused_skill_keeps_a_single_delete", async () => {
    stub({ skill_usage: () => [] });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    expect(confirmButtons(el)).toEqual(["Cancel", "Delete"]);
  });

  it("the_delete_confirm_still_opens_when_the_usage_cant_be_read", async () => {
    stub({ skill_usage: () => { throw { code: "Internal", message: "boom" }; } });
    const el = await mountPage();
    row(el, "code-review").querySelector<HTMLElement>('nsb-icon-button[label="Delete code-review"]')!.click();
    await settle(el);
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("Removes code-review");
    expect(q(el, "nsb-dialog.confirm")?.textContent).not.toContain("Used by");
    // Never quietly the unused confirm: it says it couldn't tell, with the single Delete.
    expect(q(el, "nsb-dialog.confirm")?.textContent).toContain("The app couldn't tell which sandboxes use it.");
    expect(confirmButtons(el)).toEqual(["Cancel", "Delete"]);
  });
});
