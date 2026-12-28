// The Skills page's pure rules: source chips, the Add skills sheet's
// labels and keys, its one result notification, and the editor's change
// check (sketch 5i-5l; docs/superpowers/specs/2026-12-14-skills-store-design.md).
import { count, listNames, type Noun } from "./bulk";
import type { NotifyOptions } from "./notices";
import type { AddSkill } from "./ipc/bindings/AddSkill";
import type { AddSkillResult } from "./ipc/bindings/AddSkillResult";
import type { CatalogItem } from "./ipc/bindings/CatalogItem";
import type { CatalogSourceEntry } from "./ipc/bindings/CatalogSourceEntry";
import type { SkillEntry } from "./ipc/bindings/SkillEntry";
import type { SkillInput } from "./ipc/bindings/SkillInput";

export const SKILL: Noun = ["skill", "skills"];

/** Who reported a skills notification. */
export const SKILLS_SOURCE = "skills";

/** The Add skills sheet's button: "Add skill", "Add 3 skills" ("Add skills", off, at 0). */
export function addLabel(n: number): string {
  if (n === 1) return "Add skill";
  return n === 0 ? "Add skills" : `Add ${n} skills`;
}

/** A skill's Source chip: the catalog's name, "Source removed", "Custom" or "Imported". */
export interface SourceChip {
  label: string;
  /** The skill's catalog source is gone (it gets no updates). */
  removed: boolean;
}

/** `catalogs` null: not read yet (the chip shows the source id meanwhile). */
export function sourceChip(entry: SkillEntry, catalogs: readonly CatalogSourceEntry[] | null): SourceChip {
  const s = entry.source;
  if (s.kind === "custom") return { label: "Custom", removed: false };
  if (s.kind === "imported") return { label: "Imported", removed: false };
  if (catalogs === null) return { label: s.catalog, removed: false };
  const found = catalogs.find((c) => c.id === s.catalog);
  return found ? { label: found.name, removed: false } : { label: "Source removed", removed: true };
}

/** The sheet's key of a catalog row (one per source: the same name in two sources is two rows), as `skills_add` answers it. */
export function catalogKey(item: CatalogItem): string {
  return `catalog:${item.source_id}/${item.name}`;
}

/** The sheet's key of an import candidate. */
export function fileKey(path: string): string {
  return `file:${path}`;
}

/** The sheet's key of an installed skill. */
export function installedKey(id: string): string {
  return `installed:${id}`;
}

/** The `skills_add` item of a sheet key. */
export function addItem(key: string): AddSkill {
  if (key.startsWith("file:")) return { kind: "file", path: key.slice(5) };
  if (key.startsWith("installed:")) return { kind: "installed", id: key.slice(10) };
  const rest = key.slice("catalog:".length);
  const slash = rest.indexOf("/");
  return slash < 0 ? { kind: "catalog", name: rest, source: null } : { kind: "catalog", name: rest.slice(slash + 1), source: rest.slice(0, slash) };
}

/**
 * The one notification for an Add: "Added 3 skills" ("Picked 3 skills" from
 * a sandbox's picker, `verb`); a warning naming each failed skill and why
 * when some failed; an error when none was added. `nameOf` turns a result
 * key into the skill's name.
 */
export function addNotice(results: readonly AddSkillResult[], nameOf: (key: string) => string, verb: "Added" | "Picked" = "Added"): NotifyOptions {
  const ok = results.filter((r) => r.ok !== null);
  const failed = results.filter((r) => r.ok === null);
  if (failed.length === 0) return { tone: "success", title: `${verb} ${count(ok.length, SKILL)}`, source: SKILLS_SOURCE };
  const names = failed.map((r) => nameOf(r.key));
  const detail = failed.map((r, i) => `${names[i]}: ${r.error ?? "not added"}`).join(". ");
  const raw = failed.map((r) => `${r.key}: ${r.error ?? ""}`).join("\n");
  if (ok.length === 0) return { tone: "error", title: `Could not add ${listNames(names)}`, detail, raw, source: SKILLS_SOURCE };
  return { tone: "warning", title: `${verb} ${count(ok.length, SKILL)}, could not add ${listNames(names)}`, detail, raw, source: SKILLS_SOURCE };
}

/** "Read, Grep" / "Read,Grep" → ["Read", "Grep"] (blanks dropped). */
export function splitList(v: string): string[] {
  return v
    .split(",")
    .map((s) => s.trim())
    .filter((s) => s !== "");
}

/** ["Read", "Grep"] → "Read, Grep". */
export function joinList(v: readonly string[]): string {
  return v.join(", ");
}

/** Whether saving `next` would change `was` (the editor saves nothing otherwise). */
export function inputChanged(was: SkillInput, next: SkillInput): boolean {
  const same = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((x, i) => x === b[i]);
  return (
    was.name !== next.name ||
    was.description !== next.description ||
    was.when_to_use !== next.when_to_use ||
    was.body !== next.body ||
    was.default !== next.default ||
    !same(was.allowed_tools, next.allowed_tools) ||
    !same(was.paths, next.paths)
  );
}

/** "Catalog from 1 Dec 2026 — offline" (the cached list is shown below it). */
export function offlineNote(fetchedMs: number): string {
  if (fetchedMs <= 0) return "Catalog not fetched yet — offline";
  const date = new Date(fetchedMs).toLocaleDateString(undefined, { day: "numeric", month: "short", year: "numeric" });
  return `Catalog from ${date} — offline`;
}

/** "Catalog Team added — 12 skills". */
export function catalogAddedTitle(entry: CatalogSourceEntry): string {
  return `Catalog ${entry.name} added — ${count(entry.count ?? 0, SKILL)}`;
}

/** A catalog source row's status: "12 skills", its last error, or "Not fetched yet". */
export function catalogStatus(entry: CatalogSourceEntry): { text: string; error: boolean } {
  if (entry.last_error) return { text: entry.last_error, error: true };
  if (entry.count === null) return { text: "Not fetched yet", error: false };
  return { text: count(entry.count, SKILL), error: false };
}
