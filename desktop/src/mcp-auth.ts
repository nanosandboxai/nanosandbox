// The sign-in state of the MCP servers the app signs in to with OAuth (the
// sign-in broker, commands/mcp_auth.rs): one store for the page, every
// picker and the panel, kept by `app://mcp-auth` (also sent when a sign-in
// starts), read once with `mcp_auth_status`. A sandbox never restarts for a
// sign-in: its agent reaches the server through the app's proxy. The
// proxy's start notes (`app://mcp-broker`, pulled once with
// `mcp_broker_notes`) become one notification each; that event goes out once
// the start ended (notes or none), and every status is read again then
// (until then servers read "starting"). A sign-in under way can
// be cancelled (`mcp_sign_in_cancel`); the view that started it is kept
// (`signInOrigin`) so a sandbox panel row that started one cancels it when
// it is removed, and no other view's sign-in.
import type { UnlistenFn } from "@tauri-apps/api/event";
import { notify, type NotifyOptions } from "./notices";
import { notifyError } from "./errors";
import { MCP_SOURCE } from "./mcp";
import { MCP_CHANGED_EVENT, type McpChangedDetail } from "./mcp-sync";
import { mcpAuthRetry, mcpAuthStatus, mcpBrokerNotes, mcpSignIn, mcpSignInCancel, mcpSignOut, onMcpAuth, onMcpBroker } from "./ipc/mcp";
import type { BrokerNotes } from "./ipc/bindings/BrokerNotes";
import type { McpAuthStatus } from "./ipc/bindings/McpAuthStatus";
import type { McpEntry } from "./ipc/bindings/McpEntry";

/** Window event: a sign-in state changed (detail: the status, or null after a full read). */
export const MCP_AUTH_CHANGED = "nsb-mcp-auth-changed";

/** Connect's tooltip (off) while the app's sign-in proxy isn't running. */
export const PROXY_DOWN_TEXT = "The app's MCP sign-in proxy isn't running.";

const statuses = new Map<string, McpAuthStatus>();
/** The view that started each sign-in under way (`signIn`'s `origin`). */
const origins = new Map<string, string>();
/** `mcp_auth_status` failed: the proxy can't be reached. */
let proxyDown = false;
/** Set once the event is followed (null: not yet, or reset). */
let following: Promise<void> | null = null;
let unlisten: UnlistenFn | null = null;
/** Broker notes already told (each once per page). */
const told = new Set<string>();
let unlistenBroker: UnlistenFn | null = null;
let brokerFollowed = false;

function changed(detail: McpAuthStatus | null): void {
  window.dispatchEvent(new CustomEvent<McpAuthStatus | null>(MCP_AUTH_CHANGED, { detail }));
}

function put(status: McpAuthStatus): void {
  if (status.state !== "signing_in") origins.delete(status.id);
  statuses.set(status.id, status);
  changed(status);
}

/** Server `id`'s sign-in as last known (undefined: not read yet, or it does not sign in with OAuth). */
export function authStatus(id: string): McpAuthStatus | undefined {
  return statuses.get(id);
}

/** Whether `entry` signs in with OAuth in the app. */
export function isOAuth(entry: McpEntry): boolean {
  return entry.auth?.kind === "oauth";
}

function proxyProblem(st: McpAuthStatus | undefined): boolean {
  return proxyDown || (st?.state === "error" && (st.error ?? "").includes("isn't running"));
}

/** Whether `entry` signs in with OAuth and the app's sign-in proxy isn't running (Connect can't work). */
export function proxyIsDown(entry: McpEntry): boolean {
  return isOAuth(entry) && proxyProblem(statuses.get(entry.id));
}

/** Read every server's sign-in again; a failure means the proxy can't be reached. */
export async function loadMcpAuth(): Promise<void> {
  try {
    const list = await mcpAuthStatus();
    statuses.clear();
    // The core's sign-ins under way are the truth: a "Connecting" it no longer has goes.
    for (const st of list) statuses.set(st.id, st);
    for (const id of [...origins.keys()]) if (statuses.get(id)?.state !== "signing_in") origins.delete(id);
    proxyDown = false;
  } catch (err) {
    proxyDown = true;
    console.info(`nanosb: MCP sign-in status not read: ${String((err as { message?: string })?.message ?? err)}`);
  }
  changed(null);
}

const onStoreChanged = (e: Event): void => {
  if ((e as CustomEvent<McpChangedDetail>).detail.sandbox === null) void loadMcpAuth();
};

/**
 * Follow `app://mcp-auth` (once per page; later calls only wait for the
 * first read) and the store's changes, then read every status.
 */
export function followMcpAuth(): Promise<void> {
  following ??= (async () => {
    window.addEventListener(MCP_CHANGED_EVENT, onStoreChanged);
    try {
      unlisten = await onMcpAuth(put);
    } catch (err) {
      console.warn(`nanosb: MCP sign-in changes will show after a reload: ${String(err)}`);
    }
    await loadMcpAuth();
  })();
  return following;
}

/** Read every sign-in now: the first call also starts following (see {@link followMcpAuth}). */
export async function refreshMcpAuth(): Promise<void> {
  if (following === null) return followMcpAuth();
  await following;
  await loadMcpAuth();
}

/** Call `cb` on every sign-in change; returns the unsubscribe. */
export function onAuthChanged(cb: () => void): () => void {
  window.addEventListener(MCP_AUTH_CHANGED, cb);
  return () => window.removeEventListener(MCP_AUTH_CHANGED, cb);
}

/** The view that started the sign-in of `id` under way (undefined: none, or one this page didn't start). */
export function signInOrigin(id: string): string | undefined {
  return origins.get(id);
}

/**
 * Connect: sign in to server `id` (`name` for the notification) in the
 * system browser. `origin` names the view that asked (a sandbox panel row,
 * "page"), see {@link signInOrigin}.
 */
export async function signIn(id: string, name: string = id, origin = ""): Promise<void> {
  const was = statuses.get(id);
  put({ id, state: "signing_in", expires_ms: null, error: null });
  if (origin) origins.set(id, origin);
  try {
    const st = await mcpSignIn(id);
    put(st);
    if (st.state === "signed_in") notify({ tone: "success", title: `Connected to ${name}`, source: MCP_SOURCE });
  } catch (err) {
    // The core sends the state it ended in; without one, back to what it was.
    if (statuses.get(id)?.state === "signing_in") {
      if (was) put(was);
      else {
        statuses.delete(id);
        changed(null);
      }
    }
    notifyError(`Could not connect to ${name}`, err, { source: MCP_SOURCE });
  }
}

/** Cancel connecting: stop the sign-in of `id` under way; every view gets its real state. */
export async function cancelSignIn(id: string, name: string = id): Promise<void> {
  try {
    put(await mcpSignInCancel(id));
  } catch (err) {
    notifyError(`Could not cancel connecting to ${name}`, err, { source: MCP_SOURCE });
  }
}

/** Try again after "Couldn't refresh": the core refreshes the kept sign-in now; every view gets the state it ends in. */
export async function retryAuth(id: string, name: string = id): Promise<void> {
  try {
    const st = await mcpAuthRetry(id);
    put(st);
    if (st.state === "refresh_failed") notify({ tone: "warning", title: `Could not refresh the sign-in to ${name}`, detail: st.error ?? undefined, source: MCP_SOURCE });
  } catch (err) {
    notifyError(`Could not refresh the sign-in to ${name}`, err, { source: MCP_SOURCE });
  }
}

/** Disconnect: sign out of server `id`; its stored sign-in is deleted. */
export async function signOut(id: string, name: string = id): Promise<void> {
  try {
    put(await mcpSignOut(id));
    notify({ tone: "success", title: `Disconnected from ${name}`, source: MCP_SOURCE });
  } catch (err) {
    notifyError(`Could not disconnect from ${name}`, err, { source: MCP_SOURCE });
  }
}

/** The notifications for the proxy's start notes (none for an unchanged start). */
export function brokerNotices(notes: BrokerNotes): NotifyOptions[] {
  const out: NotifyOptions[] = [];
  if (notes.moved?.kind === "moved") {
    out.push({ tone: "warning", title: `MCP sign-in moved to port ${notes.moved.to}: restart sandboxes that use signed-in servers`, source: MCP_SOURCE });
  }
  if (notes.routes_set_aside !== null) {
    out.push({
      tone: "warning",
      title: "MCP sign-in routes could not be read: MCP servers were applied again, restart sandboxes that use signed-in servers",
      detail: `The old file was moved to ${notes.routes_set_aside}.`,
      source: MCP_SOURCE
    });
  }
  if (notes.routes_error !== null) {
    out.push({ tone: "error", title: "MCP sign-in routes can't be read: new sandboxes can't use signed-in servers until the file is fixed", detail: notes.routes_error, source: MCP_SOURCE });
  }
  return out;
}

function tell(notes: BrokerNotes): void {
  for (const n of brokerNotices(notes)) {
    const key = `${n.title}\n${n.detail ?? ""}`;
    if (told.has(key)) continue;
    told.add(key);
    notify(n);
  }
}

/** The proxy's start ended (`app://mcp-broker`, notes or none): tell its notes and read every sign-in again (views showed "starting"). */
function started(notes: BrokerNotes): void {
  tell(notes);
  if (following !== null) void loadMcpAuth();
}

/** Follow `app://mcp-broker`, then pull the notes once (the event usually went out before the page listened). */
export async function followBrokerNotes(): Promise<void> {
  if (brokerFollowed) return;
  brokerFollowed = true;
  try {
    unlistenBroker = await onMcpBroker(started);
    // Also reads the sign-ins again: a start that ended before the listener was there sent its event to no one.
    started(await mcpBrokerNotes());
  } catch (err) {
    console.warn(`nanosb: MCP sign-in start notes not read: ${String((err as { message?: string })?.message ?? err)}`);
  }
}

/** For tests: forget every status, note and listener. */
export function resetMcpAuthForTests(): void {
  for (const un of [unlisten, unlistenBroker]) {
    try {
      un?.();
    } catch {
      // The mocked bridge is gone already: nothing listens any more.
    }
  }
  unlisten = null;
  unlistenBroker = null;
  following = null;
  brokerFollowed = false;
  proxyDown = false;
  statuses.clear();
  origins.clear();
  told.clear();
  window.removeEventListener(MCP_CHANGED_EVENT, onStoreChanged);
}
