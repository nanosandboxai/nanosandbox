import type { ReactiveController, ReactiveControllerHost } from "lit";
import type { UnlistenFn } from "@tauri-apps/api/event";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { inTauri } from "./ipc/client";
import { isWindows } from "./keymap";

/** The element at a point of the page, through every shadow root. */
export function deepestAt(x: number, y: number): Element | null {
  let el = document.elementFromPoint(x, y);
  while (el?.shadowRoot) {
    const inner = el.shadowRoot.elementFromPoint(x, y);
    if (!inner || inner === el) break;
    el = inner;
  }
  return el;
}

/** Is `node` inside `host`, across shadow roots? */
export function isWithin(node: Node | null, host: Node): boolean {
  for (let n: Node | null = node; n; n = n instanceof ShadowRoot ? n.host : ((n as Element).assignedSlot ?? n.parentNode)) if (n === host) return true;
  return false;
}

export interface FileDropOptions {
  /** Where files may land; null: nowhere now. */
  target: () => Element | null;
  /** The dropped files' paths on this computer. */
  onFiles: (paths: string[]) => void;
}

/**
 * Files dragged from the desktop onto one place of the page. The webview
 * reports them for the whole window with a position, so the place counts
 * only while it is what the pointer is over: a dialog above it takes the
 * drop instead. `over` is true while files hang above it.
 */
export class FileDrop implements ReactiveController {
  over = false;
  private stop: UnlistenFn | null = null;
  private connected = false;

  constructor(
    private readonly host: ReactiveControllerHost & Element,
    private readonly options: FileDropOptions
  ) {
    host.addController(this);
  }

  hostConnected(): void {
    this.connected = true;
    if (!inTauri()) return;
    void getCurrentWebview()
      .onDragDropEvent(({ payload }) => {
        if (payload.type === "leave") this.set(false);
        else if (payload.type === "drop") {
          const here = this.hit(payload.position);
          this.set(false);
          if (here && payload.paths.length > 0) this.options.onFiles(payload.paths);
        } else this.set(this.hit(payload.position));
      })
      .then((un) => {
        if (this.connected) this.stop = un;
        else un();
      })
      .catch((err: unknown) => console.warn(`nanosb: dropping files is unavailable: ${String(err)}`));
  }

  hostDisconnected(): void {
    this.connected = false;
    this.over = false;
    this.stop?.();
    this.stop = null;
  }

  private set(over: boolean): void {
    if (over === this.over) return;
    this.over = over;
    this.host.requestUpdate();
  }

  private hit(at: { x: number; y: number }): boolean {
    const target = this.options.target();
    if (!target) return false;
    // wry reports points on macOS and Linux, and physical pixels on Windows.
    const scale = isWindows() ? window.devicePixelRatio || 1 : 1;
    return isWithin(deepestAt(at.x / scale, at.y / scale), target);
  }
}
