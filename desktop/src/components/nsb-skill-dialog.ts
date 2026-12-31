import { LitElement, css, html, nothing } from "lit";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import { live } from "lit/directives/live.js";
import { notify } from "../notices";
import { errorText, notifyError } from "../errors";
import { boxSizing } from "../styles/shared";
import { RULES, fieldRules, problem } from "../validation";
import { skillGet, skillReadFile, skillSave, skillSetDefault } from "../ipc/skills";
import type { SkillEntry } from "../ipc/bindings/SkillEntry";
import type { SkillInput } from "../ipc/bindings/SkillInput";
import { SKILLS_SOURCE, inputChanged, joinList, splitList } from "../skills";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/row";
import "@nanosandbox/ui/switch";
import "@nanosandbox/ui/text-field";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import { settingsStyles } from "./settings.styles";

/** What the editor says before a catalog skill is saved. */
export const CATALOG_EDIT_WARNING = "Saving turns this into your own skill; it will no longer get catalog updates.";

/** Allowed tools' caution (Claude runs them without asking). */
export const ALLOWED_TOOLS_CAUTION = "Tools listed here run without asking in Claude.";

/** `nsb-skill-saved` (bubbling, composed): the skill as saved. */
export interface SkillSavedDetail {
  entry: SkillEntry;
}

/** What the editor edits (lists as typed, comma separated). */
interface Form {
  id: string | null;
  name: string;
  description: string;
  when: string;
  tools: string;
  paths: string;
  body: string;
  default: boolean;
}

const EMPTY: Form = { id: null, name: "", description: "", when: "", tools: "", paths: "", body: "", default: false };

function toInput(f: Form): SkillInput {
  return {
    id: f.id,
    name: f.name.trim(),
    description: f.description,
    when_to_use: f.when,
    allowed_tools: splitList(f.tools),
    paths: splitList(f.paths),
    body: f.body,
    default: f.default
  };
}

/**
 * New skill / Edit (sketch 5k): Name (the skill-name rule), Description,
 * When to use, Allowed tools (comma separated, with a caution: Claude runs
 * them without asking), Paths (comma separated globs), the SKILL.md body
 * and *Default for all sandboxes*. Editing a catalog skill warns that
 * saving makes it the user's own (no more catalog updates), and an edit
 * that changes nothing calls nothing (so it stays a catalog skill); one
 * that changes only the default calls `skill_set_default` (it stays a
 * catalog skill too). Anything else saves through `skill_save`; on success it closes, notifies and fires
 * `nsb-skill-saved`; a refusal stays inside it. New skill also offers
 * **From a file**: Choose file reads a SKILL.md (`skill_read_file`) into
 * the fields, to check before Add skill (nothing is stored until then).
 */
export class NsbSkillDialog extends LitElement {
  static properties = {
    open: { state: true },
    form: { state: true },
    busy: { state: true },
    error: { state: true },
    fromCatalog: { state: true },
    reading: { state: true }
  };

  open = false;
  form: Form = EMPTY;
  busy = false;
  error = "";
  /** The skill being edited comes from a catalog (the warning shows). */
  fromCatalog = false;
  /** A chosen file is being read. */
  reading = false;
  /** What was loaded (Edit): Save compares against it. */
  private was: SkillInput | null = null;

  static styles = [
    boxSizing,
    settingsStyles,
    css`
      nsb-dialog {
        --dialog-width: 640px;
      }
      .warn {
        margin: 0 0 6px;
        padding: 6px 10px;
        border-radius: var(--radius-sm);
        background: rgba(var(--warn-rgb), 0.08);
        color: var(--warn);
        font-size: var(--fs-sm);
      }
      .caution {
        color: var(--warn);
      }
      .notice.in-form {
        margin-top: 8px;
      }
    `
  ];

  /** Open on a new skill. */
  openNew(): void {
    this.form = { ...EMPTY };
    this.was = null;
    this.fromCatalog = false;
    this.error = "";
    this.open = true;
  }

  /** Read skill `id` and open on it; a read failure is notified. */
  async openEdit(id: string): Promise<void> {
    try {
      const d = await skillGet(id);
      this.form = {
        id: d.entry.id,
        name: d.entry.name,
        description: d.entry.description,
        when: d.when_to_use,
        tools: joinList(d.allowed_tools),
        paths: joinList(d.paths),
        body: d.body,
        default: d.entry.default
      };
      this.was = toInput(this.form);
      this.fromCatalog = d.entry.source.kind === "catalog";
      this.error = "";
      this.open = true;
    } catch (err) {
      notifyError("Could not open the skill", err, { source: SKILLS_SOURCE });
    }
  }

  /** Pick a SKILL.md and fill the form from it (the default switch stays as set). */
  async chooseFile(): Promise<void> {
    let picked: unknown;
    try {
      picked = await openDialog({ multiple: false, directory: false, title: "Choose a SKILL.md file", filters: [{ name: "Markdown", extensions: ["md", "markdown"] }] });
    } catch (err) {
      notifyError("Could not open the file picker", err, { source: SKILLS_SOURCE });
      return;
    }
    const path = typeof picked === "string" ? picked : Array.isArray(picked) && typeof picked[0] === "string" ? picked[0] : null;
    if (!path) return;
    this.reading = true;
    try {
      const d = await skillReadFile(path);
      this.form = {
        ...this.form,
        name: d.name,
        description: d.description,
        when: d.when_to_use,
        tools: joinList(d.allowed_tools),
        paths: joinList(d.paths),
        body: d.body
      };
      this.error = "";
    } catch (err) {
      notifyError("Could not read the skill file", err, { source: SKILLS_SOURCE });
    } finally {
      this.reading = false;
    }
  }

  private patch(p: Partial<Form>): void {
    this.form = { ...this.form, ...p };
    this.error = "";
  }

  private invalid(): boolean {
    return problem(this.form.name, RULES.skillName) !== "";
  }

  /** Save (only when something changed), close on success; a refusal stays in the dialog. */
  async submit(): Promise<void> {
    if (this.busy || this.invalid()) return;
    const input = toInput(this.form);
    if (this.was !== null && !inputChanged(this.was, input)) {
      this.open = false;
      return;
    }
    this.busy = true;
    try {
      // Only the default changed: no save, so a catalog skill keeps its source.
      const defaultOnly = this.was !== null && input.id !== null && !inputChanged({ ...this.was, default: input.default }, input);
      const entry = defaultOnly && input.id !== null ? await skillSetDefault(input.id, input.default) : await skillSave(input);
      this.open = false;
      notify({ tone: "success", title: `${entry.name} ${input.id === null ? "added" : "saved"}`, source: SKILLS_SOURCE });
      this.dispatchEvent(new CustomEvent<SkillSavedDetail>("nsb-skill-saved", { detail: { entry }, bubbles: true, composed: true }));
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  /** Enter in a one-line kit field saves (its input is in the field's shadow root). */
  private enter(e: KeyboardEvent): void {
    if (e.key !== "Enter" || e.isComposing || e.keyCode === 229) return;
    e.preventDefault();
    void this.submit();
  }

  private text(cls: string, label: string, help: string, key: keyof Form, placeholder = "", mono = false) {
    // Each caller's field is free text (see the comments at the call sites).
    return html`<nsb-row label=${label} help=${help}>
      <!-- free text: any wording; the whole SKILL.md is size-checked by skill_save -->
      <nsb-text-field
        class=${cls}
        ?mono=${mono}
        placeholder=${placeholder}
        .value=${live(String(this.form[key]))}
        @input=${(e: CustomEvent<ValueDetail>) => this.patch({ [key]: e.detail.value } as Partial<Form>)}
        @keydown=${(e: KeyboardEvent) => this.enter(e)}
      ></nsb-text-field>
    </nsb-row>`;
  }

  render() {
    const f = this.form;
    const add = f.id === null;
    return html`<nsb-dialog heading=${add ? "New skill" : `Edit ${this.was?.name ?? f.name}`} .open=${this.open} @close=${() => (this.open = false)}>
      A SKILL.md the agent reads when the task matches its description.
      <div slot="body">
        ${this.fromCatalog ? html`<div class="warn" role="note">${CATALOG_EDIT_WARNING}</div>` : nothing}
        ${add
          ? html`<nsb-row label="From a file" help="Fill the fields from a SKILL.md, then check them">
              <nsb-button size="sm" class="from-file" ?loading=${this.reading} ?disabled=${this.reading || this.busy} @click=${() => void this.chooseFile()}>Choose file</nsb-button>
            </nsb-row>`
          : nothing}
        <nsb-row label="Name" help="Lowercase letters, digits and -; its folder in the sandbox">
          <nsb-text-field
            class="name"
            mono
            autofocus
            placeholder="code-review"
            ${fieldRules(RULES.skillName)}
            .value=${live(f.name)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ name: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        ${this.text("description", "Description", "What the agent reads to decide to use it", "description", "Review a diff for bugs")}
        ${this.text("when", "When to use", "Optional", "when", "Before opening a pull request")}
        <nsb-row label="Allowed tools">
          <span slot="help" class="caution">${ALLOWED_TOOLS_CAUTION}</span>
          <!-- free text: tool names, comma separated; Claude decides which exist -->
          <nsb-text-field
            class="tools"
            mono
            placeholder="Read, Grep"
            .value=${live(f.tools)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ tools: e.detail.value })}
            @keydown=${(e: KeyboardEvent) => this.enter(e)}
          ></nsb-text-field>
        </nsb-row>
        ${this.text("paths", "Paths", "Globs it attaches to, comma separated", "paths", "src/**", true)}
        <nsb-row label="Body" help="The SKILL.md text (Markdown)">
          <!-- free text: Markdown; skill_save refuses a SKILL.md over 256 KiB -->
          <nsb-text-field
            class="body"
            mono
            multiline
            placeholder="# Code review"
            .value=${live(f.body)}
            @input=${(e: CustomEvent<ValueDetail>) => this.patch({ body: e.detail.value })}
          ></nsb-text-field>
        </nsb-row>
        <nsb-row label="Default for all sandboxes" help="Every sandbox gets it unless it unticks it">
          <nsb-switch .checked=${live(f.default)} @change=${(e: Event) => this.patch({ default: (e.currentTarget as NsbSwitch).checked })}></nsb-switch>
        </nsb-row>
        ${this.error ? html`<div class="notice in-form" role="alert">${this.error}</div>` : nothing}
      </div>
      <nsb-button slot="actions" data-close="cancel">Cancel</nsb-button>
      <nsb-button slot="actions" class="save" variant="filled" ?loading=${this.busy} ?disabled=${this.busy || this.invalid()} @click=${() => void this.submit()}
        >${add ? "Add skill" : "Save"}</nsb-button
      >
    </nsb-dialog>`;
  }
}

customElements.define("nsb-skill-dialog", NsbSkillDialog);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-skill-dialog": NsbSkillDialog;
  }
}
