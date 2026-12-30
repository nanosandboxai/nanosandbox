// The sandbox sizes with a name (no DOM, no IPC).

export interface Size {
  name: string;
  cpus: number;
  memory_mb: number;
}

export const SIZES: readonly Size[] = [
  { name: "Small", cpus: 1, memory_mb: 2048 },
  { name: "Standard", cpus: 2, memory_mb: 4096 },
  { name: "Large", cpus: 4, memory_mb: 8192 },
  { name: "Extra large", cpus: 8, memory_mb: 16384 },
  { name: "2X large", cpus: 16, memory_mb: 32768 }
];

/** Every other pair of numbers. */
export const CUSTOM = "Custom";

/** The name of exactly these numbers; {@link CUSTOM} for any others. */
export function sizeName(cpus: number | null, memoryMb: number | null): string {
  return SIZES.find((s) => s.cpus === cpus && s.memory_mb === memoryMb)?.name ?? CUSTOM;
}

/** The Size choice: a size above this computer's CPUs or RAM (GB) is off. */
export function sizeOptions(limits: { cpus: number | null; memoryGb: number | null }): { value: string; label: string; disabled?: boolean }[] {
  const fits = (s: Size) => s.cpus <= (limits.cpus ?? Infinity) && s.memory_mb / 1024 <= (limits.memoryGb ?? Infinity);
  return [...SIZES.map((s) => ({ value: s.name, label: s.name, disabled: !fits(s) })), { value: CUSTOM, label: CUSTOM }];
}
