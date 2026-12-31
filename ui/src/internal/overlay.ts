import { LitElement, css, html, nothing, type PropertyDeclarations, type PropertyValues, type TemplateResult } from "lit";
import { uid } from "./ids";
import { nextFrame } from "./motion";

/**
 * Modal overlays (dialog, sheet): a native `<dialog>` opened with
 * `showModal()` (top layer, the page behind is inert), holding the kit's own
 * scrim and the panel. On top of what the platform does, the helper traps
 * Tab inside the panel (shadow roots and slots included), closes on Esc and
 * scrim clicks unless `persistent`, returns focus to where it was, and runs
 * the enter / leave motion. Engines without `showModal` (happy-dom) get an
 * `open` dialog with the same behaviour.
 */

const TABBABLE = "a[href],button,input,select,textarea,[tabindex]";

const negative = (el: Element) => Number(el.getAttribute("tabindex") ?? "0") < 0;

/** Tab stops inside `root`, in composed order (into shadow roots and slots). */
export function tabbables(root: Element | ShadowRoot): HTMLElement[] {
  const out: HTMLElement[] = [];
  const visit = (el: Element): void => {
    if (el instanceof HTMLElement && (el.hidden || el.inert)) return;
    if (el instanceof HTMLSlotElement) {
      const assigned = el.assignedElements({ flatten: true });
      (assigned.length ? assigned : [...el.children]).forEach(visit);
      return;
    }
    const disabled = "disabled" in el && el.disabled === true;
    if (el instanceof HTMLElement && !disabled && !negative(el) && el.matches(TABBABLE)) out.push(el);
    // A host with a negative tabindex takes its shadow tree out of the order.
    if (el.shadowRoot) {
      if (!negative(el)) [...el.shadowRoot.children].forEach(visit);
    } else [...el.children].forEach(visit);
  };
  [...root.children].forEach(visit);
  return out;
}

/** The focused element, looking into shadow roots. */
export function deepActive(): HTMLElement | null {
  let a: Element | null = document.activeElement;
  while (a?.shadowRoot?.activeElement) a = a.shadowRoot.activeElement;
  return a instanceof HTMLElement ? a : null;
}

/** Move focus to the next / previous tab stop inside `root`, wrapping. */
export function trapTab(e: KeyboardEvent, root: HTMLElement): void {
  e.preventDefault();
  const stops = tabbables(root);
  if (!stops.length) return root.focus();
  const at = stops.indexOf(deepActive() ?? root);
  const n = stops.length;
  stops[at < 0 ? (e.shiftKey ? n - 1 : 0) : (at + (e.shiftKey ? -1 : 1) + n) % n].focus();
}

export interface CloseDetail {
  /** The `data-close` value of the element that closed it; "" for Esc / scrim. */
  value: string;
}

/**
 * Base of `nsb-dialog` and `nsb-sheet`. `open` shows it (or `show()`);
 * `close(value)` hides it and fires `close` with `{ value }`. Any light-DOM
 * element with `data-close="…"` closes it with that value. `[autofocus]`
 * picks the first focus, else the first tab stop. `data-state="open"`
 * draws it open in place (not modal) for the gallery.
 */
export abstract class OverlayElement extends LitElement {
  static properties: PropertyDeclarations = {
    open: { type: Boolean, reflect: true },
    persistent: { type: Boolean, reflect: true },
    heading: {},
    forced: { attribute: "data-state" },
    visible: { state: true },
    slotted: { state: true }
  };

  open = false;
  /** Esc and scrim clicks do not close it. */
  persistent = false;
  heading = "";
  /** `data-state`: "open" draws it open in place (gallery). */
  forced = "";
  /** The enter transition has run. */
  visible = false;
  /** Named slots that have content. */
  slotted: ReadonlySet<string> = new Set();

  protected readonly ids = uid("ov");
  /** Leave duration (ms), from the motion spec. */
  protected abstract readonly leaveMs: number;
  private returnTo: HTMLElement | null = null;
  private leaveTimer: ReturnType<typeof setTimeout> | undefined;
  private closeValue = "";

  static overlayStyles = css`
    :host {
      display: contents;
    }
    :host([data-state="open"]) {
      display: block;
      position: absolute;
      inset: 0;
      overflow: hidden;
    }
    dialog {
      position: fixed;
      inset: 0;
      z-index: 90;
      width: 100%;
      height: 100%;
      max-width: none;
      max-height: none;
      margin: 0;
      padding: 0;
      border: 0;
      background: transparent;
      color: var(--_text);
      font: var(--_fs-md)/1.45 var(--_sans);
      overflow: hidden;
    }
    :host([data-state="open"]) dialog {
      position: absolute;
      z-index: auto;
    }
    dialog[open] {
      display: grid;
    }
    dialog::backdrop {
      background: transparent;
    }
    .scrim {
      position: absolute;
      inset: 0;
      background: var(--_scrim);
      backdrop-filter: blur(2px);
      opacity: 0;
      transition: opacity var(--_fast) var(--_ease-acc);
    }
    .open .scrim {
      opacity: 1;
      transition-duration: var(--_base);
      transition-timing-function: var(--_ease);
    }
    .panel {
      position: relative;
      outline: none;
      background: var(--_bg-surface);
      border: 1px solid var(--_border);
      box-shadow: var(--_shadow-3);
    }
    h3 {
      margin: 0;
      font: 600 var(--_fs-lg)/1.3 var(--_sans);
    }
    [hidden] {
      display: none !important;
    }
  `;

  constructor() {
    super();
    // On the host: it sees keys from slotted (light DOM) content and from the
    // shadow tree alike.
    this.addEventListener("keydown", (e) => this.onKey(e));
    this.addEventListener("click", (e) => {
      // The nearest overlay around a [data-close] element owns it: a dialog
      // nested in a sheet closes alone.
      let value: string | null = null;
      for (const n of e.composedPath()) {
        if (n instanceof OverlayElement) {
          if (n === this && value !== null) this.close(value);
          return;
        }
        if (value === null && n instanceof Element && n.hasAttribute("data-close")) value = n.getAttribute("data-close") ?? "";
      }
    });
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.syncSlots();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    clearTimeout(this.leaveTimer);
    if (this.dialog?.open) this.dialog.close();
    // Removed while open: it comes back closed (and reports the close).
    this.close();
  }

  /** Open it. */
  show(): void {
    this.open = true;
  }

  /** Close it, reporting `value` in the `close` event. */
  close(value = ""): void {
    if (!this.open) return;
    this.closeValue = value;
    this.open = false;
  }

  protected get dialog(): HTMLDialogElement | null {
    return this.renderRoot.querySelector("dialog");
  }

  protected get panelEl(): HTMLElement | null {
    return this.renderRoot.querySelector(".panel");
  }

  protected firstUpdated(): void {
    this.renderRoot.addEventListener("slotchange", () => this.syncSlots());
  }

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    if (!changed.has("open") || this.forced === "open") return;
    if (this.open) this.enter();
    else if (changed.get("open") === true) this.leave();
  }

  private syncSlots(): void {
    this.slotted = new Set([...this.children].map((c) => c.slot).filter(Boolean));
  }

  private enter(): void {
    clearTimeout(this.leaveTimer);
    const d = this.dialog;
    if (!d) return;
    if (!d.open) {
      this.returnTo = deepActive();
      if (typeof d.showModal === "function") d.showModal();
      else d.setAttribute("open", "");
    }
    const panel = this.panelEl;
    if (panel) (this.querySelector<HTMLElement>("[autofocus]") ?? tabbables(panel)[0] ?? panel).focus();
    nextFrame(() => {
      if (this.open) this.visible = true;
    });
  }

  private leave(): void {
    this.visible = false;
    // The dialog stays up for the leave motion; focus goes back once it is
    // closed (the page behind is inert until then). Reopened meanwhile, it
    // keeps `returnTo` for the next close.
    // Focus goes back only to a page it was taken from: not from a removed
    // overlay, and not once something else has it.
    const done = () => {
      this.dialog?.close();
      const back = this.returnTo;
      this.returnTo = null;
      if (!this.isConnected) return;
      const now = deepActive();
      let at: Node | null = now;
      while (at && at !== this) at = at.parentNode ?? (at instanceof ShadowRoot ? at.host : null);
      const lost = !now || now === document.body || at === this;
      if (back?.isConnected && lost) back.focus();
      this.dispatchEvent(new CustomEvent("closed"));
    };
    // `closed`, like `close`, does not bubble: whoever's button is gone by now
    // moves the focus on.
    // Removed (closed by disconnectedCallback): no motion to wait for, and no
    // timer left behind that outlives it.
    if (this.isConnected) this.leaveTimer = setTimeout(done, this.leaveMs);
    else done();
    const value = this.closeValue;
    this.closeValue = "";
    // Like the native dialog's: it does not bubble, so a nested dialog's close
    // is never mistaken for its sheet's.
    this.dispatchEvent(new CustomEvent<CloseDetail>("close", { detail: { value } }));
  }

  private dismiss(): void {
    if (!this.persistent && this.forced !== "open") this.close();
  }

  private onKey(e: KeyboardEvent): void {
    if (this.forced === "open" || !this.open) return;
    if (e.key === "Escape") {
      // An open select or menu inside handles its own Esc first.
      if (e.defaultPrevented) return;
      e.preventDefault();
      this.dismiss();
    } else if (e.key === "Tab") {
      // A nested overlay already moved focus for this key.
      if (e.defaultPrevented) return;
      const panel = this.panelEl;
      if (panel) trapTab(e, panel);
    }
  }

  /** The surface inside the dialog. */
  protected abstract panel(): TemplateResult;
  /** dialog or alertdialog. */
  protected dialogRole(): string {
    return "dialog";
  }
  /** Id of the element that describes it, if any. */
  protected describedBy(): string | undefined {
    return undefined;
  }

  render() {
    const frozen = this.forced === "open";
    return html`<dialog
      class=${this.visible || frozen ? "open" : ""}
      ?open=${frozen}
      role=${this.dialogRole()}
      aria-modal=${frozen ? nothing : "true"}
      aria-labelledby="${this.ids}-h"
      aria-describedby=${this.describedBy() ?? nothing}
      @cancel=${(e: Event) => {
        e.preventDefault();
        this.dismiss();
      }}
    >
      <div class="scrim" part="scrim" @click=${this.dismiss}></div>
      ${this.panel()}
    </dialog>`;
  }
}
