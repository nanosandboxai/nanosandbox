import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { RepoChoice } from "../ipc/bindings/RepoChoice";
import type { RepositoryAccess } from "../ipc/bindings/RepositoryAccess";
import { projectFolderLook, projectRepositories, toApiError } from "../ipc/client";
import { errorText } from "../errors";
import { isMac } from "../keymap";
import { folderSource, repositorySource, type Source, type SourceKind } from "../launch-sources";
import { isHere, knownProjects, repositoryName, sameRepository, shortAddress } from "../projects";
import { RepositoryLooks, isLooking, lookAt, repositoryLook } from "../repository-looks";
import { RULES, fieldRules, problem } from "../validation";
import { boxSizing } from "../styles/shared";
import { barIcon, barIconStyles } from "./icons";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/chip";
import type { ChipTone } from "@nanosandbox/ui/chip";
import "@nanosandbox/ui/combobox";
import type { ComboboxOption, NsbCombobox } from "@nanosandbox/ui/combobox";
import "@nanosandbox/ui/icon-button";

/** What the chip beside a repository's name says about it. */
export interface RepositoryChip {
  text: string;
  tone: ChipTone;
}

/** The chip of each answer. */
const ACCESS: Record<RepositoryAccess, RepositoryChip> = {
  public: { text: "Public", tone: "ok" },
  private: { text: "Private", tone: "info" },
  none: { text: "No access", tone: "warn" }
};

/** The words of the two lists. */
const WORDS = {
  folders: { add: "Add folder", field: "Folder", placeholder: "Paste a path, or choose below", pick: "Choose a folder" },
  repositories: { add: "Add repository", field: "Git repository", placeholder: "Paste an address, or choose below", pick: "Choose a repository on this computer" }
} as const;

/** Detail of `nsb-source-tick`. */
export interface SourceTick {
  value: string;
  on: boolean;
}

/** The user's repositories on GitHub: read once for every list, again after an error. */
let mine: Promise<RepoChoice[]> | null = null;

function myRepositories(): Promise<RepoChoice[]> {
  mine ??= projectRepositories()
    .then((all) => all ?? [])
    .catch((err: unknown) => {
      console.warn(`nanosb: could not list the repositories: ${toApiError(err).message}`);
      mine = null;
      return [];
    });
  return mine;
}

/** For tests: ask for them again. */
export function forgetRepositories(): void {
  mine = null;
}

/**
 * The folders or the Git repositories (`kind`) of a project, or the ones that a launch offers.
 * With `pick` each has a tick, and only the ones added for this sandbox can be taken out again;
 * without it, each can. *Add* opens a field that takes a pasted path or address, lists the known
 * ones below it, and can open the system's folder picker. A repository says at its right end
 * whether it is public, private, or only on this computer: `chips` by address go first, then with
 * `check` what this computer finds out about each. Fires `nsb-source-add` (detail: a {@link Source}), `nsb-source-drop`
 * (detail: its value) and `nsb-source-tick` (detail: a {@link SourceTick}); none of them leaves
 * the element that holds the list.
 */
export class NsbSourceList extends LitElement {
  static properties = {
    kind: {},
    items: { attribute: false },
    pick: { type: Boolean, reflect: true },
    from: {},
    chips: { attribute: false },
    check: { type: Boolean },
    disabled: { type: Boolean },
    adding: { state: true },
    text: { state: true },
    error: { state: true },
    looking: { state: true },
    listed: { state: true }
  };

  kind: SourceKind = "folders";
  items: readonly Source[] = [];
  pick = false;
  /** The project's name, for where an entry is from. */
  from = "";
  chips: Readonly<Record<string, RepositoryChip>> = {};
  /** Ask from this computer whether each repository can be used. */
  check = false;
  disabled = false;
  /** The field to add one is open; its text, and why that can't be added. */
  adding = false;
  text = "";
  error = "";
  looking = false;
  /** The user's repositories on GitHub. */
  listed: readonly RepoChoice[] = [];

  protected readonly looks = new RepositoryLooks(this);

  static styles = css`
    ${boxSizing}
    ${barIconStyles}
    :host {
      display: block;
      min-width: 0;
      font-size: var(--fs-sm);
    }
    ul {
      margin: 0;
      padding: 0;
      list-style: none;
      border: 1px solid var(--border);
      border-radius: var(--radius-md);
      overflow: hidden;
    }
    li {
      display: flex;
      align-items: center;
      gap: 10px;
      min-height: 48px;
      padding: 6px 12px;
    }
    li + li {
      border-top: 1px solid var(--border);
    }
    li.on {
      background: var(--wash);
    }
    .what {
      flex: 1 1 auto;
      display: grid;
      min-width: 0;
    }
    label.what {
      cursor: pointer;
    }
    .name,
    .sub {
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
    }
    .name {
      font-size: var(--fs-md);
      font-weight: 500;
      color: var(--text);
    }
    .sub {
      color: var(--text-muted);
      font-size: var(--fs-xs);
    }
    .sub.off {
      color: var(--warn);
    }
    nsb-chip,
    nsb-icon-button {
      flex: none;
    }
    .none {
      margin: 0;
      color: var(--text-muted);
    }
    .add {
      display: flex;
      align-items: flex-start;
      flex-wrap: wrap;
      gap: 6px;
      margin-top: 8px;
    }
    .add nsb-combobox {
      flex: 1 1 260px;
      width: auto;
      min-width: 0;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    if (changed.has("kind")) this.shut();
    if (this.kind === "repositories" && changed.has("kind")) void myRepositories().then((all) => (this.listed = all));
    if (this.check && this.kind === "repositories" && (changed.has("items") || changed.has("check") || changed.has("kind"))) lookAt(this.items.map((s) => s.value));
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail }));
  }

  /** The chip of the repository at `address`, or null while nothing is known of it. */
  private chip(address: string): RepositoryChip | null {
    const given = this.chips[address];
    if (given) return given;
    if (isHere(address)) return { text: isMac() ? "On this Mac" : "On this computer", tone: "neutral" };
    const access = repositoryLook(address)?.access;
    if (access) return ACCESS[access];
    const own = this.listed.find((r) => sameRepository(r.address, address));
    if (own) return ACCESS[own.private ? "private" : "public"];
    return isLooking(address) ? { text: "Checking", tone: "neutral" } : null;
  }

  /** What can be chosen: the ones of the other projects, and the user's own on GitHub; not the ones that are listed. */
  private options(): ComboboxOption[] {
    if (this.kind === "folders") {
      const paths = knownProjects().flatMap((p) => p.folders.filter((f) => f.exists).map((f) => f.path));
      return [...new Set(paths)].filter((path) => !this.has(path)).map((path) => ({ value: path }));
    }
    const all = [
      ...this.listed.map((r) => r.address),
      ...knownProjects().flatMap((p) => [...p.repositories.map((r) => r.address), ...p.folders.filter((f) => f.exists && f.git).map((f) => f.path)])
    ];
    const once = all.filter((a, i) => all.findIndex((b) => sameRepository(a, b)) === i && !this.has(a));
    return once.map((address) => {
      const chip = this.chip(address);
      return { value: address, label: repositoryName(address), ...(chip ? { chip: chip.text, chipTone: chip.tone } : {}) };
    });
  }

  private has(value: string): boolean {
    return this.items.some((s) => (this.kind === "folders" ? s.value === value : sameRepository(s.value, value)));
  }

  private async open(): Promise<void> {
    this.adding = true;
    await this.updateComplete;
    this.renderRoot.querySelector<NsbCombobox>("nsb-combobox")?.focus();
  }

  private shut(): void {
    this.adding = this.looking = false;
    this.text = this.error = "";
  }

  /** Add what the field has, once it is a folder that is there, or an address. */
  private async add(): Promise<void> {
    const text = this.text.trim();
    if (this.looking) return;
    this.error = problem(text, this.kind === "folders" ? RULES.folder : RULES.repository);
    if (this.error !== "") return;
    if (this.kind === "folders" || isHere(text)) return this.addFolder(text);
    this.done(repositorySource({ address: text, copy: null }, true, true));
  }

  private async addFolder(path: string): Promise<void> {
    this.looking = true;
    this.error = "";
    try {
      const f = await projectFolderLook(path);
      if (this.kind === "folders") this.done(folderSource(f, true, true));
      else if (f.git) this.done(repositorySource({ address: f.path, copy: null }, true, true));
      else this.error = "This folder is no Git repository.";
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.looking = false;
    }
  }

  private done(source: Source): void {
    // In a launch, adding one that is offered already ticks it.
    if (this.has(source.value) && !this.pick) {
      this.error = "It is already in the list.";
      return;
    }
    const same = this.items.find((s) => s.value === source.value || (this.kind === "repositories" && sameRepository(s.value, source.value)));
    this.shut();
    if (same) this.fire<SourceTick>("nsb-source-tick", { value: same.value, on: true });
    else this.fire("nsb-source-add", source);
  }

  /** The system's folder picker: what it gives is added at once. */
  private async choose(): Promise<void> {
    try {
      const picked = await openDialog({ directory: true, multiple: false, title: WORDS[this.kind].pick });
      if (typeof picked !== "string") return;
      this.text = picked;
      await this.addFolder(picked);
    } catch (err) {
      this.error = errorText(err);
    }
  }

  private sub(s: Source): string {
    if (!this.pick) return this.kind === "folders" ? s.value : shortAddress(s.value);
    return s.own ? "Only for this sandbox" : `From ${this.from}`;
  }

  private renderItem(s: Source) {
    const chip = this.kind === "repositories" ? this.chip(s.value) : null;
    const off = s.off !== null;
    const what = html`<span class="name">${s.name}</span><span class="sub ${off ? "off" : ""}">${s.off ?? this.sub(s)}</span>`;
    return html`<li class=${this.pick && s.ticked ? "on" : ""} title=${s.value}>
      ${this.pick
        ? html`<nsb-checkbox
              label=${s.name}
              .checked=${live(s.ticked)}
              ?disabled=${this.disabled || off}
              @change=${(e: Event) => {
                e.stopPropagation();
                this.fire<SourceTick>("nsb-source-tick", { value: s.value, on: (e.currentTarget as NsbCheckbox).checked });
              }}
            ></nsb-checkbox>
            <span class="what" @click=${() => !this.disabled && !off && this.fire<SourceTick>("nsb-source-tick", { value: s.value, on: !s.ticked })}>${what}</span>`
        : html`<span class="what">${what}</span>`}
      ${chip ? html`<nsb-chip tone=${chip.tone}>${chip.text}</nsb-chip>` : nothing}
      ${this.pick && !s.own ? nothing : html`<nsb-icon-button size="sm" label="Remove ${s.name}" tip="Remove" ?disabled=${this.disabled} @click=${() => this.fire("nsb-source-drop", s.value)}>${barIcon("x")}</nsb-icon-button>`}
    </li>`;
  }

  private renderAdd() {
    const words = WORDS[this.kind];
    if (!this.adding) return html`<div class="add"><nsb-button size="sm" ?disabled=${this.disabled} @click=${() => void this.open()}>${barIcon("plus")}${words.add}</nsb-button></div>`;
    const known = this.options();
    return html`<div class="add">
      <nsb-combobox
        label=${words.field}
        placeholder=${known.length > 0 ? words.placeholder : this.kind === "folders" ? "Paste a path" : "Paste an address"}
        ${fieldRules(this.kind === "folders" ? RULES.folder : RULES.repository)}
        .options=${known}
        .value=${live(this.text)}
        .error=${this.error}
        ?disabled=${this.disabled || this.looking}
        @input=${(e: CustomEvent<{ value: string }>) => {
          e.stopPropagation();
          this.text = e.detail.value;
          this.error = "";
        }}
        @change=${(e: Event) => e.stopPropagation()}
        @keydown=${(e: KeyboardEvent) => {
          if (e.defaultPrevented) return;
          if (e.key === "Enter" && !e.metaKey && !e.ctrlKey) {
            e.preventDefault();
            void this.add();
          } else if (e.key === "Escape") {
            // Only the field, not the form around it.
            e.preventDefault();
            e.stopPropagation();
            this.shut();
          }
        }}
      ></nsb-combobox>
      <nsb-icon-button label=${words.pick} tip=${words.pick} ?disabled=${this.disabled || this.looking} @click=${() => void this.choose()}>${barIcon("folder")}</nsb-icon-button>
      <nsb-button variant="tonal" ?loading=${this.looking} ?disabled=${this.disabled || this.text.trim() === ""} @click=${() => void this.add()}>Add</nsb-button>
      <nsb-button variant="ghost" @click=${() => this.shut()}>Cancel</nsb-button>
    </div>`;
  }

  render() {
    const none = this.pick && this.from ? `${this.from} has no ${this.kind === "folders" ? "folders" : "Git repositories"} yet.` : this.pick ? "" : "None yet.";
    return html`${this.items.length > 0 ? html`<ul aria-label=${WORDS[this.kind].field}>${this.items.map((s) => this.renderItem(s))}</ul>` : none ? html`<p class="none">${none}</p>` : nothing}
    ${this.renderAdd()}`;
  }
}

customElements.define("nsb-source-list", NsbSourceList);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-source-list": NsbSourceList;
  }
}
