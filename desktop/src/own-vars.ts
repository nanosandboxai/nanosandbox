// The variables that only one sandbox gets, as the launch form's rows (no DOM, no IPC).
// `env_vars.rs` `check_own` checks them again.
import type { OwnVar } from "./ipc/bindings/OwnVar";
import { envNameError, envValueError } from "./env-vars";

/** What the form starts with. */
export const NO_ROWS: readonly OwnVar[] = [{ name: "", value: "" }];

/** The rows with something in them. */
export function filled(rows: readonly OwnVar[]): OwnVar[] {
  return rows.filter((r) => r.name.trim() !== "" || r.value !== "").map((r) => ({ name: r.name.trim(), value: r.value }));
}

/** Why the name of row `i` can't be used ("" when it can, or the row is empty). */
export function rowNameError(rows: readonly OwnVar[], i: number): string {
  const { name, value } = rows[i];
  if (name.trim() === "") return value === "" ? "" : "Type a name";
  const before = rows.slice(0, i).map((r) => r.name.trim());
  return envNameError(name.trim(), []) || (before.includes(name.trim()) ? "It is there twice" : "");
}

export function rowValueError(row: OwnVar): string {
  if (row.name.trim() === "") return "";
  return row.value === "" ? "Type a value" : envValueError(row.value);
}

/** The first thing that is wrong in the rows ("" when nothing is). */
export function rowsError(rows: readonly OwnVar[]): string {
  return rows.map((r, i) => rowNameError(rows, i) || rowValueError(r)).find((e) => e !== "") ?? "";
}

/** Where the quote that opens `text` ends, or -1. A backslash guards the next character between double quotes. */
function closing(text: string): number {
  for (let i = 1; i < text.length; i++) {
    if (text[i] === "\\" && text[0] === '"') i++;
    else if (text[i] === text[0]) return i;
  }
  return -1;
}

const ESCAPES: Readonly<Record<string, string>> = { n: "\n", r: "\r", t: "\t" };

/** The variables in lines of a `.env` file; none when `text` is no such lines. The last one of a name counts. */
export function envLines(text: string): OwnVar[] {
  const out = new Map<string, string>();
  const lines = text.replace(/^\ufeff/, "").split(/\r?\n/);
  for (let n = 0; n < lines.length; n++) {
    const line = lines[n].trim().replace(/^export\s+/, "");
    const cut = line.indexOf("=");
    if (line === "" || line.startsWith("#") || cut < 1) continue;
    const name = line.slice(0, cut).trim();
    let value = line.slice(cut + 1).trim();
    const quote = value[0];
    if (quote === '"' || quote === "'") {
      let end = closing(value);
      let to = n;
      while (end < 0 && to + 1 < lines.length) {
        value += `\n${lines[++to]}`;
        end = closing(value);
      }
      if (end < 0) continue;
      n = to;
      value = value.slice(1, end);
      if (quote === '"') value = value.replace(/\\(["\\nrt])/g, (_, c: string) => ESCAPES[c] ?? c);
    } else value = value.replace(/\s+#.*$/, "");
    if (envNameError(name, []) !== "") continue;
    out.delete(name);
    out.set(name, value);
  }
  return [...out].map(([name, value]) => ({ name, value }));
}

/** The rows after `pasted` was put into row `i`: a name that is there gets the new value. */
export function withPasted(rows: readonly OwnVar[], i: number, pasted: readonly OwnVar[]): OwnVar[] {
  const kept = rows.filter((r, n) => (n !== i || r.value !== "") && !pasted.some((p) => p.name === r.name.trim()));
  return [...kept.filter((r) => r.name.trim() !== "" || r.value !== ""), ...pasted];
}
