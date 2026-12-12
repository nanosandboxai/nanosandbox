// Environment variables and store entries (the Secrets and Environment
// pages, the New sandbox sheet, a sandbox's panel): the rules the app's Rust
// core checks (env_vars.rs, entry_store.rs), the shared copy, and helpers.
// Pure: no DOM, no IPC.

/** A variable name (env_vars.rs `check_name`). */
export const ENV_NAME_RULE = /^[A-Za-z_][A-Za-z0-9_]{0,127}$/;
/** Names reserved for the sandbox or the runtime; `*` = the prefix (keys.rs `RESERVED_NAMES`). */
export const RESERVED_NAMES = ["PATH", "HOME", "USER", "SHELL", "TERM", "LANG", "PWD", "TMPDIR", "LD_*", "DYLD_*", "NANOSB_*", "KRUN_*"];
/** An entry's Name: its label in its store (entry_store.rs `ENTRY_NAME_MAX`). */
export const ENTRY_NAME_MAX = 128;
/** The largest value in bytes (env_vars.rs `VALUE_MAX`). */
export const ENV_VALUE_MAX = 32 * 1024;

/** What a sandbox's editor says once a change is saved but not applied yet. */
export const APPLIES_ON_RECREATE = "Saved. Applies when you recreate the sandbox.";
/** A sandbox the app did not create (TUI, CLI, sandbox.yml): the stores don't manage it (env_vars.rs `NOT_CREATED_IN_APP_NOTE`). */
export const NOT_CREATED_IN_APP = "This sandbox wasn't created in the app. Its variables come from where it was started.";
/** The Apply and recreate confirm. */
export const RECREATE_TITLE = "Apply and recreate?";
export const RECREATE_BODY = "The sandbox stops and is created again with these variables. Its terminal session restarts; its project branch and committed work are kept. A headless sandbox runs its saved prompt again on that branch.";

/** How a stored secret is shown: never the value. */
export const SECRET_MASK = "••••••••";

/** Whether `name` is reserved ({@link RESERVED_NAMES}). */
export function isReserved(name: string): boolean {
  return RESERVED_NAMES.some((r) => (r.endsWith("*") ? name.startsWith(r.slice(0, -1)) : name === r));
}

/** Why `name` cannot be added ("" when it can); `taken` are the names already listed. */
export function envNameError(name: string, taken: readonly string[]): string {
  if (name === "") return "Type a name";
  if (!ENV_NAME_RULE.test(name)) return "Use up to 128 letters, digits and _, not starting with a digit";
  if (isReserved(name)) return `${name} is reserved for the sandbox or the runtime`;
  if (taken.includes(name)) return `${name} is already in the list; use its Edit`;
  return "";
}

/** Why `value` cannot be saved ("" when it can). Never repeats the value. */
export function envValueError(value: string): string {
  if (new TextEncoder().encode(value).length > ENV_VALUE_MAX) return "The value is longer than 32 KiB";
  if (value.includes("\0")) return "The value contains a NUL character";
  return "";
}

/** Why an entry's Name cannot be saved ("" when it can); `RULES.entryName` runs it after the kit's checks, mirrored by validation.rs `entry_name`. */
export function entryNameError(name: string): string {
  if (name.trim() === "") return "Type a name";
  if (name.trim() !== name) return "No spaces at the start or end";
  if (/[\u0000-\u001f\u007f-\u009f]/.test(name)) return "No control characters";
  return "";
}

/** Whether `name` could be a Variable as it is (so the store dialog copies it into Variable). */
export function validVariable(name: string): boolean {
  return name !== "" && envNameError(name, []) === "";
}
