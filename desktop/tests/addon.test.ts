// The app's add-on: what the account menu says, and how it is followed.
import { afterEach, describe, expect, it } from "vitest";
import type { AddOnView } from "../src/ipc/bindings/AddOnView";
import { AddOn, addonMenu, chosenItem, initial, person } from "../src/addon";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";

await import("../src/components/nsb-addon-box");

const view = (part: Partial<AddOnView> = {}): AddOnView => ({ name: "Acme Lab", account: null, menu: [], foot: null, dialog: null, places: [], ...part });

afterEach(() => {
  document.body.replaceChildren();
  clearIpc();
});

describe("the account menu", () => {
  it("has_nothing_without_an_addon", () => {
    expect(addonMenu(null)).toEqual([]);
    expect(addonMenu(view())).toEqual([]);
    expect(person(view())).toBeNull();
    expect(person(view({ account: { name: " ", detail: null } }))).toBeNull();
  });

  it("keeps_the_addons_items_apart_from_the_apps", () => {
    const menu = addonMenu(
      view({
        menu: [
          { item: null, label: "Two computers", icon: null, off: null },
          { item: "settings", label: "Lab settings", icon: "constructor", off: null },
          { item: "later", label: "Later", icon: "plug", off: "Not now" }
        ]
      })
    );
    expect(menu).toMatchObject([
      { separator: true },
      { heading: "Two computers" },
      { value: "addon:settings", icon: undefined, disabled: false },
      { value: "addon:later", disabled: true, title: "Not now" }
    ]);
    expect(chosenItem("addon:settings")).toBe("settings");
    expect(chosenItem("settings")).toBeNull();
    expect(initial("žofie")).toBe("Ž");
  });
});

describe("following it", () => {
  it("reads_what_it_shows_and_tells_the_focus", async () => {
    const shown = view({ account: { name: "Dana", detail: null } });
    stubIpc({ addon_view: () => shown, addon_focus: () => null, addon_choose: () => null }, { events: true });
    let changes = 0;
    const addon = new AddOn(() => changes++);
    await addon.start(true);
    expect(addon.view).toEqual(shown);
    expect(changes).toBe(1);
    addon.choose("out");
    expect(ipcCalls).toEqual(["addon_focus", "addon_view", "addon_choose"]);
  });
});

describe("the box", () => {
  async function box(slim: boolean, item: string | null) {
    const el = document.createElement("nsb-addon-box");
    el.box = { label: "Hours left", value: "12.40", short: "12", tone: "error", note: "Almost used up", item };
    el.slim = slim;
    document.body.append(el);
    await el.updateComplete;
    return el;
  }

  it("shows_the_value_or_the_short_one_with_the_rest_in_its_tooltip", async () => {
    const wide = (await box(false, null)).shadowRoot!.querySelector(".box")!;
    expect(wide.tagName).toBe("DIV");
    expect(wide.classList).toContain("error");
    expect(wide.querySelector("strong")!.textContent).toBe("12.40");
    const slim = (await box(true, null)).shadowRoot!.querySelector(".box")!;
    expect(slim.querySelector("strong")!.textContent).toBe("12");
    expect(slim.getAttribute("title")).toBe("Hours left 12.40. Almost used up");
  });

  it("is_a_button_only_when_it_can_be_chosen", async () => {
    const el = await box(false, "hours");
    const chosen: string[] = [];
    el.addEventListener("choose", (e) => chosen.push((e as CustomEvent<string>).detail));
    el.shadowRoot!.querySelector("button")!.click();
    expect(chosen).toEqual(["hours"]);
  });
});
