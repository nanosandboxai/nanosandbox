// The New / Edit MCP server dialog's Sign-in (nsb-mcp-dialog, sketch 5o):
// None or headers, or OAuth signed in in the app, with the user's own OAuth
// app behind a link; Test connection picks OAuth when the server asks for it.
import { afterEach, describe, expect, it } from "vitest";
import type { McpEntry } from "../src/ipc/bindings/McpEntry";
import type { McpInput } from "../src/ipc/bindings/McpInput";
import type { McpTestResult } from "../src/ipc/bindings/McpTestResult";
import { clearIpc, stubIpc } from "./support/ipc";

const { noticeStore } = await import("../src/notices");
await import("../src/components/nsb-mcp-dialog");

const SENTRY: McpEntry = {
  id: "d2",
  name: "sentry",
  description: "Errors",
  source: { kind: "custom", from: null },
  transport: { kind: "http", url: "https://mcp.sentry.dev/mcp", headers: [] },
  default: false,
  changed_ms: 0,
  auth: { kind: "oauth", client_id: "my-app", client_secret_id: "5ec0000000000003", scopes: ["read"] }
};

const OAUTH_TEST: McpTestResult = { ok: true, server_name: null, server_version: null, tools: null, error: null, oauth: true, needs_key: false };

function stub(test: McpTestResult = OAUTH_TEST) {
  const calls: [string, Record<string, unknown>][] = [];
  const handlers: Record<string, (a: Record<string, unknown>) => unknown> = {
    mcp_test: () => test,
    mcp_save: (a) => ({ ...SENTRY, ...(a.input as McpInput), id: (a.input as McpInput).id ?? "new" })
  };
  stubIpc(Object.fromEntries(Object.entries(handlers).map(([cmd, h]) => [cmd, (a: Record<string, unknown>) => (calls.push([cmd, a]), h(a))])));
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
const row = (el: Element, label: string) => [...(el.shadowRoot?.querySelectorAll<HTMLElement & { label: string }>("nsb-row") ?? [])].find((r) => r.label === label) ?? null;

async function dialog() {
  const el = document.createElement("nsb-mcp-dialog");
  document.body.append(el);
  await settle(el);
  return el;
}

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
});

describe("nsb-mcp-dialog sign-in", () => {
  it("dialog_test_with_oauth_selects_oauth", async () => {
    const calls = stub();
    const el = await dialog();
    el.openNew();
    await settle(el);
    // Local: no Sign-in row.
    expect(row(el, "Sign-in")).toBeNull();
    fire(q(el, "nsb-segmented.where"), "change", { value: "remote" });
    await settle(el);
    const auth = q<HTMLElement & { value: string; options: { value: string; label: string }[] }>(el, "nsb-select.auth")!;
    expect(row(el, "Sign-in")!.getAttribute("help")).toBe("How the app reaches this server");
    expect(auth.options.map((o) => o.label)).toEqual(["None or headers", "OAuth, signed in in the app"]);
    expect(auth.value).toBe("none");
    fire(q(el, "nsb-text-field.name"), "input", { value: "linear" });
    fire(q(el, "nsb-text-field.url"), "input", { value: "https://mcp.linear.app/mcp" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.test")!.click();
    await settle(el);
    expect(auth.value).toBe("oauth");
    expect(text(el)).toContain("This server signs in with OAuth. Connect it from the MCP page after saving.");
    q<HTMLElement>(el, "nsb-button.save")!.click();
    await settle(el);
    const sent = calls.find(([c]) => c === "mcp_save")![1].input as McpInput;
    expect(sent.auth).toEqual({ kind: "oauth", client_id: null, client_secret: null, scopes: [] });
  });

  it("use_my_own_oauth_app_reveals_client_id_and_secret", async () => {
    const calls = stub();
    const el = await dialog();
    el.openNew();
    await settle(el);
    fire(q(el, "nsb-segmented.where"), "change", { value: "remote" });
    await settle(el);
    fire(q(el, "nsb-select.auth"), "change", { value: "oauth" });
    await settle(el);
    expect(q(el, "nsb-text-field.client-id")).toBeNull();
    const link = q<HTMLElement>(el, "nsb-button.own-app")!;
    expect(link.textContent?.trim()).toBe("Use my own OAuth app");
    link.click();
    await settle(el);
    expect(row(el, "Client ID")).not.toBeNull();
    expect(row(el, "Client secret")).not.toBeNull();
    expect(q<HTMLElement & { type: string }>(el, "nsb-text-field.client-secret")!.type).toBe("password");
    fire(q(el, "nsb-text-field.name"), "input", { value: "github" });
    fire(q(el, "nsb-text-field.url"), "input", { value: "https://api.githubcopilot.com/mcp/" });
    fire(q(el, "nsb-text-field.client-id"), "input", { value: "Iv1.abc" });
    fire(q(el, "nsb-text-field.client-secret"), "input", { value: "s3cret" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.save")!.click();
    await settle(el);
    expect((calls.find(([c]) => c === "mcp_save")![1].input as McpInput).auth).toEqual({ kind: "oauth", client_id: "Iv1.abc", client_secret: "s3cret", scopes: [] });
  });

  it("a_client_secret_without_a_client_id_blocks_save", async () => {
    const calls = stub();
    const el = await dialog();
    el.openNew();
    await settle(el);
    fire(q(el, "nsb-segmented.where"), "change", { value: "remote" });
    await settle(el);
    fire(q(el, "nsb-select.auth"), "change", { value: "oauth" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.own-app")!.click();
    await settle(el);
    fire(q(el, "nsb-text-field.name"), "input", { value: "github" });
    fire(q(el, "nsb-text-field.url"), "input", { value: "https://api.githubcopilot.com/mcp/" });
    fire(q(el, "nsb-text-field.client-secret"), "input", { value: "s3cret" });
    await settle(el);
    // Never dropped quietly: the field says why and Save stays off.
    expect(q<HTMLElement & { error: string }>(el, "nsb-text-field.client-secret")!.error).toBe("Add the Client ID this secret belongs to.");
    const save = q<HTMLElement & { disabled: boolean }>(el, "nsb-button.save")!;
    expect(save.disabled).toBe(true);
    save.click();
    await settle(el);
    expect(calls.map(([c]) => c)).not.toContain("mcp_save");
    fire(q(el, "nsb-text-field.client-id"), "input", { value: "Iv1.abc" });
    await settle(el);
    expect(q<HTMLElement & { error: string }>(el, "nsb-text-field.client-secret")!.error).toBe("");
    expect(save.disabled).toBe(false);
  });

  it("editing_an_oauth_server_keeps_its_stored_client_secret", async () => {
    const calls = stub();
    const el = await dialog();
    el.openEdit(SENTRY);
    await settle(el);
    expect(q<HTMLElement & { value: string }>(el, "nsb-select.auth")!.value).toBe("oauth");
    // Its own OAuth app is shown: it has a client ID.
    expect(q<HTMLElement & { value: string }>(el, "nsb-text-field.client-id")!.value).toBe("my-app");
    const secret = q<HTMLElement & { value: string; placeholder: string }>(el, "nsb-text-field.client-secret")!;
    expect(secret.value).toBe("");
    expect(secret.placeholder).toBe("Stored — leave empty to keep");
    fire(q(el, "nsb-text-field.description"), "input", { value: "Errors and traces" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.save")!.click();
    await settle(el);
    expect((calls.find(([c]) => c === "mcp_save")![1].input as McpInput).auth).toEqual({ kind: "oauth", client_id: "my-app", client_secret: null, scopes: ["read"] });
  });

  it("a_local_server_sends_no_sign_in", async () => {
    const calls = stub();
    const el = await dialog();
    el.openEdit(SENTRY);
    await settle(el);
    fire(q(el, "nsb-segmented.where"), "change", { value: "local" });
    await settle(el);
    expect(q(el, "nsb-select.auth")).toBeNull();
    fire(q(el, "nsb-text-field.command"), "input", { value: "npx" });
    await settle(el);
    q<HTMLElement>(el, "nsb-button.save")!.click();
    await settle(el);
    expect((calls.find(([c]) => c === "mcp_save")![1].input as McpInput).auth).toEqual({ kind: "none" });
  });
});
