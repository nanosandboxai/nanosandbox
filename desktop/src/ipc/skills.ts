// Typed wrappers for the skill store, the skill catalog and its sources
// (commands/skills.rs). Only names, descriptions and SKILL.md text travel.
import { call } from "./client";
import { announceSkillsChanged } from "../skills-sync";
import type { AddSkill } from "./bindings/AddSkill";
import type { ApplyResult } from "./bindings/ApplyResult";
import type { EntryPicks } from "./bindings/EntryPicks";
import type { SandboxSkillsView } from "./bindings/SandboxSkillsView";
import type { AddSkillResult } from "./bindings/AddSkillResult";
import type { CatalogList } from "./bindings/CatalogList";
import type { CatalogSourceEntry } from "./bindings/CatalogSourceEntry";
import type { CatalogSourceInput } from "./bindings/CatalogSourceInput";
import type { ImportCandidate } from "./bindings/ImportCandidate";
import type { SkillDeleteResult } from "./bindings/SkillDeleteResult";
import type { SkillDetail } from "./bindings/SkillDetail";
import type { SkillEntry } from "./bindings/SkillEntry";
import type { SkillInput } from "./bindings/SkillInput";
import type { SkillUpdatePreview } from "./bindings/SkillUpdatePreview";

// ── the store ───────────────────────────────────────────────────────────

export function skillsList(): Promise<SkillEntry[]> {
  return call<SkillEntry[]>("skills_list");
}

export function skillGet(id: string): Promise<SkillDetail> {
  return call<SkillDetail>("skill_get", { id });
}

/** Add (`input.id: null`) or edit a skill (an edit of a catalog skill makes it custom). */
export async function skillSave(input: SkillInput): Promise<SkillEntry> {
  const out = await call<SkillEntry>("skill_save", { input });
  announceSkillsChanged(null);
  return out;
}

export async function skillDelete(id: string): Promise<SkillDeleteResult> {
  const out = await call<SkillDeleteResult>("skill_delete", { id });
  announceSkillsChanged(null);
  return out;
}

/** The sandboxes that use skill `id` (picked, or a default they don't exclude): the delete confirm's count. */
export function skillUsage(id: string): Promise<string[]> {
  return call<string[]>("skill_usage", { id });
}

export async function skillSetDefault(id: string, on: boolean): Promise<SkillEntry> {
  const out = await call<SkillEntry>("skill_set_default", { id, on });
  announceSkillsChanged(null);
  return out;
}

/** Download catalog skill `id` again and replace its content. */
export async function skillUpdate(id: string): Promise<SkillEntry> {
  const out = await call<SkillEntry>("skill_update", { id });
  announceSkillsChanged(null);
  return out;
}

/** Catalog skill `id`'s current SKILL.md, fetched without installing it (the Update preview). */
export function skillUpdatePreview(id: string): Promise<SkillUpdatePreview> {
  return call<SkillUpdatePreview>("skill_update_preview", { id });
}

// ── the catalog ─────────────────────────────────────────────────────────

/** The catalog (cached for 24 h; `refresh` fetches it and checks installed catalog skills for updates). */
export function skillsCatalog(refresh: boolean): Promise<CatalogList> {
  return call<CatalogList>("skills_catalog", { refresh });
}

/** Add each item independently: one result per item, in order. */
export async function skillsAdd(items: AddSkill[]): Promise<AddSkillResult[]> {
  const out = await call<AddSkillResult[]>("skills_add", { items });
  if (out.some((r) => r.added)) announceSkillsChanged(null);
  return out;
}

/** The SKILL.md files a file or folder holds. */
export function skillsImportScan(path: string): Promise<ImportCandidate[]> {
  return call<ImportCandidate[]>("skills_import_scan", { path });
}

/** A skill file's fields for the New skill form (nothing is stored). */
export function skillReadFile(path: string): Promise<SkillInput> {
  return call<SkillInput>("skill_read_file", { path });
}

// ── catalog sources ─────────────────────────────────────────────────────

export function skillCatalogs(): Promise<CatalogSourceEntry[]> {
  return call<CatalogSourceEntry[]>("skill_catalogs");
}

/** Add or edit a custom source; its list is fetched once first (a failure saves nothing). */
export function skillCatalogSave(input: CatalogSourceInput): Promise<CatalogSourceEntry> {
  return call<CatalogSourceEntry>("skill_catalog_save", { input });
}

export function skillCatalogSetEnabled(id: string, on: boolean): Promise<CatalogSourceEntry> {
  return call<CatalogSourceEntry>("skill_catalog_set_enabled", { id, on });
}

export function skillCatalogDelete(id: string): Promise<void> {
  return call<void>("skill_catalog_delete", { id });
}

// ── per sandbox ─────────────────────────────────────────────────────────

/** A sandbox's skills for its side panel: what it uses, changes not applied, a restart owed. */
export function sandboxSkillsGet(sandbox: string): Promise<SandboxSkillsView> {
  return call<SandboxSkillsView>("sandbox_skills_get", { sandbox });
}

/**
 * Write `picks` into the sandbox's state folder now; `running` in the
 * result: a restart loads them. `origin` (the copy that applied) is told
 * apart from the other copies of the sandbox's skills, which read it again.
 */
export async function sandboxSkillsApply(sandbox: string, picks: EntryPicks, origin: unknown = null): Promise<ApplyResult> {
  const out = await call<ApplyResult>("sandbox_skills_apply", { sandbox, picks });
  announceSkillsChanged(sandbox, origin);
  return out;
}

/** Save `picks` as the sandbox's skills without writing its files (before a Recreate, which then uses them). */
export async function sandboxSkillsSavePicks(sandbox: string, picks: EntryPicks, origin: unknown = null): Promise<void> {
  await call<null>("sandbox_skills_save_picks", { sandbox, picks });
  announceSkillsChanged(sandbox, origin);
}
