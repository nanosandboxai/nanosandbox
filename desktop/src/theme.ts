// Desktop theme: dark | light | system. Applied as `data-theme` on <html>
// (tokens.css), saved in settings.json (`appearance.theme`, owned by the Rust
// core), announced with a window `nsb-theme` event so xterm panes can follow.
// Earlier versions kept it in localStorage (`nsb.theme`): that value is moved
// into settings.json once ({@link migrateLegacyTheme}).
import { onSettings, patchSettings, settings } from "./settings";
import { toApiError } from "./ipc/client";

export type Theme = "dark" | "light" | "system";

export const THEMES: readonly Theme[] = ["dark", "light", "system"];
export const THEME_EVENT = "nsb-theme";
/** Where earlier versions kept the theme. */
export const LEGACY_THEME_KEY = "nsb.theme";

export function isTheme(value: string): value is Theme {
  return (THEMES as readonly string[]).includes(value);
}

/** The saved theme (settings.json). */
export function storedTheme(): Theme {
  return settings().appearance.theme;
}

/** Whether `theme` currently renders light (resolving `system`). */
export function isLight(theme: Theme): boolean {
  if (theme === "system") {
    return typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: light)").matches;
  }
  return theme === "light";
}

/** Show `theme` now (no save). */
export function applyTheme(theme: Theme): void {
  if (document.documentElement.dataset.theme === theme) return;
  document.documentElement.dataset.theme = theme;
  window.dispatchEvent(new CustomEvent<Theme>(THEME_EVENT, { detail: theme }));
}

/** Apply `theme` and save it in settings.json. `/theme` and Settings call this. */
export function themeSet(theme: Theme): void {
  applyTheme(theme);
  patchSettings({ appearance: { theme } }).catch((err: unknown) => {
    console.warn(`nanosb: could not save the theme: ${toApiError(err).message}`);
  });
}

function legacyTheme(): Theme | null {
  try {
    const v = window.localStorage.getItem(LEGACY_THEME_KEY);
    return v !== null && isTheme(v) ? v : null;
  } catch (err) {
    console.warn(`nanosb: could not read the old saved theme: ${String(err)}`);
    return null;
  }
}

/**
 * Move the theme earlier versions kept in localStorage into settings.json,
 * once (`appearance.theme_migrated`). Call after `loadSettings`.
 */
export async function migrateLegacyTheme(): Promise<void> {
  if (settings().appearance.theme_migrated) return;
  const legacy = legacyTheme();
  try {
    await patchSettings({ appearance: { theme: legacy ?? settings().appearance.theme, theme_migrated: true } });
  } catch (err) {
    console.warn(`nanosb: could not move the saved theme into settings.json: ${toApiError(err).message}`);
    return;
  }
  try {
    window.localStorage.removeItem(LEGACY_THEME_KEY);
  } catch (err) {
    console.warn(`nanosb: could not clear the old saved theme: ${String(err)}`);
  }
}

/**
 * Apply a theme at startup (the old localStorage value avoids a flash until
 * settings.json is read), then follow settings changes and, for `system`,
 * the OS.
 */
export function initTheme(): void {
  document.documentElement.dataset.theme = legacyTheme() ?? storedTheme();
  onSettings((s) => applyTheme(s.appearance.theme));
  if (typeof window.matchMedia !== "function") return;
  window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => {
    if (document.documentElement.dataset.theme === "system") {
      window.dispatchEvent(new CustomEvent<Theme>(THEME_EVENT, { detail: "system" }));
    }
  });
}
