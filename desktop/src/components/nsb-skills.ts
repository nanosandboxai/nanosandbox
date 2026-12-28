import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { notify, type NotifyOptions } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { skillCatalogs, skillDelete, skillSetDefault, skillUsage, skillUpdate, skillUpdatePreview, skillsCatalog, skillsList } from "../ipc/skills";
import type { SkillUpdatePreview } from "../ipc/bindings/SkillUpdatePreview";
import type { CatalogItem } from "../ipc/bindings/CatalogItem";
import type { CatalogList } from "../ipc/bindings/CatalogList";
import type { CatalogSourceEntry } from "../ipc/bindings/CatalogSourceEntry";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import type { SkillDeleteResult } from "../ipc/bindings/SkillDeleteResult";
import { DELETE_AND_RESTART, DELETE_ONLY, USAGE_UNKNOWN, applyAndRestart, deleteAndRestartNotice, usedDeleteBody, usersEnds } from "../store-restart";
import { restartEnds } from "../sandboxes";
import { bulkNotice, count, keepShown, runBulk, shortList } from "../bulk";
import { SKILL, SKILLS_SOURCE, sourceChip } from "../skills";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/chip";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/icon-button";
import "@nanosandbox/ui/progress";
import "@nanosandbox/ui/switch";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import { drawerStyles } from "./drawer.styles";
import { BAR_ICONS, barIcon, barIconStyles } from "./icons";
import { bulkStyles, renderHeadBox, renderRowBox, renderSelectBar, rowKeydown, tableKeydown } from "./bulk-select";
import { CONFIRM_IDLE, failedTitle, renderConfirmDialog, runStaying, type Confirm, type ConfirmRun } from "./confirm-dialog";
import "./nsb-skill-add-sheet";
import type { NsbSkillAddSheet } from "./nsb-skill-add-sheet";
import "./nsb-skill-catalogs";
import type { NsbSkillCatalogs } from "./nsb-skill-catalogs";
import "./nsb-skill-dialog";
import type { NsbSkillDialog } from "./nsb-skill-dialog";

/** Column widths (%) of the sketch's Skills table (5i): checkbox, Name, Description, Source, Default, actions. */
export const SKILL_COLUMNS = [2.5, 20, 37.5, 14, 8, 18] as const;

/** What the empty Skills page says. */
export const SKILLS_EMPTY = "No skills yet. A skill is a SKILL.md an agent reads when a task matches it. Add some from a catalog or a file, or write one.";

/** "5 skills · 2 default" (page subtitle). */
export function skillsSummary(skills: readonly SkillEntry[]): string {
  return `${count(skills.length, SKILL)} · ${skills.filter((s) => s.default).length} default`;
}

/** The catalog item an installed catalog skill came from (by name and source). */
function catalogItemOf(skill: SkillEntry, items: readonly CatalogItem[]): CatalogItem | undefined {
  const s = skill.source;
  if (s.kind !== "catalog") return undefined;
  return items.find((i) => i.installed_id === skill.id && i.source_id === s.catalog);
}

/**
 * Skills (sketch 5i): the skill store in a table — checkbox, Name,
 * Description, Source (the catalog's name, Custom, Imported, or "Source
 * removed" when its catalog is gone), Default (a switch that saves at once;
 * a refusal is notified and the switch goes back), then **Update** (when the
 * last Refresh found a newer catalog version: the new SKILL.md from
 * `skill_update_preview`, then `skill_update` replaces it on confirm), Edit (`nsb-skill-dialog`) and Delete (danger confirm) — with
 * bulk delete. Toolbar: Refresh (fetches every enabled catalog and checks
 * for updates; a spinner while it runs), Catalogs (`nsb-skill-catalogs`),
 * New skill and Add skills (`nsb-skill-add-sheet`). Every result is a
 * notification.
 */
export class NsbSkills extends LitElement {
  static properties = {
    skills: { state: true },
    catalogs: { state: true },
    catalog: { state: true },
    loaded: { state: true },
    error: { state: true },
    picked: { state: true },
    confirm: { state: true },
    confirmRun: { state: true },
    switching: { state: true },
    refreshing: { state: true },
    updating: { state: true },
    preview: { state: true },
    updateBusy: { state: true }
  };

  skills: SkillEntry[] = [];
  /** The catalog sources (null: not read; chips show the source id). */
  catalogs: CatalogSourceEntry[] | null = null;
  /** The catalog as last read (its update flags come from the last Refresh). */
  catalog: CatalogList | null = null;
  loaded = false;
  error: string | null = null;
  picked: string[] = [];
  confirm: Confirm | null = null;
  /** Delete and restart's progress or error while its confirm stays open. */
  confirmRun: ConfirmRun = CONFIRM_IDLE;
  switching: string[] = [];
  /** A Refresh is running. */
  refreshing = false;
  /** The skill whose Update preview is open. */
  updating: SkillEntry | null = null;
  /** The new version of {@link updating} (null while it is fetched). */
  preview: SkillUpdatePreview | null = null;
  updateBusy = false;

  static styles = css`
    ${boxSizing}
    ${drawerStyles}
    ${bulkStyles}
    ${barIconStyles}
    :host {
      display: flex;
      flex-direction: column;
      min-height: 0;
      min-width: 0;
      flex: 1;
      align-self: stretch;
      justify-self: stretch;
      position: relative;
    }
    .pagehead {
      display: flex;
      align-items: center;
      gap: 10px;
      padding: 14px 16px 10px;
    }
    h2 {
      margin: 0;
      font-size: 16px;
      font-weight: 600;
    }
    .sub {
      color: var(--text-muted);
      font-size: 12px;
    }
    .pagehead .r {
      margin-left: auto;
      display: flex;
      align-items: center;
      gap: 8px;
    }
    .notice {
      margin: 0 16px 10px;
    }
    .tablewrap {
      flex: 1;
      overflow: auto;
      padding: 0 4px;
      min-height: 0;
    }
    table {
      table-layout: fixed;
    }
    td:nth-child(n + 2):nth-child(-n + 4) {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    td.name {
      font: 12px var(--mono);
    }
    td.desc {
      color: var(--text-subtle);
    }
    .rowact {
      gap: 2px;
    }
    .rowact nsb-chip {
      margin-right: 4px;
    }
    .blank {
      padding: 56px 16px;
      text-align: center;
      color: var(--text-muted);
      font-size: 12.5px;
    }
    .blank p {
      margin: 0 auto 14px;
      max-width: 440px;
    }
    .blank .acts {
      display: inline-flex;
      gap: 8px;
    }
    .preview {
      display: flex;
      flex-direction: column;
      gap: 6px;
      font-size: 12.5px;
      color: var(--text-subtle);
    }
    .preview .lbl {
      font-size: 11.5px;
      color: var(--text-muted);
    }
    .preview pre.body {
      margin: 0;
      max-height: 320px;
      overflow: auto;
      padding: 8px 10px;
      border: 1px solid var(--border-subtle);
      border-radius: 6px;
      background: var(--bg-input);
      font: 11.5px/1.5 var(--mono);
      color: var(--text);
      white-space: pre-wrap;
      word-break: break-word;
    }
    .preview .loading {
      display: flex;
      justify-content: center;
      padding: 24px 0;
    }
  `;

  connectedCallback(): void {
    super.connectedCallback();
    void this.load();
  }

  protected willUpdate(changed: Map<PropertyKey, unknown>): void {
    if (changed.has("skills") || changed.has("picked")) this.picked = keepShown(this.picked, this.skills.map((s) => s.id));
  }

  /** Read the store and the sources; then the catalog (its cache) for the Update chips, in the background. */
  async load(): Promise<void> {
    try {
      const [skills, catalogs] = await Promise.all([skillsList(), skillCatalogs().catch(() => null)]);
      this.skills = skills;
      if (catalogs !== null) this.catalogs = catalogs;
      this.error = null;
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.loaded = true;
    }
    if (this.catalog === null) void this.readCatalog(false);
  }

  private async readCatalog(refresh: boolean): Promise<CatalogList | null> {
    try {
      this.catalog = await skillsCatalog(refresh);
      return this.catalog;
    } catch (err) {
      if (refresh) throw err;
      return null;
    }
  }

  /** Fetch every enabled catalog and check installed catalog skills for updates. */
  async refresh(): Promise<void> {
    if (this.refreshing) return;
    this.refreshing = true;
    try {
      const list = await this.readCatalog(true);
      this.skills = await skillsList();
      const updates = this.skills.filter((s) => this.updateAvailable(s)).length;
      if (list?.offline) {
        notify({ tone: "warning", title: "Some catalogs could not be reached", detail: "Their skills are from the last good fetch. Catalogs shows which.", source: SKILLS_SOURCE });
      } else {
        notify({ tone: "success", title: updates === 0 ? "Catalogs refreshed" : `Catalogs refreshed — ${count(updates, ["update", "updates"])} available`, source: SKILLS_SOURCE });
      }
    } catch (err) {
      notifyError("Could not refresh the catalogs", err, { source: SKILLS_SOURCE });
    } finally {
      this.refreshing = false;
    }
  }

  private updateAvailable(skill: SkillEntry): boolean {
    return catalogItemOf(skill, this.catalog?.items ?? [])?.update_available === true;
  }

  private addSheet(): NsbSkillAddSheet | null {
    return this.renderRoot.querySelector<NsbSkillAddSheet>("nsb-skill-add-sheet");
  }

  private editor(): NsbSkillDialog | null {
    return this.renderRoot.querySelector<NsbSkillDialog>("nsb-skill-dialog");
  }

  /** Open Add skills. */
  openAdd(): void {
    void this.addSheet()?.show();
  }

  /** Open the editor on a new skill. */
  openNew(): void {
    this.editor()?.openNew();
  }

  /** Open the editor on `skill`. */
  openEdit(skill: SkillEntry): void {
    void this.editor()?.openEdit(skill.id);
  }

  /** Open Catalogs. */
  openCatalogs(): void {
    void this.renderRoot.querySelector<NsbSkillCatalogs>("nsb-skill-catalogs")?.show();
  }

  /** The Default switch: saved at once; a refusal is notified and the switch goes back. */
  async setDefault(skill: SkillEntry, on: boolean): Promise<void> {
    this.switching = [...this.switching, skill.id];
    try {
      const next = await skillSetDefault(skill.id, on);
      this.skills = this.skills.map((s) => (s.id === skill.id ? next : s));
    } catch (err) {
      notifyError(on ? `Could not make ${skill.name} a default` : `Could not turn off ${skill.name}'s default`, err, { source: SKILLS_SOURCE });
      this.requestUpdate();
    } finally {
      this.switching = this.switching.filter((id) => id !== skill.id);
    }
  }

  /** Open Update on `skill` and fetch its new version (not installed); a failure is notified. */
  async openUpdate(skill: SkillEntry): Promise<void> {
    this.updating = skill;
    this.preview = null;
    try {
      const preview = await skillUpdatePreview(skill.id);
      if (this.updating?.id === skill.id) this.preview = preview;
    } catch (err) {
      if (this.updating?.id === skill.id) this.updating = null;
      notifyError(`Could not read the new version of ${skill.name}`, err, { source: SKILLS_SOURCE });
    }
  }

  /** Replace `skill` with the catalog's version (after the preview). */
  async applyUpdate(): Promise<void> {
    const skill = this.updating;
    if (!skill || this.updateBusy || this.preview === null) return;
    this.updateBusy = true;
    try {
      const next = await skillUpdate(skill.id);
      this.skills = this.skills.map((s) => (s.id === skill.id ? next : s));
      this.updating = null;
      notify({ tone: "success", title: `${skill.name} updated`, source: SKILLS_SOURCE });
      void this.readCatalog(false);
    } catch (err) {
      this.updating = null;
      notifyError(`Could not update ${skill.name}`, err, { source: SKILLS_SOURCE });
    } finally {
      this.updateBusy = false;
    }
  }

  /**
   * Delete one skill, after the danger confirm. When sandboxes use it the
   * confirm names them and offers **Delete and restart** (the dialog stays
   * open and busy while it applies each and restarts the running ones,
   * `store-restart.ts`) or **Delete** (each shows the change as not applied
   * in its panel until its next Apply). When the usage can't be read it
   * says so and keeps the single Delete.
   */
  async requestDelete(skill: SkillEntry): Promise<void> {
    const users = await skillUsage(skill.id).catch(() => null);
    const remove = async (): Promise<SkillDeleteResult> => {
      const result = await skillDelete(skill.id);
      this.skills = this.skills.filter((s) => s.id !== skill.id);
      return result;
    };
    const deleted = (result: SkillDeleteResult): NotifyOptions => {
      const skipped = result.sandboxes_unreadable;
      return skipped.length === 0
        ? { tone: "success", title: `${skill.name} deleted`, source: SKILLS_SOURCE }
        : {
            tone: "warning",
            title: `${skill.name} deleted`,
            detail: `The skills of ${shortList(skipped)} could not be updated: their saved skills file can't be read.`,
            source: SKILLS_SOURCE
          };
    };
    const title = `Delete ${skill.name}?`;
    if (users === null || users.length === 0) {
      this.confirm = {
        title,
        body: `Removes ${skill.name} from the store and from the sandboxes that chose it. Running sandboxes keep its files until their skills are applied.${users === null ? ` ${USAGE_UNKNOWN}` : ""}`,
        label: "Delete",
        run: async () => void notify(deleted(await remove()))
      };
      return;
    }
    const ends = await usersEnds(users);
    this.confirm = {
      title,
      body: `${usedDeleteBody(skill.name, users)}${restartEnds(ends)}`,
      ends,
      label: DELETE_AND_RESTART,
      stay: true,
      run: async (progress = () => undefined) => {
        progress(`Deleting ${skill.name}`);
        const base = deleted(await remove());
        notify(deleteAndRestartNotice(base, await applyAndRestart("skills", users, progress)));
      },
      alt: { label: DELETE_ONLY, run: async () => void notify(deleted(await remove())) }
    };
  }

  private readonly setPicked = (next: string[]): void => {
    this.picked = next;
  };

  /**
   * Confirm (naming the sandboxes that use any of them, each once, when it
   * can tell), then delete every ticked skill one by one. With
   * **Delete and restart** only the sandboxes that used a skill actually
   * removed are applied and restarted; one notification says how both went.
   */
  async requestBulkDelete(): Promise<void> {
    const skills = this.skills.filter((s) => this.picked.includes(s.id));
    if (skills.length === 0) return;
    // Each skill's users (null: its usage could not be read).
    const usage = new Map<string, string[] | null>();
    for (const s of skills) usage.set(s.name, await skillUsage(s.id).catch(() => null));
    const users = new Set([...usage.values()].flatMap((u) => u ?? []));
    const unknown = [...usage.values()].some((u) => u === null);
    const names = shortList(skills.map((s) => s.name));
    const remove = async () => {
      this.picked = [];
      const report = await runBulk(
        skills.map((s) => ({ label: s.name, item: s, skip: null })),
        async (s) => {
          await skillDelete(s.id);
        }
      );
      await this.load();
      return report;
    };
    const title = `Delete ${count(skills.length, SKILL)}?`;
    if (users.size === 0) {
      this.confirm = {
        title,
        body: `Removes ${names} from the store and from the sandboxes that chose them.${unknown ? ` ${USAGE_UNKNOWN}` : ""}`,
        label: "Delete",
        run: async () => void notify(bulkNotice(await remove(), SKILL, SKILLS_SOURCE))
      };
      return;
    }
    const ends = await usersEnds([...users]);
    this.confirm = {
      title,
      body: `${usedDeleteBody(names, [...users])}${unknown ? ` ${USAGE_UNKNOWN}` : ""}${restartEnds(ends)}`,
      ends,
      label: DELETE_AND_RESTART,
      stay: true,
      run: async (progress = () => undefined) => {
        progress(`Deleting ${names}`);
        const report = await remove();
        // Only the sandboxes that used a skill that is gone now.
        const affected = [...new Set(report.removed.flatMap((name) => usage.get(name) ?? []))];
        notify(deleteAndRestartNotice(bulkNotice(report, SKILL, SKILLS_SOURCE), await applyAndRestart("skills", affected, progress)));
      },
      alt: { label: DELETE_ONLY, run: async () => void notify(bulkNotice(await remove(), SKILL, SKILLS_SOURCE)) }
    };
  }

  private confirmClosed(ok: boolean, value: string): void {
    if (ok || value === "alt") {
      void this.confirmed(value === "alt");
      return;
    }
    this.confirm = null;
    this.confirmRun = CONFIRM_IDLE;
  }

  /** The confirm's OK (`alt`: its second action, e.g. Delete without the restart). */
  private async confirmed(alt = false): Promise<void> {
    const c = this.confirm;
    if (!c) return;
    // Delete and restart: the dialog stays open and busy, its error stays in it.
    if (c.stay && !alt) {
      if (this.confirmRun.busy !== null) return;
      if (await runStaying(c, (st) => (this.confirmRun = st))) this.confirm = null;
      else await this.load();
      return;
    }
    this.confirm = null;
    try {
      await (alt && c.alt ? c.alt.run() : c.run());
    } catch (err) {
      notifyError(failedTitle(c), err, { source: SKILLS_SOURCE });
      await this.load();
    }
  }

  private renderActions() {
    return html`<nsb-button variant="ghost" class="refresh" ?loading=${this.refreshing} ?disabled=${this.refreshing} @click=${() => void this.refresh()}
        ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.refresh}</svg>${this.refreshing ? "Refreshing…" : "Refresh"}</nsb-button
      >
      <nsb-button class="catalogs" @click=${() => this.openCatalogs()}>Catalogs</nsb-button>
      <nsb-button class="new" @click=${() => this.openNew()}>New skill</nsb-button>
      <nsb-button class="add" @click=${() => this.openAdd()}
        ><svg slot="icon" class="i" viewBox="0 0 16 16" aria-hidden="true">${BAR_ICONS.plus}</svg>Add skills</nsb-button
      >`;
  }

  private renderRow(s: SkillEntry) {
    const chip = sourceChip(s, this.catalogs);
    return html`<tr class="pickable ${this.picked.includes(s.id) ? "picked" : ""}" tabindex="0" @keydown=${(ev: KeyboardEvent) => rowKeydown(ev, s.id, this.picked, this.setPicked)}>
      <td class="pk">${renderRowBox(s.id, s.name, this.picked, this.setPicked)}</td>
      <td class="name" title=${s.name}>${s.name}</td>
      <td class="desc" title=${s.description}>${s.description}</td>
      <td class="src"><nsb-chip tone=${chip.removed ? "warn" : "neutral"} title=${chip.removed ? "Its catalog was removed: it gets no updates" : ""}>${chip.label}</nsb-chip></td>
      <td>
        <nsb-switch
          label="Default for ${s.name}"
          .checked=${live(s.default)}
          ?disabled=${this.switching.includes(s.id)}
          @change=${(ev: Event) => void this.setDefault(s, (ev.currentTarget as NsbSwitch).checked)}
        ></nsb-switch>
      </td>
      <td>
        <span class="rowact">
          ${this.updateAvailable(s)
            ? html`<nsb-chip class="update" tone="info" interactive haspopup="dialog" title="A newer version is in the catalog" @click=${() => void this.openUpdate(s)}>Update</nsb-chip>`
            : nothing}
          <nsb-icon-button label="Edit ${s.name}" @click=${() => this.openEdit(s)}>${barIcon("edit")}</nsb-icon-button>
          <nsb-icon-button label="Delete ${s.name}" @click=${() => void this.requestDelete(s)}>${barIcon("x")}</nsb-icon-button>
        </span>
      </td>
    </tr>`;
  }

  private renderBody() {
    if (!this.loaded || this.error !== null) return nothing;
    if (this.skills.length === 0) {
      return html`<div class="blank">
        <p>${SKILLS_EMPTY}</p>
        <span class="acts">${this.renderActions()}</span>
      </div>`;
    }
    const ids = this.skills.map((s) => s.id);
    return html`<table aria-label="Skills" @keydown=${(ev: KeyboardEvent) => tableKeydown(ev, ids, this.setPicked)}>
      <colgroup>${SKILL_COLUMNS.map((w) => html`<col style="width:${w}%" />`)}</colgroup>
      <thead>
        <tr><th class="pk">${renderHeadBox(ids, this.picked, this.setPicked, "skills")}</th><th>Name</th><th>Description</th><th>Source</th><th>Default</th><th></th></tr>
      </thead>
      <tbody>
        ${this.skills.map((s) => this.renderRow(s))}
      </tbody>
    </table>`;
  }

  private renderUpdate() {
    const s = this.updating;
    const chip = s ? sourceChip(s, this.catalogs) : null;
    return html`<nsb-dialog class="update" heading=${s ? `Update ${s.name}?` : ""} ?persistent=${this.updateBusy} .open=${live(s !== null)} @close=${(e: Event) => e.target === e.currentTarget && !this.updateBusy && (this.updating = null)}>
      Replaces your copy with the version in ${chip?.label ?? "the catalog"}. Sandboxes that use it load it when their skills are applied.
      <div slot="body" class="preview">
        <span class="lbl">New SKILL.md</span>
        ${this.preview === null
          ? html`<div class="loading"><nsb-progress circular size="16" label="Fetching the new version"></nsb-progress></div>`
          : html`<pre class="body" tabindex="0" aria-label="New SKILL.md">${this.preview.body}</pre>`}
      </div>
      <nsb-button slot="actions" data-close="cancel" ?disabled=${this.updateBusy}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" class="confirm-update" ?loading=${this.updateBusy} ?disabled=${this.preview === null} @click=${() => void this.applyUpdate()}>Update</nsb-button>
    </nsb-dialog>`;
  }

  render() {
    const read = this.loaded && this.error === null;
    return html`
      <div class="pagehead">
        <h2>Skills</h2>
        ${read ? html`<span class="sub">${skillsSummary(this.skills)}</span>` : nothing}
        <div class="r">
          ${read ? renderSelectBar(this.picked.length, () => void this.requestBulkDelete(), () => (this.picked = [])) : nothing}
          ${read && this.skills.length > 0 ? this.renderActions() : nothing}
        </div>
      </div>
      ${this.error !== null ? html`<div class="notice" role="alert">Could not load the skills: ${this.error}</div>` : nothing}
      <div class="tablewrap">${this.renderBody()}</div>
      <nsb-skill-add-sheet mode="store" @nsb-skills-added=${() => void this.load()}></nsb-skill-add-sheet>
      <nsb-skill-dialog @nsb-skill-saved=${() => void this.load()}></nsb-skill-dialog>
      <nsb-skill-catalogs
        @nsb-catalogs-changed=${() => {
          this.catalog = null;
          void this.load();
        }}
      ></nsb-skill-catalogs>
      ${this.renderUpdate()} ${renderConfirmDialog(this, this.confirm, (ok, value) => this.confirmClosed(ok, value), this.confirmRun)}
    `;
  }
}

customElements.define("nsb-skills", NsbSkills);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skills": NsbSkills;
  }
}
