// Shared between the Playwright side (app.ts, global-setup.ts) and the
// injected stub bundle (inject.ts).
import { fileURLToPath } from "node:url";

/** Which stub screen the page boots into, set by `openScreen` before the bundle runs. */
export interface StubConfig {
  screen: string;
  /** The Sandboxes drawer tab on the `sb` screen; null for Overview. */
  tab: string | null;
}

declare global {
  interface Window {
    __NSB_STUB__?: StubConfig;
  }
}

/** The IPC stub bundled for `page.addInitScript` (written by global-setup.ts). */
export const STUB_BUNDLE = fileURLToPath(new URL("../../node_modules/.cache/nsb-e2e/ipc-stub.js", import.meta.url));
