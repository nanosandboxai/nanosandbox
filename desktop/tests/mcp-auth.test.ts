// The MCP sign-in store (mcp-auth.ts): the broker's start notes become one
// notification each, once, whether they come as the event or the pull.
import { afterEach, describe, expect, it } from "vitest";
import { emit } from "@tauri-apps/api/event";
import type { BrokerNotes } from "../src/ipc/bindings/BrokerNotes";
import { clearIpc, stubIpc } from "./support/ipc";

const { noticeStore } = await import("../src/notices");
const { authStatus, brokerNotices, followBrokerNotes, followMcpAuth, resetMcpAuthForTests, retryAuth } = await import("../src/mcp-auth");

const NONE: BrokerNotes = { moved: null, routes_set_aside: null, routes_error: null };

afterEach(() => {
  noticeStore.reset();
  resetMcpAuthForTests();
  clearIpc();
});

describe("broker notes", () => {
  it("words_each_note", () => {
    expect(brokerNotices(NONE)).toEqual([]);
    expect(brokerNotices({ ...NONE, moved: { kind: "same" } })).toEqual([]);
    const moved = brokerNotices({ ...NONE, moved: { kind: "moved", from: 41000, to: 41007 } });
    expect(moved.map((n) => [n.tone, n.title])).toEqual([["warning", "MCP sign-in moved to port 41007: restart sandboxes that use signed-in servers"]]);
    const aside = brokerNotices({ ...NONE, routes_set_aside: "/h/desktop/mcp-broker/routes.json.bad" });
    expect(aside.map((n) => [n.tone, n.title, n.detail])).toEqual([
      ["warning", "MCP sign-in routes could not be read: MCP servers were applied again, restart sandboxes that use signed-in servers", "The old file was moved to /h/desktop/mcp-broker/routes.json.bad."]
    ]);
    const bad = brokerNotices({ ...NONE, routes_error: "permission denied" });
    expect(bad.map((n) => [n.tone, n.title, n.detail])).toEqual([["error", "MCP sign-in routes can't be read: new sandboxes can't use signed-in servers until the file is fixed", "permission denied"]]);
  });

  it("notifies_the_pulled_notes_once_even_if_the_event_repeats_them", async () => {
    const notes: BrokerNotes = { ...NONE, moved: { kind: "moved", from: 41000, to: 41007 } };
    stubIpc({ mcp_broker_notes: () => notes }, { events: true });
    await followBrokerNotes();
    await emit("app://mcp-broker", notes);
    await new Promise((r) => setTimeout(r, 0));
    expect(noticeStore.items.map((n) => n.title)).toEqual(["MCP sign-in moved to port 41007: restart sandboxes that use signed-in servers"]);
  });
});

describe("proxy start", () => {
  it("reads_every_sign_in_again_when_the_start_ends", async () => {
    let state: "starting" | "signed_in" = "starting";
    let reads = 0;
    stubIpc(
      {
        mcp_auth_status: () => {
          reads += 1;
          return [{ id: "o", state, expires_ms: null, error: null }];
        },
        mcp_broker_notes: () => NONE
      },
      { events: true }
    );
    await followMcpAuth();
    await followBrokerNotes();
    expect(authStatus("o")?.state).toBe("starting");
    const before = reads;
    // The start ended with nothing to tell: still one event, and every view reads again.
    state = "signed_in";
    await emit("app://mcp-broker", NONE);
    await new Promise((r) => setTimeout(r, 0));
    expect(reads).toBe(before + 1);
    expect(authStatus("o")?.state).toBe("signed_in");
    expect(noticeStore.items).toEqual([]);
  });

  it("pulling_the_notes_reads_the_sign_ins_again", async () => {
    // A start that ended before the page listened: its event went to no one.
    let state: "starting" | "signed_out" = "starting";
    stubIpc({ mcp_auth_status: () => [{ id: "o", state, expires_ms: null, error: null }], mcp_broker_notes: () => NONE }, { events: true });
    await followMcpAuth();
    expect(authStatus("o")?.state).toBe("starting");
    state = "signed_out";
    await followBrokerNotes();
    await new Promise((r) => setTimeout(r, 0));
    expect(authStatus("o")?.state).toBe("signed_out");
  });
});

describe("try again", () => {
  it("refreshes_the_kept_sign_in_and_says_when_it_still_fails", async () => {
    const calls: string[] = [];
    let ok = false;
    stubIpc({
      mcp_auth_retry: (args: unknown) => {
        calls.push((args as { id: string }).id);
        return ok ? { id: "o", state: "signed_in", expires_ms: 1, error: null } : { id: "o", state: "refresh_failed", expires_ms: null, error: "offline" };
      }
    });
    await retryAuth("o", "sentry");
    expect(calls).toEqual(["o"]);
    expect(authStatus("o")?.state).toBe("refresh_failed");
    expect(noticeStore.items.map((n) => [n.tone, n.title])).toEqual([["warning", "Could not refresh the sign-in to sentry"]]);
    ok = true;
    await retryAuth("o", "sentry");
    expect(authStatus("o")?.state).toBe("signed_in");
    expect(noticeStore.items).toHaveLength(1);
  });
});
