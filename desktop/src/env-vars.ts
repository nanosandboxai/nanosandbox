import type { RecreateKeeps } from "./ipc/bindings/RecreateKeeps";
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
/** Of a disk that the sandbox does not start with, but that is not damaged. */
const SET_ASIDE = "It gets a new disk. Its old one is kept in its folder, with the installed packages and other files that are only there.";

/** The Apply and recreate confirm. */
export const RECREATE_TITLE = "Apply and recreate?";

/**
 * What a Recreate confirm says: what is kept and what is lost, for where the
 * sandbox works and what becomes of its disk (`SandboxEnv.recreate_keeps`,
 * null while it is not known). `variables`: Apply and recreate.
 */
export function recreateBody(keeps: RecreateKeeps | null, variables = false): string {
  const parts = [`The sandbox stops and is created again ${variables ? "with these variables" : "from its saved settings"}.`];
  if (keeps?.loses) {
    // It works on its own disk (Windows, made by an earlier version).
    parts.push(keeps.loses, "The new sandbox works in a clone of the project and does not have this.");
    if (keeps.disk === "New") parts.push("Installed packages and other files outside the project are lost too.");
    if (keeps.disk === "Replaced") parts.push("Its damaged disk is replaced: installed packages and files outside the project are lost too.");
    if (keeps.disk === "SetAside") parts.push(SET_ASIDE);
    parts.push("The agent's conversations and sign-ins stay.");
    if (keeps.headless) parts.push("It runs its saved prompt again.");
    return parts.join(" ");
  }
  if (keeps?.work === "Clone") parts.push("Its project work is committed to its branch first. Files git ignores, such as .env and node_modules, are not kept.");
  if (keeps?.work === "Clones")
    parts.push("Its project work is committed to its branches first. Files git ignores, such as .env and node_modules, and loose files outside the repositories are not kept.");
  if (keeps?.work === "Folder") parts.push("Its project folder stays as it is.");
  if (keeps?.disk === "Kept") parts.push("Installed packages and other files on its disk stay.");
  if (keeps?.disk === "New") parts.push("Installed packages and other files outside the project are lost. The agent's conversations and sign-ins stay.");
  if (keeps?.disk === "Replaced")
    parts.push("Its damaged disk is replaced: installed packages and files outside the project and the agent's own data are lost. The agent's conversations and sign-ins stay.");
  if (keeps?.disk === "SetAside") parts.push(`${SET_ASIDE} The agent's conversations and sign-ins stay.`);
  if (keeps?.headless) parts.push("It runs its saved prompt again.");
  return parts.join(" ");
}

/** The confirm button of a recreate, usually `label`: what only the sandbox's own disk has is given up with it. */
export function recreateLabel(keeps: RecreateKeeps | null, label = "Recreate"): string {
  return keeps?.loses ? `${label} anyway` : label;
}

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
