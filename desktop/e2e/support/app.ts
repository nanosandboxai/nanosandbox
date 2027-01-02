// Open the app in a Playwright page on the test-only IPC stub (ipc-stub.ts).
import { expect, type Locator, type Page } from "@playwright/test";
import type { DrawerTab } from "../../src/drawer";
import { STUB_BUNDLE, type StubConfig } from "./config";
import type { StubScreen } from "./ipc-stub";

/** Load the app with the stub serving `screen` (on `sb` with `tab`: claude's panel is open on it). */
export async function openScreen(page: Page, screen: StubScreen, tab: DrawerTab | null = null): Promise<void> {
  const config: StubConfig = { screen, tab };
  await page.addInitScript((c: StubConfig) => {
    window.__NSB_STUB__ = c;
  }, config);
  await page.addInitScript({ path: STUB_BUNDLE });
  await page.goto("/");
}

/** With NSB_PARITY=1, keep the page as `design/parity/<name>.png`. */
export async function capture(page: Page, name: string): Promise<void> {
  if (!process.env.NSB_PARITY) return;
  await page.waitForTimeout(600);
  await page.screenshot({ path: `design/parity/${name}.png` });
}

/** Make the page report Windows to `isWindows()` (src/keymap.ts). */
export async function forceWindows(page: Page): Promise<void> {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "platform", { value: "Win32", configurable: true });
    Object.defineProperty(navigator, "userAgent", { value: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)", configurable: true });
    Object.defineProperty(navigator, "userAgentData", { value: { platform: "Windows", mobile: false, brands: [] }, configurable: true });
  });
}

/**
 * Make a Windows page (Chromium on a Windows host) report Linux; leave any
 * other page as it is. For tests of the macOS / Linux behaviour that the
 * stub's POSIX world needs (its home is /Users/me, so a Windows page rightly
 * asks for a drive-letter path) or that draws the macOS / Linux window
 * controls. The Windows behaviour has its own tests (`forceWindows`:
 * windows-titlebar.spec.ts; the Windows path rules: tests/validation-cases.json).
 */
export async function posixPage(page: Page): Promise<void> {
  await page.addInitScript(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    if (!(/^win/i.test(nav.userAgentData?.platform ?? nav.platform ?? "") || /Windows/.test(nav.userAgent))) return;
    Object.defineProperty(navigator, "platform", { value: "Linux x86_64", configurable: true });
    Object.defineProperty(navigator, "userAgent", { value: "Mozilla/5.0 (X11; Linux x86_64)", configurable: true });
    Object.defineProperty(navigator, "userAgentData", { value: { platform: "Linux", mobile: false, brands: [] }, configurable: true });
  });
}

/** Restart the sandbox of the side panel, and say yes to its question. */
export async function restartFromPanel(page: Page): Promise<void> {
  const panel = page.locator("nsb-ws-drawer");
  await panel.locator('.act[data-action="restart"]').click();
  await panel.locator('nsb-dialog.confirm[heading^="Restart "]').getByRole("button", { name: "Restart", exact: true }).click();
}

/** Pick the project `id` in the sheet, as its picker does. */
export async function pickProject(sheet: Locator, id: string): Promise<void> {
  await sheet.locator("nsb-select#project").evaluate((el, value) => el.dispatchEvent(new CustomEvent("change", { detail: { value }, bubbles: true })), id);
}

/** Add a folder (its path) or a Git repository (its address or path) only for this sandbox. */
export async function addSource(sheet: Locator, kind: "Folders" | "Git repositories", value: string): Promise<void> {
  await sheet.getByRole("radiogroup", { name: "Works with" }).getByRole("radio", { name: kind }).click();
  const list = sheet.locator("nsb-source-list[pick]");
  await list.getByRole("button", { name: /^Add (folder|repository)$/ }).click();
  await list.getByRole("combobox").fill(value);
  await list.getByRole("combobox").press("Enter");
}

/** Type the name of a model that the agent's list doesn't have. */
export async function typeModel(sheet: Locator, name: string): Promise<void> {
  await sheet.getByRole("combobox", { name: "Model" }).click();
  await sheet.getByRole("option", { name: "Another model" }).click();
  await sheet.getByRole("textbox", { name: "Name of the model" }).fill(name);
  await sheet.getByRole("textbox", { name: "Name of the model" }).press("Tab");
}

/** The box of one kind in the launch form's "What it gets". */
export function getsBox(sheet: Locator, kind: string): Locator {
  return sheet.locator("nsb-gets").getByRole("region", { name: kind, exact: true });
}

/** Tick or untick entries of `kind` in its drawer, and use them. */
export async function chooseGets(sheet: Locator, kind: string, ...names: string[]): Promise<void> {
  await sheet.getByRole("button", { name: `Choose ${kind}`, exact: true }).click();
  const drawer = sheet.locator("nsb-gets nsb-sheet");
  for (const name of names) await drawer.getByRole("checkbox", { name: `Use ${name}`, exact: true }).click();
  await drawer.getByRole("button", { name: "Use these" }).click();
  await expect(sheet.getByRole("dialog", { name: `${kind} for this sandbox` })).toBeHidden();
}

/** Click Launch while a field is wrong: the form stays and says why. */
export async function refuses(sheet: Locator, launch: Locator, why: string | RegExp): Promise<void> {
  await launch.click();
  await expect(sheet.locator(":scope > footer small.err")).toHaveText(why);
  await expect(sheet).toBeVisible();
}
