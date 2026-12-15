// A sandbox's MCP servers (nsb-sandbox-mcp: the sandbox panel's MCP sheet
// and the drawer's MCP tab) around the shared picker (nsb-mcp-picker), and
// the pick rules (mcp-picks.ts), on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { EntryPicks } from "../src/ipc/bindings/EntryPicks";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
import type { SandboxMcpView } from "../src/ipc/bindings/SandboxMcpView";
import { clearIpc, stubIpc } from "./support/ipc";
import { effectiveMcpIds, mcpApplyBar, mcpRestartTitle, tickMcp } from "../src/mcp-picks";
import { agentHasMcp, agentSkips, inputOf, transportLabel } from "../src/mcp";

const { noticeStore } = await import("../src/notices");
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

function stub(state: { view: SandboxMcpView; running?: boolean; applyError?: unknown }): Calls {
  const calls: Calls = [];
  const handlers: Record<string, (a: Record<string, unknown>) => unknown> = {
    sandbox_mcp_get: () => state.view,
    mcp_list: () => SERVERS,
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

async function mount(): Promise<El> {
  const el = document.createElement("nsb-sandbox-mcp") as El;
  el.sandbox = "claude-a3f9c1";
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
  document.body.innerHTML = "";
  noticeStore.reset();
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
    expect(text(q(el, ".note"))).toContain("Set by sandbox.yml");
  });
});
