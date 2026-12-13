// The sandbox picker (nsb-entry-picker): the Secrets and Environment store
// entries a sandbox uses, the one-entry-per-variable rule (mirrors Rust
// entry_store::tick / effective), and New secret / New variable.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { EntryPicks } from "../src/ipc/bindings/EntryPicks";
import type { PickRow } from "../src/ipc/bindings/PickRow";
import type { StoreEntry } from "../src/ipc/bindings/StoreEntry";
import { effectiveIds, rowsFromStores, tick } from "../src/entry-picks";

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: async () => null }));

const picker = await import("../src/components/nsb-entry-picker");
type El = InstanceType<typeof picker.NsbEntryPicker>;

const NONE: EntryPicks = { picked: [], excluded: [] };

function row(p: Partial<PickRow> & { id: string; name: string }): PickRow {
  return { kind: "env", variable: p.name, value: null, default: false, ticked: false, missing: false, ...p };
}

const ROWS: PickRow[] = [
  row({ id: "s1", kind: "secret", name: "GITHUB_TOKEN", default: true }),
  row({ id: "s2", kind: "secret", name: "work-openai", variable: "OPENAI_API_KEY" }),
  row({ id: "s3", kind: "secret", name: "personal-openai", variable: "OPENAI_API_KEY", missing: true }),
  row({ id: "s4", kind: "secret", name: "bot-github", variable: "GITHUB_TOKEN" }),
  row({ id: "e1", name: "NODE_ENV", value: "development", default: true }),
  row({ id: "e2", name: "staging-api", variable: "API_URL", value: "https://staging.internal" })
];

async function settle(el: El): Promise<void> {
  for (let i = 0; i < 4; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

/** Mount a picker; every `change` it fires is recorded (and becomes its picks, as a host does). */
async function mount(rows: PickRow[] = ROWS, picks: EntryPicks = NONE) {
  const el = document.createElement("nsb-entry-picker") as El;
  el.rows = rows;
  el.picks = picks;
  const changes: unknown[] = [];
  el.addEventListener("change", (e) => {
    const detail = (e as CustomEvent<EntryPicks>).detail;
    changes.push(detail);
    el.picks = detail;
  });
  document.body.append(el);
  await settle(el);
  return { el, changes };
}

const box = (el: El, id: string) => el.shadowRoot?.querySelector<NsbCheckbox>(`tr[data-id="${id}"] nsb-checkbox`) ?? null;
const ticked = (el: El) => [...(el.shadowRoot?.querySelectorAll<NsbCheckbox>("tr[data-id] nsb-checkbox") ?? [])].filter((b) => b.checked).map((b) => b.closest("tr")?.dataset.id);
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

async function toggle(el: El, id: string): Promise<void> {
  const b = box(el, id);
  if (!b) throw new Error(`no checkbox for ${id}`);
  b.checked = !b.checked;
  b.dispatchEvent(new CustomEvent("change", { detail: { checked: b.checked }, bubbles: true, composed: true }));
  await settle(el);
}

afterEach(() => {
  document.body.innerHTML = "";
});

describe("entry picks (mirror of entry_store::tick / effective)", () => {
  it("defaults_are_used_unless_excluded_and_a_pick_wins_its_variable", () => {
    expect([...effectiveIds(ROWS, NONE)].sort()).toEqual(["e1", "s1"]);
    expect([...effectiveIds(ROWS, { picked: ["s4"], excluded: [] })].sort()).toEqual(["e1", "s4"]);
    expect([...effectiveIds(ROWS, { picked: [], excluded: ["e1"] })]).toEqual(["s1"]);
  });

  it("ticking_unticks_every_other_entry_for_its_variable", () => {
    // A default for the same variable is excluded.
    expect(tick(ROWS, NONE, "s4", true)).toEqual({ picked: ["s4"], excluded: ["s1"] });
    // A pick for the same variable is dropped.
    expect(tick(ROWS, { picked: ["s2"], excluded: [] }, "s3", true)).toEqual({ picked: ["s3"], excluded: [] });
    // Ticking a default back takes it out of excluded and drops the pick that replaced it.
    expect(tick(ROWS, { picked: ["s4"], excluded: ["s1"] }, "s1", true)).toEqual({ picked: [], excluded: [] });
    // Unticking: a default is excluded, a pick dropped; unknown ids change nothing.
    expect(tick(ROWS, NONE, "e1", false)).toEqual({ picked: [], excluded: ["e1"] });
    expect(tick(ROWS, { picked: ["e2"], excluded: [] }, "e2", false)).toEqual({ picked: [], excluded: [] });
    expect(tick(ROWS, NONE, "nope", true)).toEqual(NONE);
  });

  it("a_default_beaten_by_a_pick_comes_back_when_the_pick_is_unticked", () => {
    // P was picked for API_URL; D was made a default for API_URL later: the pick wins, D shows unticked.
    const rows = [row({ id: "p", name: "staging-api", variable: "API_URL", ticked: true }), row({ id: "d", name: "prod-api", variable: "API_URL", default: true })];
    // Its saved picks (`SandboxEnv.picks`).
    const picks = { picked: ["p"], excluded: [] };
    expect([...effectiveIds(rows, picks)]).toEqual(["p"]);
    const after = tick(rows, picks, "p", false);
    expect(after).toEqual({ picked: [], excluded: [] });
    expect([...effectiveIds(rows, after)]).toEqual(["d"]);
  });

  it("store_lists_become_rows_secrets_first", () => {
    const e = (id: string, name: string, def = false): StoreEntry => ({ id, name, variable: name, value: null, default: def, changed_ms: 0, missing: false, used_by: [] });
    const rows = rowsFromStores([e("s1", "A", true)], [e("e1", "B")], NONE);
    expect(rows.map((r) => [r.id, r.kind, r.ticked])).toEqual([
      ["s1", "secret", true],
      ["e1", "env", false]
    ]);
  });
});

describe("nsb-entry-picker", () => {
  it("defaults_are_pre_ticked_and_secrets_never_show_a_value", async () => {
    const { el } = await mount();
    expect(ticked(el)).toEqual(["s1", "e1"]);
    const heads = [...(el.shadowRoot?.querySelectorAll(".gh") ?? [])].map((h) => text(h.querySelector("h4")));
    expect(heads).toEqual(["Secrets 1 of 4", "Environment 1 of 2"]);
    const secret = el.shadowRoot?.querySelector('tr[data-id="s1"]');
    expect(text(secret)).toContain("default");
    expect(text(secret?.querySelector("td.value"))).toBe("••••••••");
    expect(text(el.shadowRoot?.querySelector('tr[data-id="s3"] td.value'))).toBe("Value missing");
    expect(text(el.shadowRoot?.querySelector('tr[data-id="e2"] td.value'))).toBe("https://staging.internal");
    expect(text(el.shadowRoot?.querySelector('tr[data-id="e2"]'))).not.toContain("default");
    // Each checkbox is named for its entry.
    expect(box(el, "s2")?.label).toBe("Use work-openai (OPENAI_API_KEY)");
  });

  it("ticking_an_entry_replaces_the_other_entry_for_its_variable_with_a_hint", async () => {
    const { el, changes } = await mount();
    await toggle(el, "s4");
    expect(changes).toEqual([{ picked: ["s4"], excluded: ["s1"] }]);
    expect(ticked(el)).toEqual(["s4", "e1"]);
    expect(text(el.shadowRoot?.querySelector(".hint"))).toBe("Replaces GITHUB_TOKEN for this sandbox");
    // Another change clears the hint; a plain tick says nothing.
    await toggle(el, "e2");
    expect(changes.at(-1)).toEqual({ picked: ["s4", "e2"], excluded: ["s1"] });
    expect(el.shadowRoot?.querySelector(".hint")).toBeNull();
    // Unticking a default leaves it out of this sandbox.
    await toggle(el, "e1");
    expect(changes.at(-1)).toEqual({ picked: ["s4", "e2"], excluded: ["s1", "e1"] });
  });

  it("only_its_own_change_events_leave_the_picker", async () => {
    const { el, changes } = await mount();
    await toggle(el, "s2");
    // The kit checkbox's own `change` ({ checked }) does not reach the host,
    // nor does a field's in the store dialog.
    expect(changes).toEqual([{ picked: ["s2"], excluded: [] }]);
    el.shadowRoot?.querySelector("nsb-store-dialog")?.dispatchEvent(new CustomEvent("change", { detail: { value: "x" }, bubbles: true, composed: true }));
    expect(changes).toEqual([{ picked: ["s2"], excluded: [] }]);
  });

  it("new_secret_opens_the_store_dialog_and_ticks_the_saved_entry", async () => {
    const { el, changes } = await mount();
    const link = [...(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => text(b) === "New secret");
    link?.click();
    await settle(el);
    const dialog = el.shadowRoot?.querySelector("nsb-store-dialog");
    expect([dialog?.kind, dialog?.open]).toEqual(["secret", true]);
    // The dialog saved (it calls store_save itself): the entry joins the list, ticked.
    const saved: StoreEntry = { id: "s9", name: "ci-github", variable: "GITHUB_TOKEN", value: null, default: false, changed_ms: 1, missing: false, used_by: [] };
    dialog?.dispatchEvent(new CustomEvent("nsb-store-saved", { detail: { entry: saved, list: { entries: [saved], store: "encrypted secret store" } }, bubbles: true, composed: true }));
    await settle(el);
    expect(changes).toEqual([{ picked: ["s9"], excluded: ["s1"] }]);
    expect(ticked(el)).toEqual(["s9", "e1"]);
    expect(text(el.shadowRoot?.querySelector(".hint"))).toBe("Replaces GITHUB_TOKEN for this sandbox");
    // New variable opens it for Environment.
    [...(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => text(b) === "New variable")?.click();
    await settle(el);
    expect(dialog?.kind).toBe("env");
  });

  it("each_group_table_has_a_heading_row_and_the_env_file_is_its_own_row", async () => {
    const { el } = await mount();
    for (const g of ["secret", "env"]) {
      const heads = [...(el.shadowRoot?.querySelectorAll(`.group.${g} table thead th`) ?? [])].map((th) => text(th));
      // The checkbox column has no title (its header is named for screen readers).
      expect(heads, g).toEqual(["", "Name", "Variable", "Value"]);
      expect(el.shadowRoot?.querySelector(`.group.${g} thead th`)?.getAttribute("aria-label")).toBe("Use");
    }
    // Variable and value in mono; the name in the body font.
    expect(el.shadowRoot?.querySelector('tr[data-id="e1"] th[scope="row"] .nm')).not.toBeNull();
    expect([...(el.shadowRoot?.querySelectorAll(".group.env thead th") ?? [])].every((th) => th.getAttribute("scope") === "col")).toBe(true);
    expect(el.shadowRoot?.querySelector('tr[data-id="e1"] td:nth-child(3) .mono')).not.toBeNull();
    expect(el.shadowRoot?.querySelector('tr[data-id="e1"] td.value .mono')).not.toBeNull();
    // The env file: a row of its own after the groups, label and help, the button at its end.
    const file = el.shadowRoot?.querySelector(".picker > .file");
    // Between them, a slot for the host's own group (the sheet's environment names).
    expect(file?.previousElementSibling?.localName).toBe("slot");
    expect(file?.previousElementSibling?.previousElementSibling?.classList.contains("group")).toBe(true);
    expect(text(file?.querySelector(".lab .label"))).toBe("Env file");
    expect(text(file?.querySelector(".lab .help"))).toBe("Its variables are read when the sandbox starts.");
    expect(text(file?.lastElementChild)).toBe("Load .env file");
  });

  it("empty_groups_say_so_and_the_env_file_has_load_and_remove", async () => {
    const { el } = await mount([]);
    expect(text(el.shadowRoot?.querySelector(".group.secret .empty"))).toBe("No secrets yet.");
    expect(text(el.shadowRoot?.querySelector(".group.env .empty"))).toBe("No variables yet.");
    const events: string[] = [];
    el.addEventListener("nsb-env-load-file", () => events.push("load"));
    el.addEventListener("nsb-env-file-clear", () => events.push("clear"));
    [...(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => text(b) === "Load .env file")?.click();
    el.envFile = "/p/.env";
    el.envFileError = "could not read /p/.env: no such file";
    await settle(el);
    expect(text(el.shadowRoot?.querySelector(".file"))).toContain("/p/.env");
    expect(text(el.shadowRoot?.querySelector(".file-error"))).toBe("could not read /p/.env: no such file");
    [...(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => text(b) === "Remove")?.click();
    expect(events).toEqual(["load", "clear"]);
  });
});
