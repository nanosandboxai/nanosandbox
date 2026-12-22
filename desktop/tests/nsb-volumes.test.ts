import { afterEach, describe, expect, it, vi } from "vitest";
import type { NsbDialog } from "@nanosandbox/ui/dialog";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { SandboxRow } from "../src/ipc/bindings/SandboxRow";
import type { VolumeRow } from "../src/ipc/bindings/VolumeRow";

const VOLUMES: VolumeRow[] = [
  { name: "pg-data", backing: "disk-image · ext4", host_path: "/v/pg.img", used_bytes: 1.8 * 1024 ** 3, quota_bytes: 10 * 1024 ** 3, mounted_in: ["pg-test:/var/lib/postgresql"] },
  { name: "scratch", backing: "dir", host_path: "/v/scratch", used_bytes: 12 * 1024 ** 2, quota_bytes: null, mounted_in: [] }
];

const OLD_HELPER =
  "The running runtime helper is older than this app and can't manage volumes without a sandbox. Restart the runtime helper to update it.";

const ipc = vi.hoisted(() => ({
  calls: [] as unknown[][],
  rows: [] as VolumeRow[],
  listError: null as unknown,
  createError: null as unknown,
  removeError: null as unknown,
  /** Resolves a held volume_list / volume_create. */
  gate: null as Promise<void> | null,
  picked: null as string | null
}));

vi.mock("@tauri-apps/plugin-dialog", () => ({
  open: async (o: unknown) => {
    ipc.calls.push(["pickFolder", o]);
    return ipc.picked;
  }
}));

vi.mock("../src/ipc/client", async (importOriginal) => {
  const real = await importOriginal<typeof import("../src/ipc/client")>();
  return {
    ...real,
    volumeList: async () => {
      ipc.calls.push(["volumeList"]);
      if (ipc.gate) await ipc.gate;
      if (ipc.listError) throw ipc.listError;
      return ipc.rows;
    },
    volumeCreate: async (name: string, quota: number | null, dir: string | null) => {
      ipc.calls.push(["volumeCreate", name, quota, dir]);
      if (ipc.gate) await ipc.gate;
      if (ipc.createError) throw ipc.createError;
      const row: VolumeRow = { name, backing: "dir", host_path: dir ?? `/v/${name}`, used_bytes: 0, quota_bytes: null, mounted_in: [] };
      ipc.rows = [...ipc.rows, row];
      return row;
    },
    volumeRemove: async (name: string) => {
      ipc.calls.push(["volumeRemove", name]);
      if (ipc.removeError) throw ipc.removeError;
      ipc.rows = ipc.rows.filter((r) => r.name !== name);
    },
    volumeBrowse: async (name: string) => {
      ipc.calls.push(["volumeBrowse", name]);
    }
  };
});

const lib = await import("../src/components/nsb-volumes");
const drawerLib = await import("../src/drawer");
const { noticeStore } = await import("../src/notices");
type El = InstanceType<typeof lib.NsbVolumes>;

const ALL = ["lifecycle", "volumes", "host_volumes"];

async function settle(el: El): Promise<void> {
  for (let i = 0; i < 3; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

const text = (el: Element) => (el.shadowRoot?.textContent ?? "").replace(/\s+/g, " ").trim();
const q = <T extends Element>(el: El, sel: string) => el.shadowRoot?.querySelector<T>(sel) ?? null;
const createDialog = (el: El) => q<NsbDialog>(el, "nsb-dialog.create");
// Remove and bulk delete share one danger dialog.
const removeDialog = (el: El) => q<NsbDialog>(el, "nsb-dialog.confirm");

function sandbox(name: string, state: SandboxRow["state"]): SandboxRow {
  return { name, image: "img", agent: null, model: null, state, overdue: false, saving_bytes: null, exit_code: null, ports: [], project: null, branch: null, started_at_ms: 0, labels: {} };
}

function reset(rows: VolumeRow[] = VOLUMES): void {
  ipc.calls = [];
  ipc.rows = rows;
  ipc.listError = null;
  ipc.createError = null;
  ipc.removeError = null;
  ipc.gate = null;
  ipc.picked = null;
}

async function mount(rows: VolumeRow[] = VOLUMES, caps: string[] = ALL): Promise<El> {
  reset(rows);
  const el = document.createElement("nsb-volumes");
  el.capabilities = caps;
  document.body.append(el);
  await settle(el);
  return el;
}

/** The kit button in `el`'s shadow root whose text is `label`. */
function kitButton(root: ParentNode | null | undefined, label: string): HTMLElement {
  const b = [...(root?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((x) => x.textContent?.trim() === label);
  if (!b) throw new Error(`no nsb-button ${label}`);
  return b;
}

/** Type `value` into the Create dialog's name field. */
async function typeName(el: El, value: string): Promise<NsbTextField> {
  const field = createDialog(el)?.querySelector<NsbTextField>("nsb-text-field");
  if (!field) throw new Error("no name field");
  field.value = value;
  field.dispatchEvent(new CustomEvent("input", { detail: { value } }));
  await settle(el);
  return field;
}

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  vi.useRealTimers();
});

describe("nsb-volumes page states", () => {
  it("shows_skeleton_rows_only_when_the_first_read_is_slow", async () => {
    vi.useFakeTimers();
    reset();
    let open = (): void => undefined;
    ipc.gate = new Promise<void>((r) => (open = r));
    const el = document.createElement("nsb-volumes");
    el.capabilities = ALL;
    document.body.append(el);
    await el.updateComplete;
    expect(q(el, "nsb-skeleton")).toBeNull();
    expect(q(el, ".sub")).toBeNull();
    await vi.advanceTimersByTimeAsync(lib.SKELETON_DELAY_MS + 10);
    await el.updateComplete;
    expect(q(el, ".skel")?.getAttribute("aria-busy")).toBe("true");
    expect(el.shadowRoot?.querySelectorAll(".skel nsb-skeleton").length).toBe(12);
    open();
    await vi.advanceTimersByTimeAsync(0);
    await el.updateComplete;
    expect(q(el, "nsb-skeleton")).toBeNull();
    expect(q(el, "table")).not.toBeNull();
  });

  it("renders_the_table_with_icon_actions_and_the_count_after_a_read", async () => {
    const el = await mount();
    const head = [...(el.shadowRoot?.querySelectorAll("th") ?? [])].map((t) => t.textContent);
    expect(head).toEqual(["", "Name", "Backing", "Size / quota", "Mounted in", ""]);
    expect(q(el, ".sub")?.textContent).toBe("2 volumes · 1.8 GB");
    const actions = [...(el.shadowRoot?.querySelectorAll("tbody nsb-icon-button") ?? [])].map((b) => b.getAttribute("label"));
    expect(actions).toEqual(["Browse pg-data", "Remove pg-data", "Browse scratch", "Remove scratch"]);
    expect(el.shadowRoot?.querySelectorAll("tbody nsb-icon-button svg").length).toBe(4);
    expect(q(el, "nsb-banner")).toBeNull();
    // No inline form, ever.
    expect(q(el, "form")).toBeNull();
    expect(kitButton(el.shadowRoot, "Create volume")).not.toBeNull();
  });

  it("shows_the_empty_state_with_create_volume", async () => {
    const el = await mount([]);
    expect(text(el)).toContain("No volumes yet");
    expect(text(el)).toContain("A volume is a named folder");
    expect(q(el, ".sub")?.textContent).toBe("0 volumes · 0 MB");
    expect(q(el, "table")).toBeNull();
    expect(q(el, "nsb-banner")).toBeNull();
    kitButton(q(el, ".blank"), "Create volume").click();
    await settle(el);
    expect(createDialog(el)?.open).toBe(true);
  });

  it("a_failed_read_is_an_error_banner_with_retry_and_no_count", async () => {
    reset();
    ipc.listError = { code: "Internal", message: "helper.sock: connection refused" };
    const el = document.createElement("nsb-volumes");
    el.capabilities = ALL;
    document.body.append(el);
    await settle(el);
    const banner = q<HTMLElement & { tone: string }>(el, "nsb-banner");
    expect(banner?.tone).toBe("error");
    expect(banner?.textContent).toContain("Could not load volumes. helper.sock: connection refused");
    expect(q(el, ".sub")).toBeNull();
    expect(text(el)).not.toContain("No volumes yet");

    ipc.listError = null;
    kitButton(banner, "Retry").click();
    await settle(el);
    expect(q(el, "nsb-banner")).toBeNull();
    expect(q(el, ".sub")?.textContent).toBe("2 volumes · 1.8 GB");
  });

  it("an_older_helper_is_a_warning_banner_with_retry", async () => {
    reset();
    ipc.listError = { code: "Conflict", message: OLD_HELPER };
    const el = document.createElement("nsb-volumes");
    el.capabilities = ALL;
    document.body.append(el);
    await settle(el);
    const banner = q<HTMLElement & { tone: string }>(el, "nsb-banner");
    expect(banner?.tone).toBe("warning");
    expect(banner?.textContent).toContain("Restart the runtime helper to update it.");
    expect(kitButton(banner, "Retry")).not.toBeNull();
    expect(lib.isOldHelper({ code: "Conflict", message: OLD_HELPER })).toBe(true);
    expect(lib.isOldHelper({ code: "Internal", message: OLD_HELPER })).toBe(false);
  });

  it("says_when_the_runtime_has_no_volumes_capability", async () => {
    const el = await mount(VOLUMES, ["lifecycle"]);
    expect(text(el)).toContain("does not advertise the volumes capability");
    expect(ipc.calls.some((c) => c[0] === "volumeList")).toBe(false);
  });

  it("reloads_mounted_in_when_the_sandboxes_change", async () => {
    const el = await mount();
    el.sandboxes = [sandbox("pg-test", "running")];
    await settle(el);
    ipc.calls = [];
    // The same list again: nothing to reload.
    el.sandboxes = [sandbox("pg-test", "running")];
    await settle(el);
    expect(ipc.calls).toEqual([]);
    el.sandboxes = [sandbox("pg-test", "stopped")];
    await settle(el);
    expect(ipc.calls).toEqual([["volumeList"]]);
  });
});

describe("Create volume dialog", () => {
  it("validates_the_name_as_typed_and_catches_duplicates", async () => {
    const el = await mount();
    kitButton(el.shadowRoot, "Create volume").click();
    await settle(el);
    expect(createDialog(el)?.open).toBe(true);
    // Set directly (typing never lets "/" in: the name kind).
    const field = await typeName(el, "../etc");
    expect(field.error).toBe("Letters, digits, . _ - only");
    await typeName(el, "..etc");
    expect(field.error).toBe("Start with a letter or digit");
    await typeName(el, "scratch");
    expect(field.error).toBe("A volume named scratch already exists");
    kitButton(createDialog(el), "Create").click();
    await settle(el);
    expect(ipc.calls.some((c) => c[0] === "volumeCreate")).toBe(false);
    // A fresh form: an empty name is only flagged once Create is pressed.
    el.openCreate();
    await settle(el);
    expect(field.error).toBe("");
    await el.submitCreate();
    await settle(el);
    expect(field.error).toBe("Type a volume name");
    expect(ipc.calls.some((c) => c[0] === "volumeCreate")).toBe(false);
  });

  it("creates_a_managed_volume_closes_reloads_and_toasts", async () => {
    const el = await mount();
    el.openCreate();
    await settle(el);
    await typeName(el, "cache");
    ipc.calls = [];
    kitButton(createDialog(el), "Create").click();
    await settle(el);
    expect(ipc.calls).toEqual([["volumeCreate", "cache", null, null], ["volumeList"]]);
    expect(createDialog(el)?.open).toBe(false);
    expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Volume cache created", detail: "Managed by Nanosandbox" });
    expect(text(el)).toContain("cache");
    expect(q(el, ".sub")?.textContent).toBe("3 volumes · 1.8 GB");
  });

  it("existing_folder_sends_the_chosen_folder", async () => {
    const el = await mount();
    el.openCreate();
    await settle(el);
    await typeName(el, "data");
    const seg = createDialog(el)?.querySelector("nsb-segmented");
    seg?.dispatchEvent(new CustomEvent("change", { detail: { value: "external" } }));
    await settle(el);
    // No folder yet: asked for, nothing sent.
    await el.submitCreate();
    await settle(el);
    expect(createDialog(el)?.querySelector('[role="alert"]')?.textContent).toBe("Choose the folder that backs the volume");
    expect(ipc.calls.some((c) => c[0] === "volumeCreate")).toBe(false);

    ipc.picked = "/Users/me/data";
    kitButton(createDialog(el), "Choose folder").click();
    await settle(el);
    expect(ipc.calls.find((c) => c[0] === "pickFolder")?.[1]).toMatchObject({ directory: true, multiple: false });
    const fields = [...(createDialog(el)?.querySelectorAll<NsbTextField>("nsb-text-field") ?? [])];
    const folder = fields.find((f) => f.readonly);
    expect(folder?.value).toBe("/Users/me/data");
    await el.submitCreate();
    await settle(el);
    expect(ipc.calls).toContainEqual(["volumeCreate", "data", null, "/Users/me/data"]);
  });

  it("shows_quota_disabled_as_not_supported", async () => {
    const el = await mount();
    el.openCreate();
    await settle(el);
    const quota = createDialog(el)?.querySelector<NsbTextField>('nsb-text-field[type="number"]');
    expect(quota?.disabled).toBe(true);
    expect(createDialog(el)?.querySelector('nsb-row[label="Quota"]')?.getAttribute("help")).toBe("Not supported in this build");
  });

  it("guards_against_a_double_submit_while_busy", async () => {
    const el = await mount();
    el.openCreate();
    await settle(el);
    await typeName(el, "cache");
    let open = (): void => undefined;
    ipc.gate = new Promise<void>((r) => (open = r));
    const first = el.submitCreate();
    await settle(el);
    expect(el.createBusy).toBe(true);
    expect(kitButton(createDialog(el), "Create").hasAttribute("loading")).toBe(true);
    expect(createDialog(el)?.persistent).toBe(true);
    await el.submitCreate();
    expect(ipc.calls.filter((c) => c[0] === "volumeCreate")).toHaveLength(1);
    // No folder picker while the create runs, and a remove is not blocked by it.
    await el.chooseFolder();
    expect(ipc.calls.some((c) => c[0] === "pickFolder")).toBe(false);
    expect(el.confirmRun.busy).toBeNull();
    open();
    await first;
    await settle(el);
    expect(el.createBusy).toBe(false);
  });

  it("keeps_server_errors_in_the_dialog", async () => {
    const el = await mount();
    el.openCreate();
    await settle(el);
    await typeName(el, "half");
    ipc.createError = { code: "Conflict", message: "an incomplete volume 'half' exists; remove it" };
    await el.submitCreate();
    await settle(el);
    expect(createDialog(el)?.open).toBe(true);
    expect(createDialog(el)?.querySelector('[role="alert"]')?.textContent).toBe("An incomplete volume 'half' exists; remove it.");
    expect(q(el, "nsb-banner")).toBeNull();
    expect(noticeStore.items).toEqual([]);
  });
});

describe("Remove volume dialog", () => {
  it("confirms_in_a_danger_dialog_then_removes", async () => {
    const el = await mount();
    q<HTMLElement>(el, 'nsb-icon-button[label="Remove scratch"]')?.click();
    await settle(el);
    const d = removeDialog(el);
    expect([d?.open, d?.heading, d?.tone]).toEqual([true, "Remove volume scratch?", "danger"]);
    expect(ipc.calls.some((c) => c[0] === "volumeRemove")).toBe(false);
    kitButton(d, "Remove").click();
    await settle(el);
    expect(ipc.calls).toContainEqual(["volumeRemove", "scratch"]);
    expect(d?.open).toBe(false);
    expect(text(el)).not.toContain("scratch");
  });

  it("shows_the_mounted_by_a_running_sandbox_refusal_in_the_dialog", async () => {
    const el = await mount();
    ipc.removeError = { code: "Conflict", message: "volume 'pg-data' is mounted by running sandbox(es): pg-test; stop them first" };
    el.requestRemove(VOLUMES[0]);
    await settle(el);
    expect(removeDialog(el)?.textContent).toContain("It is mounted in pg-test:/var/lib/postgresql.");
    await el.confirmed();
    await settle(el);
    expect(removeDialog(el)?.open).toBe(true);
    expect(removeDialog(el)?.querySelector('[role="alert"]')?.textContent).toContain("mounted by running sandbox(es): pg-test");
  });

  it("browse_reveals_the_backing_directory", async () => {
    const el = await mount();
    q<HTMLElement>(el, 'nsb-icon-button[label="Browse scratch"]')?.click();
    await settle(el);
    expect(ipc.calls).toContainEqual(["volumeBrowse", "scratch"]);
  });
});

describe("volume helpers", () => {
  it("names_and_summary", () => {
    expect(lib.validVolumeName("npm-cache")).toBe(true);
    expect(lib.validVolumeName("..")).toBe(false);
    expect(lib.volumeNameError("", VOLUMES)).toBe("Type a volume name");
    expect(lib.volumeNameError("pg-data", VOLUMES)).toBe("A volume named pg-data already exists");
    expect(lib.volumeNameError("new", VOLUMES)).toBe("");
    expect(drawerLib.volumeSummary(VOLUMES.slice(1))).toBe("1 volume · 12 MB");
    expect(drawerLib.volumeSummary(VOLUMES)).toBe("2 volumes · 1.8 GB");
  });
});

describe("bulk delete", () => {
  it("skips_a_volume_a_running_sandbox_mounts_and_removes_the_rest", async () => {
    const el = await mount();
    el.sandboxes = [sandbox("pg-test", "running")];
    noticeStore.reset();
    await settle(el);
    expect(lib.runningMounts(VOLUMES[0], el.sandboxes)).toEqual(["pg-test"]);
    expect(lib.runningMounts(VOLUMES[0], [sandbox("pg-test", "stopped")])).toEqual([]);
    // Only pg-data ticked: nothing to delete, nothing asked.
    el.picked = ["pg-data"];
    await settle(el);
    kitButton(el.shadowRoot, "Delete").click();
    await settle(el);
    expect(q<NsbDialog>(el, "nsb-dialog.confirm")?.open).toBe(false);
    expect([noticeStore.items[0]?.tone, noticeStore.items[0]?.title, noticeStore.items[0]?.detail]).toEqual([
      "info",
      "No volumes to delete",
      "Skipped: pg-data (mounted in running pg-test)."
    ]);
    // Both: the confirm names what goes and what is skipped.
    el.picked = ["pg-data", "scratch"];
    await settle(el);
    kitButton(el.shadowRoot, "Delete").click();
    await settle(el);
    const d = q<NsbDialog>(el, "nsb-dialog.confirm");
    expect([d?.open, d?.heading, d?.tone]).toEqual([true, "Delete 1 volume?", "danger"]);
    expect(d?.textContent).toContain("Removes scratch and the data it owns");
    expect(d?.textContent).toContain("Skipped: pg-data (mounted in running pg-test).");
    kitButton(d, "Delete").click();
    await vi.waitFor(() => expect(noticeStore.items[0]?.title).toBe("1 volume removed, 1 skipped"));
    expect(ipc.calls.filter((c) => c[0] === "volumeRemove")).toEqual([["volumeRemove", "scratch"]]);
    await settle(el);
    expect(el.picked).toEqual([]);
    expect([...(el.shadowRoot?.querySelectorAll("tbody td:nth-child(2) b") ?? [])].map((b) => b.textContent)).toEqual(["pg-data"]);
  });
});
