// Connect rows (docs/superpowers/plans/2026-12-16-mcp-connect-rows.md): the
// row action table (mcp-check.ts), checks started when a remote server is
// ticked, Connect / Add token / Ignore in the picker and the one notice
// after Apply, on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import { emit } from "@tauri-apps/api/event";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import type { McpAuth } from "../src/ipc/bindings/McpAuth";
import type { McpAuthStatus } from "../src/ipc/bindings/McpAuthStatus";
import type { McpCheck } from "../src/ipc/bindings/McpCheck";
import type { EntryPicks } from "../src/ipc/bindings/EntryPicks";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
import type { SandboxMcpView } from "../src/ipc/bindings/SandboxMcpView";
import { clearIpc, stubIpc } from "./support/ipc";
import missingSecret from "./mcp-missing-secret.json";

const { noticeStore } = await import("../src/notices");
const { resetMcpAuthForTests } = await import("../src/mcp-auth");
const { CHECK_FRESH_MS, connectNotice, ensureChecked, missingSecretKey, needsAction, resetMcpCheckForTests, rowAction } = await import("../src/mcp-check");
const mod = await import("../src/components/nsb-sandbox-mcp");
await import("../src/components/nsb-mcp-picker");
type El = InstanceType<typeof mod.NsbSandboxMcp>;

const OAUTH: McpAuth = { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] };
const check = (result: McpCheck["result"], detail: string | null = null, at = Date.now()): McpCheck => ({ result, checked_ms: at, detail });

function server(id: string, name: string, kind: "stdio" | "http" | "sse" = "http", p: Partial<McpEntry> = {}): McpEntry {
  return {
    id,
    name,
    description: `${name} server`,
    source: { kind: "custom", from: null },
    transport: kind === "stdio" ? { kind, command: "npx", args: ["-y", name], env: [] } : { kind, url: `https://${name}.example/mcp`, headers: [] },
    default: false,
    changed_ms: 0,
    ...p
  };
}

const status = (id: string, state: McpAuthStatus["state"], error: string | null = null): McpAuthStatus => ({ id, state, expires_ms: null, error });

function view(p: Partial<SandboxMcpView> = {}): SandboxMcpView {
  return {
    sandbox: "claude-a3f9c1",
    managed: true,
    supported: true,
    agent: "claude",
    effective: [],
    picks: { picked: [], excluded: [] },
    pending_changes: 0,
    pending_ids: [],
    restart_pending: false,
    yml: [],
    skipped_ids: [],
    conflict_ids: [],
    can_recreate: true,
    ...p
  };
}

type Calls = [string, Record<string, unknown>][];

interface State {
  view: SandboxMcpView;
  servers: McpEntry[];
  auth?: McpAuthStatus[];
  /** `mcp_check`'s answer (default: a promise that never settles). */
  check?: (id: string) => unknown;
  signIn?: (id: string) => unknown;
}

function stub(state: State): Calls {
  const calls: Calls = [];
  const handlers: Record<string, (a: Record<string, unknown>) => unknown> = {
    sandbox_mcp_get: () => state.view,
    mcp_list: () => state.servers,
    mcp_auth_status: () => state.auth ?? [],
    mcp_check: (a) => (state.check ? state.check(String(a.id)) : new Promise(() => undefined)),
    mcp_ignore: (a) => {
      state.servers = state.servers.map((s) => (s.id === a.id ? { ...s, sign_in_ignored: a.ignored === true } : s));
      return state.servers.find((s) => s.id === a.id);
    },
    mcp_sign_in: (a) => (state.signIn ? state.signIn(String(a.id)) : status(String(a.id), "signed_in")),
    mcp_catalog: () => ({ items: [], fetched_ms: 0, offline: false, errors: [] }),
    mcp_catalogs: () => [],
    mcp_import_locations: () => [],
    sandbox_mcp_apply: (a) => {
      state.view = { ...state.view, picks: a.picks as EntryPicks };
      return { servers: 1, skipped: [], running: false };
    }
  };
  stubIpc(
    Object.fromEntries(
      Object.entries(handlers).map(([cmd, h]) => [
        cmd,
        (a: Record<string, unknown>) => {
          calls.push([cmd, a]);
          return h(a);
        }
      ])
    ),
    { events: true }
  );
  return calls;
}

async function settle(el: HTMLElement & { updateComplete: Promise<unknown> }): Promise<void> {
  for (let i = 0; i < 8; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
    const p = el.shadowRoot?.querySelector<HTMLElement & { updateComplete: Promise<unknown> }>("nsb-mcp-picker");
    await p?.updateComplete;
  }
}

async function mount(variant: "panel" | "drawer"): Promise<El> {
  const el = document.createElement("nsb-sandbox-mcp") as El;
  el.sandbox = "claude-a3f9c1";
  el.variant = variant;
  document.body.append(el);
  await settle(el);
  return el;
}

const q = <T extends Element>(el: Element, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
const picker = (el: El) => q<HTMLElement & { updateComplete: Promise<unknown> }>(el, "nsb-mcp-picker")!;
const row = (el: El, id: string) => q(picker(el), `.it[data-id="${id}"]`)!;
const end = (el: El, id: string) => (row(el, id).querySelector(".act")?.textContent ?? "").replace(/\s+/g, " ").trim();
const button = (el: El, name: string) => [...(picker(el).shadowRoot?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => b.getAttribute("label") === name) ?? null;

afterEach(() => {
  (document.activeElement as HTMLElement | null)?.blur?.();
  document.body.innerHTML = "";
  noticeStore.reset();
  resetMcpAuthForTests();
  resetMcpCheckForTests();
  clearIpc();
});

describe("row action", () => {
  it("row_action_table", () => {
    const remote = server("r", "linear");
    const oauth = server("o", "sentry", "http", { auth: OAUTH, check: check("oauth") });
    const panel = { place: "panel" } as const;
    const page = { place: "page" } as const;
    // Checking (mcp_check in flight).
    expect(rowAction(remote, undefined, { ...panel, checking: true })).toEqual({ kind: "checking" });
    expect(rowAction(remote, undefined, { ...page, checking: true })).toEqual({ kind: "checking" });
    // OAuth, not signed in: Connect (also after a sign-in that ended in an error).
    expect(rowAction(oauth, status("o", "signed_out"), panel)).toEqual({ kind: "connect", disabled: false, reason: "" });
    expect(rowAction(oauth, status("o", "error", "denied"), page)).toEqual({ kind: "connect", disabled: false, reason: "" });
    // Signing in.
    expect(rowAction(oauth, status("o", "signing_in"), panel)).toEqual({ kind: "connecting" });
    // Signed in: nothing in a sandbox's list; Connected + Disconnect on the page.
    expect(rowAction(oauth, status("o", "signed_in"), panel)).toEqual({ kind: "none" });
    expect(rowAction(oauth, status("o", "signed_in"), page)).toEqual({ kind: "connected" });
    // Sign-in expired.
    expect(rowAction(oauth, status("o", "expired"), panel)).toEqual({ kind: "reconnect", disabled: false, reason: "" });
    // A kept sign-in whose refresh failed (e.g. the network was down): Couldn't refresh + Try again, not Connect.
    expect(rowAction(oauth, status("o", "refresh_failed", "offline"), panel)).toEqual({ kind: "retry", detail: "offline" });
    expect(rowAction(oauth, status("o", "refresh_failed", "offline"), page)).toEqual({ kind: "retry", detail: "offline" });
    expect(needsAction(oauth, status("o", "refresh_failed", "offline"))).toBeNull();
    // The proxy still starting (launch): nothing yet, read again once it has started.
    expect(rowAction(oauth, status("o", "starting"), panel)).toEqual({ kind: "none" });
    expect(rowAction(oauth, status("o", "starting"), page)).toEqual({ kind: "none" });
    // key: Add token (and oauth kept because its secret headers were refused).
    expect(rowAction({ ...remote, check: check("key") }, undefined, panel)).toEqual({ kind: "add-token", key: null, reason: "" });
    expect(rowAction({ ...remote, check: check("oauth") }, undefined, page)).toEqual({ kind: "add-token", key: null, reason: "" });
    // unknown: nothing in a sandbox's list; Couldn't check + Check again on the page.
    expect(rowAction({ ...remote, check: check("unknown", "No answer in 8 s") }, undefined, panel)).toEqual({ kind: "none" });
    expect(rowAction({ ...remote, check: check("unknown", "No answer in 8 s") }, undefined, page)).toEqual({ kind: "unknown", detail: "No answer in 8 s" });
    // A check the core refused this session is shown like unknown.
    expect(rowAction(remote, undefined, { ...page, failure: "Authorization has no value in the secret store" })).toEqual({ kind: "unknown", detail: "Authorization has no value in the secret store" });
    expect(rowAction(remote, undefined, { ...panel, failure: "x" })).toEqual({ kind: "none" });
    // A secret header's value missing from the secret store: Add token in both, on that header, saying why.
    const missing = missingSecret.message;
    const addMissing = { kind: "add-token", key: "Authorization", reason: "The value of Authorization is missing" };
    expect(rowAction(remote, undefined, { ...panel, failure: missing })).toEqual(addMissing);
    expect(rowAction(remote, undefined, { ...page, failure: missing })).toEqual(addMissing);
    // Sign-in proxy not running: Connect off, the proxy text as its tooltip.
    expect(rowAction(oauth, undefined, { ...panel, proxyDown: true })).toEqual({ kind: "connect", disabled: true, reason: "The app's MCP sign-in proxy isn't running." });
    // sign_in_ignored: nothing in a sandbox's list; the page keeps the action.
    const ignored = { ...oauth, sign_in_ignored: true };
    expect(rowAction(ignored, status("o", "signed_out"), panel)).toEqual({ kind: "none" });
    expect(rowAction(ignored, status("o", "signed_out"), page)).toEqual({ kind: "connect", disabled: false, reason: "" });
    // none, never checked, a local server, an OAuth sign-in not read yet: nothing.
    expect(rowAction({ ...remote, check: check("none") }, undefined, page)).toEqual({ kind: "none" });
    expect(rowAction(remote, undefined, page)).toEqual({ kind: "none" });
    expect(rowAction(server("l", "fs", "stdio", { check: check("key") }), undefined, page)).toEqual({ kind: "none" });
    expect(rowAction(oauth, undefined, page)).toEqual({ kind: "none" });
  });

  it("reads_the_missing_secret_header_from_the_cores_shared_wording", () => {
    // tests/mcp-missing-secret.json is also what mcp_store.rs's resolve test asserts.
    expect(missingSecretKey(missingSecret.message)).toBe(missingSecret.key);
    expect(missingSecretKey(`Error: ${missingSecret.message}`)).toBe(missingSecret.key);
    expect(missingSecretKey("MCP server context7: the secret store can't be read (locked)")).toBeNull();
  });

  it("checks_only_remote_servers_once_and_again_after_a_day", async () => {
    const calls = stub({ view: view(), servers: [], check: (id) => ({ ...server(id, id), check: check("none") }) });
    const stale = server("s", "stale", "http", { check: check("none", null, Date.now() - CHECK_FRESH_MS - 1) });
    const fresh = server("f", "fresh", "http", { check: check("none") });
    ensureChecked([server("n", "never"), stale, fresh, server("l", "local", "stdio")]);
    // One in flight per server: a second call while it runs starts nothing.
    ensureChecked([server("n", "never")]);
    await new Promise((r) => setTimeout(r, 0));
    expect(calls.filter(([c]) => c === "mcp_check").map(([, a]) => a.id)).toEqual(["n", "s"]);
  });
});

describe("connect rows in the picker", () => {
  it("ticking_a_remote_server_starts_its_check_without_blocking_apply", async () => {
    // linear's check never answers: Apply still runs at once.
    const calls = stub({ view: view(), servers: [server("a", "github", "stdio", { default: true }), server("b", "linear")] });
    const el = await mount("drawer");
    expect(calls.filter(([c]) => c === "mcp_check")).toEqual([]);
    const box = q<NsbCheckbox>(picker(el), '.it[data-id="b"] nsb-checkbox')!;
    box.checked = true;
    box.dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_check").map(([, a]) => a)).toEqual([{ id: "b" }]);
    expect(end(el, "b")).toBe("Checking");
    expect(row(el, "b").querySelector(".act [role=status], .act[role=status]")).not.toBeNull();
    const apply = [...(el.shadowRoot?.querySelectorAll<HTMLElement>(".bar.unapplied nsb-button") ?? [])].find((b) => b.textContent?.trim() === "Apply")!;
    apply.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "sandbox_mcp_apply").map(([, a]) => a)).toEqual([{ sandbox: "claude-a3f9c1", picks: { picked: ["b"], excluded: [] } }]);
  });

  it("connect_calls_sign_in_and_row_updates_on_event", async () => {
    let finish: (s: McpAuthStatus) => void = () => undefined;
    const calls = stub({
      view: view({ picks: { picked: ["e"], excluded: [] } }),
      servers: [server("e", "notion", "http", { auth: OAUTH, check: check("oauth") })],
      auth: [status("e", "signed_out")],
      signIn: () => new Promise<McpAuthStatus>((r) => (finish = r))
    });
    const el = await mount("panel");
    const connect = button(el, "Connect notion")!;
    expect(connect.textContent?.trim()).toBe("Connect");
    expect(connect.getAttribute("variant")).toBe("text");
    connect.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_sign_in").map(([, a]) => a)).toEqual([{ id: "e" }]);
    // Connecting, with Cancel beside it.
    expect(end(el, "e")).toBe("ConnectingCancel");
    // The browser came back: the core's event moves the row.
    await emit("app://mcp-auth", status("e", "signed_in"));
    finish(status("e", "signed_in"));
    await settle(el);
    expect(button(el, "Connect notion")).toBeNull();
    expect(end(el, "e")).toBe("");
    expect(noticeStore.items.map((n) => n.title)).toEqual(["Connected to notion"]);
    // Expired: Reconnect.
    await emit("app://mcp-auth", status("e", "expired"));
    await settle(el);
    expect(button(el, "Reconnect notion")?.textContent?.trim()).toBe("Reconnect");
  });

  it("add_token_opens_edit_dialog_on_headers", async () => {
    stub({ view: view({ picks: { picked: ["k"], excluded: [] } }), servers: [server("k", "context7", "http", { check: check("key") })] });
    const el = await mount("panel");
    const add = button(el, "Add token for context7")!;
    expect(add.textContent?.trim()).toBe("Add token");
    add.click();
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean; updateComplete: Promise<unknown> }>(picker(el), "nsb-mcp-dialog")!;
    await dialog.updateComplete;
    await new Promise((r) => setTimeout(r, 20));
    expect(dialog.open).toBe(true);
    const kit = q<HTMLElement & { heading: string }>(dialog, "nsb-dialog")!;
    expect(kit.heading).toBe("Edit context7");
    // No header yet: one Authorization row, a secret, its value focused.
    const header = q(dialog, ".headers .kv")!;
    expect(header.getAttribute("data-key")).toBe("Authorization");
    expect(dialog.shadowRoot!.activeElement).toBe(header.querySelector("nsb-text-field.value"));
  });

  it("ignore_hides_the_panel_action_but_not_the_page_action", async () => {
    const calls = stub({ view: view({ picks: { picked: ["e"], excluded: [] } }), servers: [server("e", "notion", "http", { auth: OAUTH, check: check("oauth") })], auth: [status("e", "signed_out")] });
    const el = await mount("panel");
    const menu = q<HTMLElement & { items: { value: string; label: string }[] }>(row(el, "e"), "nsb-menu") ?? row(el, "e").querySelector<HTMLElement & { items: { value: string; label: string }[] }>("nsb-menu")!;
    expect(menu.items.map((i) => i.label)).toEqual(["Ignore"]);
    menu.dispatchEvent(new CustomEvent("select", { detail: { value: "ignore" } }));
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_ignore").map(([, a]) => a)).toEqual([{ id: "e", ignored: true }]);
    // The store answer came back through the store's change: no action, no menu.
    expect(button(el, "Connect notion")).toBeNull();
    expect(row(el, "e").querySelector("nsb-menu")).toBeNull();
    // The page keeps it.
    const ignored = { ...server("e", "notion", "http", { auth: OAUTH }), sign_in_ignored: true };
    expect(rowAction(ignored, status("e", "signed_out"), { place: "page" }).kind).toBe("connect");
  });

  it("apply_with_unconnected_servers_sends_one_notice", async () => {
    stub({
      view: view(),
      servers: [server("e", "notion", "http", { auth: OAUTH, check: check("oauth") }), server("k", "context7", "http", { check: check("key") }), server("i", "linear", "http", { auth: OAUTH, sign_in_ignored: true })],
      auth: [status("e", "signed_out"), status("i", "signed_out")],
      check: (id) => server(id, id)
    });
    const el = await mount("drawer");
    for (const id of ["e", "k", "i"]) {
      const box = q<NsbCheckbox>(picker(el), `.it[data-id="${id}"] nsb-checkbox`)!;
      box.checked = true;
      box.dispatchEvent(new CustomEvent("change", { detail: { checked: true }, bubbles: true, composed: true }));
      await settle(el);
    }
    await el.apply();
    await settle(el);
    const asks = noticeStore.items.filter((n) => n.title.includes("need"));
    expect(asks.map((n) => [n.title, n.detail])).toEqual([["notion needs you to connect, and context7 needs you to add a token", "claude-a3f9c1 can't use them until then: Connect or Add token on their rows."]]);
    expect(connectNotice("x", [server("n", "plain", "http", { check: check("none") })])).toBeNull();
  });

  it("no_warning_icon_for_needs_sign_in_only_for_real_problems", async () => {
    stub({
      view: view({ agent: "codex", picks: { picked: ["e", "c"], excluded: [] }, skipped_ids: ["c"] }),
      servers: [server("e", "notion", "http", { auth: OAUTH, check: check("oauth") }), server("c", "docs", "sse", { check: check("none") })],
      auth: [status("e", "signed_out")]
    });
    const el = await mount("panel");
    expect(row(el, "e").querySelector("nsb-tooltip.row-warn")).toBeNull();
    expect(button(el, "Connect notion")).not.toBeNull();
    expect(row(el, "c").querySelector("nsb-tooltip.row-warn")!.getAttribute("text")).toBe("Codex can't use SSE servers: left out of its config.");
  });
});

describe("new sandbox sheet", () => {
  it("new_sandbox_checks_preticked_defaults", async () => {
    const calls = stub({ view: view(), servers: [], check: (id) => server(id, id) });
    const el = document.createElement("nsb-mcp-picker") as HTMLElement & { servers: McpEntry[]; picks: EntryPicks; updateComplete: Promise<unknown> };
    // A remote default (ticked as the sheet opens), a remote one not ticked, a local default.
    el.servers = [server("d", "linear", "http", { default: true }), server("n", "notion"), server("l", "fs", "stdio", { default: true })];
    el.picks = { picked: [], excluded: [] };
    document.body.append(el);
    await el.updateComplete;
    await new Promise((r) => setTimeout(r, 0));
    expect(calls.filter(([c]) => c === "mcp_check").map(([, a]) => a)).toEqual([{ id: "d" }]);
    // Shown again with the same servers: no second check.
    el.servers = [...el.servers];
    await el.updateComplete;
    await new Promise((r) => setTimeout(r, 0));
    expect(calls.filter(([c]) => c === "mcp_check")).toHaveLength(1);
  });

  it("a_missing_secret_value_is_add_token_in_a_sandbox_list", async () => {
    const calls = stub({
      view: view({ picks: { picked: ["k"], excluded: [] } }),
      servers: [server("k", "context7", "http", { transport: { kind: "http", url: "https://c7.example/mcp", headers: [{ key: "Authorization", value: null, secret_id: "5ec1" }] } })],
      check: () => Promise.reject({ code: "Conflict", message: "MCP server context7: the value of Authorization is not in the secret store. Edit the server and type it again." })
    });
    const el = await mount("panel");
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_check")).toHaveLength(1);
    const add = button(el, "Add token for context7: The value of Authorization is missing")!;
    expect(add.getAttribute("title")).toBe("The value of Authorization is missing");
  });
});
