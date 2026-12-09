import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import "../src/button";
import "../src/dialog";
import type { NsbDialog } from "../src/dialog";
import { deepActive, tabbables, type CloseDetail } from "../src/internal/overlay";
import "../src/sheet";
import type { NsbSheet } from "../src/sheet";
import { key, mount, part, record, settle } from "./helpers";

beforeEach(() => vi.useFakeTimers());
afterEach(() => vi.useRealTimers());

function opener(): HTMLButtonElement {
  const b = document.createElement("button");
  b.textContent = "Open";
  document.body.append(b);
  b.focus();
  return b;
}

async function confirmDialog(set: (d: NsbDialog) => void = () => undefined): Promise<NsbDialog> {
  return mount("nsb-dialog", (d) => {
    d.heading = "Remove sandbox?";
    d.tone = "danger";
    d.innerHTML = `api-refactor stops and its clone is deleted.
      <input slot="body" type="checkbox" id="also">
      <button slot="actions" data-close="cancel" id="cancel">Cancel</button>
      <nsb-button slot="actions" variant="danger" solid data-close="confirm" id="confirm">Remove sandbox</nsb-button>`;
    set(d);
  });
}
const dlg = (el: HTMLElement) => part<HTMLDialogElement>(el, "dialog");
async function open(el: NsbDialog | NsbSheet): Promise<void> {
  el.show();
  await settle(el);
  await vi.advanceTimersByTimeAsync(20);
  await settle(el);
}

describe("tabbables", () => {
  it("walks slots and open shadow roots in order, skipping disabled and tabindex=-1", async () => {
    const el = await confirmDialog();
    const panel = part(el, ".panel");
    const stops = tabbables(panel);
    expect(stops.map((s) => s.id || s.localName)).toEqual(["also", "cancel", "button"]);
    const confirm = el.querySelector("nsb-button");
    expect(stops[2].getRootNode()).toBe(confirm?.shadowRoot);
  });
});

describe("nsb-dialog", () => {
  it("is closed until shown; then a labelled, described, modal alertdialog", async () => {
    const el = await confirmDialog();
    expect(dlg(el).open).toBe(false);
    await open(el);
    const d = dlg(el);
    expect(d.open).toBe(true);
    expect(d.getAttribute("role")).toBe("alertdialog");
    expect(d.getAttribute("aria-modal")).toBe("true");
    const h = el.shadowRoot?.getElementById(d.getAttribute("aria-labelledby") ?? "");
    expect(h?.textContent).toBe("Remove sandbox?");
    expect(el.shadowRoot?.getElementById(d.getAttribute("aria-describedby") ?? "")?.localName).toBe("p");
    expect(d.classList.contains("open")).toBe(true);
    el.tone = "default";
    await settle(el);
    expect(d.getAttribute("role")).toBe("dialog");
  });

  it("focuses the first tab stop, or [autofocus]", async () => {
    const el = await confirmDialog();
    await open(el);
    expect(deepActive()?.id).toBe("also");
    const el2 = await confirmDialog((d) => d.querySelector("#cancel")?.setAttribute("autofocus", ""));
    await open(el2);
    expect(deepActive()?.id).toBe("cancel");
  });

  it("traps Tab and Shift+Tab, wrapping at both ends", async () => {
    const el = await confirmDialog();
    await open(el);
    const panel = part(el, ".panel");
    const stops = tabbables(panel);
    stops[stops.length - 1].focus();
    expect(key(stops[stops.length - 1], "Tab")).toBe(true);
    expect(deepActive()).toBe(stops[0]);
    key(stops[0], "Tab", { shiftKey: true });
    expect(deepActive()).toBe(stops[stops.length - 1]);
    key(stops[stops.length - 1], "Tab", { shiftKey: true });
    expect(deepActive()?.id).toBe("cancel");
  });

  it("Esc closes, fires close with an empty value and returns focus", async () => {
    const back = opener();
    const el = await confirmDialog();
    const closed = record<CloseDetail>(el, "close");
    await open(el);
    expect(deepActive()).not.toBe(back);
    expect(key(dlg(el), "Escape")).toBe(true);
    await settle(el);
    expect(el.open).toBe(false);
    expect(closed).toEqual([{ value: "" }]);
    expect(dlg(el).classList.contains("open")).toBe(false);
    await vi.advanceTimersByTimeAsync(200);
    expect(dlg(el).open).toBe(false);
    expect(document.activeElement).toBe(back);
  });

  it("a scrim click closes; data-close buttons close with their value", async () => {
    const el = await confirmDialog();
    const closed = record<CloseDetail>(el, "close");
    await open(el);
    part(el, ".scrim").click();
    await settle(el);
    expect(el.open).toBe(false);
    await vi.advanceTimersByTimeAsync(200);
    await open(el);
    el.querySelector<HTMLElement>("#confirm")?.click();
    await settle(el);
    expect(closed).toEqual([{ value: "" }, { value: "confirm" }]);
  });

  it("persistent ignores Esc and the scrim", async () => {
    const el = await confirmDialog((d) => (d.persistent = true));
    await open(el);
    key(dlg(el), "Escape");
    part(el, ".scrim").click();
    dlg(el).dispatchEvent(new Event("cancel", { cancelable: true }));
    await settle(el);
    expect(el.open).toBe(true);
    el.querySelector<HTMLElement>("#cancel")?.click();
    await settle(el);
    expect(el.open).toBe(false);
  });

  it("leaves an Esc that an inner control already handled", async () => {
    const el = await confirmDialog();
    await open(el);
    const ev = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true, cancelable: true });
    ev.preventDefault();
    dlg(el).dispatchEvent(ev);
    await settle(el);
    expect(el.open).toBe(true);
  });

  it("shows the icon tile only with an icon, and the body only with body content", async () => {
    const el = await mount("nsb-dialog", (d) => (d.heading = "Rename"));
    expect(part(el, ".glyph").hidden).toBe(true);
    expect(part(el, ".body").hidden).toBe(true);
    const el2 = await confirmDialog((d) => d.insertAdjacentHTML("beforeend", '<svg slot="icon"></svg>'));
    expect(part(el2, ".glyph").hidden).toBe(false);
    expect(part(el2, ".body").classList.contains("indent")).toBe(true);
  });

  it("data-state=open draws it open in place, not modal", async () => {
    const el = await confirmDialog((d) => (d.dataset.state = "open"));
    const d = dlg(el);
    expect(d.hasAttribute("open")).toBe(true);
    expect(d.hasAttribute("aria-modal")).toBe(false);
    expect(d.classList.contains("open")).toBe(true);
  });
});

describe("nsb-sheet", () => {
  async function sheet(): Promise<NsbSheet> {
    return mount("nsb-sheet", (s) => {
      s.heading = "Environment";
      s.sub = "Variables for this sandbox.";
      s.innerHTML = `<input id="env" aria-label="Env file">
        <button slot="footer" data-close="cancel">Cancel</button><button slot="footer" data-close="save" id="save">Save</button>`;
    });
  }

  it("is a labelled modal dialog with the close button first in the focus order", async () => {
    const back = opener();
    const el = await sheet();
    await open(el);
    const d = dlg(el);
    expect(d.getAttribute("role")).toBe("dialog");
    expect(el.shadowRoot?.getElementById(d.getAttribute("aria-labelledby") ?? "")?.textContent).toBe("Environment");
    expect(part(el, ".sub").textContent).toBe("Variables for this sandbox.");
    expect(deepActive()?.getAttribute("aria-label")).toBe("Close");
    expect(el.getAttribute("placement")).toBe("end");
    expect(document.activeElement).not.toBe(back);
  });

  it("traps focus and returns it on close", async () => {
    const back = opener();
    const el = await sheet();
    await open(el);
    const save = el.querySelector<HTMLElement>("#save");
    save?.focus();
    if (save) key(save, "Tab");
    expect(deepActive()?.getAttribute("aria-label")).toBe("Close");
    part(el, "nsb-icon-button").click();
    await settle(el);
    expect(el.open).toBe(false);
    await vi.advanceTimersByTimeAsync(300);
    expect(document.activeElement).toBe(back);
  });

  it("Esc closes; the footer hides without footer content", async () => {
    const el = await sheet();
    await open(el);
    key(dlg(el), "Escape");
    await settle(el);
    expect(el.open).toBe(false);
    const bare = await mount("nsb-sheet", (s) => (s.placement = "bottom"));
    expect(part(bare, "footer").hidden).toBe(true);
    expect(bare.getAttribute("placement")).toBe("bottom");
  });
});
