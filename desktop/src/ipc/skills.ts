// Typed wrappers for the skill store, the skill catalog and its sources
// (commands/skills.rs). Only names, descriptions and SKILL.md text travel.
import { call } from "./client";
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
export function skillSave(input: SkillInput): Promise<SkillEntry> {
  return call<SkillEntry>("skill_save", { input });
}

export function skillDelete(id: string): Promise<SkillDeleteResult> {
  return call<SkillDeleteResult>("skill_delete", { id });
}

/** The sandboxes that use skill `id` (picked, or a default they don't exclude): the delete confirm's count. */
export function skillUsage(id: string): Promise<string[]> {
  return call<string[]>("skill_usage", { id });
}

export function skillSetDefault(id: string, on: boolean): Promise<SkillEntry> {
  return call<SkillEntry>("skill_set_default", { id, on });
}

/** Download catalog skill `id` again and replace its content. */
export function skillUpdate(id: string): Promise<SkillEntry> {
  return call<SkillEntry>("skill_update", { id });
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
export function skillsAdd(items: AddSkill[]): Promise<AddSkillResult[]> {
  return call<AddSkillResult[]>("skills_add", { items });
}

/** The SKILL.md files a file or folder holds. */
export function skillsImportScan(path: string): Promise<ImportCandidate[]> {
  return call<ImportCandidate[]>("skills_import_scan", { path });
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

/** Write `picks` into the sandbox's state folder now; `running` in the result: a restart loads them. */
export function sandboxSkillsApply(sandbox: string, picks: EntryPicks): Promise<ApplyResult> {
  return call<ApplyResult>("sandbox_skills_apply", { sandbox, picks });
}
