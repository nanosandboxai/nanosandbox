import { LitElement, css, html, nothing } from "lit";
import { live } from "lit/directives/live.js";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { PlaceHome } from "../ipc/bindings/PlaceHome";
import type { ProjectLeft } from "../ipc/bindings/ProjectLeft";
import type { SavedProject } from "../ipc/bindings/SavedProject";
import { placeHome, placeProjectNew, projectLeft } from "../ipc/client";
import { errorText } from "../errors";
import { isMac } from "../keymap";
import { newRequest } from "../place-form";
import { folderName, repositoryName, shortAddress, type Project } from "../projects";
import { RULES, fieldRules, problem } from "../validation";
import { nameTaken } from "./nsb-project-dialog";
import "./nsb-give-access";
import "./nsb-image-check";
import { CUSTOM } from "../new-agent";
import "@nanosandbox/ui/button";
import "@nanosandbox/ui/checkbox";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import "@nanosandbox/ui/dialog";
import "@nanosandbox/ui/segmented";
import "@nanosandbox/ui/text-field";

/**
 * Asks before a project of this computer moves to `place`: which of its Git repositories go
 * along, and what is only here. Its folders and sandboxes stay as they are. Fires `nsb-close`,
 * and `nsb-project-moved` (detail: a `SavedProject`).
 */
export class NsbProjectMove extends LitElement {
  static properties = {
    project: { attribute: false },
    place: { attribute: false },
    name: { state: true },
    left: { state: true },
    without: { state: true },
    home: { state: true },
    along: { state: true },
    image: { state: true },
    busy: { state: true },
    error: { state: true }
  };

  /** The project to move; null: closed. */
  project: Project | null = null;
  place: AddOnPlace | null = null;
  name = "";
  /** What of it is only here, once that is read. */
  left: ProjectLeft | null = null;
  /** The addresses that were unticked. */
  without: readonly string[] = [];
  /** Its home volume; null: it has none, or the place says nothing of it. */
  home: PlaceHome | null = null;
  /** The home goes along. */
  along = false;
  /** The image that its launches start from there; empty: an agent is chosen each time. */
  image = "";
  busy = false;
  error = "";
  /** Its id there, the same at each try. */
  private request = "";

  static styles = css`
    nsb-dialog {
      --dialog-width: 560px;
    }
    .form {
      display: grid;
      grid-template-columns: minmax(0, 1fr);
      gap: 8px;
      font-size: var(--fs-sm);
    }
    h5 {
      margin: 12px 0 0;
      font-size: var(--fs-sm);
      font-weight: 600;
      color: var(--text);
    }
    h5:first-child {
      margin-top: 0;
    }
    nsb-text-field {
      width: 100%;
    }
    ul {
      display: grid;
      gap: 6px;
      margin: 0;
      padding: 0;
      list-style: none;
    }
    li.stays {
      color: var(--text-muted);
      overflow-wrap: anywhere;
    }
    li.stays b {
      font-weight: 500;
      color: var(--text-subtle);
    }
    p {
      margin: 0;
      color: var(--text-muted);
      line-height: 1.45;
    }
    .notice {
      margin: 8px 0 0;
      padding: 6px 10px;
      border-radius: var(--radius-sm);
      background: rgba(var(--err-rgb), 0.08);
      color: var(--err);
      font-size: var(--fs-sm);
      line-height: 1.45;
      overflow-wrap: anywhere;
    }
  `;

  protected willUpdate(changed: Map<string, unknown>): void {
    const before = changed.get("project") as Project | null | undefined;
    if (!changed.has("project") || !this.project || before?.id === this.project.id) return;
    this.name = this.project.name;
    this.left = null;
    this.without = [];
    this.home = null;
    this.along = false;
    this.image = this.place?.images ? (this.project.image ?? "") : "";
    this.error = "";
    this.request = newRequest();
    void this.read(this.project.id);
    void this.readHome(this.project.id);
  }

  private async readHome(id: string): Promise<void> {
    // (An add-on from before knows no homes: then it stays, as before.)
    const home = await placeHome(this.place?.id ?? "", id).catch(() => null);
    if (this.project?.id === id) this.home = home;
  }

  private async read(id: string): Promise<void> {
    try {
      const left = await projectLeft(id);
      if (this.project?.id === id) this.left = left;
    } catch (err) {
      if (this.project?.id === id) this.error = errorText(err);
    }
  }

  private fire<T>(name: string, detail: T): void {
    this.dispatchEvent(new CustomEvent<T>(name, { detail, bubbles: true, composed: true }));
  }

  /** The addresses that can go along: its repositories, then those of its folders. */
  private addresses(): string[] {
    const folders = (this.left?.folders ?? []).flatMap((f) => (f.address ? [f.address] : []));
    return [...new Set([...(this.left?.repositories ?? []), ...folders])];
  }

  private going(): string[] {
    return this.addresses().filter((a) => !this.without.includes(a));
  }

  private async submit(): Promise<void> {
    const { project, place, left } = this;
    if (this.busy || !project || !place || !left || this.wrongName() !== "" || this.wrongImage() !== "") return;
    this.busy = true;
    this.error = "";
    try {
      const repositories = this.going().map((address) => ({ address, branch: null }));
      this.fire<SavedProject>("nsb-project-moved", await placeProjectNew({ place: place.id, id: this.request, name: this.name.trim(), repositories, agent: this.image.trim() === "" ? null : CUSTOM, image: this.image.trim() || null, values: {}, picks: {}, from: project.id, home_volume: this.along && this.home ? this.home.volume : null }));
    } catch (err) {
      this.error = errorText(err);
    } finally {
      this.busy = false;
    }
  }

  private wrongName(): string {
    return problem(this.name, RULES.projectName) || nameTaken(this.name, this.place?.id ?? "", null);
  }

  private wrongImage(): string {
    return this.image.trim() === "" ? "" : problem(this.image, RULES.imageRef);
  }

  /** The image that its launches start from here. */
  private renderImage(place: AddOnPlace) {
    const its = this.project?.image;
    if (!its) return nothing;
    if (!place.images) return html`<h5>Custom image</h5><p>${its} is not used in ${place.name}. You choose an agent at each launch there.</p>`;
    return html`<h5>Custom image (optional)</h5>
      <nsb-text-field
        id="image"
        mono
        label="Image"
        ${fieldRules(this.image === "" ? {} : RULES.imageRef)}
        help="${place.name} asks you to confirm it in your browser. An image that is only on this computer can't be used there. Leave it empty to choose an agent at each launch."
        ?disabled=${this.busy}
        .value=${live(this.image)}
        @input=${(e: CustomEvent<{ value: string }>) => {
          this.image = e.detail.value;
          this.error = "";
        }}
      ></nsb-text-field>
      <nsb-image-check .place=${place} .image=${this.image}></nsb-image-check>
      ${this.busy && this.image.trim() !== "" ? html`<p role="status">Confirm the image in your browser.</p>` : nothing}`;
  }

  private renderLeft(left: ProjectLeft, place: AddOnPlace) {
    const addresses = this.addresses();
    const going = addresses.filter((a) => !this.without.includes(a));
    const work = left.folders.filter((f) => f.stays.length > 0);
    return html`<h5>Git repositories that go along</h5>
      ${addresses.length === 0
        ? html`<p>None. Its sandboxes start empty.</p>`
        : html`<ul>
            ${addresses.map(
              (a) => html`<li><nsb-checkbox
                  .checked=${live(!this.without.includes(a))}
                  ?disabled=${this.busy}
                  @change=${(e: Event) => (this.without = (e.currentTarget as NsbCheckbox).checked ? this.without.filter((w) => w !== a) : [...this.without, a])}
                  >${repositoryName(a)} <span class="muted">${shortAddress(a)}</span></nsb-checkbox
                ></li>`
            )}
          </ul>
          ${going.length === 0 ? html`<p>Without a repository its sandboxes start empty.</p>` : nothing}`}
      ${left.folders.length + left.only_here.length > 0
        ? html`<h5>${isMac() ? "Only on this Mac" : "Only on this computer"}, not used in ${place.name}</h5>
            <ul>
              ${left.folders.map((f) => html`<li class="stays"><b>${folderName(f.path)}</b> ${f.path}</li>`)}
              ${left.only_here.filter((r) => !left.folders.some((f) => f.path === r)).map((r) => html`<li class="stays"><b>${folderName(r)}</b> ${r}</li>`)}
            </ul>`
        : nothing}
      ${work.length > 0
        ? html`<h5>Work that isn't in ${place.name}</h5>
            <ul>
              ${work.map((f) => html`<li class="stays"><b>${folderName(f.path)}</b>: ${f.stays.join(", ")}. Push it first if the sandboxes need it.</li>`)}
            </ul>`
        : nothing}
      ${this.renderImage(place)} ${this.renderHome(place)}
      <h5>What stays as it is</h5>
      <p>The folders keep their files, and the project remembers them. Its sandboxes ${this.along ? "stay here" : "and its home on this computer stay here"}.</p>`;
  }

  private renderHome(place: AddOnPlace) {
    const home = this.home;
    if (!home) return nothing;
    const here = isMac() ? "this Mac" : "this computer";
    if (!home.can) return html`<h5>Home volume</h5><p>${home.volume} stays on ${here}. ${home.about}</p>`;
    return html`<h5>Home volume</h5>
      <nsb-segmented
        pills
        label="Home volume"
        .options=${[{ value: "stays", label: `Stays here` }, { value: "along", label: "Goes along" }]}
        .value=${this.along ? "along" : "stays"}
        ?disabled=${this.busy}
        @change=${(e: CustomEvent<{ value: string }>) => (this.along = e.detail.value === "along")}
      ></nsb-segmented>
      <p>${this.along ? html`${home.volume}: ${home.about}` : `${home.volume} stays on ${here}. New sandboxes in ${place.name} start without its files.`}</p>
      ${this.along && this.busy ? html`<p role="status">Saving it in ${place.name}. A large one takes some minutes.</p>` : nothing}`;
  }

  render() {
    const { project, place } = this;
    const at = place?.name ?? "";
    const off = this.left === null || this.wrongName() !== "" || this.wrongImage() !== "";
    return html`<nsb-dialog heading=${project ? `Switch ${project.name} to ${at}?` : ""} ?persistent=${this.busy} .open=${project !== null} @close=${() => this.fire("nsb-close", null)}>
      New sandboxes of this project run in ${at} from then on.
      <div slot="body">
        ${project && place
          ? html`<div class="form">
              <h5>Name in ${at}</h5>
              <nsb-text-field
                label="Name"
                ${fieldRules(RULES.projectName)}
                .error=${nameTaken(this.name, place.id, null)}
                ?disabled=${this.busy}
                .value=${live(this.name)}
                @input=${(e: CustomEvent<{ value: string }>) => {
                  this.name = e.detail.value;
                  this.error = "";
                }}
              ></nsb-text-field>
              ${this.left ? this.renderLeft(this.left, place) : this.error === "" ? html`<p role="status">Looking at its folders…</p>` : nothing}
            </div>`
          : nothing}
        ${this.error !== "" ? html`<div class="notice" role="alert">${this.error}</div>` : nothing}
        ${this.error !== "" && this.place && this.left ? html`<nsb-give-access .place=${this.place.id} .addresses=${this.going()}></nsb-give-access>` : nothing}
      </div>
      <nsb-button slot="actions" ?disabled=${this.busy} @click=${() => this.fire("nsb-close", null)}>Cancel</nsb-button>
      <nsb-button slot="actions" variant="filled" ?loading=${this.busy} ?disabled=${off} @click=${() => void this.submit()}>Switch to ${at}</nsb-button>
    </nsb-dialog>`;
  }
}

customElements.define("nsb-project-move", NsbProjectMove);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-project-move": NsbProjectMove;
  }
}
