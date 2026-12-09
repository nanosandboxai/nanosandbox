// Settings → Sandboxes pre-fill the New sandbox sheet; changing a field
// in the sheet never changes the saved defaults.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentOption } from "../src/ipc/bindings/AgentOption";
import type { SandboxDefaults } from "../src/ipc/bindings/SandboxDefaults";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import "../src/components/nsb-new-agent";
import type { NsbNewAgent } from "../src/components/nsb-new-agent";
import { defaultSettings } from "../src/settings";

type El = InstanceType<typeof NsbNewAgent>;

const opt = (name: string, models: string[], cpus: number, memory_mb: number): AgentOption => ({
  name,
  label: name,
  provider: null,
  providers: [],
  models,
  default_model: models[0] ?? null,
  cpus,
  memory_mb,
  browser_sign_in: true
});

const CATALOG = [opt("claude", ["claude-opus-4", "claude-sonnet-4-5"], 2, 2048), opt("codex", ["gpt-5", "gpt-5.4-mini"], 4, 4096)];

function defaults(over: Partial<SandboxDefaults> = {}): SandboxDefaults {
  return { ...defaultSettings().defaults, ...over };
}

async function mount(d: SandboxDefaults | null, initial = {}): Promise<El> {
  stubIpc({
    agents_catalog: () => CATALOG,
    agent_add_command: () => "/add",
    project_status: () => "git, clean",
    env_keys: () => []
  });
  const el = document.createElement("nsb-new-agent") as El;
  el.defaults = d;
  el.initial = initial;
  document.body.append(el);
  await vi.waitFor(() => expect(el.catalog.length).toBe(2));
  await el.updateComplete;
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
});

describe("new sandbox defaults", () => {
  it("defaults_prefill_the_sheet", async () => {
    const el = await mount(
      defaults({ agent: "codex", models: { codex: "gpt-5.4-mini", claude: "claude-sonnet-4-5" }, cpus: 6, memory_mb: 8192, timeout_secs: 900, permissions: "accept-edits" })
    );
    expect(el.req).toMatchObject({ agent: "codex", model: "gpt-5.4-mini", cpus: 6, memory_mb: 8192, timeout_secs: 900, permissions: "accept-edits" });
    expect(el.memoryGb).toBe("8");
    // Another agent takes its own default model; the global resources stay.
    el.shadowRoot?.querySelector<HTMLButtonElement>('[role="radio"][aria-checked="false"]')?.click();
    await el.updateComplete;
    expect(el.req).toMatchObject({ agent: "claude", model: "claude-sonnet-4-5", cpus: 6, memory_mb: 8192 });
  });

  it("built_in_values_without_defaults", async () => {
    const el = await mount(defaults());
    expect(el.req).toMatchObject({ agent: "claude", model: "claude-opus-4", cpus: 2, memory_mb: 2048, timeout_secs: null, permissions: null });
    const none = await mount(null);
    expect(none.req).toMatchObject({ agent: "claude", model: "claude-opus-4", cpus: 2 });
  });

  it("an_unknown_default_agent_falls_back_to_the_first", async () => {
    const el = await mount(defaults({ agent: "cursor" }));
    expect(el.req.agent).toBe("claude");
  });

  it("the_prefill_wins_over_defaults", async () => {
    const el = await mount(defaults({ agent: "codex", cpus: 6 }), { agent: "claude", cpus: 1 });
    expect(el.req).toMatchObject({ agent: "claude", cpus: 1 });
  });

  it("sheet_override_does_not_change_saved_defaults", async () => {
    const d = defaults({ agent: "codex", cpus: 6, models: { codex: "gpt-5" } });
    const snapshot = JSON.stringify(d);
    const el = await mount(d);
    // The kit fields: type into their inner input, then commit (change / blur).
    const inner = (sel: string) => {
      const input = el.shadowRoot?.querySelector(sel)?.shadowRoot?.querySelector("input");
      if (!input) throw new Error(`no ${sel} field`);
      return input;
    };
    const cpus = inner("#cpus");
    cpus.value = "1";
    cpus.dispatchEvent(new Event("input"));
    cpus.dispatchEvent(new Event("change"));
    const model = inner("#model");
    model.value = "gpt-5.4-mini";
    model.dispatchEvent(new Event("input"));
    model.dispatchEvent(new Event("blur"));
    await el.updateComplete;
    expect(el.req).toMatchObject({ cpus: 1, model: "gpt-5.4-mini" });
    expect(JSON.stringify(d)).toBe(snapshot);
    expect(ipcCalls).not.toContain("settings_set");
  });

  // Every control is the kit's (Task 34): Mode is a segmented control, the
  // prompt a multiline field, the add-key entry a kit text field.
  it("kit_controls_drive_mode_prompt_and_added_keys", async () => {
    const el = await mount(defaults());
    const root = el.shadowRoot;
    const mode = root?.querySelector("nsb-segmented");
    expect(mode?.options.map((o) => o.label)).toEqual(["Interactive", "Headless (-p)"]);
    mode?.dispatchEvent(new CustomEvent("change", { detail: { value: "headless" } }));
    await el.updateComplete;
    expect(el.req.headless_prompt).toBe("");
    const prompt = root?.querySelector<HTMLElement & { multiline: boolean }>("#prompt");
    expect(prompt?.multiline).toBe(true);
    const ta = prompt?.shadowRoot?.querySelector("textarea");
    if (!ta) throw new Error("no prompt textarea");
    ta.value = "fix the tests";
    ta.dispatchEvent(new Event("input"));
    ta.dispatchEvent(new Event("change"));
    await el.updateComplete;
    expect(el.req.headless_prompt).toBe("fix the tests");

    root?.querySelector<HTMLButtonElement>("button.chip.add")?.click();
    await el.updateComplete;
    const field = root?.querySelector<HTMLElement & { value: string }>("nsb-text-field.addkey");
    if (!field) throw new Error("no key field");
    field.value = "MY_TOKEN";
    field.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
    await el.updateComplete;
    expect(el.req.use_env).toContain("MY_TOKEN");
    expect(root?.querySelector("nsb-text-field.addkey")).toBeNull();
  });
});
