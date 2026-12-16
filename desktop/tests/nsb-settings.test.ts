import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentOption } from "../src/ipc/bindings/AgentOption";
import type { Settings } from "../src/ipc/bindings/Settings";
import type { SettingsSnapshot } from "../src/ipc/bindings/SettingsSnapshot";
import type { RuntimeInfo } from "../src/ipc/bindings/RuntimeInfo";
import { bootstrapFixture } from "./fixtures";
import { clearIpc, ipcCalls, savedSettings, settingsView, stubIpc } from "./support/ipc";
import "../src/components/nsb-settings";
import type { NsbSettings } from "../src/components/nsb-settings";
import { SOURCE_LABEL, lastRestartText, pathRows, runtimeFolderText, sourceLabel } from "../src/components/nsb-settings-storage";
import { defaultSettings, loadSettings, resetSettingsForTests, settings } from "../src/settings";
import { SECTIONS, findSettings, isSection, visibleSections, type SettingsSection } from "../src/settings-search";
import { ICONS } from "../src/components/icons";
import type { NsbRow } from "@nanosandbox/ui/row";
import type { NsbSelect } from "@nanosandbox/ui/select";
import type { NsbTextField } from "@nanosandbox/ui/text-field";
import type { NsbCard } from "@nanosandbox/ui/card";
import { noticeStore } from "../src/notices";

type El = InstanceType<typeof NsbSettings>;

const SNAP: SettingsSnapshot = {
  app_version: "0.3.0",
  platform: "macos",
  runtime: bootstrapFixture({ capabilities: ["lifecycle", "secrets"], source: "SpawnedBundled" }).runtime,
  runtime_error: null,
  nanosb_home: "/Users/me/.nanosandbox",
  desktop_dir: "/Users/me/.nanosandbox/desktop",
  workspace_file: "/Users/me/.nanosandbox/desktop/workspace.json",
  recent_file: "/Users/me/.nanosandbox/desktop/recent.json",
  settings_file: "/Users/me/.nanosandbox/desktop/settings.json",
  logs_dir: "/Users/me/.nanosandbox/sandboxes",
  license: "Apache-2.0",
  repository: "https://github.com/nanosandboxai/nanosandbox",
  docs: "https://nanosandboxai.github.io"
};

const agentOpt = (name: string, label: string, models: string[]): AgentOption => ({
  name,
  label,
  provider: null,
  providers: [],
  models,
  default_model: models[0] ?? null,
  cpus: 2,
  memory_mb: 2048,
  interactive_sign_in: true
});

const CATALOG = [agentOpt("claude", "Claude Code", ["claude-opus-4", "claude-sonnet-4-5"]), agentOpt("codex", "Codex", ["gpt-5"])];

interface Backend {
  snap: SettingsSnapshot | null;
  info: RuntimeInfo | null;
  /** `runtime_info`'s `fresh` argument, per call. */
  infoFresh: unknown[];
  runtimeCalls: string[];
  settings: Settings;
  patches: unknown[];
  revealed: string[];
  opened: string[];
  revealError: unknown;
  setError: unknown;
}

function backend(over: Partial<Backend> = {}): Backend {
  const b: Backend = { snap: SNAP, info: null, infoFresh: [], runtimeCalls: [], settings: defaultSettings(), patches: [], revealed: [], opened: [], revealError: null, setError: null, ...over };
  stubIpc({
    settings_snapshot: () => {
      if (!b.snap) throw { code: "RuntimeUnavailable", message: "no helper" };
      return b.snap;
    },
    settings_reveal: (a) => {
      b.revealed.push(String(a.which));
      if (b.revealError) throw b.revealError;
      return null;
    },
    settings_get: () => settingsView(b.settings),
    runtime_info: (args) => {
      b.infoFresh.push(args.fresh);
      if (!b.info) throw { code: "Unsupported", message: "runtime_info is not stubbed" };
      return b.info;
    },
    runtime_restart: () => {
      b.runtimeCalls.push("restart");
      return SNAP.runtime;
    },
    runtime_repair: () => {
      b.runtimeCalls.push("repair");
      return SNAP.runtime;
    },
    runtime_log_open: () => {
      b.runtimeCalls.push("log");
      if (b.info?.helper_log === "missing") throw { code: "NotFound", message: "the runtime has not written a log yet" };
      return null;
    },
    settings_set: (a) => {
      b.patches.push(a.patch);
      if (b.setError) throw b.setError;
      const p = a.patch as { defaults?: Partial<Settings["defaults"]> | null; appearance?: Partial<Settings["appearance"]>; shortcuts?: Settings["shortcuts"] | null };
      b.settings = {
        ...b.settings,
        defaults: p.defaults === null ? defaultSettings().defaults : { ...b.settings.defaults, ...(p.defaults ?? {}) },
        appearance: { ...b.settings.appearance, ...(p.appearance ?? {}) },
        // Like the app: `shortcuts` replaces the whole map.
        shortcuts: p.shortcuts === undefined ? b.settings.shortcuts : (p.shortcuts ?? {})
      };
      return savedSettings(b.settings);
    },
    agents_catalog: () => CATALOG,
    "plugin:opener|open_url": (a) => {
      b.opened.push(String(a.url));
      return null;
    }
  });
  return b;
}

async function settle(el: Element & { updateComplete: Promise<boolean> }): Promise<void> {
  for (let i = 0; i < 3; i++) {
    await new Promise((r) => setTimeout(r, 0));
    await el.updateComplete;
  }
}

async function mount(section: string | null = null): Promise<El> {
  try {
    if (section) window.localStorage.setItem("nsb.settings.section", section);
    else window.localStorage.removeItem("nsb.settings.section");
  } catch (err) {
    console.warn(String(err));
  }
  const el = document.createElement("nsb-settings") as El;
  document.body.append(el);
  await vi.waitFor(() => expect(el.snap !== null || el.error !== null).toBe(true));
  await settle(el);
  return el;
}

/** The visible section element. */
function page(el: El): HTMLElement & { updateComplete: Promise<boolean> } {
  const p = el.shadowRoot?.querySelector<HTMLElement & { updateComplete: Promise<boolean> }>(".content > :last-child");
  if (!p) throw new Error("no section");
  return p;
}

const text = (node: Element | ShadowRoot | null | undefined) => (node?.textContent ?? "").replace(/\s+/g, " ").trim();
const card = (el: El, name: string) => page(el).shadowRoot?.querySelector<NsbCard>(`nsb-card[aria-label="${name}"]`);
/** An `nsb-row` as "label value": its label and its slotted controls' text. */
const rowText = (r: NsbRow) => [r.label, ...[...r.children].filter((c) => c.slot === "").map((c) => text(c))].join(" ").trim();
/** A card's rows as "label value" strings. */
const rows = (node: Element | null | undefined) => [...(node?.querySelectorAll<NsbRow>("nsb-row") ?? [])].map(rowText);
const navItems = (el: El) => [...(el.shadowRoot?.querySelectorAll("nsb-nav-item") ?? [])].map((b) => text(b));
/** The page head (`nsb-section`) title. */
const heading = (el: El) => page(el).shadowRoot?.querySelector("nsb-section")?.heading;
/** Fire a kit control's typed `change`, as the control does when the user settles a value. */
function change<T>(target: Element | null | undefined, detail: T): void {
  if (!target) throw new Error("no control");
  target.dispatchEvent(new CustomEvent<T>("change", { detail, bubbles: true, composed: true }));
}

afterEach(() => {
  document.body.innerHTML = "";
  noticeStore.reset();
  clearIpc();
  resetSettingsForTests();
});

describe("settings search", () => {
  it("filters_sections_and_finds_rows", () => {
    expect(visibleSections("").map((s) => s.key)).toEqual(SECTIONS.map((s) => s.key));
    expect(visibleSections("scroll").map((s) => s.key)).toEqual(["terminal"]);
    expect(findSettings("socket").map((e) => [e.section, e.label])).toEqual([["storage", "Helper socket"]]);
    expect(findSettings("licen").map((e) => e.label)).toEqual(["Licence"]);
    expect(findSettings("  ")).toEqual([]);
    expect(visibleSections("zzz")).toEqual([]);
  });
});

describe("nsb-settings", () => {
  it("shows_the_variant_a_sub_navigation", async () => {
    backend();
    const el = await mount();
    const list = el.shadowRoot?.querySelector("nsb-nav-list");
    expect(list?.label).toBe("Settings sections");
    expect(list?.variant).toBe("sidebar");
    const groups = [...(list?.querySelectorAll("[data-group]") ?? [])].map((g) => text(g));
    expect(groups).toEqual([...new Set(SECTIONS.map((s) => s.group))]);
    expect(navItems(el)).toEqual(SECTIONS.map((s) => s.title));
    const current = [...(el.shadowRoot?.querySelectorAll("nsb-nav-item") ?? [])].filter((i) => i.current);
    expect(current.map((i) => i.value)).toEqual(["defaults"]);
    await current[0]?.updateComplete;
    expect(current[0]?.shadowRoot?.querySelector("button")?.getAttribute("aria-current")).toBe("page");
    expect(heading(el)).toBe("Sandboxes");
  });

  it("nav_uses_rail_style_icons_not_coloured_tiles", async () => {
    backend();
    const el = await mount();
    const items = [...(el.shadowRoot?.querySelectorAll("nsb-nav-item") ?? [])];
    expect(items).toHaveLength(SECTIONS.length);
    expect(el.shadowRoot?.querySelector("nsb-nav-list .ic, nsb-nav-list [style]")).toBeNull();
    const icons = items.map((b) => b.querySelector('svg[slot="icon"].icon'));
    expect(icons.every((i) => i?.getAttribute("viewBox") === "0 0 24 24" && i.getAttribute("aria-hidden") === "true")).toBe(true);
    expect(SECTIONS.map((s) => s.icon)).toEqual(["box", "key", "disk", "terminal", "keyboard", "info"]);
    // The same stroke geometry as the rail's (shared ICONS).
    const probe = document.createElement("div");
    probe.innerHTML = `<svg>${ICONS.key.strings.join("")}</svg>`;
    expect(icons[1]?.innerHTML.replace(/<!--[^]*?-->/g, "")).toBe(probe.querySelector("svg")?.innerHTML);
    // 18 px, stroke 1.6; the kit item mutes it when idle and gives the current one the accent and the indicator.
    const css = (el.constructor as unknown as { styles: { cssText: string } }).styles.cssText;
    expect(css).toMatch(/svg\.icon \{[^}]*width: 18px;[^}]*stroke-width: 1\.6;/);
    const item = customElements.get("nsb-nav-item") as unknown as { styles: { cssText: string }[] };
    const kit = item.styles.map((x) => x.cssText).join("");
    expect(kit).toMatch(/::slotted\(\[slot="icon"\]\) \{[^}]*color: var\(--_text-muted\);/);
    expect(kit).toMatch(/:host\(\[current\]\) ::slotted\(\[slot="icon"\]\) \{\s*color: var\(--_accent\);/);
  });

  it("environment_is_a_page_not_a_section", async () => {
    backend();
    expect(SECTIONS.map((s) => s.title)).not.toContain("Environment");
    expect(isSection("env")).toBe(false);
    // The login-shell import is found under Provider keys; nothing points at a removed section.
    expect(findSettings("login shell").map((e) => [e.section, e.label])).toEqual([
      ["keys", "From your login shell"],
      ["keys", "Import from login shell"]
    ]);
    expect(findSettings("resolution order")).toEqual([]);
    // A remembered "env" (the old section) opens Sandboxes.
    const el = await mount("env");
    expect(el.section).toBe("defaults");
  });

  it("sandboxes_is_the_renamed_defaults_section", async () => {
    backend();
    expect(SECTIONS[0]).toMatchObject({ key: "defaults", title: "Sandboxes" });
    expect(findSettings("sandbox defaults").map((e) => e.section)).toContain("defaults");
    // A remembered "defaults" (the old id) still opens it.
    const el = await mount("defaults");
    expect(el.section).toBe("defaults");
    expect(heading(el)).toBe("Sandboxes");
    expect(page(el).getAttribute("aria-label") ?? el.shadowRoot?.querySelector(".content")?.getAttribute("aria-label")).toBe("Sandboxes");
  });

  // Row rule: every line is an nsb-row — label (+ help under it) on the left, controls at the right end.
  it.each(SECTIONS.map((s) => s.key))("every_row_has_label_left_and_control_right_in_%s", async (key: SettingsSection) => {
    backend();
    await loadSettings();
    const el = await mount(key);
    await settle(page(el));
    const root = page(el).shadowRoot;
    const all = [...(root?.querySelectorAll<NsbRow>("nsb-row") ?? [])];
    if (key !== "keys") expect(all.length).toBeGreaterThan(0);
    expect(root?.querySelector(".row, .lab, .val, .help")).toBeNull();
    for (const row of all) {
      await row.updateComplete;
      expect(row.label).not.toBe("");
      const shadow = row.shadowRoot;
      expect([...(shadow?.querySelector(".row")?.children ?? [])].map((c) => c.className)).toEqual(["lab", "ctl"]);
      expect(shadow?.querySelector(".lab .label")).not.toBeNull();
      // Help (attribute or the `help` slot) sits under the label, never among the controls.
      expect(shadow?.querySelector('.lab .help slot[name="help"]')).not.toBeNull();
      expect(shadow?.querySelector('.ctl slot[name="help"], .ctl .help')).toBeNull();
      expect([...row.children].every((c) => c.slot === "" || c.slot === "label" || c.slot === "help")).toBe(true);
    }
  });

  it("remembers_the_selected_section", async () => {
    backend();
    const el = await mount();
    [...(el.shadowRoot?.querySelectorAll("nsb-nav-item") ?? [])].find((b) => text(b).endsWith("About"))?.click();
    await settle(el);
    expect(heading(el)).toBe("About");
    el.remove();
    const again = await mount("about");
    expect(again.section).toBe("about");
    expect(window.localStorage.getItem("nsb.settings.section")).toBe("about");
  });

  it("find_a_setting_filters_jumps_and_highlights", async () => {
    backend();
    const el = await mount();
    const input = el.shadowRoot?.querySelector<NsbTextField>('nsb-text-field[label="Find a setting"]');
    if (!input) throw new Error("no filter");
    expect(input.type).toBe("search");
    const type = (value: string) => {
      input.value = value;
      input.dispatchEvent(new CustomEvent("input", { detail: { value }, bubbles: true, composed: true }));
    };
    type("socket");
    await vi.waitFor(() => expect(el.section).toBe("storage"));
    await settle(el);
    expect(navItems(el)).toEqual(["Runtime & storage"]);
    await settle(page(el));
    const mark = page(el).shadowRoot?.querySelector('nsb-row.hit [slot="label"] mark');
    expect(text(mark)).toBe("socket");
    // A change of the filter field never reads as picking a section.
    change(input, { value: "socket" });
    expect(el.section).toBe("storage");
    // A matched card heading marks only the matched text, in the kit card's heading slot.
    type("clean");
    await settle(el);
    await settle(page(el));
    const card = page(el).shadowRoot?.querySelector('nsb-card.hit[data-setting="Cleanup"]');
    expect(card).not.toBeNull();
    const heading = card?.querySelector('[slot="heading"]');
    expect(text(heading)).toBe("Cleanup");
    expect(text(heading?.querySelector("mark"))).toBe("Clean");
    type("nothing-matches");
    await settle(el);
    expect(text(el.shadowRoot?.querySelector('nsb-nav-list [role="status"]'))).toContain("No setting matches");
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, composed: true }));
    await settle(el);
    expect(el.query).toBe("");
    expect(navItems(el)).toEqual(SECTIONS.map((s) => s.title));
  });

  it("runtime_and_storage_show_the_helper_and_paths", async () => {
    backend();
    const el = await mount("storage");
    const rt = rows(card(el, "Runtime")).join(" | ");
    expect(rt).toContain("Version 0.3.0 · protocol 1.0.0");
    expect(rt).toContain(`Source ${SOURCE_LABEL.SpawnedBundled}`);
    expect(rt).toContain("/home/u/.nanosandbox/helper.sock");
    expect([...(card(el, "Runtime")?.querySelectorAll("nsb-chip") ?? [])].map((c) => text(c))).toEqual(["lifecycle", "secrets"]);
    expect(card(el, "Runtime")?.hint).toContain("On quit the app stops it only if it started it, no sandbox runs and nothing else is connected.");
    expect(pathRows(SNAP).map((r) => [r.label, r.reveal])).toEqual([
      ["NANOSB_HOME", "NanosbHome"],
      ["Desktop data", "DesktopData"],
      ["Sandbox logs", "Logs"]
    ]);
    expect(card(el, "Data location")?.querySelector<NsbRow>('nsb-row[data-setting="Desktop data"]')?.help).toBe("workspace.json, recent.json, settings.json");
  });

  it("runtime_card_shows_state_last_restart_and_controls", async () => {
    const restarted = new Date(2026, 11, 10, 14, 2).getTime();
    const b = backend({
      info: {
        state: { kind: "Running" },
        started_by_app: true,
        spawned: "SpawnedInstalled",
        last_restart_ms: restarted,
        helper_log: "/Users/me/.nanosandbox/logs/helper.log",
        can_repair: true,
        running_sandboxes: 2, other_clients: null, runtime_dir: null, runtime_dir_version: null
      }
    });
    const el = await mount("storage");
    const storage = page(el) as HTMLElement & { info: RuntimeInfo | null; updateComplete: Promise<boolean> };
    await vi.waitFor(() => expect(storage.info).not.toBeNull());
    await storage.updateComplete;
    const rt = rows(card(el, "Runtime"));
    expect(rt).toContain("State Running");
    expect(rt).toContain(`Source ${SOURCE_LABEL.SpawnedInstalled}`);
    expect(rt).toContain(`Runtime folder ${runtimeFolderText({ runtime_dir: null, runtime_dir_version: null })}`);
    expect(rt.find((r) => r.startsWith("Last restart"))).toBe(`Last restart ${lastRestartText(restarted)}`);
    const controls = card(el, "Runtime")?.querySelector<NsbRow>('nsb-row[data-setting="Controls"]');
    expect(controls?.help).toBe("Sandboxes keep running; their terminals reconnect.");
    const buttons = [...(controls?.querySelectorAll<HTMLElement & { disabled: boolean }>("nsb-button") ?? [])];
    expect(buttons.map((x) => text(x))).toEqual(["Restart runtime", "Repair installation", "Open helper log"]);
    const dialog = page(el).shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    expect(b.infoFresh.every((f) => f === false), "showing the card reuses the client count").toBe(true);
    // Two sandboxes run: Restart asks first, from a fresh client count.
    buttons[0].click();
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    expect(b.infoFresh.at(-1)).toBe(true);
    expect(text(dialog)).toContain("2 sandboxes are running. They keep running");
    dialog?.querySelector<HTMLElement>('nsb-button[data-close="confirm"]')?.click();
    await vi.waitFor(() => expect(b.runtimeCalls).toEqual(["restart"]));
    // Repair always asks; Cancel does nothing.
    buttons[1].click();
    await vi.waitFor(() => expect(dialog?.getAttribute("heading")).toBe("Repair the installation?"));
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    await storage.updateComplete;
    expect(b.runtimeCalls).toEqual(["restart"]);
    buttons[2].click();
    await vi.waitFor(() => expect(b.runtimeCalls).toEqual(["restart", "log"]));
    el.remove();
  });

  it("runtime_card_without_a_bundle_or_log", async () => {
    const b = backend({
      info: {
        state: { kind: "NeedsAttention", reason: "Runtime helper exited: bind failed.", log_line: null },
        started_by_app: false,
        spawned: null,
        last_restart_ms: null,
        helper_log: "missing",
        can_repair: false,
        running_sandboxes: 0, other_clients: 0, runtime_dir: null, runtime_dir_version: null
      }
    });
    const el = await mount("storage");
    const storage = page(el) as HTMLElement & { info: RuntimeInfo | null; updateComplete: Promise<boolean> };
    await vi.waitFor(() => expect(storage.info).not.toBeNull());
    await storage.updateComplete;
    const rt = rows(card(el, "Runtime"));
    expect(rt).toContain("State Needs attention");
    expect(card(el, "Runtime")?.querySelector<NsbRow>('nsb-row[data-setting="State"]')?.help).toBe("Runtime helper exited: bind failed.");
    expect(rt).toContain(`Source ${SOURCE_LABEL.Running}`);
    expect(rt).toContain("Last restart Not since the app started");
    const buttons = [...(card(el, "Runtime")?.querySelectorAll<HTMLElement & { disabled: boolean }>('nsb-row[data-setting="Controls"] nsb-button') ?? [])];
    expect(buttons[1].disabled).toBe(true);
    // Nothing runs: Restart runs at once.
    buttons[0].click();
    await vi.waitFor(() => expect(b.runtimeCalls).toEqual(["restart"]));
    buttons[2].click();
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not open the runtime log" }));
    el.remove();
  });

  it("a_double_click_on_restart_restarts_once", async () => {
    const info: RuntimeInfo = {
      state: { kind: "Running" },
      started_by_app: true,
      spawned: "SpawnedBundled",
      last_restart_ms: null,
      helper_log: "",
      can_repair: true,
      running_sandboxes: 0, other_clients: 0, runtime_dir: null, runtime_dir_version: null
    };
    const b = backend({ info });
    const el = await mount("storage");
    const storage = page(el) as HTMLElement & { info: RuntimeInfo | null; updateComplete: Promise<boolean> };
    await vi.waitFor(() => expect(storage.info).not.toBeNull());
    await storage.updateComplete;
    const restart = card(el, "Runtime")?.querySelector<HTMLElement>('nsb-row[data-setting="Controls"] nsb-button');
    restart?.click();
    restart?.click();
    await vi.waitFor(() => expect(b.runtimeCalls).toEqual(["restart"]));
    await storage.updateComplete;
    expect(b.runtimeCalls).toEqual(["restart"]);
    expect(b.infoFresh.filter((f) => f === true)).toHaveLength(1);
    el.remove();
  });

  it("restart_asks_when_other_clients_cannot_be_counted_linux", async () => {
    const b = backend({
      info: {
        state: { kind: "Running" },
        started_by_app: true,
        spawned: "SpawnedBundled",
        last_restart_ms: null,
        helper_log: "",
        can_repair: true,
        running_sandboxes: 0, other_clients: null, runtime_dir: null, runtime_dir_version: null
      }
    });
    const el = await mount("storage");
    const storage = page(el) as HTMLElement & { info: RuntimeInfo | null; updateComplete: Promise<boolean> };
    await vi.waitFor(() => expect(storage.info).not.toBeNull());
    await storage.updateComplete;
    card(el, "Runtime")?.querySelector<HTMLElement>('nsb-row[data-setting="Controls"] nsb-button')?.click();
    const dialog = page(el).shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    expect(text(dialog)).toContain("Other tools connected to the runtime may be disconnected.");
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    await storage.updateComplete;
    expect(b.runtimeCalls).toEqual([]);
    el.remove();
  });

  it("restart_decides_from_fresh_facts_not_the_cards_stale_ones", async () => {
    const b = backend({
      info: {
        state: { kind: "Running" },
        started_by_app: true,
        spawned: "SpawnedBundled",
        last_restart_ms: null,
        helper_log: "",
        can_repair: true,
        running_sandboxes: 0, other_clients: 0, runtime_dir: null, runtime_dir_version: null
      }
    });
    const el = await mount("storage");
    const storage = page(el) as HTMLElement & { info: RuntimeInfo | null; updateComplete: Promise<boolean> };
    await vi.waitFor(() => expect(storage.info).not.toBeNull());
    await storage.updateComplete;
    // The card's facts said "nothing to ask"; the fresh read fails.
    b.info = null;
    card(el, "Runtime")?.querySelector<HTMLElement>('nsb-row[data-setting="Controls"] nsb-button')?.click();
    const dialog = page(el).shadowRoot?.querySelector<HTMLElement & { open: boolean }>("nsb-dialog.runtime-confirm");
    await vi.waitFor(() => expect(dialog?.open).toBe(true));
    expect(text(dialog)).toContain("Other tools connected to the runtime may be disconnected.");
    dialog?.dispatchEvent(new CustomEvent("close", { detail: { value: "cancel" } }));
    await storage.updateComplete;
    expect(b.runtimeCalls).toEqual([]);
    el.remove();
  });

  it("source_label_prefers_the_apps_own_start", () => {
    expect(sourceLabel("Running", null)).toBe(SOURCE_LABEL.Running);
    const info = { state: { kind: "Running" }, started_by_app: true, spawned: "SpawnedBundled", last_restart_ms: null, helper_log: "", can_repair: true, running_sandboxes: 0, other_clients: null, runtime_dir: null, runtime_dir_version: null } satisfies RuntimeInfo;
    expect(sourceLabel("Running", info)).toBe(SOURCE_LABEL.SpawnedBundled);
    expect(sourceLabel("SpawnedBundled", { ...info, started_by_app: false, spawned: null })).toBe(SOURCE_LABEL.Running);
  });

  it("runtime_folder_names_the_apps_version_folder_or_none_in_a_dev_build", () => {
    expect(runtimeFolderText({ runtime_dir: "/Users/me/.nanosandbox/desktop/runtime/0.4.0", runtime_dir_version: "0.4.0" })).toBe(
      "/Users/me/.nanosandbox/desktop/runtime/0.4.0 · v0.4.0"
    );
    expect(runtimeFolderText({ runtime_dir: "/rt", runtime_dir_version: null })).toBe("/rt");
    expect(runtimeFolderText({ runtime_dir: null, runtime_dir_version: null })).toBe(
      "None: a development build uses NANOSB_RUNTIME_BIN, NANOSB_HOME/bin or PATH"
    );
  });

  it("reveals_and_copies_paths", async () => {
    const b = backend();
    const el = await mount("storage");
    const root = page(el).shadowRoot;
    root?.querySelector<HTMLElement>('nsb-button[label="Reveal Sandbox logs"]')?.click();
    await vi.waitFor(() => expect(b.revealed).toEqual(["Logs"]));
    b.revealError = { code: "NotFound", message: "/Users/me/.nanosandbox/sandboxes does not exist yet" };
    root?.querySelector<HTMLElement>('nsb-button[label="Reveal Desktop data"]')?.click();
    await vi.waitFor(() => expect(noticeStore.items[0]?.detail).toContain("does not exist yet"));
    expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not show it in the file manager" });
    const writes: string[] = [];
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async (t: string) => void writes.push(t) }, configurable: true });
    root?.querySelector<HTMLElement>('nsb-button[label="Copy NANOSB_HOME path"]')?.click();
    await vi.waitFor(() => expect(writes).toEqual(["/Users/me/.nanosandbox"]));
    await vi.waitFor(() => expect(noticeStore.items[0]).toMatchObject({ tone: "success", title: "Path copied", detail: "/Users/me/.nanosandbox" }));
  });

  it("warns_when_the_runtime_is_older_than_the_app", async () => {
    backend({ snap: { ...SNAP, runtime: { ...SNAP.runtime!, runtime_version: "0.3.0", app_version: "0.3.1", outdated: true } } });
    const el = await mount("storage");
    expect(text(card(el, "Runtime"))).toContain("An older runtime (v0.3.0) is running. Restart it to use v0.3.1 — running sandboxes keep running.");
    // Decision R2: Restart runtime right there.
    const restart = card(el, "Runtime")?.querySelector<HTMLElement>(".warnbox nsb-button");
    expect(text(restart)).toBe("Restart runtime");
  });

  it("shows_why_there_is_no_runtime", async () => {
    backend({ snap: { ...SNAP, runtime: null, runtime_error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } } });
    const el = await mount("storage");
    expect(text(card(el, "Runtime"))).toContain("No runtime: no helper on helper.sock");
    el.remove();
    backend({ snap: null });
    const failed = await mount("storage");
    expect(text(failed.shadowRoot?.querySelector('[role="alert"]'))).toBe("The runtime could not be reached. It restarts by itself — try again in a moment.");
  });

  it("about_shows_logo_versions_and_links", async () => {
    const b = backend();
    const el = await mount("about");
    const logo = page(el).shadowRoot?.querySelector<HTMLImageElement>("img.logo");
    expect(logo?.getAttribute("src")).toMatch(/logo\.svg$|^data:image\/svg\+xml/);
    expect(logo?.alt).toBe("Nanosandbox");
    const about = rows(card(el, "About"));
    expect(about).toEqual([
      "App version 0.3.0",
      "Runtime version 0.3.0 · protocol 1.0.0",
      "Licence Apache-2.0",
      "Repository github.com/nanosandboxai/nanosandbox",
      "Docs nanosandboxai.github.io"
    ]);
    card(el, "About")?.querySelector("a")?.click();
    await vi.waitFor(() => expect(b.opened).toEqual(["https://github.com/nanosandboxai/nanosandbox"]));
  });
});

describe("read-only settings", () => {
  it("says_changes_cannot_be_saved_when_a_newer_app_wrote_the_file", async () => {
    const b = backend();
    stubIpc({
      settings_get: () => settingsView(b.settings, ["Settings were saved by a newer Nanosandbox"], true),
      settings_snapshot: () => SNAP,
      agents_catalog: () => CATALOG
    });
    await loadSettings();
    const el = await mount("defaults");
    expect(text(el.shadowRoot?.querySelector('.content > [role="alert"]'))).toBe("Settings were saved by a newer Nanosandbox — changes can't be saved here.");
  });
});

describe("sandbox defaults section", () => {
  it("saves_each_change_and_resets", async () => {
    const b = backend();
    await loadSettings();
    const el = await mount("defaults");
    const root = page(el).shadowRoot;
    await vi.waitFor(() => expect(root?.querySelector<NsbSelect>("nsb-select#agent")?.options.length).toBe(3));
    const agent = root?.querySelector<NsbSelect>("nsb-select#agent");
    if (!agent) throw new Error("no agent select");
    expect(agent.options.map((o) => o.label)).toEqual(["First in the list (Claude Code)", "Claude Code", "Codex"]);
    expect(agent.value).toBe("");
    // Named by its row.
    expect(agent.label).toBe("Default agent");
    change(agent, { value: "codex" });
    await vi.waitFor(() => expect(b.patches).toEqual([{ defaults: { agent: "codex" } }]));
    await vi.waitFor(() => expect(settings().defaults.agent).toBe("codex"));

    change(root?.querySelector("nsb-select#model-claude"), { value: "claude-sonnet-4-5" });
    await vi.waitFor(() => expect(b.patches[1]).toEqual({ defaults: { models: { claude: "claude-sonnet-4-5" } } }));

    const cpus = root?.querySelector<NsbTextField>("nsb-text-field#cpus");
    if (!cpus) throw new Error("no cpus");
    expect([cpus.type, cpus.placeholder]).toEqual(["number", "Agent default"]);
    // Placeholder and unit are separate: the unit is the field's muted suffix.
    const unitOf = (id: string) => root?.querySelector(`nsb-text-field#${id} [slot="suffix"]`)?.textContent;
    expect([unitOf("cpus"), unitOf("memory"), unitOf("timeout")]).toEqual(["vCPU", "GB", "seconds"]);
    expect(root?.querySelector<NsbTextField>("nsb-text-field#memory")?.placeholder).toBe("Agent default");
    expect(root?.querySelector<NsbTextField>("nsb-text-field#timeout")?.placeholder).toBe("No timeout");
    change(cpus, { value: "4" });
    await vi.waitFor(() => expect(b.patches[2]).toEqual({ defaults: { cpus: 4 } }));
    change(root?.querySelector("nsb-text-field#memory"), { value: "4" });
    await vi.waitFor(() => expect(b.patches[3]).toEqual({ defaults: { memory_mb: 4096 } }));
    await vi.waitFor(() => expect(settings().defaults.memory_mb).toBe(4096));
    await settle(page(el));
    expect(root?.querySelector<NsbTextField>("nsb-text-field#memory")?.value).toBe("4");
    // Out of range: the field says why and nothing is saved (never a silent default).
    cpus.value = "0";
    change(cpus, { value: "0" });
    await settle(page(el));
    expect([cpus.kind, cpus.validationMessage]).toEqual(["integer", "Use at least 1"]);
    expect(b.patches).toHaveLength(4);
    cpus.value = "";

    // The kit's segmented control: a click on its "Ask" radio.
    const project = root?.querySelector('nsb-row[data-setting="Project"] nsb-segmented');
    [...(project?.shadowRoot?.querySelectorAll<HTMLElement>('[role="radio"]') ?? [])].find((x) => text(x) === "Ask")?.click();
    await vi.waitFor(() => expect(b.patches[4]).toEqual({ defaults: { project: "ask" } }));

    [...(root?.querySelectorAll<HTMLElement>("nsb-button") ?? [])].find((x) => text(x) === "Reset to built-in defaults")?.click();
    await vi.waitFor(() => expect(b.patches[5]).toEqual({ defaults: null }));
    await vi.waitFor(() => expect(settings().defaults).toEqual(defaultSettings().defaults));
    expect(ipcCalls.filter((c) => c === "settings_set")).toHaveLength(6);
  });

  it("the_stepper_stops_at_the_minimum_but_typed_values_keep_their_error", async () => {
    const b = backend();
    await loadSettings();
    const el = await mount("defaults");
    const root = page(el).shadowRoot;
    const cpus = root?.querySelector<NsbTextField>("nsb-text-field#cpus");
    if (!cpus) throw new Error("no cpus");
    await cpus.updateComplete;
    const input = cpus.shadowRoot?.querySelector("input");
    if (!input) throw new Error("no input");
    // ↓ from blank would be -1: the field stops at 1.
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, composed: true, cancelable: true }));
    await vi.waitFor(() => expect(b.patches).toEqual([{ defaults: { cpus: 1 } }]));
    expect(cpus.value).toBe("1");
    // The stepper's − from 1 stays at 1: nothing changes, nothing is saved.
    cpus.shadowRoot?.querySelector<HTMLElement>('button[aria-label="Less"]')?.click();
    await settle(page(el));
    expect(cpus.value).toBe("1");
    expect(b.patches).toHaveLength(1);
    // A typed value is not clamped: the field's own message shows once left.
    cpus.value = "0";
    change(cpus, { value: "0" });
    input.dispatchEvent(new Event("blur"));
    await settle(page(el));
    await cpus.updateComplete;
    expect(cpus.shadowRoot?.querySelector(".help.err")?.textContent?.trim()).toBe("Use at least 1");
    expect(b.patches).toHaveLength(1);
  });

  it("a_failed_save_restores_a_number_field_but_rejected_typing_stays", async () => {
    const b = backend({ setError: { code: "Conflict", message: "settings.json is read-only" } });
    await loadSettings();
    const el = await mount("defaults");
    const cpus = page(el).shadowRoot?.querySelector<NsbTextField>("nsb-text-field#cpus");
    if (!cpus) throw new Error("no cpus");
    cpus.value = "4";
    change(cpus, { value: "4" });
    await vi.waitFor(() => expect(b.patches).toEqual([{ defaults: { cpus: 4 } }]));
    await vi.waitFor(() => expect(cpus.value).toBe(""));
    expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not save vCPUs", detail: "settings.json is read-only." });
    cpus.value = "0";
    change(cpus, { value: "0" });
    await settle(page(el));
    expect(cpus.validationMessage).toBe("Use at least 1");
    expect(cpus.value).toBe("0");
    expect(b.patches).toHaveLength(1);
  });

  it("shows_the_apps_rejection", async () => {
    const b = backend({ setError: { code: "Conflict", message: "defaults.permissions 'root' is not valid" } });
    const el = await mount("defaults");
    const perm = page(el).shadowRoot?.querySelector<NsbSelect>("nsb-select#permissions");
    expect(perm?.options.map((o) => o.value)).toEqual(["default", "accept-edits", "allow-all"]);
    change(perm, { value: "allow-all" });
    await vi.waitFor(() => expect(b.patches).toHaveLength(1));
    await settle(page(el));
    expect(noticeStore.items[0]).toMatchObject({ tone: "error", title: "Could not save permissions", detail: "defaults.permissions 'root' is not valid." });
  });
});
