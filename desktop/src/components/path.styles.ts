import { css } from "lit";

/** {@link shortPath}: the folders give way first, from the left; the name stays whole. */
export const pathStyles = css`
  .path {
    display: flex;
    min-width: 0;
    flex: 1;
    white-space: nowrap;
  }
  .path .pdir {
    min-width: 0;
    flex: 0 1 auto;
    overflow: hidden;
    text-overflow: ellipsis;
    direction: rtl;
    text-align: left;
  }
  .path .pname {
    flex: none;
    max-width: 100%;
    overflow: hidden;
    text-overflow: ellipsis;
  }
`;
