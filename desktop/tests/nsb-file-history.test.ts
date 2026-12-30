// The history of the editor's file: the sheet with its commits, what one
// did, and the errors, on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { FileContent } from "../src/ipc/bindings/FileContent";
import type { FileHistory } from "../src/ipc/bindings/FileHistory";
import { clearIpc, stubIpc } from "./support/ipc";

const { MAX_DRAWN } = await import("../src/components/nsb-file-history");
type View = HTMLElementTagNameMap["nsb-file-history"];

const A = "a".repeat(40);
const B = "b".repeat(40);
const HISTORY: FileHistory = {
  commits: [
    { id: A, title: "Retry the connect", author: "Dana", at_ms: Date.now() - 120_000 },
    { id: B, title: "", author: "Kim", at_ms: Date.now() - 3 * 86_400_000 }
  ],
  more: false
};
const line = (kind: string, text: string, old: number | null, now: number | null) => ({ kind, text, old, new: now });
const CHANGE: FileContent = { type: "text", whole: false, too_large: false, cut: false, lines: [line("-", "old", 1, null), line("+", "new", null, 1), line("@", "", null, null), line(" ", "same", 9, 9)] };

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const settle = async (el: View) => {
  await new Promise((r) => setTimeout(r, 0));
  await el.updateComplete;
};

async function mount(history: () => unknown, change: (a: Record<string, unknown>) => unknown = () => CHANGE, reference: string | null = null): Promise<View> {
  stubIpc({ pane_file_history: history, pane_file_commit: change });
  const el = document.createElement("nsb-file-history");
  el.target = { paneId: 1, repo: "api", path: "src/app.ts", reference };
  el.open = true;
  document.body.append(el);
  await settle(el);
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
});

describe("nsb-file-history", () => {
  it("lists_the_commits_and_shows_what_one_did", async () => {
    const asked: Record<string, unknown>[] = [];
    const el = await mount(
      () => HISTORY,
      (a) => {
        asked.push(a);
        return CHANGE;
      }
    );
    expect(root(el).querySelector("nsb-sheet")!.getAttribute("heading")).toBe("History of app.ts");
    const rows = [...root(el).querySelectorAll<HTMLElement>("button.commit")];
    expect(rows.map(text)).toEqual(["Retry the connect aaaaaaa · Dana · 2 min ago", "No message bbbbbbb · Kim · 3 days ago"]);
    rows[0]!.click();
    await settle(el);
    expect(asked).toEqual([{ id: 1, repo: "api", path: "src/app.ts", commit: A, reference: null }]);
    expect([...root(el).querySelectorAll(".line")].map(text)).toEqual(["1−old", "1+new", "99 same"]);
    expect(root(el).querySelectorAll(".gap")).toHaveLength(1);
    // Back lists them again.
    root(el).querySelector<HTMLElement>(".back")!.click();
    await settle(el);
    expect(root(el).querySelectorAll("button.commit")).toHaveLength(2);
  });

  it("says_when_there_is_nothing_or_more", async () => {
    let el = await mount(() => ({ commits: [], more: false }));
    expect(text(root(el).querySelector(".note"))).toBe("No commit has this file yet.");
    el = await mount(() => ({ ...HISTORY, more: true }));
    expect(text(root(el).querySelector(".note"))).toBe("These are the last 2 commits.");
    el = await mount(
      () => HISTORY,
      () => ({ ...CHANGE, lines: [] })
    );
    root(el).querySelector<HTMLElement>("button.commit")!.click();
    await settle(el);
    expect(text(root(el).querySelector(".note"))).toBe("Its lines did not change here.");
  });

  it("a_long_change_is_cut", async () => {
    const lines = Array.from({ length: MAX_DRAWN + 1 }, (_, i) => line("+", `l${i}`, null, i + 1));
    const el = await mount(
      () => HISTORY,
      () => ({ ...CHANGE, lines })
    );
    root(el).querySelector<HTMLElement>("button.commit")!.click();
    await settle(el);
    expect(root(el).querySelectorAll(".line")).toHaveLength(MAX_DRAWN);
    expect(text(root(el).querySelector(".note"))).toContain("only its first lines");
  });

  it("an_error_is_shown_and_a_late_answer_dropped", async () => {
    let el = await mount(() => {
      throw { code: "Conflict", message: "Refused: the sandbox is paused." };
    });
    expect(text(root(el).querySelector('[role="alert"]'))).toContain("the sandbox is paused");
    let answer!: (c: FileContent) => void;
    el = await mount(
      () => HISTORY,
      () => new Promise((r) => (answer = r))
    );
    root(el).querySelector<HTMLElement>("button.commit")!.click();
    await el.updateComplete;
    root(el).querySelector<HTMLElement>(".back")!.click();
    answer(CHANGE);
    await settle(el);
    expect(root(el).querySelector(".diff")).toBeNull();
    expect(root(el).querySelectorAll("button.commit")).toHaveLength(2);
  });
});
