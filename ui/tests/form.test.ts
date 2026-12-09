import { afterAll, describe, expect, it } from "vitest";
import "../src/checkbox";
import "../src/segmented";
import "../src/select";
import "../src/slider";
import "../src/switch";
import "../src/text-field";
import { key, mount, part, settle } from "./helpers";

/**
 * happy-dom has no ElementInternals (`attachInternals`), so form
 * association is tested in two layers:
 *  - the kit's wiring, against a recording ElementInternals stand-in
 *    installed for this file (values, validity flags, anchors), with the
 *    lifecycle callbacks called the way the browser calls them;
 *  - the real browser integration (FormData, form.reset(), <fieldset
 *    disabled>, form.checkValidity()), which runs only where the engine has
 *    a native attachInternals and is skipped (by name) in happy-dom.
 */
const nativeInternals = typeof HTMLElement.prototype.attachInternals === "function";

class RecordingInternals {
  value: string | File | FormData | null = null;
  flags: ValidityStateFlags = {};
  message = "";
  anchor: HTMLElement | undefined;
  readonly form = null;
  setFormValue(value: string | File | FormData | null): void {
    this.value = value;
  }
  setValidity(flags: ValidityStateFlags = {}, message = "", anchor?: HTMLElement): void {
    this.flags = flags;
    this.message = message;
    this.anchor = anchor;
  }
  checkValidity(): boolean {
    return !Object.values(this.flags).some(Boolean);
  }
  reportValidity(): boolean {
    return this.checkValidity();
  }
}
const recorders = new WeakMap<HTMLElement, RecordingInternals>();
if (!nativeInternals) {
  Object.defineProperty(HTMLElement.prototype, "attachInternals", {
    configurable: true,
    value(this: HTMLElement) {
      const rec = new RecordingInternals();
      recorders.set(this, rec);
      // The stand-in covers the ElementInternals surface the kit uses.
      return rec as unknown as ElementInternals;
    }
  });
}
afterAll(() => {
  if (!nativeInternals) Reflect.deleteProperty(HTMLElement.prototype, "attachInternals");
});
const rec = (el: HTMLElement): RecordingInternals => {
  const r = recorders.get(el);
  if (!r) throw new Error("no recording internals");
  return r;
};

const OPTIONS = [
  { value: "a", label: "Alpha" },
  { value: "b", label: "Beta" }
];

describe.skipIf(nativeInternals)("form association (kit wiring, recording ElementInternals)", () => {
  it("submits the current value", async () => {
    const tf = await mount("nsb-text-field", (e) => (e.value = "api"));
    expect(rec(tf).value).toBe("api");
    const sw = await mount("nsb-switch");
    expect(rec(sw).value).toBeNull();
    sw.click();
    await settle(sw);
    expect(rec(sw).value).toBe("on");
    const sl = await mount("nsb-slider", (e) => (e.value = 4));
    expect(rec(sl).value).toBe("4");
  });

  it("formResetCallback restores the first value on screen and in the form value", async () => {
    const tf = await mount("nsb-text-field", (e) => e.setAttribute("value", "first"));
    tf.value = "edited";
    await settle(tf);
    tf.formResetCallback();
    await settle(tf);
    expect(tf.value).toBe("first");
    expect(part<HTMLInputElement>(tf, "input").value).toBe("first");
    expect(rec(tf).value).toBe("first");

    const sel = await mount("nsb-select", (e) => {
      e.options = OPTIONS;
      e.value = "a";
    });
    sel.value = "b";
    await settle(sel);
    sel.formResetCallback();
    await settle(sel);
    expect(sel.value).toBe("a");
    expect(rec(sel).value).toBe("a");

    const cb = await mount("nsb-checkbox", (e) => (e.indeterminate = true));
    cb.click();
    await settle(cb);
    cb.formResetCallback();
    await settle(cb);
    expect(cb.indeterminate).toBe(true);
    expect(cb.checked).toBe(false);
    expect(rec(cb).value).toBeNull();

    const sw = await mount("nsb-switch", (e) => (e.checked = true));
    sw.click();
    sw.formResetCallback();
    await settle(sw);
    expect(sw.checked).toBe(true);
    expect(rec(sw).value).toBe("on");

    const seg = await mount("nsb-segmented", (e) => {
      e.options = OPTIONS;
      e.value = "b";
    });
    seg.value = "a";
    seg.formResetCallback();
    await settle(seg);
    expect(seg.value).toBe("b");

    const sl = await mount("nsb-slider", (e) => e.setAttribute("value", "30"));
    sl.value = 70;
    sl.formResetCallback();
    await settle(sl);
    expect(sl.value).toBe(30);
    expect(rec(sl).value).toBe("30");
  });

  it("formDisabledCallback (a disabled fieldset) blocks interaction and sets aria-disabled", async () => {
    const sw = await mount("nsb-switch");
    sw.formDisabledCallback(true);
    await settle(sw);
    let clicks = 0;
    sw.addEventListener("click", () => clicks++);
    sw.click();
    key(part(sw, '[role="switch"]'), " ");
    expect(sw.checked).toBe(false);
    expect(clicks).toBe(0);
    expect(part(sw, '[role="switch"]').getAttribute("aria-disabled")).toBe("true");
    expect(part(sw, '[role="switch"]').getAttribute("tabindex")).toBe("-1");
    // Own attribute untouched: re-enabling the fieldset restores the control.
    expect(sw.disabled).toBe(false);
    sw.formDisabledCallback(false);
    sw.click();
    expect(sw.checked).toBe(true);

    const cb = await mount("nsb-checkbox");
    cb.formDisabledCallback(true);
    await settle(cb);
    cb.click();
    expect(cb.checked).toBe(false);
    expect(part(cb, '[role="checkbox"]').getAttribute("aria-disabled")).toBe("true");

    const sel = await mount("nsb-select", (e) => (e.options = OPTIONS));
    sel.formDisabledCallback(true);
    await settle(sel);
    const trigger = part(sel, '[role="combobox"]');
    trigger.click();
    key(trigger, "ArrowDown");
    await settle(sel);
    expect(sel.expanded).toBe(false);
    expect(trigger.getAttribute("aria-disabled")).toBe("true");

    const tf = await mount("nsb-text-field", (e) => {
      e.type = "number";
      e.value = "2";
    });
    tf.formDisabledCallback(true);
    await settle(tf);
    expect(part<HTMLInputElement>(tf, "input").disabled).toBe(true);
    tf.stepBy(1);
    expect(tf.value).toBe("2");

    const seg = await mount("nsb-segmented", (e) => {
      e.options = OPTIONS;
      e.value = "a";
    });
    seg.formDisabledCallback(true);
    await settle(seg);
    part(seg, '[role="radio"]:last-of-type').click();
    expect(seg.value).toBe("a");
    expect(part(seg, '[role="radiogroup"]').getAttribute("aria-disabled")).toBe("true");

    const sl = await mount("nsb-slider", (e) => (e.value = 5));
    sl.formDisabledCallback(true);
    await settle(sl);
    key(part(sl, "input"), "ArrowRight");
    expect(sl.value).toBe(5);
  });

  it("an open select closes when its fieldset is disabled", async () => {
    const sel = await mount("nsb-select", (e) => (e.options = OPTIONS));
    await sel.show();
    sel.formDisabledCallback(true);
    expect(sel.expanded).toBe(false);
  });

  it("required: an empty text field / select and an unchecked checkbox are invalid (valueMissing)", async () => {
    const tf = await mount("nsb-text-field", (e) => (e.required = true));
    expect(tf.checkValidity()).toBe(false);
    expect(tf.reportValidity()).toBe(false);
    expect(rec(tf).flags).toEqual({ valueMissing: true });
    expect(rec(tf).anchor).toBe(part(tf, "input"));
    expect(tf.validationMessage).toBe("Fill in this field.");
    expect(part(tf, "input").getAttribute("aria-required")).toBe("true");
    const input = part<HTMLInputElement>(tf, "input");
    input.value = "x";
    input.dispatchEvent(new Event("input", { bubbles: true, composed: true }));
    await settle(tf);
    expect(tf.checkValidity()).toBe(true);
    expect(tf.validationMessage).toBe("");
    tf.error = "Taken.";
    await settle(tf);
    expect(rec(tf).flags).toEqual({ customError: true });
    expect(tf.checkValidity()).toBe(false);

    const sel = await mount("nsb-select", (e) => {
      e.options = OPTIONS;
      e.required = true;
    });
    expect(sel.checkValidity()).toBe(false);
    expect(rec(sel).anchor).toBe(part(sel, '[role="combobox"]'));
    sel.value = "a";
    await settle(sel);
    expect(sel.checkValidity()).toBe(true);

    const cb = await mount("nsb-checkbox", (e) => (e.required = true));
    expect(cb.checkValidity()).toBe(false);
    cb.click();
    await settle(cb);
    expect(cb.checkValidity()).toBe(true);
  });
});

describe.skipIf(!nativeInternals)("form association (native ElementInternals — skipped in happy-dom, which has no attachInternals)", () => {
  it("form.reset() restores values and FormData", async () => {
    const form = document.createElement("form");
    document.body.append(form);
    const tf = await mount("nsb-text-field", (e) => {
      e.name = "n";
      e.setAttribute("value", "first");
    }, form);
    tf.value = "edited";
    await settle(tf);
    expect(new FormData(form).get("n")).toBe("edited");
    form.reset();
    await settle(tf);
    expect(tf.value).toBe("first");
    expect(new FormData(form).get("n")).toBe("first");
  });

  it("<fieldset disabled> blocks interaction", async () => {
    const fs = document.createElement("fieldset");
    document.body.append(fs);
    const sw = await mount("nsb-switch", () => undefined, fs);
    fs.disabled = true;
    await settle(sw);
    sw.click();
    expect(sw.checked).toBe(false);
  });

  it("a required, empty field makes form.checkValidity() false", async () => {
    const form = document.createElement("form");
    document.body.append(form);
    await mount("nsb-text-field", (e) => (e.required = true), form);
    expect(form.checkValidity()).toBe(false);
  });
});
