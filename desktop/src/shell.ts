import { isWindows } from "./keymap";

// Invisible, or turning what is shown around.
const HIDDEN = /[\p{Cc}\u{ad}\u{61c}\u{180e}\u{200b}-\u{200f}\u{2028}-\u{202e}\u{2060}-\u{2069}\u{feff}]/u;
const BARE = /^[\p{Alphabetic}\p{N}._/+:-]+$/u;
// What PowerShell, cmd or Git Bash read within double quotes.
const READ = /["\u201c\u201d\u201e$`%!]|\\\\|\\$/u;

/**
 * `text` as one word of a command to copy, null where no quotes do that. The same as
 * the Rust `nanosb_platform::shell::word`; shared cases: tests/shell-word-cases.json.
 */
export function shellWord(text: string, windows: boolean = isWindows()): string | null {
  if (text === "" || text.startsWith("-") || HIDDEN.test(text)) return null;
  if (BARE.test(text)) return text;
  if (!windows) return `'${text.replace(/'/g, "'\\''")}'`;
  return READ.test(text) ? null : `"${text}"`;
}

/** {@link shellWord}, or `<what>` for the user to fill in. */
export function shellWordOr(text: string, what: string, windows: boolean = isWindows()): string {
  return shellWord(text, windows) ?? `<${what}>`;
}
