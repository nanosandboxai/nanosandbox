// The stub is bundled on its own (global-setup.ts), with its own copy of
// @tauri-apps/api, so the app's `Channel` objects are not `instanceof` the
// stub's class: recognise them by their numeric callback id instead.

/** The callback id of a `Channel` the app passed as an IPC argument, else null. */
export function channelId(value: unknown): number | null {
  if (typeof value !== "object" || value === null || !("id" in value)) return null;
  return typeof value.id === "number" ? value.id : null;
}
