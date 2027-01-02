import { NsbTooltip, TOOLTIP_DELAY_MS } from "@nanosandbox/ui/tooltip";

/** After a tooltip closed, the next one shows at once for this long. */
const WARM_MS = 250;
/** A longer text wraps. */
const ONE_LINE = 48;

/** The element of `path` that has a tooltip: a `title`, or an icon-only button, whose label is not on screen. */
function titled(path: EventTarget[]): HTMLElement | null {
  // (A span.why around a button that is off says why.)
  const why = path.find((el) => el instanceof HTMLElement && el.classList.contains("why") && el.getAttribute("title"));
  for (const el of why ? [why] : path) {
    if (el instanceof HTMLElement && (el.getAttribute("title") || iconLabel(el))) return el;
  }
  return null;
}

/** The focused element with the shadow roots around it, innermost first. */
function focusPath(): EventTarget[] {
  const path: EventTarget[] = [];
  for (let el = document.activeElement; el; el = el.shadowRoot?.activeElement ?? null) {
    const own: EventTarget[] = [];
    for (let at: Element | null = el; at; at = at.parentElement) own.push(at);
    path.unshift(...own);
  }
  return path;
}

/** What an icon-only `nsb-button` says; an `nsb-icon-button` too, which the pointer meets itself when it is off. */
function iconLabel(el: HTMLElement): string {
  const { label = "", tip = "" } = el as HTMLElement & { label?: string; tip?: string };
  return el.localName === "nsb-icon-button" || (el.localName === "nsb-button" && el.hasAttribute("icon-only")) ? tip || label : "";
}

/**
 * The app's one tooltip, in the kit's look, for whatever has a `title`: on hover
 * after the kit's delay (at once right after another one), and on keyboard focus.
 * The `title` is taken off while the pointer or the focus is on the element, so
 * that the system doesn't show a second one, and is put back afterwards; a new
 * `title` in the meantime ("Copy" → "Copied") replaces the text. One instance in the shell.
 */
export class NsbTitleTooltips extends NsbTooltip {
  private target: HTMLElement | null = null;
  private wait: ReturnType<typeof setTimeout> | undefined;
  private closedAt = -Infinity;
  /** The title that was taken off; null when there was none. */
  private taken: string | null = null;
  private readonly retitled = new MutationObserver(() => this.take());

  // (pointerover and focusin don't leave a shadow root when both elements are in it.)
  private readonly onMove = (e: Event) => {
    const el = titled(e.composedPath());
    // (The title of the current target is off: it is found by itself.)
    if (this.target && (el === this.target || (e.composedPath().includes(this.target) && !(el && this.target.contains(el))))) return;
    this.leave();
    if (el) this.enter(el, performance.now() - this.closedAt < WARM_MS ? 0 : TOOLTIP_DELAY_MS);
  };
  private readonly onOut = (e: PointerEvent) => {
    if (e.relatedTarget === null) this.leave();
  };
  /** A press hides it until the pointer comes back. */
  private readonly onPress = () => {
    clearTimeout(this.wait);
    this.hide();
  };
  /** The focus after a key: Tab and the arrows show the tooltip of what they reach. */
  private readonly onKey = (e: KeyboardEvent) => {
    // (Let go after Shift+Tab, it must not hide what that has just shown.)
    if (e.key === "Shift") return;
    if (e.key !== "Tab" && !e.key.startsWith("Arrow")) {
      this.onPress();
      return;
    }
    const path = focusPath();
    if (this.target && path.includes(this.target)) return;
    this.leave();
    const el = titled(path);
    if (el && path[0] instanceof Element && (path[0] === el || el.shadowRoot?.contains(path[0]))) this.enter(el, 0);
  };

  connectedCallback(): void {
    super.connectedCallback();
    // It has no place in the page: only its surface, in the top layer, shows.
    Object.assign(this.style, { position: "fixed", width: "0", height: "0" });
    document.addEventListener("pointermove", this.onMove);
    document.addEventListener("pointerout", this.onOut);
    document.addEventListener("pointerdown", this.onPress, true);
    document.addEventListener("keyup", this.onKey);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.leave();
    document.removeEventListener("pointermove", this.onMove);
    document.removeEventListener("pointerout", this.onOut);
    document.removeEventListener("pointerdown", this.onPress, true);
    document.removeEventListener("keyup", this.onKey);
  }

  get anchor(): HTMLElement | null {
    return this.target;
  }

  /** The element says its own name; nothing to describe. */
  protected link(): void {}

  private enter(el: HTMLElement, delay: number): void {
    this.target = el;
    this.text = iconLabel(el);
    this.take();
    this.retitled.observe(el, { attributes: true, attributeFilter: ["title"] });
    this.wait = setTimeout(() => {
      if (el.isConnected) void this.show();
    }, delay);
  }

  /** Move the target's title into the tooltip. */
  private take(): void {
    const title = this.target?.getAttribute("title");
    if (!title) return;
    this.taken = title;
    this.text = title;
    this.wrap = title.length > ONE_LINE;
    this.target?.setAttribute("title", "");
  }

  private leave(): void {
    if (!this.target) return;
    clearTimeout(this.wait);
    this.retitled.disconnect();
    // (Taken off by the element itself meanwhile: it stays off.)
    if (this.taken !== null && this.target.getAttribute("title") === "") this.target.setAttribute("title", this.taken);
    if (this.shown) this.closedAt = performance.now();
    this.hide();
    this.target = null;
    this.taken = null;
    this.wrap = false;
  }
}

customElements.define("nsb-title-tooltips", NsbTitleTooltips);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-title-tooltips": NsbTitleTooltips;
  }
}
