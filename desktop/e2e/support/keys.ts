// The app's shortcuts as the app in a page sees them. The app picks its keymap
// from the browser's platform (src/keymap.ts `isMac`), not the host's:
// Playwright's WebKit reports macOS on every host, Chromium the host's OS.
// So keys and their labels come from the page, never from `process.platform`
// or `ControlOrMeta` (which follow the host).
import type { Page } from "@playwright/test";
import { defaultBindings, shortcut, type ActionId } from "../../src/keymap";

/** Whether the app in `page` takes itself for macOS (as `isMac()` decides). */
export async function appIsMac(page: Page): Promise<boolean> {
  return page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    return /mac/i.test(nav.userAgentData?.platform ?? nav.platform ?? "") || /Mac OS X|Macintosh/.test(nav.userAgent);
  });
}

/** Whether the app in `page` takes itself for Windows (as `isWindows()` decides). */
export async function appIsWindows(page: Page): Promise<boolean> {
  return page.evaluate(() => {
    const nav = navigator as Navigator & { userAgentData?: { platform?: string } };
    return /^win/i.test(nav.userAgentData?.platform ?? nav.platform ?? "") || /Windows/.test(nav.userAgent);
  });
}

/** A binding of the keymap ("Ctrl+Shift+KeyP") as a key Playwright presses. */
export function asPress(binding: string): string {
  return binding
    .split("+")
    .map((p) => (p === "Ctrl" ? "Control" : p))
    .join("+");
}

/** Press `id`'s first default binding on the app's platform (⌘K, or Ctrl+Shift+P). */
export async function pressAction(page: Page, id: ActionId): Promise<void> {
  const mac = await appIsMac(page);
  const binding = defaultBindings(id, mac, !mac && (await appIsWindows(page)))[0];
  if (!binding) throw new Error(`${id} has no default binding here`);
  await page.keyboard.press(asPress(binding));
}

/** What a menu shows for a default shortcut on `key`: ⌘N, or Ctrl+Shift+N. */
export async function hintOf(page: Page, key: string): Promise<string> {
  return shortcut(key, { mac: await appIsMac(page) });
}

/** The platform's modifier with `key`: Meta+`key`, or Control+Shift+`key`. */
export async function withMod(page: Page, key: string): Promise<string> {
  return (await appIsMac(page)) ? `Meta+${key}` : `Control+Shift+${key}`;
}

/** `text` matched literally inside a RegExp ("Ctrl+Shift+N" has a `+`). */
export function literally(text: string): string {
  return text.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}
