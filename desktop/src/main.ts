import "./styles/fonts.css";
// The kit's tokens first: they are a superset of the app's, so they fill the
// names the app lacks (--border-strong, --focus-ring, --accent-ink, motion,
// radii, spacing) while the app's own values still win for shared names.
import "@nanosandbox/ui/tokens.css";
import "./styles/tokens.css";
import { initTheme, migrateLegacyTheme } from "./theme";
import { followSavedSettings, loadSettings } from "./settings";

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

/** Listen for saves made elsewhere before the first read, so none is missed. */
async function followSettings(): Promise<void> {
  try {
    await followSavedSettings();
  } catch (err) {
    console.warn(`nanosb: settings saved outside this page will show after a restart: ${String(err)}`);
  }
}

async function start(): Promise<void> {
  // settings.json (Rust-owned): the sheet's defaults, the theme, terminals.
  // Saves made elsewhere (Provider keys' key_add / key_delete) follow too.
  await Promise.all([loadFonts(), followSettings().then(() => loadSettings()).then(migrateLegacyTheme)]);
  await import("./components/nsb-shell");
}

void start();
