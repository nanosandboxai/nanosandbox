// Open the app in a Playwright page on the test-only IPC stub (ipc-stub.ts).
import type { Page } from "@playwright/test";
import type { DrawerTab } from "../../src/drawer";
import { STUB_BUNDLE, type StubConfig } from "./config";
import type { StubScreen } from "./ipc-stub";

/** Load the app with the stub serving `screen` (and, on `sb`, the drawer's `tab`). */
export async function openScreen(page: Page, screen: StubScreen, tab: DrawerTab | null = null): Promise<void> {
  const config: StubConfig = { screen, tab };
  await page.addInitScript((c: StubConfig) => {
    window.__NSB_STUB__ = c;
  }, config);
  await page.addInitScript({ path: STUB_BUNDLE });
  await page.goto("/");
}

/** Make the page report Windows to `isWindows()` (src/keymap.ts). */
export async function forceWindows(page: Page): Promise<void> {
  await page.addInitScript(() => {
    Object.defineProperty(navigator, "platform", { value: "Win32", configurable: true });
    Object.defineProperty(navigator, "userAgent", { value: "Mozilla/5.0 (Windows NT 10.0; Win64; x64)", configurable: true });
    Object.defineProperty(navigator, "userAgentData", { value: { platform: "Windows", mobile: false, brands: [] }, configurable: true });
  });
}
