import { LitElement, css, html, nothing, type PropertyValues } from "lit";
import { uid } from "./internal/ids";
import { LEAVE_MS, nextFrame } from "./internal/motion";
import { AnchoredPopover } from "./internal/popover";
import { tokens } from "./internal/styles";

/** Hover delay before a tooltip shows (keyboard focus shows it at once). */
export const TOOLTIP_DELAY_MS = 250;

const FOCUS_VISIBLE = typeof CSS !== "undefined" && typeof CSS.supports === "function" && CSS.supports("selector(:focus-visible)");

/** Keyboard focus: the focused element matches :focus-visible (where the engine knows it). */
function focusVisible(e: FocusEvent): boolean {
  const el = e.composedPath()[0];
  return !FOCUS_VISIBLE || !(el instanceof Element) || el.matches(":focus-visible");
}

const TOP_LAYER = typeof HTMLElement !== "undefined" && "showPopover" in HTMLElement.prototype;

/**
 * `<nsb-tooltip text="New sandbox" kbd="⌘N"><nsb-icon-button …></nsb-tooltip>`:
 * a label (and shortcut) for the slotted element. Shows after 250 ms of
 * hover and at once on keyboard focus (:focus-visible); hides on leave, blur, press, scroll
 * and Esc. Elevated dark in both themes, above the element (below when there
 * is no room), in the top layer. The element gets `aria-describedby`
 * pointing at a hidden copy of the text. Never holds interactive content:
 * use `nsb-menu` for that. `wrap` lets a sentence (a reason) wrap at 240 px.
 * `data-state="open"` pins it open in place.
 */
export class NsbTooltip extends LitElement {
  static properties = {
    text: {},
    kbd: {},
    wrap: { type: Boolean, reflect: true },
    forced: { attribute: "data-state" },
    shown: { state: true },
    rendered: { state: true },
    visible: { state: true },
    up: { state: true }
  };

  text = "";
  kbd = "";
  /** A sentence, not a label: wraps at 240 px instead of one line. */
  wrap = false;
  /** `data-state`: "open" pins it open in place (gallery). */
  forced = "";
  /** Showing (or about to). */
  shown = false;
  rendered = false;
  visible = false;
  /** Above the element (the default side). */
  up = true;

  private readonly desc = document.createElement("span");
  private timer: ReturnType<typeof setTimeout> | undefined;
  /** Pressed with a pointer: the focus that follows does not show it. */
  private pressed = false;
  private readonly anchored = new AnchoredPopover({
    host: this,
    anchor: () => this.anchor,
    surface: () => this.renderRoot.querySelector<HTMLElement>(".tip"),
    onDismiss: () => this.hide(),
    onPlace: (p) => (this.up = p.up),
    place: { prefer: "above", align: "center", matchWidth: false, gap: 6 }
  });
  private readonly onDocKey = (e: KeyboardEvent) => {
    if (e.key !== "Escape" || !this.shown) return;
    // Esc closes the tooltip first, not the dialog it sits in.
    e.preventDefault();
    this.hide();
  };
  private readonly onScroll = () => this.hide();

  static styles = [
    tokens,
    // .kbd: the tooltip is dark in both themes: draw the key from its own text colour.
    css`
      :host {
        position: relative;
        display: inline-flex;
        vertical-align: middle;
      }
      :host([hidden]) {
        display: none;
      }
      .tip {
        position: absolute;
        z-index: 40;
        left: 50%;
        bottom: calc(100% + 6px);
        translate: -50% 0;
        margin: 0;
        overflow: visible;
        display: inline-flex;
        align-items: center;
        gap: 8px;
        padding: 4px 9px;
        border: 0;
        border-radius: var(--_r-sm);
        background: var(--tooltip-bg, #2a2634);
        color: var(--tooltip-fg, #f0eded);
        box-shadow: var(--_shadow-2);
        font: 500 var(--_fs-xs)/1.4 var(--_sans);
        white-space: nowrap;
        pointer-events: none;
        opacity: 0;
        transform: translateY(calc(var(--_pop-y) / -2));
        transition:
          opacity var(--_fast) var(--_ease-acc),
          transform var(--_fast) var(--_ease-acc);
      }
      :host([wrap]) .tip {
        width: max-content;
        max-width: 240px;
        white-space: normal;
      }
      .tip:not(.up) {
        bottom: auto;
        top: calc(100% + 6px);
        transform: translateY(calc(var(--_pop-y) / 2));
      }
      .tip.layer {
        translate: none;
      }
      .tip.open {
        opacity: 1;
        transform: none;
        transition-duration: var(--_base);
        transition-timing-function: var(--_ease-dec);
      }
      .kbd {
        padding: 0 5px;
        border: 1px solid color-mix(in srgb, currentColor 25%, transparent);
        border-radius: var(--_r-xs);
        font: var(--_fs-xs)/16px var(--_mono);
        opacity: 0.7;
      }
    `
  ];

  constructor() {
    super();
    this.desc.id = uid("tip");
    this.desc.hidden = true;
    this.desc.slot = "desc";
    this.addEventListener("pointerenter", () => {
      clearTimeout(this.timer);
      this.timer = setTimeout(() => this.show(), TOOLTIP_DELAY_MS);
    });
    this.addEventListener("pointerleave", () => {
      this.pressed = false;
      this.hide();
    });
    this.addEventListener("pointerdown", () => {
      this.pressed = true;
      this.hide();
    });
    this.addEventListener("focusin", (e) => {
      if (!this.pressed && focusVisible(e)) this.show();
    });
    this.addEventListener("focusout", () => {
      this.pressed = false;
      this.hide();
    });
  }

  connectedCallback(): void {
    super.connectedCallback();
    if (!this.desc.isConnected) this.append(this.desc);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    this.hide();
  }

  /** The described element (the first slotted one). */
  get anchor(): HTMLElement | null {
    const slot = this.renderRoot.querySelector<HTMLSlotElement>("slot:not([name])");
    const el = slot?.assignedElements()[0];
    return el instanceof HTMLElement ? el : null;
  }

  /** Show now (no delay). */
  async show(): Promise<void> {
    clearTimeout(this.timer);
    if (this.shown || !this.text || this.forced === "open") return;
    this.shown = true;
    this.rendered = true;
    document.addEventListener("keydown", this.onDocKey, true);
    window.addEventListener("scroll", this.onScroll, { capture: true, passive: true });
    await this.updateComplete;
    if (!this.shown) return;
    this.anchored.show();
    nextFrame(() => {
      if (this.shown) this.visible = true;
    });
  }

  hide(): void {
    clearTimeout(this.timer);
    if (!this.shown) return;
    this.shown = false;
    this.visible = false;
    this.anchored.release();
    document.removeEventListener("keydown", this.onDocKey, true);
    window.removeEventListener("scroll", this.onScroll, { capture: true });
    setTimeout(() => {
      if (!this.shown) this.rendered = false;
    }, LEAVE_MS);
  }

  protected updated(changed: PropertyValues<this>): void {
    super.updated(changed);
    if (changed.has("text")) this.desc.textContent = this.text;
    this.link();
  }

  /** Point the slotted element's aria-describedby at the hidden text. */
  protected link(): void {
    const a = this.anchor;
    if (!a) return;
    const ids = (a.getAttribute("aria-describedby") ?? "").split(/\s+/).filter(Boolean);
    if (!ids.includes(this.desc.id)) a.setAttribute("aria-describedby", [...ids, this.desc.id].join(" "));
  }

  render() {
    const frozen = this.forced === "open";
    return html`<slot @slotchange=${this.link}></slot>${this.rendered || frozen
        ? html`<span
            class="tip ${this.visible || frozen ? "open" : ""} ${this.up ? "up" : ""} ${TOP_LAYER && !frozen ? "layer" : ""}"
            part="tooltip"
            role="tooltip"
            popover=${frozen ? nothing : "manual"}
            >${this.text}${this.kbd ? html`<span class="kbd">${this.kbd}</span>` : nothing}</span
          >`
        : nothing}`;
  }
}

customElements.define("nsb-tooltip", NsbTooltip);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-tooltip": NsbTooltip;
  }
}
