// While the launch Keychain import runs, a saved key that has not reached the
// encrypted secret store yet is not "missing": the New sandbox sheet and
// Settings → Provider keys say so, and refresh once the import ends.
import { secretStoreStatus } from "./ipc/settings";

/** Status text shown instead of "Missing" while the import runs. */
export const IMPORTING_TEXT = "Importing your saved keys…";

/** How often the status is polled while the import runs (ms). */
export const IMPORT_POLL_MS = 1000;

/**
 * Report whether a Keychain import runs: `onChange(true)` once one is seen,
 * then `onChange(false)` when it ended (or the status can't be read: the
 * keys then show as they are). Returns a function that stops watching.
 */
export function watchKeychainImport(onChange: (importing: boolean) => void, every = IMPORT_POLL_MS): () => void {
  let stopped = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let seen = false;
  const check = async (): Promise<void> => {
    let importing: boolean;
    try {
      importing = (await secretStoreStatus()).importing;
    } catch {
      // An unreadable status: stop saying "importing" (the keys show as they are).
      importing = false;
    }
    if (stopped) return;
    if (importing) {
      if (!seen) onChange(true);
      seen = true;
      timer = setTimeout(() => void check(), every);
    } else if (seen) {
      onChange(false);
    }
  };
  void check();
  return () => {
    stopped = true;
    clearTimeout(timer);
  };
}
