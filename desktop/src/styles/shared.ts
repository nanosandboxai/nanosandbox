import { css } from "lit";

/**
 * The sketch's global `*{box-sizing:border-box}`. Document styles do not
 * reach into shadow roots, so every component adopts this first.
 */
export const boxSizing = css`
  *,
  *::before,
  *::after {
    box-sizing: border-box;
  }
`;
