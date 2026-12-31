import { open as openDialog } from "@tauri-apps/plugin-dialog";
import type { SandboxAction } from "../ipc/bindings/SandboxAction";
import type { SandboxRow } from "../ipc/bindings/SandboxRow";
import type { UnsavedFiles } from "../ipc/bindings/UnsavedFiles";
import {
  sandboxesProjectWork,
  sandboxesUnsavedFiles,
  sandboxSaveFiles,
  sandboxSaveWork,
  sandboxStopAndRemove,
  toApiError
} from "../ipc/client";
import { LOST_WITH_IT, lossText } from "../changed-files";
import { notify } from "../notices";
import { askUnsaved, whileRemoving } from "../quit-guard";
import { endsWith, isStopped, snapshotLost } from "../sandboxes";
import type { Confirm } from "./confirm-dialog";

/** Delete refused for what the sandbox's own disk may have (Windows). */
const ON_ITS_DISK = ["UnsavedWork", "UnsavedWorkStuck", "SavedWork"] as const;
type OnItsDisk = (typeof ON_ITS_DISK)[number];
const onItsDisk = (code: string): code is OnItsDisk => ON_ITS_DISK.some((c) => c === code);

/** The view that asks: the Sandboxes page or the sandbox panel. */
export interface DeleteHost {
  /** The sandbox's row as the core last sent it. */
  row: (name: string) => SandboxRow | null;
  /** Show this confirm (one that a run asks for replaces the one that runs). */
  ask: (c: Confirm) => void;
  /** Run `fn`, showing meanwhile that `action` was asked for on `name`. */
  track: <T>(name: string, action: SandboxAction, fn: () => Promise<T>) => Promise<T>;
  /** Its work is being saved before the delete (`on`), or no longer. */
  saving?: (name: string, on: boolean) => void;
  /** The view, for a notification. */
  source: string;
}

/** Delete it once nothing refuses (`lose`: even what could not be saved). */
function remove(host: DeleteHost, name: string, lose = false): Promise<unknown> {
  return host.track(name, "remove", () => whileRemoving(name, () => (lose ? sandboxStopAndRemove(name, true) : sandboxStopAndRemove(name))));
}

/**
 * Confirm a delete (sketch 2c″): "It is deleted with its state.", "It is
 * stopped first." and "Stop and delete" for a running one, "Project work
 * is saved to its branch first." when it has some. The core stops and
 * waits for a sandbox that is not stopped (its row may be stale), saves
 * its project work, then removes it: the dialog stays busy meanwhile and
 * keeps a refusal.
 */
export async function askDelete(host: DeleteHost, name: string): Promise<void> {
  // A file of it open with unsaved edits: Save / Discard / Cancel first.
  if (!(await askUnsaved([name]))) return;
  const row = host.row(name);
  const running = row !== null && !isStopped(row);
  // If the core cannot tell, say so anyway (the save runs whenever there is a clone).
  const [work, lost] = await Promise.all([
    sandboxesProjectWork([name]).catch((): string[] => [name]),
    sandboxesUnsavedFiles([name]).catch((): UnsavedFiles[] => [])
  ]);
  const files = lost.find((u) => u.sandbox === name) ?? null;
  if (files && !files.unknown) {
    host.ask({ ...saveAndDelete(host, name, running, files), ends: endsWith(row) });
    return;
  }
  host.ask({
    title: `Delete ${name}?`,
    body: [
      "It is deleted with its state.",
      ...(running ? [`It is stopped first.${snapshotLost(row)}`] : []),
      ...(work.includes(name) ? ["Project work is saved to its branch first."] : []),
      "This cannot be undone.",
      ...(files?.unknown ? [LOST_WITH_IT] : [])
    ].join(" "),
    ends: endsWith(row),
    label: running ? "Stop and delete" : "Delete",
    stay: true,
    run: async (progress) => {
      progress?.(running ? "Stopping…" : "Deleting…");
      try {
        await remove(host, name);
      } catch (err) {
        const e = toApiError(err);
        if (onItsDisk(e.code)) host.ask(loseWork(host, name, e.message, e.code));
        else if (e.code === "SaveFailed") host.ask(keepClone(host, name, e.message));
        else throw err;
      }
    }
  });
}

/**
 * A sandbox with no project whose files are only in it (sketch 3n): Save
 * and delete (the folder dialog, every group copied, then the delete;
 * nothing is deleted unless every file was saved), or delete without
 * saving.
 */
function saveAndDelete(host: DeleteHost, name: string, running: boolean, files: UnsavedFiles): Confirm {
  const one = files.groups.length === 1;
  return {
    title: `Delete ${name}?`,
    body: `${running ? "It is stopped first and deleted" : "It is deleted"} with its state. This cannot be undone. ${lossText(files)} ${one ? "is" : "are"} only in this sandbox and would be deleted.`,
    label: "Save and delete",
    stay: true,
    alt: { label: "Delete without saving", run: async () => void (await remove(host, name)) },
    run: async (progress) => {
      const dest = await openDialog({ directory: true, multiple: false, title: `Save the files of ${name} to a folder` });
      if (dest === null || Array.isArray(dest)) throw { code: "Cancelled", message: "No folder was chosen: nothing was deleted." };
      for (const g of files.groups) {
        progress?.(`Saving ${g.name}…`);
        const res = await sandboxSaveFiles(name, g.group, dest);
        if (res.differs.length > 0) throw { code: "Conflict", message: `${res.dest} has other copies of ${res.differs.length} ${res.differs.length === 1 ? "file" : "files"}: choose another folder. Nothing was deleted.` };
        if (res.skipped.length > 0) throw { code: "Conflict", message: `Not every file was saved (${res.skipped.map((x) => x.path).join(", ")}). Nothing was deleted.` };
      }
      progress?.(running ? "Stopping…" : "Deleting…");
      await remove(host, name);
      notify({ tone: "success", title: `Saved and deleted ${name}`, detail: `Its files are in ${dest}.`, source: host.source });
    }
  };
}

/**
 * Its work is on its own disk alone (Windows, `why`): Save and delete (start
 * it without its workload, stop it, which saves, and delete it only if all
 * of it was saved; else this again with what is still missing), or delete
 * it and lose that work. `UnsavedWorkStuck` (what is missing must be fixed in
 * the sandbox, or it does not start) offers only the latter, and so does
 * `SavedWork`: all was saved that a save brings, which is not all there may be.
 */
function loseWork(host: DeleteHost, name: string, why: string, code: OnItsDisk): Confirm {
  const canSave = code === "UnsavedWork";
  const saved = code === "SavedWork";
  const save = async (): Promise<void> => {
    host.saving?.(name, true);
    try {
      await host.track(name, "restart", () => sandboxSaveWork(name));
      await remove(host, name);
    } catch (err) {
      const e = toApiError(err);
      if (!onItsDisk(e.code)) throw err;
      host.ask(loseWork(host, name, e.message, e.code));
    } finally {
      host.saving?.(name, false);
    }
  };
  return {
    title: saved ? `Delete ${name} and its disk?` : `${name}'s work is only on its disk`,
    body: canSave ? `${why} Save and delete starts it without its workload, stops it to save its work, then deletes it.` : why,
    label: saved ? "Delete anyway" : "Delete without saving",
    stay: true,
    alt: canSave ? { label: "Save and delete", plain: true, run: save } : undefined,
    run: async (progress) => {
      progress?.("Deleting…");
      await remove(host, name, true);
    }
  };
}

/** Its project work can't be saved (`why`): go on, and leave the clone where it is? */
function keepClone(host: DeleteHost, name: string, why: string): Confirm {
  return {
    title: `Could not save ${name}'s work`,
    body: why,
    label: "Delete anyway",
    stay: true,
    run: async (progress) => {
      progress?.("Deleting…");
      await remove(host, name, true);
    }
  };
}
