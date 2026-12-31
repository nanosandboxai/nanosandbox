import { announceArtifactsChanged } from "./artifacts-sync";
import { onUpload } from "./ipc/client";
import { sandboxArtifactsPut } from "./ipc/artifacts";
import type { UploadProgress } from "./ipc/bindings/UploadProgress";

/**
 * Put library files (`ids`) and files of this computer (`paths`) into
 * `sandbox`, and wait until they are there: their guest paths, in the order
 * asked. `progress` hears how far it is. A failure rejects with its message.
 */
export async function putArtifacts(sandbox: string, ids: string[], paths: string[], progress: (p: UploadProgress) => void = () => {}): Promise<string[]> {
  let mine: number | null = null;
  // An event can arrive before the command answers with the id.
  const early: UploadProgress[] = [];
  let settle: (p: UploadProgress) => void = () => {};
  const ended = new Promise<UploadProgress>((resolve) => (settle = resolve));
  const hear = (p: UploadProgress): void => {
    if (mine === null) early.push(p);
    else if (p.upload_id !== mine) return;
    else if (p.done || p.error !== null) settle(p);
    else progress(p);
  };
  const stop = await onUpload(hear);
  try {
    const handle = await sandboxArtifactsPut(sandbox, ids, paths);
    mine = handle.upload_id;
    early.forEach(hear);
    const last = await ended;
    if (last.error !== null) throw new Error(last.error);
    return handle.paths;
  } finally {
    stop();
    // Also after a failure: the files before it are there.
    announceArtifactsChanged(sandbox);
  }
}
