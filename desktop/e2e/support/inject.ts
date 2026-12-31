// Entry of the bundled IPC stub (global-setup.ts → STUB_BUNDLE). It runs as a
// Playwright init script, before the app's own scripts: it installs the stub
// as `window.__TAURI_INTERNALS__`, then puts the shell into the screen's state
// once `<nsb-shell>` is defined.
import type { StubConfig } from "./config";
import { installStub, showScreen, stubTab } from "./ipc-stub";

const config: StubConfig | undefined = window.__NSB_STUB__;
if (config) {
  const screen = installStub(config.screen);
  if (screen) {
    void customElements.whenDefined("nsb-shell").then(async () => {
      const shell = document.querySelector("nsb-shell");
      if (shell) await showScreen(shell, screen, config.tab === null ? null : stubTab(config.tab));
    });
  }
}
