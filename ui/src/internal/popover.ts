/**
 * Anchored popovers (the select list, menus, tooltips): the surface goes
 * into the top layer (`popover="manual"` + `showPopover()`), positioned
 * `fixed` from its anchor's viewport rect, so no `overflow` ancestor clips
 * it. It opens on the preferred side (below by default), or on the other
 * side when that has more room, follows scroll and resize while open, and
 * reports outside clicks. Where
 * `showPopover` is missing (old engines, happy-dom) the surface keeps its
 * CSS absolute placement and only the up/down decision is applied.
 */

export interface Rect {
  top: number;
  bottom: number;
  left: number;
  width: number;
}
export interface Size {
  width: number;
  height: number;
}
export interface Placement {
  top: number;
  left: number;
  /** Opens above the anchor. */
  up: boolean;
  /** Room in the chosen direction (px); the surface scrolls beyond it. */
  room: number;
}

export interface PlaceOptions {
  /** Between anchor and surface (px, default 4). */
  gap?: number;
  /** Kept from the viewport edges (px, default 8). */
  margin?: number;
  /** The side used while it has room (default below; tooltips: above). */
  prefer?: "below" | "above";
  /** Horizontal alignment to the anchor (default start). */
  align?: "start" | "center" | "end";
  /** At least as wide as the anchor (default true; not for tooltips). */
  matchWidth?: boolean;
}

/**
 * Pure placement: on the preferred side of `anchor` unless the surface does
 * not fit there and the other side has more room. Aligned to the anchor's
 * start, centre or end, and kept `margin` inside the viewport.
 */
export function placeAnchored(anchor: Rect, size: Size, viewport: Size, o: PlaceOptions = {}): Placement {
  const { gap = 4, margin = 8, prefer = "below", align = "start", matchWidth = true } = o;
  const below = Math.max(0, viewport.height - anchor.bottom - gap - margin);
  const above = Math.max(0, anchor.top - gap - margin);
  const up = prefer === "above" ? !(size.height > above && below > above) : size.height > below && above > below;
  const room = up ? above : below;
  const top = up ? anchor.top - gap - Math.min(size.height, room) : anchor.bottom + gap;
  const width = matchWidth ? Math.max(size.width, anchor.width) : size.width;
  const x = align === "start" ? anchor.left : align === "end" ? anchor.left + anchor.width - width : anchor.left + (anchor.width - width) / 2;
  const left = Math.max(margin, Math.min(x, viewport.width - width - margin));
  return { top, left, up, room };
}

/** The engine has popovers and the surface is one (frozen pictures are not). */
const inTopLayer = (surface: HTMLElement) => typeof surface.showPopover === "function" && surface.hasAttribute("popover");

export interface AnchoredOptions {
  /** The component; clicks inside it are not "outside". */
  host: HTMLElement;
  anchor: () => HTMLElement | null;
  surface: () => HTMLElement | null;
  /** An outside click while open. */
  onDismiss: () => void;
  /** Each placement (e.g. to set an `up` class). */
  onPlace?: (p: Placement) => void;
  /** Side, alignment and width rules (see `placeAnchored`). */
  place?: PlaceOptions;
}

export class AnchoredPopover {
  private active = false;
  /** Scroll/resize while open; scrolling inside the surface itself is ignored. */
  private readonly reposition = (e: Event) => {
    const surface = this.o.surface();
    const origin = e.composedPath()[0] ?? e.target;
    if (surface && origin instanceof Node && surface.contains(origin)) return;
    this.place();
  };
  private readonly outside = (e: Event) => {
    if (!e.composedPath().includes(this.o.host)) this.o.onDismiss();
  };

  constructor(private readonly o: AnchoredOptions) {}

  /** Show the (rendered) surface in the top layer and place it. */
  show(): void {
    const surface = this.o.surface();
    if (!surface) return;
    if (inTopLayer(surface) && !surface.matches(":popover-open")) surface.showPopover();
    if (!this.active) {
      this.active = true;
      window.addEventListener("scroll", this.reposition, { capture: true, passive: true });
      window.addEventListener("resize", this.reposition);
      document.addEventListener("click", this.outside, true);
    }
    this.place();
  }

  /** Stop following and listening; the surface hides when it leaves the DOM. */
  release(): void {
    if (!this.active) return;
    this.active = false;
    window.removeEventListener("scroll", this.reposition, { capture: true });
    window.removeEventListener("resize", this.reposition);
    document.removeEventListener("click", this.outside, true);
  }

  /** Measure and position (fixed, in the top layer) or only decide up/down. */
  place(): void {
    const surface = this.o.surface();
    const anchor = this.o.anchor();
    if (!surface || !anchor) return;
    const topLayer = inTopLayer(surface);
    const a = anchor.getBoundingClientRect();
    // Fixed and sized from the anchor before measuring: percentages in the
    // surface's own CSS would otherwise resolve against the viewport.
    const match = this.o.place?.matchWidth !== false;
    if (topLayer) Object.assign(surface.style, { position: "fixed", inset: "auto", margin: "0", minWidth: match ? `${a.width}px` : "" });
    // Natural height without touching max-height (clearing it would resize the
    // box and clamp its scrollTop): content height plus borders.
    const size = { width: surface.offsetWidth, height: surface.scrollHeight + surface.offsetHeight - surface.clientHeight };
    const p = placeAnchored(a, size, { width: window.innerWidth, height: window.innerHeight }, this.o.place);
    if (topLayer)
      Object.assign(surface.style, { top: `${p.top}px`, left: `${p.left}px`, maxHeight: size.height > p.room ? `${p.room}px` : "" });
    this.o.onPlace?.(p);
  }
}
