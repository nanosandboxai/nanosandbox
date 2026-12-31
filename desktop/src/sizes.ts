// The sandbox sizes (no DOM, no IPC). What each one has is in docs/desktop.md.

export interface Size {
  name: string;
  cpus: number;
  memory_mb: number;
  /** What it is for: shown under the choice, in place of its numbers. */
  hint: string;
}

/** The sizes a sandbox can be given. */
export const SIZES: readonly Size[] = [
  { name: "Small", cpus: 1, memory_mb: 2048, hint: "Quick fixes and scripts." },
  { name: "Standard", cpus: 2, memory_mb: 4096, hint: "Most projects." },
  { name: "Large", cpus: 4, memory_mb: 8192, hint: "Big builds and test runs." }
];

/** What New sandbox starts with when no other size is saved. */
export const DEFAULT_SIZE = SIZES[0]!;

/** Any other pair of numbers: they can't be chosen, but a sandbox or a saved setting may have them. */
export const CUSTOM = "Custom";

/** The name of exactly these numbers; {@link CUSTOM} for any others. */
export function sizeName(cpus: number | null, memoryMb: number | null): string {
  return SIZES.find((s) => s.cpus === cpus && s.memory_mb === memoryMb)?.name ?? CUSTOM;
}

/** The Size choice: a size above this computer's CPUs or RAM (GB) is off. */
export function sizeOptions(limits: { cpus: number | null; memoryGb: number | null }): { value: string; label: string; disabled?: boolean }[] {
  const fits = (s: Size) => s.cpus <= (limits.cpus ?? Infinity) && s.memory_mb / 1024 <= (limits.memoryGb ?? Infinity);
  return SIZES.map((s) => ({ value: s.name, label: s.name, disabled: !fits(s) }));
}

/** The line under the choice: what the size is for, or that other numbers are kept until one is picked. */
export function sizeHelp(name: string): string {
  return SIZES.find((s) => s.name === name)?.hint ?? "A custom size, as it was saved. Pick a size to replace it.";
}
