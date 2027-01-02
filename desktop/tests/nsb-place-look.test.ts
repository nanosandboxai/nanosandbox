// The files, logs and diffs of a sandbox in one of the add-on's places stay current by themselves.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { AddOnLook } from "../src/ipc/bindings/AddOnLook";
import type { AddOnSeen } from "../src/ipc/bindings/AddOnSeen";
import type { PlaceRow } from "../src/places";

const ipc = vi.hoisted(() => ({ looks: [] as string[], answer: null as unknown as (look: AddOnLook) => AddOnSeen }));
vi.mock("../src/ipc/client", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../src/ipc/client")>()),
  addonLook: async (_place: string, _box: string, look: AddOnLook) => {
    ipc.looks.push(look.do);
    return ipc.answer(look);
  }
}));
const { FILES_MS, LOGS_MS, NsbPlaceLook } = await import("../src/components/nsb-place-look");

const ROW = { key: "lab/a1", place: { id: "lab" }, box: { id: "a1" } } as PlaceRow;
async function mount(part: Partial<InstanceType<typeof NsbPlaceLook>>) {
  const el = new NsbPlaceLook();
  Object.assign(el, { row: ROW, active: true, ...part });
  document.body.append(el);
  await el.updateComplete;
  return el;
}
const settle = async (el: InstanceType<typeof NsbPlaceLook>, ms = 0) => {
  await vi.advanceTimersByTimeAsync(ms);
  await el.updateComplete;
};
const shown = (el: Element) => el.shadowRoot!.querySelector(".scroll")?.textContent?.trim();

beforeEach(() => {
  vi.useFakeTimers();
  ipc.looks = [];
});
afterEach(() => {
  document.body.replaceChildren();
  vi.useRealTimers();
});

describe("nsb-place-look", () => {
  it("logs_follow_by_themselves_with_nothing_above_them", async () => {
    let n = 0;
    ipc.answer = () => ({ is: "logs", text: `line ${++n}` }) as AddOnSeen;
    const el = await mount({ view: "logs" });
    await settle(el);
    expect(shown(el)).toBe("line 1");
    await settle(el, LOGS_MS);
    expect(shown(el)).toBe("line 2");
    expect(el.shadowRoot!.querySelector(".bar, button, nsb-progress")).toBeNull();
    // Off screen it asks for nothing; shown again it is read at once.
    el.active = false;
    await settle(el, 5 * LOGS_MS);
    expect(ipc.looks).toHaveLength(2);
    el.active = true;
    await settle(el);
    await settle(el);
    expect(shown(el)).toBe("line 3");
  });

  it("a_folder_and_an_opened_file_follow_too", async () => {
    ipc.answer = (look) => (look.do === "file" ? { is: "file", text: "# Shop", too_long: false } : { is: "folder", entries: [], more: false }) as AddOnSeen;
    const el = await mount({ view: "files" });
    await settle(el, FILES_MS);
    el.open("README.md", { do: "file", path: "README.md" });
    await settle(el, FILES_MS);
    expect(ipc.looks).toEqual(["folder", "folder", "file", "file"]);
    expect(shown(el)).toBe("# Shop");
  });

  it("a_diff_follows_while_it_shows", async () => {
    ipc.answer = () => ({ is: "diff", text: "+a", binary: false, more: false }) as AddOnSeen;
    const el = await mount({ view: "diff", change: { repository: "shop", file: "a" } });
    await settle(el, FILES_MS);
    expect(ipc.looks).toEqual(["diff", "diff"]);
  });

  it("says_why_a_read_failed_and_offers_to_try_again", async () => {
    ipc.answer = () => {
      throw { code: "Internal", message: "No answer." };
    };
    const el = await mount({ view: "logs" });
    await settle(el);
    const note = () => el.shadowRoot!.querySelector(".notice");
    expect(note()?.textContent).toContain("No answer.");
    ipc.answer = () => ({ is: "logs", text: "back" }) as AddOnSeen;
    note()!.querySelector("button")!.click();
    await settle(el);
    await settle(el);
    expect([note(), shown(el)]).toEqual([null, "back"]);
  });
});
