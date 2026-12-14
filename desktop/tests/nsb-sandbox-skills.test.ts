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

async function mount(sandbox = "claude-a3f9c1"): Promise<El> {
  const el = document.createElement("nsb-sandbox-skills") as El;
  el.sandbox = sandbox;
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
    expect(text(el)).toContain("Set by sandbox.yml");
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
