import { css } from "lit";

/**
 * The sketch's global `*{box-sizing:border-box}`. Document styles do not
 * reach into shadow roots, so every component adopts this first. Also the
 * weight of a plain `<b>`: 600, the boldest Inter the app bundles (the
 * browser's 700 has no face, so each OS draws a wider fake bold of its own;
 * a component's own `b` rule still wins).
 */
export const boxSizing = css`
  *,
  *::before,
  *::after {
    box-sizing: border-box;
  }
  b,
  strong {
    font-weight: 600;
  }
`;
