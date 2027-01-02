// One validation table for every field in the app (plan Part A.2). Each
// rule is the kit's `FieldRules` (kind, min/max/step, maxlength, a
// field-specific `validate`), so the field blocks wrong characters and
// shows the message, and a form checks its state with `problem()` (the same
// `fieldProblem` the kit uses) to keep Create / Save disabled. Mirrored in
// Rust by `desktop/src-tauri/src/validation.rs` with the same messages
// (both run `desktop/tests/validation-cases.json`). Pure: no IPC.
import { isHere } from "./projects";
import { directive, Directive, PartType, type ElementPart, type PartInfo } from "lit/directive.js";
import { noChange } from "lit";
import { fieldProblem, type FieldRules } from "@nanosandbox/ui/text-field";
import type { HostCapacityDto } from "./ipc/bindings/HostCapacityDto";
import { ENTRY_NAME_MAX, ENV_VALUE_MAX, entryNameError, envNameError, envValueError } from "./env-vars";
import { referenceError } from "./images";
import { isWindows } from "./keymap";

export type { FieldRules };

/** The host's CPUs and memory (GB, down to a 0.5 step); null until the shell has the bootstrap. */
export interface HostLimits {
  cpus: number | null;
  memoryGb: number | null;
}

let host: HostLimits = { cpus: null, memoryGb: null };

/** Take the limits from `app_bootstrap`'s host capacity (the shell calls it once). */
export function setHostLimits(cap: HostCapacityDto | null): void {
  host = {
    cpus: cap && cap.cpu_count > 0 ? cap.cpu_count : null,
    memoryGb: cap?.memory_total_bytes ? Math.floor((cap.memory_total_bytes / 2 ** 30) * 2) / 2 : null
  };
}

export function hostLimits(): HostLimits {
  return host;
}

/** Sandbox, volume and similar names: 1–63 of `[A-Za-z0-9._-]`. */
export const NAME_MAX = 63;
/** A branch name's length limit. */
export const BRANCH_MAX = 255;
/** Settings → Terminal's scrollback (settings_store.rs). */
export const SCROLLBACK = { min: 1000, max: 100000 } as const;
/** The largest timeout the store keeps (u32::MAX seconds). */
export const TIMEOUT_MAX = 4294967295;

/** UTF-8 length of `s`. */
const bytes = (s: string) => new TextEncoder().encode(s).length;

/** Not `.` / `..`, starting with a letter or digit (after the `name` kind's characters). */
export function nameError(v: string): string {
  if (v === "." || v === "..") return "Can't be . or ..";
  if (/^[._-]/.test(v)) return "Start with a letter or digit";
  return "";
}

/** The `git check-ref-format` subset a branch follows (after the `git-ref` kind's characters). */
export function branchError(v: string): string {
  if (v === "") return "";
  if (v === "@") return "Can't be @";
  if (v.startsWith("-")) return "Can't start with -";
  if (v.startsWith("/") || v.endsWith("/") || v.includes("//")) return "No empty parts (a leading, trailing or double /)";
  if (v.includes("..")) return "Can't contain ..";
  if (v.includes("@{")) return "Can't contain @{";
  if (v.split("/").some((p) => p.startsWith(".") || p.endsWith(".lock"))) return "A part can't start with . or end with .lock";
  if (v.endsWith(".")) return "Can't end with .";
  return "";
}

/** The name of a branch that a place makes: what every server takes. */
export function newBranchError(v: string): string {
  if (v !== "" && !/^\w[\w.-]*(\/\w[\w.-]*)*$/.test(v)) return "Letters, digits, dots, dashes and slashes, such as agent/retry";
  return branchError(v);
}

function authorNameError(v: string): string {
  return /[<>]/.test(v) ? "Can't contain < or >" : "";
}

function authorEmailError(v: string): string {
  return v === "" || /^[^\s<>]+@[^\s<>]+$/.test(v) ? "" : "Enter an email address";
}

/** A model's length limit. */
export const MODEL_MAX = 128;

/**
 * A model as written: no spaces or control characters. Any such model is
 * accepted: the catalog lags new models, and the TUI takes any model.
 */
export function modelError(v: string): string {
  if (/\s/.test(v)) return "No spaces";
  if (/[\x00-\x1f\x7f]/.test(v)) return "No control characters";
  return "";
}

/** A full Windows path: a drive (`C:\\` or `C:/`), a UNC share (`\\\\server\\share`) or `~\\…`. */
function isWindowsFullPath(v: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(v) || v.startsWith("\\\\") || v.startsWith("~\\");
}

/**
 * A project path, for the platform the app runs on (`windows`): on macOS /
 * Linux full (`/…`, `~` or `~/…`); on Windows a drive, a UNC share or the
 * home folder (`~`, `~\\…`, `~/…`). Whether it exists is checked against the
 * folder. Mirrors `validation.rs` `project_path_for`.
 */
export function projectError(v: string, windows: boolean = isWindows()): string {
  if (v === "") return "";
  const home = v === "~" || v.startsWith("~/");
  if (windows) return home || isWindowsFullPath(v) ? "" : "Use a full path (starting with a drive letter, \\\\ or ~)";
  return home || v.startsWith("/") ? "" : "Use a full path (starting with / or ~)";
}

/** A Git address's length limit. */
const GIT_ADDRESS_MAX = 2000;
const GIT_ADDRESS_FULL = "Use an address like https://… or git@host:owner/repo";

/** The parts of a Git address: `https://…`, `ssh://…` or `[user@]host:path`; null for anything else. */
function gitAddressParts(v: string): { user: string; host: string; path: string } | null {
  const url = /^(?:https|ssh):\/\/(?:([^/]*)@)?([^/@:]*)(?::(\d+))?\/(.*)$/.exec(v);
  if (url) return { user: url[1] ?? "", host: url[2] ?? "", path: url[4] ?? "" };
  if (v.includes("://")) return null;
  const short = /^(?:([^:]*)@)?([^:@]{2,}):(?!:)(.*)$/.exec(v);
  return short ? { user: short[1] ?? "", host: short[2] ?? "", path: short[3] ?? "" } : null;
}

/**
 * The address of a Git repository to copy: https or ssh, and no password or
 * token in it. Mirrored by validation.rs `git_address`.
 */
export function gitAddressError(text: string): string {
  const v = text.trim();
  if (v === "") return "Fill in this field.";
  // eslint-disable-next-line no-control-regex
  if (/[\s\u0000-\u001f\u007f]/.test(v)) return "No spaces";
  if (v.length > GIT_ADDRESS_MAX) return `Use at most ${GIT_ADDRESS_MAX} characters`;
  if (v.startsWith("http://")) return "Use https:// instead of http://";
  const p = gitAddressParts(v);
  if (p === null) return GIT_ADDRESS_FULL;
  if (p.user.includes(":") || /^(gh[pous]_|github_pat_|glpat-)/.test(p.user)) return "Leave the password or token out: the app uses this computer's Git sign-in";
  if (!/^[A-Za-z0-9.][A-Za-z0-9.-]*$/.test(p.host) || !/^([A-Za-z0-9._+%][A-Za-z0-9._+%-]*)?$/.test(p.user)) return GIT_ADDRESS_FULL;
  if (/[?#\\]/.test(p.path) || p.path.startsWith("-")) return "Use the repository's address, without ? or #";
  return p.path.replace(/^\/+|\/+$/g, "") === "" ? GIT_ADDRESS_FULL : "";
}

/** A repository of a project: its address, or its folder when it is only on this computer (`project_list.rs` `check_repositories`). */
export function repositoryError(v: string): string {
  if (v.trim() === "") return "";
  return isHere(v.trim()) ? projectError(v) : gitAddressError(v);
}

/** A project's name: at most this many characters (project_list.rs `NAME_MAX`). */
export const PROJECT_NAME_MAX = 64;

/** Why a project can't have this name ("" when it can); the core also refuses another project's. */
export function projectNameError(v: string): string {
  if (v.trim() === "") return "Enter a name";
  // eslint-disable-next-line no-control-regex
  return /[\u0000-\u001f\u007f]/.test(v) ? "Use a name without line breaks or control characters" : "";
}

/** An image registry: a host with its port, as an image's name has it before the first slash. Checked again by registry_logins.rs. */
export function registryError(text: string): string {
  const v = text.trim().toLowerCase().replace(/^https:\/\//, "").replace(/\/+$/, "");
  if (v === "") return "Fill in this field.";
  if (/^index\.docker\.io\/v1$/.test(v)) return "";
  const m = /^([a-z0-9](?:[a-z0-9.-]*[a-z0-9])?)(?::(\d{1,5}))?$/.exec(v);
  const named = m !== null && (m[1]!.includes(".") || m[2] !== undefined || m[1] === "localhost") && !/\.\.|\.-|-\./.test(m[1]!);
  return named && (m[2] === undefined || (Number(m[2]) > 0 && Number(m[2]) < 65_536)) ? "" : "Name the registry only, such as ghcr.io";
}

/** The project name a Git address suggests: the repository's own ("" while there is none). */
export function gitAddressName(text: string): string {
  if (gitAddressError(text) !== "") return "";
  const last = text.trim().replace(/\/+$/, "").split(/[/:]/).pop() ?? "";
  return last
    .replace(/\.git$/, "")
    .replace(/[^A-Za-z0-9._-]/g, "-")
    .replace(/^[._-]+/, "")
    .slice(0, NAME_MAX);
}

/** A headless prompt: required, at most 32 KiB. */
export function promptError(v: string): string {
  if (v.trim() === "") return "Type the task for the agent";
  if (bytes(v) > ENV_VALUE_MAX) return "The prompt is longer than 32 KiB";
  return "";
}

/** The timeout's rule in seconds: integer ≥ 1; blank = none. */
const RULES_TIMEOUT: FieldRules = { kind: "integer", min: 1, max: TIMEOUT_MAX };

/** A timeout in a unit of `unitSecs` seconds must come to at least 1, and whole, seconds. */
export function wholeSecondsError(v: string, unitSecs: number): string {
  if (v.trim() === "") return "";
  const secs = Number(v) * unitSecs;
  if (secs < 1) return "Use at least 1 second";
  return Number.isInteger(Number(secs.toFixed(6))) ? "" : "Use a value that comes to whole seconds";
}

/** A skill's name: at most this many characters (validation.rs `SKILL_NAME_MAX`). */
export const SKILL_NAME_MAX = 64;

/** Why a skill's Name cannot be saved ("" when it can); `RULES.skillName` runs it after the kit's checks, mirrored by validation.rs `skill_name`. */
export function skillNameError(v: string): string {
  if (!/^[a-z0-9-]*$/.test(v)) return "Lowercase letters, digits and - only";
  if (v.startsWith("-")) return "Start with a letter or digit";
  return "";
}

/** A library file's name: at most this many bytes (validation.rs `ARTIFACT_NAME_MAX`). */
export const ARTIFACT_NAME_MAX = 200;

/** Why a library file's Name cannot be saved ("" when it can); `RULES.artifactName` runs it after the kit's checks, mirrored by validation.rs `artifact_name`. */
export function artifactNameError(v: string): string {
  if (v.includes("/") || v === "." || v === "..") return "Use a file name without a folder";
  // eslint-disable-next-line no-control-regex
  if (/[\u0000-\u001f\u007f]/.test(v)) return "Use a name without line breaks or control characters";
  if (new TextEncoder().encode(v).length > ARTIFACT_NAME_MAX) return "Use a shorter name";
  return "";
}

/** A skill catalog's name: at most this many characters (validation.rs `CATALOG_NAME_MAX`). */
export const CATALOG_NAME_MAX = 64;

/** What a catalog URL that is not https:// (or http:// on this computer) is told (validation.rs `CATALOG_URL_RULE`). */
export const CATALOG_URL_RULE = "Use an https:// address (http:// only for localhost)";

/** Why a catalog URL cannot be saved ("" when it can), after the kit's `url` kind: https:// with any host, http:// only to localhost / 127.0.0.1 (any port); mirrored by validation.rs `catalog_url`. */
export function catalogUrlError(v: string): string {
  const m = /^(https?):\/\/([^/?#]*)/.exec(v);
  if (!m) return "";
  const authority = m[2];
  if (m[1] === "https") return authority === "" ? CATALOG_URL_RULE : "";
  const i = authority.lastIndexOf(":");
  const host = i < 0 ? authority : authority.slice(0, i);
  const port = i < 0 ? null : authority.slice(i + 1);
  const hostOk = host.toLowerCase() === "localhost" || host === "127.0.0.1";
  return hostOk && (port === null || /^\d+$/.test(port)) ? "" : CATALOG_URL_RULE;
}

/** An MCP server's name: at most this many characters (validation.rs `MCP_NAME_MAX`). */
export const MCP_NAME_MAX = 64;

/** Why an MCP server's Name cannot be saved ("" when it can); `RULES.mcpName` runs it after the kit's checks, mirrored by validation.rs `mcp_name`. */
export function mcpNameError(v: string): string {
  if (!/^[A-Za-z0-9_-]*$/.test(v)) return "Letters, digits, - and _ only";
  if (/^[-_]/.test(v)) return "Start with a letter or digit";
  return "";
}

/** Why a remote MCP server's header name cannot be saved ("" when it can); mirrored by validation.rs `mcp_header`. */
export function mcpHeaderError(v: string): string {
  return /^[A-Za-z0-9-]*$/.test(v) ? "" : "Letters, digits and - only";
}

/** The rule table: one entry per kind of field. */
export const RULES = {
  /** vCPUs: integer 1 … host CPUs. */
  cpus: (): FieldRules => ({ kind: "integer", min: 1, max: host.cpus ?? undefined }),
  /** Memory (GB): decimal, step 0.5, 0.5 … host RAM. */
  memoryGb: (): FieldRules => ({ kind: "decimal", min: 0.5, step: 0.5, max: host.memoryGb ?? undefined }),
  /** Timeout (s): integer ≥ 1; blank = none. */
  timeout: RULES_TIMEOUT,
  /**
   * Timeout in a unit of `unitSecs` seconds (the New sandbox sheet's seconds
   * / minutes / hours): seconds are the timeout's own rule; minutes and hours
   * take a decimal that comes to whole seconds, at least 1 second, the
   * maximum in that unit (step 0: no step message; the stepper moves by 1).
   */
  timeoutIn: (unitSecs: number): FieldRules =>
    unitSecs === 1 ? RULES_TIMEOUT : { kind: "decimal", step: 0, max: Math.floor(TIMEOUT_MAX / unitSecs), validate: (v) => wholeSecondsError(v, unitSecs) },
  /** Terminal scrollback lines (the stepper moves by 1,000). */
  scrollback: { kind: "integer", min: SCROLLBACK.min, max: SCROLLBACK.max, step: 1000 } satisfies FieldRules,
  /** Volume quota (GB), integer ≥ 1 (the field is off in this build). */
  quotaGb: { kind: "integer", min: 1 } satisfies FieldRules,
  /** The size of a shared volume's disk (GB): the runtime takes at most 1 TB. */
  volumeSizeGb: { kind: "integer", min: 1, max: 1024, required: true } satisfies FieldRules,
  /** Sandbox / volume name. */
  name: { kind: "name", maxlength: NAME_MAX, validate: nameError } satisfies FieldRules,
  /** A secret's or a provider key's value: ≤ 32 KiB, no NUL. */
  secretValue: { validate: envValueError } satisfies FieldRules,
  /** Branch. */
  branch: { kind: "git-ref", maxlength: BRANCH_MAX, validate: branchError } satisfies FieldRules,
  /** A project's own name. */
  projectName: { required: true, maxlength: PROJECT_NAME_MAX, validate: projectNameError } satisfies FieldRules,
  /** The address of a Git repository to copy. */
  gitAddress: { required: true, maxlength: GIT_ADDRESS_MAX, validate: gitAddressError } satisfies FieldRules,
  /** A folder of this computer. */
  folder: { kind: "path", validate: (v: string) => projectError(v) } satisfies FieldRules,
  /** An address, or a folder of this computer. */
  repository: { maxlength: GIT_ADDRESS_MAX, validate: repositoryError } satisfies FieldRules,
  /** Model for the agent: any model as written. */
  model: { maxlength: MODEL_MAX, validate: modelError } satisfies FieldRules,
  /** Project folder. */
  project: { kind: "path", validate: (v: string) => projectError(v) } satisfies FieldRules,
  /** Headless prompt. */
  prompt: { validate: promptError } satisfies FieldRules,
  /** A store entry's Name (Secrets, Environment): its label, unique in its store. */
  entryName: { maxlength: ENTRY_NAME_MAX, required: true, validate: entryNameError } satisfies FieldRules,
  /** A store entry's Variable: the environment variable it sets. */
  entryVariable: { kind: "env-name", maxlength: 128, required: true, validate: (v: string) => envNameError(v, []) } satisfies FieldRules,
  /** An artifact's Name: a file name without a folder, at most 200 bytes, unique in the library (the library checks). */
  artifactName: { required: true, validate: artifactNameError } satisfies FieldRules,
  /** A skill's Name: lowercase letters, digits and -, 1–64 (a folder name in the guest), unique in the store. */
  skillName: { maxlength: SKILL_NAME_MAX, required: true, validate: skillNameError } satisfies FieldRules,
  /** A skill catalog's Name: 1–64 characters, unique among the catalogs (any case; the store checks). */
  catalogName: { maxlength: CATALOG_NAME_MAX, required: true } satisfies FieldRules,
  /** A pull request's Title: 1–256 characters (the core refuses a blank one: "Title: Enter a title"). */
  prTitle: { maxlength: 256, required: true } satisfies FieldRules,
  /** A pull request's Description: Markdown, at most 64 KiB. */
  prBody: { maxlength: 65_536 } satisfies FieldRules,
  /** A pull request of a place: its title, description and new branch (addon_pr.rs). */
  placePrTitle: { maxlength: 250, required: true } satisfies FieldRules,
  placePrBody: { maxlength: 60_000 } satisfies FieldRules,
  newBranch: { kind: "git-ref", maxlength: 200, required: true, validate: newBranchError } satisfies FieldRules,
  /** A commit's message in one line, and its author. */
  commitMessage: { maxlength: 250, required: true } satisfies FieldRules,
  authorName: { maxlength: 200, required: true, validate: authorNameError } satisfies FieldRules,
  authorEmail: { maxlength: 200, required: true, validate: authorEmailError } satisfies FieldRules,
  /** A skill catalog's URL: https://, or http:// to localhost / 127.0.0.1 only. */
  catalogUrl: { kind: "url", required: true, validate: catalogUrlError } satisfies FieldRules,
  /** An MCP server's Name: letters, digits, - and _, 1–64 (a key in the agent's config), unique in the store. */
  mcpName: { maxlength: MCP_NAME_MAX, required: true, validate: mcpNameError } satisfies FieldRules,
  /** A remote MCP server's URL: http:// or https:// with any host (the agent in the guest connects to it). */
  mcpUrl: { kind: "url", required: true } satisfies FieldRules,
  /** A remote MCP server's header name. */
  mcpHeader: { maxlength: 128, required: true, validate: mcpHeaderError } satisfies FieldRules,
  /** An environment key passed by name (`--use-env`). */
  useEnv: { kind: "env-name", maxlength: 128 } satisfies FieldRules,
  /** Environment variable value. */
  envValue: { validate: envValueError } satisfies FieldRules,
  /** Image reference to pull. */
  imageRef: { validate: referenceError } satisfies FieldRules,
  /** A private image registry (Images, Registries). */
  registry: { required: true, maxlength: 255, validate: registryError } satisfies FieldRules,
  /** Who signs in there. */
  registryUser: { required: true, maxlength: 4096, validate: (v: string) => (v.includes(":") ? "A user name has no colon" : "") } satisfies FieldRules
};

/** Why `value` breaks `rules` ("" when it does not): exactly what the field shows. */
export function problem(value: string, rules: FieldRules): string {
  return fieldProblem(value, rules);
}

/**
 * `<nsb-text-field ${fieldRules(RULES.cpus())}>`: give a kit field a rule
 * (kind, required, maxlength, min, max, step, validate) in one place.
 */
class RulesDirective extends Directive {
  constructor(part: PartInfo) {
    super(part);
    if (part.type !== PartType.ELEMENT) throw new Error("fieldRules() goes on a kit field element");
  }

  render(_rules: FieldRules): typeof noChange {
    return noChange;
  }

  update(part: ElementPart, [r]: [FieldRules]): typeof noChange {
    Object.assign(part.element, {
      kind: r.kind ?? "text",
      required: r.required ?? false,
      maxlength: r.maxlength,
      min: r.min,
      max: r.max,
      step: r.step ?? 1,
      validate: r.validate
    });
    return noChange;
  }
}

export const fieldRules = directive(RulesDirective);

/**
 * A saved memory value (MiB) as a sandbox can have it: rounded to the 0.5 GB
 * step and kept within 0.5 … `maxGb` (the host's RAM; null: unknown). `note`
 * says that it was changed ("" when it was not), so it is never silent.
 */
export function normalizeMemory(mb: number, maxGb: number | null): { mb: number; note: string } {
  const stepped = Math.round((mb / 1024) * 2) / 2;
  const out = Math.max(0.5, maxGb === null ? stepped : Math.min(maxGb, stepped)) * 1024;
  return { mb: out, note: out === mb ? "" : "The saved memory was adjusted to what this computer can give." };
}

/** A field's text as a number, or null when blank (the text passed its rule). */
export function numberOrNull(text: string): number | null {
  return text.trim() === "" ? null : Number(text);
}
