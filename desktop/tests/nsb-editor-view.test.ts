// The editor drawer beside the sandbox panel (sketch 3s / 3t / 3u): it opens
// a file with `pane_file_open`, saves it with the hash it was opened with,
// asks Reload / Overwrite when the file changed meanwhile, follows the
// agent's changes, and asks before it closes with unsaved edits. CodeMirror
// itself is behind `src/editor/load.ts`, mocked here with a plain buffer.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import type { OpenedFile } from "../src/ipc/bindings/OpenedFile";
import type { EditorHandle, EditorSetup } from "../src/editor/load";

/** The fake editor of the last mount: its buffer and what it was set up with. */
const fake = vi.hoisted(() => ({
  setups: [] as EditorSetup[],
  buffer: "",
  changes: [] as boolean[],
  onChange: (() => {}) as () => void,
  /** The `app://pane-files` listener the view registered. */
  files: null as ((paneId: number) => void) | null
}));

vi.mock("../src/editor/load", () => ({
  createEditor: vi.fn(async (_parent: HTMLElement, s: EditorSetup): Promise<EditorHandle> => {
    fake.setups.push(s);
    fake.buffer = s.text;
    fake.onChange = s.onChange;
    return {
      text: () => fake.buffer,
      reset: (next) => {
        fake.setups.push({ ...s, ...next });
        fake.buffer = next.text;
      },
      setChanges: (on) => fake.changes.push(on),
      stats: () => ({ chunks: 1, added: 1, removed: 1 }),
      searchOpen: () => false,
      focus: () => {},
      destroy: () => {}
    };
  }),
  languageFor: vi.fn(async () => null)
}));

vi.mock("../src/ipc/client", async (orig) => ({
  ...(await orig<typeof import("../src/ipc/client")>()),
  onPaneFiles: vi.fn(async (cb: (paneId: number) => void) => {
    fake.files = cb;
    return () => (fake.files = null);
  })
}));

const { noticeStore } = await import("../src/notices");
await import("../src/components/nsb-editor-view");
type View = HTMLElementTagNameMap["nsb-editor-view"];

const REPORT: OpenedFile = { path: "report.md", text: "# Results\n", sha256: "aaa", editable: true, why: null, base: null, language: "md" };

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const button = (el: Element, label: string) =>
  [...root(el).querySelectorAll<HTMLElement>("nsb-button, nsb-icon-button")].find((b) => !b.closest("nsb-dialog") && (text(b) === label || b.getAttribute("label") === label)) ?? null;

/** Type into the fake editor. */
function type(t: string): void {
  fake.buffer = t;
  fake.onChange();
}

interface Saves {
  calls: Record<string, unknown>[];
}

async function mount(files: (args: Record<string, unknown>) => OpenedFile, save: (args: Record<string, unknown>) => unknown = () => ({ sha256: "bbb" }), reference: string | null = null): Promise<View & Saves> {
  const calls: Record<string, unknown>[] = [];
  stubIpc({
    pane_look_now: () => null,
    pane_file_open: files,
    pane_file_save: (a) => {
      calls.push(a);
      return save(a);
    }
  });
  const el = document.createElement("nsb-editor-view") as View & Saves;
  el.calls = calls;
  el.target = { paneId: 1, repo: "", path: files({}).path, reference };
  document.body.append(el);
  await vi.waitFor(() => expect(el.opened ?? el.error).not.toBeNull());
  await el.updateComplete;
  return el;
}

beforeEach(() => {
  fake.setups = [];
  fake.changes = [];
  noticeStore.reset();
});

afterEach(() => {
  document.body.innerHTML = "";
  localStorage.clear();
  clearIpc();
});

describe("nsb-editor-view", () => {
  it("opens_a_target_and_shows_its_path", async () => {
    const asked: Record<string, unknown>[] = [];
    const el = await mount((a) => {
      if (a.id !== undefined) asked.push(a);
      return REPORT;
    });
    expect(asked).toEqual([{ id: 1, repo: "", path: "report.md", reference: null }]);
    expect(text(root(el).querySelector(".head .where"))).toBe("report.md");
    expect(fake.setups.at(-1)).toMatchObject({ text: "# Results\n", readOnly: false, base: null, language: "md" });
    expect(button(el, "Save")).not.toBeNull();
    // A file of a repository: path · repository, and Changes | Whole file when it has a base.
    el.target = { paneId: 1, repo: "api", path: "src/app.ts", reference: null };
    stubIpc({ pane_look_now: () => null, pane_file_open: () => ({ ...REPORT, path: "src/app.ts", base: "old\n", language: "ts" }) });
    await vi.waitFor(() => expect(el.opened?.path).toBe("src/app.ts"));
    await el.updateComplete;
    expect(text(root(el).querySelector(".head .where"))).toBe("src/app.ts · api");
    expect(root(el).querySelector("nsb-segmented")).not.toBeNull();
    expect(fake.setups.at(-1)).toMatchObject({ base: "old\n", changes: true });
  });

  it("a_read_only_file_has_no_save_and_says_why", async () => {
    const el = await mount(() => ({ ...REPORT, editable: false, why: "It is a Git LFS pointer: the file itself is not here." }));
    expect(button(el, "Save")).toBeNull();
    expect(text(root(el).querySelector(".why"))).toBe("It is a Git LFS pointer: the file itself is not here.");
    expect(fake.setups.at(-1)?.readOnly).toBe(true);
    // An earlier branch's file is read-only whatever the core says.
    const old = await mount(() => REPORT, undefined, "refs/nanosb/77c2e0");
    expect(button(old, "Save")).toBeNull();
  });

  it("save_sends_the_opened_hash_and_keeps_the_new_one", async () => {
    const el = await mount(() => REPORT);
    type("# Results\nMore.\n");
    await el.updateComplete;
    expect(el.dirty).toBe(true);
    root(el).querySelector(".body")!.dispatchEvent(new KeyboardEvent("keydown", { key: "s", metaKey: true, bubbles: true, composed: true }));
    await vi.waitFor(() => expect(el.calls).toHaveLength(1));
    expect(el.calls[0]).toEqual({ id: 1, repo: "", path: "report.md", text: "# Results\nMore.\n", sha256: "aaa", force: false });
    await vi.waitFor(() => expect(el.dirty).toBe(false));
    expect(noticeStore.items.map((n) => n.title)).toEqual(["Saved report.md"]);
    type("# Results\nEven more.\n");
    button(el, "Save")!.click();
    await vi.waitFor(() => expect(el.calls).toHaveLength(2));
    expect(el.calls[1].sha256).toBe("bbb");
  });

  it("a_conflict_asks_reload_or_overwrite", async () => {
    let n = 0;
    const el = await mount(
      () => REPORT,
      (a) => {
        if (!a.force) throw { code: "Conflict", message: "changed since you opened it" };
        return { sha256: `c${++n}` };
      }
    );
    type("mine\n");
    button(el, "Save")!.click();
    const dialog = () => root(el).querySelector<HTMLElement & { open: boolean }>("nsb-dialog.conflict");
    await vi.waitFor(() => expect(dialog()?.open).toBe(true));
    expect(dialog()!.getAttribute("heading")).toBe("report.md changed since you opened it");
    const labels = [...dialog()!.querySelectorAll("nsb-button")].map(text);
    expect(labels).toEqual(["Reload", "Overwrite"]);
    dialog()!.querySelector<HTMLElement>('nsb-button[data-close="overwrite"]')!.click();
    await vi.waitFor(() => expect(el.calls).toHaveLength(2));
    expect(el.calls[1]).toMatchObject({ text: "mine\n", force: true });
    await vi.waitFor(() => expect(el.dirty).toBe(false));
    expect(noticeStore.items.map((x) => x.title)).toEqual(["Saved report.md"]);
  });

  it("a_conflict_reload_takes_the_new_version", async () => {
    let version = 0;
    const el = await mount(
      () => (version === 0 ? REPORT : { ...REPORT, text: "theirs\n", sha256: "ddd" }),
      () => {
        throw { code: "Conflict", message: "changed since you opened it" };
      }
    );
    type("mine\n");
    button(el, "Save")!.click();
    const dialog = () => root(el).querySelector<HTMLElement & { open: boolean }>("nsb-dialog.conflict")!;
    await vi.waitFor(() => expect(dialog().open).toBe(true));
    version = 1;
    dialog().querySelector<HTMLElement>('nsb-button[data-close="reload"]')!.click();
    await vi.waitFor(() => expect(fake.buffer).toBe("theirs\n"));
    expect(el.dirty).toBe(false);
    expect(el.opened?.sha256).toBe("ddd");
  });

  it("follows_the_agents_changes", async () => {
    let version: OpenedFile = REPORT;
    const el = await mount(() => version);
    // Not this file's pane: nothing read.
    fake.files!(2);
    // A clean buffer is reopened.
    version = { ...REPORT, text: "agent 1\n", sha256: "a1" };
    fake.files!(1);
    await vi.waitFor(() => expect(fake.buffer).toBe("agent 1\n"));
    expect(root(el).querySelector(".edbn")).toBeNull();
    // With unsaved edits: the banner, Keep mine keeps them.
    type("mine\n");
    version = { ...REPORT, text: "agent 2\n", sha256: "a2" };
    fake.files!(1);
    await vi.waitFor(() => expect(text(root(el).querySelector(".edbn span"))).toBe("Changed by the agent"));
    expect(fake.buffer).toBe("mine\n");
    button(el, "Keep mine")!.click();
    await el.updateComplete;
    expect(root(el).querySelector(".edbn")).toBeNull();
    expect(fake.buffer).toBe("mine\n");
    // The same change again says nothing; a newer one asks again, and Reload takes it.
    fake.files!(1);
    await new Promise((r) => setTimeout(r, 20));
    expect(root(el).querySelector(".edbn")).toBeNull();
    version = { ...REPORT, text: "agent 3\n", sha256: "a3" };
    fake.files!(1);
    await vi.waitFor(() => expect(root(el).querySelector(".edbn")).not.toBeNull());
    button(el, "Reload")!.click();
    await vi.waitFor(() => expect(fake.buffer).toBe("agent 3\n"));
    expect(el.dirty).toBe(false);
    expect(ipcCalls.filter((c) => c === "pane_file_open").length).toBeGreaterThanOrEqual(5);
  });

  it("asks_before_closing_with_unsaved_edits_and_esc_closes_when_clean", async () => {
    const el = await mount(() => REPORT);
    let closed = 0;
    el.addEventListener("nsb-editor-close", () => closed++);
    // An Esc from elsewhere (an agent's terminal) is not the view's.
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(closed).toBe(0);
    root(el).querySelector(".body")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true }));
    expect(closed).toBe(1);
    type("mine\n");
    await el.updateComplete;
    // Esc with edits does not close.
    root(el).querySelector(".body")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true }));
    expect(closed).toBe(1);
    const ask = () => root(el).querySelector<HTMLElement & { open: boolean; close(v: string): void }>("nsb-dialog.leave")!;
    // Close asks: Cancel keeps it open with the edits.
    button(el, "Close")!.click();
    await vi.waitFor(() => expect(ask().open).toBe(true));
    expect([...ask().querySelectorAll("nsb-button")].map(text)).toEqual(["Cancel", "Discard", "Save"]);
    ask().querySelector<HTMLElement>('nsb-button[data-close="cancel"]')!.click();
    await vi.waitFor(() => expect(ask().open).toBe(false));
    expect(closed).toBe(1);
    expect(el.dirty).toBe(true);
    // Save saves, then closes.
    button(el, "Close")!.click();
    await vi.waitFor(() => expect(ask().open).toBe(true));
    ask().querySelector<HTMLElement>('nsb-button[data-close="save"]')!.click();
    await vi.waitFor(() => expect(closed).toBe(2));
    expect(el.calls).toHaveLength(1);
    // Discard closes without saving.
    type("again\n");
    const leaving = el.requestClose();
    await vi.waitFor(() => expect(ask().open).toBe(true));
    ask().querySelector<HTMLElement>('nsb-button[data-close="discard"]')!.click();
    expect(await leaving).toBe(true);
    expect(el.calls).toHaveLength(1);
  });
});
