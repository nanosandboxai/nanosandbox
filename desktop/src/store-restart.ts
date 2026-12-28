// After a store delete (Skills or MCP servers page): the sandboxes that
// used the deleted items are applied now and the running ones restarted,
// the same IPC as the sandbox panel's Apply and Restart now. One
// notification says how it went.
import { shortList } from "./bulk";
import type { NotifyOptions } from "./notices";
import { errorText } from "./errors";
import { sandboxAction, sandboxesList, toApiError } from "./ipc/client";
import { endsWith } from "./sandboxes";
import { sandboxSkillsApply, sandboxSkillsGet } from "./ipc/skills";
import { sandboxMcpApply, sandboxMcpGet } from "./ipc/mcp";

/** Which store's sandbox files to apply. */
export type StoreKind = "skills" | "mcp";

/** What {@link applyAndRestart} did, by sandbox name. */
export interface ApplyOutcome {
  /** Applied and restarted (it was running). */
  restarted: string[];
  /** Applied only (it was stopped: it loads them at its next start). */
  applied: string[];
  /** Its apply (`"apply"`) or, after a good apply, its restart (`"restart"`) failed. */
  failed: { sandbox: string; err: unknown; stage: "apply" | "restart" }[];
}

/**
 * Apply each of `sandboxes` with its saved picks (`sandbox_skills_apply` /
 * `sandbox_mcp_apply`, as the panel's Apply) and restart those that run
 * (`sandbox_action` restart, as the panel's Restart now). One by one; a
 * failure is kept and the rest go on. `progress` gets "Applying to <name>"
 * and "Restarting <name>" (the busy confirm's status line).
 */
export async function applyAndRestart(kind: StoreKind, sandboxes: readonly string[], progress: (text: string) => void = () => undefined): Promise<ApplyOutcome> {
  const out: ApplyOutcome = { restarted: [], applied: [], failed: [] };
  for (const sandbox of sandboxes) {
    let running: boolean;
    try {
      progress(`Applying to ${sandbox}`);
      running =
        kind === "skills"
          ? (await sandboxSkillsApply(sandbox, (await sandboxSkillsGet(sandbox)).picks)).running
          : (await sandboxMcpApply(sandbox, (await sandboxMcpGet(sandbox)).picks)).running;
    } catch (err) {
      out.failed.push({ sandbox, err, stage: "apply" });
      continue;
    }
    if (!running) {
      out.applied.push(sandbox);
      continue;
    }
    try {
      progress(`Restarting ${sandbox}`);
      await sandboxAction(sandbox, "restart");
      out.restarted.push(sandbox);
    } catch (err) {
      out.failed.push({ sandbox, err, stage: "restart" });
    }
  }
  return out;
}

/**
 * The one notification of a Delete and restart: the delete's own notice
 * (`base`: "pdf deleted", or a bulk delete's with its failures) with what
 * the restart pass did added to its detail. A failed apply or restart
 * makes it an error and says so in the title ("could not apply to a",
 * "b was updated but could not restart"); the raw errors go to the bell.
 */
export function deleteAndRestartNotice(base: NotifyOptions, out: ApplyOutcome): NotifyOptions {
  const parts = [
    base.detail ?? "",
    out.restarted.length > 0 ? `Restarted ${shortList(out.restarted)}.` : "",
    out.applied.length > 0 ? `Applied to ${shortList(out.applied)} (stopped: loads on next start).` : "",
    ...out.failed.map((f) => `${f.sandbox}: ${errorText(f.err)}`)
  ].filter((p) => p !== "");
  const detail = parts.length > 0 ? parts.join(" ") : undefined;
  if (out.failed.length === 0) return { ...base, detail };
  const notApplied = out.failed.filter((f) => f.stage === "apply").map((f) => f.sandbox);
  const notRestarted = out.failed.filter((f) => f.stage === "restart").map((f) => f.sandbox);
  const what = [
    notApplied.length > 0 ? `could not apply to ${shortList(notApplied)}` : "",
    notRestarted.length > 0 ? `${shortList(notRestarted)} ${notRestarted.length === 1 ? "was" : "were"} updated but could not restart` : ""
  ].filter((p) => p !== "");
  const raw = [
    base.raw ?? "",
    ...out.failed.map((f) => {
      const e = toApiError(f.err);
      return `${f.sandbox}: ${e.code}: ${e.message}`;
    })
  ]
    .filter((p) => p !== "")
    .join("\n");
  return { ...base, tone: "error", title: `${base.title}; ${what.join("; ")}`, detail, raw };
}

/**
 * The delete confirm's body when sandboxes use what is deleted: names them,
 * says it is removed from them and that running ones restart to drop it.
 */
export function usedDeleteBody(what: string, users: readonly string[], extra = ""): string {
  const them = users.length === 1 ? "that sandbox" : "those sandboxes";
  return `Used by ${shortList(users)}. Deleting removes ${what}${extra} from the store and from ${them}; running ones restart to drop it. Delete alone leaves ${users.length === 1 ? "it" : "them"} to load the change at ${users.length === 1 ? "its" : "their"} next Apply.`;
}

/** What a restart of `users` may end with their runs (`Confirm.ends`); nothing when the list can't be read (then none is restarted either). */
export async function usersEnds(users: readonly string[]): Promise<string[]> {
  const list = await sandboxesList().catch(() => null);
  return endsWith(...(list?.rows ?? []).filter((r) => users.includes(r.name)));
}

/** A delete confirm's line when the sandboxes using it could not be read. */
export const USAGE_UNKNOWN = "The app couldn't tell which sandboxes use it.";

/** The two actions' labels. */
export const DELETE_AND_RESTART = "Delete and restart";
export const DELETE_ONLY = "Delete";
