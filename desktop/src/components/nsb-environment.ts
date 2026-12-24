import { NsbStorePage } from "./nsb-store-page";

/**
 * The Environment page (rail, after Secrets; sketch 5e): the store of plain
 * variables. A store page (`nsb-store-page`) with `kind="env"`.
 */
export class NsbEnvironment extends NsbStorePage {
  constructor() {
    super();
    this.kind = "env";
  }
}

customElements.define("nsb-environment", NsbEnvironment);

declare global {
  interface HTMLElementTagNameMap {
    "nsb-environment": NsbEnvironment;
  }
}
