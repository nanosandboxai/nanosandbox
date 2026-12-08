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
