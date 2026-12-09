import { afterEach } from "vitest";

type Lit = HTMLElement & { updateComplete: Promise<boolean> };

afterEach(() => {
  document.body.replaceChildren();
});

/** Create `tag`, let `set` configure it, attach it and wait for the render. */
export async function mount<K extends keyof HTMLElementTagNameMap>(
  tag: K,
  set: (el: HTMLElementTagNameMap[K]) => void = () => undefined,
  parent: HTMLElement = document.body
): Promise<HTMLElementTagNameMap[K]> {
  const el = document.createElement(tag);
  set(el);
  parent.append(el);
  await (el as unknown as Lit).updateComplete;
  return el;
}

/** Wait for a Lit element's pending render. */
export async function settle(el: HTMLElement): Promise<void> {
  await (el as unknown as Lit).updateComplete;
}

/** The first match in `el`'s shadow root (throws when missing). */
export function part<T extends Element = HTMLElement>(el: Element, sel: string): T {
  const found = el.shadowRoot?.querySelector<T>(sel);
  if (!found) throw new Error(`${el.tagName.toLowerCase()}: no ${sel} in shadow root`);
  return found;
}

/** Every match in `el`'s shadow root. */
export function parts<T extends Element = HTMLElement>(el: Element, sel: string): T[] {
  return [...(el.shadowRoot?.querySelectorAll<T>(sel) ?? [])];
}

/** Dispatch a keydown on `target`; returns whether default was prevented. */
export function key(target: Element, k: string, init: KeyboardEventInit = {}): boolean {
  const ev = new KeyboardEvent("keydown", { key: k, bubbles: true, composed: true, cancelable: true, ...init });
  target.dispatchEvent(ev);
  return ev.defaultPrevented;
}

/** Collect the `detail`s of `type` events fired by `el`. */
export function record<T>(el: EventTarget, type: string): T[] {
  const seen: T[] = [];
  el.addEventListener(type, (e) => {
    if (e instanceof CustomEvent) seen.push(e.detail as T);
  });
  return seen;
}
