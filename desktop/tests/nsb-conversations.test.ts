// A pane's saved conversations (sketch 1f): relative times, the row help,
// and the sheet (loading, rows, Current, empty, unsupported, choosing).
import { afterEach, describe, expect, it, vi } from "vitest";
import type { SessionList } from "../src/ipc/bindings/SessionList";
import { emit } from "@tauri-apps/api/event";
import { clearIpc, stubIpc } from "./support/ipc";
import { relativeTime, sessionMeta, START_NOTE, SWITCH_NOTE } from "../src/conversations";
import "../src/components/nsb-conversations";
import type { ConversationChoice, NsbConversations } from "../src/components/nsb-conversations";

const MIN = 60_000;
const HOUR = 60 * MIN;
const DAY = 24 * HOUR;

describe("relativeTime", () => {
  const now = new Date(2026, 11, 13, 12, 0, 0).getTime();
  it.each([
    [now - 5_000, "just now"],
    [now + 60_000, "just now"],
    [now - 3 * MIN, "3 min ago"],
    [now - 59 * MIN, "59 min ago"],
    [now - 2 * HOUR, "2 h ago"],
    [now - 30 * HOUR, "yesterday"],
    [now - 4 * DAY, "4 days ago"],
    [new Date(2026, 11, 3, 9).getTime(), "Dec 3"],
    [new Date(2025, 5, 1, 9).getTime(), "Jun 1, 2025"]
  ])("%s reads %s", (ms, text) => {
    expect(relativeTime(ms, now)).toBe(text);
  });

  it("joins the time and the count", () => {
    expect(sessionMeta({ updated_ms: now - 3 * MIN, messages: 12 }, now)).toBe("3 min ago · 12 messages");
    expect(sessionMeta({ updated_ms: now - 3 * MIN, messages: 1 }, now)).toBe("3 min ago · 1 message");
    expect(sessionMeta({ updated_ms: now - 3 * MIN, messages: null }, now)).toBe("3 min ago");
    expect(sessionMeta({ updated_ms: 0, messages: 4 }, now)).toBe("4 messages");
  });
});

const LIST: SessionList = {
  sessions: [
    { id: "s-new", title: "Parser refactor", updated_ms: Date.now() - 3 * MIN, messages: 24 },
    { id: "s-old", title: "Untitled", updated_ms: Date.now() - 2 * DAY, messages: null }
  ],
  current: "s-new",
  unsaved: false, partial: false,
  supported: true,
  readable: true,
  why: null,
  can_delete: true,
  in_use: []
};

async function mount(over: Partial<NsbConversations> = {}): Promise<NsbConversations> {
  const el = document.createElement("nsb-conversations");
  Object.assign(el, { paneId: 7, ...over });
  document.body.append(el);
  el.open = true;
  await el.updateComplete;
  return el;
}

const rows = (el: HTMLElement) => [...(el.shadowRoot?.querySelectorAll<HTMLElement>("nsb-row") ?? [])];

describe("nsb-conversations", () => {
  afterEach(() => {
    document.body.innerHTML = "";
    clearIpc();
  });

  it("lists_conversations_newest_first_with_current_and_resume", async () => {
    let release: () => void = () => {};
    const gate = new Promise<void>((r) => (release = r));
    const asked: unknown[] = [];
    stubIpc({
      pane_sessions: async (args) => {
        asked.push(args.id);
        await gate;
        return LIST;
      }
    });
    const el = await mount();
    // Loading: skeleton rows.
    expect(el.shadowRoot?.querySelectorAll("nsb-skeleton").length).toBeGreaterThan(0);
    expect(el.shadowRoot?.querySelector("nsb-sheet")?.getAttribute("sub")).toBe(SWITCH_NOTE);
    release();
    await vi.waitFor(() => expect(rows(el).length).toBe(2));
    expect(asked).toEqual([7]);
    expect(rows(el).map((r) => r.getAttribute("data-session"))).toEqual(["s-new", "s-old"]);
    const first = rows(el)[0];
    expect(first.querySelector(".title span")?.textContent).toBe("Parser refactor");
    expect(first.querySelector("nsb-chip")?.textContent).toBe("Current");
    expect(first.querySelector('[slot="help"]')?.textContent).toBe("3 min ago · 24 messages");
    const resume = (r: HTMLElement) => r.querySelector("nsb-button");
    expect(resume(first)?.hasAttribute("disabled")).toBe(true);
    expect(resume(rows(el)[1])?.getAttribute("label")).toBe("Resume Untitled");
    const chosen: ConversationChoice[] = [];
    let closed = 0;
    el.addEventListener("nsb-conversation", (e) => chosen.push((e as CustomEvent<ConversationChoice>).detail));
    el.addEventListener("close", () => closed++);
    resume(rows(el)[1])?.click();
    expect(chosen).toEqual([{ sessionId: "s-old" }]);
    expect(closed).toBe(1);
  });

  it("new_conversation_is_at_the_top_right", async () => {
    stubIpc({ pane_sessions: () => LIST });
    const el = await mount();
    const chosen: ConversationChoice[] = [];
    el.addEventListener("nsb-conversation", (e) => chosen.push((e as CustomEvent<ConversationChoice>).detail));
    const button = el.shadowRoot?.querySelector<HTMLElement>('[slot="meta"] nsb-button');
    expect(button?.textContent?.trim()).toBe("New conversation");
    button?.click();
    expect(chosen).toEqual([{ sessionId: null }]);
  });

  it("a_stopped_pane_has_no_current_and_says_resume_starts_it", async () => {
    stubIpc({ pane_sessions: () => LIST });
    const el = await mount({ stopped: true });
    await vi.waitFor(() => expect(rows(el).length).toBe(2));
    expect(el.shadowRoot?.querySelector("nsb-chip")).toBeNull();
    expect(rows(el)[0].querySelector("nsb-button")?.hasAttribute("disabled")).toBe(false);
    expect(el.shadowRoot?.querySelector("nsb-sheet")?.getAttribute("sub")).toBe(START_NOTE);
  });

  it("says_when_there_are_none_or_the_agent_cannot_resume_or_the_read_failed", async () => {
    stubIpc({ pane_sessions: () => ({ sessions: [], current: null, unsaved: false, partial: false, supported: true, readable: true, can_delete: true, in_use: [] }) });
    let el = await mount();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".note")?.textContent).toBe("No saved conversations in this sandbox yet."));
    el.remove();
    clearIpc();
    stubIpc({ pane_sessions: () => ({ sessions: [], current: null, unsaved: false, partial: false, supported: false, readable: true, can_delete: false, in_use: [] }) });
    el = await mount();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".note")?.textContent).toBe("This agent can't open a saved conversation."));
    el.remove();
    clearIpc();
    stubIpc({ pane_sessions: () => ({ sessions: [], current: null, unsaved: false, partial: false, supported: true, readable: false }) });
    el = await mount();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".note")?.textContent).toBe("Couldn't read the agent's saved conversations. Try again."));
    el.remove();
    clearIpc();
    const why = "The conversations are in the project's home volume. Start the sandbox to see them.";
    stubIpc({ pane_sessions: () => ({ sessions: [], current: null, unsaved: false, partial: false, supported: true, readable: false, why }) });
    el = await mount();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector(".note")?.textContent).toBe(why));
    el.remove();
    clearIpc();
    stubIpc({
      pane_sessions: () => {
        throw { code: "NotFound", message: "pane 7 not found" };
      }
    });
    el = await mount();
    await vi.waitFor(() => expect(el.shadowRoot?.querySelector('.note[role="alert"]')).not.toBeNull());
  });

  it("a_loading_pane_with_nothing_saved_keeps_the_skeleton", async () => {
    stubIpc({ pane_sessions: () => ({ ...LIST, sessions: [], current: null }) });
    const el = await mount({ loading: true });
    await vi.waitFor(() => expect(el.list).not.toBeNull());
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector("nsb-skeleton")).not.toBeNull();
    expect(el.shadowRoot?.querySelector(".note")).toBeNull();
    el.loading = false;
    await el.updateComplete;
    expect(el.shadowRoot?.querySelector(".note")?.textContent).toBe("No saved conversations in this sandbox yet.");
  });

  it("shows_the_unsaved_conversation_and_follows_the_agent_while_open", async () => {
    let answer: SessionList = { ...LIST, current: null, unsaved: true };
    let reads = 0;
    stubIpc(
      {
        pane_sessions: () => {
          reads++;
          return answer;
        }
      },
      { events: true }
    );
    const el = await mount();
    await vi.waitFor(() => expect(rows(el).length).toBe(3));
    const first = rows(el)[0];
    expect(first.querySelector(".title span")?.textContent).toBe("New conversation");
    expect(first.querySelector("nsb-chip")?.textContent).toBe("Current");
    expect(first.querySelector('[slot="help"]')?.textContent).toBe("Saved after your first message");
    expect(first.querySelector("nsb-button")).toBeNull();
    await emit("app://pane-sessions", 8);
    expect(reads).toBe(1);
    answer = LIST;
    await emit("app://pane-sessions", 7);
    expect(el.shadowRoot?.querySelector("nsb-skeleton")).toBeNull();
    await vi.waitFor(() => expect(rows(el).length).toBe(2));
    expect(rows(el)[0].querySelector("nsb-chip")?.textContent).toBe("Current");
    // Closed: nothing is read.
    el.open = false;
    await el.updateComplete;
    await emit("app://pane-sessions", 7);
    await new Promise((r) => setTimeout(r, 0));
    expect(reads).toBe(2);
  });
});
