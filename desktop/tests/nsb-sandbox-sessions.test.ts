// The sandbox panel's Sessions section (nsb-sandbox-sessions, sketch 3f,
// 3h, 3k): the pane's saved conversations, Attach, Delete, Show all and
// the fold state, on the Vitest IPC stub.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SessionList } from "../src/ipc/bindings/SessionList";
import type { AgentSession } from "../src/ipc/bindings/AgentSession";
import { DISCLOSURE_STORAGE_PREFIX } from "@nanosandbox/ui/disclosure";
import { clearIpc, stubIpc } from "./support/ipc";
import { CONVERSATION_CHANGED_EVENT, PANEL_SESSIONS } from "../src/conversations";

const { noticeStore } = await import("../src/notices");
const mod = await import("../src/components/nsb-sandbox-sessions");
type El = InstanceType<typeof mod.NsbSandboxSessions>;
type Detail = import("../src/components/nsb-sandbox-sessions").PanelConversationDetail;

const MIN = 60_000;

function session(id: string, title: string, agoMin: number, messages: number | null = 3): AgentSession {
  return { id, title, updated_ms: Date.now() - agoMin * MIN, messages };
}

const SESSIONS = [session("s-new", "Parser refactor", 3, 24), session("s-mid", "Fix the flaky upload test", 120, 9), session("s-old", "Untitled", 3000, null)];

function list(p: Partial<SessionList> = {}): SessionList {
  return { sessions: SESSIONS, current: "s-new", supported: true, readable: true, can_delete: true, in_use: [], ...p };
}

type Calls = [string, Record<string, unknown>][];

function stub(state: { list: SessionList; deleteError?: unknown }): Calls {
  const calls: Calls = [];
  stubIpc({
    pane_sessions: (a) => {
      calls.push(["pane_sessions", a]);
      return state.list;
    },
    pane_session_delete: (a) => {
      calls.push(["pane_session_delete", a]);
      if (state.deleteError) throw state.deleteError;
      state.list = { ...state.list, sessions: state.list.sessions.filter((s) => s.id !== a.sessionId) };
      return state.list;
    }
  });
  return calls;
}

async function mount(over: Partial<El> = {}): Promise<El> {
  const el = document.createElement("nsb-sandbox-sessions");
  Object.assign(el, { paneId: 7, paneName: "claude", agent: "claude", status: "Connected", ...over });
  document.body.append(el);
  await el.updateComplete;
  await vi.waitFor(() => expect(el.list).not.toBeNull());
  await el.updateComplete;
  return el;
}

const q = <T extends Element = HTMLElement>(el: El, sel: string) => el.shadowRoot!.querySelector<T>(sel);
const qa = <T extends Element = HTMLElement>(el: El, sel: string) => [...el.shadowRoot!.querySelectorAll<T>(sel)];
const rows = (el: El) => qa(el, ".it");
const titles = (el: El) => rows(el).map((r) => r.querySelector(".t")?.textContent);
const button = (row: HTMLElement, cls: string) => row.querySelector<HTMLElement & { disabled: boolean; label: string }>(`nsb-icon-button.${cls}`);

describe("nsb-sandbox-sessions", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    clearIpc();
    noticeStore.reset();
    localStorage.clear();
  });

  it("sessions_section_lists_newest_first_with_current_chip", async () => {
    stub({ list: list() });
    const el = await mount();
    expect(titles(el)).toEqual(["Parser refactor", "Fix the flaky upload test", "Untitled"]);
    const [first, second] = rows(el);
    expect(first.querySelector("nsb-chip")?.textContent).toBe("Current");
    expect(second.querySelector("nsb-chip")).toBeNull();
    expect(first.querySelector(".m")?.textContent).toBe("3 min ago · 24 messages");
    expect(first.querySelector(".t")?.getAttribute("title")).toBe("Parser refactor");
    expect(q(el, "nsb-disclosure")?.getAttribute("heading")).toBe("Sessions");
    expect((q(el, "nsb-disclosure") as unknown as { count: number }).count).toBe(3);
    // The Current row: Attach and Delete off, a tooltip says why.
    expect(button(first, "attach")?.disabled).toBe(true);
    expect(button(first, "delete")?.disabled).toBe(true);
    expect(button(first, "delete")?.parentElement?.getAttribute("title")).toBe("Open in claude: switch to another conversation to delete it");
    expect(button(second, "attach")?.label).toBe("Switch claude to Fix the flaky upload test");
    expect(button(second, "delete")?.label).toBe("Delete Fix the flaky upload test");
    expect(button(second, "attach")?.disabled).toBe(false);
  });

  it("a stopped pane has no current conversation", async () => {
    stub({ list: list() });
    const el = await mount({ stopped: true, status: "Stopped" });
    expect(rows(el)[0].querySelector("nsb-chip")).toBeNull();
    expect(button(rows(el)[0], "delete")?.disabled).toBe(false);
  });

  it("attach_switches_the_pane", async () => {
    stub({ list: list() });
    const el = await mount();
    const seen: Detail[] = [];
    document.body.addEventListener("nsb-panel-conversation", (e) => seen.push((e as CustomEvent<Detail>).detail));
    button(rows(el)[1], "attach")!.click();
    expect(seen).toEqual([{ paneId: 7, sessionId: "s-mid" }]);
  });

  it("reads the list again when the pane's conversation changes or on Refresh", async () => {
    const state = { list: list() };
    const calls = stub(state);
    const el = await mount();
    expect(calls.filter((c) => c[0] === "pane_sessions")).toHaveLength(1);
    state.list = list({ current: "s-mid" });
    window.dispatchEvent(new CustomEvent(CONVERSATION_CHANGED_EVENT, { detail: { paneId: 7 } }));
    await vi.waitFor(() => expect(el.list?.current).toBe("s-mid"));
    // Another pane's change is not ours.
    window.dispatchEvent(new CustomEvent(CONVERSATION_CHANGED_EVENT, { detail: { paneId: 8 } }));
    q(el, 'nsb-icon-button[label="Refresh conversations"]')!.click();
    await vi.waitFor(() => expect(calls.filter((c) => c[0] === "pane_sessions")).toHaveLength(3));
  });

  it("delete_asks_then_removes_and_notifies", async () => {
    const calls = stub({ list: list() });
    const el = await mount();
    button(rows(el)[1], "delete")!.click();
    await el.updateComplete;
    const dialog = q(el, "nsb-dialog.confirm")!;
    expect(dialog.getAttribute("heading")).toBe("Delete this conversation?");
    expect(dialog.textContent).toContain(
      "“Fix the flaky upload test”. It is removed from Claude's saved conversations and can't be restored. Its sub-agent transcripts and to-dos are not removed."
    );
    // Cancel deletes nothing.
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    await el.updateComplete;
    expect(calls.some((c) => c[0] === "pane_session_delete")).toBe(false);
    button(rows(el)[1], "delete")!.click();
    await el.updateComplete;
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await vi.waitFor(() => expect(titles(el)).toEqual(["Parser refactor", "Untitled"]));
    expect(calls.find((c) => c[0] === "pane_session_delete")?.[1]).toEqual({ id: 7, sessionId: "s-mid" });
    expect(noticeStore.items.map((n) => [n.tone, n.title, n.detail])).toEqual([["success", "Conversation deleted", "Fix the flaky upload test"]]);
  });

  it("a refused delete notifies the error", async () => {
    stub({ list: list(), deleteError: { code: "Conflict", message: "That conversation is open in this pane. Switch to another one first." } });
    const el = await mount({ stopped: true });
    button(rows(el)[0], "delete")!.click();
    await el.updateComplete;
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await vi.waitFor(() => expect(noticeStore.items.map((n) => n.title)).toEqual(["Could not delete the conversation"]));
    expect(titles(el)).toHaveLength(3);
  });

  it("rows_the_running_agent_wrote_to_are_in_use", async () => {
    // After Attach to s-new, a /clear inside the agent moved it to s-mid.
    stub({ list: list({ in_use: ["s-mid", "s-new"] }) });
    const el = await mount();
    const [cur, mid, old] = rows(el);
    expect(cur.querySelector("nsb-chip")?.textContent).toBe("Current");
    expect(mid.querySelector("nsb-chip")?.textContent).toBe("In use");
    expect(button(mid, "delete")?.disabled).toBe(true);
    expect(button(mid, "delete")?.parentElement?.getAttribute("title")).toBe("Claude is writing to this conversation");
    // Attach stays on an In use row (only the Current one is off).
    expect(button(mid, "attach")?.disabled).toBe(false);
    expect(button(old, "delete")?.disabled).toBe(false);
    // A stopped pane: nothing is in use.
    el.remove();
    stub({ list: list({ in_use: ["s-mid"] }) });
    const stopped = await mount({ stopped: true, status: "Stopped" });
    expect(button(rows(stopped)[1], "delete")?.disabled).toBe(false);
    expect(rows(stopped)[1].querySelector("nsb-chip")).toBeNull();
  });

  it("remove_hidden_for_database_store_agents", async () => {
    stub({ list: list({ can_delete: false, in_use: [] }) });
    const el = await mount({ agent: "opencode" });
    expect(rows(el)).toHaveLength(3);
    expect(qa(el, "nsb-icon-button.delete")).toHaveLength(0);
    expect(qa(el, "nsb-icon-button.attach")).toHaveLength(3);
  });

  it("section_folds_and_remembers", async () => {
    stub({ list: list() });
    const el = await mount();
    const disclosure = q<HTMLElement & { open: boolean; updateComplete: Promise<boolean> }>(el, "nsb-disclosure")!;
    expect(disclosure.getAttribute("persist")).toBe("panel.sessions");
    expect(disclosure.open).toBe(true);
    disclosure.shadowRoot!.querySelector<HTMLButtonElement>("button")!.click();
    await disclosure.updateComplete;
    expect(disclosure.open).toBe(false);
    expect(localStorage.getItem(`${DISCLOSURE_STORAGE_PREFIX}panel.sessions`)).toBe("closed");
    // A new copy (another pane, the panel shown again) opens folded.
    el.remove();
    const again = await mount();
    expect(q<HTMLElement & { open: boolean }>(again, "nsb-disclosure")!.open).toBe(false);
  });

  it("lists the newest ten, then Show all", async () => {
    const many = Array.from({ length: 12 }, (_, i) => session(`s-${i}`, `Work ${i}`, i + 1));
    stub({ list: list({ sessions: many, current: "s-0" }) });
    const el = await mount();
    expect(rows(el)).toHaveLength(PANEL_SESSIONS);
    const all = q(el, "nsb-button.all")!;
    expect(all.textContent?.trim()).toBe("Show all");
    all.click();
    await el.updateComplete;
    expect(rows(el)).toHaveLength(12);
    expect(q(el, "nsb-button.all")!.textContent?.trim()).toBe("Show fewer");
  });

  it("says when there is nothing, when the agent can't, and when the read failed", async () => {
    stub({ list: list({ sessions: [], current: null }) });
    let el = await mount();
    expect(q(el, ".note")?.textContent).toBe("No saved conversations yet.");
    el.remove();
    stub({ list: list({ sessions: [], current: null, supported: false, can_delete: false, in_use: [] }) });
    el = await mount({ agent: "aider" });
    expect(q(el, ".note")?.textContent).toBe("This agent can't open a saved conversation.");
    el.remove();
    const state = { list: list({ sessions: [], current: null, readable: false }) };
    stub(state);
    el = await mount();
    expect(q(el, ".problem .note")?.textContent).toBe("Couldn't read the conversations.");
    state.list = list();
    q(el, ".problem nsb-button")!.click();
    await vi.waitFor(() => expect(rows(el)).toHaveLength(3));
  });
});
