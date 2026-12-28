// What each remote MCP server needs before an agent can use it, checked when
// it is added or ticked (docs/superpowers/plans/2026-12-16-mcp-connect-rows.md):
// `mcp_check` probes the server, saves the answer on the entry
// (`McpEntry.check`) and may turn OAuth on. A row then ends in one plain
// action, like Claude's Connectors list: **Connect** / **Reconnect** (the
// app's sign-in broker, `mcp-auth.ts`), **Add token** (the Edit dialog on
// its Headers), or nothing. Nothing here is ever awaited by Apply or Create.
import { mcpCheck, mcpIgnore } from "./ipc/mcp";
import { notify, type NotifyOptions } from "./notices";
import { errorText, notifyError } from "./errors";
import { listNames } from "./bulk";
import { MCP_SOURCE } from "./mcp";
import { PROXY_DOWN_TEXT, authStatus as currentAuthStatus } from "./mcp-auth";
import type { McpAuthStatus } from "./ipc/bindings/McpAuthStatus";
import type { McpEntry } from "./ipc/bindings/McpEntry";

/** A saved check is trusted this long; an older one is checked again when a row shows it. */
export const CHECK_FRESH_MS = 24 * 60 * 60 * 1000;

/** Window event: a check started or ended (detail: the server id). */
export const MCP_CHECK_CHANGED = "nsb-mcp-check-changed";

/** "Couldn't check": the MCP page's status for a server whose check failed. */
export const CHECK_FAILED_TEXT = "Couldn't check";

/** "Couldn't refresh": a signed-in server whose sign-in could not be refreshed (e.g. the network was down). */
export const REFRESH_FAILED_TEXT = "Couldn't refresh";

/** Where a row is drawn: a sandbox's list (panel, drawer, New sandbox) or the MCP servers page. */
export type RowPlace = "panel" | "page";

/** The end of a server's row (the Design table). */
export type RowAction =
  | { kind: "none" }
  | { kind: "checking" }
  /** Sign in through the app's broker; `disabled` with `reason` while its proxy isn't running. */
  | { kind: "connect"; disabled: boolean; reason: string }
  | { kind: "connecting" }
  /** The MCP page only: "Connected" and Disconnect. */
  | { kind: "connected" }
  | { kind: "reconnect"; disabled: boolean; reason: string }
  /** The Edit dialog on its Headers (`key`: the header to focus; `reason`: its tooltip, e.g. a value missing from the secret store). */
  | { kind: "add-token"; key: string | null; reason: string }
  /** The MCP page only: "Couldn't check" (`detail` as its tooltip) and Check again. */
  | { kind: "unknown"; detail: string }
  /** The sign-in is kept but its refresh failed: "Couldn't refresh" (`detail` as its tooltip) and Try again. */
  | { kind: "retry"; detail: string };

export interface RowOptions {
  place: RowPlace;
  /** `mcp_check` runs for it now. */
  checking?: boolean;
  /** The app's sign-in proxy isn't running (Connect can't work). */
  proxyDown?: boolean;
  /** This session's check refused (e.g. a secret header's value is missing). */
  failure?: string | null;
}

const NONE: RowAction = { kind: "none" };

/** Whether `entry` is reached by URL (only those are checked). */
export function isRemote(entry: McpEntry): boolean {
  return entry.transport.kind !== "stdio";
}

/**
 * The end of `entry`'s row (pure; the Design table): Checking while its
 * check runs; for a server that signs in with OAuth in the app, Connect /
 * Connecting / Reconnect by its sign-in (`auth`; signed in: nothing in a
 * sandbox's list, "Connected" with Disconnect on the page; a sign-in whose
 * refresh failed: "Couldn't refresh" with Try again; no usable sign-in:
 * Connect; the proxy still starting: nothing yet); for one that
 * wants a token (`key`, or `oauth` kept because it has secret headers: the
 * token was refused), Add token; `unknown` or a failed check: nothing in a
 * sandbox's list, "Couldn't check" with Check again on the page. A server
 * the user ignores shows nothing in a sandbox's list; the page keeps it.
 */
export function rowAction(entry: McpEntry, auth: McpAuthStatus | undefined, opts: RowOptions): RowAction {
  if (!isRemote(entry)) return NONE;
  const page = opts.place === "page";
  if (!page && entry.sign_in_ignored === true) return NONE;
  if (opts.checking === true) return { kind: "checking" };
  if (entry.auth?.kind === "oauth") {
    const down = opts.proxyDown === true;
    const reason = down ? PROXY_DOWN_TEXT : "";
    if (down) return auth?.state === "expired" ? { kind: "reconnect", disabled: true, reason } : { kind: "connect", disabled: true, reason };
    switch (auth?.state) {
      case undefined:
      case "starting":
        // Its sign-in isn't read yet, or the proxy is still starting (read
        // again once it has): nothing rather than a flash of Connect.
        return NONE;
      case "signing_in":
        return { kind: "connecting" };
      case "signed_in":
        return page ? { kind: "connected" } : NONE;
      case "expired":
        return { kind: "reconnect", disabled: false, reason };
      case "refresh_failed":
        // The sign-in is kept; the server or the network failed: try again, not sign in again.
        return { kind: "retry", detail: auth.error ?? "" };
      default:
        return { kind: "connect", disabled: false, reason };
    }
  }
  const failure = opts.failure ?? null;
  if (failure !== null) {
    // A secret header's value is gone from the secret store: the agent fails on it too, so retype it.
    const key = missingSecretKey(failure);
    if (key !== null) return { kind: "add-token", key, reason: missingValueText(key) };
    return page ? { kind: "unknown", detail: failure } : NONE;
  }
  switch (entry.check?.result) {
    case "key":
    case "oauth":
      return { kind: "add-token", key: null, reason: "" };
    case "unknown":
      return page ? { kind: "unknown", detail: entry.check.detail ?? "" } : NONE;
    default:
      return NONE;
  }
}

/** The header whose value the core said is missing from the secret store (mcp_store.rs `resolve`), or null. */
export function missingSecretKey(failure: string): string | null {
  return /the value of (.+?) is not in the secret store/.exec(failure)?.[1] ?? null;
}

/** Add token's tooltip for a header whose value is missing. */
export function missingValueText(key: string): string {
  return `The value of ${key} is missing`;
}

/** What `entry` still needs before an agent can use it (ignored ones: nothing): sign-in, a token, or null. */
export function needsAction(entry: McpEntry, auth: McpAuthStatus | undefined, proxyDown = false): "connect" | "token" | null {
  const a = rowAction(entry, auth, { place: "panel", proxyDown });
  if (a.kind === "connect" || a.kind === "reconnect") return "connect";
  if (a.kind === "add-token") return "token";
  return null;
}

/**
 * The one notification after an Apply or a Create when servers `sandbox`
 * uses still need the user: "sentry needs you to connect" / "… to add a
 * token" (both clauses when both); null when none does.
 */
export function connectNotice(sandbox: string, entries: readonly McpEntry[], status: (id: string) => McpAuthStatus | undefined = currentAuthStatus): NotifyOptions | null {
  const connect: string[] = [];
  const token: string[] = [];
  for (const e of entries) {
    const need = needsAction(e, status(e.id));
    if (need === "connect") connect.push(e.name);
    else if (need === "token") token.push(e.name);
  }
  if (connect.length === 0 && token.length === 0) return null;
  const clause = (names: string[], what: string) => `${listNames(names)} ${names.length === 1 ? "needs" : "need"} you to ${what}`;
  const parts = [...(connect.length > 0 ? [clause(connect, "connect")] : []), ...(token.length > 0 ? [clause(token, "add a token")] : [])];
  const n = connect.length + token.length;
  return {
    tone: "info",
    title: parts.join(", and "),
    detail: `${sandbox} can't use ${n === 1 ? "it" : "them"} until then: Connect or Add token on ${n === 1 ? "its row" : "their rows"}.`,
    source: MCP_SOURCE
  };
}

// ── checks (one in flight per server) ───────────────────────────────────

/** Checks running now, by server id. */
const running = new Map<string, Promise<void>>();
/** What each started check was for (its settings), by id: started once per settings in 24 h. */
const started = new Map<string, { sig: string; at: number }>();
/** A check the core refused, by id, for these settings: not tried again this session unless forced. */
const failed = new Map<string, { sig: string; text: string }>();

/** What a check depends on: a change (an edit) checks it again. */
function signature(entry: McpEntry): string {
  const t = entry.transport;
  return JSON.stringify([t.kind, t.kind === "stdio" ? "" : t.url, t.kind === "stdio" ? [] : t.headers.map((h) => [h.key, h.value, h.secret_id]), entry.auth?.kind ?? "none"]);
}

function announce(id: string): void {
  window.dispatchEvent(new CustomEvent<string>(MCP_CHECK_CHANGED, { detail: id }));
}

/** Whether server `id` is being checked now. */
export function isChecking(id: string): boolean {
  return running.has(id);
}

/** Why `entry`'s check failed this session (for its current settings), or null. */
export function checkFailure(entry: McpEntry): string | null {
  const f = failed.get(entry.id);
  return f && f.sig === signature(entry) ? f.text : null;
}

/** Call `cb` when a check starts or ends; returns the unsubscribe. */
export function onCheckChanged(cb: () => void): () => void {
  window.addEventListener(MCP_CHECK_CHANGED, cb);
  return () => window.removeEventListener(MCP_CHECK_CHANGED, cb);
}

function due(entry: McpEntry, now: number): boolean {
  if (entry.check && now - entry.check.checked_ms < CHECK_FRESH_MS) return false;
  const sig = signature(entry);
  if (failed.get(entry.id)?.sig === sig) return false;
  const s = started.get(entry.id);
  return !(s && s.sig === sig && now - s.at < CHECK_FRESH_MS);
}

/**
 * Check every remote server in `entries` whose saved check is missing or
 * older than 24 h (`force`: each of them now, as Check again), each on its
 * own and at most one at a time per server. Never awaited by Apply or
 * Create: the answer is saved by the core, which tells every list
 * (`mcp_check` → `announceMcpChanged`). A refusal (a stdio server, a secret
 * header's value missing) is kept for the session and shown on the page.
 */
export function ensureChecked(entries: readonly McpEntry[], opts: { force?: boolean } = {}): void {
  const now = Date.now();
  for (const entry of entries) {
    if (!isRemote(entry) || running.has(entry.id)) continue;
    if (opts.force !== true && !due(entry, now)) continue;
    const id = entry.id;
    const sig = signature(entry);
    started.set(id, { sig, at: now });
    failed.delete(id);
    const run = mcpCheck(id)
      .then(
        () => undefined,
        (err: unknown) => {
          failed.set(id, { sig, text: errorText(err) });
          console.info(`nanosb: MCP server ${entry.name} not checked: ${errorText(err)}`);
        }
      )
      .finally(() => {
        running.delete(id);
        announce(id);
      });
    running.set(id, run);
    announce(id);
  }
}

/** Ignore what `entry`'s check asks for (sandbox lists stop showing its action; the MCP page keeps it). */
export async function ignoreSignIn(entry: McpEntry, ignored = true): Promise<void> {
  try {
    await mcpIgnore(entry.id, ignored);
    if (ignored) notify({ tone: "info", title: `${entry.name} won't ask again in sandboxes`, detail: "Connect stays on the MCP servers page; editing its URL or headers brings it back.", source: MCP_SOURCE });
  } catch (err) {
    notifyError(`Could not ignore ${entry.name}`, err, { source: MCP_SOURCE });
  }
}

/** For tests: forget every check this session started or saw fail. */
export function resetMcpCheckForTests(): void {
  running.clear();
  started.clear();
  failed.clear();
}
