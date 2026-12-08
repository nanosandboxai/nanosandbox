import "./styles/fonts.css";
import "./styles/tokens.css";
import { initTheme, migrateLegacyTheme } from "./theme";
import { loadSettings } from "./settings";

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
  // settings.json (Rust-owned): the sheet's defaults, the theme, terminals.
  await Promise.all([loadFonts(), loadSettings().then(migrateLegacyTheme)]);
  await import("./components/nsb-shell");
}

void start();
