import { afterEach, describe, expect, it, vi } from "vitest";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbSwitch } from "@nanosandbox/ui/switch";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { EntryInput } from "../src/ipc/bindings/EntryInput";
import type { StoreEntry } from "../src/ipc/bindings/StoreEntry";
import type { StoreKind } from "../src/ipc/bindings/StoreKind";
import type { StoreList } from "../src/ipc/bindings/StoreList";

/** The value a test types into a secret field; it must never be drawn. */
const TYPED_SECRET = "sk-typed-never-shown";

const ipc = vi.hoisted(() => ({
  calls: [] as unknown[][],
  entries: { env: [] as StoreEntry[], secret: [] as StoreEntry[] } as Record<string, StoreEntry[]>,
  saveError: null as unknown,
  failDelete: "" as string
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({ open: async () => null }));

vi.mock("../src/ipc/env", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/env")>();
  const list = (kind: StoreKind): StoreList => ({ entries: ipc.entries[kind], store: "encrypted secret store" });
  return {
    ...real,
    storeList: async (kind: StoreKind) => {
      ipc.calls.push(["storeList", kind]);
      return list(kind);
    },
    storeSave: async (kind: StoreKind, input: EntryInput) => {
      ipc.calls.push(["storeSave", kind, input]);
      if (ipc.saveError) throw ipc.saveError;
      const was = ipc.entries[kind].find((e) => e.id === input.id);
      const entry: StoreEntry = {
        id: input.id ?? `id-${input.name}`,
        name: input.name,
        variable: input.variable,
        value: kind === "secret" ? null : (input.value ?? was?.value ?? ""),
        default: input.default,
        changed_ms: 1,
        missing: false,
        used_by: was?.used_by ?? []
      };
      ipc.entries[kind] = was ? ipc.entries[kind].map((e) => (e.id === input.id ? entry : e)) : [...ipc.entries[kind], entry];
      return list(kind);
    },
    storeDelete: async (kind: StoreKind, ids: string[]) => {
      ipc.calls.push(["storeDelete", kind, ids]);
      if (ids.includes(ipc.failDelete)) throw { code: "Internal", message: "settings.json is read-only" };
      ipc.entries[kind] = ipc.entries[kind].filter((e) => !ids.includes(e.id));
      return list(kind);
    }
  };
});

const { noticeStore } = await import("../src/notices");
const page = await import("../src/components/nsb-store-page");
await import("../src/components/nsb-secrets");
await import("../src/components/nsb-environment");
type El = InstanceType<typeof page.NsbStorePage>;

function entry(p: Partial<StoreEntry> & { id: string; name: string }): StoreEntry {
  return { variable: p.name, value: null, default: false, changed_ms: 0, missing: false, used_by: [], ...p };
}

const SECRETS: StoreEntry[] = [
  entry({ id: "s1", name: "GITHUB_TOKEN", default: true, used_by: ["claude-a3f9c1"] }),
  entry({ id: "s2", name: "work-openai", variable: "OPENAI_API_KEY", used_by: ["claude-a3f9c1", "codex-7be210"] }),
  entry({ id: "s3", name: "personal-openai", variable: "OPENAI_API_KEY", missing: true })
];
const VARS: StoreEntry[] = [
  entry({ id: "e1", name: "NODE_ENV", value: "development", default: true }),
  entry({ id: "e2", name: "staging-api", variable: "API_URL", value: "https://staging.internal" })
];

async function settle(el: El): Promise<void> {
  for (let i = 0; i < 4; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

async function mount(tag: "nsb-secrets" | "nsb-environment"): Promise<El> {
  ipc.calls = [];
  ipc.entries = { secret: [...SECRETS], env: [...VARS] };
  const el = document.createElement(tag) as El;
  document.body.append(el);
  await settle(el);
  return el;
}

const text = (el: Element | null | undefined) => (el?.shadowRoot?.textContent ?? el?.textContent ?? "").replace(/\s+/g, " ").trim();
/** A kit host's slotted (light DOM) text. */
const light = (el: Element | null | undefined) => (el?.textContent ?? "").replace(/\s+/g, " ").trim();
const q = <T extends Element>(el: Element, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;

function kitButton(root: ParentNode | null | undefined, label: string): HTMLElement {
  const b = [...(root?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((x) => x.textContent?.trim() === label);
  if (!b) throw new Error(`no nsb-button ${label}`);
  return b;
}

/** The store dialog inside `el` and its kit dialog. */
function storeDialog(el: El) {
  const d = q<HTMLElement>(el, "nsb-store-dialog");
  if (!d) throw new Error("no nsb-store-dialog");
  return { host: d, dialog: q<NsbDialog>(d, "nsb-dialog")!, field: (cls: string) => q<NsbTextField>(d, `nsb-text-field.${cls}`)! };
}

async function type(el: El, field: NsbTextField, value: string): Promise<void> {
  field.value = value;
  field.dispatchEvent(new CustomEvent("input", { detail: { value } }));
  await settle(el);
}

afterEach(() => {
  for (const f of document.querySelectorAll("*")) (f as HTMLElement).blur?.();
  document.body.innerHTML = "";
  noticeStore.reset();
});

describe("store page table", () => {
  it("secrets_list_names_variables_and_a_mask_never_a_value", async () => {
    const el = await mount("nsb-secrets");
    expect(ipc.calls).toContainEqual(["storeList", "secret"]);
    expect(q(el, ".sub")?.textContent).toBe("3 secrets · 1 default");
    const rows = [...(el.shadowRoot?.querySelectorAll("tbody tr") ?? [])].map((r) => [...r.querySelectorAll("td")].slice(1, 4).map((c) => c.textContent?.trim()));
    expect(rows).toEqual([
      ["GITHUB_TOKEN", "GITHUB_TOKEN", "••••••••"],
      ["work-openai", "OPENAI_API_KEY", "••••••••"],
      ["personal-openai", "OPENAI_API_KEY", "Value missing"]
    ]);
    // Used by: a count, the names in its tooltip.
    const used = el.shadowRoot?.querySelectorAll("td.used");
    expect([...(used ?? [])].map((c) => [c.textContent?.trim(), c.getAttribute("title")])).toEqual([
      ["1", "claude-a3f9c1"],
      ["2", "claude-a3f9c1, codex-7be210"],
      ["—", null]
    ]);
    expect(kitButton(el.shadowRoot, "Add secret")).toBeTruthy();
    expect(kitButton(el.shadowRoot, "Import .env file")).toBeTruthy();
  });

  it("environment_shows_values_and_counts_variables", async () => {
    const el = await mount("nsb-environment");
    expect(ipc.calls).toContainEqual(["storeList", "env"]);
    expect(q(el, ".sub")?.textContent).toBe("2 variables · 1 default");
    expect(text(el)).toContain("https://staging.internal");
    expect(text(el)).not.toContain("Type");
    expect(kitButton(el.shadowRoot, "Add variable")).toBeTruthy();
  });

  it("empty_store_says_what_to_do", async () => {
    ipc.calls = [];
    const el = document.createElement("nsb-secrets") as El;
    ipc.entries = { secret: [], env: [] };
    document.body.append(el);
    await settle(el);
    expect(text(el)).toContain("No secrets yet. Add one here and choose it for a sandbox, or make it a default for all.");
    expect(q(el, "table")).toBeNull();
  });
});

describe("store dialog", () => {
  it("add_secret_fields_and_variable_follows_the_name_until_edited", async () => {
    const el = await mount("nsb-secrets");
    kitButton(el.shadowRoot, "Add secret").click();
    await settle(el);
    const d = storeDialog(el);
    expect([d.dialog.open, d.dialog.heading]).toEqual([true, "Add secret"]);
    expect(d.field("value").type).toBe("password");
    expect(q<NsbSwitch>(d.host, "nsb-switch")?.checked).toBe(false);
    // Variable copies a valid Name while untouched…
    await type(el, d.field("name"), "OPENAI_API_KEY");
    expect(d.field("variable").value).toBe("OPENAI_API_KEY");
    // …starts empty for a Name that is no variable name…
    await type(el, d.field("name"), "work-openai");
    expect(d.field("variable").value).toBe("");
    // …and stops following once edited.
    await type(el, d.field("variable"), "OPENAI_API_KEY");
    await type(el, d.field("name"), "MY_KEY");
    expect(d.field("variable").value).toBe("OPENAI_API_KEY");
    await type(el, d.field("value"), TYPED_SECRET);
    q<NsbSwitch>(d.host, "nsb-switch")!.click();
    await settle(el);
    kitButton(d.dialog, "Add secret").click();
    await settle(el);
    expect(ipc.calls).toContainEqual(["storeSave", "secret", { id: null, name: "MY_KEY", variable: "OPENAI_API_KEY", value: TYPED_SECRET, default: true }]);
    expect(d.dialog.open).toBe(false);
    expect(d.field("value").value).toBe("");
    expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "MY_KEY added" });
    expect(text(el)).toContain("MY_KEY");
    expect(text(el)).not.toContain(TYPED_SECRET);
    expect(text(d.host)).not.toContain(TYPED_SECRET);
  });

  it("emits_the_saved_entry", async () => {
    const el = await mount("nsb-environment");
    const saved: StoreEntry[] = [];
    el.addEventListener("nsb-store-saved", (e) => saved.push((e as CustomEvent<{ entry: StoreEntry }>).detail.entry));
    kitButton(el.shadowRoot, "Add variable").click();
    await settle(el);
    const d = storeDialog(el);
    expect(d.field("value").type).toBe("text");
    await type(el, d.field("name"), "LOG_LEVEL");
    await type(el, d.field("value"), "debug");
    kitButton(d.dialog, "Add variable").click();
    await settle(el);
    expect(saved.map((s) => [s.name, s.variable, s.value])).toEqual([["LOG_LEVEL", "LOG_LEVEL", "debug"]]);
  });

  it("edit_secret_blank_keeps_the_value_and_a_refusal_stays_in_the_dialog", async () => {
    const el = await mount("nsb-secrets");
    q<HTMLElement>(el, 'nsb-icon-button[label="Edit work-openai"]')!.click();
    await settle(el);
    const d = storeDialog(el);
    expect([d.dialog.open, d.dialog.heading]).toEqual([true, "Edit work-openai"]);
    expect([d.field("name").value, d.field("variable").value, d.field("value").value, d.field("value").placeholder]).toEqual(["work-openai", "OPENAI_API_KEY", "", "Unchanged"]);
    // Editing the Name does not move Variable.
    await type(el, d.field("name"), "work-openai-2");
    expect(d.field("variable").value).toBe("OPENAI_API_KEY");
    ipc.saveError = { code: "Conflict", message: "work-openai-2 exists" };
    kitButton(d.dialog, "Save").click();
    await settle(el);
    expect(d.dialog.open).toBe(true);
    expect(d.dialog.querySelector('[role="alert"]')?.textContent).toContain("work-openai-2 exists");
    ipc.saveError = null;
    kitButton(d.dialog, "Save").click();
    await settle(el);
    expect(ipc.calls.at(-1)).toEqual(["storeSave", "secret", { id: "s2", name: "work-openai-2", variable: "OPENAI_API_KEY", value: null, default: false }]);
    expect(d.dialog.open).toBe(false);
    expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "work-openai-2 saved" });
  });

  it("save_stays_off_while_a_field_breaks_its_rule", async () => {
    const el = await mount("nsb-environment");
    kitButton(el.shadowRoot, "Add variable").click();
    await settle(el);
    const d = storeDialog(el);
    const add = kitButton(d.dialog, "Add variable");
    expect(add.hasAttribute("disabled")).toBe(true);
    await type(el, d.field("name"), "PATH");
    await type(el, d.field("value"), "/bin");
    expect(add.hasAttribute("disabled")).toBe(true); // PATH is reserved
    await type(el, d.field("variable"), "MY_PATH");
    expect(add.hasAttribute("disabled")).toBe(false);
  });
});

describe("default switch", () => {
  it("saves_at_once_and_reverts_with_a_notification_when_refused", async () => {
    const el = await mount("nsb-secrets");
    const sw = q<NsbSwitch>(el, 'nsb-switch[label="Default for work-openai"]')!;
    sw.click();
    await settle(el);
    expect(ipc.calls.at(-1)).toEqual(["storeSave", "secret", { id: "s2", name: "work-openai", variable: "OPENAI_API_KEY", value: null, default: true }]);
    expect(noticeStore.items).toEqual([]); // instant apply: no "saved" toast
    expect(q(el, ".sub")?.textContent).toBe("3 secrets · 2 default");
    // A second default for OPENAI_API_KEY is refused: notified, switched back.
    ipc.saveError = { code: "Conflict", message: "work-openai already sets OPENAI_API_KEY for all sandboxes; turn its default off first" };
    const other = q<NsbSwitch>(el, 'nsb-switch[label="Default for personal-openai"]')!;
    other.click();
    await settle(el);
    expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not make personal-openai a default" });
    expect(other.checked).toBe(false);
  });
});

describe("delete", () => {
  it("delete_in_use_names_the_sandboxes_in_the_danger_confirm", async () => {
    const el = await mount("nsb-secrets");
    q<HTMLElement>(el, 'nsb-icon-button[label="Delete work-openai"]')!.click();
    await settle(el);
    const d = q<NsbDialog>(el, "nsb-dialog.confirm")!;
    expect([d.open, d.heading, d.tone]).toEqual([true, "Delete work-openai?", "danger"]);
    expect(light(d)).toContain("Removes work-openai and its value in the encrypted secret store. claude-a3f9c1 and codex-7be210 use it and lose it when they are recreated.");
    kitButton(d, "Delete").click();
    await settle(el);
    expect(ipc.calls).toContainEqual(["storeDelete", "secret", ["s2"]]);
    expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "work-openai deleted" });
    expect(light(q(el, "tbody"))).not.toContain("work-openai");
  });

  it("delete_unused_says_nothing_about_sandboxes", async () => {
    const el = await mount("nsb-environment");
    q<HTMLElement>(el, 'nsb-icon-button[label="Delete staging-api"]')!.click();
    await settle(el);
    expect(light(q(el, "nsb-dialog.confirm"))).toContain("Removes staging-api.");
    expect(light(q(el, "nsb-dialog.confirm"))).not.toContain("recreated");
  });

  it("bulk_delete_confirms_once_and_notifies_once", async () => {
    const el = await mount("nsb-secrets");
    el.picked = ["s1", "s2", "s3"];
    ipc.failDelete = "s3";
    await settle(el);
    kitButton(el.shadowRoot, "Delete").click();
    await settle(el);
    const d = q<NsbDialog>(el, "nsb-dialog.confirm")!;
    expect([d.open, d.heading]).toEqual([true, "Delete 3 secrets?"]);
    expect(light(d)).toContain("claude-a3f9c1 and codex-7be210 use them and lose them when they are recreated.");
    kitButton(d, "Delete").click();
    await vi.waitFor(() => expect(noticeStore.items.length).toBe(1));
    expect(noticeStore.items[0]).toMatchObject({ tone: "warning", title: "2 secrets removed, 1 failed" });
    expect(ipc.calls.filter((c) => c[0] === "storeDelete")).toEqual([
      ["storeDelete", "secret", ["s1"]],
      ["storeDelete", "secret", ["s2"]],
      ["storeDelete", "secret", ["s3"]]
    ]);
    ipc.failDelete = "";
  });
});

describe("helpers", () => {
  it("summary_and_delete_body", () => {
    expect(page.storeSummary("env", VARS)).toBe("2 variables · 1 default");
    expect(page.storeSummary("secret", [SECRETS[0]])).toBe("1 secret · 1 default");
    expect(page.deleteBody("env", [VARS[0]], "encrypted secret store")).toBe("Removes NODE_ENV.");
    expect(page.deleteBody("secret", [SECRETS[0]], "encrypted secret store")).toBe(
      "Removes GITHUB_TOKEN and its value in the encrypted secret store. claude-a3f9c1 uses it and loses it when it is recreated."
    );
  });
});
