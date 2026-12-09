/**
 * Keyboard helpers shared by lists (select, menu, tabs): wrap-around stepping over
 * the enabled indexes and a 500 ms type-to-jump buffer.
 */

/** The enabled index `dir` steps from `active` (wrapping; from outside: an end). */
export function step(enabled: number[], active: number, dir: 1 | -1): number {
  if (!enabled.length) return -1;
  const at = enabled.indexOf(active);
  const n = enabled.length;
  return enabled[at < 0 ? (dir > 0 ? 0 : n - 1) : (at + dir + n) % n];
}

/** Type to jump: collects keys for 500 ms and finds the matching label. */
export class Typeahead {
  private typed = "";
  private timer: ReturnType<typeof setTimeout> | undefined;

  /** Something was typed in the last 500 ms (Space then extends it). */
  get pending(): boolean {
    return this.typed !== "";
  }

  /**
   * Add `ch` and return the enabled index whose label starts with the typed
   * text, searching from after `active` on a fresh first letter (so a repeated
   * letter cycles), or -1.
   */
  find(ch: string, labels: string[], enabled: number[], active: number): number {
    clearTimeout(this.timer);
    this.typed += ch.toLowerCase();
    this.timer = setTimeout(() => (this.typed = ""), 500);
    const from = Math.max(0, enabled.indexOf(active) + (this.typed.length === 1 ? 1 : 0));
    for (let k = 0; k < enabled.length; k++) {
      const i = enabled[(from + k) % enabled.length];
      if (labels[i].toLowerCase().startsWith(this.typed)) return i;
    }
    return -1;
  }

  clear(): void {
    clearTimeout(this.timer);
    this.typed = "";
  }
}
