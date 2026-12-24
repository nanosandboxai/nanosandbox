import { NsbStorePage } from "./nsb-store-page";

/**
 * The Secrets page (rail, key icon; sketch 5f): the store of secret values,
 * kept in the app's encrypted secret store and never shown. A store page
 * (`nsb-store-page`) with `kind="secret"`.
 */
export class NsbSecrets extends NsbStorePage {
  constructor() {
    super();
    this.kind = "secret";
  }
}

customElements.define("nsb-secrets", NsbSecrets);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-secrets": NsbSecrets;
  }
}
