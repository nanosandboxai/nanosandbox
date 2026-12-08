import { afterEach, describe, expect, it, vi } from "vitest";
import type { Settings } from "../src/ipc/bindings/Settings";
import type { StorageSummary } from "../src/ipc/bindings/StorageSummary";
import type { SettingsSnapshot } from "../src/ipc/bindings/SettingsSnapshot";
import { clearIpc, stubIpc } from "./support/ipc";
import { bootstrapFixture } from "./fixtures";
import "../src/components/nsb-settings-terminal";
import "../src/components/nsb-settings-storage";
import type { NsbSettingsTerminal } from "../src/components/nsb-settings-terminal";
import type { NsbSettingsStorage } from "../src/components/nsb-settings-storage";
import { defaultSettings, loadSettings, resetSettingsForTests, settings, xtermOptions } from "../src/settings";
import { LEGACY_THEME_KEY, migrateLegacyTheme } from "../src/theme";

const GIB = 1024 ** 3;
const text = (n: Element | null | undefined) => (n?.textContent ?? "").replace(/\s+/g, " ").trim();

/** settings_get / settings_set over a deep-merging fake. */
function settingsBackend(initial: Settings = defaultSettings()): { patches: unknown[]; value: () => Settings } {
  let value = initial;
  const patches: unknown[] = [];
  stubIpc({
    settings_get: () => ({ settings: value, notices: [] }),
    settings_set: (a) => {
      patches.push(a.patch);
      const p = a.patch as Partial<Record<keyof Settings, Record<string, unknown>>>;
      value = {
        ...value,
        terminal: { ...value.terminal, ...(p.terminal ?? {}) },
        appearance: { ...value.appearance, ...(p.appearance ?? {}) }
      } as Settings;
      return value;
    }
  });
  return { patches, value: () => value };
}

afterEach(() => {
  document.body.innerHTML = "";
  clearIpc();
  resetSettingsForTests();
  try {
    window.localStorage.removeItem(LEGACY_THEME_KEY);
  } catch (err) {
    console.warn(String(err));
  }
});

describe("terminal & appearance", () => {
  it("maps_settings_to_xterm_options", () => {
    expect(xtermOptions(defaultSettings().terminal)).toEqual({ fontSize: 12, scrollback: 5000, cursorStyle: "block", cursorBlink: true });
  });

  it("saves_theme_layout_font_scrollback_and_cursor", async () => {
    const b = settingsBackend();
    await loadSettings();
    const el = document.createElement("nsb-settings-terminal") as NsbSettingsTerminal;
    el.settings = settings();
    document.body.append(el);
    await el.updateComplete;
    const root = el.shadowRoot;
    const pick = (group: string, label: string) =>
      [...(root?.querySelectorAll<HTMLButtonElement>(`[aria-label="${group}"] button`) ?? [])].find((x) => text(x) === label)?.click();
    pick("Theme", "Light");
    expect(document.documentElement.dataset.theme).toBe("light");
    await vi.waitFor(() => expect(b.patches).toEqual([{ appearance: { theme: "light" } }]));
    pick("Default workspace layout", "Grid");
    await vi.waitFor(() => expect(b.patches[1]).toEqual({ appearance: { default_layout: "grid" } }));
    const font = root?.querySelector<HTMLInputElement>("#font-size");
    if (!font) throw new Error("no font size");
    expect([font.min, font.max]).toEqual(["10", "20"]);
    font.value = "16";
    font.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches[2]).toEqual({ terminal: { font_size: 16 } }));
    const scroll = root?.querySelector<HTMLInputElement>("#scrollback");
    if (!scroll) throw new Error("no scrollback");
    scroll.value = "500";
    scroll.dispatchEvent(new Event("change"));
    await el.updateComplete;
    expect(text(root?.querySelector('[role="alert"]'))).toContain("Scrollback must be 1,000–100,000 lines");
    scroll.value = "20000";
    scroll.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(b.patches[3]).toEqual({ terminal: { scrollback: 20000 } }));
    pick("Cursor style", "Bar");
    await vi.waitFor(() => expect(b.patches[4]).toEqual({ terminal: { cursor_style: "bar" } }));
    root?.querySelector<HTMLButtonElement>('[aria-label="Cursor blink"]')?.click();
    await vi.waitFor(() => expect(b.patches[5]).toEqual({ terminal: { cursor_blink: false } }));
    await vi.waitFor(() => expect(settings().terminal).toEqual({ font_size: 16, scrollback: 20000, cursor_style: "bar", cursor_blink: false }));
  });

  it("moves_the_localstorage_theme_into_settings_once", async () => {
    window.localStorage.setItem(LEGACY_THEME_KEY, "system");
    const b = settingsBackend();
    await loadSettings();
    await migrateLegacyTheme();
    expect(b.patches).toEqual([{ appearance: { theme: "system", theme_migrated: true } }]);
    expect(window.localStorage.getItem(LEGACY_THEME_KEY)).toBeNull();
    expect(settings().appearance).toMatchObject({ theme: "system", theme_migrated: true });
    await migrateLegacyTheme();
    expect(b.patches).toHaveLength(1);
  });

  it("migration_without_an_old_value_keeps_the_saved_theme", async () => {
    const b = settingsBackend({ ...defaultSettings(), appearance: { theme: "light", default_layout: "tabs", theme_migrated: false } });
    await loadSettings();
    await migrateLegacyTheme();
    expect(b.patches).toEqual([{ appearance: { theme: "light", theme_migrated: true } }]);
  });
});

const SNAP: SettingsSnapshot = {
  app_version: "0.3.0",
  platform: "macos",
  runtime: bootstrapFixture({ capabilities: ["lifecycle", "images"] }).runtime,
  runtime_error: null,
  nanosb_home: "/Users/me/.nanosandbox",
  desktop_dir: "/Users/me/.nanosandbox/desktop",
  workspace_file: "",
  recent_file: "",
  settings_file: "",
  logs_dir: "/Users/me/.nanosandbox/sandboxes",
  license: "Apache-2.0",
  repository: "https://github.com/nanosandboxai/nanosandbox",
  docs: "https://nanosandboxai.github.io"
};

const USAGE: StorageSummary = {
  home: "/Users/me/.nanosandbox",
  categories: [
    { label: "images", bytes: 3 * GIB },
    { label: "sandboxes", bytes: 1 * GIB }
  ],
  total_bytes: 4 * GIB,
  disk_free_bytes: 200 * GIB
};

describe("runtime & storage", () => {
  it("shows_disk_usage_image_cache_and_runs_gc_with_its_confirm", async () => {
    const runs: string[] = [];
    const confirmed: unknown[] = [];
    stubIpc({
      storage_summary: () => USAGE,
      image_list: () => [{ size_bytes: 2 * GIB }, { size_bytes: 1 * GIB }],
      command_run: (a) => {
        runs.push(String(a.input));
        return a.input === "/gc --dry-run"
          ? { kind: "Table", title: "gc dry run", columns: ["Sandbox"], rows: [["codex-old"]], note: "Nothing was removed." }
          : { kind: "Confirm", action: { kind: "Gc", sandboxes: ["codex-old"], pane_ids: [] }, title: "Remove 1 stopped sandbox?", body: "Removes its state.", items: ["codex-old"], confirm: "Remove" };
      },
      command_confirm: (a) => {
        confirmed.push(a.action);
        return { kind: "Message", text: "gc: removed 1 stopped sandbox(es)" };
      }
    });
    const el = document.createElement("nsb-settings-storage") as NsbSettingsStorage;
    el.snap = SNAP;
    document.body.append(el);
    await vi.waitFor(() => expect(el.usage).not.toBeNull());
    await vi.waitFor(() => expect(el.imageBytes).toBe(3 * GIB));
    await el.updateComplete;
    const usage = el.shadowRoot?.querySelector('section[aria-label="Disk usage"]');
    expect(text(usage?.querySelector(".total"))).toBe("4.0 GB");
    expect(text(usage?.querySelector(".hint"))).toContain("200.0 GB free on this disk");
    expect([...(usage?.querySelectorAll(".legend span") ?? [])].map((s) => text(s))).toEqual(["Images 3.0 GB", "Sandboxes 1.0 GB"]);
    expect([...(usage?.querySelectorAll(".bar i") ?? [])].map((i) => (i as HTMLElement).style.width)).toEqual(["75%", "25%"]);
    expect(text(usage?.querySelector('[data-setting="Image cache"]'))).toBe("Image cache 3.0 GB");

    const button = (label: string) => [...(el.shadowRoot?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find((b) => text(b) === label);
    button("Preview cleanup")?.click();
    await vi.waitFor(() => expect(el.gcResult?.kind).toBe("table"));
    expect(runs).toEqual(["/gc --dry-run"]);
    button("Clean up…")?.click();
    await vi.waitFor(() => expect(el.gcConfirm?.title).toBe("Remove 1 stopped sandbox?"));
    expect(confirmed).toEqual([]);
    await el.updateComplete;
    el.shadowRoot?.querySelector("nsb-cmd-confirm")?.dispatchEvent(new CustomEvent("nsb-confirm"));
    await vi.waitFor(() => expect(confirmed).toEqual([{ kind: "Gc", sandboxes: ["codex-old"], pane_ids: [] }]));
    await vi.waitFor(() => expect(el.gcResult).toEqual({ kind: "text", text: "gc: removed 1 stopped sandbox(es)", error: false }));
  });

  it("image_cache_needs_the_capability", async () => {
    stubIpc({ storage_summary: () => USAGE });
    const el = document.createElement("nsb-settings-storage") as NsbSettingsStorage;
    el.snap = { ...SNAP, runtime: bootstrapFixture({ capabilities: ["lifecycle"] }).runtime };
    document.body.append(el);
    await vi.waitFor(() => expect(el.usage).not.toBeNull());
    await el.updateComplete;
    expect(text(el.shadowRoot?.querySelector('[data-setting="Image cache"]'))).toContain("Needs the runtime's images capability");
  });
});
