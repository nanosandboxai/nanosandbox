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

  it("sets_a_secret_and_clears_the_value", async () => {
    ipc.data = RUNNING;
    const el = await mount();
    button(el, "Set secret").click();
    await el.updateComplete;
    const form = el.shadowRoot?.querySelector("form");
    const select = form?.querySelector("nsb-select");
    expect(select?.options.map((o) => o.value)).toEqual(["claude-a3f9c1", "codex-7be210"]);
    expect(select?.label).toBe("Sandbox");
    const value = form?.querySelector<NsbTextField>('nsb-text-field[type="password"]');
    expect(value?.label).toBe("Secret value");
    el.target = "codex-7be210";
    el.key = "ANTHROPIC_API_KEY";
    if (value) value.value = "sk-s3cret";
    await el.submit();
    await settle(el);
    expect(ipc.calls).toContainEqual(["secretSet", "codex-7be210", "ANTHROPIC_API_KEY", "sk-s3cret"]);
    expect(value?.value).toBe("");
    expect(el.setting).toBe(false);
    expect(el.shadowRoot?.textContent).not.toContain("sk-s3cret");
    // An invalid name never reaches the runtime, and the value is still cleared.
    button(el, "Set secret").click();
    await el.updateComplete;
    const again = el.shadowRoot?.querySelector<NsbTextField>('form nsb-text-field[type="password"]');
    el.key = "1BAD";
    if (again) again.value = "v";
    ipc.calls = [];
    await el.submit();
    await el.updateComplete;
    expect(ipc.calls).toEqual([]);
    expect(again?.value).toBe("");
    expect(text(el)).toContain("'1BAD' is not a valid secret name");
    expect([validSecretKey("_X9"), validSecretKey("A-B")]).toEqual([true, false]);
    el.remove();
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
