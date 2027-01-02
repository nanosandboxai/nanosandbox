// What the library pages say of an add-on's place (docs/desktop-addons.md): pure, without the page.
import { count, shortList, type Noun } from "./bulk";
import { fileSize } from "./drawer";
import type { AddOnPlace } from "./ipc/bindings/AddOnPlace";
import type { PlaceEntry } from "./ipc/bindings/PlaceEntry";
import type { PlaceEntryForm } from "./ipc/bindings/PlaceEntryForm";
import type { PlaceKind } from "./ipc/bindings/PlaceKind";
import type { PlaceSignIn } from "./ipc/bindings/PlaceSignIn";
import { artifactsList } from "./ipc/artifacts";
import { storeList } from "./ipc/env";
import { mcpList } from "./ipc/mcp";
import { registryLogins } from "./ipc/registries";
import { skillsList } from "./ipc/skills";
import { thisComputer } from "./projects";
import { RULES, problem } from "./validation";

/** How many entries one confirmation takes. */
export const MAX_COPIES = 20;

interface KindText {
  title: string;
  noun: Noun;
  /** The columns between the name and who gets it. */
  columns: readonly { label: string; of: (e: PlaceEntry) => string; mono?: boolean }[];
  empty: string;
}

const about = (label: string, mono = false) => ({ label, of: (e: PlaceEntry) => e.about, mono });
const variable = { label: "Variable", of: (e: PlaceEntry) => e.variable ?? "", mono: true };

export const PLACE_KINDS: Record<PlaceKind, KindText> = {
  skills: { title: "Skills", noun: ["skill", "skills"], columns: [about("Description")], empty: "A skill tells agents how to do a task." },
  mcp: { title: "MCP servers", noun: ["server", "servers"], columns: [about("Command or address", true)], empty: "A server gives agents tools, such as your issues or a database." },
  variables: { title: "Environment", noun: ["variable", "variables"], columns: [variable, about("Value", true)], empty: "A variable is a plain value that sandboxes get." },
  secrets: { title: "Secrets", noun: ["secret", "secrets"], columns: [variable], empty: "A secret is a key or a password that sandboxes get. Its value is never shown again." },
  artifacts: { title: "Artifacts", noun: ["artifact", "artifacts"], columns: [about("Size")], empty: "An artifact is a file that sandboxes start with." },
  registries: { title: "Registries", noun: ["registry", "registries"], columns: [about("User name")], empty: "Add one to use its private images there." }
};

/** The places whose entries of `kind` can be managed here. */
export function libraryPlaces(places: readonly AddOnPlace[], kind: PlaceKind): AddOnPlace[] {
  return places.filter((p) => p.library?.includes(kind));
}

/** Who gets an entry, by the names of the place's projects. */
export function givenText(e: PlaceEntry, place: AddOnPlace): string {
  if (e.all) return "All sandboxes";
  if (e.projects.length === 0) return "Chosen at launch";
  const names = e.projects.flatMap((id) => place.projects?.find((p) => p.id === id)?.name ?? []);
  const others = e.projects.length - names.length;
  return [...(names.length > 0 ? [shortList(names)] : []), ...(others > 0 ? [count(others, ["project", "projects"])] : [])].join(" and ");
}

/** What the delete question says: who loses it. */
export function placeDeleteBody(kind: PlaceKind, e: PlaceEntry, place: AddOnPlace): string {
  if (kind === "registries") return `Deletes the login for ${e.name} from ${place.name}. This can't be undone. Its private images can't be used there any more.`;
  const who = e.all ? " New sandboxes there no longer get it." : e.projects.length > 0 ? ` New sandboxes of ${givenText(e, place)} no longer get it.` : "";
  const boxes = e.sandboxes > 0 ? ` ${count(e.sandboxes, ["sandbox uses", "sandboxes use"])} it now.` : "";
  return `Deletes ${e.name} from ${place.name}. This can't be undone.${who}${boxes}`;
}

const SIGN_INS: Record<PlaceSignIn, string> = { in: "Signed in", out: "Signed out", ended: "Ended", unknown: "Not signed in" };

/** How it is with the sign-in to a server; one that can't have one says nothing. */
export function signInText(e: PlaceEntry): string {
  return e.sign_in === null ? "" : SIGN_INS[e.sign_in];
}

/** What the sign-out question says. */
export function placeSignOutBody(e: PlaceEntry, place: AddOnPlace): string {
  const boxes = e.sandboxes > 0 ? ` ${count(e.sandboxes, ["sandbox uses", "sandboxes use"])} it now.` : "";
  return `${place.name} forgets its sign-in to ${e.name}. No sandbox there can use the server until you sign in again.${boxes}`;
}

export const EMPTY_ENTRY: PlaceEntryForm = {
  name: null, description: null, instructions: null, text: null, transport: null, command: null, args: null, env: null, url: null, headers: null, variable: null, username: null, value: null, file: null
};

/** A new entry of `kind`. */
export function newEntry(kind: PlaceKind): PlaceEntryForm {
  const form = { ...EMPTY_ENTRY, name: "" };
  if (kind === "skills") return { ...form, description: "", instructions: "" };
  if (kind === "mcp") return { ...form, description: "", transport: "stdio", command: "", args: [], env: [] };
  if (kind === "artifacts") return form;
  if (kind === "registries") return { ...form, username: "", value: "" };
  return { ...form, variable: "", value: "" };
}

const RULE = { skills: RULES.skillName, mcp: RULES.mcpName, variables: RULES.entryName, secrets: RULES.entryName, artifacts: RULES.artifactName, registries: RULES.registry };
export const nameRules = (kind: PlaceKind) => RULE[kind];

/** Whether the form can go to the place, which checks it again. */
export function entryReady(kind: PlaceKind, f: PlaceEntryForm, isNew: boolean): boolean {
  if (problem(f.name ?? "", nameRules(kind)) !== "") return false;
  switch (kind) {
    case "skills":
      return Boolean(f.description?.trim()) && Boolean(f.instructions?.trim());
    case "mcp":
      if ([...(f.env ?? []), ...(f.headers ?? [])].some((v) => v.name.trim() === "")) return false;
      return f.transport === "stdio" ? Boolean(f.command?.trim()) : problem(f.url ?? "", RULES.mcpUrl) === "";
    case "variables":
      return problem(f.variable ?? "", RULES.entryVariable) === "" && problem(f.value ?? "", RULES.envValue) === "";
    case "secrets":
      return problem(f.variable ?? "", RULES.entryVariable) === "" && problem(f.value ?? "", RULES.secretValue) === "" && (!isNew || f.value !== "");
    case "registries":
      return problem(f.username?.trim() ?? "", RULES.registryUser) === "" && (!isNew || Boolean(f.value));
    case "artifacts":
      return !isNew || f.file !== null;
  }
}

/** The form as it goes out: only the fields of a server's transport, and lines that say something. */
export function sentEntry(kind: PlaceKind, f: PlaceEntryForm): PlaceEntryForm {
  const name = f.name?.trim() ?? null;
  if (kind === "registries") return { ...f, name, username: f.username?.trim() ?? "" };
  if (kind !== "mcp") return { ...f, name };
  const rows = (all: PlaceEntryForm["env"]) => (all ?? []).map((v) => ({ name: v.name.trim(), value: v.value }));
  if (f.transport === "stdio") return { ...f, name, command: f.command?.trim() ?? "", args: (f.args ?? []).filter((a) => a !== ""), env: rows(f.env), url: null, headers: null };
  return { ...f, name, url: f.url?.trim() ?? "", headers: rows(f.headers), command: null, args: null, env: null };
}

/** "Copy from Mac": at most three words. */
export function copyLabel(): string {
  return thisComputer().replace("This", "Copy from");
}

/** An entry of this computer that can be copied. */
export interface LocalEntry {
  id: string;
  name: string;
  about: string;
  /** Why it can't be copied. */
  off: string | null;
}

export async function localEntries(kind: PlaceKind): Promise<LocalEntry[]> {
  switch (kind) {
    case "skills":
      return (await skillsList()).map((s) => ({ id: s.id, name: s.name, about: s.description, off: null }));
    case "mcp":
      return (await mcpList()).map((s) => ({ id: s.id, name: s.name, about: s.transport.kind === "stdio" ? s.transport.command : s.transport.url, off: null }));
    case "variables":
      return (await storeList("env")).entries.map((e) => ({ id: e.id, name: e.name, about: e.variable, off: null }));
    case "secrets":
      return (await storeList("secret")).entries.map((e) => ({ id: e.id, name: e.name, about: e.variable, off: e.missing ? "Its value is missing" : null }));
    case "registries":
      return (await registryLogins()).map((r) => ({ id: r.registry, name: r.registry, about: r.username, off: null }));
    case "artifacts":
      return (await artifactsList()).map(({ entry }) => ({ id: entry.id, name: entry.name, about: fileSize(entry.size), off: null }));
  }
}
