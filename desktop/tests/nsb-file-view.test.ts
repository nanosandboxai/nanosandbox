// The file view beside the sandbox panel (sketch 3q): lines with their old
// and new numbers, whole file or changes only (remembered), a picture from
// its bytes, a binary file's type and size, Previous / Next change, Esc.
import { afterEach, describe, expect, it, vi } from "vitest";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import type { FileView } from "../src/ipc/bindings/FileView";
import { changeStarts, savedWhole, savedWidth, sizeText, FILE_VIEW_DEFAULT, type NsbFileView } from "../src/components/nsb-file-view";
import "../src/components/nsb-file-view";
import { prMenu, prOff, groupTitle, branchUrl, rowNote, onlyNote, savedNotice, shortHome, revealLabel, lossText } from "../src/changed-files";
import type { RepoChanges } from "../src/ipc/bindings/RepoChanges";

const TEXT: FileView = {
  path: "src/client.rs",
  status: "M",
  added: 1,
  removed: 1,
  note: null,
  content: {
    type: "text",
    whole: true,
    too_large: false,
    cut: false,
    lines: [
      { old: 1, new: 1, kind: " ", text: "fn a() {" },
      { old: 2, new: null, kind: "-", text: "  old()" },
      { old: null, new: 2, kind: "+", text: "  new()" },
      { old: 3, new: 3, kind: " ", text: "}" }
    ]
  }
};

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

async function mount(answer: (a: Record<string, unknown>) => unknown): Promise<NsbFileView> {
  stubIpc({ pane_file_view: answer, pane_branch_open: () => null });
  const el = document.createElement("nsb-file-view");
  el.target = { paneId: 1, repo: "", path: "src/client.rs", reference: null };
  document.body.append(el);
  await vi.waitFor(() => expect(el.view ?? el.error).not.toBeNull());
  await el.updateComplete;
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  localStorage.clear();
  clearIpc();
});

describe("nsb-file-view", () => {
  it("draws_each_line_with_its_old_and_new_number", async () => {
    const el = await mount(() => TEXT);
    const r = root(el);
    const lines = [...r.querySelectorAll(".l")].map((l) => [l.className.replace("l", "").trim(), ...[...l.children].map((c) => c.textContent ?? "")]);
    expect(lines).toEqual([
      ["", "1", "1", "", "fn a() {"],
      ["m", "2", "", "−", "  old()"],
      ["p", "", "2", "+", "  new()"],
      ["", "3", "3", "", "}"]
    ]);
    expect(text(r.querySelector(".head .r"))).toBe("+1 −1");
    expect(r.querySelector(".head .st")?.getAttribute("aria-label")).toBe("Changed");
    expect(text(r.querySelector(".bar span"))).toBe("4 lines");
  });

  it("asks_for_changes_only_and_remembers_it", async () => {
    const asked: unknown[] = [];
    const el = await mount((a) => {
      asked.push(a.whole);
      return TEXT;
    });
    root(el).querySelector("nsb-segmented")!.dispatchEvent(new CustomEvent("change", { detail: { value: "changes" } }));
    await vi.waitFor(() => expect(asked).toEqual([true, false]));
    expect(savedWhole()).toBe(false);
    expect(localStorage.getItem("fileView.whole")).toBe("false");
  });

  it("says_why_when_there_is_nothing_to_show", async () => {
    const el = await mount(() => ({ ...TEXT, note: "No earlier copy to compare with.", content: { type: "nothing", why: "It is too large to show (12 MB)." } }));
    expect([...root(el).querySelectorAll(".note")].map(text)).toEqual(["No earlier copy to compare with.", "It is too large to show (12 MB)."]);
    el.target = { paneId: 1, repo: "", path: "logo.bin", reference: null };
    stubIpc({ pane_file_view: () => ({ ...TEXT, content: { type: "binary", what: "Binary file", size: 2048 } }) });
    await vi.waitFor(() => expect(text(root(el).querySelector(".note"))).toBe("Binary file, 2.0 KB: it can't be shown as text."));
  });

  it("shows_a_picture_from_its_bytes_only", async () => {
    const el = await mount(() => ({ ...TEXT, path: "logo.png", content: { type: "picture", mime: "image/png", data_base64: "iVBORw0K" } }));
    const img = root(el).querySelector("img")!;
    expect(img.getAttribute("src")).toBe("data:image/png;base64,iVBORw0K");
    expect(root(el).querySelector("svg image, object, iframe")).toBeNull();
  });

  it("closes_on_esc_and_with_close", async () => {
    const el = await mount(() => TEXT);
    let closed = 0;
    el.addEventListener("nsb-file-close", () => closed++);
    // An Esc from elsewhere (an agent's terminal) is not the view's.
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(closed).toBe(0);
    root(el).querySelector(".code")!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true }));
    root(el).querySelector<HTMLElement>('nsb-icon-button[label="Close"]')!.click();
    expect(closed).toBe(2);
    expect(ipcCalls.filter((c) => c === "pane_file_view")).toHaveLength(1);
  });

  it("helpers", () => {
    expect(changeStarts(TEXT.content.type === "text" ? TEXT.content.lines : [])).toEqual([1]);
    expect([sizeText(12), sizeText(2048), sizeText(3 << 20)]).toEqual(["12 bytes", "2.0 KB", "3.0 MB"]);
    expect(savedWidth({ getItem: () => "12" })).toBe(FILE_VIEW_DEFAULT);
    expect(savedWidth({ getItem: () => "700" })).toBe(700);
  });
});

describe("changed-files", () => {
  const g: RepoChanges = {
    kind: "Repository",
    repo: "api",
    name: "api",
    branch: "nanosb/a",
    on_default: false,
    head: "h",
    base_name: "main",
    commits: 1,
    uncommitted: 0,
    added: 1,
    removed: 0,
    large: false,
    files: [],
    truncated: false,
    error: null,
    pr: null,
    pr_off: null,
    github: "acme/api",
    push_off: null,
    unpushed: false,
    saved_to: null,
    unsaved: false
  };
  it("offers_what_fits_the_branch", () => {
    expect(prMenu(g).map((i) => i.value)).toEqual(["draft", "push", "github", "copy"]);
    expect(prMenu({ ...g, pr: { number: 7, url: "u" } }).map((i) => i.value)).toEqual(["push", "github", "copy"]);
    // Any remote takes a push; only the pull request needs GitHub.
    expect(prMenu({ ...g, github: null, pr_off: "not on GitHub" }).map((i) => i.value)).toEqual(["push", "copy"]);
    expect(prMenu({ ...g, github: null, pr_off: "x", push_off: "no origin" })[0]).toMatchObject({ label: "Push branch only (no origin remote)", disabled: true });
    expect(rowNote({ ...g, pr: { number: 7, url: "u" }, unpushed: true })).toContain("Push new changes sends them");
    expect(prOff({ ...g, commits: 0 })).toBe("There are no commits or changes to push yet.");
    expect(prMenu({ ...g, commits: 0 })[0]).toMatchObject({ label: "Create draft PR (nothing yet)", disabled: true, title: "There are no commits or changes to push yet." });
    expect(groupTitle(g)).toBe("api: nanosb/a → main · 1 commit");
    expect(branchUrl(g, "nanosb/a")).toBe("https://github.com/acme/api/tree/nanosb/a");
  });

  it("says_where_a_sandboxs_files_are_and_what_a_save_did", () => {
    const guest = { ...g, kind: "Guest" as const };
    expect(onlyNote(guest, "/Users/me")).toBe("These files are only in this sandbox, not on your computer.");
    expect(onlyNote({ ...guest, saved_to: "/Users/me/Projects/todo-app" }, "/Users/me")).toBe("Copied to ~/Projects/todo-app. Later changes stay in the sandbox until you save again.");
    expect(onlyNote({ ...guest, saved_to: "/x/todo-app", unsaved: true }, null)).toContain("Some changed since");
    expect(savedNotice("todo-app", "/Users/me/Projects/todo-app", 7, 0, ["node_modules"], [], "/Users/me")).toEqual({
      title: "Saved todo-app to ~/Projects",
      detail: "7 files. node_modules was left out."
    });
    expect(savedNotice("a", "/p/a", 1, 2, [], [{ path: "a/x", why: "changed while it was copied: save again" }], null).detail).toBe(
      "1 file copied, 2 the same. Not copied: a/x (changed while it was copied: save again)."
    );
    const old = savedNotice("a", "/p/a", 0, 0, [], [{ path: "a/x", why: "the sandbox did not send it whole: restart the sandbox, then save again" }], null);
    expect(old.title).toBe("a was not saved");
    expect(old.detail).toContain("Restart the sandbox, then save again.");
    expect(shortHome("C:\\Users\\me\\x", "C:\\Users\\me")).toBe("~\\x");
    expect(revealLabel("windows")).toBe("Show in Explorer");
  });

  it("says_what_a_remove_would_lose", () => {
    expect(lossText({ sandbox: "a", unknown: false, groups: [{ group: "app", name: "app", files: 7 }, { group: ".", name: "Other files", files: 1 }] })).toBe("app (7 files), 1 file in its home folder");
    expect(lossText({ sandbox: "a", unknown: true, groups: [] })).toContain("can't be asked");
  });
});
