// The Environment page (rail, sketch screen 5e): the app-wide variables,
// their table, Add / Edit / Import through nsb-env-editor's dialogs, Delete
// and bulk delete behind the kit's danger confirm.
import { afterEach, describe, expect, it, vi } from "vitest";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { AppEnv } from "../src/ipc/bindings/AppEnv";
import type { EnvRow } from "../src/ipc/bindings/EnvRow";
import { SECRET_MASK } from "../src/env-vars";
import { noticeStore } from "../src/notices";
import { clearIpc, stubIpc } from "./support/ipc";
import "../src/components/nsb-environment";
import { ENV_EMPTY, envSummary, type NsbEnvironment } from "../src/components/nsb-environment";
import type { NsbEnvEditor } from "../src/components/nsb-env-editor";

const SECRET = "ghp-typed-secret-value-0123";

const row = (name: string, over: Partial<EnvRow> = {}): EnvRow => ({ name, value: "v", secret: false, source: "App", missing: false, ...over });
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();
const appEnv = (vars: EnvRow[]): AppEnv => ({ vars, store: "encrypted secret store", import_login_shell: false, login_shell: { ran: false, imported: [], error: null } });

/** The stubbed app: three variables (one secret), every env command answered like the core. */
function backend(initial: EnvRow[] = [row("GITHUB_TOKEN", { value: null, secret: true }), row("NODE_ENV", { value: "development" }), row("HTTP_PROXY", { value: "http://proxy:3128" })]) {
  let vars = initial;
  const calls = { set: [] as unknown[], del: [] as string[], applied: [] as unknown[], failDelete: new Set<string>() };
  stubIpc({
    env_vars_get: () => appEnv(vars),
    env_var_set: (a) => {
      calls.set.push(a);
      const r = row(String(a.name), a.secret ? { value: null, secret: true } : { value: typeof a.value === "string" ? a.value : "" });
      vars = vars.some((v) => v.name === r.name) ? vars.map((v) => (v.name === r.name ? r : v)) : [...vars, r];
      return appEnv(vars);
    },
    env_var_delete: (a) => {
      const name = String(a.name);
      calls.del.push(name);
      if (calls.failDelete.has(name)) throw { code: "Conflict", message: `could not remove ${name} from the secret store: denied` };
      vars = vars.filter((v) => v.name !== name);
      return appEnv(vars);
    },
    "plugin:dialog|open": () => "/home/me/app/.env",
    env_import_preview: (a) => ({ path: String(a.path), rows: [{ line: 1, name: "DEBUG", value: "1", secret: false, exists: false }], skipped: [] }),
    env_import_apply: (a) => {
      calls.applied.push(a);
      vars = [...vars, row("DEBUG", { value: "1" })];
      return appEnv(vars);
    }
  });
  return calls;
}

async function mount(): Promise<NsbEnvironment> {
  const el = document.createElement("nsb-environment");
  document.body.append(el);
  await vi.waitFor(() => expect(el.loaded).toBe(true));
  await el.updateComplete;
  return el;
}

const root = (el: Element) => el.shadowRoot as ShadowRoot;
const editor = (el: NsbEnvironment) => root(el).querySelector<NsbEnvEditor>("nsb-env-editor");
const formDialog = (el: NsbEnvironment) => editor(el)?.shadowRoot?.querySelector<NsbDialog>("nsb-dialog.var-form");
const confirmDialog = (el: NsbEnvironment) => root(el).querySelector<NsbDialog>("nsb-dialog.confirm");
const headBtn = (el: NsbEnvironment, label: string) => [...root(el).querySelectorAll<HTMLElement>(".pagehead nsb-button")].find((b) => text(b) === label);
const iconBtn = (el: NsbEnvironment, label: string) => root(el).querySelector<HTMLElement>(`nsb-icon-button[label="${label}"]`);
const saveBtn = (d: Element | null | undefined) => [...(d?.querySelectorAll<HTMLElement>('nsb-button[slot="actions"]') ?? [])].pop();

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
});

describe("environment page", () => {
  it("lists_the_variables_and_never_a_secret_value", async () => {
    backend();
    const el = await mount();
    expect(text(root(el).querySelector("h2"))).toBe("Environment");
    expect(text(root(el).querySelector(".sub"))).toBe("3 variables · 1 secret");
    const cells = [...root(el).querySelectorAll("tbody tr")].map((r) => [...r.querySelectorAll("td")].slice(1, 4).map(text));
    expect(cells).toEqual([
      ["GITHUB_TOKEN", SECRET_MASK, "Secret"],
      ["NODE_ENV", "development", "Plain"],
      ["HTTP_PROXY", "http://proxy:3128", "Plain"]
    ]);
    // Row actions are icon buttons with names (and so tooltips).
    expect(iconBtn(el, "Edit GITHUB_TOKEN")).not.toBeNull();
    expect(iconBtn(el, "Delete GITHUB_TOKEN")?.querySelector("svg")).not.toBeNull();
    expect(headBtn(el, "Import .env file")).toBeDefined();
    expect(headBtn(el, "Add variable")).toBeDefined();
    expect(envSummary([row("A"), row("B", { secret: true }), row("C", { secret: true })])).toBe("3 variables · 2 secret");
    expect(envSummary([row("A")])).toBe("1 variable · 0 secret");
  });

  it("empty_state_offers_both_actions", async () => {
    backend([]);
    const el = await mount();
    expect(root(el).querySelector("table")).toBeNull();
    const blank = root(el).querySelector(".blank");
    expect(text(blank)).toContain(ENV_EMPTY);
    expect([...(blank?.querySelectorAll("nsb-button") ?? [])].map(text)).toEqual(["Import .env file", "Add variable"]);
  });

  it("a_failed_load_is_a_page_state", async () => {
    stubIpc({
      env_vars_get: () => {
        throw { code: "Conflict", message: "invalid_state: settings.json is unreadable" };
      }
    });
    const el = await mount();
    expect(text(root(el).querySelector('[role="alert"]'))).toContain("Could not load the variables");
    expect(root(el).querySelector("table, .blank")).toBeNull();
  });

  it("add_variable_opens_the_dialog_and_saves_a_secret_once", async () => {
    const calls = backend();
    const el = await mount();
    headBtn(el, "Add variable")?.click();
    const ed = editor(el);
    await ed?.updateComplete;
    const d = formDialog(el);
    expect([d?.open, d?.heading]).toEqual([true, "Add variable"]);
    const name = d?.querySelector<NsbTextField>("nsb-text-field.name");
    if (!name) throw new Error("no name field");
    name.value = "API_TOKEN";
    name.dispatchEvent(new CustomEvent("input", { detail: { value: "API_TOKEN" } }));
    d?.querySelector<HTMLElement>('nsb-row[label="Secret"] nsb-switch')?.click();
    await ed?.updateComplete;
    const value = d?.querySelector<NsbTextField>("nsb-text-field.value");
    if (!value) throw new Error("no value field");
    expect(value.type).toBe("password");
    value.value = SECRET;
    saveBtn(d)?.click();
    await vi.waitFor(() => expect(calls.set).toEqual([{ name: "API_TOKEN", value: SECRET, secret: true }]));
    await vi.waitFor(() => expect(ed?.editing).toBe(false));
    await el.updateComplete;
    expect(noticeStore.items[0]?.title).toBe("API_TOKEN added; its value is in the encrypted secret store");
    expect(text(root(el).querySelector("tbody"))).toContain("API_TOKEN");
    expect(root(el).innerHTML).not.toContain(SECRET);
    expect(JSON.stringify(noticeStore.items)).not.toContain(SECRET);
  });

  it("edit_prefills_a_plain_value_and_saves", async () => {
    const calls = backend();
    const el = await mount();
    iconBtn(el, "Edit NODE_ENV")?.click();
    await editor(el)?.updateComplete;
    const d = formDialog(el);
    expect([d?.open, d?.heading]).toEqual([true, "Edit NODE_ENV"]);
    const value = d?.querySelector<NsbTextField>("nsb-text-field.value");
    expect(value?.value).toBe("development");
    if (value) value.value = "production";
    saveBtn(d)?.click();
    await vi.waitFor(() => expect(calls.set).toEqual([{ name: "NODE_ENV", value: "production", secret: false }]));
    await vi.waitFor(() => expect(noticeStore.items[0]?.title).toBe("NODE_ENV saved"));
  });

  it("edit_of_a_secret_never_fills_in_its_value", async () => {
    backend();
    const el = await mount();
    iconBtn(el, "Edit GITHUB_TOKEN")?.click();
    await editor(el)?.updateComplete;
    const value = formDialog(el)?.querySelector<NsbTextField>("nsb-text-field.value");
    expect([value?.type, value?.value, value?.placeholder]).toEqual(["password", "", "Unchanged"]);
  });

  it("delete_asks_first_in_the_danger_dialog", async () => {
    const calls = backend();
    const el = await mount();
    iconBtn(el, "Delete GITHUB_TOKEN")?.click();
    await el.updateComplete;
    const d = confirmDialog(el);
    expect([d?.open, d?.heading, d?.getAttribute("tone")]).toEqual([true, "Delete GITHUB_TOKEN?", "danger"]);
    expect(text(d)).toContain("its value in the encrypted secret store");
    expect(calls.del).toEqual([]);
    d?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(calls.del).toEqual(["GITHUB_TOKEN"]));
    await vi.waitFor(() => expect(noticeStore.items[0]?.title).toBe("GITHUB_TOKEN deleted"));
    await el.updateComplete;
    expect(text(root(el).querySelector("tbody"))).not.toContain("GITHUB_TOKEN");
  });

  it("a_failed_delete_is_a_notification", async () => {
    const calls = backend();
    calls.failDelete.add("NODE_ENV");
    const el = await mount();
    iconBtn(el, "Delete NODE_ENV")?.click();
    await el.updateComplete;
    confirmDialog(el)?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not delete NODE_ENV" }));
  });

  it("import_picks_a_file_previews_and_saves", async () => {
    const calls = backend();
    const el = await mount();
    headBtn(el, "Import .env file")?.click();
    const ed = editor(el);
    await vi.waitFor(() => expect(ed?.importing).toBe(true));
    await ed?.updateComplete;
    saveBtn(ed?.shadowRoot?.querySelector("nsb-dialog.import"))?.click();
    await vi.waitFor(() => expect(calls.applied).toEqual([{ path: "/home/me/app/.env", picks: [{ name: "DEBUG", secret: false }] }]));
    await vi.waitFor(() => expect(noticeStore.items[0]?.title).toBe("Imported 1 variable"));
    await el.updateComplete;
    expect(text(root(el).querySelector("tbody"))).toContain("DEBUG");
  });

  it("bulk_delete_confirms_once_and_reports_once", async () => {
    const calls = backend();
    calls.failDelete.add("HTTP_PROXY");
    const el = await mount();
    el.picked = ["GITHUB_TOKEN", "NODE_ENV", "HTTP_PROXY"];
    await el.updateComplete;
    const bar = root(el).querySelector('[role="group"][aria-label="Selection"]');
    expect(text(bar)).toContain("3 selected");
    [...(bar?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((b) => text(b) === "Delete")?.click();
    await el.updateComplete;
    const d = confirmDialog(el);
    expect([d?.open, d?.heading]).toEqual([true, "Delete 3 variables?"]);
    expect(text(d)).toContain("the secret values in the encrypted secret store");
    d?.querySelector<HTMLElement>('[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(calls.del).toEqual(["GITHUB_TOKEN", "NODE_ENV", "HTTP_PROXY"]));
    await vi.waitFor(() => expect(noticeStore.items).toHaveLength(1));
    expect(noticeStore.items[0]).toMatchObject({ tone: "warning", title: "2 variables removed, 1 failed" });
    await vi.waitFor(() => expect(el.data?.vars.map((v) => v.name)).toEqual(["HTTP_PROXY"]));
    expect(el.picked).toEqual([]);
  });
});
