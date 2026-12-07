// CSS grid placement for the TUI's auto-tiling (store.rs `grid_dims`): panes
// fill row by row and a short last row stretches across the full width
// (3 panes = two on top, one full-width below). Every pane stays a direct
// child of one grid element — moving an xterm between parents would tear its
// terminal down — so stretching is done with column spans over a grid of
// lcm(cols, last-row count) tracks.

export interface Placement {
  /** 1-based grid row. */
  row: number;
  /** 1-based first column track. */
  col: number;
  /** Column tracks spanned. */
  span: number;
}

export interface GridLayout {
  /** Column tracks in the CSS grid. */
  tracks: number;
  rows: number;
  /** Placement of the i-th shown pane. */
  cells: Placement[];
}

function gcd(a: number, b: number): number {
  return b === 0 ? a : gcd(b, a % b);
}

/** Placement of `count` shown panes on a `rows` × `cols` grid. */
export function gridLayout(count: number, rows: number, cols: number): GridLayout {
  if (count <= 0 || rows <= 0 || cols <= 0) return { tracks: 1, rows: 1, cells: [] };
  const last = count - (rows - 1) * cols;
  const tracks = (cols * last) / gcd(cols, last);
  const cells: Placement[] = [];
  for (let i = 0; i < count; i++) {
    const row = Math.floor(i / cols) + 1;
    const inLast = row === rows;
    const perRow = inLast ? last : cols;
    const span = tracks / perRow;
    const idx = i - (row - 1) * cols;
    cells.push({ row, col: idx * span + 1, span });
  }
  return { tracks, rows, cells };
}
