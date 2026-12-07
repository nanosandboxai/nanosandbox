// Desktop theme: dark | light | system. Applied as `data-theme` on <html>
// (tokens.css), remembered per viewer in localStorage, announced with a
// window `nsb-theme` event so xterm panes can follow.

export type Theme = "dark" | "light" | "system";

export const THEMES: readonly Theme[] = ["dark", "light", "system"];
export const THEME_EVENT = "nsb-theme";
const STORAGE_KEY = "nsb.theme";

export function isTheme(value: string): value is Theme {
  return (THEMES as readonly string[]).includes(value);
}

/** The remembered theme, or `dark` when none/unreadable. */
export function storedTheme(): Theme {
  try {
    const v = window.localStorage.getItem(STORAGE_KEY);
    return v !== null && isTheme(v) ? v : "dark";
  } catch (err) {
    console.warn(`nanosb: could not read the saved theme: ${String(err)}`);
    return "dark";
  }
}

/** Whether `theme` currently renders light (resolving `system`). */
export function isLight(theme: Theme): boolean {
  if (theme === "system") {
    return typeof window.matchMedia === "function" && window.matchMedia("(prefers-color-scheme: light)").matches;
  }
  return theme === "light";
}

/** Apply `theme` (and remember it). `/theme` and Settings call this. */
export function themeSet(theme: Theme): void {
  document.documentElement.dataset.theme = theme;
  try {
    window.localStorage.setItem(STORAGE_KEY, theme);
  } catch (err) {
    console.warn(`nanosb: could not save the theme: ${String(err)}`);
  }
  window.dispatchEvent(new CustomEvent<Theme>(THEME_EVENT, { detail: theme }));
}

/** Apply the remembered theme at startup and follow OS changes for `system`. */
export function initTheme(): void {
  document.documentElement.dataset.theme = storedTheme();
  if (typeof window.matchMedia !== "function") return;
  window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", () => {
    if (document.documentElement.dataset.theme === "system") {
      window.dispatchEvent(new CustomEvent<Theme>(THEME_EVENT, { detail: "system" }));
    }
  });
}
