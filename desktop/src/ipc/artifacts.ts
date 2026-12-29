// Typed wrappers for the Artifacts library and the files of a sandbox
// (commands/artifacts.rs). Only names, sizes and paths travel, never content.
import { call } from "./client";
import { announceArtifactsChanged } from "../artifacts-sync";
import type { AddedArtifact } from "./bindings/AddedArtifact";
import type { ArtifactEntry } from "./bindings/ArtifactEntry";
import type { ArtifactInput } from "./bindings/ArtifactInput";
import type { ArtifactRow } from "./bindings/ArtifactRow";
import type { ArtifactUpdate } from "./bindings/ArtifactUpdate";
import type { ChosenFile } from "./bindings/ChosenFile";
import type { Given } from "./bindings/Given";
import type { KeepArtifact } from "./bindings/KeepArtifact";
import type { NewArtifact } from "./bindings/NewArtifact";
import type { PutHandle } from "./bindings/PutHandle";
import type { SandboxArtifact } from "./bindings/SandboxArtifact";

// ── the library ─────────────────────────────────────────────────────────

/** The library's files, each with the sandboxes that have it. */
export function artifactsList(): Promise<ArtifactRow[]> {
  return call<ArtifactRow[]>("artifacts_list");
}

/** Name, size and what is wrong with files the user chose or dropped. */
export function artifactsCheck(paths: string[]): Promise<ChosenFile[]> {
  return call<ChosenFile[]>("artifacts_check", { paths });
}

/** Add files; each says on its own why it was not added. */
export async function artifactsAdd(items: NewArtifact[], given: Given): Promise<AddedArtifact[]> {
  const out = await call<AddedArtifact[]>("artifacts_add", { items, given });
  announceArtifactsChanged(null);
  return out;
}

/** Save a file's name and who gets it, and with `path` its new content. */
export async function artifactSave(input: ArtifactInput): Promise<ArtifactEntry> {
  const out = await call<ArtifactEntry>("artifact_save", { input });
  announceArtifactsChanged(null);
  return out;
}

/** Delete a file from the library; sandboxes keep their copy. */
export async function artifactDelete(id: string): Promise<void> {
  await call<void>("artifact_delete", { id });
  announceArtifactsChanged(null);
}

/** Copy a file to `folder` on this computer; answers with the path it got. */
export function artifactExport(id: string, folder: string): Promise<string> {
  return call<string>("artifact_export", { id, folder });
}

// ── the files of a sandbox ──────────────────────────────────────────────

/** A sandbox's files; `ask` also looks inside it for what changed or went. */
export function sandboxArtifacts(sandbox: string, ask: boolean): Promise<SandboxArtifact[]> {
  return call<SandboxArtifact[]>("sandbox_artifacts", { sandbox, ask });
}

/** Put library files (`ids`) and files of this computer (`paths`) into a sandbox; progress arrives on `app://upload`. */
export function sandboxArtifactsPut(sandbox: string, ids: string[], paths: string[]): Promise<PutHandle> {
  return call<PutHandle>("sandbox_artifacts_put", { sandbox, ids, paths });
}

/** Take the library's version; `"changed"`: the sandbox changed its copy, so nothing happened without `force`. */
export async function sandboxArtifactUpdate(sandbox: string, name: string, force: boolean): Promise<ArtifactUpdate> {
  const out = await call<ArtifactUpdate>("sandbox_artifact_update", { sandbox, name, force });
  announceArtifactsChanged(sandbox);
  return out;
}

export async function sandboxArtifactRemove(sandbox: string, name: string): Promise<void> {
  await call<void>("sandbox_artifact_remove", { sandbox, name });
  announceArtifactsChanged(sandbox);
}

/** Copy a file of a sandbox into the library. */
export async function sandboxArtifactKeep(input: KeepArtifact): Promise<ArtifactEntry> {
  const out = await call<ArtifactEntry>("sandbox_artifact_keep", { input });
  announceArtifactsChanged(null);
  return out;
}
