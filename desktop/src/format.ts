const GIB = 1024 ** 3;

/** Bytes as GiB with one decimal, e.g. `8.0`. */
export function gib(bytes: number): string {
  return (bytes / GIB).toFixed(1);
}

/** `1.4.2` → `1.4`; anything else is returned unchanged. */
export function majorMinor(version: string): string {
  const m = /^(\d+)\.(\d+)/.exec(version);
  return m ? `${m[1]}.${m[2]}` : version;
}
