// The MCP servers page (nsb-mcp), its Add MCP servers sheet
// (nsb-mcp-add-sheet) and its editor (nsb-mcp-dialog), on the Vitest IPC stub.
import { afterEach, describe, expect, it } from "vitest";
import type { CatalogMcp } from "../src/ipc/bindings/CatalogMcp";
import type { CatalogOption } from "../src/ipc/bindings/CatalogOption";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
import type { McpInput } from "../src/ipc/bindings/McpInput";
import { clearIpc, stubIpc } from "./support/ipc";

const { noticeStore } = await import("../src/notices");
const { resetMcpAuthForTests } = await import("../src/mcp-auth");
const { resetMcpCheckForTests } = await import("../src/mcp-check");
const { OAUTH_TEST_TEXT, addLabel, addNotice, fieldError, kvItems, rowHint, rowPlaceholder, testLine } = await import("../src/mcp-page");
type KvRow = import("../src/mcp-page").KvRow;
await import("../src/components/nsb-mcp");
await import("../src/components/nsb-mcp-add-sheet");
await import("../src/components/nsb-mcp-dialog");

const SERVERS: McpEntry[] = [
  {
    id: "d1",
    name: "github",
    description: "Repos",
    source: { kind: "custom", from: null },
    transport: { kind: "stdio", command: "npx", args: ["-y", "@mcp/github"], env: [{ key: "GITHUB_TOKEN", value: null, secret_id: "5ec1" }] },
    default: true,
    changed_ms: 0
  },
  {
    id: "d2",
    name: "sentry",
    description: "Errors",
    source: { kind: "catalog", catalog: "official", server: "io.sentry/sentry", version: "1.0.0" },
    transport: { kind: "http", url: "https://mcp.sentry.dev/mcp", headers: [{ key: "Authorization", value: null, secret_id: "5ec2" }] },
    default: false,
    changed_ms: 0
  }
];

const input = (name: string, transport: McpInput["transport"]): McpInput => ({ id: null, name, description: "", transport, default: false });
const opt = (label: string, i: McpInput, needs = false): CatalogOption => ({ label, input: i, needs_input: needs, notes: needs ? { API_KEY: "From acme.dev" } : {} });
function item(server: string, title: string, options: CatalogOption[], installed: string | null = null): CatalogMcp {
  return { source_id: "official", source_name: "Official MCP registry", server, title, description: `${title} server`, version: "1.0.0", website_url: null, options, installed_id: installed };
}
const ITEMS: CatalogMcp[] = [
  item("com.linear/linear", "Linear", [opt("Remote", input("linear", { kind: "http", url: "https://mcp.linear.app/mcp", headers: [] }))]),
  item("io.acme/weather", "Weather", [opt("npm", input("weather", { kind: "stdio", command: "npx", args: ["weather"], env: [{ key: "API_KEY", value: null, secret: true }] }), true)]),
  item("io.acme/files", "Files", [opt("npm", input("files", { kind: "stdio", command: "npx", args: ["files"], env: [] })), opt("Docker", input("files", { kind: "stdio", command: "docker", args: ["run", "files"], env: [] }))]),
  item("io.sentry/sentry", "Sentry", [opt("Remote", input("sentry", { kind: "http", url: "https://mcp.sentry.dev/mcp", headers: [] }))], "d2")
];

function stub(extra: Record<string, (args: Record<string, unknown>) => unknown> = {}) {
  const calls: [string, Record<string, unknown>][] = [];
  const handlers: Record<string, (args: Record<string, unknown>) => unknown> = {
    mcp_list: () => SERVERS,
    mcp_catalogs: () => [{ id: "official", name: "Official MCP registry", url: "https://registry.modelcontextprotocol.io", enabled: true, builtin: true, count: 4, last_error: null, fetched_ms: 1 }],
    mcp_catalog: () => ({ items: ITEMS, fetched_ms: 1, offline: false, errors: [] }),
    mcp_import_locations: () => [{ label: "Cursor", path: "/u/.cursor/mcp.json" }],
    mcp_import_scan: (a) => [
      { from: a.path, input: input("notion", { kind: "http", url: "https://mcp.notion.com/mcp", headers: [] }), error: null },
      { from: a.path, input: input("postgres", { kind: "stdio", command: "uvx", args: [], env: [] }), error: "Already installed: postgres" }
    ],
    mcp_set_default: (a) => ({ ...SERVERS.find((s) => s.id === a.id)!, default: a.on as boolean }),
    mcp_test: () => ({ ok: true, server_name: "sentry-mcp", server_version: "1.2.0", tools: 14, error: null }),
    mcp_save: (a) => ({ ...SERVERS[0], ...(a.input as McpInput), id: (a.input as McpInput).id ?? "new" }),
    ...extra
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
    )
  );
  return calls;
}

async function settle(el: HTMLElement & { updateComplete: Promise<unknown> }): Promise<void> {
  for (let i = 0; i < 6; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

const q = <T extends Element>(el: Element, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
const text = (el: Element | null | undefined) => (el?.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();
const fire = (el: Element | null, type: string, detail: unknown) => el!.dispatchEvent(new CustomEvent(type, { detail, bubbles: true, composed: true }));

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  resetMcpAuthForTests();
  resetMcpCheckForTests();
  clearIpc();
});

describe("mcp-page rules", () => {
  it("labels_the_add_button_and_splits_field_errors", () => {
    expect(addLabel(0)).toBe("Add servers");
    expect(addLabel(1)).toBe("Add server");
    expect(addLabel(3)).toBe("Add 3 servers");
    expect(fieldError("Name: github exists")).toEqual({ field: "name", message: "github exists" });
    expect(fieldError("URL: bad")).toEqual({ field: "url", message: "bad" });
    expect(fieldError("Type a value for KEY")).toEqual({ field: null, message: "Type a value for KEY" });
  });

  it("sends_an_empty_secret_as_null_and_words_the_test_line", () => {
    expect(
      kvItems([
        { key: "A", value: "", secret: true, required: false, format: null, stored: true },
        { key: "B", value: "x", secret: false, required: false, format: null, stored: false }
      ])
    ).toEqual([
      { key: "A", value: null, secret: true },
      { key: "B", value: "x", secret: false }
    ]);
    expect(testLine({ ok: true, server_name: "s", server_version: "1.0", tools: 14, error: null, oauth: false, needs_key: false }).text).toBe("Connected: s 1.0 · 14 tools");
    expect(testLine({ ok: false, server_name: null, server_version: null, tools: null, error: "HTTP 401", oauth: false, needs_key: false })).toEqual({ ok: false, text: "HTTP 401" });
    expect(testLine({ ok: true, server_name: null, server_version: null, tools: null, error: null, oauth: true, needs_key: false })).toEqual({ ok: true, text: OAUTH_TEST_TEXT });
  });

  it("marks_required_optional_and_formatted_rows", () => {
    const row = (p: Partial<KvRow>): KvRow => ({ key: "Authorization", value: "", secret: true, required: false, format: null, stored: false, ...p });
    expect(rowPlaceholder(row({}))).toBe("Secret value (optional — empty: not sent)");
    expect(rowPlaceholder(row({ required: true }))).toBe("Secret value (required)");
    expect(rowPlaceholder(row({ stored: true }))).toBe("Stored — leave empty to keep");
    expect(rowHint(row({ format: "Bearer {}" }), "Your Smithery key")).toBe("Sent as Bearer <value>. Your Smithery key");
    expect(kvItems([row({ value: "k", required: true, format: "Bearer {}" })])).toEqual([{ key: "Authorization", value: "k", secret: true, required: true, format: "Bearer {}" }]);
  });

  it("names_each_failure_once_in_the_add_notice", () => {
    const n = addNotice(1, [{ name: "weather", error: "weather: could not be added" }]);
    expect(n.tone).toBe("warning");
    expect(n.title).toBe("Added 1 MCP server, could not add weather");
    expect(n.detail).toBe("weather: could not be added");
  });
});

describe("nsb-mcp-add-sheet", () => {
  async function openSheet(mode: "store" | "sandbox" = "store") {
    const el = document.createElement("nsb-mcp-add-sheet");
    el.mode = mode;
    document.body.append(el);
    await el.show();
    await settle(el);
    return el;
  }
  async function tab(el: HTMLElement & { updateComplete: Promise<unknown> }, value: string) {
    q(el, "nsb-tabs")!.dispatchEvent(new CustomEvent("change", { detail: { value } }));
    await settle(el);
  }
  async function tick(el: HTMLElement & { updateComplete: Promise<unknown> }, key: string) {
    const box = q(el, `.item[data-key="${key}"] nsb-checkbox`);
    if (!box) throw new Error(`no row ${key}`);
    fire(box, "change", { checked: true });
    await settle(el);
  }
  const addButton = (el: Element) => q<HTMLElement>(el, "nsb-button.add")!;

  it("keeps_ticks_across_tabs_and_labels_the_button_add_3_servers", async () => {
    stub();
    const el = await openSheet();
    expect(addButton(el).hasAttribute("disabled")).toBe(true);
    await tick(el, "catalog:official/com.linear/linear");
    await tick(el, "catalog:official/io.acme/files");
    expect(addButton(el).textContent?.trim()).toBe("Add 2 servers");
    await tab(el, "import");
    q<HTMLElement>(el, "nsb-button.location")!.click();
    await settle(el);
    expect(q(el, '.item[data-key="import:/u/.cursor/mcp.json#postgres"] nsb-checkbox')!.hasAttribute("disabled")).toBe(true);
    expect(q(el, '.item[data-key="import:/u/.cursor/mcp.json#postgres"]')!.textContent).toContain("Already installed");
    await tick(el, "import:/u/.cursor/mcp.json#notion");
    await tab(el, "catalog");
    expect(q<HTMLElement & { checked: boolean }>(el, '.item[data-key="catalog:official/io.acme/files"] nsb-checkbox')!.checked).toBe(true);
    expect(addButton(el).textContent?.trim()).toBe("Add 3 servers");
    // Installed in the store: no tick; a catalog row with several ways to run it has a select.
    expect(q(el, '.item[data-key="catalog:official/io.sentry/sentry"] nsb-checkbox')!.hasAttribute("disabled")).toBe(true);
    expect(q(el, '.item[data-key="catalog:official/io.acme/files"] nsb-select')).not.toBeNull();
  });

  it("adds_in_one_call_with_catalog_and_imported_sources", async () => {
    const calls = stub({
      mcp_add: (a) => (a.items as { input: McpInput }[]).map((i) => ({ key: i.input.name, ok: { ...SERVERS[0], id: `n-${i.input.name}`, name: i.input.name }, error: null }))
    });
    const el = await openSheet();
    const added: McpEntry[][] = [];
    el.addEventListener("nsb-mcp-added", (e) => added.push((e as CustomEvent<{ entries: McpEntry[] }>).detail.entries));
    await tick(el, "catalog:official/io.acme/files");
    // Pick the second way to run it (Docker).
    fire(q(el, '.item[data-key="catalog:official/io.acme/files"] nsb-select'), "change", { value: "1" });
    await settle(el);
    await tab(el, "import");
    q<HTMLElement>(el, "nsb-button.location")!.click();
    await settle(el);
    await tick(el, "import:/u/.cursor/mcp.json#notion");
    addButton(el).click();
    await settle(el);
    const adds = calls.filter(([c]) => c === "mcp_add");
    expect(adds).toHaveLength(1);
    const items = adds[0][1].items as { input: McpInput; source: unknown }[];
    expect(items.map((i) => i.source)).toEqual([
      { kind: "catalog", catalog: "official", server: "io.acme/files", version: "1.0.0" },
      { kind: "imported", from: "/u/.cursor/mcp.json" }
    ]);
    expect(items[0].input.transport).toMatchObject({ command: "docker" });
    expect(noticeStore.items).toHaveLength(1);
    expect(noticeStore.items[0].title).toBe("Added 2 MCP servers");
    expect(added[0].map((e) => e.name)).toEqual(["files", "notion"]);
    expect(el.open).toBe(false);
  });

  it("a_server_that_needs_input_opens_the_dialog_instead_of_a_tick", async () => {
    stub();
    const el = await openSheet();
    await tick(el, "catalog:official/io.acme/weather");
    expect(el.checkedKeys()).toEqual([]);
    const dialog = q<HTMLElement & { open: boolean; updateComplete: Promise<unknown> }>(el, "nsb-mcp-dialog")!;
    await settle(dialog);
    expect(dialog.open).toBe(true);
    expect((q<HTMLElement & { value: string }>(dialog, "nsb-text-field.name")!).value).toBe("weather");
    expect(text(dialog)).toContain("From acme.dev");
  });

  it("in_sandbox_mode_a_stored_server_can_be_picked", async () => {
    const calls = stub();
    const el = await openSheet("sandbox");
    const added: McpEntry[][] = [];
    el.addEventListener("nsb-mcp-added", (e) => added.push((e as CustomEvent<{ entries: McpEntry[] }>).detail.entries));
    await tab(el, "installed");
    await tick(el, "installed:d1");
    addButton(el).click();
    await settle(el);
    expect(calls.some(([c]) => c === "mcp_add")).toBe(false);
    expect(added[0].map((e) => e.id)).toEqual(["d1"]);
    expect(noticeStore.items[0].title).toBe("Picked 1 MCP server");
  });
});

describe("nsb-mcp-dialog", () => {
  async function dialog() {
    const el = document.createElement("nsb-mcp-dialog");
    document.body.append(el);
    await settle(el);
    return el;
  }

  it("shows_the_local_remote_switch_and_test_connection_only_for_remote", async () => {
    const calls = stub();
    const el = await dialog();
    el.openNew();
    await settle(el);
    expect(q(el, "nsb-segmented.where")).not.toBeNull();
    expect(q(el, "nsb-button.test")).toBeNull();
    expect(q(el, "nsb-text-field.command")).not.toBeNull();
    fire(q(el, "nsb-segmented.where"), "change", { value: "remote" });
    await settle(el);
    expect(q(el, "nsb-text-field.command")).toBeNull();
    expect(q(el, "nsb-segmented.transport")).not.toBeNull();
    expect((q<HTMLElement & { value: string }>(el, "nsb-segmented.transport")!).value).toBe("http");
    fire(q(el, "nsb-text-field.url"), "input", { value: "https://mcp.sentry.dev/mcp" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.test")!.click();
    await settle(el);
    expect(calls.find(([c]) => c === "mcp_test")![1].input).toMatchObject({ transport: { kind: "http", url: "https://mcp.sentry.dev/mcp" } });
    expect(text(el)).toContain("Connected: sentry-mcp 1.2.0 · 14 tools");
  });

  it("args_round_trip_and_a_stored_secret_sends_value_null", async () => {
    const calls = stub();
    const el = await dialog();
    el.openEdit(SERVERS[0]);
    await settle(el);
    const value = q<HTMLElement & { placeholder: string; type: string }>(el, ".kv nsb-text-field.value")!;
    expect(value.placeholder).toBe("Stored — leave empty to keep");
    expect(value.type).toBe("password");
    fire(q(el, "nsb-text-field.description"), "input", { value: "Repos and PRs" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.save")!.click();
    await settle(el);
    const sent = calls.find(([c]) => c === "mcp_save")![1].input as McpInput;
    expect(sent.transport).toEqual({ kind: "stdio", command: "npx", args: ["-y", "@mcp/github"], env: [{ key: "GITHUB_TOKEN", value: null, secret: true }] });
    expect(el.open).toBe(false);
  });

  it("a_field_refusal_goes_under_its_field_and_a_catalog_edit_warns", async () => {
    stub({ mcp_save: () => Promise.reject({ code: "Conflict", message: "Name: sentry exists" }) });
    const el = await dialog();
    el.openEdit(SERVERS[1]);
    await settle(el);
    expect(text(el)).toContain("turns this into a custom server");
    fire(q(el, "nsb-text-field.description"), "input", { value: "Other" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.save")!.click();
    await settle(el);
    expect((q<HTMLElement & { error: string }>(el, "nsb-text-field.name")!).error).toBe("sentry exists.");
    expect(el.open).toBe(true);
  });
});

describe("nsb-mcp", () => {
  async function page() {
    const el = document.createElement("nsb-mcp");
    document.body.append(el);
    await settle(el);
    return el;
  }

  it("lists_transport_and_source_chips_and_the_default_switch_calls_mcp_set_default", async () => {
    const calls = stub();
    const el = await page();
    const rows = [...el.shadowRoot!.querySelectorAll("tbody tr")];
    expect(rows).toHaveLength(2);
    expect(rows[0].querySelector("td.transport")!.textContent).toContain("Local");
    expect(rows[0].querySelector("td.src")!.textContent).toContain("Custom");
    expect(rows[1].querySelector("td.transport")!.textContent).toContain("Remote");
    expect(rows[1].querySelector("td.src")!.textContent).toContain("Official MCP registry");
    const sw = rows[1].querySelector<HTMLElement & { checked: boolean }>("nsb-switch")!;
    sw.checked = true;
    sw.dispatchEvent(new Event("change"));
    await settle(el);
    expect(calls.find(([c]) => c === "mcp_set_default")![1]).toEqual({ id: "d2", on: true });
    expect(text(el)).toContain("2 MCP servers · 2 default");
  });

  it("an_oauth_server_shows_connected_and_disconnects", async () => {
    const oauth: McpEntry = { ...SERVERS[1], auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } };
    let state: "signed_in" | "signed_out" = "signed_in";
    const calls = stub({
      mcp_list: () => [SERVERS[0], oauth],
      mcp_auth_status: () => [{ id: "d2", state, expires_ms: null, error: null }],
      mcp_sign_out: () => ((state = "signed_out"), { id: "d2", state, expires_ms: null, error: null })
    });
    const el = await page();
    const rows = [...el.shadowRoot!.querySelectorAll("tbody tr")];
    // A local server has no action; no status chip in the description any more.
    expect(rows[0].querySelector(".act")).toBeNull();
    expect(rows[1].querySelector("nsb-chip.auth")).toBeNull();
    expect(rows[1].querySelector(".act")!.textContent?.replace(/\s+/g, " ").trim()).toBe("ConnectedDisconnect");
    const btn = rows[1].querySelector<HTMLElement>('nsb-button[label="Disconnect sentry"]')!;
    btn.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_sign_out").map(([, a]) => a)).toEqual([{ id: "d2" }]);
    expect(rows[1].querySelector('nsb-button[label="Connect sentry"]')!.textContent?.trim()).toBe("Connect");
    expect(noticeStore.items.map((n) => n.title)).toEqual(["Disconnected from sentry"]);
    // Never checked again: the saved check is fresh.
    expect(calls.map(([c]) => c)).not.toContain("mcp_check");
  });

  it("connecting_shows_cancel_in_panel_and_page", async () => {
    const oauth: McpEntry = { ...SERVERS[1], auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } };
    const calls = stub({
      mcp_list: () => [SERVERS[0], oauth],
      mcp_auth_status: () => [{ id: "d2", state: "signing_in", expires_ms: null, error: null }],
      mcp_sign_in_cancel: () => ({ id: "d2", state: "signed_out", expires_ms: null, error: null })
    });
    const el = await page();
    const row = el.shadowRoot!.querySelectorAll("tbody tr")[1];
    expect(row.querySelector("td.conn .act")!.textContent).toContain("Connecting");
    const cancel = row.querySelector<HTMLElement>('nsb-button[label="Cancel connecting sentry"]')!;
    expect(cancel.textContent?.trim()).toBe("Cancel");
    cancel.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_sign_in_cancel").map(([, a]) => a)).toEqual([{ id: "d2" }]);
    expect(row.querySelector('nsb-button[label="Connect sentry"]')).not.toBeNull();
    expect(noticeStore.items).toEqual([]);
  });

  it("mcp_page_has_a_connection_column", async () => {
    const oauth: McpEntry = { ...SERVERS[1], auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } };
    stub({ mcp_list: () => [SERVERS[0], oauth], mcp_auth_status: () => [{ id: "d2", state: "signed_out", expires_ms: null, error: null }] });
    const el = await page();
    const heads = [...el.shadowRoot!.querySelectorAll("thead th")].map((th) => th.textContent!.trim());
    expect(heads.slice(1)).toEqual(["Name", "Description", "Transport", "Source", "Default", "Connection", ""]);
    expect(el.shadowRoot!.querySelectorAll("colgroup col").length).toBe(heads.length);
    const rows = [...el.shadowRoot!.querySelectorAll("tbody tr")];
    for (const r of rows) {
      const cells = r.querySelectorAll("td");
      expect(cells.length).toBe(heads.length);
      // Connection is the cell before the actions; the actions are only Edit and Delete.
      expect(cells[cells.length - 2].classList.contains("conn")).toBe(true);
      expect(cells[cells.length - 1].querySelector(".act")).toBeNull();
      expect([...cells[cells.length - 1].querySelectorAll("nsb-icon-button, nsb-button")].map((b) => b.getAttribute("label")!.split(" ")[0])).toEqual(["Edit", "Delete"]);
    }
    // A local server's Connection is empty; the remote one's holds its action.
    expect(rows[0].querySelector("td.conn")!.textContent!.trim()).toBe("");
    expect(rows[1].querySelector('td.conn nsb-button[label="Connect sentry"]')).not.toBeNull();
  });

  it("connect_is_off_while_the_sign_in_proxy_is_not_running", async () => {
    const oauth: McpEntry = { ...SERVERS[1], auth: { kind: "oauth", client_id: null, client_secret_id: null, scopes: [] }, check: { result: "oauth", checked_ms: Date.now(), detail: null } };
    const calls = stub({
      mcp_list: () => [SERVERS[0], oauth],
      mcp_auth_status: () => {
        throw { code: "Internal", message: "The app's MCP sign-in proxy isn't running" };
      }
    });
    const el = await page();
    const btn = el.shadowRoot!.querySelectorAll("tbody tr")[1].querySelector<HTMLElement & { disabled: boolean }>('nsb-button[label="Connect sentry"]')!;
    expect(btn.textContent?.trim()).toBe("Connect");
    expect(btn.disabled).toBe(true);
    expect(btn.getAttribute("title")).toBe("The app's MCP sign-in proxy isn't running.");
    btn.click();
    await settle(el);
    expect(calls.map(([c]) => c)).not.toContain("mcp_sign_in");
  });

  it("a_server_is_checked_once_when_the_page_shows_it_and_check_again_retries", async () => {
    let answer: unknown = { code: "Conflict", message: "Authorization: its value is missing from the secret store" };
    const calls = stub({
      mcp_check: () => {
        if (typeof answer === "object" && answer !== null && "code" in answer) throw answer;
        return answer;
      }
    });
    const el = await page();
    await settle(el);
    // sentry (remote, never checked) once; github (local) never.
    expect(calls.filter(([c]) => c === "mcp_check").map(([, a]) => a)).toEqual([{ id: "d2" }]);
    const row = el.shadowRoot!.querySelectorAll("tbody tr")[1];
    const note = row.querySelector<HTMLElement>(".act .act-note")!;
    expect(note.textContent).toBe("Couldn't check");
    expect(note.getAttribute("title")).toContain("missing from the secret store");
    // A refusal is not tried again on every read.
    await el.load();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_check")).toHaveLength(1);
    answer = { ...SERVERS[1], check: { result: "none", checked_ms: Date.now(), detail: null } };
    row.querySelector<HTMLElement>('nsb-button[label="Check sentry again"]')!.click();
    await settle(el);
    expect(calls.filter(([c]) => c === "mcp_check")).toHaveLength(2);
  });

  const confirmButtons = (el: Element) => [...(q(el, "nsb-dialog.confirm")?.querySelectorAll("nsb-button") ?? [])].map((b) => b.textContent?.trim());
  const deleteHandlers = (running: string[]) => ({
    mcp_usage: (a: Record<string, unknown>) => (a.id === "d2" ? ["sb-a", "sb-b"] : []),
    mcp_delete: () => ({ sandboxes_updated: ["sb-a", "sb-b"], sandboxes_unreadable: [] }),
    sandbox_mcp_get: (a: Record<string, unknown>) => ({ sandbox: a.sandbox, picks: { picked: [], excluded: ["d1"] } }),
    sandbox_mcp_apply: (a: Record<string, unknown>) => ({ servers: 0, skipped: [], running: running.includes(a.sandbox as string) }),
    sandbox_action: () => null
  });
  const steps = (calls: [string, Record<string, unknown>][]) =>
    calls.filter(([c]) => c === "mcp_delete" || c.startsWith("sandbox_")).map(([c, a]) => [c, String(a.sandbox ?? a.name ?? (a.ids as string[]).join(",")), a.action ?? ""].filter(Boolean).join(" "));

  it("delete_used_mcp_server_asks_and_restarts_running_sandboxes", async () => {
    const calls = stub(deleteHandlers(["sb-b"]));
    const el = await page();
    await (el as HTMLElement & { requestDelete(s: McpEntry): Promise<void> }).requestDelete(SERVERS[1]);
    await settle(el);
    const body = q(el, "nsb-dialog.confirm")!.textContent!;
    expect(body).toContain("Used by sb-a and sb-b.");
    expect(body).toContain("running ones restart to drop it");
    expect(confirmButtons(el)).toEqual(["Cancel", "Delete", "Delete and restart"]);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    expect(steps(calls)).toEqual(["mcp_delete d2", "sandbox_mcp_get sb-a", "sandbox_mcp_apply sb-a", "sandbox_mcp_get sb-b", "sandbox_mcp_apply sb-b", "sandbox_action sb-b restart"]);
    expect(calls.find(([c]) => c === "sandbox_mcp_apply")?.[1]).toEqual({ sandbox: "sb-a", picks: { picked: [], excluded: ["d1"] } });
    expect(noticeStore.items.map((n) => [n.tone, n.title, n.detail])).toEqual([["success", "sentry deleted", "Restarted sb-b. Applied to sb-a (stopped: loads on next start)."]]);
  });

  it("a_restart_that_fails_after_a_good_apply_says_it_was_updated", async () => {
    stub({ ...deleteHandlers(["sb-a", "sb-b"]), sandbox_action: (a) => {
      if (a.name === "sb-b") throw { code: "Conflict", message: "sb-b is busy" };
      return null;
    } });
    const el = await page();
    await (el as HTMLElement & { requestDelete(s: McpEntry): Promise<void> }).requestDelete(SERVERS[1]);
    await settle(el);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    expect(noticeStore.items).toHaveLength(1);
    expect(noticeStore.items[0].tone).toBe("error");
    expect(noticeStore.items[0].title).toBe("sentry deleted; sb-b was updated but could not restart");
    expect(noticeStore.items[0].detail).toContain("Restarted sb-a.");
  });

  it("delete_and_restart_keeps_the_dialog_busy_until_done", async () => {
    let release: () => void = () => undefined;
    stub({ ...deleteHandlers(["sb-a"]), mcp_usage: () => ["sb-a"], sandbox_action: () => new Promise((r) => (release = () => r(null))) });
    const el = await page();
    await (el as HTMLElement & { requestDelete(s: McpEntry): Promise<void> }).requestDelete(SERVERS[1]);
    await settle(el);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    const dialog = q<HTMLElement & { open: boolean }>(el, "nsb-dialog.confirm")!;
    expect(dialog.open).toBe(true);
    expect(dialog.querySelector(".confirm-status")?.textContent).toBe("Restarting sb-a");
    release();
    await settle(el);
    expect(dialog.open).toBe(false);
    expect(noticeStore.items.map((n) => n.title)).toEqual(["sentry deleted"]);
  });

  it("a_usage_that_cant_be_read_says_so_with_the_single_delete", async () => {
    stub({ mcp_usage: () => {
      throw { code: "Internal", message: "boom" };
    } });
    const el = await page();
    await (el as HTMLElement & { requestDelete(s: McpEntry): Promise<void> }).requestDelete(SERVERS[1]);
    await settle(el);
    expect(q(el, "nsb-dialog.confirm")!.textContent).toContain("The app couldn't tell which sandboxes use it.");
    expect(confirmButtons(el)).toEqual(["Cancel", "Delete"]);
  });

  it("delete_then_restart_later_marks_sandboxes_pending", async () => {
    const calls = stub(deleteHandlers(["sb-b"]));
    const el = await page();
    await (el as HTMLElement & { requestDelete(s: McpEntry): Promise<void> }).requestDelete(SERVERS[1]);
    await settle(el);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "alt" } }));
    await settle(el);
    expect(steps(calls)).toEqual(["mcp_delete d2"]);
    expect(noticeStore.items.map((n) => n.title)).toEqual(["sentry deleted"]);
    // The panel then counts it as not applied (`pending_ids`: applied, gone from the store; sandbox_mcp.rs `view`).
    noticeStore.reset();
    clearIpc();
    await import("../src/components/nsb-sandbox-mcp");
    stubIpc({
      sandbox_mcp_get: () => ({ sandbox: "sb-a", managed: true, supported: true, agent: "claude", effective: [], picks: { picked: [], excluded: [] }, pending_changes: 1, pending_ids: ["d2"], restart_pending: false, yml: [], skipped_ids: [], conflict_ids: [], can_recreate: true }),
      mcp_list: () => [SERVERS[0]],
      mcp_auth_status: () => []
    });
    const panel = document.createElement("nsb-sandbox-mcp") as HTMLElement & { sandbox: string; updateComplete: Promise<unknown> };
    panel.sandbox = "sb-a";
    document.body.append(panel);
    await settle(panel);
    expect(panel.shadowRoot!.querySelector(".unapplied")?.textContent).toContain("1 change not applied");
  });

  it("bulk_delete_and_restart_applies_every_sandbox_once", async () => {
    const calls = stub({ ...deleteHandlers(["sb-a"]), mcp_usage: () => ["sb-a"] });
    const el = (await page()) as HTMLElement & { picked: string[]; requestBulkDelete(): Promise<void>; updateComplete: Promise<unknown> };
    el.picked = ["d1", "d2"];
    await el.requestBulkDelete();
    await settle(el);
    expect(confirmButtons(el)).toEqual(["Cancel", "Delete", "Delete and restart"]);
    q(el, "nsb-dialog.confirm")!.dispatchEvent(new CustomEvent("close", { detail: { value: "confirm" } }));
    await settle(el);
    expect(steps(calls)).toEqual(["mcp_delete d1,d2", "sandbox_mcp_get sb-a", "sandbox_mcp_apply sb-a", "sandbox_action sb-a restart"]);
  });

  it("says_what_an_empty_store_is_for", async () => {
    stub({ mcp_list: () => [] });
    const el = await page();
    expect(text(el)).toContain("No MCP servers yet");
    expect(q(el, ".blank nsb-button.add")).not.toBeNull();
  });
});
