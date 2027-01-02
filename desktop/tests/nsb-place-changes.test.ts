// The changed files of a sandbox in one of the add-on's places, in its panel.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AddOnChangedFile } from "../src/ipc/bindings/AddOnChangedFile";
import type { AddOnRepository } from "../src/ipc/bindings/AddOnRepository";
import type { PlaceChange } from "../src/places";
import { filesCount, repositoryTotals, type NsbPlaceChanges } from "../src/components/nsb-place-changes";

const file = (path: string, status: AddOnChangedFile["status"], added: number | null, removed: number | null): AddOnChangedFile => ({ path, status, added, removed });
const repository = (path: string, files: AddOnChangedFile[], part: Partial<AddOnRepository> = {}): AddOnRepository => ({ path, branch: null, files, more: false, pull_request: null, ...part });

const shop = repository("shop", [file("src/cart.ts", "changed", 14, 3), file("src/new.ts", "added", 22, 0), file("logo.png", "deleted", null, null)], { branch: "fix-cart" });

async function mount(part: Partial<NsbPlaceChanges>): Promise<ShadowRoot> {
  const el = document.createElement("nsb-place-changes");
  Object.assign(el, part);
  document.body.append(el);
  await el.updateComplete;
  return el.shadowRoot!;
}
const text = (of: Element | null | undefined) => of?.textContent?.replace(/\s+/g, " ").trim();
const escape = () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));

afterEach(() => document.body.replaceChildren());

describe("nsb-place-changes", () => {
  it("lists_each_repository_with_its_branch_and_files", async () => {
    const root = await mount({ repositories: [shop, repository("docs", [])] });
    const [first, second] = root.querySelectorAll("section");
    expect(text(first.querySelector(".sum"))).toBe("shop⎇ fix-cart 3 files+36 −3");
    expect([...first.querySelectorAll("button.file")].map(text)).toEqual(["M src/cart.ts +14 −3", "A src/new.ts +22", "D logo.png"]);
    expect([...first.querySelectorAll(".st")].map((s) => s.getAttribute("aria-label"))).toEqual(["Changed", "Added", "Deleted"]);
    expect(text(second)).toBe("docs No changes.");
  });

  it("lists_one_repository_when_only_it_was_opened", async () => {
    const root = await mount({ repositories: [shop, repository("docs", [])], repository: "docs" });
    expect([...root.querySelectorAll("section")].map((s) => s.getAttribute("aria-label"))).toEqual(["docs"]);
  });

  it("says_what_there_is_not", async () => {
    expect(text((await mount({ repositories: [] })).querySelector(".body"))).toBe("There is no Git repository in it.");
    expect(text((await mount({ repositories: null })).querySelector(".body")), "not read yet").toBe("");
    const cut = repository("shop", [file("a", "added", 1, 0)], { more: true });
    expect(text((await mount({ repositories: [cut] })).querySelector(".body"))).toContain("There are more than are shown here.");
    expect([filesCount(cut), filesCount({ ...cut, more: false })]).toEqual(["1+ files", "1 file"]);
    expect(repositoryTotals(repository("x", []))).toEqual({ add: null, del: null });
  });

  it("opens_a_diff_and_closes_it_with_a_second_click_or_escape_before_it_goes_back", async () => {
    const root = await mount({ repositories: [shop] });
    const el = root.host as NsbPlaceChanges;
    const wanted = vi.fn<(change: PlaceChange | null) => void>();
    const back = vi.fn();
    el.addEventListener("nsb-change", (e) => wanted((e as CustomEvent<PlaceChange | null>).detail));
    el.addEventListener("nsb-back", back);
    const row = root.querySelector<HTMLButtonElement>("button.file")!;
    row.click();
    expect(wanted).toHaveBeenLastCalledWith({ repository: "shop", file: "src/cart.ts" });
    el.open = { repository: "shop", file: "src/cart.ts" };
    await el.updateComplete;
    expect(row.getAttribute("aria-pressed")).toBe("true");
    row.click();
    expect(wanted).toHaveBeenLastCalledWith(null);
    escape();
    expect(wanted).toHaveBeenCalledTimes(3);
    expect(back).not.toHaveBeenCalled();
    el.open = null;
    escape();
    expect(back).toHaveBeenCalledTimes(1);
    el.active = false;
    escape();
    expect(back, "something else is over it").toHaveBeenCalledTimes(1);
  });

  it("opens_nothing_while_the_sandbox_cannot_be_read", async () => {
    const root = await mount({ repositories: [shop], can: false });
    expect([...root.querySelectorAll<HTMLButtonElement>("button.file")].every((b) => b.disabled)).toBe(true);
  });
});
