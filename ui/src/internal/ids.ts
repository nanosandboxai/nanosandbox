let next = 0;

/** A document-unique id for aria wiring inside one shadow root. */
export function uid(prefix = "nsb"): string {
  next += 1;
  return `${prefix}-${next}`;
}
