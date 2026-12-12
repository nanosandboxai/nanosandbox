import { describe, expect, it, vi } from "vitest";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { SecretsOverview } from "../src/ipc/bindings/SecretsOverview";

const ipc = vi.hoisted(() => ({
  data: { sandboxes: [], rows: [], failed: [] } as SecretsOverview,
  calls: [] as unknown[][],
  setError: null as unknown,
  failKey: ""
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    secretsOverview: async () => {
      ipc.calls.push(["secretsOverview"]);
      return ipc.data;
    },
    secretSet: async (...args: unknown[]) => {
      ipc.calls.push(["secretSet", ...args]);
      if (ipc.setError) throw ipc.setError;
    },
    secretRemove: async (...args: unknown[]) => {
      ipc.calls.push(["secretRemove", ...args]);
      if (args[1] === ipc.failKey) throw { code: "Internal", message: "exec channel is not available" };
    }
  };
});

const { noticeStore } = await import("../src/notices");
const { NsbSecrets, SET_NEEDS_RUNNING, secretsSummary, validSecretKey } = await import("../src/components/nsb-secrets");

type El = InstanceType<typeof NsbSecrets>;

async function settle(el: El): Promise<void> {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
}

const text = (el: Element) => (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();

async function mount(caps: string[] = ["lifecycle", "secrets"]): Promise<El> {
  ipc.calls = [];
  const el = document.createElement("nsb-secrets") as El;
  el.capabilities = caps;
  document.body.append(el);
  await settle(el);
  await settle(el);
  return el;
}

/**
 * Remove `el` with nothing focused inside it. The dialog focuses the
 * Sandbox select (a delegatesFocus host); happy-dom's
 * `ShadowRoot.activeElement` throws on a focused host nested in another
 * shadow root, or one left in a detached tree, which the next dialog asks.
 */
function drop(el: El): void {
  for (const f of el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-select, nsb-text-field") ?? []) {
    f.shadowRoot?.querySelector<HTMLElement>("input, button")?.blur();
    f.blur();
  }
  el.remove();
}

function button(el: El, label: string): HTMLButtonElement {
  const b = [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
    (x) => x.textContent?.trim() === label || x.getAttribute("aria-label") === label
  );
  if (!b) throw new Error(`no button ${label}`);
  return b;
}

const RUNNING: SecretsOverview = {
  sandboxes: ["claude-a3f9c1", "codex-7be210"],
  rows: [
    { sandbox: "claude-a3f9c1", key: "GITHUB_TOKEN" },
    { sandbox: "codex-7be210", key: "OPENAI_API_KEY" }
  ],
  failed: [{ sandbox: "web-preview", error: { code: "Internal", message: "exec channel is not available" } }]
};

describe("nsb-secrets", () => {
  it("without_the_capability_says_so_and_asks_nothing", async () => {
    const el = await mount(["lifecycle"]);
    expect(text(el)).toContain("This runtime does not advertise the secrets capability.");
    expect(ipc.calls).toEqual([]);
    el.remove();
  });

  it("with_no_running_sandbox_is_an_honest_empty_state", async () => {
    ipc.data = { sandboxes: [], rows: [], failed: [] };
    const el = await mount();
    // No page info line about where secrets live (removed, polish 4).
    expect(text(el)).not.toContain("lost when it stops");
    expect(el.shadowRoot?.querySelector(".info")).toBeNull();
    expect(text(el)).toContain("No running sandbox, so no secrets.");
    expect(el.shadowRoot?.querySelector("table")).toBeNull();
    const set = button(el, "Set secret");
    expect([set.disabled, set.title]).toEqual([true, SET_NEEDS_RUNNING]);
    expect(el.shadowRoot?.querySelector(".sub")?.textContent).toBe("0 secrets · 0 running sandboxes · in memory");
    el.remove();
  });

  it("lists_names_per_sandbox_and_reports_failures", async () => {
    ipc.data = RUNNING;
    const el = await mount();
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) =>
      [...r.querySelectorAll("td")].slice(1, 3).map((c) => c.textContent?.trim())
    );
    expect(rows).toEqual([
      ["GITHUB_TOKEN", "claude-a3f9c1"],
      ["OPENAI_API_KEY", "codex-7be210"]
    ]);
    expect(el.shadowRoot?.querySelector("td.key")).not.toBeNull(); // mono
    expect(text(el)).toContain("Could not list web-preview's secrets: Exec channel is not available.");
    expect(secretsSummary(RUNNING)).toBe("2 secrets · 2 running sandboxes · in memory");
    el.remove();
  });

  it("set_secret_opens_a_dialog_and_nothing_under_the_title", async () => {
    ipc.data = RUNNING;
    const el = await mount();
    const dialog = () => el.shadowRoot?.querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.set");
    expect(dialog()?.open).toBe(false);
    button(el, "Set secret").click();
    await el.updateComplete;
    expect([dialog()?.open, dialog()?.heading]).toEqual([true, "Set secret"]);
    // No inline form under the page title any more: every field is in the dialog.
    expect(el.shadowRoot?.querySelector("form")).toBeNull();
    const fields = [...(el.shadowRoot?.querySelectorAll("nsb-select, nsb-text-field") ?? [])];
    expect(fields).toHaveLength(3);
    expect(fields.every((f) => f.closest("nsb-dialog.set"))).toBe(true);
    const rows = [...(dialog()?.querySelectorAll<HTMLElement & { label: string }>("nsb-row") ?? [])].map((r) => r.label);
    expect(rows).toEqual(["Sandbox", "Secret name", "Secret value"]);
    // Focus starts on the first field.
    expect(dialog()?.querySelector("nsb-select")?.hasAttribute("autofocus")).toBe(true);
    const actions = [...(dialog()?.querySelectorAll<HTMLElement>('[slot="actions"]') ?? [])].map((b) => [b.textContent?.trim(), b.getAttribute("variant")]);
    expect(actions).toEqual([
      ["Cancel", "outline"],
      ["Set", "filled"]
    ]);
    drop(el);
  });

  it("sets_a_secret_and_clears_the_value", async () => {
    ipc.data = RUNNING;
    noticeStore.reset();
    const el = await mount();
    button(el, "Set secret").click();
    await el.updateComplete;
    const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.set");
    const select = dialog?.querySelector("nsb-select");
    expect(select?.options.map((o) => o.value)).toEqual(["claude-a3f9c1", "codex-7be210"]);
    const value = dialog?.querySelector<NsbTextField>("nsb-text-field.value");
    expect(value?.type).toBe("password");
    el.target = "codex-7be210";
    el.key = "ANTHROPIC_API_KEY";
    await el.updateComplete;
    if (value) value.value = "sk-s3cret";
    // Enter in a field sends.
    value?.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, composed: true }));
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["secretSet", "codex-7be210", "ANTHROPIC_API_KEY", "sk-s3cret"]));
    await settle(el);
    expect(value?.value).toBe("");
    expect([el.setting, dialog?.open]).toEqual([false, false]);
    expect(el.shadowRoot?.textContent).not.toContain("sk-s3cret");
    expect(noticeStore.items.map((n) => [n.tone, n.title])).toEqual([["success", "ANTHROPIC_API_KEY set in codex-7be210"]]);
    drop(el);
  });

  it("an_invalid_name_never_reaches_the_runtime", async () => {
    ipc.data = RUNNING;
    const el = await mount();
    button(el, "Set secret").click();
    await el.updateComplete;
    const name = el.shadowRoot?.querySelector<NsbTextField>("nsb-dialog.set nsb-text-field.name");
    const value = el.shadowRoot?.querySelector<NsbTextField>("nsb-dialog.set nsb-text-field.value");
    // Empty fields: each says so under itself, nothing is sent.
    ipc.calls = [];
    await el.submit();
    await el.updateComplete;
    expect(ipc.calls).toEqual([]);
    el.key = "1BAD";
    await el.updateComplete;
    if (value) value.value = "v";
    await el.submit();
    await el.updateComplete;
    expect(ipc.calls).toEqual([]);
    expect(el.setting).toBe(true);
    expect(name?.validationMessage).toBe("Start with a letter or _");
    // Set stays off while the name breaks its rule.
    const set = [...(el.shadowRoot?.querySelectorAll<HTMLElement & { disabled: boolean }>('nsb-dialog.set [slot="actions"]') ?? [])].find((b) => b.textContent?.trim() === "Set");
    expect(set?.disabled).toBe(true);
    expect([validSecretKey("_X9"), validSecretKey("A-B")]).toEqual([true, false]);
    drop(el);
  });

  it("a_failed_set_keeps_the_dialog_open_and_notifies", async () => {
    ipc.data = RUNNING;
    ipc.setError = { code: "Internal", message: "exec channel is not available" };
    noticeStore.reset();
    const el = await mount();
    button(el, "Set secret").click();
    await el.updateComplete;
    const value = el.shadowRoot?.querySelector<NsbTextField>("nsb-dialog.set nsb-text-field.value");
    el.key = "API_TOKEN";
    await el.updateComplete;
    if (value) value.value = "t0ken";
    await el.submit();
    await el.updateComplete;
    expect(ipc.calls).toContainEqual(["secretSet", "claude-a3f9c1", "API_TOKEN", "t0ken"]);
    expect([el.setting, el.key, value?.value]).toEqual([true, "API_TOKEN", "t0ken"]);
    expect(noticeStore.items.map((n) => [n.tone, n.title])).toEqual([["error", "Could not set API_TOKEN in claude-a3f9c1"]]);
    // No inline error strip on the page (the one notice is the listing failure).
    expect([...(el.shadowRoot?.querySelectorAll(".notice") ?? [])].map((n) => n.textContent)).toEqual([
      "Could not list web-preview's secrets: Exec channel is not available."
    ]);
    // Cancel closes and drops the typed value.
    const dialog = el.shadowRoot?.querySelector<HTMLElement>("nsb-dialog.set");
    dialog?.querySelector<HTMLElement>('[data-close="cancel"]')?.click();
    await vi.waitFor(() => expect(el.setting).toBe(false));
    expect(value?.value).toBe("");
    ipc.setError = null;
    drop(el);
  });

  it("removes_after_a_confirm", async () => {
    ipc.data = RUNNING;
    const el = await mount();
    button(el, "Remove GITHUB_TOKEN from claude-a3f9c1").click();
    await el.updateComplete;
    const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean; heading: string; tone: string }>("nsb-dialog.confirm");
    expect([dialog?.open, dialog?.heading, dialog?.tone]).toEqual([true, "Remove GITHUB_TOKEN from claude-a3f9c1?", "danger"]);
    expect(ipc.calls.some((c) => c[0] === "secretRemove")).toBe(false);
    dialog?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(ipc.calls).toContainEqual(["secretRemove", "claude-a3f9c1", "GITHUB_TOKEN"]));
    el.remove();
  });

  it("reloads_when_the_running_set_changes", async () => {
    ipc.data = RUNNING;
    const el = await mount();
    ipc.calls = [];
    const row = { name: "x", image: "i", agent: null, model: null, state: "running" as const, exit_code: null, ports: [], project: null, branch: null, started_at_ms: null, labels: {} };
    el.sandboxes = [row];
    await settle(el);
    expect(ipc.calls).toEqual([["secretsOverview"]]);
    el.sandboxes = [{ ...row }]; // same running set: no reload
    await settle(el);
    expect(ipc.calls).toEqual([["secretsOverview"]]);
    el.remove();
  });
});

describe("bulk delete", () => {
  it("removes_the_ticked_secrets_and_names_the_failure", async () => {
    ipc.data = RUNNING;
    ipc.failKey = "OPENAI_API_KEY";
    const el = await mount();
    noticeStore.reset();
    const rows = [...(el.shadowRoot?.querySelectorAll<HTMLElement>("tbody tr") ?? [])];
    rows[0]?.dispatchEvent(new KeyboardEvent("keydown", { key: "a", ctrlKey: true, bubbles: true }));
    await el.updateComplete;
    expect(el.picked).toEqual(["claude-a3f9c1/GITHUB_TOKEN", "codex-7be210/OPENAI_API_KEY"]);
    [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".selbar nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Delete")?.click();
    await el.updateComplete;
    const d = el.shadowRoot?.querySelector<HTMLElement & { open: boolean; heading: string }>("nsb-dialog.confirm");
    expect([d?.open, d?.heading]).toEqual([true, "Delete 2 secrets?"]);
    expect(d?.textContent).toContain("Removes GITHUB_TOKEN in claude-a3f9c1 and OPENAI_API_KEY in codex-7be210");
    d?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    const n = noticeStore.items[0];
    expect([n?.tone, n?.title]).toEqual(["warning", "1 secret removed, 1 failed"]);
    expect(n?.detail).toMatch(/^OPENAI_API_KEY in codex-7be210: /);
    ipc.failKey = "";
    el.remove();
  });
});
