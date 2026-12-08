import "./styles/fonts.css";
import "./styles/tokens.css";
import { initTheme } from "./theme";

initTheme();

/**
 * Load the bundled faces before the shell mounts: xterm measures its cell
 * size once, from the font that is loaded at that moment.
 */
async function loadFonts(): Promise<void> {
  try {
    await Promise.all([
      document.fonts.load('12px "JetBrains Mono"'),
      document.fonts.load('500 12px "JetBrains Mono"'),
      document.fonts.load("13px Inter"),
      document.fonts.load("500 13px Inter"),
      document.fonts.load("600 13px Inter")
    ]);
  } catch (err) {
    console.warn(`nanosb: could not load the bundled fonts, using fallbacks: ${String(err)}`);
  }
}

async function start(): Promise<void> {
  await loadFonts();
  // Dev-only sketch mock (`?mock=ws|sb|vol|img|first|new|pal|secrets|settings|import`, `&tab=` for the
  // Sandboxes drawer); `import.meta.env.DEV` is
  // false in `vite build`, so the mock module is not bundled.
  const screen = import.meta.env.DEV ? new URLSearchParams(window.location.search).get("mock") : null;
  if (import.meta.env.DEV && screen !== null) {
    const mock = await import("./ipc/mock");
    const installed = mock.installMock(screen);
    await import("./components/nsb-shell");
    const shell = document.querySelector("nsb-shell");
    const tab = mock.mockTab(new URLSearchParams(window.location.search).get("tab"));
    if (installed && shell) await mock.showScreen(shell, installed, tab);
    return;
  }
  await import("./components/nsb-shell");
}

void start();
