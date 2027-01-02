import { LitElement, css, html, nothing } from "lit";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { PlaceKind } from "../ipc/bindings/PlaceKind";
import { libraryPlaces, PLACE_KINDS } from "../place-library";
import { thisComputer } from "../projects";
import "@nanosandbox/ui/segmented";
import type { ValueDetail } from "@nanosandbox/ui/text-field";
import "./nsb-place-library";

/** The place that the person looks at; it stays while they go from one kind to the next. */
let shown: string | null = null;

/**
 * A page of the library: of this computer (what it holds), or of a place of
 * the add-on, with a switch between them. Without such a place it is the page
 * it holds and nothing more.
 */
export class NsbLibrary extends LitElement {
  static properties = { kind: {}, places: { attribute: false }, at: { state: true } };

  kind: PlaceKind = "skills";
  places: AddOnPlace[] = [];
  at: string | null = shown;

  static styles = css`
    :host {
      display: flex;
      flex-direction: column;
      gap: 14px;
      flex: 1;
      min-width: 0;
      min-height: 0;
      align-self: stretch;
      justify-self: stretch;
    }
    nsb-segmented {
      align-self: flex-start;
    }
  `;

  private look(value: string): void {
    this.at = shown = value === "here" ? null : value.slice(3);
  }

  render() {
    const places = libraryPlaces(this.places, this.kind);
    const place = places.find((p) => p.id === this.at);
    return html`${places.length > 0
      ? html`<nsb-segmented
          label="Where the ${PLACE_KINDS[this.kind].noun[1]} are"
          .options=${[{ value: "here", label: thisComputer() }, ...places.map((p) => ({ value: `at-${p.id}`, label: p.name }))]}
          .value=${place ? `at-${place.id}` : "here"}
          @change=${(e: CustomEvent<ValueDetail>) => this.look(e.detail.value)}
        ></nsb-segmented>`
      : nothing}
    ${place ? html`<nsb-place-library .kind=${this.kind} .place=${place}></nsb-place-library>` : html`<slot></slot>`}`;
  }
}

customElements.define("nsb-library", NsbLibrary);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-library": NsbLibrary;
  }
}
