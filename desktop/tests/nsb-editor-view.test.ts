// The editor drawer beside the sandbox panel (sketch 3s / 3t / 3u): it opens
// a file with `pane_file_open`, saves it with the hash it was opened with,
// asks Reload / Overwrite when the file changed meanwhile, follows the
// agent's changes, and asks before it closes with unsaved edits. CodeMirror
// itself is behind `src/editor/load.ts`, mocked here with a plain buffer.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import type { OpenedFile } from "../src/ipc/bindings/OpenedFile";
import type { RepoChanges } from "../src/ipc/bindings/RepoChanges";
import type { EditorHandle, EditorSetup } from "../src/editor/load";

/** The fake editor of the last mount: its buffer and what it was set up with. */
const fake = vi.hoisted(() => ({
  setups: [] as EditorSetup[],
  buffer: "",
  changes: [] as boolean[],
  /** `setReadOnly` calls. */
  readOnly: [] as boolean[],
  /** `go` calls: 1 next, -1 previous. */
  went: [] as number[],
  /** onPaneFiles subscriptions still alive. */
  live: 0,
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
      setReadOnly: (on) => fake.readOnly.push(on),
      go: (step) => fake.went.push(step),
      stats: () => ({ chunks: 1, added: 1, removed: 1 }),
      searchOpen: () => false,
      focus: () => {},
      destroy: () => {}
    };
  }),
  languageFor: vi.fn(async () => null)
}));

const opened = vi.hoisted(() => ({ urls: [] as string[] }));
vi.mock("@tauri-apps/plugin-opener", () => ({
  openUrl: vi.fn(async (url: string) => {
    opened.urls.push(url);
  })
}));

vi.mock("../src/ipc/client", async (orig) => ({
  ...(await orig<typeof import("../src/ipc/client")>()),
  onPaneFiles: vi.fn(async (cb: (paneId: number) => void) => {
    fake.files = cb;
    fake.live++;
    return () => {
      fake.live--;
    };
  })
}));

const { noticeStore } = await import("../src/notices");
await import("../src/components/nsb-editor-view");
type View = HTMLElementTagNameMap["nsb-editor-view"];

const REPORT: OpenedFile = { path: "report.md", text: "# Results\n", sha256: "aaa", editable: true, why: null, base: null, language: "md" };

const root = (el: Element) => el.shadowRoot as ShadowRoot;

/** A promise to answer later. */
function later<T>(): { promise: Promise<T>; resolve: (v: T) => void; reject: (e: unknown) => void } {
  let resolve!: (v: T) => void;
  let reject!: (e: unknown) => void;
  const promise = new Promise<T>((a, b) => ((resolve = a), (reject = b)));
  return { promise, resolve, reject };
}
const tick = () => new Promise((r) => setTimeout(r, 10));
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
  fake.readOnly = [];
  fake.went = [];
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
    // With nothing focused (WebKit leaves a clicked row unfocused) Esc is the drawer's too.
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    expect(closed).toBe(2);
    closed = 1;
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

  it("discard_puts_the_text_back_and_the_view_tells_of_unsaved_edits", async () => {
    const el = await mount(() => REPORT);
    const told: boolean[] = [];
    el.addEventListener("nsb-editor-dirty", (e) => told.push((e as CustomEvent<boolean>).detail));
    const ask = () => root(el).querySelector<HTMLElement & { open: boolean }>("nsb-dialog.leave")!;
    type("mine\n");
    await el.updateComplete;
    const leaving = el.requestClose();
    await vi.waitFor(() => expect(ask().open).toBe(true));
    ask().querySelector<HTMLElement>('nsb-button[data-close="discard"]')!.click();
    expect(await leaving).toBe(true);
    await el.updateComplete;
    // Discarded: the text is the file's again, nothing is unsaved.
    expect(el.dirty).toBe(false);
    expect(fake.buffer).toBe(REPORT.text);
    expect(told).toEqual([true, false]);
    expect(el.calls).toHaveLength(0);
  });

  it("a_sandbox_being_removed_is_read_only_and_says_why", async () => {
    const el = await mount(() => REPORT);
    expect(button(el, "Save")).not.toBeNull();
    el.removing = true;
    await el.updateComplete;
    expect(button(el, "Save")).toBeNull();
    expect(text(root(el).querySelector(".why"))).toBe("This sandbox is being removed.");
    expect(fake.readOnly.at(-1)).toBe(true);
    // ⌘S does nothing.
    type("mine\n");
    root(el).querySelector(".body")!.dispatchEvent(new KeyboardEvent("keydown", { key: "s", metaKey: true, bubbles: true, composed: true }));
    await el.updateComplete;
    expect(el.calls).toHaveLength(0);
    expect(await el.save()).toBe(false);
    // Not removed after all (refused): editable again.
    el.removing = false;
    await el.updateComplete;
    expect(button(el, "Save")).not.toBeNull();
    expect(fake.readOnly.at(-1)).toBe(false);
  });

  it("a_read_that_a_save_overtook_is_dropped", async () => {
    const reads: ReturnType<typeof later<OpenedFile>>[] = [];
    let first = true;
    const saved = later<{ sha256: string }>();
    const el = await mount(
      (a) => {
        if (a.id === undefined) return REPORT;
        if (first) {
          first = false;
          return REPORT;
        }
        const r = later<OpenedFile>();
        reads.push(r);
        return r.promise as unknown as OpenedFile;
      },
      () => saved.promise
    );
    // Clean buffer: a follow starts, then the user types and saves.
    fake.files!(1);
    await vi.waitFor(() => expect(reads).toHaveLength(1));
    type("mine\n");
    button(el, "Save")!.click();
    saved.resolve({ sha256: "mine-hash" });
    await vi.waitFor(() => expect(el.dirty).toBe(false));
    // The old read (the file before the save) lands now: dropped, read again.
    reads[0].resolve({ ...REPORT, text: "before\n", sha256: "before-hash" });
    await vi.waitFor(() => expect(reads).toHaveLength(2));
    expect(fake.buffer).toBe("mine\n");
    reads[1].resolve({ ...REPORT, text: "mine\n", sha256: "mine-hash" });
    await tick();
    expect(fake.buffer).toBe("mine\n");
    expect(root(el).querySelector(".edbn")).toBeNull();
    // Dirty: an overtaken read shows no banner either.
    type("more\n");
    fake.files!(1);
    await vi.waitFor(() => expect(reads).toHaveLength(3));
    const saving = el.save();
    reads[2].resolve({ ...REPORT, text: "before\n", sha256: "before-hash" });
    await tick();
    expect(root(el).querySelector(".edbn")).toBeNull();
    await saving;
  });

  it("only_the_latest_follow_is_applied", async () => {
    const reads: ReturnType<typeof later<OpenedFile>>[] = [];
    let first = true;
    await mount((a) => {
      if (a.id === undefined) return REPORT;
      if (first) {
        first = false;
        return REPORT;
      }
      const r = later<OpenedFile>();
      reads.push(r);
      return r.promise as unknown as OpenedFile;
    });
    fake.files!(1);
    fake.files!(1);
    await vi.waitFor(() => expect(reads).toHaveLength(2));
    reads[1].resolve({ ...REPORT, text: "newer\n", sha256: "n2" });
    await vi.waitFor(() => expect(fake.buffer).toBe("newer\n"));
    reads[0].resolve({ ...REPORT, text: "older\n", sha256: "n1" });
    await tick();
    expect(fake.buffer).toBe("newer\n");
  });

  it("a_quick_reconnect_keeps_one_file_subscription", async () => {
    const el = await mount(() => REPORT);
    await vi.waitFor(() => expect(fake.live).toBe(1));
    el.remove();
    document.body.append(el);
    el.remove();
    document.body.append(el);
    await tick();
    expect(fake.live).toBe(1);
    el.remove();
    await tick();
    expect(fake.live).toBe(0);
  });

  it("another_file_has_its_own_save_while_an_old_save_finishes", async () => {
    const old = later<{ sha256: string }>();
    let n = 0;
    const el = await mount(
      (a) => (a.path === "b.md" ? { ...REPORT, path: "b.md", text: "b\n", sha256: "b0" } : REPORT),
      () => (n++ === 0 ? old.promise : { sha256: "b1" })
    );
    type("a edit\n");
    button(el, "Save")!.click();
    await vi.waitFor(() => expect(el.saving).toBe(true));
    el.target = { paneId: 1, repo: "", path: "b.md", reference: null };
    await vi.waitFor(() => expect(el.opened?.path).toBe("b.md"));
    await el.updateComplete;
    expect(el.saving).toBe(false);
    type("b edit\n");
    // The old save ends: the new file's buffer and state are untouched.
    old.resolve({ sha256: "a1" });
    await tick();
    expect(el.dirty).toBe(true);
    expect(fake.buffer).toBe("b edit\n");
    expect(el.opened?.sha256).toBe("b0");
    button(el, "Save")!.click();
    await vi.waitFor(() => expect(el.calls).toHaveLength(2));
    expect(el.calls[1]).toMatchObject({ path: "b.md", sha256: "b0" });
  });

  it("esc_with_edits_stays_the_editors", async () => {
    const el = await mount(() => REPORT);
    type("mine\n");
    await el.updateComplete;
    const esc = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true });
    root(el).querySelector(".body")!.dispatchEvent(esc);
    expect(esc.defaultPrevented).toBe(false);
    const clean = await mount(() => REPORT);
    const esc2 = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true });
    root(clean).querySelector(".body")!.dispatchEvent(esc2);
    expect(esc2.defaultPrevented).toBe(true);
  });

  it("a_read_only_file_with_a_base_keeps_changes_and_whole_file", async () => {
    const el = await mount(() => ({ ...APP_TS, editable: false, why: "Start the sandbox to edit its files.", base: "old\n" }));
    expect(root(el).querySelector("nsb-segmented")).not.toBeNull();
    expect(root(el).querySelector(".edtool")).not.toBeNull();
    expect(fake.setups.at(-1)).toMatchObject({ readOnly: true, changes: true, base: "old\n" });
    root(el).querySelector("nsb-segmented")!.dispatchEvent(new CustomEvent("change", { detail: { value: "whole" } }));
    expect(fake.changes).toEqual([false]);
  });

  it("offers_previous_next_open_and_the_file_menu", async () => {
    const opened: Record<string, unknown>[] = [];
    const el = await mount(() => ({ ...APP_TS, base: "old\n" }));
    stubIpc({ pane_look_now: () => null, pane_file_open: () => ({ ...APP_TS, base: "old\n" }), pane_branch_open: (a) => opened.push(a) });
    button(el, "Next change")!.click();
    button(el, "Previous change")!.click();
    expect(fake.went).toEqual([1, -1]);
    button(el, "Open in editor")!.click();
    await vi.waitFor(() => expect(opened).toEqual([{ id: 1, repo: "", path: "src/app.ts", reveal: false }]));
    const menu = root(el).querySelector<HTMLElement & { items: { value: string; label: string }[] }>("nsb-menu")!;
    expect(menu.items.map((i) => i.value)).toEqual(["copy", "reveal"]);
    expect(["Show in Finder", "Show in Explorer", "Open folder"]).toContain(menu.items[1].label);
    menu.dispatchEvent(new CustomEvent("select", { detail: { value: "reveal" } }));
    await vi.waitFor(() => expect(opened.at(-1)).toMatchObject({ reveal: true }));
    // Whole file: no Previous / Next.
    root(el).querySelector("nsb-segmented")!.dispatchEvent(new CustomEvent("change", { detail: { value: "whole" } }));
    await el.updateComplete;
    expect(button(el, "Next change")).toBeNull();
    // An earlier branch's file: no Open in editor, no reveal.
    const old = await mount(() => REPORT, undefined, "refs/nanosb/77c2e0");
    expect(button(old, "Open in editor")).toBeNull();
    expect(root(old).querySelector<HTMLElement & { items: { value: string }[] }>("nsb-menu")!.items.map((i) => i.value)).toEqual(["copy"]);
  });
});

/** A repository the app cloned, as `pane_repos` gives it: `src/app.ts` and `src/retry.ts` not committed. */
const CLONE: RepoChanges = {
  kind: "Repository",
  repo: "",
  name: "nanosandbox",
  branch: "nanosb/a3f9c1",
  on_default: false,
  head: "4f1c2d9",
  base_name: "main",
  commits: 1,
  uncommitted: 2,
  added: 25,
  removed: 1,
  large: false,
  files: [
    { status: "M", path: "src/app.ts", added: 1, removed: 1, changed_ms: null },
    { status: "A", path: "src/retry.ts", added: 24, removed: 0, changed_ms: null }
  ],
  truncated: false,
  error: null,
  pr: null,
  pr_off: null,
  github: "acme/nanosandbox",
  push_off: null,
  unpushed: false,
  saved_to: null,
  unsaved: false,
  commit: {
    files: [
      { path: "src/app.ts", from: null },
      { path: "src/retry.ts", from: null }
    ],
    off: null
  }
};
const APP_TS: OpenedFile = { path: "src/app.ts", text: "new\n", sha256: "aaa", editable: true, why: null, base: "old\n", language: "ts" };

/** The editor on `src/app.ts` of `group`; `commit` answers `pane_commit`. */
async function mountRepo(group: RepoChanges, commit: (a: Record<string, unknown>) => unknown = () => ({ commit: "c0ffee" })) {
  const commits: Record<string, unknown>[] = [];
  let reads = 0;
  stubIpc({
    pane_look_now: () => null,
    pane_file_open: () => APP_TS,
    pane_file_save: () => ({ sha256: "bbb" }),
    pane_repos: () => {
      reads++;
      return [group];
    },
    pane_commit: (a) => {
      commits.push(a);
      return commit(a);
    }
  });
  const el = document.createElement("nsb-editor-view") as View;
  el.target = { paneId: 1, repo: "", path: "src/app.ts", reference: null };
  document.body.append(el);
  await vi.waitFor(() => expect(root(el).querySelector("nsb-commit-bar")).not.toBeNull());
  const bar = root(el).querySelector("nsb-commit-bar")!;
  await bar.updateComplete;
  return { el, bar, commits, reads: () => reads };
}

const barRoot = (bar: Element) => bar.shadowRoot as ShadowRoot;
const commitButton = (bar: Element) => [...barRoot(bar).querySelectorAll<HTMLElement & { disabled: boolean }>("nsb-button")].find((b) => text(b) === "Commit")!;
async function writeMessage(bar: Element, message: string) {
  const field = barRoot(bar).querySelector("nsb-text-field")!;
  field.dispatchEvent(new CustomEvent("input", { detail: { value: message } }));
  await (bar as HTMLElement & { updateComplete: Promise<unknown> }).updateComplete;
}

describe("nsb-editor-view commit bar", () => {
  it("undo_is_the_merge_views_reject_control", async () => {
    const { undoControl } = await import("../src/editor/core");
    const undone = vi.fn();
    expect(undoControl("accept", undone).hidden).toBe(true);
    const b = undoControl("reject", undone);
    expect(b.textContent?.trim()).toBe("Undo");
    expect(b.querySelector("svg")).not.toBeNull();
    expect(b.getAttribute("aria-label")).toBe("Undo this change");
    b.dispatchEvent(new MouseEvent("mousedown"));
    // A key press clicks with no mouse down (detail 0); a mouse click's own click is not a second undo.
    b.dispatchEvent(new MouseEvent("click", { detail: 0 }));
    b.dispatchEvent(new MouseEvent("click", { detail: 1 }));
    expect(undone).toHaveBeenCalledTimes(2);
  });

  it("lists_the_uncommitted_files_with_this_one_ticked_and_commits_them", async () => {
    const { bar, commits, reads } = await mountRepo(CLONE);
    const boxes = [...barRoot(bar).querySelectorAll<HTMLElement & { checked: boolean; label: string }>("nsb-checkbox")];
    expect(boxes.map((b) => [b.label, b.checked])).toEqual([
      ["src/app.ts", true],
      ["src/retry.ts", false]
    ]);
    // No message yet: off, and why.
    expect(commitButton(bar).disabled).toBe(true);
    expect(commitButton(bar).getAttribute("title")).toBe("Write a commit message.");
    boxes[1].dispatchEvent(new CustomEvent("change", { detail: { checked: true } }));
    await writeMessage(bar, "Add a retry");
    expect(commitButton(bar).disabled).toBe(false);
    const before = reads();
    commitButton(bar).click();
    await vi.waitFor(() => expect(commits).toEqual([{ id: 1, repo: "", paths: ["src/app.ts", "src/retry.ts"], message: "Add a retry" }]));
    await vi.waitFor(() => expect(noticeStore.items.map((n) => n.title)).toEqual(["Committed 2 files to nanosb/a3f9c1"]));
    // The list is read again.
    await vi.waitFor(() => expect(reads()).toBeGreaterThan(before));
  });

  it("the_bar_lists_names_and_ticks_without_counts", async () => {
    // The counts are against the branch's start, the list is what is not
    // committed: they would disagree, so the bar has no +/−.
    const { bar } = await mountRepo(CLONE);
    const rows = [...barRoot(bar).querySelectorAll(".it")];
    expect(rows.map((r) => text(r))).toEqual(["src/app.ts", "src/retry.ts"]);
    expect(barRoot(bar).querySelector(".add, .del")).toBeNull();
  });

  it("a_staged_rename_is_one_row_and_sends_where_it_went", async () => {
    const moved = { ...CLONE, commit: { files: [...CLONE.commit!.files, { path: "src/new.ts", from: "src/old.ts" }], off: null } };
    const { bar, commits } = await mountRepo(moved);
    const boxes = [...barRoot(bar).querySelectorAll<HTMLElement & { checked: boolean; label: string }>("nsb-checkbox")];
    expect(boxes.map((b) => b.label)).toEqual(["src/app.ts", "src/retry.ts", "src/old.ts → src/new.ts"]);
    boxes[0].dispatchEvent(new CustomEvent("change", { detail: { checked: false } }));
    boxes[2].dispatchEvent(new CustomEvent("change", { detail: { checked: true } }));
    await writeMessage(bar, "Rename");
    commitButton(bar).click();
    await vi.waitFor(() => expect(commits).toEqual([{ id: 1, repo: "", paths: ["src/new.ts"], message: "Rename" }]));
    await vi.waitFor(() => expect(noticeStore.items.map((n) => n.title)).toEqual(["Committed 1 file to nanosb/a3f9c1"]));
  });

  it("a_refused_commit_says_why_and_reads_the_list_again", async () => {
    const { bar, reads } = await mountRepo(CLONE, () => {
      throw { code: "Conflict", message: "The clone could not take the commit: its index changed." };
    });
    await writeMessage(bar, "m");
    const before = reads();
    commitButton(bar).click();
    await vi.waitFor(() => expect(noticeStore.items.map((n) => [n.tone, n.title])).toEqual([["error", "Could not commit"]]));
    await vi.waitFor(() => expect(reads()).toBeGreaterThan(before));
  });

  it("commit_is_off_with_nothing_ticked_unsaved_edits_or_a_merge", async () => {
    const { el, bar } = await mountRepo(CLONE);
    await writeMessage(bar, "m");
    // This file has unsaved edits: Save first, said under the field.
    type("edited\n");
    await el.updateComplete;
    await bar.updateComplete;
    expect(commitButton(bar).disabled).toBe(true);
    expect(text(barRoot(bar).querySelector(".why"))).toBe("Save first: this file has unsaved edits.");
    // Unticked, it is nothing ticked.
    barRoot(bar).querySelector("nsb-checkbox")!.dispatchEvent(new CustomEvent("change", { detail: { checked: false } }));
    await bar.updateComplete;
    expect(commitButton(bar).getAttribute("title")).toBe("Tick the files to commit.");
    // A merge under way: off whatever is ticked.
    const merging = await mountRepo({ ...CLONE, commit: { files: CLONE.commit!.files, off: "The repository is in the middle of a merge. Finish it first." } });
    await writeMessage(merging.bar, "m");
    expect(commitButton(merging.bar).disabled).toBe(true);
    expect(text(barRoot(merging.bar).querySelector(".why"))).toContain("in the middle of a merge");
  });

  it("the_create_pr_button_is_the_rows_and_asks_the_panel", async () => {
    const { el, bar } = await mountRepo(CLONE);
    const shared: unknown[] = [];
    el.addEventListener("nsb-share", (e) => shared.push((e as CustomEvent).detail));
    const create = [...barRoot(bar).querySelectorAll<HTMLElement>(".share nsb-button")].find((b) => text(b) === "Create PR")!;
    create.click();
    const menu = barRoot(bar).querySelector<HTMLElement & { items: { value: string }[] }>(".share nsb-menu")!;
    expect(menu.items.map((i) => i.value)).toEqual(["draft", "push", "github", "copy"]);
    menu.dispatchEvent(new CustomEvent("select", { detail: { value: "draft" } }));
    expect(shared).toEqual([
      { repo: "", value: "create" },
      { repo: "", value: "draft" }
    ]);
  });

  it("a_folder_repository_or_an_earlier_branch_has_no_commit_bar", async () => {
    stubIpc({ pane_look_now: () => null, pane_file_open: () => APP_TS, pane_repos: () => [{ ...CLONE, kind: "Worktree", commit: null }] });
    const el = document.createElement("nsb-editor-view") as View;
    el.target = { paneId: 1, repo: "", path: "src/app.ts", reference: null };
    document.body.append(el);
    await vi.waitFor(() => expect(ipcCalls).toContain("pane_repos"));
    await tick();
    await el.updateComplete;
    expect(root(el).querySelector("nsb-commit-bar")).toBeNull();
    // An earlier branch's file never asks.
    stubIpc({ pane_look_now: () => null, pane_file_open: () => APP_TS, pane_repos: () => [CLONE] });
    el.target = { paneId: 1, repo: "", path: "src/app.ts", reference: "refs/nanosb/77c2e0" };
    await vi.waitFor(() => expect(el.opened).not.toBeNull());
    await tick();
    await el.updateComplete;
    expect(ipcCalls).not.toContain("pane_repos");
    expect(root(el).querySelector("nsb-commit-bar")).toBeNull();
  });

  describe("markdown preview (3v)", () => {
    const md = (body: string): OpenedFile => ({ ...REPORT, text: body });
    const preview = (el: Element) => root(el).querySelector<HTMLElement>(".md");
    const editorBody = (el: Element) => root(el).querySelector<HTMLElement>(".body")!;
    const mode = (el: Element) => root(el).querySelector<HTMLElement & { value: string }>("nsb-segmented.mode");

    it("a_markdown_file_opens_as_a_page_and_edit_shows_the_editor", async () => {
      const el = await mount(() => md("# Quarterly report\n\nSome **bold** text.\n\n| a | b |\n|---|---|\n| 1 | 2 |\n"));
      await vi.waitFor(() => expect(preview(el)?.querySelector("h1")?.textContent).toBe("Quarterly report"));
      expect(preview(el)!.querySelector("strong")?.textContent).toBe("bold");
      expect(preview(el)!.querySelector("table")).not.toBeNull();
      expect(editorBody(el).hidden).toBe(true);
      expect(mode(el)?.value).toBe("preview");
      // Edit: the editor, no page.
      mode(el)!.dispatchEvent(new CustomEvent("change", { detail: { value: "edit" } }));
      await el.updateComplete;
      expect(preview(el)).toBeNull();
      expect(editorBody(el).hidden).toBe(false);
      // ⌘E / Ctrl+E inside the view goes back, with the edited text drawn.
      type("# Edited\n");
      el.dispatchEvent(new KeyboardEvent("keydown", { key: "e", metaKey: true, ctrlKey: true, bubbles: true, composed: true }));
      await vi.waitFor(() => expect(preview(el)?.querySelector("h1")?.textContent).toBe("Edited"));
      expect(el.dirty).toBe(true);
      expect(button(el, "Save")).not.toBeNull();
    });

    it("the_choice_is_kept_for_the_next_file_and_other_files_get_no_preview", async () => {
      const el = await mount(() => md("# One\n"));
      mode(el)!.dispatchEvent(new CustomEvent("change", { detail: { value: "edit" } }));
      stubIpc({ pane_look_now: () => null, pane_file_open: () => ({ ...md("# Two\n"), path: "two.md" }) });
      el.target = { paneId: 1, repo: "", path: "two.md", reference: null };
      await vi.waitFor(() => expect(el.opened?.path).toBe("two.md"));
      await el.updateComplete;
      expect(mode(el)?.value).toBe("edit");
      expect(preview(el)).toBeNull();
      stubIpc({ pane_look_now: () => null, pane_file_open: () => ({ ...REPORT, path: "src/app.ts", text: "let a;\n", language: "ts" }) });
      el.target = { paneId: 1, repo: "", path: "src/app.ts", reference: null };
      await vi.waitFor(() => expect(el.opened?.path).toBe("src/app.ts"));
      await el.updateComplete;
      expect(mode(el)).toBeNull();
    });

    it("nothing_in_the_file_runs_and_only_web_links_open", async () => {
      opened.urls = [];
      const el = await mount(() =>
        md('<img src=x onerror="window.__pwned = 1">\n\n[site](https://example.com/x) [js](javascript:alert(1)) [rel](docs/a.md)\n\n![chart](chart.png)\n')
      );
      await vi.waitFor(() => expect(preview(el)?.querySelector("a")).not.toBeNull());
      const page = preview(el)!;
      expect(page.querySelector("img, script, [onerror]")).toBeNull();
      expect(page.textContent).toContain('<img src=x onerror="window.__pwned = 1">');
      expect(page.querySelector(".img")?.textContent).toBe("Picture: chart");
      const links = [...page.querySelectorAll("a")];
      expect(links.map((a) => a.getAttribute("href"))).toEqual(["https://example.com/x"]);
      links[0].click();
      await vi.waitFor(() => expect(opened.urls).toEqual(["https://example.com/x"]));
      expect((window as unknown as { __pwned?: number }).__pwned).toBeUndefined();
    });

    it("a_reload_draws_the_new_version", async () => {
      let body = "# First\n";
      let sha = "aaa";
      const el = await mount(() => ({ ...md(body), sha256: sha }));
      await vi.waitFor(() => expect(preview(el)?.querySelector("h1")?.textContent).toBe("First"));
      body = "# Second\n";
      sha = "ccc";
      fake.files?.(1);
      await vi.waitFor(() => expect(preview(el)?.querySelector("h1")?.textContent).toBe("Second"));
    });
  });
});
