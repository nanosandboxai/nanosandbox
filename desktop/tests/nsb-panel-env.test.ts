// The sandbox panel's Env sheet (nsb-panel-env): the picker on one
// sandbox's choices, saved at once (sandbox_picks_set), "Saved. Applies when
// you recreate the sandbox." + Apply and recreate, and "Changed since start".
import { afterEach, describe, expect, it, vi } from "vitest";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { EntryPicks } from "../src/ipc/bindings/EntryPicks";
import type { SandboxEnv } from "../src/ipc/bindings/SandboxEnv";

const ipc = vi.hoisted(() => ({
  calls: [] as unknown[][],
  fail: null as unknown,
  next: null as SandboxEnv | null
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: async () => "/p/.env" }));

vi.mock("../src/ipc/env", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/env")>();
  return {
    ...real,
    sandboxPicksSet: async (name: string, picks: EntryPicks) => {
      ipc.calls.push(["sandboxPicksSet", name, picks]);
      if (ipc.fail) throw ipc.fail;
      return ipc.next;
    },
    sandboxEnvFileSet: async (name: string, path: string | null) => {
      ipc.calls.push(["sandboxEnvFileSet", name, path]);
      return ipc.next;
    },
    sandboxRecreate: async (name: string) => {
      ipc.calls.push(["sandboxRecreate", name]);
      return 9;
    }
  };
});

const { noticeStore } = await import("../src/notices");
const mod = await import("../src/components/nsb-panel-env");
type El = InstanceType<typeof mod.NsbPanelEnv>;

const ENV: SandboxEnv = {
  sandbox: "claude-a3f9c1",
  entries: [
    { id: "s1", kind: "secret", name: "GITHUB_TOKEN", variable: "GITHUB_TOKEN", value: null, default: true, ticked: true, missing: false },
    { id: "s2", kind: "secret", name: "work-openai", variable: "OPENAI_API_KEY", value: null, default: false, ticked: false, missing: false },
    { id: "e1", kind: "env", name: "NODE_ENV", variable: "NODE_ENV", value: "development", default: true, ticked: true, missing: false },
    { id: "e2", kind: "env", name: "RUST_LOG", variable: "RUST_LOG", value: "debug", default: false, ticked: true, missing: false }
  ],
  picks: { picked: ["e2"], excluded: [] },
  env_file: null,
  env_file_error: null,
  own: [],
  pending: false,
  managed: true,
  changed_since_start: false,
  recreate_blocked: null,
  recreate_keeps: { work: "Clone", disk: "Kept", headless: false, loses: null }
};

async function settle(el: El): Promise<void> {
  for (let i = 0; i < 4; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

async function mount(env: SandboxEnv = ENV): Promise<El> {
  ipc.calls = [];
  ipc.fail = null;
  ipc.next = null;
  const el = document.createElement("nsb-panel-env") as El;
  el.sandbox = env.sandbox;
  el.env = env;
  document.body.append(el);
  await settle(el);
  return el;
}

const picker = (el: El) => el.shadowRoot?.querySelector("nsb-entry-picker") ?? null;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const ticked = (el: El) => [...(picker(el)?.shadowRoot?.querySelectorAll<NsbCheckbox>("tr[data-id] nsb-checkbox") ?? [])].filter((b) => b.checked).map((b) => b.closest("tr")?.dataset.id);

async function toggle(el: El, id: string): Promise<void> {
  const b = picker(el)?.shadowRoot?.querySelector<NsbCheckbox>(`tr[data-id="${id}"] nsb-checkbox`);
  if (!b) throw new Error(`no checkbox ${id}`);
  b.checked = !b.checked;
  b.dispatchEvent(new CustomEvent("change", { detail: { checked: b.checked }, bubbles: true, composed: true }));
  await settle(el);
}

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
});

describe("nsb-panel-env", () => {
  it("shows_what_the_sandbox_uses_and_saves_a_tick_at_once", async () => {
    const el = await mount();
    expect(ticked(el)).toEqual(["s1", "e1", "e2"]);
    expect(el.shadowRoot?.querySelector(".pending")).toBeNull();
    const changed: SandboxEnv[] = [];
    el.addEventListener("nsb-env-changed", (e) => changed.push((e as CustomEvent<SandboxEnv>).detail));
    const after: SandboxEnv = { ...ENV, pending: true, picks: { picked: ["e2", "s2"], excluded: [] }, entries: ENV.entries.map((r) => (r.id === "s2" ? { ...r, ticked: true } : r)) };
    ipc.next = after;
    await toggle(el, "s2");
    expect(ipc.calls).toEqual([["sandboxPicksSet", "claude-a3f9c1", { picked: ["e2", "s2"], excluded: [] }]]);
    expect(changed).toEqual([after]);
    expect(text(el.shadowRoot?.querySelector(".pending"))).toContain("Saved. Applies when you recreate the sandbox.");
    expect(text(el.shadowRoot?.querySelector(".pending nsb-button"))).toBe("Apply and recreate");
    // An instant save: no "saved" notification.
    expect(noticeStore.items).toEqual([]);
  });

  it("a_pick_that_became_a_default_stays_picked_after_an_unrelated_tick", async () => {
    // work-openai (s2) was picked to beat the provider key, then made a default: still in `picked`.
    const env: SandboxEnv = {
      ...ENV,
      entries: ENV.entries.map((r) => (r.id === "s2" ? { ...r, default: true, ticked: true } : r)),
      picks: { picked: ["s2", "e2"], excluded: [] }
    };
    const el = await mount(env);
    ipc.next = { ...env, pending: true, picks: { picked: ["s2", "e2"], excluded: ["e1"] } };
    await toggle(el, "e1");
    expect(ipc.calls).toEqual([["sandboxPicksSet", "claude-a3f9c1", { picked: ["s2", "e2"], excluded: ["e1"] }]]);
    // The next tick starts from what Rust answered, not from the rows.
    ipc.calls = [];
    await toggle(el, "s1");
    expect(ipc.calls).toEqual([["sandboxPicksSet", "claude-a3f9c1", { picked: ["s2", "e2"], excluded: ["e1", "s1"] }]]);
  });

  it("a_refused_save_is_notified_and_the_ticks_go_back", async () => {
    const el = await mount();
    ipc.fail = { code: "Conflict", message: "settings.json is read-only" };
    await toggle(el, "e1");
    await vi.waitFor(() => expect(noticeStore.items.map((n) => n.title)).toEqual(["Could not save the environment of claude-a3f9c1"]));
    await settle(el);
    expect(ticked(el)).toEqual(["s1", "e1", "e2"]);
  });

  it("changed_since_start_and_a_blocked_recreate_say_why", async () => {
    const el = await mount({ ...ENV, pending: true, changed_since_start: true, recreate_blocked: "This sandbox has no saved request" });
    expect(text(el.shadowRoot?.querySelector(".changed"))).toContain("Changed since start");
    const button = el.shadowRoot?.querySelector<HTMLElement>(".pending nsb-button");
    expect(button?.hasAttribute("disabled")).toBe(true);
    expect(text(el.shadowRoot?.querySelector(".blocked"))).toBe("This sandbox has no saved request");
  });

  it("a_sandbox_the_app_did_not_create_shows_a_note_not_the_picker", async () => {
    const el = await mount({ ...ENV, managed: false, entries: [] });
    expect(picker(el)).toBeNull();
    expect(text(el.shadowRoot?.querySelector(".unmanaged"))).toBe("This sandbox wasn't created in the app. Its variables come from where it was started.");
  });

  it("apply_and_recreate_asks_first_then_recreates", async () => {
    const el = await mount({ ...ENV, pending: true });
    const recreated: unknown[] = [];
    el.addEventListener("nsb-recreated", (e) => recreated.push((e as CustomEvent).detail));
    el.shadowRoot?.querySelector<HTMLElement>(".pending nsb-button")?.click();
    await settle(el);
    const dialog = el.shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.recreate");
    expect(dialog?.open).toBe(true);
    // Which files end with the run it ends (a sandbox of v0.3.0 has some).
    expect(dialog?.querySelector("nsb-ends-note")).toBeNull();
    el.row = { state: "running", ends_with_run: "its files end with its run" } as typeof el.row;
    await settle(el);
    expect((dialog?.querySelector("nsb-ends-note") as unknown as { ends: string[] }).ends).toEqual(["its files end with its run"]);
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    expect(ipc.calls).toEqual([["sandboxRecreate", "claude-a3f9c1"]]);
    expect(recreated).toEqual([{ sandbox: "claude-a3f9c1", paneId: 9 }]);
  });

  it("load_env_file_sets_the_sandbox_s_env_file", async () => {
    const el = await mount();
    ipc.next = { ...ENV, env_file: "/p/.env", pending: true };
    picker(el)?.dispatchEvent(new CustomEvent("nsb-env-load-file", { bubbles: true, composed: true }));
    await vi.waitFor(() => expect(ipc.calls).toEqual([["sandboxEnvFileSet", "claude-a3f9c1", "/p/.env"]]));
    await settle(el);
    expect(el.env?.env_file).toBe("/p/.env");
  });
});
