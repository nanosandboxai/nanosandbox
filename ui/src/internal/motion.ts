import { css } from "lit";

/**
 * Popover enter / leave (select list, menus): enter decelerates at
 * --motion-base from scale .96 and 4 px off the anchor edge, leave accelerates
 * at --motion-fast. Reduced motion zeroes the movement, leaving a fade.
 */
export const popoverMotion = css`
  .pop {
    opacity: 0;
    transform: translateY(var(--_pop-y)) scale(var(--_pop-scale));
    transform-origin: top left;
    transition:
      opacity var(--_fast) var(--_ease-acc),
      transform var(--_fast) var(--_ease-acc);
  }
  .pop.up {
    transform: translateY(calc(-1 * var(--_pop-y))) scale(var(--_pop-scale));
    transform-origin: bottom left;
  }
  .pop.end {
    transform-origin: top right;
  }
  .pop.up.end {
    transform-origin: bottom right;
  }
  .pop.open {
    opacity: 1;
    transform: none;
    transition-duration: var(--_base);
    transition-timing-function: var(--_ease-dec);
  }
`;

/** How long a leave transition runs (--motion-fast plus a frame of slack). */
export const LEAVE_MS = 140;

/** Run `fn` on the next animation frame (or a tick, where there is none). */
export function nextFrame(fn: () => void): void {
  if (typeof requestAnimationFrame === "function") requestAnimationFrame(() => fn());
  else setTimeout(fn, 0);
}

/**
 * Slide a selection indicator (segmented, tabs) under `on`, styles only.
 * It animates only once it has a place to slide from, so it does not grow
 * in from the left on first paint.
 */
export function placeIndicator(ind: HTMLElement | null, on: HTMLElement | null): void {
  if (!ind) return;
  ind.classList.toggle("animate", ind.offsetWidth > 0);
  ind.hidden = !on;
  ind.style.width = `${on?.offsetWidth ?? 0}px`;
  ind.style.transform = `translateX(${on?.offsetLeft ?? 0}px)`;
}
