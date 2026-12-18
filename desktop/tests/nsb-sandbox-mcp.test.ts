// A sandbox's MCP servers (nsb-sandbox-mcp: the sandbox panel's MCP sheet
// and the drawer's MCP tab) around the shared picker (nsb-mcp-picker), and
// the pick rules (mcp-picks.ts), on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import { emit } from "@tauri-apps/api/event";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { McpAuthStatus } from "../src/ipc/bindings/McpAuthStatus";
import type { EntryPicks } from "../src/ipc/bindings/EntryPicks";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
import type { SandboxMcpView } from "../src/ipc/bindings/SandboxMcpView";
import { clearIpc, stubIpc } from "./support/ipc";
import { effectiveMcpIds, mcpApplyBar, mcpRestartTitle, tickMcp } from "../src/mcp-picks";
import { agentHasMcp, agentSkips, inputOf, transportLabel } from "../src/mcp";

const { noticeStore } = await import("../src/notices");
const { resetMcpAuthForTests } = await import("../src/mcp-auth");
const { resetMcpCheckForTests } = await import("../src/mcp-check");
const mod = await import("../src/components/nsb-sandbox-mcp");
await import("../src/components/nsb-mcp-picker");
type El = InstanceType<typeof mod.NsbSandboxMcp>;

function server(id: string, name: string, on = false, kind: "stdio" | "http" | "sse" = "stdio"): McpEntry {
  return {
    id,
    name,
    description: `${name} server`,
    source: { kind: "custom", from: null },
    transport: kind === "stdio" ? { kind, command: "npx", args: ["-y", name], env: [] } : { kind, url: `https://${name}.example/mcp`, headers: [] },
    default: on,
    changed_ms: 0
  };
}

const SERVERS = [server("a", "github", true), server("b", "linear", false, "http"), server("c", "docs", false, "sse"), server("d", "fs")];

function view(p: Partial<SandboxMcpView> = {}): SandboxMcpView {
  return {
    sandbox: "claude-a3f9c1",
    managed: true,
    supported: true,
    agent: "claude",
    effective: [],
    picks: { picked: [], excluded: [] },
    pending_changes: 0,
    pending_ids: [],
    restart_pending: false,
    yml: [],
    skipped_ids: [],
    conflict_ids: [],
    can_recreate: true,
    ...p
  };
}

type Calls = [string, Record<string, unknown>][];

interface StubState {
  view: SandboxMcpView;
  running?: boolean;
  applyError?: unknown;
  /** The store (default SERVERS). */
  servers?: McpEntry[];
  /** `mcp_auth_status`'s answer, or what it rejects with. */
  auth?: McpAuthStatus[] | { reject: unknown };
  /** `mcp_sign_in`'s answer. */
  signIn?: (id: string) => McpAuthStatus;
  /** `mcp_sign_in_cancel`'s answer (default: signed out). */
  cancel?: (id: string) => McpAuthStatus;
}

function stub(state: StubState): Calls {
  const calls: Calls = [];
  const handlers: Record<string, (a: Record<string, unknown>) => unknown> = {
    sandbox_mcp_get: () => state.view,
    mcp_list: () => state.servers ?? SERVERS,
    mcp_auth_status: () => {
      const a = state.auth ?? [];
      if ("reject" in a) throw a.reject;
      return a;
    },
    mcp_sign_in: (a) => state.signIn?.(String(a.id)) ?? { id: String(a.id), state: "signed_in", expires_ms: null, error: null },
    mcp_sign_in_cancel: (a) => state.cancel?.(String(a.id)) ?? { id: String(a.id), state: "signed_out", expires_ms: null, error: null },
    // A remote server's check never settles here: its answer is not what these tests are about,
    // and an unstubbed command would reject on a later tick and re-render rows mid-assertion.
    mcp_check: () => new Promise(() => undefined),
    mcp_catalog: () => ({ items: [], fetched_ms: 0, offline: false, errors: [] }),
    mcp_catalogs: () => [],
    mcp_import_locations: () => [],
    sandbox_mcp_apply: (a) => {
      if (state.applyError) throw state.applyError;
      state.view = { ...state.view, picks: a.picks as EntryPicks, restart_pending: state.running === true };
      return { servers: 1, skipped: [], running: state.running === true };
    },
    sandbox_action: () => {
      state.view = { ...state.view, restart_pending: false };
      return null;
    },
    sandbox_recreate: () => 7,
    sandbox_mcp_save_picks: (a) => {
      state.view = { ...state.view, picks: a.picks as EntryPicks };
      return null;
    }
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
    ),
    { events: true }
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
async function mount(variant: "panel" | "drawer" = "drawer"): Promise<El> {
  const el = document.createElement("nsb-sandbox-mcp") as El;
  el.sandbox = "claude-a3f9c1";
  el.variant = variant;
  document.body.append(el);
  await settle(el);
  return el;
}

const q = <T extends Element>(el: Element, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
const text = (n: Element | null | undefined) => (n?.shadowRoot?.textContent ?? n?.textContent ?? "").replace(/\s+/g, " ").trim();
const light = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const picker = (el: El) => q<HTMLElement & { updateComplete: Promise<unknown> }>(el, "nsb-mcp-picker")!;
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

const button = (root: ParentNode | null, label: string) => [...(root?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => b.textContent?.trim() === label) ?? null;

afterEach(() => {
  // A remove moves focus to a row inside the panel: drop it before the tree goes (happy-dom keeps a detached focus).
  (document.activeElement as HTMLElement | null)?.blur?.();
  document.body.innerHTML = "";
  noticeStore.reset();
  resetMcpAuthForTests();
  resetMcpCheckForTests();
  clearIpc();
});

describe("mcp pick rules", () => {
  it("effective_is_picked_plus_defaults_not_excluded", () => {
    expect([...effectiveMcpIds(SERVERS, { picked: ["b"], excluded: [] })]).toEqual(["a", "b"]);
    expect([...effectiveMcpIds(SERVERS, { picked: [], excluded: ["a"] })]).toEqual([]);
    expect(tickMcp(SERVERS, { picked: [], excluded: [] }, "a", false)).toEqual({ picked: [], excluded: ["a"] });
    expect(tickMcp(SERVERS, { picked: [], excluded: [] }, "b", true)).toEqual({ picked: ["b"], excluded: [] });
    expect(mcpRestartTitle("x", 2)).toBe("Restart x to load 2 MCP changes?");
    const bar = mcpApplyBar(view({ pending_ids: ["a"] }), SERVERS, { picked: ["b"], excluded: [] });
    expect([bar.show, bar.count, bar.staged]).toEqual([true, 2, 1]);
  });

  it("knows_which_agents_use_and_skip_servers", () => {
    expect(agentHasMcp("aider")).toBe(false);
    expect(agentHasMcp("oh-my-claude")).toBe(false);
    expect(agentHasMcp("codex")).toBe(true);
    expect(agentSkips("codex", SERVERS[2])).toBe(true);
    expect(agentSkips("claude", SERVERS[2])).toBe(false);
    expect(agentSkips("goose", SERVERS[1])).toBe(false);
    expect(transportLabel(SERVERS[1].transport)).toBe("Remote");
    expect(transportLabel(SERVERS[2].transport)).toBe("Remote · SSE");
    expect(transportLabel(SERVERS[0].transport)).toBe("Local");
  });

  it("editing_a_stored_secret_sends_no_value", () => {
    const e: McpEntry = { ...SERVERS[1], transport: { kind: "http", url: "https://x", headers: [{ key: "Authorization", value: null, secret_id: "00000000000000aa" }, { key: "X-Team", value: "core", secret_id: null }] } };
    const input = inputOf(e);
    expect(input.transport).toEqual({ kind: "http", url: "https://x", headers: [{ key: "Authorization", value: null, secret: true }, { key: "X-Team", value: "core", secret: false }] });
  });
});

describe("nsb-sandbox-mcp", () => {
  it("ticks_what_the_sandbox_uses_and_stages_changes", async () => {
    const calls = stub({ view: view({ picks: { picked: ["b"], excluded: [] } }) });
    const el = await mount();
    expect(ticked(el)).toEqual(["a", "b"]);
    expect(text(q(picker(el), ".it[data-id=b]"))).toContain("Remote");
    await toggle(el, "a");
    expect(el.staged).toEqual({ picked: ["b"], excluded: ["a"] });
    expect(text(q(el, ".unapplied"))).toContain("1 change not applied");
    expect(calls.map(([c]) => c)).not.toContain("sandbox_mcp_apply");
  });

  it("shows_sandbox_yml_rows_read_only_and_refuses_a_taken_name", async () => {
    stub({ view: view({ yml: [{ name: "fs", summary: "mcp-fs /w", remote: false, enabled: true }], conflict_ids: ["d"] }) });
    const el = await mount();
    const yml = q(picker(el), ".it.yml");
    expect(text(yml)).toContain("fs");
    expect(text(yml)).toContain("sandbox.yml");
    expect(q<NsbCheckbox>(picker(el), ".it.yml nsb-checkbox")!.hasAttribute("disabled")).toBe(true);
    const taken = q(picker(el), ".it[data-id=d]");
    expect(text(taken)).toContain("set by sandbox.yml");
    expect(q<NsbCheckbox>(picker(el), ".it[data-id=d] nsb-checkbox")!.hasAttribute("disabled")).toBe(true);
  });

  it("says_which_rows_the_agent_skips", async () => {
    stub({ view: view({ agent: "codex", skipped_ids: ["c"] }) });
    const el = await mount();
    expect(text(q(picker(el), ".it[data-id=c]"))).toContain("Codex can't use SSE servers");
  });

  it("a_rows_problem_is_a_warning_icon_whose_tooltip_says_why", async () => {
    stub({ view: view({ agent: "codex", skipped_ids: ["c"], conflict_ids: ["d"] }) });
    const el = await mount();
    const skipped = q(picker(el), ".it[data-id=c]")!;
    expect(skipped.querySelector(".why")).toBeNull();
    const tip = skipped.querySelector("nsb-tooltip.row-warn")!;
    expect(tip.getAttribute("text")).toBe("Codex can't use SSE servers: left out of its config.");
    expect(tip.hasAttribute("wrap")).toBe(true);
    const icon = tip.querySelector(".warn-i")!;
    expect(icon.getAttribute("tabindex")).toBe("0");
    expect(icon.getAttribute("aria-label")).toBe("Codex can't use SSE servers: left out of its config.");
    expect(q(picker(el), ".it[data-id=d] nsb-tooltip.row-warn")!.getAttribute("text")).toContain("set by sandbox.yml");
    expect(q(picker(el), ".it[data-id=a] nsb-tooltip.row-warn")).toBeNull();
  });

  it("an_agent_without_mcp_says_so_and_turns_the_boxes_off", async () => {
    stub({ view: view({ agent: "aider", supported: false }) });
    const el = await mount();
    expect(text(q(picker(el), ".note"))).toBe("This agent can't use MCP servers.");
    expect(box(el, "a")!.hasAttribute("disabled")).toBe(true);
  });

  it("apply_on_a_stopped_sandbox_notifies_without_a_dialog", async () => {
    const calls = stub({ view: view() });
    const el = await mount();
    await toggle(el, "b");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_mcp_apply")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: ["b"], excluded: [] } });
    expect(noticeStore.items.map((n) => n.title)).toEqual(["MCP servers saved — loads on next start"]);
    expect(q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!.open).toBe(false);
  });

  it("apply_on_a_running_sandbox_asks_to_restart", async () => {
    const calls = stub({ view: view(), running: true });
    const el = await mount();
    await toggle(el, "b");
    await toggle(el, "d");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    expect(dialog.open).toBe(true);
    expect(dialog.getAttribute("heading")).toBe("Restart claude-a3f9c1 to load 2 MCP changes?");
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "later" } }));
    await settle(el);
    expect(text(q(el, ".restart-line"))).toContain("Restart to load changes");
    button(q(el, ".restart-line"), "Restart")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_action")?.[1]).toEqual({ name: "claude-a3f9c1", action: "restart" });
  });

  it("an_apply_error_offers_recreate_with_the_staged_picks", async () => {
    const calls = stub({ view: view(), applyError: { code: "Conflict", message: "MCP server linear: .claude/.claude.json in the sandbox already has a server named linear that the app did not add." } });
    const el = await mount();
    await toggle(el, "b");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.apply-error")!;
    expect(dialog.open).toBe(true);
    expect(light(dialog)).toContain("did not add");
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "recreate" } }));
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_mcp_save_picks")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: ["b"], excluded: [] } });
    expect(calls.map(([c]) => c)).toContain("sandbox_recreate");
  });

  it("an_unmanaged_sandbox_lists_its_sandbox_yml_servers_only", async () => {
    stub({ view: view({ managed: false, yml: [{ name: "fs", summary: "mcp-fs", remote: false, enabled: true }] }) });
    const el = await mount();
    expect(q(picker(el), ".it[data-id]")).toBeNull();
    expect(text(q(picker(el), ".it.yml"))).toContain("fs");
    expect(text(q(picker(el), ".it.yml"))).toContain("sandbox.yml");
    expect(q(el, ".note")).toBeNull();
  });

  it("an_unmanaged_sandbox_without_servers_shows_only_the_header", async () => {
    stub({ view: view({ managed: false, yml: [] }) });
    const el = await mount();
    expect(text(el)).not.toContain("No MCP servers");
    expect(text(picker(el))).not.toContain("in the store yet");
  });
});

describe("mcp sign-in in the picker", () => {
  const oauth = (id: string, name: string): McpEntry => ({ ...server(id, name, false, "http"), auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } });
  const OAUTH = [...SERVERS, oauth("e", "notion")];
  const USES = view({ picks: { picked: ["e"], excluded: [] } });
  const status = (st: McpAuthStatus["state"], error: string | null = null): McpAuthStatus => ({ id: "e", state: st, expires_ms: null, error });
  const warn = (el: El, id: string) => q(picker(el), `.it[data-id=${id}] nsb-tooltip.row-warn`)?.getAttribute("text") ?? null;
  const action = (el: El, id: string) => q<HTMLElement & { disabled: boolean }>(picker(el), `.it[data-id=${id}] .act nsb-button`);

  it("oauth_server_not_signed_in_ends_in_connect_not_a_warning", async () => {
    stub({ view: USES, servers: OAUTH, auth: [status("signed_out")] });
    const el = await mount();
    expect(warn(el, "e")).toBeNull();
    expect(action(el, "e")!.getAttribute("label")).toBe("Connect notion");
    // A server the sandbox doesn't use asks for nothing.
    resetMcpAuthForTests();
    document.body.innerHTML = "";
    stub({ view: view(), servers: OAUTH, auth: [status("signed_out")] });
    expect(action(await mount(), "e")).toBeNull();
    resetMcpAuthForTests();
    document.body.innerHTML = "";
    stub({ view: USES, servers: OAUTH, auth: [status("expired")] });
    expect(action(await mount(), "e")!.getAttribute("label")).toBe("Reconnect notion");
  });

  it("the_proxy_not_running_turns_connect_off_with_its_reason", async () => {
    stub({ view: USES, servers: OAUTH, auth: [status("error", "The app's MCP sign-in proxy isn't running: it can't listen on 127.0.0.1 (in use)")] });
    let el = await mount();
    expect(action(el, "e")!.disabled).toBe(true);
    expect(action(el, "e")!.getAttribute("title")).toBe("The app's MCP sign-in proxy isn't running.");
    expect(warn(el, "e")).toBeNull();
    resetMcpAuthForTests();
    document.body.innerHTML = "";
    stub({ view: USES, servers: OAUTH, auth: { reject: { code: "Internal", message: "broker gone" } } });
    el = await mount();
    expect(action(el, "e")!.disabled).toBe(true);
    expect(action(el, "b")).toBeNull();
  });

  it("connect_from_the_row_calls_ipc_and_notifies", async () => {
    const calls = stub({ view: USES, servers: OAUTH, auth: [status("signed_out")] });
    const el = await mount();
    // Its More menu has Ignore (no Sign in any more: Connect is on the row).
    const menu = q<HTMLElement & { items: { value: string; label: string }[] }>(picker(el), ".it[data-id=e] nsb-menu")!;
    expect(menu.items.map((i) => i.label)).toEqual(["Ignore"]);
    action(el, "e")!.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_sign_in").map(([, a]) => a)).toEqual([{ id: "e" }]);
    expect(noticeStore.items.map((n) => n.title)).toEqual(["Connected to notion"]);
    expect(action(el, "e")).toBeNull();
  });

  it("a_failed_sign_in_is_notified_as_an_error", async () => {
    stub({ view: USES, servers: OAUTH, auth: [status("signed_out")], signIn: () => Promise.reject({ code: "Conflict", message: "notion: the browser sign-in timed out" }) as never });
    const el = await mount();
    action(el, "e")!.click();
    await settle(el);
    expect(noticeStore.items.map((n) => n.tone)).toEqual(["error"]);
    expect(noticeStore.items[0].title).toContain("Could not connect to notion");
    expect(action(el, "e")!.getAttribute("label")).toBe("Connect notion");
  });

  it("auth_event_updates_row_without_reload", async () => {
    const calls = stub({ view: USES, servers: OAUTH, auth: [status("signed_out")] });
    const el = await mount();
    expect(action(el, "e")).not.toBeNull();
    const before = calls.length;
    await emit("app://mcp-auth", status("signed_in"));
    await settle(el);
    expect(action(el, "e")).toBeNull();
    expect(q(picker(el), ".it[data-id=e] nsb-menu")).toBeNull();
    // Nothing read again: the event alone moved the row.
    expect(calls.slice(before).map(([c]) => c)).toEqual([]);
    await emit("app://mcp-auth", status("expired"));
    await settle(el);
    expect(action(el, "e")!.getAttribute("label")).toBe("Reconnect notion");
  });
});

describe("cancelling a sign-in from the sandbox panel", () => {
  const notion: McpEntry = { ...server("e", "notion", false, "http"), auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } };
  const OAUTH = [...SERVERS, notion];
  const USES = view({ picks: { picked: ["e"], excluded: [] } });
  const status = (st: McpAuthStatus["state"]): McpAuthStatus => ({ id: "e", state: st, expires_ms: null, error: null });
  const end = (el: El) => q(picker(el), ".it[data-id=e] .act");
  const btn = (el: El, label: string) => q<HTMLElement>(picker(el), `.it[data-id=e] .act nsb-button[label="${label}"]`);
  /** A browser that never comes back: `mcp_sign_in` stays pending. */
  const waiting = () => new Promise<never>(() => {}) as never;
  async function removeE(el: El): Promise<void> {
    q<HTMLElement>(picker(el), '.it[data-id="e"] nsb-icon-button.rm')!.click();
    await settle(el);
    (picker(el).shadowRoot!.activeElement as HTMLElement | null)?.blur();
  }

  it("connecting_shows_cancel_in_panel_and_page", async () => {
    const calls = stub({ view: USES, servers: OAUTH, auth: [status("signing_in")] });
    const el = await mount("panel");
    expect(light(end(el))).toContain("Connecting");
    const cancel = btn(el, "Cancel connecting notion")!;
    expect(cancel.textContent?.trim()).toBe("Cancel");
    expect(cancel.getAttribute("variant")).toBe("text");
    cancel.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_sign_in_cancel").map(([, a]) => a)).toEqual([{ id: "e" }]);
    expect(btn(el, "Connect notion")).not.toBeNull();
    expect(noticeStore.items).toEqual([]);
  });

  it("removing_a_row_that_started_a_sign_in_cancels_it", async () => {
    const calls = stub({ view: USES, servers: OAUTH, auth: [status("signed_out")], signIn: waiting });
    const el = await mount("panel");
    btn(el, "Connect notion")!.click();
    await settle(el);
    expect(btn(el, "Cancel connecting notion")).not.toBeNull();
    await removeE(el);
    expect(calls.filter(([c]) => c === "mcp_sign_in_cancel").map(([, a]) => a)).toEqual([{ id: "e" }]);
  });

  it("removing_a_row_does_not_cancel_a_page_started_sign_in", async () => {
    const calls = stub({ view: USES, servers: OAUTH, auth: [status("signed_out")], signIn: waiting });
    const { signIn } = await import("../src/mcp-auth");
    const el = await mount("panel");
    void signIn("e", "notion", "page");
    await settle(el);
    expect(btn(el, "Cancel connecting notion")).not.toBeNull();
    await removeE(el);
    expect(calls.map(([c]) => c)).not.toContain("mcp_sign_in_cancel");
  });
});

describe("nsb-mcp-picker descriptions", () => {
  afterEach(() => document.body.replaceChildren());

  async function picker(variant: "panel" | "form") {
    const el = document.createElement("nsb-mcp-picker");
    Object.assign(el, { servers: SERVERS, picks: { picked: ["b"], excluded: [] }, variant, yml: [{ name: "local-fs", summary: "mcp-fs /workspace", remote: false, enabled: true }] });
    document.body.append(el);
    await el.updateComplete;
    return el;
  }

  it("the_panel_shows_each_description_as_the_names_tooltip_only", async () => {
    const el = await picker("panel");
    const row = el.shadowRoot!.querySelector('.it[data-id="b"]')!;
    expect(row.querySelector(".d")).toBeNull();
    expect(row.querySelector(".nm")!.getAttribute("title")).toBe("linear server");
    const yml = el.shadowRoot!.querySelector('.it.yml[data-yml="local-fs"]')!;
    expect(yml.querySelector(".d")).toBeNull();
    expect(yml.querySelector(".nm")!.getAttribute("title")).toBe("mcp-fs /workspace");
  });

  it("the_form_keeps_the_description_line", async () => {
    const el = await picker("form");
    expect(el.shadowRoot!.querySelector('.it[data-id="b"] .d')!.textContent).toBe("linear server");
    expect(el.shadowRoot!.querySelector('.it.yml[data-yml="local-fs"] .d')!.textContent).toBe("mcp-fs /workspace");
  });
});

describe("the sandbox panel's MCP servers section (variant panel)", () => {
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
    // The row's own focus move runs after its `await updateComplete`: flush those microtasks first, then the timers.
    await picker(el).updateComplete;
    await settle(el);
    if (!keepFocus) (picker(el).shadowRoot!.activeElement as HTMLElement | null)?.blur();
  }

  it("panel_lists_only_the_sandboxs_items", async () => {
    stub({ view: view({ picks: { picked: ["b"], excluded: [] } }) });
    const el = await mount("panel");
    expect(rows(el)).toEqual(["a", "b"]);
    expect(picker(el).shadowRoot!.querySelectorAll("nsb-checkbox").length).toBe(0);
    expect(text(q(picker(el), ".it[data-id=b]"))).toContain("Remote");
    expect(text(q(picker(el), ".it[data-id=a]"))).toContain("default");
    const rm = removeBtn(el, "b")!;
    expect(rm.hasAttribute("title")).toBe(false);
    expect(rm.getAttribute("label")).toBe("Remove linear from claude-a3f9c1");
    expect(q<HTMLElement & { count: number }>(picker(el), "nsb-disclosure")!.count).toBe(2);
  });

  it("remove_stages_an_unpick_and_discard_restores_it", async () => {
    const calls = stub({ view: view({ picks: { picked: ["b"], excluded: [] } }) });
    const el = await mount("panel");
    await remove(el, "a");
    await remove(el, "b");
    expect(el.staged).toEqual({ picked: [], excluded: ["a"] });
    expect(rows(el)).toEqual([]);
    expect(text(q(picker(el), ".empty"))).toBe("No MCP servers in this sandbox.");
    expect(button(picker(el).shadowRoot, "Add servers")).not.toBeNull();
    expect(text(q(el, ".unapplied"))).toContain("2 changes not applied");
    expect(calls.map(([c]) => c)).not.toContain("sandbox_mcp_apply");
    button(el.shadowRoot!.querySelector(".unapplied"), "Discard")!.click();
    await settle(el);
    expect(rows(el)).toEqual(["a", "b"]);
    expect(q(el, ".unapplied")).toBeNull();
  });

  it("removed_item_can_be_added_back_from_the_add_sheet", async () => {
    const calls = stub({ view: view() });
    const el = await mount("panel");
    await remove(el, "a");
    expect(rows(el)).toEqual([]);
    const p = picker(el);
    button(p.shadowRoot, "Add servers")!.click();
    await settle(el);
    const sheet = q<HTMLElement & { tab: string; updateComplete: Promise<unknown> }>(p, "nsb-mcp-add-sheet")!;
    await settle(sheet);
    expect(sheet.tab).toBe("installed");
    const boxOf = (id: string) => sheet.shadowRoot!.querySelector<NsbCheckbox>(`.item[data-key="installed:${id}"] nsb-checkbox`)!;
    expect(boxOf("a").disabled).toBe(false);
    boxOf("a").dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
    await settle(sheet);
    sheet.shadowRoot!.querySelector<HTMLElement>("nsb-button.add")!.click();
    await settle(el);
    expect(calls.map(([c]) => c)).not.toContain("mcp_add");
    expect(el.staged).toEqual({ picked: [], excluded: [] });
    expect(rows(el)).toEqual(["a"]);
    expect(q(el, ".unapplied")).toBeNull();
    // Opened again, the server it has again says so.
    button(p.shadowRoot, "Add servers")!.click();
    await settle(el);
    await settle(sheet);
    expect(boxOf("a").disabled).toBe(true);
    expect(text(sheet.shadowRoot!.querySelector('.item[data-key="installed:a"]'))).toContain("In this sandbox");
  });

  it("removing_then_apply_asks_to_restart_a_running_sandbox", async () => {
    const calls = stub({ view: view({ picks: { picked: ["b"], excluded: [] } }), running: true });
    const el = await mount("panel");
    await remove(el, "b");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_mcp_apply")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: [], excluded: [] } });
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!;
    expect(dialog.open).toBe(true);
    expect(dialog.getAttribute("heading")).toBe("Restart claude-a3f9c1 to load 1 MCP change?");
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "restart" } }));
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_action")?.[1]).toEqual({ name: "claude-a3f9c1", action: "restart" });
  });

  it("removing_from_a_stopped_sandbox_applies_without_restart_prompt", async () => {
    const calls = stub({ view: view() });
    const el = await mount("panel");
    await remove(el, "a");
    button(el.shadowRoot!.querySelector(".unapplied"), "Apply")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "sandbox_mcp_apply")?.[1]).toEqual({ sandbox: "claude-a3f9c1", picks: { picked: [], excluded: ["a"] } });
    expect(q<HTMLElement & { open: boolean }>(el, "nsb-dialog.restart")!.open).toBe(false);
    expect(calls.map(([c]) => c)).not.toContain("sandbox_action");
    expect(noticeStore.items.map((n) => n.title)).toEqual(["MCP servers saved — loads on next start"]);
  });

  it("a_conflicting_server_is_not_counted_or_marked_in_this_sandbox", async () => {
    stub({ view: view({ picks: { picked: ["d"], excluded: [] }, yml: [{ name: "fs", summary: "mcp-fs", remote: false, enabled: true }], conflict_ids: ["d"] }) });
    const el = await mount("panel");
    expect(rows(el)).toEqual(["a", "d"]);
    // github + the sandbox.yml's fs; the store's fs (d) is listed with its warning only.
    expect(q<HTMLElement & { count: number }>(picker(el), "nsb-disclosure")!.count).toBe(2);
    const sheet = q<HTMLElement & { inSandbox: string[]; nameTaken: string[] }>(picker(el), "nsb-mcp-add-sheet")!;
    expect(sheet.inSandbox).toEqual(["a"]);
    expect(sheet.nameTaken).toEqual(["d"]);
  });

  it("remove_moves_focus_to_the_next_row_then_add", async () => {
    stub({ view: view({ picks: { picked: ["b"], excluded: [] } }) });
    const el = await mount("panel");
    const focused = () => {
      const a = picker(el).shadowRoot!.activeElement as HTMLElement | null;
      return a?.classList.contains("rm") ? (a.closest(".it") as HTMLElement).dataset.id : a?.classList.contains("add") ? "add" : null;
    };
    await remove(el, "a", true);
    expect(focused()).toBe("b");
    await remove(el, "b", true);
    expect(focused()).toBe("add");
  });

  it("yml_rows_have_no_remove", async () => {
    stub({ view: view({ yml: [{ name: "fs", summary: "mcp-fs /w", remote: false, enabled: true }, { name: "old", summary: "mcp-old", remote: true, enabled: false }] }) });
    const el = await mount("panel");
    const yml = q(picker(el), '.it.yml[data-yml="fs"]')!;
    expect(text(yml)).toContain("sandbox.yml");
    expect(yml.querySelector("nsb-icon-button.rm")).toBeNull();
    expect(yml.querySelector("nsb-checkbox")).toBeNull();
    // One its sandbox.yml turns off says so.
    expect(text(q(picker(el), '.it.yml[data-yml="old"]'))).toContain("off");
    expect(q<HTMLElement & { count: number }>(picker(el), "nsb-disclosure")!.count).toBe(2);
  });

  it("an_oauth_row_ends_in_connect_then_its_menu_then_remove", async () => {
    const oauth: McpEntry = { ...server("e", "notion", false, "http"), auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } };
    stub({ view: view({ picks: { picked: ["e"], excluded: [] } }), servers: [...SERVERS, oauth], auth: [{ id: "e", state: "signed_out", expires_ms: null, error: null }] });
    const el = await mount("panel");
    const row = q(picker(el), ".it[data-id=e]")!;
    expect(row.querySelector("nsb-tooltip.row-warn")).toBeNull();
    const end = [...row.querySelector(".end")!.children].map((c) => c.tagName.toLowerCase() + (c.classList.length ? `.${[...c.classList].join(".")}` : ""));
    expect(end).toEqual(["span.act", "nsb-menu.row-menu", "nsb-icon-button.rm"]);
    expect(row.querySelector<HTMLElement & { items: { label: string }[] }>("nsb-menu")!.items.map((i) => i.label)).toEqual(["Ignore"]);
  });
});
