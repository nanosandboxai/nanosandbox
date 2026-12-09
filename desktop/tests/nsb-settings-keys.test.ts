import { afterEach, describe, expect, it, vi } from "vitest";
import type { ProviderKeys } from "../src/ipc/bindings/ProviderKeys";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import "../src/components/nsb-settings-keys";
import type { NsbSettingsKeys } from "../src/components/nsb-settings-keys";
import { RESERVED_KEY_NAMES, RESOLUTION_ORDER, SHELL_KEY_TIP, SOURCE_CHIP, keyNameError } from "../src/components/nsb-settings-keys";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { NsbChip } from "@nanosandbox/ui/chip";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbRow } from "@nanosandbox/ui/row";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { NsbCombobox } from "@nanosandbox/ui/combobox";
import { defaultSettings, resetSettingsForTests } from "../src/settings";
import { noticeStore } from "../src/notices";

type El = InstanceType<typeof NsbSettingsKeys>;

const VALUE = "sk-ant-typed-in-the-field";

function keysData(over: Partial<ProviderKeys> = {}): ProviderKeys {
  return {
    rows: [
      { key: "ANTHROPIC_API_KEY", used_by: ["claude", "goose"], source: "Keychain", in_keychain: true, added: false },
      { key: "GEMINI_API_KEY", used_by: ["gemini"], source: "Missing", in_keychain: false, added: false },
      { key: "OPENAI_API_KEY", used_by: ["codex", "aider"], source: "Environment", in_keychain: false, added: false },
      { key: "OPENROUTER_API_KEY", used_by: ["goose", "opencode"], source: "LoginShell", in_keychain: false, added: false }
    ],
    catalog: [
      { key: "ANTHROPIC_API_KEY", used_by: ["claude", "goose"] },
      { key: "BAKERYHUB_API_KEY", used_by: ["opencode"] },
      { key: "GEMINI_API_KEY", used_by: ["gemini"] },
      { key: "OPENAI_API_KEY", used_by: ["codex", "aider"] },
      { key: "OPENROUTER_API_KEY", used_by: ["goose", "opencode"] }
    ],
    agents: ["claude", "codex", "gemini", "goose"],
    store: "macOS Keychain",
    import_login_shell: false,
    login_shell: { ran: false, imported: [], error: null },
    ...over
  };
}

/** An added key (Add key) in the keychain, and one without a value. */
const ADDED: ProviderKeys["rows"] = [
  { key: "MY_PROXY_TOKEN", used_by: [], source: "Keychain", in_keychain: true, added: true },
  { key: "TEAM_TOKEN", used_by: ["claude"], source: "Missing", in_keychain: false, added: true }
];

interface Calls {
  set: unknown[];
  save: unknown[];
  remove: unknown[];
  patches: unknown[];
  add: unknown[];
  del: unknown[];
}

function backend(data = keysData()): Calls {
  const calls: Calls = { set: [], save: [], remove: [], patches: [], add: [], del: [] };
  stubIpc({
    key_add: (a) => {
      calls.add.push(a);
      return data;
    },
    key_delete: (a) => {
      calls.del.push(a);
      return data;
    },
    provider_keys: () => data,
    provider_key_set: (a) => {
      calls.set.push(a);
      return data;
    },
    provider_key_save: (a) => {
      calls.save.push(a);
      return data;
    },
    provider_key_remove: (a) => {
      calls.remove.push(a);
      return data;
    },
    settings_set: (a) => {
      calls.patches.push(a.patch);
      return { ...defaultSettings(), keys: { import_login_shell: true, custom: [] } };
    }
  });
  return calls;
}

async function mount(): Promise<El> {
  const el = document.createElement("nsb-settings-keys") as El;
  document.body.append(el);
  await vi.waitFor(() => expect(el.data).not.toBeNull());
  await el.updateComplete;
  return el;
}

const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const row = (el: El, key: string) => [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].find((r) => text(r.querySelector("td")) === key);
const btn = (el: El, label: string) => el.shadowRoot?.querySelector<HTMLElement>(`nsb-button[label="${label}"]`);
const dialog = (el: El) => el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog.confirm");
const formDialog = (el: El) => el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog.key-form");
const valueField = (el: El) => formDialog(el)?.querySelector<NsbTextField>("nsb-text-field[type=password]");
const nameField = (el: El) => formDialog(el)?.querySelector<NsbCombobox>('nsb-row[label="Name"] nsb-combobox');
const saveBtn = (el: El) => [...(formDialog(el)?.querySelectorAll<HTMLElement>('nsb-button[slot="actions"]') ?? [])].pop();
/** Type into the Name combobox's input (it reports `input`, the page upper-cases it). */
async function typeName(el: El, name: string): Promise<void> {
  const input = nameField(el)?.shadowRoot?.querySelector("input");
  if (!input) throw new Error("no name field");
  input.value = name;
  input.dispatchEvent(new Event("input"));
  await el.updateComplete;
  await nameField(el)?.updateComplete;
}
const env = (el: El) => el.shadowRoot?.querySelector('nsb-card[aria-label="Environment"]');

/** The latest notification's title (the page reports outcomes through notify()). */
const noticeTitle = () => noticeStore.items[0]?.title;
/** Every notification as text: a key value must never be in it. */
const noticesText = () => noticeStore.items.map((n) => `${n.title} ${n.detail ?? ""} ${n.raw ?? ""}`).join("\n");

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
  resetSettingsForTests();
});

describe("provider keys section", () => {
  it("lists_names_sources_and_the_variant_a_actions", async () => {
    backend();
    const el = await mount();
    const cells = (r: Element) => [...r.querySelectorAll("td")];
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) => {
      const [key, used, source, acts] = cells(r);
      return [
        text(key),
        text(used),
        source.querySelector<NsbChip>("nsb-chip")?.source,
        [...acts.querySelectorAll("nsb-button")].map((b) => text(b)).join(" ")
      ];
    });
    expect(rows).toEqual([
      ["ANTHROPIC_API_KEY", "claude, goose", "keychain", "Edit Remove"],
      ["GEMINI_API_KEY", "gemini", "missing", "Set key"],
      ["OPENAI_API_KEY", "codex, aider", "environment", "Save to Keychain"],
      ["OPENROUTER_API_KEY", "goose, opencode", "login-shell", "Save to Keychain"]
    ]);
    expect(SOURCE_CHIP).toEqual({ Keychain: "keychain", Environment: "environment", LoginShell: "login-shell", Missing: "missing" });
    // The kit's source chips carry the Variant A tones, marks and labels.
    const chip = row(el, "GEMINI_API_KEY")?.querySelector<NsbChip>("nsb-chip");
    await chip?.updateComplete;
    expect([chip?.tone, text(chip?.shadowRoot?.querySelector("span")), chip?.shadowRoot?.querySelector("slot")?.textContent]).toEqual(["error", "○", "Missing"]);
    expect(btn(el, "Remove ANTHROPIC_API_KEY")?.getAttribute("variant")).toBe("danger");
    expect(el.shadowRoot?.querySelector("nsb-section")?.sub).toContain("Stored in your macOS Keychain");
    expect(text(env(el))).toContain(RESOLUTION_ORDER);
  });

  it("set_key_opens_a_dialog_sends_the_value_once_and_clears_it", async () => {
    const calls = backend();
    const el = await mount();
    expect(formDialog(el)?.open).toBe(false);
    btn(el, "Set key GEMINI_API_KEY")?.click();
    await el.updateComplete;
    const d = formDialog(el);
    expect([d?.open, d?.heading]).toEqual([true, "Set GEMINI_API_KEY"]);
    // No inline form in the table any more.
    expect(el.shadowRoot?.querySelector("table nsb-text-field, table form")).toBeNull();
    const input = valueField(el);
    if (!input) throw new Error("no value field");
    expect([input.type, input.label]).toEqual(["password", "Value for GEMINI_API_KEY"]);
    input.value = VALUE;
    saveBtn(el)?.click();
    expect(input.value).toBe("");
    await vi.waitFor(() => expect(calls.set).toEqual([{ key: "GEMINI_API_KEY", value: VALUE }]));
    await vi.waitFor(() => expect(el.editing).toBe(false));
    expect(el.shadowRoot?.innerHTML).not.toContain(VALUE);
    expect(noticeTitle()).toBe("GEMINI_API_KEY saved to the macOS Keychain");
    expect(noticesText()).not.toContain(VALUE);
  });

  it("edit_never_shows_the_stored_value_and_an_empty_value_is_not_sent", async () => {
    const calls = backend();
    const el = await mount();
    btn(el, "Edit ANTHROPIC_API_KEY")?.click();
    await el.updateComplete;
    expect(formDialog(el)?.heading).toBe("Edit ANTHROPIC_API_KEY");
    expect(valueField(el)?.value).toBe("");
    // Enter in the field sends the form (the input lives in the field's shadow root).
    valueField(el)?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true }));
    await el.updateComplete;
    expect(calls.set).toEqual([]);
    // The error stays in the dialog.
    expect(formDialog(el)?.open).toBe(true);
    expect(text(formDialog(el)?.querySelector('[role="alert"]'))).toBe("Type a value for ANTHROPIC_API_KEY");
  });

  it("a_failed_save_keeps_the_error_in_the_dialog", async () => {
    stubIpc({
      provider_keys: () => keysData(),
      provider_key_set: () => {
        throw { code: "Conflict", message: "Keychain write GEMINI_API_KEY: denied." };
      }
    });
    const el = await mount();
    btn(el, "Set key GEMINI_API_KEY")?.click();
    await el.updateComplete;
    const input = valueField(el);
    if (!input) throw new Error("no value field");
    input.value = VALUE;
    saveBtn(el)?.click();
    await vi.waitFor(() => expect(text(formDialog(el)?.querySelector('[role="alert"]'))).toBe("Keychain write GEMINI_API_KEY: denied."));
    expect(formDialog(el)?.open).toBe(true);
    expect(input.value).toBe("");
    expect(el.shadowRoot?.querySelector('nsb-section > [role="alert"]')).toBeNull();
  });

  it("a_failed_add_reloads_the_list", async () => {
    let loads = 0;
    const half = keysData({ rows: [...keysData().rows, { key: "MY_PROXY_TOKEN", used_by: [], source: "Missing", in_keychain: false, added: true }] });
    stubIpc({
      provider_keys: () => (++loads === 1 ? keysData() : half),
      key_add: () => {
        throw { code: "Conflict", message: "MY_PROXY_TOKEN was added, but its value was not saved: denied" };
      }
    });
    const el = await mount();
    el.shadowRoot?.querySelector<HTMLElement>('nsb-card[aria-label="Keys"] nsb-button[slot="actions"]')?.click();
    await el.updateComplete;
    await typeName(el, "MY_PROXY_TOKEN");
    const value = valueField(el);
    if (!value) throw new Error("no value field");
    value.value = VALUE;
    saveBtn(el)?.click();
    await vi.waitFor(() => expect(row(el, "MY_PROXY_TOKEN")).toBeDefined());
    expect(text(formDialog(el)?.querySelector('[role="alert"]'))).toContain("its value was not saved");
    expect(formDialog(el)?.open).toBe(true);
  });

  it("a_second_enter_during_a_slow_save_sends_nothing", async () => {
    const sets: unknown[] = [];
    const pending: { finish?: () => void } = {};
    stubIpc({
      provider_keys: () => keysData(),
      provider_key_set: (a) => {
        sets.push(a);
        return new Promise((resolve) => {
          pending.finish = () => resolve(keysData());
        });
      }
    });
    const el = await mount();
    btn(el, "Set key GEMINI_API_KEY")?.click();
    await el.updateComplete;
    const field = valueField(el);
    if (!field) throw new Error("no value field");
    const enter = () => field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true, cancelable: true }));
    field.value = VALUE;
    enter();
    await vi.waitFor(() => expect(sets).toHaveLength(1));
    expect(el.busy).toBe(true);
    // Typed again while the first save is still running: neither Enter nor Save sends it.
    field.value = VALUE;
    enter();
    saveBtn(el)?.click();
    await el.updateComplete;
    expect(sets).toEqual([{ key: "GEMINI_API_KEY", value: VALUE }]);
    pending.finish?.();
    await vi.waitFor(() => expect(el.busy).toBe(false));
    expect(sets).toHaveLength(1);
  });

  it("add_key_validates_the_name_as_typed_and_suggests_catalog_keys", async () => {
    const calls = backend();
    const el = await mount();
    const add = [...(el.shadowRoot?.querySelectorAll<HTMLElement>('nsb-card[aria-label="Keys"] nsb-button[slot="actions"]') ?? [])];
    expect(add.map((b) => text(b))).toEqual(["Add key"]);
    add[0]?.click();
    await el.updateComplete;
    expect([formDialog(el)?.open, formDialog(el)?.heading]).toEqual([true, "Add key"]);
    // Sent empty: asks for a name, sends nothing.
    saveBtn(el)?.click();
    await el.updateComplete;
    expect(text(formDialog(el)?.querySelector('[role="alert"]'))).toBe("Type a key name");
    for (const [typed, why] of [
      ["path", "PATH is reserved for the sandbox or the runtime"],
      ["NANOSB_HOME", "NANOSB_HOME is reserved for the sandbox or the runtime"],
      ["DYLD_X", "DYLD_X is reserved for the sandbox or the runtime"],
      ["1KEY", "Use 2–64 capital letters, digits and _, not starting with a digit"],
      ["MY-KEY", "Use 2–64 capital letters, digits and _, not starting with a digit"],
      ["GEMINI_API_KEY", "GEMINI_API_KEY is already in the list; use its Set key or Edit"]
    ]) {
      await typeName(el, typed);
      expect(nameField(el)?.error, typed).toBe(why);
    }
    saveBtn(el)?.click();
    await el.updateComplete;
    expect(calls.add).toEqual([]);
    // Suggestions come from the whole catalog, minus the listed keys, with who reads them.
    const name = nameField(el);
    if (!name) throw new Error("no name field");
    expect(name.options).toEqual([{ value: "BAKERYHUB_API_KEY", detail: "opencode" }]);
    await typeName(el, "bakery");
    expect(name.error).toBe("");
    const shown = () => [...(name.shadowRoot?.querySelectorAll('[role="option"]') ?? [])].map((o) => text(o));
    expect(shown()).toEqual(["BAKERYHUB_API_KEYopencode"]);
    await typeName(el, "nothing_like_it");
    expect(shown()).toEqual([]);
    await typeName(el, "API_KEY");
    expect(shown()).toEqual(["BAKERYHUB_API_KEYopencode"]);
    // ↓ and Enter pick it; that Enter does not send the dialog.
    const input = name.shadowRoot?.querySelector("input");
    input?.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, composed: true, cancelable: true }));
    await name.updateComplete;
    input?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true, cancelable: true }));
    await el.updateComplete;
    expect(calls.add).toEqual([]);
    // A catalog key goes to the agents that accept it (read-only).
    expect(nameField(el)?.value).toBe("BAKERYHUB_API_KEY");
    expect(text(formDialog(el)?.querySelector('nsb-row[label="Pass to"]'))).toContain("opencode");
    expect(formDialog(el)?.querySelector("nsb-checkbox")).toBeNull();
    saveBtn(el)?.click();
    await vi.waitFor(() => expect(calls.add).toEqual([{ name: "BAKERYHUB_API_KEY", agents: [], value: null }]));
    await vi.waitFor(() => expect(el.editing).toBe(false));
    expect(noticeTitle()).toBe("BAKERYHUB_API_KEY added");
  });

  it("add_key_passes_a_custom_key_to_all_or_chosen_agents", async () => {
    const calls = backend();
    const el = await mount();
    el.shadowRoot?.querySelector<HTMLElement>('nsb-card[aria-label="Keys"] nsb-button[slot="actions"]')?.click();
    await el.updateComplete;
    await typeName(el, "my_proxy_token");
    expect(nameField(el)?.value).toBe("MY_PROXY_TOKEN");
    const all = formDialog(el)?.querySelector<NsbCheckbox>('nsb-row[label="Pass to"] nsb-checkbox');
    expect([text(all), all?.checked]).toEqual(["All agents", true]);
    all?.click();
    await el.updateComplete;
    const agents = [...(formDialog(el)?.querySelectorAll<NsbCheckbox>('[aria-label="Agents"] nsb-checkbox') ?? [])];
    expect(agents.map((c) => text(c))).toEqual(["claude", "codex", "gemini", "goose"]);
    // None chosen: refused in the dialog.
    saveBtn(el)?.click();
    await el.updateComplete;
    expect(text(formDialog(el)?.querySelector('[role="alert"]'))).toBe("Choose the agents that get it, or All agents");
    agents[1]?.click();
    agents[0]?.click();
    await el.updateComplete;
    const value = valueField(el);
    if (!value) throw new Error("no value field");
    value.value = VALUE;
    saveBtn(el)?.click();
    expect(value.value).toBe("");
    await vi.waitFor(() => expect(calls.add).toEqual([{ name: "MY_PROXY_TOKEN", agents: ["claude", "codex"], value: VALUE }]));
    await vi.waitFor(() => expect(noticeTitle()).toBe("MY_PROXY_TOKEN added and its value saved to the macOS Keychain"));
    expect(el.shadowRoot?.innerHTML).not.toContain(VALUE);
  });

  it("row_actions_follow_the_source_and_added_rows_can_be_deleted", async () => {
    const calls = backend(keysData({ rows: [...keysData().rows, ...ADDED] }));
    const el = await mount();
    const acts = (key: string) => [...(row(el, key)?.querySelectorAll("td.acts nsb-button") ?? [])].map((b) => text(b));
    expect(acts("MY_PROXY_TOKEN")).toEqual(["Edit", "Remove", "Delete"]);
    expect(acts("TEAM_TOKEN")).toEqual(["Set key", "Delete"]);
    expect(acts("OPENAI_API_KEY")).toEqual(["Save to Keychain"]);
    expect(acts("ANTHROPIC_API_KEY")).toEqual(["Edit", "Remove"]);
    expect(text(row(el, "MY_PROXY_TOKEN")?.querySelectorAll("td")[1])).toBe("All agents");
    expect(text(row(el, "TEAM_TOKEN")?.querySelectorAll("td")[1])).toBe("claude");
    // Environment / login-shell rows say why they have no Remove.
    expect(row(el, "OPENAI_API_KEY")?.querySelector("nsb-tooltip")?.getAttribute("text")).toBe(SHELL_KEY_TIP);
    // Fixed columns: Key 34 %, Used by 26 %, Source 16 %, actions 24 %.
    const style = el.shadowRoot?.adoptedStyleSheets.flatMap((sh) => [...sh.cssRules].map((r) => r.cssText)).join("\n") ?? "";
    expect(style).toMatch(/table-layout: fixed/);

    btn(el, "Delete MY_PROXY_TOKEN")?.click();
    await el.updateComplete;
    const d = dialog(el);
    if (!d) throw new Error("no dialog");
    expect([d.open, d.heading, d.tone]).toEqual([true, "Delete MY_PROXY_TOKEN?", "danger"]);
    expect(text(d)).toContain("from the macOS Keychain and the key from this list");
    d.querySelector<HTMLElement>('nsb-button[data-close="cancel"]')?.click();
    await vi.waitFor(() => expect(el.asking).toBe(false));
    expect(calls.del).toEqual([]);
    btn(el, "Delete MY_PROXY_TOKEN")?.click();
    await el.updateComplete;
    d.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(calls.del).toEqual([{ name: "MY_PROXY_TOKEN" }]));
    expect(noticeTitle()).toBe("MY_PROXY_TOKEN deleted");
  });

  it("key_names_follow_the_apps_rule", () => {
    const d = { rows: keysData().rows, catalog: keysData().catalog };
    expect(keyNameError("", d)).toBe("Type a key name");
    expect(keyNameError("MY_KEY", d)).toBe("");
    expect(keyNameError("BAKERYHUB_API_KEY", d)).toBe("");
    expect(keyNameError("A", d)).toMatch(/^Use 2–64/);
    expect(keyNameError(`A${"B".repeat(64)}`, d)).toMatch(/^Use 2–64/);
    for (const r of ["HOME", "USER", "SHELL", "TERM", "LANG", "PWD", "TMPDIR", "LD_PRELOAD", "KRUN_INIT"]) {
      expect(keyNameError(r, d)).toContain("reserved");
    }
    expect(RESERVED_KEY_NAMES).toHaveLength(12);
  });

  it("a_failed_import_toggle_snaps_back_every_time", async () => {
    const patches: unknown[] = [];
    stubIpc({
      provider_keys: () => keysData(),
      settings_set: (a) => {
        patches.push(a.patch);
        throw { code: "Conflict", message: "settings.json is read-only" };
      }
    });
    const el = await mount();
    const tog = env(el)?.querySelector<NsbSwitch>("nsb-switch");
    if (!tog) throw new Error("no switch");
    for (let i = 1; i <= 2; i++) {
      tog.click();
      await vi.waitFor(() => expect(patches).toHaveLength(i));
      await vi.waitFor(() => expect(noticeStore.items).toHaveLength(i));
      expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not change the login-shell import", detail: "settings.json is read-only." });
      await el.updateComplete;
      // Off again after each failure, the second one with the same message too.
      await vi.waitFor(() => expect(tog.checked).toBe(false));
    }
    expect(patches).toEqual([{ keys: { import_login_shell: true } }, { keys: { import_login_shell: true } }]);
  });

  it("remove_and_save_ask_first", async () => {
    const calls = backend();
    const el = await mount();
    expect(dialog(el)?.open).toBe(false);
    btn(el, "Remove ANTHROPIC_API_KEY")?.click();
    await el.updateComplete;
    const d = dialog(el);
    if (!d) throw new Error("no dialog");
    expect([d.open, d.heading, d.tone]).toEqual([true, "Remove ANTHROPIC_API_KEY?", "danger"]);
    await d.updateComplete;
    expect(d.shadowRoot?.querySelector("dialog")?.getAttribute("role")).toBe("alertdialog");
    const confirm = d.querySelector<HTMLElement>('nsb-button[data-close="confirm"]');
    expect([text(confirm), confirm?.getAttribute("variant"), confirm?.hasAttribute("solid")]).toEqual(["Remove", "danger", true]);
    expect(calls.remove).toEqual([]);
    // Cancel closes without removing.
    d.querySelector<HTMLElement>('nsb-button[data-close="cancel"]')?.click();
    await vi.waitFor(() => expect(el.asking).toBe(false));
    expect(calls.remove).toEqual([]);
    btn(el, "Remove ANTHROPIC_API_KEY")?.click();
    await el.updateComplete;
    confirm?.click();
    await vi.waitFor(() => expect(calls.remove).toEqual([{ key: "ANTHROPIC_API_KEY" }]));

    btn(el, "Save OPENROUTER_API_KEY to Keychain")?.click();
    await el.updateComplete;
    expect([d.open, d.tone]).toEqual([true, "default"]);
    expect(text(d)).toContain("from the login shell");
    d.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(calls.save).toEqual([{ key: "OPENROUTER_API_KEY" }]));
  });

  it("login_shell_import_is_off_by_default_and_toggles", async () => {
    const calls = backend(keysData({ import_login_shell: false }));
    const el = await mount();
    const tog = env(el)?.querySelector<NsbSwitch>("nsb-switch");
    expect(tog?.checked).toBe(false);
    // Named by its row.
    expect(tog?.label).toBe("Import from login shell");
    tog?.click();
    await vi.waitFor(() => expect(calls.patches).toEqual([{ keys: { import_login_shell: true } }]));
    expect(ipcCalls).toContain("settings_set");
  });

  it("shows_the_imports_result", async () => {
    backend(keysData({ login_shell: { ran: true, imported: ["OPENROUTER_API_KEY"], error: null } }));
    const el = await mount();
    el.settings = { ...defaultSettings(), keys: { import_login_shell: true, custom: [] } };
    await el.updateComplete;
    expect(text(env(el))).toContain("Imported at launch: OPENROUTER_API_KEY");
    // Row rule: the explanation and the result sit under the label (the row's help slot); the switch alone on the right.
    const row = env(el)?.querySelector<NsbRow>("nsb-row");
    expect(text(row?.querySelector('[slot="help"]'))).toContain("Imported at launch: OPENROUTER_API_KEY");
    expect([...(row?.children ?? [])].filter((c) => c.slot === "").map((c) => c.localName)).toEqual(["nsb-switch"]);
    el.remove();
    backend(keysData({ login_shell: { ran: true, imported: [], error: "/bin/zsh did not finish within 3 s" } }));
    const failed = await mount();
    failed.settings = { ...defaultSettings(), keys: { import_login_shell: true, custom: [] } };
    await failed.updateComplete;
    expect(text(env(failed)?.querySelector('[role="alert"]'))).toContain("did not finish within 3 s");
  });
});
