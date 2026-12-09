import { afterEach, describe, expect, it, vi } from "vitest";
import type { ProviderKeys } from "../src/ipc/bindings/ProviderKeys";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import "../src/components/nsb-settings-keys";
import type { NsbSettingsKeys } from "../src/components/nsb-settings-keys";
import { RESOLUTION_ORDER, SOURCE_CHIP } from "../src/components/nsb-settings-keys";
import type { NsbChip } from "@nanosandbox/ui/chip";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbRow } from "@nanosandbox/ui/row";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import { defaultSettings, resetSettingsForTests } from "../src/settings";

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
    catalog: [],
    agents: [],
    store: "macOS Keychain",
    import_login_shell: false,
    login_shell: { ran: false, imported: [], error: null },
    ...over
  };
}

interface Calls {
  set: unknown[];
  save: unknown[];
  remove: unknown[];
  patches: unknown[];
}

function backend(data = keysData()): Calls {
  const calls: Calls = { set: [], save: [], remove: [], patches: [] };
  stubIpc({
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
const dialog = (el: El) => el.shadowRoot?.querySelector<NsbDialog>("nsb-dialog");
const env = (el: El) => el.shadowRoot?.querySelector('nsb-card[aria-label="Environment"]');

afterEach(() => {
  document.body.innerHTML = "";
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

  it("sets_a_value_once_and_clears_the_field", async () => {
    const calls = backend();
    const el = await mount();
    btn(el, "Set key GEMINI_API_KEY")?.click();
    await el.updateComplete;
    const input = el.shadowRoot?.querySelector<NsbTextField>('nsb-text-field[label="Value for GEMINI_API_KEY"]');
    if (!input) throw new Error("no value field");
    expect(input.type).toBe("password");
    await input.updateComplete;
    expect(input.shadowRoot?.querySelector("input")?.type).toBe("password");
    input.value = VALUE;
    await input.updateComplete;
    input.closest("form")?.dispatchEvent(new Event("submit", { cancelable: true }));
    expect(input.value).toBe("");
    await input.updateComplete;
    expect(input.shadowRoot?.querySelector("input")?.value).toBe("");
    await vi.waitFor(() => expect(calls.set).toEqual([{ key: "GEMINI_API_KEY", value: VALUE }]));
    await vi.waitFor(() => expect(el.editing).toBeNull());
    expect(el.shadowRoot?.innerHTML).not.toContain(VALUE);
    expect(text(el.shadowRoot?.querySelector('[role="status"]'))).toBe("GEMINI_API_KEY saved to the macOS Keychain");
  });

  it("an_empty_value_is_not_sent", async () => {
    const calls = backend();
    const el = await mount();
    btn(el, "Edit ANTHROPIC_API_KEY")?.click();
    await el.updateComplete;
    // Enter in the field submits its form (the input lives in the field's shadow root).
    el.shadowRoot?.querySelector("nsb-text-field")?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true }));
    await el.updateComplete;
    expect(calls.set).toEqual([]);
    expect(text(el.shadowRoot?.querySelector('[role="alert"]'))).toBe("Type a value for ANTHROPIC_API_KEY");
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
    const field = el.shadowRoot?.querySelector<NsbTextField>('nsb-text-field[label="Value for GEMINI_API_KEY"]');
    if (!field) throw new Error("no value field");
    const enter = () => field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true, cancelable: true }));
    const form = field.closest("form");
    if (!form) throw new Error("no form");
    // happy-dom's requestSubmit: count what reaches the form.
    let submits = 0;
    form.addEventListener("submit", () => submits++);
    field.value = VALUE;
    enter();
    await vi.waitFor(() => expect(sets).toHaveLength(1));
    expect(el.busy).toBe(true);
    // Typed again while the first save is still running: neither Enter nor a submit sends it.
    field.value = VALUE;
    enter();
    form.dispatchEvent(new Event("submit", { cancelable: true }));
    await el.updateComplete;
    expect(sets).toEqual([{ key: "GEMINI_API_KEY", value: VALUE }]);
    expect(submits).toBe(2);
    expect(pending.finish).toBeDefined();
    pending.finish?.();
    await vi.waitFor(() => expect(el.busy).toBe(false));
    expect(sets).toHaveLength(1);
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
      await vi.waitFor(() => expect(text(el.shadowRoot?.querySelector('[role="alert"]'))).toBe("settings.json is read-only"));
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
