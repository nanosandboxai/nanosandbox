// The Artifacts screens on the Vitest IPC stub: the library page, a
// sandbox's section in the panel, and the New sandbox group.
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { ArtifactEntry } from "../src/ipc/bindings/ArtifactEntry";
import type { ArtifactPicks } from "../src/ipc/bindings/ArtifactPicks";
import type { ArtifactRow } from "../src/ipc/bindings/ArtifactRow";
import type { SandboxArtifact } from "../src/ipc/bindings/SandboxArtifact";
import type { Confirm } from "../src/components/confirm-dialog";
import { announceArtifactsChanged } from "../src/artifacts-sync";
import { noArtifacts } from "../src/artifacts";
import { mockWindows } from "@tauri-apps/api/mocks";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";

const { noticeStore } = await import("../src/notices");
await import("../src/components/nsb-artifacts");
await import("../src/components/nsb-sandbox-artifacts");
await import("../src/components/nsb-artifact-picker");

function entry(id: string, name: string, given: ArtifactEntry["given"] = { to: "all" }): ArtifactEntry {
  return { id, name, size: 1000, content_hash: `h-${id}`, given, changed_ms: 0 };
}
const row = (e: ArtifactEntry, used_by: string[] = []): ArtifactRow => ({ entry: e, used_by });
const file = (name: string, p: Partial<SandboxArtifact> = {}): SandboxArtifact => ({ name, path: `/home/developer/uploads/${name}`, size: 10, library: null, newer: false, changed: false, missing: false, ...p });

async function settle(el: HTMLElement & { updateComplete: Promise<unknown> }): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

async function mount<K extends "nsb-artifacts" | "nsb-sandbox-artifacts" | "nsb-artifact-picker">(tag: K, props: Partial<HTMLElementTagNameMap[K]> = {}): Promise<HTMLElementTagNameMap[K]> {
  const el = Object.assign(document.createElement(tag), props);
  document.body.append(el);
  await settle(el);
  return el;
}

const text = (n: Node | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const icon = (el: HTMLElement, label: string) => el.shadowRoot!.querySelector<HTMLElement>(`nsb-icon-button[label="${label}"]`);

// The page asks its webview for dropped files.
beforeEach(() => mockWindows("main"));

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
});

describe("nsb-artifacts", () => {
  it("lists_the_library_and_says_who_gets_each_file", async () => {
    stubIpc({ artifacts_list: () => [row(entry("a", "style-guide.md"), ["one", "two"]), row(entry("b", "logo.svg", { to: "picked" }))] });
    const el = await mount("nsb-artifacts");
    const rows = [...el.shadowRoot!.querySelectorAll("tbody tr")].map(text);
    expect(rows[0]).toContain("style-guide.md");
    expect(rows[0]).toContain("All sandboxes 2");
    expect(rows[1]).toContain("Only when picked —");
    expect(text(el.shadowRoot!.querySelector(".pagehead .sub"))).toContain("2 files");
  });

  it("an_empty_library_says_what_it_is_for", async () => {
    stubIpc({ artifacts_list: () => [] });
    const el = await mount("nsb-artifacts");
    expect(text(el.shadowRoot!.querySelector(".blank h3"))).toBe("No artifacts yet");
    expect(el.shadowRoot!.querySelectorAll("nsb-button.upload")).toHaveLength(1);
  });

  it("a_failed_read_is_said_and_is_not_an_empty_library", async () => {
    stubIpc({
      artifacts_list: () => {
        throw { code: "Internal", message: "settings.json is not readable" };
      }
    });
    const el = await mount("nsb-artifacts");
    expect(text(el.shadowRoot!.querySelector(".notice"))).toContain("settings.json is not readable");
    expect(el.shadowRoot!.querySelector(".blank")).toBeNull();
  });

  it("delete_asks_first_and_names_who_keeps_a_copy", async () => {
    const gone: unknown[] = [];
    let rows = [row(entry("a", "style-guide.md"), ["one"])];
    stubIpc({
      artifacts_list: () => rows,
      artifact_delete: (a) => {
        gone.push(a.id);
        rows = [];
        return null;
      }
    });
    const el = await mount("nsb-artifacts");
    icon(el, "Delete style-guide.md")!.click();
    await settle(el);
    expect(gone).toEqual([]);
    expect(el.confirm?.title).toBe("Delete style-guide.md?");
    expect(el.confirm?.body).toContain("one keeps its copy");
    const dialog = el.shadowRoot!.querySelector("nsb-dialog.confirm")!;
    dialog.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    expect(gone).toEqual(["a"]);
    expect(el.shadowRoot!.querySelector(".blank")).not.toBeNull();
  });
});

describe("nsb-sandbox-artifacts", () => {
  const props = { sandbox: "claude-a3f9c1", prompt: true };

  it("lists_the_files_with_the_actions_that_fit", async () => {
    stubIpc({ sandbox_artifacts: () => [file("guide.md", { library: "a", newer: true }), file("notes.txt")] });
    const el = await mount("nsb-sandbox-artifacts", props);
    const rows = [...el.shadowRoot!.querySelectorAll<HTMLElement>(".it[data-name]")];
    expect(rows.map((r) => r.dataset.name)).toEqual(["guide.md", "notes.txt"]);
    expect(text(rows[0])).toContain("newer in the library");
    expect(text(rows[1])).toContain("only here");
  });

  it("reads_again_only_for_its_own_sandbox_or_the_library", async () => {
    stubIpc({ sandbox_artifacts: () => [] });
    const el = await mount("nsb-sandbox-artifacts", props);
    const reads = () => ipcCalls.filter((c) => c === "sandbox_artifacts").length;
    expect(reads()).toBe(1);
    announceArtifactsChanged("other-1");
    await settle(el);
    expect(reads()).toBe(1);
    announceArtifactsChanged("claude-a3f9c1");
    announceArtifactsChanged(null);
    await settle(el);
    expect(reads()).toBe(3);
  });

  it("a_changed_copy_is_never_replaced_without_asking", async () => {
    const forced: unknown[] = [];
    stubIpc({
      sandbox_artifacts: () => [file("guide.md", { library: "a", newer: true })],
      // The core sees a change this list did not know yet.
      sandbox_artifact_update: (a) => {
        forced.push(a.force);
        return a.force ? "done" : "changed";
      }
    });
    const el = await mount("nsb-sandbox-artifacts", props);
    let asked: Confirm | null = null;
    el.addEventListener("nsb-confirm", (e) => (asked = (e as CustomEvent<Confirm>).detail));
    [...el.shadowRoot!.querySelectorAll<HTMLElement>(".it nsb-icon-button")].find((b) => /library/i.test(b.getAttribute("label") ?? "") && !/keep/i.test(b.getAttribute("label") ?? ""))!.click();
    await settle(el);
    expect(forced).toEqual([false]);
    expect(asked!.title).toBe("Replace guide.md?");
    await asked!.run(() => {});
    expect(forced).toEqual([false, true]);
  });

  it("a_blocked_sandbox_says_why_and_a_narrow_panel_shows_icons", async () => {
    stubIpc({ sandbox_artifacts: () => [] });
    const el = await mount("nsb-sandbox-artifacts", { ...props, blocked: "claude-a3f9c1 is paused" });
    const upload = () => el.shadowRoot!.querySelector<HTMLElement & { disabled: boolean }>("nsb-button.upload")!;
    expect(upload().disabled).toBe(true);
    expect(upload().title).toBe("claude-a3f9c1 is paused");
    expect(text(upload())).toBe("Upload");
    el.narrow = true;
    await settle(el);
    expect(upload().hasAttribute("icon-only")).toBe(true);
    expect(text(upload())).toBe("");
  });
});

describe("nsb-artifact-picker", () => {
  it("ticks_what_the_sandbox_starts_with_and_a_change_leaves_as_picks", async () => {
    stubIpc({ artifacts_list: () => [row(entry("a", "guide.md")), row(entry("b", "logo.svg", { to: "picked" }))] });
    const el = await mount("nsb-artifact-picker", { picks: noArtifacts() });
    const boxes = [...el.shadowRoot!.querySelectorAll<HTMLElement & { checked: boolean }>("nsb-checkbox")];
    expect(boxes.map((b) => b.checked)).toEqual([true, false]);
    const sent: ArtifactPicks[] = [];
    el.addEventListener("change", (e) => sent.push((e as CustomEvent<ArtifactPicks>).detail));
    boxes[0].checked = false;
    boxes[0].dispatchEvent(new CustomEvent("change", { bubbles: true, composed: true }));
    expect(sent).toEqual([{ picked: [], excluded: ["a"], files: [] }]);
  });

  it("a_file_that_cannot_be_used_is_a_problem_until_it_is_left_out", async () => {
    stubIpc({ artifacts_list: () => [], artifacts_check: (a) => (a.paths as string[]).map((path) => ({ path, name: "big.iso", size: 9e9, problem: "Larger than 100 MB" })) });
    const told: string[] = [];
    const el = document.createElement("nsb-artifact-picker");
    el.addEventListener("problem", (e) => told.push((e as CustomEvent<string>).detail));
    el.picks = { ...noArtifacts(), files: ["/x/big.iso"] };
    document.body.append(el);
    await settle(el);
    expect(told).toEqual(["Leave out big.iso under Artifacts: it can't be put into a sandbox."]);
    expect(text(el.shadowRoot!.querySelector("[role=alert]"))).toBe("Larger than 100 MB");
    icon(el, "Leave out big.iso")!.click();
    await settle(el);
    expect(told[1]).toBe("");
  });
});
