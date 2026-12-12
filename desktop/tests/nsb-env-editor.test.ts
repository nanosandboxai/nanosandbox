// The environment variable editor (the Environment page's dialogs, the New
// sandbox sheet, a sandbox's panel) and its rules; plus the sheet's
// Environment section. The Environment page: nsb-environment.test.ts.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AppEnv } from "../src/ipc/bindings/AppEnv";
import type { EnvImportPreview } from "../src/ipc/bindings/EnvImportPreview";
import type { EnvRow } from "../src/ipc/bindings/EnvRow";
import type { NewAgentReq } from "../src/ipc/bindings/NewAgentReq";
import { APPLIES_ON_RECREATE, RECREATE_BODY, SECRET_MASK, envNameError, envValueError, overridden } from "../src/env-vars";
import { clearIpc, stubIpc } from "./support/ipc";
import "../src/components/nsb-env-editor";
import type { EnvChangeDetail, EnvDeleteDetail, EnvImportDetail, NsbEnvEditor } from "../src/components/nsb-env-editor";
import "../src/components/nsb-new-agent";
import type { NsbNewAgent } from "../src/components/nsb-new-agent";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { NsbCheckbox } from "@nanosandbox/ui/checkbox";
import { resetSettingsForTests } from "../src/settings";
import { noticeStore } from "../src/notices";

const SECRET = "ghp-typed-secret-value-0123";

const row = (name: string, over: Partial<EnvRow> = {}): EnvRow => ({ name, value: "v", secret: false, source: "Sandbox", missing: false, ...over });
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

async function editor(props: Partial<NsbEnvEditor> = {}): Promise<NsbEnvEditor> {
  const el = document.createElement("nsb-env-editor");
  Object.assign(el, props);
  document.body.append(el);
  await el.updateComplete;
  return el;
}

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const btnText = (el: Element, label: string) => [...root(el).querySelectorAll<HTMLElement>("nsb-button")].find((b) => text(b) === label);
const formDialog = (el: Element) => root(el).querySelector<NsbDialog>("nsb-dialog.var-form");

async function setField(f: NsbTextField | null | undefined, value: string): Promise<void> {
  if (!f) throw new Error("no field");
  f.value = value;
  f.dispatchEvent(new CustomEvent("input", { detail: { value } }));
  await f.updateComplete;
}

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
  resetSettingsForTests();
});

describe("env rules", () => {
  it("names_and_values", () => {
    expect(envNameError("", [])).toBe("Type a name");
    expect(envNameError("1A", [])).toContain("letters, digits and _");
    expect(envNameError("PATH", [])).toContain("reserved");
    expect(envNameError("NANOSB_X", [])).toContain("reserved");
    expect(envNameError("A", ["A"])).toContain("already in the list");
    expect(envNameError("my_var", [])).toBe("");
    expect(envValueError("x".repeat(32 * 1024))).toBe("");
    expect(envValueError("x".repeat(32 * 1024 + 1))).toContain("32 KiB");
    expect(envValueError(`${SECRET}\0`)).not.toContain(SECRET);
    expect([...overridden([row("A", { source: "App" }), row("B", { source: "App" })], [row("A")])]).toEqual(["A"]);
  });
});

describe("nsb-env-editor", () => {
  it("lists_rows_and_never_shows_a_secret_value", async () => {
    const el = await editor({ own: [row("REGION", { value: "eu" }), row("TOKEN", { value: null, secret: true }), row("GONE", { value: null, secret: true, missing: true })] });
    const cells = [...root(el).querySelectorAll("tbody tr")].map((r) => [...r.querySelectorAll("td")].slice(0, 2).map(text));
    expect(cells).toEqual([
      ["REGION", "eu"],
      ["TOKEN", SECRET_MASK],
      ["GONE", "Value missing — set it again"]
    ]);
    expect(root(el).querySelector("tbody tr:nth-child(2) svg")).not.toBeNull();
    expect(text(root(el).querySelector(".count"))).toBe("3 variables");
  });

  it("dialogs_only_draws_no_table_or_buttons_but_opens_its_dialogs", async () => {
    const el = await editor({ own: [row("REGION", { value: "eu" })], dialogsOnly: true });
    expect(root(el).querySelector("table, .bar")).toBeNull();
    expect(btnText(el, "Add variable")).toBeUndefined();
    el.openEdit(row("REGION", { value: "eu" }));
    await el.updateComplete;
    expect([formDialog(el)?.open, formDialog(el)?.heading]).toEqual([true, "Edit REGION"]);
    el.showImport({ path: "/p/.env", rows: [{ line: 1, name: "A", value: "1", secret: false, exists: false }], skipped: [] });
    await el.updateComplete;
    expect(root(el).querySelector<NsbDialog>("nsb-dialog.import")?.open).toBe(true);
  });

  it("add_opens_a_dialog_and_responds", async () => {
    const el = await editor({ own: [row("TAKEN")] });
    const seen: EnvChangeDetail[] = [];
    let fail = true;
    el.addEventListener("nsb-env-add", (e) => {
      const d = (e as CustomEvent<EnvChangeDetail>).detail;
      seen.push(d);
      d.respondWith(fail ? Promise.reject({ code: "Conflict", message: "could not save NEW_VAR in the secret store: denied" }) : Promise.resolve());
    });
    btnText(el, "Add variable")?.click();
    await el.updateComplete;
    const d = formDialog(el);
    expect([d?.open, d?.heading]).toEqual([true, "Add variable"]);
    const name = d?.querySelector<NsbTextField>("nsb-text-field.name");
    await setField(name, "TAKEN");
    await el.updateComplete;
    expect(name?.error).toContain("already in the list");
    await setField(name, "NEW_VAR");
    // Secret on: the value field becomes a password field.
    const sw = d?.querySelector<NsbSwitch>('nsb-row[label="Secret"] nsb-switch');
    sw?.click();
    await el.updateComplete;
    const value = d?.querySelector<NsbTextField>("nsb-text-field.value");
    expect(value?.type).toBe("password");
    if (value) value.value = SECRET;
    const save = [...(d?.querySelectorAll<HTMLElement>('nsb-button[slot="actions"]') ?? [])].pop();
    save?.click();
    await vi.waitFor(() => expect(seen).toHaveLength(1));
    expect(seen[0]).toMatchObject({ name: "NEW_VAR", value: SECRET, secret: true });
    // The typed secret is cleared from the field once read; the error stays in the dialog.
    expect(value?.value).toBe("");
    await vi.waitFor(() => expect(text(d?.querySelector('[role="alert"]'))).toContain("Could not save NEW_VAR"));
    expect(d?.open).toBe(true);
    fail = false;
    if (value) value.value = SECRET;
    save?.click();
    await vi.waitFor(() => expect(el.editing).toBe(false));
  });

  it("edit_of_a_secret_left_blank_keeps_the_stored_value", async () => {
    const el = await editor({ own: [row("TOKEN", { value: null, secret: true })] });
    const seen: EnvChangeDetail[] = [];
    el.addEventListener("nsb-env-edit", (e) => seen.push((e as CustomEvent<EnvChangeDetail>).detail));
    root(el).querySelector<HTMLElement>('nsb-button[label="Edit TOKEN"]')?.click();
    await el.updateComplete;
    const d = formDialog(el);
    expect(d?.heading).toBe("Edit TOKEN");
    expect(d?.querySelector("nsb-text-field.name")).toBeNull();
    [...(d?.querySelectorAll<HTMLElement>('nsb-button[slot="actions"]') ?? [])].pop()?.click();
    await vi.waitFor(() => expect(seen).toHaveLength(1));
    expect(seen[0]).toMatchObject({ name: "TOKEN", value: null, secret: true });
  });

  it("delete_asks_first_unless_told_not_to", async () => {
    const el = await editor({ own: [row("A")] });
    const seen: string[] = [];
    el.addEventListener("nsb-env-delete", (e) => seen.push((e as CustomEvent<EnvDeleteDetail>).detail.name));
    root(el).querySelector<HTMLElement>('nsb-button[label="Delete A"]')?.click();
    await el.updateComplete;
    const confirm = root(el).querySelector<NsbDialog>("nsb-dialog.confirm");
    expect([confirm?.open, confirm?.tone, confirm?.heading]).toEqual([true, "danger", "Delete A?"]);
    expect(seen).toEqual([]);
    confirm?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(seen).toEqual(["A"]));
    const quick = await editor({ own: [row("B")], confirmDeletes: false });
    quick.addEventListener("nsb-env-delete", (e) => seen.push((e as CustomEvent<EnvDeleteDetail>).detail.name));
    root(quick).querySelector<HTMLElement>('nsb-button[label="Delete B"]')?.click();
    expect(seen).toEqual(["A", "B"]);
  });

  it("inherited_rows_are_collapsed_with_sources_and_overrides", async () => {
    const el = await editor({ own: [row("SHARED")], inherited: [row("SHARED", { source: "App" }), row("FROM_FILE", { value: null, source: "File" })] });
    expect(root(el).querySelector('table[aria-label="Inherited variables"]')).toBeNull();
    const toggle = btnText(el, "Inherited (2)");
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    toggle?.click();
    await el.updateComplete;
    const rows = [...root(el).querySelectorAll('table[aria-label="Inherited variables"] tbody tr')].map((r) => [...r.querySelectorAll("td")].map(text));
    expect(rows).toEqual([
      ["SHARED", "v", "Overridden"],
      ["FROM_FILE", "from the file", "Env file"]
    ]);
  });

  it("pending_shows_the_saved_line_and_recreate_asks_first", async () => {
    const el = await editor({ own: [row("A")], pending: true, recreate: true });
    expect(text(root(el).querySelector(".pending"))).toContain(APPLIES_ON_RECREATE);
    let recreated = 0;
    el.addEventListener("nsb-env-recreate", () => recreated++);
    btnText(el, "Apply and recreate")?.click();
    await el.updateComplete;
    const d = root(el).querySelector<NsbDialog>("nsb-dialog.recreate");
    expect(d?.open).toBe(true);
    expect(text(d)).toContain(RECREATE_BODY);
    expect(recreated).toBe(0);
    d?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(recreated).toBe(1));
  });

  it("a_blocked_recreate_is_disabled_with_its_reason", async () => {
    const why = "This sandbox's project folder isn't a git repository, so its work can't be carried over. Recreating would discard it.";
    const el = await editor({ own: [row("A")], pending: true, recreate: true, recreateBlocked: why });
    const b = btnText(el, "Apply and recreate") as (HTMLElement & { disabled: boolean }) | undefined;
    expect(b?.disabled).toBe(true);
    expect(b?.getAttribute("title")).toBe(why);
    // Shown as text too: a disabled button's tooltip may never appear.
    expect(root(el).querySelector(".blocked")?.textContent?.trim()).toBe(why);
    b?.click();
    await el.updateComplete;
    expect(root(el).querySelector<NsbDialog>("nsb-dialog.recreate")?.open).toBe(false);
    el.recreateBlocked = "";
    await el.updateComplete;
    expect(b?.disabled).toBe(false);
    expect(b?.hasAttribute("title")).toBe(false);
    expect(root(el).querySelector(".blocked")).toBeNull();
  });

  it("a_failed_recreate_is_a_plain_notification", async () => {
    const el = await editor({ own: [row("A")], pending: true, recreate: true });
    const stopping = "The old sandbox is still stopping. Try Apply and recreate again in a moment.";
    el.addEventListener("nsb-env-recreate", (e) => (e as CustomEvent<{ respondWith(p: Promise<unknown>): void }>).detail.respondWith(Promise.reject({ code: "Conflict", message: stopping })));
    btnText(el, "Apply and recreate")?.click();
    await el.updateComplete;
    root(el).querySelector<NsbDialog>("nsb-dialog.recreate")?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not recreate the sandbox", detail: stopping }));
    // The saved changes are still pending.
    expect(text(root(el).querySelector(".pending"))).toContain(APPLIES_ON_RECREATE);
  });

  it("import_preview_keeps_existing_names_unless_replaced", async () => {
    const el = await editor({ own: [row("REGION")], fileLabel: "Import .env file" });
    const preview: EnvImportPreview = {
      path: "/p/.env",
      rows: [
        { line: 1, name: "API_KEY", value: null, secret: true, exists: false },
        { line: 2, name: "REGION", value: "us", secret: false, exists: true },
        { line: 3, name: "DEBUG", value: "1", secret: false, exists: false }
      ],
      skipped: [{ line: 4, reason: "no = sign" }]
    };
    el.showImport(preview);
    await el.updateComplete;
    const d = root(el).querySelector<NsbDialog>("nsb-dialog.import");
    expect(d?.open).toBe(true);
    expect(text(d?.querySelector('[aria-label="Skipped lines"]'))).toBe("Line 4: no = sign");
    expect(el.picks()).toEqual([
      { name: "API_KEY", secret: true },
      { name: "DEBUG", secret: false }
    ]);
    // Replace the existing REGION; DEBUG is marked secret.
    d?.querySelector<HTMLElement>('nsb-segmented[label="REGION already exists"]')?.dispatchEvent(new CustomEvent("change", { detail: { value: "replace" } }));
    const sec = d?.querySelector<NsbCheckbox>('nsb-checkbox[label="DEBUG is secret"]');
    if (sec) sec.checked = true;
    sec?.dispatchEvent(new Event("change"));
    await el.updateComplete;
    const seen: EnvImportDetail[] = [];
    el.addEventListener("nsb-env-import", (e) => seen.push((e as CustomEvent<EnvImportDetail>).detail));
    const save = [...(d?.querySelectorAll<HTMLElement>('nsb-button[slot="actions"]') ?? [])].pop();
    expect(text(save)).toBe("Save 3 variables");
    save?.click();
    await vi.waitFor(() => expect(seen).toHaveLength(1));
    expect(seen[0]).toMatchObject({
      path: "/p/.env",
      picks: [
        { name: "API_KEY", secret: true },
        { name: "REGION", secret: false },
        { name: "DEBUG", secret: true }
      ]
    });
  });
});

function appEnv(vars: EnvRow[] = [], over: Partial<AppEnv> = {}): AppEnv {
  return { vars, store: "encrypted secret store", import_login_shell: false, login_shell: { ran: false, imported: [], error: null }, ...over };
}

describe("new sandbox → environment", () => {
  it("own_variables_and_the_env_file_reach_the_request", async () => {
    let created: NewAgentReq | null = null;
    stubIpc({
      agents_catalog: () => [{ name: "claude", label: "Claude Code", provider: "anthropic", providers: [], models: [], default_model: null, cpus: 2, memory_mb: 2048, interactive_sign_in: true }],
      agent_add_command: () => "/add claude",
      project_status: () => "git, clean",
      env_keys: () => [],
      env_vars_get: () => appEnv([row("GLOBAL", { value: "g", source: "App" })]),
      "plugin:dialog|open": () => "/p/agent.env",
      env_import_preview: () => ({ path: "/p/agent.env", rows: [{ line: 1, name: "FROM_FILE", value: null, secret: true, exists: false }], skipped: [] }),
      agent_create: (a) => {
        created = a.req as NewAgentReq;
        return 7;
      }
    });
    const el = document.createElement("nsb-new-agent") as NsbNewAgent;
    document.body.append(el);
    await vi.waitFor(() => expect(el.appEnv).toHaveLength(1));
    await el.updateComplete;
    const ed = root(el).querySelector<NsbEnvEditor>("nsb-env-editor");
    if (!ed) throw new Error("no editor");
    ed.dispatchEvent(new CustomEvent("nsb-env-add", { bubbles: true, composed: true, detail: { name: "MINE", value: SECRET, secret: true, respondWith: () => {} } }));
    await el.updateComplete;
    await ed.updateComplete;
    // The page shows the row masked: the value stays in the request only.
    expect(text(root(ed).querySelector("tbody"))).not.toContain(SECRET);
    btnText(ed, "Load .env file")?.click();
    await vi.waitFor(() => expect(el.req.env_file).toBe("/p/agent.env"));
    await ed.updateComplete;
    expect(ed.inherited.map((r) => [r.name, r.source])).toEqual([
      ["GLOBAL", "App"],
      ["FROM_FILE", "File"]
    ]);
    await el.submit();
    expect(created).toMatchObject({ env: [{ name: "MINE", value: SECRET, secret: true }], env_file: "/p/agent.env" });
  });
});
