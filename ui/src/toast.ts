import { LitElement, css, html, nothing } from "lit";
import type { ButtonVariant } from "./button";
import "./button";
import "./icon-button";
import { icons } from "./internal/icons";
import { LEAVE_MS, nextFrame } from "./internal/motion";
import { tokens } from "./internal/styles";

export type ToastTone = "success" | "warning" | "error" | "info";

/** How long a toast without actions stays up. */
export const TOAST_MS = 5000;

/**
 * `<nsb-toast tone="success" heading="Snapshot saved">body</nsb-toast>`:
 * success / warning / error / info (the left bar and glyph; warning is
 * the amber bar with the triangle). Body text in the default
 * slot (or `message`), buttons in the `action` slot. It dismisses itself
 * after `duration` ms (default 5 s, or never when it has actions; 0 =
 * never), pausing while hovered or focused. role=status, role=alert for
 * errors. Fade + 8 px up on enter, fade on leave; `close` fires on dismiss.
 * Usually created through `toast()`, which stacks it in an `nsb-toaster`.
 */
export class NsbToast extends LitElement {
  static properties = {
    tone: { reflect: true },
    heading: {},
    message: {},
    duration: { type: Number },
    visible: { state: true },
    hasAction: { state: true }
  };

  tone: ToastTone = "info";
  heading = "";
  message = "";
  /** ms before it dismisses itself; unset: 5 s, or never with actions. */
  duration: number | undefined = undefined;
  visible = false;
  hasAction = false;

  private timer: ReturnType<typeof setTimeout> | undefined;
  /** Time left on the auto-dismiss timer, and when it (re)started. */
  private left = 0;
  private since = 0;
  private hovered = false;
  private focused = false;
  private leaving = false;

  static styles = [
    tokens,
    // .text: the text column may shrink: long image names and paths wrap
    // instead of running past the edge.
    css`
      :host {
        --_bar: var(--_info);
        display: block;
        width: 320px;
        max-width: 100%;
      }
      :host([hidden]) {
        display: none;
      }
      :host([tone="success"]) {
        --_bar: var(--_ok);
      }
      :host([tone="warning"]) {
        --_bar: var(--_warn);
      }
      :host([tone="error"]) {
        --_bar: var(--_err);
      }
      .toast {
        display: grid;
        grid-template-columns: 16px 1fr auto;
        gap: 2px 10px;
        align-items: start;
        padding: 10px 10px 10px 12px;
        background: var(--_bg-elevated);
        border: 1px solid var(--_border);
        border-left: 3px solid var(--_bar);
        border-radius: var(--_r-md);
        box-shadow: var(--_shadow-2);
        color: var(--_text);
        font: 12px/1.45 var(--_sans);
        opacity: 0;
        transform: translateY(var(--_toast-y));
        transition:
          opacity var(--_fast) var(--_ease-acc),
          transform var(--_fast) var(--_ease-acc);
      }
      .toast.open {
        opacity: 1;
        transform: none;
        transition-duration: var(--_base);
        transition-timing-function: var(--_ease-dec);
      }
      .glyph {
        width: 16px;
        height: 16px;
        margin-top: 1px;
        color: var(--_bar);
      }
      .text {
        min-width: 0;
        overflow-wrap: anywhere;
      }
      b {
        display: -webkit-box;
        -webkit-box-orient: vertical;
        -webkit-line-clamp: 2;
        overflow: hidden;
        font-weight: 600;
        font-size: 12.5px;
      }
      .body {
        display: -webkit-box;
        -webkit-box-orient: vertical;
        -webkit-line-clamp: 4;
        overflow: hidden;
        margin-top: 2px;
        color: var(--_text-muted);
      }
      .acts {
        display: flex;
        gap: 6px;
        margin-top: 8px;
      }
      .acts[hidden] {
        display: none;
      }
      nsb-icon-button {
        margin: -4px -4px 0 0;
      }
    `
  ];

  constructor() {
    super();
    this.addEventListener("pointerenter", () => this.hold("hovered", true));
    this.addEventListener("pointerleave", () => this.hold("hovered", false));
    this.addEventListener("focusin", () => this.hold("focused", true));
    this.addEventListener("focusout", () => this.hold("focused", false));
  }

  connectedCallback(): void {
    super.connectedCallback();
    this.hasAction = this.querySelector(':scope > [slot="action"]') !== null;
    this.left = this.duration ?? (this.hasAction ? 0 : TOAST_MS);
    this.leaving = false;
    nextFrame(() => (this.visible = true));
    this.run();
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    clearTimeout(this.timer);
  }

  /** Leave (fade out), then fire `close` and leave the DOM. */
  dismiss(): void {
    if (this.leaving) return;
    this.leaving = true;
    clearTimeout(this.timer);
    this.visible = false;
    setTimeout(() => {
      this.dispatchEvent(new CustomEvent("close", { bubbles: true, composed: true }));
      // Toasts in a toaster go away; a toast placed on a page just hides.
      if (this.parentElement?.localName === "nsb-toaster") this.remove();
      else this.hidden = true;
    }, LEAVE_MS);
  }

  /** Pause the timer while hovered or focused; resume with the time left. */
  private hold(why: "hovered" | "focused", on: boolean): void {
    const paused = this.hovered || this.focused;
    this[why] = on;
    if (paused === (this.hovered || this.focused) || this.left <= 0) return;
    if (on) {
      clearTimeout(this.timer);
      this.left -= Date.now() - this.since;
    } else this.run();
  }

  private run(): void {
    if (this.left <= 0 || this.hovered || this.focused) return;
    this.since = Date.now();
    this.timer = setTimeout(() => this.dismiss(), this.left);
  }

  private onSlot(e: Event): void {
    if (e.target instanceof HTMLSlotElement) this.hasAction = e.target.assignedElements().length > 0;
  }

  render() {
    const glyph = ({ success: icons.ok, warning: icons.alert, error: icons.err, info: icons.info }[this.tone] ?? icons.info)("glyph");
    return html`<div class="toast ${this.visible ? "open" : ""}" part="toast" role=${this.tone === "error" ? "alert" : "status"}>
      ${glyph}
      <div class="text">
        <b title=${this.heading}>${this.heading}</b>
        <div class="body"><slot>${this.message || nothing}</slot></div>
        <div class="acts" ?hidden=${!this.hasAction}><slot name="action" @slotchange=${this.onSlot}></slot></div>
      </div>
      <nsb-icon-button size="sm" label="Dismiss" @click=${this.dismiss}>${icons.x()}</nsb-icon-button>
    </div>`;
  }
}

/**
 * `<nsb-toaster>`: the bottom-right stack toasts go into (newest at the
 * bottom), a labelled region. It is not itself a live region: each toast is
 * one (role=status polite, role=alert assertive), so nothing is announced
 * twice. `toast()` creates one on first use. Each new toast lifts it into
 * the top layer so it is drawn above an open dialog; while a modal dialog
 * or sheet is open the page behind it, toasts included, is inert, so their
 * buttons work again once it closes.
 */
export class NsbToaster extends LitElement {
  static styles = css`
    :host {
      position: fixed;
      inset: auto 20px 20px auto;
      z-index: 80;
      display: flex;
      flex-direction: column;
      align-items: flex-end;
      gap: 8px;
      width: auto;
      height: auto;
      margin: 0;
      padding: 0;
      border: 0;
      background: transparent;
      overflow: visible;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    this.setAttribute("role", "region");
    this.setAttribute("aria-label", this.getAttribute("aria-label") ?? "Notifications");
  }

  /** Append `t` and draw the stack above everything else. */
  add(t: NsbToast): void {
    this.append(t);
    if (typeof this.showPopover !== "function") return;
    this.setAttribute("popover", "manual");
    if (this.matches(":popover-open")) this.hidePopover();
    this.showPopover();
  }

  render() {
    return html`<slot></slot>`;
  }
}

export interface ToastAction {
  label: string;
  onClick?: () => void;
  /** Default: the first is outline, the rest ghost. */
  variant?: ButtonVariant;
}

export interface ToastOptions {
  tone?: ToastTone;
  heading: string;
  message?: string;
  /** Buttons; any click also dismisses the toast. */
  actions?: ToastAction[];
  /** ms; default 5 s, or never with actions; 0 = never. */
  duration?: number;
}

/** Show a toast in the page's `nsb-toaster` (created on first use). */
export function toast(o: ToastOptions): NsbToast {
  let host = document.querySelector("nsb-toaster");
  if (!host) {
    host = document.createElement("nsb-toaster");
    document.body.append(host);
  }
  const t = document.createElement("nsb-toast");
  t.tone = o.tone ?? "info";
  t.heading = o.heading;
  t.message = o.message ?? "";
  t.duration = o.duration;
  (o.actions ?? []).forEach((a, i) => {
    const b = document.createElement("nsb-button");
    b.slot = "action";
    b.size = "sm";
    b.variant = a.variant ?? (i === 0 ? "outline" : "ghost");
    b.textContent = a.label;
    b.addEventListener("click", () => {
      a.onClick?.();
      t.dismiss();
    });
    t.append(b);
  });
  host.add(t);
  return t;
}

customElements.define("nsb-toast", NsbToast);
customElements.define("nsb-toaster", NsbToaster);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-toast": NsbToast;
    "nsb-toaster": NsbToaster;
  }
}
