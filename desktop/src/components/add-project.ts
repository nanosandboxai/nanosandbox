import { html, type TemplateResult } from "lit";
import "@nanosandbox/ui/menu";
import type { MenuItem } from "@nanosandbox/ui/menu";
import { kitIcon } from "./icons";

const ITEMS: MenuItem[] = [
  { value: "nsb-open-folder", label: "Folder on this computer", icon: kitIcon("folder") },
  { value: "nsb-add-repository", label: "Git repository", icon: kitIcon("fork") }
];

/**
 * Add project: `trigger` opens a menu of what a project can be made from.
 * Fires `nsb-open-folder` or `nsb-add-repository` from the menu; the shell
 * listens to both.
 */
export function addProjectMenu(trigger: TemplateResult): TemplateResult {
  const choose = (e: CustomEvent<{ value: string }>) => e.currentTarget?.dispatchEvent(new CustomEvent(e.detail.value, { detail: null, bubbles: true, composed: true }));
  return html`<nsb-menu align="end" label="Add project" .items=${ITEMS} @select=${choose}>${trigger}</nsb-menu>`;
}
