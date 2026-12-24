// Test-only stub data for the Skills page (sketch 5i-5l): the skill store,
// the catalog of two built-in sources and the catalog sources (see
// ipc-stub.ts). Stateful: adds, deletes, defaults and sources stick.
import type { AddSkill } from "../../src/ipc/bindings/AddSkill";
import type { AddSkillResult } from "../../src/ipc/bindings/AddSkillResult";
import type { CatalogItem } from "../../src/ipc/bindings/CatalogItem";
import type { CatalogSourceEntry } from "../../src/ipc/bindings/CatalogSourceEntry";
import type { CatalogSourceInput } from "../../src/ipc/bindings/CatalogSourceInput";
import type { EntryPicks } from "../../src/ipc/bindings/EntryPicks";
import type { SandboxSkillsView } from "../../src/ipc/bindings/SandboxSkillsView";
import type { ImportCandidate } from "../../src/ipc/bindings/ImportCandidate";
import type { SkillEntry } from "../../src/ipc/bindings/SkillEntry";
import type { SkillInput } from "../../src/ipc/bindings/SkillInput";

declare global {
  interface Window {
    /** `skills_add` refuses the skill of this name ("Could not download <name>"). */
    __NSB_SKILL_ADD_FAIL__?: string;
    /** `sandbox_skills_apply` answers that the sandbox is stopped (default: running). */
    __NSB_SKILL_APPLY_STOPPED__?: boolean;
    /** `sandbox_skills_apply` refuses with this message. */
    __NSB_SKILL_APPLY_FAIL__?: string;
    /** `sandbox_skills_get` says the agent can't use skills (an oh-my agent). */
    __NSB_SKILLS_UNSUPPORTED__?: boolean;
    /** `sandbox_skills_get` says the app can't recreate it (an imported sandbox). */
    __NSB_SKILLS_NO_RECREATE__?: boolean;
    /** `skill_usage`: the sandboxes using each skill, by skill name. */
    __NSB_SKILL_USAGE__?: Record<string, string[]>;
    /** A sandbox's skill picks before any Apply (default: none, so only the defaults). */
    __NSB_SKILL_SANDBOX_PICKS__?: EntryPicks;
    /** `sandbox_skills_apply` calls, in order. */
    __NSB_SKILL_APPLIES__?: { sandbox: string; picks: EntryPicks }[];
    /** `sandbox_skills_save_picks` calls, in order. */
    __NSB_SKILL_PICK_SAVES__?: { sandbox: string; picks: EntryPicks }[];
  }
}

/** The catalog skills each source lists (name, description). */
const CATALOG: Record<string, [string, string][]> = {
  acme: [
    ["code-review", "Review a diff for bugs, risky changes and missing tests"],
    ["brainstorming", "Turn a rough idea into a design before coding"]
  ],
  public: [
    ["pdf", "Read, split and fill PDF files"],
    ["docx", "Create and edit Word documents"],
    ["frontend-design", "Distinctive, production-grade web interfaces"]
  ],
  team: [
    ["docx", "Our Word templates and house style"],
    ["onboarding", "Set up a new developer's machine"]
  ]
};

function entry(id: string, name: string, description: string, source: SkillEntry["source"], on = false): SkillEntry {
  return { id, name, description, source, default: on, content_hash: `h-${id}`, changed_ms: 0 };
}

function catalogSource(id: string, name: string, url: string, builtin: boolean): CatalogSourceEntry {
  return { id, name, url, base_url: null, enabled: true, builtin, count: CATALOG[id]?.length ?? 0, last_error: null, fetched_ms: Date.UTC(2026, 11, 13) };
}

const err = (code: string, message: string) => ({ code, message });

export class SkillsStub {
  private skills: SkillEntry[] = [
    entry("0000000000000c01", "code-review", CATALOG.acme[0][1], { kind: "catalog", catalog: "acme", url: null }, true),
    entry("0000000000000c02", "release-notes", "Write release notes from the merged pull requests", { kind: "custom", from: null }, true),
    entry("0000000000000c03", "sql-conventions", "Our SQL conventions for migrations", { kind: "imported", from: "/Users/me/skills/sql/SKILL.md" }),
    entry("0000000000000c04", "k8s-debug", "Find why a pod does not start", { kind: "catalog", catalog: "gone", url: null })
  ];
  private sources: CatalogSourceEntry[] = [
    catalogSource("public", "Public", "https://openskills.space/api/skills", true),
    catalogSource("acme", "Acme", "https://skills.acme.example/index.json", false)
  ];
  private next = 0x100;
  /** Each sandbox's applied picks and whether a restart is owed. */
  private sandboxes = new Map<string, { picks: EntryPicks; restart: boolean }>();

  private id(): string {
    return (this.next++).toString(16).padStart(16, "0");
  }

  private items(): CatalogItem[] {
    return this.sources
      .filter((s) => s.enabled)
      .flatMap((s) =>
        (CATALOG[s.id] ?? []).map(([name, description]) => {
          const installed = this.skills.find((e) => e.name === name);
          return {
            name,
            description,
            tags: [],
            source_id: s.id,
            source_name: s.name,
            installed_id: installed?.id ?? null,
            update_available: installed?.id === "0000000000000c01" && s.id === "acme"
          };
        })
      );
  }

  private add(item: AddSkill): AddSkillResult {
    const key = item.kind === "catalog" ? `catalog:${item.source === null ? "" : `${item.source}/`}${item.name}` : item.kind === "file" ? `file:${item.path}` : `installed:${item.id}`;
    const name = item.kind === "catalog" ? item.name : item.kind === "file" ? (item.path.split("/").at(-2) ?? "skill") : "";
    if (item.kind === "installed") return { key, ok: this.skills.find((s) => s.id === item.id) ?? null, error: null, added: false };
    if (window.__NSB_SKILL_ADD_FAIL__ === name) return { key, ok: null, error: `Could not download ${name}`, added: false };
    if (this.skills.some((s) => s.name === name)) return { key, ok: null, error: `Already installed: ${name}`, added: false };
    const description = item.kind === "catalog" ? (CATALOG[item.source ?? ""]?.find(([n]) => n === name)?.[1] ?? "") : `Imported from ${item.path}`;
    const source: SkillEntry["source"] = item.kind === "catalog" ? { kind: "catalog", catalog: item.source ?? "public", url: null } : { kind: "imported", from: item.path };
    const ok = entry(this.id(), name, description, source);
    this.skills = [...this.skills, ok];
    return { key, ok, error: null, added: true };
  }

  private scan(path: string): ImportCandidate[] {
    return [
      { path: `${path}/sql-style/SKILL.md`, name: "sql-style", error: null },
      { path: `${path}/broken/SKILL.md`, name: "broken", error: "SKILL.md has no frontmatter" }
    ];
  }

  private save(input: SkillInput): SkillEntry {
    if (this.skills.some((s) => s.name === input.name && s.id !== input.id)) throw err("Conflict", `${input.name} exists`);
    const was = this.skills.find((s) => s.id === input.id);
    const source: SkillEntry["source"] = was ? (was.source.kind === "catalog" ? { kind: "custom", from: was.source.url } : was.source) : { kind: "custom", from: null };
    const next = entry(was?.id ?? this.id(), input.name, input.description, source, input.default);
    this.skills = was ? this.skills.map((s) => (s.id === was.id ? next : s)) : [...this.skills, next];
    return next;
  }

  private saveCatalog(input: CatalogSourceInput): CatalogSourceEntry {
    if (!/^https:\/\//.test(input.url) && !/^http:\/\/(localhost|127\.0\.0\.1)/.test(input.url)) throw err("Conflict", "URL: Use an https:// address (http:// only for localhost)");
    if (input.url.includes("unreachable")) throw err("Conflict", `Could not fetch ${input.url}: connection refused`);
    const id = input.name.toLowerCase().includes("team") ? "team" : this.id();
    const added: CatalogSourceEntry = { ...catalogSource(id, input.name, input.url, false), count: CATALOG[id]?.length ?? 0 };
    this.sources = [...this.sources, added];
    return added;
  }

  private sandboxView(sandbox: string): SandboxSkillsView {
    const mine = this.sandboxes.get(sandbox) ?? { picks: window.__NSB_SKILL_SANDBOX_PICKS__ ?? { picked: [], excluded: [] }, restart: false };
    const effective = this.skills.filter((s) => mine.picks.picked.includes(s.id) || (s.default && !mine.picks.excluded.includes(s.id)));
    return { sandbox, managed: true, supported: window.__NSB_SKILLS_UNSUPPORTED__ !== true, effective, picks: mine.picks, pending_changes: 0, pending_ids: [], restart_pending: mine.restart, readonly_files: [], can_recreate: window.__NSB_SKILLS_NO_RECREATE__ !== true };
  }

  private applySkills(sandbox: string, picks: EntryPicks): { written: number; removed: number; running: boolean } {
    (window.__NSB_SKILL_APPLIES__ ??= []).push({ sandbox, picks });
    if (window.__NSB_SKILL_APPLY_FAIL__) throw err("Conflict", window.__NSB_SKILL_APPLY_FAIL__);
    const running = window.__NSB_SKILL_APPLY_STOPPED__ !== true;
    this.sandboxes.set(sandbox, { picks, restart: running });
    return { written: 1, removed: 0, running };
  }

  /** `sandbox` (re)started: it loads its applied skills. */
  started(sandbox: string): void {
    const mine = this.sandboxes.get(sandbox);
    if (mine) this.sandboxes.set(sandbox, { ...mine, restart: false });
  }

  /** Answer this module's commands; `undefined` for any other. */
  handle(cmd: string, args: Record<string, unknown>): unknown {
    switch (cmd) {
      case "skills_list":
        return this.skills;
      case "skill_get": {
        const s = this.skills.find((e) => e.id === args.id);
        if (!s) throw err("NotFound", `skill ${String(args.id)} no longer exists`);
        return { entry: s, body: `# ${s.name}\n\n${s.description}.\n`, when_to_use: "", allowed_tools: [], paths: [] };
      }
      case "skill_save":
        return this.save(args.input as SkillInput);
      case "skill_usage":
        return window.__NSB_SKILL_USAGE__?.[this.skills.find((s) => s.id === args.id)?.name ?? ""] ?? [];
      case "skill_delete":
        this.skills = this.skills.filter((s) => s.id !== args.id);
        return { sandboxes_updated: [], sandboxes_unreadable: [] };
      case "skill_set_default": {
        this.skills = this.skills.map((s) => (s.id === args.id ? { ...s, default: args.on === true } : s));
        return this.skills.find((s) => s.id === args.id);
      }
      case "skill_update_preview": {
        const s = this.skills.find((e) => e.id === args.id);
        if (!s || s.source.kind !== "catalog") throw err("Conflict", `${s?.name ?? String(args.id)} is not from a catalog`);
        return { body: `---\nname: ${s.name}\ndescription: ${s.description}\n---\n# ${s.name}\n\nVersion 2: also checks the tests.\n`, content_hash: `${s.content_hash}-2` };
      }
      case "skill_update": {
        const s = this.skills.find((e) => e.id === args.id);
        if (!s) throw err("NotFound", `skill ${String(args.id)} no longer exists`);
        const next = { ...s, content_hash: `${s.content_hash}-2` };
        this.skills = this.skills.map((e) => (e.id === s.id ? next : e));
        return next;
      }
      case "skills_catalog":
        return { items: this.items(), fetched_ms: Date.UTC(2026, 11, 13), offline: false };
      case "skills_add":
        return (args.items as AddSkill[]).map((i) => this.add(i));
      case "skill_read_file":
        return {
          id: null,
          name: "notes",
          description: "Notes from a file",
          when_to_use: "",
          allowed_tools: ["Read"],
          paths: [],
          body: "# Notes\n\nFrom a file.",
          default: false
        };
      case "skills_import_scan":
        return this.scan(String(args.path));
      case "skill_catalogs":
        return this.sources;
      case "skill_catalog_save":
        return this.saveCatalog(args.input as CatalogSourceInput);
      case "skill_catalog_set_enabled": {
        this.sources = this.sources.map((s) => (s.id === args.id ? { ...s, enabled: args.on === true } : s));
        return this.sources.find((s) => s.id === args.id);
      }
      case "sandbox_skills_get":
        return this.sandboxView(String(args.sandbox));
      case "sandbox_skills_apply":
        return this.applySkills(String(args.sandbox), args.picks as EntryPicks);
      case "sandbox_skills_save_picks": {
        const sandbox = String(args.sandbox);
        const picks = args.picks as EntryPicks;
        (window.__NSB_SKILL_PICK_SAVES__ ??= []).push({ sandbox, picks });
        this.sandboxes.set(sandbox, { picks, restart: this.sandboxes.get(sandbox)?.restart ?? false });
        return null;
      }
      case "skill_catalog_delete":
        this.sources = this.sources.filter((s) => s.id !== args.id);
        return null;
      default:
        return undefined;
    }
  }
}
