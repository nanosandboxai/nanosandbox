import { afterEach, describe, expect, it, vi } from "vitest";
import type { ProviderKeys } from "../src/ipc/bindings/ProviderKeys";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import "../src/components/nsb-settings-keys";
import type { NsbSettingsKeys } from "../src/components/nsb-settings-keys";
import { RESOLUTION_ORDER } from "../src/components/nsb-settings-keys";
import { defaultSettings, resetSettingsForTests } from "../src/settings";

type El = InstanceType<typeof NsbSettingsKeys>;

const VALUE = "sk-ant-typed-in-the-field";

function keysData(over: Partial<ProviderKeys> = {}): ProviderKeys {
  return {
    rows: [
      { key: "ANTHROPIC_API_KEY", used_by: ["claude", "goose"], source: "Keychain", in_keychain: true },
      { key: "GEMINI_API_KEY", used_by: ["gemini"], source: "Missing", in_keychain: false },
      { key: "OPENAI_API_KEY", used_by: ["codex", "aider"], source: "Environment", in_keychain: false },
      { key: "OPENROUTER_API_KEY", used_by: ["goose", "opencode"], source: "LoginShell", in_keychain: false }
    ],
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
      return { ...defaultSettings(), keys: { import_login_shell: true } };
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
const btn = (el: El, label: string) => el.shadowRoot?.querySelector<HTMLButtonElement>(`button[aria-label="${label}"]`);

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
  resetSettingsForTests();
});

describe("provider keys section", () => {
  it("lists_names_sources_and_the_variant_a_actions", async () => {
    backend();
    const el = await mount();
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) => [...r.querySelectorAll("td")].map((c) => text(c)));
    expect(rows).toEqual([
      ["ANTHROPIC_API_KEY", "claude, goose", "● Keychain", "Replace… Remove"],
      ["GEMINI_API_KEY", "gemini", "○ Missing", "Set…"],
      ["OPENAI_API_KEY", "codex, aider", "● Environment", "Save to Keychain…"],
      ["OPENROUTER_API_KEY", "goose, opencode", "● Login shell", "Save to Keychain…"]
    ]);
    expect(row(el, "ANTHROPIC_API_KEY")?.querySelector(".chip.ok")).not.toBeNull();
    expect(row(el, "GEMINI_API_KEY")?.querySelector(".chip.e")).not.toBeNull();
    expect(row(el, "OPENAI_API_KEY")?.querySelector(".chip.v")).not.toBeNull();
    expect(text(el.shadowRoot?.querySelector(".sub"))).toContain("Stored in your macOS Keychain");
    expect(text(el.shadowRoot?.querySelector('section[aria-label="Environment"]'))).toContain(RESOLUTION_ORDER);
  });

  it("sets_a_value_once_and_clears_the_field", async () => {
    const calls = backend();
    const el = await mount();
    btn(el, "Set… GEMINI_API_KEY")?.click();
    await el.updateComplete;
    const input = el.shadowRoot?.querySelector<HTMLInputElement>('input[aria-label="Value for GEMINI_API_KEY"]');
    if (!input) throw new Error("no value field");
    expect(input.type).toBe("password");
    input.value = VALUE;
    input.closest("form")?.dispatchEvent(new Event("submit", { cancelable: true }));
    expect(input.value).toBe("");
    await vi.waitFor(() => expect(calls.set).toEqual([{ key: "GEMINI_API_KEY", value: VALUE }]));
    await vi.waitFor(() => expect(el.editing).toBeNull());
    expect(el.shadowRoot?.innerHTML).not.toContain(VALUE);
    expect(text(el.shadowRoot?.querySelector('[role="status"]'))).toBe("GEMINI_API_KEY saved to the macOS Keychain");
  });

  it("an_empty_value_is_not_sent", async () => {
    const calls = backend();
    const el = await mount();
    btn(el, "Replace… ANTHROPIC_API_KEY")?.click();
    await el.updateComplete;
    el.shadowRoot?.querySelector("form")?.dispatchEvent(new Event("submit", { cancelable: true }));
    await el.updateComplete;
    expect(calls.set).toEqual([]);
    expect(text(el.shadowRoot?.querySelector('[role="alert"]'))).toBe("Type a value for ANTHROPIC_API_KEY");
  });

  it("remove_and_save_ask_first", async () => {
    const calls = backend();
    const el = await mount();
    btn(el, "Remove ANTHROPIC_API_KEY")?.click();
    await el.updateComplete;
    const dialog = el.shadowRoot?.querySelector('[role="alertdialog"]');
    expect(dialog?.getAttribute("aria-label")).toBe("Remove ANTHROPIC_API_KEY?");
    expect(calls.remove).toEqual([]);
    dialog?.querySelector<HTMLButtonElement>(".btn.danger")?.click();
    await vi.waitFor(() => expect(calls.remove).toEqual([{ key: "ANTHROPIC_API_KEY" }]));

    btn(el, "Save OPENROUTER_API_KEY to Keychain")?.click();
    await el.updateComplete;
    expect(text(el.shadowRoot?.querySelector('[role="alertdialog"] p'))).toContain("from the login shell");
    el.shadowRoot?.querySelector<HTMLButtonElement>('[role="alertdialog"] .btn.danger')?.click();
    await vi.waitFor(() => expect(calls.save).toEqual([{ key: "OPENROUTER_API_KEY" }]));
  });

  it("login_shell_import_is_off_by_default_and_toggles", async () => {
    const calls = backend(keysData({ import_login_shell: false }));
    const el = await mount();
    const tog = el.shadowRoot?.querySelector<HTMLButtonElement>('[role="switch"]');
    expect(tog?.getAttribute("aria-checked")).toBe("false");
    tog?.click();
    await vi.waitFor(() => expect(calls.patches).toEqual([{ keys: { import_login_shell: true } }]));
    expect(ipcCalls).toContain("settings_set");
  });

  it("shows_the_imports_result", async () => {
    backend(keysData({ login_shell: { ran: true, imported: ["OPENROUTER_API_KEY"], error: null } }));
    const el = await mount();
    el.settings = { ...defaultSettings(), keys: { import_login_shell: true } };
    await el.updateComplete;
    expect(text(el.shadowRoot?.querySelector('section[aria-label="Environment"]'))).toContain("Imported at launch: OPENROUTER_API_KEY");
    // Row rule: the explanation and the result sit under the label; the switch alone on the right.
    const row = el.shadowRoot?.querySelector('section[aria-label="Environment"] .row');
    expect([...(row?.children ?? [])].map((c) => c.className)).toEqual(["lab", "val"]);
    expect(text(row?.querySelector(".lab .help"))).toContain("Imported at launch: OPENROUTER_API_KEY");
    expect([...(row?.querySelector(".val")?.children ?? [])].map((c) => c.getAttribute("role"))).toEqual(["switch"]);
    el.remove();
    backend(keysData({ login_shell: { ran: true, imported: [], error: "/bin/zsh did not finish within 3 s" } }));
    const failed = await mount();
    failed.settings = { ...defaultSettings(), keys: { import_login_shell: true } };
    await failed.updateComplete;
    expect(text(failed.shadowRoot?.querySelector('section[aria-label="Environment"] [role="alert"]'))).toContain("did not finish within 3 s");
  });
});
