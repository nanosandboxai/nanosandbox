import { LitElement, css, html, nothing } from "lit";
import type { AddOnPlace } from "../ipc/bindings/AddOnPlace";
import type { PlaceImage } from "../ipc/bindings/PlaceImage";
import { placeImageCheck } from "../ipc/client";
import { errorText } from "../errors";
import { RULES, problem } from "../validation";

/** How long the person has stopped typing before the place looks. */
const TYPING_MS = 700;

/** What a place says of an image, under the field where it is typed. Nothing for one that checks none. */
export class NsbImageCheck extends LitElement {
  static properties = { place: { attribute: false }, image: {}, said: { state: true }, error: { state: true } };

  place: AddOnPlace | null = null;
  image = "";
  /** The answer for the image as it is; null: not there yet. */
  said: PlaceImage | null = null;
  error = "";
  private of = "";
  private timer: ReturnType<typeof setTimeout> | null = null;

  static styles = css`
    p {
      margin: 0;
      color: var(--text-muted);
      font-size: var(--fs-xs);
      line-height: 1.45;
      overflow-wrap: anywhere;
    }
    p.good {
      color: var(--ok);
    }
    p.bad {
      color: var(--warn);
    }
  `;

  private get wanted(): string {
    const image = this.image.trim();
    return this.place?.images && this.place.off === null && problem(image, RULES.imageRef) === "" ? image : "";
  }

  protected willUpdate(): void {
    const of = `${this.place?.id ?? ""} ${this.wanted}`;
    if (of === this.of) return;
    this.of = of;
    this.said = null;
    this.error = "";
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = this.wanted === "" ? null : setTimeout(() => void this.look(), TYPING_MS);
  }

  disconnectedCallback(): void {
    super.disconnectedCallback();
    if (this.timer !== null) clearTimeout(this.timer);
    this.timer = null;
    // (Shown again, it looks again.)
    this.of = "";
  }

  private async look(): Promise<void> {
    const { of, wanted, place } = this;
    if (!place) return;
    try {
      const said = await placeImageCheck(place.id, wanted);
      if (of === this.of) this.said = said;
    } catch (err) {
      if (of === this.of) this.error = errorText(err);
    }
  }

  render() {
    if (this.wanted === "") return nothing;
    if (this.error !== "") return html`<p role="status">It could not be checked: ${this.error}</p>`;
    if (!this.said) return html`<p role="status">Checking…</p>`;
    const { good, text, login } = this.said;
    return html`<p class=${good ? "good" : "bad"} role="status">${text}${login ? ` The logins for ${this.place?.name} are under Images, Registries.` : ""}</p>`;
  }
}

customElements.define("nsb-image-check", NsbImageCheck);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-image-check": NsbImageCheck;
  }
}
