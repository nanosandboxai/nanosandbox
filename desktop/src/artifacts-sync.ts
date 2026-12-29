// Keeps every view of the Artifacts library and of a sandbox's files in step
// (the page, the sandbox panel, New sandbox): a window event after a change.

/** Window event: a sandbox's files (`sandbox`) or the library (`sandbox: null`) changed. */
export const ARTIFACTS_CHANGED_EVENT = "nsb-artifacts-changed";

export interface ArtifactsChangedDetail {
  /** The sandbox whose files changed; `null`: the library changed (every view may show it). */
  sandbox: string | null;
}

/** Say that `sandbox`'s files (or, with `null`, the library) changed. */
export function announceArtifactsChanged(sandbox: string | null): void {
  window.dispatchEvent(new CustomEvent<ArtifactsChangedDetail>(ARTIFACTS_CHANGED_EVENT, { detail: { sandbox } }));
}
