import { SKILL_NAME_TAKEN } from "../src/skill-picks";
// A sandbox's skills (nsb-sandbox-skills: the sandbox panel's Skills
// section and the drawer's Skills tab) around the shared picker
// (nsb-skill-picker), and the Add skills sheet in sandbox mode, on the
// Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { EntryPicks } from "../src/ipc/bindings/EntryPicks";
import type { SandboxSkillsView } from "../src/ipc/bindings/SandboxSkillsView";
import type { SkillEntry } from "../src/ipc/bindings/SkillEntry";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";

const ipcCallsOf = (cmd: string) => ipcCalls.filter((c) => c === cmd).length;

const { noticeStore } = await import("../src/notices");
const mod = await import("../src/components/nsb-sandbox-skills");
await import("../src/components/nsb-skill-picker");
await import("../src/components/nsb-skill-add-sheet");
type El = InstanceType<typeof mod.NsbSandboxSkills>;

function skill(id: string, name: string, on = false): SkillEntry {
  return { id, name, description: `${name} skill`, source: { kind: "custom", from: null }, default: on, content_hash: `h-${id}`, changed_ms: 0 };
}

const SKILLS = [skill("a", "code-review", true), skill("b", "release-notes", true), skill("c", "pdf"), skill("d", "sql-style")];

function view(p: Partial<SandboxSkillsView> = {}): SandboxSkillsView {
  return { sandbox: "claude-a3f9c1", managed: true, supported: true, effective: [], picks: { picked: [], excluded: [] }, pending_changes: 0, pending_ids: [], restart_pending: false, readonly_files: [], can_recreate: true, ...p };
}

type Calls = [string, Record<string, unknown>][];

/** Stub the commands the section uses; `state.view` is what `sandbox_skills_get` answers (Apply updates it). */
function stub(state: { view: SandboxSkillsView; running?: boolean; applyError?: unknown }, extra: Record<string, (a: Record<string, unknown>) => unknown> = {}): Calls {
  const calls: Calls = [];
  const handlers: Record<string, (a: Record<string, unknown>) => unknown> = {
    sandbox_skills_get: () => state.view,
    skills_list: () => SKILLS,
    sandbox_skills_apply: (a) => {
      if (state.applyError) throw state.applyError;
      state.view = { ...state.view, picks: a.picks as EntryPicks, pending_changes: 0, restart_pending: state.running === true };
      return { written: 1, removed: 0, running: state.running === true };
    },
    sandbox_action: () => {
      state.view = { ...state.view, restart_pending: false };
      return null;
    },
    sandbox_recreate: () => 7,
    sandbox_skills_save_picks: (a) => {
      state.view = { ...state.view, picks: a.picks as EntryPicks };
      return null;
    },
    skill_set_default: (a) => ({ ...SKILLS.find((s) => s.id === a.id)!, default: a.on === true }),
    ...extra
  };
  stubIpc(
    Object.fromEntries(
      Object.entries(handlers).map(([cmd, h]) => [
        cmd,
        (a: Record<string, unknown>) => {
          calls.push([cmd, a]);
          return h(a);
        }
      ])
    )
  );
  return calls;
}

async function settle(el: HTMLElement & { updateComplete: Promise<unknown> }): Promise<void> {
  for (let i = 0; i < 8; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

/** The flow tests use the drawer's checklist; the panel's list has its own tests below. */
async function mount(sandbox = "claude-a3f9c1", variant: "panel" | "drawer" = "drawer"): Promise<El> {
  const el = document.createElement("nsb-sandbox-skills") as El;
  el.sandbox = sandbox;
  el.variant = variant;
  document.body.append(el);
  await settle(el);
  return el;
}

const q = <T extends Element>(el: Element, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
const text = (n: Element | null | undefined) => (n?.shadowRoot?.textContent ?? n?.textContent ?? "").replace(/\s+/g, " ").trim();
/** Text slotted into a kit host (its light DOM). */
const light = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const picker = (el: El) => q<HTMLElement & { updateComplete: Promise<unknown> }>(el, "nsb-skill-picker")!;
const box = (el: El, id: string) => q<NsbCheckbox>(picker(el), `.it[data-id="${id}"] nsb-checkbox`);
const ticked = (el: El) =>
  [...(picker(el).shadowRoot?.querySelectorAll<NsbCheckbox>(".it[data-id] nsb-checkbox") ?? [])].filter((b) => b.checked).map((b) => (b.closest(".it") as HTMLElement).dataset.id);

async function toggle(el: El, id: string): Promise<void> {
  const b = box(el, id);
  if (!b) throw new Error(`no checkbox ${id}`);
  b.checked = !b.checked;
  b.dispatchEvent(new CustomEvent("change", { detail: { checked: b.checked }, bubbles: true, composed: true }));
  await settle(el);
}

const button = (root: ParentNode | null, label: string) =>
  [...(root?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => b.textContent?.trim() === label) ?? null;

afterEach(() => {
  // A remove moves focus to a row inside the panel: drop it before the tree goes (happy-dom keeps a detached focus).
  (document.activeElement as HTMLElement | null)?.blur?.();
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
});

describe("nsb-sandbox-skills", () => {
  it("ticks_what_the_sandbox_uses_and_unticking_a_default_stages_it_as_excluded", async () => {
    const calls = stub({ view: view({ picks: { picked: ["c"], excluded: [] } }) });
    const el = await mount();
    expect(ticked(el)).toEqual(["a", "b", "c"]);
    expect(text(q(picker(el), ".it[data-id=a]"))).toContain("default");
    expect(q(el, ".unapplied")).toBeNull();
    await toggle(el, "a");
    expect(el.staged).toEqual({ picked: ["c"], excluded: ["a"] });
    expect(text(q(el, ".unapplied"))).toContain("1 change not applied");
    // Staged only: nothing is saved by a tick.
    expect(calls.map(([c]) => c)).not.toContain("sandbox_skills_apply");
  });

  it("discard_puts_back_the_sandbox_picks_and_hides_the_bar", async () => {
    stub({ view: view() });
    const el = await mount();
    await toggle(el, "c");
    expect(q(el, ".unapplied")).not.toBeNull();
    button(el.shadowRoot!.querySelector(".unapplied"), "Discard")!.click();
    await settle(el);
    expect(q(el, ".unapplied")).toBeNull();
    expect(ticked(el)).toEqual(["a", "b"]);
  });

  it("shows_the_apply_bar_when_store_content_changed_since_it_was_applied", async () => {
    stub({ view: view({ pending_changes: 2, pending_ids: ["a", "b"] }) });
    const el = await mount();
    expect(text(q(el, ".unapplied"))).toContain("2 changes not applied");
    // Nothing staged: Discard has nothing to put back.
    expect(button(el.shadowRoot!.querySelector(".unapplied"), "Discard")!.hasAttribute("disabled")).toBe(true);
  });

  it("apply_on_a_stopped_sandbox_saves_and_notifies_without_a_dialog", async () => {
    const calls = stub({ view: view() });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_skills_apply")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: ["c"], excluded: [] } });
    expect(noticeStore.items.map((n) => n.title)).toEqual(["Skills saved — loads on next start"]);
    expect(q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!.open).toBe(false);
    expect(q(el, ".unapplied")).toBeNull();
  });

  it("apply_on_a_running_sandbox_asks_to_restart_and_restart_now_runs_the_restart", async () => {
    const state = { view: view(), running: true };
    const calls = stub(state);
    const el = await mount();
    await toggle(el, "c");
    await toggle(el, "a");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    expect(dialog.open).toBe(true);
    expect(dialog.getAttribute("heading")).toBe("Restart claude-a3f9c1 to load 2 skill changes?");
    expect(light(dialog)).toContain("The agent restarts and continues your last conversation. Text typed in the terminal and not sent is lost.");
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "restart" } }));
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_action")?.[1]).toEqual({ name: "claude-a3f9c1", action: "restart" });
    expect(q(el, ".restart-line")).toBeNull();
  });

  it("a_restart_says_which_files_hang_on_the_run", async () => {
    const calls = stub({ view: view(), running: true });
    const el = await mount();
    el.ends = "its files end with its run";
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    expect((dialog.querySelector("nsb-ends-note") as unknown as { ends: string[] }).ends).toEqual(["its files end with its run"]);
    expect(light(dialog)).toContain("if it can't start again, its run ends");
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "later" } }));
    await settle(el);
    // The bar's Restart asks for such a sandbox.
    const asked: { title: string; ends?: readonly string[] }[] = [];
    el.addEventListener("nsb-confirm", (e) => asked.push((e as CustomEvent).detail));
    button(q(el, ".restart-line"), "Restart")!.click();
    await settle(el);
    expect(asked.map((c) => [c.title, c.ends])).toEqual([["Restart claude-a3f9c1?", ["its files end with its run"]]]);
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
  });

  it("later_leaves_restart_to_load_changes_with_a_restart_button", async () => {
    const calls = stub({ view: view(), running: true });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "later" } }));
    await settle(el);
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
    const line = q(el, ".restart-line");
    expect(text(line)).toContain("Restart to load changes");
    button(line, "Restart")!.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "sandbox_action")).toHaveLength(1);
  });

  it("an_apply_error_opens_a_dialog_naming_it_with_recreate", async () => {
    const calls = stub({ view: view(), applyError: { code: "Conflict", message: "Could not write /state/.claude/skills/pdf/SKILL.md: disk full" } });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.apply-error")!;
    expect(dialog.open).toBe(true);
    expect(light(dialog)).toContain("disk full");
    // The ticks stay staged.
    expect(el.staged).toEqual({ picked: ["c"], excluded: [] });
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "recreate" } }));
    await settle(el);
    // The staged picks are saved first, so the recreate creates it with them.
    const order = calls.map(([c]) => c).filter((c) => c === "sandbox_skills_save_picks" || c === "sandbox_recreate");
    expect(order).toEqual(["sandbox_skills_save_picks", "sandbox_recreate"]);
    expect(calls.find(([c]) => c === "sandbox_skills_save_picks")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: ["c"], excluded: [] } });
    expect(calls.find(([c]) => c === "sandbox_recreate")?.[1]).toEqual({ name: "claude-a3f9c1" });
  });

  it("an_apply_error_of_a_sandbox_the_app_cannot_recreate_offers_no_recreate", async () => {
    const calls = stub({ view: view({ can_recreate: false }), applyError: { code: "Conflict", message: "Could not write .agents/skills/pdf/SKILL.md: disk full" } });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.apply-error")!;
    expect(dialog.open).toBe(true);
    expect(light(dialog)).toContain("disk full");
    expect(light(dialog)).toContain("import its sandbox.yml again");
    const labels = [...dialog.querySelectorAll("nsb-button")].map((b) => b.textContent?.trim());
    expect(labels).toEqual(["Close"]);
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "close" } }));
    await settle(el);
    expect(calls.filter(([c]) => c === "sandbox_recreate" || c === "sandbox_skills_save_picks")).toEqual([]);
    expect(el.staged).toEqual({ picked: ["c"], excluded: [] });
  });

  it("the_dialogs_act_on_the_sandbox_the_apply_ran_for_and_close_when_it_changes", async () => {
    const calls = stub({ view: view(), running: true });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    expect(dialog.open).toBe(true);
    // The panel follows another pane: the dialog closes, nothing restarts.
    el.sandbox = "codex-7be210";
    await settle(el);
    expect(dialog.open).toBe(false);
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
  });

  it("a_restart_asked_for_one_sandbox_restarts_that_one", async () => {
    const calls = stub({ view: view(), running: true });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    // The answer arrives after the panel moved on but before the dialog was dropped.
    (el as unknown as { sandbox: string }).sandbox = "codex-7be210";
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "restart" } }));
    await settle(el);
    expect(calls.filter(([c]) => c === "sandbox_action").map(([, a]) => a.name)).toEqual(["claude-a3f9c1"]);
  });

  it("an_apply_still_running_does_not_hold_the_next_sandbox", async () => {
    stub({ view: view() }, { sandbox_skills_apply: () => new Promise(() => undefined) });
    const el = await mount();
    await toggle(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(el.busy).toBe(true);
    el.sandbox = "codex-7be210";
    await settle(el);
    expect(el.busy).toBe(false);
    expect(box(el, "a")!.disabled).toBe(false);
  });

  it("an_apply_elsewhere_reloads_this_copy_and_drops_its_staged_ticks", async () => {
    const state = { view: view() };
    stub(state);
    const panel = await mount();
    const drawer = await mount();
    await toggle(panel, "d");
    expect(q(panel, ".unapplied")).not.toBeNull();
    await toggle(drawer, "c");
    button(drawer.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(drawer);
    await settle(panel);
    // The panel shows what the drawer applied; its own ticks were dropped, and it says so.
    expect(panel.view?.picks).toEqual({ picked: ["c"], excluded: [] });
    expect(ticked(panel)).toEqual(["a", "b", "c"]);
    expect(q(panel, ".unapplied")).toBeNull();
    expect(noticeStore.items.map((n) => n.title)).toContain("Skills changed elsewhere — review again");
    // The copy that applied is not told its own change came from elsewhere.
    expect(noticeStore.items.filter((n) => n.title === "Skills changed elsewhere — review again")).toHaveLength(1);
  });

  it("a_store_change_reloads_every_copy_and_keeps_staged_ticks", async () => {
    stub({ view: view() });
    const el = await mount();
    await toggle(el, "c");
    const { skillSetDefault } = await import("../src/ipc/skills");
    const before = ipcCallsOf("sandbox_skills_get");
    await skillSetDefault("d", true);
    await settle(el);
    expect(ipcCallsOf("sandbox_skills_get")).toBeGreaterThan(before);
    expect(el.staged).toEqual({ picked: ["c"], excluded: [] });
  });

  it("reads_again_when_the_view_is_shown_again", async () => {
    stub({ view: view() });
    const el = await mount();
    const before = ipcCallsOf("sandbox_skills_get");
    el.active = false;
    await settle(el);
    el.active = true;
    await settle(el);
    expect(ipcCallsOf("sandbox_skills_get")).toBe(before + 1);
  });

  it("keeps_staged_ticks_when_its_sandbox_starts_or_stops", async () => {
    stub({ view: view() });
    const el = await mount();
    await toggle(el, "c");
    el.status = "Loading";
    await settle(el);
    el.status = "Connected";
    await settle(el);
    expect(el.staged).toEqual({ picked: ["c"], excluded: [] });
    expect(text(q(el, ".unapplied"))).toContain("1 change not applied");
  });

  it("an_agent_without_skill_files_says_so_and_turns_the_boxes_off", async () => {
    stub({ view: view({ supported: false }) });
    const el = await mount();
    expect(text(picker(el))).toContain("This agent can't use skills yet");
    expect(box(el, "a")!.disabled).toBe(true);
  });

  it("a_sandbox_from_sandbox_yml_lists_its_skill_files_read_only", async () => {
    stub({ view: view({ managed: false, readonly_files: ["tdd", "git-workflow"] }) });
    const el = await mount();
    expect(q(el, "nsb-skill-picker")).toBeNull();
    expect(text(el)).toContain("tdd");
    expect(text(el)).toContain("git-workflow");
    // Each file carries the sandbox.yml chip; no "Set by sandbox.yml" note.
    expect(el.shadowRoot!.querySelectorAll(".ro nsb-chip").length).toBe(2);
    expect(q(el, ".note")).toBeNull();
  });

  it("an_adopted_sandbox_lists_its_own_files_as_sandbox_yml_rows_beside_the_store", async () => {
    // A sandbox the app did not create: managed, its own files read-only rows.
    stub({ view: view({ managed: true, readonly_files: ["pdf", "lint"], picks: { picked: [], excluded: ["a", "b"] } }) });
    const el = await mount();
    const p = picker(el);
    await p.updateComplete;
    expect(p.shadowRoot!.querySelectorAll(".it.yml").length).toBe(2);
    expect(text(q(p, '.it.yml[data-yml="lint"]'))).toContain("sandbox.yml");
    // Add skills is there; a store skill named like one of its files can't be ticked.
    expect(text(p)).toContain("Add skills");
    expect(box(el, "c")!.disabled).toBe(true);
    expect(box(el, "d")!.disabled).toBe(false);
  });

  it("an_unmanaged_sandbox_without_skill_files_shows_only_the_header", async () => {
    stub({ view: view({ managed: false, readonly_files: [] }) });
    const el = await mount();
    expect(text(el)).not.toContain("No skill files");
    expect(text(el)).not.toContain("Set by sandbox.yml");
  });
});

describe("nsb-skill-add-sheet in sandbox mode", () => {
  it("a_reload_keeps_ticks_staged_for_skills_it_had_not_listed_yet", async () => {
    // A store-change reload that answers after the Add sheet ticked two new skills (whatever the order).
    const store = [...SKILLS];
    stub({ view: view() }, { skills_list: () => [...store] });
    const el = await mount();
    store.push(skill("e", "docx"), skill("f", "brainstorming"));
    el.staged = { picked: ["e", "f"], excluded: [] };
    await el.load(false);
    await settle(el);
    expect(el.staged).toEqual({ picked: ["e", "f"], excluded: [] });
    expect(text(q(el, ".unapplied"))).toContain("2 changes not applied");
  });

  it("two_skills_added_to_the_store_from_the_sheet_both_end_up_ticked_and_staged", async () => {
    const store = [...SKILLS];
    let lists = 0;
    const added = [skill("e", "docx"), skill("f", "brainstorming")];
    const catalog = (name: string) => ({ name, description: name, tags: [], source_id: "public", source_name: "Public", installed_id: null, update_available: false });
    stub(
      { view: view() },
      {
        // The picker's own re-read after the add answers late: the store-change reload answers first.
        skills_list: () => (store.length > SKILLS.length && ++lists > 1 ? new Promise((r) => setTimeout(() => r([...store]), 30)) : [...store]),
        skills_catalog: () => ({ items: [catalog("docx"), catalog("brainstorming")], fetched_ms: 1, offline: false }),
        skill_catalogs: () => [],
        skills_add: (a) =>
          (a.items as { name: string }[]).map((i) => {
            const entry = added.find((x) => x.name === i.name)!;
            store.push(entry);
            return { key: `catalog:public/${i.name}`, ok: entry, error: null, added: true };
          })
      }
    );
    const el = await mount();
    const p = picker(el);
    button(p.shadowRoot, "Add skills")!.click();
    await settle(el);
    const sheet = q<HTMLElement & { updateComplete: Promise<unknown> }>(p, "nsb-skill-add-sheet")!;
    for (const key of ["catalog:public/docx", "catalog:public/brainstorming"]) {
      const row = sheet.shadowRoot!.querySelector<NsbCheckbox>(`.item[data-key="${key}"] nsb-checkbox`)!;
      row.dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
      await settle(sheet);
    }
    sheet.shadowRoot!.querySelector<HTMLElement>("nsb-button.add")!.click();
    await settle(el);
    await new Promise((r) => setTimeout(r, 60));
    await settle(el);
    expect(el.staged).toEqual({ picked: ["e", "f"], excluded: [] });
    expect(ticked(el)).toEqual(["a", "b", "e", "f"]);
    expect(text(q(el, ".unapplied"))).toContain("2 changes not applied");
  });

  it("lets_a_stored_skill_be_ticked_and_the_picker_ticks_what_was_added", async () => {
    stub(
      { view: view() },
      {
        skills_catalog: () => ({ items: [], fetched_ms: 1, offline: false }),
        skill_catalogs: () => [],
        skills_add: (a) => (a.items as { kind: string; id: string }[]).map((i) => ({ key: `installed:${i.id}`, ok: SKILLS.find((s) => s.id === i.id) ?? null, error: null, added: false }))
      }
    );
    const el = await mount();
    const p = picker(el);
    button(p.shadowRoot, "Add skills")!.click();
    await settle(el);
    const sheet = q<HTMLElement & { mode: string; tab: string; updateComplete: Promise<unknown> }>(p, "nsb-skill-add-sheet")!;
    expect(sheet.mode).toBe("sandbox");
    sheet.tab = "installed";
    await settle(sheet);
    const row = sheet.shadowRoot!.querySelector<NsbCheckbox>('.item[data-key="installed:d"] nsb-checkbox')!;
    expect(row.disabled).toBe(false);
    row.dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
    await settle(sheet);
    sheet.shadowRoot!.querySelector<HTMLElement>("nsb-button.add")!.click();
    await settle(el);
    expect(el.staged).toEqual({ picked: ["d"], excluded: [] });
    expect(text(q(el, ".unapplied"))).toContain("1 change not applied");
  });
});

describe("nsb-skill-picker descriptions", () => {
  afterEach(() => document.body.replaceChildren());

  async function skillPicker(variant: "panel" | "form") {
    const el = document.createElement("nsb-skill-picker");
    Object.assign(el, { skills: SKILLS, picks: { picked: ["c"], excluded: [] }, variant });
    document.body.append(el);
    await el.updateComplete;
    return el;
  }

  it("the_panel_shows_each_description_as_the_names_tooltip_only", async () => {
    const el = await skillPicker("panel");
    const row = el.shadowRoot!.querySelector('.it[data-id="c"]')!;
    expect(row.querySelector(".d")).toBeNull();
    expect(row.querySelector(".nm")!.getAttribute("title")).toBe("pdf skill");
  });

  it("the_form_keeps_the_description_line", async () => {
    const el = await skillPicker("form");
    expect(el.shadowRoot!.querySelector('.it[data-id="c"] .d')!.textContent).toBe("pdf skill");
  });

  it("a_skill_whose_name_sandbox_yml_uses_shows_a_warning_icon_with_the_reason", async () => {
    const el = await skillPicker("panel");
    const name = SKILLS.find((s) => s.id === "c")!.name;
    Object.assign(el, { yml: [name] });
    await el.updateComplete;
    const row = el.shadowRoot!.querySelector('.it[data-id="c"]')!;
    expect(row.hasAttribute("title")).toBe(false);
    expect(row.querySelector("nsb-tooltip.row-warn")!.getAttribute("text")).toBe(SKILL_NAME_TAKEN);
    expect(el.shadowRoot!.querySelector('.it[data-id="a"] nsb-tooltip.row-warn')).toBeNull();
  });
});

describe("the sandbox panel's Skills section (variant panel)", () => {
  /** The panel's rows (ids), in order. */
  const rows = (el: El) => [...(picker(el).shadowRoot?.querySelectorAll<HTMLElement>(".it[data-id]") ?? [])].map((r) => r.dataset.id);
  const removeBtn = (el: El, id: string) => q<HTMLElement & { disabled: boolean }>(picker(el), `.it[data-id="${id}"] nsb-icon-button.rm`);
  /**
   * Click `id`'s remove button. Focus then moves to a row's button; unless
   * `keepFocus`, it is dropped again: happy-dom keeps focus on an element a
   * later reload detaches, and the kit's overlays then fail reading it.
   */
  async function remove(el: El, id: string, keepFocus = false): Promise<void> {
    const b = removeBtn(el, id);
    if (!b) throw new Error(`no remove button for ${id}`);
    b.click();
    await settle(el);
    if (!keepFocus) (picker(el).shadowRoot!.activeElement as HTMLElement | null)?.blur();
  }

  it("panel_lists_only_the_sandboxs_items", async () => {
    stub({ view: view({ picks: { picked: ["c"], excluded: ["b"] } }) });
    const el = await mount("claude-a3f9c1", "panel");
    // code-review (a default), pdf (picked); release-notes is excluded, sql-style not picked.
    expect(rows(el)).toEqual(["a", "c"]);
    // No checkboxes in the panel: each row ends in its remove button.
    expect(picker(el).shadowRoot!.querySelectorAll("nsb-checkbox").length).toBe(0);
    const rm = removeBtn(el, "a")!;
    // The kit's label is its tooltip: no host title.
    expect(rm.hasAttribute("title")).toBe(false);
    expect(rm.getAttribute("label")).toBe("Remove code-review from claude-a3f9c1");
    // The row keeps its default chip; the count is what it lists.
    expect(text(q(picker(el), ".it[data-id=a]"))).toContain("default");
    expect(q<HTMLElement & { count: number }>(picker(el), "nsb-disclosure")!.count).toBe(2);
    expect(q(picker(el), ".empty")).toBeNull();
  });

  it("remove_stages_an_unpick_and_discard_restores_it", async () => {
    const calls = stub({ view: view({ picks: { picked: ["c"], excluded: [] } }) });
    const el = await mount("claude-a3f9c1", "panel");
    expect(rows(el)).toEqual(["a", "b", "c"]);
    // A default is removed by excluding it, a pick by dropping it.
    await remove(el, "a");
    await remove(el, "c");
    expect(el.staged).toEqual({ picked: [], excluded: ["a"] });
    expect(rows(el)).toEqual(["b"]);
    expect(text(q(el, ".unapplied"))).toContain("2 changes not applied");
    expect(calls.map(([c]) => c)).not.toContain("sandbox_skills_apply");
    button(el.shadowRoot!.querySelector(".unapplied"), "Discard")!.click();
    await settle(el);
    expect(rows(el)).toEqual(["a", "b", "c"]);
    expect(q(el, ".unapplied")).toBeNull();
  });

  it("an_empty_section_says_so_and_keeps_add_skills", async () => {
    stub({ view: view({ picks: { picked: [], excluded: ["a", "b"] } }) });
    const el = await mount("claude-a3f9c1", "panel");
    expect(rows(el)).toEqual([]);
    expect(text(q(picker(el), ".empty"))).toBe("No skills in this sandbox.");
    expect(button(picker(el).shadowRoot, "Add skills")).not.toBeNull();
  });

  it("removed_item_can_be_added_back_from_the_add_sheet", async () => {
    stub(
      { view: view() },
      {
        skills_catalog: () => ({ items: [], fetched_ms: 1, offline: false }),
        skill_catalogs: () => [],
        skills_add: (a) => (a.items as { kind: string; id: string }[]).map((i) => ({ key: `installed:${i.id}`, ok: SKILLS.find((s) => s.id === i.id) ?? null, error: null, added: false }))
      }
    );
    const el = await mount("claude-a3f9c1", "panel");
    await remove(el, "a");
    expect(rows(el)).toEqual(["b"]);
    const p = picker(el);
    button(p.shadowRoot, "Add skills")!.click();
    await settle(el);
    const sheet = q<HTMLElement & { tab: string; updateComplete: Promise<unknown> }>(p, "nsb-skill-add-sheet")!;
    await settle(sheet);
    // Opened on Installed: the store's skills not in this sandbox can be ticked (the removed default too);
    // one it has says so instead.
    expect(sheet.tab).toBe("installed");
    const boxOf = (id: string) => sheet.shadowRoot!.querySelector<NsbCheckbox>(`.item[data-key="installed:${id}"] nsb-checkbox`)!;
    expect(boxOf("a").disabled).toBe(false);
    expect(boxOf("b").disabled).toBe(true);
    expect(text(sheet.shadowRoot!.querySelector('.item[data-key="installed:b"]'))).toContain("In this sandbox");
    boxOf("a").dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
    await settle(sheet);
    sheet.shadowRoot!.querySelector<HTMLElement>("nsb-button.add")!.click();
    await settle(el);
    // Back to what the sandbox has: nothing staged.
    expect(el.staged).toEqual({ picked: [], excluded: [] });
    expect(rows(el)).toEqual(["a", "b"]);
    expect(q(el, ".unapplied")).toBeNull();
  });

  it("yml_rows_have_no_remove", async () => {
    stub({ view: view({ readonly_files: ["tdd"] }) });
    const el = await mount("claude-a3f9c1", "panel");
    const yml = q(picker(el), '.it.yml[data-yml="tdd"]')!;
    expect(text(yml)).toContain("sandbox.yml");
    expect(yml.querySelector("nsb-icon-button.rm")).toBeNull();
    expect(yml.querySelector("nsb-checkbox")).toBeNull();
    // Counted with the store rows.
    expect(q<HTMLElement & { count: number }>(picker(el), "nsb-disclosure")!.count).toBe(3);
  });

  it("removing_then_apply_asks_to_restart_a_running_sandbox", async () => {
    const calls = stub({ view: view({ picks: { picked: ["c"], excluded: [] } }), running: true });
    const el = await mount("claude-a3f9c1", "panel");
    await remove(el, "c");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_skills_apply")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: [], excluded: [] } });
    // Nothing restarts before the user answers.
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    expect(dialog.open).toBe(true);
    expect(dialog.getAttribute("heading")).toBe("Restart claude-a3f9c1 to load 1 skill change?");
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "restart" } }));
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_action")?.[1]).toEqual({ name: "claude-a3f9c1", action: "restart" });
  });

  it("removing_from_a_stopped_sandbox_applies_without_restart_prompt", async () => {
    const calls = stub({ view: view({ picks: { picked: ["c"], excluded: [] } }) });
    const el = await mount("claude-a3f9c1", "panel");
    await remove(el, "a");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_skills_apply")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: ["c"], excluded: ["a"] } });
    expect(q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!.open).toBe(false);
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
    expect(noticeStore.items.map((n) => n.title)).toEqual(["Skills saved — loads on next start"]);
  });

  it("remove_moves_focus_to_the_next_row_then_the_previous_then_add", async () => {
    stub({ view: view({ picks: { picked: ["c"], excluded: [] } }) });
    const el = await mount("claude-a3f9c1", "panel");
    const focused = () => {
      const a = picker(el).shadowRoot!.activeElement as HTMLElement | null;
      return a?.classList.contains("rm") ? (a.closest(".it") as HTMLElement).dataset.id : a?.classList.contains("add") ? "add" : null;
    };
    // a, b, c: removing a moves to b; removing c (the last) to b; removing b to Add.
    await remove(el, "a", true);
    expect(focused()).toBe("b");
    await remove(el, "c", true);
    expect(focused()).toBe("b");
    await remove(el, "b", true);
    expect(focused()).toBe("add");
  });

  it("a_skill_named_like_its_own_file_is_not_counted_or_marked_in_this_sandbox", async () => {
    stub({ view: view({ readonly_files: ["code-review"] }) });
    const el = await mount("claude-a3f9c1", "panel");
    // code-review (a default) is listed with its warning but not counted: b + the file.
    expect(rows(el)).toEqual(["a", "b"]);
    expect(q(picker(el), ".it[data-id=a] nsb-tooltip.row-warn")).not.toBeNull();
    expect(q<HTMLElement & { count: number }>(picker(el), "nsb-disclosure")!.count).toBe(2);
    const sheet = q<HTMLElement & { inSandbox: string[]; nameTaken: string[] }>(picker(el), "nsb-skill-add-sheet")!;
    expect(sheet.inSandbox).toEqual(["b"]);
    expect(sheet.nameTaken).toEqual(["a"]);
  });

  it("an_agent_without_skill_files_turns_remove_off", async () => {
    stub({ view: view({ supported: false }) });
    const el = await mount("claude-a3f9c1", "panel");
    expect(text(picker(el))).toContain("This agent can't use skills yet");
    expect(removeBtn(el, "a")!.disabled).toBe(true);
    expect(q(picker(el), ".empty")).toBeNull();
  });
});
