import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentOption } from "../src/ipc/bindings/AgentOption";
import type { Settings } from "../src/ipc/bindings/Settings";
import type { SettingsSnapshot } from "../src/ipc/bindings/SettingsSnapshot";
import { bootstrapFixture } from "./fixtures";
import { clearIpc, ipcCalls, stubIpc } from "./support/ipc";
import "../src/components/nsb-settings";
import type { NsbSettings } from "../src/components/nsb-settings";
import { SOURCE_LABEL, pathRows } from "../src/components/nsb-settings-storage";
import { keymap } from "../src/keymap";
import { defaultSettings, loadSettings, resetSettingsForTests, settings } from "../src/settings";
import { SECTIONS, findSettings, visibleSections, type SettingsSection } from "../src/settings-search";
import { ICONS } from "../src/components/icons";
import { settingsStyles } from "../src/components/settings.styles";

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
  browser_sign_in: true
});

const CATALOG = [agentOpt("claude", "Claude Code", ["claude-opus-4", "claude-sonnet-4-5"]), agentOpt("codex", "Codex", ["gpt-5"])];

interface Backend {
  snap: SettingsSnapshot | null;
  settings: Settings;
  patches: unknown[];
  revealed: string[];
  opened: string[];
  revealError: unknown;
  setError: unknown;
}

function backend(over: Partial<Backend> = {}): Backend {
  const b: Backend = { snap: SNAP, settings: defaultSettings(), patches: [], revealed: [], opened: [], revealError: null, setError: null, ...over };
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
    settings_get: () => ({ settings: b.settings, notices: [] }),
    settings_set: (a) => {
      b.patches.push(a.patch);
      if (b.setError) throw b.setError;
      const p = a.patch as { defaults?: Partial<Settings["defaults"]> | null; appearance?: Partial<Settings["appearance"]> };
      b.settings = {
        ...b.settings,
        defaults: p.defaults === null ? defaultSettings().defaults : { ...b.settings.defaults, ...(p.defaults ?? {}) },
        appearance: { ...b.settings.appearance, ...(p.appearance ?? {}) }
      };
      return b.settings;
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
const card = (el: El, name: string) => page(el).shadowRoot?.querySelector<HTMLElement>(`section[aria-label="${name}"]`);
/** A card's rows as "label value" strings. */
const rows = (node: Element | null | undefined) => [...(node?.querySelectorAll(".row") ?? [])].map((r) => text(r));
const navItems = (el: El) => [...(el.shadowRoot?.querySelectorAll("nav button") ?? [])].map((b) => text(b));

afterEach(() => {
  document.body.innerHTML = "";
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
    const groups = [...(el.shadowRoot?.querySelectorAll("nav .grp") ?? [])].map((g) => text(g));
    expect(groups).toEqual([...new Set(SECTIONS.map((s) => s.group))]);
    expect(navItems(el)).toEqual(SECTIONS.map((s) => s.title));
    expect(el.shadowRoot?.querySelector("nav button.on")?.getAttribute("aria-current")).toBe("page");
    expect(text(page(el).shadowRoot?.querySelector(".h2"))).toBe("Sandboxes");
  });

  it("nav_uses_rail_style_icons_not_coloured_tiles", async () => {
    backend();
    const el = await mount();
    const buttons = [...(el.shadowRoot?.querySelectorAll("nav button") ?? [])];
    expect(buttons).toHaveLength(SECTIONS.length);
    expect(el.shadowRoot?.querySelector("nav .ic, nav [style]")).toBeNull();
    const icons = buttons.map((b) => b.querySelector("svg.icon"));
    expect(icons.every((i) => i?.getAttribute("viewBox") === "0 0 24 24" && i.getAttribute("aria-hidden") === "true")).toBe(true);
    expect(SECTIONS.map((s) => s.icon)).toEqual(["box", "key", "disk", "terminal", "info"]);
    // The same stroke geometry as the rail's (shared ICONS).
    const probe = document.createElement("div");
    probe.innerHTML = `<svg>${ICONS.key.strings.join("")}</svg>`;
    expect(icons[1]?.innerHTML.replace(/<!--[^]*?-->/g, "")).toBe(probe.querySelector("svg")?.innerHTML);
    // 18 px, stroke 1.6, muted when idle; active gets the accent and the indicator.
    const css = (el.constructor as unknown as { styles: { cssText: string } }).styles.cssText;
    expect(css).toMatch(/svg\.icon \{[^}]*width: 18px;[^}]*stroke-width: 1\.6;/);
    expect(css).toMatch(/nav button svg\.icon \{\s*color: var\(--text-muted\);/);
    expect(css).toMatch(/nav button\.on svg\.icon \{\s*color: var\(--accent\);/);
    expect(css).toMatch(/nav button\.on::before \{[^}]*background: var\(--accent\);/);
  });

  it("sandboxes_is_the_renamed_defaults_section", async () => {
    backend();
    expect(SECTIONS[0]).toMatchObject({ key: "defaults", title: "Sandboxes" });
    expect(findSettings("sandbox defaults").map((e) => e.section)).toContain("defaults");
    // A remembered "defaults" (the old id) still opens it.
    const el = await mount("defaults");
    expect(el.section).toBe("defaults");
    expect(text(page(el).shadowRoot?.querySelector(".h2"))).toBe("Sandboxes");
    expect(page(el).getAttribute("aria-label") ?? el.shadowRoot?.querySelector(".content")?.getAttribute("aria-label")).toBe("Sandboxes");
  });

  // Row rule: label (+ help under it) on the left, controls at the right end.
  it.each(SECTIONS.map((s) => s.key))("every_row_has_label_left_and_control_right_in_%s", async (key: SettingsSection) => {
    backend();
    await loadSettings();
    const el = await mount(key);
    await settle(page(el));
    const root = page(el).shadowRoot;
    const all = [...(root?.querySelectorAll(".row") ?? [])];
    if (key !== "keys") expect(all.length).toBeGreaterThan(0);
    for (const row of all) {
      expect([...row.children].map((c) => c.className)).toEqual(["lab", "val"]);
      const lab = row.children[0];
      expect(lab.firstElementChild?.matches("label, .label")).toBe(true);
      expect([...lab.children].slice(1).every((c) => c.classList.contains("help"))).toBe(true);
    }
    expect(root?.querySelector(".val > .help, .row > .help")).toBeNull();
    const css = settingsStyles.cssText;
    expect(css).toMatch(/\.row \{[^}]*display: flex;[^}]*justify-content: space-between;/);
    expect(css).toMatch(/\.row > \.val \{[^}]*margin-left: auto;[^}]*justify-content: flex-end;/);
  });

  it("remembers_the_selected_section", async () => {
    backend();
    const el = await mount();
    [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>("nav button") ?? [])].find((b) => text(b).endsWith("About"))?.click();
    await settle(el);
    expect(text(page(el).shadowRoot?.querySelector(".h2"))).toBe("About");
    el.remove();
    const again = await mount("about");
    expect(again.section).toBe("about");
    expect(window.localStorage.getItem("nsb.settings.section")).toBe("about");
  });

  it("find_a_setting_filters_jumps_and_highlights", async () => {
    backend();
    const el = await mount();
    const input = el.shadowRoot?.querySelector<HTMLInputElement>('input[aria-label="Find a setting"]');
    if (!input) throw new Error("no filter");
    input.value = "socket";
    input.dispatchEvent(new Event("input"));
    await vi.waitFor(() => expect(el.section).toBe("storage"));
    await settle(el);
    expect(navItems(el)).toEqual(["Runtime & storage"]);
    await settle(page(el));
    const mark = page(el).shadowRoot?.querySelector(".row.hit mark");
    expect(text(mark)).toBe("socket");
    input.value = "nothing-matches";
    input.dispatchEvent(new Event("input"));
    await settle(el);
    expect(text(el.shadowRoot?.querySelector('nav [role="status"]'))).toContain("No setting matches");
  });

  it("runtime_and_storage_show_the_helper_and_paths", async () => {
    backend();
    const el = await mount("storage");
    const rt = rows(card(el, "Runtime")).join(" | ");
    expect(rt).toContain("Version 0.3.0 · protocol 1.0.0");
    expect(rt).toContain(`Source ${SOURCE_LABEL.SpawnedBundled}`);
    expect(rt).toContain("/home/u/.nanosandbox/helper.sock");
    expect([...(card(el, "Runtime")?.querySelectorAll(".chip") ?? [])].map((c) => text(c))).toEqual(["lifecycle", "secrets"]);
    expect(text(card(el, "Runtime"))).toContain("never restarts or stops it");
    expect(card(el, "Runtime")?.querySelector("button")).toBeNull();
    expect(pathRows(SNAP).map((r) => [r.label, r.reveal])).toEqual([
      ["NANOSB_HOME", "NanosbHome"],
      ["Desktop data", "DesktopData"],
      ["Sandbox logs", "Logs"]
    ]);
    expect(text(card(el, "Data location"))).toContain("workspace.json, recent.json, settings.json");
  });

  it("reveals_and_copies_paths", async () => {
    const b = backend();
    const el = await mount("storage");
    const root = page(el).shadowRoot;
    root?.querySelector<HTMLButtonElement>('button[aria-label="Reveal Sandbox logs"]')?.click();
    await vi.waitFor(() => expect(b.revealed).toEqual(["Logs"]));
    b.revealError = { code: "NotFound", message: "/Users/me/.nanosandbox/sandboxes does not exist yet" };
    root?.querySelector<HTMLButtonElement>('button[aria-label="Reveal Desktop data"]')?.click();
    await vi.waitFor(() => expect(text(page(el).shadowRoot?.querySelector('[role="status"]'))).toContain("does not exist yet"));
    const writes: string[] = [];
    Object.defineProperty(navigator, "clipboard", { value: { writeText: async (t: string) => void writes.push(t) }, configurable: true });
    root?.querySelector<HTMLButtonElement>('button[aria-label="Copy NANOSB_HOME path"]')?.click();
    await vi.waitFor(() => expect(writes).toEqual(["/Users/me/.nanosandbox"]));
  });

  it("warns_when_the_runtime_is_older_than_the_app", async () => {
    backend({ snap: { ...SNAP, runtime: { ...SNAP.runtime!, runtime_version: "0.3.0", app_version: "0.3.1", outdated: true } } });
    const el = await mount("storage");
    expect(text(card(el, "Runtime"))).toContain("Runtime 0.3.0 is older than this app (0.3.1)");
  });

  it("shows_why_there_is_no_runtime", async () => {
    backend({ snap: { ...SNAP, runtime: null, runtime_error: { code: "RuntimeUnavailable", message: "no helper on helper.sock" } } });
    const el = await mount("storage");
    expect(text(card(el, "Runtime"))).toContain("No runtime: no helper on helper.sock");
    el.remove();
    backend({ snap: null });
    const failed = await mount("storage");
    expect(text(failed.shadowRoot?.querySelector('[role="alert"]'))).toBe("no helper");
  });

  it("lists_the_platform_keymap", async () => {
    backend();
    const el = await mount("terminal");
    const keys = [...(card(el, "Keyboard shortcuts")?.querySelectorAll("tr") ?? [])].map((r) => r.querySelector("td")?.textContent);
    expect(keys).toEqual(keymap().map((k) => k.keys));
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
      settings_get: () => ({ settings: b.settings, notices: ["Settings were saved by a newer Nanosandbox"], read_only: true }),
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
    await vi.waitFor(() => expect(page(el).shadowRoot?.querySelectorAll("#agent option").length).toBe(3));
    const root = page(el).shadowRoot;
    const agent = root?.querySelector<HTMLSelectElement>("#agent");
    if (!agent) throw new Error("no agent select");
    expect([...agent.options].map((o) => o.textContent?.trim())).toEqual(["First in the list (Claude Code)", "Claude Code", "Codex"]);
    agent.value = "codex";
    agent.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches).toEqual([{ defaults: { agent: "codex" } }]));
    await vi.waitFor(() => expect(settings().defaults.agent).toBe("codex"));

    const model = root?.querySelector<HTMLSelectElement>("#model-claude");
    if (!model) throw new Error("no model select");
    model.value = "claude-sonnet-4-5";
    model.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches[1]).toEqual({ defaults: { models: { claude: "claude-sonnet-4-5" } } }));

    const cpus = root?.querySelector<HTMLInputElement>("#cpus");
    if (!cpus) throw new Error("no cpus");
    cpus.value = "4";
    cpus.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches[2]).toEqual({ defaults: { cpus: 4 } }));
    const memory = root?.querySelector<HTMLInputElement>("#memory");
    if (!memory) throw new Error("no memory");
    memory.value = "4";
    memory.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches[3]).toEqual({ defaults: { memory_mb: 4096 } }));
    await vi.waitFor(() => expect(settings().defaults.memory_mb).toBe(4096));
    await settle(page(el));
    cpus.value = "-1";
    cpus.dispatchEvent(new Event("change"));
    await settle(page(el));
    expect(text(page(el).shadowRoot?.querySelector('[role="alert"]'))).toContain("vCPUs: '-1' is not a positive number");
    expect(b.patches).toHaveLength(4);

    [...(root?.querySelectorAll<HTMLButtonElement>('[aria-label="Project"] button') ?? [])].find((x) => text(x) === "Ask")?.click();
    await vi.waitFor(() => expect(b.patches[4]).toEqual({ defaults: { project: "ask" } }));

    [...(root?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((x) => text(x) === "Reset to built-in defaults")?.click();
    await vi.waitFor(() => expect(b.patches[5]).toEqual({ defaults: null }));
    await vi.waitFor(() => expect(settings().defaults).toEqual(defaultSettings().defaults));
    expect(ipcCalls.filter((c) => c === "settings_set")).toHaveLength(6);
  });

  it("shows_the_apps_rejection", async () => {
    const b = backend({ setError: { code: "Conflict", message: "defaults.permissions 'root' is not valid" } });
    const el = await mount("defaults");
    const perm = page(el).shadowRoot?.querySelector<HTMLSelectElement>("#permissions");
    if (!perm) throw new Error("no permissions");
    perm.value = "allow-all";
    perm.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches).toHaveLength(1));
    await settle(page(el));
    expect(text(page(el).shadowRoot?.querySelector('[role="alert"]'))).toContain("is not valid");
  });
});
